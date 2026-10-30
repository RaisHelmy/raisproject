//! Hard local limits. Evaluated by the order gate for every new or modified order; values come only
//! from the local config file.

use crate::config::Limits;
use crate::util::day;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OrderReq { pub client_order_id: String, pub symbol: String, pub side: Side, pub qty: f64, pub price: f64, #[serde(default)] pub role: OrderRole,
    /// Stop trigger price: makes this a broker-side stop (market) order. `price` must equal it for the limit checks.
    #[serde(default)] pub stop_price: Option<f64>,
    /// US limit orders only: may fill in pre-market, after-hours and moomoo's overnight session (Session_ALL + fillOutsideRTH).
    #[serde(default)] pub extended: bool }

/// What an order is for — the degraded-mode policy treats them differently.
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OrderRole { #[default] Entry, Exit, ProtectiveStop }

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub enum Side { Buy, Sell }

#[derive(Debug, PartialEq)]
pub enum LimitError { BadQty, QtyTooLarge { max: f64 }, ValueTooLarge { value: f64, max: f64 }, SymbolNotAllowed(String), RateLimited { max: u32 }, DailyLossReached { used: f64, max: f64 } }

impl std::fmt::Display for LimitError {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        match self {
            LimitError::BadQty => write!(f, "quantity and price must be positive"),
            LimitError::QtyTooLarge { max } => write!(f, "quantity above the local limit of {max}"),
            LimitError::ValueTooLarge { value, max } => write!(f, "order value {value:.2} above the local limit of {max:.2}"),
            LimitError::SymbolNotAllowed(s) => write!(f, "{s} is not in allowed_symbols"),
            LimitError::RateLimited { max } => write!(f, "more than {max} orders in the last minute"),
            LimitError::DailyLossReached { used, max } => write!(f, "daily loss {used:.2} has reached the limit of {max:.2}"),
        }
    }
}

/// Persisted counters the limits need (order timestamps for the rate limit, realised loss today).
#[derive(Default, Serialize, Deserialize, Debug, Clone)]
pub struct LimitState { pub recent_orders: Vec<u64>, pub loss_day: u64, pub loss_today: f64 }

impl LimitState {
    pub fn record_order(&mut self, now: u64) { self.recent_orders.retain(|t| now.saturating_sub(*t) < 60_000); self.recent_orders.push(now); }
    /// Realised P&L from a fill/close; only losses count toward the daily limit.
    pub fn record_realised(&mut self, pnl: f64, now: u64) {
        if self.loss_day != day(now) { self.loss_day = day(now); self.loss_today = 0.0; }
        if pnl < 0.0 { self.loss_today += -pnl; }
    }
    fn loss_for(&self, now: u64) -> f64 { if self.loss_day == day(now) { self.loss_today } else { 0.0 } }
}

pub fn check(l: &Limits, st: &LimitState, o: &OrderReq, now: u64) -> Result<(), LimitError> {
    if !(o.qty > 0.0 && o.price > 0.0 && o.qty.is_finite() && o.price.is_finite()) { return Err(LimitError::BadQty); }
    if !l.allowed_symbols.iter().any(|s| s == &o.symbol) { return Err(LimitError::SymbolNotAllowed(o.symbol.clone())); }
    if o.qty > l.max_order_qty { return Err(LimitError::QtyTooLarge { max: l.max_order_qty }); }
    let value = o.qty * o.price;
    if value > l.max_order_value { return Err(LimitError::ValueTooLarge { value, max: l.max_order_value }); }
    let used = st.loss_for(now);
    if used >= l.max_daily_loss { return Err(LimitError::DailyLossReached { used, max: l.max_daily_loss }); }
    let recent = st.recent_orders.iter().filter(|t| now.saturating_sub(**t) < 60_000).count() as u32;
    if recent >= l.max_orders_per_minute { return Err(LimitError::RateLimited { max: l.max_orders_per_minute }); }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn o(sym: &str, qty: f64, price: f64) -> OrderReq { OrderReq { client_order_id: "c".into(), symbol: sym.into(), side: Side::Buy, qty, price, role: OrderRole::Entry, stop_price: None, extended: false } }
    const NOW: u64 = 1_800_000_000_000;

    #[test]
    fn accepts_an_order_within_limits() { assert_eq!(check(&Limits::default(), &LimitState::default(), &o("US.AAPL", 1.0, 100.0), NOW), Ok(())); }
    #[test]
    fn rejects_symbols_not_allowed() { assert_eq!(check(&Limits::default(), &LimitState::default(), &o("US.TSLA", 1.0, 1.0), NOW), Err(LimitError::SymbolNotAllowed("US.TSLA".into()))); }
    #[test]
    fn empty_allow_list_blocks_everything() {
        let l = Limits { allowed_symbols: vec![], ..Limits::default() };
        assert!(matches!(check(&l, &LimitState::default(), &o("US.AAPL", 1.0, 1.0), NOW), Err(LimitError::SymbolNotAllowed(_))));
    }
    #[test]
    fn rejects_oversized_quantity() { assert_eq!(check(&Limits::default(), &LimitState::default(), &o("US.AAPL", 101.0, 1.0), NOW), Err(LimitError::QtyTooLarge { max: 100.0 })); }
    #[test]
    fn rejects_oversized_value() { assert!(matches!(check(&Limits::default(), &LimitState::default(), &o("US.AAPL", 10.0, 200.0), NOW), Err(LimitError::ValueTooLarge { .. }))); }
    #[test]
    fn rejects_bad_numbers() {
        for (q, p) in [(0.0, 1.0), (1.0, 0.0), (-1.0, 1.0), (f64::NAN, 1.0), (1.0, f64::INFINITY)] {
            assert_eq!(check(&Limits::default(), &LimitState::default(), &o("US.AAPL", q, p), NOW), Err(LimitError::BadQty));
        }
    }
    #[test]
    fn rate_limit_counts_the_last_minute() {
        let mut st = LimitState::default();
        for i in 0..10 { st.record_order(NOW - 50_000 + i); }
        assert_eq!(check(&Limits::default(), &st, &o("US.AAPL", 1.0, 1.0), NOW), Err(LimitError::RateLimited { max: 10 }));
        assert_eq!(check(&Limits::default(), &st, &o("US.AAPL", 1.0, 1.0), NOW + 60_000), Ok(()));
    }
    #[test]
    fn daily_loss_blocks_until_the_next_day() {
        let mut st = LimitState::default();
        st.record_realised(-60.0, NOW);
        st.record_realised(25.0, NOW); // profits don't offset
        st.record_realised(-40.0, NOW);
        assert!(matches!(check(&Limits::default(), &st, &o("US.AAPL", 1.0, 1.0), NOW), Err(LimitError::DailyLossReached { .. })));
        assert_eq!(check(&Limits::default(), &st, &o("US.AAPL", 1.0, 1.0), NOW + 86_400_000), Ok(()));
    }
}
