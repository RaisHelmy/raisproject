// Runs the deployed TS backtest over real candles for one rule per template × several catalogue
// variants, so verify_test.go can check the Go port signal-for-signal.
import { backtest, TEMPLATES } from "../../raistrade/src/shared/strategies";
import { CATALOG } from "../../raistrade/src/shared/library";
import { readFileSync } from "fs";
import { gunzipSync } from "zlib";
const file = process.argv[2]!;
const candles = gunzipSync(readFileSync(file)).toString().trim().split("\n").map((l) => { const f = l.split(",").map(Number); f[0] *= 1000; return f as any; });
const out: any[] = [];
for (const t of TEMPLATES) {
  if (!t.modes.includes("STOCK")) continue;
  const { rows } = CATALOG.page({ template: t.id, mode: "STOCK", offset: 0, limit: 100000 });
  const pick = rows.length ? [0, 1, 7, 13, 101].map((k) => rows[(k * 7919) % rows.length]!) : [];
  for (const r of pick) {
    const cfg = { template: r.template, mode: "STOCK" as const, code: "US.AAPL", ktype: "K_5M", params: r.params, amount: 10, expiry: 60, money_mgmt: "FIXED" as const, stop_loss_pct: 1, take_profit_pct: 2, fees: false };
    const b = backtest(cfg, candles);
    out.push({ id: r.id, trades: b.trades, wins: b.wins, pnl: b.pnl });
  }
}
console.log(JSON.stringify(out));
