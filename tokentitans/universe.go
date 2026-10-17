package main

import (
	_ "embed"
	"encoding/json"
	"os"
	"path/filepath"
	"sort"
	"strings"
	"sync"
)

// meta.json is dumped from the deployed RaisTrade TS code (tools/dump_meta.ts): the same 100
// templates, presets and base universe, so the Go catalogue matches rule-for-rule.
//
//go:embed library/meta.json
var metaJSON []byte

type Instrument struct {
	Code   string `json:"code"`
	Name   string `json:"name"`
	Cls    string `json:"cls"`
	Lot    float64 `json:"lot"`
	Board  string `json:"board"`
	Sector string `json:"sector,omitempty"`
}

type metaFile struct {
	Templates []TemplateMeta `json:"templates"`
	Presets   []Preset       `json:"presets"`
	Goals     []Goal         `json:"goals"`
	Universe  []Instrument   `json:"universe"`
	Check     struct {
		CatalogSize int       `json:"catalogSize"`
		Library     []string  `json:"library"`
		Sample      []LibRule `json:"sample"`
	} `json:"check"`
}

var META = func() (m metaFile) {
	if err := json.Unmarshal(metaJSON, &m); err != nil {
		panic(err)
	}
	return
}()

var (
	uniMu    sync.RWMutex
	UNIVERSE []Instrument
	BY_CODE  = map[string]*Instrument{}
)

func init() {
	setUniverse(META.Universe)
}

func setUniverse(list []Instrument) {
	uniMu.Lock()
	defer uniMu.Unlock()
	seen := map[string]bool{}
	UNIVERSE = nil
	for _, i := range list {
		if seen[i.Code] {
			continue
		}
		seen[i.Code] = true
		UNIVERSE = append(UNIVERSE, i)
	}
	BY_CODE = map[string]*Instrument{}
	for k := range UNIVERSE {
		BY_CODE[UNIVERSE[k].Code] = &UNIVERSE[k]
	}
}

func instrument(code string) *Instrument {
	uniMu.RLock()
	defer uniMu.RUnlock()
	return BY_CODE[code]
}

func universe() []Instrument {
	uniMu.RLock()
	defer uniMu.RUnlock()
	return UNIVERSE
}

// loadUniverseFile merges data/universe.json (written by `fetch`) over the embedded base list.
func loadUniverseFile(dataDir string) {
	b, err := os.ReadFile(filepath.Join(dataDir, "universe.json"))
	if err != nil {
		return
	}
	var extra []Instrument
	if json.Unmarshal(b, &extra) == nil {
		setUniverse(append(append([]Instrument{}, META.Universe...), extra...))
	}
}

var yahooSpecial = map[string]string{
	"MY.MAYBANK": "1155.KL", "IDX.SPX": "^GSPC", "CM.XAUUSD": "GC=F", "CM.WTI": "CL=F",
	"CC.BTCUSD": "BTC-USD", "CC.ETHUSD": "ETH-USD",
}

// yahooSymbol maps a moomoo-style code to its Yahoo Finance ticker.
func yahooSymbol(code string) string {
	if s, ok := yahooSpecial[code]; ok {
		return s
	}
	mk, sym, _ := strings.Cut(code, ".")
	switch mk {
	case "US":
		return strings.ReplaceAll(sym, ".", "-")
	case "MY":
		return sym + ".KL"
	case "HK":
		return strings.TrimPrefix(sym, "0") + ".HK"
	case "FX":
		return sym + "=X"
	}
	return sym
}

func searchUniverse(q string, limit int) []Instrument {
	q = strings.ToUpper(strings.TrimSpace(q))
	var exact, pre, rest []Instrument
	for _, i := range universe() {
		c := strings.ToUpper(i.Code)
		_, sym, _ := strings.Cut(c, ".")
		n := strings.ToUpper(i.Name)
		switch {
		case q == "":
			rest = append(rest, i)
		case sym == q || c == q:
			exact = append(exact, i)
		case strings.HasPrefix(sym, q) || strings.HasPrefix(n, q):
			pre = append(pre, i)
		case strings.Contains(n, q) || strings.Contains(c, q):
			rest = append(rest, i)
		}
	}
	sort.SliceStable(pre, func(a, b int) bool { return len(pre[a].Code) < len(pre[b].Code) })
	out := append(append(exact, pre...), rest...)
	if len(out) > limit {
		out = out[:limit]
	}
	return out
}
