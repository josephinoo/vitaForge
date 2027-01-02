mod bgdl;
pub mod bg_jobs;
pub mod bg_plugin;
pub mod download;
pub mod github;
mod head;
pub mod installed;
pub mod lifecycle;
mod licensing;
pub mod notify;
mod pbp;
mod pkg2zip;
mod promoter;
pub mod requirements;
mod sfo;
pub mod tai;
pub mod theme;
mod theme_db;
use crate::data::AppEntry;
use anyhow::{Context, Result, bail};
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use tokio::sync::{oneshot, watch};
const WORK_DIR: &str = "ux0:data/vitaforge";
const TEMP_VPK: &str = "ux0:data/vitaforge/tmp.vpk";
/// As shallow as ux0:app/<id>, where the promoter moves it: see [`too_deep`].
const EXTRACT_DIR: &str = "ux0:data/vitaforge_vpk";
/// Where 0.1.22 and older unpacked a VPK.
const LEGACY_EXTRACT_DIR: &str = "ux0:data/vitaforge/vpk_install";
/// Pre-per-game single slot; removed on sight so it can't eat 3 GB forever.
const LEGACY_TEMP_DATA: &str = "ux0:data/vitaforge/tmp_data.zip";
/// Each game's data download lives in its own folder, so starting another
/// game never throws away a half-finished one.
const TEMP_DATA_DIR: &str = "ux0:data/vitaforge/tmp_data";
fn temp_data_path(entry: &AppEntry) -> PathBuf {
    let key: String = entry.id.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_').collect();
    Path::new(TEMP_DATA_DIR).join(if key.is_empty() { "unknown".to_owned() } else { key }).join("data.zip")
}
const TEMP_PKG: &str = "ux0:data/vitaforge/tmp.pkg";
const DATA_STAGE_DIR: &str = "ux0:data/vitaforge/data_stage";
const TRASH_DIR: &str = "ux0:data/vitaforge/trash";
const DATA_ROOT: &str = "ux0:data";
const PSP_GAME_DIR: &str = "ux0:pspemu/PSP/GAME";
const PLUGIN_DIR: &str = "ux0:data/vitaforge/plugins";
#[derive(Clone, Debug, PartialEq)]
pub enum Progress {
    Resolving,
    /// Wi-Fi dropped mid-transfer; resumes by itself.
    WaitingForNetwork,
    DownloadingData {
        received: u64,
        total: Option<u64>,
        elapsed_secs: u32,
    },
    Downloading {
        received: u64,
        total: Option<u64>,
        elapsed_secs: u32,
    },
    /// Post-download work on the finished file (joining parts, md5).
    Finishing {
        step: &'static str,
        percent: u32,
    },

    VerificationComplete,
    Decrypting,
    Extracting {
        done: u32,
        total: u32,
        file: u32,
        files: u32,
    },
    Installing {
        elapsed_secs: u32,
    },

    Queued,
    DataQueued,
    Done,
    RebootRequired,
    Restarting,
    /// Shown by the UI between the confirmed cancel and the worker's end; never sent by it.
    Cancelling,
    Failed(String),
}
pub const CANCELLED_MESSAGE: &str = "cancelled";
pub const PLUGIN_PENDING_MESSAGE: &str = "plugin pending validation";
fn format_clock(secs: u64) -> String {
    if secs >= 3600 {
        format!("{}h{:02}m", secs / 3600, (secs % 3600) / 60)
    } else {
        format!("{}:{:02}", secs / 60, secs % 60)
    }
}
fn transfer_detail(received: u64, total: Option<u64>, elapsed_secs: u32) -> String {
    const MIB: f64 = 1024.0 * 1024.0;
    let mut detail = match total.filter(|total| *total > 0) {
        Some(total) => format!("{}% · {:.1}/{:.1} MiB", (received as f64 / total as f64 * 100.0).min(100.0) as u32, received as f64 / MIB, total as f64 / MIB),
        None => format!("{:.1} MiB", received as f64 / MIB),
    };
    if elapsed_secs >= 2 && received > 0 {
        detail.push_str(&format!(" · {:.2} MiB/s", received as f64 / MIB / elapsed_secs as f64));
        if let Some(total) = total.filter(|total| *total > received) {
            let remaining = (total - received) as f64 * elapsed_secs as f64 / received as f64;
            detail.push_str(&format!(" · ~{} left", format_clock(remaining as u64)));
        }
    }
    detail
}
/// The message id for a failure the user can fix on the console, from the full error chain.
fn fixable_cause(err: &str) -> Option<&'static str> {
    if err.contains("certificate not valid yet") || err.contains("certificate expired") {
        Some("failed-clock")
    } else if err.contains("(os error 28)") {
        Some("failed-card-full")
    } else if err.contains("0x804101e6") {
        // SCE_NET_ERROR_RESOLVER_ENOHOST: the DNS server says the site does not exist
        Some("failed-dns")
    } else {
        None
    }
}
/// What to tell the user about a failure: how to fix it when they can, else the error itself.
pub fn failure_reason(lang: crate::app::i18n::Language, err: &str) -> String {
    fixable_cause(err).map_or_else(|| err.to_owned(), |id| lang.tr(id))
}
impl Progress {
    pub fn label_for(&self, lang: crate::app::i18n::Language) -> String {
        let text = |id: &str| lang.tr(id);
        match self {
            Self::Resolving => text("progress-resolving"),
            Self::WaitingForNetwork => text("progress-waiting-network"),
            Self::Downloading { received, total, elapsed_secs }
            | Self::DownloadingData { received, total, elapsed_secs } => {
                let phase = if matches!(self, Self::DownloadingData { .. }) {
                    text("progress-downloading-data")
                } else {
                    text("progress-downloading-app")
                };
                let detail = transfer_detail(*received, *total, *elapsed_secs);
                format!("{phase} · {}", detail.replace(" left", &format!(" {}", text("progress-left"))))
            }
            Self::Finishing { step, percent } => {
                let phase = match *step {
                    "Joining parts" => text("progress-joining"),
                    "Verifying" => text("progress-verifying"),
                    other => other.to_owned(),
                };
                format!("{phase} · {}%", (*percent).min(100))
            }
            Self::VerificationComplete => text("progress-verified"),
            Self::Decrypting => text("progress-decrypting"),
            Self::Extracting { done, total, file, files: 0 } if *total > 0 => format!(
                "{} · {}% · {done}/{total} MiB · {file} {}",
                text("progress-extracting"),
                (*done as u64 * 100 / *total as u64).min(100),
                text("progress-files"),
            ),
            Self::Extracting { done, total, file, files } if *total > 0 => format!(
                "{} · {}% · {done}/{total} MiB · {} {file}/{files}",
                text("progress-extracting"),
                (*done as u64 * 100 / *total as u64).min(100),
                text("progress-files"),
            ),
            Self::Extracting { .. } => text("progress-preparing-extract"),
            Self::Installing { elapsed_secs } => format!("{} · {} {}", text("progress-installing"), format_clock(*elapsed_secs as u64), text("progress-elapsed")),
            Self::Queued => text("progress-queued"),
            Self::DataQueued => text("progress-data-queued"),
            Self::Done => text("progress-done"),
            Self::RebootRequired => text("progress-reboot"),
            Self::Restarting => text("progress-restarting"),
            Self::Cancelling => text("progress-cancelling"),
            Self::Failed(err) if err == CANCELLED_MESSAGE => text("progress-cancelled"),
            Self::Failed(err) if err == PLUGIN_PENDING_MESSAGE => lang.plugin_pending().to_owned(),
            Self::Failed(err) => format!("{}: {}", text("progress-failed"), failure_reason(lang, err)),
        }
    }
    pub fn fraction(&self) -> Option<f32> {
        match self {
            Progress::Downloading { received, total, .. }
            | Progress::DownloadingData { received, total, .. } => match total {
                Some(total) if *total > 0 => Some((*received as f32 / *total as f32).clamp(0.0, 1.0)),
                _ => None,
            },
            Progress::Finishing { percent, .. } => Some((*percent as f32 / 100.0).clamp(0.0, 1.0)),
            Progress::Extracting { done, total, .. } if *total > 0 => {
                Some((*done as f32 / *total as f32).clamp(0.0, 1.0))
            }
            Progress::Queued | Progress::DataQueued | Progress::Done | Progress::RebootRequired | Progress::Restarting => {
                Some(1.0)
            }
            _ => None,
        }
    }
    pub fn is_finished(&self) -> bool {
        matches!(
            self,
            Progress::Queued
                | Progress::DataQueued
                | Progress::Done
                | Progress::RebootRequired
                | Progress::Restarting
                | Progress::Failed(_)
        )
    }
    pub fn is_cancellable(&self) -> bool {
        !self.is_finished() && !matches!(self, Progress::Installing { .. } | Progress::Cancelling)
    }
}

struct PendingBgdl {
    title: String,
    url: String,
    rif: Option<Vec<u8>>,
    bgdl_type: u32,
    done: oneshot::Sender<Result<()>>,
}
static PENDING_BGDL: Mutex<VecDeque<PendingBgdl>> = Mutex::new(VecDeque::new());
static PENDING_BGDL_DELAY: Mutex<u32> = Mutex::new(0);
async fn queue_livearea_install(
    title: &str,
    url: &str,
    rif: Option<Vec<u8>>,
    bgdl_type: u32,
) -> Result<()> {
    let (done, wait) = oneshot::channel();
    {
        let mut queue = PENDING_BGDL.lock().unwrap_or_else(|e| e.into_inner());
        queue.push_back(PendingBgdl {
            title: title.to_owned(),
            url: url.to_owned(),
            rif,
            bgdl_type,
            done,
        });
        let mut delay = PENDING_BGDL_DELAY.lock().unwrap_or_else(|e| e.into_inner());
        if *delay < 2 {
            *delay = 2;
        }
    }
    wait.await
        .unwrap_or_else(|_| bail!("the BGDL queue was dropped before it ran"))
}
pub fn process_pending_bgdl() {
    #[cfg(target_os = "vita")]
    {
        static PROBE: std::sync::Once = std::sync::Once::new();
        PROBE.call_once(|| {
            bgdl::run_photo_probe();
            bgdl::run_zip_trigger();
        });
    }
    {
        let mut delay = PENDING_BGDL_DELAY.lock().unwrap_or_else(|e| e.into_inner());
        if *delay > 0 {
            *delay -= 1;
            return;
        }
    }
    loop {
        let Some(pending) = PENDING_BGDL.lock().unwrap_or_else(|e| e.into_inner()).pop_front() else {
            return;
        };
        // The waiter was cancelled: don't queue what the user backed out of.
        if pending.done.is_closed() {
            continue;
        }
        #[cfg(target_os = "vita")]
        let result = bgdl::start_bgdl(
            &pending.title,
            &pending.url,
            pending.rif.as_deref(),
            pending.bgdl_type,
        );
        #[cfg(not(target_os = "vita"))]
        let result: Result<()> = Err(anyhow::anyhow!("BGDL is only available on PS Vita"));
        let _ = pending.done.send(result);
    }
}
/// "boot: +1234 ms …": how long after launch each step of the start was reached.
pub fn log_boot(msg: &str) {
    static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    let start = START.get_or_init(std::time::Instant::now);
    log_file(&format!("boot: +{} ms {msg}", start.elapsed().as_millis()));
}
/// [`log_file`], then onto the card: a console that hangs loses the lines still in the open handle.
fn log_file_synced(msg: &str) {
    log_file(msg);
    if let Some(f) = LOG.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
        let _ = f.sync_all();
    }
}
static LOG: std::sync::Mutex<Option<std::fs::File>> = std::sync::Mutex::new(None);
pub fn log_file(msg: &str) {
    // One handle for the app's life: it is called from the UI thread, and mkdir+open per line costs ms on ux0.
    let mut log = LOG.lock().unwrap_or_else(|e| e.into_inner());
    if log.is_none() {
        let _ = std::fs::create_dir_all("ux0:data/vitaforge");
        // The log only ever grew. Past 2 MB it becomes vitaforge.log.old (one kept) and a new one starts.
        const LOG_PATH: &str = "ux0:data/vitaforge/vitaforge.log";
        if std::fs::metadata(LOG_PATH).is_ok_and(|m| m.len() > 2 * 1024 * 1024) {
            let old = format!("{LOG_PATH}.old");
            let _ = std::fs::remove_file(&old);
            let _ = std::fs::rename(LOG_PATH, &old);
        }
        *log = std::fs::OpenOptions::new().create(true).append(true).open(LOG_PATH).ok();
    }
    if let Some(f) = log.as_mut() {
        use std::io::Write;
        // one write: writeln! on an unbuffered File is a sceIoWrite per piece (4 per line)
        let line = format!("{} [LOG] {msg}\n", crate::app::sysinfo::log_stamp());
        if f.write_all(line.as_bytes()).is_err() {
            *log = None; // reopen next time (card removed, file deleted over FTP)
        }
    }
}
/// `create_dir_all` that accepts a folder that is already there whatever mkdir answers: the Vita can
/// refuse an existing one (even `ux0:data/`) with EACCES, and std only forgives EEXIST.
pub(crate) fn ensure_dir(path: impl AsRef<Path>) -> std::io::Result<()> {
    let path = path.as_ref();
    accept_existing(path, std::fs::create_dir_all(path))
}
/// The Vita refuses (EINVAL) any file under 10 or more folders, and no game could open it there
/// either. Data zips carry a few such leftovers (Mono's Compat.browser), and one used to fail the
/// whole install (report 363). ENOENT: its folder was refused first.
fn too_deep(path: &Path, err: &std::io::Error) -> bool {
    const EINVAL: i32 = 22;
    path.components().count() > 10
        && (err.raw_os_error() == Some(EINVAL) || err.kind() == std::io::ErrorKind::NotFound)
}
/// [`ensure_dir`] for a zip's folders: one the Vita can't hold is left out.
fn ensure_zip_dir(path: &Path) -> std::io::Result<()> {
    ensure_dir(path).or_else(|err| if too_deep(path, &err) { Ok(()) } else { Err(err) })
}
/// Creates a zip's file, or None when it sits too deep for the Vita.
fn create_zip_file(path: &Path) -> Result<Option<std::fs::File>> {
    match std::fs::File::create(path) {
        Ok(file) => Ok(Some(file)),
        Err(err) if too_deep(path, &err) => {
            log_file(&format!("skipped {}: too many folders deep for the Vita", path.display()));
            Ok(None)
        }
        Err(err) => Err(err).with_context(|| format!("couldn't write {}", path.display())),
    }
}
fn accept_existing(path: &Path, made: std::io::Result<()>) -> std::io::Result<()> {
    made.or_else(|err| {
        let there = path.is_dir() || installed::vita_fs::list_dir(&path.to_string_lossy()).is_ok();
        if there { Ok(()) } else { Err(err) }
    })
}
fn check_cancelled(cancel: &AtomicBool) -> Result<()> {
    if cancel.load(Ordering::Relaxed) {
        bail!(CANCELLED_MESSAGE);
    }
    Ok(())
}
/// Game data is a zip that sits on the card next to its extracted files, hence 2.25x plus slack.
fn required_bytes(size_bytes: u64, data_size_bytes: u64) -> u64 {
    let data = match data_size_bytes {
        0 => 0,
        n => n.saturating_mul(2).saturating_add(n / 4).saturating_add(64 * 1024 * 1024),
    };
    size_bytes.saturating_mul(2).saturating_add(data)
}
fn shortfall(size_bytes: u64, data_size_bytes: u64, storage: Option<(u64, u64)>) -> Option<(u64, u64)> {
    let required = required_bytes(size_bytes, data_size_bytes);
    if required == 0 {
        return None;
    }
    let (used, total) = storage?;
    let available = total.saturating_sub(used);
    (available < required).then_some((required, available))
}
/// `(needed, available)` when the memory card cannot hold this install, so the
/// page can say so before the download starts.
/// Reads the live free space: for the checks right before an install.
pub fn space_shortfall(entry: &AppEntry) -> Option<(u64, u64)> {
    space_shortfall_with(entry, crate::app::sysinfo::storage_fresh)
}

/// Same, from the cached free space: for the UI, which asks every frame. `storage_fresh` there
/// was an uncached `sceAppMgrGetDevInfo` per frame on the detail page.
pub fn space_shortfall_cached(entry: &AppEntry) -> Option<(u64, u64)> {
    space_shortfall_with(entry, crate::app::sysinfo::storage)
}

fn space_shortfall_with(entry: &AppEntry, storage: fn(&str) -> Option<(u64, u64)>) -> Option<(u64, u64)> {
    if entry.platform != crate::data::Platform::Vita {
        return None;
    }
    shortfall(entry.size_bytes, entry.data_size_bytes, storage("ux0:"))
}
fn check_free_space(
    size_bytes: u64,
    data_size_bytes: u64,
    storage: Option<(u64, u64)>,
) -> Result<()> {
    // A failed card query must not start an install that may run out halfway.
    if storage.is_none() && cfg!(target_os = "vita") {
        bail!("couldn't check the free space on the memory card, please try again");
    }
    if let Some((required, available)) = shortfall(size_bytes, data_size_bytes, storage) {
        bail!(
            "not enough free space: {} required, {} available",
            crate::data::cache_manager::format_bytes(required),
            crate::data::cache_manager::format_bytes(available)
        );
    }
    Ok(())
}
/// `(needed, free)` when the files of a zip don't fit. Files they replace give their space back;
/// those are only looked up when it matters, a stat per file is slow on the card.
fn extract_shortfall(files: &[(PathBuf, u64)], free: u64) -> Option<(u64, u64)> {
    let total = files.iter().fold(0u64, |sum, (_, size)| sum.saturating_add(*size));
    if total <= free {
        return None;
    }
    let replaced: u64 = files.iter().filter_map(|(path, _)| std::fs::metadata(path).ok()).map(|m| m.len()).sum();
    let needed = total.saturating_sub(replaced);
    (needed > free).then_some((needed, free))
}
/// Fails when a zip's files don't fit on ux0. Call it before writing any of them.
pub(crate) fn check_extract_space(outputs: &[(PathBuf, u64)]) -> Result<()> {
    if let Some((used, size)) = crate::app::sysinfo::storage_fresh("ux0:")
        && let Some((needed, free)) = extract_shortfall(outputs, size.saturating_sub(used))
    {
        let format = crate::data::cache_manager::format_bytes;
        // The os error is what `fixable_cause` turns into the "card is full" message.
        bail!("not enough free space to extract: {} required, {} available (os error 28)", format(needed), format(free));
    }
    Ok(())
}
fn sanitize_data_dest(path: &str) -> Result<PathBuf> {
    let allowed = ["ux0:", "ur0:", "uma0:"];
    if !allowed.iter().any(|root| path.starts_with(root)) {
        bail!("game data extract path '{path}' must start with ux0:, ur0: or uma0:");
    }
    if path.split(['/', '\\']).any(|part| part == "..") {
        bail!("game data extract path '{path}' must not contain '..'");
    }
    Ok(PathBuf::from(path))
}
mod keep_awake {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;

    /// Keeps the Vita awake and the PS button locked while an install runs;
    /// suspend mid-transfer corrupts the download. Released on drop.
    pub struct Guard {
        alive: Arc<AtomicBool>,
    }

    impl Guard {
        pub fn new() -> Self {
            let alive = Arc::new(AtomicBool::new(true));
            #[cfg(target_os = "vita")]
            {
                lock_shell(true);
                let flag = alive.clone();
                tokio::spawn(async move {
                    while flag.load(Ordering::Relaxed) {
                        tick();
                        tokio::time::sleep(std::time::Duration::from_secs(5)).await;
                    }
                });
                tick();
            }
            Self { alive }
        }
    }

    impl Drop for Guard {
        fn drop(&mut self) {
            self.alive.store(false, Ordering::Relaxed);
            #[cfg(target_os = "vita")]
            lock_shell(false);
        }
    }

    #[cfg(target_os = "vita")]
    pub fn tick() {
        use vitasdk_sys::*;
        // SAFETY: plain system call, takes no pointers.
        unsafe {
            sceKernelPowerTick(SCE_KERNEL_POWER_TICK_DISABLE_AUTO_SUSPEND);
            sceKernelPowerTick(SCE_KERNEL_POWER_TICK_DISABLE_OLED_OFF);
            sceKernelPowerTick(SCE_KERNEL_POWER_TICK_DISABLE_OLED_DIMMING);
        }
    }

    #[cfg(target_os = "vita")]
    fn lock_shell(lock: bool) {
        use std::sync::Once;
        use vitasdk_sys::*;
        static INIT: Once = Once::new();
        // SAFETY: plain system call, takes no pointers.
        INIT.call_once(|| unsafe {
            sceShellUtilInitEvents(0);
        });
        let types = [
            SCE_SHELL_UTIL_LOCK_TYPE_PS_BTN,
            SCE_SHELL_UTIL_LOCK_TYPE_POWEROFF_MENU,
        ];
        for ty in types {
            // SAFETY: plain system call, takes no pointers.
            unsafe {
                if lock {
                    sceShellUtilLock(ty);
                } else {
                    sceShellUtilUnlock(ty);
                }
            }
        }
    }
}
const MANUAL_DIR: &str = "ux0:data/vitaforge/manual";
const DOWNLOADS: [&str; 3] = [TEMP_VPK, LEGACY_TEMP_DATA, TEMP_PKG];
fn sidecar(path: &str) -> String {
    format!("{path}.url")
}
fn discard_downloads() {
    for path in DOWNLOADS {
        let _ = std::fs::remove_file(path);
        let _ = std::fs::remove_file(sidecar(path));
        download::remove_parts(Path::new(path));
    }
}
/// A partial file is only resumed when it was started for this exact url;
/// anything else is another download's leftovers.
fn claim_partial(dest: &Path, url: &str) {
    let note = sidecar(&dest.to_string_lossy());
    if std::fs::read_to_string(&note).is_ok_and(|saved| saved == url) {
        return;
    }
    let _ = std::fs::remove_file(dest);
    download::remove_parts(dest);
    let _ = std::fs::write(&note, url);
}
/// A download that arrived whole but would not unpack is moved somewhere safe
/// instead of being thrown away, so it can be unpacked by hand.
fn preserve_for_manual(entry: &AppEntry) -> Option<String> {
    let label = if entry.titleid.trim().is_empty() {
        entry.id.trim()
    } else {
        entry.titleid.trim()
    };
    let dir = format!("{MANUAL_DIR}/{label}");
    let mut moved = false;
    for path in DOWNLOADS {
        if !Path::new(path).exists() {
            continue;
        }
        let _ = std::fs::remove_file(sidecar(path));
        if crate::install::ensure_dir(&dir).is_err() {
            break;
        }
        let name = Path::new(path).file_name()?.to_string_lossy().into_owned();
        let target = format!("{dir}/{name}");
        let _ = std::fs::remove_file(&target);
        if std::fs::rename(path, &target).is_ok() {
            moved = true;
        }
    }
    moved.then_some(dir)
}
/// vitaforge.log, panic.log and the plugin's worker.log (where background download and extract
/// failures are told), gzipped, for Settings → Send logs and Report problem. The server takes
/// 2 MB compressed; logs gzip 8-15x, so 10 MB of logs always fits (a 5 MB one is ~360 KB).
pub fn logs_for_upload() -> Vec<u8> {
    let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    write_logs(
        &mut gz,
        Path::new("ux0:data/vitaforge/vitaforge.log"),
        &[("panic.log", Path::new("ux0:data/vitaforge/panic.log")), ("worker.log", Path::new("ux0:data/vitaforge/bg/worker.log"))],
    );
    gz.finish().unwrap_or_default()
}

/// Streamed from the card into `out`: a whole log never sits in memory (a 12 MB one took ~50 MB
/// of copies, and a failed allocation aborts the app). `extra` logs are added when present.
fn write_logs(out: &mut impl std::io::Write, log: &Path, extra: &[(&str, &Path)]) {
    let _ = out.write_all(b"== vitaforge.log ==\n");
    if copy_tail(log, 8 * 1024 * 1024, out).is_err() {
        let _ = out.write_all(b"(missing)\n");
    }
    for (name, path) in extra.iter().filter(|(_, path)| path.exists()) {
        let _ = write!(out, "\n== {name} ==\n");
        let _ = copy_tail(path, 1024 * 1024, out);
    }
}

/// The last `max` bytes of a file into `out`, starting at a whole line.
fn copy_tail(path: &Path, max: u64, out: &mut impl std::io::Write) -> std::io::Result<()> {
    use std::io::{BufRead, Seek, SeekFrom};
    let mut file = std::fs::File::open(path)?;
    let start = file.metadata()?.len().saturating_sub(max);
    file.seek(SeekFrom::Start(start))?;
    let mut reader = std::io::BufReader::with_capacity(64 * 1024, file);
    if start > 0 {
        reader.skip_until(b'\n')?;
    }
    std::io::copy(&mut reader, out)?;
    Ok(())
}

/// A plain-text report of a failed install, saved where it can be sent along.
pub fn write_report(entry: &AppEntry, reason: &str) -> Result<String> {
    let label = if entry.titleid.trim().is_empty() {
        entry.id.trim()
    } else {
        entry.titleid.trim()
    };
    let dir = "ux0:data/vitaforge/reports";
    crate::install::ensure_dir(dir).context("couldn't create the reports folder")?;
    let path = format!("{dir}/{label}.txt");
    let free = crate::app::sysinfo::storage_fresh("ux0:")
        .map(|(used, total)| crate::data::cache_manager::format_bytes(total.saturating_sub(used)))
        .unwrap_or_else(|| "unknown".to_owned());
    let body = format!(
        "VitaForge {} install report\napp: {} ({})\ntitle id: {}\nversion: {}\nplatform: {:?}\nsource: {}\nurl: {}\nfree space on ux0: {}\nerror: {}\n\nlog: ux0:data/vitaforge/vitaforge.log\n",
        env!("CARGO_PKG_VERSION"),
        entry.name,
        entry.id,
        entry.titleid,
        entry.version,
        entry.platform,
        entry.source_catalog,
        entry.download_url,
        free,
        reason,
    );
    std::fs::write(&path, body).context("couldn't write the report")?;
    log_file(&format!("Report written to {path} for '{}'", entry.name));
    Ok(path)
}
/// Moves a leftover folder aside at once and deletes it on its own thread: deleting a
/// killed 1.4 GB data extract in place held installs at "Resolving" for up to 30 min.
pub(crate) fn discard_dir(path: &str) {
    discard_dir_into(Path::new(path), Path::new(TRASH_DIR));
}

fn discard_dir_into(path: &Path, trash: &Path) -> Option<std::thread::JoinHandle<()>> {
    if !path.exists() {
        return None;
    }
    let name = path.file_name().map_or_else(|| "dir".into(), |n| n.to_string_lossy().into_owned());
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let moved = crate::install::ensure_dir(trash).is_ok()
        && std::fs::rename(path, trash.join(format!("{name}-{nanos}"))).is_ok();
    if !moved {
        let _ = std::fs::remove_dir_all(path);
        return None;
    }
    empty_trash(trash)
}

fn empty_trash(trash: &Path) -> Option<std::thread::JoinHandle<()>> {
    static TRASH_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let trash = trash.to_path_buf();
    std::thread::Builder::new()
        .name("trash".into())
        .spawn(move || {
            let _guard = TRASH_LOCK.lock().unwrap_or_else(|e| e.into_inner());
            let started = std::time::Instant::now();
            let _ = std::fs::remove_dir_all(&trash);
            #[cfg(not(test))]
            log_file(&format!("cleared leftovers in {:.1}s", started.elapsed().as_secs_f32()));
            #[cfg(test)]
            let _ = started;
        })
        .ok()
}

/// Boot: finishes a cleanup a kill interrupted, and drops the folders older versions unpacked into.
pub fn purge_leftovers() {
    discard_dir(LEGACY_EXTRACT_DIR);
    if discard_dir_into(Path::new(DATA_STAGE_DIR), Path::new(TRASH_DIR)).is_none() && Path::new(TRASH_DIR).exists() {
        empty_trash(Path::new(TRASH_DIR));
    }
}

pub fn start(entry: AppEntry) -> (watch::Receiver<Progress>, Arc<AtomicBool>) {
    log_file(&format!(
        "Install requested for '{}' (platform: {:?}, url: '{}')",
        entry.name, entry.platform, entry.download_url
    ));
    let (tx, rx) = watch::channel(Progress::Resolving);
    let tx_failure = tx.clone();
    let tx_spawn = tx.clone();
    let cancel = Arc::new(AtomicBool::new(false));
    let cancel_worker = cancel.clone();
    let dedup_key = format!("install:{}", entry.id);
    // Own thread at default (UI-level) priority like VitaDB-Downloader: on the
    // below-UI tokio workers the TLS decrypt starved behind the 60Hz repaint.
    let install = async move {
        let _awake = keep_awake::Guard::new();
        let result = run(&entry, &tx, &cancel_worker).await;
        let final_state = match result {
            Ok(state) => {
                log_file(&format!(
                    "Install completed successfully for '{}': {:?}",
                    entry.name, state
                ));
                crate::app::install_queue::settle_pending_data(&entry, true, false);
                state
            }
            Err(err) => {
                log_file(&format!("Install FAILED for '{}': {err:#}", entry.name));
                eprintln!("install failed: {err:#}");
                // The flag too: wrapped errors ("couldn't download the required game data") hide the message.
                let cancelled = cancel_worker.load(Ordering::Relaxed) || err.to_string() == CANCELLED_MESSAGE;
                crate::app::install_queue::settle_pending_data(&entry, false, cancelled);
                let last = tx.borrow().clone();
                let mid_download = matches!(
                    last,
                    Progress::Resolving
                        | Progress::WaitingForNetwork
                        | Progress::Downloading { .. }
                        | Progress::DownloadingData { .. }
                );
                let chain = format!("{err:#}");
                let mut message = if cancelled {
                    CANCELLED_MESSAGE.to_owned()
                } else if fixable_cause(&chain).is_some() {
                    chain
                } else {
                    err.to_string()
                };
                discard_dir(EXTRACT_DIR);
                discard_dir(DATA_STAGE_DIR);
                if mid_download && !cancelled {
                    // Keep the partial file: the next try resumes where this one stopped.
                } else if matches!(last, Progress::Extracting { .. }) && !cancelled {
                    if let Some(dir) = preserve_for_manual(&entry) {
                        message.push_str(&format!(" - file kept in {dir}"));
                    }
                } else {
                    discard_downloads();
                }
                if cancelled {
                    discard_data_download(&temp_data_path(&entry));
                }
                installed::clear_pending_install(&installed::index_key(&entry));
                Progress::Failed(message)
            }
        };
        // Release before the UI can start a retry, or this unlock undoes the new install's lock.
        drop(_awake);
        let _ = tx.send(final_state);
    };
    let cancel_token = crate::bg_engine::CancelToken::from_flag(cancel.clone());
    let submitted = crate::bg_engine::global().submit(
        crate::bg_engine::JobKind::Install,
        crate::bg_engine::JobPriority::High,
        Some(dedup_key),
        cancel_token,
        move |rt, _token| {
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                rt.block_on(install)
            }));
            if result.is_err() && !tx_failure.borrow().is_finished() {
                log_file("Install thread panicked; see ux0:data/vitaforge/panic.log");
                let _ = tx_failure.send(Progress::Failed(
                    "installer stopped unexpectedly; see ux0:data/vitaforge/panic.log".to_owned(),
                ));
                return Err("install panicked".to_owned());
            }
            Ok(())
        },
    );
    if let Err(err) = submitted {
        log_file(&format!("install submit failed: {err}"));
        let _ = tx_spawn.send(Progress::Failed(format!("couldn't start the installer: {err}")));
    }
    (rx, cancel)
}
async fn run(
    entry: &AppEntry,
    tx: &watch::Sender<Progress>,
    cancel: &Arc<AtomicBool>,
) -> Result<Progress> {
    match entry.platform {
        crate::data::Platform::Vita if is_self(entry) => run_self_update(entry, tx, cancel).await,
        crate::data::Platform::Vita => run_vita(entry, tx, cancel).await,
        crate::data::Platform::Psp
        | crate::data::Platform::NpsPsp
        | crate::data::Platform::NpsPsx => run_psp(entry, tx, cancel).await,
        crate::data::Platform::Plugin => run_plugin(entry, tx, cancel).await,
        crate::data::Platform::Theme => theme::run(entry, tx, cancel).await,
        // SceDownload only takes PSN PKGs: a catalog game shipped as a .vpk goes the VPK way
        crate::data::Platform::NpsVita if is_vpk_url(&entry.download_url) => run_vita(entry, tx, cancel).await,
        crate::data::Platform::NpsVita => download::or_cancelled(cancel, run_nps_vita(entry, tx)).await,
    }
}
async fn run_nps_vita(entry: &AppEntry, tx: &watch::Sender<Progress>) -> Result<Progress> {
    let _ = tx.send(Progress::Resolving);
    if entry.download_url.is_empty() {
        bail!("no download link for this NPS game");
    }
    queue_bgdl_vita(entry, tx).await
}
async fn install_pbp_pkg(
    entry: &AppEntry,
    tx: &watch::Sender<Progress>,
    cancel: &Arc<AtomicBool>,
    pkg_path: &Path,
    storage: crate::data::settings::PspStorage,
) -> Result<Progress> {
    let mount = storage.mount();
    let psp_license_dir = format!("{mount}pspemu/PSP/LICENSE");
    let _ = tx.send(Progress::Decrypting);
    // Staged on the destination partition so the final moves are renames.
    let stage = format!("{mount}data/vitaforge/psp_stage/");
    let _ = std::fs::remove_dir_all(&stage);
    // On this thread, not a blocking worker: pkg2zip needs the install thread's 1 MB stack.
    // That blocks this runtime for minutes, `keep_awake`'s own timer included, so tick from here.
    #[cfg(target_os = "vita")]
    let mut last_tick = std::time::Instant::now();
    let unpacked = pkg2zip::unpack(&pkg_path.to_string_lossy(), &stage, &mut |done, total| {
        #[cfg(target_os = "vita")]
        {
            if last_tick.elapsed() >= std::time::Duration::from_secs(5) {
                last_tick = std::time::Instant::now();
                keep_awake::tick();
            }
        }
        let _ = tx.send(Progress::Extracting { done: (done / 1024) as u32, total: (total / 1024) as u32, file: 0, files: 0 });
        cancel.load(Ordering::Relaxed)
    })
    .and_then(|()| move_into_pspemu(&Path::new(&stage).join("pspemu"), &PathBuf::from(format!("{mount}pspemu")), entry));
    let _ = std::fs::remove_dir_all(&stage);
    check_cancelled(cancel)?;
    unpacked?;
    let _ = std::fs::remove_file(pkg_path);

    if licensing::is_module_present("NoPspEmuDrm_kern") {
        let content_id = licensing::resolve_content_id(entry)?;
        let psp_license = licensing::create_fake_license(&content_id);
        crate::install::ensure_dir(&psp_license_dir)
            .context("couldn't create the PSP license folder")?;
        std::fs::write(
            format!("{psp_license_dir}/{content_id}.rif"),
            &psp_license,
        )
        .context("couldn't write the PSP license file")?;
    }
    installed::stamp_pending_install(
        &installed::index_key(entry),
        &entry.hash,
        &entry.hash2,
        &entry.version,
        None,
    );
    Ok(Progress::Done)
}
async fn queue_bgdl_psp(entry: &AppEntry, _tx: &watch::Sender<Progress>) -> Result<Progress> {
    if !Path::new("vs0:sys/external/libshellsvc.suprx").exists()
        || !Path::new("ur0:shell/db/app.db").exists()
    {
        bail!("LiveArea BGDL unavailable in this environment");
    }
    if !licensing::is_module_present("NoPspEmuDrm_kern") {
        bail!("NoPspEmuDrm is required for PSP/PS1 LiveArea installs (or switch target to Adrenaline in Settings)");
    }
    let content_id = licensing::resolve_content_id(entry)?;
    let license = Some(licensing::create_fake_license(&content_id));
    stage_bgdl_icon(entry).await;
    log_file(&format!(
        "Queueing PSP/PS1 BGDL for '{}' with url '{}', content_id={content_id}",
        entry.name, entry.download_url,
    ));
    queue_livearea_install(
        &entry.name,
        &entry.download_url,
        license,
        bgdl::BGDL_TYPE_PSP,
    )
    .await
    .context("Failed to queue PSP/PS1 background download (BGDL)")?;
    Ok(Progress::Queued)
}
async fn queue_bgdl_vita(entry: &AppEntry, _tx: &watch::Sender<Progress>) -> Result<Progress> {
    if !Path::new("vs0:sys/external/libshellsvc.suprx").exists()
        || !Path::new("ur0:shell/db/app.db").exists()
    {
        bail!("LiveArea BGDL unavailable in this environment");
    }
    let license = licensing::get_license_for_entry(entry);
    stage_bgdl_icon(entry).await;
    log_file(&format!(
        "Queueing BGDL for '{}' with url '{}', resolved content_id={:?}",
        entry.name,
        entry.download_url,
        licensing::resolve_content_id(entry).ok(),
    ));
    queue_livearea_install(
        &entry.name,
        &entry.download_url,
        license,
        bgdl::BGDL_TYPE_GAME,
    )
    .await
    .context("Failed to queue background download (BGDL)")?;
    Ok(Progress::Queued)
}
async fn run_psp(
    entry: &AppEntry,
    tx: &watch::Sender<Progress>,
    cancel: &Arc<AtomicBool>,
) -> Result<Progress> {
    let _ = tx.send(Progress::Resolving);
    if entry.download_url.is_empty() {
        bail!("no download link for this app");
    }
    if entry.platform.is_nps() {
        // LiveArea = Sony's BGDL with the fake license (the system applies it);
        // Adrenaline = always in-app (pkg2zip + license here). Never our plugin: its raw PKG
        // has no license step, so the game wouldn't boot (user, 2026-12-11).
        let settings = crate::data::settings::load();
        if settings.psp_install_target == crate::data::settings::PspInstallTarget::LiveArea {
            return queue_bgdl_psp(entry, tx).await;
        }
        if settings.psp_storage == crate::data::settings::PspStorage::Uma0
            && !Path::new("uma0:").is_dir()
        {
            bail!("uma0: is not mounted — mount it or switch PSP/PS1 storage to ux0: in Settings");
        }
        // the plugin finished it in the background: convert it now
        let bg_pkg = bg_pkg_path(entry);
        if bg_pkg.exists() {
            log_file(&format!("Installing '{}' from its background download", entry.name));
            return install_pbp_pkg(entry, tx, cancel, &bg_pkg, settings.psp_storage).await;
        }
        crate::install::ensure_dir(WORK_DIR).context("couldn't create the work folder")?;
        let pkg_path = Path::new(TEMP_PKG);
        download(&entry.download_url, pkg_path, tx, cancel).await?;
        return install_pbp_pkg(entry, tx, cancel, pkg_path, settings.psp_storage).await;
    }
    crate::install::ensure_dir(WORK_DIR).context("couldn't create the work folder")?;
    download(&entry.download_url, Path::new(TEMP_VPK), tx, cancel).await?;
    let dest = PathBuf::from(PSP_GAME_DIR).join(&entry.id);
    let _ = tx.send(Progress::Extracting { done: 0, total: 0, file: 0, files: 0 });
    let tx_worker = tx.clone();
    let cancel_worker = cancel.clone();
    tokio::task::spawn_blocking(move || {
        extract(Path::new(TEMP_VPK), &dest, &cancel_worker, |done, total, file, files| {
            let _ = tx_worker.send(Progress::Extracting { done, total, file, files });
        })
    })
    .await
    .context("the extract worker crashed")??;
    log_file("vpk extracted, installing");
    let _ = std::fs::remove_file(TEMP_VPK);
    installed::stamp_pending_install(
        &installed::index_key(entry),
        &entry.hash,
        &entry.hash2,
        &entry.version,
        Some(&PathBuf::from(PSP_GAME_DIR).join(&entry.id)),
    );
    Ok(Progress::Done)
}
/// Where the plugin saves a PSP/PS1 PKG; the plugin renames `.part` to it only once complete.
fn bg_pkg_path(entry: &AppEntry) -> PathBuf {
    let key: String = entry.id.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_').collect();
    Path::new(bg_jobs::QUEUE_DIR).join(format!("psp_{key}.pkg"))
}


/// A PSP/PS1 PKG the plugin finished: its entry, handed out once (a failed install keeps the
/// file, and installing it again from the catalog picks it up).
pub fn next_bg_pkg_ready() -> Option<AppEntry> {
    let dir = Path::new(bg_jobs::QUEUE_DIR);
    // Runs every 3 s on the UI thread: one listing, and only jobs that have a `.entry` (PSP
    // PKGs). Opening `<id>.entry` for every job in the queue mostly failed, one ux0 call each.
    let mut ids: Vec<String> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| e.file_name().to_str()?.strip_suffix(".entry").map(str::to_string))
        .collect();
    ids.sort_by_key(|id| std::cmp::Reverse((id.len(), id.clone()))); // newest first, as bg_jobs::list
    for id in ids {
        let record = dir.join(format!("{id}.entry"));
        let Ok(text) = std::fs::read_to_string(&record) else { continue };
        if bg_jobs::read_state(dir, &id).map(|s| s.status) != Some(bg_jobs::Status::Completed) {
            continue;
        }
        let _ = std::fs::remove_file(&record);
        if let Ok(entry) = serde_json::from_str::<AppEntry>(&text) {
            return Some(entry);
        }
    }
    None
}

const BGDL_ICON: &str = "ux0:data/vitaforge/bgdl_icon.png";

/// LiveArea notifications show a 128x128 PNG (like `ux0:bgdl/icon0.png`); a 256px or JPEG
/// icon made the 50% notice fall back to another app's logo on device (2026-12-05).
fn write_bgdl_icon(bytes: &[u8]) {
    let _ = std::fs::create_dir_all("ux0:data/vitaforge");
    let Ok(img) = image::load_from_memory(bytes) else { return };
    let img = img.resize_exact(128, 128, image::imageops::FilterType::Triangle).to_rgb8();
    let _ = img.save_with_format(BGDL_ICON, image::ImageFormat::Png);
}

/// Stages this app's art as the next background job's notification icon. The previous app's
/// icon is removed first, so a failed fetch falls back to VitaForge's icon instead of showing
/// another game's. Uses the icon cache when it has the art; decode/encode run off the async
/// workers (there are only two).
async fn stage_icon_url(url: Option<&str>) {
    let _ = std::fs::remove_file(BGDL_ICON);
    let Some(url) = url else { return };
    let owned = url.to_owned();
    let cached = tokio::task::spawn_blocking(move || crate::app::icons::cached_bytes(&owned)).await.ok().flatten();
    let bytes = match cached {
        Some(bytes) => bytes,
        None => {
            let request = crate::net::client()
                .get(url)
                .timeout(std::time::Duration::from_millis(1500))
                .header("User-Agent", "VitaForge")
                .send();
            let Ok(response) = request.await else { return };
            if !response.status().is_success() {
                return;
            }
            let Ok(bytes) = response.bytes().await else { return };
            bytes.to_vec()
        }
    };
    let _ = tokio::task::spawn_blocking(move || write_bgdl_icon(&bytes)).await;
}

async fn stage_bgdl_icon(entry: &AppEntry) {
    stage_icon_url(entry.icon_url.as_deref().or(entry.cover_url.as_deref())).await;
}
async fn run_plugin(
    entry: &AppEntry,
    tx: &watch::Sender<Progress>,
    cancel: &Arc<AtomicBool>,
) -> Result<Progress> {
    let _ = tx.send(Progress::Resolving);
    if entry.download_url.is_empty() {
        bail!("no download link for this plugin");
    }
    if installs_through_app(entry) {
        // YAMT, iTLS-Enso…: the release is an installer app that sets the plugin up
        // itself (boot_config.txt, system files). Install the app; config.txt stays ours.
        let mut app = entry.clone();
        app.platform = crate::data::Platform::Vita;
        log_file(&format!("Plugin '{}' ships as an installer app", entry.name));
        return run_vita(&app, tx, cancel).await;
    }
    let Some(plan) = plugin_install_plan(entry)? else {
        return save_manual_plugin(entry, tx, cancel).await;
    };
    crate::install::ensure_dir(PLUGIN_DIR).context("couldn't create the plugins folder")?;
    if let Some(downloads) = separate_downloads(entry, &plan) {
        // Each module is its own file (AutoPlugin2 style): fetch them one by one.
        let mut swaps = Vec::new();
        for (binary, url) in plan.binaries.iter().zip(downloads) {
            let staged = PathBuf::from(PLUGIN_DIR).join("download.tmp");
            let _ = std::fs::remove_file(&staged);
            download(&url, &staged, tx, cancel).await?;
            check_cancelled(cancel)?;
            if let Some(parent) = binary.parent() {
                crate::install::ensure_dir(parent)?;
            }
            let swapped = tai::verify::install_module(&staged, binary, None);
            let _ = std::fs::remove_file(&staged);
            match swapped {
                Ok(swap) => swaps.push(swap),
                Err(err) => {
                    tai::verify::rollback_all(swaps);
                    return Err(err);
                }
            }
        }
        return commit_plugin(entry, &plan, swaps);
    }
    let downloaded = PathBuf::from(PLUGIN_DIR).join("download.tmp");
    let _ = std::fs::remove_file(&downloaded);
    download(&entry.download_url, &downloaded, tx, cancel).await?;
    check_cancelled(cancel)?;
    let result = place_plugin_files(&downloaded, &plan, cancel);
    let _ = std::fs::remove_file(&downloaded);
    let _ = std::fs::remove_dir_all(PathBuf::from(PLUGIN_DIR).join("unpacked"));
    commit_plugin(entry, &plan, result?)
}

/// Activates the freshly placed modules; if that fails the old ones come back.
fn commit_plugin(entry: &AppEntry, plan: &PluginInstallPlan, swaps: Vec<tai::verify::Swap>) -> Result<Progress> {
    match finish_plugin(entry, plan) {
        Ok(done) => {
            tai::verify::commit_all(swaps);
            Ok(done)
        }
        Err(err) => {
            tai::verify::rollback_all(swaps);
            Err(err)
        }
    }
}

/// The catalog has a download but no taiHEN data: keep the file where the user
/// can reach it (VitaShell, FTP) and leave config.txt alone.
async fn save_manual_plugin(entry: &AppEntry, tx: &watch::Sender<Progress>, cancel: &Arc<AtomicBool>) -> Result<Progress> {
    crate::install::ensure_dir(PLUGIN_DIR).context("couldn't create the plugins folder")?;
    let staged = PathBuf::from(PLUGIN_DIR).join("download.tmp");
    let _ = std::fs::remove_file(&staged);
    download(&entry.download_url, &staged, tx, cancel).await?;
    check_cancelled(cancel)?;
    let target = PathBuf::from(PLUGIN_DIR).join(manual_file_name(entry, &staged));
    let _ = std::fs::remove_file(&target);
    std::fs::rename(&staged, &target).with_context(|| format!("couldn't save {}", target.display()))?;
    log_file(&format!("Saved plugin '{}' for manual install at {}", entry.name, target.display()));
    Ok(Progress::Done)
}

/// The release's own file name when the URL has one, else `<id>.zip` / `<id>.prx`.
fn manual_file_name(entry: &AppEntry, downloaded: &Path) -> String {
    let from_url = entry.download_url.split(['?', '#']).next().unwrap_or("").rsplit('/').next().unwrap_or("");
    let safe = |name: &str| name.chars().all(|c| c.is_ascii_alphanumeric() || "._-".contains(c)) && name.contains('.') && !name.starts_with('.');
    if safe(from_url) && !from_url.ends_with(".php") {
        return from_url.to_owned();
    }
    let mut magic = [0u8; 4];
    let zip = std::fs::File::open(downloaded).and_then(|mut f| std::io::Read::read_exact(&mut f, &mut magic)).is_ok() && magic == *b"PK\x03\x04";
    let id: String = entry.id.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_').collect();
    format!("{}.{}", if id.is_empty() { "plugin" } else { &id }, if zip { "zip" } else { "prx" })
}

/// No config.txt data and no installer app: VitaForge only downloads it.
pub fn manual_only(entry: &AppEntry) -> bool {
    entry.platform == crate::data::Platform::Plugin
        && !installs_through_app(entry)
        && plugin_install_plan(entry).ok().flatten().is_none()
}

/// The plugin's release is a VPK: its own installer app, not modules for config.txt.
pub fn installs_through_app(entry: &AppEntry) -> bool {
    entry.platform == crate::data::Platform::Plugin
        && entry.download_url.split(['?', '#']).next().is_some_and(|url| url.to_ascii_lowercase().ends_with(".vpk"))
}

/// The URL of every module, in `plan.binaries` order, when the catalog lists one per module.
fn separate_downloads(entry: &AppEntry, plan: &PluginInstallPlan) -> Option<Vec<String>> {
    let downloads = &entry.plugin_meta.as_ref()?.downloads;
    if downloads.len() < 2 {
        return None;
    }
    plan.binaries
        .iter()
        .map(|binary| {
            let wanted = binary.to_string_lossy();
            downloads.iter().find(|(line, _)| line.eq_ignore_ascii_case(&wanted)).map(|(_, url)| url.clone())
        })
        .collect()
}

fn finish_plugin(entry: &AppEntry, plan: &PluginInstallPlan) -> Result<Progress> {
    let store = tai::store::Store::system();
    if tai::activate(&store, entry, &plan.lines, &plan.binaries)? {
        log_file(&format!(
            "Activated plugin '{}' in {}: {:?}",
            entry.name,
            store.active_path().display(),
            plan.lines
        ));
    }
    Ok(Progress::RebootRequired)
}

fn place_plugin_files(downloaded: &Path, plan: &PluginInstallPlan, cancel: &AtomicBool) -> Result<Vec<tai::verify::Swap>> {
    let mut magic = [0u8; 4];
    let is_zip = std::fs::File::open(downloaded)
        .and_then(|mut f| std::io::Read::read_exact(&mut f, &mut magic))
        .is_ok()
        && magic == *b"PK\x03\x04";
    let sources: Vec<PathBuf> = if is_zip {
        let unpacked = PathBuf::from(PLUGIN_DIR).join("unpacked");
        let _ = std::fs::remove_dir_all(&unpacked);
        extract(downloaded, &unpacked, cancel, |_, _, _, _| {})?;
        let mut found = Vec::new();
        collect_files(&unpacked, &unpacked, &mut found)?;
        let found: Vec<PathBuf> = found.into_iter().map(|relative| unpacked.join(relative)).collect();
        plan.binaries
            .iter()
            .map(|binary| {
                let name = binary.file_name().unwrap_or_default().to_string_lossy().to_lowercase();
                found
                    .iter()
                    .find(|f| f.file_name().is_some_and(|n| n.to_string_lossy().to_lowercase() == name))
                    .cloned()
                    .with_context(|| format!("the plugin archive has no {name}"))
            })
            .collect::<Result<_>>()?
    } else if plan.binaries.len() == 1 {
        vec![downloaded.to_path_buf()]
    } else {
        bail!("the download is a single file but this plugin needs {} modules", plan.binaries.len());
    };
    let mut swaps = Vec::new();
    for (source, binary) in sources.iter().zip(&plan.binaries) {
        match tai::verify::install_module(source, binary, None) {
            Ok(swap) => swaps.push(swap),
            Err(err) => {
                tai::verify::rollback_all(swaps);
                return Err(err);
            }
        }
    }
    Ok(swaps)
}

struct PluginInstallPlan {
    binaries: Vec<PathBuf>,
    lines: Vec<(String, String)>,
}

fn plugin_install_plan(entry: &AppEntry) -> Result<Option<PluginInstallPlan>> {
    let (Some(path), Some(sections), Some(lines)) = (
        entry.plugin_install_path.as_deref(),
        entry.plugin_config_section.as_deref(),
        entry.plugin_config_line.as_deref(),
    ) else {
        return Ok(None);
    };
    parse_plugin_plan(path, sections, lines)
}

fn parse_plugin_plan(path: &str, sections: &str, lines: &str) -> Result<Option<PluginInstallPlan>> {
    if sections.trim().eq_ignore_ascii_case("none") {
        return Ok(None);
    }
    let sections: Vec<&str> = sections.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
    let lines: Vec<&str> = lines.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
    if sections.is_empty() || sections.len() != lines.len() {
        bail!("the plugin's taiHEN sections and lines don't match");
    }
    let install_dir = validated_tai_dir(path)?;
    let mut plan = PluginInstallPlan {
        binaries: Vec::new(),
        lines: Vec::new(),
    };
    for (section, line) in sections.into_iter().zip(lines) {
        if !section.starts_with('*') || section.len() > 64 || section.split_whitespace().count() != 1 {
            bail!("invalid taiHEN config section");
        }
        let binary = validated_tai_path(line)?;
        if !binary.starts_with(&install_dir) {
            bail!("plugin config line is outside its declared install path");
        }
        if !plan.binaries.contains(&binary) {
            plan.binaries.push(binary);
        }
        plan.lines.push((section.to_owned(), line.to_owned()));
    }
    Ok(Some(plan))
}

fn validated_tai_dir(path: &str) -> Result<PathBuf> {
    let path = path.trim();
    if path.contains(['\r', '\n']) || path.split(['/', '\\']).any(|part| part == "..") {
        bail!("invalid plugin install path");
    }
    let allowed = path.starts_with("ur0:tai/") || path.starts_with("ux0:tai/");
    if !allowed {
        bail!("plugin install path must be inside ur0:tai or ux0:tai");
    }
    Ok(PathBuf::from(path))
}

fn validated_tai_path(path: &str) -> Result<PathBuf> {
    let path = path.trim();
    if path.contains(['\r', '\n', '#']) || path.split(['/', '\\']).any(|part| part == "..") {
        bail!("invalid plugin config line");
    }
    if !(path.starts_with("ur0:tai/") || path.starts_with("ux0:tai/")) {
        bail!("plugin config line must point inside tai");
    }
    if !(path.ends_with(".skprx") || path.ends_with(".suprx")) {
        bail!("plugin config line must target a .skprx or .suprx file");
    }
    Ok(PathBuf::from(path))
}

/// vitaForge itself: the system promoter refuses to replace an app that is open,
/// so it cannot go through `run_vita`.
pub fn is_self(entry: &AppEntry) -> bool {
    entry.titleid.trim().eq_ignore_ascii_case(SELF_TITLE_ID)
}
const SELF_TITLE_ID: &str = "VITAFORGE";
const SELF_APP_DIR: &str = "ux0:app/VITAFORGE";
const SELF_STAGE_DIR: &str = "ux0:data/vitaforge/self_update";
const SELF_BACKUP_DIR: &str = "ux0:data/vitaforge/self_backup";
/// Files that make the app start: written last, so an interrupted update leaves
/// the old, working pair in place instead of a new eboot with old assets.
const SELF_KEY_FILES: [&str; 2] = ["eboot.bin", "sce_sys/param.sfo"];
/// The way VitaDB Downloader updates itself: unpack the new build, release the
/// app's own folder, copy the files over it and restart into them.
async fn run_self_update(
    entry: &AppEntry,
    tx: &watch::Sender<Progress>,
    cancel: &Arc<AtomicBool>,
) -> Result<Progress> {
    let _ = tx.send(Progress::Resolving);
    let url = match entry.source.as_deref() {
        Some(repo) => github::latest_release(repo)
            .await
            .map(|release| release.vpk_url)
            .unwrap_or_else(|| entry.download_url.clone()),
        None => entry.download_url.clone(),
    };
    if url.is_empty() {
        bail!("no download link for this update");
    }
    check_free_space(entry.size_bytes, 0, crate::app::sysinfo::storage_fresh("ux0:"))?;
    crate::install::ensure_dir(WORK_DIR).context("couldn't create the work folder")?;
    let _ = std::fs::remove_dir_all(SELF_STAGE_DIR);
    download(&url, Path::new(TEMP_VPK), tx, cancel).await?;
    let _ = tx.send(Progress::Extracting { done: 0, total: 0, file: 0, files: 0 });
    let tx_worker = tx.clone();
    let cancel_worker = cancel.clone();
    tokio::task::spawn_blocking(move || {
        extract(
            Path::new(TEMP_VPK),
            Path::new(SELF_STAGE_DIR),
            &cancel_worker,
            |done, total, file, files| {
                let _ = tx_worker.send(Progress::Extracting { done, total, file, files });
            },
        )
    })
    .await
    .context("the extract worker crashed")??;
    let _ = std::fs::remove_file(TEMP_VPK);
    let _ = std::fs::remove_file(sidecar(TEMP_VPK));
    for required in SELF_KEY_FILES {
        if !Path::new(SELF_STAGE_DIR).join(required).is_file() {
            let _ = std::fs::remove_dir_all(SELF_STAGE_DIR);
            bail!("the update package has no {required}");
        }
    }
    check_cancelled(cancel)?;
    // Past this point the update is not abortable: a half-copied app would not start.
    let _ = tx.send(Progress::Installing { elapsed_secs: 0 });
    let applied = tokio::task::spawn_blocking(|| {
        lifecycle::release_own_folder();
        apply_self_update(
            Path::new(SELF_STAGE_DIR),
            Path::new(SELF_APP_DIR),
            Path::new(SELF_BACKUP_DIR),
        )
    })
    .await
    .context("the update worker crashed")?;
    let _ = std::fs::remove_dir_all(SELF_STAGE_DIR);
    applied?;
    installed::stamp_pending_install(
        &installed::index_key(entry),
        &entry.hash,
        &entry.hash2,
        &entry.version,
        Some(Path::new(SELF_APP_DIR)),
    );
    Ok(Progress::Restarting)
}
fn collect_files(root: &Path, dir: &Path, out: &mut Vec<PathBuf>) -> Result<()> {
    for item in std::fs::read_dir(dir)? {
        let item = item?;
        let path = item.path();
        if item.file_type()?.is_dir() {
            collect_files(root, &path, out)?;
        } else if let Ok(relative) = path.strip_prefix(root) {
            out.push(relative.to_path_buf());
        }
    }
    Ok(())
}
fn copy_over(from: &Path, to: &Path) -> Result<()> {
    if let Some(parent) = to.parent() {
        crate::install::ensure_dir(parent)?;
    }
    std::fs::copy(from, to).with_context(|| format!("couldn't write {}", to.display()))?;
    Ok(())
}
fn apply_self_update(stage: &Path, dest: &Path, backup: &Path) -> Result<()> {
    let mut files = Vec::new();
    collect_files(stage, stage, &mut files)?;
    let is_key = |path: &Path| SELF_KEY_FILES.iter().any(|key| path == Path::new(key));
    let _ = std::fs::remove_dir_all(backup);
    for key in SELF_KEY_FILES {
        let current = dest.join(key);
        if current.is_file() {
            copy_over(&current, &backup.join(key))?;
        }
    }
    let result = (|| -> Result<()> {
        for relative in files.iter().filter(|path| !is_key(path)) {
            copy_over(&stage.join(relative), &dest.join(relative))?;
        }
        for key in SELF_KEY_FILES {
            copy_over(&stage.join(key), &dest.join(key))?;
        }
        Ok(())
    })();
    if let Err(err) = result {
        for key in SELF_KEY_FILES {
            let saved = backup.join(key);
            if saved.is_file() {
                let _ = copy_over(&saved, &dest.join(key));
            }
        }
        return Err(err).context("couldn't update vitaForge, the previous version was restored");
    }
    let _ = std::fs::remove_dir_all(backup);
    Ok(())
}
async fn probe_content_length(url: &str, known_size: u64) -> Option<u64> {
    // Ask the server first: the plugin's proxy promises this exact size to SceDownload and
    // bg_claim rejects any other, so a stale catalog size meant a failed download every time.
    let asked = probe_remote_length(url).await;
    asked.or((known_size > 0).then_some(known_size))
}
async fn probe_remote_length(url: &str) -> Option<u64> {
    let resp = crate::net::client()
        .head(url)
        .timeout(std::time::Duration::from_secs(4))
        .header("User-Agent", "VitaForge")
        .send()
        .await
        .ok()?;
    // HEAD has an empty body, so read the header itself rather than the body's size hint.
    resp.status().is_success().then_some(())?;
    resp.headers()
        .get(reqwest::header::CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.trim().parse::<u64>().ok())
        .filter(|&n| n > 0)
}

/// Routes a Vita VPK (and optional Game Data ZIP) through Sony's native LiveArea
/// download bar + `vitaforge_bg.suprx` when the plugin is active. Returns `Ok(false)`
/// to fall back cleanly to the foreground installer.
/// Silent check for UI copy: whether the background plugin is currently ready to accept jobs.
pub fn is_bg_queue_ready() -> bool {
    if crate::data::settings::bg_download_mode() == crate::data::settings::BackgroundDownloadMode::Off {
        return false;
    }
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    bg_jobs::native_ready(Path::new(bg_jobs::QUEUE_DIR), now)
}

/// Whether the plugin can take a background job right now (cheap: no network).
fn bg_queue_ready(what: &str) -> bool {
    if crate::data::settings::bg_download_mode() == crate::data::settings::BackgroundDownloadMode::Off {
        log_file(&format!("{what}: BackgroundDownloadMode is Off"));
        return false;
    }
    let dir = Path::new(bg_jobs::QUEUE_DIR);
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    if !bg_jobs::native_ready(dir, now) {
        log_file(&format!(
            "{what}: native_ready=false (hook={}, ping={}, alive={})",
            dir.join("hook").exists(),
            bg_jobs::proxy_ping(),
            bg_jobs::plugin_alive(dir, now)
        ));
        return false;
    }
    true
}

/// Hands a port's game data to the plugin once its VPK is installed in-app: the VPK is small
/// and installs at once, the data (often GBs) downloads and extracts in the background.
/// `Ok(false)`: the plugin can't take it, so the caller installs the data in-app.
async fn try_queue_bg_data(entry: &AppEntry, data_url: &str, data_dest: &Path) -> Result<bool> {
    if !bg_queue_ready("bg data fallback") {
        return Ok(false);
    }
    let (size, ()) = tokio::join!(probe_content_length(data_url, entry.data_size_bytes), stage_bgdl_icon(entry));
    let Some(size) = size else {
        log_file(&format!("bg data fallback for '{}': unknown data ZIP size", entry.name));
        return Ok(false);
    };
    let key: String = entry
        .id
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .collect();
    let safe_key = if key.is_empty() { "data".to_owned() } else { key };
    // the plugin can't pick an archive.org node itself and gets stuck on slow ones: hand it the fastest
    // (plain http only comes back with an md5, which the plugin verifies)
    let (url, md5) = match download::fastest_archive_node(data_url).await {
        Some((node, md5)) => {
            log_file(&format!("bg data for '{}' from {node}", entry.name));
            (node, md5.unwrap_or_default())
        }
        None => (data_url.to_owned(), String::new()),
    };
    let job = bg_jobs::Job {
        url,
        dest: format!("{}/{safe_key}_data.zip", bg_jobs::QUEUE_DIR),
        extract_to: data_dest.to_string_lossy().into_owned(),
        name: format!("{} (Data)", entry.name),
        md5,
        kind: bg_jobs::Kind::Data,
        size,
        overwrite: true,
        title_id: entry.titleid.trim().to_owned(),
    };
    let _ = std::fs::remove_file(&job.dest);
    queue_with_card(Path::new(bg_jobs::QUEUE_DIR), &job).await.context("Failed to queue background data download")?;
    log_file(&format!("Queued the game data of '{}' for background download", entry.name));
    Ok(true)
}

/// Queues a background job: the plugin downloads it (fast path), or LiveArea's bar does (native).
async fn queue_with_card(dir: &Path, job: &bg_jobs::Job) -> Result<String> {
    // Routing: NPS Vita PKGs go to LiveArea's BGDL (run_nps_vita); homebrew/port VPKs install
    // in-app and only their game data comes here; PSP/PS1 PKGs and ROMs come here whole.
    // The plugin downloads and shows its own progress notification with the real size.
    bg_jobs::enqueue(dir, job)
}

/// Re-queues a failed native-bar job with the same download, then drops the old one.
pub async fn retry_native_job(id: String) -> Result<()> {
    // ✕ pressed twice before the old job is forgotten (after an await) queued it twice
    static RETRYING: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());
    {
        let mut busy = RETRYING.lock().unwrap_or_else(|e| e.into_inner());
        if busy.contains(&id) {
            return Ok(());
        }
        busy.push(id.clone());
    }
    let result = retry_native_job_once(&id).await;
    RETRYING.lock().unwrap_or_else(|e| e.into_inner()).retain(|x| *x != id);
    result
}

async fn retry_native_job_once(id: &str) -> Result<()> {
    let id = id.to_owned();
    let dir = Path::new(bg_jobs::QUEUE_DIR);
    let job = bg_jobs::read_job(dir, &id).context("the download is no longer in the queue")?;
    let _ = std::fs::remove_file(&job.dest);
    let new_id = queue_with_card(dir, &job).await.context("Failed to re-queue the background download")?;
    // keep this game's icon, not whichever game was staged last
    let _ = std::fs::copy(dir.join(format!("{id}.png")), dir.join(format!("{new_id}.png")));
    let _ = std::fs::copy(dir.join(format!("{id}.png")), format!("ux0:bgdl/vitaforge_{new_id}.png"));
    bg_jobs::forget(dir, &id);
    log_file(&format!("Retried background download '{}'", job.name));
    Ok(())
}

/// Routes a ROM download through Sony's native LiveArea download bar + `vitaforge_bg.suprx`.
/// Returns `Ok(false)` to fall back to the foreground ROM downloader.
pub async fn try_queue_native_bg_rom(
    title: &str,
    url: &str,
    size_hint: u64,
    dest_file: &Path,
    extract_dir: Option<&Path>,
    icon_url: Option<&str>,
) -> Result<bool> {
    let bg_mode = crate::data::settings::bg_download_mode();
    if bg_mode == crate::data::settings::BackgroundDownloadMode::Off {
        log_file("bgdl rom fallback: BackgroundDownloadMode is Off");
        return Ok(false);
    }
    let dir = Path::new(bg_jobs::QUEUE_DIR);
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    if !bg_jobs::native_ready(dir, now) {
        log_file(&format!(
            "bgdl rom fallback: native_ready=false (hook={}, ping={}, alive={})",
            dir.join("hook").exists(),
            bg_jobs::proxy_ping(),
            bg_jobs::plugin_alive(dir, now)
        ));
        return Ok(false);
    }
    let icon_fut = stage_icon_url(icon_url);
    let (size_opt, ()) = tokio::join!(probe_content_length(url, size_hint), icon_fut);
    let Some(size) = size_opt else {
        return Ok(false);
    };
    let (kind, dest, extract_to) = match extract_dir {
        Some(ex) => (
            bg_jobs::Kind::Data,
            format!("{}/rom_{}.zip", bg_jobs::QUEUE_DIR, now),
            ex.to_string_lossy().into_owned(),
        ),
        None => (
            bg_jobs::Kind::VpkOnly,
            dest_file.to_string_lossy().into_owned(),
            String::new(),
        ),
    };
    let job = bg_jobs::Job {
        url: url.to_owned(),
        dest,
        extract_to,
        name: title.to_owned(),
        md5: String::new(),
        kind,
        size,
        overwrite: true,
        title_id: String::new(),
    };
    let _ = std::fs::remove_file(&job.dest);
    queue_with_card(dir, &job).await.context("Failed to queue background ROM download")?;
    log_file(&format!("Queued ROM '{}' for native background download", title));
    Ok(true)
}

async fn run_vita(
    entry: &AppEntry,
    tx: &watch::Sender<Progress>,
    cancel: &Arc<AtomicBool>,
) -> Result<Progress> {
    let _ = tx.send(Progress::Resolving);
    let resolving = std::time::Instant::now();
    let url = match entry.source.as_deref() {
        Some(repo) if !mismatched_github_repo(&entry.download_url, repo) => {
            let release = download::or_cancelled(cancel, async { Ok(github::latest_release(repo).await) }).await?;
            let url = release_url(&entry.download_url, &entry.version, release);
            if url != entry.download_url {
                log_file(&format!("using a newer github release for '{}': {url}", entry.name));
            }
            url
        }
        _ => entry.download_url.clone(),
    };
    log_file(&format!("resolved the download link in {:.1}s", resolving.elapsed().as_secs_f32()));
    if url.is_empty() {
        bail!("no download link for this app");
    }
    check_free_space(
        entry.size_bytes,
        entry.data_size_bytes,
        crate::app::sysinfo::storage_fresh("ux0:"),
    )?;
    crate::install::ensure_dir(WORK_DIR).context("couldn't create the work folder")?;
    discard_dir(EXTRACT_DIR);
    discard_dir(DATA_STAGE_DIR);
    let titleid = entry.titleid.trim().to_uppercase();
    let data_plan = match entry.data_url.as_deref() {
        Some(data_url) => {
            let data_dest = entry
                .data_extract_path
                .as_deref()
                .map(str::trim)
                .filter(|p| !p.is_empty())
                .map(sanitize_data_dest)
                .transpose()?
                .unwrap_or_else(|| PathBuf::from(DATA_ROOT));
            Some((data_url, data_dest))
        }
        None => None,
    };
    let defer = data_plan.as_ref().is_some_and(|(_, d)| data_in_app_dir(d, &titleid));
    // The VPK installs first, then its data downloads (in the background when
    // the plugin is ready) and extracts, one step after the other.
    let bg_data = data_plan.is_some();
    // Data kept inside the app dir (saves, ports' assets) must survive an update.
    for path in app_dirs_to_clear(&titleid, defer) {
        if installed::vita_fs::exists(&path) || Path::new(&path).exists() {
            let path_owned = path.clone();
            let removed =
                tokio::task::spawn_blocking(move || std::fs::remove_dir_all(&path_owned)).await;
            if let Ok(Err(err)) = removed {
                eprintln!("couldn't clear the previous install at {path}: {err}");
            }
        }
    }
    download(&url, Path::new(TEMP_VPK), tx, cancel).await?;
    let _ = tx.send(Progress::Extracting { done: 0, total: 0, file: 0, files: 0 });
    let tx_worker = tx.clone();
    let cancel_worker = cancel.clone();
    tokio::task::spawn_blocking(move || {
        extract(
            Path::new(TEMP_VPK),
            Path::new(EXTRACT_DIR),
            &cancel_worker,
            |done, total, file, files| {
                let _ = tx_worker.send(Progress::Extracting { done, total, file, files });
            },
        )
    })
    .await
    .context("the extract worker crashed")??;
    let _ = std::fs::remove_file(TEMP_VPK);
    let _ = std::fs::remove_file(sidecar(TEMP_VPK));
    log_file("vpk extracted");
    if url == entry.download_url {
        check_digest(entry, Path::new(EXTRACT_DIR)).await?;
    }
    // Never hand the promoter a package that would replace a working app with a broken one.
    for required in SELF_KEY_FILES {
        if !Path::new(EXTRACT_DIR).join(required).is_file() {
            let _ = std::fs::remove_dir_all(EXTRACT_DIR);
            bail!("the package has no {required}; the installed app was left untouched");
        }
    }
    installed::stamp_pending_install(
        &installed::index_key(entry),
        &entry.hash,
        &entry.hash2,
        &entry.version,
        Some(Path::new(EXTRACT_DIR)),
    );
    head::write(Path::new(EXTRACT_DIR))?;
    let _ = tx.send(Progress::Installing { elapsed_secs: 0 });
    let tx_worker = tx.clone();
    log_file_synced("promoting the package");
    tokio::task::spawn_blocking(move || promoter::promote_package(EXTRACT_DIR, &tx_worker))
        .await
        .context("the install worker crashed")??;
    log_file("package promoted");
    if Path::new(EXTRACT_DIR).exists() {
        let _ = std::fs::remove_dir_all(EXTRACT_DIR);
        bail!("the system didn't accept the package");
    }
    if let (true, Some((data_url, data_dest))) = (bg_data, &data_plan) {
        if defer {
            installed::stamp_aux_hash(&Path::new("ux0:app").join(&titleid), &entry.hash2);
        }
        // Promoted first, so a failed VPK never leaves new data beside the old app.
        if try_queue_bg_data(entry, data_url, data_dest).await? {
            return Ok(Progress::DataQueued);
        }
        crate::app::install_queue::record_pending_data(entry);
        let md5 = fetch_data(data_url, &temp_data_path(entry), tx, cancel).await?;
        extract_after_promote(&temp_data_path(entry), data_dest, md5, tx, cancel).await?;
        if defer {
            installed::stamp_aux_hash(&Path::new("ux0:app").join(&titleid), &entry.hash2);
        }
        return Ok(Progress::Done);
    }
    Ok(Progress::Done)
}
/// True when `download_url` and `source` both name GitHub repos, and they aren't the same one
/// (e.g. an entry linking to a fork's release while `source` points to upstream: report #712).
fn mismatched_github_repo(download_url: &str, source: &str) -> bool {
    let (Some((du, dr)), Some((su, sr))) = (github::parse_owner_repo(download_url), github::parse_owner_repo(source)) else {
        return false;
    };
    !du.eq_ignore_ascii_case(&su) || !dr.eq_ignore_ascii_case(&sr)
}

/// GitHub's latest release only when it is newer than the catalog's version: /releases/latest skips
/// pre-releases, so a catalog on a beta got the older stable build, recorded as the beta
/// (GreenVita 0.3.10-beta.8 installed 0.3.9, 2026-12-17).
fn release_url(catalog_url: &str, catalog_version: &str, release: Option<github::LatestRelease>) -> String {
    match release {
        Some(release) if catalog_url.is_empty() || github::is_remote_newer(&release.tag, catalog_version) => release.vpk_url,
        _ => catalog_url.to_owned(),
    }
}
/// Compares the unpacked eboot with the digest the catalog published, so a
/// corrupt or swapped download is refused before it replaces a working app.
async fn check_digest(entry: &AppEntry, dir: &Path) -> Result<()> {
    let expected = entry.hash.trim().to_lowercase();
    if expected.len() != installed::HASH_LEN {
        return Ok(());
    }
    let eboot = dir.join("eboot.bin");
    let actual = tokio::task::spawn_blocking(move || installed::md5_file(&eboot))
        .await
        .ok()
        .flatten();
    match actual {
        Some(actual) if actual == expected => {
            log_file_synced(&format!("Digest verified for '{}'", entry.name));
            Ok(())
        }
        Some(actual) => {
            log_file(&format!(
                "Digest MISMATCH for '{}': catalog {expected}, downloaded {actual}",
                entry.name
            ));
            // Drop stale local catalog cache so the next refresh picks up an updated hash.
            let _ = crate::data::cache_manager::clear_catalog_cache();
            bail!("the download doesn't match the catalog digest; the catalog may be updating, try again later")
        }
        None => {
            log_file(&format!("Digest check skipped for '{}': no eboot.bin", entry.name));
            Ok(())
        }
    }
}
/// Downloads a game's data ZIP to `dest` (resuming a partial one); returns its streamed md5.
async fn fetch_data(
    data_url: &str,
    dest: &Path,
    tx: &watch::Sender<Progress>,
    cancel: &Arc<AtomicBool>,
) -> Result<Option<String>> {
    if let Some(dir) = dest.parent() {
        crate::install::ensure_dir(dir).with_context(|| format!("couldn't create {}", dir.display()))?;
    }
    adopt_legacy_data(dest, data_url);
    claim_partial(dest, data_url);
    let started = std::time::Instant::now();
    let before = download::downloaded_len(dest);
    let fetched = download::fetch_parts(data_url, dest, tx, |received, total, elapsed_secs| {
        Progress::DownloadingData {
            received,
            total,
            elapsed_secs,
        }
    }, cancel)
    .await;
    let bytes = download::downloaded_len(dest).saturating_sub(before);
    let secs = started.elapsed().as_secs_f64().max(0.001);
    log_file(&format!(
        "download {data_url}: {} in {secs:.0}s = {:.0} KB/s ({})",
        crate::data::cache_manager::format_bytes(bytes),
        bytes as f64 / 1024.0 / secs,
        if fetched.is_ok() { "ok" } else { "failed" },
    ));
    fetched.context("couldn't download the required game data")
}

/// Extracts the downloaded game-data zip into `data_dest`, verifying its md5;
/// rolls back written files on failure and drops the download on success.
fn spawn_data_extract(
    dest: &Path,
    data_dest: &Path,
    md5: Option<String>,
    tx: &watch::Sender<Progress>,
    cancel: &Arc<AtomicBool>,
) -> tokio::task::JoinHandle<Result<()>> {
    let _ = tx.send(Progress::Extracting { done: 0, total: 0, file: 0, files: 0 });
    let tx_worker = tx.clone();
    let cancel_worker = cancel.clone();
    let data_dest_owned = data_dest.to_path_buf();
    let dest_owned = dest.to_path_buf();
    tokio::task::spawn_blocking(move || {
        let parts = download::PartsReader::open(&dest_owned)
            .context("couldn't reopen the downloaded game data")?;
        let mut written = Vec::new();
        let mut hashing = download::HashingReader::new(parts);
        let extracted = extract_from(
            &mut hashing,
            &data_dest_owned,
            &cancel_worker,
            &mut written,
            |done, total, file, files| {
                let _ = tx_worker.send(Progress::Extracting { done, total, file, files });
            },
        );
        let verdict = match (&extracted, md5) {
            (Ok(()), Some(expected)) => {
                let actual = hashing.finish(|percent| {
                    if cancel_worker.load(Ordering::Relaxed) {
                        return Err(std::io::Error::other(CANCELLED_MESSAGE));
                    }
                    let _ = tx_worker.send(Progress::Finishing { step: "Verifying", percent });
                    Ok(())
                });
                log_file(&format!("md5 {}", if actual.as_ref().is_ok_and(|value| value == &expected) { "ok" } else { "failed" }));
                match actual {
                    Ok(actual) if actual == expected => Ok(()),
                    Ok(_) => Err(anyhow::anyhow!("the game data was corrupted (md5 mismatch), please try again")),
                    Err(err) => Err(err.into()),
                }
            }
            _ => extracted,
        };
        if verdict.is_err() {
            for path in &written {
                let _ = std::fs::remove_file(path);
            }
            if !matches!(&verdict, Err(e) if e.to_string() == CANCELLED_MESSAGE) {
                discard_data_download(&dest_owned);
            }
        }
        if verdict.is_ok() {
            record_data_dirs(&dest_owned, &data_dest_owned, &written);
            let _ = tx_worker.send(Progress::VerificationComplete);
            discard_data_download(&dest_owned);
        }
        log_file(&format!("game data worker: releasing {} tracked file paths", written.len()));
        drop(written);
        log_file(&format!("game data worker done: {}", if verdict.is_ok() { "ok" } else { "failed" }));
        verdict
    })
}
/// Leftover dirs to wipe before a fresh install. An installed app (it has an eboot) is
/// never wiped: updates go over it. None either when the game data lives inside it (`defer`).
fn app_dirs_to_clear(titleid: &str, defer: bool) -> Vec<String> {
    if titleid.is_empty() || defer {
        return Vec::new();
    }
    ["ux0:app", "ur0:app", "uma0:app"]
        .iter()
        .map(|root| format!("{root}/{titleid}"))
        .filter(|dir| !Path::new(dir).join("eboot.bin").exists())
        .collect()
}
/// Deferred game-data extraction, run once the app is promoted. The app stays
/// installed on failure, so the error says so; a cancel passes through as-is.
async fn extract_after_promote(
    dest: &Path,
    data_dest: &Path,
    md5: Option<String>,
    tx: &watch::Sender<Progress>,
    cancel: &Arc<AtomicBool>,
) -> Result<()> {
    let outcome = spawn_data_extract(dest, data_dest, md5, tx, cancel)
        .await
        .context("the data extract worker crashed")
        .and_then(|r| r);
    if let Err(err) = outcome {
        log_file(&format!("game data extract failed AFTER promote: {err}"));
        if err.to_string() == CANCELLED_MESSAGE {
            return Err(err);
        }
        bail!("the app installed but its game data failed to extract ({err}); reinstall to retry");
    }
    Ok(())
}
/// True when `dest` is the app dir of `titleid` (or inside it) on any volume.
fn is_vpk_url(url: &str) -> bool {
    let path = url.split(['?', '#']).next().unwrap_or("");
    path.to_ascii_lowercase().ends_with(".vpk")
}

fn app_installed(titleid: &str) -> bool {
    let eboot = format!("ux0:app/{titleid}/eboot.bin");
    !titleid.is_empty() && (installed::vita_fs::exists(&eboot) || Path::new(&eboot).exists())
}

/// For "Update all", which asks nothing: an update only needs the new VPK while the game's data
/// is still on the card outside the app folder. Data inside ux0:app/<id> is replaced along with
/// the app by the promoter, so it comes again. A user's own "with data" choice is never overridden.
pub fn update_skips_data(entry: &AppEntry) -> bool {
    let titleid = entry.titleid.trim().to_uppercase();
    let dest = entry.data_extract_path.as_deref().map(str::trim).filter(|p| !p.is_empty()).unwrap_or(DATA_ROOT);
    entry.data_url.is_some() && skip_data_on_update(app_installed(&titleid), data_present(entry), Path::new(dest), &titleid)
}

fn skip_data_on_update(installed: bool, data_present: bool, dest: &Path, titleid: &str) -> bool {
    installed && data_present && !data_in_app_dir(dest, titleid)
}

/// Whether this game's data is still on the card: every folder its install recorded, else
/// the catalog's own game folder. Unknown (no record, generic path) counts as missing.
fn data_present(entry: &AppEntry) -> bool {
    let non_empty = |dir: &str| std::fs::read_dir(dir.trim()).is_ok_and(|mut d| d.next().is_some());
    let record = Path::new(DATA_DIRS).join(format!("{}.txt", data_key(entry)));
    match std::fs::read_to_string(&record) {
        Ok(text) => {
            let dirs: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).collect();
            !dirs.is_empty() && dirs.iter().all(|d| non_empty(d))
        }
        Err(_) => entry.data_extract_path.as_deref().is_some_and(|d| removable_data_dir(d) && non_empty(d)),
    }
}

/// Per game, the top-level folders its data zip created (the plugin writes the same file).
const DATA_DIRS: &str = "ux0:data/vitaforge/datadirs";

fn data_key(entry: &AppEntry) -> String {
    entry.id.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_').collect()
}

/// `zip` is temp_data_path(entry): its parent folder is the entry key.
fn record_data_dirs(zip: &Path, root: &Path, written: &[PathBuf]) {
    let Some(key) = zip.parent().and_then(|p| p.file_name()).and_then(|k| k.to_str()) else { return };
    let mut tops: Vec<PathBuf> = written
        .iter()
        .filter_map(|p| p.strip_prefix(root).ok()?.components().next())
        .map(|c| root.join(c))
        .collect();
    tops.sort();
    tops.dedup();
    let body: String = tops.iter().map(|p| format!("{}\n", p.to_string_lossy())).collect();
    let _ = std::fs::create_dir_all(DATA_DIRS);
    let _ = std::fs::write(Path::new(DATA_DIRS).join(format!("{key}.txt")), body);
}

/// Only a game's own folder: one level under ux0:data/uma0:data, never VitaForge's or a root.
fn removable_data_dir(path: &str) -> bool {
    let p = path.trim().trim_end_matches('/').to_ascii_lowercase();
    ["ux0:data/", "uma0:data/", "ur0:data/"].iter().any(|root| {
        p.strip_prefix(root)
            .is_some_and(|rest| !rest.is_empty() && !rest.contains('/') && !rest.contains("..") && rest != "vitaforge")
    })
}

/// Deletes the game data an install left outside the app folder. Installs before this was
/// recorded fall back to the catalog's own data path when it names a game folder.
pub fn remove_game_data(entry: &AppEntry) {
    let record = Path::new(DATA_DIRS).join(format!("{}.txt", data_key(entry)));
    let listed: Vec<String> = match std::fs::read_to_string(&record) {
        Ok(text) => text.lines().map(str::to_owned).collect(),
        Err(_) => entry.data_extract_path.iter().cloned().collect(),
    };
    for dir in listed.iter().filter(|d| removable_data_dir(d)) {
        let p = Path::new(dir.trim());
        let gone = if p.is_dir() { std::fs::remove_dir_all(p) } else { std::fs::remove_file(p) };
        log_file(&format!("uninstall: removed game data {dir} ({})", if gone.is_ok() { "ok" } else { "failed" }));
    }
    let _ = std::fs::remove_file(record);
}

fn data_in_app_dir(dest: &Path, titleid: &str) -> bool {
    if titleid.is_empty() {
        return false;
    }
    let dest = dest.to_string_lossy().to_uppercase();
    ["UX0:", "UR0:", "UMA0:"].iter().any(|root| {
        let base = format!("{root}APP/{}", titleid.to_uppercase());
        dest.strip_prefix(&base).is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
    })
}
/// Moves an old single-slot download of this same url into the per-game folder
/// (keeps a half-done 3 GB download); any other legacy leftovers are deleted.
fn adopt_legacy_data(dest: &Path, data_url: &str) {
    let legacy = Path::new(LEGACY_TEMP_DATA);
    let note = sidecar(LEGACY_TEMP_DATA);
    if std::fs::read_to_string(&note).is_ok_and(|saved| saved == data_url) && !dest.exists() {
        for i in 0..download::PARALLEL_PARTS {
            let _ = std::fs::rename(download::part_path(legacy, i), download::part_path(dest, i));
        }
        let _ = std::fs::rename(&note, sidecar(&dest.to_string_lossy()));
    }
    discard_data_download(legacy);
}
fn discard_data_download(dest: &Path) {
    let _ = std::fs::remove_file(dest);
    let _ = std::fs::remove_file(sidecar(&dest.to_string_lossy()));
    download::remove_parts(dest);
    if let Some(dir) = dest.parent().filter(|d| d.starts_with(TEMP_DATA_DIR)) {
        let _ = std::fs::remove_dir(dir);
    }
}
/// Moves an unpacked tree into pspemu, renaming a GAME folder to the EBOOT's disc ID (as usagi-pkgj does).
fn move_into_pspemu(from: &Path, to: &Path, entry: &AppEntry) -> Result<()> {
    let games = from.join("PSP/GAME");
    if let Ok(folders) = std::fs::read_dir(&games) {
        for folder in folders.flatten() {
            let Some(disc_id) = pbp::read_disc_id(&folder.path().join("EBOOT.PBP")) else {
                continue;
            };
            // Path-safe IDs only: it comes from inside the downloaded file.
            let Some(id) = disc_id.get(..9).filter(|id| id.bytes().all(|b| b.is_ascii_alphanumeric())) else {
                continue;
            };
            let renamed = games.join(id);
            if renamed != folder.path() {
                std::fs::rename(folder.path(), renamed).context("couldn't name the game folder")?;
            }
        }
    }
    if !from.is_dir() {
        bail!("'{}' pkg had no game files", entry.name);
    }
    merge_into(from, to)
}
fn merge_into(from: &Path, to: &Path) -> Result<()> {
    crate::install::ensure_dir(to)?;
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        let target = to.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            merge_into(&entry.path(), &target)?;
        } else {
            if let Some(parent) = target.parent() {
                crate::install::ensure_dir(parent)?;
            }
            if target.exists() {
                let _ = std::fs::remove_file(&target);
            }
            if std::fs::rename(entry.path(), &target).is_err() {
                std::fs::copy(entry.path(), &target)
                    .with_context(|| format!("couldn't copy {}", target.display()))?;
                let _ = std::fs::remove_file(entry.path());
            }
        }
    }
    Ok(())
}
async fn download(
    url: &str,
    dest: &Path,
    tx: &watch::Sender<Progress>,
    cancel: &Arc<AtomicBool>,
) -> Result<()> {
    download_with(url, dest, tx, cancel, |received, total, elapsed_secs| {
        Progress::Downloading {
            received,
            total,
            elapsed_secs,
        }
    })
    .await
}
async fn download_with(
    url: &str,
    dest: &Path,
    tx: &watch::Sender<Progress>,
    cancel: &Arc<AtomicBool>,
    progress: fn(u64, Option<u64>, u32) -> Progress,
) -> Result<()> {
    claim_partial(dest, url);
    let started = std::time::Instant::now();
    let before = download::downloaded_len(dest);
    let result = download::fetch_file(url, dest, tx, progress, cancel).await;
    let bytes = download::downloaded_len(dest).saturating_sub(before);
    let secs = started.elapsed().as_secs_f64().max(0.001);
    log_file(&format!(
        "download {url}: {} in {secs:.0}s = {:.0} KB/s ({})",
        crate::data::cache_manager::format_bytes(bytes),
        bytes as f64 / 1024.0 / secs,
        if result.is_ok() { "ok" } else { "failed" },
    ));
    result
}
fn extract(
    archive: &Path,
    dest: &Path,
    cancel: &AtomicBool,
    on_progress: impl FnMut(u32, u32, u32, u32),
) -> Result<()> {
    let mut file = std::fs::File::open(archive).context("couldn't reopen the downloaded file")?;
    extract_from(&mut file, dest, cancel, &mut Vec::new(), on_progress)
}
/// Unpacks a zip read from `source` into `dest`, recording every file it
/// creates in `written` so a failed or rejected extract can be rolled back.
fn extract_from(
    source: &mut (impl std::io::Read + std::io::Seek),
    dest: &Path,
    cancel: &AtomicBool,
    written: &mut Vec<PathBuf>,
    mut on_progress: impl FnMut(u32, u32, u32, u32),
) -> Result<()> {
    match extract_streaming(source, dest, cancel, written, &mut on_progress) {
        Err(err) if err.downcast_ref::<zip::result::ZipError>().is_some_and(|e| matches!(e, zip::result::ZipError::UnsupportedArchive(_))) => {
            log_file(&format!("streaming extract unsupported ({err}), using the zip index"));
            source.seek(std::io::SeekFrom::Start(0))?;
        }
        other => return other,
    }
    extract_indexed(source, dest, cancel, written, on_progress)
}
/// Fills the `[size, compressed, offset]` a zip index left at 0xFFFFFFFF from its zip64 extra field,
/// which holds only those, in that order. False when one is missing.
fn read_zip64_extra(mut extra: &[u8], sizes: &mut [u64; 3]) -> bool {
    while let [id0, id1, len0, len1, rest @ ..] = extra {
        let len = u16::from_le_bytes([*len0, *len1]) as usize;
        let Some((field, next)) = rest.split_at_checked(len) else { return false };
        if u16::from_le_bytes([*id0, *id1]) == 1 {
            let mut values = field.chunks_exact(8).map(|b| u64::from_le_bytes(b.try_into().expect("8 bytes")));
            return sizes.iter_mut().filter(|v| **v == u32::MAX as u64).all(|v| values.next().map(|n| *v = n).is_some());
        }
        extra = next;
    }
    false
}
fn extract_streaming(
    source: &mut (impl std::io::Read + std::io::Seek),
    dest: &Path,
    cancel: &AtomicBool,
    written: &mut Vec<PathBuf>,
    on_progress: &mut impl FnMut(u32, u32, u32, u32),
) -> Result<()> {
    use std::io::{Read, SeekFrom, Write};
    struct Counted<'a, R>(R, &'a std::cell::Cell<u64>);
    impl<R: Read> Read for Counted<'_, R> {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            let n = self.0.read(buf)?;
            self.1.set(self.1.get() + n as u64);
            Ok(n)
        }
    }
    struct Entry {
        name: String,
        method: u16,
        crc: u32,
        compressed: u64,
        size: u64,
        offset: u64,
    }
    let unsupported = |why: &'static str| anyhow::Error::from(zip::result::ZipError::UnsupportedArchive(why));
    let u16_at = |b: &[u8], i: usize| u16::from_le_bytes([b[i], b[i + 1]]);
    let u32_at = |b: &[u8], i: usize| u32::from_le_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]]);
    const MB: u64 = 1024 * 1024;

    let total_bytes = source.seek(SeekFrom::End(0))?;
    let tail_len = total_bytes.min(64 * 1024 + 22);
    source.seek(SeekFrom::Start(total_bytes - tail_len))?;
    let mut tail = vec![0u8; tail_len as usize];
    source.read_exact(&mut tail)?;
    let eocd = (0..tail.len().saturating_sub(21))
        .rev()
        .find(|&i| u32_at(&tail, i) == 0x0605_4b50)
        .ok_or_else(|| anyhow::anyhow!("the download isn't a valid zip"))?;
    let (mut count, mut cd_size, mut cd_offset) =
        (u16_at(&tail, eocd + 10) as u64, u32_at(&tail, eocd + 12) as u64, u32_at(&tail, eocd + 16) as u64);
    if count == 0xFFFF || cd_size == u32::MAX as u64 || cd_offset == u32::MAX as u64 {
        // Zips past 4 GB (Left 4 Dead 2, report 578): the real values are in the zip64 end record,
        // which the locator just before the end record points to.
        let u64_at = |b: &[u8], i: usize| u32_at(b, i) as u64 | (u32_at(b, i + 4) as u64) << 32;
        let locator = eocd.checked_sub(20).filter(|&i| u32_at(&tail, i) == 0x0706_4b50).ok_or_else(|| unsupported("zip64"))?;
        let mut record = [0u8; 56];
        source.seek(SeekFrom::Start(u64_at(&tail, locator + 8)))?;
        source.read_exact(&mut record)?;
        if u32_at(&record, 0) != 0x0606_4b50 {
            return Err(unsupported("zip64"));
        }
        (count, cd_size, cd_offset) = (u64_at(&record, 32), u64_at(&record, 40), u64_at(&record, 48));
    }
    // The size comes from the file: a real index fits well under the cap, a damaged zip asks for gigabytes.
    if cd_offset.checked_add(cd_size).is_none_or(|end| end > total_bytes) || cd_size > 64 * MB {
        bail!("the zip index is corrupted");
    }
    source.seek(SeekFrom::Start(cd_offset))?;
    let mut cd = vec![0u8; cd_size as usize];
    source.read_exact(&mut cd)?;
    // From the index's own size: 46 bytes is the smallest entry, and `count` is unchecked.
    let mut entries = Vec::with_capacity((count as usize).min(cd.len() / 46));
    let mut at = 0;
    while at + 46 <= cd.len() && u32_at(&cd, at) == 0x0201_4b50 {
        let (name_len, extra_len, comment_len) = (u16_at(&cd, at + 28) as usize, u16_at(&cd, at + 30) as usize, u16_at(&cd, at + 32) as usize);
        let mut sizes = [at + 24, at + 20, at + 42].map(|i| u32_at(&cd, i) as u64);
        if u16_at(&cd, at + 8) & 1 != 0 {
            return Err(unsupported("encrypted entry"));
        }
        if sizes.contains(&(u32::MAX as u64)) {
            // Some zippers write zip64 sizes for big files that fit in 32 bits (RE4's data.pak, report 474).
            let extra = cd.get(at + 46 + name_len..at + 46 + name_len + extra_len).unwrap_or(&[]);
            if !read_zip64_extra(extra, &mut sizes) {
                return Err(unsupported("zip64 entry"));
            }
        }
        let [size, compressed, offset] = sizes;
        let name = cd.get(at + 46..at + 46 + name_len).ok_or_else(|| anyhow::anyhow!("the zip index is truncated"))?;
        let name = String::from_utf8_lossy(name).replace('\\', "/");
        entries.push(Entry {
            name,
            method: u16_at(&cd, at + 10),
            crc: u32_at(&cd, at + 16),
            compressed,
            size,
            offset,
        });
        at += 46 + name_len + extra_len + comment_len;
    }
    drop(cd);
    if entries.len() as u64 != count {
        return Err(unsupported("central directory doesn't match its entry count"));
    }
    if let Some(entry) = entries.iter().find(|e| e.method != 0 && e.method != 8) {
        log_file(&format!("zip entry {} uses compression method {}", entry.name, entry.method));
        return Err(unsupported("compression method other than store/deflate"));
    }
    entries.sort_by_key(|e| e.offset);
    let files = entries.iter().filter(|e| !e.name.ends_with('/')).count() as u32;
    let total = total_bytes.div_ceil(MB) as u32;
    // Before writing anything: OpenSK ran out of space 2 h into the extraction (report #752).
    if dest.starts_with("ux0:") {
        let outputs: Vec<(PathBuf, u64)> = entries.iter().map(|e| (dest.join(&e.name), e.size)).collect();
        check_extract_space(&outputs)?;
    }

    source.seek(SeekFrom::Start(0))?;
    let consumed = std::cell::Cell::new(0u64);
    let mut reader = std::io::BufReader::with_capacity(256 * 1024, Counted(&mut *source, &consumed));
    let mut pos = 0u64;
    let mut last_reported = std::time::Instant::now();
    let mut created_dirs = std::collections::HashSet::new();
    let mut file = 0u32;
    enum Chunk {
        Open(PathBuf),
        /// A pool buffer and how many of its bytes are data. The buffer keeps its full length,
        /// so recycling it never has to zero it again (that was ~250 KB of memset per small file).
        Data(Vec<u8>, usize),
    }
    const CHUNK_BUF_CAP: usize = 256 * 1024;
    const POOL_SLOTS: usize = 4;
    let (tx_free, rx_free) = std::sync::mpsc::sync_channel::<Vec<u8>>(POOL_SLOTS);
    for _ in 0..POOL_SLOTS {
        let _ = tx_free.send(vec![0u8; CHUNK_BUF_CAP]);
    }
    let (tx, rx) = std::sync::mpsc::sync_channel::<Chunk>(POOL_SLOTS);
    std::thread::scope(|scope| {
        let tx_recycle = tx_free;
        let writer = scope.spawn(move || -> Result<()> {
            let mut out = None;
            for chunk in rx {
                match chunk {
                    Chunk::Open(path) => {
                        out = create_zip_file(&path)?;
                    }
                    Chunk::Data(data, n) => {
                        if let Some(out) = out.as_mut() {
                            out.write_all(&data[..n])?;
                        }
                        let _ = tx_recycle.try_send(data);
                    }
                }
            }
            Ok(())
        });
        let read_result = (|| -> Result<()> {
            let mut spare: Option<Vec<u8>> = None;
            for entry in &entries {
                check_cancelled(cancel)?;
                let gap = entry.offset.checked_sub(pos).ok_or_else(|| unsupported("overlapping zip entries"))?;
                std::io::copy(&mut (&mut reader).take(gap), &mut std::io::sink())?;
                let mut header = [0u8; 30];
                reader.read_exact(&mut header)?;
                if u32_at(&header, 0) != 0x0403_4b50 {
                    bail!("the zip is corrupted (bad local header for {})", entry.name);
                }
                let skip = u16_at(&header, 26) as u64 + u16_at(&header, 28) as u64;
                std::io::copy(&mut (&mut reader).take(skip), &mut std::io::sink())?;
                pos = entry.offset + 30 + skip + entry.compressed;

                let relative = Path::new(&entry.name);
                if !relative.components().all(|c| {
                    matches!(c, std::path::Component::Normal(_) | std::path::Component::CurDir)
                }) {
                    bail!("the zip has an unsafe path: {}", entry.name);
                }
                let out_path = dest.join(relative);
                let mut raw = (&mut reader).take(entry.compressed);
                if entry.name.ends_with('/') {
                    std::io::copy(&mut raw, &mut std::io::sink())?;
                    if created_dirs.insert(out_path.clone()) {
                        ensure_zip_dir(&out_path)?;
                    }
                    continue;
                }
                if let Some(parent) = out_path.parent()
                    && !created_dirs.contains(parent)
                {
                    ensure_zip_dir(parent)?;
                    created_dirs.insert(parent.to_path_buf());
                }
                written.push(out_path.clone());
                file += 1;
                if tx.send(Chunk::Open(out_path)).is_err() {
                    return Ok(());
                }
                // `raw` is already buffered (a Take over the 256 KB BufReader): no second
                // BufReader per entry, which was an allocation and an extra copy per file.
                let mut data: Box<dyn Read + '_> = if entry.method == 8 {
                    Box::new(flate2::bufread::DeflateDecoder::new(&mut raw))
                } else {
                    Box::new(&mut raw)
                };
                let mut crc = crc32fast::Hasher::new();
                let mut size = 0u64;
                loop {
                    // Reuse the bounded 4-slot pool (1 MB cap) instead of allocating a new
                    // 256 KB zeroed Vec whenever the SD card writer falls behind.
                    let mut buf = match spare.take() {
                        Some(buf) => buf,
                        None => match rx_free.recv() {
                            Ok(buf) => buf,
                            Err(_) => return Ok(()),
                        },
                    };
                    let n = data.read(&mut buf)?;
                    if n == 0 {
                        spare = Some(buf);
                        break;
                    }
                    crc.update(&buf[..n]);
                    size += n as u64;
                    if size > entry.size {
                        bail!("the game data was corrupted ({} is larger than declared), please try again", entry.name);
                    }
                    if tx.send(Chunk::Data(buf, n)).is_err() {
                        return Ok(());
                    }
                    if last_reported.elapsed() >= std::time::Duration::from_millis(250) {
                        check_cancelled(cancel)?;
                        last_reported = std::time::Instant::now();
                        on_progress((consumed.get() / MB) as u32, total, file, files);
                    }
                }
                std::io::copy(&mut data, &mut std::io::sink())?;
                drop(data);
                // the decoder reads only what the deflate stream needs: skip any trailing
                // bytes of the entry so the next local header is where `pos` says
                std::io::copy(&mut raw, &mut std::io::sink())?;
                if size != entry.size || crc.finalize() != entry.crc {
                    bail!("the game data was corrupted ({} failed its crc check), please try again", entry.name);
                }
            }
            Ok(())
        })();
        drop(tx);
        let write_result = writer.join().map_err(|_| anyhow::anyhow!("the extract writer crashed"))?;
        read_result.and(write_result)
    })?;
    on_progress(total, total, files, files);
    Ok(())
}
fn extract_indexed(
    source: &mut (impl std::io::Read + std::io::Seek),
    dest: &Path,
    cancel: &AtomicBool,
    written: &mut Vec<PathBuf>,
    mut on_progress: impl FnMut(u32, u32, u32, u32),
) -> Result<()> {
    use std::io::{Read, Write};
    // ZIP preparation visits every local header and returns to the index, discarding
    // the buffer twice per entry; keep read-ahead small (large reads bypass it).
    let buffered = std::io::BufReader::with_capacity(4 * 1024, source);
    let mut zip = zip::ZipArchive::new(buffered).context("the download isn't a valid vpk (zip)")?;
    // Progress is in MB written, so a single 1 GB entry still moves the bar.
    const MB: u64 = 1024 * 1024;
    let total_bytes = zip.decompressed_size().unwrap_or(0) as u64;
    let total = total_bytes.div_ceil(MB) as u32;
    let mut done_bytes = 0u64;
    let mut last_reported = std::time::Instant::now();
    let mut created_dirs = std::collections::HashSet::new();
    let mut copy_buf = vec![0u8; 256 * 1024];
    let files = zip.len() as u32;
    for index in 0..zip.len() {
        check_cancelled(cancel)?;
        if last_reported.elapsed() >= std::time::Duration::from_millis(250) {
            last_reported = std::time::Instant::now();
            on_progress((done_bytes / MB) as u32, total, index as u32, files);
        }
        let mut entry = zip.by_index(index)?;
        let Some(relative) = entry.enclosed_name() else {
            continue;
        };
        let out_path: PathBuf = dest.join(relative);
        if entry.is_dir() {
            if created_dirs.insert(out_path.clone()) {
                ensure_zip_dir(&out_path)?;
            }
            continue;
        }
        if let Some(parent) = out_path.parent()
            && !created_dirs.contains(parent)
        {
            ensure_zip_dir(parent)?;
            created_dirs.insert(parent.to_path_buf());
        }
        let Some(mut out) = create_zip_file(&out_path)? else { continue };
        written.push(out_path.clone());
        loop {
            let n = entry.read(&mut copy_buf)?;
            if n == 0 {
                break;
            }
            out.write_all(&copy_buf[..n])?;
            done_bytes += n as u64;
            if last_reported.elapsed() >= std::time::Duration::from_millis(250) {
                check_cancelled(cancel)?;
                last_reported = std::time::Instant::now();
                on_progress((done_bytes / MB) as u32, total, index as u32, files);
            }
        }
    }
    on_progress(total, total, files, files);
    Ok(())
}
#[cfg(test)]
mod parts_extract_tests {
    use super::*;

    #[test]
    fn only_paths_past_the_vitas_folder_limit_are_skipped() {
        let einval = std::io::Error::from_raw_os_error(22);
        let deep = Path::new("ux0:data/implosion/assets/bin/Data/Managed/etc/mono/2.0/Browsers/Compat.browser");
        assert!(too_deep(deep, &einval));
        assert!(!too_deep(deep, &std::io::Error::from_raw_os_error(28)), "a full card must still fail");
        assert!(!too_deep(Path::new("ux0:data/implosion/assets/bin/Data/Managed/etc/mono/2.0/web.config"), &einval));
    }

    use md5::{Digest, Md5};
    use std::io::Write;

    struct CountedReader<R> {
        inner: R,
        bytes: u64,
    }

    impl<R: std::io::Read> std::io::Read for CountedReader<R> {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            let n = self.inner.read(buf)?;
            self.bytes += n as u64;
            Ok(n)
        }
    }

    impl<R: std::io::Seek> std::io::Seek for CountedReader<R> {
        fn seek(&mut self, pos: std::io::SeekFrom) -> std::io::Result<u64> {
            self.inner.seek(pos)
        }
    }

    #[test]
    fn remaining_hash_reports_progress_and_can_be_cancelled() {
        let bytes = vec![7u8; 2 * 1024 * 1024];
        let mut progress = Vec::new();
        let digest = download::HashingReader::new(std::io::Cursor::new(&bytes))
            .finish(|percent| { progress.push(percent); Ok(()) })
            .unwrap();
        assert_eq!(digest, format!("{:x}", Md5::digest(&bytes)));
        assert_eq!(progress.first(), Some(&0));
        assert!(progress.contains(&50));
        assert_eq!(progress.last(), Some(&100));
        let err = download::HashingReader::new(std::io::Cursor::new(&bytes))
            .finish(|_| Err(std::io::Error::other(CANCELLED_MESSAGE)))
            .unwrap_err();
        assert_eq!(err.to_string(), CANCELLED_MESSAGE);
    }

    #[test]
    fn extracts_and_hashes_a_zip_split_into_parts() {
        let root = std::env::temp_dir().join(format!("vf_parts_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let mut zip_bytes = Vec::new();
        {
            let mut w = zip::ZipWriter::new(std::io::Cursor::new(&mut zip_bytes));
            let opts = zip::write::SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Stored);
            for i in 0..40u32 {
                w.start_file(format!("game/f{i}.bin"), opts).unwrap();
                w.write_all(&vec![i as u8; 997 * (i as usize + 1)]).unwrap();
            }
            w.finish().unwrap();
        }
        let dest = root.join("tmp_data.zip");
        let chunk = zip_bytes.len() / download::PARALLEL_PARTS;
        for i in 0..download::PARALLEL_PARTS {
            let end = if i + 1 == download::PARALLEL_PARTS { zip_bytes.len() } else { (i + 1) * chunk };
            std::fs::write(download::part_path(&dest, i), &zip_bytes[i * chunk..end]).unwrap();
        }
        let out = root.join("out");
        let mut source = CountedReader { inner: download::PartsReader::open(&dest).unwrap(), bytes: 0 };
        let mut hashing = download::HashingReader::new(&mut source);
        let mut written = Vec::new();
        extract_from(&mut hashing, &out, &AtomicBool::new(false), &mut written, |_, _, _, _| {}).unwrap();
        // only the central directory may be left for finish() to re-read
        assert!(zip_bytes.len() as u64 - hashing.hashed < 8 * 1024, "hashed {}", hashing.hashed);
        assert_eq!(hashing.finish(|_| Ok(())).unwrap(), format!("{:x}", Md5::digest(&zip_bytes)));
        assert!(source.bytes < zip_bytes.len() as u64 * 3, "excessive ZIP reads: {} for {} bytes", source.bytes, zip_bytes.len());
        assert_eq!(written.len(), 40);
        assert_eq!(std::fs::read(out.join("game/f39.bin")).unwrap(), vec![39u8; 997 * 40]);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn streams_entries_whose_sizes_are_in_the_zip64_extra() {
        let out = std::env::temp_dir().join(format!("vf_z64_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&out);
        let mut zip = Vec::new();
        let mut w = zip::ZipWriter::new(std::io::Cursor::new(&mut zip));
        w.start_file("data.pak", zip::write::SimpleFileOptions::default()).unwrap();
        w.write_all(&vec![b'x'; 300_000]).unwrap();
        w.finish().unwrap();
        // Move the index entry's sizes to a zip64 extra, after an unrelated extra field.
        let cd = zip.windows(4).rposition(|b| b == b"PK\x01\x02").unwrap();
        let (packed, size) = (zip[cd + 20..cd + 24].to_vec(), zip[cd + 24..cd + 28].to_vec());
        zip[cd + 20..cd + 28].fill(0xFF);
        let old_extra = u16::from_le_bytes([zip[cd + 30], zip[cd + 31]]) as usize;
        let extra = [&[0x0A, 0, 2, 0, 9, 9, 1, 0, 16, 0][..], &size, &[0; 4], &packed, &[0; 4]].concat();
        zip[cd + 30..cd + 32].copy_from_slice(&(extra.len() as u16).to_le_bytes());
        let name_end = cd + 46 + "data.pak".len();
        zip.splice(name_end..name_end + old_extra, extra.iter().copied());
        let eocd = zip.windows(4).rposition(|b| b == b"PK\x05\x06").unwrap();
        zip[eocd + 12..eocd + 16].copy_from_slice(&((eocd - cd) as u32).to_le_bytes());
        let run = |zip: &[u8]| extract_streaming(&mut std::io::Cursor::new(zip), &out, &AtomicBool::new(false), &mut Vec::new(), &mut |_, _, _, _| {});
        run(&zip).unwrap();
        assert_eq!(std::fs::read(out.join("data.pak")).unwrap(), vec![b'x'; 300_000]);
        // Past 4 GB the end record is all 0xFF and the values are in a zip64 record before it.
        let _ = std::fs::remove_dir_all(&out);
        let mut big = zip[..eocd].to_vec();
        big.extend([&0x0606_4b50u32.to_le_bytes()[..], &44u64.to_le_bytes(), &[0; 12], &1u64.to_le_bytes(), &1u64.to_le_bytes()].concat());
        big.extend([((eocd - cd) as u64).to_le_bytes(), (cd as u64).to_le_bytes()].concat());
        big.extend([&0x0706_4b50u32.to_le_bytes()[..], &[0; 4], &(eocd as u64).to_le_bytes(), &[0; 4]].concat());
        big.extend([&0x0605_4b50u32.to_le_bytes()[..], &[0; 4], &[0xFF; 12], &[0; 2]].concat());
        run(&big).unwrap();
        assert_eq!(std::fs::read(out.join("data.pak")).unwrap(), vec![b'x'; 300_000]);
        big[eocd + 56] = 0; // no locator: left to the zip index
        assert!(run(&big).unwrap_err().to_string().contains("zip64"));
        zip[name_end + 6] = 7; // no zip64 field any more: left to the zip index
        assert!(run(&zip).unwrap_err().to_string().contains("zip64 entry"));
        let _ = std::fs::remove_dir_all(&out);
    }

    #[test]
    fn streams_deflated_entries_with_data_descriptors() {
        let out = std::env::temp_dir().join(format!("vf_dd_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&out);
        let body = vec![b'x'; 300_000];
        let mut deflated = flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::default());
        deflated.write_all(&body).unwrap();
        let deflated = deflated.finish().unwrap();
        let crc = crc32fast::hash(&body);
        let name = b"data/a.bin";
        let mut zip = Vec::new();
        let le16 = |v: &mut Vec<u8>, n: u16| v.extend_from_slice(&n.to_le_bytes());
        let le32 = |v: &mut Vec<u8>, n: u32| v.extend_from_slice(&n.to_le_bytes());
        le32(&mut zip, 0x0403_4b50);
        for n in [20, 1 << 3, 8, 0, 0] { le16(&mut zip, n); }
        for _ in 0..3 { le32(&mut zip, 0); }
        le16(&mut zip, name.len() as u16);
        le16(&mut zip, 0);
        zip.extend_from_slice(name);
        zip.extend_from_slice(&deflated);
        for n in [0x0807_4b50, crc, deflated.len() as u32, body.len() as u32] { le32(&mut zip, n); }
        let cd_offset = zip.len() as u32;
        le32(&mut zip, 0x0201_4b50);
        for n in [20, 20, 1 << 3, 8, 0, 0] { le16(&mut zip, n); }
        for n in [crc, deflated.len() as u32, body.len() as u32] { le32(&mut zip, n); }
        for n in [name.len() as u16, 0, 0, 0, 0] { le16(&mut zip, n); }
        le32(&mut zip, 0);
        le32(&mut zip, 0);
        zip.extend_from_slice(name);
        let cd_size = zip.len() as u32 - cd_offset;
        le32(&mut zip, 0x0605_4b50);
        for n in [0, 0, 1, 1] { le16(&mut zip, n); }
        le32(&mut zip, cd_size);
        le32(&mut zip, cd_offset);
        le16(&mut zip, 0);
        let mut hashing = download::HashingReader::new(std::io::Cursor::new(&zip));
        let mut written = Vec::new();
        extract_from(&mut hashing, &out, &AtomicBool::new(false), &mut written, |_, _, _, _| {}).unwrap();
        assert_eq!(hashing.finish(|_| Ok(())).unwrap(), format!("{:x}", Md5::digest(&zip)));
        assert_eq!(std::fs::read(out.join("data/a.bin")).unwrap(), body);
        let mut bad = zip.clone();
        bad[60] ^= 0xFF;
        assert!(extract_from(&mut std::io::Cursor::new(&bad), &out, &AtomicBool::new(false), &mut Vec::new(), |_, _, _, _| {}).is_err());
        let _ = std::fs::remove_dir_all(&out);
    }
}
#[cfg(test)]
mod self_update_tests {
    use super::apply_self_update;

    fn write(root: &std::path::Path, name: &str, body: &str) {
        let path = root.join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, body).unwrap();
    }

    #[test]
    fn copies_the_new_build_over_the_old_one() {
        let root = std::env::temp_dir().join(format!("vitaforge_self_{}", std::process::id()));
        let (stage, dest, backup) = (root.join("stage"), root.join("app"), root.join("bak"));
        write(&dest, "eboot.bin", "old");
        write(&dest, "sce_sys/param.sfo", "old");
        write(&dest, "keep.txt", "keep");
        write(&stage, "eboot.bin", "new");
        write(&stage, "sce_sys/param.sfo", "new");
        write(&stage, "sce_sys/livearea/contents/a.png", "art");
        apply_self_update(&stage, &dest, &backup).unwrap();
        assert_eq!(std::fs::read_to_string(dest.join("eboot.bin")).unwrap(), "new");
        assert_eq!(std::fs::read_to_string(dest.join("sce_sys/param.sfo")).unwrap(), "new");
        assert_eq!(std::fs::read_to_string(dest.join("keep.txt")).unwrap(), "keep");
        assert!(dest.join("sce_sys/livearea/contents/a.png").is_file());
        assert!(!backup.exists());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn restores_the_old_eboot_when_a_copy_fails() {
        let root = std::env::temp_dir().join(format!("vitaforge_self_fail_{}", std::process::id()));
        let (stage, dest, backup) = (root.join("stage"), root.join("app"), root.join("bak"));
        write(&dest, "eboot.bin", "old");
        write(&dest, "sce_sys/param.sfo", "old");
        write(&dest, "assets", "a file where the update wants a folder");
        write(&stage, "eboot.bin", "new");
        write(&stage, "sce_sys/param.sfo", "new");
        write(&stage, "assets/x.bin", "x");
        assert!(apply_self_update(&stage, &dest, &backup).is_err());
        assert_eq!(std::fs::read_to_string(dest.join("eboot.bin")).unwrap(), "old");
        let _ = std::fs::remove_dir_all(&root);
    }
}
#[cfg(test)]
mod progress_tests {
    use super::Progress;

    #[test]
    fn extraction_needs_room_only_for_what_it_adds() {
        let old = std::env::temp_dir().join(format!("vf_room_{}", std::process::id()));
        std::fs::write(&old, [0u8; 40]).unwrap();
        use super::extract_shortfall;
        let files = [(old.clone(), 50), (old.with_extension("new"), 100)];
        assert_eq!(extract_shortfall(&files, 150), None);
        assert_eq!(extract_shortfall(&files, 110), None, "the replaced file gives 40 back");
        assert_eq!(extract_shortfall(&files, 109), Some((110, 109)));
        std::fs::remove_file(&old).unwrap();
    }

    #[test]
    fn failures_the_user_can_fix_say_how() {
        use crate::app::i18n::Language::Spanish;
        let label = |err: &str| Progress::Failed(err.to_owned()).label_for(Spanish);
        assert!(label("client error (Connect): invalid peer certificate: certificate not valid yet: verification time 1420066971").contains("fecha"));
        assert!(label("couldn't write x: No space left on device (os error 28)").contains("llena"));
        assert!(label("dns error: dns lookup for archive.org failed: 0x804101e6").contains("DNS"));
        assert_eq!(label("download server returned 404 Not Found"), "Error: download server returned 404 Not Found");
    }

    #[test]
    fn fraction_tracks_transfers_and_extraction() {
        let down = Progress::Downloading { received: 25, total: Some(100), elapsed_secs: 1 };
        assert_eq!(down.fraction(), Some(0.25));
        let unknown = Progress::Downloading { received: 25, total: None, elapsed_secs: 1 };
        assert_eq!(unknown.fraction(), None);
        assert_eq!(Progress::Extracting { done: 1, total: 4, file: 0, files: 0 }.fraction(), Some(0.25));
        assert_eq!(Progress::Installing { elapsed_secs: 3 }.fraction(), None);
        assert_eq!(Progress::Done.fraction(), Some(1.0));
        assert_eq!(Progress::DataQueued.fraction(), Some(1.0));
        assert!(Progress::DataQueued.is_finished());
        assert_eq!(Progress::DataQueued.label_for(crate::app::i18n::Language::Spanish), "App instalada — datos del juego en cola en segundo plano");
        assert_eq!(Progress::VerificationComplete.fraction(), None);
        assert!(!Progress::VerificationComplete.is_finished());
        assert_eq!(Progress::VerificationComplete.label_for(crate::app::i18n::Language::Spanish), "Verificación completada · esperando al instalador…");
        assert_eq!(Progress::Finishing { step: "Verifying", percent: 40 }.fraction(), Some(0.4));
        assert_eq!(Progress::Finishing { step: "Verifying", percent: 120 }.fraction(), Some(1.0));
        assert_eq!(Progress::Finishing { step: "Verifying", percent: 40 }.label_for(crate::app::i18n::Language::Spanish), "Verificando archivo · 40%");
    }
}
#[cfg(test)]
mod tests {
    #[test]
    fn uploaded_logs_hold_the_whole_file_and_cut_tails_at_a_line() {
        let root = std::env::temp_dir().join(format!("vf-logs-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let (log, panic) = (root.join("vitaforge.log"), root.join("panic.log"));
        let line = "2026-12-19 00:00:00 [LOG] something happened while installing\n";
        std::fs::write(&log, line.repeat(5000)).unwrap();
        let worker = root.join("worker.log");
        let written = |log: &std::path::Path| {
            let mut out = Vec::new();
            crate::install::write_logs(&mut out, log, &[("panic.log", &panic), ("worker.log", &worker)]);
            String::from_utf8(out).unwrap()
        };
        assert_eq!(written(&log), format!("== vitaforge.log ==\n{}", line.repeat(5000)));
        std::fs::write(&panic, "boom\n").unwrap();
        assert!(written(&log).ends_with("== panic.log ==\nboom\n"));
        std::fs::write(&worker, "t=1 zipx: create failed 0x80010024\n").unwrap();
        assert!(written(&log).ends_with("== panic.log ==\nboom\n\n== worker.log ==\nt=1 zipx: create failed 0x80010024\n"));
        assert!(written(&root.join("absent.log")).starts_with("== vitaforge.log ==\n(missing)\n"));
        let mut tail = Vec::new();
        crate::install::copy_tail(&log, 100, &mut tail).unwrap();
        assert!(tail.starts_with(b"2026-12-19") && tail.len() < 100);
        // what goes on the wire is gzip of the same text
        use std::io::Read;
        let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        crate::install::write_logs(&mut gz, &log, &[("panic.log", &panic), ("worker.log", &worker)]);
        let mut unpacked = String::new();
        flate2::read::GzDecoder::new(&gz.finish().unwrap()[..]).read_to_string(&mut unpacked).unwrap();
        assert_eq!(unpacked, written(&log));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_discarded_dir_is_gone_at_once_and_trashed_in_the_background() {
        let root = std::env::temp_dir().join(format!("vf-discard-{}", std::process::id()));
        let (dir, trash) = (root.join("data_stage"), root.join("trash"));
        std::fs::create_dir_all(dir.join("a/b")).unwrap();
        std::fs::write(dir.join("a/b/f.bin"), b"x").unwrap();
        let worker = crate::install::discard_dir_into(&dir, &trash).expect("trash thread");
        assert!(!dir.exists());
        worker.join().unwrap();
        assert!(!trash.exists());
        assert!(crate::install::discard_dir_into(&dir, &trash).is_none());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_github_release_never_replaces_a_newer_catalog_build() {
        let release = |tag: &str| Some(crate::install::github::LatestRelease { vpk_url: format!("gh/{tag}"), tag: tag.into() });
        // the GreenVita case: the catalog is on a beta, GitHub's "latest" skips it
        assert_eq!(crate::install::release_url("cat/beta8", "0.3.10-beta.8", release("v0.3.9")), "cat/beta8");
        assert_eq!(crate::install::release_url("cat/1.0", "1.0", release("v1.0")), "cat/1.0");
        assert_eq!(crate::install::release_url("cat/1.0", "1.0", release("v1.1")), "gh/v1.1");
        assert_eq!(crate::install::release_url("", "1.0", release("v0.9")), "gh/v0.9");
        assert_eq!(crate::install::release_url("cat/1.0", "1.0", None), "cat/1.0");
    }

    #[test]
    fn vpk_links_are_told_from_pkgs() {
        assert!(crate::install::is_vpk_url("https://cdn.x/a/PCSF00092.vpk"));
        assert!(crate::install::is_vpk_url("https://cdn.x/a/B.VPK?sig=1"));
        assert!(!crate::install::is_vpk_url("http://zeus.dl.playstation.net/cdn/x/y.pkg"));
    }

    #[test]
    fn an_update_skips_data_unless_it_lives_in_the_app_folder() {
        let tid = "PCSE00001";
        assert!(crate::install::skip_data_on_update(true, true, std::path::Path::new("ux0:data/game"), tid));
        assert!(!crate::install::skip_data_on_update(true, true, std::path::Path::new("ux0:app/PCSE00001/data"), tid));
        assert!(!crate::install::skip_data_on_update(false, true, std::path::Path::new("ux0:data/game"), tid));
        // data deleted by hand (or never finished): the install brings it back
        assert!(!crate::install::skip_data_on_update(true, false, std::path::Path::new("ux0:data/game"), tid));
    }

    use super::{
        check_free_space, parse_plugin_plan, required_bytes, separate_downloads, sanitize_data_dest, transfer_detail,
        validated_tai_path,
    };
    #[test]
    fn shows_percent_and_eta_once_there_is_history() {
        assert_eq!(transfer_detail(5 * 1024 * 1024, Some(10 * 1024 * 1024), 10), "50% · 5.0/10.0 MiB · 0.50 MiB/s · ~0:10 left");
    }
    #[test]
    fn holds_back_the_eta_until_the_sample_is_meaningful() {
        assert_eq!(transfer_detail(10, Some(100), 0), "10% · 0.0/0.0 MiB");
        assert_eq!(transfer_detail(0, Some(100), 5), "0% · 0.0/0.0 MiB");
        assert_eq!(transfer_detail(100, Some(100), 5), "100% · 0.0/0.0 MiB · 0.00 MiB/s");
    }
    #[test]
    fn falls_back_to_size_and_elapsed_without_a_content_length() {
        assert_eq!(transfer_detail(2 * 1024 * 1024, None, 65), "2.0 MiB · 0.03 MiB/s");
        assert_eq!(transfer_detail(0, Some(0), 3), "0.0 MiB");
    }
    #[test]
    fn accepts_allowed_roots() {
        assert!(sanitize_data_dest("ux0:data/SOMEGAME").is_ok());
        assert!(sanitize_data_dest("ur0:data/SOMEGAME").is_ok());
        assert!(sanitize_data_dest("uma0:data/SOMEGAME").is_ok());
    }
    #[test]
    fn detects_data_inside_the_app_dir() {
        let p = |s| super::data_in_app_dir(std::path::Path::new(s), "PCSB00001");
        assert!(p("ux0:app/PCSB00001"));
        assert!(p("ux0:app/pcsb00001/assets"));
        assert!(p("uma0:app/PCSB00001/x"));
        assert!(!p("ux0:app/PCSB000010"));
        assert!(!p("ux0:app/OTHER0001"));
        assert!(!p("ux0:data/PCSB00001"));
        assert!(!super::data_in_app_dir(std::path::Path::new("ux0:app/"), ""));
    }
    #[test]
    fn rejects_missing_volume_root() {
        assert!(sanitize_data_dest("data/SOMEGAME").is_err());
        assert!(sanitize_data_dest("/etc/passwd").is_err());
        assert!(sanitize_data_dest("").is_err());
    }
    #[test]
    fn rejects_path_traversal() {
        assert!(sanitize_data_dest("ux0:data/../app").is_err());
        assert!(sanitize_data_dest("ux0:data/SOMEGAME/../../app").is_err());
    }
    #[test]
    fn required_space_accounts_for_download_and_extraction() {
        assert_eq!(required_bytes(100, 0), 200);
        assert_eq!(required_bytes(100, 400), 200 + 900 + 64 * 1024 * 1024);
        assert_eq!(required_bytes(0, 0), 0);
        assert_eq!(required_bytes(u64::MAX, 1), u64::MAX);
    }
    #[test]
    fn skips_space_check_when_sizes_or_storage_are_unknown() {
        assert!(check_free_space(0, 0, Some((100, 100))).is_ok());
        assert!(check_free_space(100, 50, None).is_ok());
    }
    #[test]
    fn compares_required_space_with_available_space() {
        assert!(check_free_space(150, 0, Some((700, 1_000))).is_ok());
        let error = check_free_space(150, 0, Some((701, 1_000))).unwrap_err();
        assert_eq!(
            error.to_string(),
            "not enough free space: 300 B required, 299 B available"
        );
    }
    #[test]
    fn multi_module_plan_keeps_each_file_once() {
        let plan = parse_plugin_plan(
            "ur0:tai/",
            "*KERNEL\n*main\n*NPXS10015",
            "ur0:tai/wifiturbo_kernel.skprx\nur0:tai/wifiturbo.suprx\nur0:tai/wifiturbo.suprx",
        )
        .unwrap()
        .unwrap();
        assert_eq!(plan.binaries.len(), 2);
        assert_eq!(plan.lines.len(), 3);
        assert!(parse_plugin_plan("ur0:tai/", "*KERNEL\n*main", "ur0:tai/wifiturbo.suprx").is_err());
    }
    #[test]
    fn plugins_without_taihen_data_are_saved_for_manual_install() {
        let mut entry: crate::data::AppEntry = serde_json::from_value(serde_json::json!({
            "id": "kuio-vdb", "titleid": "X", "name": "kuio", "author": "", "description": "", "category": "plugin",
            "icon_url": null, "download_url": "https://www.rinnegatamante.eu/vitadb/get_hb_url.php?id=245",
            "version": "1", "size_bytes": 0, "downloads": 0, "rating": 0.0, "updated_at": "",
        }))
        .unwrap();
        entry.platform = crate::data::Platform::Plugin;
        assert!(super::manual_only(&entry));
        let missing = std::env::temp_dir().join("vitaforge-no-such-download");
        assert_eq!(super::manual_file_name(&entry, &missing), "kuio-vdb.prx", "a .php link gives no file name");
        entry.download_url = "https://github.com/Avellea/mikuar/releases/download/1.1/mikuar.suprx".into();
        assert_eq!(super::manual_file_name(&entry, &missing), "mikuar.suprx");
        entry.plugin_install_path = Some("ur0:tai/".into());
        entry.plugin_config_section = Some("*main".into());
        entry.plugin_config_line = Some("ur0:tai/mikuar.suprx".into());
        assert!(!super::manual_only(&entry));
    }
    #[test]
    fn vpk_plugins_install_through_their_app() {
        let mut entry: crate::data::AppEntry = serde_json::from_value(serde_json::json!({
            "id": "yamt", "titleid": "YAMT", "name": "YAMT", "author": "", "description": "", "category": "plugin",
            "icon_url": null, "download_url": "https://github.com/SKGleba/yamt-vita/releases/download/v4.0/yamt.vpk",
            "version": "v4.0", "size_bytes": 0, "downloads": 0, "rating": 0.0, "updated_at": "",
        }))
        .unwrap();
        entry.platform = crate::data::Platform::Plugin;
        assert!(super::installs_through_app(&entry));
        entry.download_url = "https://e.x/yamt.skprx".into();
        assert!(!super::installs_through_app(&entry));
    }
    #[test]
    fn multi_module_plugins_download_each_file() {
        let plan = parse_plugin_plan("ur0:tai/", "*ALL\n*KERNEL", "ur0:tai/vsh.suprx\nur0:tai/kuio.skprx").unwrap().unwrap();
        let mut entry: crate::data::AppEntry = serde_json::from_value(serde_json::json!({
            "id": "vsh", "titleid": "VSH", "name": "vsh", "author": "", "description": "", "category": "plugin",
            "icon_url": null, "download_url": "", "version": "1", "size_bytes": 0, "downloads": 0, "rating": 0.0, "updated_at": "",
        }))
        .unwrap();
        entry.plugin_meta = Some(Box::new(crate::data::PluginMeta {
            downloads: vec![
                ("ur0:tai/kuio.skprx".into(), "https://e.x/kuio.skprx".into()),
                ("ur0:tai/vsh.suprx".into(), "https://e.x/vsh.suprx".into()),
            ],
            ..Default::default()
        }));
        assert_eq!(separate_downloads(&entry, &plan).unwrap(), ["https://e.x/vsh.suprx", "https://e.x/kuio.skprx"]);
        entry.plugin_meta.as_mut().unwrap().downloads.pop();
        assert!(separate_downloads(&entry, &plan).is_none(), "one URL is the zip/single-file path");
    }
    #[test]
    fn plugin_lines_are_limited_to_taihen_modules() {
        assert!(validated_tai_path("ur0:tai/foo.skprx").is_ok());
        assert!(validated_tai_path("ux0:tai/foo.suprx").is_ok());
        assert!(validated_tai_path("ur0:tai/../evil.skprx").is_err());
        assert!(validated_tai_path("ur0:tai/foo.txt").is_err());
    }
}

#[cfg(test)]
mod deferred_data_tests {
    use super::*;
    use md5::{Digest, Md5};
    use std::io::Write;

    struct Fixture {
        root: PathBuf,
        zip: Vec<u8>,
    }

    impl Fixture {
        /// A 4-part game-data zip under a private temp dir, as the downloader leaves it.
        fn new(tag: &str) -> Self {
            let root = std::env::temp_dir().join(format!("vf_defer_{tag}_{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&root);
            std::fs::create_dir_all(&root).unwrap();
            let mut zip = Vec::new();
            {
                let mut w = zip::ZipWriter::new(std::io::Cursor::new(&mut zip));
                let opts = zip::write::SimpleFileOptions::default()
                    .compression_method(zip::CompressionMethod::Stored);
                for i in 0..6u8 {
                    w.start_file(format!("assets/f{i}.bin"), opts).unwrap();
                    w.write_all(&vec![i; 4096 * (i as usize + 1)]).unwrap();
                }
                w.finish().unwrap();
            }
            let fx = Fixture { root, zip };
            let dest = fx.dest();
            let chunk = fx.zip.len() / download::PARALLEL_PARTS;
            for i in 0..download::PARALLEL_PARTS {
                let end = if i + 1 == download::PARALLEL_PARTS { fx.zip.len() } else { (i + 1) * chunk };
                std::fs::write(download::part_path(&dest, i), &fx.zip[i * chunk..end]).unwrap();
            }
            fx
        }
        fn dest(&self) -> PathBuf {
            self.root.join("data.zip")
        }
        fn app(&self) -> PathBuf {
            self.root.join("app/PCSB00001")
        }
        fn md5(&self) -> String {
            format!("{:x}", Md5::digest(&self.zip))
        }
        fn zip_left(&self) -> bool {
            self.dest().exists()
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }

    fn channel() -> (watch::Sender<Progress>, Arc<AtomicBool>) {
        (watch::channel(Progress::Resolving).0, Arc::new(AtomicBool::new(false)))
    }

    #[test]
    fn app_dir_detection_covers_every_shape() {
        let id = "PCSB00001";
        let hit = |s: &str| data_in_app_dir(Path::new(s), id);
        for yes in ["ux0:app/PCSB00001", "ux0:app/PCSB00001/", "ux0:app/PCSB00001/a/b", "ur0:app/PCSB00001/x", "uma0:app/PCSB00001", "ux0:app/pcsb00001/x"] {
            assert!(hit(yes), "{yes}");
        }
        for no in ["ux0:app/PCSB000010", "ux0:app/PCSB00001x/a", "ux0:app/OTHER0001", "ux0:data/PCSB00001", "ux0:data", "ux0:app", "ux0:pspemu/app/PCSB00001"] {
            assert!(!hit(no), "{no}");
        }
        assert!(data_in_app_dir(Path::new("ux0:app/pcsb00001"), "pcsb00001"));
        assert!(!data_in_app_dir(Path::new("ux0:app/"), ""));
    }

    #[test]
    fn wipes_previous_install_only_when_data_is_outside_the_app_dir() {
        assert_eq!(
            app_dirs_to_clear("PCSB00001", false),
            ["ux0:app/PCSB00001", "ur0:app/PCSB00001", "uma0:app/PCSB00001"]
        );
        assert!(app_dirs_to_clear("PCSB00001", true).is_empty());
        assert!(app_dirs_to_clear("", false).is_empty());
        assert!(app_dirs_to_clear("", true).is_empty());
    }

    #[tokio::test]
    async fn extracts_and_verifies_then_drops_the_download() {
        let fx = Fixture::new("ok");
        let (tx, cancel) = channel();
        spawn_data_extract(&fx.dest(), &fx.app(), Some(fx.md5()), &tx, &cancel).await.unwrap().unwrap();
        assert_eq!(std::fs::read(fx.app().join("assets/f5.bin")).unwrap(), vec![5u8; 4096 * 6]);
        assert!(!fx.zip_left());
        assert!(!download::part_path(&fx.dest(), 1).exists());
    }

    #[tokio::test]
    async fn extracts_without_a_digest() {
        let fx = Fixture::new("nomd5");
        let (tx, cancel) = channel();
        spawn_data_extract(&fx.dest(), &fx.app(), None, &tx, &cancel).await.unwrap().unwrap();
        assert!(fx.app().join("assets/f0.bin").exists());
    }

    #[tokio::test]
    async fn md5_mismatch_rolls_back_written_files_and_drops_the_corrupt_zip() {
        let fx = Fixture::new("badmd5");
        let (tx, cancel) = channel();
        let err = spawn_data_extract(&fx.dest(), &fx.app(), Some("0".repeat(32)), &tx, &cancel)
            .await.unwrap().unwrap_err();
        assert!(err.to_string().contains("md5 mismatch"), "{err}");
        assert!(!fx.app().join("assets/f0.bin").exists());
        assert!(!fx.zip_left());
    }

    #[tokio::test]
    async fn cancel_rolls_back_but_keeps_the_download_for_resume() {
        let fx = Fixture::new("cancel");
        let (tx, cancel) = channel();
        cancel.store(true, Ordering::Relaxed);
        let err = spawn_data_extract(&fx.dest(), &fx.app(), Some(fx.md5()), &tx, &cancel)
            .await.unwrap().unwrap_err();
        assert_eq!(err.to_string(), CANCELLED_MESSAGE);
        assert!(!fx.app().join("assets/f0.bin").exists());
        assert!(fx.zip_left());
    }

    #[tokio::test]
    async fn missing_download_is_reported() {
        let fx = Fixture::new("missing");
        let (tx, cancel) = channel();
        std::fs::remove_file(fx.dest()).unwrap();
        let err = spawn_data_extract(&fx.dest(), &fx.app(), None, &tx, &cancel)
            .await.unwrap().unwrap_err();
        assert!(err.to_string().contains("couldn't reopen the downloaded game data"), "{err}");
    }

    #[tokio::test]
    async fn extraction_keeps_files_that_are_not_in_the_archive() {
        let fx = Fixture::new("keep");
        let (tx, cancel) = channel();
        std::fs::create_dir_all(fx.app().join("savedata")).unwrap();
        std::fs::write(fx.app().join("savedata/slot1.sav"), b"progress").unwrap();
        spawn_data_extract(&fx.dest(), &fx.app(), Some(fx.md5()), &tx, &cancel).await.unwrap().unwrap();
        assert_eq!(std::fs::read(fx.app().join("savedata/slot1.sav")).unwrap(), b"progress");
        assert!(fx.app().join("assets/f0.bin").exists());
    }

    #[tokio::test]
    async fn after_promote_lands_data_inside_the_promoted_app_dir() {
        let fx = Fixture::new("promoted");
        let (tx, cancel) = channel();
        // the promoter has already put the app here
        std::fs::create_dir_all(fx.app()).unwrap();
        std::fs::write(fx.app().join("eboot.bin"), b"vpk").unwrap();
        extract_after_promote(&fx.dest(), &fx.app(), Some(fx.md5()), &tx, &cancel).await.unwrap();
        assert_eq!(std::fs::read(fx.app().join("eboot.bin")).unwrap(), b"vpk");
        assert!(fx.app().join("assets/f3.bin").exists());
    }

    #[tokio::test]
    async fn after_promote_failure_says_the_app_is_installed() {
        let fx = Fixture::new("fail");
        let (tx, cancel) = channel();
        let err = extract_after_promote(&fx.dest(), &fx.app(), Some("0".repeat(32)), &tx, &cancel)
            .await.unwrap_err();
        assert!(err.to_string().starts_with("the app installed but its game data failed to extract"), "{err}");
        assert!(!fx.app().join("assets/f0.bin").exists());
    }

    #[tokio::test]
    async fn after_promote_cancel_is_not_wrapped() {
        let fx = Fixture::new("pcancel");
        let (tx, cancel) = channel();
        cancel.store(true, Ordering::Relaxed);
        let err = extract_after_promote(&fx.dest(), &fx.app(), None, &tx, &cancel).await.unwrap_err();
        assert_eq!(err.to_string(), CANCELLED_MESSAGE);
    }

    #[test]
    fn a_refused_mkdir_only_fails_when_the_folder_is_missing() {
        let denied = || Err(std::io::Error::from(std::io::ErrorKind::PermissionDenied));
        let dir = std::env::temp_dir();
        assert!(super::accept_existing(&dir, denied()).is_ok());
        assert!(super::accept_existing(&dir.join("vitaforge-not-there"), denied()).is_err());
    }

    #[test]
    fn extract_streaming_normalizes_backslashes_and_rejects_traversal() {
        use std::io::Write;
        let dir = std::env::temp_dir().join(format!("vitaforge-bslash-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let good_zip = dir.join("good.zip");
        {
            let mut z = zip::ZipWriter::new(std::fs::File::create(&good_zip).unwrap());
            let opts = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
            z.add_directory("dir\\sub\\", opts).unwrap();
            z.start_file("dir\\sub\\hello.txt", opts).unwrap();
            z.write_all(b"world").unwrap();
            z.start_file("./root.txt", opts).unwrap();
            z.write_all(b"ok").unwrap();
            z.finish().unwrap();
        }
        let out = dir.join("out");
        std::fs::create_dir_all(&out).unwrap();
        let cancel = AtomicBool::new(false);
        let mut written = Vec::new();
        let mut noop = |_, _, _, _| {};
        let mut src = std::fs::File::open(&good_zip).unwrap();
        extract_streaming(&mut src, &out, &cancel, &mut written, &mut noop).unwrap();
        assert_eq!(std::fs::read(out.join("dir/sub/hello.txt")).unwrap(), b"world");
        assert_eq!(std::fs::read(out.join("root.txt")).unwrap(), b"ok");

        let bad_zip = dir.join("bad.zip");
        {
            let mut z = zip::ZipWriter::new(std::fs::File::create(&bad_zip).unwrap());
            let opts = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
            z.start_file("..\\evil.txt", opts).unwrap();
            z.write_all(b"nope").unwrap();
            z.finish().unwrap();
        }
        let mut src = std::fs::File::open(&bad_zip).unwrap();
        let err = extract_streaming(&mut src, &out, &cancel, &mut written, &mut noop)
            .unwrap_err();
        assert!(err.to_string().contains("unsafe path"), "{err}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
