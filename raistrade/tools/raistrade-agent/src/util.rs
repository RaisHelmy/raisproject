//! Small shared helpers: time, atomic 0600 file writes.

use std::{fs, io::Write, os::unix::fs::OpenOptionsExt, path::Path, time::{SystemTime, UNIX_EPOCH}};

pub fn now_ms() -> u64 { SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0) }

/// UTC day number (days since epoch) — the daily-loss window.
pub fn day(ms: u64) -> u64 { ms / 86_400_000 }

/// Writes `data` to `path` atomically (tmp file + rename), created with mode 0600 from the start.
pub fn write_private(path: &Path, data: &[u8]) -> std::io::Result<()> {
    if let Some(dir) = path.parent() { fs::create_dir_all(dir)?; }
    let tmp = path.with_extension(format!("tmp{}", std::process::id()));
    {
        let mut f = fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(&tmp)?;
        f.write_all(data)?;
        f.sync_all()?;
    }
    fs::rename(&tmp, path)
}

#[cfg(test)]
pub fn test_dir(name: &str) -> std::path::PathBuf {
    let d = std::env::temp_dir().join(format!("rta-test-{name}-{}-{}", std::process::id(), now_ms()));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).ok();
    d
}
