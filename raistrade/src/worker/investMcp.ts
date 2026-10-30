// Private "invest" MCP server at /mcp/invest — lets Claude Code, ChatGPT or GitHub Copilot read everything
// RaisTrade knows (accounts, sessions, robots, assets, strategies, library, bundles), run backtests/screens
// here, and — only when the owner enables write access AND the call passes confirm:true — start sessions and
// add / pause / remove robots. Demo and moomoo PAPER accounts only; the REAL account is never touched.
// Auth: owner-issued token (stored hashed) as Bearer header or in the URL path (for clients without headers).

import type { Context, Hono } from "hono";
import { BY_CODE, INSTRUMENTS, KTYPES, UNIVERSE, type Candle } from "../shared/market";
import { TEMPLATES, TEMPLATE_BY_ID } from "../shared/strategies";
import { GOALS, LIBRARY, PRESETS, PRESET_BY_ID, type LibRule } from "../shared/library";
import { BUNDLES, type ComboStats, comboConfig, evaluate, finalize, historyFor } from "../shared/combos";
import { shariahOf } from "../shared/shariah";
import { moomooSupported } from "../shared/moomoo";
import { usMarket } from "../shared/usMarket";
import { myMarket } from "../shared/myMarket";
import { audit } from "./engine";

type Env = { DB: D1Database };
/** Calls RaisTrade's own /api as the owner, for the given account scope ("demo" | "paper:<agent>"). */
export type InternalApi = (c: Context, path: string, scope: string, init?: { method?: string; body?: unknown }) => Promise<any>;

const KEY = "invest_mcp";
const VERSION = "1.0.0";
const PROTOCOLS = ["2025-06-18", "2025-03-26", "2024-11-05"];
const MAX_EVALS = 3000;

const sha = async (s: string) => [...new Uint8Array(await crypto.subtle.digest("SHA-256", new TextEncoder().encode(s)))].map((b) => b.toString(16).padStart(2, "0")).join("");
interface Cfg { hash: string; hint: string; write: boolean; created_at: number }
const getCfg = async (db: D1Database) => { const v = (await db.prepare("SELECT value FROM settings WHERE key=?").bind(KEY).first<{ value: string }>())?.value; return v ? (JSON.parse(v) as Cfg) : null; };
const putCfg = (db: D1Database, v: Cfg | null) => v
  ? db.prepare("INSERT INTO settings (key, value, updated_at) VALUES (?,?,?) ON CONFLICT(key) DO UPDATE SET value=excluded.value, updated_at=excluded.updated_at").bind(KEY, JSON.stringify(v), Date.now()).run()
  : db.prepare("DELETE FROM settings WHERE key=?").bind(KEY).run();

const S = { type: "string" } as const, N = { type: "number" } as const, B = { type: "boolean" } as const;
const ACCOUNT = { type: "string", enum: ["demo", "paper"], description: "demo = RaisTrade simulated market & practice money; paper = moomoo PAPER account via your OpenD agent (real prices, US stocks only). REAL money is never available." };
const CONFIRM = { type: "boolean", description: "Must be true to actually do it. Without it you get a dry-run preview. Only set true after the user explicitly approved this exact action." };

const tools = [
  { name: "get_overview", description: "START HERE. Accounts (demo balances, moomoo agents & paper portfolio), the running session of each account, its robots with live stats, US + Bursa market clocks, and whether write access is enabled.", inputSchema: { type: "object", properties: {} } },
  { name: "list_assets", description: "Tradable assets with market, class, Shariah status and moomoo availability. Filter by market/class/query.", inputSchema: { type: "object", properties: { market: { type: "string", enum: ["ALL", "US", "MY", "HK", "CORE"], description: "CORE = the 18 core markets (stocks, FX, crypto, commodities, index)" }, cls: S, query: S, shariah_only: B, limit: N } } },
  { name: "list_strategies", description: "All strategy templates (id, name, category, modes, description, parameters with defaults/ranges).", inputSchema: { type: "object", properties: { category: S } } },
  { name: "list_presets", description: "Trading goals (QUICK/HOURS/DAY/WEEK/MONTH) and presets (mode, candle size, bars, binary expiry, stop-loss / take-profit). Presets are what backtest/screen use.", inputSchema: { type: "object", properties: {} } },
  { name: "list_library", description: "Ready-made rules (template + tuned params + preset) — the skill/strategy library. Use their ids in backtest, screen and add_robot.", inputSchema: { type: "object", properties: { preset: S, goal: S, template: S, defaults_only: B, limit: N, offset: N } } },
  { name: "list_bundles", description: "Curated robot bundles (risk profiles, styles, families) with how they are picked.", inputSchema: { type: "object", properties: {} } },
  { name: "backtest", description: "Backtest one rule on up to 10 assets, here on the RaisTrade server. Give a library rule_id, or template + params + preset. account=paper uses the REAL moomoo bars your agent uploaded (when available). Returns trades, win rate, return, drawdown, out-of-sample, consistency, trend dependence, score and verdict.", inputSchema: { type: "object", properties: { rule_id: S, template: S, params: { type: "object" }, preset: S, codes: { type: "array", items: S }, account: ACCOUNT }, required: ["codes"] } },
  { name: "screen", description: "Find the best combos: backtests many library rules × assets for a goal or preset and ranks them by stability score. Capped at ~3000 backtests per call. Each result includes the rule_id + code to pass to add_robot.", inputSchema: { type: "object", properties: { goal: S, preset: S, market: { type: "string", enum: ["CORE", "US", "MY", "HK"] }, codes: { type: "array", items: S }, shariah_only: B, mode: { type: "string", enum: ["STOCK", "BINARY"] }, max_rules: N, top: N, account: ACCOUNT } } },
  { name: "get_session", description: "The running session of an account: summary (P/L, win rate, costs) and every robot with live stats, loss streak and open position.", inputSchema: { type: "object", properties: { account: ACCOUNT }, required: ["account"] } },
  { name: "start_session", description: "WRITE. Start a new session on an account (replaces only that account's running session). demo can take a fresh deposit in USD.", inputSchema: { type: "object", properties: { account: ACCOUNT, name: S, deposit_usd: N, notes: S, confirm: CONFIRM }, required: ["account"] } },
  { name: "add_robot", description: "WRITE. Add an auto-trade robot from a library rule_id on an asset to the account's running session. amount = share qty (stock) or stake USD (binary); default from the preset.", inputSchema: { type: "object", properties: { account: ACCOUNT, rule_id: S, code: S, amount: N, confirm: CONFIRM }, required: ["account", "rule_id", "code"] } },
  { name: "pause_robot", description: "WRITE. Pause a robot (it stops opening trades).", inputSchema: { type: "object", properties: { account: ACCOUNT, robot_id: N, confirm: CONFIRM }, required: ["account", "robot_id"] } },
  { name: "remove_robot", description: "WRITE. Remove (archive) a robot. Open positions stay in the account unmanaged.", inputSchema: { type: "object", properties: { account: ACCOUNT, robot_id: N, confirm: CONFIRM }, required: ["account", "robot_id"] } },
  { name: "stop_session", description: "WRITE. Stop the account's running session (other accounts are not affected).", inputSchema: { type: "object", properties: { account: ACCOUNT, confirm: CONFIRM }, required: ["account"] } },
];
const WRITE = new Set(["start_session", "add_robot", "pause_robot", "remove_robot", "stop_session"]);

const text = (v: unknown) => ({ content: [{ type: "text", text: typeof v === "string" ? v : JSON.stringify(v, null, 1) }] });
const fail = (m: string) => ({ isError: true, content: [{ type: "text", text: m }] });
const r2 = (x: number) => Math.round(x * 100) / 100;
const stats = (s: ComboStats) => ({
  rule_id: s.rule, code: s.code, preset: s.preset, goal: s.goal, verdict: s.verdict, score: s.score, outlook_pct: s.outlook,
  trades: s.trades, trades_per_day: r2(s.perDay), win_rate: r2(s.winRate), return_pct: r2(s.retPct), max_drawdown_pct: r2(s.maxDD), profit_factor: r2(s.profitFactor),
  consistency: r2(s.consistency), out_of_sample_return_pct: r2(s.oosRet), out_of_sample_win: r2(s.oosWin), trend_corr: r2(s.trendCorr), peer_profitable_rate: r2(s.peerRate),
});

async function agentFor(db: D1Database) {
  return db.prepare("SELECT id, name FROM agents ORDER BY last_seen DESC LIMIT 1").first<{ id: number; name: string }>();
}
async function scopeFor(db: D1Database, account: string) {
  if (account !== "paper") return { scope: "demo", agentId: null as number | null };
  const a = await agentFor(db);
  if (!a) throw new Error("No moomoo agent is set up — add one in RaisTrade ⚙ Settings, or use account=demo.");
  return { scope: `paper:${a.id}`, agentId: a.id };
}

async function candlesFor(db: D1Database, cache: Map<string, Candle[]>, code: string, presetId: string, agentId: number | null) {
  const p = PRESET_BY_ID[presetId]!;
  if (agentId) {
    const row = await db.prepare("SELECT candles FROM agent_candles WHERE agent_id=? AND code=? AND ktype=?").bind(agentId, code, p.ktype).first<{ candles: string }>();
    if (row) { const c = JSON.parse(row.candles) as Candle[]; if (c.length >= 60) return { candles: c, source: "moomoo real bars" }; }
  }
  return { candles: historyFor(cache, code, p, Date.now()), source: "RaisTrade simulated market" };
}

async function call(c: Context, api: InternalApi, cfg: Cfg, name: string, a: any) {
  const db = (c.env as Env).DB;
  if (WRITE.has(name)) {
    if (!cfg.write) return fail("Write access is OFF. The owner can enable it in RaisTrade → 🤖 Invest MCP. Until then, give the user the plan and let them add robots in the app.");
  }
  switch (name) {
    case "get_overview": {
      const [acc, agents] = await Promise.all([api(c, "/api/trd/accinfo", "demo"), api(c, "/api/agents", "demo")]);
      const accounts: any[] = [{ account: "demo", balances_usd: { stock: acc.stock?.total_assets, binary: acc.binary?.balance } }];
      for (const ag of agents.data ?? []) accounts.push({ account: "paper", agent_id: ag.id, agent: ag.name, online: ag.online, paper_portfolio: ag.account_mode === "paper" ? ag.portfolio : "switch the agent view to Paper to report it" });
      const out: any = { accounts, write_enabled: cfg.write, markets: { us: usMarket(), bursa_malaysia: myMarket() }, sessions: {} };
      for (const x of [{ account: "demo", scope: "demo" }, ...(agents.data ?? []).map((ag: any) => ({ account: "paper", scope: `paper:${ag.id}` }))]) {
        const s = await api(c, "/api/sessions/active", x.scope);
        const rules = s.data ? (await api(c, "/api/rules", x.scope)).data : [];
        out.sessions[x.scope] = s.data ? { session: s.data, robots: rules.map((r: any) => ({ id: r.id, name: r.name, template: r.template, code: r.code, ktype: r.ktype, status: r.status, wins: r.wins, losses: r.losses, pnl_usd: r2(r.pnl), loss_streak: r.loss_streak, position_qty: r.pos_qty })) } : "no running session";
      }
      out.notes = ["Money values are USD. The app shows MYR by default.", "Simulated-market results mean-revert by design and look better than real markets — prefer account=paper bars for real decisions."];
      return text(out);
    }
    case "list_assets": {
      const m = String(a.market ?? "ALL"), q = String(a.query ?? "").toLowerCase(), lim = Math.min(500, Number(a.limit) || 100);
      const pool = m === "CORE" ? INSTRUMENTS : UNIVERSE.filter((i) => m === "ALL" || i.code.startsWith(`${m}.`));
      const list = pool.filter((i) => (!a.cls || i.cls === a.cls) && (!q || `${i.code} ${i.name}`.toLowerCase().includes(q)) && (!a.shariah_only || shariahOf(i.code).status === "compliant"));
      return text({ total: list.length, assets: list.slice(0, lim).map((i) => ({ code: i.code, name: i.name, class: i.cls, lot: i.lot, shariah: shariahOf(i.code).status, moomoo: moomooSupported(i.code), paper_tradable: i.cls === "stock" && i.code.startsWith("US.") })) });
    }
    case "list_strategies": return text(TEMPLATES.filter((t) => !a.category || t.category === a.category).map((t) => ({ id: t.id, name: t.name, category: t.category, modes: t.modes, description: t.description, params: t.params })));
    case "list_presets": return text({ goals: GOALS, presets: PRESETS });
    case "list_library": {
      const lim = Math.min(300, Number(a.limit) || 50), off = Math.max(0, Number(a.offset) || 0);
      const list = LIBRARY.filter((r) => (!a.preset || r.preset === a.preset) && (!a.goal || PRESET_BY_ID[r.preset]?.goal === a.goal) && (!a.template || r.template === a.template) && (!a.defaults_only || r.isDefault));
      return text({ total: list.length, rules: list.slice(off, off + lim).map((r) => ({ id: r.id, name: r.name, template: r.template, params: r.params, preset: r.preset, money_mgmt: r.mm ?? "FIXED" })) });
    }
    case "list_bundles": return text(BUNDLES.map((b) => ({ id: b.id, name: b.name, kind: b.kind, description: b.desc, robots: { short_term: b.nShort, long_term: b.nLong } })));
    case "backtest": {
      const codes: string[] = (Array.isArray(a.codes) ? a.codes : []).slice(0, 10).map(String);
      if (!codes.length || codes.some((x) => !BY_CODE[x])) return fail("codes must be 1–10 known asset codes (see list_assets)");
      let rule: LibRule | undefined = a.rule_id ? LIBRARY.find((r) => r.id === a.rule_id) : undefined;
      if (a.rule_id && !rule) return fail(`Unknown rule_id ${a.rule_id}`);
      if (!rule) {
        const tpl = TEMPLATE_BY_ID[a.template], p = PRESET_BY_ID[a.preset];
        if (!tpl || !p) return fail("Give rule_id, or template + preset (see list_strategies / list_presets)");
        rule = { id: "custom", name: tpl.name, template: tpl.id, preset: p.id, isDefault: false, params: Object.fromEntries(tpl.params.map((x) => [x.key, Number(a.params?.[x.key] ?? x.def)])) };
      }
      const { agentId } = await scopeFor(db, a.account ?? "demo"), cache = new Map<string, Candle[]>(), out: ComboStats[] = [], src: Record<string, string> = {};
      for (const code of codes) { const h = await candlesFor(db, cache, code, rule.preset, agentId); src[code] = h.source; out.push(evaluate(rule, code, h.candles)); }
      finalize(out);
      return text({ rule: { id: rule.id, template: rule.template, params: rule.params, preset: PRESET_BY_ID[rule.preset] }, data_source: src, results: out.map(stats),
        how_to_read: "score 0–100 (stability), verdict ROBUST > PROMISING > TREND/UNSTABLE/THIN. Prefer ROBUST with positive out-of-sample return and low trend_corr. Backtests are not guarantees." });
    }
    case "screen": {
      const { agentId } = await scopeFor(db, a.account ?? "demo");
      const presets = a.preset ? [PRESET_BY_ID[a.preset]].filter((x): x is NonNullable<typeof x> => !!x) : PRESETS.filter((p) => (!a.goal || p.goal === a.goal) && (!a.mode || p.mode === a.mode) && (!agentId || p.mode === "STOCK"));
      if (!presets.length) return fail("No preset matches (see list_presets)");
      let codes: string[] = Array.isArray(a.codes) && a.codes.length ? a.codes.map(String).filter((x: string) => BY_CODE[x])
        : (a.market && a.market !== "CORE" ? UNIVERSE.filter((i) => i.cls === "stock" && i.code.startsWith(`${a.market}.`)) : INSTRUMENTS).map((i) => i.code);
      if (agentId) codes = codes.filter((x) => x.startsWith("US.") && BY_CODE[x]!.cls === "stock");
      if (a.shariah_only) codes = codes.filter((x) => shariahOf(x).status === "compliant");
      codes = codes.slice(0, 25);
      const maxRules = Math.min(400, Number(a.max_rules) || 120), cache = new Map<string, Candle[]>(), all: ComboStats[] = [];
      let evals = 0, sources = new Set<string>();
      for (const p of presets) {
        const rules = LIBRARY.filter((r) => r.preset === p.id).sort((x, y) => Number(y.isDefault) - Number(x.isDefault)).slice(0, maxRules);
        const batch: ComboStats[] = [];
        for (const code of codes) {
          if (p.mode === "STOCK" && BY_CODE[code]!.cls !== "stock" && agentId) continue;
          const h = await candlesFor(db, cache, code, p.id, agentId); sources.add(h.source);
          for (const r of rules) { if (evals >= MAX_EVALS) break; try { batch.push(evaluate(r, code, h.candles)); evals++; } catch { /* skip */ } }
        }
        finalize(batch); all.push(...batch);
      }
      // Diversified shortlist: at most 2 picks per asset.
      const per = new Map<string, number>(), top: ComboStats[] = [], want = Math.min(50, Number(a.top) || 10);
      for (const s of all.filter((x) => x.pnl > 0).sort((x, y) => y.score - x.score)) {
        if (top.length >= want) break;
        if ((per.get(s.code) ?? 0) >= 2) continue;
        per.set(s.code, (per.get(s.code) ?? 0) + 1); top.push(s);
      }
      return text({ backtests_run: evals, capped: evals >= MAX_EVALS, presets: presets.map((p) => p.id), codes, data_sources: [...sources],
        top: top.map((s) => ({ ...stats(s), shariah: shariahOf(s.code).status, add_robot: { rule_id: s.rule, code: s.code } })),
        caveat: "Ranked on recent bars only. Simulated-market results look better than real markets. Diversify across assets and templates; avoid many robots on one asset." });
    }
    case "get_session": {
      const { scope } = await scopeFor(db, a.account);
      const s = await api(c, "/api/sessions/active", scope);
      if (!s.data) return text({ account: a.account, session: null, hint: "No running session — start_session first." });
      const d = await api(c, `/api/sessions/${s.data.id}`, scope);
      return text({ account: a.account, scope, summary: d.data.summary, robots: d.data.rules });
    }
  }
  // ---- Write tools: dry-run unless confirm:true ----
  const { scope } = await scopeFor(db, a.account);
  const dry = a.confirm !== true;
  const done = async (what: unknown, r: unknown) => { await audit(db, "mcp", "MCP_WRITE", { tool: name, scope, args: { ...a, confirm: undefined } }); return text({ ok: true, done: what, result: r }); };
  try {
    switch (name) {
      case "start_session": {
        const body = { name: a.name, notes: `${a.notes ?? ""} (via Invest MCP)`.trim(), deposit_usd: scope === "demo" && a.deposit_usd ? Number(a.deposit_usd) : null, agent_id: scope === "demo" ? null : Number(scope.split(":")[1]) };
        if (dry) return text({ dry_run: true, would: `start a new ${a.account} session (stops only that account's running session)`, body, next: "Ask the user to approve, then call again with confirm:true." });
        return done("session started", (await api(c, "/api/sessions", scope, { body })).data);
      }
      case "add_robot": {
        const rule = LIBRARY.find((r) => r.id === a.rule_id), inst = BY_CODE[String(a.code)];
        if (!rule || !inst) return fail("Unknown rule_id or code");
        const cfg = { ...comboConfig(rule, inst.code), ...(a.amount ? { amount: Number(a.amount) } : {}), name: `🤖 ${rule.name} · ${inst.code}`.slice(0, 60) };
        if (dry) return text({ dry_run: true, would: `add robot to the running ${a.account} session`, robot: cfg, next: "Ask the user to approve, then call again with confirm:true." });
        return done("robot added", (await api(c, "/api/rules", scope, { body: cfg })).data);
      }
      case "pause_robot": case "remove_robot": {
        const id = Number(a.robot_id);
        const own = await db.prepare("SELECT r.id, r.name FROM rules r JOIN sessions s ON s.id=r.session_id WHERE r.id=? AND s.scope=?").bind(id, scope).first<{ id: number; name: string }>();
        if (!own) return fail(`Robot ${id} is not in the ${a.account} account`);
        if (dry) return text({ dry_run: true, would: `${name === "pause_robot" ? "pause" : "remove"} robot #${id} ${own.name}`, next: "Call again with confirm:true after the user approves." });
        return done(`robot #${id} ${name === "pause_robot" ? "paused" : "removed"}`, name === "pause_robot" ? await api(c, `/api/rules/${id}`, scope, { method: "PATCH", body: { action: "pause" } }) : await api(c, `/api/rules/${id}`, scope, { method: "DELETE" }));
      }
      case "stop_session": {
        const s = await api(c, "/api/sessions/active", scope);
        if (!s.data) return fail("No running session on this account");
        if (dry) return text({ dry_run: true, would: `stop session #${s.data.id} ${s.data.name} (${a.account}); open trades still settle; other accounts keep running` });
        return done("session stopped", await api(c, `/api/sessions/${s.data.id}/stop`, scope, { method: "POST" }));
      }
    }
  } catch (e) { return fail((e as Error).message); }
  return fail(`Unknown tool ${name}`);
}

const INSTRUCTIONS = `RaisTrade invest assistant. Flow: 1) get_overview; 2) ask the user their goal (QUICK/HOURS/DAY/WEEK/MONTH), budget, risk, Shariah-only?, account (demo or moomoo paper); 3) explore list_assets / list_strategies / list_presets / list_library / list_bundles as needed; 4) screen, then backtest the shortlist; 5) explain a concrete plan (which robots, assets, stakes, why, risks) with numbers; 6) only after the user explicitly approves, call write tools with confirm:true (they dry-run otherwise). Never claim profits are guaranteed. Real-money trading is not available.`;

export function registerInvestMcp(app: Hono<{ Bindings: Env }>, api: InternalApi) {
  const cors = { "Access-Control-Allow-Origin": "*", "Access-Control-Allow-Headers": "content-type, mcp-protocol-version, mcp-session-id, authorization", "Access-Control-Allow-Methods": "POST, GET, OPTIONS" };
  const handler = async (c: Context) => {
    const cfg = await getCfg((c.env as Env).DB);
    const token = c.req.param("token") || (c.req.header("authorization") ?? "").replace(/^Bearer\s+/i, "");
    if (!cfg || !token || (await sha(token)) !== cfg.hash) return c.json({ jsonrpc: "2.0", id: null, error: { code: -32001, message: "Invalid or revoked Invest MCP token" } }, 401, cors);
    let body: any;
    try { body = await c.req.json(); } catch { return c.json({ jsonrpc: "2.0", id: null, error: { code: -32700, message: "Parse error" } }, 400, cors); }
    const handle = async (m: any) => {
      if (m?.id === undefined || m?.id === null) return null;
      const ok = (result: unknown) => ({ jsonrpc: "2.0", id: m.id, result });
      switch (m.method) {
        case "initialize": return ok({ protocolVersion: PROTOCOLS.includes(m.params?.protocolVersion) ? m.params.protocolVersion : PROTOCOLS[0], capabilities: { tools: { listChanged: false } }, serverInfo: { name: "raistrade-invest", title: "RaisTrade Invest", version: VERSION }, instructions: INSTRUCTIONS });
        case "ping": return ok({});
        case "tools/list": return ok({ tools: cfg.write ? tools : tools.filter((t) => !WRITE.has(t.name)) });
        case "tools/call": try { return ok(await call(c, api, cfg, m.params?.name, m.params?.arguments ?? {})); } catch (e) { return ok(fail((e as Error).message)); }
        default: return { jsonrpc: "2.0", id: m.id, error: { code: -32601, message: `Method not found: ${m.method}` } };
      }
    };
    if (Array.isArray(body)) { const out = (await Promise.all(body.map(handle))).filter(Boolean); return out.length ? c.json(out, 200, cors) : new Response(null, { status: 202, headers: cors }); }
    const out = await handle(body);
    return out ? c.json(out, 200, cors) : new Response(null, { status: 202, headers: cors });
  };
  app.options("/mcp/invest", () => new Response(null, { headers: cors }));
  app.options("/mcp/invest/:token", () => new Response(null, { headers: cors }));
  app.post("/mcp/invest", handler as never);
  app.post("/mcp/invest/:token", handler as never);
}

/** Owner settings (behind login): create / rotate / revoke the token and toggle write access. */
export function registerInvestMcpOwner(app: Hono<{ Bindings: Env }>) {
  app.get("/api/invest-mcp", async (c) => {
    const v = await getCfg(c.env.DB);
    return c.json({ ret: 0, data: v ? { enabled: true, hint: v.hint, write: v.write, created_at: v.created_at } : { enabled: false } });
  });
  app.post("/api/invest-mcp", async (c) => {
    const b = await c.req.json<{ action: "create" | "revoke" | "write"; write?: boolean }>(), db = c.env.DB, cur = await getCfg(db);
    if (b.action === "revoke") { await putCfg(db, null); await audit(db, "admin", "INVEST_MCP_REVOKED", {}); return c.json({ ret: 0, data: { enabled: false } }); }
    if (b.action === "write") {
      if (!cur) return c.json({ ret: -1, msg: "Create a token first" }, 400);
      await putCfg(db, { ...cur, write: !!b.write }); await audit(db, "admin", b.write ? "INVEST_MCP_WRITE_ON" : "INVEST_MCP_WRITE_OFF", {});
      return c.json({ ret: 0, data: { enabled: true, hint: cur.hint, write: !!b.write, created_at: cur.created_at } });
    }
    const raw = new Uint8Array(24); crypto.getRandomValues(raw);
    const token = "rti_" + [...raw].map((x) => x.toString(16).padStart(2, "0")).join("");
    const v: Cfg = { hash: await sha(token), hint: token.slice(-4), write: cur?.write ?? false, created_at: Date.now() };
    await putCfg(db, v); await audit(db, "admin", "INVEST_MCP_TOKEN", { hint: v.hint });
    return c.json({ ret: 0, data: { enabled: true, hint: v.hint, write: v.write, created_at: v.created_at, token } });
  });
}
