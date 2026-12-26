//! One-click install / update / uninstall for `vitaforge_bg.suprx` under `*main`
//! in `ur0:tai/config.txt`, using VitaForge's atomic `tai` store and verifier.
use super::{bg_jobs, tai};
use anyhow::{Context, Result, bail};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

pub const BUNDLED_PATH: &str = "app0:plugins/vitaforge_bg.suprx";
pub const INSTALLED_PATH: &str = "ur0:tai/vitaforge_bg.suprx";
/// Loaded by vitaforge_bg itself (not listed in config.txt): the game's icon on the progress bar.
const ICON_INSTALLED: &str = "ur0:tai/vitaforge_icon.suprx";
const SECTION: &str = "*main";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PluginStatus {
    /// Plugin is installed, loaded in SceShell, and both proxy + ExportFile hook are active.
    Active,
    /// Installed on disk and in `config.txt`, waiting for a console reboot.
    NeedsReboot,
    /// Installed binary differs from the bundled plugin inside VitaForge.
    UpdateAvailable,
    /// Not installed yet.
    NotInstalled,
}

/// Cached plugin state for the UI. The real check reads two ~128 KB files and pings the loopback
/// proxy (up to 800 ms), so it runs on a worker thread every 3 s; callers never block.
pub fn status() -> PluginStatus {
    use std::sync::{Mutex, OnceLock};
    use std::time::{Duration, Instant};
    static CACHE: OnceLock<Mutex<(Option<Instant>, PluginStatus, bool)>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| {
        // first guess without I/O beyond one stat; the worker corrects it within a frame or two
        let guess = if Path::new(INSTALLED_PATH).exists() { PluginStatus::NeedsReboot } else { PluginStatus::NotInstalled };
        Mutex::new((None, guess, false))
    });
    let mut c = cache.lock().unwrap_or_else(|e| e.into_inner());
    let stale = c.0.is_none_or(|t| t.elapsed() >= Duration::from_secs(3)) || INVALIDATED.swap(false, Ordering::Relaxed);
    if stale && !c.2 {
        c.2 = true;
        let refresh = move || {
            let fresh = compute();
            let mut c = cache.lock().unwrap_or_else(|e| e.into_inner());
            *c = (Some(Instant::now()), fresh, false);
        };
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            handle.spawn_blocking(refresh);
        } else {
            std::thread::spawn(refresh);
        }
    }
    c.1
}

static INVALIDATED: AtomicBool = AtomicBool::new(false);

/// Re-check on the next `status()` call (after installing or updating).
pub fn invalidate() {
    INVALIDATED.store(true, Ordering::Relaxed);
}

fn compute() -> PluginStatus {
    let queue_dir = Path::new(bg_jobs::QUEUE_DIR);
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let installed = Path::new(INSTALLED_PATH).exists();
    if installed && (differs(BUNDLED_PATH, INSTALLED_PATH)) {
        return PluginStatus::UpdateAvailable;
    }
    if bg_jobs::native_ready(queue_dir, now) {
        return PluginStatus::Active;
    }
    // Without an active line taiHEN never loads it, however many reboots: offer the install again.
    // An unreadable config.txt proves nothing, so it keeps the old answer.
    if installed && tai::store::Store::system().load().map_or(true, |config| is_enabled(&config)) {
        return PluginStatus::NeedsReboot;
    }
    PluginStatus::NotInstalled
}

/// Whether `config.txt` loads the plugin: a commented-out line or one in another section doesn't.
fn is_enabled(config: &tai::config::TaiConfig) -> bool {
    config
        .entries()
        .iter()
        .any(|e| e.enabled && e.section.as_deref() == Some(SECTION) && e.path.eq_ignore_ascii_case(INSTALLED_PATH))
}

fn differs(bundled: &str, installed: &str) -> bool {
    use std::io::Read;
    let Ok(mut bundled) = std::fs::File::open(bundled) else {
        return false;
    };
    let Ok(mut installed) = std::fs::File::open(installed) else {
        return true;
    };
    if let (Ok(bm), Ok(im)) = (bundled.metadata(), installed.metadata()) {
        if bm.len() != im.len() {
            return true;
        }
    }
    let mut buf_a = [0u8; 4096];
    let mut buf_b = [0u8; 4096];
    loop {
        let Ok(na) = bundled.read(&mut buf_a) else {
            return false;
        };
        let Ok(nb) = installed.read(&mut buf_b) else {
            return true;
        };
        if na != nb || buf_a[..na] != buf_b[..nb] {
            return true;
        }
        if na == 0 {
            return false;
        }
    }
}

/// Copies `app0:assets/plugins/vitaforge_bg.suprx` to `ur0:tai/vitaforge_bg.suprx`
/// and registers it under `*main` in `ur0:tai/config.txt` with automatic backup.
pub fn install_or_update() -> Result<()> {
    let src = Path::new(BUNDLED_PATH);
    if !src.exists() {
        bail!("Bundled background plugin not found at {BUNDLED_PATH}");
    }
    let dst = Path::new(INSTALLED_PATH);
    if let Some(parent) = dst.parent() {
        crate::install::ensure_dir(parent).context("couldn't create ur0:tai")?;
    }
    let swap = tai::verify::install_module(src, dst, None)
        .context("failed to stage vitaforge_bg.suprx")?;

    let store = tai::store::Store::system();
    let res = store.edit("install vitaforge_bg.suprx", |config| {
        if !is_enabled(config) {
            config.add(SECTION, INSTALLED_PATH, |_| false);
        }
        Ok(())
    });
    if let Err(err) = res {
        tai::verify::rollback_all(vec![swap]);
        return Err(err).context("couldn't update taiHEN config.txt");
    }
    tai::verify::commit_all(vec![swap]);
    // vitaforge_icon.suprx (icon swap inside SceShell) crashed the shell (C2-12828-1,
    // 2026-12-07): removed for good, so delete any copy an earlier build left
    let _ = std::fs::remove_file(ICON_INSTALLED);
    super::log_file("Installed/updated vitaforge_bg.suprx under *main");
    Ok(())
}

/// Removes `vitaforge_bg.suprx` from `config.txt` and deletes the binary.
#[allow(dead_code)]
pub fn uninstall() -> Result<()> {
    let store = tai::store::Store::system();
    let _ = store.edit("uninstall vitaforge_bg.suprx", |config| {
        let lines: Vec<usize> = config
            .entries()
            .iter()
            .filter(|e| e.path.eq_ignore_ascii_case(INSTALLED_PATH))
            .map(|e| e.line)
            .collect();
        for line in lines.into_iter().rev() {
            let _ = config.remove(line);
        }
        Ok(())
    });
    let _ = std::fs::remove_file(INSTALLED_PATH);
    let _ = std::fs::remove_file(ICON_INSTALLED);
    super::log_file("Uninstalled vitaforge_bg.suprx");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_an_active_line_under_main_counts_as_enabled() {
        let enabled = |text: &str| is_enabled(&tai::config::TaiConfig::parse(text));
        assert!(enabled("*main\nur0:tai/vitaforge_bg.suprx\n"));
        assert!(!enabled("*main\nur0:tai/henkaku.suprx\n"));
        assert!(!enabled("*ALL\nur0:tai/vitaforge_bg.suprx\n"));
        let mut config = tai::config::TaiConfig::parse("*main\n# ur0:tai/vitaforge_bg.suprx\n");
        assert!(!is_enabled(&config), "a commented-out line is never loaded");
        config.add(SECTION, INSTALLED_PATH, |_| false);
        assert_eq!(config.render(), "*main\nur0:tai/vitaforge_bg.suprx\n");
    }
}
