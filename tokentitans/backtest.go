package main

// Port of strategies.ts `backtest` + moomoo MY fee schedule (fees.ts) + spread model (costs.ts).

import (
	"math"
	"strings"
)

var SPREAD_BPS = map[string]float64{
	"US.AAPL": 2, "US.MSFT": 2, "US.NVDA": 2, "US.AMZN": 2, "US.TSLA": 3, "US.MOO": 8,
	"HK.00700": 5, "HK.09988": 6, "MY.MAYBANK": 19,
	"IDX.SPX": 1, "CM.XAUUSD": 2, "CM.WTI": 3,
	"FX.EURUSD": 1, "FX.GBPUSD": 1.5, "FX.USDJPY": 1.5, "FX.USDMYR": 10,
	"CC.BTCUSD": 4, "CC.ETHUSD": 5,
}

func spreadBps(code string) float64 {
	if v, ok := SPREAD_BPS[code]; ok {
		return v
	}
	if strings.HasPrefix(code, "MY.") {
		return 25 // small-cap Bursa names are wider than Maybank
	}
	return 5
}

const USDMYR = 4.31

func r2(v float64) float64 { return math.Round(v*100) / 100 }

// feeTotal follows moomoo Malaysia's published schedule (Oct 2026), standard rates.
func feeTotal(code, side string, qty, price float64) float64 {
	value := qty * price
	tot := 0.0
	add := func(a float64) {
		if a > 0 {
			tot += r2(a)
		}
	}
	switch {
	case strings.HasPrefix(code, "MY."):
		com, plat, clr := value*0.0003, 3.0, value*0.0003
		add(com)
		add(plat)
		add(clr)
		add(math.Ceil(value / 1000))
		add((com + plat + clr) * 0.08)
	case strings.HasPrefix(code, "HK."):
		add(math.Max(3, value*0.0003))
		add(15)
	default:
		if (strings.HasPrefix(code, "US.") || strings.HasPrefix(code, "IDX.")) && qty < 1 {
			add(math.Max(0.01, math.Min(0.99, value*0.0099)))
		} else {
			add(value * 0.0003)
			add(0.99)
			add(math.Min(qty*0.003, value*0.01))
			if side == "SELL" {
				add(math.Max(0.01, value*0.0000206))
				add(math.Min(9.79, math.Max(0.01, qty*0.000195)))
			}
			add(qty * 0.000003)
		}
		add(math.Ceil(value*USDMYR/1000) / USDMYR)
	}
	return r2(tot)
}

func qtyFor(code string, price float64) float64 {
	lot := 1.0
	if i := instrument(code); i != nil && i.Lot > 0 {
		lot = i.Lot
	}
	if lot >= 100 {
		return lot
	}
	if lot < 1 {
		return lot * 10
	}
	return 10
}

const MAX_LOSS_STREAK = 4

type RuleConfig struct {
	Template string
	Mode     string
	Code     string
	Params   P
	Amount   float64
	Expiry   float64 // seconds (binary)
	MM       string
	SL, TP   float64 // % (0 = off)
	Fees     bool
}

type BTResult struct {
	Trades      int          `json:"trades"`
	Wins        int          `json:"wins"`
	Losses      int          `json:"losses"`
	PnL         float64      `json:"pnl"`
	OpenPnL     float64      `json:"openPnl"`
	WinRate     float64      `json:"winRate"`
	MaxDD       float64      `json:"maxDD"`
	PF          float64      `json:"profitFactor"`
	ReturnPct   float64      `json:"returnPct"`
	WouldStopAt int          `json:"wouldStopAt"`
	Equity      [][2]float64 `json:"equity,omitempty"`
	Fills       [][3]float64 `json:"fills,omitempty"` // [time, pnl, side(+1 buy entry / -1 exit)]
}

func nextStake(mm string, base, cur float64, won bool) float64 {
	switch mm {
	case "MARTINGALE":
		if won {
			return base
		}
		return math.Min(cur*2, base*16)
	case "ANTI_MARTINGALE":
		if won {
			return math.Min(cur*2, base*8)
		}
		return base
	}
	return base
}

func barSec(c []Candle) float64 {
	if len(c) < 2 {
		return 60
	}
	// median spacing is robust to overnight gaps
	d := []float64{}
	for i := 1; i < len(c) && i < 60; i++ {
		d = append(d, c[i][0]-c[i-1][0])
	}
	sortF(d)
	return d[len(d)/2] / 1000
}

func backtest(cfg RuleConfig, c []Candle, keepCurve bool) BTResult {
	prep := prepareFor(cfg.Template)
	var r BTResult
	if prep == nil || len(c) < 40 {
		return r
	}
	sg := prep(c, cfg.Params)
	sec := barSec(c)
	fees := func(qty, entry, exit float64) float64 {
		if cfg.Mode != "STOCK" || !cfg.Fees {
			return 0
		}
		return feeTotal(cfg.Code, "BUY", qty, entry) + feeTotal(cfg.Code, "SELL", qty, exit) + qty*((entry+exit)/2)*(spreadBps(cfg.Code)/1e4)
	}
	st := &RuleState{}
	stake, busyUntil, streak := cfg.Amount, 0.0, 0
	pnl, peak, gw, gl := 0.0, 0.0, 0.0, 0.0
	record := func(won bool, d, t, side float64) {
		if won {
			r.Wins++
			gw += d
		} else {
			r.Losses++
			gl -= d
		}
		if keepCurve {
			r.Fills = append(r.Fills, [3]float64{t, r2(d), side})
		}
		if won {
			streak = 0
		} else {
			streak++
		}
		if r.WouldStopAt == 0 && streak >= MAX_LOSS_STREAK {
			r.WouldStopAt = r.Wins + r.Losses
		}
	}
	invested := 0.0
	for i := 30; i < len(c); i++ {
		t := c[i][0] + sec*1000
		px := c[i][4]
		if cfg.Mode == "STOCK" && st.PosQty > 0 && st.EntryPrice != 0 {
			ch := (px - st.EntryPrice) / st.EntryPrice * 100
			if (cfg.SL > 0 && ch <= -cfg.SL) || (cfg.TP > 0 && ch >= cfg.TP) {
				d := (px-st.EntryPrice)*st.PosQty - fees(st.PosQty, st.EntryPrice, px)
				pnl += d
				record(d > 0, d, t, -1)
				st.PosQty, st.RefPrice, st.EntryPrice = 0, px, 0
			}
		}
		s := sg(i, st)
		if s != NONE {
			if cfg.Mode == "BINARY" {
				if t < busyUntil {
					goto mark
				}
				j := i + int(math.Ceil(cfg.Expiry/sec))
				if j < len(c) {
					strike, cl := px, c[j][4]
					if cl != strike {
						won := (s == BUY && cl > strike) || (s == SELL && cl < strike)
						d := -stake
						if won {
							d = stake * 0.85
						}
						pnl += d
						record(won, d, t, float64(s))
						stake = nextStake(cfg.MM, cfg.Amount, stake, won)
					}
				}
				busyUntil = t + cfg.Expiry*1000
				invested = math.Max(invested, stake)
			} else if s == BUY && (st.PosQty == 0 || cfg.Template == "dca") {
				if st.PosQty > 0 {
					st.EntryPrice = (st.EntryPrice*st.PosQty + px*cfg.Amount) / (st.PosQty + cfg.Amount)
				} else {
					st.EntryPrice = px
				}
				st.PosQty += cfg.Amount
				invested = math.Max(invested, st.EntryPrice*st.PosQty)
				if keepCurve {
					r.Fills = append(r.Fills, [3]float64{t, 0, 1})
				}
			} else if s == SELL && st.PosQty > 0 && cfg.Template != "dca" {
				d := (px-st.EntryPrice)*st.PosQty - fees(st.PosQty, st.EntryPrice, px)
				pnl += d
				record(d > 0, d, t, -1)
				st.PosQty, st.RefPrice, st.EntryPrice = 0, px, 0
			}
		}
	mark:
		peak = math.Max(peak, pnl)
		r.MaxDD = math.Max(r.MaxDD, peak-pnl)
		if keepCurve {
			r.Equity = append(r.Equity, [2]float64{t, r2(pnl)})
		}
	}
	r.Trades = r.Wins + r.Losses
	r.PnL = r2(pnl)
	if st.PosQty > 0 && st.EntryPrice != 0 {
		l := c[len(c)-1][4]
		r.OpenPnL = r2((l-st.EntryPrice)*st.PosQty - fees(st.PosQty, st.EntryPrice, l))
	}
	if r.Trades > 0 {
		r.WinRate = r2(float64(r.Wins) / float64(r.Trades) * 100)
	}
	if gl > 0 {
		r.PF = r2(gw / gl)
	} else if gw > 0 {
		r.PF = 99
	}
	if invested > 0 {
		r.ReturnPct = r2((pnl + r.OpenPnL) / invested * 100)
		r.MaxDD = r2(r.MaxDD / invested * 100)
	}
	return r
}

// ruleConfig turns a library rule into a backtest config for one instrument (combos.ts comboConfig).
func ruleConfig(rule *LibRule, code string, price float64) RuleConfig {
	p := PRESET_BY_ID[rule.Preset]
	cfg := RuleConfig{Template: rule.Template, Mode: p.Mode, Code: code, Params: P(rule.Params), Expiry: p.Expiry, MM: rule.MM, Fees: true}
	if p.SL != nil {
		cfg.SL = *p.SL
	}
	if p.TP != nil {
		cfg.TP = *p.TP
	}
	if cfg.MM == "" {
		cfg.MM = "FIXED"
	}
	if p.Mode == "BINARY" {
		cfg.Amount = 10
	} else {
		cfg.Amount = qtyFor(code, price)
		// Size so one position is ~US$1,000 notional: keeps fees realistic for cheap and pricey names.
		if price > 0 && !strings.HasPrefix(code, "MY.") {
			cfg.Amount = math.Max(1, math.Round(1000/price))
		}
	}
	return cfg
}

// tfForKtype maps a preset's candle type to the history we keep on disk.
func tfForKtype(k string) string {
	switch k {
	case "K_1M", "K_5M", "K_15M":
		return "5m"
	case "K_60M":
		return "60m"
	}
	return "1d"
}

// Score used for ranking (like combos.ts: edge × confidence, penalising thin samples and drawdown).
func scoreBT(r BTResult) float64 {
	if r.Trades < 3 {
		return -1e9
	}
	conf := math.Min(1, float64(r.Trades)/20)
	return r.ReturnPct*conf - r.MaxDD*0.3 + (r.WinRate-50)*0.05
}
