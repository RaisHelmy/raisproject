package main

// Market data. Two sources per symbol:
//   live — Yahoo Finance (the only outbound call), polled only for symbols being watched.
//   sim  — the symbol's own downloaded history (data/hist), time-shifted so its last real bar
//          ends at program start, then continued forward with a block bootstrap of its real 5-min
//          bars (keeps each stock's own volatility, gaps and volume profile). Inside the current
//          bar, price walks a Brownian bridge from open to close touching the bar's high and low.
//
// Memory: per symbol we keep a compact bootstrap pool + the last 400 daily bars; intraday
// history (5m / 60m) is loaded on demand into a small LRU.

import (
	"container/list"
	"math"
	"math/rand"
	"os"
	"path/filepath"
	"strings"
	"sync"
	"time"
)

const BAR5 = 300_000.0 // ms
const PATH = 300       // intrabar path resolution

type genBar struct {
	c    Candle
	path []float32
}

type symState struct {
	mu     sync.Mutex
	code   string
	loaded bool
	shift  float64
	last5  Candle       // last real 5m bar (shifted)
	d1     []Candle     // last 400 daily bars (shifted)
	rets   [][5]float32 // real 5m bars as ratios: o/prevC, h/o, l/o, c/o, volume
	gen    []genBar
	rng    *rand.Rand
	block  int

	lastLive time.Time
	live     map[string][]Candle
	liveOK   bool
}

type Market struct {
	dataDir string
	mode    string // auto | live | sim
	start   time.Time
	speed   float64

	mu     sync.Mutex
	syms   map[string]*symState
	online bool
	probed time.Time

	availMu sync.RWMutex
	avail   map[string]bool

	lruMu sync.Mutex
	lru   *list.List
	lruM  map[string]*list.Element
}

type lruItem struct {
	key string
	c   []Candle
}

func NewMarket(dataDir, mode string, speed float64) *Market {
	m := &Market{dataDir: dataDir, mode: mode, start: time.Now(), speed: speed, syms: map[string]*symState{},
		avail: map[string]bool{}, lru: list.New(), lruM: map[string]*list.Element{}}
	m.scanAvailable()
	return m
}

func (m *Market) scanAvailable() {
	ents, _ := os.ReadDir(filepath.Join(m.dataDir, "hist"))
	av := map[string]bool{}
	for _, e := range ents {
		if code, ok := strings.CutSuffix(e.Name(), ".5m.csv.gz"); ok {
			av[code] = true
		}
	}
	m.availMu.Lock()
	m.avail = av
	m.availMu.Unlock()
}

func (m *Market) Available(code string) bool {
	m.availMu.RLock()
	defer m.availMu.RUnlock()
	return m.avail[code]
}

func (m *Market) AvailableCodes() []string {
	var out []string
	for _, i := range universe() {
		if m.Available(i.Code) {
			out = append(out, i.Code)
		}
	}
	return out
}

// now is the market clock (speed > 1 fast-forwards the offline market for demos).
func (m *Market) now() float64 {
	return float64(m.start.UnixMilli()) + float64(time.Since(m.start).Milliseconds())*m.speed
}

func (m *Market) Online() bool {
	if m.mode == "sim" {
		return false
	}
	m.mu.Lock()
	need := time.Since(m.probed) > 60*time.Second
	if need {
		m.probed = time.Now()
	}
	on := m.online
	m.mu.Unlock()
	if need {
		go func() {
			_, err := fetchYahoo("US.SPY", "1d", "5d")
			m.mu.Lock()
			m.online = err == nil
			m.mu.Unlock()
		}()
	}
	return on
}

func (m *Market) Source() string {
	switch {
	case m.mode == "sim":
		return "simulated (forced)"
	case m.Online():
		return "live"
	}
	return "simulated (offline)"
}

func (m *Market) sym(code string) *symState {
	m.mu.Lock()
	s := m.syms[code]
	if s == nil {
		s = &symState{code: code, live: map[string][]Candle{}}
		m.syms[code] = s
	}
	m.mu.Unlock()
	s.mu.Lock()
	if !s.loaded {
		m.load(s)
	}
	s.mu.Unlock()
	return s
}

func (m *Market) load(s *symState) {
	s.loaded = true
	s.rng = rand.New(rand.NewSource(int64(fnv(s.code)) ^ m.start.UnixNano()))
	h5, _ := loadCandles(histPath(m.dataDir, s.code, "5m"))
	// Drop Yahoo's flat zero-volume closing stub bars so the sim continues from a real bar.
	for len(h5) > 0 && h5[len(h5)-1][5] == 0 && h5[len(h5)-1][2] == h5[len(h5)-1][3] {
		h5 = h5[:len(h5)-1]
	}
	if len(h5) < 50 {
		return
	}
	s.shift = float64(m.start.UnixMilli()) - (h5[len(h5)-1][0] + BAR5)
	s.last5 = h5[len(h5)-1]
	s.last5[0] += s.shift
	from := max(1, len(h5)-1500)
	for i := from; i < len(h5); i++ {
		p, c := h5[i-1], h5[i]
		if p[4] <= 0 || c[1] <= 0 || c[5] <= 0 || c[2] == c[3] {
			continue
		}
		s.rets = append(s.rets, [5]float32{float32(c[1] / p[4]), float32(c[2] / c[1]), float32(c[3] / c[1]), float32(c[4] / c[1]), float32(c[5])})
	}
	d1, _ := loadCandles(histPath(m.dataDir, s.code, "1d"))
	if len(d1) > 400 {
		d1 = d1[len(d1)-400:]
	}
	for i := range d1 {
		d1[i][0] += s.shift
	}
	s.d1 = d1
	m.lruPut(s.code+"|5m", shiftAll(h5, s.shift))
}

func shiftAll(c []Candle, d float64) []Candle {
	out := make([]Candle, len(c))
	for i, x := range c {
		x[0] += d
		out[i] = x
	}
	return out
}

func (m *Market) lruGet(key string) ([]Candle, bool) {
	m.lruMu.Lock()
	defer m.lruMu.Unlock()
	if e, ok := m.lruM[key]; ok {
		m.lru.MoveToFront(e)
		return e.Value.(*lruItem).c, true
	}
	return nil, false
}

func (m *Market) lruPut(key string, c []Candle) {
	m.lruMu.Lock()
	defer m.lruMu.Unlock()
	if e, ok := m.lruM[key]; ok {
		e.Value.(*lruItem).c = c
		m.lru.MoveToFront(e)
		return
	}
	m.lruM[key] = m.lru.PushFront(&lruItem{key, c})
	for m.lru.Len() > 120 {
		e := m.lru.Back()
		delete(m.lruM, e.Value.(*lruItem).key)
		m.lru.Remove(e)
	}
}

// intraday returns stored (shifted) history for 5m / 60m.
func (m *Market) intraday(s *symState, tf string) []Candle {
	key := s.code + "|" + tf
	if c, ok := m.lruGet(key); ok {
		return c
	}
	c, _ := loadCandles(histPath(m.dataDir, s.code, tf))
	c = shiftAll(c, s.shift)
	m.lruPut(key, c)
	return c
}

// nextBar draws the next simulated 5m bar by block bootstrap from the symbol's real bars.
func (s *symState) nextBar(prevClose, t float64) genBar {
	if s.block <= 0 || s.block >= len(s.rets) {
		s.block = 1 + s.rng.Intn(max(1, len(s.rets)-12))
	}
	r := s.rets[s.block]
	s.block++
	if s.rng.Float64() < 1.0/12 {
		s.block = 0 // start a new block
	}
	// Overnight gaps in the history would otherwise repeat every few minutes in continuous sim.
	gap := math.Max(0.995, math.Min(1.005, float64(r[0])))
	o := prevClose * gap
	c := Candle{t, o, o * float64(r[1]), o * float64(r[2]), o * float64(r[3]), float64(r[4])}
	return genBar{c: c, path: bridge(s.rng, c)}
}

// bridge builds an intrabar path from open to close that touches high and low.
func bridge(rng *rand.Rand, c Candle) []float32 {
	w := make([]float64, PATH+1)
	for i := 1; i <= PATH; i++ {
		w[i] = w[i-1] + rng.NormFloat64()
	}
	for i := range w {
		w[i] -= w[PATH] * float64(i) / PATH
	}
	o, h, l, cl := c[1], c[2], c[3], c[4]
	mx, mn := 0.0, 0.0
	for _, x := range w {
		mx, mn = math.Max(mx, x), math.Min(mn, x)
	}
	p := make([]float32, PATH+1)
	for i := range p {
		base := o + (cl-o)*float64(i)/PATH
		x := w[i]
		if x > 0 && mx > 0 {
			x = x / mx * (h - math.Max(o, cl))
		} else if x < 0 && mn < 0 {
			x = x / -mn * (math.Min(o, cl) - l)
		}
		p[i] = float32(math.Max(l, math.Min(h, base+x)))
	}
	p[0], p[PATH] = float32(o), float32(cl)
	return p
}

// advance generates simulated bars up to `now` and returns the current partial bar.
func (m *Market) advance(s *symState, now float64) (Candle, bool) {
	if len(s.rets) < 20 {
		return Candle{}, false
	}
	prev, end := s.last5[4], s.last5[0]+BAR5
	if n := len(s.gen); n > 0 {
		prev, end = s.gen[n-1].c[4], s.gen[n-1].c[0]+BAR5
	}
	for len(s.gen) == 0 || end <= now {
		g := s.nextBar(prev, end)
		s.gen = append(s.gen, g)
		prev, end = g.c[4], end+BAR5
	}
	g := s.gen[len(s.gen)-1]
	k := int(math.Max(1, math.Min(PATH, (now-g.c[0])/BAR5*PATH)))
	px := float64(g.path[k])
	part := Candle{g.c[0], g.c[1], g.c[1], g.c[1], px, g.c[5] * float64(k) / PATH}
	for _, x := range g.path[:k+1] {
		part[2], part[3] = math.Max(part[2], float64(x)), math.Min(part[3], float64(x))
	}
	return part, true
}

func tfMs(tf string) float64 {
	switch tf {
	case "60m":
		return 3_600_000
	case "1d":
		return 86_400_000
	}
	return BAR5
}

// aggregate folds 5m bars into a higher-timeframe series.
func aggregate(base []Candle, bars []Candle, tf string) []Candle {
	out := append([]Candle(nil), base...)
	ms := tfMs(tf)
	for _, b := range bars {
		n := len(out)
		if n > 0 && b[0] < out[n-1][0]+ms {
			l := &out[n-1]
			l[2], l[3], l[4], l[5] = math.Max(l[2], b[2]), math.Min(l[3], b[3]), b[4], l[5]+b[5]
			continue
		}
		out = append(out, b)
	}
	return out
}

var liveRange = map[string][2]string{"5m": {"5m", "5d"}, "60m": {"60m", "1mo"}, "1d": {"1d", "6mo"}}

func (m *Market) fetchLive(s *symState, tf string) {
	ir := liveRange[tf]
	cs, err := fetchYahoo(s.code, ir[0], ir[1])
	var stored []Candle
	if tf == "1d" {
		stored = s.d1
	} else {
		stored = m.intraday(s, tf)
	}
	s.mu.Lock()
	defer s.mu.Unlock()
	if err != nil || len(cs) == 0 {
		s.liveOK = false
		return
	}
	var merged []Candle
	for _, c := range stored {
		c[0] -= s.shift
		if c[0] < cs[0][0] {
			merged = append(merged, c)
		}
	}
	s.live[tf] = append(merged, cs...)
	s.liveOK = true
	s.lastLive = time.Now()
}

func (s *symState) liveFresh(tf string, m *Market) bool {
	return m.mode != "sim" && s.liveOK && s.live[tf] != nil && time.Since(s.lastLive) < 3*time.Minute
}

// Candles returns the series for a timeframe, newest last (current partial bar included).
// live=true pulls fresh internet data when online (used for watched symbols only).
func (m *Market) Candles(code, tf string, live bool) ([]Candle, string) {
	s := m.sym(code)
	if live && m.Online() {
		s.mu.Lock()
		stale := time.Since(s.lastLive) > 30*time.Second || s.live[tf] == nil
		s.mu.Unlock()
		if stale {
			m.fetchLive(s, tf)
		}
	}
	var base []Candle
	if tf != "1d" {
		base = m.intraday(s, tf)
	}
	s.mu.Lock()
	defer s.mu.Unlock()
	if s.liveFresh(tf, m) {
		return s.live[tf], "live"
	}
	if tf == "1d" {
		base = s.d1
	}
	part, ok := m.advance(s, m.now())
	if !ok {
		return base, "sim"
	}
	gen := make([]Candle, 0, len(s.gen))
	for _, g := range s.gen[:len(s.gen)-1] {
		gen = append(gen, g.c)
	}
	gen = append(gen, part)
	if tf == "5m" {
		return append(append(make([]Candle, 0, len(base)+len(gen)), base...), gen...), "sim"
	}
	return aggregate(base, gen, tf), "sim"
}

// Price is the latest trade price for a symbol.
func (m *Market) Price(code string) (float64, bool) {
	if !m.Available(code) {
		return 0, false
	}
	s := m.sym(code)
	s.mu.Lock()
	defer s.mu.Unlock()
	if s.liveFresh("5m", m) {
		l := s.live["5m"]
		return l[len(l)-1][4], true
	}
	part, ok := m.advance(s, m.now())
	return part[4], ok
}

type Quote struct {
	Code   string  `json:"code"`
	Name   string  `json:"name"`
	Price  float64 `json:"price"`
	Change float64 `json:"change"` // % vs previous daily close
	Source string  `json:"source"`
}

func (m *Market) Quote(code string, live bool) Quote {
	q := Quote{Code: code}
	if i := instrument(code); i != nil {
		q.Name = i.Name
	}
	if live && m.Online() {
		m.Candles(code, "5m", true)
	}
	c, src := m.Candles(code, "1d", live)
	px, ok := m.Price(code)
	if len(c) >= 2 && ok {
		prev := c[len(c)-2][4]
		q.Price = px
		q.Change = r2((px/prev - 1) * 100)
	}
	q.Source = src
	return q
}
