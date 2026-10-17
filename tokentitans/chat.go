package main

// Chat agent: Qwen answers questions and can act through tools (quotes, scan, backtests,
// library search, AI skills, paper orders). Tools use a plain-text protocol so any
// OpenAI-compatible server works, with or without native tool calling:
//   <tool>{"name":"get_quote","args":{"symbol":"NVDA"}}</tool>

import (
	"encoding/json"
	"fmt"
	"regexp"
	"strings"
)

var PRESET_QUESTIONS = []string{
	"What's moving in the US market today?",
	"Scan Bursa Malaysia and find the best setup",
	"Find the best strategy for NVDA and backtest it",
	"Buy 10 shares of NVDA",
	"How is my portfolio doing?",
	"Sell my worst losing position",
	"Explain the Supertrend strategy in simple terms",
	"Which AI-generated skills do I have and how do they perform?",
}

const CHAT_TOOLS = `Tools (call ONE per message by replying with exactly <tool>{"name":...,"args":{...}}</tool> and nothing else; you will get the result back):
- get_quote {"symbol":"NVDA"} — price & daily change. Symbols: US.TICKER, MY.<bursa code>, HK.00700, FX.EURUSD, CC.BTCUSD.
- search_symbols {"query":"maybank"} — find symbols by name/ticker.
- get_account {} — cash, equity, P&L, positions, recent fills.
- scan_market {"market":"US|MY|ALL","top":8} — rank the market by trend/momentum/RSI.
- best_strategies {"symbol":"NVDA","top":5} — backtest the ranked library (3,000+ rules + AI skills) on a symbol.
- backtest {"symbol":"NVDA","rule":"<rule id>"} — backtest one library rule id.
- search_strategies {"query":"rsi","limit":10} — search the 970k-rule library / templates.
- list_skills {} — AI-generated skills.
- place_order {"symbol":"NVDA","side":"BUY|SELL","qty":10} — PAPER order (simulated moomoo). Only when the user asks to trade.
When you have what you need, answer in plain text (short, use numbers). Never invent prices — call a tool.`

var toolRe = regexp.MustCompile(`(?s)<tool>(.*?)</tool>`)

type ToolCall struct {
	Name   string         `json:"name"`
	Args   map[string]any `json:"args"`
	Result any            `json:"result"`
}

func argS(a map[string]any, k string) string {
	if v, ok := a[k]; ok {
		return strings.TrimSpace(fmt.Sprint(v))
	}
	return ""
}

func argN(a map[string]any, k string, def float64) float64 {
	switch v := a[k].(type) {
	case float64:
		return v
	case string:
		var f float64
		if _, err := fmt.Sscan(v, &f); err == nil {
			return f
		}
	}
	return def
}

func (app *App) runTool(tc *ToolCall) any {
	m, a := app.mkt, app.acct
	switch tc.Name {
	case "get_quote":
		code := normCode(argS(tc.Args, "symbol"))
		if !m.Available(code) {
			return map[string]any{"error": "unknown symbol " + code + " — try search_symbols"}
		}
		return m.Quote(code, true)
	case "search_symbols":
		var out []map[string]string
		for _, i := range searchUniverse(argS(tc.Args, "query"), 10) {
			if m.Available(i.Code) {
				out = append(out, map[string]string{"symbol": i.Code, "name": i.Name})
			}
		}
		return out
	case "get_account":
		return a.Snapshot(m, 10)
	case "scan_market":
		rows := Scan(m, argS(tc.Args, "market"), nil)
		k := int(argN(tc.Args, "top", 8))
		if k > 20 {
			k = 20
		}
		if len(rows) > k {
			rows = rows[:k]
		}
		return rows
	case "best_strategies":
		code := normCode(argS(tc.Args, "symbol"))
		if !m.Available(code) {
			return map[string]any{"error": "unknown symbol " + code}
		}
		k := int(argN(tc.Args, "top", 5))
		res := BestRules(m, code, stockRules(), min(k, 10))
		var out []map[string]any
		for _, r := range res {
			out = append(out, map[string]any{"rule": r.Rule, "name": r.Name, "style": r.Style, "trades": r.Trades, "win_rate": r.WinRate, "return_pct": r.ReturnPct, "max_dd_pct": r.MaxDD, "signal_now": r.Now})
		}
		return out
	case "backtest":
		code := normCode(argS(tc.Args, "symbol"))
		r := ruleByID(argS(tc.Args, "rule"))
		if r == nil || !m.Available(code) {
			return map[string]any{"error": "unknown rule or symbol"}
		}
		res, _ := runRule(m, r, code, nil, false)
		return res
	case "search_strategies":
		return searchStrategies(argS(tc.Args, "query"), int(argN(tc.Args, "limit", 10)))
	case "list_skills":
		var out []map[string]any
		for _, s := range SKILLS.List() {
			out = append(out, map[string]any{"id": s.ID, "name": s.Name, "buy": s.Buy, "sell": s.Sell, "test": s.Test})
		}
		return out
	case "place_order":
		f, err := a.Place(m, normCode(argS(tc.Args, "symbol")), argS(tc.Args, "side"), argN(tc.Args, "qty", 0), "chat", "")
		if err != nil {
			return map[string]any{"error": err.Error()}
		}
		return map[string]any{"filled": f, "note": "paper trade only"}
	}
	return map[string]any{"error": "unknown tool " + tc.Name}
}

func (app *App) Chat(history []Msg) (string, []ToolCall, error) {
	sys := SYS_TRADER + "\n\nYou are the in-app chat assistant. " + CHAT_TOOLS
	msgs := append([]Msg{{"system", sys}}, history...)
	var calls []ToolCall
	for step := 0; step < 6; step++ {
		out, err := app.llm.Chat(msgs, 900, 0.2)
		if err != nil {
			return "", calls, err
		}
		mt := toolRe.FindStringSubmatch(out)
		if mt == nil {
			return strings.TrimSpace(out), calls, nil
		}
		var tc ToolCall
		if err := json.Unmarshal([]byte(strings.TrimSpace(mt[1])), &tc); err != nil {
			msgs = append(msgs, Msg{"assistant", out}, Msg{"user", "TOOL_ERROR: invalid JSON in <tool> block: " + err.Error()})
			continue
		}
		if tc.Args == nil {
			tc.Args = map[string]any{}
		}
		tc.Result = app.runTool(&tc)
		calls = append(calls, tc)
		res, _ := json.Marshal(tc.Result)
		if len(res) > 6000 {
			res = append(res[:6000], []byte("…(truncated)")...)
		}
		msgs = append(msgs, Msg{"assistant", out}, Msg{"user", "TOOL_RESULT " + tc.Name + ": " + string(res)})
	}
	return "I ran several tools but couldn't finish — please try a more specific question.", calls, nil
}

// searchStrategies matches templates by name/category/description and returns sample rules.
func searchStrategies(q string, limit int) map[string]any {
	q = strings.ToLower(q)
	if limit <= 0 || limit > 30 {
		limit = 10
	}
	var tpls []map[string]any
	var rules []LibRule
	for _, t := range TEMPLATES {
		if q == "" || strings.Contains(strings.ToLower(t.Name+" "+t.Category+" "+t.Description+" "+t.ID), q) {
			if len(tpls) < limit {
				tpls = append(tpls, map[string]any{"template": t.ID, "name": t.Name, "category": t.Category, "description": t.Description})
			}
			if len(rules) < limit {
				rs, _ := catalogPage(PageOpts{Template: t.ID, Mode: "STOCK", Limit: 2})
				rules = append(rules, rs...)
			}
		}
	}
	for _, s := range SKILLS.List() {
		if q == "" || strings.Contains(strings.ToLower(s.Name+" "+s.Description), q) {
			tpls = append(tpls, map[string]any{"template": s.ID, "name": s.Name, "category": "AI skill", "description": s.Description})
		}
	}
	return map[string]any{"templates": tpls, "example_rules": rules, "catalog_size": catalogSize()}
}

// GenerateSkill asks Qwen to design a new strategy in the DSL, validates and backtests it.
func (app *App) GenerateSkill(idea string) (*Skill, error) {
	m := app.mkt
	test := []string{"US.AAPL", "US.NVDA", "US.MSFT", "US.TSLA", "US.AMZN"}
	var probe []Candle
	for _, c := range test {
		if m.Available(c) {
			probe = historyFor(m, c, PRESET_BY_ID["swing"])
			break
		}
	}
	if len(probe) < 60 {
		return nil, fmt.Errorf("no market data to validate against")
	}
	prompt := "Design ONE new trading strategy (a 'skill') for this idea: " + idea + "\n\n" + DSL_DOC +
		"\n\nExamples:\n" +
		`{"name":"RSI dip in uptrend","description":"Buys oversold RSI dips while price is above the 200 EMA; exits when RSI recovers.","category":"Mean reversion","params":[{"key":"len","label":"RSI length","def":14,"min":2,"max":50},{"key":"lvl","label":"Oversold","def":30,"min":5,"max":45}],"buy":"close > ema(close,200) and cross_up(rsi(close,len), lvl)","sell":"rsi(close,len) > 100 - lvl or close < ema(close,200)"}` +
		"\n\nReply with ONLY the JSON object (keys: name, description, category, params, buy, sell). Use 1-3 params. Keep expressions under 200 characters."
	msgs := []Msg{{"system", "You are a quant strategy engineer. You output strict JSON only."}, {"user", prompt}}
	var sk Skill
	var lastErr error
	for try := 0; try < 3; try++ {
		out, err := app.llm.Chat(msgs, 700, 0.5)
		if err != nil {
			return nil, err
		}
		j := extractJSON(out, '{', '}')
		sk = Skill{}
		if err := json.Unmarshal([]byte(j), &sk); err != nil || sk.Buy == "" || sk.Sell == "" {
			lastErr = fmt.Errorf("model did not return a valid skill JSON")
		} else if err := validateSkill(&sk, probe); err != nil {
			lastErr = err
		} else {
			lastErr = nil
			break
		}
		msgs = append(msgs, Msg{"assistant", out}, Msg{"user", "That failed validation: " + lastErr.Error() + ". Fix it and reply with the corrected JSON only."})
	}
	if lastErr != nil {
		return nil, lastErr
	}
	sk.ID = "ai:" + slugify(sk.Name)
	sk.Idea, sk.Model, sk.Created = idea, app.llm.Model(), nowStamp()
	if sk.Category == "" {
		sk.Category = "AI"
	}
	SKILLS.Add(sk) // must exist before backtest can resolve "ai:" ids
	// Backtest on a basket, swing preset.
	var rows []map[string]any
	for _, c := range test {
		if !m.Available(c) {
			continue
		}
		r := &LibRule{ID: sk.ID + "~def~swing", Name: sk.Name, Template: sk.ID, Params: skillDefaults(&sk), Preset: "swing"}
		if res, ok := runRule(m, r, c, nil, false); ok {
			rows = append(rows, map[string]any{"symbol": c, "trades": res.Trades, "win_rate": res.WinRate, "return_pct": res.ReturnPct, "max_dd_pct": res.MaxDD})
		}
	}
	sk.Test = rows
	SKILLS.Add(sk)
	return &sk, nil
}

func skillDefaults(sk *Skill) map[string]float64 {
	p := map[string]float64{}
	for _, d := range sk.Params {
		p[d.Key] = d.Def
	}
	return p
}
