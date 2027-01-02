use crate::data::{AppEntry, Platform};
use md5::{Digest, Md5};
use std::collections::HashMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
const APP_ROOTS: &[&str] = &["ux0:app", "ur0:app", "uma0:app"];
const PSP_ROOTS: &[&str] = &["ux0:pspemu/PSP/GAME", "uma0:pspemu/PSP/GAME", "ur0:pspemu/PSP/GAME"];
const META_ROOTS: &[&str] = &["ux0:appmeta", "ur0:appmeta"];
const WORK_DIR: &str = "ux0:data/vitaforge";
const HASH_CACHE_DIR: &str = "ux0:data/vitaforge/hashes";
const SCAN_LOG: &str = "ux0:data/vitaforge/scan.log";
pub(super) const HASH_LEN: usize = 32;
const RESCAN_INTERVAL: Duration = Duration::from_secs(60);
const INSTALLED_CACHE_FILE: &str = "ux0:data/vitaforge/installed_cache.json";
const PLUGIN_KEY_PREFIX: &str = "PLUGIN-";
const THEME_KEY_PREFIX: &str = "THEME-";
const HASH_CHUNK: usize = 64 * 1024;
const HASH_BATCH: usize = 8;
const HASH_GAP: Duration = Duration::from_millis(15);
const FIRST_SCAN_HASH_GAP: Duration = Duration::from_millis(40);
struct Wanted {
    key: String,
    folder: String,
    psp: bool,
    hash: String,
    hash2: String,
    catalog_version: String,
}
impl Wanted {
    fn from_entry(entry: &AppEntry) -> Option<Self> {
        if matches!(entry.platform, Platform::Plugin | Platform::Theme) {
            return None;
        }
        let psp = matches!(
            entry.platform,
            Platform::Psp | Platform::NpsPsp | Platform::NpsPsx
        );
        let folder = if psp {
            entry.id.trim().to_owned()
        } else {
            key_of(&entry.titleid)
        };
        if folder.is_empty() {
            return None;
        }
        Some(Self {
            key: index_key(entry),
            folder,
            psp,
            hash: entry.hash.clone(),
            hash2: entry.hash2.clone(),
            catalog_version: entry.version.clone(),
        })
    }
    fn roots(&self) -> &'static [&'static str] {
        if self.psp { PSP_ROOTS } else { APP_ROOTS }
    }
    fn markers(&self) -> &'static [&'static str] {
        if self.psp {
            &["hash.vdb", "EBOOT.PBP", "eboot.pbp"]
        } else {
            &["hash.vdb", "eboot.bin", "sce_sys/param.sfo"]
        }
    }
}
pub fn index_key(entry: &AppEntry) -> String {
    if entry.platform == Platform::Theme {
        return format!("{THEME_KEY_PREFIX}{}", entry.id.trim());
    }
    if entry.platform == Platform::Plugin {
        // Plugins have no app folder; their state comes from the plugin registry.
        return format!("{PLUGIN_KEY_PREFIX}{}", entry.id.trim());
    }
    if matches!(
        entry.platform,
        Platform::Psp | Platform::NpsPsp | Platform::NpsPsx
    ) {
        format!("PSP-{}", entry.id.trim())
    } else {
        key_of(&entry.titleid)
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InstallState {
    Absent,
    Outdated,
    Installed,
}
#[derive(Debug, Clone, Default)]
pub struct InstalledVersionInfo {
    pub app_ver: Option<String>,
    pub installed_at: Option<String>, // "YYYY-MM-DD", formatted here so the UI stays date-library-free
}
fn installed_at(titleid: &str) -> Option<String> {
    let modified = std::fs::metadata(hash_file_path(titleid))
        .ok()?
        .modified()
        .ok()?;
    let secs = modified
        .duration_since(std::time::SystemTime::UNIX_EPOCH)
        .ok()?
        .as_secs();
    Some(format_ymd(secs))
}
pub(crate) fn format_ymd(unix_secs: u64) -> String {
    let days = (unix_secs / 86_400) as i64;
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    format!("{y:04}-{m:02}-{d:02}")
}
#[derive(Clone)]
pub struct InstalledIndex {
    generation: Arc<std::sync::atomic::AtomicU64>,
    states: Arc<Mutex<HashMap<String, InstallState>>>,
    scanned_at: Arc<Mutex<Option<Instant>>>,
    scanning: Arc<AtomicBool>,
    summary: Arc<Mutex<String>>,
    version_cache: Arc<Mutex<HashMap<String, InstalledVersionInfo>>>,
    counts: Arc<Mutex<(usize, usize)>>,
    /// A forced rescan asked for while one was running (the live catalog arriving during the
    /// first scan of the cached one): store only lightweight `Wanted` + themes, never 8k full entries.
    pending: Arc<Mutex<Option<(Vec<Wanted>, Vec<AppEntry>)>>>,
}
fn count_states(states: &HashMap<String, InstallState>) -> (usize, usize) {
    let mut installed = 0;
    let mut outdated = 0;
    for state in states.values() {
        match state {
            InstallState::Installed => installed += 1,
            InstallState::Outdated => outdated += 1,
            InstallState::Absent => {}
        }
    }
    (installed + outdated, outdated)
}
fn load_installed_cache() -> HashMap<String, InstallState> {
    let mut map = HashMap::new();
    let Ok(content) = std::fs::read_to_string(INSTALLED_CACHE_FILE) else {
        return map;
    };
    for line in content.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        if let Some((key, val)) = line.split_once('=') {
            let state = match val {
                "installed" => InstallState::Installed,
                "outdated" => InstallState::Outdated,
                _ => continue,
            };
            map.insert(key.to_string(), state);
        }
    }
    map
}
fn save_installed_cache(states: &HashMap<String, InstallState>) {
    let _ = std::fs::create_dir_all(WORK_DIR);
    let mut lines = Vec::new();
    for (k, v) in states {
        let val_str = match v {
            InstallState::Installed => "installed",
            InstallState::Outdated => "outdated",
            InstallState::Absent => continue,
        };
        lines.push(format!("{k}={val_str}"));
    }
    // written off the caller's (often the UI) thread: a ux0 write stalled frames (poll_tai 130-200 ms)
    // shortcut: two quick saves may land out of order; the next scan rewrites it anyway
    let body = lines.join("\n");
    if std::thread::Builder::new().name("installed-cache".into()).spawn(move || {
        let _ = std::fs::write(INSTALLED_CACHE_FILE, body);
    }).is_err() {
        // no thread: skip; the cache is only a startup hint
    }
}
impl InstalledIndex {
    pub fn new() -> Self {
        let cached_states = load_installed_cache();
        let summary_text = if cached_states.is_empty() {
            concat!("b", env!("BUILD_STAMP"), " · scanning…").to_owned()
        } else {
            format!("b{} · {} ready", env!("BUILD_STAMP"), cached_states.len())
        };
        let counts = count_states(&cached_states);
        Self {
            states: Arc::new(Mutex::new(cached_states)),
            scanned_at: Arc::new(Mutex::new(None)),
            scanning: Arc::new(AtomicBool::new(false)),
            summary: Arc::new(Mutex::new(summary_text)),
            version_cache: Arc::new(Mutex::new(HashMap::new())),
            counts: Arc::new(Mutex::new(counts)),
            pending: Arc::new(Mutex::new(None)),
            generation: Arc::new(std::sync::atomic::AtomicU64::new(0)),
        }
    }
    /// Bumps on every publish, even when the totals stay equal: which games are outdated can
    /// change with the same counts, and `updatable_count` kept a stale 0 (2026-12-08).
    pub fn generation(&self) -> u64 {
        self.generation.load(Ordering::Acquire)
    }
    fn set_counts(&self, states: &HashMap<String, InstallState>) {
        *self.counts.lock().unwrap_or_else(|e| e.into_inner()) = count_states(states);
        self.generation.fetch_add(1, Ordering::AcqRel);
    }
    pub fn counts(&self) -> (usize, usize) {
        *self.counts.lock().unwrap_or_else(|e| e.into_inner())
    }
    pub fn state(&self, entry: &AppEntry) -> InstallState {
        self.state_by_key(&index_key(entry))
    }
    pub fn state_by_key(&self, key: &str) -> InstallState {
        if key.is_empty() {
            return InstallState::Absent;
        }
        self.states
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(key)
            .copied()
            .unwrap_or(InstallState::Absent)
    }
    pub fn installed_info(
        &self,
        ctx: &egui::Context,
        entry: &AppEntry,
    ) -> Option<InstalledVersionInfo> {
        let key = index_key(entry);
        if key.is_empty() || self.state_by_key(&key) == InstallState::Absent {
            return None;
        }
        // Cached with its date: this runs every frame on the detail page, and the date used to
        // be a metadata() call on ux0 from the UI thread each time.
        if let Some(info) = self.version_cache.lock().unwrap_or_else(|e| e.into_inner()).get(&key) {
            return Some(info.clone());
        }
        self.version_cache.lock().unwrap_or_else(|e| e.into_inner()).insert(key.clone(), InstalledVersionInfo::default()); // placeholder: lookup in flight
        let psp = matches!(
            entry.platform,
            Platform::Psp | Platform::NpsPsp | Platform::NpsPsx
        );
        let folder = if psp {
            entry.id.trim().to_owned()
        } else {
            key_of(&entry.titleid)
        };
        let index = self.clone();
        let ctx = ctx.clone();
        let stamped_key = key.clone();
        tokio::task::spawn_blocking(move || {
            let roots: &[&str] = if psp { PSP_ROOTS } else { APP_ROOTS };
            let sfo_ver = roots.iter().find_map(|root| {
                super::sfo::read_app_ver(&PathBuf::from(format!(
                    "{root}/{folder}/sce_sys/param.sfo"
                )))
            });
            let app_ver = resolve_version(read_version_file(&stamped_key), sfo_ver);
            let info = InstalledVersionInfo { app_ver, installed_at: installed_at(&stamped_key) };
            index.version_cache.lock().unwrap_or_else(|e| e.into_inner()).insert(key, info);
            ctx.request_repaint();
        });
        Some(InstalledVersionInfo::default())
    }
    pub fn is_scanning(&self) -> bool {
        self.scanning.load(Ordering::Acquire)
    }
    pub fn force_refresh(&self, ctx: &egui::Context, entries: &[AppEntry]) -> bool {
        if self.scanning.load(Ordering::Acquire) && !entries.is_empty() {
            let wanted: Vec<Wanted> = entries.iter().filter_map(Wanted::from_entry).collect();
            let themes: Vec<AppEntry> = entries.iter().filter(|e| e.platform == Platform::Theme).cloned().collect();
            *self.pending.lock().unwrap_or_else(|e| e.into_inner()) = Some((wanted, themes));
            return true;
        }
        *self.scanned_at.lock().unwrap_or_else(|e| e.into_inner()) = None;
        self.refresh(ctx, entries)
    }
    pub fn refresh(&self, ctx: &egui::Context, entries: &[AppEntry]) -> bool {
        if entries.is_empty() {
            return false;
        }
        if self.scanning.load(Ordering::Acquire) {
            return true;
        }
        {
            let scanned_at = self.scanned_at.lock().unwrap_or_else(|e| e.into_inner());
            if scanned_at.is_some_and(|at| at.elapsed() < RESCAN_INTERVAL) {
                return true;
            }
        }
        let wanted: Vec<Wanted> = entries.iter().filter_map(Wanted::from_entry).collect();
        let themes: Vec<AppEntry> = entries.iter().filter(|e| e.platform == Platform::Theme).cloned().collect();
        self.start_scan(ctx, wanted, themes)
    }
    fn start_scan(&self, ctx: &egui::Context, wanted: Vec<Wanted>, themes: Vec<AppEntry>) -> bool {
        self.scanning.store(true, Ordering::Release);
        let hash_gap = if self.states.lock().unwrap_or_else(|e| e.into_inner()).is_empty() {
            FIRST_SCAN_HASH_GAP
        } else {
            HASH_GAP
        };
        let index = self.clone();
        let ctx = ctx.clone();
        let spawned = std::thread::Builder::new()
            .name("installed-scan".to_owned())
            .stack_size(512 * 1024)
            .spawn(move || {
                scan(
                    &wanted,
                    hash_gap,
                    |found, authoritative| {
                        index.publish(found, authoritative);
                        ctx.request_repaint();
                    },
                    |summary| {
                        *index.summary.lock().unwrap_or_else(|e| e.into_inner()) = summary;
                        ctx.request_repaint();
                    },
                );
                index.publish_themes(&themes);
                ctx.request_repaint();
                *index.scanned_at.lock().unwrap_or_else(|e| e.into_inner()) = Some(Instant::now());
                // Free space read here, off the UI thread: Home shows it without querying on a tab switch.
                crate::app::sysinfo::storage_fresh("ux0:");
                index.scanning.store(false, Ordering::Release);
                let pending = index.pending.lock().unwrap_or_else(|e| e.into_inner()).take();
                if let Some((wanted, themes)) = pending {
                    *index.scanned_at.lock().unwrap_or_else(|e| e.into_inner()) = None;
                    index.start_scan(&ctx, wanted, themes);
                }
                ctx.request_repaint();
            });
        if let Err(err) = spawned {
            eprintln!("couldn't start the installed scan: {err}");
            self.scanning.store(false, Ordering::Release);
            return false;
        }
        true
    }
    fn publish_themes(&self, themes: &[AppEntry]) {
        if themes.is_empty() {
            return; // not loaded yet: they check themselves in add_themes
        }
        let found: Vec<(String, InstallState)> = themes
            .iter()
            .map(|t| (index_key(t), super::theme::state(t)))
            .filter(|(_, s)| *s != InstallState::Absent)
            .collect();
        let mut states = self.states.lock().unwrap_or_else(|e| e.into_inner());
        let before = states.clone();
        states.retain(|key, _| !key.starts_with(THEME_KEY_PREFIX));
        states.extend(found);
        self.set_counts(&states);
        // Rescans run often and nothing usually changed: skip the disk write then.
        if *states != before {
            save_installed_cache(&states);
        }
    }
    /// Themes that just arrived (a new page): check only those, without a full rescan.
    pub fn add_themes(&self, themes: &[AppEntry]) {
        let found: Vec<(String, InstallState)> = themes.iter().map(|t| (index_key(t), super::theme::state(t))).collect();
        let mut states = self.states.lock().unwrap_or_else(|e| e.into_inner());
        let mut changed = false;
        for (key, state) in found {
            let old = if state == InstallState::Absent { states.remove(&key) } else { states.insert(key, state) };
            changed |= old.unwrap_or(InstallState::Absent) != state;
        }
        if !changed {
            return;
        }
        self.set_counts(&states);
        save_installed_cache(&states);
    }
    fn publish(&self, mut found: HashMap<String, InstallState>, authoritative: bool) {
        let snapshot = {
            let mut states = self.states.lock().unwrap_or_else(|e| e.into_inner());
            if authoritative {
                // The listing only knows "installed": what was outdated stays so until its hash is checked,
                // or every pending update would vanish from the screen for the length of the scan.
                for (key, state) in &mut found {
                    if states.get(key) == Some(&InstallState::Outdated) {
                        *state = InstallState::Outdated;
                    }
                }
                // The folder scan knows nothing about plugins: keep what the registry said.
                states.retain(|key, _| key.starts_with(PLUGIN_KEY_PREFIX) || key.starts_with(THEME_KEY_PREFIX));
                states.extend(found);
            } else {
                states.extend(found);
            }
            self.set_counts(&states);
            states.clone()
        };
        save_installed_cache(&snapshot);
    }
    pub fn mark_removed(&self, key: &str) {
        if key.is_empty() {
            return;
        }
        let mut states = self.states.lock().unwrap_or_else(|e| e.into_inner());
        states.remove(key);
        self.set_counts(&states);
        save_installed_cache(&states);
        self.version_cache.lock().unwrap_or_else(|e| e.into_inner()).remove(key);
        clear_pending_install(key);
    }
    /// Replaces every plugin's state with the registry's view of it.
    pub fn set_plugin_states(&self, plugins: impl IntoIterator<Item = (String, InstallState)>) {
        let mut states = self.states.lock().unwrap_or_else(|e| e.into_inner());
        states.retain(|key, _| !key.starts_with(PLUGIN_KEY_PREFIX));
        states.extend(plugins.into_iter().map(|(id, state)| (format!("{PLUGIN_KEY_PREFIX}{id}"), state)));
        self.set_counts(&states);
        save_installed_cache(&states);
    }
    /// For apps modded or built outside the catalog: record the catalog's digests and version
    /// as the installed ones, so the next scan agrees until the catalog moves on.
    pub fn mark_updated(&self, entry: &AppEntry) -> std::io::Result<()> {
        let missing = || std::io::Error::from(std::io::ErrorKind::NotFound);
        let wanted = Wanted::from_entry(entry).ok_or_else(missing)?;
        let dir = locate(&wanted).ok_or_else(missing)?;
        stamp_pending_install(&wanted.key, &wanted.hash, &wanted.hash2, &wanted.catalog_version, None);
        for (name, hash) in [("hash.vdb", &wanted.hash), ("aux_hash.vdb", &wanted.hash2)] {
            if hash.len() == HASH_LEN {
                std::fs::write(dir.join(name), hash.to_lowercase())?;
            }
        }
        self.version_cache.lock().unwrap_or_else(|e| e.into_inner()).remove(&wanted.key);
        self.mark_installed(&wanted.key);
        Ok(())
    }
    /// The other catalog app that currently owns this title id on the console, if installing
    /// `entry` would overwrite it.
    pub fn title_clash(&self, entry: &AppEntry, apps: &[AppEntry]) -> Option<String> {
        if entry.platform != Platform::Vita || self.state(entry) == InstallState::Absent {
            return None;
        }
        let sfo = format!("{}/sce_sys/param.sfo", locate(&Wanted::from_entry(entry)?)?.display());
        let title = super::sfo::read_ids(&std::fs::read(sfo).ok()?).ok()?.title?;
        clash_name(&title, entry, apps)
    }
    pub fn mark_installed(&self, key: &str) {
        if key.is_empty() {
            return;
        }
        self.version_cache.lock().unwrap_or_else(|e| e.into_inner()).remove(key);
        let mut states = self.states.lock().unwrap_or_else(|e| e.into_inner());
        states.insert(key.to_owned(), InstallState::Installed);
        self.set_counts(&states);
        save_installed_cache(&states);
    }
}
impl Default for InstalledIndex {
    fn default() -> Self {
        Self::new()
    }
}
/// Only reports a clash when the installed title is positively another catalog app: titles
/// often differ slightly from catalog names, so a mere mismatch proves nothing.
fn clash_name(installed_title: &str, entry: &AppEntry, apps: &[AppEntry]) -> Option<String> {
    let norm = |name: &str| -> String {
        name.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect()
    };
    let title = norm(installed_title);
    let same = |name: &str| {
        let name = norm(name);
        !name.is_empty() && (name.contains(&title) || title.contains(&name))
    };
    if title.is_empty() || same(&entry.name) {
        return None;
    }
    apps.iter()
        .find(|other| {
            other.platform == entry.platform
                && other.titleid.trim().eq_ignore_ascii_case(entry.titleid.trim())
                && same(&other.name)
        })
        .map(|other| other.name.clone())
}
pub fn hash_file_path(titleid: &str) -> PathBuf {
    PathBuf::from(HASH_CACHE_DIR).join(format!("{}.hash", titleid.trim().to_uppercase()))
}
pub fn version_file_path(titleid: &str) -> PathBuf {
    PathBuf::from(HASH_CACHE_DIR).join(format!("{}.ver", titleid.trim().to_uppercase()))
}
pub fn stamp_pending_install(
    titleid: &str,
    hash: &str,
    hash2: &str,
    version: &str,
    extract_dir: Option<&Path>,
) {
    if titleid.is_empty() {
        return;
    }
    let hash = hash.trim();
    let lower_hash = if hash.len() == HASH_LEN {
        hash.to_lowercase()
    } else {
        String::new()
    };
    let dir = PathBuf::from(HASH_CACHE_DIR);
    let _ = std::fs::create_dir_all(&dir);
    let _ = std::fs::write(hash_file_path(titleid), &lower_hash);
    let version = version.trim();
    if version.is_empty() {
        let _ = std::fs::remove_file(version_file_path(titleid));
    } else {
        let _ = std::fs::write(version_file_path(titleid), version);
    }
    if let Some(extract_dir) = extract_dir {
        if !lower_hash.is_empty() {
            let _ = std::fs::write(extract_dir.join("hash.vdb"), &lower_hash);
        }
        stamp_aux_hash(extract_dir, hash2);
    }
}
/// Records the catalog's asset digest, so a runtime port reads as current until the catalog moves.
pub fn stamp_aux_hash(app_dir: &Path, hash2: &str) {
    let hash2 = hash2.trim();
    if hash2.len() == HASH_LEN {
        let _ = std::fs::write(app_dir.join("aux_hash.vdb"), hash2.to_lowercase());
    }
}

/// Record the running VitaForge build so update scans compare semver (0.1.4),
/// not the Vita display APP_VER in param.sfo (01.04).
pub fn stamp_running_self() {
    const TITLE: &str = "VITAFORGE";
    let version = env!("CARGO_PKG_VERSION").trim();
    if version.is_empty() {
        return;
    }
    let _ = std::fs::create_dir_all(HASH_CACHE_DIR);
    let _ = std::fs::write(version_file_path(TITLE), version);
}
pub fn clear_pending_install(titleid: &str) {
    if !titleid.is_empty() {
        let _ = std::fs::remove_file(hash_file_path(titleid));
        let _ = std::fs::remove_file(version_file_path(titleid));
    }
}
fn read_version_file(titleid: &str) -> Option<String> {
    let text = std::fs::read_to_string(version_file_path(titleid)).ok()?;
    let trimmed = text.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_owned())
}
fn ledger() -> Vec<String> {
    let mut out = Vec::new();
    let Ok(dir) = std::fs::read_dir(HASH_CACHE_DIR) else {
        return out;
    };
    for entry in dir.flatten() {
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        let Some(titleid) = name.strip_suffix(".hash") else {
            continue;
        };
        out.push(key_of(titleid));
    }
    out
}
fn scan(
    wanted: &[Wanted],
    hash_gap: Duration,
    mut publish: impl FnMut(HashMap<String, InstallState>, bool),
    report: impl Fn(String),
) {
    let mut log = Vec::new();
    note(&mut log, format!("{} build {}", crate::app::sysinfo::log_stamp(), env!("BUILD_STAMP")));
    let (listing, listed) = list_app_dirs(&mut log);
    let by_listing = listed && !listing.is_empty();
    if !by_listing {
        note(
            &mut log,
            "nothing could be listed, asking by title id instead".to_owned(),
        );
    }
    let mut found: HashMap<String, PathBuf> = HashMap::new();
    for entry in wanted {
        let dir = if by_listing {
            listing.get(&key_of(&entry.folder)).cloned()
        } else {
            locate(entry)
        };
        if let Some(dir) = dir {
            found.insert(entry.key.clone(), dir);
        }
    }
    let mut asked_system = false;
    if found.is_empty() {
        let titleids: Vec<String> = wanted
            .iter()
            .filter(|entry| !entry.psp)
            .map(|entry| entry.folder.clone())
            .collect();
        let started = Instant::now();
        match super::promoter::installed_titles(&titleids) {
            Some(installed) => {
                asked_system = true;
                note(
                    &mut log,
                    format!(
                        "the system reports {} of {} installed, in {} ms",
                        installed.len(),
                        titleids.len(),
                        started.elapsed().as_millis()
                    ),
                );
                for titleid in installed {
                    found.insert(
                        titleid.clone(),
                        PathBuf::from(format!("{}/{titleid}", APP_ROOTS[0])),
                    );
                }
            }
            None => note(
                &mut log,
                "the system would not say what is installed".to_owned(),
            ),
        }
    }
    let authoritative = !found.is_empty();
    note(
        &mut log,
        format!(
            "{} folders listed, {} catalog entries installed",
            listing.len(),
            found.len()
        ),
    );
    let first_pass: HashMap<String, InstallState> = found
        .keys()
        .map(|key| (key.clone(), InstallState::Installed))
        .collect();
    publish(first_pass, authoritative);
    let ledger = ledger();
    let grouped: HashMap<&str, Vec<&Wanted>> =
        wanted.iter().fold(HashMap::new(), |mut groups, entry| {
            groups.entry(entry.key.as_str()).or_default().push(entry);
            groups
        });
    let mut from_ledger = HashMap::new();
    for key in &ledger {
        if authoritative && !found.contains_key(key) {
            let _ = std::fs::remove_file(hash_file_path(key));
            let _ = std::fs::remove_file(version_file_path(key));
            continue;
        }
        let catalog_digest = grouped.get(key.as_str()).is_some_and(|entries| {
            entries
                .iter()
                .any(|entry| entry.hash.len() == HASH_LEN || entry.hash2.len() == HASH_LEN)
        });
        if catalog_digest {
            continue;
        }
        from_ledger.insert(key.clone(), InstallState::Installed);
    }
    note(
        &mut log,
        format!("{} titles installed from vitaforge", from_ledger.len()),
    );
    report(format!(
        "b{} · found {} · dirs {} · vf {} · {}",
        env!("BUILD_STAMP"),
        found.len(),
        listing.len(),
        from_ledger.len(),
        match (by_listing, asked_system) {
            (true, _) => "listed",
            (_, true) => "system",
            _ => "asked",
        }
    ));
    from_ledger.retain(|key, _| !found.contains_key(key)); // already published above
    if !from_ledger.is_empty() {
        publish(from_ledger, false);
    }
    write_log(&log);
    let mut batch = HashMap::new();
    for (key, entries) in grouped {
        let Some(app_dir) = found.get(key) else {
            continue;
        };
        let psp = entries.first().is_some_and(|e| e.psp);
        let sfo_name = if psp {
            "PARAM.SFO"
        } else {
            "sce_sys/param.sfo"
        };
        let resolved_version = resolve_version(
            read_version_file(key),
            super::sfo::read_app_ver(&app_dir.join(sfo_name)),
        );
        let effective_version = resolved_version.as_deref();
        // Like VitaDB-Downloader the catalog digest decides; versions are only the fallback.
        let state = {
            let hash_entries: Vec<&Wanted> = entries
                .iter()
                .copied()
                .filter(|entry| entry.hash.len() == HASH_LEN || entry.hash2.len() == HASH_LEN)
                .collect();
            if !hash_entries.is_empty() {
                std::thread::sleep(hash_gap);
                if hash_entries.iter().any(|entry| {
                    hash_state(key, app_dir, &entry.hash, &entry.hash2) == InstallState::Installed
                }) {
                    InstallState::Installed
                } else if effective_version.is_some_and(|installed| {
                    entries.iter().any(|entry| version_is_current(installed, &entry.catalog_version))
                }) {
                    // A digest mismatch with a version that is already current
                    // (local or self-built eboot) is never offered as an update or downgrade.
                    InstallState::Installed
                } else {
                    InstallState::Outdated
                }
            } else if let Some(installed) = effective_version {
                if entries
                    .iter()
                    .all(|entry| version_is_older(installed, &entry.catalog_version))
                {
                    InstallState::Outdated
                } else {
                    InstallState::Installed
                }
            } else {
                InstallState::Installed
            }
        };
        note(
            &mut log,
            format!(
                "{key}: {} (installed version: {})",
                match state {
                    InstallState::Outdated => "outdated",
                    _ => "installed",
                },
                effective_version.unwrap_or("unknown"),
            ),
        );
        batch.insert(key.to_owned(), state);
        if batch.len() >= HASH_BATCH {
            publish(std::mem::take(&mut batch), false);
        }
    }
    if !batch.is_empty() {
        publish(batch, false);
    }
    write_log(&log);
}
/// The install-time stamp wins unless param.sfo is newer in the same format, which means the app
/// was updated outside VitaForge. Differing segment counts ("01.04" vs "0.1.4") are never compared.
pub fn resolve_version(stamp: Option<String>, sfo: Option<String>) -> Option<String> {
    let segments = |v: &str| v.split(|c: char| !c.is_ascii_digit()).filter(|s| !s.is_empty()).count();
    match (stamp, sfo) {
        (Some(stamp), Some(sfo))
            if segments(&stamp) == segments(&sfo) && version_is_older(&stamp, &sfo) =>
        {
            Some(sfo)
        }
        (stamp @ Some(_), _) => stamp,
        (None, sfo) => sfo,
    }
}
fn comparable_parts(installed: &str, catalog: &str) -> Option<(Vec<u64>, Vec<u64>)> {
    fn raw_parts(v: &str) -> Option<Vec<&str>> {
        let segs: Vec<&str> = v
            .trim()
            .trim_start_matches(['v', 'V'])
            .split(|c: char| !c.is_ascii_digit())
            .filter(|s| !s.is_empty())
            .collect();
        (!segs.is_empty()).then_some(segs)
    }
    fn is_sfo_tenth(v: &str) -> bool {
        let b = v.trim().as_bytes();
        b.len() == 5
            && b[0].is_ascii_digit()
            && b[1].is_ascii_digit()
            && b[2] == b'.'
            && b[3].is_ascii_digit()
            && b[4] == b'0'
    }
    fn parse(segs: &[&str], scale_sfo_tenth: bool) -> Option<Vec<u64>> {
        let mut nums: Vec<u64> = segs.iter().filter_map(|s| s.parse::<u64>().ok()).collect();
        if nums.len() != segs.len() {
            return None;
        }
        if scale_sfo_tenth && nums.len() == 2 {
            nums[1] /= 10;
        }
        while nums.last() == Some(&0) {
            nums.pop();
        }
        Some(nums)
    }
    let (a_segs, b_segs) = (raw_parts(installed)?, raw_parts(catalog)?);
    let is_zero_major = |segs: &[&str]| segs.first().is_some_and(|s| s.parse::<u64>() == Ok(0));
    // vita-mksfoex defaults APP_VER to "01.00"; never let that look newer than a 0.x release.
    if (installed.trim() == "01.00" && is_zero_major(&b_segs))
        || (catalog.trim() == "01.00" && is_zero_major(&a_segs))
    {
        return None;
    }
    let a_single_minor = a_segs.len() == 2 && a_segs[1].len() == 1;
    let b_single_minor = b_segs.len() == 2 && b_segs[1].len() == 1;
    let a = parse(&a_segs, is_sfo_tenth(installed) && b_single_minor)?;
    let b = parse(&b_segs, is_sfo_tenth(catalog) && a_single_minor)?;
    let looks_like_date = |nums: &[u64]| nums.first().is_some_and(|&first| first >= 1000);
    (looks_like_date(&a) == looks_like_date(&b)).then_some((a, b))
}
/// True only when both versions parse and the installed one is equal or newer.
fn version_is_current(installed: &str, catalog: &str) -> bool {
    comparable_parts(installed, catalog).is_some_and(|(a, b)| a >= b)
}
pub fn version_is_older(installed: &str, catalog: &str) -> bool {
    comparable_parts(installed, catalog).is_some_and(|(a, b)| a < b)
}
fn locate(entry: &Wanted) -> Option<PathBuf> {
    for root in entry.roots() {
        let dir = format!("{root}/{}", entry.folder);
        for marker in entry.markers() {
            let path = format!("{dir}/{marker}");
            if vita_fs::exists(&path) || Path::new(&path).exists() {
                return Some(PathBuf::from(dir));
            }
        }
    }
    if !entry.psp {
        for root in META_ROOTS {
            let meta = format!("{root}/{}", entry.folder);
            if vita_fs::exists(&meta) || Path::new(&meta).exists() {
                return Some(PathBuf::from(format!("{}/{}", APP_ROOTS[0], entry.folder)));
            }
        }
    }
    None
}
fn note(log: &mut Vec<String>, line: String) {
    eprintln!("installed scan: {line}");
    log.push(line);
}
fn write_log(lines: &[String]) {
    let _ = std::fs::create_dir_all(WORK_DIR);
    let _ = std::fs::write(SCAN_LOG, lines.join("\n"));
}
fn key_of(titleid: &str) -> String {
    titleid.trim().to_uppercase()
}
#[cfg(target_os = "vita")]
pub mod vita_fs {
    use std::ffi::CString;
    pub fn list_dir(path: &str) -> Result<Vec<String>, i32> {
        let Ok(path) = CString::new(path) else {
            return Err(-1);
        };
        let mut names = Vec::new();
        // SAFETY: `path` is a live C string, SceIoDirent is plain data so zeroes are valid, and `fd` is open until sceIoDclose.
        unsafe {
            let fd = vitasdk_sys::sceIoDopen(path.as_ptr());
            if fd < 0 {
                return Err(fd);
            }
            loop {
                let mut dirent: vitasdk_sys::SceIoDirent = std::mem::zeroed();
                if vitasdk_sys::sceIoDread(fd, &mut dirent) <= 0 {
                    break;
                }
                let name = name_of(&dirent);
                if !name.is_empty() && name != "." && name != ".." {
                    names.push(name);
                }
            }
            vitasdk_sys::sceIoDclose(fd);
        }
        Ok(names)
    }
    pub fn exists(path: &str) -> bool {
        stat_code(path) >= 0
    }
    pub fn stat_code(path: &str) -> i32 {
        let Ok(path) = CString::new(path) else {
            return -1;
        };
        // SAFETY: SceIoStat is plain integers, so all zeroes is valid.
        let mut stat: vitasdk_sys::SceIoStat = unsafe { std::mem::zeroed() };
        // SAFETY: `path` is a live C string and `stat` is only written to.
        unsafe { vitasdk_sys::sceIoGetstat(path.as_ptr(), &mut stat) }
    }
    pub fn mkdir(path: &str, mode: i32) -> i32 {
        let Ok(path) = CString::new(path) else {
            return -1;
        };
        // SAFETY: `path` is a live C string.
        unsafe { vitasdk_sys::sceIoMkdir(path.as_ptr(), mode as vitasdk_sys::SceMode) }
    }
    pub fn rmdir(path: &str) -> i32 {
        let Ok(path) = CString::new(path) else {
            return -1;
        };
        // SAFETY: `path` is a live C string.
        unsafe { vitasdk_sys::sceIoRmdir(path.as_ptr()) }
    }
    fn name_of(dirent: &vitasdk_sys::SceIoDirent) -> String {
        let bytes: Vec<u8> = dirent
            .d_name
            .iter()
            .take_while(|&&c| c != 0)
            .map(|&c| c as u8)
            .collect();
        String::from_utf8_lossy(&bytes).into_owned()
    }
}
#[cfg(not(target_os = "vita"))]
pub mod vita_fs {
    pub fn list_dir(path: &str) -> Result<Vec<String>, i32> {
        std::fs::read_dir(path).map_err(|_| -1).map(|dir| {
            dir.flatten()
                .filter_map(|entry| entry.file_name().into_string().ok())
                .collect()
        })
    }
    pub fn exists(path: &str) -> bool {
        std::path::Path::new(path).exists()
    }
    pub fn stat_code(path: &str) -> i32 {
        if exists(path) { 0 } else { -1 }
    }
    pub fn mkdir(path: &str, _mode: i32) -> i32 {
        std::fs::create_dir(path).map_or(-1, |_| 0)
    }
    pub fn rmdir(path: &str) -> i32 {
        std::fs::remove_dir(path).map_or(-1, |_| 0)
    }
}
fn list_app_dirs(log: &mut Vec<String>) -> (HashMap<String, PathBuf>, bool) {
    let mut present: HashMap<String, PathBuf> = HashMap::new();
    let mut listed = false;
    for root in APP_ROOTS.iter().chain(PSP_ROOTS) {
        let (names, how) = match vita_fs::list_dir(root) {
            Ok(names) => (names, "sceIo".to_owned()),
            Err(code) => {
                match std::fs::read_dir(root)
                    .or_else(|err| std::fs::read_dir(format!("{root}/")).map_err(|_| err))
                {
                    Ok(dir) => (
                        dir.flatten()
                            .filter_map(|e| e.file_name().into_string().ok())
                            .collect(),
                        format!("readdir after sceIo {code:#x}"),
                    ),
                    Err(err) => {
                        note(
                            log,
                            format!("couldn't list {root}: sceIo {code:#x}, readdir {err}"),
                        );
                        continue;
                    }
                }
            }
        };
        listed = true;
        note(log, format!("{root} -> {} folders ({how})", names.len()));
        for name in names {
            present
                .entry(key_of(&name))
                .or_insert_with(|| PathBuf::from(root).join(&name));
        }
    }
    (present, listed)
}
const AUX_MAIN_FILES: &[&str] = &[
    "Media/sharedassets0.assets.resS", // Unity
    "games/game.win",                  // GameMaker Studio
    "index.lua",                       // LuaPlayer Plus Vita
    "main.lua",                        // LifeLua
    "game.apk",                        // YoYo Loader
    "game_data/game.pck",              // Godot
];
fn hash_state(titleid: &str, app_dir: &Path, expected: &str, expected_aux: &str) -> InstallState {
    if expected_aux.len() == HASH_LEN
        && let Some(state) = aux_state(app_dir, expected_aux)
    {
        return state;
    }
    executable_state(titleid, app_dir, expected)
}
fn aux_state(app_dir: &Path, expected: &str) -> Option<InstallState> {
    let asset = AUX_MAIN_FILES
        .iter()
        .map(|name| app_dir.join(name))
        .find(|path| path.is_file())?;
    let cache = app_dir.join("aux_hash.vdb");
    if let Some(cached) = read_hash_file(&cache) {
        return Some(compare(&cached, expected));
    }
    let digest = md5_file(&asset)?;
    let _ = std::fs::write(&cache, &digest);
    Some(compare(&digest, expected))
}
fn executable_state(titleid: &str, app_dir: &Path, expected: &str) -> InstallState {
    // Like VitaDB-Downloader, a readable cache is trusted as is: ux0 mtimes can't be relied on.
    let caches = [app_dir.join("hash.vdb"), app_dir.join("HASH.VDB")];
    if let Some(cached) = caches.iter().find_map(|cache| read_hash_file(cache)) {
        return compare(&cached, expected);
    }
    let Some(executable) = find_executable(app_dir) else {
        return InstallState::Installed;
    };
    let Some(digest) = md5_file(&executable) else {
        return InstallState::Installed;
    };
    let _ = std::fs::create_dir_all(HASH_CACHE_DIR);
    let _ = std::fs::write(hash_file_path(titleid), &digest);
    let _ = std::fs::write(app_dir.join("hash.vdb"), &digest);
    compare(&digest, expected)
}
fn find_executable(app_dir: &Path) -> Option<PathBuf> {
    for name in &[
        "eboot.bin",
        "EBOOT.BIN",
        "Eboot.bin",
        "eboot.pbp",
        "EBOOT.PBP",
        "Eboot.pbp",
    ] {
        let p = app_dir.join(name);
        if p.is_file() {
            return Some(p);
        }
    }
    if let Ok(dir) = std::fs::read_dir(app_dir) {
        for entry in dir.flatten() {
            if let Ok(name) = entry.file_name().into_string() {
                if name.eq_ignore_ascii_case("eboot.bin") || name.eq_ignore_ascii_case("eboot.pbp")
                {
                    return Some(entry.path());
                }
            }
        }
    }
    None
}
fn compare(actual: &str, expected: &str) -> InstallState {
    if expected.len() != HASH_LEN {
        return InstallState::Installed; // nothing published to compare against
    }
    if actual.eq_ignore_ascii_case(expected) {
        InstallState::Installed
    } else {
        InstallState::Outdated
    }
}
fn read_hash_file(path: &Path) -> Option<String> {
    let text = std::fs::read_to_string(path).ok()?;
    let candidate = text.trim().get(..HASH_LEN)?;
    candidate.chars().all(|c| c.is_ascii_hexdigit()).then(|| candidate.to_lowercase())
}
pub(super) fn md5_file(path: &Path) -> Option<String> {
    let mut file = std::fs::File::open(path).ok()?;
    let mut hasher = Md5::new();
    let mut buffer = vec![0u8; HASH_CHUNK];
    loop {
        let read = file.read(&mut buffer).ok()?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    Some(format!("{:x}", hasher.finalize()))
}
#[cfg(test)]
mod tests {
    use super::{
        HASH_CACHE_DIR, InstallState, compare, count_states, format_ymd, hash_file_path,
        hash_state, md5_file, read_hash_file, resolve_version,
        version_is_current, version_is_older,
    };
    #[test]
    fn current_needs_a_comparable_equal_or_newer_version() {
        assert!(version_is_current("0.1.18", "0.1.18"));
        assert!(version_is_current("1.2", "1.1"));
        assert!(!version_is_current("1.1", "1.2"));
        assert!(!version_is_current("nightly", "1.2"));
        assert!(!version_is_current("01.00", "0.5"));
    }
    use std::collections::HashMap;
    #[test]
    fn a_pending_update_survives_the_listing_until_its_hash_is_checked() {
        let index = super::InstalledIndex::new();
        let one = |state| HashMap::from([("a".to_owned(), state)]);
        index.publish(one(InstallState::Outdated), false);
        index.publish(one(InstallState::Installed), true); // the listing
        assert_eq!(index.state_by_key("a"), InstallState::Outdated);
        index.publish(one(InstallState::Installed), false); // the hash check
        assert_eq!(index.state_by_key("a"), InstallState::Installed);
        index.publish(HashMap::new(), true); // uninstalled
        assert_eq!(index.state_by_key("a"), InstallState::Absent);
    }
    #[test]
    fn generation_moves_even_when_the_totals_do_not() {
        let index = super::InstalledIndex::new();
        let g0 = index.generation();
        index.publish(HashMap::from([("a".to_owned(), InstallState::Outdated)]), true);
        let (g1, c1) = (index.generation(), index.counts());
        assert!(g1 > g0);
        // a different game outdated, same totals: the count must not be trusted from before
        index.publish(HashMap::from([("b".to_owned(), InstallState::Outdated)]), true);
        assert_eq!(index.counts(), c1, "same totals");
        assert!(index.generation() > g1, "but a new generation");
    }
    #[test]
    fn resolve_version_prefers_newer_sfo_in_same_format() {
        let pick = |stamp: &str, sfo: &str| resolve_version(Some(stamp.into()), Some(sfo.into()));
        assert_eq!(pick("0.55", "00.57").as_deref(), Some("00.57"));
        assert!(!version_is_older("00.57", "0.55"));
        assert_eq!(pick("0.57", "00.55").as_deref(), Some("0.57"));
        // SFO padded tenths ("01.10" for 1.1) must not outrank the stamp or a 1.2 catalog entry
        assert_eq!(pick("v.1.1", "01.10").as_deref(), Some("v.1.1"));
        assert!(version_is_older("01.10", "v.1.2"));
        // vita-mksfoex default "01.00" must not override a 0.x stamp or block a 0.x update
        assert_eq!(pick("0.2", "01.00").as_deref(), Some("0.2"));
        // different segment counts are never compared
        assert_eq!(pick("0.1.4", "01.05").as_deref(), Some("0.1.4"));
        assert_eq!(resolve_version(None, Some("01.00".into())).as_deref(), Some("01.00"));
        assert_eq!(resolve_version(Some("0.1".into()), None).as_deref(), Some("0.1"));
    }
    #[test]
    fn count_states_counts_outdated_as_installed_too() {
        let states = HashMap::from([
            ("A".to_owned(), InstallState::Installed),
            ("B".to_owned(), InstallState::Outdated),
            ("C".to_owned(), InstallState::Installed),
        ]);
        assert_eq!(count_states(&states), (3, 1));
    }
    #[test]
    fn format_ymd_matches_known_dates() {
        assert_eq!(format_ymd(0), "1970-01-01");
        assert_eq!(format_ymd(1_609_459_200), "2021-01-01");
    }
    #[test]
    fn older_installed_version_is_detected() {
        assert!(version_is_older("1.9", "1.10"));
        assert!(version_is_older("v1.0.0", "v1.0.1"));
    }
    #[test]
    fn newer_or_equal_installed_version_is_never_flagged() {
        assert!(!version_is_older("1.10", "1.9"));
        assert!(!version_is_older("2.0", "2.0"));
        assert!(!version_is_older("3.0", "1.0"));
        assert!(!version_is_older("1.0", "1.0.0"));
        assert!(!version_is_older("v1.0.0", "1.0"));
    }
    #[test]
    fn unparseable_versions_never_produce_a_false_outdated() {
        assert!(!version_is_older("custom-build", "1.0"));
        assert!(!version_is_older("1.0", "latest"));
        assert!(!version_is_older("", ""));
    }
    #[test]
    fn a_date_shaped_version_is_never_compared_against_a_semver_one() {
        assert!(!version_is_older("2024.01.05", "1.2"));
        assert!(!version_is_older("1.2", "2024.01.05"));
        assert!(version_is_older("2024.01.04", "2024.01.05"));
    }

    fn scratch_app_dir(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("vitaforge-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("scratch dir");
        dir
    }

    const CURRENT: &str = "8a10f641c6bfa2f60fc3aa504599657f";
    const ALTERNATE: &str = "9900b69a26a3b861eb72ae96a94ad078";

    #[test]
    fn a_matching_digest_is_current() {
        assert_eq!(compare(CURRENT, CURRENT), InstallState::Installed);
        assert_eq!(
            compare(&CURRENT.to_uppercase(), CURRENT),
            InstallState::Installed
        );
        assert_eq!(compare(CURRENT, ALTERNATE), InstallState::Outdated);
    }

    #[test]
    fn nothing_published_to_compare_against_makes_no_claim() {
        assert_eq!(compare(CURRENT, ""), InstallState::Installed);
        assert_eq!(compare(CURRENT, "8a10f641"), InstallState::Installed);
    }

    #[test]
    fn the_apps_own_hash_file_decides_when_it_is_there() {
        let dir = scratch_app_dir("hashvdb");
        std::fs::write(dir.join("hash.vdb"), CURRENT).unwrap();
        assert_eq!(
            hash_state("TESTID01", &dir, CURRENT, ""),
            InstallState::Installed
        );
        assert_eq!(
            hash_state("TESTID01", &dir, ALTERNATE, ""),
            InstallState::Outdated
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn for_a_runtime_port_the_assets_decide_not_the_interpreter() {
        let dir = scratch_app_dir("godot");
        std::fs::create_dir_all(dir.join("game_data")).unwrap();
        std::fs::write(dir.join("hash.vdb"), CURRENT).unwrap();
        std::fs::write(dir.join("game_data/game.pck"), b"old assets").unwrap();
        let assets = md5_file(&dir.join("game_data/game.pck")).unwrap();
        assert_eq!(
            hash_state("TESTID04", &dir, CURRENT, ALTERNATE),
            InstallState::Outdated
        );
        assert_eq!(
            hash_state("TESTID04", &dir, CURRENT, &assets),
            InstallState::Installed
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_asset_digest_with_no_asset_file_falls_back_to_the_executable() {
        let dir = scratch_app_dir("noassets");
        std::fs::write(dir.join("hash.vdb"), CURRENT).unwrap();
        assert_eq!(
            hash_state("TESTID05", &dir, CURRENT, ALTERNATE),
            InstallState::Installed
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn running_ahead_of_a_stale_catalog_entry_is_not_outdated() {
        assert!(!version_is_older("v0.1.2", "v.0.1.0"));
        assert!(version_is_older("v0.1.2", "v.0.2.0"));
        assert!(!version_is_older("v0.1.2", "v0.1.2"));
    }

    #[test]
    fn without_a_hash_file_the_executable_itself_is_hashed() {
        let dir = scratch_app_dir("eboot");
        std::fs::write(dir.join("eboot.bin"), b"vitaforge").unwrap();
        let digest = md5_file(&dir.join("eboot.bin")).expect("digest");
        assert_eq!(
            hash_state("TESTID02", &dir, &digest, ""),
            InstallState::Installed
        );
        assert_eq!(
            read_hash_file(&dir.join("hash.vdb")).as_deref(),
            Some(digest.as_str())
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_cached_digest_is_trusted_even_when_the_files_are_newer() {
        let dir = scratch_app_dir("trusted");
        std::fs::write(dir.join("hash.vdb"), CURRENT).unwrap();
        std::fs::write(dir.join("aux_hash.vdb"), ALTERNATE).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(10));
        std::fs::write(dir.join("eboot.bin"), b"newer than the cache").unwrap();
        std::fs::write(dir.join("index.lua"), b"newer than the cache").unwrap();
        assert_eq!(hash_state("TESTID06", &dir, CURRENT, ""), InstallState::Installed);
        assert_eq!(hash_state("TESTID06", &dir, CURRENT, ALTERNATE), InstallState::Installed);
        assert_eq!(hash_state("TESTID06", &dir, CURRENT, CURRENT), InstallState::Outdated);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn stamping_writes_the_asset_digest_only_when_published() {
        let dir = scratch_app_dir("stampaux");
        super::stamp_aux_hash(&dir, "");
        assert!(!dir.join("aux_hash.vdb").exists());
        super::stamp_aux_hash(&dir, &ALTERNATE.to_uppercase());
        assert_eq!(read_hash_file(&dir.join("aux_hash.vdb")).as_deref(), Some(ALTERNATE));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_stale_stamp_of_ours_cannot_outvote_the_installed_file() {
        let dir = scratch_app_dir("stale");
        std::fs::write(dir.join("eboot.bin"), b"updated-elsewhere").unwrap();
        let on_disk = md5_file(&dir.join("eboot.bin")).expect("digest");
        std::fs::create_dir_all(HASH_CACHE_DIR).ok();
        std::fs::write(hash_file_path("TESTID03"), CURRENT).ok();
        assert_eq!(
            hash_state("TESTID03", &dir, &on_disk, ""),
            InstallState::Installed
        );
        let _ = std::fs::remove_file(hash_file_path("TESTID03"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod clash_tests {
    #[test]
    fn clash_needs_another_catalog_app_to_own_the_installed_title() {
        let mut a = crate::app::sort_tests::entry("a", "vitadb", 0, 1, 0.0, "");
        let mut b = a.clone();
        (a.name, b.name) = ("Alpha Game".into(), "Beta".into());
        let apps = [a.clone(), b.clone()];
        assert_eq!(super::clash_name("ALPHA GAME", &b, &apps), Some("Alpha Game".into()));
        assert_eq!(super::clash_name("Alpha", &a, &apps), None);
        assert_eq!(super::clash_name("Unknown", &b, &apps), None);
        assert_eq!(super::clash_name("", &b, &apps), None);
    }

    #[test]
    fn mark_installed_evicts_cached_version() {
        let idx = super::InstalledIndex::new();
        idx.version_cache
            .lock()
            .unwrap()
            .insert(
                "TESTKEY01".into(),
                super::InstalledVersionInfo {
                    app_ver: Some("1.0.0".into()),
                    installed_at: None,
                },
            );
        idx.mark_installed("TESTKEY01");
        assert!(!idx.version_cache.lock().unwrap().contains_key("TESTKEY01"));
    }
}
