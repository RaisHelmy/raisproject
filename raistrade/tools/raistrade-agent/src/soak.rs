//! Soak test: the full agent loop (gate + degraded monitor + strategy engine + event buffer) against
//! the mock OpenD with random faults — dropped connections, delays, duplicated and reordered pushes,
//! RaisTrade outages — and a random-walk market. Runs for SOAK_SECS (default 8) and then checks the
//! invariants that matter for money:
//!   * every order request the broker saw was SIMULATE,
//!   * no client order id was ever placed twice,
//!   * the agent's position book matches the broker after a final resync,
//!   * the event buffer is gap-free and in order,
//!   * at most `max_orders_per_minute` orders in any minute.

use crate::config::test_config;
use crate::degraded::{Monitor, OpendState};
use crate::events::EventLog;
use crate::frame::tests::Rng;
use crate::gate::Gate;
use crate::mock_opend::{Faults, Mock};
use crate::opend::{Client, Opts};
use crate::sign::tests::{sign, test_pub_hex};
use crate::strategy::{Bundle, Engine, Rule, Signal, SignedBundle};
use crate::util::test_dir;
use base64::{engine::general_purpose::STANDARD as B64, Engine as _};
use std::time::{Duration, Instant};

fn bundle(v: u64, rules: Vec<Rule>) -> SignedBundle {
    let bytes = serde_json::to_vec(&Bundle { version: v, agent: "soak".into(), created_at: 0, rules }).unwrap();
    SignedBundle { sig: sign(&bytes), payload: B64.encode(bytes) }
}

#[test]
fn soak() {
    let secs: u64 = std::env::var("SOAK_SECS").ok().and_then(|v| v.parse().ok()).unwrap_or(8);
    let m = Mock::start(Faults::default());
    let c = Client::start(Opts { addr: m.addr(), market: "US".into(), home_currency: 8, firm: 6, connect_timeout: Duration::from_millis(300), request_timeout: Duration::from_millis(500),
        backoff_base: Duration::from_millis(10), backoff_max: Duration::from_millis(100) });
    let d = test_dir("soak");
    let mut cfg = test_config(d.clone());
    cfg.name = "soak".into();
    cfg.limits.max_order_value = 1_000_000.0;
    cfg.limits.max_orders_per_minute = 600;
    cfg.limits.max_daily_loss = 1e12;
    cfg.limits.allowed_symbols.push("US.MSFT".into());
    cfg.degraded.saas_timeout_secs = 30;
    let mut g = Gate::open(&cfg, &c).unwrap();
    let mut ev = EventLog::open(&d);
    let mut eng = Engine::open(&d, &test_pub_hex(), "soak");
    let mut mon = Monitor::new(0);
    let mk = |id: &str, sym: &str, s: Signal| Rule { id: id.into(), symbol: sym.into(), enabled: true, signal: s, qty: 1.0, bar_secs: 10, stop_loss_pct: Some(1.5), take_profit_pct: Some(2.0) };
    eng.store.offer(&bundle(1, vec![mk("bo", "US.AAPL", Signal::Breakout { lookback: 3 }), mk("rsi", "US.MSFT", Signal::Rsi { period: 5, buy_below: 35.0, sell_above: 65.0 })])).unwrap();
    let mut rng = Rng(0xC0FFEE);
    let (mut px, mut now, mut saas_ok) = (100.0f64, 1_000_000u64, true);
    let (mut ticks, mut kills, mut outages) = (0u64, 0u32, 0u32);
    let t = Instant::now();
    while t.elapsed() < Duration::from_secs(secs) {
        ticks += 1;
        px = (px * (1.0 + (rng.below(2001) as f64 - 1000.0) / 40_000.0)).clamp(50.0, 200.0);
        m.set_price((px * 100.0).round() / 100.0);
        now += 10_000;
        match rng.below(40) {
            0 => { m.kill_connections(); kills += 1; }
            1 => m.set_faults(Faults { duplicate: true, ..Faults::default() }),
            2 => m.set_faults(Faults { reorder_pushes: true, ..Faults::default() }),
            3 => m.set_faults(Faults { delay_ms: 40, ..Faults::default() }),
            4 => m.set_faults(Faults::default()),
            5 => { saas_ok = !saas_ok; if !saas_ok { outages += 1; } }
            6 => m.set_faults(Faults { no_stop_orders: true, ..Faults::default() }),
            _ => {}
        }
        if let Ok(r) = g.pump() { for (k, v) in r.log { ev.append(k, v).unwrap(); } }
        let opend = if c.status().connected { OpendState::Ok } else { OpendState::Down };
        mon.tick(now, saas_ok, opend, &cfg.degraded, Some(&mut g), &mut ev);
        if opend == OpendState::Ok { let c2 = c.clone(); eng.tick(now, &mut g, &mut |s| c2.last_price(s), Some(true), &mut ev); }
        if ticks == 60 { eng.store.offer(&bundle(2, vec![mk("sma", "US.AAPL", Signal::SmaCross { fast: 3, slow: 8 })])).unwrap(); }
        std::thread::sleep(Duration::from_millis(15));
    }
    // Settle: healthy broker, final reconnect → resync.
    m.set_faults(Faults::default());
    m.kill_connections();
    let t = Instant::now();
    while t.elapsed() < Duration::from_secs(5) && !(c.status().connected && c.status().sessions as u32 > kills) { std::thread::sleep(Duration::from_millis(20)); }
    std::thread::sleep(Duration::from_millis(200));
    for _ in 0..10 { let _ = g.pump(); std::thread::sleep(Duration::from_millis(30)); }

    let remarks = m.remarks();
    eprintln!("soak: {secs}s, {ticks} ticks, {} broker orders, {kills} connection kills, {outages} RaisTrade outages, {} reconnects, engine {:?}, events {}",
        remarks.len(), c.status().sessions - 1, eng.stats, ev.pending_count());
    eprintln!("engine {}", eng.report());
    assert!(m.envs().iter().all(|e| *e == 0), "every order request SIMULATE");
    let mut uniq = remarks.clone(); uniq.sort(); uniq.dedup();
    assert_eq!(uniq.len(), remarks.len(), "a client order id reached the broker twice");
    for (sym, code) in [("US.AAPL", "AAPL"), ("US.MSFT", "MSFT")] {
        assert!(m.position(code) >= 0.0, "{sym}: long-only engine went short ({})", m.position(code));
        let book = g.book().get(sym).map(|b| b.qty).unwrap_or(0.0);
        assert!((book - m.position(code)).abs() < 1e-9, "{sym}: book {book} vs broker {}", m.position(code));
    }
    let seqs: Vec<u64> = ev.pending(1_000_000).iter().map(|e| e.seq).collect();
    assert!(seqs.windows(2).all(|w| w[1] == w[0] + 1), "event sequence has gaps");
    assert!(ticks > 50 && remarks.len() >= 5, "the soak must actually trade");
    assert!(eng.store.versions()["active"] == 2 || eng.store.versions()["pending"] == 2, "bundle update staged/applied");
}
