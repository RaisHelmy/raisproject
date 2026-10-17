//! Agent configuration. Trading environment and limits live here, on the host — the SaaS and any
//! command or bundle cannot change them.

use serde::{Deserialize, Serialize};
use std::path::PathBuf;

pub const DEFAULT_PATH: &str = "/etc/raistrade-agent/config.json";
pub const DEFAULT_STATE_DIR: &str = "/var/lib/raistrade-agent";
/// The phrase the live confirmation file must contain (written by `raistrade-agent allow-live`).
pub const LIVE_CONFIRM_PHRASE: &str = "I understand raistrade-agent will place REAL-MONEY orders";

/// Strict defaults for real money. No symbol is tradable until the owner adds one.
pub fn default_live_limits() -> Limits {
    Limits { max_order_qty: 1.0, max_order_value: 50.0, max_daily_loss: 20.0, allowed_symbols: vec![], max_orders_per_minute: 3 }
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
#[serde(rename_all = "lowercase")]
pub enum TrdEnv { #[default] Simulate, Live }

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Limits {
    /// Largest quantity in one order.
    pub max_order_qty: f64,
    /// Largest notional (qty × limit price) in one order, in the instrument's currency.
    pub max_order_value: f64,
    /// Trading stops for the day once realised losses reach this amount.
    pub max_daily_loss: f64,
    /// Only these codes may be traded (e.g. "US.AAPL"). Empty = nothing may be traded.
    pub allowed_symbols: Vec<String>,
    /// At most this many new orders (place or modify) in any 60-second window.
    pub max_orders_per_minute: u32,
}

impl Default for Limits {
    fn default() -> Self {
        Limits { max_order_qty: 100.0, max_order_value: 1_000.0, max_daily_loss: 100.0, allowed_symbols: vec!["US.AAPL".into()], max_orders_per_minute: 10 }
    }
}

fn d_opend_host() -> String { "127.0.0.1".into() }
fn d_opend_port() -> u16 { 11111 }
fn d_firm() -> String { "FUTUMY".into() }
fn d_market() -> String { "US".into() }
fn d_state() -> PathBuf { PathBuf::from(DEFAULT_STATE_DIR) }
fn d_confirm() -> PathBuf { PathBuf::from("/etc/raistrade-agent/LIVE_CONFIRMED") }
fn d_pwd() -> PathBuf { PathBuf::from("/etc/raistrade-agent/trade_pwd.md5") }
fn d_check_symbol() -> String { "US.AAPL".into() }

/// Degraded mode: what the agent does on its own when it loses RaisTrade (heartbeat timeout) or OpenD.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default)]
pub struct DegradedPolicy {
    /// Degraded after this long without a successful heartbeat to RaisTrade.
    pub saas_timeout_secs: u64,
    /// Degraded after OpenD has been down / logged out this long.
    pub opend_timeout_secs: u64,
    /// Refuse new entry orders while degraded (exits and protective stops are still allowed).
    pub reject_new_orders: bool,
    /// Cancel entry orders that are still working when degraded mode starts.
    pub cancel_unfilled_entries: bool,
    /// Leave protective stop orders in place (false = cancel them too).
    pub keep_protective_stops: bool,
    /// If set: close all positions once degraded for this long. Off by default.
    pub flatten_after_secs: Option<u64>,
}

impl Default for DegradedPolicy {
    fn default() -> Self {
        DegradedPolicy { saas_timeout_secs: 60, opend_timeout_secs: 30, reject_new_orders: true, cancel_unfilled_entries: true, keep_protective_stops: true, flatten_after_secs: None }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Config {
    pub server: String,
    pub token: String,
    pub name: String,
    #[serde(default = "d_opend_host")] pub opend_host: String,
    #[serde(default = "d_opend_port")] pub opend_port: u16,
    #[serde(default = "d_firm")] pub firm: String,
    #[serde(default = "d_market")] pub market: String,
    /// Legacy field (ignored). Real trading = host permission (`allow-live`) AND the switch in RaisTrade.
    #[serde(default)] pub trd_env: TrdEnv,
    /// Host permission for real trading: must contain LIVE_CONFIRM_PHRASE. Written by `allow-live`.
    #[serde(default = "d_confirm")] pub live_confirm_file: PathBuf,
    /// MD5 of the moomoo trade password (0600), used to unlock real trading in OpenD. Written by `allow-live`.
    #[serde(default = "d_pwd")] pub trade_pwd_file: PathBuf,
    /// Limits for the paper account.
    #[serde(default)] pub limits: Limits,
    /// Limits for REAL money — separate and strict. Commands and bundles can't change them.
    #[serde(default = "default_live_limits")] pub live_limits: Limits,
    #[serde(default = "d_state")] pub state_dir: PathBuf,
    /// Symbol used by the order-cycle check (must be in allowed_symbols).
    #[serde(default = "d_check_symbol")] pub check_symbol: String,
    #[serde(default)] pub degraded: DegradedPolicy,
}

#[derive(Debug, PartialEq, Clone)]
pub enum EnvError { LiveNotAllowedOnHost, LiveSwitchedOff, NotUnlocked(String) }

impl std::fmt::Display for EnvError {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        match self {
            EnvError::LiveNotAllowedOnHost => write!(f, "real trading is not allowed on this host — run: sudo raistrade-agent allow-live"),
            EnvError::LiveSwitchedOff => write!(f, "real trading is switched off in RaisTrade"),
            EnvError::NotUnlocked(e) => write!(f, "real trading is not unlocked in OpenD: {e}"),
        }
    }
}

impl Config {
    /// Host half of the real-trading permission: confirmation file with the exact phrase + stored trade password.
    /// The other half is the switch in RaisTrade; both are required, and RaisTrade alone can't turn it on.
    pub fn live_allowed(&self) -> Result<(), EnvError> {
        let confirmed = std::fs::read_to_string(&self.live_confirm_file).map(|s| s.trim() == LIVE_CONFIRM_PHRASE).unwrap_or(false);
        if confirmed && self.trade_pwd_md5().is_some() { Ok(()) } else { Err(EnvError::LiveNotAllowedOnHost) }
    }
    pub fn trade_pwd_md5(&self) -> Option<String> {
        std::fs::read_to_string(&self.trade_pwd_file).ok().map(|s| s.trim().to_lowercase()).filter(|s| s.len() == 32 && s.chars().all(|c| c.is_ascii_hexdigit()))
    }
    pub fn load(path: &str) -> Result<Config, String> {
        let raw = std::fs::read_to_string(path).map_err(|e| format!("cannot read {path}: {e} — run: raistrade-agent connect ..."))?;
        serde_json::from_str(&raw).map_err(|e| format!("bad config {path}: {e}"))
    }
}

#[cfg(test)]
pub fn test_config(state: PathBuf) -> Config {
    Config {
        server: "https://example.invalid".into(), token: "rta_test".into(), name: "t".into(), opend_host: d_opend_host(), opend_port: 11111,
        firm: d_firm(), market: d_market(), trd_env: TrdEnv::Simulate, live_confirm_file: state.join("LIVE_CONFIRMED"), trade_pwd_file: state.join("trade_pwd.md5"), live_limits: default_live_limits(),
        limits: Limits::default(), state_dir: state, check_symbol: d_check_symbol(), degraded: DegradedPolicy::default(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::util::test_dir;

    #[test]
    fn real_trading_is_not_allowed_by_default() {
        let mut c: Config = serde_json::from_str(r#"{"server":"s","token":"t","name":"n"}"#).unwrap();
        // Don't depend on this machine's /etc/raistrade-agent: point the host-permission files at an empty dir.
        let d = test_dir("env0");
        c.live_confirm_file = d.join("LIVE_CONFIRMED"); c.trade_pwd_file = d.join("trade_pwd.md5");
        assert_eq!(c.live_allowed(), Err(EnvError::LiveNotAllowedOnHost));
        assert!(c.live_limits.allowed_symbols.is_empty() && c.live_limits.max_order_qty == 1.0, "strict live defaults");
    }

    #[test]
    fn host_permission_needs_exact_phrase_and_password_hash() {
        let d = test_dir("env1");
        let c = test_config(d.clone());
        std::fs::write(d.join("LIVE_CONFIRMED"), LIVE_CONFIRM_PHRASE).unwrap();
        assert!(c.live_allowed().is_err(), "no password yet");
        std::fs::write(d.join("trade_pwd.md5"), "not-a-hash").unwrap();
        assert!(c.live_allowed().is_err());
        std::fs::write(d.join("trade_pwd.md5"), "0123456789abcdef0123456789abcdef\n").unwrap();
        assert!(c.live_allowed().is_ok());
        std::fs::write(d.join("LIVE_CONFIRMED"), "yes").unwrap();
        assert!(c.live_allowed().is_err(), "wrong phrase");
    }
}
