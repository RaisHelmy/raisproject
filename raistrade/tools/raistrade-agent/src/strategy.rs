//! Config-driven strategy engine, built into the agent. RaisTrade only sends a signed *bundle* of
//! parameters and rules — never code, never orders. Every order the engine wants goes through the
//! gate (halt → simulate → idempotency → local limits), so a bundle can't exceed the host's limits.
//!
//! Bundles: verified with the pinned ed25519 key (and re-verified when loaded from disk), must name
//! this agent, and must have a version higher than any seen (no replay / downgrade). A new bundle is
//! staged and applied only when every rule is flat with no working orders, or between sessions.
//! A bundle that ran cleanly for `GOOD_AFTER_MS` becomes the *last good* one. Errors or limit
//! breaches roll back to it automatically (the bad version is never accepted again).
//!
//! Positions: long-only. After an entry fills, a protective stop is placed **at the broker**
//! (OrderType_Stop), so it keeps working even if the agent or RaisTrade is down. Take-profit is managed
//! by the engine (moomoo won't hold two sell orders for the same shares).

use crate::events::EventLog;
use crate::gate::{new_client_order_id, Gate, GateError};
use crate::limits::{LimitError, OrderReq, OrderRole, Side};
use crate::sign;
use crate::util::write_private;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

/// A bundle that ran this long with no errors becomes the rollback target.
pub const GOOD_AFTER_MS: u64 = 30 * 60_000;
/// Broker/order errors from one bundle before it's rolled back.
const MAX_ERRORS: u32 = 3;
const MAX_BARS: usize = 300;

fn yes() -> bool { true }

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Signal {
    /// Buy when the fast SMA crosses above the slow one; sell on the cross below.
    SmaCross { fast: usize, slow: usize },
    /// Buy when RSI < buy_below; sell when RSI > sell_above.
    Rsi { period: usize, buy_below: f64, sell_above: f64 },
    /// Buy when the close breaks the highest close of the previous `lookback` bars; sell below the lowest.
    Breakout { lookback: usize },
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Rule {
    pub id: String,
    pub symbol: String,
    #[serde(default = "yes")] pub enabled: bool,
    pub signal: Signal,
    pub qty: f64,
    pub bar_secs: u64,
    #[serde(default)] pub stop_loss_pct: Option<f64>,
    #[serde(default)] pub take_profit_pct: Option<f64>,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Bundle { pub version: u64, pub agent: String, pub created_at: u64, pub rules: Vec<Rule> }

/// As sent by RaisTrade: `payload` is base64 of the exact bundle JSON bytes that were signed.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct SignedBundle { pub payload: String, pub sig: String }

pub fn validate(b: &Bundle) -> Result<(), String> {
    if b.rules.len() > 20 { return Err("at most 20 rules".into()); }
    let mut ids = std::collections::HashSet::new();
    let mut syms = std::collections::HashSet::new();
    for r in &b.rules {
        let bad = |m: &str| Err(format!("rule {}: {m}", r.id));
        if r.id.is_empty() || r.id.len() > 24 || !r.id.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-') { return bad("id must be 1–24 of [A-Za-z0-9_-]"); }
        if !ids.insert(r.id.clone()) { return bad("duplicate id"); }
        // One rule per symbol: two rules can't fight over the same position or its stop.
        if !syms.insert(r.symbol.clone()) { return bad("another rule already trades this symbol"); }
        if crate::opend::split_code(&r.symbol).is_err() { return bad("symbol must look like US.AAPL"); }
        if !(r.qty > 0.0 && r.qty.is_finite()) { return bad("qty must be > 0"); }
        if !(10..=86_400).contains(&r.bar_secs) { return bad("bar_secs must be 10–86400"); }
        for p in [r.stop_loss_pct, r.take_profit_pct].into_iter().flatten() { if !(p > 0.0 && p <= 50.0) { return bad("stop/take-profit % must be in (0, 50]"); } }
        match &r.signal {
            Signal::SmaCross { fast, slow } => if !(*fast >= 2 && fast < slow && *slow <= 200) { return bad("need 2 ≤ fast < slow ≤ 200"); },
            Signal::Rsi { period, buy_below, sell_above } => if !((2..=100).contains(period) && 0.0 < *buy_below && buy_below < sell_above && *sell_above < 100.0) { return bad("bad RSI parameters"); },
            Signal::Breakout { lookback } => if !(2..=200).contains(lookback) { return bad("lookback must be 2–200"); },
        }
    }
    Ok(())
}

/// Verifies signature (pinned key), target agent and parameters; returns the bundle.
pub fn open_signed(sb: &SignedBundle, key: &str, agent: &str) -> Result<Bundle, String> {
    let bytes = sign::b64(&sb.payload)?;
    sign::verify(key, &bytes, &sb.sig)?;
    let b: Bundle = serde_json::from_slice(&bytes).map_err(|e| format!("bad bundle: {e}"))?;
    if b.agent != agent { return Err(format!("bundle is for agent \"{}\", not \"{agent}\"", b.agent)); }
    validate(&b)?;
    Ok(b)
}

// ---------------------------------------------------------------- signals

fn sma(c: &[f64], n: usize) -> Option<f64> { (c.len() >= n).then(|| c[c.len() - n..].iter().sum::<f64>() / n as f64) }

fn rsi(c: &[f64], n: usize) -> Option<f64> {
    if c.len() < n + 1 { return None; }
    let (mut up, mut dn) = (0.0, 0.0);
    for w in c[c.len() - n - 1..].windows(2) { let d = w[1] - w[0]; if d > 0.0 { up += d } else { dn -= d } }
    Some(if dn == 0.0 { 100.0 } else { 100.0 - 100.0 / (1.0 + up / dn) })
}

/// +1 buy, −1 sell, 0 nothing — evaluated on completed bar closes.
pub fn signal(s: &Signal, c: &[f64]) -> i8 {
    match s {
        Signal::SmaCross { fast, slow } => {
            if c.len() < slow + 1 { return 0; }
            let prev = &c[..c.len() - 1];
            match (sma(prev, *fast), sma(prev, *slow), sma(c, *fast), sma(c, *slow)) {
                (Some(pf), Some(ps), Some(f), Some(s)) if pf <= ps && f > s => 1,
                (Some(pf), Some(ps), Some(f), Some(s)) if pf >= ps && f < s => -1,
                _ => 0,
            }
        }
        Signal::Rsi { period, buy_below, sell_above } => match rsi(c, *period) { Some(r) if r < *buy_below => 1, Some(r) if r > *sell_above => -1, _ => 0 },
        Signal::Breakout { lookback } => {
            if c.len() < lookback + 1 { return 0; }
            let (last, prev) = (c[c.len() - 1], &c[c.len() - 1 - lookback..c.len() - 1]);
            if last > prev.iter().cloned().fold(f64::MIN, f64::max) { 1 } else if last < prev.iter().cloned().fold(f64::MAX, f64::min) { -1 } else { 0 }
        }
    }
}

// ---------------------------------------------------------------- bundle store

#[derive(Serialize, Deserialize, Default, Clone, Debug)]
struct Meta { max_version: u64, rejected: Vec<u64>, active_since: u64, errors: u32 }

pub struct Store { dir: PathBuf, key: String, agent: String, active: Option<Bundle>, last_good: Option<Bundle>, pending: Option<Bundle>, meta: Meta }

impl Store {
    pub fn open(state_dir: &Path, key: &str, agent: &str) -> Store {
        let dir = state_dir.join("bundles");
        let meta = std::fs::read(dir.join("meta.json")).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        let mut s = Store { dir, key: key.into(), agent: agent.into(), active: None, last_good: None, pending: None, meta };
        // Files are re-verified on load: a bundle edited on disk is ignored.
        s.active = s.load("active"); s.last_good = s.load("last_good"); s.pending = s.load("pending");
        s
    }
    fn load(&self, name: &str) -> Option<Bundle> {
        let sb: SignedBundle = serde_json::from_slice(&std::fs::read(self.dir.join(format!("{name}.json"))).ok()?).ok()?;
        open_signed(&sb, &self.key, &self.agent).ok()
    }
    fn signed(&self, name: &str) -> Option<Vec<u8>> { std::fs::read(self.dir.join(format!("{name}.json"))).ok() }
    fn put(&self, name: &str, data: Option<Vec<u8>>) -> Result<(), String> {
        let p = self.dir.join(format!("{name}.json"));
        match data { Some(d) => write_private(&p, &d).map_err(|e| e.to_string()), None => { let _ = std::fs::remove_file(p); Ok(()) } }
    }
    fn save_meta(&self) -> Result<(), String> { write_private(&self.dir.join("meta.json"), &serde_json::to_vec(&self.meta).map_err(|e| e.to_string())?).map_err(|e| e.to_string()) }

    /// Accepts a signed bundle from RaisTrade as *pending*. Ok(None) = already seen / older.
    pub fn offer(&mut self, sb: &SignedBundle) -> Result<Option<u64>, String> {
        let b = open_signed(sb, &self.key, &self.agent)?;
        if b.version <= self.meta.max_version || self.meta.rejected.contains(&b.version) { return Ok(None); }
        self.put("pending", Some(serde_json::to_vec(sb).map_err(|e| e.to_string())?))?;
        self.meta.max_version = b.version;
        self.save_meta()?;
        let v = b.version;
        self.pending = Some(b);
        Ok(Some(v))
    }
    fn promote_pending(&mut self, now: u64) -> Result<(), String> {
        self.put("active", self.signed("pending"))?;
        self.put("pending", None)?;
        self.active = self.pending.take();
        self.meta.active_since = now; self.meta.errors = 0;
        self.save_meta()
    }
    fn mark_good(&mut self) -> Result<(), String> { self.put("last_good", self.signed("active"))?; self.last_good = self.active.clone(); Ok(()) }
    /// Rejects the active bundle for good and falls back to the last good one (or none).
    fn roll_back(&mut self, now: u64) -> Result<Option<u64>, String> {
        if let Some(a) = &self.active { if !self.meta.rejected.contains(&a.version) { self.meta.rejected.push(a.version); } }
        let back = self.last_good.clone().filter(|g| Some(g.version) != self.active.as_ref().map(|a| a.version));
        match back {
            Some(g) => { self.put("active", self.signed("last_good"))?; self.active = Some(g); }
            None => { self.put("active", None)?; self.active = None; }
        }
        self.meta.active_since = now; self.meta.errors = 0;
        self.save_meta()?;
        Ok(self.active.as_ref().map(|a| a.version))
    }
    pub fn versions(&self) -> serde_json::Value {
        json!({ "active": self.active.as_ref().map(|b| b.version), "last_good": self.last_good.as_ref().map(|b| b.version), "pending": self.pending.as_ref().map(|b| b.version), "rejected": self.meta.rejected })
    }
}

// ---------------------------------------------------------------- engine

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
#[serde(tag = "phase", rename_all = "snake_case")]
pub enum Phase { #[default] Flat, Entering { cid: String, since: u64 }, Long { stop: Option<String> }, Exiting { cid: String } }

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
struct RuleState {
    phase: Phase, closes: Vec<f64>, bar: u64, last: f64, #[serde(default)] symbol: String,
    /// Agent-side stop price, used when the broker refuses stop orders (e.g. moomoo paper accounts).
    #[serde(default)] local_stop: Option<f64>,
}

#[derive(Serialize, Default, Clone, Debug)]
pub struct EngineStats { pub ticks: u64, pub orders: u64, pub errors: u64, pub rollbacks: u64, pub signals: u64, pub last_error: Option<String> }

pub struct Engine {
    pub store: Store, st: BTreeMap<String, RuleState>, path: PathBuf, pub stats: EngineStats,
    /// Symbols whose broker refused a stop order this run → protected by agent-side stops instead.
    no_broker_stops: std::collections::HashSet<String>,
}

enum Outcome { Ok(String), Skip, Breach(String), Error(String) }

impl Engine {
    pub fn open(state_dir: &Path, key: &str, agent: &str) -> Engine {
        let path = state_dir.join("engine.json");
        let st = std::fs::read(&path).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        Engine { store: Store::open(state_dir, key, agent), st, path, stats: EngineStats::default(), no_broker_stops: Default::default() }
    }
    fn save(&self) { if let Ok(d) = serde_json::to_vec(&self.st) { let _ = write_private(&self.path, &d); } }
    pub fn report(&self) -> serde_json::Value {
        json!({ "bundle": self.store.versions(), "rules": self.st.iter().map(|(k, v)| (k.clone(), json!(v.phase))).collect::<BTreeMap<_, _>>(), "stats": self.stats })
    }
    fn all_flat(&self) -> bool { self.st.values().all(|s| s.phase == Phase::Flat) }
    /// No rule is in a position or has an order working.
    pub fn is_idle(&self) -> bool { self.all_flat() }
    /// Forget per-rule order state (used when switching between paper and real accounts).
    /// Positions keep their broker-side stops; rules re-adopt positions found in the new account.
    pub fn reset_phases(&mut self) { for s in self.st.values_mut() { s.phase = Phase::Flat; s.local_stop = None; } self.save(); }

    fn submit(&mut self, gate: &mut Gate, req: OrderReq) -> Outcome {
        match gate.submit(req) {
            Ok(a) => { self.stats.orders += 1; Outcome::Ok(a.client_order_id) }
            Err(GateError::Halted(_)) | Err(GateError::Degraded(_)) | Err(GateError::Env(_)) => Outcome::Skip,
            Err(GateError::Limit(LimitError::RateLimited { .. })) => Outcome::Skip,
            Err(GateError::Limit(e)) => Outcome::Breach(e.to_string()),
            // Connectivity is not the bundle's fault (degraded mode handles it) — no rollback for that.
            Err(GateError::Broker(e)) if ["not connected", "connection lost", "timed out", "did not answer", "client stopped"].iter().any(|k| e.contains(k)) => Outcome::Skip,
            Err(e) => Outcome::Error(e.to_string()),
        }
    }

    /// One engine cycle. `price` gives the last price per symbol; `market_open` is from OpenD's global state.
    pub fn tick(&mut self, now: u64, gate: &mut Gate, price: &mut dyn FnMut(&str) -> Result<f64, String>, market_open: Option<bool>, ev: &mut EventLog) {
        self.stats.ticks += 1;
        // 1. Stage → active, only when flat with no working orders, or between sessions.
        if self.store.pending.is_some() {
            let flat = self.all_flat() && gate.working_orders() == 0;
            let between = market_open == Some(false);
            if flat || between {
                let from = self.store.active.as_ref().map(|b| b.version);
                match self.store.promote_pending(now) {
                    Ok(()) => {
                        let new: Vec<(String, String)> = self.store.active.as_ref().map(|b| b.rules.iter().map(|r| (r.id.clone(), r.symbol.clone())).collect()).unwrap_or_default();
                        // A position from a rule that's gone is handed (with its stop) to the new rule trading that symbol.
                        let old: Vec<String> = self.st.keys().filter(|k| !new.iter().any(|(id, _)| id == *k)).cloned().collect();
                        let mut orphans = vec![];
                        for k in old {
                            let Some(st) = self.st.remove(&k) else { continue };
                            if st.phase == Phase::Flat { continue; }
                            match new.iter().find(|(id, sym)| *sym == st.symbol && !self.st.get(id).is_some_and(|x| x.phase != Phase::Flat)) {
                                Some((id, _)) => { self.st.insert(id.clone(), RuleState { closes: vec![], bar: 0, ..st }); }
                                None => { orphans.push(k.clone()); self.st.insert(k, st); }
                            }
                        }
                        let _ = ev.append("bundle_applied", json!({ "from": from, "to": self.store.active.as_ref().map(|b| b.version), "reason": if flat { "flat" } else { "between sessions" }, "orphaned_positions_keep_broker_stops": orphans }));
                    }
                    Err(e) => { let _ = ev.append("bundle_apply_failed", json!({ "error": e })); }
                }
            }
        }
        let Some(bundle) = self.store.active.clone() else { self.save(); return };
        // 2. A clean run promotes the bundle to "last good".
        if self.store.meta.errors == 0 && now.saturating_sub(self.store.meta.active_since) >= GOOD_AFTER_MS && self.store.last_good.as_ref().map(|b| b.version) != Some(bundle.version)
            && self.store.mark_good().is_ok() { let _ = ev.append("bundle_good", json!({ "version": bundle.version })); }
        // 3. Rules — on positions freshly read from the broker (paper accounts don't push fills).
        if let Err(e) = gate.refresh_book(20_000) { let _ = ev.append("engine_book_refresh_error", json!({ "error": e.to_string() })); }
        let mut prices: HashMap<String, Option<f64>> = HashMap::new();
        let mut breach: Option<String> = None;
        for r in bundle.rules.iter().filter(|r| r.enabled) {
            let px = *prices.entry(r.symbol.clone()).or_insert_with(|| price(&r.symbol).ok().filter(|p| *p > 0.0));
            let Some(px) = px else { continue };
            let mut s = self.st.remove(&r.id).unwrap_or_default();
            s.symbol = r.symbol.clone();
            let bar = now / 1000 / r.bar_secs;
            let new_bar = s.bar != 0 && bar != s.bar && s.last > 0.0;
            if new_bar { s.closes.push(s.last); if s.closes.len() > MAX_BARS { s.closes.remove(0); } }
            if s.bar != bar { s.bar = bar; }
            s.last = px;
            let sig = if new_bar && market_open != Some(false) { signal(&r.signal, &s.closes) } else { 0 };
            if sig != 0 { self.stats.signals += 1; }
            let out = self.step(r, &mut s, sig, px, now, gate, ev);
            if let Some(b) = out { breach.get_or_insert(b); }
            self.st.insert(r.id.clone(), s);
        }
        // 4. Roll back on a limit breach or repeated errors.
        let errs = self.store.meta.errors;
        if let Some(reason) = breach.or_else(|| (errs >= MAX_ERRORS).then(|| format!("{errs} order errors"))) { self.roll_back(now, gate, &reason, ev); }
        self.save();
    }

    /// Advances one rule. Returns Some(reason) on a limit breach.
    #[allow(clippy::too_many_arguments)]
    fn step(&mut self, r: &Rule, s: &mut RuleState, sig: i8, px: f64, now: u64, gate: &mut Gate, ev: &mut EventLog) -> Option<String> {
        let pos = gate.book().get(&r.symbol).map(|b| (b.qty, b.avg)).unwrap_or((0.0, 0.0));
        let status = |gate: &mut Gate, cid: &str| gate.status(cid).ok().or_else(|| gate.order_state(cid).map(|x| x.0)).unwrap_or_default();
        let r2 = |p: f64| (p * 100.0).round() / 100.0;
        match s.phase.clone() {
            Phase::Flat => {
                // A position in our symbol with nothing managing it (e.g. after a restart or rollback): protect it.
                if pos.0 > 0.0 { s.phase = Phase::Long { stop: None }; let _ = ev.append("engine_adopt_position", json!({ "rule": r.id, "qty": pos.0 })); return self.step(r, s, 0, px, now, gate, ev); }
                if sig == 1 {
                    let req = OrderReq { client_order_id: new_client_order_id(&r.id), symbol: r.symbol.clone(), side: Side::Buy, qty: r.qty, price: r2(px * 1.002), role: OrderRole::Entry, stop_price: None, extended: false };
                    let (cid, b) = { let o = self.submit(gate, req); self.resolve(o, &r.id, "entry", ev) };
                    if let Some(cid) = cid { let _ = ev.append("engine_entry", json!({ "rule": r.id, "symbol": r.symbol, "qty": r.qty, "price": r2(px * 1.002), "cid": cid })); s.phase = Phase::Entering { cid, since: now }; }
                    return b;
                }
            }
            Phase::Entering { cid, since } => {
                let st = status(gate, &cid);
                // Wait for the fill to reach the book (the order status can arrive before the fill push).
                if st == "FILLED_ALL" {
                    // The broker says it filled, so we own the shares even if the book hasn't caught up:
                    // never fall back to Flat here (that re-bought the same position on paper accounts).
                    let pos = if pos.0 > 0.0 { pos } else { let _ = gate.refresh_book(0); gate.book().get(&r.symbol).map(|b| (b.qty, b.avg)).unwrap_or((0.0, 0.0)) };
                    if pos.0 > 0.0 { s.phase = Phase::Long { stop: None }; }
                    // Otherwise keep waiting in Entering: the book is re-read from the broker every 20 s.
                }
                else if Gate::is_final_status(&st) || st == "NOT_FOUND" { s.phase = if pos.0 > 0.0 { Phase::Long { stop: None } } else { Phase::Flat }; }
                else if now.saturating_sub(since) > 2 * r.bar_secs * 1000 { let _ = gate.cancel(&cid); }
                if matches!(s.phase, Phase::Long { .. }) { return self.step(r, s, 0, px, now, gate, ev); }
            }
            Phase::Long { stop } => {
                if pos.0 <= 0.0 {
                    // Position gone (stop filled at the broker, or closed by hand).
                    if let Some(c) = &stop { let st = status(gate, c); if !Gate::is_final_status(&st) { let _ = gate.cancel(c); } let _ = ev.append("engine_position_closed", json!({ "rule": r.id, "stop_status": st })); }
                    s.phase = Phase::Flat; s.local_stop = None;
                    return None;
                }
                // A filled stop means the position is closed even if the fill hasn't reached the book yet —
                // never place a second stop for the same shares. Only a cancelled/rejected stop is re-placed.
                let stop = match stop {
                    Some(c) => {
                        let st = status(gate, &c);
                        if st.starts_with("FILLED") { s.phase = Phase::Flat; let _ = ev.append("engine_position_closed", json!({ "rule": r.id, "stop_status": st })); return None; }
                        if Gate::is_final_status(&st) { None } else { Some(c) }
                    }
                    None => None,
                };
                let tp_hit = r.take_profit_pct.is_some_and(|tp| px >= pos.1 * (1.0 + tp / 100.0));
                let local_hit = s.local_stop.is_some_and(|sp| px <= sp);
                if sig == -1 || tp_hit || local_hit {
                    if let Some(c) = &stop { if gate.cancel(c).is_err() { s.phase = Phase::Long { stop }; return None; } }
                    let req = OrderReq { client_order_id: new_client_order_id(&r.id), symbol: r.symbol.clone(), side: Side::Sell, qty: pos.0, price: r2(px * 0.998), role: OrderRole::Exit, stop_price: None, extended: false };
                    let (cid, b) = { let o = self.submit(gate, req); self.resolve(o, &r.id, "exit", ev) };
                    s.phase = match cid { Some(cid) => { let _ = ev.append("engine_exit", json!({ "rule": r.id, "reason": if local_hit { "agent_stop" } else if tp_hit { "take_profit" } else { "signal" }, "qty": pos.0, "cid": cid })); Phase::Exiting { cid } } None => Phase::Long { stop: None } };
                    return b;
                }
                if stop.is_none() && s.local_stop.is_none() {
                    if let Some(pct) = r.stop_loss_pct {
                        let sp = r2(pos.1 * (1.0 - pct / 100.0));
                        if self.no_broker_stops.contains(&r.symbol) {
                            s.local_stop = Some(sp);
                            let _ = ev.append("engine_stop_local", json!({ "rule": r.id, "stop": sp, "why": "broker does not accept stop orders" }));
                            s.phase = Phase::Long { stop: None };
                            return None;
                        }
                        let req = OrderReq { client_order_id: new_client_order_id(&r.id), symbol: r.symbol.clone(), side: Side::Sell, qty: pos.0, price: sp, role: OrderRole::ProtectiveStop, stop_price: Some(sp), extended: false };
                        let o = self.submit(gate, req);
                        // Broker can't hold stops here (moomoo paper accounts): protect the position from the agent instead.
                        if let Outcome::Error(e) = &o { if e.to_lowercase().contains("not support") {
                            self.no_broker_stops.insert(r.symbol.clone());
                            s.local_stop = Some(sp);
                            let _ = ev.append("engine_stop_local", json!({ "rule": r.id, "stop": sp, "why": e }));
                            s.phase = Phase::Long { stop: None };
                            return None;
                        } }
                        let (cid, b) = self.resolve(o, &r.id, "protective_stop", ev);
                        if let Some(c) = &cid { let _ = ev.append("engine_stop_placed", json!({ "rule": r.id, "stop": sp, "qty": pos.0, "cid": c })); }
                        s.phase = Phase::Long { stop: cid };
                        return b;
                    }
                }
                s.phase = Phase::Long { stop };
            }
            Phase::Exiting { cid } => {
                let st = status(gate, &cid);
                if st == "FILLED_ALL" || pos.0 <= 0.0 { s.phase = Phase::Flat; s.local_stop = None; }
                else if Gate::is_final_status(&st) || st == "NOT_FOUND" { s.phase = Phase::Long { stop: None }; }
            }
        }
        None
    }
    /// (client order id if placed, breach reason). Errors count toward rollback; refusals by halt/degraded don't.
    fn resolve(&mut self, o: Outcome, rule: &str, what: &str, ev: &mut EventLog) -> (Option<String>, Option<String>) {
        match o {
            Outcome::Ok(c) => (Some(c), None),
            Outcome::Skip => (None, None),
            Outcome::Breach(e) => { let _ = ev.append("engine_limit_breach", json!({ "rule": rule, "order": what, "error": e })); (None, Some(e)) }
            Outcome::Error(e) => {
                self.store.meta.errors += 1; let _ = self.store.save_meta();
                self.stats.errors += 1; self.stats.last_error = Some(e.clone());
                let _ = ev.append("engine_order_error", json!({ "rule": rule, "order": what, "error": e }));
                (None, None)
            }
        }
    }

    fn roll_back(&mut self, now: u64, gate: &mut Gate, reason: &str, ev: &mut EventLog) {
        let from = self.store.active.as_ref().map(|b| b.version);
        // Pending entries are cancelled; positions keep their broker-side stops.
        for s in self.st.values_mut() { if let Phase::Entering { cid, .. } = &s.phase { let _ = gate.cancel(cid); s.phase = Phase::Flat; } }
        match self.store.roll_back(now) {
            Ok(to) => { self.stats.rollbacks += 1; let _ = ev.append("bundle_rollback", json!({ "from": from, "to": to, "reason": reason })); }
            Err(e) => { let _ = ev.append("bundle_rollback_failed", json!({ "error": e })); }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::test_config;
    use crate::mock_opend::{Faults, Mock};
    use crate::opend::{Client, Opts};
    use crate::sign::tests::{sign, test_pub_hex};
    use crate::util::test_dir;
    use base64::{engine::general_purpose::STANDARD as B64, Engine as _};
    use std::time::Duration;

    fn rule(id: &str, sig: Signal) -> Rule { Rule { id: id.into(), symbol: "US.AAPL".into(), enabled: true, signal: sig, qty: 2.0, bar_secs: 10, stop_loss_pct: Some(5.0), take_profit_pct: None } }
    fn signed(v: u64, agent: &str, rules: Vec<Rule>) -> SignedBundle {
        let bytes = serde_json::to_vec(&Bundle { version: v, agent: agent.into(), created_at: 0, rules }).unwrap();
        SignedBundle { sig: sign(&bytes), payload: B64.encode(bytes) }
    }

    #[test]
    fn signals() {
        assert_eq!(signal(&Signal::Breakout { lookback: 3 }, &[10.0, 11.0, 12.0, 13.0]), 1);
        assert_eq!(signal(&Signal::Breakout { lookback: 3 }, &[10.0, 11.0, 12.0, 9.0]), -1);
        assert_eq!(signal(&Signal::Breakout { lookback: 3 }, &[10.0, 11.0]), 0);
        assert_eq!(signal(&Signal::SmaCross { fast: 2, slow: 3 }, &[10.0, 10.0, 10.0, 9.0, 12.0]), 1);
        assert_eq!(signal(&Signal::SmaCross { fast: 2, slow: 3 }, &[10.0, 10.0, 10.0, 11.0, 8.0]), -1);
        assert_eq!(signal(&Signal::Rsi { period: 3, buy_below: 30.0, sell_above: 70.0 }, &[10.0, 9.0, 8.0, 7.0]), 1);
        assert_eq!(signal(&Signal::Rsi { period: 3, buy_below: 30.0, sell_above: 70.0 }, &[7.0, 8.0, 9.0, 10.0]), -1);
    }

    #[test]
    fn validation_rejects_bad_parameters() {
        let ok = Bundle { version: 1, agent: "a".into(), created_at: 0, rules: vec![rule("r1", Signal::Breakout { lookback: 3 })] };
        assert!(validate(&ok).is_ok());
        for bad in [Rule { qty: 0.0, ..ok.rules[0].clone() }, Rule { bar_secs: 1, ..ok.rules[0].clone() }, Rule { symbol: "AAPL".into(), ..ok.rules[0].clone() },
            Rule { stop_loss_pct: Some(80.0), ..ok.rules[0].clone() }, Rule { signal: Signal::SmaCross { fast: 5, slow: 3 }, ..ok.rules[0].clone() }, Rule { id: "bad id!".into(), ..ok.rules[0].clone() }] {
            assert!(validate(&Bundle { rules: vec![bad], ..ok.clone() }).is_err());
        }
        assert!(validate(&Bundle { rules: vec![ok.rules[0].clone(), ok.rules[0].clone()], ..ok.clone() }).is_err(), "duplicate ids");
        assert!(validate(&Bundle { rules: vec![ok.rules[0].clone(), Rule { id: "r2".into(), ..ok.rules[0].clone() }], ..ok }).is_err(), "one rule per symbol");
    }

    #[test]
    fn bundles_must_be_signed_for_this_agent_and_newer() {
        let d = test_dir("s1");
        let mut s = Store::open(&d, &test_pub_hex(), "t");
        assert_eq!(s.offer(&signed(2, "t", vec![rule("a", Signal::Breakout { lookback: 3 })])).unwrap(), Some(2));
        assert_eq!(s.offer(&signed(2, "t", vec![])).unwrap(), None, "replay ignored");
        assert_eq!(s.offer(&signed(1, "t", vec![])).unwrap(), None, "downgrade ignored");
        assert!(s.offer(&signed(3, "other", vec![])).is_err(), "other agent's bundle");
        let mut tampered = signed(4, "t", vec![]);
        tampered.payload = B64.encode(br#"{"version":4,"agent":"t","created_at":0,"rules":[]}"#);
        assert!(s.offer(&SignedBundle { sig: signed(5, "t", vec![]).sig, ..tampered }).is_err(), "signature over different bytes");
        assert!(Store::open(&d, crate::sign::BUNDLE_KEY, "t").pending.is_none(), "not valid under the real pinned key");
        // Tampering with the file on disk invalidates it.
        let p = d.join("bundles/pending.json");
        let mut sb: SignedBundle = serde_json::from_slice(&std::fs::read(&p).unwrap()).unwrap();
        sb.payload = B64.encode(br#"{"version":2,"agent":"t","created_at":0,"rules":[]}"#);
        std::fs::write(&p, serde_json::to_vec(&sb).unwrap()).unwrap();
        assert!(Store::open(&d, &test_pub_hex(), "t").pending.is_none());
    }

    // ---- engine against the mock OpenD ----

    struct Rig { g: Gate, m: Mock, c: Client, e: Engine, ev: EventLog, now: u64 }
    fn rig(name: &str) -> Rig {
        let m = Mock::start(Faults::default());
        let c = Client::start(Opts { addr: m.addr(), market: "US".into(), home_currency: 8, firm: 6, connect_timeout: Duration::from_millis(500), request_timeout: Duration::from_millis(800),
            backoff_base: Duration::from_millis(20), backoff_max: Duration::from_millis(200) });
        let d = test_dir(name);
        let mut cfg = test_config(d.clone());
        cfg.name = "t".into();
        cfg.limits.max_order_value = 100_000.0; cfg.limits.max_orders_per_minute = 1000;
        let g = Gate::open(&cfg, &c).unwrap();
        Rig { e: Engine::open(&d, &test_pub_hex(), "t"), ev: EventLog::open(&d), g, m, c, now: 1_000_000_000_000 }
    }
    impl Rig {
        /// Moves the mock price, advances one bar, lets pushes arrive and runs the engine.
        fn bar(&mut self, px: f64) {
            self.m.set_price(px);
            self.now += 10_000;
            std::thread::sleep(Duration::from_millis(60));
            let _ = self.g.pump();
            let c = self.c.clone();
            self.e.tick(self.now, &mut self.g, &mut |s| c.last_price(s), Some(true), &mut self.ev);
            std::thread::sleep(Duration::from_millis(60));
            let _ = self.g.pump();
        }
        fn kinds(&self) -> Vec<String> { self.ev.pending(1000).into_iter().map(|e| e.kind).collect() }
        fn phase(&self, id: &str) -> Phase { self.e.st.get(id).map(|s| s.phase.clone()).unwrap_or_default() }
    }

    #[test]
    fn entry_then_broker_side_stop_then_stop_out() {
        let mut r = rig("e1");
        r.e.store.offer(&signed(1, "t", vec![rule("bo", Signal::Breakout { lookback: 2 })])).unwrap();
        for p in [100.0, 100.0, 100.0, 101.0] { r.bar(p); }
        r.bar(104.0); // breakout bar closes → entry at 104 × 1.002, fills at its limit
        r.bar(104.0); r.bar(104.0);
        assert!(matches!(r.phase("bo"), Phase::Long { stop: Some(_) }), "{:?} {:?}", r.phase("bo"), r.kinds());
        assert_eq!(r.m.open_orders(), 1, "protective stop resting at the broker");
        assert_eq!(r.g.book()["US.AAPL"].qty, 2.0);
        r.bar(90.0); // below the 5% stop → broker stop fills
        r.bar(90.0); r.bar(90.0);
        assert_eq!(r.phase("bo"), Phase::Flat, "{:?}", r.kinds());
        assert!(r.g.book().get("US.AAPL").is_none());
        assert!(r.g.loss_today() > 0.0, "realised loss fed into the daily limit");
        assert!(r.kinds().contains(&"engine_stop_placed".to_string()) && r.kinds().contains(&"engine_position_closed".to_string()));
    }

    #[test]
    fn paper_account_without_fill_pushes_never_buys_twice() {
        // moomoo paper sends no fill pushes: the position only shows up in the broker's position list.
        let mut r = rig("e9");
        r.m.set_faults(Faults { no_fill_pushes: true, no_stop_orders: true, ..Faults::default() });
        r.e.store.offer(&signed(1, "t", vec![rule("bo", Signal::Breakout { lookback: 2 })])).unwrap();
        for p in [100.0, 100.0, 100.0, 101.0, 104.0] { r.bar(p); }
        // Many more breakout bars, well past the old 3-bar "fill not in book" timeout.
        for i in 0..12 { std::thread::sleep(Duration::from_millis(25)); r.bar(105.0 + i as f64); }
        assert!(matches!(r.phase("bo"), Phase::Long { .. }), "{:?} {:?}", r.phase("bo"), r.kinds());
        assert_eq!(r.g.book()["US.AAPL"].qty, 2.0, "exactly one entry");
        assert!(!r.kinds().iter().any(|k| k == "engine_fill_not_in_book"));
        assert_eq!(r.kinds().iter().filter(|k| *k == "engine_entry").count(), 1, "{:?}", r.kinds());
    }

    #[test]
    fn paper_account_without_stop_orders_uses_an_agent_side_stop() {
        let mut r = rig("e7");
        r.m.set_faults(Faults { no_stop_orders: true, ..Faults::default() });
        r.e.store.offer(&signed(1, "t", vec![rule("bo", Signal::Breakout { lookback: 2 })])).unwrap();
        for p in [100.0, 100.0, 100.0, 101.0, 104.0, 104.0, 104.0] { r.bar(p); }
        assert!(matches!(r.phase("bo"), Phase::Long { stop: None }));
        assert!(r.e.st["bo"].local_stop.is_some(), "{:?}", r.kinds());
        assert_eq!(r.e.store.versions()["active"], 1, "an unsupported order type is not a bundle error");
        r.bar(103.0);
        assert!(matches!(r.phase("bo"), Phase::Long { .. }), "above the stop: hold");
        r.bar(95.0); r.bar(95.0); r.bar(95.0);
        assert_eq!(r.phase("bo"), Phase::Flat, "{:?}", r.kinds());
        assert!(r.g.book().get("US.AAPL").is_none());
        assert!(r.ev.pending(100).iter().any(|e| e.kind == "engine_exit" && e.data["reason"] == "agent_stop"));
    }

    #[test]
    fn take_profit_cancels_stop_and_exits() {
        let mut r = rig("e2");
        r.e.store.offer(&signed(1, "t", vec![Rule { take_profit_pct: Some(3.0), ..rule("tp", Signal::Breakout { lookback: 2 }) }])).unwrap();
        for p in [100.0, 100.0, 100.0, 101.0, 104.0, 104.0, 104.0] { r.bar(p); }
        assert!(matches!(r.phase("tp"), Phase::Long { stop: Some(_) }));
        r.bar(110.0); r.bar(110.0); r.bar(110.0);
        assert_eq!(r.phase("tp"), Phase::Flat, "{:?}", r.kinds());
        assert_eq!(r.m.open_orders(), 0, "stop cancelled when taking profit");
        assert!(r.g.realised_today() > 0.0);
    }

    #[test]
    fn limit_breach_rolls_back_to_last_good_and_never_reaccepts() {
        let mut r = rig("e3");
        r.e.store.offer(&signed(1, "t", vec![rule("ok", Signal::Breakout { lookback: 2 })])).unwrap();
        r.bar(100.0);
        r.now += GOOD_AFTER_MS;
        r.bar(100.0);
        assert!(r.kinds().contains(&"bundle_good".to_string()));
        // v2 trades more than the local max_order_qty (100): the gate refuses → breach → rollback.
        r.e.store.offer(&signed(2, "t", vec![Rule { qty: 500.0, ..rule("big", Signal::Breakout { lookback: 2 }) }])).unwrap();
        for p in [100.0, 100.0, 100.0, 101.0, 104.0] { r.bar(p); }
        assert_eq!(r.e.store.versions()["active"], 1, "{:?}", r.kinds());
        assert_eq!(r.e.store.versions()["rejected"], json!([2]));
        assert_eq!(r.m.orders_received(), 0, "nothing reached the broker");
        assert_eq!(r.e.store.offer(&signed(2, "t", vec![])).unwrap(), None);
    }

    #[test]
    fn repeated_broker_errors_roll_back_and_disable_without_last_good() {
        let mut r = rig("e4");
        r.e.store.offer(&signed(1, "t", vec![Rule { symbol: "HK.00700".into(), ..rule("hk", Signal::Breakout { lookback: 2 }) }])).unwrap();
        // HK isn't allowed by default limits → breach → rolled back with no last good → disabled.
        for p in [100.0, 100.0, 100.0, 101.0, 104.0] { r.bar(p); }
        assert_eq!(r.e.store.versions()["active"], serde_json::Value::Null);
        assert!(r.kinds().contains(&"bundle_rollback".to_string()));
    }

    #[test]
    fn updates_wait_until_flat_or_between_sessions() {
        let mut r = rig("e5");
        r.e.store.offer(&signed(1, "t", vec![rule("bo", Signal::Breakout { lookback: 2 })])).unwrap();
        for p in [100.0, 100.0, 100.0, 101.0, 104.0, 104.0, 104.0] { r.bar(p); }
        assert!(matches!(r.phase("bo"), Phase::Long { .. }));
        r.e.store.offer(&signed(2, "t", vec![rule("other", Signal::Breakout { lookback: 5 })])).unwrap();
        r.bar(104.0);
        assert_eq!(r.e.store.versions()["active"], 1, "not applied while in a position");
        assert_eq!(r.e.store.versions()["pending"], 2);
        // Between sessions: applied; the open position keeps its broker stop.
        r.m.set_price(104.0);
        let c = r.c.clone();
        r.e.tick(r.now + 10_000, &mut r.g, &mut |s| c.last_price(s), Some(false), &mut r.ev);
        assert_eq!(r.e.store.versions()["active"], 2);
        r.bar(104.0);
        assert_eq!(r.m.open_orders(), 1, "same protective stop, not a second one");
        assert!(matches!(r.phase("other"), Phase::Long { stop: Some(_) }), "position handed to the new rule for the symbol");
        let ev = r.ev.pending(100).into_iter().find(|e| e.kind == "bundle_applied" && e.data["to"] == 2).unwrap();
        assert_eq!(ev.data["orphaned_positions_keep_broker_stops"], json!([]));
    }

    #[test]
    fn engine_respects_halt_and_degraded() {
        let mut r = rig("e6");
        r.e.store.offer(&signed(1, "t", vec![rule("bo", Signal::Breakout { lookback: 2 })])).unwrap();
        r.g.set_degraded(Some("test".into()));
        for p in [100.0, 100.0, 100.0, 101.0, 104.0] { r.bar(p); }
        assert_eq!(r.m.orders_received(), 0);
        assert_eq!(r.e.store.versions()["active"], 1, "degraded refusals are not bundle errors");
        r.g.set_degraded(None);
        crate::halt::set_halt(&r.g_state_dir(), "t").unwrap();
        for p in [104.0, 108.0] { r.bar(p); }
        assert_eq!(r.m.orders_received(), 0);
    }
    impl Rig { fn g_state_dir(&self) -> std::path::PathBuf { self.e.path.parent().unwrap().to_path_buf() } }
}
