package main

// AI-generated skills. Qwen writes a strategy in a small expression language (no code
// execution): buy/sell conditions over indicator series. Skills are validated, backtested and
// stored in data/skills.json, then behave like any library template (id "ai:<slug>").
//
//   expr   := or ;  or := and ("or" and)* ;  and := not ("and" not)* ;  not := "not" not | cmp
//   cmp    := sum (("<"|">"|"<="|">="|"=="|"!=") sum)?
//   sum    := prod (("+"|"-") prod)* ;  prod := unary (("*"|"/") unary)* ;  unary := "-" unary | atom
//   atom   := number | ident | ident "(" args ")" | "(" expr ")"

import (
	"encoding/json"
	"fmt"
	"math"
	"os"
	"path/filepath"
	"regexp"
	"sort"
	"strconv"
	"strings"
	"sync"
	"time"
)

type Skill struct {
	ID          string     `json:"id"` // ai:<slug>
	Name        string     `json:"name"`
	Description string     `json:"description"`
	Category    string     `json:"category"`
	Params      []ParamDef `json:"params"`
	Buy         string     `json:"buy"`
	Sell        string     `json:"sell"`
	Idea        string     `json:"idea"`
	Created     string     `json:"created"`
	Model       string     `json:"model"`
	Test        any        `json:"test,omitempty"`
}

type SkillStore struct {
	mu     sync.RWMutex
	path   string
	skills []Skill
}

var SKILLS = &SkillStore{}

func (s *SkillStore) Load(dataDir string) {
	s.path = filepath.Join(dataDir, "skills.json")
	if b, err := os.ReadFile(s.path); err == nil {
		json.Unmarshal(b, &s.skills)
	}
}

func (s *SkillStore) List() []Skill {
	s.mu.RLock()
	defer s.mu.RUnlock()
	return append([]Skill(nil), s.skills...)
}

func (s *SkillStore) Get(id string) *Skill {
	s.mu.RLock()
	defer s.mu.RUnlock()
	for i := range s.skills {
		if s.skills[i].ID == id {
			sk := s.skills[i]
			return &sk
		}
	}
	return nil
}

func (s *SkillStore) Add(sk Skill) {
	s.mu.Lock()
	defer s.mu.Unlock()
	for i := range s.skills {
		if s.skills[i].ID == sk.ID {
			s.skills[i] = sk
			s.save()
			return
		}
	}
	s.skills = append(s.skills, sk)
	s.save()
}

func (s *SkillStore) Delete(id string) {
	s.mu.Lock()
	defer s.mu.Unlock()
	out := s.skills[:0]
	for _, x := range s.skills {
		if x.ID != id {
			out = append(out, x)
		}
	}
	s.skills = out
	s.save()
}

func (s *SkillStore) save() {
	b, _ := json.MarshalIndent(s.skills, "", " ")
	os.WriteFile(s.path, b, 0o644)
}

func aiTemplateMeta(id string) *TemplateMeta {
	sk := SKILLS.Get(id)
	if sk == nil {
		return nil
	}
	return &TemplateMeta{ID: sk.ID, Name: sk.Name, Icon: "✦", Category: orStr(sk.Category, "AI"), Description: sk.Description, Modes: []string{"STOCK"}, Params: sk.Params}
}

func aiSkillPrepare(id string) Prepare {
	sk := SKILLS.Get(id)
	if sk == nil {
		return nil
	}
	return skillPrepare(sk.Buy, sk.Sell)
}

func skillPrepare(buy, sell string) Prepare {
	be, err1 := parseExpr(buy)
	se, err2 := parseExpr(sell)
	if err1 != nil || err2 != nil {
		return nil
	}
	return func(c []Candle, p P) SigFn {
		env := &evalEnv{s: cols(c), n: len(c), p: p}
		b, errB := be.eval(env)
		s, errS := se.eval(env)
		return func(i int, _ *RuleState) Signal {
			if errB != nil || errS != nil {
				return NONE
			}
			return sig(truthy(at(b, i)), truthy(at(s, i)))
		}
	}
}

// validateSkill parses the expressions and runs them once on candles.
func validateSkill(sk *Skill, c []Candle) error {
	for _, e := range []string{sk.Buy, sk.Sell} {
		x, err := parseExpr(e)
		if err != nil {
			return fmt.Errorf("parse %q: %v", e, err)
		}
		p := P{}
		for _, d := range sk.Params {
			p[d.Key] = d.Def
		}
		if _, err := x.eval(&evalEnv{s: cols(c), n: len(c), p: p}); err != nil {
			return fmt.Errorf("eval %q: %v", e, err)
		}
	}
	return nil
}

var slugRe = regexp.MustCompile(`[^a-z0-9]+`)

func slugify(s string) string {
	s = strings.Trim(slugRe.ReplaceAllString(strings.ToLower(s), "_"), "_")
	if len(s) > 32 {
		s = s[:32]
	}
	if s == "" {
		s = fmt.Sprint(time.Now().Unix())
	}
	return s
}

const DSL_DOC = `Expression language (vectorised over bars; booleans are 1/0):
- Series: open high low close volume hl2 hlc3. Parameters by their key name (e.g. fast, slow).
- Operators: + - * /, < > <= >= == !=, and or not, parentheses.
- Moving averages: sma(x,n) ema(x,n) wma(x,n) hma(x,n) dema(x,n) tema(x,n)
- Oscillators: rsi(x,n) stoch_k(n) stoch_d(n,d) cci(n) williams_r(n) mfi(n) roc(x,n) cmo(x,n)
- MACD: macd(x,fast,slow) macd_signal(x,fast,slow,sig) macd_hist(x,fast,slow,sig)
- Bands/volatility: bb_upper(x,n,k) bb_lower(x,n,k) bb_mid(x,n) stdev(x,n) atr(n) keltner_upper(n,k) keltner_lower(n,k)
- Trend: adx(n) plus_di(n) minus_di(n) supertrend(n,k) (+1 up / -1 down) psar(step,max) (+1/-1) linreg_slope(x,n)
- Channels: highest(x,n) lowest(x,n)
- Helpers: prev(x,n) (value n bars ago) cross_up(a,b) cross_down(a,b) abs(x) max(a,b) min(a,b) obv() zscore(x,n) rising(x,n) falling(x,n)
Lengths (n) must be constants or parameters.`

// ---------------- parser ----------------

type node struct {
	op   string // num, id, call, bin, neg, not
	num  float64
	name string
	args []*node
}

type lexer struct {
	toks []string
	i    int
}

var tokRe = regexp.MustCompile(`\s*(\d+\.?\d*|\.\d+|[A-Za-z_][A-Za-z0-9_]*|<=|>=|==|!=|&&|\|\||[-+*/()<>,!])`)

func lex(s string) ([]string, error) {
	var out []string
	rest := s
	for strings.TrimSpace(rest) != "" {
		m := tokRe.FindStringSubmatchIndex(rest)
		if m == nil || m[0] != 0 {
			return nil, fmt.Errorf("unexpected %q", strings.TrimSpace(rest))
		}
		t := rest[m[2]:m[3]]
		switch strings.ToLower(t) {
		case "&&":
			t = "and"
		case "||":
			t = "or"
		case "!":
			t = "not"
		case "and", "or", "not":
			t = strings.ToLower(t)
		}
		out = append(out, t)
		rest = rest[m[1]:]
	}
	return out, nil
}

func parseExpr(s string) (*node, error) {
	t, err := lex(s)
	if err != nil {
		return nil, err
	}
	if len(t) == 0 {
		return nil, fmt.Errorf("empty expression")
	}
	l := &lexer{toks: t}
	n, err := l.or()
	if err != nil {
		return nil, err
	}
	if l.i != len(l.toks) {
		return nil, fmt.Errorf("unexpected %q", l.toks[l.i])
	}
	return n, nil
}

func (l *lexer) peek() string {
	if l.i < len(l.toks) {
		return l.toks[l.i]
	}
	return ""
}
func (l *lexer) next() string { t := l.peek(); l.i++; return t }

func (l *lexer) binLevel(ops []string, sub func() (*node, error)) (*node, error) {
	a, err := sub()
	if err != nil {
		return nil, err
	}
	for {
		t := l.peek()
		match := false
		for _, o := range ops {
			if t == o {
				match = true
			}
		}
		if !match {
			return a, nil
		}
		l.next()
		b, err := sub()
		if err != nil {
			return nil, err
		}
		a = &node{op: "bin", name: t, args: []*node{a, b}}
	}
}

func (l *lexer) or() (*node, error)  { return l.binLevel([]string{"or"}, l.and) }
func (l *lexer) and() (*node, error) { return l.binLevel([]string{"and"}, l.not) }
func (l *lexer) not() (*node, error) {
	if l.peek() == "not" {
		l.next()
		a, err := l.not()
		if err != nil {
			return nil, err
		}
		return &node{op: "not", args: []*node{a}}, nil
	}
	a, err := l.sum()
	if err != nil {
		return nil, err
	}
	switch t := l.peek(); t {
	case "<", ">", "<=", ">=", "==", "!=":
		l.next()
		b, err := l.sum()
		if err != nil {
			return nil, err
		}
		return &node{op: "bin", name: t, args: []*node{a, b}}, nil
	}
	return a, nil
}
func (l *lexer) sum() (*node, error)  { return l.binLevel([]string{"+", "-"}, l.prod) }
func (l *lexer) prod() (*node, error) { return l.binLevel([]string{"*", "/"}, l.unary) }
func (l *lexer) unary() (*node, error) {
	if l.peek() == "-" {
		l.next()
		a, err := l.unary()
		if err != nil {
			return nil, err
		}
		return &node{op: "neg", args: []*node{a}}, nil
	}
	return l.atom()
}
func (l *lexer) atom() (*node, error) {
	t := l.next()
	switch {
	case t == "":
		return nil, fmt.Errorf("unexpected end")
	case t == "(":
		n, err := l.or()
		if err != nil {
			return nil, err
		}
		if l.next() != ")" {
			return nil, fmt.Errorf("missing )")
		}
		return n, nil
	case t[0] >= '0' && t[0] <= '9' || t[0] == '.':
		v, err := strconv.ParseFloat(t, 64)
		return &node{op: "num", num: v}, err
	case regexp.MustCompile(`^[A-Za-z_]`).MatchString(t):
		if l.peek() != "(" {
			return &node{op: "id", name: strings.ToLower(t)}, nil
		}
		l.next()
		n := &node{op: "call", name: strings.ToLower(t)}
		if l.peek() == ")" {
			l.next()
			return n, nil
		}
		for {
			a, err := l.or()
			if err != nil {
				return nil, err
			}
			n.args = append(n.args, a)
			switch l.next() {
			case ",":
				continue
			case ")":
				return n, nil
			default:
				return nil, fmt.Errorf("expected , or ) in %s()", n.name)
			}
		}
	}
	return nil, fmt.Errorf("unexpected %q", t)
}

// ---------------- evaluator ----------------

type evalEnv struct {
	s series
	n int
	p P
}

func (e *evalEnv) konst(v float64) []float64 {
	o := make([]float64, e.n)
	for i := range o {
		o[i] = v
	}
	return o
}

func b2f(b bool) float64 {
	if b {
		return 1
	}
	return 0
}

func (n *node) eval(e *evalEnv) ([]float64, error) {
	switch n.op {
	case "num":
		return e.konst(n.num), nil
	case "id":
		switch n.name {
		case "open":
			return e.s.o, nil
		case "high":
			return e.s.h, nil
		case "low":
			return e.s.l, nil
		case "close", "price":
			return e.s.c, nil
		case "volume":
			return e.s.v, nil
		case "hl2":
			return mapS(e.n, func(i int) float64 { return (e.s.h[i] + e.s.l[i]) / 2 }), nil
		case "hlc3":
			return mapS(e.n, func(i int) float64 { return (e.s.h[i] + e.s.l[i] + e.s.c[i]) / 3 }), nil
		case "true":
			return e.konst(1), nil
		case "false":
			return e.konst(0), nil
		}
		if v, ok := e.p[n.name]; ok {
			return e.konst(v), nil
		}
		return nil, fmt.Errorf("unknown name %q", n.name)
	case "neg":
		a, err := n.args[0].eval(e)
		if err != nil {
			return nil, err
		}
		return mapS(e.n, func(i int) float64 { return -a[i] }), nil
	case "not":
		a, err := n.args[0].eval(e)
		if err != nil {
			return nil, err
		}
		return mapS(e.n, func(i int) float64 { return b2f(!truthy(a[i])) }), nil
	case "bin":
		a, err := n.args[0].eval(e)
		if err != nil {
			return nil, err
		}
		b, err := n.args[1].eval(e)
		if err != nil {
			return nil, err
		}
		var f func(x, y float64) float64
		switch n.name {
		case "+":
			f = func(x, y float64) float64 { return x + y }
		case "-":
			f = func(x, y float64) float64 { return x - y }
		case "*":
			f = func(x, y float64) float64 { return x * y }
		case "/":
			f = func(x, y float64) float64 {
				if y == 0 {
					return NaN
				}
				return x / y
			}
		case "<":
			f = func(x, y float64) float64 { return b2f(x < y) }
		case ">":
			f = func(x, y float64) float64 { return b2f(x > y) }
		case "<=":
			f = func(x, y float64) float64 { return b2f(x <= y) }
		case ">=":
			f = func(x, y float64) float64 { return b2f(x >= y) }
		case "==":
			f = func(x, y float64) float64 { return b2f(x == y) }
		case "!=":
			f = func(x, y float64) float64 { return b2f(x != y) }
		case "and":
			f = func(x, y float64) float64 { return b2f(truthy(x) && truthy(y)) }
		case "or":
			f = func(x, y float64) float64 { return b2f(truthy(x) || truthy(y)) }
		}
		return mapS(e.n, func(i int) float64 { return f(a[i], b[i]) }), nil
	case "call":
		return n.call(e)
	}
	return nil, fmt.Errorf("bad node")
}

func (n *node) call(e *evalEnv) ([]float64, error) {
	var args [][]float64
	for _, a := range n.args {
		v, err := a.eval(e)
		if err != nil {
			return nil, err
		}
		args = append(args, v)
	}
	need := func(k int) error {
		if len(args) != k {
			return fmt.Errorf("%s() takes %d argument(s), got %d", n.name, k, len(args))
		}
		return nil
	}
	// integer length from a constant argument
	ln := func(k int) (int, error) {
		if k >= len(args) || e.n == 0 {
			return 0, fmt.Errorf("%s(): missing length", n.name)
		}
		v := args[k][0]
		if isNaN(v) || v < 1 || v > 1000 {
			return 0, fmt.Errorf("%s(): length must be 1..1000", n.name)
		}
		return int(math.Round(v)), nil
	}
	num := func(k int) float64 { return args[k][0] }
	s := e.s
	type f1 = func([]float64, int) []float64
	ma := map[string]f1{"sma": SMA, "ema": EMA, "wma": WMA, "hma": HMA, "dema": DEMA, "tema": TEMA, "rsi": RSI, "stdev": STDEV,
		"highest": HIGHEST, "lowest": LOWEST, "linreg_slope": LINREG_SLOPE}
	if fn, ok := ma[n.name]; ok {
		if err := need(2); err != nil {
			return nil, err
		}
		p, err := ln(1)
		if err != nil {
			return nil, err
		}
		return fn(args[0], p), nil
	}
	switch n.name {
	case "prev":
		if err := need(2); err != nil {
			return nil, err
		}
		p, err := ln(1)
		if err != nil {
			return nil, err
		}
		return mapS(e.n, func(i int) float64 { return at(args[0], i-p) }), nil
	case "cross_up", "cross_down", "crossup", "crossdown", "crossover", "crossunder":
		if err := need(2); err != nil {
			return nil, err
		}
		up := n.name == "cross_up" || n.name == "crossup" || n.name == "crossover"
		return mapS(e.n, func(i int) float64 {
			if up {
				return b2f(crossUp(args[0], args[1], i))
			}
			return b2f(crossDown(args[0], args[1], i))
		}), nil
	case "rising", "falling":
		if err := need(2); err != nil {
			return nil, err
		}
		p, err := ln(1)
		if err != nil {
			return nil, err
		}
		return mapS(e.n, func(i int) float64 {
			if n.name == "rising" {
				return b2f(args[0][i] > at(args[0], i-p))
			}
			return b2f(args[0][i] < at(args[0], i-p))
		}), nil
	case "abs":
		if err := need(1); err != nil {
			return nil, err
		}
		return mapS(e.n, func(i int) float64 { return math.Abs(args[0][i]) }), nil
	case "max", "min":
		if err := need(2); err != nil {
			return nil, err
		}
		return mapS(e.n, func(i int) float64 {
			if n.name == "max" {
				return math.Max(args[0][i], args[1][i])
			}
			return math.Min(args[0][i], args[1][i])
		}), nil
	case "roc":
		if err := need(2); err != nil {
			return nil, err
		}
		p, err := ln(1)
		if err != nil {
			return nil, err
		}
		x := args[0]
		return mapS(e.n, func(i int) float64 { return (x[i]/at(x, i-p) - 1) * 100 }), nil
	case "zscore":
		if err := need(2); err != nil {
			return nil, err
		}
		p, err := ln(1)
		if err != nil {
			return nil, err
		}
		m, sd := SMA(args[0], p), STDEV(args[0], p)
		return mapS(e.n, func(i int) float64 { return (args[0][i] - m[i]) / sd[i] }), nil
	case "cmo":
		if err := need(2); err != nil {
			return nil, err
		}
		p, err := ln(1)
		if err != nil {
			return nil, err
		}
		v := args[0]
		return mapS(e.n, func(i int) float64 {
			if i < p {
				return NaN
			}
			u, d := 0.0, 0.0
			for j := i - p + 1; j <= i; j++ {
				x := v[j] - v[j-1]
				if x > 0 {
					u += x
				} else {
					d -= x
				}
			}
			if u+d == 0 {
				return 0
			}
			return (u - d) / (u + d) * 100
		}), nil
	case "macd", "macd_signal", "macd_hist":
		k := 3
		if n.name != "macd" {
			k = 4
		}
		if err := need(k); err != nil {
			return nil, err
		}
		f, err := ln(1)
		if err != nil {
			return nil, err
		}
		sl, err := ln(2)
		if err != nil {
			return nil, err
		}
		sg := 9
		if k == 4 {
			if sg, err = ln(3); err != nil {
				return nil, err
			}
		}
		line, sig, hist := MACD(args[0], f, sl, sg)
		return map[string][]float64{"macd": line, "macd_signal": sig, "macd_hist": hist}[n.name], nil
	case "bb_upper", "bb_lower":
		if err := need(3); err != nil {
			return nil, err
		}
		p, err := ln(1)
		if err != nil {
			return nil, err
		}
		_, up, lo := BOLL(args[0], p, num(2))
		if n.name == "bb_upper" {
			return up, nil
		}
		return lo, nil
	case "bb_mid":
		if err := need(2); err != nil {
			return nil, err
		}
		p, err := ln(1)
		if err != nil {
			return nil, err
		}
		return SMA(args[0], p), nil
	case "atr":
		if err := need(1); err != nil {
			return nil, err
		}
		p, err := ln(0)
		if err != nil {
			return nil, err
		}
		return ATR(s.h, s.l, s.c, p), nil
	case "keltner_upper", "keltner_lower":
		if err := need(2); err != nil {
			return nil, err
		}
		p, err := ln(0)
		if err != nil {
			return nil, err
		}
		em, a, k := EMA(s.c, p), ATR(s.h, s.l, s.c, p), num(1)
		if n.name == "keltner_upper" {
			return mapS(e.n, func(i int) float64 { return em[i] + k*a[i] }), nil
		}
		return mapS(e.n, func(i int) float64 { return em[i] - k*a[i] }), nil
	case "adx", "plus_di", "minus_di":
		if err := need(1); err != nil {
			return nil, err
		}
		p, err := ln(0)
		if err != nil {
			return nil, err
		}
		pl, mi, ad := DMI(s.h, s.l, s.c, p)
		return map[string][]float64{"adx": ad, "plus_di": pl, "minus_di": mi}[n.name], nil
	case "supertrend":
		if err := need(2); err != nil {
			return nil, err
		}
		p, err := ln(0)
		if err != nil {
			return nil, err
		}
		return SUPERTREND(s.h, s.l, s.c, p, num(1)), nil
	case "psar":
		if err := need(2); err != nil {
			return nil, err
		}
		return PSAR(s.h, s.l, num(0), num(1)), nil
	case "stoch_k", "stoch_d":
		p, err := ln(0)
		if err != nil {
			return nil, err
		}
		d := 3
		if len(args) > 1 {
			if d, err = ln(1); err != nil {
				return nil, err
			}
		}
		k, dd := STOCH(s.h, s.l, s.c, p, d)
		if n.name == "stoch_k" {
			return k, nil
		}
		return dd, nil
	case "williams_r":
		p, err := ln(0)
		if err != nil {
			return nil, err
		}
		hh, ll := HIGHEST(s.h, p), LOWEST(s.l, p)
		return mapS(e.n, func(i int) float64 {
			if hh[i] == ll[i] {
				return -50
			}
			return (hh[i] - s.c[i]) / (hh[i] - ll[i]) * -100
		}), nil
	case "cci":
		p, err := ln(0)
		if err != nil {
			return nil, err
		}
		tp := mapS(e.n, func(i int) float64 { return (s.h[i] + s.l[i] + s.c[i]) / 3 })
		m := SMA(tp, p)
		return mapS(e.n, func(i int) float64 {
			if i < p-1 {
				return NaN
			}
			md := 0.0
			for j := i - p + 1; j <= i; j++ {
				md += math.Abs(tp[j] - m[i])
			}
			md /= float64(p)
			if md == 0 {
				return 0
			}
			return (tp[i] - m[i]) / (0.015 * md)
		}), nil
	case "mfi":
		p, err := ln(0)
		if err != nil {
			return nil, err
		}
		tp := mapS(e.n, func(i int) float64 { return (s.h[i] + s.l[i] + s.c[i]) / 3 })
		return mapS(e.n, func(i int) float64 {
			if i < p {
				return NaN
			}
			u, d := 0.0, 0.0
			for j := i - p + 1; j <= i; j++ {
				f := tp[j] * s.v[j]
				if tp[j] > tp[j-1] {
					u += f
				} else {
					d += f
				}
			}
			if d == 0 {
				return 100
			}
			return 100 - 100/(1+u/d)
		}), nil
	case "obv":
		o := make([]float64, e.n)
		for i := 1; i < e.n; i++ {
			d := 0.0
			if s.c[i] > s.c[i-1] {
				d = s.v[i]
			} else if s.c[i] < s.c[i-1] {
				d = -s.v[i]
			}
			o[i] = o[i-1] + d
		}
		return o, nil
	}
	return nil, fmt.Errorf("unknown function %s()", n.name)
}

func skillsSorted() []Skill {
	l := SKILLS.List()
	sort.Slice(l, func(i, j int) bool { return l[i].Created > l[j].Created })
	return l
}
