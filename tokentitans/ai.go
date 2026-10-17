package main

// Scanner, library backtests and the one-click AI pipeline:
//   scan universe → backtest the ranked library on the top picks → Qwen suggests trades →
//   user picks → paper execution → Qwen summary.

import (
	"encoding/json"
	"fmt"
	"math"
	"runtime"
	"sort"
	"strings"
	"sync"
	"time"
)

type ScanRow struct {
	Code    string  `json:"code"`
	Name    string  `json:"name"`
	Price   float64 `json:"price"`
	Chg1d   float64 `json:"chg1d"`
	Mom20   float64 `json:"mom20"`
	RSI     float64 `json:"rsi14"`
	Trend   string  `json:"trend"` // above/below SMA50 & SMA200
	Vol     float64 `json:"volPct"`
	VolX    float64 `json:"volumeX"` // today's volume vs 20d average
	Score   float64 `json:"score"`
	Signal  string  `json:"signal"`
	Source  string  `json:"source"`
}

func last(v []float64) float64 { return at(v, len(v)-1) }

func scanOne(m *Market, code string) (ScanRow, bool) {
	c, src := m.Candles(code, "1d", false)
	if len(c) < 60 {
		return ScanRow{}, false
	}
	if len(c) > 260 {
		c = c[len(c)-260:]
	}
	s := cols(c)
	n := len(c)
	r := ScanRow{Code: code, Price: r2(s.c[n-1]), Source: src}
	if i := instrument(code); i != nil {
		r.Name = i.Name
	}
	r.Chg1d = r2((s.c[n-1]/s.c[n-2] - 1) * 100)
	r.Mom20 = r2((s.c[n-1]/s.c[n-21] - 1) * 100)
	r.RSI = r2(last(RSI(s.c, 14)))
	s50, s200 := last(SMA(s.c, 50)), last(SMA(s.c, min(200, n)))
	switch {
	case s.c[n-1] > s50 && s50 > s200:
		r.Trend = "UP"
	case s.c[n-1] < s50 && s50 < s200:
		r.Trend = "DOWN"
	default:
		r.Trend = "MIXED"
	}
	rets := make([]float64, 0, 20)
	for i := n - 20; i < n; i++ {
		rets = append(rets, s.c[i]/s.c[i-1]-1)
	}
	r.Vol = r2(stdevOf(rets) * math.Sqrt(252) * 100)
	if av := last(SMA(s.v, 20)); av > 0 {
		r.VolX = r2(s.v[n-1] / av)
	}
	// Score: trend + momentum (risk-adjusted) + mean-reversion bonus when oversold in an uptrend.
	sc := 0.0
	switch r.Trend {
	case "UP":
		sc += 1.5
	case "DOWN":
		sc -= 1.5
	}
	if r.Vol > 0 {
		sc += math.Max(-2, math.Min(2, r.Mom20/(r.Vol/math.Sqrt(12.6))))
	}
	if r.RSI < 35 && r.Trend != "DOWN" {
		sc += 1
	}
	if r.RSI > 75 {
		sc -= 1
	}
	if r.VolX > 1.5 && r.Chg1d > 0 {
		sc += 0.5
	}
	r.Score = r2(sc)
	switch {
	case sc >= 1.5:
		r.Signal = "BULLISH"
	case sc <= -1.5:
		r.Signal = "BEARISH"
	default:
		r.Signal = "NEUTRAL"
	}
	return r, true
}

func stdevOf(v []float64) float64 {
	if len(v) == 0 {
		return 0
	}
	m := 0.0
	for _, x := range v {
		m += x
	}
	m /= float64(len(v))
	s := 0.0
	for _, x := range v {
		s += (x - m) * (x - m)
	}
	return math.Sqrt(s / float64(len(v)))
}

func marketFilter(code, mk string) bool {
	switch strings.ToUpper(mk) {
	case "", "ALL":
		return true
	case "US":
		return strings.HasPrefix(code, "US.")
	case "MY":
		return strings.HasPrefix(code, "MY.")
	default:
		return !strings.HasPrefix(code, "US.") && !strings.HasPrefix(code, "MY.")
	}
}

// Scan scores every available symbol in a market in parallel.
func Scan(m *Market, mk string, progress func(done, total int)) []ScanRow {
	var codes []string
	for _, c := range m.AvailableCodes() {
		if marketFilter(c, mk) {
			codes = append(codes, c)
		}
	}
	rows := make([]ScanRow, 0, len(codes))
	var mu sync.Mutex
	ch := make(chan string)
	var wg sync.WaitGroup
	done := 0
	for w := 0; w < runtime.NumCPU(); w++ {
		wg.Add(1)
		go func() {
			defer wg.Done()
			for code := range ch {
				r, ok := scanOne(m, code)
				mu.Lock()
				if ok {
					rows = append(rows, r)
				}
				done++
				if progress != nil && done%250 == 0 {
					progress(done, len(codes))
				}
				mu.Unlock()
			}
		}()
	}
	for _, c := range codes {
		ch <- c
	}
	close(ch)
	wg.Wait()
	sort.Slice(rows, func(i, j int) bool { return rows[i].Score > rows[j].Score })
	return rows
}

type RuleResult struct {
	Rule     string   `json:"rule"`
	Name     string   `json:"name"`
	Template string   `json:"template"`
	Category string   `json:"category"`
	Preset   string   `json:"preset"`
	Style    string   `json:"style"`
	Code     string   `json:"code"`
	Score    float64  `json:"score"`
	Now      string   `json:"signalNow"` // signal on the latest bar
	BTResult
}

// stockRules: the STOCK-mode subset of the ranked pool plus every AI skill on each stock preset.
func stockRules() []LibRule {
	var out []LibRule
	for _, r := range library() {
		if PRESET_BY_ID[r.Preset].Mode == "STOCK" {
			out = append(out, r)
		}
	}
	for _, sk := range SKILLS.List() {
		for _, p := range PRESETS {
			if p.Mode == "STOCK" {
				params := map[string]float64{}
				for _, d := range sk.Params {
					params[d.Key] = d.Def
				}
				out = append(out, LibRule{ID: sk.ID + "~def~" + p.ID, Name: sk.Name, Template: sk.ID, Params: params, Preset: p.ID, IsDefault: true})
			}
		}
	}
	return out
}

// historyFor returns the last preset.bars candles in the preset's timeframe.
func historyFor(m *Market, code string, p *Preset) []Candle {
	c, _ := m.Candles(code, tfForKtype(p.Ktype), false)
	n := p.Bars
	if n < 200 {
		n = 200
	}
	if len(c) > n {
		c = c[len(c)-n:]
	}
	return c
}

func runRule(m *Market, r *LibRule, code string, cache map[string][]Candle, curve bool) (RuleResult, bool) {
	p := PRESET_BY_ID[r.Preset]
	if p == nil {
		return RuleResult{}, false
	}
	key := code + "|" + p.Ktype + fmt.Sprint(p.Bars)
	c, ok := cache[key]
	if !ok {
		c = historyFor(m, code, p)
		if cache != nil {
			cache[key] = c
		}
	}
	if len(c) < 60 {
		return RuleResult{}, false
	}
	cfg := ruleConfig(r, code, c[len(c)-1][4])
	b := backtest(cfg, c, curve)
	tpl := TEMPLATE_BY_ID[r.Template]
	if tpl == nil {
		tpl = aiTemplateMeta(r.Template)
	}
	cat := ""
	if tpl != nil {
		cat = tpl.Category
	}
	now := ""
	if prep := prepareFor(r.Template); prep != nil {
		now = prep(c, P(r.Params))(len(c)-1, &RuleState{}).String()
	}
	return RuleResult{Rule: r.ID, Name: r.Name, Template: r.Template, Category: cat, Preset: r.Preset, Style: p.Label, Code: code, Score: r2(scoreBT(b)), Now: now, BTResult: b}, true
}

// BestRules backtests the given rules on one symbol and returns the top k.
func BestRules(m *Market, code string, rules []LibRule, k int) []RuleResult {
	cache := map[string][]Candle{}
	for _, r := range rules { // warm cache serially (map is not goroutine-safe)
		p := PRESET_BY_ID[r.Preset]
		key := code + "|" + p.Ktype + fmt.Sprint(p.Bars)
		if _, ok := cache[key]; !ok {
			cache[key] = historyFor(m, code, p)
		}
	}
	res := make([]RuleResult, len(rules))
	okv := make([]bool, len(rules))
	var wg sync.WaitGroup
	ch := make(chan int)
	for w := 0; w < runtime.NumCPU(); w++ {
		wg.Add(1)
		go func() {
			defer wg.Done()
			for i := range ch {
				res[i], okv[i] = runRule(m, &rules[i], code, cache, false)
			}
		}()
	}
	for i := range rules {
		ch <- i
	}
	close(ch)
	wg.Wait()
	var out []RuleResult
	for i := range res {
		if okv[i] && res[i].Trades >= 3 {
			out = append(out, res[i])
		}
	}
	sort.Slice(out, func(i, j int) bool { return out[i].Score > out[j].Score })
	// one rule per template for diversity
	seen := map[string]bool{}
	var top []RuleResult
	for _, r := range out {
		if seen[r.Template] {
			continue
		}
		seen[r.Template] = true
		top = append(top, r)
		if len(top) == k {
			break
		}
	}
	return top
}

type Suggestion struct {
	Code       string  `json:"symbol"`
	Action     string  `json:"action"`
	Qty        float64 `json:"qty"`
	Rule       string  `json:"rule"`
	Confidence float64 `json:"confidence"`
	Stop       float64 `json:"stop"`
	Target     float64 `json:"target"`
	Reason     string  `json:"reason"`
}

const SYS_TRADER = "You are Token Titans, a quantitative trading assistant running locally on an NVIDIA DGX Spark. This is a PAPER-TRADING demo with simulated moomoo orders — no real money. Be concise, cite the numbers you were given, and never promise returns."

type Event map[string]any

// OneClick runs the whole pipeline, streaming progress events.
func OneClick(m *Market, a *Account, l *LLM, mk string, emit func(Event)) {
	t0 := time.Now()
	emit(Event{"step": 1, "msg": "Scanning " + orStr(mk, "ALL") + " market…"})
	rows := Scan(m, mk, func(d, t int) { emit(Event{"step": 1, "msg": fmt.Sprintf("Scanned %d / %d symbols", d, t)}) })
	if len(rows) == 0 {
		emit(Event{"error": "no market data — run `tokentitans fetch` first"})
		return
	}
	top := rows
	if len(top) > 8 {
		top = top[:8]
	}
	emit(Event{"step": 1, "msg": fmt.Sprintf("Scanned %d symbols in %.1fs", len(rows), time.Since(t0).Seconds()), "scan": top, "scanned": len(rows)})

	rules := stockRules()
	emit(Event{"step": 2, "msg": fmt.Sprintf("Backtesting %d library rules × %d symbols…", len(rules), len(top))})
	t1 := time.Now()
	type symBT struct {
		Scan  ScanRow      `json:"scan"`
		Rules []RuleResult `json:"best_rules"`
	}
	var bt []symBT
	for _, r := range top {
		best := BestRules(m, r.Code, rules, 3)
		bt = append(bt, symBT{r, best})
		emit(Event{"step": 2, "msg": fmt.Sprintf("%s: best %s", r.Code, func() string {
			if len(best) > 0 {
				return fmt.Sprintf("%s (%+.1f%%, win %.0f%%)", best[0].Name, best[0].ReturnPct, best[0].WinRate)
			}
			return "no robust rule"
		}())})
	}
	emit(Event{"step": 2, "msg": fmt.Sprintf("%d backtests in %.1fs", len(rules)*len(top), time.Since(t1).Seconds()), "backtests": bt})

	emit(Event{"step": 3, "msg": "Asking " + l.Model() + " on DGX Spark for suggestions…"})
	snap := a.Snapshot(m, 0)
	slim := []map[string]any{}
	for _, s := range bt {
		var rs []map[string]any
		for _, r := range s.Rules {
			rs = append(rs, map[string]any{"rule": r.Rule, "name": r.Name, "style": r.Style, "trades": r.Trades, "win_rate": r.WinRate, "return_pct": r.ReturnPct, "max_dd_pct": r.MaxDD, "profit_factor": r.PF, "signal_now": r.Now})
		}
		slim = append(slim, map[string]any{"symbol": s.Scan.Code, "name": s.Scan.Name, "price": s.Scan.Price, "chg_1d": s.Scan.Chg1d, "mom_20d": s.Scan.Mom20, "rsi14": s.Scan.RSI, "trend": s.Scan.Trend, "ann_vol_pct": s.Scan.Vol, "volume_x": s.Scan.VolX, "score": s.Scan.Score, "best_rules": rs})
	}
	data, _ := json.Marshal(map[string]any{"candidates": slim, "account": map[string]any{"cash_usd": snap.Cash, "equity_usd": snap.Equity, "positions": snap.Positions}})
	prompt := "Market scan + library backtests (each candidate lists its best strategies from a 970k-rule library):\n" + string(data) +
		"\n\nReturn ONLY a JSON array of 3 to 4 trade ideas, best first. Schema:\n" +
		`[{"symbol":"US.NVDA","action":"BUY|SELL|HOLD","qty":10,"rule":"<rule id you rely on>","confidence":0.0-1.0,"stop":<price>,"target":<price>,"reason":"1-2 sentences citing scan + backtest numbers"}]` +
		"\nRules: SELL only symbols already held (long-only). Keep each BUY under 15% of equity (qty × price; MY.* prices are in MYR, 1 USD = 4.31 MYR). Prefer rules whose signal_now is BUY and that have more trades and lower drawdown."
	out, err := l.Chat([]Msg{{"system", SYS_TRADER}, {"user", prompt}}, 1200, 0.3)
	if err != nil {
		emit(Event{"error": err.Error()})
		return
	}
	var sugs []Suggestion
	if j := extractJSON(out, '[', ']'); j == "" || json.Unmarshal([]byte(j), &sugs) != nil || len(sugs) == 0 {
		emit(Event{"error": "model reply was not valid JSON", "raw": out})
		return
	}
	for i := range sugs {
		sugs[i].Action = strings.ToUpper(sugs[i].Action)
		sugs[i].Code = normCode(sugs[i].Code)
	}
	emit(Event{"step": 4, "msg": fmt.Sprintf("Done in %.1fs — pick a suggestion", time.Since(t0).Seconds()), "suggestions": sugs, "model": l.Model()})
}

func normCode(s string) string {
	s = strings.ToUpper(strings.TrimSpace(s))
	if !strings.Contains(s, ".") {
		if instrument("US."+s) != nil {
			return "US." + s
		}
		if instrument("MY."+s) != nil {
			return "MY." + s
		}
	}
	return s
}

func ExecuteSuggestion(m *Market, a *Account, l *LLM, s Suggestion) Event {
	var fill *Fill
	ferr := ""
	if s.Action == "BUY" || s.Action == "SELL" {
		f, err := a.Place(m, s.Code, s.Action, s.Qty, "ai", s.Rule)
		if err != nil {
			ferr = err.Error()
		} else {
			fill = &f
		}
	}
	snap := a.Snapshot(m, 5)
	data, _ := json.Marshal(map[string]any{"chosen": s, "fill": fill, "error": ferr, "account_after": map[string]any{"cash_usd": snap.Cash, "equity_usd": snap.Equity, "pnl_usd": snap.PnL, "positions": snap.Positions}})
	sum, err := l.Chat([]Msg{{"system", SYS_TRADER}, {"user", "The user picked this AI suggestion and it was paper-executed:\n" + string(data) +
		"\n\nWrite a short trade summary in plain text (max 6 bullets starting with •): what was done and at what price, which strategy/backtest supports it, the key risk, the stop and target, and what to watch next."}}, 600, 0.3)
	if err != nil {
		sum = "(summary unavailable: " + err.Error() + ")"
	}
	return Event{"fill": fill, "error": ferr, "summary": sum}
}
