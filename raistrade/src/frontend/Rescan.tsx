import { useRef, useState } from "react";
import { PRESETS, type LibRule } from "../shared/library";
import { type ComboStats, VERDICT, comboConfig, ruleOf } from "../shared/combos";
import { TEMPLATE_BY_ID } from "../shared/strategies";
import { type Candle } from "../shared/market";
import { api, money } from "./api";
import { AssetIcon } from "./Watchlist";
import { toast } from "./toast";
import { DEMO, DEMO_OFFSET } from "./demo/clock";
import type { Rule } from "./AutoTrade";
import type { RescanJob, RescanMsg } from "./rescan.worker";

// 🔄 Rescan: mid-session health check. Backtests each running robot on the latest bars next to the library
// alternatives for the same asset and timeframe, then suggests replacing weak robots or adding strong ones.

type R = Rule & { pos_qty?: number };
interface Replace { kind: "replace"; rule: R; cur: ComboStats | null; alt: ComboStats; why: string[] }
interface Keep { kind: "keep"; rule: R; cur: ComboStats | null; why: string }
interface Add { kind: "add"; alt: ComboStats; amount: number; why: string }
type Suggestion = Replace | Keep | Add;

const GOOD = new Set(["ROBUST", "PROMISING"]);
const pct = (x: number) => `${(x * 100).toFixed(0)}%`;
const altName = (s: ComboStats) => `${ruleOf(s).name}`;

/** Library presets this robot's settings belong to (same mode, candles and expiry), closest stop/target first. */
function presetsFor(r: R) {
  const m = PRESETS.filter((p) => p.mode === r.mode && p.ktype === r.ktype && (r.mode !== "BINARY" || p.expiry === r.expiry));
  const d = (p: (typeof PRESETS)[number]) => Math.abs((p.sl ?? 0) - (r.stop_loss_pct ?? 0)) + Math.abs((p.tp ?? 0) - (r.take_profit_pct ?? 0));
  return m.sort((a, b) => d(a) - d(b)).map((p) => p.id);
}

function decide(rules: R[], results: { ruleId: number; current: ComboStats | null; alts: ComboStats[] }[]): Suggestion[] {
  const out: Suggestion[] = [], used = new Set(rules.map((r) => `${r.code}|${r.template}|${r.params}`));
  const taken = new Set<string>();
  for (const res of results) {
    const rule = rules.find((r) => r.id === res.ruleId)!, cur = res.current;
    const alt = res.alts.find((a) => GOOD.has(a.verdict) && a.pnl > 0 && !used.has(`${a.code}|${ruleOf(a).template}|${JSON.stringify(ruleOf(a).params)}`) && !taken.has(a.key));
    const n = rule.wins + rule.losses;
    const why: string[] = [];
    if ((rule.loss_streak ?? 0) >= 2) why.push(`${rule.loss_streak} losses in a row tonight`);
    if (rule.pnl < 0) why.push(`losing ${money(rule.pnl)} in this session`);
    if (cur && cur.pnl <= 0) why.push(`its backtest on the latest bars is negative (${cur.retPct.toFixed(2)}%)`);
    if (cur && cur.verdict === "UNSTABLE") why.push("its recent results are unstable");
    if (cur && n >= 5 && rule.mode === "BINARY" && rule.wins / n < cur.winRate - 0.15) why.push(`live win rate ${pct(rule.wins / n)} is far below its backtest ${pct(cur.winRate)}`);
    if (!cur) why.push("it couldn't be re-tested on the latest bars");
    const better = alt && alt.score >= Math.max((cur?.score ?? 0) + 10, 25);
    if (alt && better && (why.length || alt.score >= (cur?.score ?? 0) + 20)) {
      if (!why.length) why.push(`a much stronger strategy is available (score ${alt.score} vs ${cur?.score ?? "—"})`);
      taken.add(alt.key);
      out.push({ kind: "replace", rule, cur, alt, why });
    } else {
      out.push({ kind: "keep", rule, cur, why: why.length ? `Watch it: ${why.join("; ")} — but no clearly better alternative was found.` : `Still healthy (score ${cur?.score ?? "—"}, ${cur ? VERDICT[cur.verdict].label.toLowerCase() : "not re-tested"}).` });
    }
  }
  // Add: the strongest unused consistent strategies on the session's assets (max 3, one per asset).
  const amountOf = (code: string) => rules.find((r) => r.code === code)?.amount ?? 1;
  const seenCode = new Set<string>();
  const adds = results.flatMap((r) => r.alts).filter((a) => a.verdict === "ROBUST" && a.score >= 30 && !taken.has(a.key)
    && !used.has(`${a.code}|${ruleOf(a).template}|${JSON.stringify(ruleOf(a).params)}`) && !rules.some((r) => r.code === a.code && r.template === ruleOf(a).template))
    .sort((a, b) => b.score - a.score);
  for (const a of adds) {
    if (seenCode.has(a.code) || out.filter((x) => x.kind === "add").length >= 3) continue;
    seenCode.add(a.code); taken.add(a.key);
    out.push({ kind: "add", alt: a, amount: amountOf(a.code), why: `Consistent on the latest bars: score ${a.score}, ${pct(a.winRate)} wins over ${a.trades} trades, ${a.retPct >= 0 ? "+" : ""}${a.retPct.toFixed(2)}%, max drawdown ${a.maxDD.toFixed(2)}%.` });
  }
  return out;
}

const body = (lib: LibRule, code: string, amount: number) => {
  const cfg = comboConfig(lib, code);
  return { ...cfg, amount, name: `${lib.name} · ${code}`.slice(0, 60) };
};

export function SessionRescan({ rules, agentId, onChanged }: { rules: R[]; agentId: number | null; onChanged: () => void }) {
  const [busy, setBusy] = useState<string | null>(null);
  const [progress, setProgress] = useState<number | null>(null);
  const [list, setList] = useState<Suggestion[] | null>(null);
  const [at, setAt] = useState<number | null>(null);
  const [done, setDone] = useState<Set<string>>(new Set());
  const w = useRef<Worker | null>(null);
  const running = rules.filter((r) => r.status === "ACTIVE");

  async function scan() {
    if (!running.length) { toast.err("No running robots to rescan"); return; }
    setBusy("scan"); setProgress(0); setList(null); setDone(new Set());
    try {
      const jobs: RescanJob[] = [];
      for (const r of running) {
        const presets = presetsFor(r);
        if (!presets.length) continue;
        let candles: Candle[] | null = null;
        if (agentId) { // Agent sessions trade on real moomoo bars — rescan on the same bars.
          const c = await api(`/api/agents/${agentId}/chart?code=${encodeURIComponent(r.code)}&ktype=${r.ktype}`).catch(() => null);
          candles = (c?.data?.candles ?? []) as Candle[];
        }
        jobs.push({ ruleId: r.id, code: r.code, presets, candles,
          current: { id: `current-${r.id}`, name: r.name, template: r.template, params: JSON.parse(r.params), preset: presets[0]!, isDefault: false, mm: r.money_mgmt } });
      }
      w.current?.terminate();
      const wk = new Worker(new URL("./rescan.worker.ts", import.meta.url), { type: "module", name: DEMO ? `off:${DEMO_OFFSET}` : "rescan" });
      w.current = wk;
      wk.onmessage = (e: MessageEvent<RescanMsg>) => {
        if (e.data.type === "progress") setProgress(e.data.done / e.data.total);
        else { setList(decide(running, e.data.results)); setAt(Date.now()); setBusy(null); setProgress(null); wk.terminate(); }
      };
      wk.onerror = () => { toast.err("Rescan failed"); setBusy(null); setProgress(null); };
      wk.postMessage({ jobs });
    } catch (e) { toast.err((e as Error).message); setBusy(null); setProgress(null); }
  }

  async function accept(s: Replace | Add, key: string, ask = true) {
    const lib = ruleOf(s.alt);
    if (s.kind === "replace") {
      const pos = s.rule.pos_qty ?? 0;
      if (ask && !confirm(`Replace robot "${s.rule.name}"\nwith "${lib.name}" on ${s.alt.code} (same stake)?${pos > 0 ? `\n\n⚠ The old robot holds ${pos} share(s). They stay in your account but the new robot will NOT manage or sell them — close them yourself if needed.` : ""}`)) return false;
    } else if (ask && !confirm(`Add robot "${lib.name}" on ${s.alt.code}?`)) return false;
    setBusy(key);
    try {
      // New robot first: if it can't be created, the old one keeps running.
      await api("/api/rules", { body: body(lib, s.alt.code, s.kind === "replace" ? s.rule.amount : s.amount) });
      if (s.kind === "replace") await api(`/api/rules/${s.rule.id}`, { method: "DELETE" });
      setDone((d) => new Set(d).add(key));
      toast.ok(s.kind === "replace" ? `Replaced: ${s.rule.name} → ${lib.name}` : `Added: ${lib.name} · ${s.alt.code}`);
      onChanged();
      return true;
    } catch (e) { toast.err((e as Error).message); return false; }
    finally { setBusy(null); }
  }

  const actionable = (list ?? []).map((s, i) => [s, `s${i}`] as const).filter(([s, k]) => s.kind !== "keep" && !done.has(k)) as [Replace | Add, string][];
  async function acceptAll() {
    if (!confirm(`Apply all ${actionable.length} suggestions (replace / add robots)?`)) return;
    for (const [s, k] of actionable) await accept(s, k, false);
  }

  return (
    <div className="panel p-3 mb-3 border border-info-subtle">
      <div className="d-flex flex-wrap align-items-center gap-2">
        <h6 className="fw-bold mb-0">🔄 Rescan robots</h6>
        <span className="small text-secondary">Seeing something odd? Re-test every running robot on the latest {agentId ? "real moomoo" : "market"} bars and get suggestions to replace or add strategies.</span>
        <button className="btn btn-sm btn-accent ms-auto" disabled={!!busy || !running.length} onClick={scan}>{busy === "scan" ? `Scanning… ${Math.round((progress ?? 0) * 100)}%` : list ? "🔄 Rescan again" : "🔄 Rescan"}</button>
      </div>
      {list && <>
        <div className="d-flex align-items-center gap-2 mt-2 small text-secondary">
          <span>Scanned {running.length} robot{running.length === 1 ? "" : "s"} at {new Date(at!).toLocaleTimeString()} · {actionable.length} suggestion{actionable.length === 1 ? "" : "s"}</span>
          {actionable.length > 1 && <button className="btn btn-sm btn-outline-success ms-auto" disabled={!!busy} onClick={acceptAll}>✓ Accept all ({actionable.length})</button>}
        </div>
        <div className="d-flex flex-column gap-2 mt-2">
          {list.map((s, i) => {
            const key = `s${i}`, applied = done.has(key);
            if (s.kind === "keep") return (
              <div key={key} className="d-flex align-items-center gap-2 small border rounded px-2 py-1">
                <AssetIcon code={s.rule.code} size={18} /><b>{s.rule.name}</b>
                <span className="badge text-bg-secondary">KEEP</span><span className="text-secondary">{s.why}</span>
              </div>
            );
            const lib = ruleOf(s.alt), tpl = TEMPLATE_BY_ID[lib.template];
            return (
              <div key={key} className={`border rounded p-2 ${applied ? "opacity-50" : ""}`}>
                <div className="d-flex flex-wrap align-items-center gap-2">
                  <AssetIcon code={s.alt.code} size={18} />
                  {s.kind === "replace"
                    ? <><span className="badge text-bg-warning">REPLACE</span><b>{s.rule.name}</b><span>→</span><b className="text-up">{altName(s.alt)}</b></>
                    : <><span className="badge text-bg-info">ADD</span><b className="text-up">{altName(s.alt)}</b><span className="text-secondary">on {s.alt.code}</span></>}
                  <span className={`badge ${VERDICT[s.alt.verdict].cls}`} title={VERDICT[s.alt.verdict].tip}>{VERDICT[s.alt.verdict].label}</span>
                  {applied ? <span className="ms-auto small text-up">✓ Applied</span>
                    : <button className="btn btn-sm btn-success ms-auto" disabled={!!busy} onClick={() => accept(s, key)}>{busy === key ? "Applying…" : s.kind === "replace" ? "✓ Accept — replace strategy" : "✓ Accept — add robot"}</button>}
                </div>
                <div className="small mt-1">
                  {s.kind === "replace" ? <>Why: {s.why.join("; ")}.</> : s.why}
                </div>
                <div className="small text-secondary tabular mt-1">
                  {s.kind === "replace" && <>Now: {TEMPLATE_BY_ID[s.rule.template]?.name} — {s.cur ? <>score {s.cur.score}, {pct(s.cur.winRate)} wins, {s.cur.retPct >= 0 ? "+" : ""}{s.cur.retPct.toFixed(2)}%</> : "not re-tested"} · </>}
                  New: {tpl?.name} — score {s.alt.score}, {pct(s.alt.winRate)} wins over {s.alt.trades} trades, {s.alt.retPct >= 0 ? "+" : ""}{s.alt.retPct.toFixed(2)}%, max DD {s.alt.maxDD.toFixed(2)}% · same stake
                </div>
              </div>
            );
          })}
        </div>
        <div className="small text-secondary mt-2">Backtests on recent bars, not guarantees. A sudden anomaly (news, gaps) can break any strategy — if the whole market looks wrong, stopping the session is safer than swapping robots.{agentId ? " Scored on the real moomoo bars your agent uploaded." : " Scored on RaisTrade's simulated market, which mean-reverts by design, so results look better than real markets."}</div>
      </>}
    </div>
  );
}
