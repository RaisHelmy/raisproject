// Session rescan: backtests each running robot and the library alternatives on the same asset/timeframe.
// Agent sessions send real moomoo candles; otherwise the simulated market history is used.
import { type Candle } from "../shared/market";
import { type ComboStats, evaluate, finalize, historyFor } from "../shared/combos";
import { LIBRARY, PRESET_BY_ID, type LibRule } from "../shared/library";

export interface RescanJob { ruleId: number; code: string; presets: string[]; current: LibRule; candles: Candle[] | null }
export type RescanMsg = { type: "progress"; done: number; total: number } | { type: "done"; results: { ruleId: number; current: ComboStats | null; alts: ComboStats[] }[] };

const off = Number((self.name || "").split("off:")[1] || 0);
if (off) { const real = Date.now.bind(Date); Date.now = () => real() + off; }

self.onmessage = (e: MessageEvent<{ jobs: RescanJob[] }>) => {
  const cache = new Map<string, Candle[]>(), now = Date.now(), out: { ruleId: number; current: ComboStats | null; alts: ComboStats[] }[] = [];
  const pool = (j: RescanJob) => LIBRARY.filter((r) => j.presets.includes(r.preset));
  const total = e.data.jobs.reduce((s, j) => s + pool(j).length + 1, 0);
  let done = 0;
  for (const j of e.data.jobs) {
    const candles = j.candles ?? historyFor(cache, j.code, PRESET_BY_ID[j.presets[0]!]!, now);
    if (candles.length < 60) { out.push({ ruleId: j.ruleId, current: null, alts: [] }); done += pool(j).length + 1; continue; }
    const all: ComboStats[] = [];
    let current: ComboStats | null = null;
    try { current = evaluate(j.current, j.code, candles); all.push(current); } catch { /* template can't be replayed */ }
    for (const r of pool(j)) {
      try { all.push(evaluate(r, j.code, candles)); } catch { /* skip */ }
      if (++done % 25 === 0) (self as unknown as Worker).postMessage({ type: "progress", done, total } satisfies RescanMsg);
    }
    done++;
    finalize(all);
    out.push({ ruleId: j.ruleId, current, alts: all.filter((x) => x !== current).sort((a, b) => b.score - a.score).slice(0, 12) });
  }
  (self as unknown as Worker).postMessage({ type: "done", results: out } satisfies RescanMsg);
};
