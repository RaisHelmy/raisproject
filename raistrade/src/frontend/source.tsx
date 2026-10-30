import { useEffect, useRef, useState } from "react";
import { AgentChart } from "./AgentChart";
import { ExtendedHoursToggle, OrderTimingNote } from "./marketClock";
import { createPortal } from "react-dom";
import { api } from "./api";
import { DEMO } from "./demo/clock";
import { type Agent, Events, Portfolio, RealTrading, Strategy } from "./Agents";
import { toast } from "./toast";

// Data source for the top bar: the built-in Demo (simulated market) or one of your OpenD agents.
// The agent's account (paper or real) is chosen per agent in ⚙ Settings → OpenD agents. Real is read-only.

export type Source = { kind: "demo" } | { kind: "agent"; id: number; name: string };
const KEY = "rt.source";
const read = (): Source => { try { const v = JSON.parse(localStorage.getItem(KEY) ?? "null"); return v?.kind === "agent" && typeof v.id === "number" ? v : { kind: "demo" }; } catch { return { kind: "demo" }; } };
export function setSource(s: Source) { try { localStorage.setItem(KEY, JSON.stringify(s)); } catch { /* private mode */ } window.dispatchEvent(new Event("rt:source")); }
export function useSource(): Source {
  const [s, set] = useState<Source>(() => (DEMO ? { kind: "demo" } : read()));
  useEffect(() => { const f = () => set(read()); window.addEventListener("rt:source", f); return () => window.removeEventListener("rt:source", f); }, []);
  return DEMO ? { kind: "demo" } : s;
}

/** Live agent record for the selected source (polled). */
export function useAgent(id: number | null) {
  const [a, setA] = useState<Agent | null>(null);
  useEffect(() => {
    if (id == null) { setA(null); return; }
    const l = () => api("/api/agents").then((r) => setA((r.data as Agent[]).find((x) => x.id === id) ?? null)).catch(() => {});
    // Every 2 s (the agent re-prices the paper account every 2 s); paused while the tab is hidden.
    l(); const t = setInterval(() => { if (!document.hidden) l(); }, 2000); return () => clearInterval(t);
  }, [id]);
  return a;
}

export async function setAccountMode(a: { id: number; name: string }, mode: "paper" | "real") {
  if (mode === "real" && !confirm(`Show the REAL moomoo account of "${a.name}"?\n\nThis only changes what RaisTrade shows. Real-money ORDERS are controlled separately by "Enable real trading".`)) return false;
  try { await api(`/api/agents/${a.id}/account`, { body: { mode } }); toast.ok(mode === "real" ? "Real account selected (read-only) — updates within ~30 s" : "Paper account selected"); return true; }
  catch (e) { toast.err((e as Error).message); return false; }
}

export function SourceBadge() {
  const src = useSource();
  const a = useAgent(src.kind === "agent" ? src.id : null);
  const [open, setOpen] = useState(false);
  const [list, setList] = useState<Agent[] | null>(null);
  useEffect(() => { if (open) api("/api/agents").then((r) => setList(r.data)).catch(() => setList([])); }, [open]);
  const real = a?.account_mode === "real";
  const liveOn = !!a?.safety?.live?.active;
  const label = src.kind === "demo" ? "DEMO" : `🖥 ${src.name} · ${real ? "REAL" : "PAPER"}${liveOn ? " · 💰 LIVE" : ""}`;
  const cls = src.kind === "demo" ? "text-bg-warning" : real || liveOn ? "text-bg-danger" : "text-bg-success";
  if (DEMO) return <span className="badge text-bg-warning d-none d-sm-inline">DEMO</span>;
  return (
    <>
      <button className={`badge border-0 ${cls}`} style={{ cursor: "pointer" }} title="Choose where the account data comes from" onClick={() => setOpen(true)}>
        {label}{src.kind === "agent" && a && !a.online ? " · offline" : ""} ▾
      </button>
      {open && createPortal(
        <div className="modal d-block rt-modal" onClick={() => setOpen(false)}>
          <div className="modal-dialog" onClick={(e) => e.stopPropagation()}>
            <div className="modal-content panel">
              <div className="modal-header"><h5 className="modal-title mb-0">Account source</h5><button className="btn-close ms-auto" onClick={() => setOpen(false)} /></div>
              <div className="modal-body d-grid gap-2">
                <button className={`goal-card text-start ${src.kind === "demo" ? "active" : ""}`} onClick={() => { setSource({ kind: "demo" }); setOpen(false); }}>
                  <b>🕹 Demo</b><div className="small text-secondary">RaisTrade's simulated market and practice money.</div>
                </button>
                {list === null && <div className="small text-secondary">Loading agents…</div>}
                {list?.map((x) => (
                  <div key={x.id} className={`goal-card ${src.kind === "agent" && src.id === x.id ? "active" : ""}`}>
                    <button className="btn p-0 text-start w-100 border-0" onClick={() => { setSource({ kind: "agent", id: x.id, name: x.name }); setOpen(false); }}>
                      <b>🖥 {x.name}</b> <span className={`small ${x.online ? "text-up" : "text-secondary"}`}>{x.online ? "● online" : "○ offline"}</span>
                      <div className="small text-secondary">moomoo via OpenD · showing the <b>{x.account_mode === "real" ? "real (read-only)" : "paper"}</b> account{x.portfolio?.account ? ` ${x.portfolio.account}` : ""}</div>
                    </button>
                    <div className="seg seg-sm mt-2">
                      {(["paper", "real"] as const).map((m) => <button key={m} className={x.account_mode === m ? "active" : ""} onClick={async () => { if (await setAccountMode(x, m)) setList((l) => l?.map((y) => y.id === x.id ? { ...y, account_mode: m } : y) ?? null); }}>{m === "paper" ? "Paper" : "Real"}</button>)}
                    </div>
                  </div>
                ))}
                {list && !list.length && <div className="small text-secondary">No agents yet — add one in ⚙ Settings → OpenD agents.</div>}
              </div>
            </div>
          </div>
        </div>, document.body)}
    </>
  );
}

/** Top-bar totals for the selected agent account. */
export function AgentStrip({ id }: { id: number }) {
  const a = useAgent(id);
  const p = a?.portfolio;
  if (!p) return null;
  return (
    <div className="d-none d-md-flex gap-3 small tabular">
      <span className="text-secondary">{p.env === "real" ? "Real" : "Paper"} {p.account} <b className="text-body-emphasis">{p.currency === "MYR" ? "RM" : p.currency === "USD" ? "US$" : (p.currency ?? "") + " "}{p.total_assets?.toLocaleString(undefined, { maximumFractionDigits: 2 }) ?? "—"}</b>
        {" "}<span className={p.unrealised >= 0 ? "text-up" : "text-down"}>{p.unrealised >= 0 ? "+" : ""}{p.unrealised.toLocaleString(undefined, { maximumFractionDigits: 2 })}</span></span>
    </div>
  );
}

/** Account page for an agent source. */
export function AgentAccount({ id }: { id: number }) {
  const a = useAgent(id);
  if (!a) return <div className="panel p-3 small text-secondary">Loading agent…</div>;
  const real = a.account_mode === "real";
  const p = a.portfolio;
  return (
    <div className="panel p-3 mb-3">
      <div className="d-flex flex-wrap align-items-center gap-2 mb-2">
        <h5 className="fw-bold mb-0">🖥 {a.name}</h5>
        <span className={`badge ${a.online ? "text-bg-success" : "text-bg-secondary"}`}>{a.online ? "online" : "offline"}</span>
        <div className="seg seg-sm">
          {(["paper", "real"] as const).map((m) => <button key={m} className={a.account_mode === m ? "active" : ""} onClick={() => setAccountMode(a, m)}>{m === "paper" ? "Paper" : "Real"}</button>)}
        </div>
        {real && !a.safety?.live?.active && <span className="badge text-bg-danger">REAL account · view only · real trading is off</span>}
        <button className="btn btn-sm btn-outline-secondary ms-auto" onClick={() => setSource({ kind: "demo" })}>Back to Demo</button>
      </div>
      {p && (p as any).error ? <div className="fee-check bad">Can't read the {real ? "real" : "paper"} account: {(p as any).error}</div>
        : p && (p.env ?? "paper") === a.account_mode ? <Portfolio p={p} />
        : <div className="small text-secondary">Waiting for the agent to report the {real ? "real" : "paper"} account (about 30 s)…</div>}
      <AllAccounts list={(p as any)?.all_accounts} />
      <OrderHistory list={(p as any)?.history} at={(p as any)?.history_at} />
      <RealTrading a={a} reload={() => {}} />
      <Strategy a={a} reload={() => {}} />
      <Events id={a.id} />
    </div>
  );
}

/** Sends a command to the agent and waits (≤ 75 s) for its result. */
async function agentCall(id: number, kind: string, params: unknown): Promise<{ ok: boolean; result: any }> {
  const r = await api(`/api/agents/${id}/command`, { body: { kind, params } });
  const cid = r.data.command_id;
  for (let i = 0; i < 50; i++) {
    await new Promise((res) => setTimeout(res, 1500));
    const c = (await api(`/api/agents/${id}/commands/${cid}`)).data;
    if (c.status === "DONE") return { ok: true, result: c.result };
    if (["ERROR", "REJECTED", "EXPIRED"].includes(c.status)) return { ok: false, result: c.result ?? { error: c.status === "EXPIRED" ? "the agent did not pick it up within 60 s (offline?)" : c.status } };
  }
  return { ok: false, result: { error: "no answer from the agent" } };
}

/** Order ticket for the agent's moomoo PAPER account (manual orders never go to the real account). */
export function AgentTicket({ id, code }: { id: number; code: string }) {
  const a = useAgent(id);
  const [symbol, setSymbol] = useState(/^(US|HK|MY)\./.test(code) ? code : "US.F");
  const [side, setSide] = useState<"BUY" | "SELL">("BUY");
  const [qty, setQty] = useState(1);
  const [price, setPrice] = useState<number | "">("");
  const [extended, setExtended] = useState(false);
  const [busy, setBusy] = useState<string | null>(null);
  const [last, setLast] = useState<{ symbol: string; px: number } | null>(null);
  const [log, setLog] = useState<string[]>([]);
  const mounted = useRef(true);
  useEffect(() => () => { mounted.current = false; }, []);
  useEffect(() => { if (/^(US|HK|MY)\./.test(code)) setSymbol(code); }, [code]);
  // This agent trades one market's paper account (US or HK): other markets are view only.
  const mk = a?.market ?? "US";
  const myBlocked = !symbol.startsWith(`${mk}.`);
  const note = (t: string) => mounted.current && setLog((l) => [`${new Date().toLocaleTimeString()} ${t}`, ...l].slice(0, 6));
  const quote = async () => {
    setBusy("quote");
    const r = await agentCall(id, "quote", { symbol }).catch((e) => ({ ok: false, result: { error: (e as Error).message } }));
    if (r.ok) { setLast({ symbol, px: r.result.last }); setPrice(r.result.last); note(`${symbol} last ${r.result.last} (moomoo)`); } else toast.err(r.result?.error ?? "quote failed");
    setBusy(null);
  };
  const place = async () => {
    if (!(qty > 0) || !(Number(price) > 0)) { toast.err("Enter quantity and limit price"); return; }
    const ext = extended && symbol.startsWith("US.");
    if (!confirm(`moomoo PAPER account ${a?.portfolio?.accounts?.paper ?? ""}:\n${side} ${qty} ${symbol} @ ${price} (limit)${ext ? "\n\n⚠ OUTSIDE NORMAL HOURS: thin trading, wider prices, may not fill." : ""}\n\nPlace this paper order?`)) return;
    setBusy("order");
    const r = await agentCall(id, "order", { symbol, side, qty, price: Number(price), extended: ext }).catch((e) => ({ ok: false, result: { error: (e as Error).message } }));
    if (r.ok) { toast.ok(`Paper order placed: ${side} ${qty} ${symbol} @ ${price} — ${r.result.status}`); note(`✓ ${side} ${qty} ${symbol} @ ${price} → ${r.result.status} (#${r.result.broker_id})`); }
    else { toast.err(r.result?.error ?? "order failed"); note(`✕ ${side} ${qty} ${symbol}: ${r.result?.error}`); }
    setBusy(null);
  };
  const cancel = async (cid: string) => {
    setBusy("cancel");
    const r = await agentCall(id, "cancel", { client_order_id: cid }).catch((e) => ({ ok: false, result: { error: (e as Error).message } }));
    r.ok ? toast.ok("Cancel sent") : toast.err(r.result?.error ?? "cancel failed");
    note(r.ok ? `cancel sent for ${cid}` : `cancel failed: ${r.result?.error}`);
    setBusy(null);
  };
  // Open orders come with the account RaisTrade is viewing; only show them when that's the paper account.
  const viewingPaper = (a?.portfolio?.env ?? "paper") === "paper";
  const open = viewingPaper ? a?.portfolio?.open_orders ?? [] : [];
  const STATUS: Record<number, string> = { 1: "waiting", 2: "submitting", 5: "submitted", 10: "part filled" };
  return (
    <>
    <AgentChart id={id} symbol={symbol} />
    <div className="panel p-3 mb-3">
      <div className="d-flex align-items-center gap-2 mb-2"><h6 className="fw-bold mb-0">🧾 moomoo paper order</h6>
        <span className="badge text-bg-success">PAPER {a?.portfolio?.accounts?.paper ?? ""}</span>
        <span className="small text-secondary">Sent to your agent → moomoo OpenD. Real money is never used from this ticket. Fills during market hours, or extended hours if ticked below.</span></div>
      <div className="row g-2 align-items-end">
        <div className="col-sm-3"><label className="small text-secondary">Symbol</label><input className="form-control form-control-sm font-monospace" value={symbol} onChange={(e) => setSymbol(e.target.value.toUpperCase())} /></div>
        <div className="col-sm-2"><label className="small text-secondary">Side</label><div className="seg seg-sm d-flex">{(["BUY", "SELL"] as const).map((s) => <button key={s} className={`flex-fill ${side === s ? "active" : ""}`} onClick={() => setSide(s)}>{s}</button>)}</div></div>
        <div className="col-sm-2"><label className="small text-secondary">Quantity</label><input className="form-control form-control-sm" type="number" min={1} value={qty} onChange={(e) => setQty(Number(e.target.value))} /></div>
        <div className="col-sm-3"><label className="small text-secondary">Limit price {last?.symbol === symbol ? `(last ${last.px})` : ""}</label>
          <div className="input-group input-group-sm"><input className="form-control" type="number" step="0.01" value={price} onChange={(e) => setPrice(e.target.value === "" ? "" : Number(e.target.value))} />
            <button className="btn btn-outline-secondary" disabled={!!busy || myBlocked} onClick={quote}>{busy === "quote" ? "…" : "Quote"}</button></div></div>
        <div className="col-sm-2"><button className={`btn btn-sm w-100 ${side === "BUY" ? "btn-success" : "btn-danger"}`} disabled={!!busy || !a?.online || myBlocked} title={myBlocked ? "Malaysian stocks can't be paper traded yet" : undefined} onClick={place}>{busy === "order" ? "Sending…" : `${side} on paper`}</button></div>
      </div>
      {myBlocked && <div className="small fee-check mid py-1 mt-2"><b>View only on this account.</b> This agent trades the moomoo <b>{mk}</b> paper account. {symbol.startsWith("MY.") ? "Malaysia paper isn't available through moomoo's API." : `Switch to ${symbol.slice(0, 2)} paper in the top menu to trade ${symbol}.`}</div>}
      {!a?.online && <div className="small text-down mt-1">Agent is offline — orders can't be sent.</div>}
      {symbol.startsWith("US.") && <div className="mt-2"><ExtendedHoursToggle value={extended} onChange={setExtended} /></div>}
      <div className="mt-2"><OrderTimingNote extended={extended && symbol.startsWith("US.")} symbol={symbol} /></div>
      <div className="small text-secondary mt-1">Orders pass the agent's paper limits (symbols, size, rate) set on the host. Takes a few seconds: RaisTrade → agent → moomoo.</div>
      {log.length > 0 && <div className="small mt-2 font-monospace">{log.map((l, i) => <div key={i}>{l}</div>)}</div>}
      <div className="step-title mt-3">Open orders on moomoo paper</div>
      {open.length ? <table className="table table-sm small-table tabular mb-0"><thead><tr><th>Symbol</th><th>Side</th><th className="text-end">Qty</th><th className="text-end">Limit</th><th className="text-end">Filled</th><th>Status</th><th /></tr></thead>
        <tbody>{open.map((o) => <tr key={o.broker_id}><td>{o.symbol}</td><td>{o.side}</td><td className="text-end">{o.qty}</td><td className="text-end">{o.price ?? "mkt"}</td><td className="text-end">{o.filled ?? 0}</td><td>{STATUS[o.status] ?? o.status}</td>
          <td className="text-end">{o.client_order_id?.startsWith("rt-") ? <button className="btn btn-sm btn-outline-danger py-0" disabled={!!busy} onClick={() => cancel(o.client_order_id!)}>Cancel</button> : <span className="small text-secondary" title="Placed outside this agent">app order</span>}</td></tr>)}</tbody></table>
        : !viewingPaper ? <div className="small text-secondary">Switch the account view to Paper (top badge) to see paper orders here.</div>
        : <div className="small text-secondary">None{a?.portfolio ? ` (updated ${Math.round((Date.now() - a.portfolio.at) / 1000)}s ago)` : ""}.</div>}
    </div>
    </>
  );
}

/** The active session and whether its robots trade an agent's moomoo paper account. */
export function useActiveSession() {
  const [s, setS] = useState<{ id: number; name: string; agent_id: number | null; agent_name: string | null } | null>(null);
  useEffect(() => {
    const l = () => api("/api/sessions/active").then((r) => setS(r.data)).catch(() => {});
    l(); const t = setInterval(l, 10_000); window.addEventListener("rt:session", l); window.addEventListener("rt:source", l);
    return () => { clearInterval(t); window.removeEventListener("rt:session", l); window.removeEventListener("rt:source", l); };
  }, []);
  return s;
}

export function SessionMarketBanner() {
  const s = useActiveSession();
  if (!s) return null;
  if (s.agent_id) return (
    <div className="fee-check good mb-3">✅ <b>Session “{s.name}” trades moomoo PAPER</b> via {s.agent_name ?? "your agent"}: robots use real moomoo prices and place paper orders (US stocks, market hours only).</div>
  );
  return (
    <div className="fee-check bad mb-3">⚠ <b>Session “{s.name}” uses RaisTrade's simulated market</b> — robots here don't reach moomoo. To trade moomoo paper: ⚡ Quick Invest “Start as new session” or 🗂 Sessions → New session → Trade on: your agent.</div>
  );
}

/** Every account OpenD offers (real + paper per market) with its net assets. */
function AllAccounts({ list }: { list?: any[] }) {
  if (!list) return <div className="small text-secondary mt-3">All moomoo accounts: waiting for agent 1.9.4…</div>;
  const n = (v: number | null | undefined, cur: string) => v == null ? "—" : `${cur === "USD" ? "US$" : cur === "HKD" ? "HK$" : cur === "MYR" ? "RM" : cur + " "}${v.toLocaleString(undefined, { maximumFractionDigits: 2 })}`;
  return (
    <div className="mt-3">
      <div className="step-title">All moomoo accounts in OpenD</div>
      <div className="row g-2">
        {list.map((x) => (
          <div key={x.account} className="col-md-4">
            <div className={`border rounded p-2 h-100 ${x.trading ? "border-success" : ""}`}>
              <div className="d-flex align-items-center gap-1 flex-wrap">
                <b>{x.env === "real" ? "💰 Real" : `🧾 Paper ${x.markets.join("/")}`}</b><span className="font-monospace small">{x.account}</span>
                {x.trading && <span className="badge text-bg-success">robots trade here</span>}
                {x.env === "real" && <span className="badge text-bg-secondary">view only</span>}
                {x.env !== "real" && !x.tradable_in_raistrade && <span className="badge text-bg-light border" title="RaisTrade robots trade US stocks only">view only (HK)</span>}
              </div>
              <div className="fs-5 fw-semibold tabular">{n(x.total_assets, x.currency)}</div>
              <div className="small text-secondary">cash {n(x.cash, x.currency)} · {x.positions ?? "—"} position{x.positions === 1 ? "" : "s"} · {x.kind}{x.env === "real" ? ` · markets ${x.markets.join(", ")}` : ""}</div>
            </div>
          </div>))}
      </div>
      <div className="small text-secondary mt-1">This is everything moomoo's API exposes for your login. Malaysia paper and competition accounts aren't available through OpenD.</div>
    </div>
  );
}

/** The viewed account's moomoo order history (last 7 days) — including orders placed outside RaisTrade robots. */
function OrderHistory({ list, at }: { list?: any[]; at?: number }) {
  if (!list) return null;
  const cls: Record<string, string> = { "RaisTrade robot": "text-bg-success", "agent strategy bundle": "text-bg-warning", "RaisTrade ticket": "text-bg-info", "RaisTrade agent": "text-bg-info", "moomoo app / other": "text-bg-secondary" };
  return (
    <div className="mt-3">
      <div className="step-title">moomoo order history — last 7 days ({list.length}){at ? <span className="text-secondary fw-normal"> · updated {Math.round((Date.now() - at) / 1000)}s ago</span> : null}</div>
      <div className="table-responsive" style={{ maxHeight: 360 }}>
        <table className="table table-sm small-table tabular mb-0">
          <thead className="sticky-top"><tr><th>Time (New York)</th><th>Stock</th><th>Side</th><th className="text-end">Qty</th><th className="text-end">Limit</th><th className="text-end">Filled</th><th className="text-end">Avg</th><th>Status</th><th>Placed by</th></tr></thead>
          <tbody>{list.map((o) => (
            <tr key={o.broker_id}>
              <td>{o.time}</td><td>{o.symbol}</td><td className={o.side === "BUY" ? "text-up" : "text-down"}>{o.side}</td>
              <td className="text-end">{o.qty}</td><td className="text-end">{o.price ?? "mkt"}</td><td className="text-end">{o.filled ?? 0}</td><td className="text-end">{o.avg ? o.avg.toFixed(2) : "—"}</td>
              <td className={o.status === "FILLED_ALL" ? "text-up" : /CANCEL|FAIL|DELETED/.test(o.status) ? "text-secondary" : ""}>{o.status}</td>
              <td><span className={`badge ${cls[o.source] ?? "text-bg-secondary"}`} title={o.remark}>{o.source}</span></td>
            </tr>))}</tbody>
        </table>
      </div>
    </div>
  );
}

/** Top-menu account switcher: Demo, moomoo paper US / HK (one agent each, trading side by side), and the
 *  moomoo paper accounts the API doesn't expose (Malaysia, competition) shown disabled. */
export function MarketTabs() {
  const src = useSource();
  const [agents, setAgents] = useState<Agent[]>([]);
  useEffect(() => {
    const l = () => api("/api/agents").then((r) => setAgents(r.data)).catch(() => {});
    l(); const t = setInterval(l, 30_000); return () => clearInterval(t);
  }, []);
  if (DEMO) return null;
  const by = (m: "US" | "HK") => agents.find((a) => (a.market ?? "US") === m);
  const cur = src.kind === "agent" ? agents.find((a) => a.id === src.id)?.market ?? "US" : null;
  const pick = (m: "US" | "HK") => {
    const a = by(m);
    if (!a) { toast.err(m === "HK" ? "No HK agent yet — install it on your OpenD host: sudo raistrade-agent connect --instance hk --market HK --token <token from ⚙ Settings>" : "No US agent connected"); return; }
    setSource({ kind: "agent", id: a.id, name: a.name });
  };
  const btn = (label: string, active: boolean, on: (() => void) | null, title: string, dot?: boolean) => (
    <button key={label} className={`${active ? "active" : ""}`} disabled={!on} title={title} onClick={on ?? undefined} style={!on ? { opacity: 0.45, cursor: "not-allowed" } : undefined}>
      {label}{dot != null && <span className={`ms-1 d-inline-block rounded-circle ${dot ? "bg-success" : "bg-secondary"}`} style={{ width: 6, height: 6, verticalAlign: "middle" }} />}
    </button>
  );
  const us = by("US"), hk = by("HK");
  return (
    <div className="seg seg-sm d-none d-lg-flex" title="Which account you're looking at. Each one has its own sessions and robots, and they all trade at the same time.">
      {btn("🕹 Demo", src.kind === "demo", () => setSource({ kind: "demo" }), "RaisTrade simulated market (practice money)")}
      {btn("🇺🇸 US paper", cur === "US", () => pick("US"), us ? `moomoo US paper via ${us.name}` : "No US agent", us ? us.online : undefined)}
      {btn("🇭🇰 HK paper", cur === "HK", () => pick("HK"), hk ? `moomoo HK paper via ${hk.name}` : "Install an HK agent instance to trade the HK paper account", hk ? hk.online : undefined)}
      {btn("🇲🇾 MY paper", false, null, "moomoo doesn't expose the Malaysia paper account through OpenD (checked every API option)")}
      {btn("🏆 Competition", false, null, "moomoo doesn't expose paper-trading competition accounts through OpenD (checked every API option)")}
    </div>
  );
}
