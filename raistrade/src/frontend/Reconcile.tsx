import { useEffect, useState } from "react";
import { api } from "./api";
import { toast } from "./toast";

// moomoo paper reconciliation (automatic): broker positions vs robot positions, and what the last checks changed.

interface Row { symbol: string; broker_qty: number; robots_qty: number; approved_outside_qty: number; diff: number; price: number | null; value: number | null }
interface Data { recon: { ok: boolean; fresh: boolean; at: number | null; rows: Row[]; cash: number | null; total_assets: number | null; market_value: number | null; open_orders: number } | null; issue: null; log?: { ts: number; changes: any[] }[] }

const usd = (v: number | null | undefined) => (v == null ? "—" : `US$${v.toLocaleString(undefined, { maximumFractionDigits: 0 })}`);

export function ReconcilePanel({ sessionId, onChanged }: { sessionId: number; onChanged: () => void }) {
  const [d, setD] = useState<Data | null>(null);
  const [busy, setBusy] = useState(false);
  const load = () => api(`/api/sessions/${sessionId}/reconcile`).then((r) => setD(r.data)).catch(() => {});
  useEffect(() => { load(); const t = setInterval(load, 15_000); return () => clearInterval(t); }, [sessionId]);
  if (!d?.recon) return null;
  const r = d.recon;
  const check = async () => { setBusy(true); try { await api(`/api/sessions/${sessionId}/reconcile`, { method: "POST" }); await load(); onChanged(); toast.ok("Reconciled with moomoo"); } catch (e) { toast.err((e as Error).message); } setBusy(false); };
  return (
    <div className={`panel p-3 mb-3 border ${r.ok ? "border-success-subtle" : "border-warning"}`}>
      <div className="d-flex flex-wrap align-items-center gap-2 mb-2">
        <h6 className="fw-bold mb-0">🔍 moomoo reconciliation · automatic</h6>
        {r.ok ? <span className="badge text-bg-success">✓ every moomoo position is managed by a robot</span> : <span className="badge text-bg-warning">fixing on the next check (≤ 1 min)</span>}
        <span className="small text-secondary">moomoo snapshot {r.at ? `${Math.round((Date.now() - r.at) / 1000)}s ago` : "—"}{!r.fresh && " (stale — is the agent online?)"}</span>
        <button className="btn btn-sm btn-outline-secondary ms-auto" disabled={busy} onClick={check}>Reconcile now</button>
      </div>
      <div className="small text-secondary mb-2">Every minute RaisTrade makes its robots' positions equal to moomoo's. Shares bought outside RaisTrade are taken over by that stock's robot, or by a <b>🛡 Guardian</b> robot that only sells (stop-loss −3%, take-profit +6%, EMA 9/21 trend exit on 15-min bars). Shares sold outside RaisTrade are removed from the robot. Nothing waits for approval.</div>
      {!!d.log?.length && <div className="small mb-2">{d.log.map((l) => <div key={l.ts}>🕒 {new Date(l.ts).toLocaleTimeString()}: {l.changes.map((c: any) => c.adopted ? `${c.symbol} +${c.adopted} → ${c.by}` : `${c.symbol} −${c.removed} from ${c.from}`).join(" · ")}</div>)}</div>}
      <div className="row g-2 small mb-2">
        <div className="col-6 col-md-3"><div className="text-secondary">Total assets</div><b>{usd(r.total_assets)}</b></div>
        <div className="col-6 col-md-3"><div className="text-secondary">Positions value</div><b>{usd(r.market_value)}</b></div>
        <div className="col-6 col-md-3"><div className="text-secondary">Cash</div><b className={(r.cash ?? 0) < 0 ? "text-down" : ""}>{usd(r.cash)}</b>{(r.cash ?? 0) < 0 && <div className="text-down" style={{ fontSize: ".7rem" }}>negative = borrowing on margin</div>}</div>
        <div className="col-6 col-md-3"><div className="text-secondary">Open orders</div><b>{r.open_orders}</b></div>
      </div>
      <div className="table-responsive">
        <table className="table table-sm small-table tabular mb-0">
          <thead><tr><th>Stock</th><th className="text-end">In moomoo</th><th className="text-end">RaisTrade robots</th><th className="text-end">Unmanaged</th><th className="text-end">Value</th></tr></thead>
          <tbody>{r.rows.map((x) => (
            <tr key={x.symbol} className={x.diff ? "table-danger" : ""}>
              <td>{x.symbol}</td><td className="text-end">{x.broker_qty}</td><td className="text-end">{x.robots_qty}</td><td className={`text-end ${x.diff ? "text-down fw-bold" : "text-secondary"}`}>{x.diff ? (x.diff > 0 ? "+" : "") + x.diff : "✓"}</td><td className="text-end">{usd(x.value)}</td>
            </tr>))}</tbody>
        </table>
      </div>
    </div>
  );
}
