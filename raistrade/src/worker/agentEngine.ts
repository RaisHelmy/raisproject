// Robots in a session bound to an OpenD agent trade the agent's moomoo PAPER account.
// Decisions use REAL moomoo bars uploaded by the agent (never the simulated market); orders are queued
// as agent commands (60 s expiry) with a client order id "rt-r<rule>-<order>", and fills come back as
// agent events. A robot never has more than one order in flight.

import type { Candle } from "../shared/market";
import { KTYPES, priceAt, round } from "../shared/market";
import { feeTotal } from "../shared/fees";
import { TEMPLATE_BY_ID } from "../shared/strategies";
import { audit, recordOutcome, type RuleRow } from "./engine";

const ORDER_TTL_MS = 60_000;
/** An order the agent never confirmed is given up after this long. */
const UNCONFIRMED_MS = 120_000;

type Pending = { id: number; status: string; create_time: number; remark: string; trd_side: string };

/** Shares for a robot on real prices: keeps the dollar size the robot was set up with (its share count × the
 *  simulated price), so a robot sized for US$500 still trades about US$500 at the real price. */
function realQty(r: RuleRow, realPx: number) {
  const usd = r.amount * priceAt(r.code, Date.now());
  return Math.max(1, Math.floor(usd / realPx));
}

async function sendOrder(db: D1Database, r: RuleRow, agentId: number, side: "BUY" | "SELL", qty: number, px: number, reason: string, now: number) {
  const price = round(px, 2);
  const o = await db.prepare(`INSERT INTO orders (code, trd_side, order_type, qty, price, status, create_time, updated_time, rule_id, session_id, agent_id)
      VALUES (?, ?, 'LIMIT', ?, ?, 'AGENT_SENT', ?, ?, ?, ?, ?) RETURNING id`).bind(r.code, side, qty, price, now, now, r.id, r.session_id, agentId).first<{ id: number }>();
  const cid = `rt-r${r.id}-${o!.id}`;
  await db.batch([
    db.prepare("UPDATE orders SET remark=? WHERE id=?").bind(cid, o!.id),
    db.prepare("INSERT INTO agent_commands (agent_id, kind, status, created_at, expires_at, params) VALUES (?, 'order', 'QUEUED', ?, ?, ?)")
      .bind(agentId, now, now + ORDER_TTL_MS, JSON.stringify({ symbol: r.code, side, qty, price, client_order_id: cid, account: "paper", rule_id: r.id })),
  ]);
  await audit(db, "bot", "AGENT_ORDER", { side, qty, price, client_order_id: cid, reason, account: "moomoo paper" }, r.id);
}

export async function runAgentRule(db: D1Database, r: RuleRow, agentId: number, now: number) {
  const tpl = TEMPLATE_BY_ID[r.template];
  if (!tpl || r.mode !== "STOCK") return;
  const ms = (KTYPES[r.ktype] ?? 60) * 1000;

  // One order in flight per robot. Unconfirmed → failed; entries resting for 3 bars → cancelled.
  const pend = await db.prepare("SELECT id, status, create_time, remark, trd_side FROM orders WHERE rule_id=? AND agent_id IS NOT NULL AND status IN ('AGENT_SENT','SUBMITTED','CANCEL_SENT') ORDER BY id DESC LIMIT 1").bind(r.id).first<Pending>();
  if (pend) {
    if (pend.status === "AGENT_SENT" && now - pend.create_time > UNCONFIRMED_MS) {
      await db.prepare("UPDATE orders SET status='FAILED', updated_time=? WHERE id=? AND status='AGENT_SENT'").bind(now, pend.id).run();
      await audit(db, "system", "ERROR", `Agent did not confirm order ${pend.remark} (offline?)`, r.id);
    } else if (pend.status === "SUBMITTED" && pend.trd_side === "BUY" && now - pend.create_time > 3 * ms) {
      await db.batch([
        db.prepare("UPDATE orders SET status='CANCEL_SENT', updated_time=? WHERE id=?").bind(now, pend.id),
        db.prepare("INSERT INTO agent_commands (agent_id, kind, status, created_at, expires_at, params) VALUES (?, 'cancel', 'QUEUED', ?, ?, ?)").bind(agentId, now, now + ORDER_TTL_MS, JSON.stringify({ client_order_id: pend.remark })),
      ]);
      await audit(db, "bot", "AGENT_CANCEL", `Entry ${pend.remark} not filled after 3 bars`, r.id);
    }
    return;
  }

  const row = await db.prepare("SELECT candles, updated_at FROM agent_candles WHERE agent_id=? AND code=? AND ktype=?").bind(agentId, r.code, r.ktype).first<{ candles: string; updated_at: number }>();
  if (!row) return; // waiting for the agent's first bars
  const all = JSON.parse(row.candles) as Candle[];
  if (!all.length) return;
  const last = all.at(-1)![4];
  // Act only on live data: bars uploaded recently AND the newest bar is current (market open). On a weekend
  // or after the close the newest bar is old, so nothing is traded on stale prices.
  const fresh = now - row.updated_at < 3 * 60_000 && now - all.at(-1)![0] < 2 * ms + 60_000;

  // Stop-loss / take-profit on the latest real price.
  if (fresh && r.pos_qty > 0 && r.entry_price) {
    const ch = ((last - r.entry_price) / r.entry_price) * 100;
    if (r.stop_loss_pct && ch <= -r.stop_loss_pct) return sendOrder(db, r, agentId, "SELL", r.pos_qty, last * 0.997, `Stop-loss ${r.stop_loss_pct}%`, now);
    if (r.take_profit_pct && ch >= r.take_profit_pct) return sendOrder(db, r, agentId, "SELL", r.pos_qty, last * 0.997, `Take-profit ${r.take_profit_pct}%`, now);
  }

  const closed = all.filter((c) => c[0] + ms <= now); // drop the bar still forming
  if (!fresh || closed.length < 30) return;
  const lastClosed = closed.at(-1)![0];
  if (lastClosed <= r.last_bar) return;
  const claim = await db.prepare("UPDATE rules SET last_bar=? WHERE id=? AND last_bar<? AND status='ACTIVE'").bind(lastClosed, r.id, lastClosed).run();
  if (!claim.meta.changes) return;

  const sig = tpl.prepare(closed, JSON.parse(r.params))(closed.length - 1, { posQty: r.pos_qty, entryPrice: r.entry_price, refPrice: r.ref_price });
  // Guardian robots only manage an adopted position: they never buy, and retire once it is sold.
  if ((r as any).exit_only && r.pos_qty <= 0) { await db.prepare("UPDATE rules SET status='STOPPED', stop_reason='Guardian: position sold', updated_at=? WHERE id=?").bind(now, r.id).run(); return; }
  if (sig === "BUY" && !(r as any).exit_only && (r.pos_qty === 0 || r.template === "dca")) await sendOrder(db, r, agentId, "BUY", realQty(r, last), last * 1.003, `${tpl.name} signal`, now);
  else if (sig === "SELL" && r.pos_qty > 0 && r.template !== "dca") await sendOrder(db, r, agentId, "SELL", r.pos_qty, last * 0.997, `${tpl.name} exit signal`, now);
}

/** Agent confirmed (or refused) a robot order. */
export async function onAgentOrderResult(db: D1Database, cid: string, ok: boolean, result: any) {
  const o = await db.prepare("SELECT id, rule_id FROM orders WHERE remark=? AND agent_id IS NOT NULL").bind(cid).first<{ id: number; rule_id: number | null }>();
  if (!o) return;
  const now = Date.now();
  if (ok) await db.prepare("UPDATE orders SET status='SUBMITTED', updated_time=? WHERE id=? AND status='AGENT_SENT'").bind(now, o.id).run();
  else {
    await db.prepare("UPDATE orders SET status='FAILED', updated_time=? WHERE id=? AND status IN ('AGENT_SENT','SUBMITTED')").bind(now, o.id).run();
    await audit(db, "system", "ERROR", `moomoo paper order refused: ${result?.error ?? "unknown"}`, o.rule_id);
  }
}

const FINAL_UNFILLED = ["CANCELLED_ALL", "FAILED", "SUBMIT_FAILED", "DELETED", "DISABLED"];

/** Order status pushed by moomoo (via the agent's event buffer). Applies fills to the robot. */
export async function onAgentOrderEvent(db: D1Database, d: any) {
  const cid = String(d?.client_order_id ?? "");
  if (!cid.startsWith("rt-r")) return;
  const o = await db.prepare("SELECT * FROM orders WHERE remark=? AND agent_id IS NOT NULL").bind(cid).first<any>();
  if (!o || o.status === "FILLED_ALL" || o.status === "CANCELLED_ALL" || o.status === "FAILED") return;
  const now = Date.now(), status = String(d.status ?? "");
  const filled = Number(d.fill_qty) || 0, avg = Number(d.fill_avg) || 0;
  const done = status === "FILLED_ALL" || ((status === "CANCELLED_PART" || FINAL_UNFILLED.includes(status)) && filled > 0);
  if (!done) {
    if (FINAL_UNFILLED.includes(status)) {
      await db.prepare("UPDATE orders SET status=?, updated_time=? WHERE id=?").bind(status === "CANCELLED_ALL" ? "CANCELLED_ALL" : "FAILED", now, o.id).run();
      await audit(db, "bot", "AGENT_ORDER_CLOSED", { client_order_id: cid, status }, o.rule_id);
    }
    return;
  }
  // Claim the fill once.
  const claim = await db.prepare("UPDATE orders SET status='FILLED_ALL', qty=?, dealt_avg_price=?, updated_time=? WHERE id=? AND status<>'FILLED_ALL'").bind(filled, avg, now, o.id).run();
  if (!claim.meta.changes || !o.rule_id) return;
  const r = await db.prepare("SELECT * FROM rules WHERE id=?").bind(o.rule_id).first<RuleRow>();
  if (!r) return;
  if (o.trd_side === "BUY") {
    const qty = r.pos_qty + filled;
    const entry = r.pos_qty ? ((r.entry_price ?? avg) * r.pos_qty + avg * filled) / qty : avg;
    await db.prepare("UPDATE rules SET pos_qty=?, entry_price=?, updated_at=? WHERE id=?").bind(qty, entry, now, r.id).run();
    if (r.pos_qty === 0) await db.prepare("INSERT INTO rule_trades (rule_id, kind, side, qty, entry_price, status, reason, opened_at, session_id) VALUES (?, 'STOCK', 'BUY', ?, ?, 'OPEN', ?, ?, ?)")
      .bind(r.id, qty, entry, "moomoo paper fill", now, r.session_id).run();
    else await db.prepare("UPDATE rule_trades SET qty=?, entry_price=? WHERE rule_id=? AND kind='STOCK' AND status='OPEN'").bind(qty, entry, r.id).run();
    await audit(db, "bot", "OPEN", { side: "BUY", qty: filled, price: avg, client_order_id: cid, account: "moomoo paper" }, r.id);
  } else {
    const entry = r.entry_price ?? avg;
    const fees = feeTotal(r.code, "BUY", filled, entry) + feeTotal(r.code, "SELL", filled, avg);
    const pnl = round((avg - entry) * filled - fees, 2);
    const left = Math.max(0, r.pos_qty - filled);
    await db.prepare("UPDATE rules SET pos_qty=?, entry_price=?, ref_price=?, updated_at=? WHERE id=?").bind(left, left ? r.entry_price : null, avg, now, r.id).run();
    if (!left) {
      const outcome = pnl > 0 ? "WON" : pnl < 0 ? "LOST" : "TIE";
      await db.prepare("UPDATE rule_trades SET status=?, exit_price=?, pnl=?, reason=?, closed_at=? WHERE rule_id=? AND kind='STOCK' AND status='OPEN'").bind(outcome, avg, pnl, "moomoo paper fill", now, r.id).run();
      await audit(db, "bot", "CLOSE", { side: "SELL", qty: filled, price: avg, pnl, client_order_id: cid, account: "moomoo paper" }, r.id);
      await recordOutcome(db, r.id, outcome, pnl);
    }
  }
}
