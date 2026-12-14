//! Loads `vitaforge_bg.suprx` into SceShell on demand, straight from VitaForge's own folder:
//! no `config.txt` line, no reboot, nothing that runs at boot. Older builds listed it under
//! `*main` in `ur0:tai/config.txt`; `ensure_loaded` removes that once on-demand loading works.
use super::{bg_jobs, tai};
use anyhow::{Result, bail};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

/// VitaForge's bundled copy (`app0:plugins/`) by its physical path: SceShell can't see
/// another app's `app0:`.
#[cfg_attr(not(target_os = "vita"), allow(dead_code))]
pub const SHELL_PATH: &str = "ux0:app/VITAFORGE/plugins/vitaforge_bg.suprx";
/// Where builds before on-demand loading installed it (listed in config.txt).
pub const LEGACY_PATH: &str = "ur0:tai/vitaforge_bg.suprx";
/// Loaded by vitaforge_bg itself in older builds: the game's icon on the progress bar.
const ICON_INSTALLED: &str = "ur0:tai/vitaforge_icon.suprx";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PluginStatus {
    /// Loaded in SceShell, proxy + ExportFile hook up, heartbeat fresh.
    Active,
    /// Not running in this boot: `ensure_loaded` starts it, no reboot needed.
    NotInstalled,
}

/// Cached plugin state for the UI. The real check pings the loopback proxy (up to 800 ms),
/// so it runs on a worker thread every 3 s; callers never block.
pub fn status() -> PluginStatus {
    use std::sync::{Mutex, OnceLock};
    use std::time::{Duration, Instant};
    static CACHE: OnceLock<Mutex<(Option<Instant>, PluginStatus, bool)>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| {
        // first guess without I/O; the worker corrects it within a frame or two
        Mutex::new((None, PluginStatus::NotInstalled, false))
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
    if ready() { PluginStatus::Active } else { PluginStatus::NotInstalled }
}

fn ready() -> bool {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    bg_jobs::native_ready(Path::new(bg_jobs::QUEUE_DIR), now)
}

/// Makes sure the plugin runs in SceShell, loading it if needed (blocks up to ~5 s).
/// One load attempt per boot: a claim folder named after SceShell's pid and the boot time
/// marks it, so a load that crashed or hung is never retried in a loop, and two VitaForge
/// threads never inject twice. The plugin itself also refuses to start a second copy.
pub fn ensure_loaded() -> Result<()> {
    if ready() {
        migrate_legacy();
        return Ok(());
    }
    load_into_shell()?;
    for _ in 0..50 {
        std::thread::sleep(std::time::Duration::from_millis(100));
        if ready() {
            invalidate();
            migrate_legacy();
            bg_jobs::kick();
            super::log_file("vitaforge_bg loaded into SceShell on demand");
            return Ok(());
        }
    }
    bail!("the background plugin didn't answer after loading")
}

#[cfg(target_os = "vita")]
fn load_into_shell() -> Result<()> {
    use std::ffi::{CString, c_char, c_void};
    #[repr(C)]
    struct TaiModuleArgs {
        size: usize,
        pid: i32,
        args: usize,
        argp: *mut c_void,
        flags: i32,
    }
    #[link(name = "taihen_stub")]
    unsafe extern "C" {
        fn taiLoadStartModuleForPidForUser(path: *const c_char, args: *mut TaiModuleArgs) -> i32;
    }
    unsafe extern "C" {
        fn sceAppMgrGetIdByName(pid: *mut i32, name: *const c_char) -> i32;
        fn sceKernelGetSystemTimeWide() -> i64;
        fn sceIoSync(device: *const c_char, unk: u32) -> i32;
    }
    if !Path::new(SHELL_PATH).exists() {
        bail!("plugin not found at {SHELL_PATH}");
    }
    let mut shell = 0i32;
    let rc = unsafe { sceAppMgrGetIdByName(&mut shell, c"NPXS19999".as_ptr()) };
    if rc < 0 || shell <= 0 {
        bail!("couldn't find SceShell ({rc:#010x})");
    }
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)?.as_secs();
    let uptime = (unsafe { sceKernelGetSystemTimeWide() }).max(0) as u64 / 1_000_000;
    let boot = now.saturating_sub(uptime);
    let claim = |b: u64| format!("{}/claim-{:08x}-{b}", bg_jobs::QUEUE_DIR, shell as u32);
    // the clock and the uptime are read at slightly different moments: look at neighbours too
    if (boot.saturating_sub(2)..=boot + 2).any(|b| Path::new(&claim(b)).exists()) {
        bail!("already tried to load the plugin this boot; restart the console to try again");
    }
    std::fs::create_dir_all(bg_jobs::QUEUE_DIR)?;
    std::fs::create_dir(claim(boot))?;
    unsafe { sceIoSync(c"ux0:".as_ptr(), 0) }; // the claim must survive the crash it guards against
    let path = CString::new(SHELL_PATH)?;
    let mut args = TaiModuleArgs { size: std::mem::size_of::<TaiModuleArgs>(), pid: shell, args: 0, argp: std::ptr::null_mut(), flags: 0 };
    let rc = unsafe { taiLoadStartModuleForPidForUser(path.as_ptr(), &mut args) };
    if rc < 0 {
        bail!("taiLoadStartModuleForPid failed ({rc:#010x})");
    }
    Ok(())
}

#[cfg(not(target_os = "vita"))]
fn load_into_shell() -> Result<()> {
    bail!("the background plugin only runs on the Vita")
}

/// Drops the boot-time `*main` line and binary of older builds, plus old claim folders.
/// Only called once the plugin answers, so a failed on-demand load never leaves the
/// console without its old working setup.
fn migrate_legacy() {
    if let Ok(rd) = std::fs::read_dir(bg_jobs::QUEUE_DIR) {
        let now = std::time::SystemTime::now();
        for e in rd.flatten() {
            let old = e.metadata().ok().and_then(|m| m.modified().ok()).and_then(|t| now.duration_since(t).ok())
                .is_some_and(|age| age.as_secs() > 7 * 24 * 3600);
            if old && e.file_name().to_string_lossy().starts_with("claim-") {
                let _ = std::fs::remove_dir(e.path());
            }
        }
    }
    if !Path::new(LEGACY_PATH).exists() && !Path::new(ICON_INSTALLED).exists() {
        return;
    }
    let store = tai::store::Store::system();
    let res = store.edit("remove boot-time vitaforge_bg.suprx", |config| {
        let lines: Vec<usize> = config
            .entries()
            .iter()
            .filter(|e| e.path.eq_ignore_ascii_case(LEGACY_PATH))
            .map(|e| e.line)
            .collect();
        for line in lines.into_iter().rev() {
            let _ = config.remove(line);
        }
        Ok(())
    });
    if res.is_ok() {
        let _ = std::fs::remove_file(LEGACY_PATH);
        let _ = std::fs::remove_file(ICON_INSTALLED);
        super::log_file("Migrated vitaforge_bg.suprx off config.txt (now loaded on demand)");
    }
}
