//! Test-only mock of moomoo OpenD speaking the real wire protocol, with fault injection:
//! response delays, duplicated responses, corrupt frames, muted connections (keep-alive loss),
//! killed connections, out-of-order pushes, and a "crash after receiving an order" mode.

use crate::frame;
use crate::pb::{self, id, trd_common::{Order, OrderFill, Position}};
use prost::Message;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

pub const REAL_ACC: u64 = 281756479345011985;
pub const PAPER_ACC: u64 = 281756479345015093;

#[derive(Clone, Debug)]
pub struct Faults {
    pub delay_ms: u64,
    pub duplicate: bool,
    pub garbage: bool,
    pub mute: bool,
    pub keepalive_secs: i32,
    /// Send each order's pushes newest-first.
    pub reorder_pushes: bool,
    /// Record the next place-order request, then drop the connection without answering.
    pub drop_on_place: bool,
    /// Behave like a moomoo paper account: refuse OrderType_Stop.
    pub no_stop_orders: bool,
    /// Behave like a moomoo paper account: no Trd_UpdateOrderFill pushes (only order status + positions).
    pub no_fill_pushes: bool,
}
impl Default for Faults {
    fn default() -> Self { Faults { delay_ms: 0, duplicate: false, garbage: false, mute: false, keepalive_secs: 10, reorder_pushes: false, drop_on_place: false, no_stop_orders: false, no_fill_pushes: false } }
}

#[derive(Default)]
struct State { unlocks: u32, faults: Faults, orders: Vec<Order>, fills: u64, positions: Vec<Position>, envs: Vec<i32>, orders_received: u32, sub_acc_calls: u32, generation: u64, stopped: bool, price: f64 }

pub struct Mock { addr: String, st: Arc<Mutex<State>> }

fn lock(st: &Mutex<State>) -> std::sync::MutexGuard<'_, State> { st.lock().unwrap_or_else(|p| p.into_inner()) }

impl Mock {
    pub fn start(faults: Faults) -> Mock {
        let st = Arc::new(Mutex::new(State { faults, price: 100.0, ..State::default() }));
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        l.set_nonblocking(true).unwrap();
        let addr = l.local_addr().unwrap().to_string();
        let st2 = st.clone();
        std::thread::spawn(move || {
            let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
            rt.block_on(async move {
                let l = tokio::net::TcpListener::from_std(l).unwrap();
                loop {
                    if lock(&st2).stopped { return; }
                    if let Ok(Ok((s, _))) = tokio::time::timeout(Duration::from_millis(20), l.accept()).await { tokio::spawn(conn(s, st2.clone())); }
                }
            });
        });
        Mock { addr, st }
    }
    pub fn addr(&self) -> String { self.addr.clone() }
    pub fn set_faults(&self, f: Faults) { lock(&self.st).faults = f; }
    pub fn kill_connections(&self) { lock(&self.st).generation += 1; }
    pub fn stop(&self) { let mut s = lock(&self.st); s.stopped = true; s.generation += 1; }
    pub fn sub_acc_calls(&self) -> u32 { lock(&self.st).sub_acc_calls }
    pub fn orders_received(&self) -> u32 { lock(&self.st).orders_received }
    pub fn envs(&self) -> Vec<i32> { lock(&self.st).envs.clone() }
    pub fn unlocks(&self) -> u32 { lock(&self.st).unlocks }
    pub fn open_orders(&self) -> usize { lock(&self.st).orders.iter().filter(|o| matches!(o.order_status, 1 | 2 | 5 | 10)).count() }
    pub fn set_price(&self, p: f64) { lock(&self.st).price = p; }
    /// Client order ids (remarks) of every order the broker accepted, in order.
    pub fn remarks(&self) -> Vec<String> { lock(&self.st).orders.iter().filter_map(|o| o.remark.clone()).collect() }
    /// Net position per code.
    pub fn position(&self, code: &str) -> f64 { lock(&self.st).positions.iter().filter(|p| p.code == code).map(|p| p.qty).sum() }
}

impl Drop for Mock { fn drop(&mut self) { self.stop(); } }

fn rsp<T: Message>(ret: i32, s2c: Option<T>) -> Vec<u8> {
    // Every Response has the same field layout: retType=1, retMsg=2, errCode=3, s2c=4.
    #[derive(Clone, PartialEq, Message)]
    struct Generic { #[prost(int32, required, tag = "1")] ret_type: i32, #[prost(string, optional, tag = "2")] ret_msg: Option<String>, #[prost(bytes = "vec", optional, tag = "4")] s2c: Option<Vec<u8>> }
    Generic { ret_type: ret, ret_msg: (ret != 0).then(|| "mock error".into()), s2c: s2c.map(|s| s.encode_to_vec()) }.encode_to_vec()
}

fn hdr(env: i32) -> pb::trd_common::TrdHeader { pb::trd_common::TrdHeader { trd_env: env, acc_id: PAPER_ACC, trd_market: 2, jp_acc_type: None } }
fn ts() -> f64 { crate::util::now_ms() as f64 / 1000.0 }

fn order_push(o: &Order) -> Vec<u8> { frame::encode(id::TRD_UPDATE_ORDER, 0, &rsp(0, Some(pb::trd_update_order::S2c { header: hdr(0), order: o.clone() }))) }
fn fill_push(f: &OrderFill) -> Vec<u8> { frame::encode(id::TRD_UPDATE_ORDER_FILL, 0, &rsp(0, Some(pb::trd_update_order_fill::S2c { header: hdr(0), order_fill: f.clone() }))) }

/// Fills `o` completely if its limit crosses the mock price; returns the pushes to send.
fn try_fill(s: &mut State, i: usize) -> Vec<Vec<u8>> {
    let px = s.price;
    let o = &s.orders[i];
    let crosses = if o.order_type == 10 {
        // Stop (market): triggers when the price reaches auxPrice, fills at the market.
        let aux = o.aux_price.unwrap_or(0.0);
        px >= 0.0 && ((o.trd_side == 2 && px <= aux) || (o.trd_side == 1 && px >= aux))
    } else { px < 0.0 || (o.trd_side == 1 && o.price.unwrap_or(0.0) >= px) || (o.trd_side == 2 && o.price.unwrap_or(f64::MAX) <= px) };
    if !crosses || !matches!(o.order_status, 5 | 10) { return vec![]; }
    s.fills += 1;
    let fill_px = if o.order_type == 10 { px } else { o.price.unwrap_or(px) };
    let f = OrderFill { trd_side: o.trd_side, fill_id: 9_000 + s.fills, fill_id_ex: format!("F{}", s.fills), order_id: Some(o.order_id), code: o.code.clone(), name: "Apple".into(),
        qty: o.qty, price: fill_px, create_time: String::new(), sec_market: Some(2), create_timestamp: Some(ts()), ..Default::default() };
    let signed = if o.trd_side == 1 { o.qty } else { -o.qty };
    match s.positions.iter_mut().find(|p| p.code == o.code) {
        Some(p) => { if signed > 0.0 { p.cost_price = Some((p.cost_price.unwrap_or(0.0) * p.qty + fill_px * signed) / (p.qty + signed)); } p.qty += signed; }
        None => s.positions.push(Position { code: o.code.clone(), name: "Apple".into(), qty: signed, cost_price: Some(fill_px), sec_market: Some(2), ..Default::default() }),
    }
    { let o = &mut s.orders[i]; o.order_status = 11; o.fill_qty = Some(o.qty); o.fill_avg_price = Some(fill_px); o.update_timestamp = Some(ts() + 0.001); }
    if s.faults.no_fill_pushes { let o = &s.orders[i]; return vec![order_push(o)]; }
    let o = &s.orders[i];
    vec![fill_push(&f), order_push(o)]
}

/// Returns (response body, pushes to send after it, drop connection).
fn handle(s: &mut State, f: &frame::Frame) -> (Option<Vec<u8>>, Vec<Vec<u8>>, bool) {
    let b = f.body.as_slice();
    match f.proto_id {
        id::INIT_CONNECT => (Some(rsp(0, Some(pb::init_connect::S2c { server_ver: 1011, login_user_id: 777, conn_id: 4242, conn_aes_key: String::new(), keep_alive_interval: s.faults.keepalive_secs, ..Default::default() }))), vec![], false),
        id::GET_GLOBAL_STATE => (Some(rsp(0, Some(pb::get_global_state::S2c { qot_logined: true, trd_logined: true, server_ver: 1011, ..Default::default() }))), vec![], false),
        id::KEEP_ALIVE => (Some(rsp(0, Some(pb::keep_alive::S2c { time: 1 }))), vec![], false),
        id::TRD_GET_ACC_LIST => {
            let a = |env: i32, acc: u64| pb::trd_common::TrdAcc { trd_env: env, acc_id: acc, trd_market_auth_list: vec![2], sim_acc_type: (env == 0).then_some(1), security_firm: (env == 1).then_some(6), ..Default::default() };
            (Some(rsp(0, Some(pb::trd_get_acc_list::S2c { acc_list: vec![a(1, REAL_ACC), a(0, PAPER_ACC)] }))), vec![], false)
        }
        id::TRD_UNLOCK_TRADE => { s.unlocks += 1; (Some(rsp::<pb::trd_unlock_trade::S2c>(0, None)), vec![], false) }
        id::TRD_SUB_ACC_PUSH => { s.sub_acc_calls += 1; (Some(rsp::<pb::trd_sub_acc_push::S2c>(0, None)), vec![], false) /* like real OpenD: no s2c */ }
        id::TRD_GET_FUNDS => (Some(rsp(0, Some(pb::trd_get_funds::S2c { header: hdr(0), funds: Some(pb::trd_common::Funds { cash: 1_000_000.0, ..Default::default() }) }))), vec![], false),
        id::TRD_GET_POSITION_LIST => (Some(rsp(0, Some(pb::trd_get_position_list::S2c { header: hdr(0), position_list: s.positions.clone() }))), vec![], false),
        id::TRD_GET_ORDER_LIST => {
            let c = pb::trd_get_order_list::Request::decode(b).map(|r| r.c2s).unwrap_or_default();
            let ids = c.filter_conditions.map(|f| f.id_list).unwrap_or_default();
            let list = s.orders.iter().filter(|o| (ids.is_empty() || ids.contains(&o.order_id)) && (c.filter_status_list.is_empty() || c.filter_status_list.contains(&o.order_status))).cloned().collect();
            (Some(rsp(0, Some(pb::trd_get_order_list::S2c { header: hdr(0), order_list: list }))), vec![], false)
        }
        id::TRD_PLACE_ORDER => {
            let Ok(r) = pb::trd_place_order::Request::decode(b) else { return (Some(rsp::<pb::trd_place_order::S2c>(-1, None)), vec![], false) };
            let c = r.c2s;
            s.envs.push(c.header.trd_env);
            if c.order_type == 10 && s.faults.no_stop_orders {
                #[derive(Clone, PartialEq, Message)]
                struct E { #[prost(int32, required, tag = "1")] ret_type: i32, #[prost(string, optional, tag = "2")] ret_msg: Option<String> }
                return (Some(E { ret_type: -1, ret_msg: Some("Paper trading does not support Stop order.".into()) }.encode_to_vec()), vec![], false);
            }
            s.orders_received += 1;
            let oid = 1_000 + s.orders.len() as u64;
            s.orders.push(Order { trd_side: c.trd_side, order_type: c.order_type, order_status: 5, order_id: oid, order_id_ex: format!("X{oid}"), code: c.code, name: "Apple".into(),
                qty: c.qty, price: c.price, aux_price: c.aux_price, remark: c.remark, sec_market: c.sec_market, create_timestamp: Some(ts()), update_timestamp: Some(ts()), ..Default::default() });
            let i = s.orders.len() - 1;
            let mut pushes = vec![order_push(&s.orders[i])];
            pushes.extend(try_fill(s, i));
            if s.faults.reorder_pushes { pushes.reverse(); }
            if s.faults.drop_on_place { s.faults.drop_on_place = false; return (None, vec![], true); }
            (Some(rsp(0, Some(pb::trd_place_order::S2c { header: c.header, order_id: Some(oid), order_id_ex: Some(format!("X{oid}")) }))), pushes, false)
        }
        id::TRD_MODIFY_ORDER => {
            let Ok(r) = pb::trd_modify_order::Request::decode(b) else { return (Some(rsp::<pb::trd_modify_order::S2c>(-1, None)), vec![], false) };
            let c = r.c2s;
            s.envs.push(c.header.trd_env);
            let Some(i) = s.orders.iter().position(|o| o.order_id == c.order_id) else { return (Some(rsp::<pb::trd_modify_order::S2c>(-1, None)), vec![], false) };
            let mut pushes = vec![];
            if c.modify_order_op == 2 {
                if matches!(s.orders[i].order_status, 5 | 10) { s.orders[i].order_status = 15; s.orders[i].update_timestamp = Some(ts()); pushes.push(order_push(&s.orders[i])); }
            } else {
                if let Some(q) = c.qty { s.orders[i].qty = q; }
                if let Some(p) = c.price { s.orders[i].price = Some(p); }
                s.orders[i].update_timestamp = Some(ts());
                pushes.push(order_push(&s.orders[i]));
                pushes.extend(try_fill(s, i));
            }
            (Some(rsp(0, Some(pb::trd_modify_order::S2c { header: c.header, order_id: c.order_id, order_id_ex: None }))), pushes, false)
        }
        id::QOT_GET_SECURITY_SNAPSHOT => {
            let c = pb::qot_get_security_snapshot::Request::decode(b).map(|r| r.c2s).unwrap_or_default();
            let list = c.security_list.into_iter().map(|sec| pb::qot_get_security_snapshot::Snapshot {
                basic: pb::qot_get_security_snapshot::SnapshotBasicData { security: sec, cur_price: s.price.max(0.0), lot_size: 1, ..Default::default() }, ..Default::default() }).collect();
            (Some(rsp(0, Some(pb::qot_get_security_snapshot::S2c { snapshot_list: list }))), vec![], false)
        }
        _ => (Some(rsp::<pb::keep_alive::S2c>(-1, None)), vec![], false),
    }
}

async fn conn(mut s: tokio::net::TcpStream, st: Arc<Mutex<State>>) {
    let gen = lock(&st).generation;
    let mut buf = Vec::new();
    loop {
        if lock(&st).generation != gen { return; }
        // Pushes for resting orders that fill when the test moves the price.
        let resting: Vec<Vec<u8>> = { let mut g = lock(&st); let n = g.orders.len(); (0..n).flat_map(|i| try_fill(&mut g, i)).collect() };
        for p in resting { if s.write_all(&p).await.is_err() { return; } }
        let mut tmp = [0u8; 8192];
        let n = match tokio::time::timeout(Duration::from_millis(20), s.read(&mut tmp)).await { Ok(Ok(0)) | Ok(Err(_)) => return, Ok(Ok(n)) => n, Err(_) => continue };
        buf.extend_from_slice(&tmp[..n]);
        while let Ok(Some((f, used))) = frame::decode(&buf) {
            buf.drain(..used);
            let faults = lock(&st).faults.clone();
            if faults.mute { continue; }
            let (body, pushes, drop) = { let mut g = lock(&st); handle(&mut g, &f) };
            if drop { return; }
            if faults.delay_ms > 0 { tokio::time::sleep(Duration::from_millis(faults.delay_ms)).await; }
            if faults.garbage { let _ = s.write_all(b"XX-not-a-frame-at-all-xxxxxxxxxxxxxxxxxxxxxxxxxx").await; continue; }
            if let Some(body) = body {
                let out = frame::encode(f.proto_id, f.serial, &body);
                if s.write_all(&out).await.is_err() { return; }
                if faults.duplicate && s.write_all(&out).await.is_err() { return; }
            }
            for p in pushes {
                if s.write_all(&p).await.is_err() { return; }
                if faults.duplicate && s.write_all(&p).await.is_err() { return; }
            }
        }
    }
}
