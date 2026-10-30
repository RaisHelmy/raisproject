// moomoo OpenD agents: a small Rust service on the user's Rocky Linux host (tools/raistrade-agent)
// connects OUT to RaisTrade, reports host + OpenD status every few seconds and runs queued jobs
// (moomoo checks). No inbound ports or tunnels. Each agent has its own bearer token (hash stored).

import type { Hono } from "hono";
import { onAgentOrderEvent, onAgentOrderResult } from "./agentEngine";
import { KTYPES } from "../shared/market";

type Env = { DB: D1Database; BUNDLE_SIGNING_KEY?: string };
const ONLINE_MS = 30_000, POLL_SECS = 5;
/** Commands expire 5 minutes after creation; the agent refuses anything past expires_at. */
const COMMAND_TTL_MS = 5 * 60_000;

const hex = (b: ArrayBuffer) => [...new Uint8Array(b)].map((x) => x.toString(16).padStart(2, "0")).join("");
const sha = async (s: string) => hex(await crypto.subtle.digest("SHA-256", new TextEncoder().encode(s)));
const newToken = () => `rta_${[...crypto.getRandomValues(new Uint8Array(24))].map((b) => b.toString(16).padStart(2, "0")).join("")}`;

interface AgentRow { id: number; name: string; token_hash: string; token_hint: string; created_at: number; last_seen: number | null; version: string | null; host: string | null; opend: string | null; safety: string | null; last_checks: string | null; last_checks_at: number | null; event_epoch: string | null; event_seq: number; portfolio: string | null; engine: string | null; metrics: string | null; account_mode: string; live_enabled: number; live_changed_at: number | null; paper_pref: string | null; market: string }

/** JSON text for a column, or null when too large (never cut JSON in half). */
const col = (v: unknown, max: number) => { const t = JSON.stringify(v ?? null); return t.length <= max ? t : null; };
const parse = (t: string | null) => { if (!t) return null; try { return JSON.parse(t); } catch { return null; } };

// ---- signed strategy bundles (ed25519; the agent pins the public key) ----
const b64 = (u: Uint8Array) => btoa(String.fromCharCode(...u));
async function signBundle(env: Env, bytes: Uint8Array) {
  if (!env.BUNDLE_SIGNING_KEY) throw new Error("BUNDLE_SIGNING_KEY is not configured");
  const der = Uint8Array.from(atob(env.BUNDLE_SIGNING_KEY), (ch) => ch.charCodeAt(0));
  const key = await crypto.subtle.importKey("pkcs8", der as unknown as ArrayBuffer, { name: "Ed25519" }, false, ["sign"]);
  return b64(new Uint8Array(await crypto.subtle.sign({ name: "Ed25519" }, key, bytes as unknown as ArrayBuffer)));
}
const SIGNALS = ["sma_cross", "rsi", "breakout"];
function checkRules(rules: any): string | null {
  if (!Array.isArray(rules) || rules.length > 20) return "rules must be a list of at most 20";
  for (const r of rules) {
    if (!r || typeof r.id !== "string" || !/^[A-Za-z0-9_-]{1,24}$/.test(r.id)) return "each rule needs an id (1–24 of A-Z a-z 0-9 _ -)";
    if (typeof r.symbol !== "string" || !/^(US|HK)\.[A-Za-z0-9.]+$/.test(r.symbol)) return `rule ${r.id}: symbol like US.AAPL`;
    if (!(r.qty > 0)) return `rule ${r.id}: qty > 0`;
    if (!(r.bar_secs >= 10 && r.bar_secs <= 86400)) return `rule ${r.id}: bar_secs 10–86400`;
    if (!r.signal || !SIGNALS.includes(r.signal.kind)) return `rule ${r.id}: signal.kind one of ${SIGNALS.join(", ")}`;
  }
  return null; // the agent re-validates everything and enforces its own local limits
}

const view = (a: AgentRow, pending: number) => ({
  id: a.id, name: a.name, token_hint: a.token_hint, created_at: a.created_at, last_seen: a.last_seen, version: a.version,
  online: !!a.last_seen && Date.now() - a.last_seen < ONLINE_MS, host: parse(a.host), opend: parse(a.opend),
  safety: parse(a.safety), last_checks: parse(a.last_checks), last_checks_at: a.last_checks_at, pending,
  portfolio: parse(a.portfolio), engine: parse(a.engine), metrics: parse(a.metrics), account_mode: a.account_mode === "real" ? "real" : "paper", live_enabled: !!a.live_enabled, live_changed_at: a.live_changed_at, paper_pref: a.paper_pref ?? null, market: a.market ?? "US",
});

/** QUEUED/SENT commands past their expiry are closed as EXPIRED (never delivered again). */
async function expireStale(db: D1Database) {
  await db.prepare("UPDATE agent_commands SET status='EXPIRED' WHERE status IN ('QUEUED','SENT') AND expires_at IS NOT NULL AND expires_at < ?").bind(Date.now()).run();
}

/** Owner API (behind login). */
export function registerAgentsOwner(app: Hono<{ Bindings: Env }>) {
  app.get("/api/agents", async (c) => {
    const rows = (await c.env.DB.prepare("SELECT * FROM agents ORDER BY id").all<AgentRow>()).results;
    await expireStale(c.env.DB);
    const pend = (await c.env.DB.prepare("SELECT agent_id, COUNT(*) AS n FROM agent_commands WHERE status IN ('QUEUED','SENT') GROUP BY agent_id").all<{ agent_id: number; n: number }>()).results;
    return c.json({ ret: 0, data: rows.map((a) => view(a, pend.find((p) => p.agent_id === a.id)?.n ?? 0)) });
  });
  app.post("/api/agents", async (c) => {
    const { name } = await c.req.json<{ name: string }>();
    const n = String(name ?? "").trim().slice(0, 40);
    if (!n) return c.json({ ret: -1, msg: "Give the agent a name" }, 400);
    const token = newToken();
    const row = await c.env.DB.prepare("INSERT INTO agents (name, token_hash, token_hint, created_at) VALUES (?,?,?,?) RETURNING id")
      .bind(n, await sha(token), `…${token.slice(-4)}`, Date.now()).first<{ id: number }>();
    return c.json({ ret: 0, data: { id: row!.id, name: n, token } });
  });
  app.post("/api/agents/:id/rotate", async (c) => {
    const token = newToken();
    const r = await c.env.DB.prepare("UPDATE agents SET token_hash=?, token_hint=? WHERE id=?").bind(await sha(token), `…${token.slice(-4)}`, Number(c.req.param("id"))).run();
    return r.meta.changes ? c.json({ ret: 0, data: { token } }) : c.json({ ret: -1, msg: "Agent not found" }, 404);
  });
  app.post("/api/agents/:id/command", async (c) => {
    const { kind, params } = await c.req.json<{ kind: string; params?: any }>();
    if (!["checks", "host", "order", "cancel", "quote"].includes(kind)) return c.json({ ret: -1, msg: "Unknown command" }, 400);
    let p: any = null;
    if (kind === "order") {
      // Manual ticket → the agent's PAPER account (the agent ignores any account choice and runs it through its gate).
      const symbol = String(params?.symbol ?? "").toUpperCase(), side = String(params?.side ?? ""), qty = Number(params?.qty), price = Number(params?.price);
      if (!/^(US|HK)\.[A-Z0-9.]+$/.test(symbol)) return c.json({ ret: -1, msg: "Symbol like US.F or HK.00700" }, 400);
      if (!["BUY", "SELL"].includes(side)) return c.json({ ret: -1, msg: "Side must be BUY or SELL" }, 400);
      if (!(qty > 0) || !(price > 0)) return c.json({ ret: -1, msg: "Quantity and limit price must be above 0" }, 400);
      // Extended hours: US limit orders may also fill pre-market, after-hours and in moomoo's overnight session.
      const extended = params?.extended === true && symbol.startsWith("US.");
      p = { symbol, side, qty, price, account: "paper", extended };
    } else if (kind === "cancel") {
      const cid = String(params?.client_order_id ?? "");
      if (!cid) return c.json({ ret: -1, msg: "client_order_id required" }, 400);
      p = { client_order_id: cid };
    } else if (kind === "quote") {
      const symbol = String(params?.symbol ?? "").toUpperCase();
      if (!/^(US|HK)\.[A-Z0-9.]+$/.test(symbol)) return c.json({ ret: -1, msg: "Symbol like US.F" }, 400);
      p = { symbol };
    }
    // Orders must be acted on promptly or not at all: 60 s expiry (the agent refuses anything later).
    const ttl = ["order", "cancel", "quote"].includes(kind) ? 60_000 : COMMAND_TTL_MS;
    const id = Number(c.req.param("id"));
    const now = Date.now();
    const r = await c.env.DB.prepare("INSERT INTO agent_commands (agent_id, kind, status, created_at, expires_at, params) SELECT id, ?, 'QUEUED', ?, ?, ? FROM agents WHERE id=? RETURNING id").bind(kind, now, now + ttl, p ? JSON.stringify(p) : null, id).first<{ id: number }>();
    return r ? c.json({ ret: 0, data: { command_id: r.id, expires_at: now + ttl } }) : c.json({ ret: -1, msg: "Agent not found" }, 404);
  });
  app.get("/api/agents/:id/commands/:cid", async (c) => {
    await expireStale(c.env.DB);
    const r = await c.env.DB.prepare("SELECT id, kind, status, params, result, created_at, done_at, expires_at FROM agent_commands WHERE id=? AND agent_id=?").bind(Number(c.req.param("cid")), Number(c.req.param("id"))).first<{ params: string | null; result: string | null }>();
    return r ? c.json({ ret: 0, data: { ...r, params: parse(r.params), result: parse(r.result) } }) : c.json({ ret: -1, msg: "Not found" }, 404);
  });
  // Real moomoo candles for the paper ticket chart. Asking keeps the chart "wanted" for 2 minutes, so the agent
  // streams these bars (every ~15 s) only while a chart is open.
  app.get("/api/agents/:id/chart", async (c) => {
    const id = Number(c.req.param("id")), code = String(c.req.query("code") ?? "").toUpperCase(), ktype = String(c.req.query("ktype") ?? "K_1M");
    if (!/^(US|HK)\.[A-Z0-9.]+$/.test(code) || !(ktype in KTYPES)) return c.json({ ret: -1, msg: "Chart needs a US/HK code and a valid ktype" }, 400);
    const now = Date.now();
    await c.env.DB.prepare("INSERT INTO agent_chart_wants (agent_id, code, ktype, until) SELECT id, ?, ?, ? FROM agents WHERE id=? ON CONFLICT(agent_id, code, ktype) DO UPDATE SET until=excluded.until").bind(code, ktype, now + 120_000, id).run();
    const r = await c.env.DB.prepare("SELECT candles, updated_at FROM agent_candles WHERE agent_id=? AND code=? AND ktype=?").bind(id, code, ktype).first<{ candles: string; updated_at: number }>();
    return c.json({ ret: 0, data: r ? { candles: JSON.parse(r.candles), updated_at: r.updated_at } : null });
  });
  app.get("/api/agents/:id/commands", async (c) => {
    await expireStale(c.env.DB);
    const rows = (await c.env.DB.prepare("SELECT id, kind, status, created_at, sent_at, done_at, expires_at FROM agent_commands WHERE agent_id=? ORDER BY id DESC LIMIT 10").bind(Number(c.req.param("id"))).all()).results;
    return c.json({ ret: 0, data: rows });
  });
  // Which account RaisTrade shows for this agent. "real" is a READ-ONLY view: the agent never sends real orders.
  app.post("/api/agents/:id/account", async (c) => {
    const { mode } = await c.req.json<{ mode: string }>().catch(() => ({ mode: "" }));
    if (mode !== "paper" && mode !== "real") return c.json({ ret: -1, msg: "mode must be paper or real" }, 400);
    const r = await c.env.DB.prepare("UPDATE agents SET account_mode=?, portfolio=NULL WHERE id=?").bind(mode, Number(c.req.param("id"))).run();
    return r.meta.changes ? c.json({ ret: 0, data: { mode } }) : c.json({ ret: -1, msg: "Agent not found" }, 404);
  });
  // Which paper account the agent trades (moomoo paper-trading competition account, an exact id, or automatic).
  app.post("/api/agents/:id/paper-account", async (c) => {
    const { pref } = await c.req.json<{ pref: string | null }>().catch(() => ({ pref: null }));
    if (pref != null && pref !== "competition" && !/^\d{1,20}$/.test(pref)) return c.json({ ret: -1, msg: "pref must be null, 'competition' or an account id" }, 400);
    // Drop the old snapshot so reconciliation waits for the new account's positions.
    const r = await c.env.DB.prepare("UPDATE agents SET paper_pref=?, portfolio=NULL WHERE id=?").bind(pref, Number(c.req.param("id"))).run();
    return r.meta.changes ? c.json({ ret: 0, data: { pref } }) : c.json({ ret: -1, msg: "Agent not found" }, 404);
  });
  // RaisTrade's half of the real-trading permission. ON only takes effect if the host ran `allow-live`;
  // OFF takes effect on the agent's next heartbeat (a few seconds) and cancels working real entry orders.
  app.post("/api/agents/:id/live", async (c) => {
    const { enabled, confirm } = await c.req.json<{ enabled: boolean; confirm?: string }>().catch(() => ({ enabled: false } as any));
    if (enabled && confirm !== "REAL") return c.json({ ret: -1, msg: 'Type REAL to confirm' }, 400);
    const r = await c.env.DB.prepare("UPDATE agents SET live_enabled=?, live_changed_at=? WHERE id=?").bind(enabled ? 1 : 0, Date.now(), Number(c.req.param("id"))).run();
    return r.meta.changes ? c.json({ ret: 0, data: { enabled: !!enabled } }) : c.json({ ret: -1, msg: "Agent not found" }, 404);
  });
  app.get("/api/agents/:id/bundles", async (c) => {
    const rows = (await c.env.DB.prepare("SELECT version, rules, created_at FROM agent_bundles WHERE agent_id=? ORDER BY version DESC LIMIT 10").bind(Number(c.req.param("id"))).all<{ rules: string }>()).results;
    return c.json({ ret: 0, data: rows.map((r) => ({ ...r, rules: parse(r.rules) })) });
  });
  app.post("/api/agents/:id/bundle", async (c) => {
    const id = Number(c.req.param("id"));
    const { rules } = await c.req.json<{ rules: unknown }>().catch(() => ({ rules: null }));
    const bad = checkRules(rules);
    if (bad) return c.json({ ret: -1, msg: bad }, 400);
    const a = await c.env.DB.prepare("SELECT name FROM agents WHERE id=?").bind(id).first<{ name: string }>();
    if (!a) return c.json({ ret: -1, msg: "Agent not found" }, 404);
    const last = await c.env.DB.prepare("SELECT MAX(version) AS v FROM agent_bundles WHERE agent_id=?").bind(id).first<{ v: number | null }>();
    const version = (last?.v ?? 0) + 1, now = Date.now();
    // The exact bytes are signed and sent; the agent verifies them before parsing.
    const bytes = new TextEncoder().encode(JSON.stringify({ version, agent: a.name, created_at: now, rules }));
    let sig: string;
    try { sig = await signBundle(c.env, bytes); } catch (e) { return c.json({ ret: -1, msg: (e as Error).message }, 500); }
    await c.env.DB.prepare("INSERT INTO agent_bundles (agent_id, version, rules, payload, sig, created_at) VALUES (?,?,?,?,?,?)").bind(id, version, JSON.stringify(rules), b64(bytes), sig, now).run();
    return c.json({ ret: 0, data: { version } });
  });
  app.get("/api/agents/:id/events", async (c) => {
    const limit = Math.min(200, Math.max(1, Number(c.req.query("limit") ?? 30)));
    const rows = (await c.env.DB.prepare("SELECT seq, at, kind, data, received_at FROM agent_events WHERE agent_id=? ORDER BY id DESC LIMIT ?").bind(Number(c.req.param("id")), limit).all<{ data: string | null }>()).results;
    return c.json({ ret: 0, data: rows.map((r) => ({ ...r, data: r.data ? JSON.parse(r.data) : null })) });
  });
  app.delete("/api/agents/:id", async (c) => {
    const id = Number(c.req.param("id"));
    await c.env.DB.batch([c.env.DB.prepare("DELETE FROM agent_commands WHERE agent_id=?").bind(id), c.env.DB.prepare("DELETE FROM agent_events WHERE agent_id=?").bind(id), c.env.DB.prepare("DELETE FROM agent_bundles WHERE agent_id=?").bind(id), c.env.DB.prepare("DELETE FROM agents WHERE id=?").bind(id)]);
    return c.json({ ret: 0 });
  });
}

/** Agent API (bearer token, no login cookie). */
export function registerAgentsPublic(app: Hono<{ Bindings: Env }>) {
  const auth = async (c: any): Promise<AgentRow | null> => {
    const t = (c.req.header("authorization") ?? "").replace(/^Bearer\s+/i, "");
    if (!t.startsWith("rta_")) return null;
    return (c.env.DB as D1Database).prepare("SELECT * FROM agents WHERE token_hash=?").bind(await sha(t)).first<AgentRow>();
  };
  app.post("/agent/v1/heartbeat", async (c) => {
    const a = await auth(c);
    if (!a) return c.json({ error: "unknown or revoked agent token" }, 401);
    const b = await c.req.json<{ version?: string; market?: string; host?: unknown; opend?: unknown; safety?: any }>().catch(() => ({} as any));
    const now = Date.now();
    if (b.market === "US" || b.market === "HK") { if (b.market !== a.market) await c.env.DB.prepare("UPDATE agents SET market=? WHERE id=?").bind(b.market, a.id).run(); }
    const { portfolio, engine, metrics, ...safety } = (b.safety && typeof b.safety === "object") ? b.safety : ({} as any);
    await c.env.DB.prepare("UPDATE agents SET last_seen=?, version=?, host=?, opend=?, safety=?, portfolio=COALESCE(?, portfolio), engine=?, metrics=? WHERE id=?")
      .bind(now, String(b.version ?? "").slice(0, 20), col(b.host, 8000), col(b.opend, 8000), col(safety, 8000), portfolio ? col(portfolio, 150000) : null, col(engine ?? null, 30000), col(metrics ?? null, 4000), a.id).run();
    await expireStale(c.env.DB);
    // Each command is delivered at most once (QUEUED → SENT, never re-sent). The agent also dedupes by id
    // and refuses anything past expires_at, so a lost or delayed command can never run twice or late.
    const cmds = (await c.env.DB.prepare("SELECT id, kind, expires_at, params FROM agent_commands WHERE agent_id=? AND status='QUEUED' AND expires_at > ? ORDER BY id LIMIT 5").bind(a.id, now).all<{ id: number; kind: string; expires_at: number; params: string | null }>()).results;
    if (cmds.length) await c.env.DB.prepare(`UPDATE agent_commands SET status='SENT', sent_at=? WHERE status='QUEUED' AND id IN (${cmds.map(() => "?").join(",")})`).bind(now, ...cmds.map((x) => x.id)).run();
    // Latest signed bundle, unless the agent already has it (active / pending / rejected) or something newer.
    const latest = await c.env.DB.prepare("SELECT version, payload, sig FROM agent_bundles WHERE agent_id=? ORDER BY version DESC LIMIT 1").bind(a.id).first<{ version: number; payload: string; sig: string }>();
    const known = engine?.bundle ?? {};
    const seen = Math.max(known.active ?? 0, known.pending ?? 0, ...(Array.isArray(known.rejected) ? known.rejected : [0]));
    const bundle = latest && latest.version > seen ? { payload: latest.payload, sig: latest.sig } : null;
    // Bars the robots of sessions bound to this agent need.
    const md = (await c.env.DB.prepare("SELECT DISTINCT r.code, r.ktype FROM rules r JOIN sessions s ON s.id=r.session_id WHERE s.status='ACTIVE' AND s.agent_id=? AND r.status='ACTIVE' AND r.mode='STOCK' UNION SELECT code, ktype FROM agent_chart_wants WHERE agent_id=? AND until > ?").bind(a.id, a.id, now).all<{ code: string; ktype: string }>()).results;
    return c.json({ ok: true, agent: a.name, poll_secs: POLL_SECS, market_data: md, paper_account: a.paper_pref ?? null, account: a.account_mode === "real" ? "real" : "paper", live: !!a.live_enabled, bundle, commands: cmds.map((x) => ({ id: `cmd-${x.id}`, kind: x.kind, expires_at: x.expires_at, params: parse(x.params) })) });
  });
  // Buffered events, replayed by the agent strictly in order. Anything at or below the stored sequence is a
  // duplicate and ignored; the reply acknowledges the highest sequence held so the agent can trim its buffer.
  app.post("/agent/v1/events", async (c) => {
    const a = await auth(c);
    if (!a) return c.json({ error: "unknown or revoked agent token" }, 401);
    const b = await c.req.json<{ epoch?: string; events?: { seq: number; at: number; kind: string; data: unknown }[] }>().catch(() => ({} as any));
    const epoch = String(b.epoch ?? "").slice(0, 64);
    if (!epoch || !Array.isArray(b.events)) return c.json({ error: "epoch and events required" }, 400);
    let last = a.event_epoch === epoch ? a.event_seq : 0; // new epoch = fresh agent install: sequence restarts
    const now = Date.now(), stmts: D1PreparedStatement[] = [];
    for (const e of [...b.events].sort((x, y) => x.seq - y.seq).slice(0, 500)) {
      const seq = Math.floor(Number(e.seq));
      if (!(seq > last)) continue;
      stmts.push(c.env.DB.prepare("INSERT OR IGNORE INTO agent_events (agent_id, epoch, seq, at, kind, data, received_at) VALUES (?,?,?,?,?,?,?)")
        .bind(a.id, epoch, seq, Number(e.at) || now, String(e.kind ?? "").slice(0, 40), JSON.stringify(e.data ?? null).slice(0, 8000), now));
      last = seq;
    }
    stmts.push(c.env.DB.prepare("UPDATE agents SET event_epoch=?, event_seq=? WHERE id=?").bind(epoch, last, a.id));
    await c.env.DB.batch(stmts);
    // moomoo PAPER order updates for robots → fills applied to the robot (idempotent per order).
    for (const e of b.events) if (e?.kind === "order" && e.data?.account === "paper") {
      try { await onAgentOrderEvent(c.env.DB, e.data); } catch (err) { console.error("agent order event", err); }
    }
    return c.json({ ok: true, acked: last });
  });
  // Real moomoo bars for robots in sessions bound to this agent.
  // Live net asset value: the agent re-prices its last moomoo snapshot every 2 s (cash/positions refresh every 10 s).
  app.post("/agent/v1/portfolio", async (c) => {
    const a = await auth(c);
    if (!a) return c.json({ error: "unknown or revoked agent token" }, 401);
    const b = await c.req.json<{ portfolio?: any }>().catch(() => ({} as any));
    const p = b.portfolio;
    // Only the paper view, and never overwrite a newer moomoo snapshot with an older re-price.
    const json = col(p, 150000);
    if (!p || !json || p.env !== "paper" || a.account_mode === "real" || typeof p.total_assets !== "number") return c.json({ ok: false });
    await c.env.DB.prepare("UPDATE agents SET portfolio=?, last_seen=? WHERE id=? AND COALESCE(json_extract(portfolio,'$.at'),0) <= ?").bind(json, Date.now(), a.id, Number(p.at) || 0).run();
    return c.json({ ok: true });
  });
  app.post("/agent/v1/candles", async (c) => {
    const a = await auth(c);
    if (!a) return c.json({ error: "unknown or revoked agent token" }, 401);
    const b = await c.req.json<{ items?: { code: string; ktype: string; candles: number[][] }[] }>().catch(() => ({} as any));
    const now = Date.now(), stmts: D1PreparedStatement[] = [];
    for (const it of (b.items ?? []).slice(0, 50)) {
      if (!/^(US|HK)\.[A-Z0-9.]+$/.test(String(it.code)) || !(String(it.ktype) in KTYPES) || !Array.isArray(it.candles)) continue;
      const bars = it.candles.filter((x: number[]) => Array.isArray(x) && x.length >= 6 && x.every((n: number) => Number.isFinite(n))).slice(-400);
      stmts.push(c.env.DB.prepare("INSERT INTO agent_candles (agent_id, code, ktype, candles, updated_at) VALUES (?,?,?,?,?) ON CONFLICT(agent_id, code, ktype) DO UPDATE SET candles=excluded.candles, updated_at=excluded.updated_at")
        .bind(a.id, it.code, it.ktype, JSON.stringify(bars), now));
    }
    if (stmts.length) await c.env.DB.batch(stmts);
    return c.json({ ok: true, stored: stmts.length });
  });
  app.post("/agent/v1/result", async (c) => {
    const a = await auth(c);
    if (!a) return c.json({ error: "unknown or revoked agent token" }, 401);
    const b = await c.req.json<{ id: string | number; ok: boolean; result: any }>();
    const now = Date.now(), text = JSON.stringify(b.result ?? null).slice(0, 60_000);
    const id = Number(String(b.id ?? "").replace(/^cmd-/, ""));
    const status = b.result?.rejected ? "REJECTED" : b.ok ? "DONE" : "ERROR";
    const cmd = await c.env.DB.prepare("UPDATE agent_commands SET status=?, result=?, done_at=? WHERE id=? AND agent_id=? RETURNING kind, params").bind(status, text, now, id, a.id).first<{ kind: string; params: string | null }>();
    // Robot orders (client id rt-r…) → update the robot's order.
    const cid = cmd?.kind === "order" ? parse(cmd.params)?.client_order_id : null;
    if (typeof cid === "string" && cid.startsWith("rt-r")) await onAgentOrderResult(c.env.DB, cid, status === "DONE", b.result);
    if (cmd?.kind === "checks" && status !== "REJECTED") await c.env.DB.prepare("UPDATE agents SET last_checks=?, last_checks_at=? WHERE id=?").bind(text, now, a.id).run();
    return c.json({ ok: true });
  });
}
