//! Offline kill switch. `raistrade-agent halt` writes a halt file; the order gate checks it before
//! every order and refuses while it exists. Works without internet (local file + local OpenD).

use crate::util::{now_ms, write_private};
use std::path::{Path, PathBuf};

pub fn halt_file(state_dir: &Path) -> PathBuf { state_dir.join("HALT") }

pub fn is_halted(state_dir: &Path) -> Option<String> {
    let p = halt_file(state_dir);
    // Fail closed: if the file exists but can't be read, still treat as halted.
    if p.exists() { Some(std::fs::read_to_string(&p).unwrap_or_else(|_| "halt file present".into())) } else { None }
}

pub fn set_halt(state_dir: &Path, reason: &str) -> std::io::Result<()> {
    write_private(&halt_file(state_dir), format!("halted at {} ms: {reason}\n", now_ms()).as_bytes())
}

pub fn clear_halt(state_dir: &Path) -> std::io::Result<()> {
    match std::fs::remove_file(halt_file(state_dir)) { Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e), _ => Ok(()) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::util::test_dir;
    #[test]
    fn halt_and_resume() {
        let d = test_dir("halt");
        assert!(is_halted(&d).is_none());
        set_halt(&d, "test").unwrap();
        assert!(is_halted(&d).unwrap().contains("test"));
        clear_halt(&d).unwrap();
        assert!(is_halted(&d).is_none());
        clear_halt(&d).unwrap(); // idempotent
    }
}
