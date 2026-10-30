//! Persistent native client for moomoo OpenD (replaces the per-call Python SDK subprocess).
//!
//! One background thread runs a small tokio runtime holding a single TCP session:
//! InitConnect → paper-account lookup → Trd_SubAccPush (re-done on every reconnect) → request/response
//! matched by serial number, keep-alive at OpenD's interval, order/fill pushes queued for the gate.
//! On any error the session is dropped and re-established with exponential backoff + jitter.
//! Requests made while disconnected fail immediately — nothing is queued for later.
//!
//! Order-changing protocols (place/modify) are refused by `call`; they need `order_call`, which takes a
//! capability only the order gate can construct, and which re-checks that the request header is SIMULATE.

use crate::config::Config;
use crate::frame::{self, Frame};
use crate::pb::{self, id, Rsp};
use prost::Message;
use serde::Serialize;
use std::collections::{HashMap, VecDeque};
use std::sync::{mpsc as smpsc, Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{tcp::OwnedReadHalf, TcpStream};
use tokio::sync::mpsc;

/// Market codes: "US.AAPL" prefix → (QotMarket, TrdSecMarket, TrdMarket, Currency).
pub fn market_ids(prefix: &str) -> Option<(i32, i32, i32, i32)> {
    match prefix { "US" => Some((11, 2, 2, 2)), "HK" => Some((1, 1, 1, 1)), _ => None }
}
fn sec_prefix(sec_market: i32) -> Option<&'static str> { match sec_market { 2 => Some("US"), 1 => Some("HK"), _ => None } }
/// "US.AAPL" → ("US", "AAPL").
pub fn split_code(code: &str) -> Result<(&str, &str), String> {
    code.split_once('.').filter(|(m, c)| market_ids(m).is_some() && !c.is_empty()).ok_or_else(|| format!("unsupported code {code} (use e.g. US.AAPL)"))
}
/// Broker code + security market → "US.AAPL".
pub fn full_code(sec_market: Option<i32>, code: &str, default_market: &str) -> String {
    if code.contains('.') { return code.to_string(); }
    format!("{}.{code}", sec_market.and_then(sec_prefix).unwrap_or(default_market))
}

pub fn firm_id(firm: &str) -> i32 {
    match firm.to_uppercase().as_str() { "FUTUSECURITIES" => 1, "FUTUINC" => 2, "FUTUSG" => 3, "FUTUAU" => 4, "FUTUCA" => 5, "FUTUMY" => 6, "FUTUJP" => 7, _ => 0 }
}
/// Currency id (Trd_Common.Currency) → code.
pub fn currency_code(c: i32) -> &'static str { match c { 1 => "HKD", 2 => "USD", 3 => "CNH", 4 => "JPY", 5 => "SGD", 6 => "AUD", 7 => "CAD", 8 => "MYR", _ => "?" } }
/// The account currency of a real account at each moomoo broker (e.g. moomoo MY → MYR).
pub fn firm_currency(firm: &str) -> i32 {
    match firm.to_uppercase().as_str() { "FUTUMY" => 8, "FUTUSG" => 5, "FUTUAU" => 6, "FUTUCA" => 7, "FUTUJP" => 4, "FUTUINC" => 2, _ => 1 }
}

#[derive(Clone, Debug)]
pub struct Opts {
    pub addr: String,
    pub market: String,
    /// Currency the REAL account is reported in (from the broker firm). Paper accounts use the market's currency.
    pub home_currency: i32,
    /// SecurityFirm id, needed to unlock real trading.
    pub firm: i32,
    pub connect_timeout: Duration,
    pub request_timeout: Duration,
    pub backoff_base: Duration,
    pub backoff_max: Duration,
}

impl Opts {
    pub fn from_config(c: &Config) -> Opts {
        Opts { addr: format!("{}:{}", c.opend_host, c.opend_port), market: c.market.clone(), home_currency: firm_currency(&c.firm), firm: firm_id(&c.firm), connect_timeout: Duration::from_secs(3),
            request_timeout: Duration::from_secs(10), backoff_base: Duration::from_millis(500), backoff_max: Duration::from_secs(30) }
    }
}

/// Link state, reported in heartbeats and checks.
#[derive(Clone, Debug, Default, Serialize)]
pub struct Status {
    pub connected: bool,
    pub server_ver: i32,
    pub keepalive_secs: u64,
    /// Successful sessions since start; reconnects = sessions − 1.
    pub sessions: u64,
    pub last_error: Option<String>,
    pub next_retry_ms: Option<u64>,
    pub last_rtt_ms: Option<u64>,
    /// Frames that failed framing/SHA1 checks (each one drops the session).
    pub bad_frames: u64,
    /// Responses with no waiting request (duplicates, or late after a timeout) — dropped.
    pub stray_responses: u64,
    /// Masked paper account in use, e.g. ••••5093.
    pub paper_account: Option<String>,
    pub account_error: Option<String>,
    /// Masked real account, if OpenD has one for this market (read-only use).
    pub real_account: Option<String>,
    /// Every paper account OpenD offers for this market (incl. moomoo paper-trading competition accounts).
    pub paper_accounts: Vec<PaperAcc>,
    /// Which paper account the user picked in RaisTrade: "competition", an account id, or None = automatic.
    pub paper_pref: Option<String>,
    #[serde(skip)] reconnect: bool,
    #[serde(skip)] real_display: Option<String>,
    #[serde(skip)] pub acc_id: Option<u64>,
    #[serde(skip)] pub real_acc_id: Option<u64>,
    #[serde(skip)] pub user_id: u64,
    #[serde(skip)] first_attempt_done: bool,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct PaperAcc { pub id: String, pub masked: String, pub kind: &'static str, pub active: bool, pub competition: Option<String> }

fn sim_kind(t: Option<i32>) -> &'static str {
    match t { Some(1) => "stock", Some(2) => "option", Some(3) => "futures", Some(4) => "stock+option", Some(5) => "competition", _ => "unknown" }
}

#[derive(Debug, Clone)]
pub enum Push { Order(pb::trd_common::Order), Fill(pb::trd_common::OrderFill), Reconnected }
/// Queued push tagged with the account it belongs to (true = real).
type Tagged = (bool, Push);

type Build = Box<dyn FnOnce(pb::common::PacketId) -> Result<Vec<u8>, String> + Send>;
struct Req { proto: u32, build: Build, reply: smpsc::SyncSender<Result<Frame, String>> }
enum Waiter { User { proto: u32, reply: smpsc::SyncSender<Result<Frame, String>>, deadline: Instant }, KeepAlive(Instant) }

const MAX_QUEUED_PUSHES: usize = 10_000;

struct Shared { status: Mutex<Status>, pushes: Mutex<VecDeque<Tagged>> }
impl Shared {
    fn st<R>(&self, f: impl FnOnce(&mut Status) -> R) -> R {
        match self.status.lock() { Ok(mut g) => f(&mut g), Err(p) => f(&mut p.into_inner()) }
    }
    fn push(&self, real: bool, p: Push) {
        let mut q = match self.pushes.lock() { Ok(g) => g, Err(p) => p.into_inner() };
        if q.len() >= MAX_QUEUED_PUSHES { q.pop_front(); }
        q.push_back((real, p));
    }
}

#[derive(Clone)]
pub struct Client { tx: mpsc::UnboundedSender<Req>, shared: Arc<Shared>, opts: Opts }

impl Client {
    /// Starts the background session and waits (up to the connect timeout) for the first attempt.
    pub fn start(opts: Opts) -> Client {
        let (tx, rx) = mpsc::unbounded_channel();
        let shared = Arc::new(Shared { status: Mutex::new(Status::default()), pushes: Mutex::new(VecDeque::new()) });
        let (sh, o) = (shared.clone(), opts.clone());
        let spawned = std::thread::Builder::new().name("opend".into()).spawn(move || {
            match tokio::runtime::Builder::new_current_thread().enable_all().build() {
                Ok(rt) => rt.block_on(supervise(o, rx, sh)),
                Err(e) => sh.st(|s| { s.last_error = Some(format!("runtime: {e}")); s.first_attempt_done = true; }),
            }
        });
        if let Err(e) = spawned { shared.st(|s| { s.last_error = Some(format!("thread: {e}")); s.first_attempt_done = true; }); }
        let c = Client { tx, shared, opts };
        let until = Instant::now() + c.opts.connect_timeout + c.opts.request_timeout;
        while Instant::now() < until && !c.shared.st(|s| s.connected || s.first_attempt_done) { std::thread::sleep(Duration::from_millis(10)); }
        c
    }
    /// Chooses the paper account ("competition", an account id, or None = automatic). Returns true when it
    /// changed — the session then reconnects and re-selects the account.
    pub fn set_paper_pref(&self, pref: Option<String>) -> bool {
        self.shared.st(|s| { if s.paper_pref == pref { return false; } s.paper_pref = pref; s.reconnect = true; true })
    }
    pub fn from_config(c: &Config) -> Client { Client::start(Opts::from_config(c)) }

    pub fn status(&self) -> Status { self.shared.st(|s| s.clone()) }
    pub fn market(&self) -> &str { &self.opts.market }

    /// Drains queued order/fill pushes and reconnect markers for one account (paper or real), oldest first.
    pub fn take_pushes(&self, real: bool) -> Vec<Push> {
        let mut q = match self.shared.pushes.lock() { Ok(g) => g, Err(p) => p.into_inner() };
        let (mine, rest): (Vec<Tagged>, Vec<Tagged>) = q.drain(..).partition(|(r, _)| *r == real);
        q.extend(rest);
        mine.into_iter().map(|(_, p)| p).collect()
    }

    fn raw(&self, proto: u32, build: Build) -> Result<Frame, String> {
        if !self.shared.st(|s| s.connected) { return Err(self.down_reason()); }
        let (reply, rx) = smpsc::sync_channel(1);
        self.tx.send(Req { proto, build, reply }).map_err(|_| "OpenD client stopped".to_string())?;
        rx.recv_timeout(self.opts.request_timeout + Duration::from_secs(1)).map_err(|_| format!("OpenD request {proto} timed out"))?
    }

    fn down_reason(&self) -> String {
        self.shared.st(|s| format!("OpenD not connected{}", s.last_error.as_ref().map(|e| format!(" ({e})")).unwrap_or_default()))
    }

    /// Read-only request. Order-changing protocols and the trade unlock are refused here.
    pub fn call<R: Rsp>(&self, proto: u32, body: Vec<u8>) -> Result<R::S2c, String> {
        if id::GATED_PROTOS.contains(&proto) { return Err(format!("protocol {proto} changes orders — only the order gate may send it")); }
        parse::<R>(self.raw(proto, Box::new(move |_| Ok(body)))?)
    }

    /// Order-changing request. Needs a gate capability, and the request header's environment must match it
    /// (a paper capability can never send a real order).
    pub fn order_call<R: Rsp>(&self, cap: &crate::gate::OrderCap, proto: u32, build: impl FnOnce(pb::common::PacketId) -> Vec<u8> + Send + 'static) -> Result<R::S2c, String> {
        if !id::ORDER_PROTOS.contains(&proto) { return Err(format!("protocol {proto} is not an order protocol")); }
        let want = if cap.is_live() { REAL_ENV } else { pb::TRD_ENV_SIMULATE };
        parse::<R>(self.raw(proto, Box::new(move |pid| { let b = build(pid); env_matches(proto, &b, want).map(|_| b) }))?)
    }

    /// Unlocks real trading in OpenD with the trade password hash. Needs a LIVE gate capability.
    pub fn unlock_trade(&self, cap: &crate::gate::OrderCap, pwd_md5: &str) -> Result<(), String> {
        if !cap.is_live() { return Err("unlock needs a live capability".into()); }
        let body = pb::trd_unlock_trade::Request { c2s: pb::trd_unlock_trade::C2s { unlock: true, pwd_md5: Some(pwd_md5.to_string()), security_firm: Some(self.opts.firm).filter(|f| *f > 0) } }.encode_to_vec();
        let f = self.raw(id::TRD_UNLOCK_TRADE, Box::new(move |_| Ok(body)))?;
        let (ret, msg, _) = pb::trd_unlock_trade::Response::decode(f.body.as_slice()).map_err(|e| e.to_string())?.into_parts();
        if ret == 0 { Ok(()) } else { Err(msg.unwrap_or_else(|| format!("OpenD error {ret}"))) }
    }

    /// Header for orders: paper (`live` = false) or the real account (`live` = true). Only the gate builds order headers.
    pub fn order_header(&self, live: bool) -> Result<pb::trd_common::TrdHeader, String> {
        if live { self.read_header(true) } else { self.trade_header() }
    }

    /// Paper-account header.
    pub fn trade_header(&self) -> Result<pb::trd_common::TrdHeader, String> {
        let (acc, err) = self.shared.st(|s| (s.acc_id, s.account_error.clone()));
        let acc = acc.ok_or_else(|| err.unwrap_or_else(|| self.down_reason()))?;
        let trd_market = market_ids(&self.opts.market).map(|m| m.2).ok_or_else(|| format!("unsupported market {}", self.opts.market))?;
        Ok(pb::trd_common::TrdHeader { trd_env: pb::TRD_ENV_SIMULATE, acc_id: acc, trd_market, jp_acc_type: None })
    }

    /// Header for queries (funds, positions) on the paper or the real account.
    pub fn read_header(&self, real: bool) -> Result<pb::trd_common::TrdHeader, String> {
        if !real { return self.trade_header(); }
        let acc = self.shared.st(|s| s.real_acc_id).ok_or_else(|| "no real account for this market on OpenD".to_string())?;
        let trd_market = market_ids(&self.opts.market).map(|m| m.2).ok_or_else(|| format!("unsupported market {}", self.opts.market))?;
        Ok(pb::trd_common::TrdHeader { trd_env: REAL_ENV, acc_id: acc, trd_market, jp_acc_type: None })
    }

    /// Funds in the account's own currency: the broker's home currency for the real account (moomoo MY → MYR),
    /// the market currency for paper.
    pub fn funds_of(&self, header: pb::trd_common::TrdHeader) -> Result<pb::trd_common::Funds, String> {
        let currency = if header.trd_env == REAL_ENV { Some(self.opts.home_currency) } else { market_ids(&self.opts.market).map(|m| m.3) };
        let req = pb::trd_get_funds::Request { c2s: pb::trd_get_funds::C2s { header, refresh_cache: Some(false), currency, asset_category: None } };
        self.call::<pb::trd_get_funds::Response>(id::TRD_GET_FUNDS, req.encode_to_vec())?.funds.ok_or_else(|| "no funds in response".into())
    }

    pub fn positions_of(&self, header: pb::trd_common::TrdHeader) -> Result<Vec<pb::trd_common::Position>, String> {
        let req = pb::trd_get_position_list::Request { c2s: pb::trd_get_position_list::C2s { header, refresh_cache: Some(true), ..Default::default() } };
        Ok(self.call::<pb::trd_get_position_list::Response>(id::TRD_GET_POSITION_LIST, req.encode_to_vec())?.position_list)
    }

    // ---- read-only queries ----

    pub fn global_state(&self) -> Result<pb::get_global_state::S2c, String> {
        let user_id = self.shared.st(|s| s.user_id);
        self.call::<pb::get_global_state::Response>(id::GET_GLOBAL_STATE, pb::get_global_state::Request { c2s: pb::get_global_state::C2s { user_id } }.encode_to_vec())
    }

    pub fn last_price(&self, code: &str) -> Result<f64, String> {
        let (m, c) = split_code(code)?;
        let qot = market_ids(m).map(|x| x.0).unwrap_or(0);
        let req = pb::qot_get_security_snapshot::Request { c2s: pb::qot_get_security_snapshot::C2s {
            security_list: vec![pb::qot_common::Security { market: qot, code: c.into() }], header: None } };
        let s = self.call::<pb::qot_get_security_snapshot::Response>(id::QOT_GET_SECURITY_SNAPSHOT, req.encode_to_vec())?;
        s.snapshot_list.first().map(|x| x.basic.cur_price).ok_or_else(|| format!("no snapshot for {code}"))
    }

    /// Board lot (shares per lot) from the security snapshot.
    pub fn lot_size(&self, code: &str) -> Result<i32, String> {
        let (m, c) = split_code(code)?;
        let req = pb::qot_get_security_snapshot::Request { c2s: pb::qot_get_security_snapshot::C2s {
            security_list: vec![pb::qot_common::Security { market: market_ids(m).map(|x| x.0).unwrap_or(0), code: c.into() }], header: None } };
        let s = self.call::<pb::qot_get_security_snapshot::Response>(id::QOT_GET_SECURITY_SNAPSHOT, req.encode_to_vec())?;
        s.snapshot_list.first().map(|x| x.basic.lot_size).ok_or_else(|| format!("no snapshot for {code}"))
    }

    /// Last prices for many symbols in one request (Qot_GetSecuritySnapshot takes up to 400).
    pub fn last_prices(&self, codes: &[String]) -> Result<std::collections::HashMap<String, f64>, String> {
        let mut list = vec![];
        for c in codes.iter().take(400) { let (m, code) = split_code(c)?; list.push(pb::qot_common::Security { market: market_ids(m).map(|x| x.0).unwrap_or(0), code: code.into() }); }
        if list.is_empty() { return Ok(Default::default()); }
        let req = pb::qot_get_security_snapshot::Request { c2s: pb::qot_get_security_snapshot::C2s { security_list: list, header: None } };
        let s = self.call::<pb::qot_get_security_snapshot::Response>(id::QOT_GET_SECURITY_SNAPSHOT, req.encode_to_vec())?;
        Ok(s.snapshot_list.iter().filter(|x| x.basic.cur_price > 0.0).map(|x| (full_code(Some(x.basic.security.market), &x.basic.security.code, &self.opts.market), x.basic.cur_price)).collect())
    }

    /// Subscribes K-lines (needed before `klines`). `sub_types` are Qot_Common.SubType ids.
    pub fn subscribe(&self, codes: &[String], sub_types: &[i32]) -> Result<(), String> {
        let mut list = vec![];
        for c in codes { let (m, code) = split_code(c)?; list.push(pb::qot_common::Security { market: market_ids(m).map(|x| x.0).unwrap_or(0), code: code.into() }); }
        let req = pb::qot_sub::Request { c2s: pb::qot_sub::C2s { security_list: list, sub_type_list: sub_types.to_vec(), is_sub_or_un_sub: true, is_reg_or_un_reg_push: Some(false), ..Default::default() } };
        self.call::<pb::qot_sub::Response>(id::QOT_SUB, req.encode_to_vec()).map(|_| ())
    }

    /// Latest `n` bars of `code` (oldest first) as [start_ms, open, high, low, close, volume].
    /// moomoo stamps intraday bars with their END time; `bar_secs` converts to the start time RaisTrade uses.
    pub fn klines(&self, code: &str, kl_type: i32, bar_secs: u64, n: i32) -> Result<Vec<[f64; 6]>, String> {
        let (m, c) = split_code(code)?;
        let req = pb::qot_get_kl::Request { c2s: pb::qot_get_kl::C2s { rehab_type: 1, kl_type, security: pb::qot_common::Security { market: market_ids(m).map(|x| x.0).unwrap_or(0), code: c.into() }, req_num: n, header: None } };
        let s = self.call::<pb::qot_get_kl::Response>(id::QOT_GET_KL, req.encode_to_vec())?;
        let shift = if bar_secs >= 86_400 { 0.0 } else { bar_secs as f64 * 1000.0 };
        Ok(s.kl_list.iter().filter(|k| !k.is_blank && k.close_price.is_some()).map(|k| [
            k.timestamp.unwrap_or(0.0) * 1000.0 - shift, k.open_price.unwrap_or(0.0), k.high_price.unwrap_or(0.0), k.low_price.unwrap_or(0.0), k.close_price.unwrap_or(0.0), k.volume.unwrap_or(0) as f64,
        ]).collect())
    }

    pub fn accounts(&self) -> Result<Vec<pb::trd_common::TrdAcc>, String> {
        let user_id = self.shared.st(|s| s.user_id);
        let s = self.call::<pb::trd_get_acc_list::Response>(id::TRD_GET_ACC_LIST, acc_list_req(user_id))?;
        Ok(s.acc_list)
    }

    pub fn funds(&self) -> Result<pb::trd_common::Funds, String> { self.funds_of(self.trade_header()?) }
    pub fn positions(&self) -> Result<Vec<pb::trd_common::Position>, String> { self.positions_of(self.trade_header()?) }

    /// Today's orders in the paper account, optionally filtered by broker order id / status.
    #[cfg(test)]
    pub fn orders(&self, ids: &[u64], statuses: &[i32]) -> Result<Vec<pb::trd_common::Order>, String> { self.orders_of(self.trade_header()?, ids, statuses) }

    /// Order history (all statuses) between two broker-local times "YYYY-MM-DD HH:MM:SS".
    pub fn history_orders(&self, header: pb::trd_common::TrdHeader, begin: String, end: String) -> Result<Vec<pb::trd_common::Order>, String> {
        let filter = pb::trd_common::TrdFilterConditions { begin_time: Some(begin), end_time: Some(end), ..Default::default() };
        let req = pb::trd_get_history_order_list::Request { c2s: pb::trd_get_history_order_list::C2s { header, filter_conditions: filter, filter_status_list: vec![] } };
        Ok(self.call::<pb::trd_get_history_order_list::Response>(id::TRD_GET_HISTORY_ORDER_LIST, req.encode_to_vec())?.order_list)
    }

    /// Every account OpenD offers (real + paper of each market) with its net assets — read-only.
    pub fn account_overview(&self) -> Result<Vec<serde_json::Value>, String> {
        let accs = self.accounts()?;
        let (paper, real) = self.shared.st(|s| (s.acc_id, s.real_acc_id));
        let mut out = vec![];
        for a in &accs {
            // A market the account may trade (its header must name one); HK/US only.
            let Some(tm) = a.trd_market_auth_list.iter().copied().find(|m| *m == 2 || *m == 1) else { continue };
            let header = pb::trd_common::TrdHeader { trd_env: a.trd_env, acc_id: a.acc_id, trd_market: tm, jp_acc_type: None };
            let currency = if a.trd_env == REAL_ENV { Some(self.opts.home_currency) } else { Some(if tm == 1 { 1 } else { 2 }) };
            let req = pb::trd_get_funds::Request { c2s: pb::trd_get_funds::C2s { header: header.clone(), refresh_cache: Some(false), currency, asset_category: None } };
            let f = self.call::<pb::trd_get_funds::Response>(id::TRD_GET_FUNDS, req.encode_to_vec()).ok().and_then(|x| x.funds);
            let npos = self.positions_of(header).map(|p| p.iter().filter(|x| x.qty != 0.0).count()).ok();
            let markets: Vec<&str> = a.trd_market_auth_list.iter().filter_map(|m| match m { 1 => Some("HK"), 2 => Some("US"), 3 => Some("CN"), 4 => Some("HKCC"), 6 => Some("SG"), 8 => Some("MY"), 15 => Some("JP"), _ => None }).collect();
            out.push(serde_json::json!({
                "account": display_mask(a), "env": if a.trd_env == REAL_ENV { "real" } else { "paper" },
                "kind": if a.trd_env == REAL_ENV { "real" } else { sim_kind(a.sim_acc_type) }, "markets": markets,
                "currency": f.as_ref().and_then(|f| f.currency).map(currency_code).unwrap_or(if a.trd_env == REAL_ENV { "?" } else if tm == 1 { "HKD" } else { "USD" }),
                "total_assets": f.as_ref().map(|f| f.total_assets), "cash": f.as_ref().map(|f| f.cash), "positions": npos,
                "trading": Some(a.acc_id) == paper, "viewable_real": Some(a.acc_id) == real,
                "tradable_in_raistrade": a.trd_env != REAL_ENV && tm == 2,
            }));
        }
        Ok(out)
    }

    pub fn orders_of(&self, header: pb::trd_common::TrdHeader, ids: &[u64], statuses: &[i32]) -> Result<Vec<pb::trd_common::Order>, String> {
        let filter = (!ids.is_empty()).then(|| pb::trd_common::TrdFilterConditions { id_list: ids.to_vec(), ..Default::default() });
        let req = pb::trd_get_order_list::Request { c2s: pb::trd_get_order_list::C2s { header, filter_conditions: filter, filter_status_list: statuses.to_vec(), refresh_cache: Some(true) } };
        Ok(self.call::<pb::trd_get_order_list::Response>(id::TRD_GET_ORDER_LIST, req.encode_to_vec())?.order_list)
    }
}

fn parse<R: Rsp>(f: Frame) -> Result<R::S2c, String> {
    let (ret, msg, s2c) = R::decode(f.body.as_slice()).map_err(|e| format!("bad response for {}: {e}", f.proto_id))?.into_parts();
    if ret != 0 { return Err(msg.filter(|m| !m.is_empty()).unwrap_or_else(|| format!("OpenD error {ret}"))); }
    // Trd_SubAccPush and Qot_Sub have an empty S2C, which OpenD leaves out of the response altogether.
    if f.proto_id == id::TRD_SUB_ACC_PUSH || f.proto_id == id::QOT_SUB { return Ok(s2c.unwrap_or_default()); }
    s2c.ok_or_else(|| format!("empty response for {}", f.proto_id))
}

/// Defence in depth: decode an outgoing order request and refuse it unless its environment is the one the
/// gate's capability allows.
fn env_matches(proto: u32, body: &[u8], want: i32) -> Result<(), String> {
    let env = match proto {
        id::TRD_PLACE_ORDER => pb::trd_place_order::Request::decode(body).map(|r| r.c2s.header.trd_env),
        id::TRD_MODIFY_ORDER => pb::trd_modify_order::Request::decode(body).map(|r| r.c2s.header.trd_env),
        _ => return Err(format!("protocol {proto} is not an order protocol")),
    }.map_err(|e| format!("malformed order request: {e}"))?;
    if env == want { Ok(()) } else { Err(format!("refused: order request with trdEnv={env}, but this gate may only send trdEnv={want}")) }
}

fn acc_list_req(user_id: u64) -> Vec<u8> {
    pb::trd_get_acc_list::Request { c2s: pb::trd_get_acc_list::C2s { user_id, trd_category: Some(1), need_general_sec_account: Some(true) } }.encode_to_vec()
}

/// Paper account with authority for `market` (TrdMarket id). `pref`: "competition" (moomoo paper-trading
/// competition account), an exact account id, or None = the normal stock paper account.
pub fn pick_paper(accs: &[pb::trd_common::TrdAcc], trd_market: i32, pref: Option<&str>) -> Option<u64> {
    let ok = |a: &&pb::trd_common::TrdAcc| a.trd_env == pb::TRD_ENV_SIMULATE && a.trd_market_auth_list.contains(&trd_market) && a.acc_status != Some(1);
    let wanted = match pref {
        Some("competition") => accs.iter().filter(ok).find(|a| a.sim_acc_type == Some(5)),
        Some(id) => accs.iter().filter(ok).find(|a| a.acc_id.to_string() == id),
        None => None,
    };
    wanted.or_else(|| accs.iter().filter(ok).find(|a| matches!(a.sim_acc_type, Some(1) | Some(4)))).or_else(|| accs.iter().find(ok)).map(|a| a.acc_id)
}

/// TrdEnv_Real.
const REAL_ENV: i32 = 1;

/// Real account with authority for `market` (and the configured broker firm when OpenD reports one).
pub fn pick_real(accs: &[pb::trd_common::TrdAcc], trd_market: i32) -> Option<u64> {
    accs.iter().find(|a| a.trd_env == REAL_ENV && a.trd_market_auth_list.contains(&trd_market)).map(|a| a.acc_id)
}

/// The number the moomoo app shows: universal account card number, else card number, else the API id.
fn display_mask(a: &pb::trd_common::TrdAcc) -> String {
    let tail = |v: &str| format!("••••{}", &v[v.len().saturating_sub(4)..]);
    a.uni_card_num.as_deref().filter(|v| !v.is_empty()).or(a.card_num.as_deref().filter(|v| !v.is_empty())).map(tail).unwrap_or_else(|| mask(a.acc_id))
}

pub fn mask(acc: u64) -> String { let s = acc.to_string(); format!("••••{}", &s[s.len().saturating_sub(4)..]) }

/// Exponential backoff with "equal jitter": half fixed, half random — reconnect storms spread out.
pub fn backoff(base: Duration, max: Duration, fails: u32, seed: &mut u64) -> Duration {
    let exp = base.saturating_mul(1u32 << fails.min(16)).min(max);
    *seed ^= *seed << 13; *seed ^= *seed >> 7; *seed ^= *seed << 17;
    let half = exp / 2;
    half + Duration::from_nanos(*seed % (half.as_nanos() as u64).max(1))
}

async fn supervise(o: Opts, mut rx: mpsc::UnboundedReceiver<Req>, sh: Arc<Shared>) {
    let mut fails = 0u32;
    let mut seed = crate::util::now_ms() | 1;
    loop {
        let started = Instant::now();
        let r = session(&o, &mut rx, &sh).await;
        sh.st(|s| { s.connected = false; s.first_attempt_done = true; });
        match r { Ok(()) => return, Err(e) => sh.st(|s| s.last_error = Some(e)) }
        if started.elapsed() > Duration::from_secs(60) { fails = 0; }
        let d = backoff(o.backoff_base, o.backoff_max, fails, &mut seed);
        fails = fails.saturating_add(1);
        sh.st(|s| s.next_retry_ms = Some(d.as_millis() as u64));
        let wake = tokio::time::sleep(d);
        tokio::pin!(wake);
        // While down, fail requests immediately (no queuing of orders for later).
        loop {
            tokio::select! {
                _ = &mut wake => break,
                r = rx.recv() => match r { None => return, Some(r) => { let _ = r.reply.try_send(Err("OpenD not connected (reconnecting)".into())); } },
            }
        }
    }
}

async fn read_frame(rd: &mut OwnedReadHalf, buf: &mut Vec<u8>, sh: &Shared) -> Result<Frame, String> {
    loop {
        match frame::decode(buf) {
            Ok(Some((f, n))) => { buf.drain(..n); return Ok(f); }
            Ok(None) => {}
            Err(e) => { sh.st(|s| s.bad_frames += 1); return Err(format!("protocol error: {e}")); }
        }
        let mut tmp = [0u8; 16 * 1024];
        let n = rd.read(&mut tmp).await.map_err(|e| format!("read: {e}"))?;
        if n == 0 { return Err("OpenD closed the connection".into()); }
        buf.extend_from_slice(&tmp[..n]);
    }
}

fn next_serial(s: &mut u32) -> u32 { *s = s.wrapping_add(1).max(1); *s }

/// Handshake request: send, then read until the matching serial (queueing any pushes that arrive meanwhile).
#[allow(clippy::too_many_arguments)]
async fn handshake<R: Rsp>(rd: &mut OwnedReadHalf, wr: &mut tokio::net::tcp::OwnedWriteHalf, buf: &mut Vec<u8>, serial: &mut u32, sh: &Shared, proto: u32, body: Vec<u8>, t: Duration) -> Result<R::S2c, String> {
    let s = next_serial(serial);
    wr.write_all(&frame::encode(proto, s, &body)).await.map_err(|e| format!("write: {e}"))?;
    let deadline = tokio::time::Instant::now() + t;
    loop {
        let f = tokio::time::timeout_at(deadline, read_frame(rd, buf, sh)).await.map_err(|_| format!("OpenD did not answer protocol {proto}"))??;
        if f.serial == s && f.proto_id == proto { return parse::<R>(f); }
        if !dispatch_push(&f, sh) { sh.st(|st| st.stray_responses += 1); }
    }
}

fn dispatch_push(f: &Frame, sh: &Shared) -> bool {
    match f.proto_id {
        id::TRD_UPDATE_ORDER => { if let Ok(s) = parse::<pb::trd_update_order::Response>(f.clone()) { sh.push(s.header.trd_env == REAL_ENV, Push::Order(s.order)); } true }
        id::TRD_UPDATE_ORDER_FILL => { if let Ok(s) = parse::<pb::trd_update_order_fill::Response>(f.clone()) { sh.push(s.header.trd_env == REAL_ENV, Push::Fill(s.order_fill)); } true }
        _ => false,
    }
}

async fn session(o: &Opts, rx: &mut mpsc::UnboundedReceiver<Req>, sh: &Shared) -> Result<(), String> {
    let stream = tokio::time::timeout(o.connect_timeout, TcpStream::connect(&o.addr)).await
        .map_err(|_| format!("connect to {} timed out", o.addr))?.map_err(|e| format!("connect to {}: {e}", o.addr))?;
    let _ = stream.set_nodelay(true);
    let (mut rd, mut wr) = stream.into_split();
    let (mut buf, mut serial) = (Vec::new(), 0u32);

    let init = pb::init_connect::Request { c2s: pb::init_connect::C2s { client_ver: 300, client_id: format!("raistrade-agent-{}", env!("CARGO_PKG_VERSION")),
        recv_notify: Some(true), packet_enc_algo: Some(-1), push_proto_fmt: Some(0), programming_language: Some("Rust".into()), ai_type: None } };
    let ic = handshake::<pb::init_connect::Response>(&mut rd, &mut wr, &mut buf, &mut serial, sh, id::INIT_CONNECT, init.encode_to_vec(), o.request_timeout).await?;
    let (conn_id, ka) = (ic.conn_id, (ic.keep_alive_interval.max(1) as u64).min(120));

    // Paper account + push subscription — re-established on every (re)connect.
    let trd_market = market_ids(&o.market).map(|m| m.2).unwrap_or(2);
    let mut real = None;
    let acc = match handshake::<pb::trd_get_acc_list::Response>(&mut rd, &mut wr, &mut buf, &mut serial, sh, id::TRD_GET_ACC_LIST, acc_list_req(ic.login_user_id), o.request_timeout).await {
        Ok(s) => {
            real = pick_real(&s.acc_list, trd_market);
            let real_shown = real.and_then(|r| s.acc_list.iter().find(|a| a.acc_id == r)).map(display_mask);
            sh.st(|x| x.real_display = real_shown);
            let pref = sh.st(|x| x.paper_pref.clone());
            let picked = pick_paper(&s.acc_list, trd_market, pref.as_deref());
            let list = s.acc_list.iter().filter(|a| a.trd_env == pb::TRD_ENV_SIMULATE && a.trd_market_auth_list.contains(&trd_market))
                .map(|a| PaperAcc { id: a.acc_id.to_string(), masked: display_mask(a), kind: sim_kind(a.sim_acc_type), active: Some(a.acc_id) == picked, competition: a.competition_acc_name.clone().filter(|n| !n.is_empty()) }).collect();
            sh.st(|x| x.paper_accounts = list);
            picked.ok_or_else(|| format!("no paper account with {} authority", o.market))
        }
        Err(e) => Err(format!("account list: {e}")),
    };
    let acc = match acc {
        Ok(a) => {
            // Order/fill pushes for the paper account and (if any) the real one.
            let sub = pb::trd_sub_acc_push::Request { c2s: pb::trd_sub_acc_push::C2s { acc_id_list: std::iter::once(a).chain(real).collect() } };
            handshake::<pb::trd_sub_acc_push::Response>(&mut rd, &mut wr, &mut buf, &mut serial, sh, id::TRD_SUB_ACC_PUSH, sub.encode_to_vec(), o.request_timeout).await
                .map(|_| a).map_err(|e| format!("push subscription: {e}"))
        }
        Err(e) => Err(e),
    };
    sh.st(|s| {
        s.connected = true; s.sessions += 1; s.server_ver = ic.server_ver; s.keepalive_secs = ka; s.user_id = ic.login_user_id; s.next_retry_ms = None; s.last_error = None;
        match &acc { Ok(a) => { s.acc_id = Some(*a); s.paper_account = Some(mask(*a)); s.account_error = None; } Err(e) => { s.acc_id = None; s.paper_account = None; s.account_error = Some(e.clone()); } }
        s.real_acc_id = real; s.real_account = s.real_display.clone().or_else(|| real.map(mask));
        s.first_attempt_done = true;
    });
    sh.push(false, Push::Reconnected);
    sh.push(true, Push::Reconnected);

    let mut pending: HashMap<u32, Waiter> = HashMap::new();
    let mut tick = tokio::time::interval(Duration::from_millis(250));
    let (mut last_rx, mut last_ka) = (Instant::now(), Instant::now());
    let ka_every = Duration::from_secs(ka);
    let res: Result<(), String> = loop {
        tokio::select! {
            r = rx.recv() => match r {
                None => break Ok(()),
                Some(req) => {
                    let s = next_serial(&mut serial);
                    match (req.build)(pb::common::PacketId { conn_id, serial_no: s }) {
                        Err(e) => { let _ = req.reply.try_send(Err(e)); }
                        Ok(body) => {
                            if let Err(e) = wr.write_all(&frame::encode(req.proto, s, &body)).await { let _ = req.reply.try_send(Err(format!("write: {e}"))); break Err(format!("write: {e}")); }
                            pending.insert(s, Waiter::User { proto: req.proto, reply: req.reply, deadline: Instant::now() + o.request_timeout });
                        }
                    }
                }
            },
            f = read_frame(&mut rd, &mut buf, sh) => match f {
                Err(e) => break Err(e),
                Ok(f) => {
                    last_rx = Instant::now();
                    if dispatch_push(&f, sh) { continue; }
                    match pending.remove(&f.serial) {
                        Some(Waiter::User { proto, reply, .. }) if proto == f.proto_id => { let _ = reply.try_send(Ok(f)); }
                        Some(Waiter::KeepAlive(at)) if f.proto_id == id::KEEP_ALIVE => sh.st(|s| s.last_rtt_ms = Some(at.elapsed().as_millis() as u64)),
                        Some(w) => { pending.insert(f.serial, w); sh.st(|s| s.stray_responses += 1); }
                        None => sh.st(|s| s.stray_responses += 1),
                    }
                }
            },
            _ = tick.tick() => {
                let now = Instant::now();
                pending.retain(|_, w| match w {
                    Waiter::User { deadline, reply, .. } if *deadline <= now => { let _ = reply.try_send(Err("OpenD did not answer in time".into())); false }
                    Waiter::KeepAlive(at) => now.duration_since(*at) < ka_every * 3,
                    _ => true,
                });
                // The user picked another paper account: reconnect so it is selected and subscribed.
                if sh.st(|s| std::mem::take(&mut s.reconnect)) { break Err("switching paper account".into()); }
                if now.duration_since(last_rx) > ka_every * 3 { break Err(format!("keep-alive timeout: nothing from OpenD for {}s", ka * 3)); }
                if now.duration_since(last_ka) >= ka_every {
                    last_ka = now;
                    let s = next_serial(&mut serial);
                    let body = pb::keep_alive::Request { c2s: pb::keep_alive::C2s { time: (crate::util::now_ms() / 1000) as i64 } }.encode_to_vec();
                    if let Err(e) = wr.write_all(&frame::encode(id::KEEP_ALIVE, s, &body)).await { break Err(format!("write: {e}")); }
                    pending.insert(s, Waiter::KeepAlive(now));
                }
            }
        }
    };
    let why = res.as_ref().err().cloned().unwrap_or_else(|| "client closed".into());
    for (_, w) in pending.drain() { if let Waiter::User { reply, .. } = w { let _ = reply.try_send(Err(format!("connection lost: {why}"))); } }
    res
}

#[cfg(test)]
mod tests {
    #[test]
    fn picks_competition_or_exact_paper_account() {
        let a = |id: u64, env: i32, t: Option<i32>, st: Option<i32>| pb::trd_common::TrdAcc { trd_env: env, acc_id: id, trd_market_auth_list: vec![2], sim_acc_type: t, acc_status: st, ..Default::default() };
        let accs = vec![a(1, 1, None, None), a(10, 0, Some(1), None), a(20, 0, Some(5), None), a(30, 0, Some(5), Some(1))];
        assert_eq!(pick_paper(&accs, 2, None), Some(10), "default: normal stock paper account");
        assert_eq!(pick_paper(&accs, 2, Some("competition")), Some(20), "competition account, skipping the disabled one");
        assert_eq!(pick_paper(&accs, 2, Some("20")), Some(20));
        assert_eq!(pick_paper(&accs, 2, Some("1")), Some(10), "never a real account");
        assert_eq!(pick_paper(&accs, 2, Some("99")), Some(10), "unknown id falls back");
        assert_eq!(pick_paper(&[a(10, 0, Some(1), None)], 2, Some("competition")), Some(10), "no competition account: normal paper");
    }

    use super::*;
    use crate::mock_opend::{Faults, Mock};

    fn opts(addr: String) -> Opts {
        Opts { addr, market: "US".into(), home_currency: 8, firm: 6, connect_timeout: Duration::from_millis(500), request_timeout: Duration::from_millis(800),
            backoff_base: Duration::from_millis(20), backoff_max: Duration::from_millis(200) }
    }
    fn wait(mut f: impl FnMut() -> bool) -> bool { let t = Instant::now(); while t.elapsed() < Duration::from_secs(5) { if f() { return true; } std::thread::sleep(Duration::from_millis(10)); } false }

    #[test]
    fn connects_finds_paper_account_and_subscribes() {
        let m = Mock::start(Faults::default());
        let c = Client::start(opts(m.addr()));
        let s = c.status();
        assert!(s.connected, "{s:?}");
        assert_eq!(s.paper_account.as_deref(), Some("••••5093"));
        assert_eq!(s.real_account.as_deref(), Some("••••1985"));
        assert_eq!(c.read_header(true).unwrap().trd_env, 1);
        assert_eq!(c.read_header(false).unwrap().trd_env, 0);
        assert_eq!(m.sub_acc_calls(), 1);
        assert!(c.global_state().unwrap().trd_logined);
        assert_eq!(c.last_price("US.AAPL").unwrap(), 100.0);
        assert!(c.funds().unwrap().cash > 0.0);
        assert!(matches!(c.take_pushes(false).as_slice(), [Push::Reconnected]));
        assert!(matches!(c.take_pushes(true).as_slice(), [Push::Reconnected]));
    }

    #[test]
    fn order_protocols_are_refused_on_the_read_path() {
        let m = Mock::start(Faults::default());
        let c = Client::start(opts(m.addr()));
        for p in id::GATED_PROTOS { assert!(c.call::<pb::trd_place_order::Response>(p, vec![]).unwrap_err().contains("only the order gate")); }
        assert_eq!(m.orders_received(), 0);
    }

    #[test]
    fn reconnects_with_backoff_and_resubscribes() {
        let m = Mock::start(Faults::default());
        let c = Client::start(opts(m.addr()));
        assert!(c.status().connected);
        m.kill_connections();
        assert!(wait(|| c.status().sessions >= 2 && c.status().connected), "{:?}", c.status());
        assert_eq!(m.sub_acc_calls(), 2, "push subscription must be re-done after reconnect");
        assert!(c.global_state().is_ok());
        let p = c.take_pushes(false);
        assert_eq!(p.iter().filter(|x| matches!(x, Push::Reconnected)).count(), 2);
    }

    #[test]
    fn requests_fail_fast_while_down_instead_of_queueing() {
        let m = Mock::start(Faults::default());
        let c = Client::start(opts(m.addr()));
        m.stop();
        assert!(wait(|| !c.status().connected));
        let t = Instant::now();
        assert!(c.global_state().unwrap_err().contains("not connected"));
        assert!(t.elapsed() < Duration::from_millis(200));
    }

    #[test]
    fn unreachable_opend_reports_error() {
        let c = Client::start(opts("127.0.0.1:1".into()));
        let s = c.status();
        assert!(!s.connected && s.last_error.is_some());
        assert!(c.trade_header().is_err());
    }

    #[test]
    fn delayed_and_duplicated_responses_are_matched_by_serial() {
        let m = Mock::start(Faults { delay_ms: 30, duplicate: true, ..Faults::default() });
        let c = Client::start(opts(m.addr()));
        for _ in 0..5 { assert_eq!(c.last_price("US.AAPL").unwrap(), 100.0); assert!(c.global_state().unwrap().qot_logined); }
        assert!(c.status().stray_responses >= 5, "duplicates must be dropped, not delivered to the next request");
    }

    #[test]
    fn slow_opend_times_out_without_killing_the_session() {
        let m = Mock::start(Faults::default());
        let c = Client::start(opts(m.addr()));
        m.set_faults(Faults { delay_ms: 1_500, ..Faults::default() });
        assert!(c.global_state().is_err());
        m.set_faults(Faults::default());
        std::thread::sleep(Duration::from_millis(1_600));
        assert!(c.global_state().is_ok(), "late answer must not be delivered to the next request");
    }

    #[test]
    fn corrupt_frame_drops_session_and_recovers() {
        let m = Mock::start(Faults::default());
        let c = Client::start(opts(m.addr()));
        m.set_faults(Faults { garbage: true, ..Faults::default() });
        assert!(c.global_state().is_err());
        m.set_faults(Faults::default());
        assert!(wait(|| c.status().sessions >= 2 && c.status().connected));
        assert!(c.status().bad_frames >= 1);
        assert!(c.global_state().is_ok());
    }

    #[test]
    fn silent_opend_trips_keepalive_timeout() {
        let m = Mock::start(Faults { keepalive_secs: 1, ..Faults::default() });
        let c = Client::start(opts(m.addr()));
        m.set_faults(Faults { keepalive_secs: 1, mute: true, ..Faults::default() });
        assert!(wait(|| c.status().last_error.as_deref().is_some_and(|e| e.contains("keep-alive"))), "{:?}", c.status());
    }

    #[test]
    fn backoff_grows_caps_and_jitters() {
        let mut seed = 42;
        let (b, mx) = (Duration::from_millis(100), Duration::from_secs(5));
        let ds: Vec<Duration> = (0..12).map(|i| backoff(b, mx, i, &mut seed)).collect();
        assert!(ds[0] >= Duration::from_millis(50) && ds[0] <= b);
        assert!(ds.iter().all(|d| *d <= mx));
        assert!(ds[11] >= mx / 2);
        let again: Vec<Duration> = (0..12).map(|_| backoff(b, mx, 11, &mut seed)).collect();
        assert!(again.windows(2).any(|w| w[0] != w[1]), "jitter must vary");
    }

    #[test]
    fn code_helpers() {
        assert_eq!(split_code("US.AAPL").unwrap(), ("US", "AAPL"));
        assert!(split_code("AAPL").is_err() && split_code("XX.AAPL").is_err());
        assert_eq!(full_code(Some(2), "AAPL", "HK"), "US.AAPL");
        assert_eq!(full_code(None, "AAPL", "US"), "US.AAPL");
        assert_eq!(mask(281756479345015093), "••••5093");
    }
}

