package main

import (
	"encoding/json"
	"fmt"
	"math"
	"os"
	"path/filepath"
	"sort"
	"strings"
	"sync"
	"time"
)

type Position struct {
	Code  string  `json:"code"`
	Qty   float64 `json:"qty"`
	Avg   float64 `json:"avg"`
	Price float64 `json:"price"`
	PnL   float64 `json:"pnl"`
	PnLPc float64 `json:"pnlPct"`
}

type Fill struct {
	Time  string  `json:"time"`
	Code  string  `json:"code"`
	Side  string  `json:"side"`
	Qty   float64 `json:"qty"`
	Price float64 `json:"price"`
	Fees  float64 `json:"fees"`
	By    string  `json:"by"` // manual | ai | chat
	Note  string  `json:"note,omitempty"`
}

// Account is a simulated moomoo-style paper account (USD-equivalent, fees per moomoo MY schedule).
// Nothing is ever sent to a broker. State persists in data/account.json.
type Account struct {
	mu    sync.Mutex
	path  string
	Start float64              `json:"start"`
	Cash  float64              `json:"cash"`
	Pos   map[string]*Position `json:"pos"`
	Fills []Fill               `json:"fills"`
}

func NewAccount(dataDir string, cash float64) *Account {
	a := &Account{path: filepath.Join(dataDir, "account.json"), Start: cash, Cash: cash, Pos: map[string]*Position{}}
	if b, err := os.ReadFile(a.path); err == nil {
		json.Unmarshal(b, a)
		if a.Pos == nil {
			a.Pos = map[string]*Position{}
		}
	}
	return a
}

func (a *Account) save() {
	b, _ := json.Marshal(a)
	os.WriteFile(a.path, b, 0o644)
}

func (a *Account) Reset() {
	a.mu.Lock()
	defer a.mu.Unlock()
	a.Cash, a.Pos, a.Fills = a.Start, map[string]*Position{}, nil
	a.save()
}

// fxToUSD converts instrument price units to the account currency (USD) for cash accounting.
func fxToUSD(code string) float64 {
	switch {
	case strings.HasPrefix(code, "MY."):
		return 1 / USDMYR
	case strings.HasPrefix(code, "HK."):
		return 1 / 7.8
	case code == "FX.USDJPY":
		return 1 / 149.0
	case code == "FX.USDMYR":
		return 1 / USDMYR
	}
	return 1
}

func (a *Account) Place(m *Market, code, side string, qty float64, by, note string) (Fill, error) {
	code, side = strings.ToUpper(strings.TrimSpace(code)), strings.ToUpper(side)
	if !strings.Contains(code, ".") {
		code = "US." + code
	}
	if qty <= 0 || math.IsNaN(qty) {
		return Fill{}, fmt.Errorf("qty must be > 0")
	}
	px, ok := m.Price(code)
	if !ok {
		return Fill{}, fmt.Errorf("unknown or unavailable symbol %s", code)
	}
	// Executable price: buys at the ask, sells at the bid (costs.ts spread model).
	half := px * spreadBps(code) / 2e4
	if side == "BUY" {
		px += half
	} else {
		px -= half
	}
	fee := feeTotal(code, side, qty, px)
	fx := fxToUSD(code)
	a.mu.Lock()
	defer a.mu.Unlock()
	p := a.Pos[code]
	switch side {
	case "BUY":
		cost := (qty*px + fee) * fx
		if cost > a.Cash {
			return Fill{}, fmt.Errorf("insufficient cash: need $%.2f, have $%.2f", cost, a.Cash)
		}
		if p == nil {
			p = &Position{Code: code}
			a.Pos[code] = p
		}
		p.Avg = (p.Avg*p.Qty + px*qty) / (p.Qty + qty)
		p.Qty += qty
		a.Cash -= cost
	case "SELL":
		if p == nil || p.Qty < qty-1e-9 {
			have := 0.0
			if p != nil {
				have = p.Qty
			}
			return Fill{}, fmt.Errorf("not enough shares of %s (have %g, long-only demo)", code, have)
		}
		p.Qty -= qty
		a.Cash += (qty*px - fee) * fx
		if p.Qty <= 1e-9 {
			delete(a.Pos, code)
		}
	default:
		return Fill{}, fmt.Errorf("side must be BUY or SELL")
	}
	f := Fill{time.Now().Format("01-02 15:04:05"), code, side, qty, r2(px), fee, by, note}
	a.Fills = append([]Fill{f}, a.Fills...)
	if len(a.Fills) > 500 {
		a.Fills = a.Fills[:500]
	}
	a.save()
	return f, nil
}

type Snapshot struct {
	Cash      float64    `json:"cash"`
	Equity    float64    `json:"equity"`
	PnL       float64    `json:"pnl"`
	PnLPct    float64    `json:"pnlPct"`
	Positions []Position `json:"positions"`
	Fills     []Fill     `json:"fills"`
}

func (a *Account) Snapshot(m *Market, fills int) Snapshot {
	a.mu.Lock()
	pos := make([]Position, 0, len(a.Pos))
	for _, p := range a.Pos {
		pos = append(pos, *p)
	}
	cash, start := a.Cash, a.Start
	fl := a.Fills
	if len(fl) > fills {
		fl = fl[:fills]
	}
	fl = append([]Fill(nil), fl...)
	a.mu.Unlock()
	eq := cash
	for i := range pos {
		p := &pos[i]
		px, ok := m.Price(p.Code)
		if !ok {
			px = p.Avg
		}
		p.Price, p.Avg = r2(px), r2(p.Avg)
		p.PnL = r2((px - p.Avg) * p.Qty * fxToUSD(p.Code))
		if p.Avg > 0 {
			p.PnLPc = r2((px/p.Avg - 1) * 100)
		}
		eq += px * p.Qty * fxToUSD(p.Code)
	}
	sort.Slice(pos, func(i, j int) bool { return pos[i].Code < pos[j].Code })
	return Snapshot{r2(cash), r2(eq), r2(eq - start), r2((eq/start - 1) * 100), pos, fl}
}
