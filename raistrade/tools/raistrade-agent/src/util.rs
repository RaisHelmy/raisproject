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

/// "YYYY-MM-DD HH:MM:SS" for a unix ms timestamp shifted by `offset_h` hours (civil calendar, no deps).
pub fn fmt_time(ms: u64, offset_h: i64) -> String {
    let secs = (ms / 1000) as i64 + offset_h * 3600;
    let (days, rem) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
    let z = days + 719_468; let era = z.div_euclid(146_097); let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365; let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153; let d = doy - (153 * mp + 2) / 5 + 1; let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02} {:02}:{:02}:{:02}", rem / 3600, rem % 3600 / 60, rem % 60)
}

#[cfg(test)]
mod time_tests {
    #[test]
    fn formats_civil_time() {
        assert_eq!(super::fmt_time(0, 0), "1970-01-01 00:00:00");
        assert_eq!(super::fmt_time(1_792_419_366_557, -4), "2026-10-19 10:16:06");
        assert_eq!(super::fmt_time(951_782_400_000, 0), "2000-02-29 00:00:00");
    }
}
