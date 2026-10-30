import { useEffect, useRef, useState } from "react";
import Highcharts from "highcharts/highstock";
import { BY_CODE, klines, priceAt } from "../shared/market";
import { api, money } from "./api";
import { AssetIcon, useNow } from "./Watchlist";
import { useAgent, useSource } from "./source";
import { chartColors, useTheme } from "./theme";

// Live status of every open robot trade: current price, unrealised P/L, a mini P/L chart since entry, time held
// and where it sits between its stop-loss and take-profit. moomoo paper → moomoo's live prices (agent, every 2 s)
// and 5-minute moomoo bars for the charts; Demo → the simulated market.

interface Trade { id: number; rule_id: number; rule_name: string; code: string; kind: string; side: string; qty: number; entry_price: number | null; status: string; opened_at: number }
interface Rule { id: number; stop_loss_pct: number | null; take_profit_pct: number | null; exit_only?: number; ktype: string; pos_qty: number; entry_price: number | null }

const held = (ms: number) => { const m = Math.floor(ms / 60000); return m < 60 ? `${m}m` : m < 1440 ? `${Math.floor(m / 60)}h ${m % 60}m` : `${Math.floor(m / 1440)}d ${Math.floor((m % 1440) / 60)}h`; };
const dec = (code: string, v: number) => v.toFixed(BY_CODE[code]?.decimals ?? (v < 10 ? 3 : 2));

/** Mini Highcharts area chart of unrealised P/L since entry; zero line = entry price. */
function Spark({ points }: { points: [number, number][] }) {
  const el = useRef<HTMLDivElement>(null);
  const theme = useTheme();
  useEffect(() => {
    if (!el.current || points.length < 2) return;
    const C = chartColors(), last = points.at(-1)![1], col = last >= 0 ? C.up : C.down;
    const ch = Highcharts.chart(el.current, {
      chart: { type: "area", height: 34, width: 140, margin: [2, 0, 2, 0], backgroundColor: "transparent", animation: false, style: { overflow: "visible" } },
      title: { text: undefined }, credits: { enabled: false }, legend: { enabled: false }, exporting: { enabled: false } as any,
      xAxis: { type: "datetime", visible: false }, yAxis: { visible: true, title: { text: undefined }, labels: { enabled: false }, gridLineWidth: 0, plotLines: [{ value: 0, color: C.axis, width: 1, dashStyle: "Dot" }] },
      tooltip: { outside: true, xDateFormat: "%b %e %H:%M", pointFormatter: function (this: any) { return `<b>${this.y >= 0 ? "+" : ""}${this.y.toFixed(2)}</b> P/L`; }, backgroundColor: C.tipBg, borderColor: C.axis, style: { color: C.fg, fontSize: "11px" } },
      plotOptions: { series: { animation: false, lineWidth: 1.5, marker: { enabled: false }, states: { hover: { lineWidthPlus: 0 } } }, area: { threshold: 0, color: col, fillOpacity: 0.18, negativeColor: C.down } },
      series: [{ type: "area", data: points }],
    });
    return () => ch.destroy();
  }, [points, theme]);
  return points.length < 2 ? <span className="text-secondary" style={{ fontSize: ".7rem" }}>waiting for bars…</span> : <div ref={el} style={{ width: 140, height: 34 }} />;
}

export function OpenPositions({ trades }: { trades: Trade[] }) {
  const now = useNow(2000);
  const src = useSource();
  const agentId = src.kind === "agent" ? src.id : null;
  const agent = useAgent(agentId);
  const [rules, setRules] = useState<Rule[]>([]);
  const [bars, setBars] = useState<Record<string, number[][]>>({});
  useEffect(() => { const l = () => api("/api/rules").then((r) => setRules(r.data)).catch(() => {}); l(); const t = setInterval(l, 10_000); return () => clearInterval(t); }, [agentId]);
  const open = trades.filter((t) => t.status === "OPEN" && t.kind === "STOCK");
  const codes = [...new Set(open.map((t) => t.code))].sort().join(",");
  // 5-minute bars per open stock for the mini charts (moomoo via the agent, or the simulated market).
  useEffect(() => {
    if (!codes) return;
    let live = true;
    const load = async () => {
      const out: Record<string, number[][]> = {};
      for (const code of codes.split(",")) {
        if (agentId) { const r = await api(`/api/agents/${agentId}/chart?code=${encodeURIComponent(code)}&ktype=K_5M`).catch(() => null); out[code] = r?.data?.candles ?? []; }
        else out[code] = klines(code, "K_5M", 300);
      }
      if (live) setBars(out);
    };
    load(); const t = setInterval(load, 30_000);
    return () => { live = false; clearInterval(t); };
  }, [codes, agentId]);

  const livePx = agentId ? ((agent?.portfolio as any)?.positions ?? []) as { symbol: string; price: number }[] : null;
  const priceOf = (code: string) => (livePx ? livePx.find((p) => p.symbol === code)?.price ?? null : priceAt(code, now));

  const rows = open.map((t) => {
    const r = rules.find((x) => x.id === t.rule_id);
    const qty = r?.pos_qty || t.qty, entry = r?.entry_price ?? t.entry_price ?? 0, px = priceOf(t.code);
    const ch = px != null && entry ? ((px - entry) / entry) * 100 : null;
    const pnl = px != null && entry ? (px - entry) * qty : null;
    const sl = r?.stop_loss_pct ? entry * (1 - r.stop_loss_pct / 100) : null, tp = r?.take_profit_pct ? entry * (1 + r.take_profit_pct / 100) : null;
    const pos = px != null && sl != null && tp != null ? Math.max(0, Math.min(100, ((px - sl) / (tp - sl)) * 100)) : null;
    // P/L path since entry (bar closes after the trade opened, then the live price).
    const series: [number, number][] = entry ? (bars[t.code] ?? []).filter((c) => c[0]! >= t.opened_at - 5 * 60_000).map((c) => [c[0]!, (c[4]! - entry) * qty] as [number, number]) : [];
    if (pnl != null) series.push([now, pnl]);
    return { t, r, qty, entry, px, ch, pnl, value: px != null ? px * qty : null, sl, tp, pos, series };
  }).sort((a, b) => (a.pnl ?? 0) - (b.pnl ?? 0));
  if (!rows.length) return <div className="small text-secondary px-2 pb-2">No open robot positions right now.</div>;
  const total = rows.reduce((a, x) => a + (x.pnl ?? 0), 0), value = rows.reduce((a, x) => a + (x.value ?? 0), 0);
  const amt = (code: string, v: number) => (livePx ? `${v < 0 ? "−" : ""}${code.startsWith("HK.") ? "HK$" : "US$"}${Math.abs(v).toLocaleString(undefined, { maximumFractionDigits: 2 })}` : money(v));
  return (
    <div className="mb-3">
      <div className="d-flex flex-wrap align-items-baseline gap-3 px-2 mb-1">
        <div className="step-title mb-0">🟢 Open positions · live</div>
        <span className="small">{rows.length} open · value <b className="tabular">{amt(rows[0]!.t.code, value)}</b> · unrealised <b className={`tabular ${total >= 0 ? "text-up" : "text-down"}`}>{total >= 0 ? "+" : ""}{amt(rows[0]!.t.code, total)}</b></span>
        <span className="small text-secondary">{livePx ? "moomoo live prices (every 2 s) · charts: moomoo 5-min bars" : "simulated prices"}</span>
      </div>
      <div className="table-responsive">
        <table className="table table-sm small-table tabular mb-0 align-middle">
          <thead><tr><th>Robot</th><th className="text-end">Qty</th><th className="text-end">Entry</th><th className="text-end">Now</th><th className="text-end">Change</th><th className="text-end">Unrealised P/L</th><th>P/L since entry</th><th className="text-end">Value</th><th>Held</th><th style={{ minWidth: 170 }}>Stop ← → Target</th></tr></thead>
          <tbody>{rows.map((x) => (
            <tr key={x.t.id}>
              <td><AssetIcon code={x.t.code} size={18} /> {x.t.rule_name}{x.r?.exit_only ? <span className="badge text-bg-secondary ms-1" title="Guardian: manages a position RaisTrade adopted from moomoo; only sells">🛡 exit-only</span> : null}</td>
              <td className="text-end">{x.qty}</td>
              <td className="text-end">{dec(x.t.code, x.entry)}</td>
              <td className="text-end">{x.px != null ? dec(x.t.code, x.px) : "—"}</td>
              <td className={`text-end ${(x.ch ?? 0) >= 0 ? "text-up" : "text-down"}`}>{x.ch == null ? "—" : `${x.ch >= 0 ? "+" : ""}${x.ch.toFixed(2)}%`}</td>
              <td className={`text-end fw-semibold ${(x.pnl ?? 0) >= 0 ? "text-up" : "text-down"}`}>{x.pnl == null ? "—" : `${x.pnl >= 0 ? "+" : ""}${amt(x.t.code, x.pnl)}`}</td>
              <td><Spark points={x.series} /></td>
              <td className="text-end">{x.value == null ? "—" : amt(x.t.code, x.value)}</td>
              <td>{held(now - x.t.opened_at)}</td>
              <td>{x.pos == null ? <span className="text-secondary">{x.sl ? `stop ${dec(x.t.code, x.sl)}` : "no stop"} · {x.tp ? `target ${dec(x.t.code, x.tp)}` : "signal exit"}</span> : (
                <div title={`Stop-loss ${dec(x.t.code, x.sl!)} (−${x.r!.stop_loss_pct}%) · take-profit ${dec(x.t.code, x.tp!)} (+${x.r!.take_profit_pct}%)`}>
                  <div className="d-flex justify-content-between" style={{ fontSize: ".65rem" }}><span className="text-down">{dec(x.t.code, x.sl!)}</span><span className="text-up">{dec(x.t.code, x.tp!)}</span></div>
                  <div className="position-relative rounded" style={{ height: 6, background: "linear-gradient(90deg, var(--bs-danger) 0%, var(--bs-secondary-bg) 50%, var(--bs-success) 100%)" }}>
                    <span className="position-absolute rounded-circle border border-2 border-body" style={{ width: 10, height: 10, top: -2, left: `calc(${x.pos}% - 5px)`, background: "var(--bs-body-color)" }} />
                  </div>
                </div>)}</td>
            </tr>))}</tbody>
        </table>
      </div>
    </div>
  );
}
