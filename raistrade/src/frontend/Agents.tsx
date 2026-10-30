import { useEffect, useState } from "react";
import { api } from "./api";
import { toast } from "./toast";
import { setAccountMode, setSource } from "./source";

// moomoo OpenD agents: a small Rust service on your Rocky Linux host next to OpenD. It connects
// out to RaisTrade (no ports to open), reports host + OpenD health, and runs moomoo checks on demand.

interface AgentEvent { seq: number; at: number; kind: string; data: any }
const OPEND_STATE: Record<string, [string, string]> = { ok: ["text-bg-success", "OpenD ok"], down: ["text-bg-danger", "OpenD down"], relogin_required: ["text-bg-warning", "OpenD: relogin required"], no_paper_account: ["text-bg-warning", "no paper account"] };
const describe = (e: AgentEvent) => {
  const d = e.data ?? {};
  switch (e.kind) {
    case "fill": return `${d.side} ${d.qty} ${d.symbol} @ ${d.price}${d.realised ? ` · realised ${Number(d.realised).toFixed(2)}` : ""}`;
    case "order": return `${d.symbol} ${d.client_order_id ?? d.broker_id} → ${d.status}`;
    case "opend_state": return `OpenD ${d.previous ?? "?"} → ${d.state}`;
    case "degraded_enter": return `degraded: ${d.reason}`;
    case "degraded_exit": return `recovered after ${Math.round((d.lasted_ms ?? 0) / 1000)}s`;
    case "degraded_cancel_entries": return `cancelled ${d.cancelled?.length ?? 0} entry order(s)${d.kept_protective_stops ? ", stops kept" : ""}`;
    case "degraded_flatten": return `flatten: ${d.orders?.length ?? 0} order(s)${d.all_ok ? "" : " (some failed)"}`;
    case "resync": return `resynced from broker · ${Object.keys(d.positions ?? {}).length} position(s)`;
    default: return JSON.stringify(d).slice(0, 120);
  }
};

const TEMPLATE = JSON.stringify([
  { id: "aapl_bo", symbol: "US.AAPL", signal: { kind: "breakout", lookback: 20 }, qty: 1, bar_secs: 300, stop_loss_pct: 2, take_profit_pct: 4 },
], null, 2);
const n2 = (x: number | null | undefined) => x == null ? "—" : x.toLocaleString(undefined, { maximumFractionDigits: 2 });

export function Portfolio({ p }: { p: NonNullable<Agent["portfolio"]> }) {
  return (
    <div className="agent-checks mt-2">
      <div className="small text-secondary mb-1">{p.env === "real" ? <b className="text-danger">Real account (read-only)</b> : "Paper account"} {p.account} · updated {ago(p.at)} · cash {p.currency ?? ""} {n2(p.cash)} · total {p.currency ?? ""} {n2(p.total_assets)} ·
        {p.cash_by_currency && p.cash_by_currency.length > 1 && <> ({p.cash_by_currency.map((c) => `${c.currency} ${n2(c.cash)}`).join(" · ")}) · </>}
        unrealised <b className={p.unrealised >= 0 ? "text-up" : "text-down"}>{n2(p.unrealised)}</b> · realised today <b className={(p.realised_today ?? 0) >= 0 ? "text-up" : "text-down"}>{n2(p.realised_today)}</b></div>
      {p.positions.length ? <table className="table table-sm small-table tabular mb-0"><thead><tr><th>Symbol</th><th className="text-end">Qty</th><th className="text-end">Cost</th><th className="text-end">Price</th><th className="text-end">Value</th><th className="text-end">Unrealised</th></tr></thead>
        <tbody>{p.positions.map((x) => <tr key={x.symbol}><td>{x.symbol}</td><td className="text-end">{x.qty}</td><td className="text-end">{n2(x.cost)}</td><td className="text-end">{n2(x.price)}</td><td className="text-end">{n2(x.value)}</td><td className={`text-end ${x.unrealised >= 0 ? "text-up" : "text-down"}`}>{n2(x.unrealised)}</td></tr>)}</tbody></table>
        : <div className="small text-secondary">No open positions.</div>}
    </div>
  );
}

/** Real-money switch: RaisTrade's half of the permission; the host's half is `sudo raistrade-agent allow-live`. */
export function RealTrading({ a, reload }: { a: Agent; reload: () => void }) {
  const l = a.safety?.live;
  const set = async (enabled: boolean) => {
    let confirmText: string | null = "";
    if (enabled) {
      confirmText = prompt(`Enable REAL-MONEY trading for "${a.name}"?\n\nThe agent's strategy will place real orders on your moomoo account within the host's live limits` +
        (l ? ` (max ${l.limits.max_order_qty} qty, ${l.limits.max_order_value} per order, ${l.limits.max_daily_loss} daily loss, symbols: ${l.limits.allowed_symbols.join(", ") || "none"})` : "") + `.\n\nType REAL to confirm.`);
      if (confirmText !== "REAL") return;
    }
    try { await api(`/api/agents/${a.id}/live`, { body: { enabled, confirm: confirmText } }); toast.ok(enabled ? "Real trading switched ON — the agent applies it within seconds" : "Real trading switched OFF"); reload(); }
    catch (e) { toast.err((e as Error).message); }
  };
  const state = !l ? "unknown (agent needs v1.6+)" : l.active ? "ACTIVE — trading real money" : a.live_enabled && l.pending ? "switching on — waits until the strategy is flat" : a.live_enabled ? (l.error ?? "switching on…") : "off";
  return (
    <div className={`agent-checks mt-2 ${l?.active ? "border border-danger" : ""}`}>
      <div className="d-flex flex-wrap align-items-center gap-2">
        <b>💰 Real trading</b>
        <span className={`badge ${l?.active ? "text-bg-danger" : a.live_enabled ? "text-bg-warning" : "text-bg-secondary"}`}>{state}</span>
        <span className={`badge ${l?.host_allowed ? "text-bg-success" : "text-bg-secondary"}`}>host: {l?.host_allowed ? "allowed" : "not allowed"}</span>
        {l && <span className={`badge ${l.unlocked ? "text-bg-success" : "text-bg-secondary"}`}>OpenD {l.unlocked ? "unlocked" : "locked"}</span>}
        <div className="ms-auto">
          {a.live_enabled
            ? <button className="btn btn-sm btn-danger" onClick={() => set(false)}>⏹ Disable real trading</button>
            : <button className="btn btn-sm btn-outline-danger" disabled={!l?.host_allowed} title={l?.host_allowed ? "" : "Run sudo raistrade-agent allow-live on the host first"} onClick={() => set(true)}>Enable real trading</button>}
        </div>
      </div>
      {l && <div className="small text-secondary mt-1">Live limits (set on the host, <code>live_limits</code> in /etc/raistrade-agent/config.json): max {l.limits.max_order_qty} qty · {l.limits.max_order_value} per order · {l.limits.max_daily_loss} daily loss · {l.limits.max_orders_per_minute}/min · symbols {l.limits.allowed_symbols.join(", ") || <b className="text-danger">none — add some or nothing can trade</b>}</div>}
      {l && !l.host_allowed && <div className="small mt-1">One-time on the host: <code>sudo raistrade-agent allow-live</code> (confirms and stores your trade password locally). Then enable it here. Undo with <code>sudo raistrade-agent revoke-live</code>.</div>}
      {l?.error && a.live_enabled && <div className="small text-down mt-1">{l.error}</div>}
    </div>
  );
}

export function Strategy({ a, reload }: { a: Agent; reload: () => void }) {
  const [text, setText] = useState(TEMPLATE);
  const [busy, setBusy] = useState(false);
  const e = a.engine, b = e?.bundle;
  const send = async () => {
    let rules: unknown;
    try { rules = JSON.parse(text); } catch { toast.err("Rules must be valid JSON"); return; }
    setBusy(true);
    try { const r = await api(`/api/agents/${a.id}/bundle`, { body: { rules } }); toast.ok(`Bundle v${r.data.version} signed — the agent applies it when flat or between sessions`); reload(); }
    catch (x) { toast.err((x as Error).message); }
    setBusy(false);
  };
  return (
    <div className="agent-checks mt-2">
      <div className="small mb-1"><b>Strategy engine</b> <span className="text-secondary">— runs on the host; RaisTrade only sends signed parameters. Local limits always apply.</span></div>
      {e ? <div className="small d-flex flex-wrap gap-2 mb-2">
        <span className="badge text-bg-success">active v{b?.active ?? "—"}</span>
        <span className="badge text-bg-secondary">last good v{b?.last_good ?? "—"}</span>
        {b?.pending != null && <span className="badge text-bg-info">pending v{b.pending} (waits until flat / between sessions)</span>}
        {!!b?.rejected?.length && <span className="badge text-bg-danger">rolled back: v{b.rejected.join(", v")}</span>}
        <span className="text-secondary">{e.stats.signals} signals · {e.stats.orders} orders · {e.stats.errors} errors · {e.stats.rollbacks} rollbacks{e.stats.last_error ? ` · last error: ${e.stats.last_error}` : ""}</span>
        {Object.entries(e.rules).map(([k, v]) => <span key={k} className="badge text-bg-light border">{k}: {v.phase}</span>)}
      </div> : <div className="small text-secondary mb-2">Agent hasn't reported an engine yet (needs v1.4+).</div>}
      <textarea className="form-control font-monospace mb-2" style={{ fontSize: ".75rem" }} rows={8} value={text} onChange={(x) => setText(x.target.value)} />
      <div className="d-flex align-items-center gap-2">
        <button className="btn btn-sm btn-accent" disabled={busy} onClick={send}>✍ Sign & send bundle</button>
        <span className="small text-secondary">Signals: breakout {"{lookback}"}, sma_cross {"{fast, slow}"}, rsi {"{period, buy_below, sell_above}"}. Long-only; stop-loss sits at the broker where supported (moomoo paper accounts: held by the agent).</span>
      </div>
    </div>
  );
}

export function Events({ id }: { id: number }) {
  const [ev, setEv] = useState<AgentEvent[] | null>(null);
  useEffect(() => { const l = () => api(`/api/agents/${id}/events?limit=25`).then((r) => setEv(r.data)).catch(() => {}); l(); const t = setInterval(l, 8000); return () => clearInterval(t); }, [id]);
  if (!ev) return null;
  return (
    <div className="agent-checks mt-2">
      <div className="small text-secondary mb-1">Recent events (buffered on the host, replayed in order)</div>
      {!ev.length && <div className="small text-secondary">none yet</div>}
      {ev.map((e) => (
        <div key={e.seq} className="small d-flex gap-2"><span className="text-secondary tabular" style={{ minWidth: 70 }}>{new Date(e.at).toLocaleTimeString()}</span><b style={{ minWidth: 150 }}>{e.kind}</b><span className="text-secondary">{describe(e)}</span></div>
      ))}
    </div>
  );
}

interface Check { name: string; ok: boolean; level: "ok" | "warn" | "fail" | "info"; detail: string }
export interface Agent {
  id: number; name: string; token_hint: string; created_at: number; last_seen: number | null; version: string | null; online: boolean; market?: "US" | "HK";
  safety: { trd_env: string; halted: string | null; opend_state?: string; live_host_allowed?: boolean;
    live?: { host_allowed: boolean; switch: boolean; active: boolean; pending: boolean; unlocked: boolean; error: string | null; limits: { max_order_qty: number; max_order_value: number; max_daily_loss: number; allowed_symbols: string[]; max_orders_per_minute: number } }; degraded?: { since: number; reason: string } | null; events_pending?: number; limits: { max_order_qty: number; max_order_value: number; max_daily_loss: number; allowed_symbols: string[]; max_orders_per_minute: number } } | null;
  host: Record<string, any> | null; opend: { address: string; port_open: boolean; connect_ms: number; running: boolean; process?: string; link?: Record<string, unknown> } | null;
  last_checks: { ok: boolean; fails: number; checks: Check[] } | null; last_checks_at: number | null; pending: number;
  account_mode: "paper" | "real"; live_enabled: boolean; live_changed_at: number | null; paper_pref?: string | null;
  portfolio: { at: number; env?: "paper" | "real"; read_only?: boolean; account: string | null;
    accounts?: { paper: string | null; real: string | null };
    open_orders?: { broker_id: string; client_order_id: string | null; symbol: string; side: string; qty: number; price: number | null; filled: number | null; status: number }[]; currency?: string; cash_by_currency?: { currency: string; cash: number }[]; cash: number | null; total_assets: number | null; unrealised: number; realised_today: number | null; loss_today: number | null;
    positions: { symbol: string; qty: number; cost: number | null; price: number; value: number; unrealised: number }[] } | null;
  engine: { bundle: { active: number | null; last_good: number | null; pending: number | null; rejected: number[] }; rules: Record<string, { phase: string }>;
    stats: { ticks: number; orders: number; errors: number; rollbacks: number; signals: number; last_error: string | null } } | null;
  metrics: { uptime_s: number; rss_kb: number; loop_ms: number; working_orders: number | null; events_pending: number } | null;
}

const SERVER = location.origin;
const ago = (t: number | null) => { if (!t) return "never"; const s = Math.round((Date.now() - t) / 1000); return s < 60 ? `${s}s ago` : s < 3600 ? `${Math.floor(s / 60)}m ago` : `${Math.floor(s / 3600)}h ago`; };
const cmds = (token: string, name: string) => [
  ["1 · Install", `curl -fsSL ${SERVER}/agent/install.sh | sudo bash`, "Installs the agent binary (checksum-verified) and its service user."],
  ["2 · Connect", `sudo raistrade-agent connect --token ${token} --name "${name}" --opend 127.0.0.1:11111`, "Saves the token, starts the agent as a systemd service."],
  ["3 · Update", "sudo raistrade-agent update", "Downloads the latest agent, verifies it and restarts the service."],
  ["4 · Uninstall", "sudo raistrade-agent uninstall", "Removes the service, user, config and binary. OpenD is not touched."],
  ["⛔ Kill switch", "sudo raistrade-agent halt", "Works offline: blocks new orders and cancels all open orders."],
  ["▶ Resume", "sudo raistrade-agent resume", "Removes the halt. Orders are still subject to the local limits."],
] as const;

function Cmd({ label, cmd, note }: { label: string; cmd: string; note: string }) {
  return (
    <div className="mb-2">
      <div className="d-flex align-items-center justify-content-between"><b className="small">{label}</b><span className="small text-secondary">{note}</span></div>
      <div className="input-group input-group-sm"><input className="form-control font-monospace" style={{ fontSize: ".75rem" }} readOnly value={cmd} onFocus={(e) => e.target.select()} />
        <button className="btn btn-outline-secondary" onClick={() => { navigator.clipboard?.writeText(cmd); toast.ok("Copied"); }}>Copy</button></div>
    </div>
  );
}

function AgentCard({ a, reload }: { a: Agent; reload: () => void }) {
  const [token, setToken] = useState<string | null>(null);
  const [showCmds, setShowCmds] = useState(false);
  const [showEvents, setShowEvents] = useState(false);
  const [showStrategy, setShowStrategy] = useState(false);
  const run = async () => { try { await api(`/api/agents/${a.id}/command`, { body: { kind: "checks" } }); toast.ok(a.online ? "Checks queued — results in a few seconds" : "Queued — runs when the agent comes online"); reload(); } catch (e) { toast.err((e as Error).message); } };
  const rotate = async () => { if (!confirm(`Issue a new token for "${a.name}"? The agent stops working until you run the connect command again with the new token.`)) return; const r = await api(`/api/agents/${a.id}/rotate`, { method: "POST" }); setToken(r.data.token); setShowCmds(true); reload(); };
  const remove = async () => { if (!confirm(`Remove "${a.name}" from RaisTrade? Also run the uninstall command on the host.`)) return; await api(`/api/agents/${a.id}`, { method: "DELETE" }); reload(); };
  const h = a.host, o = a.opend, ch = a.last_checks;
  return (
    <div className={`agent-card ${a.online ? "on" : ""}`}>
      <div className="d-flex align-items-center gap-2 mb-2">
        <span className={`agent-dot ${a.online ? "on" : ""}`} />
        <b>{a.name}</b>
        <span className="small text-secondary">{a.online ? "online" : a.last_seen ? `offline · last seen ${ago(a.last_seen)}` : "waiting for first connection"}{a.version ? ` · v${a.version}` : ""}</span>
        <div className="ms-auto d-flex gap-1">
          <button className="btn btn-sm btn-accent" onClick={run} disabled={a.pending > 0}>{a.pending ? "⏳ Running…" : "▶ Run checks"}</button>
          <div className="seg seg-sm" title="Which moomoo account RaisTrade shows for this agent">
            {(["paper", "real"] as const).map((m) => <button key={m} className={a.account_mode === m ? "active" : ""} onClick={async () => { if (await setAccountMode(a, m)) reload(); }}>{m === "paper" ? "Paper" : "Real"}</button>)}
          </div>
          <button className="btn btn-sm btn-outline-secondary" onClick={() => setSource({ kind: "agent", id: a.id, name: a.name })}>Use in top bar</button>
          <button className="btn btn-sm btn-outline-secondary" onClick={() => setShowStrategy((x) => !x)}>Strategy</button>
          <button className="btn btn-sm btn-outline-secondary" onClick={() => setShowEvents((x) => !x)}>Events</button>
          <button className="btn btn-sm btn-outline-secondary" onClick={() => setShowCmds((x) => !x)}>Commands</button>
          <button className="btn btn-sm btn-outline-warning" onClick={rotate} title="New token">🔑</button>
          <button className="btn btn-sm btn-outline-danger" onClick={remove}>✕</button>
        </div>
      </div>
      <PaperAccountPicker a={a} reload={reload} />
      {h && (
        <div className="agent-host mb-2">
          <span>🖥 {h.hostname}</span><span>{h.os}</span><span>{h.cpus} CPU · load {h.load}</span><span>RAM {h.mem_avail_mb?.toLocaleString()} / {h.mem_total_mb?.toLocaleString()} MB free</span>
          <span>Disk {h.disk_free_gb} / {h.disk_total_gb} GB free</span><span>up {h.uptime_h} h</span><span>clock sync: {h.time_sync}</span>
        </div>
      )}
      {o && (
        <div className="small mb-2">
          <span className={o.port_open ? "text-up" : "text-down"}>{o.port_open ? "●" : "○"} OpenD {o.address} {o.port_open ? `reachable (${o.connect_ms} ms)` : "not reachable"}</span>
          <span className="text-secondary"> · process: {o.running ? o.process : "not seen"}</span>
        </div>
      )}
      {a.safety && (
        <div className="small mb-2 d-flex flex-wrap gap-2 align-items-center">
          <span className={`badge ${a.safety.trd_env === "simulate" ? "text-bg-success" : "text-bg-danger"}`}>env: {a.safety.trd_env}</span>
          {a.safety.opend_state && <span className={`badge ${OPEND_STATE[a.safety.opend_state]?.[0] ?? "text-bg-secondary"}`}>{OPEND_STATE[a.safety.opend_state]?.[1] ?? a.safety.opend_state}</span>}
          {a.safety.degraded && <span className="badge text-bg-warning" title={a.safety.degraded.reason}>⚠ DEGRADED since {new Date(a.safety.degraded.since).toLocaleTimeString()}</span>}
          {!!a.safety.events_pending && <span className="badge text-bg-secondary">{a.safety.events_pending} events to replay</span>}
          {a.safety.halted ? <span className="badge text-bg-danger" title={a.safety.halted}>⛔ HALTED</span> : <span className="badge text-bg-secondary">not halted</span>}
          <span className="text-secondary">Local limits: max {a.safety.limits.max_order_qty} qty · {a.safety.limits.max_order_value} value/order · {a.safety.limits.max_daily_loss} daily loss · {a.safety.limits.max_orders_per_minute}/min · symbols {a.safety.limits.allowed_symbols.join(", ") || "none"}</span>
        </div>
      )}
      {ch && (
        <div className="agent-checks">
          <div className="small text-secondary mb-1">Checks {ago(a.last_checks_at)} — {ch.ok ? <b className="text-up">all passed</b> : <b className="text-down">{ch.fails} failed</b>}</div>
          {ch.checks.map((c, i) => (
            <div key={i} className="small d-flex gap-2">
              <span className={c.level === "ok" ? "text-up" : c.level === "fail" ? "text-down" : c.level === "warn" ? "text-warning" : "text-secondary"}>{c.level === "ok" ? "✓" : c.level === "fail" ? "✕" : c.level === "warn" ? "⚠" : "ℹ"}</span>
              <b style={{ minWidth: 150 }}>{c.name}</b><span className="text-secondary">{c.detail}</span>
            </div>
          ))}
        </div>
      )}
      {a.metrics && <div className="small text-secondary mb-1">up {Math.round(a.metrics.uptime_s / 60)} min · {Math.round(a.metrics.rss_kb / 1024)} MB RAM · loop {a.metrics.loop_ms} ms · {a.metrics.working_orders ?? 0} working orders{a.opend?.link ? ` · OpenD reconnects ${Math.max(0, (a.opend.link as any).sessions - 1)} · rtt ${(a.opend.link as any).last_rtt_ms ?? "—"} ms` : ""}</div>}
      <RealTrading a={a} reload={reload} />
      {a.portfolio && <Portfolio p={a.portfolio} />}
      {showStrategy && <Strategy a={a} reload={reload} />}
      {showEvents && <Events id={a.id} />}
      {token && <div className="fee-check mid my-2">New token for <b>{a.name}</b> — shown once: <code>{token}</code></div>}
      {(showCmds || token) && <div className="mt-2">{cmds(token ?? `<TOKEN ${a.token_hint}>`, a.name).map(([l, c, n]) => <Cmd key={l} label={l} cmd={c} note={n} />)}</div>}
    </div>
  );
}

export function Agents() {
  const [list, setList] = useState<Agent[] | null>(null);
  const [name, setName] = useState("");
  const [created, setCreated] = useState<{ name: string; token: string } | null>(null);
  const load = () => api("/api/agents").then((r) => setList(r.data)).catch(() => {});
  useEffect(() => { load(); const t = setInterval(load, 4000); return () => clearInterval(t); }, []);
  const add = async () => {
    try { const r = await api("/api/agents", { body: { name } }); setCreated({ name: r.data.name, token: r.data.token }); setName(""); load(); }
    catch (e) { toast.err((e as Error).message); }
  };
  return (
    <div className="panel p-3">
      <div className="d-flex align-items-center gap-2 mb-1">
        <h5 className="fw-bold mb-0">🖥 moomoo OpenD agents</h5>
        <span className="badge ms-auto text-bg-secondary">{list ? `${list.filter((a) => a.online).length}/${list.length} online` : "…"}</span>
      </div>
      <div className="small text-secondary mb-3">moomoo's API only works through <b>OpenD</b> running on a host you control. Install the RaisTrade agent on that host (Rocky Linux). It connects out to RaisTrade — no ports to open — reports the host and OpenD health, and checks that moomoo login, accounts and the full order cycle (place → modify → cancel, in the <b>paper</b> account) all work. Your moomoo login and trade password stay on the host.</div>

      <div className="add-agent mb-3">
        <div className="step-title">Add OpenD agent</div>
        <div className="d-flex gap-2">
          <input className="form-control form-control-sm" style={{ maxWidth: 320 }} placeholder="Agent name, e.g. rocky-opend-1" value={name} onChange={(e) => setName(e.target.value)} onKeyDown={(e) => e.key === "Enter" && name.trim() && add()} />
          <button className="btn btn-sm btn-accent" disabled={!name.trim()} onClick={add}>+ Add agent</button>
        </div>
        {created && (
          <div className="mt-3">
            <div className="fee-check mid mb-2">Agent <b>{created.name}</b> created. Its token is shown <b>only once</b> — it's already filled into the commands below.</div>
            {cmds(created.token, created.name).map(([l, c, n]) => <Cmd key={l} label={l} cmd={c} note={n} />)}
            <div className="small text-secondary">Prerequisite: moomoo OpenD installed and logged in on the same host (default port 11111). Tip: steps 1 + 2 in one go — <code>curl -fsSL {SERVER}/agent/install.sh | sudo bash -s -- --token {created.token} --name "{created.name}"</code></div>
          </div>
        )}
      </div>

      {list?.map((a) => <AgentCard key={a.id} a={a} reload={load} />)}
      {list && !list.length && <div className="text-center text-secondary small py-3">No agents yet — add one above.</div>}
    </div>
  );
}

/** Which moomoo paper account the agent trades — e.g. the paper-trading competition account. */
function PaperAccountPicker({ a, reload }: { a: any; reload: () => void }) {
  const list: { id: string; masked: string; kind: string; active: boolean }[] = a.opend?.link?.paper_accounts ?? [];
  const active = list.find((x) => x.active);
  const set = async (pref: string | null) => {
    const label = pref === "competition" ? "the paper-trading COMPETITION account" : pref ? `paper account ${list.find((x) => x.id === pref)?.masked ?? pref}` : "the normal paper account (automatic)";
    if (!confirm(`Trade ${label}?\n\nThe agent reconnects to moomoo within a few seconds. Your robots will pause until you approve on the Sessions page, because positions differ between accounts. Open orders on the old account stay there.`)) return;
    try { await api(`/api/agents/${a.id}/paper-account`, { body: { pref } }); toast.ok("Switching paper account…"); reload(); } catch (e) { toast.err((e as Error).message); }
  };
  const value = a.paper_pref ?? "";
  return (
    <div className="d-flex flex-wrap align-items-center gap-2 small mb-2">
      <span className="text-secondary">Paper account traded:</span>
      <select className="form-select form-select-sm" style={{ width: "auto" }} value={value} onChange={(e) => set(e.target.value || null)}>
        <option value="">Automatic (normal stock paper account)</option>
        <option value="competition">🏆 moomoo paper-trading competition account</option>
        {list.map((x) => <option key={x.id} value={x.id}>{x.masked} · {x.kind}</option>)}
      </select>
      {active ? <span>now: <b>{active.masked}</b> <span className={`badge ${active.kind === "competition" ? "text-bg-warning" : "text-bg-secondary"}`}>{active.kind === "competition" ? "🏆 competition" : active.kind}</span></span>
        : <span className="text-secondary">(agent hasn't reported its accounts yet — needs agent 1.9.2)</span>}
      {value === "competition" && active && active.kind !== "competition" && <span className="text-down">⚠ no competition account found in OpenD — still on the normal paper account. Join the competition in the moomoo app, then restart OpenD.</span>}
    </div>
  );
}
