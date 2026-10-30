//! RaisTrade moomoo OpenD agent.
//!
//! Runs on the Rocky Linux host next to moomoo OpenD. Connects OUT to RaisTrade (no inbound ports),
//! heartbeats host + OpenD + safety state, and runs server commands that pass the command protocol
//! (unique id + expiry, persisted seen-set). Orders can only reach the broker through `gate`, which
//! enforces the kill switch, the simulate-only environment, idempotency and local limits.

mod checks;
mod commands;
mod config;
mod degraded;
mod events;
mod gate;
mod halt;
mod frame;
mod limits;
#[cfg(test)]
mod mock_opend;
mod opend;
mod pb;
mod sign;
#[cfg(test)]
mod soak;
mod strategy;
mod util;

use config::Config;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{env, fs, io::Read, path::Path, process::Command, thread, time::Duration};

const VERSION: &str = env!("CARGO_PKG_VERSION");
const CONFIG_DIR: &str = "/etc/raistrade-agent";
const OPT: &str = "/opt/raistrade-agent";
const BIN: &str = "/usr/local/bin/raistrade-agent";
const UNIT: &str = "/etc/systemd/system/raistrade-agent.service";
const SERVICE_USER: &str = "raistrade";

fn die(msg: &str) -> ! { eprintln!("✕ {msg}"); std::process::exit(1) }
fn config_path() -> String { env::var("RAISTRADE_AGENT_CONFIG").unwrap_or_else(|_| config::DEFAULT_PATH.into()) }
fn load() -> Config { Config::load(&config_path()).unwrap_or_else(|e| die(&e)) }
/// Extra agent instances (e.g. `--instance hk --market HK`) run as their own service with their own config/state,
/// so one host can trade several moomoo paper accounts (US + HK) side by side.
fn instance_arg(args: &[String]) -> Option<String> {
    arg(args, "--instance").map(|i| i.to_lowercase()).filter(|i| !i.is_empty() && i.len() <= 12 && i.chars().all(|c| c.is_ascii_alphanumeric()))
}
/// All installed agent services (main + instances).
fn units() -> Vec<String> {
    let mut v = vec!["raistrade-agent".to_string()];
    if let Ok(d) = fs::read_dir("/etc/systemd/system") { for e in d.flatten() { let n = e.file_name().to_string_lossy().to_string(); if let Some(u) = n.strip_prefix("raistrade-agent-").and_then(|x| x.strip_suffix(".service")) { v.push(format!("raistrade-agent-{u}")); } } }
    v
}
fn restart_all() { for u in units() { systemctl(&["restart", &u]); } }

fn arg(args: &[String], k: &str) -> Option<String> { args.iter().position(|a| a == k).and_then(|i| args.get(i + 1).cloned()) }
fn systemctl(a: &[&str]) -> bool { Command::new("systemctl").args(a).status().map(|s| s.success()).unwrap_or(false) }
fn user_exists(u: &str) -> bool { Command::new("id").arg("-u").arg(u).output().map(|o| o.status.success()).unwrap_or(false) }
fn is_root() -> bool { Command::new("id").arg("-u").output().map(|o| String::from_utf8_lossy(&o.stdout).trim() == "0").unwrap_or(false) }

/// When a root CLI command (check/halt/resume) wrote into the state dir, hand files back to the service user.
fn fix_state_owner(c: &Config) {
    if is_root() && user_exists(SERVICE_USER) && c.state_dir.exists() {
        let _ = Command::new("chown").args(["-R", &format!("{SERVICE_USER}:{SERVICE_USER}"), &c.state_dir.to_string_lossy()]).status();
    }
}

fn agent() -> ureq::Agent { ureq::AgentBuilder::new().timeout(Duration::from_secs(20)).user_agent(&format!("raistrade-agent/{VERSION}")).build() }
fn post(c: &Config, path: &str, body: Value) -> Result<Value, String> {
    agent().post(&format!("{}{path}", c.server.trim_end_matches('/'))).set("Authorization", &format!("Bearer {}", c.token)).send_json(body)
        .map_err(|e| match e { ureq::Error::Status(s, r) => format!("HTTP {s}: {}", r.into_string().unwrap_or_default()), e => e.to_string() })?
        .into_json::<Value>().map_err(|e| e.to_string())
}
fn heartbeat(c: &Config, client: Option<&opend::Client>, extra: Value) -> Result<Value, String> {
    let o = client.map(|cl| checks::opend_link(c, cl)).unwrap_or_else(|| checks::opend_status(c));
    let mut safety = checks::safety(c);
    if let (Some(s), Some(x)) = (safety.as_object_mut(), extra.as_object()) { for (k, v) in x { s.insert(k.clone(), v.clone()); } }
    post(c, "/agent/v1/heartbeat", json!({ "version": VERSION, "name": c.name, "market": c.market, "host": checks::host_info(), "opend": o, "safety": safety }))
}

fn handle(c: &Config, client: &opend::Client, gate: &mut Option<gate::Gate>, seen: &mut commands::SeenStore, ev: &mut events::EventLog, raw: &Value) {
    let cmd: commands::Command = serde_json::from_value(raw.clone()).unwrap_or(commands::Command { id: None, kind: None, expires_at: None, params: None });
    let report_id = raw.get("id").cloned().unwrap_or(Value::Null);
    let (ok, result) = match commands::accept_now(seen, &cmd) {
        Err(reject) => { eprintln!("command {report_id}: {reject}"); (false, json!({ "rejected": reject.to_string() })) }
        Ok(_) => match cmd.kind.as_deref() {
            Some("checks") => { let r = checks::checks(c, client, gate.as_mut()); (r["ok"].as_bool().unwrap_or(false), r) }
            Some("host") => (true, json!({ "host": checks::host_info(), "opend": checks::opend_link(c, client), "safety": checks::safety(c) })),
            // Manual orders from the RaisTrade ticket: PAPER account only, through the order gate (halt, limits, idempotency).
            Some("order") => manual_order(gate.as_mut(), client, cmd.params.as_ref()),
            Some("cancel") => manual_cancel(gate.as_mut(), cmd.params.as_ref()),
            Some("quote") => match cmd.params.as_ref().and_then(|p| p["symbol"].as_str()) {
                Some(sym) => match client.last_price(sym) { Ok(px) => (true, json!({ "symbol": sym, "last": px })), Err(e) => (false, json!({ "error": e })) },
                None => (false, json!({ "error": "symbol required" })),
            },
            other => (false, json!({ "rejected": format!("unknown command kind {other:?}") })),
        },
    };
    if let Err(e) = post(c, "/agent/v1/result", json!({ "id": report_id, "ok": ok, "result": result })) {
        // Not lost: buffered and replayed with the other events once RaisTrade is reachable.
        eprintln!("result upload failed: {e}");
        let _ = ev.append("command_result", json!({ "id": report_id, "ok": ok, "result": result }));
    }
}

/// Places a manual order on the PAPER account. The ticket can't choose the account: manual orders never go real.
fn manual_order(gate: Option<&mut gate::Gate>, client: &opend::Client, p: Option<&Value>) -> (bool, Value) {
    let Some(g) = gate else { return (false, json!({ "error": "paper order gate unavailable" })) };
    let p = p.cloned().unwrap_or(Value::Null);
    let sym = p["symbol"].as_str().unwrap_or("").to_string();
    let side = match p["side"].as_str() { Some("BUY") => limits::Side::Buy, Some("SELL") => limits::Side::Sell, _ => return (false, json!({ "error": "side must be BUY or SELL" })) };
    let (mut qty, price) = (p["qty"].as_f64().unwrap_or(0.0), p["price"].as_f64().unwrap_or(0.0));
    // Hong Kong trades in whole board lots (e.g. 100 or 400 shares): round down, but at least one lot.
    if sym.starts_with("HK.") && qty > 0.0 {
        match client.lot_size(&sym) { Ok(lot) if lot > 0 => qty = ((qty / lot as f64).floor() as i64).max(1) as f64 * lot as f64, _ => return (false, json!({ "error": format!("board lot for {sym} unknown — try again") })) }
    }
    let positive = |x: f64| x.is_finite() && x > 0.0;
    if opend::split_code(&sym).is_err() || !positive(qty) || !positive(price) { return (false, json!({ "error": "need symbol like US.F, qty > 0 and a limit price > 0" })); }
    let role = if side == limits::Side::Buy { limits::OrderRole::Entry } else { limits::OrderRole::Exit };
    // RaisTrade robots pass their own id ("rt-r<rule>-<n>") so fills map back to the robot; otherwise generate one.
    let cid = p["client_order_id"].as_str().filter(|c| c.starts_with("rt-") && c.len() <= 48 && c.chars().all(|ch| ch.is_ascii_alphanumeric() || ch == '-'))
        .map(String::from).unwrap_or_else(|| gate::new_client_order_id("man"));
    let extended = p["extended"].as_bool().unwrap_or(false) && sym.starts_with("US.");
    let req = limits::OrderReq { client_order_id: cid, symbol: sym.clone(), side, qty, price, role, stop_price: None, extended };
    match g.submit(req) {
        Ok(a) => {
            // Status comes from order pushes (ledger); asking the broker here would spend order-list quota.
            let status = g.order_state(&a.client_order_id).map(|x| x.0).filter(|s| s != "PLACED").unwrap_or_else(|| "SUBMITTED".into());
            (true, json!({ "account": "paper", "client_order_id": a.client_order_id, "broker_id": a.broker_id, "symbol": sym, "side": p["side"], "qty": qty, "price": price, "extended": extended, "status": status }))
        }
        Err(e) => (false, json!({ "account": "paper", "error": e.to_string() })),
    }
}

fn manual_cancel(gate: Option<&mut gate::Gate>, p: Option<&Value>) -> (bool, Value) {
    let Some(g) = gate else { return (false, json!({ "error": "paper order gate unavailable" })) };
    let Some(cid) = p.and_then(|p| p["client_order_id"].as_str()) else { return (false, json!({ "error": "client_order_id required" })) };
    match g.cancel(cid) { Ok(()) => (true, json!({ "cancelled": cid })), Err(e) => (false, json!({ "error": e.to_string() })) }
}

fn run() {
    let c = load();
    eprintln!("raistrade-agent {VERSION} → {} as \"{}\" · real trading on host: {}", c.server, c.name, if c.live_allowed().is_ok() { "allowed" } else { "not allowed" });
    let mut seen = commands::SeenStore::open(&c.state_dir);
    // One persistent OpenD session for the life of the service; the gate resyncs from it on every reconnect.
    let client = opend::Client::from_config(&c);
    let mut gate = gate::Gate::open(&c, &client).map_err(|e| eprintln!("order gate unavailable: {e}")).ok();
    let mut ev = events::EventLog::open(&c.state_dir);
    let mut mon = degraded::Monitor::new(util::now_ms());
    let _ = ev.append("agent_start", json!({ "version": VERSION, "live_host_allowed": c.live_allowed().is_ok() }));
    // Real-money gate: exists only when the host allows it; trades only while RaisTrade's switch is on.
    let mut live = LiveState::default();
    let mut feed = MarketFeed::default();
    let mut engine = strategy::Engine::open(&c.state_dir, sign::BUNDLE_KEY, &c.name);
    let started = util::now_ms();
    let (mut portfolio, mut portfolio_at) = (Value::Null, 0u64);
    // All OpenD accounts with balances + the viewed account's order history (incl. orders placed outside RaisTrade).
    let (mut extras, mut extras_at) = (json!({}), 0u64);
    // Which account RaisTrade wants to *see* (read-only): "paper" (default) or "real". Orders are always paper.
    let mut view_real = false;
    let mut last_want: Option<bool> = None;
    let mut wait = 5u64;
    let mut saas_ok = true;
    loop {
        let t0 = std::time::Instant::now();
        for g in [gate.as_mut(), live.gate.as_mut()].into_iter().flatten() {
            let tag = if g.is_live() { "real" } else { "paper" };
            match g.pump() {
                Ok(r) => { for (k, v) in r.log { let mut v = v; v["account"] = json!(tag); let _ = ev.append(k, v); } }
                Err(e) => { let _ = ev.append("broker_sync_failed", json!({ "account": tag, "error": e.to_string() })); }
            }
        }
        let opend = degraded::OpendState::from_client(&client);
        live.update(&c, &client, opend == degraded::OpendState::Ok, &mut engine, &mut ev);
        // Degraded-mode policy runs locally, whether or not RaisTrade is reachable.
        mon.tick(util::now_ms(), saas_ok, opend, &c.degraded, if live.active { live.gate.as_mut() } else { gate.as_mut() }, &mut ev);
        // Strategy engine: only with a healthy OpenD (positions keep their broker-side stops otherwise).
        // While real trading is active the engine trades the real account (live limits), otherwise paper.
        let active_gate = if live.active { live.gate.as_mut() } else { gate.as_mut() };
        if let (Some(g), degraded::OpendState::Ok) = (active_gate, opend) {
            let market_open = client.global_state().ok().map(|s| market_open(s.market_us));
            engine.tick(util::now_ms(), g, &mut |sym| client.last_price(sym), market_open, &mut ev);
        }
        // Fills / positions / cash from moomoo every 10 s (well inside OpenD's 10-per-30 s limits);
        // between those, prices are refreshed every 2 s (see the sleep loop below).
        if util::now_ms().saturating_sub(portfolio_at) >= 10_000 && opend == degraded::OpendState::Ok {
            portfolio = portfolio_snapshot(&client, gate.as_ref(), view_real);
            portfolio_at = util::now_ms();
            if portfolio_at.saturating_sub(extras_at) >= 30_000 { extras = account_extras(&client, view_real); extras_at = portfolio_at; }
            if let (Some(p), Some(x)) = (portfolio.as_object_mut(), extras.as_object()) { for (k, v) in x { p.insert(k.clone(), v.clone()); } }
        }
        let metrics = json!({ "uptime_s": (util::now_ms() - started) / 1000, "rss_kb": rss_kb(), "loop_ms": t0.elapsed().as_millis() as u64,
            "working_orders": gate.as_ref().map(|g| g.working_orders()), "events_pending": ev.pending_count() });
        let extra = json!({ "opend_state": opend, "degraded": mon.degraded(), "events_pending": ev.pending_count(), "engine": engine.report(), "portfolio": portfolio, "metrics": metrics, "live": live.report(&c) });
        match heartbeat(&c, Some(&client), extra) {
            Ok(r) => {
                saas_ok = true;
                wait = r["poll_secs"].as_u64().unwrap_or(5).clamp(2, 60);
                // Switch only when two heartbeats agree (a briefly stale read must not flip the view back and forth).
                live.switch = r["live"] == true;
                feed.set_want(&r["market_data"]);
                // Paper account picked in RaisTrade (e.g. the moomoo paper-trading competition account).
                let pref = r["paper_account"].as_str().filter(|p| *p == "competition" || p.chars().all(|c| c.is_ascii_digit())).map(String::from);
                if client.set_paper_pref(pref.clone()) { let _ = ev.append("paper_account_switch", json!({ "to": pref.as_deref().unwrap_or("auto") })); }
                let bars = feed.tick(&client, util::now_ms());
                if !bars.is_empty() { if let Err(e) = post(&c, "/agent/v1/candles", json!({ "items": bars })) { eprintln!("candles upload: {e}"); } }
                let want_real = r["account"] == "real";
                let confirmed = last_want == Some(want_real);
                last_want = Some(want_real);
                if confirmed && want_real != view_real { view_real = want_real; portfolio_at = 0; let _ = ev.append("account_view", json!({ "account": if view_real { "real (read-only)" } else { "paper" } })); }
                // Signed strategy bundle (parameters + rules only). Verified against the pinned key; staged until flat / between sessions.
                if let Some(b) = r.get("bundle").filter(|b| !b.is_null()) {
                    match serde_json::from_value::<strategy::SignedBundle>(b.clone()).map_err(|e| e.to_string()).and_then(|sb| engine.store.offer(&sb)) {
                        Ok(Some(v)) => { let _ = ev.append("bundle_staged", json!({ "version": v })); }
                        Ok(None) => {}
                        Err(e) => { let _ = ev.append("bundle_refused", json!({ "error": e })); }
                    }
                }
                // Replay buffered events in order before running new commands.
                let epoch = ev.epoch.clone();
                if let Err(e) = events::replay(&mut ev, |batch| post(&c, "/agent/v1/events", json!({ "epoch": epoch, "events": batch })).map(|v| v["acked"].as_u64().unwrap_or(0))) {
                    eprintln!("event replay paused: {e}");
                }
                for cmd in r["commands"].as_array().cloned().unwrap_or_default() {
                    // After a manual order or cancel, refresh positions/open orders on the next loop instead of in 30 s.
                    if matches!(cmd["kind"].as_str(), Some("order") | Some("cancel")) { portfolio_at = 0; }
                    handle(&c, &client, &mut gate, &mut seen, &mut ev, &cmd);
                }
            }
            Err(e) => {
                saas_ok = false;
                eprintln!("heartbeat failed: {e}");
                // Keep ticking often enough for the degraded-mode timers.
                wait = (wait * 2).min(10);
            }
        }
        // Liveness for `update` (release rollback watches this).
        let _ = util::write_private(&c.state_dir.join("health.json"), json!({ "version": VERSION, "at": util::now_ms(), "heartbeat_ok": saas_ok, "opend": opend }).to_string().as_bytes());
        // Until the next heartbeat: re-price the holdings every 2 s and push the net asset value to RaisTrade.
        let until = t0 + Duration::from_secs(wait);
        loop {
            let left = until.saturating_duration_since(std::time::Instant::now());
            if left.is_zero() { break; }
            thread::sleep(left.min(Duration::from_secs(2)));
            if std::time::Instant::now() >= until || !saas_ok || degraded::OpendState::from_client(&client) != degraded::OpendState::Ok { continue; }
            if reprice(&client, &mut portfolio) { if let Err(e) = post(&c, "/agent/v1/portfolio", json!({ "portfolio": portfolio })) { eprintln!("portfolio push: {e}"); } }
        }
    }
}

/// Real moomoo price bars for RaisTrade robots that trade through this agent. RaisTrade says which
/// (code, ktype) it needs in each heartbeat reply; the agent subscribes and uploads the bars.
#[derive(Default)]
struct MarketFeed {
    want: Vec<(String, String)>,
    subscribed: std::collections::HashSet<(String, i32)>,
    session: u64,
    fetched: std::collections::HashMap<(String, String), u64>,
    sent: std::collections::HashMap<(String, String), (f64, f64)>,
}

/// RaisTrade ktype → (Qot KLType, Qot SubType, bar seconds).
fn kl_ids(ktype: &str) -> Option<(i32, i32, u64)> {
    match ktype { "K_1M" => Some((1, 11, 60)), "K_5M" => Some((6, 7, 300)), "K_15M" => Some((7, 8, 900)), "K_60M" => Some((9, 10, 3600)), "K_DAY" => Some((2, 6, 86_400)), _ => None }
}

impl MarketFeed {
    fn set_want(&mut self, v: &Value) {
        self.want = v.as_array().map(|a| a.iter().filter_map(|x| Some((x["code"].as_str()?.to_string(), x["ktype"].as_str()?.to_string()))).collect()).unwrap_or_default();
    }
    /// New bars to upload (only series whose last bar changed).
    fn tick(&mut self, client: &opend::Client, now: u64) -> Vec<Value> {
        let st = client.status();
        if !st.connected { return vec![]; }
        if st.sessions != self.session { self.subscribed.clear(); self.session = st.sessions; } // subscriptions are per connection
        let mut out = vec![];
        for (code, kt) in self.want.clone() {
            let Some((kl, sub, secs)) = kl_ids(&kt) else { continue };
            if !self.subscribed.contains(&(code.clone(), sub)) {
                match client.subscribe(std::slice::from_ref(&code), &[sub]) { Ok(()) => { self.subscribed.insert((code.clone(), sub)); } Err(e) => { eprintln!("subscribe {code} {kt}: {e}"); continue; } }
            }
            let key = (code.clone(), kt.clone());
            if now.saturating_sub(*self.fetched.get(&key).unwrap_or(&0)) < 15_000 { continue; }
            self.fetched.insert(key.clone(), now);
            match client.klines(&code, kl, secs, 300) {
                Ok(c) if !c.is_empty() => {
                    let last = c[c.len() - 1];
                    if self.sent.get(&key) != Some(&(last[0], last[4])) { self.sent.insert(key, (last[0], last[4])); out.push(json!({ "code": code, "ktype": kt, "candles": c })); }
                }
                Ok(_) => {}
                Err(e) => eprintln!("klines {code} {kt}: {e}"),
            }
        }
        out
    }
}

/// Real-money trading state. Real orders need ALL of: host permission (`allow-live`), the RaisTrade switch,
/// a successful OpenD unlock — and switching on waits until the strategy engine is flat.
#[derive(Default)]
struct LiveState { gate: Option<gate::Gate>, switch: bool, active: bool, pending: bool, error: Option<String> }

impl LiveState {
    fn update(&mut self, c: &Config, client: &opend::Client, opend_ok: bool, engine: &mut strategy::Engine, ev: &mut events::EventLog) {
        let host = c.live_allowed();
        if host.is_ok() && self.gate.is_none() && opend_ok {
            match gate::Gate::open_live(c, client) { Ok(g) => { self.gate = Some(g); self.error = None; } Err(e) => self.error = Some(e.to_string()) }
        }
        let Some(g) = self.gate.as_mut() else {
            if self.switch { self.error = Some(host.err().map(|e| e.to_string()).unwrap_or_else(|| "waiting for OpenD".into())); }
            self.active = false; self.pending = false;
            return;
        };
        if self.switch && host.is_ok() {
            if !g.is_unlocked() && opend_ok {
                match g.unlock() {
                    Ok(()) => { self.error = None; let _ = ev.append("live_unlocked", json!({})); }
                    Err(e) => { if self.error.as_deref() != Some(&e.to_string()) { let _ = ev.append("live_unlock_failed", json!({ "error": e.to_string() })); } self.error = Some(e.to_string()); }
                }
            }
            if !self.active && g.is_unlocked() {
                // Switch accounts only when the strategy has no position or working order on paper.
                if engine.is_idle() {
                    engine.reset_phases();
                    g.set_switch(true);
                    self.active = true; self.pending = false;
                    let _ = ev.append("live_on", json!({ "limits": c.live_limits }));
                } else { self.pending = true; }
            }
        } else if self.active || self.pending || g.live_ready() {
            // Off: immediate. Working real entries are cancelled; protective stops stay at the broker.
            g.set_switch(false);
            let cancelled = g.cancel_unfilled_entries(true).unwrap_or_default();
            engine.reset_phases();
            let _ = ev.append("live_off", json!({ "reason": if host.is_err() { "host permission removed" } else { "switched off in RaisTrade" }, "cancelled": cancelled }));
            self.active = false; self.pending = false;
        }
        if host.is_err() { g.set_switch(false); }
    }
    fn report(&self, c: &Config) -> Value {
        json!({ "host_allowed": c.live_allowed().is_ok(), "switch": self.switch, "active": self.active, "pending": self.pending,
            "unlocked": self.gate.as_ref().is_some_and(|g| g.is_unlocked()), "error": self.error, "limits": c.live_limits })
    }
}

/// US/HK session states that count as "in session" (QotMarketState). Anything else is between sessions.
fn market_open(state: i32) -> bool { matches!(state, 1 | 3 | 4 | 5 | 8 | 9 | 10) }

fn rss_kb() -> u64 {
    fs::read_to_string("/proc/self/status").ok().and_then(|s| s.lines().find(|l| l.starts_with("VmRSS:")).and_then(|l| l.split_whitespace().nth(1)?.parse().ok())).unwrap_or(0)
}

/// Positions (broker truth) with unrealised P&L, cash, and realised P&L today from the gate.
/// `real` = show the real account instead of paper — read-only; the agent never orders on it.
fn portfolio_snapshot(client: &opend::Client, gate: Option<&gate::Gate>, real: bool) -> Value {
    let header = match client.read_header(real) { Ok(h) => h, Err(e) => return json!({ "at": util::now_ms(), "env": if real { "real" } else { "paper" }, "error": e, "positions": [], "unrealised": 0 }) };
    let positions: Vec<Value> = client.positions_of(header).unwrap_or_default().iter().filter(|p| p.qty != 0.0).map(|p| json!({
        "symbol": opend::full_code(p.sec_market, &p.code, client.market()), "qty": p.qty, "cost": p.average_cost_price.or(p.cost_price), "price": p.price,
        "value": p.val, "unrealised": p.unrealized_pl.unwrap_or(p.pl_val), "today": p.td_pl_val })).collect();
    // Working orders (submitted, partly filled …) so RaisTrade shows them before they fill.
    let open_orders: Vec<Value> = client.orders_of(header, &[], &[1, 2, 5, 10]).unwrap_or_default().iter().map(|o| json!({
        "broker_id": o.order_id.to_string(), "client_order_id": o.remark, "symbol": opend::full_code(o.sec_market, &o.code, client.market()),
        "side": if o.trd_side == 1 { "BUY" } else { "SELL" }, "qty": o.qty, "price": o.price, "filled": o.fill_qty, "status": o.order_status })).collect();
    let f = client.funds_of(header).ok();
    // Account currency (real moomoo MY account → MYR); positions are in their market's currency.
    let cur = f.as_ref().and_then(|f| f.currency).map(opend::currency_code).unwrap_or(if real { "?" } else { "USD" });
    let by_currency: Vec<Value> = f.as_ref().map(|f| f.cash_info_list.iter().filter(|c| c.cash.unwrap_or(0.0) != 0.0)
        .map(|c| json!({ "currency": c.currency.map(opend::currency_code), "cash": c.cash })).collect()).unwrap_or_default();
    let st = client.status();
    json!({ "at": util::now_ms(), "env": if real { "real" } else { "paper" }, "read_only": real, "account": if real { st.real_account.clone() } else { st.paper_account.clone() },
        "accounts": { "paper": st.paper_account, "real": st.real_account }, "positions": positions,
        "currency": cur, "cash_by_currency": by_currency, "open_orders": open_orders,
        "cash": f.as_ref().map(|f| f.cash), "total_assets": f.as_ref().map(|f| f.total_assets), "market_value": f.as_ref().map(|f| f.market_val),
        "unrealised": positions.iter().filter_map(|p| p["unrealised"].as_f64()).sum::<f64>(),
        "realised_today": if real { None } else { gate.map(|g| g.realised_today()) }, "loss_today": if real { None } else { gate.map(|g| g.loss_today()) } })
}

/// Who placed a moomoo order, from the remark RaisTrade/the agent writes on its orders.
fn order_source(remark: &str) -> &'static str {
    if remark.starts_with("rt-r") && remark[4..].starts_with(|c: char| c.is_ascii_digit()) { "RaisTrade robot" }
    else if remark.starts_with("rt-c_") || remark.starts_with("rt-bo") { "agent strategy bundle" }
    else if remark.starts_with("rt-man") { "RaisTrade ticket" }
    else if remark.starts_with("rt-") { "RaisTrade agent" }
    else { "moomoo app / other" }
}

/// Every OpenD account with its balance, and the last 7 days of orders on the viewed account.
fn account_extras(client: &opend::Client, real: bool) -> Value {
    let accounts = client.account_overview().unwrap_or_default();
    let now = util::now_ms();
    // Broker-local (New York) time; −5 h is never later than EDT/EST, so the window always covers 7 days.
    let (begin, end) = (util::fmt_time(now.saturating_sub(7 * 86_400_000), -5), util::fmt_time(now + 86_400_000, -4));
    let history: Vec<Value> = client.read_header(real).and_then(|h| client.history_orders(h, begin, end)).map(|list| {
        let mut v: Vec<_> = list.iter().map(|o| { let remark = o.remark.clone().unwrap_or_default(); json!({
            "time": o.create_time, "ts": o.create_timestamp, "symbol": opend::full_code(o.sec_market, &o.code, client.market()), "side": if o.trd_side == 1 { "BUY" } else { "SELL" },
            "qty": o.qty, "price": o.price, "status": gate::order_status_name(o.order_status), "filled": o.fill_qty, "avg": o.fill_avg_price,
            "broker_id": o.order_id.to_string(), "remark": remark, "source": order_source(&remark) }) }).collect();
        v.sort_by(|a, b| b["ts"].as_f64().partial_cmp(&a["ts"].as_f64()).unwrap_or(std::cmp::Ordering::Equal));
        v.truncate(150); v
    }).unwrap_or_default();
    json!({ "all_accounts": accounts, "history": history, "history_at": now })
}

/// Marks the last moomoo snapshot to market with fresh prices: value, unrealised P/L, market value and
/// total assets (= cash + positions, how moomoo computes it for a stock account). Paper (USD) only.
fn reprice(client: &opend::Client, p: &mut Value) -> bool {
    if p["env"] != "paper" || p["error"].is_string() || !p["cash"].is_number() { return false; }
    let syms: Vec<String> = p["positions"].as_array().map(|a| a.iter().filter_map(|x| x["symbol"].as_str().map(String::from)).collect()).unwrap_or_default();
    if syms.is_empty() { return false; }
    let Ok(px) = client.last_prices(&syms) else { return false };
    let (mut mv, mut unreal) = (0.0, 0.0);
    if let Some(list) = p["positions"].as_array_mut() {
        for x in list {
            let (qty, cost) = (x["qty"].as_f64().unwrap_or(0.0), x["cost"].as_f64().unwrap_or(0.0));
            if let Some(&price) = x["symbol"].as_str().and_then(|s| px.get(s)) {
                x["price"] = json!(price); x["value"] = json!(qty * price);
                if cost > 0.0 { x["unrealised"] = json!((price - cost) * qty); }
            }
            mv += x["value"].as_f64().unwrap_or(0.0); unreal += x["unrealised"].as_f64().unwrap_or(0.0);
        }
    }
    let cash = p["cash"].as_f64().unwrap_or(0.0);
    p["market_value"] = json!(mv); p["total_assets"] = json!(cash + mv); p["unrealised"] = json!(unreal);
    p["priced_at"] = json!(util::now_ms());
    true
}

fn ver(v: &str) -> Vec<u64> { v.split('.').map(|x| x.parse().unwrap_or(0)).collect() }

fn connect(args: &[String]) {
    let server = arg(args, "--server").unwrap_or_else(|| "https://raistrade.raishelmy.uk".into());
    let token = arg(args, "--token").unwrap_or_else(|| die("--token is required (copy it from RaisTrade ⚙ Settings → OpenD agents)"));
    let name = arg(args, "--name").unwrap_or_else(|| fs::read_to_string("/proc/sys/kernel/hostname").unwrap_or_default().trim().to_string());
    let inst = instance_arg(args);
    if let Some(i) = &inst { env::set_var("RAISTRADE_AGENT_CONFIG", format!("{CONFIG_DIR}/{i}.json")); }
    let (host, port) = arg(args, "--opend").and_then(|v| v.rsplit_once(':').map(|(h, p)| (h.to_string(), p.parse().unwrap_or(11111)))).unwrap_or(("127.0.0.1".into(), 11111));
    // Build from defaults (simulate env, default limits) and keep any existing limits/env the operator set.
    let mut c: Config = serde_json::from_value(json!({ "server": server, "token": token, "name": name })).unwrap_or_else(|e| die(&e.to_string()));
    if let Ok(old) = Config::load(&config_path()) { c.limits = old.limits; c.trd_env = old.trd_env; c.degraded = old.degraded; c.check_symbol = old.check_symbol; }
    c.opend_host = host; c.opend_port = port;
    if let Some(f) = arg(args, "--firm") { c.firm = f; }
    if let Some(m) = arg(args, "--market") { c.market = m; }
    if let Some(i) = &inst {
        // Own state, and its own (absent) real-trading permission: an instance never inherits allow-live.
        c.state_dir = std::path::PathBuf::from(format!("/var/lib/raistrade-agent-{i}"));
        c.live_confirm_file = std::path::PathBuf::from(format!("{CONFIG_DIR}/{i}.LIVE_CONFIRMED"));
        c.trade_pwd_file = std::path::PathBuf::from(format!("{CONFIG_DIR}/{i}.trade_pwd.md5"));
    }
    println!("→ Contacting {} …", c.server);
    heartbeat(&c, None, json!({})).unwrap_or_else(|e| die(&format!("RaisTrade refused the agent: {e}")));
    let data = serde_json::to_vec_pretty(&c).unwrap_or_else(|e| die(&e.to_string()));
    util::write_private(Path::new(&config_path()), &data).unwrap_or_else(|e| die(&format!("cannot write config (run with sudo): {e}")));
    let svc_user = user_exists(SERVICE_USER);
    if svc_user {
        let _ = Command::new("chown").args([&format!("{SERVICE_USER}:{SERVICE_USER}"), &config_path()]).status();
        let _ = Command::new("chown").args([&format!("root:{SERVICE_USER}"), CONFIG_DIR]).status();
        let _ = Command::new("chmod").args(["750", CONFIG_DIR]).status();
    }
    let user = if svc_user { SERVICE_USER } else { "root" };
    let (svc, state, envline) = match &inst {
        Some(i) => (format!("raistrade-agent-{i}"), format!("raistrade-agent-{i}"), format!("Environment=RAISTRADE_AGENT_CONFIG={CONFIG_DIR}/{i}.json\n")),
        None => ("raistrade-agent".to_string(), "raistrade-agent".to_string(), String::new()),
    };
    let unit = format!("[Unit]\nDescription=RaisTrade moomoo OpenD agent ({svc}, {})\nAfter=network-online.target\nWants=network-online.target\n\n[Service]\n{envline}ExecStart={BIN} run\nRestart=always\nRestartSec=5\nUser={user}\nGroup={user}\nStateDirectory={state}\nStateDirectoryMode=0700\nNoNewPrivileges=true\nProtectSystem=strict\nProtectHome=true\nPrivateTmp=true\nReadOnlyPaths={CONFIG_DIR}\n\n[Install]\nWantedBy=multi-user.target\n", c.market);
    let unit_path = if inst.is_some() { format!("/etc/systemd/system/{svc}.service") } else { UNIT.to_string() };
    fs::write(&unit_path, unit).unwrap_or_else(|e| die(&format!("cannot write systemd unit: {e}")));
    systemctl(&["daemon-reload"]);
    if !systemctl(&["enable", "--now", &svc]) { systemctl(&["restart", &svc]); }
    systemctl(&["restart", &svc]);
    println!("✓ Connected as \"{}\" ({} market) — running as user `{user}` (systemctl status {svc}).", c.name, c.market);
    println!("  Trading environment: simulate. Limits: {CONFIG_DIR}/config.json → \"limits\".");
    if !svc_user { println!("  ! Service user `{SERVICE_USER}` not found — re-run the installer to create it."); }
}

fn update() {
    let c = load();
    let base = c.server.trim_end_matches('/');
    let meta: Value = agent().get(&format!("{base}/agent/version.json")).call().map_err(|e| e.to_string()).and_then(|r| r.into_json().map_err(|e| e.to_string())).unwrap_or_else(|e| die(&e));
    let latest = meta["version"].as_str().unwrap_or("");
    if latest == VERSION && !env::args().any(|a| a == "--force") { println!("✓ Already on the latest version ({VERSION})."); return; }
    let mut bytes = vec![];
    agent().get(&format!("{base}/agent/raistrade-agent-x86_64")).call().unwrap_or_else(|e| die(&e.to_string()))
        .into_reader().read_to_end(&mut bytes).unwrap_or_else(|e| die(&format!("download failed: {e}")));
    let sum = Sha256::digest(&bytes).iter().map(|b| format!("{b:02x}")).collect::<String>();
    if Some(sum.as_str()) != meta["sha256"].as_str() { die("checksum mismatch — update aborted"); }
    // Releases must be signed with the pinned release key; downgrades need --force.
    sign::verify(sign::RELEASE_KEY, &bytes, meta["sig"].as_str().unwrap_or("")).unwrap_or_else(|e| die(&format!("release signature check failed: {e} — update aborted")));
    if ver(latest) < ver(VERSION) && !env::args().any(|a| a == "--force") { die(&format!("{latest} is older than the installed {VERSION} — refusing to downgrade (use --force)")); }
    let tmp = format!("{BIN}.new");
    fs::write(&tmp, &bytes).unwrap_or_else(|e| die(&e.to_string()));
    let _ = Command::new("chmod").args(["755", &tmp]).status();
    let _ = fs::copy(BIN, format!("{BIN}.prev")); // previous binary kept for manual rollback
    fs::rename(&tmp, BIN).unwrap_or_else(|e| die(&e.to_string()));
    let t0 = util::now_ms();
    restart_all();
    println!("→ Installed {latest}; waiting for it to report healthy …");
    // Automatic rollback: the new release must start, reach RaisTrade and write health within 90 s.
    let health = c.state_dir.join("health.json");
    for _ in 0..45 {
        thread::sleep(Duration::from_secs(2));
        let h: Value = fs::read(&health).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or(Value::Null);
        if h["version"] == latest && h["at"].as_u64().unwrap_or(0) > t0 && h["heartbeat_ok"] == true {
            println!("✓ Updated {VERSION} → {latest}; healthy (previous binary kept at {BIN}.prev).");
            return;
        }
    }
    eprintln!("✕ {latest} did not become healthy — rolling back to {VERSION}.");
    let _ = fs::copy(format!("{BIN}.prev"), BIN);
    let _ = Command::new("chmod").args(["755", BIN]).status();
    restart_all();
    die(&format!("rolled back to {VERSION}"));
}

fn uninstall() {
    systemctl(&["disable", "--now", "raistrade-agent"]);
    let _ = fs::remove_file(UNIT);
    systemctl(&["daemon-reload"]);
    let _ = fs::remove_dir_all(CONFIG_DIR);
    let _ = fs::remove_dir_all(OPT);
    let _ = fs::remove_dir_all(config::DEFAULT_STATE_DIR);
    let _ = fs::remove_file(BIN);
    let _ = fs::remove_file("/usr/bin/raistrade-agent");
    let _ = fs::remove_file(format!("{BIN}.prev"));
    if user_exists(SERVICE_USER) { let _ = Command::new("userdel").arg(SERVICE_USER).status(); }
    println!("✓ RaisTrade agent removed (service, user, config, state, helper and binary). OpenD itself was not touched.");
    println!("  You can also delete the agent in RaisTrade → ⚙ Settings.");
}

/// Kill switch: works offline. Writes the halt file (gate refuses new orders), then cancels all open orders.
fn halt_cmd(args: &[String]) {
    let c = load();
    let reason = arg(args, "--reason").unwrap_or_else(|| "manual halt from the command line".into());
    halt::set_halt(&c.state_dir, &reason).unwrap_or_else(|e| die(&format!("cannot write halt file: {e}")));
    println!("■ HALTED — new orders are blocked ({}).", halt::halt_file(&c.state_dir).display());
    let client = opend::Client::from_config(&c);
    match gate::Gate::open(&c, &client).and_then(|mut g| g.cancel_all()) {
        Ok(ids) => println!("✓ Cancelled {} open paper order(s).", ids.len()),
        Err(e) => println!("! Could not cancel open paper orders: {e} — orders stay blocked; retry when OpenD is reachable."),
    }
    if c.live_allowed().is_ok() {
        // Real orders: OpenD needs the unlock before it accepts cancels.
        match gate::Gate::open_live(&c, &client).and_then(|mut g| { g.unlock()?; g.cancel_all() }) {
            Ok(ids) => println!("✓ Cancelled {} open REAL order(s).", ids.len()),
            Err(e) => println!("! Could not cancel open real orders: {e} — cancel them in the moomoo app."),
        }
    }
    fix_state_owner(&c);
}

/// One-time host step that permits real-money trading. RaisTrade can then switch it on and off.
fn allow_live() {
    use md5::{Digest, Md5};
    use std::io::{BufRead, Write};
    if !is_root() { die("run with sudo"); }
    let c = load();
    println!("⚠  REAL-MONEY TRADING on moomoo account {} via OpenD {}:{}", c.firm, c.opend_host, c.opend_port);
    println!("   After this, the switch in RaisTrade (⚙ Settings → OpenD agents) turns real trading on and off.");
    println!("   Real orders use these limits (edit \"live_limits\" in {}):", config_path());
    println!("   {}", serde_json::to_string(&c.live_limits).unwrap_or_default());
    if c.live_limits.allowed_symbols.is_empty() { println!("   ! allowed_symbols is empty — nothing can be traded for real until you add symbols."); }
    println!("\nType exactly:  {}", config::LIVE_CONFIRM_PHRASE);
    print!("> "); let _ = std::io::stdout().flush();
    let mut line = String::new();
    let stdin = std::io::stdin();
    let _ = stdin.lock().read_line(&mut line);
    if line.trim() != config::LIVE_CONFIRM_PHRASE { die("phrase did not match — nothing changed"); }
    print!("moomoo TRADE password (hidden; stored on this host only, as an MD5 hash): "); let _ = std::io::stdout().flush();
    let _ = Command::new("stty").arg("-echo").stdin(std::process::Stdio::inherit()).status();
    let mut pwd = String::new();
    let _ = stdin.lock().read_line(&mut pwd);
    let _ = Command::new("stty").arg("echo").stdin(std::process::Stdio::inherit()).status();
    println!();
    let pwd = pwd.trim_end_matches(['\n', '\r']);
    if pwd.is_empty() { die("empty password — nothing changed"); }
    let hash: String = Md5::digest(pwd.as_bytes()).iter().map(|b| format!("{b:02x}")).collect();
    util::write_private(&c.trade_pwd_file, hash.as_bytes()).unwrap_or_else(|e| die(&format!("cannot write {}: {e}", c.trade_pwd_file.display())));
    util::write_private(&c.live_confirm_file, config::LIVE_CONFIRM_PHRASE.as_bytes()).unwrap_or_else(|e| die(&e.to_string()));
    if user_exists(SERVICE_USER) {
        for f in [&c.trade_pwd_file, &c.live_confirm_file] { let _ = Command::new("chown").args([&format!("{SERVICE_USER}:{SERVICE_USER}"), &f.to_string_lossy().to_string()]).status(); }
    }
    systemctl(&["restart", "raistrade-agent"]);
    println!("✓ Real trading is ALLOWED on this host. It stays OFF until you switch it on in RaisTrade.");
    println!("  Undo any time: sudo raistrade-agent revoke-live");
}

fn revoke_live() {
    if !is_root() { die("run with sudo"); }
    let c = load();
    let _ = fs::remove_file(&c.trade_pwd_file);
    let _ = fs::remove_file(&c.live_confirm_file);
    systemctl(&["restart", "raistrade-agent"]);
    println!("✓ Real trading is no longer allowed on this host (stored trade password deleted). Paper trading continues.");
}

fn resume_cmd() {
    let c = load();
    halt::clear_halt(&c.state_dir).unwrap_or_else(|e| die(&format!("cannot remove halt file: {e}")));
    println!("✓ Resumed — the halt file is removed. Orders are allowed again (still subject to limits).");
}

fn print_json(v: &Value) { println!("{}", serde_json::to_string_pretty(v).unwrap_or_else(|_| v.to_string())); }

fn main() {
    let args: Vec<String> = env::args().collect();
    match args.get(1).map(String::as_str) {
        Some("run") => run(),
        Some("connect") => connect(&args),
        Some("check") => { let c = load(); let client = opend::Client::from_config(&c); print_json(&checks::checks(&c, &client, None)); fix_state_owner(&c); }
        Some("status") => {
            let c = load();
            println!("server  {}\nname    {}\nopend   {}:{}\nversion {VERSION}", c.server, c.name, c.opend_host, c.opend_port);
            if let Ok(h) = fs::read_to_string(c.state_dir.join("health.json")) { println!("service {h}"); }
            let eng = strategy::Engine::open(&c.state_dir, sign::BUNDLE_KEY, &c.name);
            println!("bundles {}", eng.store.versions());
            print_json(&json!({ "opend": checks::opend_status(&c), "safety": checks::safety(&c) }));
        }
        Some("halt") => halt_cmd(&args),
        Some("resume") => resume_cmd(),
        Some("allow-live") => allow_live(),
        Some("revoke-live") => revoke_live(),
        Some("update") => update(),
        Some("uninstall") => uninstall(),
        Some("version") | Some("--version") => println!("raistrade-agent {VERSION}"),
        _ => println!("raistrade-agent {VERSION}\n\nUsage:\n  raistrade-agent connect --token <TOKEN> [--name NAME] [--server URL] [--opend 127.0.0.1:11111] [--firm FUTUMY] [--market US]\n  raistrade-agent run                 (service loop)\n  raistrade-agent check               (run all checks now and print them)\n  raistrade-agent status\n  raistrade-agent halt [--reason ..]  (kill switch: block new orders + cancel all open orders, works offline)\n  raistrade-agent resume              (remove the halt)\n  raistrade-agent allow-live          (one-time: permit real-money trading; then switch it on in RaisTrade)\n  raistrade-agent revoke-live         (remove that permission and the stored trade password)\n  raistrade-agent update\n  raistrade-agent uninstall"),
    }
}
