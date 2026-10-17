package main

import (
	"encoding/json"
	"math"
	"os"
	"testing"
)

// Catalogue must match the deployed TS library rule-for-rule.
func TestCatalogMatchesTS(t *testing.T) {
	if n := catalogSize(); n != META.Check.CatalogSize {
		t.Fatalf("catalog size %d, TS %d", n, META.Check.CatalogSize)
	}
	lib := library()
	if len(lib) != len(META.Check.Library) {
		t.Fatalf("library %d, TS %d", len(lib), len(META.Check.Library))
	}
	for i, id := range META.Check.Library {
		if lib[i].ID != id {
			t.Fatalf("library[%d] = %s, TS %s", i, lib[i].ID, id)
		}
	}
	idx := []int{0, 1, 777, 12345, 99999, 500000, META.Check.CatalogSize - 1}
	for k, s := range META.Check.Sample {
		r := catalogAt(idx[k])
		if r.ID != s.ID || r.Name != s.Name {
			t.Fatalf("catalog[%d] = %s %q, TS %s %q", idx[k], r.ID, r.Name, s.ID, s.Name)
		}
	}
}

// Signals must match the deployed TS backtest on the same real candles (tools/parity.ts).
func TestSignalParity(t *testing.T) {
	c, err := loadCandles("library/parity_candles.csv.gz")
	if err != nil {
		t.Skip("no parity candles")
	}
	b, _ := os.ReadFile("library/parity.json")
	var want []struct {
		ID     string  `json:"id"`
		Trades int     `json:"trades"`
		Wins   int     `json:"wins"`
		PnL    float64 `json:"pnl"`
	}
	json.Unmarshal(b, &want)
	bad := 0
	for _, w := range want {
		r := ruleByID(w.ID)
		cfg := RuleConfig{Template: r.Template, Mode: "STOCK", Code: "US.AAPL", Params: P(r.Params), Amount: 10, SL: 1, TP: 2}
		got := backtest(cfg, c, false)
		if got.Trades != w.Trades || got.Wins != w.Wins || math.Abs(got.PnL-w.PnL) > 0.02 {
			bad++
			t.Errorf("%s: go trades=%d wins=%d pnl=%.2f, ts trades=%d wins=%d pnl=%.2f", w.ID, got.Trades, got.Wins, got.PnL, w.Trades, w.Wins, w.PnL)
		}
	}
	t.Logf("%d/%d rules match", len(want)-bad, len(want))
}
