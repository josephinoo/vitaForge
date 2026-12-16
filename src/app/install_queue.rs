//! The installs still to do (the running one first), kept on disk so a closed app or a
//! reboot can offer to pick them up again. Each entry keeps the choices made for it
//! (with or without game data, language), so a resumed install does what was asked.

use crate::data::AppEntry;
use std::path::{Path, PathBuf};

const QUEUE_PATH: &str = "ux0:data/vitaforge/install_queue.json";

fn queue_path() -> PathBuf {
    #[cfg(test)]
    {
        std::env::temp_dir().join(format!("vitaforge-queue-test-{}.json", std::process::id()))
    }
    #[cfg(not(test))]
    {
        PathBuf::from(QUEUE_PATH)
    }
}

/// What was left last time; empty when nothing was, or the file can't be read.
pub fn load() -> Vec<AppEntry> {
    load_from(&queue_path())
}

/// Replaces the saved list; an empty one removes the file.
pub fn save(entries: &[AppEntry]) {
    if let Err(err) = save_to(&queue_path(), entries) {
        crate::install::log_file(&format!("install queue not saved: {err:#}"));
    }
}

fn load_from(path: &Path) -> Vec<AppEntry> {
    std::fs::read(path)
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

fn save_to(path: &Path, entries: &[AppEntry]) -> anyhow::Result<()> {
    if entries.is_empty() {
        match std::fs::remove_file(path) {
            Err(err) if err.kind() != std::io::ErrorKind::NotFound => return Err(err.into()),
            _ => return Ok(()),
        }
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    // tmp + rename: a crash mid-write leaves the previous list, never half of one.
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, serde_json::to_vec(entries)?)?;
    std::fs::rename(&tmp, path)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saves_loads_and_clears() {
        let path = std::env::temp_dir().join(format!("vitaforge-queue-roundtrip-{}.json", std::process::id()));
        let entry = crate::app::sort_tests::entry("demo", "vitadb", 0, 1024, 0.0, "");
        save_to(&path, &[entry.clone()]).unwrap();
        let loaded = load_from(&path);
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded[0].id, entry.id);
        assert_eq!(loaded[0].data_url, None);
        save_to(&path, &[]).unwrap();
        assert!(!path.exists());
        assert!(load_from(&path).is_empty());
    }
}
