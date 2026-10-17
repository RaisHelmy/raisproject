package main

// OpenAI-compatible client for vLLM on the DGX Spark (Qwen3-Coder-30B). The model is
// auto-detected from /models. When nothing answers, AI features are disabled; the rest of
// the app (market, charts, library, backtests, manual paper trading) keeps working.

import (
	"bytes"
	"encoding/json"
	"fmt"
	"net/http"
	"regexp"
	"strings"
	"sync"
	"time"
)

type LLM struct {
	URL, Key, want string

	mu      sync.Mutex
	model   string
	ok      bool
	checked time.Time
	err     string
}

type Msg struct {
	Role    string `json:"role"`
	Content string `json:"content"`
}

func NewLLM(url, model, key string) *LLM {
	l := &LLM{URL: strings.TrimRight(url, "/"), want: model, Key: key}
	go l.probe()
	return l
}

func (l *LLM) auth(r *http.Request) {
	if l.Key != "" {
		r.Header.Set("Authorization", "Bearer "+l.Key)
	}
}

func (l *LLM) probe() {
	req, _ := http.NewRequest("GET", l.URL+"/models", nil)
	l.auth(req)
	resp, err := (&http.Client{Timeout: 3 * time.Second}).Do(req)
	ok, model, msg := false, "", ""
	if err != nil {
		msg = err.Error()
	} else {
		var d struct {
			Data []struct {
				ID string `json:"id"`
			} `json:"data"`
		}
		if resp.StatusCode == 200 && json.NewDecoder(resp.Body).Decode(&d) == nil && len(d.Data) > 0 {
			ok, model = true, d.Data[0].ID
			for _, m := range d.Data {
				if l.want != "" && m.ID == l.want {
					model = m.ID
				}
			}
		} else {
			msg = fmt.Sprintf("status %d", resp.StatusCode)
		}
		resp.Body.Close()
	}
	l.mu.Lock()
	l.ok, l.err, l.checked = ok, msg, time.Now()
	if ok {
		l.model = model
	}
	l.mu.Unlock()
}

func (l *LLM) Online() bool {
	l.mu.Lock()
	stale := time.Since(l.checked) > 10*time.Second
	ok := l.ok
	l.mu.Unlock()
	if stale {
		go l.probe()
	}
	return ok
}

func (l *LLM) Status() map[string]any {
	on := l.Online()
	l.mu.Lock()
	defer l.mu.Unlock()
	return map[string]any{"online": on, "model": l.model, "url": l.URL, "error": l.err}
}

func (l *LLM) Model() string {
	l.mu.Lock()
	defer l.mu.Unlock()
	return l.model
}

var ErrNoLLM = fmt.Errorf("no AI model detected at LLM_URL — start vLLM on the DGX Spark (AI features are disabled until then)")

func (l *LLM) Chat(msgs []Msg, maxTokens int, temp float64) (string, error) {
	if !l.Online() {
		return "", ErrNoLLM
	}
	body, _ := json.Marshal(map[string]any{"model": l.Model(), "messages": msgs, "max_tokens": maxTokens, "temperature": temp})
	req, _ := http.NewRequest("POST", l.URL+"/chat/completions", bytes.NewReader(body))
	req.Header.Set("Content-Type", "application/json")
	l.auth(req)
	resp, err := (&http.Client{Timeout: 180 * time.Second}).Do(req)
	if err != nil {
		go l.probe()
		return "", err
	}
	defer resp.Body.Close()
	var d struct {
		Choices []struct {
			Message struct {
				Content string `json:"content"`
			} `json:"message"`
		} `json:"choices"`
		Error any `json:"error"`
	}
	if err := json.NewDecoder(resp.Body).Decode(&d); err != nil {
		return "", err
	}
	if resp.StatusCode != 200 || len(d.Choices) == 0 {
		return "", fmt.Errorf("llm status %d: %v", resp.StatusCode, d.Error)
	}
	return stripThink(d.Choices[0].Message.Content), nil
}

var thinkRe = regexp.MustCompile(`(?s)<think>.*?</think>`)

func stripThink(s string) string { return strings.TrimSpace(thinkRe.ReplaceAllString(s, "")) }

// extractJSON pulls the first JSON object/array out of a model reply (handles ```json fences).
func extractJSON(s string, open, close byte) string {
	i := strings.IndexByte(s, open)
	if i < 0 {
		return ""
	}
	depth, inStr, esc := 0, false, false
	for j := i; j < len(s); j++ {
		c := s[j]
		switch {
		case esc:
			esc = false
		case c == '\\' && inStr:
			esc = true
		case c == '"':
			inStr = !inStr
		case inStr:
		case c == open:
			depth++
		case c == close:
			depth--
			if depth == 0 {
				return s[i : j+1]
			}
		}
	}
	return ""
}
