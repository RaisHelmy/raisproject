//! Disk-backed event buffer. Everything worth telling RaisTrade (fills, order updates, resyncs,
//! OpenD state changes, degraded-mode actions, undelivered command results) is appended here first,
//! with a gap-free sequence number, and fsynced. Events are replayed to the server strictly in
//! order; only what the server acknowledges is trimmed. Survives restarts and long outages.
//! (Events are reports only — orders are never buffered.)

use crate::util::{now_ms, write_private};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::fs::{self, OpenOptions};
use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

/// Hard cap on unacknowledged events kept on disk; beyond it the oldest are dropped and a
/// `buffer_overflow` event records how many.
const MAX_PENDING: usize = 50_000;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Event { pub seq: u64, pub at: u64, pub kind: String, pub data: Value }

pub struct EventLog {
    log: PathBuf, ack_path: PathBuf, next_seq: u64, acked: u64, pending: usize,
    /// Identifies this log; a fresh install starts a new epoch so the server resets its sequence.
    pub epoch: String,
}

impl EventLog {
    pub fn open(state_dir: &Path) -> EventLog {
        let log = state_dir.join("events.jsonl");
        let ack_path = state_dir.join("events_ack");
        let acked = fs::read_to_string(&ack_path).ok().and_then(|s| s.trim().parse().ok()).unwrap_or(0);
        let epoch_path = state_dir.join("events_epoch");
        let epoch = fs::read_to_string(&epoch_path).ok().map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).unwrap_or_else(|| {
            let e = format!("{:x}-{:x}", now_ms(), std::process::id());
            let _ = write_private(&epoch_path, e.as_bytes());
            e
        });
        let mut el = EventLog { log, ack_path, next_seq: acked + 1, acked, pending: 0, epoch };
        let all = el.read_all();
        el.next_seq = all.last().map(|e| e.seq + 1).unwrap_or(acked + 1).max(acked + 1);
        el.pending = all.iter().filter(|e| e.seq > acked).count();
        el
    }

    /// Reads every intact line; a torn last line (crash mid-write) is ignored.
    fn read_all(&self) -> Vec<Event> {
        let Ok(f) = fs::File::open(&self.log) else { return vec![] };
        BufReader::new(f).lines().map_while(Result::ok).filter_map(|l| serde_json::from_str::<Event>(&l).ok()).collect()
    }

    pub fn append(&mut self, kind: &str, data: Value) -> std::io::Result<u64> {
        if self.pending >= MAX_PENDING { self.drop_oldest(MAX_PENDING / 10)?; }
        let e = Event { seq: self.next_seq, at: now_ms(), kind: kind.into(), data };
        let mut line = serde_json::to_vec(&e).map_err(std::io::Error::other)?;
        line.push(b'\n');
        let mut f = OpenOptions::new().create(true).append(true).mode(0o600).open(&self.log)?;
        f.write_all(&line)?;
        f.sync_data()?;
        self.next_seq += 1;
        self.pending += 1;
        Ok(e.seq)
    }

    /// Up to `limit` unacknowledged events, oldest first.
    pub fn pending(&self, limit: usize) -> Vec<Event> { self.read_all().into_iter().filter(|e| e.seq > self.acked).take(limit).collect() }
    pub fn pending_count(&self) -> usize { self.pending }

    /// The server has stored everything up to and including `seq`.
    pub fn ack(&mut self, seq: u64) -> std::io::Result<()> {
        if seq <= self.acked { return Ok(()); }
        let seq = seq.min(self.next_seq - 1);
        write_private(&self.ack_path, seq.to_string().as_bytes())?;
        self.acked = seq;
        let rest: Vec<Event> = self.read_all().into_iter().filter(|e| e.seq > seq).collect();
        self.pending = rest.len();
        // Compact: rewrite the log with only unacknowledged events.
        let mut data = Vec::new();
        for e in &rest { data.extend(serde_json::to_vec(e).map_err(std::io::Error::other)?); data.push(b'\n'); }
        write_private(&self.log, &data)
    }

    fn drop_oldest(&mut self, n: usize) -> std::io::Result<()> {
        let first = self.pending(1).first().map(|e| e.seq).unwrap_or(self.acked + 1);
        let upto = first + n as u64 - 1;
        self.ack(upto)?;
        self.append("buffer_overflow", serde_json::json!({ "dropped_through_seq": upto, "dropped": n }))?;
        Ok(())
    }
}

/// Sends pending events in order until the buffer is empty or the server stops acknowledging.
pub fn replay(log: &mut EventLog, mut send: impl FnMut(&[Event]) -> Result<u64, String>) -> Result<usize, String> {
    let mut sent = 0;
    loop {
        let batch = log.pending(200);
        if batch.is_empty() { return Ok(sent); }
        let acked = send(&batch)?;
        // The server acknowledges the highest seq it holds contiguously; never trust it past what we sent.
        let last = batch.last().map(|e| e.seq).unwrap_or(0);
        if acked < batch[0].seq { return Err(format!("server acknowledged {acked}, expected ≥ {}", batch[0].seq)); }
        log.ack(acked.min(last)).map_err(|e| e.to_string())?;
        sent += (acked.min(last) - batch[0].seq + 1) as usize;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::util::test_dir;
    use serde_json::json;

    #[test]
    fn appends_in_order_and_survives_restart() {
        let d = test_dir("ev1");
        let mut l = EventLog::open(&d);
        for i in 0..5 { assert_eq!(l.append("fill", json!({ "i": i })).unwrap(), i + 1); }
        drop(l);
        let mut l = EventLog::open(&d);
        assert_eq!(l.pending_count(), 5);
        assert_eq!(l.append("x", json!(null)).unwrap(), 6);
        assert_eq!(l.pending(100).iter().map(|e| e.seq).collect::<Vec<_>>(), vec![1, 2, 3, 4, 5, 6]);
    }

    #[test]
    fn ack_trims_and_sequence_continues_after_restart() {
        let d = test_dir("ev2");
        let mut l = EventLog::open(&d);
        for _ in 0..4 { l.append("a", json!(1)).unwrap(); }
        l.ack(3).unwrap();
        assert_eq!(l.pending(10).iter().map(|e| e.seq).collect::<Vec<_>>(), vec![4]);
        l.ack(4).unwrap();
        drop(l);
        let mut l = EventLog::open(&d);
        assert_eq!(l.pending_count(), 0);
        assert_eq!(l.append("b", json!(2)).unwrap(), 5, "sequence never restarts");
        assert_eq!(EventLog::open(&d).epoch, l.epoch, "epoch is stable across restarts");
        assert_ne!(EventLog::open(&test_dir("ev2b")).epoch, "");
    }

    #[test]
    fn torn_last_line_is_ignored() {
        let d = test_dir("ev3");
        let mut l = EventLog::open(&d);
        l.append("a", json!(1)).unwrap();
        drop(l);
        let mut f = OpenOptions::new().append(true).open(d.join("events.jsonl")).unwrap();
        f.write_all(b"{\"seq\":2,\"at\":1,\"ki").unwrap();
        let l = EventLog::open(&d);
        assert_eq!(l.pending(10).len(), 1);
    }

    #[test]
    fn replay_sends_in_order_and_stops_on_failure() {
        let d = test_dir("ev4");
        let mut l = EventLog::open(&d);
        for i in 0..450 { l.append("e", json!(i)).unwrap(); }
        let mut got = vec![];
        let mut calls = 0;
        // Server is down on the 2nd batch: nothing after the first batch may be trimmed.
        let r = replay(&mut l, |b| { calls += 1; if calls == 2 { return Err("down".into()); } got.extend(b.iter().map(|e| e.seq)); Ok(b.last().unwrap().seq) });
        assert!(r.is_err());
        assert_eq!(l.pending_count(), 250);
        let n = replay(&mut l, |b| { got.extend(b.iter().map(|e| e.seq)); Ok(b.last().unwrap().seq) }).unwrap();
        assert_eq!(n, 250);
        assert_eq!(got, (1..=450).collect::<Vec<u64>>(), "every event exactly once, in order");
    }

    #[test]
    fn partial_ack_resends_the_rest() {
        let d = test_dir("ev5");
        let mut l = EventLog::open(&d);
        for _ in 0..10 { l.append("e", json!(0)).unwrap(); }
        let mut first = true;
        let mut seen = vec![];
        replay(&mut l, |b| { seen.push(b[0].seq); if first { first = false; Ok(4) } else { Ok(b.last().unwrap().seq) } }).unwrap();
        assert_eq!(seen, vec![1, 5]);
        assert_eq!(l.pending_count(), 0);
    }

    #[test]
    fn files_are_private() {
        use std::os::unix::fs::PermissionsExt;
        let d = test_dir("ev6");
        let mut l = EventLog::open(&d);
        l.append("a", json!(1)).unwrap();
        assert_eq!(fs::metadata(d.join("events.jsonl")).unwrap().permissions().mode() & 0o777, 0o600);
        l.ack(1).unwrap();
        assert_eq!(fs::metadata(d.join("events_ack")).unwrap().permissions().mode() & 0o777, 0o600);
    }
}
