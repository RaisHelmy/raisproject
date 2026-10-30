import { useEffect, useState } from "react";
import { createPortal } from "react-dom";
import { usMarket, untilText, type USMarket } from "../shared/usMarket";
import { myMarket, type MYMarket } from "../shared/myMarket";
import { DEMO } from "./demo/clock";

// Real US market status for users — so a moving simulated chart is never mistaken for live trading.

export function useUSMarket(): USMarket {
  const [m, setM] = useState(() => usMarket());
  useEffect(() => { const t = setInterval(() => setM(usMarket()), 30_000); return () => clearInterval(t); }, []);
  return m;
}

export function useMYMarket(): MYMarket {
  const [m, setM] = useState(() => myMarket());
  useEffect(() => { const t = setInterval(() => setM(myMarket()), 30_000); return () => clearInterval(t); }, []);
  return m;
}
const isMY = (code?: string) => !!code && code.startsWith("MY.");
const MY_DOT: Record<string, string> = { open: "🟢", pre: "🟡", break: "🍽", preclose: "🟡", tal: "🟡", closed: "🔴" };

const localWhen = (ts: number) => new Date(ts).toLocaleString(undefined, { weekday: "short", day: "numeric", month: "short", hour: "numeric", minute: "2-digit" });
const DOT: Record<string, string> = { open: "🟢", pre: "🟡", after: "🟡", overnight: "🌙", closed: "🔴" };

/** Top-bar chip: "🔴 US market closed · opens Mon 9:30 PM (2d 3h)". Click for details. */
export function MarketClock() {
  const m = useUSMarket();
  const [open, setOpen] = useState(false);
  if (DEMO) return null;
  const now = Date.now();
  const text = m.phase === "open" ? `US market open · closes ${new Date(m.closesAt!).toLocaleTimeString(undefined, { hour: "numeric", minute: "2-digit" })}`
    : `US market ${m.label.toLowerCase()} · opens ${localWhen(m.nextOpen)} (${untilText(m.nextOpen - now)})`;
  return (
    <>
      <button className={`badge border-0 ${m.phase === "open" ? "text-bg-success" : m.phase === "closed" ? "text-bg-danger" : "text-bg-warning"}`} style={{ cursor: "pointer" }} title={m.detail} onClick={() => setOpen(true)}>
        {DOT[m.phase]} {text}
      </button>
      <BursaChip />
      {open && createPortal(
        <div className="modal d-block rt-modal" onClick={() => setOpen(false)}>
          <div className="modal-dialog" onClick={(e) => e.stopPropagation()}>
            <div className="modal-content panel">
              <div className="modal-header"><h5 className="modal-title mb-0">{DOT[m.phase]} US stock market: {m.label}</h5><button className="btn-close ms-auto" onClick={() => setOpen(false)} /></div>
              <div className="modal-body small">
                <p className="mb-2">{m.detail}.</p>
                {m.phase === "open"
                  ? <p className="mb-2">Real trading is live until <b>{localWhen(m.closesAt!)}</b> your time.</p>
                  : <p className="mb-2">Next regular open: <b>{localWhen(m.nextOpen)}</b> your time — in <b>{untilText(m.nextOpen - now)}</b>. moomoo orders placed now wait until then.</p>}
                <table className="table table-sm small-table mb-2" style={{ tableLayout: "fixed" }}>
                  <tbody>
                    <tr><td>Regular session</td><td>9:30 AM – 4:00 PM New York (Mon–Fri)</td></tr>
                    <tr><td style={{ whiteSpace: "normal" }}>Pre-market / After-hours</td><td style={{ whiteSpace: "normal" }}>4:00–9:30 AM · 4:00–8:00 PM New York</td></tr>
                    <tr><td>moomoo overnight</td><td style={{ whiteSpace: "normal" }}>8:00 PM – 4:00 AM New York, Sun–Thu nights (selected stocks)</td></tr>
                  </tbody>
                </table>
                <div className="fee-check mid mb-0"><b>Why do charts still move?</b> RaisTrade's <b>Demo</b> market is a simulation that runs 24/7 for practice. It is not the real market. Real moomoo prices (agent / Stocks ticket) only move while the US market trades.</div>
              </div>
            </div>
          </div>
        </div>, document.body)}
    </>
  );
}

/** Top-bar chip for Bursa Malaysia; hover for session times. */
function BursaChip() {
  const m = useMYMarket();
  const text = m.phase === "open" ? `Bursa open · until ${new Date(m.closesAt!).toLocaleTimeString(undefined, { hour: "numeric", minute: "2-digit" })}`
    : `Bursa ${m.label.toLowerCase()} · opens ${localWhen(m.nextOpen)}`;
  return <span className={`badge ms-1 d-none d-md-inline ${m.phase === "open" ? "text-bg-success" : m.phase === "closed" ? "text-bg-danger" : "text-bg-warning"}`} style={{ cursor: "help" }}
    title={`${m.detail}.\nBursa Malaysia (Malaysia time, Mon–Fri): 9:00 AM–12:30 PM and 2:30–4:45 PM, trading at last 4:50–5:00 PM. No pre-market, after-hours or overnight trading.`}>{MY_DOT[m.phase]} {text}</span>;
}

/** Banner over the simulated chart, stronger while the real market is closed. */
export function SimulatedNotice({ code }: { code?: string }) {
  const us = useUSMarket(), my = useMYMarket();
  const m = isMY(code) ? { ...my, label: `Bursa Malaysia ${my.label.toLowerCase()}` } : { ...us, label: `US market ${us.label.toLowerCase()}` };
  if (DEMO) return null;
  const closed = m.phase !== "open";
  return (
    <div className={`small px-2 py-1 mb-1 rounded ${closed ? "fee-check mid" : "text-secondary"}`}>
      🕹 <b>Simulated practice price</b> — this chart moves 24/7 and is not the real market.
      {closed && <> The real <b>{m.label}</b> (opens {localWhen(m.nextOpen)}, in {untilText(m.nextOpen - Date.now())}).</>}
    </div>
  );
}

const EXT_HELP: Record<string, string> = {
  pre: "Pre-market (4:00–9:30 AM New York). This is NOT the normal trading session.",
  after: "After-hours (4:00–8:00 PM New York). This is NOT the normal trading session.",
  overnight: "moomoo overnight session (8:00 PM–4:00 AM New York, selected stocks like TSLA). This is NOT the normal trading session.",
  closed: "The US market is fully closed (weekend or holiday) — even extended-hours orders wait.",
};

/** ⚠ icon that explains, on hover / tap, what trading outside normal hours means. */
export function ExtendedHoursWarning({ phase }: { phase: string }) {
  const [show, setShow] = useState(false);
  return (
    <span className="position-relative d-inline-block" tabIndex={0} aria-label="Outside normal trading hours — details"
      onMouseEnter={() => setShow(true)} onMouseLeave={() => setShow(false)} onFocus={() => setShow(true)} onBlur={() => setShow(false)} onClick={() => setShow((v) => !v)}
      style={{ cursor: "help" }}>
      <span className="badge text-bg-warning">⚠ Not normal hours</span>
      {show && (
        <span className="position-absolute start-0 mt-1 p-2 rounded shadow small text-start" role="tooltip"
          style={{ top: "100%", zIndex: 1080, width: 300, maxWidth: "80vw", background: "var(--bs-body-bg)", color: "var(--bs-body-color)", border: "1px solid var(--bs-warning)", whiteSpace: "normal", fontWeight: 400 }}>
          <b>⚠ Trading outside normal market hours</b><br />
          {EXT_HELP[phase] ?? "Normal US hours are 9:30 AM–4:00 PM New York."}
          <ul className="mb-1 ps-3 mt-1">
            <li><b>Fewer buyers and sellers</b> — your order may fill slowly, partly, or not at all.</li>
            <li><b>Wider gap between buy and sell prices</b> — you may pay more / receive less.</li>
            <li><b>Bigger price jumps</b> — news can move prices sharply, and the price at the open can be very different.</li>
            <li><b>Limit orders only</b> — you set the worst price you accept. Market and stop orders are not allowed.</li>
          </ul>
          Normal hours: 9:30 AM–4:00 PM New York ({localWhen(usMarket().nextOpen).replace(/^\w+,?\s*/, "next: ")} your time).
        </span>
      )}
    </span>
  );
}

/** "Fill outside regular hours" checkbox for US limit orders, with the warning while outside normal hours. */
export function ExtendedHoursToggle({ value, onChange }: { value: boolean; onChange: (v: boolean) => void }) {
  const m = useUSMarket();
  return (
    <div className="d-flex align-items-center flex-wrap gap-2 small">
      <label className="form-check mb-0 d-flex align-items-center gap-1">
        <input className="form-check-input mt-0" type="checkbox" checked={value} onChange={(e) => onChange(e.target.checked)} />
        <span>Fill outside regular hours <span className="text-secondary">(pre-market, after-hours, overnight)</span></span>
      </label>
      {value && m.phase !== "open" && <ExtendedHoursWarning phase={m.phase} />}
    </div>
  );
}

/** Note for real moomoo orders: when they can actually fill. */
export function OrderTimingNote({ extended = false, symbol }: { extended?: boolean; symbol?: string }) {
  const m = useUSMarket(), my = useMYMarket();
  if (isMY(symbol)) {
    if (my.phase === "open") return <div className="small text-up">🟢 Bursa Malaysia open — orders can fill until {localWhen(my.closesAt!)}.</div>;
    return <div className="small fee-check mid py-1">{MY_DOT[my.phase]} Bursa Malaysia {my.label.toLowerCase()}{my.holiday ? ` (${my.holiday})` : ""}: {my.detail}. Next session <b>{localWhen(my.nextOpen)}</b> (in {untilText(my.nextOpen - Date.now())}). Bursa has no extended-hours trading.</div>;
  }
  if (m.phase === "open") return <div className="small text-up">🟢 US market open — paper orders can fill now.</div>;
  if (extended && m.phase !== "closed")
    return <div className="small fee-check mid py-1 d-flex align-items-center flex-wrap gap-2"><ExtendedHoursWarning phase={m.phase} /><span>{DOT[m.phase]} US {m.label.toLowerCase()} session: your limit order <b>can fill now</b>, with thin trading and wider prices.</span></div>;
  return <div className="small fee-check mid py-1">{DOT[m.phase]} US market {m.label.toLowerCase()}{m.holiday ? ` (${m.holiday})` : ""}: your order is accepted now but <b>won't fill until {localWhen(m.nextOpen)}</b> (in {untilText(m.nextOpen - Date.now())}).{m.phase !== "closed" && !extended && <> Tick <b>Fill outside regular hours</b> to trade now.</>}</div>;
}
