//! THE order gate. The broker connection is private to this module: nothing else in the agent can
//! construct a broker or send it an order. Every new or modified order goes through `Gate`, which
//! checks, in order: halt file → environment (simulate only in this build) → idempotency (local
//! ledger, then the broker by client order id) → local limits → persist → broker.
//! Cancels are always allowed, even while halted.
//!
//! The gate also consumes broker pushes (`pump`): order updates refresh the ledger (newest broker
//! timestamp wins, so out-of-order pushes can't roll a status back), fills are de-duplicated by fill id
//! and feed realised P&L into the daily-loss limit. On open and after every reconnect the gate resyncs
//! orders and positions from the broker — never from memory.

use crate::config::{Config, EnvError};
use crate::halt;
use crate::limits::{self, LimitError, LimitState, OrderReq, OrderRole, Side};
use crate::util::{now_ms, write_private};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, path::PathBuf};

/// Broker environments. A gate is opened for exactly one of them.
const PAPER: &str = "SIMULATE";
const REAL: &str = "REAL";

#[derive(Debug, PartialEq)]
pub enum GateError { Halted(String), Degraded(String), Env(EnvError), Limit(LimitError), Broker(String), UnknownOrder(String), State(String) }

impl std::fmt::Display for GateError {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        match self {
            GateError::Halted(r) => write!(f, "halted: {}", r.trim()),
            GateError::Degraded(r) => write!(f, "degraded mode ({r}): new entry orders are refused"),
            GateError::Env(e) => write!(f, "{e}"),
            GateError::Limit(e) => write!(f, "limit: {e}"),
            GateError::Broker(e) => write!(f, "broker: {e}"),
            GateError::UnknownOrder(c) => write!(f, "unknown client order id {c}"),
            GateError::State(e) => write!(f, "state: {e}"),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct LedgerEntry {
    pub req: OrderReq, pub broker_id: Option<String>, pub status: String, pub at: u64,
    /// Broker update time (seconds) of the status we hold; older pushes are ignored.
    #[serde(default)] pub updated: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Ack { pub client_order_id: String, pub broker_id: String, pub duplicate: bool }

/// Position book used to price realised P&L: symbol → (qty, average cost).
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct Book { pub qty: f64, pub avg: f64 }

#[derive(Default, Serialize, Deserialize)]
struct GateState {
    limits: LimitState,
    ledger: BTreeMap<String, LedgerEntry>,
    #[serde(default)] book: BTreeMap<String, Book>,
    /// Fill ids already applied (fill id → ms applied), so duplicate pushes count once.
    #[serde(default)] seen_fills: BTreeMap<String, u64>,
    /// Broker time (seconds) of the last position resync; fills before it are already in the book.
    #[serde(default)] resync_at: f64,
    /// Realised P&L today (UTC day): (day, total) — reported, profits and losses both.
    #[serde(default)] realised: (u64, f64),
}

/// Capability required by `opend::Client::order_call` / `unlock_trade`. Its field is private, so only this
/// module can make one; a paper capability can never send a real order (OpenD client checks the header).
pub struct OrderCap { live: bool }
impl OrderCap { pub fn is_live(&self) -> bool { self.live } }

#[derive(Debug, Clone, PartialEq)]
struct BrokerOrder { broker_id: String, client_order_id: Option<String>, status: String, updated: f64, symbol: String, fill_qty: f64, fill_avg: f64 }
#[derive(Debug, Clone, PartialEq)]
struct BrokerPosition { symbol: String, qty: f64, cost: f64 }
#[derive(Debug, Clone, PartialEq)]
enum BrokerEvent { Reconnected, Order(BrokerOrder), Fill { fill_id: String, symbol: String, side: Side, qty: f64, price: f64, at: f64 } }

/// What one `pump` did — reported in checks/heartbeats.
#[derive(Debug, Default, Clone, Serialize, PartialEq)]
pub struct PumpReport {
    pub resynced: bool, pub order_updates: u32, pub fills: u32, pub duplicate_fills: u32, pub realised: f64,
    /// What changed, as events for the disk buffer.
    #[serde(skip)] pub log: Vec<(&'static str, serde_json::Value)>,
}

const SEEN_FILLS_MAX: usize = 5_000;

/// Broker operations. Private to this module — see the `no_bypass` test.
trait Broker {
    fn place(&mut self, env: &str, o: &OrderReq) -> Result<String, String>;
    fn modify(&mut self, env: &str, broker_id: &str, qty: f64, price: f64) -> Result<(), String>;
    fn cancel(&mut self, env: &str, broker_id: &str) -> Result<(), String>;
    fn status(&mut self, env: &str, broker_id: &str) -> Result<String, String>;
    fn find_by_client_id(&mut self, env: &str, client_order_id: &str) -> Result<Option<String>, String>;
    fn open_orders(&mut self, env: &str) -> Result<Vec<String>, String>;
    fn orders(&mut self, env: &str) -> Result<Vec<BrokerOrder>, String>;
    fn positions(&mut self, env: &str) -> Result<Vec<BrokerPosition>, String>;
    /// Pushes received since the last call (order updates, fills, reconnects), oldest first.
    fn events(&mut self) -> Vec<BrokerEvent>;
    fn last_price(&mut self, symbol: &str) -> Result<f64, String>;
    /// Unlocks real trading in OpenD (live gates only).
    fn unlock(&mut self, pwd_md5: &str) -> Result<(), String>;
}

fn is_final(status: &str) -> bool { ["FILLED_ALL", "CANCELLED_ALL", "CANCELLED_PART", "FAILED", "SUBMIT_FAILED", "DELETED", "DISABLED", "FILL_CANCELLED"].contains(&status) }

pub struct Gate {
    cfg: Config, broker: Box<dyn Broker>, path: PathBuf, st: GateState, degraded: Option<String>,
    /// Last time positions were re-read from the broker (ms). moomoo PAPER accounts send no fill pushes,
    /// so the book must be refreshed from the broker's position list or bought shares look like 0.
    book_refreshed: u64,
    /// "SIMULATE" (paper gate) or "REAL" (live gate).
    env: &'static str,
    /// Live gates: the RaisTrade switch, and whether OpenD accepted the trade-password unlock.
    switch_on: bool, unlocked: bool,
}

impl Gate {
    /// Opens the gate on the native OpenD client and resyncs orders + positions from the broker.
    /// A failed resync is not fatal (OpenD may be down); it is retried on the next reconnect push.
    pub fn open(cfg: &Config, client: &crate::opend::Client) -> Result<Gate, GateError> {
        let mut g = Gate::build(cfg, Box::new(native::NativeBroker { c: client.clone(), live: false, known: None }), false)?;
        let _ = g.pump();
        Ok(g)
    }

    /// Opens the REAL-money gate. Needs the host permission (`allow-live`); orders additionally need the
    /// RaisTrade switch on and a successful unlock. Uses `live_limits` and its own ledger.
    pub fn open_live(cfg: &Config, client: &crate::opend::Client) -> Result<Gate, GateError> {
        cfg.live_allowed().map_err(GateError::Env)?;
        let mut g = Gate::build(cfg, Box::new(native::NativeBroker { c: client.clone(), live: true, known: None }), true)?;
        let _ = g.pump();
        Ok(g)
    }

    fn build(cfg: &Config, broker: Box<dyn Broker>, live: bool) -> Result<Gate, GateError> {
        let path = cfg.state_dir.join(if live { "gate_live.json" } else { "gate_state.json" });
        let st = std::fs::read(&path).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        Ok(Gate { cfg: cfg.clone(), broker, path, st, degraded: None, book_refreshed: 0, env: if live { REAL } else { PAPER }, switch_on: false, unlocked: false })
    }

    pub fn is_live(&self) -> bool { self.env == REAL }
    fn limits(&self) -> &crate::config::Limits { if self.is_live() { &self.cfg.live_limits } else { &self.cfg.limits } }
    /// Paper limits may allow any symbol with "*"; real-money limits never do.
    fn limit_view(&self, o: &OrderReq) -> crate::config::Limits {
        let l = self.limits().clone();
        if !self.is_live() && l.allowed_symbols.iter().any(|s| s == "*") { crate::config::Limits { allowed_symbols: vec![o.symbol.clone()], ..l } } else { l }
    }

    /// The RaisTrade switch for real trading (live gates). Off takes effect for the very next order.
    pub fn set_switch(&mut self, on: bool) { self.switch_on = on; }
    pub fn live_ready(&self) -> bool { self.is_live() && self.switch_on && self.unlocked && self.cfg.live_allowed().is_ok() }
    pub fn is_unlocked(&self) -> bool { self.unlocked }

    /// Unlocks real trading in OpenD with the stored trade password hash.
    pub fn unlock(&mut self) -> Result<(), GateError> {
        if !self.is_live() { return Ok(()); }
        let pwd = self.cfg.trade_pwd_md5().ok_or(GateError::Env(EnvError::LiveNotAllowedOnHost))?;
        match self.broker.unlock(&pwd) {
            Ok(()) => { self.unlocked = true; Ok(()) }
            Err(e) => { self.unlocked = false; Err(GateError::Env(EnvError::NotUnlocked(e))) }
        }
    }

    fn save(&self) -> Result<(), GateError> {
        let data = serde_json::to_vec(&self.st).map_err(|e| GateError::State(e.to_string()))?;
        write_private(&self.path, &data).map_err(|e| GateError::State(e.to_string()))
    }

    fn preflight(&self) -> Result<(), GateError> {
        if let Some(r) = halt::is_halted(&self.cfg.state_dir) { return Err(GateError::Halted(r)); }
        if !self.is_live() { return Ok(()); }
        // Real money: host permission AND the RaisTrade switch AND an unlocked OpenD — checked on every order.
        self.cfg.live_allowed().map_err(GateError::Env)?;
        if !self.switch_on { return Err(GateError::Env(EnvError::LiveSwitchedOff)); }
        if !self.unlocked { return Err(GateError::Env(EnvError::NotUnlocked("not unlocked yet".into()))); }
        Ok(())
    }

    /// Places an order — the single path to the broker for new orders.
    pub fn submit(&mut self, o: OrderReq) -> Result<Ack, GateError> {
        self.preflight()?;
        // Idempotency 1: this client order id was already placed by this agent.
        if let Some(e) = self.st.ledger.get(&o.client_order_id) {
            if let Some(b) = &e.broker_id { return Ok(Ack { client_order_id: o.client_order_id, broker_id: b.clone(), duplicate: true }); }
        }
        // Idempotency 2: the broker already has it (e.g. we crashed after sending, before recording).
        if let Some(b) = self.broker.find_by_client_id(self.env, &o.client_order_id).map_err(GateError::Broker)? {
            self.st.ledger.insert(o.client_order_id.clone(), LedgerEntry { req: o.clone(), broker_id: Some(b.clone()), status: "RESYNCED".into(), at: now_ms(), updated: 0.0 });
            self.save()?;
            return Ok(Ack { client_order_id: o.client_order_id, broker_id: b, duplicate: true });
        }
        if let Some(r) = &self.degraded { if self.cfg.degraded.reject_new_orders && o.role == OrderRole::Entry { return Err(GateError::Degraded(r.clone())); } }
        let now = now_ms();
        limits::check(&self.limit_view(&o), &self.st.limits, &o, now).map_err(GateError::Limit)?;
        // Persist intent before sending, so a crash can't lose the rate count or the ledger entry.
        self.st.limits.record_order(now);
        self.st.ledger.insert(o.client_order_id.clone(), LedgerEntry { req: o.clone(), broker_id: None, status: "SENDING".into(), at: now, updated: 0.0 });
        self.save()?;
        match self.broker.place(self.env, &o) {
            Ok(b) => {
                if let Some(e) = self.st.ledger.get_mut(&o.client_order_id) { e.broker_id = Some(b.clone()); e.status = "PLACED".into(); }
                self.save()?;
                Ok(Ack { client_order_id: o.client_order_id, broker_id: b, duplicate: false })
            }
            Err(err) => {
                if let Some(e) = self.st.ledger.get_mut(&o.client_order_id) { e.status = format!("FAILED: {err}"); }
                self.save()?;
                Err(GateError::Broker(err))
            }
        }
    }

    /// Changes price/quantity of an order this agent placed. Re-checked against the limits.
    pub fn modify(&mut self, client_order_id: &str, qty: f64, price: f64) -> Result<(), GateError> {
        self.preflight()?;
        let e = self.st.ledger.get(client_order_id).cloned().ok_or_else(|| GateError::UnknownOrder(client_order_id.into()))?;
        let b = e.broker_id.clone().ok_or_else(|| GateError::UnknownOrder(client_order_id.into()))?;
        let next = OrderReq { qty, price, ..e.req.clone() };
        if let Some(r) = &self.degraded { if self.cfg.degraded.reject_new_orders && next.role == OrderRole::Entry { return Err(GateError::Degraded(r.clone())); } }
        let now = now_ms();
        limits::check(&self.limit_view(&next), &self.st.limits, &next, now).map_err(GateError::Limit)?;
        self.st.limits.record_order(now);
        self.save()?;
        self.broker.modify(self.env, &b, qty, price).map_err(GateError::Broker)?;
        if let Some(x) = self.st.ledger.get_mut(client_order_id) { x.req = next; }
        self.save()
    }

    /// Cancels one order this agent placed. Allowed while halted.
    pub fn cancel(&mut self, client_order_id: &str) -> Result<(), GateError> {
        let b = self.st.ledger.get(client_order_id).and_then(|e| e.broker_id.clone()).ok_or_else(|| GateError::UnknownOrder(client_order_id.into()))?;
        self.broker.cancel(self.env, &b).map_err(GateError::Broker)?;
        if let Some(x) = self.st.ledger.get_mut(client_order_id) { x.status = "CANCEL_SENT".into(); }
        self.save()
    }

    /// Cancels every open order in the account (kill switch). Allowed while halted.
    pub fn cancel_all(&mut self) -> Result<Vec<String>, GateError> {
        let open = self.broker.open_orders(self.env).map_err(GateError::Broker)?;
        let mut done = vec![];
        for id in open { self.broker.cancel(self.env, &id).map_err(GateError::Broker)?; done.push(id); }
        Ok(done)
    }

    /// Re-reads positions from the broker into the book, at most once per `min_gap_ms` (one request,
    /// well inside moomoo's 10-per-30s limit). The broker's position list is the truth.
    pub fn refresh_book(&mut self, min_gap_ms: u64) -> Result<bool, GateError> {
        let now = now_ms();
        if now.saturating_sub(self.book_refreshed) < min_gap_ms { return Ok(false); }
        self.book_refreshed = now;
        let positions = self.broker.positions(self.env).map_err(GateError::Broker)?;
        self.st.book = positions.into_iter().filter(|p| p.qty != 0.0).map(|p| (p.symbol, Book { qty: p.qty, avg: p.cost })).collect();
        self.st.resync_at = now as f64 / 1000.0;
        self.save()?;
        Ok(true)
    }

    pub fn status(&mut self, client_order_id: &str) -> Result<String, GateError> {
        // Final states are known from order pushes — don't spend the broker's order-list quota on them.
        if let Some(e) = self.st.ledger.get(client_order_id) { if is_final(&e.status) { return Ok(e.status.clone()); } }
        let b = self.st.ledger.get(client_order_id).and_then(|e| e.broker_id.clone()).ok_or_else(|| GateError::UnknownOrder(client_order_id.into()))?;
        self.broker.status(self.env, &b).map_err(GateError::Broker)
    }

    /// Realised P&L from fills/closes, for the daily-loss limit.
    #[cfg(test)]
    pub fn record_realised(&mut self, pnl: f64) -> Result<(), GateError> { self.st.limits.record_realised(pnl, now_ms()); self.save() }

    /// Applies broker pushes; resyncs from the broker after a reconnect. Call regularly.
    pub fn pump(&mut self) -> Result<PumpReport, GateError> {
        let mut rep = PumpReport::default();
        let mut resync_err = None;
        for ev in self.broker.events() {
            match ev {
                // A reconnect may come with a restarted OpenD: unlock real trading again.
                BrokerEvent::Reconnected if self.is_live() && self.unlocked && self.unlock().is_err() => { rep.log.push(("live_unlock_failed", serde_json::json!({}))); }
                BrokerEvent::Reconnected => match self.resync() {
                    Ok(()) => { rep.resynced = true; rep.log.push(("resync", serde_json::json!({ "orders": self.st.ledger.len(), "positions": self.st.book }))); }
                    Err(e) => resync_err = Some(e),
                },
                BrokerEvent::Order(o) => { if self.apply_order(&o) { rep.order_updates += 1; rep.log.push(("order", serde_json::json!({ "client_order_id": o.client_order_id, "broker_id": o.broker_id, "symbol": o.symbol, "status": o.status, "fill_qty": o.fill_qty, "fill_avg": o.fill_avg }))); } }
                BrokerEvent::Fill { fill_id, symbol, side, qty, price, at } => {
                    if self.st.seen_fills.contains_key(&fill_id) { rep.duplicate_fills += 1; continue; }
                    self.st.seen_fills.insert(fill_id, now_ms());
                    let pnl = self.apply_fill(&symbol, side, qty, price, at);
                    if pnl != 0.0 {
                        self.st.limits.record_realised(pnl, now_ms());
                        let d = crate::util::day(now_ms());
                        if self.st.realised.0 != d { self.st.realised = (d, 0.0); }
                        self.st.realised.1 += pnl;
                    }
                    rep.fills += 1; rep.realised += pnl;
                    rep.log.push(("fill", serde_json::json!({ "symbol": symbol, "side": side, "qty": qty, "price": price, "realised": pnl })));
                }
            }
        }
        while self.st.seen_fills.len() > SEEN_FILLS_MAX {
            let Some(oldest) = self.st.seen_fills.iter().min_by_key(|(_, t)| **t).map(|(k, _)| k.clone()) else { break };
            self.st.seen_fills.remove(&oldest);
        }
        self.save()?;
        match resync_err { Some(e) => Err(e), None => Ok(rep) }
    }

    /// Orders and positions from the broker replace what we remember.
    fn resync(&mut self) -> Result<(), GateError> {
        let orders = self.broker.orders(self.env).map_err(GateError::Broker)?;
        let positions = self.broker.positions(self.env).map_err(GateError::Broker)?;
        for o in &orders { self.apply_order(o); }
        // Sent but never confirmed (crash between send and ack): the broker is the truth.
        for (cid, e) in self.st.ledger.iter_mut() {
            if e.broker_id.is_none() && e.status == "SENDING" {
                match orders.iter().find(|o| o.client_order_id.as_deref() == Some(cid.as_str())) {
                    Some(o) => { e.broker_id = Some(o.broker_id.clone()); e.status = o.status.clone(); e.updated = o.updated; }
                    None => e.status = "NOT_AT_BROKER".into(),
                }
            }
        }
        self.st.book = positions.into_iter().filter(|p| p.qty != 0.0).map(|p| (p.symbol, Book { qty: p.qty, avg: p.cost })).collect();
        self.st.resync_at = now_ms() as f64 / 1000.0;
        Ok(())
    }

    /// Updates the ledger entry for one of our orders. Returns false for unknown orders and stale pushes.
    fn apply_order(&mut self, o: &BrokerOrder) -> bool {
        let key = o.client_order_id.clone().filter(|c| self.st.ledger.contains_key(c))
            .or_else(|| self.st.ledger.iter().find(|(_, e)| e.broker_id.as_deref() == Some(o.broker_id.as_str())).map(|(k, _)| k.clone()));
        let Some(e) = key.and_then(|k| self.st.ledger.get_mut(&k)) else { return false };
        // Newest broker timestamp wins; at equal time a final status beats a non-final one.
        let newer = o.updated > e.updated || (o.updated == e.updated && is_final(&o.status) && !is_final(&e.status));
        if !newer && e.broker_id.is_some() { return false; }
        e.broker_id = Some(o.broker_id.clone()); e.status = o.status.clone(); e.updated = o.updated.max(e.updated);
        true
    }

    /// Updates the position book; returns realised P&L (closing part of a fill × (price − avg cost)).
    /// Fills older than the last resync are already in the broker's positions: they only realise P&L.
    fn apply_fill(&mut self, symbol: &str, side: Side, qty: f64, price: f64, at: f64) -> f64 {
        let in_snapshot = at > 0.0 && at <= self.st.resync_at;
        let b = self.st.book.entry(symbol.to_string()).or_default();
        let signed = if side == Side::Buy { qty } else { -qty };
        let closing = if b.qty * signed < 0.0 { qty.min(b.qty.abs()) } else { 0.0 };
        let pnl = if closing > 0.0 { closing * (price - b.avg) * b.qty.signum() } else { 0.0 };
        if !in_snapshot {
            b.qty -= closing * b.qty.signum();
            let opening = qty - closing;
            if opening > 0.0 {
                b.avg = (b.avg * b.qty.abs() + price * opening) / (b.qty.abs() + opening);
                b.qty += opening * signed.signum();
            }
        }
        if b.qty.abs() < 1e-9 { self.st.book.remove(symbol); }
        pnl
    }

    /// Degraded mode on/off (set by the agent loop). While on, new entry orders are refused per policy.
    pub fn set_degraded(&mut self, reason: Option<String>) { self.degraded = reason; }

    /// Cancels working entry orders (and protective stops too if the policy says not to keep them).
    pub fn cancel_unfilled_entries(&mut self, keep_stops: bool) -> Result<Vec<String>, GateError> {
        let targets: Vec<String> = self.st.ledger.iter()
            .filter(|(_, e)| e.broker_id.is_some() && !is_final(&e.status) && (e.req.role == OrderRole::Entry || (!keep_stops && e.req.role == OrderRole::ProtectiveStop)))
            .map(|(k, _)| k.clone()).collect();
        let mut done = vec![];
        for cid in targets { self.cancel(&cid)?; done.push(cid); }
        Ok(done)
    }

    /// Closes every position in the book with marketable limit exits (±1% of last price), within the
    /// local limits. Exits pass the degraded check but never the kill switch.
    pub fn flatten(&mut self, tag: &str) -> Vec<Result<Ack, GateError>> {
        let book: Vec<(String, Book)> = self.st.book.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
        let mut out = vec![];
        for (sym, b) in book {
            let last = match self.broker.last_price(&sym) { Ok(p) if p > 0.0 => p, Ok(_) => { out.push(Err(GateError::Broker(format!("no price for {sym}")))); continue; } Err(e) => { out.push(Err(GateError::Broker(e))); continue; } };
            let side = if b.qty > 0.0 { Side::Sell } else { Side::Buy };
            let price = ((if side == Side::Sell { last * 0.99 } else { last * 1.01 }) * 100.0).round() / 100.0;
            let qty = b.qty.abs().min(self.limits().max_order_qty);
            let cid = format!("rt-flat-{tag}-{}", sym.replace('.', ""));
            out.push(self.submit(OrderReq { client_order_id: cid, symbol: sym, side, qty, price, role: OrderRole::Exit, stop_price: None, extended: false }));
        }
        out
    }

    /// Ledger view of one of our orders: (status, broker id).
    pub fn order_state(&self, client_order_id: &str) -> Option<(String, Option<String>)> { self.st.ledger.get(client_order_id).map(|e| (e.status.clone(), e.broker_id.clone())) }
    pub fn is_final_status(s: &str) -> bool { is_final(s) || s == "NOT_AT_BROKER" }
    /// Realised P&L for the current UTC day.
    pub fn realised_today(&self) -> f64 { if self.st.realised.0 == crate::util::day(now_ms()) { self.st.realised.1 } else { 0.0 } }
    /// Working orders this agent placed.
    pub fn working_orders(&self) -> usize { self.st.ledger.values().filter(|e| e.broker_id.is_some() && !is_final(&e.status) && e.status != "NOT_AT_BROKER").count() }

    pub fn book(&self) -> &BTreeMap<String, Book> { &self.st.book }
    pub fn loss_today(&self) -> f64 { self.st.limits.loss_today }
}

/// New client order ids: agent name + time + counter, unique per agent.
/// moomoo order status id → name ("FILLED_ALL", "CANCELLED_ALL" …).
pub fn order_status_name(s: i32) -> &'static str { native::status_name(s) }

pub fn new_client_order_id(prefix: &str) -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    static N: AtomicU64 = AtomicU64::new(0);
    format!("rt-{prefix}-{}-{}", now_ms(), N.fetch_add(1, Ordering::Relaxed))
}


/// moomoo OpenD through the native client. Private: only `Gate::open` can create it.
mod native {
    use super::*;
    use crate::opend::{full_code, split_code, Client, Push};
    use crate::pb::{self, id};
    use prost::Message;

    /// Permissions to send order-changing protocols. Only this module can construct them.
    const PAPER_CAP: OrderCap = OrderCap { live: false };
    const LIVE_CAP: OrderCap = OrderCap { live: true };
    /// Open = waiting submit, submitting, submitted, partly filled.
    const OPEN: [i32; 4] = [1, 2, 5, 10];

    /// `known`: the broker's remark → order id map, re-read at most every few seconds. moomoo allows 10 order-list
    /// requests per 30 s; without it a burst of orders (one lookup each) gets refused. Orders we place are added.
    pub(super) struct NativeBroker { pub c: Client, pub live: bool, pub known: Option<(std::time::Instant, std::collections::HashMap<String, String>)> }
    const KNOWN_TTL: std::time::Duration = std::time::Duration::from_secs(5);
    fn oid(s: &str) -> Result<u64, String> { s.parse().map_err(|_| format!("bad broker order id {s}")) }

    impl NativeBroker {
        fn cap(&self) -> &'static OrderCap { if self.live { &LIVE_CAP } else { &PAPER_CAP } }
        fn env_ok(&self, env: &str) -> Result<(), String> { if env == (if self.live { REAL } else { PAPER }) { Ok(()) } else { Err(format!("refused env {env}")) } }
        fn header(&self) -> Result<pb::trd_common::TrdHeader, String> { self.c.order_header(self.live) }
        fn list(&self, ids: &[u64], st: &[i32]) -> Result<Vec<pb::trd_common::Order>, String> { self.c.orders_of(self.header()?, ids, st) }
        fn to_order(&self, o: &pb::trd_common::Order) -> BrokerOrder {
            BrokerOrder { broker_id: o.order_id.to_string(), client_order_id: o.remark.clone().filter(|r| !r.is_empty()), status: status_name(o.order_status).into(),
                updated: o.update_timestamp.unwrap_or(0.0), symbol: full_code(o.sec_market, &o.code, self.c.market()),
                fill_qty: o.fill_qty.unwrap_or(0.0), fill_avg: o.fill_avg_price.unwrap_or(0.0) }
        }
        fn modify_op(&self, broker_id: &str, op: i32, qty: Option<f64>, price: Option<f64>) -> Result<(), String> {
            let (header, order_id) = (self.header()?, oid(broker_id)?);
            self.c.order_call::<pb::trd_modify_order::Response>(self.cap(), id::TRD_MODIFY_ORDER, move |packet_id| pb::trd_modify_order::Request { c2s: pb::trd_modify_order::C2s {
                packet_id, header, order_id, modify_order_op: op, for_all: Some(false), qty, price, ..Default::default() } }.encode_to_vec()).map(|_| ())
        }
    }

    impl Broker for NativeBroker {
        fn place(&mut self, env: &str, o: &OrderReq) -> Result<String, String> {
            self.env_ok(env)?;
            let header = self.header()?;
            let (m, code) = split_code(&o.symbol)?;
            let sec = crate::opend::market_ids(m).map(|x| x.1);
            let (code, side, qty, price, remark) = (code.to_string(), if o.side == Side::Buy { 1 } else { 2 }, o.qty, o.price, o.client_order_id.clone());
            // Extended hours (US limit orders): fillOutsideRTH + Session_ALL (3) = pre/after-hours and the overnight session.
            let (fill_outside_rth, session) = if o.extended && o.stop_price.is_none() && m == "US" { (Some(true), Some(3)) } else { (None, None) };
            // Stop orders: OrderType_Stop (10) with the trigger as auxPrice — held at the broker, so they work even if this agent is down.
            let (order_type, price, aux_price) = match o.stop_price { Some(sp) => (10, None, Some(sp)), None => (1, Some(price), None) };
            let s = self.c.order_call::<pb::trd_place_order::Response>(self.cap(), id::TRD_PLACE_ORDER, move |packet_id| pb::trd_place_order::Request { c2s: pb::trd_place_order::C2s {
                packet_id, header, trd_side: side, order_type, code, qty, price, aux_price, sec_market: sec, remark: Some(remark), fill_outside_rth, session, ..Default::default() } }.encode_to_vec())?;
            let id: String = s.order_id.map(|x| x.to_string()).ok_or_else(|| "no order id returned".to_string())?;
            // Our own new order is known without re-reading the order list.
            if let Some((_, m)) = self.known.as_mut() { m.insert(o.client_order_id.clone(), id.clone()); }
            Ok(id)
        }
        fn modify(&mut self, env: &str, id: &str, qty: f64, price: f64) -> Result<(), String> { self.env_ok(env)?; self.modify_op(id, 1, Some(qty), Some(price)) }
        fn cancel(&mut self, env: &str, id: &str) -> Result<(), String> { self.env_ok(env)?; self.modify_op(id, 2, Some(0.0), Some(0.0)) }
        fn status(&mut self, env: &str, id: &str) -> Result<String, String> {
            self.env_ok(env)?;
            Ok(self.list(&[oid(id)?], &[])?.first().map(|o| status_name(o.order_status).to_string()).unwrap_or_else(|| "NOT_FOUND".into()))
        }
        fn find_by_client_id(&mut self, env: &str, cid: &str) -> Result<Option<String>, String> {
            self.env_ok(env)?;
            if !matches!(&self.known, Some((at, _)) if at.elapsed() < KNOWN_TTL) {
                let map = self.list(&[], &[])?.iter().filter_map(|o| o.remark.clone().filter(|r| !r.is_empty()).map(|r| (r, o.order_id.to_string()))).collect();
                self.known = Some((std::time::Instant::now(), map));
            }
            Ok(self.known.as_ref().and_then(|(_, m)| m.get(cid).cloned()))
        }
        fn open_orders(&mut self, env: &str) -> Result<Vec<String>, String> { self.env_ok(env)?; Ok(self.list(&[], &OPEN)?.iter().map(|o| o.order_id.to_string()).collect()) }
        fn orders(&mut self, env: &str) -> Result<Vec<BrokerOrder>, String> { self.env_ok(env)?; Ok(self.list(&[], &[])?.iter().map(|o| self.to_order(o)).collect()) }
        fn positions(&mut self, env: &str) -> Result<Vec<BrokerPosition>, String> {
            self.env_ok(env)?;
            Ok(self.c.positions_of(self.header()?)?.iter().map(|p| BrokerPosition { symbol: full_code(p.sec_market, &p.code, self.c.market()), qty: p.qty,
                cost: p.average_cost_price.or(p.cost_price).unwrap_or(0.0) }).collect())
        }
        fn last_price(&mut self, symbol: &str) -> Result<f64, String> { self.c.last_price(symbol) }
        fn unlock(&mut self, pwd_md5: &str) -> Result<(), String> { if self.live { self.c.unlock_trade(self.cap(), pwd_md5) } else { Ok(()) } }
        fn events(&mut self) -> Vec<BrokerEvent> {
            self.c.take_pushes(self.live).into_iter().map(|p| match p {
                Push::Reconnected => BrokerEvent::Reconnected,
                Push::Order(o) => BrokerEvent::Order(self.to_order(&o)),
                Push::Fill(f) => BrokerEvent::Fill { fill_id: if f.fill_id_ex.is_empty() { f.fill_id.to_string() } else { f.fill_id_ex.clone() },
                    symbol: full_code(f.sec_market, &f.code, self.c.market()), side: if f.trd_side == 1 { Side::Buy } else { Side::Sell }, qty: f.qty, price: f.price,
                    at: f.create_timestamp.unwrap_or(0.0) },
            }).collect()
        }
    }

    /// OpenD OrderStatus → name (as the moomoo SDK spells them).
    pub fn status_name(s: i32) -> &'static str {
        match s {
            0 => "UNSUBMITTED", 1 => "WAITING_SUBMIT", 2 => "SUBMITTING", 3 => "SUBMIT_FAILED", 4 => "TIMEOUT", 5 => "SUBMITTED", 10 => "FILLED_PART", 11 => "FILLED_ALL",
            12 => "CANCELLING_PART", 13 => "CANCELLING_ALL", 14 => "CANCELLED_PART", 15 => "CANCELLED_ALL", 21 => "FAILED", 22 => "DISABLED", 23 => "DELETED", 24 => "FILL_CANCELLED", _ => "UNKNOWN",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{test_config, Limits, LIVE_CONFIRM_PHRASE};
    use crate::util::test_dir;
    use std::{cell::RefCell, rc::Rc};

    #[derive(Default)]
    struct Calls { place: u32, modify: u32, cancel: u32, envs: Vec<String>, remote: BTreeMap<String, String>, fail_place: bool, events: Vec<BrokerEvent>, positions: Vec<BrokerPosition> }
    struct Mock(Rc<RefCell<Calls>>);
    impl Broker for Mock {
        fn place(&mut self, env: &str, o: &OrderReq) -> Result<String, String> {
            let mut c = self.0.borrow_mut(); c.place += 1; c.envs.push(env.into());
            if c.fail_place { return Err("boom".into()); }
            let id = format!("B{}", c.place); c.remote.insert(o.client_order_id.clone(), id.clone()); Ok(id)
        }
        fn modify(&mut self, env: &str, _: &str, _: f64, _: f64) -> Result<(), String> { let mut c = self.0.borrow_mut(); c.modify += 1; c.envs.push(env.into()); Ok(()) }
        fn cancel(&mut self, env: &str, _: &str) -> Result<(), String> { let mut c = self.0.borrow_mut(); c.cancel += 1; c.envs.push(env.into()); Ok(()) }
        fn status(&mut self, _: &str, _: &str) -> Result<String, String> { Ok("SUBMITTED".into()) }
        fn find_by_client_id(&mut self, _: &str, cid: &str) -> Result<Option<String>, String> { Ok(self.0.borrow().remote.get(cid).cloned()) }
        fn open_orders(&mut self, _: &str) -> Result<Vec<String>, String> { Ok(self.0.borrow().remote.values().cloned().collect()) }
        fn orders(&mut self, _: &str) -> Result<Vec<BrokerOrder>, String> {
            Ok(self.0.borrow().remote.iter().map(|(c, b)| BrokerOrder { broker_id: b.clone(), client_order_id: Some(c.clone()), status: "SUBMITTED".into(), updated: 1.0, symbol: "US.AAPL".into(), fill_qty: 0.0, fill_avg: 0.0 }).collect())
        }
        fn positions(&mut self, _: &str) -> Result<Vec<BrokerPosition>, String> { Ok(self.0.borrow().positions.clone()) }
        fn events(&mut self) -> Vec<BrokerEvent> { std::mem::take(&mut self.0.borrow_mut().events) }
        fn last_price(&mut self, _: &str) -> Result<f64, String> { Ok(100.0) }
        fn unlock(&mut self, _: &str) -> Result<(), String> { Ok(()) }
    }
    fn gate(name: &str) -> (Gate, Rc<RefCell<Calls>>, PathBuf) {
        let d = test_dir(name);
        let calls = Rc::new(RefCell::new(Calls::default()));
        (Gate::build(&test_config(d.clone()), Box::new(Mock(calls.clone())), false).unwrap(), calls, d)
    }
    fn o(cid: &str, sym: &str, qty: f64, price: f64) -> OrderReq { OrderReq { client_order_id: cid.into(), symbol: sym.into(), side: Side::Buy, qty, price, role: OrderRole::Entry, stop_price: None, extended: false } }

    #[test]
    fn valid_order_reaches_the_broker_in_simulate() {
        let (mut g, c, _) = gate("g1");
        assert_eq!(g.submit(o("c1", "US.AAPL", 1.0, 100.0)).unwrap().broker_id, "B1");
        assert_eq!(c.borrow().place, 1);
        assert_eq!(c.borrow().envs, vec!["SIMULATE"]);
    }

    #[test]
    fn limit_breaches_never_reach_the_broker() {
        let (mut g, c, _) = gate("g2");
        assert!(matches!(g.submit(o("a", "US.TSLA", 1.0, 1.0)), Err(GateError::Limit(_))));
        assert!(matches!(g.submit(o("b", "US.AAPL", 1_000.0, 1.0)), Err(GateError::Limit(_))));
        assert!(matches!(g.submit(o("c", "US.AAPL", 9.0, 500.0)), Err(GateError::Limit(_))));
        assert_eq!(c.borrow().place, 0);
    }

    #[test]
    fn halted_gate_places_nothing_but_still_cancels() {
        let (mut g, c, d) = gate("g3");
        g.submit(o("c1", "US.AAPL", 1.0, 1.0)).unwrap();
        halt::set_halt(&d, "test").unwrap();
        assert!(matches!(g.submit(o("c2", "US.AAPL", 1.0, 1.0)), Err(GateError::Halted(_))));
        assert!(matches!(g.modify("c1", 1.0, 2.0), Err(GateError::Halted(_))));
        assert_eq!(c.borrow().place, 1);
        assert_eq!(c.borrow().modify, 0);
        g.cancel("c1").unwrap();
        assert_eq!(g.cancel_all().unwrap().len(), 1);
        assert_eq!(c.borrow().cancel, 2);
    }

    #[test]
    fn same_client_order_id_is_never_placed_twice() {
        let (mut g, c, _) = gate("g4");
        let a = g.submit(o("dup", "US.AAPL", 1.0, 1.0)).unwrap();
        let b = g.submit(o("dup", "US.AAPL", 1.0, 1.0)).unwrap();
        assert!(!a.duplicate && b.duplicate && a.broker_id == b.broker_id);
        assert_eq!(c.borrow().place, 1);
    }

    #[test]
    fn idempotent_across_restarts_and_lost_ledger() {
        let d = test_dir("g5");
        let calls = Rc::new(RefCell::new(Calls::default()));
        let mut g = Gate::build(&test_config(d.clone()), Box::new(Mock(calls.clone())), false).unwrap();
        g.submit(o("x", "US.AAPL", 1.0, 1.0)).unwrap();
        // Restart with the ledger file deleted: the broker lookup by client id still prevents a re-send.
        std::fs::remove_file(d.join("gate_state.json")).unwrap();
        let mut g2 = Gate::build(&test_config(d), Box::new(Mock(calls.clone())), false).unwrap();
        assert!(g2.submit(o("x", "US.AAPL", 1.0, 1.0)).unwrap().duplicate);
        assert_eq!(calls.borrow().place, 1);
    }

    #[test]
    fn modify_is_checked_against_limits() {
        let (mut g, c, _) = gate("g6");
        g.submit(o("m", "US.AAPL", 1.0, 1.0)).unwrap();
        assert!(matches!(g.modify("m", 500.0, 1.0), Err(GateError::Limit(_))));
        assert_eq!(c.borrow().modify, 0);
        g.modify("m", 2.0, 1.0).unwrap();
        assert_eq!(c.borrow().modify, 1);
    }

    #[test]
    fn rate_limit_is_enforced_by_the_gate() {
        let (mut g, c, _) = gate("g7");
        for i in 0..10 { g.submit(o(&format!("r{i}"), "US.AAPL", 1.0, 1.0)).unwrap(); }
        assert!(matches!(g.submit(o("r10", "US.AAPL", 1.0, 1.0)), Err(GateError::Limit(LimitError::RateLimited { .. }))));
        assert_eq!(c.borrow().place, 10);
    }

    #[test]
    fn daily_loss_limit_blocks_the_gate() {
        let (mut g, c, _) = gate("g8");
        g.record_realised(-150.0).unwrap();
        assert!(matches!(g.submit(o("l", "US.AAPL", 1.0, 1.0)), Err(GateError::Limit(LimitError::DailyLossReached { .. }))));
        assert_eq!(c.borrow().place, 0);
    }

    fn allow_host(d: &std::path::Path) {
        std::fs::write(d.join("LIVE_CONFIRMED"), LIVE_CONFIRM_PHRASE).unwrap();
        std::fs::write(d.join("trade_pwd.md5"), "0123456789abcdef0123456789abcdef").unwrap();
    }
    fn live_gate(name: &str, host: bool) -> (Gate, Rc<RefCell<Calls>>, PathBuf) {
        let d = test_dir(name);
        if host { allow_host(&d); }
        let mut cfg = test_config(d.clone());
        cfg.live_limits.allowed_symbols = vec!["US.AAPL".into()];
        let calls = Rc::new(RefCell::new(Calls::default()));
        (Gate::build(&cfg, Box::new(Mock(calls.clone())), true).unwrap(), calls, d)
    }

    #[test]
    fn real_orders_need_host_permission_switch_and_unlock() {
        let (mut g, c, d) = live_gate("g9", false);
        g.set_switch(true);
        assert!(matches!(g.submit(o("a", "US.AAPL", 1.0, 1.0)), Err(GateError::Env(EnvError::LiveNotAllowedOnHost))), "no allow-live on the host");
        allow_host(&d);
        g.set_switch(false);
        assert!(matches!(g.submit(o("b", "US.AAPL", 1.0, 1.0)), Err(GateError::Env(EnvError::LiveSwitchedOff))), "RaisTrade switch off");
        g.set_switch(true);
        assert!(matches!(g.submit(o("c", "US.AAPL", 1.0, 1.0)), Err(GateError::Env(EnvError::NotUnlocked(_)))), "not unlocked");
        g.unlock().unwrap();
        assert_eq!(g.submit(o("d", "US.AAPL", 1.0, 1.0)).unwrap().broker_id, "B1");
        assert_eq!(c.borrow().envs, vec!["REAL"]);
        g.set_switch(false);
        assert!(g.submit(o("e", "US.AAPL", 1.0, 1.0)).is_err(), "switching off is immediate");
        g.cancel("d").unwrap(); // cancels still work with the switch off
        assert_eq!(c.borrow().place, 1);
    }

    #[test]
    fn real_orders_use_the_strict_live_limits() {
        let (mut g, c, _) = live_gate("g10", true);
        g.set_switch(true); g.unlock().unwrap();
        assert!(matches!(g.submit(o("q", "US.AAPL", 2.0, 1.0)), Err(GateError::Limit(_))), "live max qty is 1");
        assert!(matches!(g.submit(o("v", "US.AAPL", 1.0, 60.0)), Err(GateError::Limit(_))), "live max value is 50");
        assert!(matches!(g.submit(o("s", "US.TSLA", 1.0, 1.0)), Err(GateError::Limit(_))), "only live allowed_symbols");
        assert_eq!(c.borrow().place, 0);
        // The paper gate keeps its own, looser limits and never sends REAL.
        let (mut p, pc, _) = gate("g10p");
        p.submit(o("p", "US.AAPL", 50.0, 1.0)).unwrap();
        assert_eq!(pc.borrow().envs, vec!["SIMULATE"]);
    }

    #[test]
    fn wildcard_symbols_only_work_on_paper() {
        let (mut p, _, _) = gate("g10w");
        p.cfg.limits.allowed_symbols = vec!["*".into()];
        assert!(p.submit(o("w1", "US.F", 1.0, 1.0)).is_ok(), "paper * allows any symbol");
        let (mut g, _, _) = live_gate("g10x", true);
        g.cfg.live_limits.allowed_symbols = vec!["*".into()];
        g.set_switch(true); g.unlock().unwrap();
        assert!(matches!(g.submit(o("w2", "US.F", 1.0, 1.0)), Err(GateError::Limit(_))), "real money never accepts *");
    }

    #[test]
    fn paper_and_live_ledgers_are_separate() {
        let (mut g, _, d) = live_gate("g10b", true);
        g.set_switch(true); g.unlock().unwrap();
        g.submit(o("x", "US.AAPL", 1.0, 1.0)).unwrap();
        assert!(d.join("gate_live.json").exists() && !d.join("gate_state.json").exists());
    }

    #[test]
    fn broker_failure_is_recorded_and_not_retried_silently() {
        let (mut g, c, _) = gate("g11");
        c.borrow_mut().fail_place = true;
        assert!(matches!(g.submit(o("f", "US.AAPL", 1.0, 1.0)), Err(GateError::Broker(_))));
        assert_eq!(g.st.ledger.get("f").map(|e| e.status.starts_with("FAILED")), Some(true));
    }

    #[test]
    fn limits_come_from_local_config_only() {
        // Limits is a plain config struct read from disk; commands carry no limit fields (see commands::Command).
        let l = Limits::default();
        assert!(l.allowed_symbols == vec!["US.AAPL".to_string()] && l.max_order_qty > 0.0);
    }

    fn fill(id: &str, side: Side, qty: f64, price: f64) -> BrokerEvent { BrokerEvent::Fill { fill_id: id.into(), symbol: "US.AAPL".into(), side, qty, price, at: 0.0 } }

    #[test]
    fn fills_feed_the_daily_loss_limit_once_each() {
        let (mut g, c, _) = gate("g12");
        c.borrow_mut().events = vec![fill("f1", Side::Buy, 10.0, 50.0), fill("f2", Side::Sell, 10.0, 40.0), fill("f2", Side::Sell, 10.0, 40.0)];
        let r = g.pump().unwrap();
        assert_eq!((r.fills, r.duplicate_fills, r.realised), (2, 1, -100.0));
        assert_eq!(g.loss_today(), 100.0);
        assert!(matches!(g.submit(o("after", "US.AAPL", 1.0, 1.0)), Err(GateError::Limit(LimitError::DailyLossReached { .. }))));
        assert_eq!(c.borrow().place, 0);
    }

    #[test]
    fn book_tracks_average_cost_and_partial_closes() {
        let (mut g, c, _) = gate("g13");
        c.borrow_mut().events = vec![fill("a", Side::Buy, 10.0, 10.0), fill("b", Side::Buy, 10.0, 20.0), fill("c", Side::Sell, 5.0, 25.0)];
        let r = g.pump().unwrap();
        assert_eq!(r.realised, 50.0); // 5 × (25 − 15)
        assert_eq!(g.book().get("US.AAPL"), Some(&Book { qty: 15.0, avg: 15.0 }));
        c.borrow_mut().events = vec![fill("d", Side::Sell, 20.0, 10.0)]; // close 15 @ −5, open 5 short @ 10
        assert_eq!(g.pump().unwrap().realised, -75.0);
        assert_eq!(g.book().get("US.AAPL"), Some(&Book { qty: -5.0, avg: 10.0 }));
    }

    #[test]
    fn out_of_order_order_pushes_never_roll_status_back() {
        let (mut g, c, _) = gate("g14");
        let b = g.submit(o("oo", "US.AAPL", 1.0, 1.0)).unwrap().broker_id;
        let ev = |st: &str, t: f64| BrokerEvent::Order(BrokerOrder { broker_id: b.clone(), client_order_id: Some("oo".into()), status: st.into(), updated: t, symbol: "US.AAPL".into(), fill_qty: 0.0, fill_avg: 0.0 });
        c.borrow_mut().events = vec![ev("FILLED_ALL", 20.0), ev("SUBMITTED", 10.0), ev("FILLED_ALL", 20.0)];
        let r = g.pump().unwrap();
        assert_eq!(r.order_updates, 1);
        assert_eq!(g.st.ledger["oo"].status, "FILLED_ALL");
    }

    #[test]
    fn reconnect_resyncs_orders_and_positions_from_the_broker() {
        let (mut g, c, _) = gate("g15");
        g.st.book.insert("US.AAPL".into(), Book { qty: 99.0, avg: 1.0 }); // stale memory
        g.st.ledger.insert("lost".into(), LedgerEntry { req: o("lost", "US.AAPL", 1.0, 1.0), broker_id: None, status: "SENDING".into(), at: 0, updated: 0.0 });
        g.st.ledger.insert("there".into(), LedgerEntry { req: o("there", "US.AAPL", 1.0, 1.0), broker_id: None, status: "SENDING".into(), at: 0, updated: 0.0 });
        c.borrow_mut().remote.insert("there".into(), "B77".into());
        c.borrow_mut().positions = vec![BrokerPosition { symbol: "US.AAPL".into(), qty: 3.0, cost: 120.0 }];
        c.borrow_mut().events = vec![BrokerEvent::Reconnected];
        assert!(g.pump().unwrap().resynced);
        assert_eq!(g.book().get("US.AAPL"), Some(&Book { qty: 3.0, avg: 120.0 }));
        assert_eq!(g.st.ledger["lost"].status, "NOT_AT_BROKER");
        assert_eq!(g.st.ledger["there"].broker_id.as_deref(), Some("B77"));
    }

    #[test]
    fn fills_already_in_the_resync_snapshot_only_realise_pnl() {
        let (mut g, c, _) = gate("g16");
        c.borrow_mut().positions = vec![BrokerPosition { symbol: "US.AAPL".into(), qty: 5.0, cost: 10.0 }];
        c.borrow_mut().events = vec![BrokerEvent::Reconnected];
        g.pump().unwrap();
        let before = g.st.resync_at - 1.0;
        c.borrow_mut().events = vec![BrokerEvent::Fill { fill_id: "old".into(), symbol: "US.AAPL".into(), side: Side::Sell, qty: 5.0, price: 8.0, at: before }];
        assert_eq!(g.pump().unwrap().realised, -10.0);
        assert_eq!(g.book().get("US.AAPL"), Some(&Book { qty: 5.0, avg: 10.0 }), "snapshot already reflects that fill");
    }

    /// Native client + mock OpenD over real TCP: the full order path, faults included.
    mod native_e2e {
        use super::*;
        use crate::mock_opend::{Faults, Mock};
        use crate::opend::{Client, Opts};
        use std::time::Duration;

        fn setup(name: &str, f: Faults) -> (Gate, Mock, Client) {
            let m = Mock::start(f);
            let c = Client::start(Opts { addr: m.addr(), market: "US".into(), home_currency: 8, firm: 6, connect_timeout: Duration::from_millis(500), request_timeout: Duration::from_millis(800),
                backoff_base: Duration::from_millis(20), backoff_max: Duration::from_millis(200) });
            let mut cfg = test_config(test_dir(name));
            cfg.limits = Limits { max_order_value: 100_000.0, ..Limits::default() };
            (Gate::open(&cfg, &c).unwrap(), m, c)
        }
        fn settle(g: &mut Gate) -> PumpReport {
            let mut total = PumpReport::default();
            for _ in 0..40 { std::thread::sleep(Duration::from_millis(25)); let r = g.pump().unwrap(); total.fills += r.fills; total.order_updates += r.order_updates; total.duplicate_fills += r.duplicate_fills; total.realised += r.realised; total.resynced |= r.resynced; }
            total
        }

        #[test]
        fn place_modify_cancel_in_simulate_only() {
            let (mut g, m, _c) = setup("n1", Faults::default());
            let a = g.submit(o("n1", "US.AAPL", 1.0, 50.0)).unwrap();
            assert_eq!(g.status("n1").unwrap(), "SUBMITTED");
            g.modify("n1", 2.0, 49.0).unwrap();
            g.cancel("n1").unwrap();
            assert_eq!(g.status("n1").unwrap(), "CANCELLED_ALL");
            assert!(!a.duplicate);
            assert_eq!(m.envs(), vec![0, 0, 0], "every order request carried TrdEnv_Simulate");
        }

        #[test]
        fn fill_pushes_reach_the_book_and_duplicates_count_once() {
            let (mut g, m, _c) = setup("n2", Faults { duplicate: true, ..Faults::default() });
            g.submit(o("buy", "US.AAPL", 2.0, 100.0)).unwrap(); // crosses the mock price → fills
            let r = settle(&mut g);
            assert_eq!(r.fills, 1);
            assert!(r.duplicate_fills >= 1);
            assert_eq!(g.book().get("US.AAPL"), Some(&Book { qty: 2.0, avg: 100.0 }));
            assert_eq!(g.st.ledger["buy"].status, "FILLED_ALL");
            m.set_price(90.0);
            g.submit(o("sell", "US.AAPL", 2.0, 90.0).with_side(Side::Sell)).unwrap();
            assert_eq!(settle(&mut g).realised, -20.0);
            assert_eq!(g.loss_today(), 20.0);
        }

        #[test]
        fn reordered_pushes_end_in_the_final_state() {
            let (mut g, _m, _c) = setup("n3", Faults { reorder_pushes: true, ..Faults::default() });
            g.submit(o("ro", "US.AAPL", 1.0, 100.0)).unwrap();
            settle(&mut g);
            assert_eq!(g.st.ledger["ro"].status, "FILLED_ALL");
        }

        #[test]
        fn lost_ack_then_retry_never_double_places() {
            let (mut g, m, c) = setup("n4", Faults { drop_on_place: true, ..Faults::default() });
            assert!(g.submit(o("once", "US.AAPL", 1.0, 50.0)).is_err(), "connection dropped before the ack");
            let t = std::time::Instant::now();
            while !(c.status().connected && c.status().sessions >= 2) && t.elapsed() < Duration::from_secs(5) { std::thread::sleep(Duration::from_millis(10)); }
            let r = settle(&mut g);
            assert!(r.resynced, "reconnect must trigger a resync");
            assert_eq!(g.st.ledger["once"].broker_id.as_deref(), Some("1000"), "resync found the order by client id");
            assert!(g.submit(o("once", "US.AAPL", 1.0, 50.0)).unwrap().duplicate);
            assert_eq!(m.orders_received(), 1);
        }

        #[test]
        fn kill_switch_cancels_everything_through_the_native_client() {
            let (mut g, m, _c) = setup("n5", Faults::default());
            g.submit(o("k1", "US.AAPL", 1.0, 10.0)).unwrap();
            g.submit(o("k2", "US.AAPL", 1.0, 11.0)).unwrap();
            assert_eq!(m.open_orders(), 2);
            halt::set_halt(&g.cfg.state_dir, "test").unwrap();
            assert_eq!(g.cancel_all().unwrap().len(), 2);
            assert_eq!(m.open_orders(), 0);
            assert!(matches!(g.submit(o("k3", "US.AAPL", 1.0, 10.0)), Err(GateError::Halted(_))));
            assert_eq!(m.orders_received(), 2);
        }

        #[test]
        fn opend_down_means_orders_fail_now_not_later() {
            let (mut g, m, c) = setup("n6", Faults::default());
            m.stop();
            let t = std::time::Instant::now();
            while c.status().connected && t.elapsed() < Duration::from_secs(5) { std::thread::sleep(Duration::from_millis(10)); }
            assert!(matches!(g.submit(o("down", "US.AAPL", 1.0, 10.0)), Err(GateError::Broker(_))));
            assert_eq!(m.orders_received(), 0);
        }

        #[test]
        fn non_simulate_order_requests_are_refused_by_the_client() {
            use crate::pb::{self, id};
            use prost::Message;
            let (_g, m, c) = setup("n7", Faults::default());
            let mut header = c.trade_header().unwrap();
            header.trd_env = 1;
            let e = c.order_call::<pb::trd_place_order::Response>(&native_cap(), id::TRD_PLACE_ORDER, move |packet_id| pb::trd_place_order::Request { c2s: pb::trd_place_order::C2s {
                packet_id, header, trd_side: 1, order_type: 1, code: "AAPL".into(), qty: 1.0, price: Some(1.0), ..Default::default() } }.encode_to_vec()).unwrap_err();
            assert!(e.contains("may only send trdEnv=0"), "{e}");
            assert_eq!(m.orders_received(), 0);
        }
        fn native_cap() -> OrderCap { OrderCap { live: false } }

        #[test]
        fn live_gate_unlocks_then_sends_real_orders_over_the_wire() {
            use crate::pb::{self, id};
            use prost::Message;
            let m = Mock::start(Faults::default());
            let c = Client::start(Opts { addr: m.addr(), market: "US".into(), home_currency: 8, firm: 6, connect_timeout: Duration::from_millis(500), request_timeout: Duration::from_millis(800),
                backoff_base: Duration::from_millis(20), backoff_max: Duration::from_millis(200) });
            let d = test_dir("nl");
            allow_host(&d);
            let mut cfg = test_config(d);
            cfg.live_limits = Limits { max_order_qty: 1.0, max_order_value: 100.0, max_daily_loss: 20.0, allowed_symbols: vec!["US.AAPL".into()], max_orders_per_minute: 3 };
            let mut g = Gate::open_live(&cfg, &c).unwrap();
            g.set_switch(true);
            g.unlock().unwrap();
            assert_eq!(m.unlocks(), 1);
            g.submit(o("r1", "US.AAPL", 1.0, 50.0)).unwrap();
            assert_eq!(m.envs(), vec![1], "real order carried TrdEnv_Real");
            // A paper capability can't be used for a real header, and a live capability can't send paper.
            let mut h = c.read_header(true).unwrap(); h.trd_env = 0;
            let e = c.order_call::<pb::trd_place_order::Response>(&OrderCap { live: true }, id::TRD_PLACE_ORDER, move |packet_id| pb::trd_place_order::Request { c2s: pb::trd_place_order::C2s {
                packet_id, header: h, trd_side: 1, order_type: 1, code: "AAPL".into(), qty: 1.0, price: Some(1.0), ..Default::default() } }.encode_to_vec()).unwrap_err();
            assert!(e.contains("may only send trdEnv=1"), "{e}");
            assert!(c.unlock_trade(&native_cap(), "x").is_err(), "unlock needs a live capability");
            assert!(c.call::<pb::trd_unlock_trade::Response>(id::TRD_UNLOCK_TRADE, vec![]).is_err(), "read path refuses unlock");
            assert_eq!(m.unlocks(), 1);
        }

        /// Opt-in check against the real OpenD on 127.0.0.1:11111 (paper account only):
        /// `cargo test real_opend_stop_order -- --ignored`
        #[test]
        #[ignore]
        fn real_opend_stop_order() {
            let c = Client::start(Opts { addr: "127.0.0.1:11111".into(), market: "US".into(), home_currency: 8, firm: 6, connect_timeout: Duration::from_secs(3), request_timeout: Duration::from_secs(10),
                backoff_base: Duration::from_millis(500), backoff_max: Duration::from_secs(5) });
            let cfg = test_config(test_dir("real"));
            let mut g = Gate::open(&cfg, &c).unwrap();
            let last = c.last_price("US.AAPL").unwrap();
            let sp = ((last * 1.5) * 100.0).round() / 100.0; // buy stop far above the market: never triggers
            let cid = new_client_order_id("realstop");
            let mut lim = cfg.clone(); lim.limits.max_order_value = sp * 2.0;
            g.cfg = lim;
            let a = g.submit(OrderReq { client_order_id: cid.clone(), symbol: "US.AAPL".into(), side: Side::Buy, qty: 1.0, price: sp, role: OrderRole::ProtectiveStop, stop_price: Some(sp), extended: false });
            eprintln!("stop order: {a:?}");
            // moomoo paper accounts refuse stop orders; the engine then falls back to an agent-side stop.
            if let Err(GateError::Broker(e)) = &a { assert!(e.contains("not support"), "{e}"); return; }
            let a = a.unwrap();
            std::thread::sleep(Duration::from_millis(800));
            let o = c.orders(&[a.broker_id.parse().unwrap()], &[]).unwrap();
            eprintln!("broker: type {} status {} aux {:?}", o[0].order_type, o[0].order_status, o[0].aux_price);
            assert_eq!(o[0].order_type, 10);
            g.cancel(&cid).unwrap();
            std::thread::sleep(Duration::from_millis(1500));
            eprintln!("after cancel: {}", g.status(&cid).unwrap());
            assert!(g.status(&cid).unwrap().contains("CANCEL"));
        }

        // ---- Phase 3: degraded mode ----
        use crate::config::DegradedPolicy;
        use crate::degraded::{Monitor, OpendState};
        use crate::events::EventLog;

        fn kinds(ev: &EventLog) -> Vec<String> { ev.pending(1000).into_iter().map(|e| e.kind).collect() }
        fn role(cid: &str, side: Side, price: f64, r: OrderRole) -> OrderReq { OrderReq { client_order_id: cid.into(), symbol: "US.AAPL".into(), side, qty: 1.0, price, role: r, stop_price: None, extended: false } }

        #[test]
        fn saas_timeout_degrades_cancels_entries_keeps_stops_then_recovers() {
            let (mut g, m, _c) = setup("d1", Faults::default());
            let mut ev = EventLog::open(&g.cfg.state_dir);
            g.submit(role("entry", Side::Buy, 50.0, OrderRole::Entry)).unwrap();
            g.submit(role("stop", Side::Sell, 150.0, OrderRole::ProtectiveStop)).unwrap();
            assert_eq!(m.open_orders(), 2);
            let p = DegradedPolicy::default();
            let mut mon = Monitor::new(0);
            mon.tick(30_000, false, OpendState::Ok, &p, Some(&mut g), &mut ev);
            assert!(mon.degraded().is_none(), "not yet: 30s < 60s");
            mon.tick(61_000, false, OpendState::Ok, &p, Some(&mut g), &mut ev);
            assert!(mon.degraded().is_some());
            assert_eq!(m.open_orders(), 1, "entry cancelled, protective stop kept");
            assert_eq!(g.status("stop").unwrap(), "SUBMITTED");
            assert!(matches!(g.submit(role("new", Side::Buy, 50.0, OrderRole::Entry)), Err(GateError::Degraded(_))));
            assert!(g.submit(role("exit", Side::Sell, 150.0, OrderRole::Exit)).is_ok(), "exits still allowed");
            mon.tick(70_000, true, OpendState::Ok, &p, Some(&mut g), &mut ev);
            assert!(mon.degraded().is_none());
            assert!(g.submit(role("new2", Side::Buy, 50.0, OrderRole::Entry)).is_ok());
            assert_eq!(kinds(&ev), vec!["opend_state", "degraded_enter", "degraded_cancel_entries", "degraded_exit"]);
        }

        #[test]
        fn policy_can_cancel_stops_and_flatten_after_timeout() {
            let (mut g, m, _c) = setup("d2", Faults::default());
            let mut ev = EventLog::open(&g.cfg.state_dir);
            g.submit(role("buy", Side::Buy, 100.0, OrderRole::Entry)).unwrap(); // fills at 100
            g.submit(role("stop", Side::Sell, 150.0, OrderRole::ProtectiveStop)).unwrap();
            settle(&mut g);
            assert_eq!(g.book().get("US.AAPL").map(|b| b.qty), Some(1.0));
            let p = DegradedPolicy { keep_protective_stops: false, flatten_after_secs: Some(120), ..DegradedPolicy::default() };
            let mut mon = Monitor::new(0);
            mon.tick(60_000, false, OpendState::Ok, &p, Some(&mut g), &mut ev);
            assert_eq!(m.open_orders(), 0, "stop cancelled too when keep_protective_stops=false");
            mon.tick(100_000, false, OpendState::Ok, &p, Some(&mut g), &mut ev);
            assert_eq!(g.book().get("US.AAPL").map(|b| b.qty), Some(1.0), "no flatten before flatten_after_secs");
            mon.tick(181_000, false, OpendState::Ok, &p, Some(&mut g), &mut ev);
            settle(&mut g);
            assert!(g.book().get("US.AAPL").is_none(), "flattened");
            mon.tick(190_000, false, OpendState::Ok, &p, Some(&mut g), &mut ev);
            assert_eq!(kinds(&ev).iter().filter(|k| *k == "degraded_flatten").count(), 1, "flatten once per episode");
        }

        #[test]
        fn opend_down_degrades_and_actions_wait_for_opend() {
            let (mut g, m, c) = setup("d3", Faults::default());
            let mut ev = EventLog::open(&g.cfg.state_dir);
            g.submit(role("e", Side::Buy, 50.0, OrderRole::Entry)).unwrap();
            let p = DegradedPolicy::default();
            let mut mon = Monitor::new(0);
            mon.tick(1_000, true, OpendState::Down, &p, Some(&mut g), &mut ev);
            mon.tick(32_000, true, OpendState::Down, &p, Some(&mut g), &mut ev);
            assert!(mon.degraded().is_some(), "OpenD down > 30s");
            assert_eq!(m.open_orders(), 1, "can't cancel while OpenD is down");
            mon.tick(33_000, false, OpendState::ReloginRequired, &p, Some(&mut g), &mut ev);
            assert_eq!(m.open_orders(), 0, "cancelled once OpenD answers again");
            assert!(c.status().connected);
            let states: Vec<String> = ev.pending(100).into_iter().filter(|e| e.kind == "opend_state").map(|e| e.data["state"].as_str().unwrap_or("").to_string()).collect();
            assert_eq!(states, vec!["down", "relogin_required"]);
        }

        #[test]
        fn kill_switch_still_beats_degraded_flatten() {
            let (mut g, _m, _c) = setup("d4", Faults::default());
            g.submit(role("b", Side::Buy, 100.0, OrderRole::Entry)).unwrap();
            settle(&mut g);
            halt::set_halt(&g.cfg.state_dir, "t").unwrap();
            assert!(g.flatten("x").iter().all(|r| matches!(r, Err(GateError::Halted(_)))));
        }
    }

    impl OrderReq { fn with_side(mut self, s: Side) -> Self { self.side = s; self } }

    /// Structural proof: only gate.rs builds order requests and order capabilities; only opend.rs sends them,
    /// re-checking the header's environment against the capability. The read path refuses orders and unlocks.
    #[test]
    fn no_bypass() {
        let others = [("main.rs", include_str!("main.rs")), ("checks.rs", include_str!("checks.rs")), ("commands.rs", include_str!("commands.rs")),
            ("limits.rs", include_str!("limits.rs")), ("halt.rs", include_str!("halt.rs")), ("config.rs", include_str!("config.rs")), ("util.rs", include_str!("util.rs")),
            ("frame.rs", include_str!("frame.rs")), ("pb.rs", include_str!("pb.rs")), ("strategy.rs", include_str!("strategy.rs")), ("degraded.rs", include_str!("degraded.rs"))];
        for (name, src) in others {
            for needle in ["impl Broker", "NativeBroker", "order_call", "OrderCap", "unlock_trade", "trd_place_order", "trd_modify_order", "TRD_PLACE_ORDER", "TRD_MODIFY_ORDER", "order_header"] {
                if name == "pb.rs" && ["trd_place_order", "trd_modify_order", "TRD_PLACE_ORDER", "TRD_MODIFY_ORDER", "unlock_trade"].contains(&needle) { continue; } // definitions only
                if name == "strategy.rs" && needle.starts_with("trd_") { continue; }
                assert!(!src.contains(needle), "{name} contains `{needle}` — only gate.rs may reach the broker");
            }
        }
        let opend = include_str!("opend.rs");
        assert!(opend.contains("pub fn order_call<R: Rsp>(&self, cap: &crate::gate::OrderCap"), "order_call must require the gate capability");
        assert!(opend.contains("pub fn unlock_trade(&self, cap: &crate::gate::OrderCap"), "unlock must require the gate capability");
        assert!(opend.contains("if !cap.is_live() { return Err("), "unlock needs a live capability");
        assert!(opend.contains("env_matches(proto, &b, want)"), "order requests are checked against the capability's environment");
        assert!(opend.contains("if id::GATED_PROTOS.contains(&proto) { return Err("), "call() must refuse order and unlock protocols");
        assert!(!opend.contains("OrderCap {"), "only gate.rs may construct a capability");
        let gate_src = include_str!("gate.rs");
        assert_eq!(gate_src.matches(concat!("OrderCap { live: ", "true }")).count(), 2, "the live capability is constructed in exactly one place (+ a test)");
    }
}
