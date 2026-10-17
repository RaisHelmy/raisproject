package main

// Port of raistrade/src/shared/library.ts: the ranked LIBRARY pool (defaults + 1,000 grid
// variants + 600 quick rules) and the on-demand CATALOG (~972k rules decoded from an index).

import (
	"math"
	"regexp"
	"sort"
	"strconv"
	"strings"
	"sync"
)

var (
	TEMPLATES      []TemplateMeta
	TEMPLATE_BY_ID = map[string]*TemplateMeta{}
	PRESETS        []Preset
	PRESET_BY_ID   = map[string]*Preset{}
	MMS            = []string{"FIXED", "MARTINGALE", "ANTI_MARTINGALE"}
)

func init() {
	TEMPLATES = META.Templates
	for i := range TEMPLATES {
		TEMPLATE_BY_ID[TEMPLATES[i].ID] = &TEMPLATES[i]
	}
	PRESETS = META.Presets
	for i := range PRESETS {
		PRESET_BY_ID[PRESETS[i].ID] = &PRESETS[i]
	}
}

func hasMode(t *TemplateMeta, m string) bool {
	for _, x := range t.Modes {
		if x == m {
			return true
		}
	}
	return false
}

// jsNum formats a number the way JS String(n) does for ordinary values.
func jsNum(v float64) string { return strconv.FormatFloat(v, 'f', -1, 64) }

func toFixed4(v float64) float64 {
	f, _ := strconv.ParseFloat(strconv.FormatFloat(v, 'f', 4, 64), 64)
	return f
}

// jsRound is Math.round (ties toward +∞).
func jsRound(v float64) float64 { return math.Floor(v + 0.5) }

func fnv(s string) uint32 {
	x := uint32(2166136261)
	for _, r := range s {
		x = (x ^ uint32(r)) * 16777619
	}
	return x
}

var reParen = regexp.MustCompile(` \(.*\)$`)
var reSuffix = regexp.MustCompile(` (Crossover|Signal Cross|Overbought / Oversold|Oscillator|Mean Reversion|Breakout|Reversion|Alignment|Reversal|Trading)$`)

func shortName(t string) string {
	n := TEMPLATE_BY_ID[t].Name
	return reSuffix.ReplaceAllString(reParen.ReplaceAllString(n, ""), "")
}

// ---------------- Catalogue ----------------

var LEVELS = []float64{0.3, 0.4, 0.5, 0.6, 0.7, 0.8, 0.9, 1, 1.15, 1.3, 1.5, 1.75, 2, 2.4, 3}
var PCT_KEYS = regexp.MustCompile(`^(oversold|overbought|low|zone|edge|adx|pull)$`)

func isInt(d ParamDef) bool { return d.Def == math.Trunc(d.Def) && (d.Step == nil || *d.Step == 0) }
func stepOf(d ParamDef) float64 {
	if d.Step != nil {
		return *d.Step
	}
	return 0.01
}

func uniqSorted(set map[float64]bool) []float64 {
	out := make([]float64, 0, len(set))
	for v := range set {
		out = append(out, v)
	}
	sort.Float64s(out)
	return out
}

func ladder(d ParamDef, n int) []float64 {
	var lv []float64
	if n >= len(LEVELS) {
		lv = LEVELS
	} else {
		for i := 0; i < n; i++ {
			lv = append(lv, LEVELS[int(jsRound(float64(i*(len(LEVELS)-1))/float64(n-1)))])
		}
		lv = append(lv, 1)
	}
	out := map[float64]bool{}
	for _, k := range lv {
		v := d.Def * k
		if d.Min != nil {
			v = math.Max(*d.Min, v)
		}
		if d.Max != nil {
			v = math.Min(*d.Max, v)
		}
		if PCT_KEYS.MatchString(d.Key) {
			v = math.Min(99, math.Max(1, v))
		}
		if isInt(d) {
			v = jsRound(v)
		} else {
			v = jsRound(v/stepOf(d)) * stepOf(d)
		}
		out[toFixed4(v)] = true
	}
	return uniqSorted(out)
}

func ladder40(d ParamDef) []float64 {
	lo := math.Max(1, d.Def/4)
	if d.Min != nil {
		lo = *d.Min
	}
	hi := d.Def * 4
	if d.Max != nil {
		hi = *d.Max
	}
	out := map[float64]bool{}
	for i := 0; i < 40; i++ {
		v := lo * math.Pow(hi/lo, float64(i)/39)
		if isInt(d) {
			v = jsRound(v)
		} else {
			v = jsRound(v/stepOf(d)) * stepOf(d)
		}
		out[toFixed4(v)] = true
	}
	return uniqSorted(out)
}

var PAIRS = [][2]string{{"fast", "slow"}, {"fast", "mid"}, {"mid", "slow"}, {"oversold", "overbought"}, {"tenkan", "kijun"}, {"low", "high"}}

func validCombo(p map[string]float64) bool {
	for _, pr := range PAIRS {
		a, okA := p[pr[0]]
		b, okB := p[pr[1]]
		if okA && okB && !(a < b) {
			return false
		}
	}
	return true
}

type fam struct {
	tpl      *TemplateMeta
	values   [][]float64
	combos   [][]int16
	presets  []*Preset
	perCombo int
	size     int
	start    int
}

var (
	famsOnce sync.Once
	FAMS     []*fam
)

func fams() []*fam {
	famsOnce.Do(func() {
		start := 0
		for ti := range TEMPLATES {
			tpl := &TEMPLATES[ti]
			if tpl.ID == "price_level" {
				continue
			}
			k := len(tpl.Params)
			n := 5
			switch {
			case k <= 1:
				n = 40
			case k == 2:
				n = 13
			case k == 3:
				n = 9
			case k == 4:
				n = 6
			}
			f := &fam{tpl: tpl}
			for _, d := range tpl.Params {
				if k <= 1 {
					f.values = append(f.values, ladder40(d))
				} else {
					f.values = append(f.values, ladder(d, n))
				}
			}
			idx := make([]int16, k)
			var rec func(j int)
			rec = func(j int) {
				if j == k {
					p := map[string]float64{}
					for i, d := range tpl.Params {
						p[d.Key] = f.values[i][idx[i]]
					}
					if validCombo(p) {
						f.combos = append(f.combos, append([]int16(nil), idx...))
					}
					return
				}
				for v := range f.values[j] {
					idx[j] = int16(v)
					rec(j + 1)
				}
			}
			rec(0)
			for pi := range PRESETS {
				if hasMode(tpl, PRESETS[pi].Mode) {
					f.presets = append(f.presets, &PRESETS[pi])
				}
			}
			for _, p := range f.presets {
				if p.Mode == "BINARY" {
					f.perCombo += len(MMS)
				} else {
					f.perCombo++
				}
			}
			f.size = len(f.combos) * f.perCombo
			f.start = start
			start += f.size
			FAMS = append(FAMS, f)
		}
	})
	return FAMS
}

func mmTag(mm string) string {
	switch mm {
	case "MARTINGALE":
		return " · Martingale"
	case "ANTI_MARTINGALE":
		return " · Anti-martingale"
	}
	return ""
}

func paramSig(t *TemplateMeta, params map[string]float64) string {
	parts := make([]string, len(t.Params))
	for i, d := range t.Params {
		parts[i] = jsNum(params[d.Key])
	}
	return strings.Join(parts, "/")
}

func makeRule(f *fam, ci, slot int) LibRule {
	preset, mm := f.presets[0], ""
	for _, p := range f.presets {
		w := 1
		if p.Mode == "BINARY" {
			w = len(MMS)
		}
		if slot < w {
			preset = p
			if p.Mode == "BINARY" {
				mm = MMS[slot]
			}
			break
		}
		slot -= w
	}
	c := f.combos[ci]
	params := map[string]float64{}
	isDef := true
	for i, d := range f.tpl.Params {
		params[d.Key] = f.values[i][c[i]]
		if params[d.Key] != d.Def {
			isDef = false
		}
	}
	s := paramSig(f.tpl, params)
	if mm == "FIXED" {
		mm = ""
	}
	id := f.tpl.ID + "~" + orStr(s, "def") + "~" + preset.ID
	if mm != "" {
		id += "~" + mm
	}
	name := shortName(f.tpl.ID)
	if s != "" {
		name += " " + s
	}
	return LibRule{ID: id, Name: name + mmTag(mm), Template: f.tpl.ID, Params: params, Preset: preset.ID, IsDefault: isDef, MM: mm}
}

func orStr(s, d string) string {
	if s == "" {
		return d
	}
	return s
}

func catalogSize() int {
	f := fams()
	l := f[len(f)-1]
	return l.start + l.size
}

func catalogAt(i int) LibRule {
	for _, f := range fams() {
		if i >= f.start && i < f.start+f.size {
			j := i - f.start
			return makeRule(f, j/f.perCombo, j%f.perCombo)
		}
	}
	return LibRule{}
}

type PageOpts struct {
	Template, Preset, Goal, MM, Mode string
	Offset, Limit                    int
}

func catalogPage(o PageOpts) ([]LibRule, int) {
	var out []LibRule
	total := 0
	for _, f := range fams() {
		if o.Template != "" && f.tpl.ID != o.Template {
			continue
		}
		var slots []int
		s := 0
		for _, p := range f.presets {
			ms := []string{""}
			if p.Mode == "BINARY" {
				ms = MMS
			}
			for _, m := range ms {
				mmv := m
				if mmv == "" {
					mmv = "FIXED"
				}
				if (o.Preset == "" || p.ID == o.Preset) && (o.Mode == "" || p.Mode == o.Mode) && (o.Goal == "" || p.Goal == o.Goal) && (o.MM == "" || mmv == o.MM) {
					slots = append(slots, s)
				}
				s++
			}
		}
		n := len(f.combos) * len(slots)
		for k := max(0, o.Offset-total); k < n && len(out) < o.Limit; k++ {
			out = append(out, makeRule(f, k/len(slots), slots[k%len(slots)]))
		}
		total += n
	}
	return out, total
}

// catalogByID decodes any catalogue id (template~p1/p2~preset[~MM]).
func catalogByID(id string) *LibRule {
	parts := strings.Split(id, "~")
	for len(parts) < 4 {
		parts = append(parts, "")
	}
	tpl, p := TEMPLATE_BY_ID[parts[0]], PRESET_BY_ID[parts[2]]
	if strings.HasPrefix(parts[0], "ai:") {
		tpl = aiTemplateMeta(parts[0])
	}
	if tpl == nil || p == nil {
		return nil
	}
	params := map[string]float64{}
	var vals []string
	if parts[1] != "def" && parts[1] != "" {
		vals = strings.Split(parts[1], "/")
	}
	isDef := true
	for i, d := range tpl.Params {
		params[d.Key] = d.Def
		if i < len(vals) {
			if v, err := strconv.ParseFloat(vals[i], 64); err == nil {
				params[d.Key] = v
			}
		}
		if params[d.Key] != d.Def {
			isDef = false
		}
	}
	s := paramSig(tpl, params)
	name := tpl.Name
	if !strings.HasPrefix(tpl.ID, "ai:") {
		name = shortName(tpl.ID)
	}
	if s != "" {
		name += " " + s
	}
	return &LibRule{ID: id, Name: name + mmTag(parts[3]), Template: tpl.ID, Params: params, Preset: p.ID, IsDefault: isDef, MM: parts[3]}
}

// ---------------- Ranked pool (LIBRARY) ----------------

type gridDef struct {
	keys []string
	vals [][]float64
	ok   func(p map[string]float64) bool
}

func g(kv ...any) gridDef {
	var d gridDef
	for i := 0; i < len(kv); i += 2 {
		d.keys = append(d.keys, kv[i].(string))
		d.vals = append(d.vals, kv[i+1].([]float64))
	}
	return d
}

type fl = []float64

var GRIDS = map[string]gridDef{}

func init() {
	sumIs100 := func(p map[string]float64) bool { return p["oversold"]+p["overbought"] == 100 }
	ratio := func(r float64) func(p map[string]float64) bool {
		return func(p map[string]float64) bool { return p["slow"] >= p["fast"]*r }
	}
	set := func(id string, d gridDef, ok func(map[string]float64) bool) { d.ok = ok; GRIDS[id] = d }
	set("sma_cross", g("fast", fl{5, 7, 9, 12, 15, 20}, "slow", fl{21, 26, 30, 40, 50, 100}), ratio(1.6))
	set("ema_cross", g("fast", fl{5, 8, 10, 12, 15, 20}, "slow", fl{21, 26, 34, 50, 89, 100}), ratio(1.6))
	set("golden_cross", g("fast", fl{20, 30, 50, 60, 80, 100}, "slow", fl{100, 150, 200, 250}), ratio(1.5))
	set("macd_cross", g("fast", fl{8, 10, 12, 15}, "slow", fl{21, 26, 35}, "signal", fl{5, 7, 9, 12}), nil)
	set("rsi_reversal", g("period", fl{5, 7, 9, 14, 21}, "oversold", fl{20, 25, 30, 35}, "overbought", fl{65, 70, 75, 80}), sumIs100)
	set("stoch_cross", g("k", fl{5, 9, 14, 21}, "d", fl{3, 5}, "oversold", fl{20, 25, 30}, "overbought", fl{70, 75, 80}), sumIs100)
	set("bb_reversion", g("period", fl{10, 14, 20, 30, 40}, "mult", fl{1.5, 1.8, 2, 2.2, 2.5, 3}), nil)
	set("bb_breakout", g("period", fl{10, 14, 20, 30, 40}, "mult", fl{1.5, 1.8, 2, 2.2, 2.5, 3}), nil)
	set("donchian", g("period", fl{7, 10, 14, 20, 30, 40, 55, 70, 100}), nil)
	set("supertrend", g("period", fl{7, 10, 14, 21}, "mult", fl{1.5, 2, 2.5, 3, 3.5, 4}), nil)
	set("roc_momentum", g("period", fl{5, 10, 14, 20, 30}, "threshold", fl{0.1, 0.2, 0.3, 0.5, 0.8, 1.2}), nil)
	set("zscore", g("period", fl{10, 14, 20, 30, 50}, "entry", fl{1.5, 1.8, 2, 2.2, 2.5, 3}), nil)
	set("ema_rsi", g("trend", fl{20, 50, 100, 200}, "period", fl{7, 14}, "pull", fl{30, 35, 40, 45}), nil)
	set("dca", g("every", fl{3, 5, 10, 15, 20, 30, 60}), nil)
	set("grid", g("step", fl{0.2, 0.3, 0.4, 0.6, 0.8, 1, 1.5, 2, 3}), nil)
	set("williams_r", g("period", fl{7, 10, 14, 21, 30}, "zone", fl{10, 15, 20, 25, 30}), nil)
	set("cci_reversion", g("period", fl{10, 14, 20, 30, 40}, "level", fl{80, 100, 150, 200}), nil)
	set("keltner", g("period", fl{10, 14, 20, 30, 50}, "mult", fl{1, 1.5, 2, 2.5, 3}), nil)
	set("triple_ema", g("fast", fl{3, 5, 8, 10}, "mid", fl{8, 13, 21}, "slow", fl{21, 34, 55, 100, 200}),
		func(p map[string]float64) bool { return p["mid"] > p["fast"]*1.4 && p["slow"] > p["mid"]*1.6 })
	set("rsi2", g("trend", fl{50, 100, 150, 200}, "low", fl{2, 5, 10, 15, 20}), nil)
}

func cartesian(d gridDef) []map[string]float64 {
	acc := []map[string]float64{{}}
	for k, key := range d.keys {
		var next []map[string]float64
		for _, a := range acc {
			for _, v := range d.vals[k] {
				m := map[string]float64{}
				for kk, vv := range a {
					m[kk] = vv
				}
				m[key] = v
				next = append(next, m)
			}
		}
		acc = next
	}
	return acc
}

const VARIANT_COUNT = 1000
const QUICK_EXTRA = 600

var (
	libOnce  sync.Once
	LIBRARY  []LibRule
	libByID  = map[string]*LibRule{}
	libMu    sync.Mutex
)

func buildLibrary() {
	var defaults []LibRule
	var pool [][]LibRule
	for ti := range TEMPLATES {
		t := &TEMPLATES[ti]
		if t.ID == "price_level" {
			continue
		}
		var presets []*Preset
		for pi := range PRESETS {
			if hasMode(t, PRESETS[pi].Mode) {
				presets = append(presets, &PRESETS[pi])
			}
		}
		def := map[string]float64{}
		for _, d := range t.Params {
			def[d.Key] = d.Def
		}
		for _, p := range presets {
			defaults = append(defaults, LibRule{ID: t.ID + "~def~" + p.ID, Name: t.Name, Template: t.ID, Params: def, Preset: p.ID, IsDefault: true})
		}
		gd, ok := GRIDS[t.ID]
		if !ok {
			continue
		}
		var mine []LibRule
		for _, x := range cartesian(gd) {
			if gd.ok != nil && !gd.ok(x) {
				continue
			}
			same := true
			for k, v := range def {
				if x[k] != v {
					same = false
				}
			}
			if same {
				continue
			}
			for _, p := range presets {
				s := paramSig(t, x)
				mine = append(mine, LibRule{ID: t.ID + "~" + s + "~" + p.ID, Name: shortName(t.ID) + " " + s, Template: t.ID, Params: x, Preset: p.ID})
			}
		}
		sort.SliceStable(mine, func(a, b int) bool { return fnv(mine[a].ID) < fnv(mine[b].ID) })
		pool = append(pool, mine)
	}
	var variants []LibRule
	for i := 0; len(variants) < VARIANT_COUNT; i++ {
		any := false
		for _, p := range pool {
			if i < len(p) {
				any = true
				if len(variants) < VARIANT_COUNT {
					variants = append(variants, p[i])
				}
			}
		}
		if !any {
			break
		}
	}
	base := append(defaults, variants...)
	seen := map[string]bool{}
	for _, r := range base {
		seen[r.ID] = true
	}
	_, total := catalogPage(PageOpts{Goal: "QUICK", Limit: 0})
	var extra []LibRule
	for i := 0; len(extra) < QUICK_EXTRA && i < QUICK_EXTRA*4; i++ {
		rows, _ := catalogPage(PageOpts{Goal: "QUICK", Offset: int(fnv("q"+strconv.Itoa(i)) % uint32(total)), Limit: 1})
		if len(rows) > 0 && !seen[rows[0].ID] {
			seen[rows[0].ID] = true
			extra = append(extra, rows[0])
		}
	}
	LIBRARY = append(base, extra...)
	for i := range LIBRARY {
		libByID[LIBRARY[i].ID] = &LIBRARY[i]
	}
}

func library() []LibRule {
	libOnce.Do(buildLibrary)
	return LIBRARY
}

// ruleByID finds a rule in the pool or decodes it from the catalogue.
func ruleByID(id string) *LibRule {
	library()
	libMu.Lock()
	defer libMu.Unlock()
	if r := libByID[id]; r != nil {
		return r
	}
	r := catalogByID(id)
	if r != nil {
		libByID[id] = r
	}
	return r
}
