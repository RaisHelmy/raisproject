package main

// Port of the `prepare` functions in raistrade/src/shared/strategies.ts. Metadata (names,
// params, modes) comes from library/meta.json; this file holds only the signal logic.

import (
	"math"
	"strings"
)

type Signal int

const (
	NONE Signal = 0
	BUY  Signal = 1
	SELL Signal = -1
)

func (s Signal) String() string {
	switch s {
	case BUY:
		return "BUY"
	case SELL:
		return "SELL"
	}
	return ""
}

type RuleState struct {
	PosQty     float64
	EntryPrice float64 // 0 = none
	RefPrice   float64 // 0 = none
}

type P map[string]float64

func (p P) i(k string) int { return int(p[k]) }

type SigFn func(i int, s *RuleState) Signal
type Prepare func(c []Candle, p P) SigFn

func sig(buy, sell bool) Signal {
	if buy {
		return BUY
	}
	if sell {
		return SELL
	}
	return NONE
}

type series struct{ o, h, l, c, v []float64 }

func cols(c []Candle) series {
	n := len(c)
	s := series{make([]float64, n), make([]float64, n), make([]float64, n), make([]float64, n), make([]float64, n)}
	for i, x := range c {
		s.o[i], s.h[i], s.l[i], s.c[i], s.v[i] = x[1], x[2], x[3], x[4], x[5]
	}
	return s
}

func mapS(n int, f func(i int) float64) []float64 {
	o := make([]float64, n)
	for i := range o {
		o[i] = f(i)
	}
	return o
}

type maFn func([]float64, int) []float64

func maCrossOf(fn maFn) Prepare {
	return func(c []Candle, p P) SigFn {
		v := cols(c).c
		f, s := fn(v, p.i("fast")), fn(v, p.i("slow"))
		return func(i int, _ *RuleState) Signal { return sig(crossUp(f, s, i), crossDown(f, s, i)) }
	}
}

func priceMa(fn maFn) Prepare {
	return func(c []Candle, p P) SigFn {
		v := cols(c).c
		m := fn(v, p.i("period"))
		return func(i int, _ *RuleState) Signal { return sig(crossUp(v, m, i), crossDown(v, m, i)) }
	}
}

var BASE_PREPARE = map[string]Prepare{
	"sma_cross":    maCrossOf(SMA),
	"ema_cross":    maCrossOf(EMA),
	"golden_cross": maCrossOf(SMA),
	"macd_cross": func(c []Candle, p P) SigFn {
		line, sg, _ := MACD(cols(c).c, p.i("fast"), p.i("slow"), p.i("signal"))
		return func(i int, _ *RuleState) Signal { return sig(crossUp(line, sg, i), crossDown(line, sg, i)) }
	},
	"rsi_reversal": func(c []Candle, p P) SigFn {
		r := RSI(cols(c).c, p.i("period"))
		return func(i int, _ *RuleState) Signal {
			return sig(crossUpN(r, p["oversold"], i), crossDownN(r, p["overbought"], i))
		}
	},
	"stoch_cross": func(c []Candle, p P) SigFn {
		s := cols(c)
		k, d := STOCH(s.h, s.l, s.c, p.i("k"), p.i("d"))
		return func(i int, _ *RuleState) Signal {
			return sig(crossUp(k, d, i) && k[i] < p["oversold"]+10, crossDown(k, d, i) && k[i] > p["overbought"]-10)
		}
	},
	"bb_reversion": func(c []Candle, p P) SigFn {
		v := cols(c).c
		_, up, lo := BOLL(v, p.i("period"), p["mult"])
		return func(i int, _ *RuleState) Signal { return sig(crossUp(v, lo, i), crossDown(v, up, i)) }
	},
	"bb_breakout": func(c []Candle, p P) SigFn {
		v := cols(c).c
		_, up, lo := BOLL(v, p.i("period"), p["mult"])
		return func(i int, _ *RuleState) Signal { return sig(crossUp(v, up, i), crossDown(v, lo, i)) }
	},
	"donchian": func(c []Candle, p P) SigFn {
		s := cols(c)
		hh, ll := HIGHEST(s.h, p.i("period")), LOWEST(s.l, p.i("period"))
		return func(i int, _ *RuleState) Signal { return sig(s.c[i] > at(hh, i-1), s.c[i] < at(ll, i-1)) }
	},
	"supertrend": func(c []Candle, p P) SigFn {
		s := cols(c)
		d := SUPERTREND(s.h, s.l, s.c, p.i("period"), p["mult"])
		return func(i int, _ *RuleState) Signal {
			return sig(at(d, i-1) == -1 && d[i] == 1, at(d, i-1) == 1 && d[i] == -1)
		}
	},
	"roc_momentum": func(c []Candle, p P) SigFn {
		v := cols(c).c
		n := p.i("period")
		roc := mapS(len(v), func(i int) float64 {
			if i < n {
				return NaN
			}
			return (v[i] - v[i-n]) / v[i-n] * 100
		})
		return func(i int, _ *RuleState) Signal {
			return sig(crossUpN(roc, p["threshold"], i), crossDownN(roc, -p["threshold"], i))
		}
	},
	"zscore": func(c []Candle, p P) SigFn {
		v := cols(c).c
		m, sd := SMA(v, p.i("period")), STDEV(v, p.i("period"))
		z := mapS(len(v), func(i int) float64 {
			if truthy(sd[i]) {
				return (v[i] - m[i]) / sd[i]
			}
			return 0
		})
		return func(i int, _ *RuleState) Signal { return sig(crossDownN(z, -p["entry"], i), crossUpN(z, p["entry"], i)) }
	},
	"ema_rsi": func(c []Candle, p P) SigFn {
		v := cols(c).c
		e, r := EMA(v, p.i("trend")), RSI(v, p.i("period"))
		return func(i int, _ *RuleState) Signal {
			return sig(v[i] > e[i] && crossUpN(r, p["pull"], i), v[i] < e[i] && crossDownN(r, 100-p["pull"], i))
		}
	},
	"williams_r": func(c []Candle, p P) SigFn {
		s := cols(c)
		hh, ll := HIGHEST(s.h, p.i("period")), LOWEST(s.l, p.i("period"))
		w := mapS(len(s.c), func(i int) float64 {
			if hh[i] == ll[i] {
				return -50
			}
			return (hh[i] - s.c[i]) / (hh[i] - ll[i]) * -100
		})
		return func(i int, _ *RuleState) Signal {
			return sig(crossUpN(w, -100+p["zone"], i), crossDownN(w, -p["zone"], i))
		}
	},
	"cci_reversion": func(c []Candle, p P) SigFn {
		s := cols(c)
		n := p.i("period")
		tp := mapS(len(c), func(i int) float64 { return (s.h[i] + s.l[i] + s.c[i]) / 3 })
		m := SMA(tp, n)
		cci := mapS(len(tp), func(i int) float64 {
			if i < n-1 {
				return NaN
			}
			md := 0.0
			for j := i - n + 1; j <= i; j++ {
				md += math.Abs(tp[j] - m[i])
			}
			md /= float64(n)
			if truthy(md) {
				return (tp[i] - m[i]) / (0.015 * md)
			}
			return 0
		})
		return func(i int, _ *RuleState) Signal { return sig(crossUpN(cci, -p["level"], i), crossDownN(cci, p["level"], i)) }
	},
	"keltner": func(c []Candle, p P) SigFn {
		s := cols(c)
		e, a := EMA(s.c, p.i("period")), ATR(s.h, s.l, s.c, p.i("period"))
		up := mapS(len(e), func(i int) float64 { return e[i] + p["mult"]*a[i] })
		dn := mapS(len(e), func(i int) float64 { return e[i] - p["mult"]*a[i] })
		return func(i int, _ *RuleState) Signal { return sig(crossUp(s.c, up, i), crossDown(s.c, dn, i)) }
	},
	"triple_ema": func(c []Candle, p P) SigFn {
		v := cols(c).c
		f, m, s := EMA(v, p.i("fast")), EMA(v, p.i("mid")), EMA(v, p.i("slow"))
		st := mapS(len(v), func(i int) float64 {
			if f[i] > m[i] && m[i] > s[i] {
				return 1
			}
			if f[i] < m[i] && m[i] < s[i] {
				return -1
			}
			return 0
		})
		return func(i int, _ *RuleState) Signal {
			return sig(st[i] == 1 && at(st, i-1) != 1, st[i] == -1 && at(st, i-1) != -1)
		}
	},
	"rsi2": func(c []Candle, p P) SigFn {
		v := cols(c).c
		t, r := SMA(v, p.i("trend")), RSI(v, 2)
		return func(i int, _ *RuleState) Signal {
			return sig(v[i] > t[i] && crossDownN(r, p["low"], i), v[i] < t[i] && crossUpN(r, 100-p["low"], i))
		}
	},
	"price_level": func(c []Candle, p P) SigFn {
		v := cols(c).c
		return func(i int, _ *RuleState) Signal {
			return sig(p["buy_below"] > 0 && v[i] <= p["buy_below"], p["sell_above"] > 0 && v[i] >= p["sell_above"])
		}
	},
	"dca": func(c []Candle, p P) SigFn {
		step := 1.0
		if len(c) > 1 {
			step = c[1][0] - c[0][0]
		}
		if step == 0 {
			step = 1
		}
		return func(i int, _ *RuleState) Signal {
			return sig(math.Mod(math.Floor(c[i][0]/step), p["every"]) == 0, false)
		}
	},
	"grid": func(c []Candle, p P) SigFn {
		return func(i int, s *RuleState) Signal {
			px := c[i][4]
			if s.PosQty > 0 && s.EntryPrice != 0 {
				return sig(false, px >= s.EntryPrice*(1+p["step"]/100))
			}
			ref := s.RefPrice
			if ref == 0 {
				ref = c[max(0, i-1)][4]
			}
			return sig(px <= ref*(1-p["step"]/100), false)
		}
	},

	// ---- EXTRA ----
	"wma_cross":  maCrossOf(WMA),
	"dema_cross": maCrossOf(DEMA),
	"tema_cross": maCrossOf(TEMA),
	"hma_cross":  maCrossOf(HMA),
	"price_sma":  priceMa(SMA),
	"price_ema":  priceMa(EMA),
	"hma_slope": func(c []Candle, p P) SigFn {
		h := HMA(cols(c).c, p.i("period"))
		return func(i int, _ *RuleState) Signal {
			return sig(h[i] > at(h, i-1) && at(h, i-1) <= at(h, i-2), h[i] < at(h, i-1) && at(h, i-1) >= at(h, i-2))
		}
	},
	"linreg_slope": func(c []Candle, p P) SigFn {
		s := LINREG_SLOPE(cols(c).c, p.i("period"))
		return func(i int, _ *RuleState) Signal { return sig(crossUpN(s, 0, i), crossDownN(s, 0, i)) }
	},
	"aroon": func(c []Candle, p P) SigFn {
		s := cols(c)
		n := p.i("period")
		up := mapS(len(c), func(i int) float64 {
			if i < n {
				return NaN
			}
			k := 0
			for j := 1; j <= n; j++ {
				if s.h[i-j] > s.h[i-k] {
					k = j
				}
			}
			return float64(n-k) / float64(n) * 100
		})
		dn := mapS(len(c), func(i int) float64 {
			if i < n {
				return NaN
			}
			k := 0
			for j := 1; j <= n; j++ {
				if s.l[i-j] < s.l[i-k] {
					k = j
				}
			}
			return float64(n-k) / float64(n) * 100
		})
		return func(i int, _ *RuleState) Signal { return sig(crossUp(up, dn, i), crossDown(up, dn, i)) }
	},
	"adx_di": func(c []Candle, p P) SigFn {
		s := cols(c)
		plus, minus, adx := DMI(s.h, s.l, s.c, p.i("period"))
		return func(i int, _ *RuleState) Signal {
			return sig(adx[i] > p["adx"] && crossUp(plus, minus, i), adx[i] > p["adx"] && crossDown(plus, minus, i))
		}
	},
	"psar": func(c []Candle, p P) SigFn {
		s := cols(c)
		d := PSAR(s.h, s.l, p["step"], p["max"])
		return func(i int, _ *RuleState) Signal {
			return sig(at(d, i-1) == -1 && d[i] == 1, at(d, i-1) == 1 && d[i] == -1)
		}
	},
	"ichimoku_tk": func(c []Candle, p P) SigFn {
		s := cols(c)
		mid := func(n int) []float64 {
			hh, ll := HIGHEST(s.h, n), LOWEST(s.l, n)
			return mapS(len(hh), func(i int) float64 { return (hh[i] + ll[i]) / 2 })
		}
		t, k := mid(p.i("tenkan")), mid(p.i("kijun"))
		return func(i int, _ *RuleState) Signal { return sig(crossUp(t, k, i), crossDown(t, k, i)) }
	},
	"vortex": func(c []Candle, p P) SigFn {
		s := cols(c)
		n := p.i("period")
		vp := mapS(len(c), func(i int) float64 {
			if i == 0 {
				return 0
			}
			return math.Abs(s.h[i] - s.l[i-1])
		})
		vm := mapS(len(c), func(i int) float64 {
			if i == 0 {
				return 0
			}
			return math.Abs(s.l[i] - s.h[i-1])
		})
		tr := mapS(len(c), func(i int) float64 {
			if i == 0 {
				return s.h[0] - s.l[0]
			}
			return math.Max(s.h[i]-s.l[i], math.Max(math.Abs(s.h[i]-s.c[i-1]), math.Abs(s.l[i]-s.c[i-1])))
		})
		sp, sm, st := SMA(vp, n), SMA(vm, n), SMA(tr, n)
		a := mapS(len(c), func(i int) float64 { return sp[i] / st[i] })
		b := mapS(len(c), func(i int) float64 { return sm[i] / st[i] })
		return func(i int, _ *RuleState) Signal { return sig(crossUp(a, b, i), crossDown(a, b, i)) }
	},
	"heikin_ashi": func(c []Candle, p P) SigFn {
		hc := mapS(len(c), func(i int) float64 { return (c[i][1] + c[i][2] + c[i][3] + c[i][4]) / 4 })
		ho := make([]float64, len(c))
		for i := range c {
			if i == 0 {
				ho[i] = (c[i][1] + c[i][4]) / 2
			} else {
				ho[i] = (ho[i-1] + hc[i-1]) / 2
			}
		}
		g := mapS(len(c), func(i int) float64 {
			if hc[i] > ho[i] {
				return 1
			}
			return -1
		})
		cf := p.i("confirm")
		run := func(i int, d float64) bool {
			for j := 0; j < cf; j++ {
				if at(g, i-j) != d {
					return false
				}
			}
			return at(g, i-cf) == -d
		}
		return func(i int, _ *RuleState) Signal { return sig(run(i, 1), run(i, -1)) }
	},
	"trix": func(c []Candle, p P) SigFn {
		n := p.i("period")
		e3 := emaNaN(emaNaN(EMA(cols(c).c, n), n), n)
		t := mapS(len(c), func(i int) float64 {
			if i == 0 {
				return NaN
			}
			return (e3[i] - e3[i-1]) / e3[i-1] * 10000
		})
		return func(i int, _ *RuleState) Signal { return sig(crossUpN(t, 0, i), crossDownN(t, 0, i)) }
	},
	"awesome": func(c []Candle, p P) SigFn {
		m := mapS(len(c), func(i int) float64 { return (c[i][2] + c[i][3]) / 2 })
		f, s := SMA(m, p.i("fast")), SMA(m, p.i("slow"))
		ao := mapS(len(c), func(i int) float64 { return f[i] - s[i] })
		return func(i int, _ *RuleState) Signal { return sig(crossUpN(ao, 0, i), crossDownN(ao, 0, i)) }
	},
	"ppo_hist": func(c []Candle, p P) SigFn {
		v := cols(c).c
		f, s := EMA(v, p.i("fast")), EMA(v, p.i("slow"))
		ppo := mapS(len(v), func(i int) float64 { return (f[i] - s[i]) / s[i] * 100 })
		sg := emaNaN(ppo, p.i("signal"))
		h := mapS(len(v), func(i int) float64 { return ppo[i] - sg[i] })
		return func(i int, _ *RuleState) Signal { return sig(crossUpN(h, 0, i), crossDownN(h, 0, i)) }
	},
	"cmo": func(c []Candle, p P) SigFn {
		v := cols(c).c
		n := p.i("period")
		m := mapS(len(v), func(i int) float64 {
			if i < n {
				return NaN
			}
			u, d := 0.0, 0.0
			for j := i - n + 1; j <= i; j++ {
				x := v[j] - v[j-1]
				if x > 0 {
					u += x
				} else {
					d -= x
				}
			}
			if truthy(u + d) {
				return (u - d) / (u + d) * 100
			}
			return 0
		})
		return func(i int, _ *RuleState) Signal { return sig(crossUpN(m, -p["level"], i), crossDownN(m, p["level"], i)) }
	},
	"ultimate": func(c []Candle, p P) SigFn {
		s := cols(c)
		v, h, l := s.c, s.h, s.l
		bp := mapS(len(v), func(i int) float64 {
			if i == 0 {
				return 0
			}
			return v[i] - math.Min(l[i], v[i-1])
		})
		tr := mapS(len(v), func(i int) float64 {
			if i == 0 {
				return 1
			}
			return math.Max(h[i], v[i-1]) - math.Min(l[i], v[i-1])
		})
		avg := func(n int) []float64 {
			a, b := SMA(bp, n), SMA(tr, n)
			return mapS(len(a), func(i int) float64 { return a[i] / b[i] })
		}
		a7, a14, a28 := avg(7), avg(14), avg(28)
		uo := mapS(len(v), func(i int) float64 { return 100 * (4*a7[i] + 2*a14[i] + a28[i]) / 7 })
		return func(i int, _ *RuleState) Signal { return sig(crossUpN(uo, p["low"], i), crossDownN(uo, 100-p["low"], i)) }
	},
	"elder_ray": func(c []Candle, p P) SigFn {
		s := cols(c)
		e := EMA(s.c, p.i("period"))
		bull := mapS(len(c), func(i int) float64 { return s.h[i] - e[i] })
		bear := mapS(len(c), func(i int) float64 { return s.l[i] - e[i] })
		return func(i int, _ *RuleState) Signal {
			return sig(e[i] > at(e, i-1) && bear[i] < 0 && bear[i] > at(bear, i-1), e[i] < at(e, i-1) && bull[i] > 0 && bull[i] < at(bull, i-1))
		}
	},
	"obv_trend": func(c []Candle, p P) SigFn {
		s := cols(c)
		obv := make([]float64, len(c))
		for i := range c {
			if i == 0 {
				continue
			}
			d := 0.0
			if s.c[i] > s.c[i-1] {
				d = s.v[i]
			} else if s.c[i] < s.c[i-1] {
				d = -s.v[i]
			}
			obv[i] = obv[i-1] + d
		}
		e := EMA(obv, p.i("period"))
		return func(i int, _ *RuleState) Signal { return sig(crossUp(obv, e, i), crossDown(obv, e, i)) }
	},
	"mfi": func(c []Candle, p P) SigFn {
		s := cols(c)
		n := p.i("period")
		tp := mapS(len(c), func(i int) float64 { return (s.h[i] + s.l[i] + s.c[i]) / 3 })
		m := mapS(len(c), func(i int) float64 {
			if i < n {
				return NaN
			}
			u, d := 0.0, 0.0
			for j := i - n + 1; j <= i; j++ {
				f := tp[j] * s.v[j]
				if tp[j] > tp[j-1] {
					u += f
				} else {
					d += f
				}
			}
			if truthy(d) {
				return 100 - 100/(1+u/d)
			}
			return 100
		})
		return func(i int, _ *RuleState) Signal { return sig(crossUpN(m, p["low"], i), crossDownN(m, 100-p["low"], i)) }
	},
	"vwap_revert": func(c []Candle, p P) SigFn {
		s := cols(c)
		tp := mapS(len(c), func(i int) float64 { return (s.h[i] + s.l[i] + s.c[i]) / 3 })
		pv := mapS(len(c), func(i int) float64 { return tp[i] * s.v[i] })
		a, b := SMA(pv, p.i("period")), SMA(s.v, p.i("period"))
		d := mapS(len(c), func(i int) float64 { return (s.c[i] - a[i]/b[i]) / (a[i] / b[i]) * 100 })
		return func(i int, _ *RuleState) Signal { return sig(crossUpN(d, -p["dev"], i), crossDownN(d, p["dev"], i)) }
	},
	"envelope": func(c []Candle, p P) SigFn {
		v := cols(c).c
		m := SMA(v, p.i("period"))
		up := mapS(len(v), func(i int) float64 { return m[i] * (1 + p["pct"]/100) })
		dn := mapS(len(v), func(i int) float64 { return m[i] * (1 - p["pct"]/100) })
		return func(i int, _ *RuleState) Signal { return sig(crossUp(v, dn, i), crossDown(v, up, i)) }
	},
	"pct_rank": func(c []Candle, p P) SigFn {
		v := cols(c).c
		n := p.i("period")
		r := mapS(len(v), func(i int) float64 {
			if i < n {
				return NaN
			}
			k := 0
			for j := i - n; j < i; j++ {
				if v[j] < v[i] {
					k++
				}
			}
			return float64(k) / float64(n) * 100
		})
		return func(i int, _ *RuleState) Signal { return sig(crossUpN(r, p["edge"], i), crossDownN(r, 100-p["edge"], i)) }
	},
	"dpo": func(c []Candle, p P) SigFn {
		v := cols(c).c
		n := p.i("period")
		m := SMA(v, n)
		sh := int(math.Floor(p["period"]/2)) + 1
		d := mapS(len(v), func(i int) float64 {
			if i >= sh {
				return v[i] - m[i-sh]
			}
			return NaN
		})
		z := mapS(len(v), func(i int) float64 {
			if isNaN(d[i]) {
				return 0
			}
			return d[i]
		})
		sd := STDEV(z, n)
		neg := mapS(len(v), func(i int) float64 { return -sd[i] })
		return func(i int, _ *RuleState) Signal {
			// TS passes a scalar threshold (sd[i]) to crossUp/crossDown.
			return sig(crossUpN(d, neg[i], i), crossDownN(d, sd[i], i))
		}
	},
	"squeeze": func(c []Candle, p P) SigFn {
		s := cols(c)
		n := p.i("period")
		mid, up, lo := BOLL(s.c, n, 2)
		e, a := EMA(s.c, n), ATR(s.h, s.l, s.c, n)
		sq := make([]bool, len(c))
		for i := range c {
			sq[i] = up[i] < e[i]+1.5*a[i] && lo[i] > e[i]-1.5*a[i]
		}
		return func(i int, _ *RuleState) Signal {
			rel := i > 0 && sq[i-1] && !sq[i]
			return sig(rel && s.c[i] > mid[i], rel && s.c[i] < mid[i])
		}
	},
	"atr_breakout": func(c []Candle, p P) SigFn {
		s := cols(c)
		a := ATR(s.h, s.l, s.c, p.i("period"))
		return func(i int, _ *RuleState) Signal {
			return sig(s.c[i]-at(s.c, i-1) > p["k"]*at(a, i-1), at(s.c, i-1)-s.c[i] > p["k"]*at(a, i-1))
		}
	},
	"chandelier": func(c []Candle, p P) SigFn {
		s := cols(c)
		n := p.i("period")
		a, hh, ll := ATR(s.h, s.l, s.c, n), HIGHEST(s.h, n), LOWEST(s.l, n)
		ls := mapS(len(c), func(i int) float64 { return hh[i] - p["k"]*a[i] })
		ss := mapS(len(c), func(i int) float64 { return ll[i] + p["k"]*a[i] })
		return func(i int, _ *RuleState) Signal { return sig(crossUp(s.c, ss, i), crossDown(s.c, ls, i)) }
	},
	"nr7": func(c []Candle, p P) SigFn {
		n := p.i("period")
		rg := mapS(len(c), func(i int) float64 { return c[i][2] - c[i][3] })
		nr := make([]bool, len(c))
		for i := range c {
			if i < n {
				continue
			}
			ok := true
			for j := i - n + 1; j < i; j++ {
				if rg[j] <= rg[i] {
					ok = false
					break
				}
			}
			nr[i] = ok
		}
		return func(i int, _ *RuleState) Signal {
			if i < 1 {
				return NONE
			}
			return sig(nr[i-1] && c[i][4] > c[i-1][2], nr[i-1] && c[i][4] < c[i-1][3])
		}
	},
	"inside_bar": func(c []Candle, p P) SigFn {
		return func(i int, _ *RuleState) Signal {
			if i < 2 {
				return NONE
			}
			m, ib, x := c[i-2], c[i-1], c[i]
			inside := ib[2] <= m[2] && ib[3] >= m[3]
			return sig(inside && x[4] > m[2], inside && x[4] < m[3])
		}
	},
	"range_break": func(c []Candle, p P) SigFn {
		s := cols(c)
		hh, ll := HIGHEST(s.h, p.i("period")), LOWEST(s.l, p.i("period"))
		return func(i int, _ *RuleState) Signal {
			q := (at(hh, i-1)-at(ll, i-1))/at(s.c, i-1)*100 < p["quiet"]
			return sig(q && s.c[i] > at(hh, i-1), q && s.c[i] < at(ll, i-1))
		}
	},
	"engulfing": func(c []Candle, p P) SigFn {
		return func(i int, _ *RuleState) Signal {
			if i < 1 {
				return NONE
			}
			a, b := c[i-1], c[i]
			return sig(a[4] < a[1] && b[4] > b[1] && b[4] >= a[1] && b[1] <= a[4], a[4] > a[1] && b[4] < b[1] && b[4] <= a[1] && b[1] >= a[4])
		}
	},
	"pin_bar": func(c []Candle, p P) SigFn {
		return func(i int, _ *RuleState) Signal {
			o, h, l, cl := c[i][1], c[i][2], c[i][3], c[i][4]
			body := math.Max(math.Abs(cl-o), (h-l)*0.05)
			lo, up := math.Min(o, cl)-l, h-math.Max(o, cl)
			return sig(lo > p["wick"]*body && up < body, up > p["wick"]*body && lo < body)
		}
	},
	"three_bar": func(c []Candle, p P) SigFn {
		return func(i int, _ *RuleState) Signal {
			up, dn := true, true
			for j := 0; j < p.i("bars"); j++ {
				if i-j < 0 {
					return NONE
				}
				x := c[i-j]
				if i-j-1 < 0 {
					// TS would throw reading c[-1]; the backtest starts at bar 30 so this never happens there.
					return NONE
				}
				prev := c[i-j-1][4]
				up = up && x[4] > x[1] && x[4] > prev
				dn = dn && x[4] < x[1] && x[4] < prev
			}
			return sig(up, dn)
		}
	},
	"doji_reversal": func(c []Candle, p P) SigFn {
		return func(i int, _ *RuleState) Signal {
			if i < 1 {
				return NONE
			}
			d, x := c[i-1], c[i]
			if math.Abs(d[4]-d[1]) > (d[2]-d[3])*0.1 {
				return NONE
			}
			bi := i - 1 - p.i("trend")
			if bi < 0 {
				return NONE
			}
			before := c[bi]
			return sig(d[4] < before[4] && x[4] > d[2], d[4] > before[4] && x[4] < d[3])
		}
	},
}

// prepareFor resolves a template id, including the __trend / __vol / __fade variants and
// AI-generated skills (ai:<id>).
func prepareFor(id string) Prepare {
	if strings.HasPrefix(id, "ai:") {
		return aiSkillPrepare(id)
	}
	base, suf, _ := strings.Cut(id, "__")
	bp := BASE_PREPARE[base]
	if bp == nil {
		return nil
	}
	switch suf {
	case "":
		return bp
	case "trend":
		return func(c []Candle, p P) SigFn {
			s := bp(c, p)
			v := cols(c).c
			e := EMA(v, p.i("filter"))
			return func(i int, st *RuleState) Signal {
				x := s(i, st)
				if (x == BUY && v[i] > e[i]) || (x == SELL && v[i] < e[i]) {
					return x
				}
				return NONE
			}
		}
	case "vol":
		return func(c []Candle, p P) SigFn {
			s := bp(c, p)
			cs := cols(c)
			a := ATR(cs.h, cs.l, cs.c, p.i("filter"))
			z := mapS(len(a), func(i int) float64 {
				if isNaN(a[i]) {
					return 0
				}
				return a[i]
			})
			am := SMA(z, 50)
			return func(i int, st *RuleState) Signal {
				x := s(i, st)
				if x != NONE && a[i] >= am[i] {
					return x
				}
				return NONE
			}
		}
	case "fade":
		return func(c []Candle, p P) SigFn {
			s := bp(c, p)
			return func(i int, st *RuleState) Signal { return -s(i, st) }
		}
	}
	return nil
}
