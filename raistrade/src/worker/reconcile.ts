// Reconciliation of moomoo PAPER sessions: every minute RaisTrade's robot positions are made equal to what
// moomoo holds (agent portfolio). Shares RaisTrade didn't open are adopted by a robot — a Guardian exit robot
// if no robot trades that stock — so every position is managed and can be sold by a rule.

import type { Hono } from "hono";
import { audit } from "./engine";

type Env = { DB: D1Database };
const WAIT = "Waiting for your approval: moomoo positions don't match RaisTrade";
const FRESH_MS = 5 * 60_000;

export interface ReconRow { symbol: string; broker_qty: number; robots_qty: number; approved_outside_qty: number; diff: number; price: number | null; value: number | null; cost?: number | null }
export interface Recon { ok: boolean; fresh: boolean; at: number | null; rows: ReconRow[]; cash: number | null; total_assets: number | null; market_value: number | null; open_orders: number }

const parse = (s: string | null) => { try { return s ? JSON.parse(s) : null; } catch { return null; } };

export async function reconcile(db: D1Database, sessionId: number, ignoreBaseline = false): Promise<Recon | null> {
  const s = await db.prepare("SELECT s.id, s.agent_id, s.baseline, a.portfolio, a.account_mode FROM sessions s JOIN agents a ON a.id=s.agent_id WHERE s.id=?").bind(sessionId).first<{ agent_id: number; baseline: string | null; portfolio: string | null; account_mode: string }>();
  if (!s) return null;
  const p = parse(s.portfolio);
  const fresh = !!p && p.env === "paper" && Date.now() - (p.at ?? 0) < FRESH_MS;
  const broker = new Map<string, { qty: number; price: number | null; value: number | null; cost: number | null }>();
  for (const x of p?.positions ?? []) broker.set(x.symbol, { qty: Number(x.qty) || 0, price: x.price ?? null, value: x.value ?? null, cost: x.cost ?? null });
  const robots = new Map<string, number>();
  for (const r of (await db.prepare("SELECT code, SUM(pos_qty) q FROM rules WHERE session_id=? AND status!='DELETED' GROUP BY code").bind(sessionId).all<{ code: string; q: number }>()).results) if (r.q) robots.set(r.code, r.q);
  const base: Record<string, number> = ignoreBaseline ? {} : parse(s.baseline) ?? {};
  const syms = new Set([...broker.keys(), ...robots.keys(), ...Object.keys(base)]);
  const rows: ReconRow[] = [...syms].sort().map((symbol) => {
    const b = broker.get(symbol), rq = robots.get(symbol) ?? 0, oq = base[symbol] ?? 0;
    return { symbol, broker_qty: b?.qty ?? 0, robots_qty: rq, approved_outside_qty: oq, diff: (b?.qty ?? 0) - rq - oq, price: b?.price ?? null, value: b?.value ?? null, cost: b?.cost ?? null };
  });
  return { ok: rows.every((r) => Math.abs(r.diff) < 1e-6), fresh, at: p?.at ?? null, rows, cash: p?.cash ?? null, total_assets: p?.total_assets ?? null, market_value: p?.market_value ?? null, open_orders: (p?.open_orders ?? []).length };
}

let lastRun = 0;
const GUARD = { template: "ema_cross", params: { fast: 9, slow: 21 }, ktype: "K_15M", sl: 3, tp: 6 };

/** Cron: makes RaisTrade's robot positions equal moomoo's, every minute, without asking. moomoo's position
 *  list is the truth: extra shares are adopted by the stock's robot (or a new exit-only Guardian robot),
 *  missing shares are taken off the robot. Every change is written to the audit log. */
export async function checkReconcile(db: D1Database, now: number) {
  if (now - lastRun < 55_000) return;
  lastRun = now;
  const sessions = (await db.prepare("SELECT id FROM sessions WHERE status='ACTIVE' AND agent_id IS NOT NULL").all<{ id: number }>()).results;
  for (const { id } of sessions) {
    const r = await reconcile(db, id, true);
    if (!r || !r.fresh || r.open_orders) continue;
    // Symbols with a robot order in flight change any second — judge them next minute.
    const busy = new Set((await db.prepare("SELECT DISTINCT code FROM orders WHERE session_id=? AND status IN ('AGENT_SENT','SUBMITTED','CANCEL_SENT')").bind(id).all<{ code: string }>()).results.map((x) => x.code));
    const changes: unknown[] = [];
    for (const row of r.rows) {
      if (busy.has(row.symbol) || Math.abs(row.broker_qty - row.robots_qty) < 1e-6) continue;
      const robots = (await db.prepare("SELECT id, name, pos_qty, entry_price, status, exit_only FROM rules WHERE session_id=? AND code=? AND status!='DELETED' ORDER BY (status='ACTIVE') DESC, pos_qty DESC, id").bind(id, row.symbol).all<{ id: number; name: string; pos_qty: number; entry_price: number | null; status: string; exit_only: number }>()).results;
      const diff = row.broker_qty - row.robots_qty, cost = row.cost ?? row.price ?? 0;
      if (diff > 0) {
        // Only a running robot can sell; a paused/stopped one would leave the shares unmanaged.
        const keeper = robots.find((x) => x.status === "ACTIVE");
        if (keeper) {
          const q = keeper.pos_qty + diff, entry = keeper.pos_qty && keeper.entry_price ? (keeper.entry_price * keeper.pos_qty + cost * diff) / q : cost;
          await db.prepare("UPDATE rules SET pos_qty=?, entry_price=?, updated_at=? WHERE id=?").bind(q, entry, now, keeper.id).run();
          await openTrade(db, keeper.id, id, q, entry, now);
          changes.push({ symbol: row.symbol, adopted: diff, by: `#${keeper.id} ${keeper.name}` });
        } else {
          const g = await db.prepare(`INSERT INTO rules (name, template, mode, code, ktype, params, amount, money_mgmt, stop_loss_pct, take_profit_pct, status, cur_stake, last_bar, created_at, updated_at, session_id, pos_qty, entry_price, exit_only)
              VALUES (?, ?, 'STOCK', ?, ?, ?, ?, 'FIXED', ?, ?, 'ACTIVE', ?, 0, ?, ?, ?, ?, ?, 1) RETURNING id`)
            .bind(`🛡 Guardian · ${row.symbol}`, GUARD.template, row.symbol, GUARD.ktype, JSON.stringify(GUARD.params), diff, GUARD.sl, GUARD.tp, diff, now, now, id, diff, cost).first<{ id: number }>();
          await openTrade(db, g!.id, id, diff, cost, now);
          changes.push({ symbol: row.symbol, adopted: diff, by: `new Guardian #${g!.id} (exit-only: stop −${GUARD.sl}%, target +${GUARD.tp}%, EMA 9/21 exit on 15-min bars)` });
        }
      } else {
        // moomoo holds fewer shares than the robots think (sold elsewhere): take them off, biggest first.
        let left = -diff;
        for (const rb of robots) {
          if (left <= 0 || rb.pos_qty <= 0) continue;
          const cut = Math.min(rb.pos_qty, left), q = rb.pos_qty - cut;
          left -= cut;
          await db.prepare("UPDATE rules SET pos_qty=?, entry_price=CASE WHEN ?=0 THEN NULL ELSE entry_price END, updated_at=? WHERE id=?").bind(q, q, now, rb.id).run();
          if (!q) await db.prepare("UPDATE rule_trades SET status='TIE', exit_price=?, pnl=0, reason='closed outside RaisTrade (reconciled with moomoo)', closed_at=? WHERE rule_id=? AND kind='STOCK' AND status='OPEN'").bind(row.price, now, rb.id).run();
          changes.push({ symbol: row.symbol, removed: cut, from: `#${rb.id} ${rb.name}` });
        }
      }
    }
    if (changes.length) {
      await db.prepare("UPDATE sessions SET issue=NULL, baseline=NULL WHERE id=?").bind(id).run();
      await audit(db, "system", "RECONCILE_AUTO", { session_id: id, changes });
    }
  }
}

async function openTrade(db: D1Database, ruleId: number, sessionId: number, qty: number, entry: number, now: number) {
  const open = await db.prepare("SELECT id FROM rule_trades WHERE rule_id=? AND kind='STOCK' AND status='OPEN'").bind(ruleId).first<{ id: number }>();
  if (open) await db.prepare("UPDATE rule_trades SET qty=?, entry_price=? WHERE id=?").bind(qty, entry, open.id).run();
  else await db.prepare("INSERT INTO rule_trades (rule_id, kind, side, qty, entry_price, status, reason, opened_at, session_id) VALUES (?, 'STOCK', 'BUY', ?, ?, 'OPEN', 'adopted from moomoo (reconciled)', ?, ?)").bind(ruleId, qty, entry, now, sessionId).run();
}

export function registerReconcile(app: Hono<{ Bindings: Env }>) {
  app.get("/api/sessions/:id/reconcile", async (c) => {
    const id = Number(c.req.param("id"));
    const s = await c.env.DB.prepare("SELECT issue FROM sessions WHERE id=?").bind(id).first<{ issue: string | null }>();
    if (!s) return c.json({ ret: -1, msg: "Session not found" }, 404);
    const last = await c.env.DB.prepare("SELECT ts, detail FROM audit_log WHERE event='RECONCILE_AUTO' AND detail LIKE ? ORDER BY id DESC LIMIT 5").bind(`%"session_id":${id},%`).all<{ ts: number; detail: string }>();
    return c.json({ ret: 0, data: { recon: await reconcile(c.env.DB, id, true), issue: null, log: last.results.map((x) => ({ ts: x.ts, ...parse(x.detail) })) } });
  });
  /** Reconcile now (the cron does it every minute). */
  app.post("/api/sessions/:id/reconcile", async (c) => {
    lastRun = 0;
    await checkReconcile(c.env.DB, Date.now());
    const r = await reconcile(c.env.DB, Number(c.req.param("id")), true);
    return r ? c.json({ ret: 0, data: r }) : c.json({ ret: -1, msg: "Not a moomoo paper session" }, 400);
  });
  /** The user's approval: accept today's broker positions as the new baseline and restart the paused robots. */
  app.post("/api/sessions/:id/approve", async (c) => {
    const id = Number(c.req.param("id")), db = c.env.DB, now = Date.now();
    const { restart = true } = await c.req.json<{ restart?: boolean }>().catch(() => ({} as any));
    const r = await reconcile(db, id);
    if (!r) return c.json({ ret: -1, msg: "Not a moomoo paper session" }, 400);
    if (!r.fresh) return c.json({ ret: -1, msg: "The agent's moomoo snapshot is older than 5 minutes — check the agent is online, then try again." }, 409);
    const baseline: Record<string, number> = {};
    for (const x of r.rows) { const q = x.broker_qty - x.robots_qty; if (Math.abs(q) > 1e-6) baseline[x.symbol] = q; }
    await db.batch([
      db.prepare("UPDATE sessions SET issue=NULL, baseline=? WHERE id=?").bind(JSON.stringify(baseline), id),
      ...(restart ? [db.prepare("UPDATE rules SET status='ACTIVE', stop_reason=NULL, updated_at=? WHERE session_id=? AND status='PAUSED' AND stop_reason=?").bind(now, id, WAIT)] : []),
    ]);
    await audit(db, "admin", "RECONCILE_APPROVED", { session_id: id, outside_positions: baseline, restarted: restart });
    return c.json({ ret: 0, data: { baseline } });
  });
}
