package main

import (
	"bufio"
	"compress/gzip"
	"encoding/csv"
	"encoding/json"
	"fmt"
	"io"
	"log"
	"net/http"
	"os"
	"path/filepath"
	"strconv"
	"strings"
	"sync"
	"sync/atomic"
	"time"
)

// Candle mirrors the TS tuple: [time ms, open, high, low, close, volume].
type Candle [6]float64

func (c Candle) T() float64 { return c[0] }
func (c Candle) O() float64 { return c[1] }
func (c Candle) H() float64 { return c[2] }
func (c Candle) L() float64 { return c[3] }
func (c Candle) C() float64 { return c[4] }
func (c Candle) V() float64 { return c[5] }

// Timeframes we keep on disk. Yahoo limits: 5m → 60 days, 60m → 730 days.
var TF_FETCH = []struct{ TF, Interval, Range string }{
	{"5m", "5m", "60d"}, {"60m", "60m", "730d"}, {"1d", "1d", "5y"},
}

var httpc = &http.Client{Timeout: 15 * time.Second}

func histPath(dataDir, code, tf string) string {
	return filepath.Join(dataDir, "hist", strings.ReplaceAll(code, "/", "_")+"."+tf+".csv.gz")
}

// fetchYahoo downloads OHLCV candles for a moomoo-style code.
func fetchYahoo(code, interval, rng string) ([]Candle, error) {
	u := "https://query1.finance.yahoo.com/v8/finance/chart/" + yahooSymbol(code) + "?interval=" + interval + "&range=" + rng
	req, _ := http.NewRequest("GET", u, nil)
	req.Header.Set("User-Agent", "Mozilla/5.0")
	resp, err := httpc.Do(req)
	if err != nil {
		return nil, err
	}
	defer resp.Body.Close()
	if resp.StatusCode != 200 {
		return nil, fmt.Errorf("yahoo %s: status %d", code, resp.StatusCode)
	}
	var d struct {
		Chart struct {
			Result []struct {
				Timestamp  []int64 `json:"timestamp"`
				Indicators struct {
					Quote []struct {
						Open, High, Low, Close []*float64
						Volume                 []*float64
					} `json:"quote"`
				} `json:"indicators"`
			} `json:"result"`
		} `json:"chart"`
	}
	if err := json.NewDecoder(resp.Body).Decode(&d); err != nil {
		return nil, err
	}
	if len(d.Chart.Result) == 0 || len(d.Chart.Result[0].Indicators.Quote) == 0 {
		return nil, fmt.Errorf("yahoo %s: empty", code)
	}
	r := d.Chart.Result[0]
	q := r.Indicators.Quote[0]
	var out []Candle
	for i, ts := range r.Timestamp {
		if i >= len(q.Close) || q.Close[i] == nil || q.Open[i] == nil || q.High[i] == nil || q.Low[i] == nil {
			continue
		}
		v := 0.0
		if i < len(q.Volume) && q.Volume[i] != nil {
			v = *q.Volume[i]
		}
		out = append(out, Candle{float64(ts * 1000), *q.Open[i], *q.High[i], *q.Low[i], *q.Close[i], v})
	}
	return out, nil
}

func saveCandles(path string, cs []Candle) error {
	os.MkdirAll(filepath.Dir(path), 0o755)
	tmp := path + ".tmp"
	f, err := os.Create(tmp)
	if err != nil {
		return err
	}
	zw := gzip.NewWriter(f)
	w := bufio.NewWriter(zw)
	p := func(v float64) string { return strconv.FormatFloat(v, 'g', 7, 64) }
	for _, c := range cs {
		fmt.Fprintf(w, "%d,%s,%s,%s,%s,%d\n", int64(c[0]/1000), p(c[1]), p(c[2]), p(c[3]), p(c[4]), int64(c[5]))
	}
	w.Flush()
	zw.Close()
	f.Close()
	return os.Rename(tmp, path)
}

func loadCandles(path string) ([]Candle, error) {
	f, err := os.Open(path)
	if err != nil {
		return nil, err
	}
	defer f.Close()
	zr, err := gzip.NewReader(f)
	if err != nil {
		return nil, err
	}
	r := csv.NewReader(zr)
	r.ReuseRecord = true
	var out []Candle
	for {
		rec, err := r.Read()
		if err == io.EOF {
			break
		}
		if err != nil || len(rec) < 6 {
			return out, err
		}
		var c Candle
		for k := 0; k < 6; k++ {
			c[k], _ = strconv.ParseFloat(rec[k], 64)
		}
		c[0] *= 1000
		out = append(out, c)
	}
	return out, nil
}

// buildUniverse extends the deployed universe with S&P 500 and Nasdaq-listed common stocks.
func buildUniverse() []Instrument {
	var out []Instrument
	seen := map[string]bool{}
	for _, i := range META.Universe {
		seen[i.Code] = true
	}
	add := func(sym, name, sector string) {
		sym = strings.TrimSpace(strings.ReplaceAll(sym, "-", "."))
		code := "US." + sym
		if sym == "" || seen[code] {
			return
		}
		seen[code] = true
		out = append(out, Instrument{Code: code, Name: name, Cls: "stock", Lot: 1, Board: "US", Sector: sector})
	}
	if resp, err := httpc.Get("https://raw.githubusercontent.com/datasets/s-and-p-500-companies/main/data/constituents.csv"); err == nil {
		rows, _ := csv.NewReader(resp.Body).ReadAll()
		resp.Body.Close()
		for i, r := range rows {
			if i > 0 && len(r) > 2 {
				add(r[0], r[1], r[2])
			}
		}
	}
	if resp, err := httpc.Get("https://www.nasdaqtrader.com/dynamic/SymDir/nasdaqlisted.txt"); err == nil {
		sc := bufio.NewScanner(resp.Body)
		for sc.Scan() {
			f := strings.Split(sc.Text(), "|")
			// Global Select (Q) + Global Market (G), non-test, non-ETF, normal financial status.
			if len(f) < 8 || f[0] == "Symbol" || f[3] != "N" || f[6] != "N" || f[4] != "N" || (f[2] != "Q" && f[2] != "G") {
				continue
			}
			name := f[1]
			if strings.Contains(name, "Warrant") || strings.Contains(name, "Right") || strings.Contains(name, "Unit") || strings.Contains(name, "Preferred") {
				continue
			}
			if k := strings.Index(name, " - "); k > 0 {
				name = name[:k]
			}
			add(f[0], name, "")
		}
		resp.Body.Close()
	}
	return out
}

// runFetch is the `fetch` subcommand: downloads history for the whole universe so the demo can
// replay realistic markets with no internet.
func runFetch(dataDir string, workers int, onlyMissing bool) {
	extra := buildUniverse()
	if len(extra) > 0 {
		b, _ := json.MarshalIndent(extra, "", " ")
		os.MkdirAll(dataDir, 0o755)
		os.WriteFile(filepath.Join(dataDir, "universe.json"), b, 0o644)
	}
	loadUniverseFile(dataDir)
	list := universe()
	log.Printf("fetch: %d instruments × %d timeframes → %s", len(list), len(TF_FETCH), dataDir)

	type job struct{ code, tf, interval, rng string }
	jobs := make(chan job)
	var done, failed int64
	total := int64(len(list) * len(TF_FETCH))
	var wg sync.WaitGroup
	for w := 0; w < workers; w++ {
		wg.Add(1)
		go func() {
			defer wg.Done()
			for j := range jobs {
				p := histPath(dataDir, j.code, j.tf)
				if _, err := os.Stat(p); err == nil && onlyMissing {
					atomic.AddInt64(&done, 1)
					continue
				}
				var cs []Candle
				var err error
				for try := 0; try < 3; try++ {
					if cs, err = fetchYahoo(j.code, j.interval, j.rng); err == nil {
						break
					}
					time.Sleep(time.Duration(try+1) * 2 * time.Second)
				}
				if err == nil && len(cs) > 50 {
					err = saveCandles(p, cs)
				} else if err == nil {
					err = fmt.Errorf("only %d bars", len(cs))
				}
				if err != nil {
					atomic.AddInt64(&failed, 1)
				}
				if n := atomic.AddInt64(&done, 1); n%200 == 0 || n == total {
					log.Printf("fetch: %d/%d (failed %d)", n, total, atomic.LoadInt64(&failed))
				}
			}
		}()
	}
	for _, i := range list {
		for _, t := range TF_FETCH {
			jobs <- job{i.Code, t.TF, t.Interval, t.Range}
		}
	}
	close(jobs)
	wg.Wait()
	log.Printf("fetch: done, %d failed (delisted / no data symbols are skipped at runtime)", failed)
}
