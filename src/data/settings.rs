use crate::data::{SortDirection, SortOrder};
use serde::{Deserialize, Serialize};

#[cfg(not(test))]
const SETTINGS_PATH: &str = "ux0:data/vitaforge/settings.json";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PspInstallTarget {
    #[default]
    Adrenaline,
    LiveArea,
}

impl PspInstallTarget {
    pub const fn toggle(self) -> Self {
        match self {
            Self::Adrenaline => Self::LiveArea,
            Self::LiveArea => Self::Adrenaline,
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Adrenaline => "Adrenaline",
            Self::LiveArea => "LiveArea (BGDL)",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PspStorage {
    #[default]
    Ux0,
    Uma0,
}

impl PspStorage {
    pub const fn toggle(self) -> Self {
        match self {
            Self::Ux0 => Self::Uma0,
            Self::Uma0 => Self::Ux0,
        }
    }

    pub const fn mount(self) -> &'static str {
        match self {
            Self::Ux0 => "ux0:",
            Self::Uma0 => "uma0:",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BackgroundDownloadMode {
    #[default]
    Off,
    /// "download_only" was removed: old settings files load as install.
    #[serde(alias = "download_only")]
    DownloadAndInstall,
}

impl BackgroundDownloadMode {
    pub const fn cycle(self) -> Self {
        match self {
            Self::DownloadAndInstall => Self::Off,
            Self::Off => Self::DownloadAndInstall,
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::DownloadAndInstall => "Download & Install",
            Self::Off => "Off (In-App)",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Settings {
    #[serde(default)]
    pub sort_order: SortOrder,
    #[serde(default)]
    pub sort_direction: SortDirection,
    #[serde(default)]
    pub language: Option<crate::app::i18n::Language>,
    #[serde(default = "default_install_notifications")]
    pub install_notifications: bool,
    #[serde(default = "default_sound_effects")]
    pub sound_effects: bool,
    #[serde(default)]
    pub reduce_motion: bool,
    /// Install pressed while another runs: queue it straight away instead of asking.
    #[serde(default)]
    pub queue_without_asking: bool,
    #[serde(default)]
    pub theme: crate::app::ui::theme::ThemeId,
    #[serde(default = "default_roms_3ds_dir")]
    pub roms_3ds_dir: String,
    /// Folder overrides by console code. 3DS predates this and keeps its own field.
    #[serde(default)]
    pub roms_dirs: std::collections::BTreeMap<String, String>,
    #[serde(default)]
    pub psp_install_target: PspInstallTarget,
    #[serde(default)]
    pub psp_storage: PspStorage,
    #[serde(default)]
    pub bg_download_mode: BackgroundDownloadMode,
    /// Old "transfer mode" choice, no longer read: kept so older settings files still load.
    #[serde(default)]
    pub bg_native_bar: bool,
    /// Set once the 0.1.21 switch to in-app installs ran, so a later opt-in in Settings stays on.
    #[serde(default)]
    pub bg_mode_reset_done: bool,
}

const fn default_install_notifications() -> bool { true }
const fn default_sound_effects() -> bool { true }
fn default_roms_3ds_dir() -> String { crate::roms::default_dir("3ds") }

impl Default for Settings {
    fn default() -> Self {
        Self {
            sort_order: SortOrder::default(),
            sort_direction: SortDirection::default(),
            language: None,
            install_notifications: true,
            sound_effects: true,
            reduce_motion: false,
            queue_without_asking: false,
            theme: Default::default(),
            roms_3ds_dir: default_roms_3ds_dir(),
            roms_dirs: Default::default(),
            psp_install_target: PspInstallTarget::default(),
            psp_storage: PspStorage::default(),
            bg_download_mode: BackgroundDownloadMode::default(),
            bg_native_bar: false,
            bg_mode_reset_done: false,
        }
    }
}

pub fn set_psp_install_target(target: PspInstallTarget) {
    let mut settings = load();
    settings.psp_install_target = target;
    save(&settings);
}

pub fn set_psp_storage(storage: PspStorage) {
    let mut settings = load();
    settings.psp_storage = storage;
    save(&settings);
}

pub fn set_bg_download_mode(mode: BackgroundDownloadMode) {
    let mut settings = load();
    settings.bg_download_mode = mode;
    save(&settings);
    BG_MODE.store(mode as u8, std::sync::atomic::Ordering::Relaxed);
}

/// 0.1.21: everyone already on background downloads moves to in-app installs once (the plugin's
/// data extract failed with "disk error"); they can turn it back on in Settings.
pub fn reset_bg_mode_once() {
    let mut settings = load();
    if settings.bg_mode_reset_done {
        return;
    }
    settings.bg_mode_reset_done = true;
    settings.bg_download_mode = BackgroundDownloadMode::Off;
    save(&settings);
    BG_MODE.store(BackgroundDownloadMode::Off as u8, std::sync::atomic::Ordering::Relaxed);
}

/// u8::MAX = not read yet.
static BG_MODE: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(u8::MAX);

/// The plugin route (Settings → background downloads). false hides it and forces in-app installs.
pub const BG_DOWNLOADS_AVAILABLE: bool = true;

/// The saved mode without touching the disk after the first call (Settings draws it every frame).
pub fn bg_download_mode() -> BackgroundDownloadMode {
    use std::sync::atomic::Ordering::Relaxed;
    if !BG_DOWNLOADS_AVAILABLE {
        return BackgroundDownloadMode::Off;
    }
    match BG_MODE.load(Relaxed) {
        0 => BackgroundDownloadMode::Off,
        1 => BackgroundDownloadMode::DownloadAndInstall,
        _ => {
            let mode = load().bg_download_mode;
            BG_MODE.store(mode as u8, Relaxed);
            mode
        }
    }
}

pub fn set_language(language: crate::app::i18n::Language) {
    let mut settings = load();
    settings.language = Some(language);
    save(&settings);
}

pub fn set_theme(theme: crate::app::ui::theme::ThemeId) {
    let mut settings = load();
    settings.theme = theme;
    save(&settings);
}

pub fn set_install_notifications(enabled: bool) {
    let mut settings = load();
    settings.install_notifications = enabled;
    save(&settings);
}

pub fn set_sound_effects(enabled: bool) {
    let mut settings = load();
    settings.sound_effects = enabled;
    save(&settings);
}

pub fn set_queue_without_asking(enabled: bool) {
    let mut settings = load();
    settings.queue_without_asking = enabled;
    save(&settings);
}

pub fn set_reduce_motion(enabled: bool) {
    let mut settings = load();
    settings.reduce_motion = enabled;
    save(&settings);
}

/// An empty `dir` goes back to the console's default.
pub fn set_roms_dir(rom_type: &str, dir: &str) {
    let dir = dir.trim().trim_end_matches('/');
    let mut settings = load();
    if rom_type == "3ds" {
        settings.roms_3ds_dir = dir.to_owned();
    } else {
        settings.roms_dirs.insert(rom_type.to_owned(), dir.to_owned());
    }
    save(&settings);
}

pub fn roms_dir(rom_type: &str) -> String {
    dir_in(&load(), rom_type)
}

/// Every console's folder, in `ROM_CONSOLES` order.
pub fn all_roms_dirs(settings: &Settings) -> Vec<String> {
    crate::roms::ROM_CONSOLES.iter().map(|c| dir_in(settings, c.code)).collect()
}

fn dir_in(settings: &Settings, rom_type: &str) -> String {
    let saved = if rom_type == "3ds" {
        Some(&settings.roms_3ds_dir)
    } else {
        settings.roms_dirs.get(rom_type)
    };
    saved
        .filter(|dir| !dir.trim().is_empty())
        .cloned()
        .unwrap_or_else(|| crate::roms::default_dir(rom_type))
}

static SETTINGS_CACHE: std::sync::Mutex<Option<Settings>> = std::sync::Mutex::new(None);

fn settings_path() -> std::path::PathBuf {
    #[cfg(test)]
    {
        std::env::temp_dir().join(format!("vitaforge-settings-test-{}.json", std::process::id()))
    }
    #[cfg(not(test))]
    {
        std::path::PathBuf::from(SETTINGS_PATH)
    }
}

/// Reads a file saved as tmp + remove + rename: a power cut between the last two leaves only the
/// complete `.json.tmp`, so that is read when the file itself is missing.
pub(crate) fn read_or_tmp(path: &std::path::Path) -> std::io::Result<Vec<u8>> {
    match std::fs::read(path) {
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => std::fs::read(path.with_extension("json.tmp")),
        read => read,
    }
}

pub fn load() -> Settings {
    let mut guard = SETTINGS_CACHE.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(cached) = guard.as_ref() {
        return cached.clone();
    }
    let path = settings_path();
    let loaded = match read_or_tmp(&path) {
        Ok(bytes) => match serde_json::from_slice::<Settings>(&bytes) {
            Ok(settings) => settings,
            Err(err) => {
                crate::install::log_file(&format!("settings json parse failed: {err}"));
                Settings::default()
            }
        },
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Settings::default(),
        Err(err) => {
            crate::install::log_file(&format!("settings read failed from {}: {err}", path.display()));
            Settings::default()
        }
    };
    *guard = Some(loaded.clone());
    loaded
}

/// The newest settings not on the card yet.
static UNSAVED: std::sync::Mutex<Option<Settings>> = std::sync::Mutex::new(None);

/// Takes effect at once; the file is written on its own thread, because a busy card froze the UI
/// for seconds (reports #617, #821). Call [`flush`] before the process ends.
pub fn save(settings: &Settings) {
    *SETTINGS_CACHE.lock().unwrap_or_else(|e| e.into_inner()) = Some(settings.clone());
    let waiting = UNSAVED.lock().unwrap_or_else(|e| e.into_inner()).replace(settings.clone());
    // A save still waiting means its thread hasn't picked it up: it will take this one instead.
    if waiting.is_none() && std::thread::Builder::new().name("settings-save".into()).stack_size(128 * 1024).spawn(flush).is_err() {
        flush();
    }
}

/// Writes the pending settings, if any, and waits for a write already under way.
pub fn flush() {
    static WRITER: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _writing = WRITER.lock().unwrap_or_else(|e| e.into_inner());
    let unsaved = UNSAVED.lock().unwrap_or_else(|e| e.into_inner()).take();
    if let Some(settings) = unsaved {
        save_to(&settings_path(), &settings);
    }
}

fn save_to(path: &std::path::Path, settings: &Settings) {
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    match serde_json::to_vec_pretty(settings) {
        Ok(bytes) => {
            let tmp_path = path.with_extension("json.tmp");
            match std::fs::OpenOptions::new()
                .write(true)
                .create(true)
                .truncate(true)
                .open(&tmp_path)
            {
                Ok(mut file) => {
                    use std::io::Write;
                    if let Err(err) = file.write_all(&bytes) {
                        crate::install::log_file(&format!("settings write error: {err}"));
                    } else if let Err(err) = file.sync_all() {
                        crate::install::log_file(&format!("settings sync error: {err}"));
                    } else {
                        drop(file);
                        // Vita ux0: sceIoRename fails when the destination already exists.
                        let _ = std::fs::remove_file(path);
                        if let Err(err) = std::fs::rename(&tmp_path, path) {
                            crate::install::log_file(&format!("settings rename error: {err}"));
                        } else {
                            crate::install::log_file(&format!("settings saved: theme={:?}", settings.theme));
                        }
                    }
                }
                Err(err) => {
                    crate::install::log_file(&format!("settings file open error: {err}"));
                }
            }
        }
        Err(err) => {
            crate::install::log_file(&format!("settings serialize error: {err}"));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn install_notifications_default_to_enabled() {
        assert!(Settings::default().install_notifications);
    }

    #[test]
    fn save_overwrites_existing_settings_without_leaving_tmp() {
        let dir = std::env::temp_dir().join(format!("vitaforge-settings-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("settings.json");

        let mut s = Settings::default();
        s.install_notifications = true;
        save_to(&path, &s);

        s.install_notifications = false;
        save_to(&path, &s);

        let loaded: Settings = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert!(!loaded.install_notifications);
        assert!(!path.with_extension("json.tmp").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_save_cut_before_the_rename_is_still_read() {
        let path = std::env::temp_dir().join(format!("vitaforge-settings-cut-{}.json", std::process::id()));
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, b"new").unwrap();
        assert_eq!(read_or_tmp(&path).unwrap(), b"new");
        std::fs::write(&path, b"saved").unwrap();
        assert_eq!(read_or_tmp(&path).unwrap(), b"saved", "a leftover tmp never wins over the file");
        std::fs::remove_file(&path).unwrap();
        std::fs::remove_file(&tmp).unwrap();
        assert_eq!(read_or_tmp(&path).unwrap_err().kind(), std::io::ErrorKind::NotFound);
    }

    #[test]
    fn load_caches_in_memory_and_save_updates_cache() {
        let mut s = Settings::default();
        s.install_notifications = false;
        save(&s);
        flush();
        let _ = std::fs::remove_file(settings_path());
        assert!(!load().install_notifications);
        s.install_notifications = true;
        save(&s);
        assert!(load().install_notifications);
        flush();
        assert!(settings_path().exists(), "flush leaves the settings on disk");
        let _ = std::fs::remove_file(settings_path());
    }

    #[test]
    fn sound_effects_default_to_enabled() {
        assert!(Settings::default().sound_effects);
    }

    #[test]
    fn theme_round_trip() {
        let original = load().theme;
        let test_theme = crate::app::ui::theme::ThemeId::Sunset;
        set_theme(test_theme);
        assert_eq!(load().theme, test_theme);
        set_theme(original);
    }

    #[test]
    fn parses_various_json_formats() {
        // Old JSON without theme field:
        let old_json = r#"{"sort_order":"recent","sort_direction":"desc","language":null,"install_notifications":true}"#;
        let s: Settings = serde_json::from_str(old_json).unwrap();
        assert_eq!(s.theme, crate::app::ui::theme::ThemeId::Midnight);

        // JSON with PascalCase theme:
        let pascal = r#"{"theme":"Sunset"}"#;
        let s: Settings = serde_json::from_str(pascal).unwrap();
        assert_eq!(s.theme, crate::app::ui::theme::ThemeId::Sunset);

        // JSON with lowercase theme:
        let lower = r#"{"theme":"sunset"}"#;
        let s: Settings = serde_json::from_str(lower).unwrap();
        assert_eq!(s.theme, crate::app::ui::theme::ThemeId::Sunset);

        // JSON with snake_case theme:
        let snake = r#"{"theme":"high_contrast"}"#;
        let s: Settings = serde_json::from_str(snake).unwrap();
        assert_eq!(s.theme, crate::app::ui::theme::ThemeId::HighContrast);

        // JSON with unknown/invalid theme:
        let invalid = r#"{"theme":"something_weird"}"#;
        let s: Settings = serde_json::from_str(invalid).unwrap();
        assert_eq!(s.theme, crate::app::ui::theme::ThemeId::Midnight);
        assert_eq!(s.psp_install_target, PspInstallTarget::Adrenaline);
        assert_eq!(s.psp_storage, PspStorage::Ux0);
        assert_eq!(s.psp_install_target.toggle(), PspInstallTarget::LiveArea);
        assert_eq!(s.psp_storage.toggle(), PspStorage::Uma0);
    }
}
