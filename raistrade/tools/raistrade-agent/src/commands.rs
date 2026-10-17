//! Command protocol: every server command carries a unique `id` and `expires_at` (ms). The agent
//! rejects expired, malformed and already-seen commands. The seen-set is persisted on disk BEFORE
//! a command runs, so a command runs at most once even across restarts.

use crate::util::{now_ms, write_private};
use serde::Deserialize;
use std::{collections::BTreeMap, path::{Path, PathBuf}};

const KEEP_MS: u64 = 7 * 86_400_000;
const MAX_ENTRIES: usize = 10_000;

#[derive(Deserialize, Debug, Clone)]
pub struct Command {
    pub id: Option<String>, pub kind: Option<String>, pub expires_at: Option<u64>,
    /// Kind-specific arguments (e.g. an order ticket). Validated again by the handler and the order gate.
    #[serde(default)] pub params: Option<serde_json::Value>,
}

#[derive(Debug, PartialEq)]
pub enum Reject { MissingId, MissingExpiry, Expired { by_ms: u64 }, Duplicate, Store(String) }

impl std::fmt::Display for Reject {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        match self {
            Reject::MissingId => write!(f, "rejected: command has no id"),
            Reject::MissingExpiry => write!(f, "rejected: command has no expires_at"),
            Reject::Expired { by_ms } => write!(f, "rejected: command expired {by_ms} ms ago"),
            Reject::Duplicate => write!(f, "rejected: command id already seen"),
            Reject::Store(e) => write!(f, "rejected: cannot persist seen-set ({e})"),
        }
    }
}

pub struct SeenStore { path: PathBuf, seen: BTreeMap<String, u64> }

impl SeenStore {
    pub fn open(state_dir: &Path) -> SeenStore {
        let path = state_dir.join("seen_commands.json");
        let seen = std::fs::read(&path).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        SeenStore { path, seen }
    }

    /// Validates a command and records its id. Returns the id if the command may run.
    pub fn accept(&mut self, cmd: &Command, now: u64) -> Result<String, Reject> {
        let id = cmd.id.clone().filter(|s| !s.is_empty()).ok_or(Reject::MissingId)?;
        let exp = cmd.expires_at.ok_or(Reject::MissingExpiry)?;
        if now > exp { return Err(Reject::Expired { by_ms: now - exp }); }
        if self.seen.contains_key(&id) { return Err(Reject::Duplicate); }
        self.seen.insert(id.clone(), now);
        self.prune(now);
        let data = serde_json::to_vec(&self.seen).map_err(|e| Reject::Store(e.to_string()))?;
        // Persist before running: if this fails the command does not run.
        write_private(&self.path, &data).map_err(|e| { self.seen.remove(&id); Reject::Store(e.to_string()) })?;
        Ok(id)
    }

    fn prune(&mut self, now: u64) {
        self.seen.retain(|_, t| now.saturating_sub(*t) < KEEP_MS);
        while self.seen.len() > MAX_ENTRIES {
            let oldest = self.seen.iter().min_by_key(|(_, t)| **t).map(|(k, _)| k.clone());
            match oldest { Some(k) => { self.seen.remove(&k); } None => break }
        }
    }
}

pub fn accept_now(store: &mut SeenStore, cmd: &Command) -> Result<String, Reject> { store.accept(cmd, now_ms()) }

#[cfg(test)]
mod tests {
    use super::*;
    use crate::util::test_dir;
    fn cmd(id: &str, exp: u64) -> Command { Command { id: Some(id.into()), kind: Some("checks".into()), expires_at: Some(exp), params: None } }

    #[test]
    fn expired_commands_are_rejected() {
        let mut s = SeenStore::open(&test_dir("cmd1"));
        assert_eq!(s.accept(&cmd("a", 1_000), 2_000), Err(Reject::Expired { by_ms: 1_000 }));
    }

    #[test]
    fn missing_id_or_expiry_is_rejected() {
        let mut s = SeenStore::open(&test_dir("cmd2"));
        assert_eq!(s.accept(&Command { id: None, kind: None, expires_at: Some(9), params: None }, 1), Err(Reject::MissingId));
        assert_eq!(s.accept(&Command { id: Some("x".into()), kind: None, expires_at: None, params: None }, 1), Err(Reject::MissingExpiry));
    }

    #[test]
    fn duplicate_ids_are_rejected() {
        let mut s = SeenStore::open(&test_dir("cmd3"));
        assert!(s.accept(&cmd("a", 10_000), 1_000).is_ok());
        assert_eq!(s.accept(&cmd("a", 10_000), 1_500), Err(Reject::Duplicate));
    }

    #[test]
    fn seen_set_survives_restart() {
        let d = test_dir("cmd4");
        assert!(SeenStore::open(&d).accept(&cmd("a", 10_000), 1_000).is_ok());
        let mut again = SeenStore::open(&d); // simulates an agent restart
        assert_eq!(again.accept(&cmd("a", 10_000), 1_100), Err(Reject::Duplicate));
    }

    #[test]
    fn seen_file_is_private() {
        use std::os::unix::fs::PermissionsExt;
        let d = test_dir("cmd5");
        SeenStore::open(&d).accept(&cmd("a", 10_000), 1).unwrap();
        let mode = std::fs::metadata(d.join("seen_commands.json")).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
    }
}
