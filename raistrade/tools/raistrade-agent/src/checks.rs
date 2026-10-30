//! Diagnostics: host info, OpenD reachability, moomoo login/accounts, and an order-cycle test that
//! goes through the order gate (limits + halt + simulate) with guaranteed cleanup.

use crate::config::Config;
use crate::gate::{new_client_order_id, Gate};
use crate::halt;
use crate::opend::Client;
use crate::limits::{OrderReq, OrderRole, Side};
use serde_json::{json, Value};
use std::{env, fs, net::{TcpStream, ToSocketAddrs}, process::Command, time::{Duration, Instant}};

fn sh(cmd: &str, a: &[&str]) -> Option<String> { Command::new(cmd).args(a).output().ok().filter(|o| o.status.success()).map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string()) }
fn read(p: &str) -> String { fs::read_to_string(p).unwrap_or_default() }

pub fn host_info() -> Value {
    let os = read("/etc/os-release").lines().find_map(|l| l.strip_prefix("PRETTY_NAME=").map(|v| v.trim_matches('"').to_string())).unwrap_or_default();
    let mem = read("/proc/meminfo");
    let kb = |k: &str| mem.lines().find(|l| l.starts_with(k)).and_then(|l| l.split_whitespace().nth(1)).and_then(|v| v.parse::<u64>().ok()).unwrap_or(0);
    let disk = sh("df", &["-Pk", "/"]).and_then(|o| o.lines().nth(1).map(|l| l.split_whitespace().map(String::from).collect::<Vec<_>>()));
    let uptime = read("/proc/uptime").split_whitespace().next().and_then(|v| v.parse::<f64>().ok()).unwrap_or(0.0);
    json!({
        "hostname": read("/proc/sys/kernel/hostname").trim(), "os": os, "kernel": read("/proc/sys/kernel/osrelease").trim(), "arch": env::consts::ARCH,
        "cpus": read("/proc/cpuinfo").lines().filter(|l| l.starts_with("processor")).count(),
        "load": read("/proc/loadavg").split_whitespace().take(3).collect::<Vec<_>>().join(" "),
        "mem_total_mb": kb("MemTotal:") / 1024, "mem_avail_mb": kb("MemAvailable:") / 1024,
        "disk_total_gb": disk.as_ref().and_then(|d| d.get(1)?.parse::<u64>().ok()).map(|v| v / 1048576),
        "disk_free_gb": disk.as_ref().and_then(|d| d.get(3)?.parse::<u64>().ok()).map(|v| v / 1048576),
        "uptime_h": (uptime / 3600.0 * 10.0).round() / 10.0,
        "time_sync": sh("timedatectl", &["show", "-p", "NTPSynchronized", "--value"]).unwrap_or_else(|| "unknown".into()),
        "agent_version": env!("CARGO_PKG_VERSION"),
    })
}

pub fn opend_status(c: &Config) -> Value {
    let t0 = Instant::now();
    let reachable = format!("{}:{}", c.opend_host, c.opend_port).to_socket_addrs().ok().and_then(|mut a| a.next())
        .map(|a| TcpStream::connect_timeout(&a, Duration::from_secs(2)).is_ok()).unwrap_or(false);
    let ms = t0.elapsed().as_millis();
    let procs: Vec<String> = fs::read_dir("/proc").into_iter().flatten().flatten()
        .filter_map(|e| fs::read_to_string(e.path().join("comm")).ok()).map(|s| s.trim().to_string())
        .filter(|s| { let l = s.to_lowercase(); l.contains("opend") || l.contains("futuopend") }).collect();
    json!({ "address": format!("{}:{}", c.opend_host, c.opend_port), "port_open": reachable, "connect_ms": ms, "process": procs.first(), "running": !procs.is_empty() })
}

/// Safety state reported with every heartbeat and check.
pub fn safety(c: &Config) -> Value {
    json!({
        "trd_env": "simulate",
        "live_host_allowed": c.live_allowed().is_ok(), "live_limits": c.live_limits,
        "halted": halt::is_halted(&c.state_dir), "limits": c.limits,
    })
}

fn item(list: &mut Vec<Value>, name: &str, level: &str, detail: impl Into<String>) {
    list.push(json!({ "name": name, "ok": level != "fail", "level": level, "detail": detail.into() }));
}

/// OpenD status plus the native API session state.
pub fn opend_link(c: &Config, client: &Client) -> Value {
    let mut o = opend_status(c);
    o["link"] = serde_json::to_value(client.status()).unwrap_or(Value::Null);
    o
}

pub fn checks(c: &Config, client: &Client, gate: Option<&mut Gate>) -> Value {
    let mut list: Vec<Value> = vec![];
    let h = host_info();
    let free = h["disk_free_gb"].as_u64().unwrap_or(0);
    item(&mut list, "Host", "ok", format!("{} · {} CPU · {} MB free RAM · {} GB free disk", h["os"].as_str().unwrap_or("?"), h["cpus"], h["mem_avail_mb"], free));
    if free < 1 { item(&mut list, "Disk space", "warn", "less than 1 GB free"); }
    item(&mut list, "Trading environment", "ok", match c.live_allowed() {
        Ok(()) => "paper by default · real trading allowed on this host (also needs the switch in RaisTrade)".to_string(),
        Err(e) => format!("paper · {e}"),
    });
    if let Some(r) = halt::is_halted(&c.state_dir) { item(&mut list, "Kill switch", "warn", format!("HALTED — {}", r.trim())); } else { item(&mut list, "Kill switch", "ok", "not halted"); }
    let o = opend_link(c, client);
    let running = o["running"].as_bool() == Some(true);
    item(&mut list, "OpenD process", if running { "ok" } else { "warn" }, o["process"].as_str().map(|p| format!("running ({p})")).unwrap_or_else(|| "no OpenD process seen on this host".into()));
    let open = o["port_open"].as_bool() == Some(true);
    item(&mut list, "OpenD port", if open { "ok" } else { "fail" }, format!("{} {} ({} ms)", o["address"].as_str().unwrap_or(""), if open { "accepting connections" } else { "not reachable" }, o["connect_ms"]));
    let link = client.status();
    if open && !link.connected { item(&mut list, "OpenD API session", "fail", link.last_error.clone().unwrap_or_else(|| "not connected".into())); }
    if link.connected {
        item(&mut list, "OpenD API session", "ok", format!("native client · OpenD {} · keep-alive {}s{}{}", link.server_ver, link.keepalive_secs,
            link.last_rtt_ms.map(|r| format!(" · rtt {r} ms")).unwrap_or_default(), if link.sessions > 1 { format!(" · {} reconnects", link.sessions - 1) } else { String::new() }));
        match client.global_state() {
            Ok(s) => {
                let (q, t) = (s.qot_logined, s.trd_logined);
                item(&mut list, "moomoo quote login", if q { "ok" } else { "fail" }, if q { "logged in" } else { "OpenD is not logged in to quotes — relogin required" });
                item(&mut list, "moomoo trade login", if t { "ok" } else { "fail" }, if t { "logged in" } else { "OpenD is not logged in to trading — relogin required" });
                if q && t { trading_checks(c, client, gate, &mut list); }
            }
            Err(e) => item(&mut list, "OpenD global state", "fail", e),
        }
    }
    let fails = list.iter().filter(|v| v["level"] == "fail").count();
    json!({ "ok": fails == 0, "fails": fails, "checks": list, "host": h, "opend": o, "safety": safety(c) })
}

fn trading_checks(c: &Config, client: &Client, gate: Option<&mut Gate>, list: &mut Vec<Value>) {
    let code = c.check_symbol.clone();
    let last = match client.last_price(&code) {
        Ok(p) => { item(list, "Market data", "ok", format!("{code} last price {p}")); p }
        Err(e) => { item(list, "Market data", "warn", format!("no quote for {code}: {e}")); 0.0 }
    };
    match client.accounts() {
        Ok(a) => {
            let paper = a.iter().filter(|x| x.trd_env == crate::pb::TRD_ENV_SIMULATE).count();
            item(list, "Trading accounts", if paper > 0 { "ok" } else { "fail" }, format!("{} real, {paper} paper ({}, {})", a.len() - paper, c.market, c.firm));
        }
        Err(e) => { item(list, "Trading accounts", "fail", e); return; }
    }
    let link = client.status();
    match &link.paper_account { Some(a) => item(list, "Paper account", "ok", format!("{a} · order + fill pushes subscribed")), None => { item(list, "Paper account", "fail", link.account_error.unwrap_or_default()); return; } }
    match client.funds() { Ok(f) => item(list, "Account funds", "ok", format!("paper cash {}", f.cash)), Err(e) => item(list, "Account funds", "fail", e) }
    match client.positions() { Ok(p) => item(list, "Positions query", "ok", format!("{} positions", p.len())), Err(e) => item(list, "Positions query", "fail", e) }
    match gate {
        Some(g) => order_cycle(c, last, g, list),
        None => match Gate::open(c, client) { Ok(mut g) => order_cycle(c, last, &mut g, list), Err(e) => item(list, "Order gate", "fail", e.to_string()) },
    }
    item(list, "Real-money trading", "info", "not available in this agent build (simulate only)");
}

/// Paper order cycle through the gate: place far from market → query → modify → cancel, then
/// (always, like a `finally`) verify the order is gone and cancel again if it isn't.
fn order_cycle(c: &Config, last: f64, gate: &mut Gate, list: &mut Vec<Value>) {
    if !c.limits.allowed_symbols.iter().any(|s| s == &c.check_symbol) { item(list, "Order cycle", "warn", format!("skipped: {} is not in allowed_symbols", c.check_symbol)); return; }
    if last <= 0.0 { item(list, "Order cycle", "warn", "skipped: no reference price"); return; }
    let price = ((last * 0.5).max(0.01) * 100.0).round() / 100.0;
    let tag: String = c.name.chars().filter(|ch| ch.is_ascii_alphanumeric()).take(12).collect();
    let cid = new_client_order_id(&format!("chk{tag}"));
    let req = OrderReq { client_order_id: cid.clone(), symbol: c.check_symbol.clone(), side: Side::Buy, qty: 1.0, price, role: OrderRole::Entry, stop_price: None, extended: false };
    match gate.submit(req) {
        Ok(_) => item(list, "Place order", "ok", format!("paper limit BUY 1 {} @ {price} via the gate (client id {})", c.check_symbol, &cid[cid.len().saturating_sub(8)..])),
        Err(e) => { item(list, "Place order", if matches!(e, crate::gate::GateError::Halted(_)) { "warn" } else { "fail" }, e.to_string()); return; }
    }
    // Body — any step may fail; cleanup below always runs.
    match gate.status(&cid) { Ok(s) => item(list, "Query order", "ok", format!("status {s}")), Err(e) => item(list, "Query order", "fail", e.to_string()) }
    match gate.modify(&cid, 1.0, ((price * 0.98) * 100.0).round() / 100.0) { Ok(()) => item(list, "Modify order", "ok", "price changed (re-checked against limits)"), Err(e) => item(list, "Modify order", "fail", e.to_string()) }
    match gate.cancel(&cid) { Ok(()) => item(list, "Cancel order", "ok", "cancel sent"), Err(e) => item(list, "Cancel order", "fail", e.to_string()) }
    // Finally: confirm the order is gone; retry cancel up to 3 times.
    let mut final_status = String::new();
    for attempt in 0..4 {
        std::thread::sleep(Duration::from_millis(800));
        let _ = gate.pump();
        final_status = gate.status(&cid).unwrap_or_else(|e| format!("unknown ({e})"));
        if final_status.to_uppercase().contains("CANCEL") || final_status.to_uppercase().contains("FAIL") || final_status.contains("NOT_FOUND") { break; }
        if attempt < 3 { let _ = gate.cancel(&cid); }
    }
    let clean = final_status.to_uppercase().contains("CANCEL") || final_status.contains("NOT_FOUND");
    item(list, "Order cleaned up", if clean { "ok" } else { "fail" }, format!("final status {final_status}"));
}

