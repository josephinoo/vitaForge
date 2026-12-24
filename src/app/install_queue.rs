//! The installs still to do (the running one first), kept on disk so a closed app or a
//! reboot can offer to pick them up again. Each entry keeps the choices made for it
//! (with or without game data, language), so a resumed install does what was asked.

use crate::data::AppEntry;
use std::path::{Path, PathBuf};

const QUEUE_PATH: &str = "ux0:data/vitaforge/install_queue.json";
const PENDING_DATA_PATH: &str = "ux0:data/vitaforge/pending_data.json";
static PENDING_DATA_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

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

fn pending_data_path() -> PathBuf {
    #[cfg(test)]
    {
        std::env::temp_dir().join(format!("vitaforge-pending-data-test-{}.json", std::process::id()))
    }
    #[cfg(not(test))]
    {
        PathBuf::from(PENDING_DATA_PATH)
    }
}

/// What was left last time (plus any post-promote Game Data that never finished);
/// empty when nothing was, or the file can't be read.
pub fn load() -> Vec<AppEntry> {
    let mut entries = load_from(&queue_path());
    for pending in load_pending_data() {
        if !entries.iter().any(|e| e.id == pending.id) {
            entries.push(pending);
        }
    }
    entries
}

/// Replaces the saved list; an empty one removes the file.
pub fn save(entries: &[AppEntry]) {
    if let Err(err) = save_to(&queue_path(), entries) {
        crate::install::log_file(&format!("install queue not saved: {err:#}"));
    }
}

/// Records an app whose VPK was promoted before its Game Data finished installing,
/// so a crash or failed download can be offered for recovery on next launch.
pub fn record_pending_data(entry: &AppEntry) {
    let _guard = PENDING_DATA_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let path = pending_data_path();
    let mut entries = load_from(&path);
    entries.retain(|e| e.id != entry.id);
    entries.push(entry.clone());
    if let Err(err) = save_to(&path, &entries) {
        crate::install::log_file(&format!("pending data journal not saved: {err:#}"));
    }
}

/// An install of `entry` ended: its journal entry goes once the data is in (or queued in the plugin)
/// or the user cancelled. A failure keeps it, and so does an app-only install: the data is still missing.
pub fn settle_pending_data(entry: &AppEntry, succeeded: bool, cancelled: bool) {
    if cancelled || (succeeded && entry.data_url.is_some()) {
        clear_pending_data(&entry.id);
    }
}

/// Clears `id` from the post-promote Game Data journal.
pub fn clear_pending_data(id: &str) {
    let _guard = PENDING_DATA_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let path = pending_data_path();
    let mut entries = load_from(&path);
    let before = entries.len();
    entries.retain(|e| e.id != id);
    if entries.len() != before
        && let Err(err) = save_to(&path, &entries)
    {
        crate::install::log_file(&format!("pending data journal not cleared: {err:#}"));
    }
}

/// Any apps whose VPK was promoted but whose Game Data download/extraction never completed.
pub fn load_pending_data() -> Vec<AppEntry> {
    let _guard = PENDING_DATA_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    load_from(&pending_data_path())
}

fn load_from(path: &Path) -> Vec<AppEntry> {
    crate::data::settings::read_or_tmp(path)
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

fn save_to(path: &Path, entries: &[AppEntry]) -> anyhow::Result<()> {
    if entries.is_empty() {
        // or load_from would bring back the list a failed rename left behind
        let _ = std::fs::remove_file(path.with_extension("json.tmp"));
        match std::fs::remove_file(path) {
            Err(err) if err.kind() != std::io::ErrorKind::NotFound => return Err(err.into()),
            _ => return Ok(()),
        }
    }
    if let Some(parent) = path.parent() {
        crate::install::ensure_dir(parent)?;
    }
    // tmp + remove + rename: Vita ux0 sceIoRename does not overwrite an existing target.
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, serde_json::to_vec(entries)?)?;
    let _ = std::fs::remove_file(path);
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
        let entry2 = crate::app::sort_tests::entry("demo2", "vitadb", 0, 2048, 0.0, "");
        save_to(&path, &[entry2.clone()]).unwrap();
        let loaded = load_from(&path);
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded[0].id, entry2.id);
        assert_eq!(loaded[0].data_url, None);
        assert!(!path.with_extension("json.tmp").exists());
        save_to(&path, &[]).unwrap();
        assert!(!path.exists());
        assert!(load_from(&path).is_empty());
    }

    #[test]
    fn pending_data_journal_round_trips_and_deduplicates() {
        let a = crate::app::sort_tests::entry("pd-a", "vitadb", 0, 100, 0.0, "");
        let b = crate::app::sort_tests::entry("pd-b", "vitadb", 0, 200, 0.0, "");
        clear_pending_data(&a.id);
        clear_pending_data(&b.id);
        record_pending_data(&a);
        record_pending_data(&a);
        record_pending_data(&b);
        let pending = load_pending_data();
        assert_eq!(pending.iter().filter(|e| e.id == a.id).count(), 1);
        assert_eq!(pending.iter().filter(|e| e.id == b.id).count(), 1);
        clear_pending_data(&a.id);
        assert!(!load_pending_data().iter().any(|e| e.id == a.id));
        clear_pending_data(&b.id);
        assert!(!load_pending_data().iter().any(|e| e.id == b.id));
    }


    #[test]
    fn pending_data_is_kept_only_while_the_data_is_still_wanted() {
        let mut e = crate::app::sort_tests::entry("pd-settle", "vitadb", 0, 100, 0.0, "");
        let pending = || load_pending_data().iter().any(|p| p.id == "pd-settle");
        record_pending_data(&e);
        settle_pending_data(&e, true, false);
        assert!(pending(), "an app-only install didn't bring the data");
        e.data_url = Some("https://x/data.zip".into());
        settle_pending_data(&e, false, false);
        assert!(pending(), "a failed download is offered again");
        settle_pending_data(&e, false, true);
        assert!(!pending(), "cancelled");
        record_pending_data(&e);
        settle_pending_data(&e, true, false);
        assert!(!pending(), "installed");
    }
}
