//! One-click install / update / uninstall for `vitaforge_bg.suprx` under `*main`
//! in `ur0:tai/config.txt`, using VitaForge's atomic `tai` store and verifier.
use super::{bg_jobs, tai};
use anyhow::{Context, Result, bail};
use std::path::Path;

pub const BUNDLED_PATH: &str = "app0:plugins/vitaforge_bg.suprx";
pub const INSTALLED_PATH: &str = "ur0:tai/vitaforge_bg.suprx";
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

pub fn status() -> PluginStatus {
    let queue_dir = Path::new(bg_jobs::QUEUE_DIR);
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let installed = Path::new(INSTALLED_PATH).exists();
    if installed && bundled_differs() {
        return PluginStatus::UpdateAvailable;
    }
    if bg_jobs::native_ready(queue_dir, now) {
        return PluginStatus::Active;
    }
    if installed {
        return PluginStatus::NeedsReboot;
    }
    PluginStatus::NotInstalled
}

fn bundled_differs() -> bool {
    let Ok(bundled) = std::fs::read(BUNDLED_PATH) else {
        return false;
    };
    let Ok(installed) = std::fs::read(INSTALLED_PATH) else {
        return true;
    };
    bundled != installed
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
        std::fs::create_dir_all(parent).context("couldn't create ur0:tai")?;
    }
    let swap = tai::verify::install_module(src, dst, None)
        .context("failed to stage vitaforge_bg.suprx")?;

    let store = tai::store::Store::system();
    let res = store.edit("install vitaforge_bg.suprx", |config| {
        let already_listed = config
            .entries()
            .iter()
            .any(|e| e.path.eq_ignore_ascii_case(INSTALLED_PATH));
        if !already_listed {
            config.add(SECTION, INSTALLED_PATH, |_| false);
        }
        Ok(())
    });
    if let Err(err) = res {
        tai::verify::rollback_all(vec![swap]);
        return Err(err).context("couldn't update taiHEN config.txt");
    }
    tai::verify::commit_all(vec![swap]);
    super::log_file("Installed/updated vitaforge_bg.suprx under *main");
    Ok(())
}

/// Removes `vitaforge_bg.suprx` from `config.txt` and deletes the binary.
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
            config.remove(line);
        }
        Ok(())
    });
    let _ = std::fs::remove_file(INSTALLED_PATH);
    super::log_file("Uninstalled vitaforge_bg.suprx");
    Ok(())
}
