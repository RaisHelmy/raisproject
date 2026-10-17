// Token Titans — thin paper-trading demo for the NVIDIA DGX Spark hackathon.
//
//   tokentitans fetch          download history for ~3,000 symbols into ./data (needs internet once)
//   tokentitans                run the app on :8080 (works fully offline)
//
// Only outbound calls: market data (Yahoo) when online, and the local LLM (vLLM on DGX Spark).
// No real orders are ever placed.
package main

import (
	"embed"
	"encoding/json"
	"flag"
	"io/fs"
	"log"
	"net/http"
	"os"
	"strconv"
	"strings"
	"time"
)

//go:embed web
var webFS embed.FS

func env(k, def string) string {
	if v := os.Getenv(k); v != "" {
		return v
	}
	return def
}

func nowStamp() string { return time.Now().Format("2006-01-02 15:04:05") }

type App struct {
	mkt  *Market
	acct *Account
	llm  *LLM
}

func main() {
	dataDir := env("DATA_DIR", "data")
	if len(os.Args) > 1 && os.Args[1] == "fetch" {
		fl := flag.NewFlagSet("fetch", flag.ExitOnError)
		dir := fl.String("data", dataDir, "data directory")
		w := fl.Int("workers", 6, "parallel downloads")
		all := fl.Bool("refresh", false, "re-download files that already exist")
		fl.Parse(os.Args[2:])
		runFetch(*dir, *w, !*all)
		return
	}
	os.MkdirAll(dataDir, 0o755)
	loadUniverseFile(dataDir)
	SKILLS.Load(dataDir)
	speed, _ := strconv.ParseFloat(env("SIM_SPEED", "1"), 64)
	cash, _ := strconv.ParseFloat(env("START_CASH", "100000"), 64)
	app := &App{
		mkt:  NewMarket(dataDir, env("MARKET_MODE", "auto"), speed),
		acct: NewAccount(dataDir, cash),
		llm:  NewLLM(env("LLM_URL", "http://localhost:8000/v1"), os.Getenv("LLM_MODEL"), os.Getenv("LLM_API_KEY")),
	}
	go library() // build the ranked pool + catalogue index in the background
	go fams()

	sub, _ := fs.Sub(webFS, "web")
	http.Handle("/", http.FileServer(http.FS(sub)))
	app.routes()

	addr := env("ADDR", ":8080")
	log.Printf("Token Titans on %s · %d symbols with history · market=%s · llm=%s", addr, len(app.mkt.AvailableCodes()), app.mkt.mode, app.llm.URL)
	if len(app.mkt.AvailableCodes()) == 0 {
		log.Printf("WARNING: no history in %s/hist — run `tokentitans fetch` once while online", dataDir)
	}
	log.Fatal(http.ListenAndServe(addr, nil))
}

func writeJSON(w http.ResponseWriter, v any) {
	w.Header().Set("Content-Type", "application/json")
	json.NewEncoder(w).Encode(v)
}

func httpErr(w http.ResponseWriter, code int, msg string) {
	w.Header().Set("Content-Type", "application/json")
	w.WriteHeader(code)
	json.NewEncoder(w).Encode(map[string]string{"error": msg})
}

func qi(r *http.Request, k string, def int) int {
	if v, err := strconv.Atoi(r.URL.Query().Get(k)); err == nil {
		return v
	}
	return def
}

func (app *App) needLLM(w http.ResponseWriter) bool {
	if !app.llm.Online() {
		httpErr(w, 503, ErrNoLLM.Error())
		return false
	}
	return true
}

func (app *App) routes() {
	m, a := app.mkt, app.acct

	http.HandleFunc("/api/state", func(w http.ResponseWriter, r *http.Request) {
		writeJSON(w, map[string]any{
			"market": m.Source(), "llm": app.llm.Status(), "account": a.Snapshot(m, 30),
			"counts": map[string]int{"universe": len(universe()), "available": len(m.AvailableCodes()), "catalog": catalogSize(),
				"pool": len(library()), "templates": len(TEMPLATES), "skills": len(SKILLS.List())},
		})
	})

	http.HandleFunc("/api/search", func(w http.ResponseWriter, r *http.Request) {
		var out []Instrument
		for _, i := range searchUniverse(r.URL.Query().Get("q"), 60) {
			if m.Available(i.Code) {
				out = append(out, i)
				if len(out) == 25 {
					break
				}
			}
		}
		writeJSON(w, out)
	})

	http.HandleFunc("/api/quotes", func(w http.ResponseWriter, r *http.Request) {
		var out []Quote
		for _, c := range strings.Split(r.URL.Query().Get("codes"), ",") {
			if c != "" && m.Available(c) {
				out = append(out, m.Quote(c, true))
			}
		}
		writeJSON(w, out)
	})

	http.HandleFunc("/api/candles", func(w http.ResponseWriter, r *http.Request) {
		q := r.URL.Query()
		code, tf := q.Get("code"), orStr(q.Get("tf"), "5m")
		if !m.Available(code) {
			httpErr(w, 404, "no data for "+code)
			return
		}
		c, src := m.Candles(code, tf, true)
		n := qi(r, "n", 400)
		if len(c) > n {
			c = c[len(c)-n:]
		}
		writeJSON(w, map[string]any{"code": code, "tf": tf, "source": src, "candles": c, "quote": m.Quote(code, false)})
	})

	http.HandleFunc("/api/order", func(w http.ResponseWriter, r *http.Request) {
		var o struct {
			Code string  `json:"code"`
			Side string  `json:"side"`
			Qty  float64 `json:"qty"`
		}
		json.NewDecoder(r.Body).Decode(&o)
		f, err := a.Place(m, o.Code, o.Side, o.Qty, "manual", "")
		if err != nil {
			httpErr(w, 400, err.Error())
			return
		}
		writeJSON(w, f)
	})

	http.HandleFunc("/api/reset", func(w http.ResponseWriter, r *http.Request) { a.Reset(); writeJSON(w, "ok") })

	http.HandleFunc("/api/templates", func(w http.ResponseWriter, r *http.Request) {
		type T struct {
			TemplateMeta
			Rules int `json:"rules"`
		}
		var out []T
		for _, f := range fams() {
			out = append(out, T{*f.tpl, f.size})
		}
		writeJSON(w, map[string]any{"templates": out, "presets": PRESETS, "goals": META.Goals})
	})

	http.HandleFunc("/api/library", func(w http.ResponseWriter, r *http.Request) {
		q := r.URL.Query()
		rows, total := catalogPage(PageOpts{Template: q.Get("template"), Preset: q.Get("preset"), Goal: q.Get("goal"), Mode: q.Get("mode"),
			MM: q.Get("mm"), Offset: qi(r, "offset", 0), Limit: min(qi(r, "limit", 50), 200)})
		writeJSON(w, map[string]any{"rows": rows, "total": total})
	})

	http.HandleFunc("/api/backtest", func(w http.ResponseWriter, r *http.Request) {
		var b struct{ Code, Rule string }
		json.NewDecoder(r.Body).Decode(&b)
		rule := ruleByID(b.Rule)
		if rule == nil || !m.Available(b.Code) {
			httpErr(w, 400, "unknown rule or symbol")
			return
		}
		res, ok := runRule(m, rule, b.Code, nil, true)
		if !ok {
			httpErr(w, 400, "not enough history for this timeframe")
			return
		}
		writeJSON(w, map[string]any{"result": res, "rule": rule, "preset": PRESET_BY_ID[rule.Preset]})
	})

	http.HandleFunc("/api/best", func(w http.ResponseWriter, r *http.Request) {
		code := r.URL.Query().Get("code")
		if !m.Available(code) {
			httpErr(w, 404, "no data")
			return
		}
		t0 := time.Now()
		rules := stockRules()
		res := BestRules(m, code, rules, 10)
		writeJSON(w, map[string]any{"rows": res, "tested": len(rules), "ms": time.Since(t0).Milliseconds()})
	})

	http.HandleFunc("/api/scan", func(w http.ResponseWriter, r *http.Request) {
		t0 := time.Now()
		rows := Scan(m, r.URL.Query().Get("market"), nil)
		n := len(rows)
		if len(rows) > 50 {
			rows = rows[:50]
		}
		writeJSON(w, map[string]any{"rows": rows, "scanned": n, "ms": time.Since(t0).Milliseconds()})
	})

	// ---- AI (requires the DGX model) ----

	http.HandleFunc("/api/ai/run", func(w http.ResponseWriter, r *http.Request) {
		if !app.needLLM(w) {
			return
		}
		var b struct{ Market string }
		json.NewDecoder(r.Body).Decode(&b)
		w.Header().Set("Content-Type", "application/x-ndjson")
		fl, _ := w.(http.Flusher)
		enc := json.NewEncoder(w)
		OneClick(m, a, app.llm, b.Market, func(e Event) {
			enc.Encode(e)
			if fl != nil {
				fl.Flush()
			}
		})
	})

	http.HandleFunc("/api/ai/execute", func(w http.ResponseWriter, r *http.Request) {
		if !app.needLLM(w) {
			return
		}
		var s Suggestion
		json.NewDecoder(r.Body).Decode(&s)
		writeJSON(w, ExecuteSuggestion(m, a, app.llm, s))
	})

	http.HandleFunc("/api/chat/presets", func(w http.ResponseWriter, r *http.Request) { writeJSON(w, PRESET_QUESTIONS) })

	http.HandleFunc("/api/chat", func(w http.ResponseWriter, r *http.Request) {
		if !app.needLLM(w) {
			return
		}
		var b struct{ Messages []Msg }
		json.NewDecoder(r.Body).Decode(&b)
		if len(b.Messages) > 20 {
			b.Messages = b.Messages[len(b.Messages)-20:]
		}
		reply, calls, err := app.Chat(b.Messages)
		if err != nil {
			httpErr(w, 502, err.Error())
			return
		}
		writeJSON(w, map[string]any{"reply": reply, "tools": calls})
	})

	http.HandleFunc("/api/skills", func(w http.ResponseWriter, r *http.Request) {
		if r.Method == "DELETE" {
			SKILLS.Delete(r.URL.Query().Get("id"))
		}
		writeJSON(w, map[string]any{"skills": skillsSorted(), "dsl": DSL_DOC})
	})

	http.HandleFunc("/api/skills/generate", func(w http.ResponseWriter, r *http.Request) {
		if !app.needLLM(w) {
			return
		}
		var b struct{ Idea string }
		json.NewDecoder(r.Body).Decode(&b)
		if strings.TrimSpace(b.Idea) == "" {
			b.Idea = "a novel strategy that combines trend and volatility"
		}
		sk, err := app.GenerateSkill(b.Idea)
		if err != nil {
			httpErr(w, 422, err.Error())
			return
		}
		writeJSON(w, sk)
	})
}
