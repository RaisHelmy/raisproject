# Token Titans — AI trading on DGX Spark
Our team's hackathon product, built by **Token Titans**.
A paper-trading demo for the NVIDIA DGX Spark hackathon. It's one Go binary, built with the standard library only, plus one plain HTML page. There are no CDNs, so the page works air-gapped.
It **never places real orders**: the moomoo-style account is simulated, with moomoo MY fees and spread applied.

## What's in it
- **Market data:** about 3,100 symbols (S&P 500, Nasdaq, Bursa Shariah list, FX, crypto, gold) with real 5-minute, 1-hour and daily history.
  - **Online:** watched symbols get live Yahoo data.
  - **Offline:** each symbol replays its own real history, shifted so it ends "now". It then keeps going with a block bootstrap of its real 5-minute bars, and inside each bar the price ticks along a path that touches the bar's high and low. So the charts still look real without internet.
- **Strategy library:** the same library as deployed RaisTrade: 100 templates, a 972,050-rule catalogue and a 3,070-rule ranked pool. It's ported to Go and checked against the TS code: `go test` confirms the catalogue is identical and 495 sampled backtests match trade for trade.
- **⚡ One-click AI trading:**
  1. Scan the market (~2,000 US stocks in about 1.5s).
  2. Backtest about 1,800 library rules on the top 8 picks.
  3. Send the results to Qwen on the DGX, which returns suggestions.
  4. You pick one; it's executed as a paper trade.
  5. Qwen writes a summary.
- **💬 Chat:** preset questions, plus Qwen can call tools: quotes, scan, best strategies, backtest, search, account, and placing paper orders.
- **🧠 AI skills:** Qwen writes a new strategy in a small expression language. The app validates it, backtests it on 5 stocks, then adds it to the library and to one-click AI.
- **No model running?** Everything still works except one-click AI, chat and skill generation, which show as disabled. They switch on by themselves when the model shows up (it's checked every 10s).

## Run
```
./tokentitans fetch          # once, while online: downloads history into ./data (~320 MB, ~8 min)
./tokentitans                # http://localhost:8080 — works with no internet after the fetch
```
Build: `go build -o tokentitans .`. For the Spark (ARM64): `GOOS=linux GOARCH=arm64 go build -o tokentitans-arm64 .`
To run it on another machine, copy the binary and the `data/` folder.

| env | default | |
|---|---|---|
| `LLM_URL` | `http://localhost:8000/v1` | vLLM on the DGX, e.g. `http://<spark-ip>:8000/v1` |
| `LLM_MODEL` | first model from `/models` | e.g. `Qwen/Qwen3-Coder-30B-A3B-Instruct` |
| `LLM_API_KEY` | empty | |
| `MARKET_MODE` | `auto` | `auto` = live when online, otherwise sim · `sim` = always offline replay (safest for a stage demo) |
| `SIM_SPEED` | `1` | e.g. `10` makes the offline market move 10× faster |
| `START_CASH` | `100000` | paper account, USD |
| `DATA_DIR` | `data` | |
| `ADDR` | `:8080` | |

The chat agent uses a plain-text `<tool>{...}</tool>` protocol, so vLLM doesn't need tool-calling flags.

## Files
`market.go` live/sim prices · `data.go` fetch + storage · `indicators.go` `templates.go` `catalog.go` `backtest.go` the library port · `ai.go` scan + one-click · `chat.go` chat agent + skill generation · `skills.go` skill expression language · `llm.go` vLLM client · `account.go` paper account · `web/index.html` UI.
`tools/dump_meta.ts` and `tools/parity.ts` regenerate `library/meta.json` and `library/parity.json` from the deployed TS (run them with bun from this folder).
