//! Degraded mode. The agent loop calls `Monitor::tick` every cycle with whether the last RaisTrade
//! heartbeat succeeded and the OpenD state. When RaisTrade has been unreachable longer than
//! `saas_timeout_secs`, or OpenD down / logged out longer than `opend_timeout_secs`, the agent goes
//! degraded and applies the local policy on its own:
//!   reject new entries (gate) → cancel unfilled entries (once OpenD is reachable) → keep protective
//!   stops (default) → optionally flatten after `flatten_after_secs`.
//! Every transition and action is written to the event buffer for replay.

use crate::config::DegradedPolicy;
use crate::events::EventLog;
use crate::gate::Gate;
use serde_json::json;

/// OpenD as the agent sees it, reported to RaisTrade (never with any order queued behind it).
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum OpendState { Ok, Down, ReloginRequired, NoPaperAccount }

impl OpendState {
    pub fn from_client(c: &crate::opend::Client) -> OpendState {
        let s = c.status();
        if !s.connected { return OpendState::Down; }
        match c.global_state() {
            Ok(g) if !(g.qot_logined && g.trd_logined) => OpendState::ReloginRequired,
            Ok(_) if s.acc_id.is_none() => OpendState::NoPaperAccount,
            Ok(_) => OpendState::Ok,
            Err(_) => OpendState::Down,
        }
    }
}

#[derive(Debug, Default)]
pub struct Monitor {
    last_saas_ok: u64,
    opend_bad_since: Option<u64>,
    last_opend: Option<OpendState>,
    since: Option<u64>,
    reason: Option<String>,
    entries_cancelled: bool,
    flattened: bool,
}

impl Monitor {
    pub fn new(now: u64) -> Monitor { Monitor { last_saas_ok: now, ..Monitor::default() } }
    pub fn degraded(&self) -> Option<serde_json::Value> { self.since.map(|s| json!({ "since": s, "reason": self.reason })) }

    pub fn tick(&mut self, now: u64, saas_ok: bool, opend: OpendState, p: &DegradedPolicy, gate: Option<&mut Gate>, ev: &mut EventLog) {
        if saas_ok { self.last_saas_ok = now; }
        if self.last_opend != Some(opend) {
            let _ = ev.append("opend_state", json!({ "state": opend, "previous": self.last_opend }));
            self.last_opend = Some(opend);
        }
        if opend == OpendState::Ok { self.opend_bad_since = None; } else if self.opend_bad_since.is_none() { self.opend_bad_since = Some(now); }

        let saas_lost = now.saturating_sub(self.last_saas_ok) >= p.saas_timeout_secs * 1000;
        let opend_lost = self.opend_bad_since.is_some_and(|t| now.saturating_sub(t) >= p.opend_timeout_secs * 1000);
        let reason = match (saas_lost, opend_lost) {
            (true, true) => Some(format!("RaisTrade unreachable and OpenD {opend:?}")),
            (true, false) => Some(format!("no RaisTrade heartbeat for {}s", now.saturating_sub(self.last_saas_ok) / 1000)),
            (false, true) => Some(format!("OpenD {opend:?}")),
            (false, false) => None,
        };
        let Some(gate) = gate else { return };
        match (&self.since, reason) {
            (None, Some(r)) => {
                self.since = Some(now); self.reason = Some(r.clone()); self.entries_cancelled = false; self.flattened = false;
                gate.set_degraded(Some(r.clone()));
                let _ = ev.append("degraded_enter", json!({ "reason": r, "policy": p }));
            }
            (Some(_), Some(r)) => { if self.reason.as_deref() != Some(r.as_str()) { self.reason = Some(r.clone()); gate.set_degraded(Some(r)); } }
            (Some(s), None) => {
                let _ = ev.append("degraded_exit", json!({ "lasted_ms": now.saturating_sub(*s) }));
                *self = Monitor { last_saas_ok: self.last_saas_ok, opend_bad_since: self.opend_bad_since, last_opend: self.last_opend, ..Monitor::default() };
                gate.set_degraded(None);
                return;
            }
            (None, None) => return,
        }
        // Actions need OpenD; they are retried each tick until they succeed.
        if opend == OpendState::Down { return; }
        if p.cancel_unfilled_entries && !self.entries_cancelled {
            match gate.cancel_unfilled_entries(p.keep_protective_stops) {
                Ok(ids) => { self.entries_cancelled = true; let _ = ev.append("degraded_cancel_entries", json!({ "cancelled": ids, "kept_protective_stops": p.keep_protective_stops })); }
                Err(e) => { let _ = ev.append("degraded_action_failed", json!({ "action": "cancel_entries", "error": e.to_string() })); }
            }
        }
        if let (Some(after), Some(since), false) = (p.flatten_after_secs, self.since, self.flattened) {
            if now.saturating_sub(since) >= after * 1000 {
                let res = gate.flatten(&since.to_string());
                // One attempt per episode (a limit or price problem won't fix itself by retrying every tick).
                self.flattened = true;
                let _ = ev.append("degraded_flatten", json!({ "all_ok": res.iter().all(|r| r.is_ok()), "orders": res.iter().map(|r| match r { Ok(a) => json!({ "ok": a.client_order_id }), Err(e) => json!({ "error": e.to_string() }) }).collect::<Vec<_>>() }));
            }
        }
    }
}
