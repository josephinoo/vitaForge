pub mod detail_actions;
pub mod disk_lru;
pub mod i18n;
pub mod icons;
mod catalog_state;
mod install_flow;
pub(crate) mod install_queue;
mod modals;
pub(crate) use modals::update_all_answer;
mod settings_flow;
#[cfg(test)]
pub(crate) mod tests;
#[cfg(test)]
pub(crate) use tests::sort_tests;
mod roms_state;
pub use catalog_state::*;
pub use roms_state::*;
pub mod sysinfo;
pub mod text;
pub mod ui;
use crate::data::{self, AppEntry, Category, SortDirection, SortOrder};
use crate::input::{AppCommand, ContentTypeGroup, DataStep, DetailFocus, InputCommand, StoreTab};
use anyhow::Result;
use i18n::Language;
use icons::IconCache;
use tokio::sync::{oneshot, watch};
pub(super) fn tile_art_url(app: &AppEntry) -> Option<&str> {
    if app.platform.is_commercial() {
        app.cover_url.as_deref().or(app.icon_url.as_deref())
    } else {
        app.icon_url.as_deref().or(app.cover_url.as_deref())
    }
}

const MAX_PRECACHE_PER_LAUNCH: usize = 150;
/// The splash stays up until everything Home lists is in; a slow network can't hold it past this.
const BOOT_WAIT_LIMIT: std::time::Duration = std::time::Duration::from_secs(10);
/// Themes come from another site, which may be down: the splash gives them less.
const BOOT_THEMES_LIMIT: std::time::Duration = std::time::Duration::from_secs(4);
/// Whether Home can replace the splash. Swapping 8000+ entries or adding the themes under a visible
/// Home froze it for up to 2 s, so the catalog check, the scan and the themes finish first.
fn home_ready(waited: std::time::Duration, scanning: bool, online: bool, catalog_checked: bool, themes_in: bool) -> bool {
    let network_done = catalog_checked && (themes_in || waited >= BOOT_THEMES_LIMIT);
    waited >= BOOT_WAIT_LIMIT || (!scanning && (network_done || !online))
}
const CATALOG_REFRESH_EVERY: std::time::Duration = std::time::Duration::from_secs(600);
const CATALOG_RETRY_EMPTY_EVERY: std::time::Duration = std::time::Duration::from_secs(15);
fn precache_art_urls(apps: &[AppEntry]) -> Vec<String> {
    apps.iter()
        .filter_map(tile_art_url)
        .map(str::to_owned)
        .take(MAX_PRECACHE_PER_LAUNCH)
        .collect()
}
/// Home's first two banners and first two rows of tiles, in the size each is drawn.
fn home_art(catalog: &CatalogState) -> Vec<(u32, String)> {
    let first = || catalog.filtered_indices.iter().filter_map(|&i| catalog.apps.get(i));
    let banners = first().take(2).filter_map(ui::theme::backdrop_url).map(|url| (icons::HERO_SIDE, url.to_owned()));
    let tiles = first().take(12).filter_map(tile_art_url).map(|url| (icons::MAX_ICON_SIDE, url.to_owned()));
    banners.chain(tiles).collect()
}
fn precache_catalog_urls(catalog: &CatalogState) -> Vec<String> {
    // Home's banners first: they are the biggest thing on the first screen.
    let banners = catalog.filtered_indices.iter().take(if catalog.is_home() { ui::home::SLIDES } else { 0 });
    banners
        .filter_map(|&idx| catalog.apps.get(idx).and_then(ui::theme::backdrop_url))
        .chain(
            catalog
                .filtered_indices
                .iter()
                .chain(catalog.sorted_indices.iter())
                .filter_map(|&idx| catalog.apps.get(idx).and_then(tile_art_url)),
        )
        .map(str::to_owned)
        .take(MAX_PRECACHE_PER_LAUNCH)
        .collect()
}

/// A taiHEN action that runs on its second press.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TaiArm {
    Remove,
    Restore,
    ProfileApply,
    ProfileDelete,
}

/// True on the second press of the same action; a different action re-arms instead of confirming.
fn arm_twice(armed: &mut Option<TaiArm>, action: TaiArm) -> bool {
    if *armed == Some(action) {
        *armed = None;
        true
    } else {
        *armed = Some(action);
        false
    }
}




pub enum AppState {
    Loading,
    Catalog(CatalogState),
    Detail {
        app: AppEntry,
        previous: Box<CatalogState>,
        scroll_delta: f32,
        comments: Vec<data::api::Comment>,
        comments_loaded: bool,
        comment_entry_requested: bool,
        lightbox: Option<usize>,
        data_prompt: bool,
        /// See `data::with_data_language`; reset when the prompt opens.
        data_language: usize,
        data_step: DataStep,
        uninstall_prompt: bool,
        /// Name of the installed app this install would overwrite.
        clash_prompt: Option<String>,
        detail_focus: DetailFocus,
        verified_tab: bool,
    },
    Settings {
        previous: Box<CatalogState>,
        nav: ui::settings::SettingsNav,
    },
}
enum CatalogSource {
    Live(Vec<AppEntry>),
    /// The saved catalog stays: it is the current one (`checked`), or the server didn't answer.
    Unchanged { checked: bool },
    Failed,
}

const SELF_REPO_URL: &str = "https://github.com/josephinoo/vitaForge";
const SELF_UPDATE_ID: &str = "vitaforge_self_update";

#[derive(Debug, Clone, Default)]
pub struct AuthForm {
    pub is_register: bool,
    pub username: String,
    pub password: String,
    pub email: String,
}

#[derive(Debug, Clone)]
pub struct SelfUpdateInfo {
    pub tag: String,
    pub vpk_url: String,
}

/// Verifier modal draft: score kept as typed text so the field can be empty.
#[derive(Debug, Clone)]
pub struct VerifyDraft {
    pub score: String,
    pub note: String,
    pub installs: bool,
    pub works: bool,
    pub focus: usize,
}

/// Mirrors `App::pending_reboot` for the Home tile, which is drawn far from `App`.
pub static REBOOT_PENDING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub struct App {
    pub state: AppState,
    pub icons: IconCache,
    pub installed: crate::install::installed::InstalledIndex,
    pub lang: Language,
    pub install: Option<InstallJob>,
    pub self_update: Option<SelfUpdateInfo>,
    pub self_update_prompt: bool,
    pub needs_installed_rescan: bool,
    load_rx: Option<oneshot::Receiver<CatalogSource>>,
    /// The saved catalog, read and indexed off the UI thread at boot.
    cached_rx: Option<oneshot::Receiver<CatalogState>>,
    /// The boot scan compared against the saved catalog: scan again if a newer one arrives.
    scanned_saved: bool,
    /// A scan is running: Library and Updates are listed again when it ends.
    scan_seen: bool,
    theme_detail_rx: Option<oneshot::Receiver<(String, data::psvt::Detail)>>,
    themes_rx: Option<oneshot::Receiver<Option<Vec<AppEntry>>>>,
    themes_retry_at: std::time::Instant,
    /// Last search text sent to psvt.ovh.
    themes_searched: String,
    /// The next themes result replaces the list (sort changed) instead of extending it.
    themes_reorder: bool,
    themes_sort: data::psvt::Sort,
    load_started_at: std::time::Instant,
    /// The memory holds an older catalog than the card: the next refresh reads it all again.
    catalog_stale: bool,
    /// The saved catalog is read, but Home waits for the rest (see `home_ready`).
    pub pending_catalog: Option<(CatalogState, std::time::Instant)>,
    self_update_rx: Option<oneshot::Receiver<SelfUpdateInfo>>,
    comments_rx: Option<oneshot::Receiver<(String, Vec<data::api::Comment>)>>,
    /// Top-level comment id the OSK text will be posted under; None = new top-level comment.
    comment_reply_to: Option<String>,
    verification: Option<(String, data::api::Verification)>,
    verification_rx: Option<oneshot::Receiver<(String, data::api::Verification)>>,
    pub verify_modal: Option<VerifyDraft>,
    pub verify_entry: Option<crate::input::TextTarget>,
    social_rx: Option<oneshot::Receiver<(String, data::api::Social)>>,
    cache_stats_rx: Option<oneshot::Receiver<data::cache_manager::CacheStats>>,
    audio: crate::audio::AudioEngine,
    pub cache_stats: data::cache_manager::CacheStats,
    pub cache_notice: Option<String>,
    icons_need_clear: bool,
    pub purge_armed: bool,
    /// Set by the first ○ during a download; a second ○ within 3 s cancels it.
    pub cancel_armed_at: Option<std::time::Instant>,
    /// Scroll limit of the detail page as last drawn.
    detail_max_scroll: f32,
    detail_rating_at: f32,
    install_notifications: bool,
    psp_install_target: data::settings::PspInstallTarget,
    psp_storage: data::settings::PspStorage,
    pub roms_dirs: Vec<String>,
    /// Installs waiting for the running one, first in first out ("Update all" and ones added
    /// from a detail page share it). Saved to disk so a closed app can offer them again.
    install_queue: std::collections::VecDeque<AppEntry>,
    /// The queue was left from last time: it waits for ✕ in Downloads instead of starting alone.
    pub queue_held: bool,
    /// Install pressed while another runs: the app waiting for "queue it / next / cancel".
    pub queue_prompt: Option<AppEntry>,
    /// "Update all" waiting for a yes: how many apps it would update.
    pub update_all_prompt: Option<usize>,
    /// Settings: queue such installs straight away, no prompt.
    pub queue_without_asking: bool,
    /// A notification in the top-right corner: text, cover URL and when it was shown (see `theme::toast`).
    pub toast: Option<(String, Option<String>, std::time::Instant)>,
    /// Ids last written to disk, so the file is only rewritten when the queue changes.
    queue_saved: Vec<String>,
    /// An "Update all" batch is running: counts its results and reports them at the end.
    pub update_active: bool,
    /// Last look for PSP/PS1 PKGs the plugin finished (scanned off the UI thread).
    bg_pkg_check: std::time::Instant,
    bg_pkg_rx: Option<std::sync::mpsc::Receiver<Option<AppEntry>>>,
    pub update_total: usize,
    update_done: usize,
    update_failed: usize,
    uninstall_rx: Option<oneshot::Receiver<(String, String, Result<(), String>)>>,
    pub report_notice: Option<String>,
    /// Focused item while the report picker is open: a category, then Cancel, then Submit.
    pub report_modal: Option<usize>,
    pub downloads_modal: bool,
    pub bg_plugin_prompt: Option<crate::data::settings::BackgroundDownloadMode>,
    /// Send logs / Report problem going out, shown step by step until closed.
    pub send_job: Option<modals::SendJob>,
    /// Connection test (Wi-Fi/IP + Catalog/GitHub/Archive.org) running or awaiting dismiss.
    pub net_test_job: Option<modals::NetTestJob>,
    /// When to offer the beta background plugin on Home: set once per launch, cleared when shown.
    bg_plugin_offer_at: Option<std::time::Instant>,
    pub downloads_cursor: usize,
    pub filter_picker: Option<FilterPicker>,
    /// The checked category.
    pub report_choice: usize,
    /// The IME is up for the report message.
    pub report_entry: bool,
    /// Name of the profile being renamed while the keyboard is open.
    pub profile_rename: Option<String>,
    pub last_input_at: std::time::Instant,
    pub auth_input_target: Option<crate::input::TextTarget>,
    pub auth_form: AuthForm,
    pub auth_busy: bool,
    pub auth_status_message: Option<(String, bool)>, // (message, is_error)
    auth_rx: Option<oneshot::Receiver<Result<crate::data::auth::AuthSession, String>>>,
    /// Game Verifier application status (`unavailable` when the lookup failed); `None` = not fetched yet.
    pub verifier_status: Option<String>,
    verifier_rx: Option<oneshot::Receiver<Result<String, String>>>,
    restart_at: Option<std::time::Instant>,
    /// config.txt, the plugin registry and the backups, as Settings › Plugins shows them.
    pub tai: Option<crate::install::tai::Snapshot>,
    /// Catalog ids of registry plugins with a newer catalog version.
    pub tai_outdated: Vec<String>,
    /// config.txt changed since boot: taiHEN only rereads it on a reboot.
    pub pending_reboot: bool,
    pub reboot_armed: bool,
    /// △ remove in the plugin list / ✕ restore in the backups: the first press arms.
    /// The taiHEN action waiting for its second press; another action (or row) starts over.
    pub tai_armed: Option<TaiArm>,
    /// News in the console's language, newest first; empty until the server answers.
    pub news: Vec<data::news::Shown>,
    /// As sent, every language: picking another language in Settings re-reads it.
    news_raw: Vec<data::news::Item>,
    news_rx: Option<oneshot::Receiver<Vec<data::news::Item>>>,
    pub news_seen: data::news::Seen,
    /// The News modal: which item, and whether it's open for reading.
    pub news_view: Option<NewsView>,
    /// Which urgent item the pop-up shows; ✕ closes it until the app opens again.
    pub urgent_cursor: usize,
    pub urgent_scroll: f32,
    urgent_closed: bool,
    /// Log out is the one account action you can't undo from the console: ✕ twice.
    pub logout_armed: bool,
    /// The game page START left from; leaving Settings goes back to it, like the PS quick menu.
    settings_return: Option<AppState>,
    pub tai_notice: Option<String>,
    pub tai_notice_error: bool,
    /// config.txt as it was when □ picked a line up; the reorder is saved on ✕.
    tai_move_base: Option<String>,
    refresh_due_at: std::time::Instant,
    updatable_cache: std::sync::Mutex<Option<((u64, usize), usize)>>,
    pub roms: RomsUiState,
}

const LOAD_WATCHDOG: std::time::Duration = std::time::Duration::from_secs(60);
pub struct InstallJob {
    pub app_id: String,
    pub app_id_title: String,
    pub title: String,
    pub progress: crate::install::Progress,
    rx: watch::Receiver<crate::install::Progress>,
    cancel: std::sync::Arc<std::sync::atomic::AtomicBool>,
    /// What to offer again if the app closes mid-install; `None` for the store's own update
    /// and for PKGs the plugin already downloaded (those come back on their own).
    queued_entry: Option<AppEntry>,
}

/// One ↑/↓ press while reading a news item.
const NEWS_SCROLL_STEP: f32 = 48.0;

/// The News modal's place: the list, or one item open for reading.
#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub struct NewsView {
    pub cursor: usize,
    pub reading: bool,
    pub scroll: f32,
}

/// Asks the server for news once; a failure just leaves News empty this session.
fn spawn_news() -> oneshot::Receiver<Vec<data::news::Item>> {
    let (tx, rx) = oneshot::channel();
    tokio::spawn(async move {
        tokio::time::sleep(AFTER_HOME).await;
        match data::api::fetch_news().await {
            Ok(items) => {
                let _ = tx.send(items);
            }
            Err(err) => crate::install::log_file(&format!("news fetch failed: {err:#}")),
        }
    });
    rx
}

/// The saved catalog as soon as it is read, then what the server says about it. Only without a
/// saved one does the first screen wait for the network.
fn spawn_boot_catalog() -> (oneshot::Receiver<CatalogState>, oneshot::Receiver<CatalogSource>) {
    let (cached_tx, cached_rx) = oneshot::channel();
    let (tx, rx) = oneshot::channel();
    tokio::spawn(async move {
        // Build CatalogState on the blocking pool: sorting/indexing 8500+ entries on the UI thread froze tick() for ~1.8 s.
        let saved = tokio::task::spawn_blocking(|| {
            data::api::load_catalog_for_boot().map(|(apps, version)| {
                let count = apps.len();
                (CatalogState::new(apps), count, version)
            })
        })
        .await
        .unwrap_or(None);
        let result = if let Some((catalog, count, version)) = saved {
            crate::install::log_boot(&format!("saved catalog read, {count} entries"));
            let _ = cached_tx.send(catalog);
            // First, and only now that Home has its list: likes and ratings come with the snapshot,
            // and an expired token would silently bring it without them.
            data::api::renew_session(None).await;
            match data::api::fetch_newer_catalog(&version).await {
                Ok(Some(apps)) => CatalogSource::Live(apps),
                Ok(None) => CatalogSource::Unchanged { checked: true },
                Err(err) => {
                    crate::install::log_file(&format!("catalog check failed, keeping the saved one: {err:#}"));
                    CatalogSource::Unchanged { checked: false }
                }
            }
        } else {
            drop(cached_tx);
            tokio::spawn(data::api::renew_session(None));
            match data::api::fetch_catalog().await {
                Ok(apps) if !apps.is_empty() => CatalogSource::Live(apps),
                Ok(_) => CatalogSource::Failed,
                Err(err) => {
                    crate::install::log_file(&format!("live catalog fetch failed: {err:#}"));
                    CatalogSource::Failed
                }
            }
        };
        let _ = tx.send(result);
    });
    (cached_rx, rx)
}

/// What the network does for the rest of the session waits this long after Home shows.
const AFTER_HOME: std::time::Duration = std::time::Duration::from_secs(1);

impl App {
    /// News and the store's own update: nothing on the first screen needs them, so they don't
    /// compete with it for the Wi-Fi and the CPU.
    fn start_after_home(&mut self) {
        self.news_rx = Some(spawn_news());
        let (tx, rx) = oneshot::channel();
        self.self_update_rx = Some(rx);
        tokio::spawn(async move {
            tokio::time::sleep(AFTER_HOME).await;
            let Some(release) = crate::install::github::latest_release(SELF_REPO_URL).await else {
                return;
            };
            if crate::install::github::is_remote_newer(&release.tag, env!("CARGO_PKG_VERSION")) {
                let _ = tx.send(SelfUpdateInfo { tag: release.tag, vpk_url: release.vpk_url });
            }
        });
    }
    pub fn new() -> Result<Self> {
        let (cached_rx, rx) = spawn_boot_catalog();
        let settings = data::settings::load();
        ui::theme::set_theme(settings.theme);
        ui::theme::set_reduce_motion(settings.reduce_motion);
        crate::install::log_file(&format!("boot: applied theme {:?} from settings", settings.theme));
        // So catalog outdated scans compare semver against this build, not missing SFO APP_VER.
        crate::install::installed::stamp_running_self();
        crate::install::bg_jobs::write_strings(settings.language.unwrap_or_else(Language::detect));
        Ok(Self {
            state: AppState::Loading,
            icons: IconCache::new(),
            installed: crate::install::installed::InstalledIndex::new(),
            lang: settings.language.unwrap_or_else(Language::detect),
            install: None,
            self_update: None,
            self_update_prompt: false,
            needs_installed_rescan: true,
            load_rx: Some(rx),
            cached_rx: Some(cached_rx),
            scanned_saved: false,
            scan_seen: false,
            theme_detail_rx: None,
            themes_rx: None,
            themes_retry_at: std::time::Instant::now(),
            themes_searched: String::new(),
            themes_reorder: false,
            themes_sort: data::psvt::Sort::default(),
            load_started_at: std::time::Instant::now(),
            catalog_stale: false,
            pending_catalog: None,
            self_update_rx: None,
            comments_rx: None,
            comment_reply_to: None,
            verification: None,
            verification_rx: None,
            verify_modal: None,
            verify_entry: None,
            social_rx: None,
            cache_stats_rx: None,
            audio: crate::audio::AudioEngine::new(settings.sound_effects),
            cache_stats: data::cache_manager::CacheStats::default(),
            cache_notice: None,
            purge_armed: false,
            news: Vec::new(),
            news_raw: Vec::new(),
            news_rx: None,
            news_seen: data::news::Seen::load(),
            news_view: None,
            urgent_cursor: 0,
            urgent_scroll: 0.0,
            urgent_closed: false,
            logout_armed: false,
            settings_return: None,
            cancel_armed_at: None,
            detail_max_scroll: 0.0,
            detail_rating_at: 0.0,
            icons_need_clear: false,
            install_notifications: settings.install_notifications,
            psp_install_target: settings.psp_install_target,
            psp_storage: settings.psp_storage,
            roms_dirs: data::settings::all_roms_dirs(&settings),
            install_queue: {
                let left = install_queue::load();
                if !left.is_empty() {
                    let lang = settings.language.unwrap_or_else(Language::detect);
                    crate::install::notify::send(&lang.tr_args("queue-left", &[("count", &left.len().to_string())]));
                }
                left.into()
            },
            queue_held: true,
            toast: None,
            queue_prompt: None,
            update_all_prompt: None,
            queue_without_asking: settings.queue_without_asking,
            queue_saved: Vec::new(),
            update_active: false,
            bg_pkg_check: std::time::Instant::now(),
            bg_pkg_rx: None,
            update_total: 0,
            update_done: 0,
            update_failed: 0,
            uninstall_rx: None,
            report_notice: None,
            report_modal: None,
            downloads_modal: false,
            bg_plugin_prompt: None,
            send_job: None,
            net_test_job: None,
            bg_plugin_offer_at: None,
            downloads_cursor: 0,
            filter_picker: None,
            report_choice: 0,
            report_entry: false,
            profile_rename: None,
            last_input_at: std::time::Instant::now(),
            auth_input_target: None,
            auth_form: AuthForm::default(),
            auth_busy: false,
            auth_status_message: None,
            auth_rx: None,
            verifier_status: None,
            verifier_rx: None,
            restart_at: None,
            tai: None,
            tai_outdated: Vec::new(),
            pending_reboot: false,
            reboot_armed: false,
            tai_armed: None,
            tai_notice: None,
            tai_notice_error: false,
            tai_move_base: None,
            refresh_due_at: std::time::Instant::now() + CATALOG_REFRESH_EVERY,
            updatable_cache: std::sync::Mutex::new(None),
            roms: RomsUiState::new(),
        })
    }
    /// `if_newer`: only a small version request when the saved catalog is still the server's.
    fn spawn_catalog_fetch(&mut self, if_newer: bool) {
        let (tx, rx) = oneshot::channel();
        tokio::spawn(async move {
            if if_newer && data::api::saved_catalog_is_current().await {
                let _ = tx.send(CatalogSource::Unchanged { checked: true });
                return;
            }
            let result = match data::source::fetch_live().await {
                Ok(apps) if !apps.is_empty() => CatalogSource::Live(apps),
                Ok(_) => CatalogSource::Failed,
                Err(err) => {
                    crate::install::log_file(&format!("live catalog fetch failed: {err:#}"));
                    eprintln!("live catalog fetch failed: {err:#}");
                    CatalogSource::Failed
                }
            };
            let _ = tx.send(result);
        });
        self.load_rx = Some(rx);
        self.load_started_at = std::time::Instant::now();
    }
    /// Which of these themes are installed: two file opens each, so not on the UI thread.
    fn check_themes(&self, themes: Vec<AppEntry>) {
        let installed = self.installed.clone();
        tokio::task::spawn_blocking(move || installed.add_themes(&themes));
    }
    /// Scrolling toward the end of the Themes tab pulls the next psvt.ovh page.
    fn page_themes(&mut self, ctx: &egui::Context) {
        // Taken only where they can be listed; until then they wait in the channel.
        if let Some(rx) = &mut self.themes_rx
            && matches!(self.state, AppState::Catalog(_))
            && let Ok(result) = rx.try_recv()
        {
            self.themes_rx = None;
            if result.is_none() {
                // Out of pages (or nothing loaded yet): don't ask again every frame.
                self.themes_retry_at = std::time::Instant::now() + std::time::Duration::from_secs(30);
            }
            let reorder = std::mem::take(&mut self.themes_reorder);
            if let (Some(themes), AppState::Catalog(catalog)) = (result, &mut self.state) {
                let fresh = if reorder {
                    // A new sort order: the whole theme list is replaced (catalog entries stay as they are).
                    let mut apps: Vec<AppEntry> = catalog.apps.iter().filter(|a| a.platform != data::Platform::Theme).cloned().collect();
                    apps.extend(themes.iter().cloned());
                    catalog.replace_apps(apps);
                    themes
                } else {
                    // A page or search results: append only what's new; no catalog-wide rescan.
                    catalog.append_themes(themes)
                };
                self.icons.precache_background(precache_art_urls(&fresh));
                self.check_themes(fresh);
                ctx.request_repaint();
            }
        }
        // The total arrives in the background; refresh the sidebar number when it does.
        if let AppState::Catalog(catalog) = &mut self.state
            // Home has no Theme row: a missing row must not count as 0, or this reruns the full catalog scan every frame.
            && catalog.group_category_counts.iter().find(|(c, _)| *c == data::Category::Theme).is_some_and(|&(_, n)| data::psvt::total() > n)
        {
            catalog.recompute_group_counts();
        }
        if self.themes_rx.is_some() || self.install_busy() {
            return;
        }
        let AppState::Catalog(catalog) = &self.state else { return };
        // Searching, sorting and paging only matter while browsing; on Library/Updates the content group
        // is still Themes from before, and loading pages there would rebuild those tabs' lists.
        if catalog.tab != StoreTab::Categories {
            return;
        }
        // The site orders the whole list; sorting only the loaded pages would rank 60 random themes.
        if catalog.content_type_group == ContentTypeGroup::Themes {
            let wanted = match catalog.sort_order {
                SortOrder::Downloads => data::psvt::Sort::Downloads,
                SortOrder::Rating => data::psvt::Sort::Popular,
                SortOrder::Name => data::psvt::Sort::Title,
                SortOrder::Recent | SortOrder::Size => data::psvt::Sort::Newest,
            };
            if wanted != self.themes_sort && data::psvt::set_sort(wanted) {
                self.themes_sort = wanted;
                self.themes_reorder = true;
                let (tx, rx) = oneshot::channel();
                tokio::spawn(async move {
                    let _ = tx.send(Some(data::psvt::fetch().await));
                });
                self.themes_rx = Some(rx);
                return;
            }
        }
        let query = catalog.search_query.trim().to_lowercase();
        if catalog.content_type_group == ContentTypeGroup::Themes && query != self.themes_searched {
            self.themes_searched = query.clone();
            if !query.is_empty() {
                // Search the whole site, not just the pages loaded so far.
                data::psvt::begin_search();
                let (tx, rx) = oneshot::channel();
                tokio::spawn(async move {
                    let _ = tx.send(data::psvt::search_merge(&query).await);
                });
                self.themes_rx = Some(rx);
                return;
            }
        }
        if std::time::Instant::now() < self.themes_retry_at {
            return;
        }
        if catalog.content_type_group == ContentTypeGroup::Themes
            && query.is_empty()
            && catalog.selected + data::psvt::LOAD_AHEAD >= catalog.filtered_indices.len()
        {
            let (tx, rx) = oneshot::channel();
            tokio::spawn(async move {
                let _ = tx.send(data::psvt::load_more().await);
            });
            self.themes_rx = Some(rx);
        }
    }
    fn refresh_cache_stats(&mut self) {
        let (tx, rx) = oneshot::channel();
        tokio::task::spawn_blocking(move || {
            let stats = data::cache_manager::compute_cache_stats();
            let _ = tx.send(stats);
        });
        self.cache_stats_rx = Some(rx);
    }
    pub fn cancel_armed(&self) -> bool {
        self.cancel_armed_at.is_some_and(|at| at.elapsed() < std::time::Duration::from_secs(3))
    }
    /// What "update all" would install: homebrew and plugins with a newer
    /// version, no extra data to pick, never the store itself.
    pub fn can_mark_updated(&self, entry: &AppEntry) -> bool {
        self.installed.state(entry) == crate::install::installed::InstallState::Outdated
            && !matches!(entry.platform, crate::data::Platform::Plugin | crate::data::Platform::Theme)
            && !crate::install::is_self(entry)
    }
    pub fn is_updatable(&self, entry: &AppEntry) -> bool {
        self.installed.state(entry) == crate::install::installed::InstallState::Outdated
            && matches!(
                entry.platform,
                crate::data::Platform::Vita | crate::data::Platform::Plugin
            )
            && entry.data_url.is_none()
            && !entry.download_url.is_empty()
            && detail_actions::removable_or_plugin(entry)
    }
    pub fn updatable_count(&self, apps: &[AppEntry]) -> usize {
        let (_, outdated) = self.installed.counts();
        if outdated == 0 {
            return 0;
        }
        // generation moves on every scan publish, even when the totals stay equal
        let key = (self.installed.generation(), apps.len());
        let mut cache = self.updatable_cache.lock().unwrap();
        if let Some((cached_key, count)) = *cache
            && cached_key == key
        {
            return count;
        }
        let mut seen = std::collections::HashSet::new();
        let count = apps
            .iter()
            .filter(|entry| self.is_updatable(entry))
            .filter(|entry| seen.insert(crate::install::installed::index_key(entry)))
            .count();
        *cache = Some((key, count));
        count
    }
    fn tai_ok(&mut self, notice: String) {
        self.tai_notice = Some(notice);
        self.tai_notice_error = false;
    }
    fn tai_error(&mut self, notice: String) {
        self.tai_notice = Some(notice);
        self.tai_notice_error = true;
    }
    /// The install job, running or finished, is this page's: its modal covers the page's buttons.
    /// Another app's job must not disable them.
    fn owns_install(&self, entry: &AppEntry) -> bool {
        self.install.as_ref().is_some_and(|job| job.app_id == entry.id)
    }
    pub fn install_busy(&self) -> bool {
        self.install.as_ref().is_some_and(|job| !job.progress.is_finished())
    }
    /// Idle this long with an install running and the OLED saver takes over the screen.
    pub const DIM_AFTER: std::time::Duration = std::time::Duration::from_secs(60);
    pub fn is_dimmed(&self) -> bool {
        self.install_busy() && self.last_input_at.elapsed() >= Self::DIM_AFTER
    }
    pub fn tick(&mut self, ctx: &egui::Context) -> Result<()> {
        if self.restart_at.is_some_and(|at| std::time::Instant::now() >= at) {
            self.restart_at = None;
            if let Err(err) = crate::install::lifecycle::restart_self() {
                crate::install::log_file(&format!("restart after self-update failed: {err:#}"));
                crate::install::notify::send(self.lang.notify_restart_manual());
            }
        }
        if self.icons_need_clear {
            self.icons.clear_resident(ctx);
            self.icons_need_clear = false;
        }
        self.icons.publish_completed(ctx);
        self.roms.poll();
        if let (Some(rx), Some((catalog, _))) = (&mut self.themes_rx, &mut self.pending_catalog)
            && let Ok(themes) = rx.try_recv()
        {
            self.themes_rx = None;
            let fresh = catalog.append_themes(themes.unwrap_or_default());
            self.icons.precache_background(precache_art_urls(&fresh));
            self.check_themes(fresh);
        }
        if let Some((_, since)) = &self.pending_catalog
            && home_ready(
                since.elapsed(),
                self.installed.is_scanning(),
                crate::net::is_online(),
                self.load_rx.is_none(),
                self.themes_rx.is_none(),
            )
            && matches!(self.state, AppState::Loading)
        {
            let (catalog, _) = self.pending_catalog.take().expect("checked above");
            self.state = AppState::Catalog(catalog);
            crate::install::log_boot("Home shown");
            if crate::net::clock_is_wrong() {
                crate::install::log_file("the console's date is wrong, asked the user to fix it");
                let text = self.lang.tr("clock-wrong");
                // The toast is gone in 3 s; the system notification stays.
                crate::install::notify::send(&text);
                self.toast = Some((text, None, std::time::Instant::now()));
            }
            self.start_after_home();
            // wait so bg_plugin::status() replaces its first no-I/O guess with the real state
            self.bg_plugin_offer_at = Some(std::time::Instant::now() + std::time::Duration::from_secs(2));
            ctx.request_repaint();
        }
        self.maybe_offer_bg_plugin(ctx);
        let scanning = self.installed.is_scanning();
        if std::mem::replace(&mut self.scan_seen, scanning) && !scanning
            && let AppState::Catalog(catalog) = &mut self.state
            && matches!(catalog.tab, StoreTab::Library | StoreTab::Updates)
        {
            catalog.reapply_install_filter(&self.installed);
        }
        if self.needs_installed_rescan {
            let entries: &[AppEntry] = match &self.state {
                AppState::Catalog(catalog) => &catalog.apps,
                AppState::Detail { previous, .. } | AppState::Settings { previous, .. } => &previous.apps,
                AppState::Loading => &[],
            };
            if self.installed.force_refresh(ctx, entries) {
                self.needs_installed_rescan = false;
                let plugins = plugin_entries(entries);
                self.refresh_tai_with(&plugins);
                if let AppState::Catalog(catalog) = &mut self.state {
                    match catalog.tab {
                        StoreTab::Library => catalog.apply_install_filter(&self.installed, false),
                        StoreTab::Updates => catalog.apply_install_filter(&self.installed, true),
                        _ => {}
                    }
                }
            }
        }
        if let Some(job) = &mut self.install {
            let previous = std::mem::replace(&mut job.progress, job.rx.borrow_and_update().clone());
            if previous != job.progress && job.progress == crate::install::Progress::Restarting {
                self.restart_at = Some(std::time::Instant::now() + std::time::Duration::from_millis(1500));
            }
            if previous != job.progress && job.progress == crate::install::Progress::RebootRequired {
                crate::install::requirements::invalidate_all();
                self.pending_reboot = true;
                REBOOT_PENDING.store(true, std::sync::atomic::Ordering::Relaxed);
                self.needs_installed_rescan = true;
                if self.install_notifications {
                    crate::install::notify::install_finished(self.lang, &job.title);
                }
            }
            if previous != job.progress
                && matches!(
                    job.progress,
                    crate::install::Progress::Done | crate::install::Progress::DataQueued
                )
            {
                self.installed.mark_installed(&job.app_id_title);
                crate::install::requirements::invalidate_all();
                if job.progress == crate::install::Progress::Done {
                    let art = job.queued_entry.as_ref().and_then(tile_art_url).map(str::to_owned);
                    self.toast = Some((self.lang.tr_args("install-done-toast", &[("title", &job.title)]), art, std::time::Instant::now()));
                }
                if self.install_notifications {
                    if job.progress == crate::install::Progress::DataQueued {
                        crate::install::notify::install_data_queued(self.lang, &job.title);
                    } else {
                        crate::install::notify::install_finished(self.lang, &job.title);
                    }
                }
                let app_id = job.app_id.clone();
                tokio::spawn(async move {
                    if let Err(err) = data::api::notify_install(&app_id).await {
                        eprintln!("install counter notify failed: {err:#}");
                    }
                });
            } else if let crate::install::Progress::Failed(reason) = &job.progress
                && previous != job.progress
            {
                if self.install_notifications {
                    crate::install::notify::install_failed(self.lang, &job.title, &crate::install::failure_reason(self.lang, reason));
                }
            }
        }
        self.advance_install_queue();
        self.save_install_queue();
        self.install_finished_bg_pkgs();
        if let Some(rx) = &mut self.uninstall_rx
            && let Ok((key, name, result)) = rx.try_recv()
        {
            self.uninstall_rx = None;
            match result {
                Ok(()) => {
                    if key.starts_with("PLUGIN-") {
                        self.pending_reboot = true;
                        REBOOT_PENDING.store(true, std::sync::atomic::Ordering::Relaxed);
                    }
                    self.installed.mark_removed(&key);
                    crate::install::requirements::invalidate_all();
                    self.needs_installed_rescan = true;
                    crate::install::notify::send(&self.lang.notify_uninstalled(&name));
                }
                Err(reason) => {
                    eprintln!("uninstall of {name} failed: {reason}");
                    crate::install::notify::send(&self.lang.notify_uninstall_failed(&name));
                }
            }
            ctx.request_repaint();
        }
        if let Some(rx) = &mut self.self_update_rx
            && let Ok(info) = rx.try_recv()
        {
            self.self_update_rx = None;
            if self.install_notifications {
                crate::install::notify::self_update_available(self.lang, &info.tag);
            }
            self.self_update = Some(info);
            self.self_update_prompt = true;
            self.audio.play(crate::audio::Sfx::ShowModal);
            ctx.request_repaint();
        }
        if let Some(rx) = &mut self.social_rx
            && let Ok((app_id, social)) = rx.try_recv()
        {
            self.social_rx = None;
            if let AppState::Detail { app, .. } = &mut self.state
                && app.id == app_id
            {
                app.rating = social.average_rating;
                app.ratings_count = social.ratings_count;
                app.likes_count = social.likes_count;
                app.user_liked = social.user_liked;
                app.user_rating = social.user_rating;
                ctx.request_repaint();
            }
        }
        if let Some(rx) = &mut self.theme_detail_rx
            && let Ok((id, d)) = rx.try_recv()
        {
            self.theme_detail_rx = None;
            if let AppState::Detail { app, .. } = &mut self.state
                && app.id == id
            {
                if !d.version.is_empty() {
                    app.version = d.version;
                }
                if !d.author.is_empty() {
                    app.author = d.author;
                }
                if d.downloads > 0 {
                    app.downloads = d.downloads;
                }
                if d.size_bytes > 0 {
                    app.size_bytes = d.size_bytes;
                }
                if !d.tags.is_empty() {
                    app.description = d.tags.iter().map(|t| format!("#{t}")).collect::<Vec<_>>().join("  ");
                }
                app.overview = [("Validation", d.validation), ("Added", d.added)]
                    .into_iter()
                    .filter(|(_, v)| !v.is_empty())
                    .map(|(k, v)| (k.to_owned(), v))
                    .collect();
                if app.overview.is_empty() {
                    // Marks the detail as answered, so the page stops showing placeholders.
                    app.overview.push(("Source".to_owned(), "psvt.ovh".to_owned()));
                }
                ctx.request_repaint();
            }
        }
        if let Some(rx) = &mut self.auth_rx
            && let Ok(result) = rx.try_recv()
        {
            self.auth_rx = None;
            self.auth_busy = false;
            match result {
                Ok(session) => {
                    self.auth_status_message = Some((format!("Conectado como {}", session.username), false));
                    self.auth_form.password.clear();
                    self.audio.play(crate::audio::Sfx::Activation);
                }
                Err(err) => {
                    self.auth_status_message = Some((err, true));
                    self.audio.play(crate::audio::Sfx::HideModal);
                }
            }
            ctx.request_repaint();
        }
        self.sync_account_rows();
        if self.verifier_status.is_none()
            && self.verifier_rx.is_none()
            && crate::data::auth::is_logged_in()
            && matches!(&self.state, AppState::Settings { .. })
        {
            let (tx, rx) = oneshot::channel();
            self.verifier_rx = Some(rx);
            tokio::spawn(async move {
                let status = crate::data::api::verifier_application_status().await;
                let _ = tx.send(Ok(status.unwrap_or_else(|_| "unavailable".to_owned())));
            });
        }
        if let Some(rx) = &mut self.verifier_rx
            && let Ok(result) = rx.try_recv()
        {
            self.verifier_rx = None;
            match result {
                Ok(status) => self.verifier_status = Some(status),
                Err(err) => self.auth_status_message = Some((err, true)),
            }
            ctx.request_repaint();
        }
        if let Some(rx) = &mut self.news_rx
            && let Ok(items) = rx.try_recv()
        {
            self.news_rx = None;
            self.news_raw = items;
            self.news = data::news::localize(self.news_raw.clone(), self.lang.code());
            self.news_seen.save(&self.news);
            ctx.request_repaint();
        }
        if let Some(rx) = &mut self.verification_rx
            && let Ok((app_id, v)) = rx.try_recv()
        {
            self.verification_rx = None;
            if matches!(&self.state, AppState::Detail { app, .. } if app.id == app_id) {
                self.verification = Some((app_id, v));
                ctx.request_repaint();
            }
        }
        if let Some(rx) = &mut self.comments_rx
            && let Ok((app_id, fetched)) = rx.try_recv()
        {
            self.comments_rx = None;
            if let AppState::Detail { app, comments, comments_loaded, .. } = &mut self.state
                && app.id == app_id
            {
                app.comments_count = fetched.len() as u32;
                *comments = fetched;
                *comments_loaded = true;
                ctx.request_repaint();
            }
        }
        if let Some(rx) = &mut self.cache_stats_rx
            && let Ok(stats) = rx.try_recv()
        {
            self.cache_stats_rx = None;
            self.cache_stats = stats;
            ctx.request_repaint();
        }
        self.page_themes(ctx);
        // The version probe is one small request; the snapshot is only downloaded when it changed.
        if self.load_rx.is_none()
            && matches!(self.state, AppState::Catalog(_))
            && !self.install_busy()
            && std::time::Instant::now() >= self.refresh_due_at
        {
            self.refresh_due_at = std::time::Instant::now() + CATALOG_REFRESH_EVERY;
            // Reading 8000+ unchanged entries again just to compare them froze Home every 10 minutes.
            let stale = std::mem::take(&mut self.catalog_stale);
            self.spawn_catalog_fetch(!stale && !matches!(&self.state, AppState::Catalog(c) if c.apps.is_empty()));
        }
        if matches!(self.state, AppState::Loading)
            && self.pending_catalog.is_none()
            && !self.install_busy()
            && let Some(rx) = &mut self.cached_rx
            && let Ok(catalog) = rx.try_recv()
        {
            self.cached_rx = None;
            self.scanned_saved = true;
            self.icons.remember_home(home_art(&catalog));
            self.icons.precache_background(precache_catalog_urls(&catalog));
            self.hold_for_scan(ctx, catalog);
        }
        let Some(rx) = &mut self.load_rx else { return Ok(()) };
        match rx.try_recv() {
            Ok(CatalogSource::Unchanged { checked }) => {
                self.load_rx = None;
                self.scanned_saved &= !checked;
                self.catalog_stale |= !checked;
            }
            Ok(CatalogSource::Live(mut apps)) => {
                self.load_rx = None;
                if self.install_busy() {
                    self.catalog_stale = true;
                    self.refresh_due_at = std::time::Instant::now() + std::time::Duration::from_secs(30);
                } else {
                    // The boot fetch comes without themes: keep the ones already loaded.
                    if !apps.iter().any(|a| a.platform == data::Platform::Theme) {
                        apps.extend(data::psvt::loaded_themes());
                    }
                    if std::mem::take(&mut self.scanned_saved) && !matches!(self.state, AppState::Loading) {
                        self.installed.force_refresh(ctx, &apps);
                    }
                    match &mut self.state {
                        AppState::Loading => {
                            let catalog = CatalogState::new(apps);
                            self.icons.remember_home(home_art(&catalog));
                            self.icons.precache_background(precache_catalog_urls(&catalog));
                            self.hold_for_scan(ctx, catalog);
                        }
                        // A catalog refresh keeps the known install states: scans run on entry only.
                        AppState::Catalog(catalog) => {
                            catalog.replace_apps(apps);
                            if catalog.tab != StoreTab::Categories {
                                catalog.apply_install_filter(&self.installed, catalog.tab == StoreTab::Updates);
                            }
                            if catalog.is_home() && catalog.search_query.is_empty() {
                                self.icons.remember_home(home_art(catalog));
                            }
                            self.icons.precache_background(precache_catalog_urls(catalog));
                        }
                        AppState::Detail { previous, .. } | AppState::Settings { previous, .. } => {
                            previous.replace_apps(apps);
                            if previous.tab != StoreTab::Categories {
                                previous.apply_install_filter(&self.installed, previous.tab == StoreTab::Updates);
                            }
                        }
                    }
                    ctx.request_repaint();
                }
            }
            Ok(CatalogSource::Failed) => {
                self.load_rx = None;
                if matches!(self.state, AppState::Loading) && self.pending_catalog.is_none() && !self.install_busy() {
                    let apps = data::api::load_cached_catalog_sync().unwrap_or_default();
                    eprintln!("live catalog fetch failed; fallback to {} cached entries", apps.len());
                    if apps.is_empty() {
                        self.refresh_due_at = std::time::Instant::now() + CATALOG_RETRY_EMPTY_EVERY;
                    }
                    self.hold_for_scan(ctx, CatalogState::new(apps));
                } else if matches!(&self.state, AppState::Catalog(c) if c.apps.is_empty()) {
                    self.refresh_due_at = std::time::Instant::now() + CATALOG_RETRY_EMPTY_EVERY;
                }
            }
            Err(oneshot::error::TryRecvError::Empty) => {
                if matches!(self.state, AppState::Loading)
                    && self.pending_catalog.is_none()
                    && self.load_started_at.elapsed() >= LOAD_WATCHDOG
                {
                    let apps = data::api::load_cached_catalog_sync().unwrap_or_default();
                    if !apps.is_empty() {
                        crate::install::log_file(&format!(
                            "catalog fetch passed {}s; showing {} cached entries while download continues",
                            LOAD_WATCHDOG.as_secs(),
                            apps.len(),
                        ));
                        self.hold_for_scan(ctx, CatalogState::new(apps));
                    } else {
                        // No cache to show: without this the file was read again on every frame until the fetch ended.
                        self.load_started_at = std::time::Instant::now();
                    }
                }
            }
            Err(oneshot::error::TryRecvError::Closed) => self.load_rx = None,
        }
        Ok(())
    }
    fn maybe_offer_bg_plugin(&mut self, ctx: &egui::Context) {
        use crate::data::settings::BackgroundDownloadMode;
        use crate::install::bg_plugin::{self, PluginStatus};
        let Some(at) = self.bg_plugin_offer_at else { return };
        let on_home = matches!(&self.state, AppState::Catalog(c) if c.tab == StoreTab::Categories);
        let busy = self.self_update_prompt
            || self.verify_modal.is_some()
            || self.downloads_modal
            || self.filter_picker.is_some()
            || self.bg_plugin_prompt.is_some()
            || self.install_busy();
        if std::time::Instant::now() < at || !on_home || busy {
            ctx.request_repaint_after(std::time::Duration::from_millis(500));
            return;
        }
        self.bg_plugin_offer_at = None;
        let settings = crate::data::settings::load();
        let status = bg_plugin::status();
        // Only ask when the user turned background mode on and the plugin is missing/outdated; never offer it unasked (in-app is the default).
        let broken = settings.bg_download_mode != BackgroundDownloadMode::Off
            && matches!(status, PluginStatus::NotInstalled | PluginStatus::UpdateAvailable);
        let wanted = crate::data::settings::BG_DOWNLOADS_AVAILABLE && broken;
        if wanted {
            self.bg_plugin_prompt = Some(BackgroundDownloadMode::DownloadAndInstall);
            self.audio.play(crate::audio::Sfx::ShowModal);
            ctx.request_repaint();
        }
    }
    /// Starts the installed scan and the themes, and keeps the splash up until they end (see `home_ready`).
    fn hold_for_scan(&mut self, ctx: &egui::Context, catalog: CatalogState) {
        self.installed.force_refresh(ctx, &catalog.apps);
        // This scan is the boot scan: don't run a second one once Home shows.
        self.needs_installed_rescan = false;
        if self.pending_catalog.is_none() {
            let (tx, rx) = oneshot::channel();
            self.themes_rx = Some(rx);
            tokio::spawn(async move {
                let _ = tx.send(Some(data::psvt::fetch().await));
            });
        }
        let since = self.pending_catalog.take().map_or_else(std::time::Instant::now, |(_, at)| at);
        self.pending_catalog = Some((catalog, since));
        ctx.request_repaint();
    }
    fn run_self_update(&mut self) -> Result<()> {
        self.self_update_prompt = false;
        let busy = self.install.as_ref().is_some_and(|job| !job.progress.is_finished());
        if let Some(info) = self.self_update.clone()
            && !busy
        {
            let mut entry = AppEntry {
                id: SELF_UPDATE_ID.to_owned(),
                titleid: "VITAFORGE".to_owned(),
                titleid_lower: String::new(),
                content_id: None,
                name: format!("VitaForge {}", info.tag),
                original_name: None,
                name_lower: String::new(),
                author: "josephinoo".to_owned(),
                author_lower: String::new(),
                description_lower: String::new(),
                description: format!("Self-update for VitaForge {}", info.tag),
                long_description: String::new(),
                requirements: String::new(),
                changelog: String::new(),
                release_page: Some("https://github.com/josephinoo/vitaForge/releases".to_owned()),
                category: Category::Utility,
                genres: Vec::new(),
                platform: crate::data::Platform::Vita,
                kind: String::new(),
                icon_url: None,
                cover_url: None,
                background_url: None,
                screenshot_urls: Vec::new(),
                download_url: info.vpk_url.clone(),
                source: None,
                version: info.tag.clone(),
                region: None,
                zrif: None,
                source_catalog: "vitadb".to_owned(),
                source_labels: Vec::new(),
                hash: String::new(),
                hash2: String::new(),
                data_url: None,
                data_extract_path: None,
                data_size_bytes: 0,
                game_data_languages: Vec::new(),
                plugin_install_path: None,
                plugin_config_section: None,
                plugin_config_line: None,
            plugin_meta: None,
                size_bytes: 0,
                downloads: 0,
                rating: 5.0,
                updated_at: String::new(),
                synced_at: String::new(),
                ratings_count: 0,
                likes_count: 0,
                comments_count: 0,
                user_liked: false,
                user_rating: None,
                overview: Vec::new(),
            };
            entry.rebuild_derived();
            let app_id = entry.id.clone();
            let app_id_title = entry.titleid.clone();
            let title = entry.name.clone();
            let (rx, cancel) = crate::install::start(entry);
            let progress = rx.borrow().clone();
            self.install = Some(InstallJob {
                app_id,
                app_id_title,
                title: title.clone(),
                progress,
                rx,
                cancel,
                queued_entry: None,
            });
            self.audio.play(crate::audio::Sfx::Launch);
            if self.install_notifications {
                crate::install::notify::install_started(self.lang, &title);
            }
        }
        Ok(())
    }

    pub fn handle_command(&mut self, command: AppCommand) -> Result<()> {
        self.sync_account_rows();
        if self.self_update_prompt {
            match command {
                AppCommand::Input(InputCommand::Confirm) | AppCommand::SelfUpdate => {
                    self.self_update_prompt = false;
                    return self.run_self_update();
                }
                AppCommand::Input(InputCommand::Back) | AppCommand::DismissSelfUpdate => {
                    self.self_update_prompt = false;
                    self.audio.play(crate::audio::Sfx::HideModal);
                    return Ok(());
                }
                _ => return Ok(()),
            }
        }
        if let Some(job) = &self.send_job {
            // Nothing else until the upload has ended; then ✕, ○ or a tap outside closes it.
            if job.finished()
                && matches!(
                    command,
                    AppCommand::CloseSendModal | AppCommand::Input(InputCommand::Confirm | InputCommand::Back)
                )
            {
                self.send_job = None;
                self.audio.play(crate::audio::Sfx::HideModal);
            }
            return Ok(());
        }
        if let Some(job) = &self.net_test_job {
            if job.snapshot().done
                && matches!(
                    command,
                    AppCommand::CloseNetTest | AppCommand::Input(InputCommand::Confirm | InputCommand::Back)
                )
            {
                self.net_test_job = None;
                self.audio.play(crate::audio::Sfx::HideModal);
            }
            return Ok(());
        }
        if self.verify_modal.is_some() {
            self.handle_verify_modal(command);
            return Ok(());
        }
        if let Some(target_mode) = self.bg_plugin_prompt {
            match command {
                AppCommand::Input(InputCommand::Confirm) => {
                    self.bg_plugin_prompt = None;
                    self.audio.play(crate::audio::Sfx::HideModal);
                    use crate::install::bg_plugin::PluginStatus;
                    if matches!(crate::install::bg_plugin::status(), PluginStatus::Active | PluginStatus::NeedsReboot) {
                        // already the bundled build: only switch the mode, no reinstall or reboot
                        crate::data::settings::set_bg_download_mode(target_mode);
                        self.tai_ok(self.lang.tr("bgp-enabled"));
                        return Ok(());
                    }
                    let result = crate::install::bg_plugin::install_or_update();
                    crate::install::bg_plugin::invalidate();
                    if result.is_ok() {
                        crate::data::settings::set_bg_download_mode(target_mode);
                        self.tai_finish(Ok(()), "Background plugin installed — rebooting...".to_owned());
                        if let Err(err) = crate::install::lifecycle::reboot() {
                            let reason = format!("{err:#}");
                            self.tai_error(self.lang.tr_args("tai-reboot-failed", &[("reason", &reason)]));
                        }
                    } else {
                        self.tai_finish(result, String::new());
                    }
                }
                AppCommand::Input(InputCommand::Back) => {
                    self.bg_plugin_prompt = None;
                    self.audio.play(crate::audio::Sfx::HideModal);
                }
                _ => {}
            }
            return Ok(());
        }
        if self.update_all_prompt.is_some() {
            if let Some(yes) = update_all_answer(&command) {
                self.update_all_prompt = None;
                self.audio.play(crate::audio::Sfx::HideModal);
                if yes {
                    self.start_update_all();
                }
            }
            return Ok(());
        }
        if let Some(entry) = self.queue_prompt.take() {
            return self.handle_queue_prompt(entry, command);
        }
        if let Some(view) = self.news_view {
            return self.handle_news(view, command);
        }
        if self.urgent_open() {
            return self.handle_urgent(command);
        }
        if self.downloads_modal {
            return self.handle_downloads_modal(command);
        }
        if let Some(selected) = self.report_modal {
            self.handle_report_modal(selected, command);
            return Ok(());
        }
        if let Some(picker) = self.filter_picker {
            return self.handle_filter_picker(picker, command);
        }
        match command {
            AppCommand::PickFilter(_) | AppCommand::CloseFilterPicker => {}
            // Only meaningful while the downloads modal is open, which handles them above.
            AppCommand::DownloadsFocus(_) | AppCommand::DownloadsAct(_) | AppCommand::DownloadsClear => {}
            // SELECT: export on the profiles page, report from a game's page; while browsing, Updates and then Downloads.
            AppCommand::SelectButton if self.in_profiles() => self.tai_profile_export(),
            AppCommand::SelectButton if matches!(self.state, AppState::Detail { .. }) => {
                return self.handle_command(AppCommand::RequestReport);
            }
            AppCommand::SelectButton => {
                if let AppState::Catalog(catalog) = &self.state {
                    return self.handle_command(if catalog.tab == StoreTab::Updates {
                        AppCommand::OpenDownloads
                    } else {
                        AppCommand::SetStoreTab(StoreTab::Updates)
                    });
                }
            }
            AppCommand::RomsRetry => self.roms.load_catalog(),
            AppCommand::Input(InputCommand::Back) => {
                if self.self_update_prompt {
                    return self.handle_command(AppCommand::DismissSelfUpdate);
                }
                if matches!(self.state, AppState::Settings { .. }) {
                    return self.handle_command(AppCommand::CloseSettings);
                }
                if let AppState::Detail { lightbox: Some(_), .. } = &self.state {
                    return self.handle_command(AppCommand::CloseScreenshot);
                }
                // ○ steps back one screen of the data prompt before closing it
                if let AppState::Detail { data_prompt: true, data_step, app, .. } = &mut self.state
                    && *data_step != DataStep::Choice
                {
                    *data_step = if *data_step == DataStep::Method && !app.game_data_languages.is_empty() {
                        DataStep::Language
                    } else {
                        DataStep::Choice
                    };
                    self.audio.play(crate::audio::Sfx::Navigate);
                    return Ok(());
                }
                if matches!(self.state, AppState::Detail { data_prompt: true, .. }) {
                    return self.handle_command(AppCommand::CancelDataPrompt);
                }
                if matches!(self.state, AppState::Detail { uninstall_prompt: true, .. }) {
                    return self.handle_command(AppCommand::CancelUninstall);
                }
                if matches!(self.state, AppState::Detail { clash_prompt: Some(_), .. }) {
                    return self.handle_command(AppCommand::CancelClash);
                }
                if let AppState::Detail { detail_focus, .. } = &mut self.state {
                    if *detail_focus != DetailFocus::Primary {
                        *detail_focus = DetailFocus::Primary;
                        self.audio.play(crate::audio::Sfx::Navigate);
                        return Ok(());
                    }
                }
                if let AppState::Catalog(catalog) = &mut self.state {
                    if catalog.tab == StoreTab::Roms && self.roms.sidebar_focus {
                        if !self.roms.filtered_indices(&catalog.search_query).is_empty() {
                            self.roms.sidebar_focus = false;
                            self.audio.play(crate::audio::Sfx::Navigate);
                        }
                        return Ok(());
                    }
                    if matches!(catalog.focus_pane, FocusPane::HomeLead(_)) {
                        catalog.focus_pane = FocusPane::Grid;
                        catalog.selection_active = !catalog.filtered_indices.is_empty();
                        self.audio.play(crate::audio::Sfx::Navigate);
                        return Ok(());
                    }
                    if catalog.focus_pane == FocusPane::Sidebar {
                        if catalog.leave_sidebar() {
                            self.audio.play(crate::audio::Sfx::Navigate);
                        }
                        return Ok(());
                    }
                    if catalog.tab == StoreTab::Categories
                        && (catalog.category_filter.is_some()
                            || catalog.genre_filter.is_some()
                            || catalog.favorites_filter
                            || !catalog.search_query.is_empty()
                            || catalog.search_requested)
                    {
                        catalog.category_filter = None;
                        catalog.genre_filter = None;
                        catalog.favorites_filter = false;
                        catalog.search_query.clear();
                        catalog.search_requested = false;
                        catalog.refresh_filter();
                        catalog.sync_sidebar_cursor();
                        return Ok(());
                    }
                    if catalog.tab == StoreTab::Categories {
                        return Ok(());
                    }
                    // Library and Updates are reached from Home, so ○ leads back there.
                    if matches!(catalog.tab, StoreTab::Library | StoreTab::Updates)
                        && catalog.search_query.is_empty()
                        && !catalog.search_requested
                    {
                        return self.handle_command(AppCommand::SetContentTypeGroup(ContentTypeGroup::Home));
                    }
                }
                self.back_to_catalog();
            }
            AppCommand::SetSearchQuery(query) => {
                if let AppState::Catalog(catalog) = &mut self.state {
                    catalog.search_query = query;
                    if catalog.tab == StoreTab::Library {
                        catalog.apply_install_filter(&self.installed, false);
                    } else if catalog.tab == StoreTab::Updates {
                        catalog.apply_install_filter(&self.installed, true);
                    } else {
                        catalog.refresh_filter();
                    }
                }
            }
            AppCommand::RequestSearch if self.in_profiles() => self.tai_profile_export(),
            AppCommand::RequestSearch => {
                if let AppState::Catalog(catalog) = &mut self.state {
                    catalog.search_requested = true;
                    self.audio.play(crate::audio::Sfx::Typing);
                } else if matches!(self.state, AppState::Detail { .. }) {
                    // Select has no other job on the detail screen.
                    return self.handle_command(AppCommand::RequestReport);
                }
            }
            // Only meaningful while the picker is open; `handle_report_modal` takes those.
            AppCommand::ReportPick(_)
            | AppCommand::CloseReport
            | AppCommand::ReportSubmit
            | AppCommand::CloseReportEntry
            | AppCommand::SubmitReport(_)
            | AppCommand::CloseSendModal
            | AppCommand::CloseNetTest => {}
            AppCommand::CloseProfileEntry => self.profile_rename = None,
            AppCommand::SubmitProfileName(name) => {
                if let Some(old) = self.profile_rename.take() {
                    self.tai_profile_rename(&old, &name);
                }
            }
            AppCommand::FlipSortDirection if self.in_profiles() => self.tai_profile_start_rename(),
            AppCommand::RequestReport => {
                if matches!(self.state, AppState::Detail { lightbox: None, .. }) {
                    self.report_modal = Some(0);
                    self.report_choice = 0;
                    self.audio.play(crate::audio::Sfx::ShowModal);
                }
            }
            AppCommand::CloseSearch => {
                if let AppState::Catalog(catalog) = &mut self.state {
                    catalog.search_requested = false;
                }
            }
            AppCommand::SetCategoryFilter(category) => {
                if let AppState::Catalog(catalog) = &mut self.state {
                    catalog.category_filter = category;
                    catalog.favorites_filter = false;
                    if catalog.tab == StoreTab::Categories {
                        catalog.refresh_filter();
                    }
                    catalog.sync_sidebar_cursor();
                    self.audio.play(crate::audio::Sfx::TabTransition);
                }
            }
            AppCommand::SetContentTypeGroup(group) => {
                if let AppState::Catalog(catalog) = &mut self.state {
                    catalog.tab = StoreTab::Categories;
                    catalog.favorites_filter = false;
                    catalog.set_content_type_group(group);
                    self.audio.play(crate::audio::Sfx::TabTransition);
                }
            }
            AppCommand::SetFavoritesFilter(on) => {
                if let AppState::Catalog(catalog) = &mut self.state {
                    catalog.tab = StoreTab::Categories;
                    catalog.set_favorites_filter(on);
                    self.audio.play(crate::audio::Sfx::TabTransition);
                }
            }
            AppCommand::CycleCategoryFilter if self.in_plugin_list() => return self.tai_remove(),
            AppCommand::CycleCategoryFilter if self.in_profiles() => {
                self.tai_profile_delete();
                return Ok(());
            }
            // already carrying one: a second □ would re-base the move and lose it on save
            AppCommand::FlipSortDirection if self.in_plugin_list() && !self.settings_moving() => return self.tai_start_move(),
            AppCommand::FlipSortDirection if self.in_plugin_list() => {}
            AppCommand::CycleCategoryFilter if matches!(&self.state, AppState::Catalog(c) if c.tab == StoreTab::Roms) => {
                self.open_filter_picker(PickerTarget::RomGenre);
            }
            AppCommand::FlipSortDirection if matches!(&self.state, AppState::Catalog(c) if c.tab == StoreTab::Roms) => {
                self.open_filter_picker(PickerTarget::RomRegion);
            }
            // Home has no filters or sorting: Square opens Search so it's reachable without touch.
            AppCommand::FlipSortDirection
                if matches!(&self.state, AppState::Catalog(c) if c.is_home()) =>
            {
                return self.handle_command(AppCommand::RequestSearch);
            }
            AppCommand::CycleCategoryFilter
                if matches!(&self.state, AppState::Catalog(c) if c.is_home()) => {}
            AppCommand::CycleCategoryFilter => {
                if matches!(self.state, AppState::Detail { .. }) {
                    return self.handle_command(AppCommand::SecondaryAction);
                }
                if matches!(&self.state, AppState::Catalog(catalog) if catalog.tab == StoreTab::Updates) {
                    return self.handle_command(AppCommand::UpdateAll);
                }
                // Games: the sidebar already walks categories, so △ opens the genre list.
                if let AppState::Catalog(catalog) = &self.state
                    && catalog.tab == StoreTab::Categories
                    && catalog.content_type_group == ContentTypeGroup::Games
                    && !catalog.genre_counts.is_empty()
                {
                    self.open_filter_picker(PickerTarget::GameGenre);
                    return Ok(());
                }
                // △ never moves you to another tab: outside Categories there is nothing to filter.
                if let AppState::Catalog(catalog) = &mut self.state
                    && catalog.tab == StoreTab::Categories
                {
                    catalog.cycle_category_filter();
                    self.audio.play(crate::audio::Sfx::TabTransition);
                }
            }
            AppCommand::SetGenreFilter(genre) => {
                if let AppState::Catalog(catalog) = &mut self.state {
                    catalog.genre_filter = genre;
                    if catalog.tab == StoreTab::Categories {
                        catalog.refresh_filter();
                    }
                    self.audio.play(crate::audio::Sfx::TabTransition);
                }
            }
            AppCommand::SetSortOrder(sort) => {
                if let AppState::Catalog(catalog) = &mut self.state {
                    catalog.set_sort(sort);
                    match catalog.tab {
                        StoreTab::Library => catalog.apply_install_filter(&self.installed, false),
                        StoreTab::Updates => catalog.apply_install_filter(&self.installed, true),
                        StoreTab::Categories => catalog.sync_sidebar_cursor(),
                        StoreTab::Roms => {}
                    }
                    self.audio.play(crate::audio::Sfx::Activation);
                }
            }
            AppCommand::FlipSortDirection if matches!(self.state, AppState::Detail { .. }) => {
                // □ cancels this page's own running install (on the second press); ○ just leaves it running.
                if let AppState::Detail { app, .. } = &self.state
                    && let Some(job) = &self.install
                    && job.app_id == app.id
                    && job.progress.is_cancellable()
                {
                    if !job.cancel.load(std::sync::atomic::Ordering::Relaxed) {
                        return self.handle_command(AppCommand::RequestCancelInstall);
                    }
                    return Ok(());
                }
                return self.handle_command(AppCommand::TertiaryAction);
            }
            AppCommand::SecondaryAction
                if matches!(self.state, AppState::Detail { data_prompt: true, .. }) =>
            {
                match &self.state {
                    AppState::Detail { data_step: DataStep::Choice, .. } => {
                        return self.handle_command(AppCommand::InstallAppOnly);
                    }
                    AppState::Detail { data_step: DataStep::Method, .. } => {
                        return self.handle_command(AppCommand::InstallCurrent);
                    }
                    _ => {}
                }
            }
            AppCommand::TertiaryAction if matches!(self.state, AppState::Detail { data_prompt: true, .. }) => {}
            // A prompt owns the buttons: △ must not reinstall or launch the app behind "Uninstall?".
            AppCommand::SecondaryAction | AppCommand::TertiaryAction
                if matches!(self.state, AppState::Detail { clash_prompt: Some(_), .. } | AppState::Detail { uninstall_prompt: true, .. }) => {}
            AppCommand::SecondaryAction => {
                if let AppState::Detail { app, lightbox: None, .. } = &self.state
                    && !self.owns_install(app)
                {
                    match detail_actions::secondary(app, self.installed.state(app)) {
                        Some(detail_actions::DetailAction::Open) => {
                            return self.handle_command(AppCommand::LaunchCurrent);
                        }
                        Some(detail_actions::DetailAction::Reinstall) => {
                            return self.handle_command(AppCommand::InstallCurrent);
                        }
                        _ => {}
                    }
                }
            }
            AppCommand::TertiaryAction => {
                if let AppState::Detail { app, lightbox: None, .. } = &self.state {
                    if let Some(job) = self.install.as_ref().filter(|job| job.app_id == app.id) {
                        if matches!(job.progress, crate::install::Progress::Failed(_))
                            && job.progress.is_finished()
                        {
                            return self.handle_command(AppCommand::ReportError);
                        }
                    } else if detail_actions::tertiary(app, self.installed.state(app)).is_some() {
                        return self.handle_command(AppCommand::UninstallCurrent);
                    }
                }
            }
            AppCommand::LaunchCurrent => {
                if let AppState::Detail { app, .. } = &self.state
                    && !self.install_busy()
                    && self.installed.state(app) != crate::install::installed::InstallState::Absent
                    && detail_actions::launchable(app)
                {
                    match crate::install::lifecycle::launch(&app.titleid) {
                        Ok(()) => std::process::exit(0),
                        Err(err) => {
                            eprintln!("launch failed: {err:#}");
                            crate::install::notify::send(&self.lang.notify_open_failed(&app.name));
                        }
                    }
                }
            }
            AppCommand::UninstallCurrent => {
                let busy = self.install_busy() || self.uninstall_rx.is_some();
                let installed = &self.installed;
                if let AppState::Detail { app, uninstall_prompt, lightbox: None, .. } = &mut self.state
                    && !busy
                    && detail_actions::tertiary(app, installed.state(app)).is_some()
                {
                    *uninstall_prompt = true;
                    self.audio.play(crate::audio::Sfx::ShowModal);
                }
            }
            AppCommand::CancelUninstall => {
                if let AppState::Detail { uninstall_prompt, .. } = &mut self.state
                    && *uninstall_prompt
                {
                    *uninstall_prompt = false;
                    self.audio.play(crate::audio::Sfx::HideModal);
                }
            }
            AppCommand::DismissSelfUpdate => {
                if self.self_update_prompt {
                    self.self_update_prompt = false;
                    self.audio.play(crate::audio::Sfx::HideModal);
                }
            }
            AppCommand::ConfirmUninstall => {
                if let AppState::Detail { app, uninstall_prompt, .. } = &mut self.state
                    && *uninstall_prompt
                {
                    *uninstall_prompt = false;
                    let key = crate::install::installed::index_key(app);
                    let titleid = app.titleid.clone();
                    let name = app.name.clone();
                    let (tx, rx) = oneshot::channel();
                    if app.platform == crate::data::Platform::Plugin {
                        let plugin = app.clone();
                        tokio::task::spawn_blocking(move || {
                            let store = crate::install::tai::store::Store::system();
                            let result = crate::install::tai::uninstall(&store, &plugin).map_err(|err| format!("{err:#}"));
                            let _ = tx.send((key, name, result));
                        });
                    } else if app.platform == crate::data::Platform::Theme {
                        let theme = app.clone();
                        tokio::task::spawn_blocking(move || {
                            let result = crate::install::theme::uninstall(&theme).map_err(|err| format!("{err:#}"));
                            let _ = tx.send((key, name, result));
                        });
                    } else {
                        let game = app.clone();
                        tokio::spawn(async move {
                            let result = crate::install::lifecycle::uninstall(&titleid)
                                .await
                                .map_err(|err| format!("{err:#}"));
                            if result.is_ok() {
                                let _ = tokio::task::spawn_blocking(move || {
                                    install_queue::clear_pending_data(&game.id);
                                    crate::install::remove_game_data(&game)
                                })
                                .await;
                            }
                            let _ = tx.send((key, name, result));
                        });
                    }
                    self.uninstall_rx = Some(rx);
                    self.audio.play(crate::audio::Sfx::Activation);
                }
            }
            AppCommand::ReportError => {
                if let (AppState::Detail { app, .. }, Some(job)) = (&self.state, &self.install)
                    && job.app_id == app.id
                    && let crate::install::Progress::Failed(reason) = &job.progress
                {
                    self.report_notice = Some(match crate::install::write_report(app, reason) {
                        Ok(path) => format!("Report saved to {path}"),
                        Err(err) => format!("Couldn't save the report: {err:#}"),
                    });
                }
            }
            AppCommand::InstallDependency { id, dir, file } => {
                let found = match &self.state {
                    AppState::Detail { previous, .. } => {
                        previous.apps.iter().find(|candidate| candidate.id == id).cloned()
                    }
                    _ => None,
                };
                if let Some(mut entry) = found {
                    // The requirement says where the file must end up; a plugin
                    // that has no taiHEN entry of its own gets one there.
                    let dir = dir.trim_end_matches('/');
                    if entry.plugin_config_line.is_none()
                        && (dir.starts_with("ur0:tai") || dir.starts_with("ux0:tai"))
                    {
                        let section = if file.to_lowercase().ends_with(".skprx") {
                            "*KERNEL"
                        } else {
                            "*main"
                        };
                        entry.plugin_install_path = Some(format!("{dir}/"));
                        entry.plugin_config_line = Some(format!("{dir}/{file}"));
                        entry.plugin_config_section = Some(section.to_owned());
                    }
                    self.start_install(entry);
                }
            }
            AppCommand::UpdateAll => {
                let count = self.update_batch().len();
                if count > 0 {
                    self.update_all_prompt = Some(count);
                }
            }
            AppCommand::ScreenshotStep(step) => {
                if let AppState::Detail { lightbox: Some(index), app, .. } = &mut self.state {
                    let count = app.screenshot_urls.len() as i32;
                    if count > 1 {
                        *index = (*index as i32 + step).rem_euclid(count) as usize;
                        self.audio.play(crate::audio::Sfx::Navigate);
                    }
                }
            }
            AppCommand::SetDetailFocus(focus) => {
                if let AppState::Detail { detail_focus, .. } = &mut self.state {
                    *detail_focus = focus;
                }
            }
            AppCommand::SetCommentTab(verified) => {
                if let AppState::Detail { verified_tab, detail_focus, .. } = &mut self.state {
                    *verified_tab = verified;
                    if matches!(*detail_focus, DetailFocus::CommentReply(_)) {
                        *detail_focus = DetailFocus::CommentTab;
                    }
                }
            }
            AppCommand::SetDetailMaxScroll(max) => self.detail_max_scroll = max,
            AppCommand::SetDetailRatingAt(offset) => self.detail_rating_at = offset,
            AppCommand::SetDetailScroll(offset) => {
                if let AppState::Detail { scroll_delta, .. } = &mut self.state {
                    *scroll_delta = offset.max(0.0);
                }
            }
            AppCommand::FlipSortDirection => {
                if let AppState::Catalog(catalog) = &mut self.state {
                    catalog.flip_sort_direction();
                    match catalog.tab {
                        StoreTab::Library => catalog.apply_install_filter(&self.installed, false),
                        StoreTab::Updates => catalog.apply_install_filter(&self.installed, true),
                        StoreTab::Categories => {}
                        StoreTab::Roms => {}
                    }
                    self.audio.play(crate::audio::Sfx::Activation);
                }
            }
            AppCommand::Input(InputCommand::MoveLeft | InputCommand::MoveRight)
                if matches!(
                    &self.state,
                    AppState::Detail { uninstall_prompt: true, .. }
                        | AppState::Detail { clash_prompt: Some(_), .. }
                ) =>
            {
                // ✕ confirms and ○ cancels: no cursor, so arrows must not move the page behind the prompt.
            }
            AppCommand::Input(direction @ (InputCommand::MoveUp | InputCommand::MoveDown))
                if matches!(
                    &self.state,
                    AppState::Detail { data_prompt: true, data_step: DataStep::Language, .. }
                ) =>
            {
                if let AppState::Detail { app, data_language, .. } = &self.state {
                    let options = app.game_data_languages.len() + 1;
                    let step = if direction == InputCommand::MoveUp { options - 1 } else { 1 };
                    return self.handle_command(AppCommand::SelectDataLanguage((*data_language + step) % options));
                }
            }
            AppCommand::Input(
                direction @ (InputCommand::MoveLeft
                | InputCommand::MoveRight
                | InputCommand::CategoryPrev
                | InputCommand::CategoryNext),
            ) if matches!(self.state, AppState::Detail { lightbox: Some(_), .. }) => {
                let step = match direction {
                    InputCommand::MoveLeft | InputCommand::CategoryPrev => -1,
                    _ => 1,
                };
                return self.handle_command(AppCommand::ScreenshotStep(step));
            }
            AppCommand::Input(InputCommand::CategoryPrev | InputCommand::CategoryNext)
                if matches!(
                    self.state,
                    AppState::Detail { lightbox: None, data_prompt: false, uninstall_prompt: false, clash_prompt: None, .. }
                ) && self.report_modal.is_none()
                    && self.verify_modal.is_none() =>
            {
                return self.handle_command(AppCommand::MarkUpdated);
            }
            AppCommand::Input(InputCommand::Confirm) => {
                if self.self_update_prompt {
                    self.self_update_prompt = false;
                    return self.handle_command(AppCommand::SelfUpdate);
                }
                if let AppState::Catalog(catalog) = &self.state {
                    if catalog.tab == StoreTab::Roms {
                        let on_other_console = self.roms.sidebar_focus
                            && crate::roms::ROM_CONSOLES
                                .get(self.roms.sidebar_cursor)
                                .is_some_and(|console| console.code != self.roms.rom_type);
                        if self.roms.failed && !on_other_console {
                            self.roms.load_catalog();
                        } else if self.roms.sidebar_focus {
                            if let Some(console) = crate::roms::ROM_CONSOLES.get(self.roms.sidebar_cursor) {
                                self.roms.sidebar_focus = false;
                                return self.handle_command(AppCommand::RomsSelectConsole(console.code.to_owned()));
                            }
                        } else {
                            let filtered = self.roms.filtered_indices(&catalog.search_query);
                            if let Some(&real_idx) = filtered.get(self.roms.selected) {
                                return self.handle_command(AppCommand::RomsOpen(real_idx));
                            }
                        }
                        return Ok(());
                    }
                }
                if let AppState::Detail { data_prompt: true, data_step, .. } = &self.state {
                    return self.handle_command(match data_step {
                        DataStep::Choice => AppCommand::WantGameData,
                        DataStep::Language => AppCommand::ConfirmDataLanguage,
                        // Heavy data: the recommended path is copying it from a PC.
                        DataStep::Method => AppCommand::InstallAppOnly,
                    });
                }
                if matches!(self.state, AppState::Detail { uninstall_prompt: true, .. }) {
                    return self.handle_command(AppCommand::ConfirmUninstall);
                }
                if matches!(self.state, AppState::Detail { clash_prompt: Some(_), .. }) {
                    return self.handle_command(AppCommand::ConfirmClash);
                }
                if let AppState::Detail { lightbox: None, app, detail_focus, previous, comments, verified_tab, .. } = &self.state {
                    match *detail_focus {
                        DetailFocus::Author => {
                            return self.handle_command(AppCommand::MoreByAuthor(app.author.clone()));
                        }
                        DetailFocus::Screenshots => {
                            if !app.screenshot_urls.is_empty() {
                                return self.handle_command(AppCommand::OpenScreenshot(0));
                            }
                        }
                        DetailFocus::Requirements => {
                            if let Some(dep) =
                                crate::install::requirements::cached_missing_dependency(&app.id, &previous.apps, |id| self.is_pending(id))
                            {
                                return self.handle_command(AppCommand::InstallDependency {
                                    id: dep.id,
                                    dir: dep.dir,
                                    file: dep.file,
                                });
                            }
                        }
                        DetailFocus::Like => return self.handle_command(AppCommand::ToggleLike),
                        DetailFocus::Report => return self.handle_command(AppCommand::RequestReport),
                        DetailFocus::Comment => return self.handle_command(AppCommand::RequestCommentEntry),
                        DetailFocus::Verify => return self.handle_command(AppCommand::OpenVerifyModal),
                        DetailFocus::Rating(star) => return self.handle_command(AppCommand::RateCurrent(star)),
                        DetailFocus::CommentTab => {
                            let next = !*verified_tab;
                            return self.handle_command(AppCommand::SetCommentTab(next));
                        }
                        DetailFocus::CommentReply(idx) => {
                            let reply_id = comments
                                .iter()
                                .filter(|c| c.parent_id.is_none() && c.verified == *verified_tab && !c.id.is_empty())
                                .nth(idx)
                                .map(|c| c.id.clone());
                            if let Some(id) = reply_id {
                                return self.handle_command(AppCommand::RequestCommentReply(id));
                            }
                        }
                        DetailFocus::Primary => {
                            let primary = detail_actions::primary(app, self.installed.state(app));
                            // Only this page's own job holds the button; another app's install
                            // running elsewhere must not make ✕ dead here (it asks to queue instead).
                            let own = self.install.as_ref().filter(|job| job.app_id == app.id);
                            return match own {
                                Some(job) if job.progress.is_finished() => {
                                    self.handle_command(AppCommand::DismissInstall)
                                }
                                Some(_) => Ok(()),
                                None if self.is_queued(app) => Ok(()),
                                // launching quits VitaForge, which would kill the running download
                                None if primary == detail_actions::DetailAction::Open => {
                                    if self.install_busy() { Ok(()) } else { self.handle_command(AppCommand::LaunchCurrent) }
                                }
                                None => self.handle_command(AppCommand::InstallCurrent),
                            };
                        }
                    }
                }
                if let AppState::Catalog(catalog) = &self.state
                    && let FocusPane::HomeLead(lead) = catalog.focus_pane
                {
                    return match lead {
                        HomeLeadFocus::Banner => {
                            if !catalog.filtered_indices.is_empty() {
                                let idx = crate::app::ui::home::current_slide()
                                    .min(catalog.filtered_indices.len() - 1);
                                self.open_app(idx);
                            }
                            Ok(())
                        }
                        HomeLeadFocus::Updates => self.handle_command(AppCommand::SetStoreTab(StoreTab::Updates)),
                        HomeLeadFocus::Library => self.handle_command(AppCommand::SetStoreTab(StoreTab::Library)),
                        HomeLeadFocus::Downloads => self.handle_command(AppCommand::OpenDownloads),
                        HomeLeadFocus::News => self.handle_command(AppCommand::OpenNews),
                    };
                }
                if let AppState::Catalog(catalog) = &mut self.state {
                    if catalog.focus_pane == FocusPane::Sidebar {
                        catalog.apply_sidebar_slot_at_cursor();
                        if catalog.leave_sidebar() {
                            self.audio.play(crate::audio::Sfx::Navigate);
                        }
                        return Ok(());
                    }
                }
                let target = match &mut self.state {
                    AppState::Catalog(catalog) => {
                        if !catalog.filtered_indices.is_empty() {
                            catalog.selection_active = true;
                            Some(catalog.selected)
                        } else {
                            None
                        }
                    }
                    _ => None,
                };
                if let Some(index) = target {
                    self.open_app(index);
                } else if matches!(self.state, AppState::Settings { .. }) {
                    return self.settings_confirm();
                }
            }
            // L/R would drop a plugin move half-done: finish it (✕) or cancel it (○) first
            AppCommand::Input(InputCommand::CategoryPrev | InputCommand::CategoryNext) if self.settings_moving() => {}
            AppCommand::Input(step @ (InputCommand::CategoryPrev | InputCommand::CategoryNext))
                if matches!(self.state, AppState::Settings { .. }) =>
            {
                let AppState::Settings { nav, .. } = &self.state else { unreachable!() };
                let count = ui::settings::SECTIONS.len();
                let section = if step == InputCommand::CategoryPrev { nav.section + count - 1 } else { nav.section + 1 };
                return self.handle_command(AppCommand::SettingsSection(section % count));
            }
            AppCommand::SettingsSection(section) => {
                self.purge_armed = false;
                self.logout_armed = false;
                self.cache_notice = None;
                if let AppState::Settings { nav, .. } = &mut self.state {
                    close_settings_sub(nav);
                    nav.go_section(section);
                    self.audio.play(crate::audio::Sfx::Navigate);
                }
            }
            AppCommand::SettingsRow(row) => {
                if let AppState::Settings { nav, .. } = &mut self.state {
                    // Inside a list sub-page (plugins, backups) the index is the list item.
                    if nav.sub.is_some() {
                        // A tap on another row must not confirm what was armed on the previous one.
                        if nav.sub_index != row {
                            self.tai_armed = None;
                        }
                        nav.sub_index = row;
                    } else {
                        nav.rail = false;
                        nav.row = row;
                    }
                }
                return self.settings_confirm();
            }
            AppCommand::SetTheme(theme) => {
                ui::theme::set_theme(theme);
                data::settings::set_theme(theme);
                if let AppState::Settings { nav, .. } = &mut self.state {
                    nav.theme_before = theme;
                    nav.sub = None;
                }
            }
            AppCommand::Input(step @ (InputCommand::CategoryPrev | InputCommand::CategoryNext)) => {
                let AppState::Catalog(catalog) = &self.state else { return Ok(()) };
                let groups = ContentTypeGroup::ALL;
                let roms_slot = groups.len();
                // Library and Updates are outside the ring: from them L/R walks on from Home.
                let current = match catalog.tab {
                    StoreTab::Categories => groups.iter().position(|&g| g == catalog.content_type_group).unwrap_or(0),
                    StoreTab::Roms => roms_slot,
                    StoreTab::Library | StoreTab::Updates => 0,
                };
                let next = ring_step(current, groups.len() + 1, step == InputCommand::CategoryNext);
                let command = match groups.get(next) {
                    Some(&group) => AppCommand::SetContentTypeGroup(group),
                    None => AppCommand::SetStoreTab(StoreTab::Roms),
                };
                self.handle_command(command)?;
                // Moving by buttons must leave something highlighted, preserving per-section memory.
                if let AppState::Catalog(catalog) = &mut self.state {
                    if catalog.filtered_indices.is_empty() {
                        catalog.enter_sidebar();
                    } else {
                        catalog.selection_active = true;
                        catalog.selected = catalog.selected.min(catalog.filtered_indices.len() - 1);
                    }
                }
            }
            AppCommand::Input(direction) => {
                match &mut self.state {
                    AppState::Catalog(catalog) if catalog.tab == StoreTab::Roms => {
                        let cols = ui::GRID_COLUMNS;
                        let filtered_len = self.roms.filtered_indices(&catalog.search_query).len();
                        if self.roms.sidebar_focus {
                            match direction {
                                InputCommand::MoveUp => {
                                    if self.roms.sidebar_cursor > 0 {
                                        self.roms.sidebar_cursor -= 1;
                                        self.audio.play(crate::audio::Sfx::Navigate);
                                    }
                                }
                                InputCommand::MoveDown => {
                                    if self.roms.sidebar_cursor + 1 < crate::roms::ROM_CONSOLES.len() {
                                        self.roms.sidebar_cursor += 1;
                                        self.audio.play(crate::audio::Sfx::Navigate);
                                    }
                                }
                                InputCommand::MoveRight if filtered_len > 0 => {
                                    self.roms.sidebar_focus = false;
                                    self.audio.play(crate::audio::Sfx::Navigate);
                                }
                                _ => {}
                            }
                            return Ok(());
                        }
                        if filtered_len == 0 {
                            // Nothing to select here: hand the cursor back to the console list.
                            self.roms.sidebar_focus = true;
                            self.audio.play(crate::audio::Sfx::Navigate);
                            return Ok(());
                        }
                        let cur = self.roms.selected.min(filtered_len - 1);
                        match direction {
                            InputCommand::MoveLeft => {
                                if cur % cols == 0 {
                                    self.roms.sidebar_focus = true;
                                } else {
                                    self.roms.selected = cur - 1;
                                    self.roms.scroll_to_selected = true;
                                }
                                self.audio.play(crate::audio::Sfx::Navigate);
                            }
                            InputCommand::MoveRight => {
                                if cur + 1 < filtered_len {
                                    self.roms.selected = cur + 1;
                                    self.roms.scroll_to_selected = true;
                                    self.audio.play(crate::audio::Sfx::Navigate);
                                }
                            }
                            InputCommand::MoveUp => {
                                if cur >= cols {
                                    self.roms.selected = cur - cols;
                                    self.roms.scroll_to_selected = true;
                                    self.audio.play(crate::audio::Sfx::Navigate);
                                }
                            }
                            InputCommand::MoveDown => {
                                let next = (cur + cols).min(filtered_len - 1);
                                if next != cur {
                                    self.roms.selected = next;
                                    self.roms.scroll_to_selected = true;
                                    self.audio.play(crate::audio::Sfx::Navigate);
                                }
                            }
                            _ => {}
                        }
                        return Ok(());
                    }
                    AppState::Catalog(catalog) => {
                        if let FocusPane::HomeLead(lead) = catalog.focus_pane {
                            use HomeLeadFocus::*;
                            // the side cards are a fixed 2x2: Library Downloads / Updates News
                            let next = match (lead, direction) {
                                (Banner, InputCommand::MoveRight) => Some(FocusPane::HomeLead(Library)),
                                (Library | Updates, InputCommand::MoveLeft) => Some(FocusPane::HomeLead(Banner)),
                                (Library, InputCommand::MoveRight) => Some(FocusPane::HomeLead(Downloads)),
                                (Downloads, InputCommand::MoveLeft) => Some(FocusPane::HomeLead(Library)),
                                (Updates, InputCommand::MoveRight) => Some(FocusPane::HomeLead(News)),
                                (News, InputCommand::MoveLeft) => Some(FocusPane::HomeLead(Updates)),
                                (Library, InputCommand::MoveDown) => Some(FocusPane::HomeLead(Updates)),
                                (Downloads, InputCommand::MoveDown) => Some(FocusPane::HomeLead(News)),
                                (Updates, InputCommand::MoveUp) => Some(FocusPane::HomeLead(Library)),
                                (News, InputCommand::MoveUp) => Some(FocusPane::HomeLead(Downloads)),
                                (Banner | Updates | News, InputCommand::MoveDown)
                                    if !catalog.filtered_indices.is_empty() =>
                                {
                                    catalog.selection_active = true;
                                    catalog.scroll_to_selected = true;
                                    Some(FocusPane::Grid)
                                }
                                _ => None,
                            };
                            if let Some(pane) = next {
                                catalog.focus_pane = pane;
                                self.audio.play(crate::audio::Sfx::Navigate);
                            }
                            return Ok(());
                        }
                        if catalog.focus_pane == FocusPane::Sidebar
                            && catalog.shows_sidebar()
                        {
                            match direction {
                                InputCommand::MoveUp => {
                                    if catalog.move_sidebar_cursor(-1) {
                                        self.audio.play(crate::audio::Sfx::Navigate);
                                    }
                                }
                                InputCommand::MoveDown => {
                                    if catalog.move_sidebar_cursor(1) {
                                        self.audio.play(crate::audio::Sfx::Navigate);
                                    }
                                }
                                InputCommand::MoveRight => {
                                    if catalog.leave_sidebar() {
                                        self.audio.play(crate::audio::Sfx::Navigate);
                                    }
                                }
                                InputCommand::MoveLeft => {}
                                _ => {}
                            }
                            return Ok(());
                        }

                        let grid_columns = catalog.content_type_group.grid_columns();
                        let columns = grid_columns as isize;
                        if catalog.is_home()
                            && matches!(direction, InputCommand::MoveUp)
                            && !catalog.filtered_indices.is_empty()
                            && (!catalog.selection_active || catalog.selected < grid_columns)
                        {
                            let col = catalog.selected % grid_columns;
                            let lead = if col + 1 == grid_columns {
                                // the column's bottom tile
                                HomeLeadFocus::News
                            } else {
                                HomeLeadFocus::Banner
                            };
                            catalog.focus_pane = FocusPane::HomeLead(lead);
                            catalog.scroll_reset = true;
                            self.audio.play(crate::audio::Sfx::Navigate);
                            return Ok(());
                        }
                        let at_left_edge = !catalog.selection_active
                            || catalog.selected % grid_columns == 0;
                        if (catalog.filtered_indices.is_empty()
                            || (matches!(direction, InputCommand::MoveLeft) && at_left_edge))
                            && catalog.shows_sidebar()
                        {
                            catalog.enter_sidebar();
                            self.audio.play(crate::audio::Sfx::Navigate);
                            return Ok(());
                        }

                        let delta = match direction {
                            InputCommand::MoveLeft => -1,
                            InputCommand::MoveRight => 1,
                            InputCommand::MoveUp => -columns,
                            InputCommand::MoveDown => columns,
                            _ => 0,
                        };
                        if delta != 0 && catalog.move_selection(delta) {
                            self.audio.play(crate::audio::Sfx::Navigate);
                        }
                    }
                    AppState::Detail {
                        scroll_delta,
                        detail_focus,
                        app,
                        previous,
                        comments,
                        verified_tab,
                        lightbox: None,
                        data_prompt: false,
                        uninstall_prompt: false,
                        clash_prompt: None,
                        comment_entry_requested: false,
                        ..
                    } => {
                        // Its own install modal is on top: the page behind must not move (or ✕ would hit it).
                        if self.install.as_ref().is_some_and(|job| job.app_id == app.id && !job.progress.is_finished()) {
                            return Ok(());
                        }
                        // Only move to things that are actually on screen.
                        let has_shots = !app.screenshot_urls.is_empty();
                        // Not `self.is_pending`: the page's fields are borrowed mutably here.
                        let pending = |id: &str| {
                            self.install.as_ref().is_some_and(|job| job.app_id == id && !job.progress.is_finished())
                                || self.install_queue.iter().any(|q| q.id == id)
                        };
                        let has_dep = crate::install::requirements::cached_missing_dependency(&app.id, &previous.apps, pending).is_some();
                        let has_social = app.platform != data::Platform::Theme && app.source_catalog != "roms";
                        let side = if has_shots {
                            Some(DetailFocus::Screenshots)
                        } else {
                            has_dep.then_some(DetailFocus::Requirements)
                        };
                        let can_verify = self.verification.as_ref().is_some_and(|(id, v)| *id == app.id && v.can_verify);
                        let replyable_count = comments
                            .iter()
                            .filter(|c| c.parent_id.is_none() && c.verified == *verified_tab && !c.id.is_empty())
                            .count();
                        let initial_star = app.user_rating.unwrap_or(5).clamp(1, 5);
                        let max = self.detail_max_scroll;
                        let rating_at = self.detail_rating_at.min(max);
                        use DetailFocus as F;
                        use InputCommand as I;
                        let next = match (direction, *detail_focus) {
                            (I::MoveRight, F::Like) => Some(F::Report),
                            (I::MoveRight, F::Report) => Some(F::Comment),
                            (I::MoveRight, F::Comment) if can_verify => Some(F::Verify),
                            (I::MoveRight, F::Rating(star)) => Some(F::Rating((star + 1).min(5))),
                            (I::MoveRight, F::CommentTab) => {
                                *verified_tab = !*verified_tab;
                                self.audio.play(crate::audio::Sfx::Navigate);
                                None
                            }
                            (I::MoveRight, F::Primary | F::Author | F::Comment | F::Verify) => side,
                            (I::MoveLeft, F::Verify) => Some(F::Comment),
                            (I::MoveLeft, F::Comment) => Some(F::Report),
                            (I::MoveLeft, F::Report) => Some(F::Like),
                            (I::MoveLeft, F::Rating(star)) => Some(F::Rating(star.saturating_sub(1).max(1))),
                            (I::MoveLeft, F::CommentTab) => {
                                *verified_tab = !*verified_tab;
                                self.audio.play(crate::audio::Sfx::Navigate);
                                None
                            }
                            (I::MoveLeft, F::Screenshots | F::Requirements) => Some(F::Primary),
                            (I::MoveUp, F::Primary) if *scroll_delta > 0.0 => {
                                *scroll_delta = (scroll_delta.min(max) - 60.0).max(0.0);
                                self.audio.play(crate::audio::Sfx::Navigate);
                                None
                            }
                            (I::MoveUp, F::Primary) => Some(if has_social { F::Like } else { F::Author }),
                            (I::MoveUp, F::Like | F::Report | F::Comment | F::Verify) => Some(F::Author),
                            (I::MoveUp, F::Requirements) => Some(if has_shots { F::Screenshots } else { F::Primary }),
                            (I::MoveUp, F::Screenshots) => Some(F::Primary),
                            (I::MoveUp, F::Rating(_)) => Some(F::Primary),
                            (I::MoveUp, F::CommentTab) => Some(F::Rating(initial_star)),
                            (I::MoveUp, F::CommentReply(0)) => Some(F::CommentTab),
                            (I::MoveUp, F::CommentReply(i)) => Some(F::CommentReply(i - 1)),
                            (I::MoveDown, F::Author) => Some(if has_social { F::Like } else { F::Primary }),
                            (I::MoveDown, F::Like | F::Report | F::Comment | F::Verify) => Some(F::Primary),
                            // Hand over as soon as the stars are on screen, so focus never jumps backwards.
                            (I::MoveDown, F::Primary) if has_social && *scroll_delta >= rating_at - 0.5 => Some(F::Rating(initial_star)),
                            (I::MoveDown, F::Primary) if *scroll_delta < max - 0.5 => {
                                *scroll_delta = (*scroll_delta + 60.0).min(max);
                                self.audio.play(crate::audio::Sfx::Navigate);
                                None
                            }
                            (I::MoveDown, F::Primary) => {
                                // Bottom of the page: carry on to the right column, which sits at the top.
                                if side.is_some() {
                                    *scroll_delta = 0.0;
                                }
                                side
                            }
                            (I::MoveDown, F::Rating(_)) => Some(F::CommentTab),
                            (I::MoveDown, F::CommentTab) if replyable_count > 0 => Some(F::CommentReply(0)),
                            (I::MoveDown, F::CommentReply(i)) if i + 1 < replyable_count => Some(F::CommentReply(i + 1)),
                            (I::MoveDown, F::Screenshots) => has_dep.then_some(F::Requirements),
                            // Nothing left to focus below: keep reading to the end of the page.
                            (I::MoveDown, F::CommentTab | F::CommentReply(_)) if *scroll_delta < max - 0.5 => {
                                *scroll_delta = (*scroll_delta + 60.0).min(max);
                                self.audio.play(crate::audio::Sfx::Navigate);
                                None
                            }
                            _ => None,
                        };
                        if let Some(next) = next {
                            *detail_focus = next;
                            self.audio.play(crate::audio::Sfx::Navigate);
                        }
                    }
                    AppState::Settings { nav, .. } => {
                        self.purge_armed = false;
                        self.logout_armed = false;
                        self.reboot_armed = false;
                        self.tai_armed = None;
                        self.cache_notice = None;
                        let before = (nav.section, nav.row, nav.rail, nav.sub_index);
                        if nav.moving {
                            if matches!(direction, InputCommand::MoveUp | InputCommand::MoveDown) {
                                self.tai_move(direction == InputCommand::MoveUp);
                            }
                            return Ok(());
                        }
                        if nav.sub.is_some() {
                            let last = nav.sub_len().saturating_sub(1);
                            match direction {
                                InputCommand::MoveUp => nav.sub_index = nav.sub_index.saturating_sub(1),
                                InputCommand::MoveDown => nav.sub_index = (nav.sub_index + 1).min(last),
                                _ => {}
                            }
                            // Live preview: recolor without persisting until Confirm; Back reverts to theme_before.
                            if nav.sub == Some(ui::settings::SubPage::Theme) {
                                let theme = ui::theme::ThemeId::ALL[nav.sub_index];
                                ui::theme::set_theme(theme);
                            }
                        } else if nav.rail {
                            match direction {
                                InputCommand::MoveUp if nav.section > 0 => nav.go_section(nav.section - 1),
                                InputCommand::MoveDown if nav.section + 1 < ui::settings::SECTIONS.len() => {
                                    nav.go_section(nav.section + 1)
                                }
                                InputCommand::MoveDown => nav.past_end += 1,
                                InputCommand::MoveRight if !nav.rows().is_empty() => nav.rail = false,
                                _ => {}
                            }
                        } else {
                            let last = nav.rows().len().saturating_sub(1);
                            match direction {
                                InputCommand::MoveUp => nav.row = nav.row.saturating_sub(1),
                                InputCommand::MoveDown if nav.row >= last => nav.past_end += 1,
                                InputCommand::MoveDown => nav.row += 1,
                                InputCommand::MoveLeft => nav.rail = true,
                                _ => {}
                            }
                        }
                        if before != (nav.section, nav.row, nav.rail, nav.sub_index) {
                            self.audio.play(crate::audio::Sfx::Navigate);
                        }
                    }
                    _ => {}
                }
            }
            AppCommand::SelectApp { index } => self.open_app(index),
            AppCommand::RomsSelectConsole(console) => {
                if self.roms.rom_type != console {
                    self.roms.rom_type = console;
                    self.roms.genre_filter = None;
                    self.roms.region_filter = None;
                    self.roms.genre_counts.clear();
                    self.roms.region_counts.clear();
                    self.roms.selected = 0;
                    self.roms.entries.clear();
                    self.roms.entries_gen += 1;
                    self.roms.tiles.clear();
                    self.roms.scroll_to_selected = true;
                    self.roms.etag = None;
                    self.roms.loading = false;
                    self.roms.load_catalog();
                }
            }
            AppCommand::RomsSetRegion(region) => {
                self.roms.region_filter = region;
                self.roms.selected = 0;
                self.roms.scroll_to_selected = true;
            }
            AppCommand::RomsSetGenre(genre) => {
                self.roms.genre_filter = genre;
                self.roms.selected = 0;
                self.roms.scroll_to_selected = true;
            }
            AppCommand::RomsOpen(idx) => {
                if let Some(entry) = self.roms.entries.get(idx).map(|r| r.to_app_entry(&self.roms.rom_type)) {
                    self.open_entry(entry, None);
                }
            }
            AppCommand::SetStoreTab(tab) => {
                if tab == StoreTab::Roms && self.roms.entries.is_empty() && !self.roms.loading {
                    self.roms.load_catalog();
                }
                if let AppState::Catalog(catalog) = &mut self.state {
                    catalog.apply_store_tab(tab, &self.installed);
                    self.audio.play(crate::audio::Sfx::TabTransition);
                } else if matches!(self.state, AppState::Detail { .. }) {
                    let AppState::Detail { app, previous, .. } =
                        std::mem::replace(&mut self.state, AppState::Loading)
                    else {
                        unreachable!()
                    };
                    let mut previous = *previous;
                    if let Some(original) = previous.apps.iter_mut().find(|other| other.id == app.id) {
                        original.user_liked = app.user_liked;
                        original.user_rating = app.user_rating;
                        original.likes_count = app.likes_count;
                        original.ratings_count = app.ratings_count;
                        original.comments_count = app.comments_count;
                        original.rating = app.rating;
                    }
                    previous.apply_store_tab(tab, &self.installed);
                    self.state = AppState::Catalog(previous);
                    self.audio.play(crate::audio::Sfx::TabTransition);
                }
            }
            AppCommand::MoreByAuthor(author) => {
                if let AppState::Detail { app, previous, .. } = &mut self.state {
                    if let Some(original) = previous.apps.iter_mut().find(|other| other.id == app.id) {
                        original.user_liked = app.user_liked;
                        original.user_rating = app.user_rating;
                        original.likes_count = app.likes_count;
                        original.ratings_count = app.ratings_count;
                        original.comments_count = app.comments_count;
                        original.rating = app.rating;
                    }
                    let mut previous = std::mem::replace(previous.as_mut(), CatalogState::empty());
                    previous.tab = StoreTab::Categories;
                                        previous.search_query = author;
                    previous.category_filter = None;
                    previous.refresh_filter();
                    self.state = AppState::Catalog(previous);
                    self.audio.play(crate::audio::Sfx::OutOfDetail);
                }
            }
            AppCommand::OpenScreenshot(index) => {
                if let AppState::Detail { lightbox, app, .. } = &mut self.state
                    && index < app.screenshot_urls.len()
                {
                    *lightbox = Some(index);
                }
            }
            AppCommand::CloseScreenshot => {
                if let AppState::Detail { lightbox, .. } = &mut self.state {
                    *lightbox = None;
                }
            }
            AppCommand::BackToCatalog => self.back_to_catalog(),
            AppCommand::MarkUpdated => {
                if let AppState::Detail { app, .. } = &self.state
                    && !self.owns_install(app)
                    && self.can_mark_updated(app)
                {
                    match self.installed.mark_updated(app) {
                        Ok(()) => self.audio.play(crate::audio::Sfx::Activation),
                        Err(err) => crate::install::log_file(&format!("mark as updated failed for '{}': {err}", app.name)),
                    }
                }
            }
            AppCommand::ConfirmClash => {
                if let AppState::Detail { clash_prompt, .. } = &mut self.state
                    && clash_prompt.take().is_some()
                {
                    self.install_current();
                }
            }
            AppCommand::CancelClash => {
                if let AppState::Detail { clash_prompt, .. } = &mut self.state
                    && clash_prompt.take().is_some()
                {
                    self.audio.play(crate::audio::Sfx::HideModal);
                }
            }
            AppCommand::InstallCurrent => {
                if let AppState::Detail { app, previous, data_prompt: false, clash_prompt, .. } = &mut self.state
                    && let Some(other) = self.installed.title_clash(app, &previous.apps)
                {
                    *clash_prompt = Some(other);
                    self.audio.play(crate::audio::Sfx::ShowModal);
                    return Ok(());
                }
                self.install_current();
            }
            AppCommand::WantGameData => {
                if let AppState::Detail { app, data_prompt: true, data_step, .. } = &mut self.state
                    && *data_step == DataStep::Choice
                {
                    if !app.game_data_languages.is_empty() {
                        *data_step = DataStep::Language;
                        self.audio.play(crate::audio::Sfx::Activation);
                        return Ok(());
                    }
                    return self.continue_with_data();
                }
            }
            AppCommand::ConfirmDataLanguage => {
                if matches!(self.state, AppState::Detail { data_prompt: true, data_step: DataStep::Language, .. }) {
                    return self.continue_with_data();
                }
            }
            AppCommand::SelectDataLanguage(choice) => {
                if let AppState::Detail { app, data_prompt: true, data_language, .. } = &mut self.state
                    && choice <= app.game_data_languages.len()
                    && *data_language != choice
                {
                    *data_language = choice;
                    self.audio.play(crate::audio::Sfx::Activation);
                }
            }
            AppCommand::InstallAppOnly => {
                if let AppState::Detail { app, data_prompt, .. } = &mut self.state {
                    *data_prompt = false;
                    let mut entry = app.clone();
                    entry.data_url = None;
                    entry.data_size_bytes = 0;
                    if crate::install::space_shortfall(&entry).is_none() {
                        self.request_install(entry);
                    }
                }
            }
            AppCommand::CancelDataPrompt => {
                if let AppState::Detail { data_prompt, .. } = &mut self.state
                    && *data_prompt
                {
                    *data_prompt = false;
                    self.audio.play(crate::audio::Sfx::HideModal);
                }
            }
            // a background job's button can be tapped while another app installs: never drop that one
            AppCommand::DismissInstall => {
                if !self.install_busy() {
                    self.install = None;
                }
            }
            AppCommand::SelfUpdate => {
                return self.run_self_update();
            }
            AppCommand::RequestCancelInstall => {
                // One press must not throw away a download: the first arms, the second cancels.
                if !self.cancel_armed() {
                    self.cancel_armed_at = Some(std::time::Instant::now());
                    return Ok(());
                }
                self.cancel_armed_at = None;
                return self.handle_command(AppCommand::CancelInstall);
            }
            // Only the running install: the queue moves on to the next one (Downloads removes queued ones).
            AppCommand::CancelInstall => {
                if let Some(job) = &self.install
                    && job.progress.is_cancellable()
                {
                    job.cancel.store(true, std::sync::atomic::Ordering::Relaxed);
                }
            }
            AppCommand::OpenNews => {
                self.news_view = Some(NewsView::default());
                self.audio.play(crate::audio::Sfx::MenuFlyIn);
            }
            // only reachable while the News modal is open, which handles it above
            AppCommand::NewsOpen(_) => {}
            AppCommand::OpenDownloads => {
                self.downloads_modal = true;
                self.downloads_cursor = 0;
                crate::app::ui::downloads::refresh();
                self.audio.play(crate::audio::Sfx::MenuFlyIn);
            }
            AppCommand::CloseDownloads => {
                self.downloads_modal = false;
                self.audio.play(crate::audio::Sfx::HideModal);
            }
            AppCommand::OpenSettings => {
                let previous = match std::mem::replace(&mut self.state, AppState::Loading) {
                    AppState::Catalog(catalog) => {
                        self.settings_return = None;
                        Box::new(catalog)
                    }
                    mut detail @ AppState::Detail { .. } => {
                        let AppState::Detail { previous, lightbox, .. } = &mut detail else { unreachable!() };
                        *lightbox = None; // come back to the page itself, not a full-screen shot
                        let previous = std::mem::replace(previous, Box::new(CatalogState::empty()));
                        self.settings_return = Some(detail);
                        previous
                    }
                    // Start toggles: pressing it inside Settings leaves.
                    other @ AppState::Settings { .. } => {
                        self.state = other;
                        self.leave_settings();
                        return Ok(());
                    }
                    other @ AppState::Loading => {
                        self.state = other;
                        return Ok(());
                    }
                };
                self.refresh_cache_stats();
                self.cache_notice = None;
                self.state = AppState::Settings { previous, nav: ui::settings::SettingsNav::new() };
                self.audio.play(crate::audio::Sfx::MenuFlyIn);
            }
            AppCommand::CloseSettings => {
                // ○ backs out one level: a reorder in progress, an open choice list, the rows back to the
        // section list, then Settings itself.
                self.purge_armed = false;
                self.logout_armed = false;
                self.reboot_armed = false;
                self.tai_armed = None;
                if let AppState::Settings { nav, .. } = &mut self.state {
                    if nav.moving {
                        nav.moving = false;
                        self.tai_move_base = None;
                        self.refresh_tai();
                        return Ok(());
                    }
                    if nav.sub.is_some() {
                        close_settings_sub(nav);
                        return Ok(());
                    }
                    if !nav.rail {
                        nav.rail = true;
                        self.audio.play(crate::audio::Sfx::Navigate);
                        return Ok(());
                    }
                }
                self.leave_settings();
            }
            AppCommand::SetLanguage(lang) => {
                self.lang = lang;
                self.news = data::news::localize(self.news_raw.clone(), lang.code());
                crate::install::bg_jobs::write_strings(lang);
                data::settings::set_language(lang);
                if let AppState::Settings { nav, .. } = &mut self.state {
                    nav.sub = None;
                }
            }
            AppCommand::ToggleInstallNotifications => {
                self.install_notifications = !self.install_notifications;
                data::settings::set_install_notifications(self.install_notifications);
            }
            AppCommand::ToggleQueueWithoutAsking => {
                self.queue_without_asking = !self.queue_without_asking;
                data::settings::set_queue_without_asking(self.queue_without_asking);
            }
            AppCommand::ToggleReduceMotion => {
                let enabled = !ui::theme::reduce_motion();
                ui::theme::set_reduce_motion(enabled);
                data::settings::set_reduce_motion(enabled);
            }
            AppCommand::ToggleSoundEffects => {
                let enabled = !self.audio.is_enabled();
                self.audio.set_enabled(enabled);
                data::settings::set_sound_effects(enabled);
            }
            AppCommand::TogglePspInstallTarget => {
                self.psp_install_target = self.psp_install_target.toggle();
                data::settings::set_psp_install_target(self.psp_install_target);
            }
            AppCommand::TogglePspStorage => {
                self.psp_storage = self.psp_storage.toggle();
                data::settings::set_psp_storage(self.psp_storage);
            }
            AppCommand::SendLogs => self.send_logs(),
            AppCommand::RunNetTest => self.run_net_test(),
            AppCommand::ClearIconCache => {
                let freed = data::cache_manager::clear_icon_cache();
                self.icons.clear_disk_index();
                self.icons_need_clear = true;
                self.refresh_cache_stats();
                self.cache_notice =
                    Some(self.lang.settings_cleared_icons(&data::cache_manager::format_bytes(freed)));
            }
            AppCommand::ClearCatalogCache => {
                let _ = data::cache_manager::clear_catalog_cache();
                self.spawn_catalog_fetch(false);
                self.refresh_cache_stats();
                self.cache_notice = Some(self.lang.settings_cleared_catalog().to_owned());
            }
            AppCommand::PurgeAllCache => {
                // Destructive: the first press only arms it, the second one purges.
                self.purge_armed = !self.purge_armed;
                if self.purge_armed {
                    return Ok(());
                }
                let freed = data::cache_manager::purge_all_cache();
                self.icons.clear_disk_index();
                self.icons_need_clear = true;
                self.spawn_catalog_fetch(false);
                self.refresh_cache_stats();
                self.cache_notice =
                    Some(self.lang.settings_purged_all(&data::cache_manager::format_bytes(freed)));
            }
            AppCommand::ToggleLike => {
                if let AppState::Detail { app, .. } = &mut self.state {
                    let liked = !app.user_liked;
                    app.user_liked = liked;
                    app.likes_count = if liked {
                        app.likes_count.saturating_add(1)
                    } else {
                        app.likes_count.saturating_sub(1)
                    };
                    let app_id = app.id.clone();
                    tokio::spawn(async move {
                        if let Err(err) = data::api::set_like(&app_id, liked).await {
                            eprintln!("like update failed: {err:#}");
                        }
                    });
                    self.audio.play(if liked { crate::audio::Sfx::ToggleOn } else { crate::audio::Sfx::ToggleOff });
                }
            }
            AppCommand::RateCurrent(score) => {
                if let AppState::Detail { app, .. } = &mut self.state {
                    if app.user_rating.is_none() {
                        app.ratings_count = app.ratings_count.saturating_add(1);
                        let total = app.ratings_count as f32;
                        app.rating = if total > 1.0 {
                            (app.rating * (total - 1.0) + score as f32) / total
                        } else {
                            score as f32
                        };
                    }
                    app.user_rating = Some(score);
                    let app_id = app.id.clone();
                    tokio::spawn(async move {
                        if let Err(err) = data::api::post_rating(&app_id, score).await {
                            eprintln!("rating submit failed: {err:#}");
                        }
                    });
                }
            }
            AppCommand::RequestCommentEntry => {
                if let AppState::Detail { comment_entry_requested, .. } = &mut self.state {
                    *comment_entry_requested = true;
                    self.audio.play(crate::audio::Sfx::ShowModal);
                }
            }
            AppCommand::RequestCommentReply(parent_id) => {
                self.comment_reply_to = Some(parent_id);
                self.handle_command(AppCommand::RequestCommentEntry)?;
            }
            AppCommand::CloseCommentEntry => {
                self.comment_reply_to = None;
                if let AppState::Detail { comment_entry_requested, .. } = &mut self.state {
                    *comment_entry_requested = false;
                    self.audio.play(crate::audio::Sfx::HideModal);
                }
            }
            AppCommand::SubmitComment(content) => {
                let content = content.trim().to_owned();
                if !content.is_empty()
                    && let AppState::Detail { app, comments, .. } = &mut self.state
                {
                    let author_name = data::auth::username().unwrap_or_else(data::client_id::display_name);
                    let parent_id = self.comment_reply_to.take();
                    comments.insert(
                        0,
                        data::api::Comment {
                            id: String::new(),
                            parent_id: parent_id.clone(),
                            verified: data::auth::is_verifier(),
                            author_name: author_name.clone(),
                            created_at: String::new(),
                            content: content.clone(),
                        },
                    );
                    app.comments_count = app.comments_count.saturating_add(1);
                    let app_id = app.id.clone();
                    // Refetch after the post so the new comment gets its server id (needed to reply to it).
                    let (tx, rx) = oneshot::channel();
                    self.comments_rx = Some(rx);
                    tokio::spawn(async move {
                        if let Err(err) =
                            data::api::post_comment(&app_id, &author_name, &content, parent_id.as_deref()).await
                        {
                            eprintln!("comment submit failed: {err:#}");
                            return;
                        }
                        if let Ok(comments) = data::api::fetch_comments(&app_id).await {
                            let _ = tx.send((app_id, comments));
                        }
                    });
                }
            }
            AppCommand::OpenVerifyModal => {
                if let Some((_, v)) = &self.verification
                    && v.can_verify
                    && matches!(self.state, AppState::Detail { lightbox: None, .. })
                {
                    let mine = v.mine.as_ref();
                    self.verify_modal = Some(VerifyDraft {
                        score: mine.map(|m| m.score.to_string()).unwrap_or_default(),
                        note: mine.and_then(|m| m.note.clone()).unwrap_or_default(),
                        installs: mine.is_none_or(|m| m.installs_ok),
                        works: mine.is_none_or(|m| m.works_ok),
                        focus: 0,
                    });
                    self.audio.play(crate::audio::Sfx::ShowModal);
                }
            }
            AppCommand::VerifyActivate(_) | AppCommand::SubmitVerifyText(_) | AppCommand::CloseVerifyEntry => {}
            AppCommand::SubmitVerification { score, installs_ok, works_ok, note } => {
                if let AppState::Detail { app, .. } = &self.state
                    && self.verification.as_ref().is_some_and(|(_, v)| v.can_verify)
                {
                    let app_id = app.id.clone();
                    let (tx, rx) = oneshot::channel();
                    self.verification_rx = Some(rx);
                    let lang = self.lang;
                    crate::install::log_file(&format!("verification: app={app_id} score={score} installs={installs_ok} works={works_ok}"));
                    tokio::spawn(async move {
                        if let Err(err) = data::api::put_verification(&app_id, score, installs_ok, works_ok, &note).await {
                            crate::install::log_file(&format!("verification failed: {err:#}"));
                            crate::install::notify::send(&lang.tr("verify-failed"));
                            return;
                        }
                        crate::install::notify::send(&lang.tr("verify-saved").replace("%n", &score.to_string()));
                        if let Ok(v) = data::api::fetch_verification(&app_id).await {
                            let _ = tx.send((app_id, v));
                        }
                    });
                }
            }
            AppCommand::RequestAuthInput(target) => {
                self.auth_input_target = Some(target);
                self.audio.play(crate::audio::Sfx::ShowModal);
            }
            AppCommand::CloseAuthInput => {
                self.auth_input_target = None;
                self.audio.play(crate::audio::Sfx::HideModal);
            }
            AppCommand::SubmitAuthInput(text) => {
                if let Some(target) = self.auth_input_target.take() {
                    match target {
                        crate::input::TextTarget::AuthUsername => self.auth_form.username = text.trim().to_owned(),
                        crate::input::TextTarget::RomsDir(index) => {
                            if let Some(console) = crate::roms::ROM_CONSOLES.get(index as usize) {
                                data::settings::set_roms_dir(console.code, &text);
                                self.roms_dirs[index as usize] = data::settings::roms_dir(console.code);
                            }
                        }
                        crate::input::TextTarget::AuthPassword => self.auth_form.password = text,
                        crate::input::TextTarget::AuthEmail => self.auth_form.email = text.trim().to_owned(),
                        _ => {}
                    }
                }
            }
            AppCommand::AuthToggleMode => {
                self.auth_form.is_register = !self.auth_form.is_register;
                self.auth_status_message = None;
                self.audio.play(crate::audio::Sfx::Navigate);
            }
            AppCommand::AuthSubmit => {
                if !self.auth_busy {
                    let username = self.auth_form.username.trim().to_owned();
                    let password = self.auth_form.password.clone();
                    let email = if self.auth_form.email.trim().is_empty() {
                        None
                    } else {
                        Some(self.auth_form.email.trim().to_owned())
                    };
                    let is_register = self.auth_form.is_register;

                    if username.is_empty() || password.is_empty() {
                        self.auth_status_message = Some((self.lang.tr("auth-error-empty"), true));
                        self.audio.play(crate::audio::Sfx::HideModal);
                        return Ok(());
                    }

                    self.auth_busy = true;
                    self.auth_status_message = None;
                    self.audio.play(crate::audio::Sfx::Activation);

                    let (tx, rx) = oneshot::channel();
                    self.auth_rx = Some(rx);

                    tokio::spawn(async move {
                        let res = if is_register {
                            crate::data::api::register_user(&username, &password, email.as_deref()).await
                        } else {
                            crate::data::api::login_user(&username, &password).await
                        };
                        let _ = tx.send(res.map_err(|e| e.to_string()));
                    });
                }
            }
            AppCommand::VerifierApply => {
                // The server enforces the rules; this only avoids pointless requests.
                let can_apply = matches!(self.verifier_status.as_deref(), Some("not_applied" | "rejected" | "unavailable"));
                if crate::data::auth::is_logged_in() && can_apply && self.verifier_rx.is_none() {
                    self.auth_status_message = None;
                    self.audio.play(crate::audio::Sfx::Activation);
                    let (tx, rx) = oneshot::channel();
                    self.verifier_rx = Some(rx);
                    tokio::spawn(async move {
                        let _ = tx.send(crate::data::api::apply_verifier().await.map_err(|e| e.to_string()));
                    });
                }
            }
            AppCommand::AuthLogout => {
                self.logout_armed = !self.logout_armed;
                if self.logout_armed {
                    return Ok(());
                }
                if let Some(token) = crate::data::auth::current().and_then(|s| s.refresh_token) {
                    tokio::spawn(crate::data::api::revoke_session(token));
                }
                crate::data::auth::logout();
                self.verifier_status = None;
                self.verifier_rx = None;
                self.auth_status_message = Some((self.lang.tr("auth-logged-out"), false));
                self.audio.play(crate::audio::Sfx::ToggleOff);
            }
        }
        Ok(())
    }
    fn spawn_fetch_verification(&mut self, app_id: String) {
        let (tx, rx) = oneshot::channel();
        tokio::spawn(async move {
            match data::api::fetch_verification(&app_id).await {
                Ok(v) => {
                    let _ = tx.send((app_id, v));
                }
                Err(err) => eprintln!("verification fetch failed: {err:#}"),
            }
        });
        self.verification_rx = Some(rx);
    }
    fn open_app(&mut self, filtered_index: usize) {
        let entry = match &self.state {
            AppState::Catalog(catalog) => catalog
                .filtered_indices
                .get(filtered_index)
                .and_then(|&real_index| catalog.apps.get(real_index))
                .cloned(),
            _ => None,
        };
        let Some(entry) = entry else { return };
        self.open_entry(entry, Some(filtered_index));
    }
    fn open_entry(&mut self, entry: AppEntry, filtered_index: Option<usize>) {
        let placeholder = AppState::Detail {
            app: entry.clone(),
            previous: Box::new(CatalogState::empty()),
            scroll_delta: 0.0,
            comments: Vec::new(),
            comments_loaded: false,
            comment_entry_requested: false,
            data_prompt: false,
            data_language: 0,
            data_step: DataStep::Choice,
            uninstall_prompt: false,
            clash_prompt: None,
            lightbox: None,
            detail_focus: DetailFocus::Primary,
            verified_tab: false,
        };
        let AppState::Catalog(mut catalog) = std::mem::replace(&mut self.state, placeholder) else {
            unreachable!("checked above that self.state is Catalog")
        };
        if let Some(filtered_index) = filtered_index {
            catalog.selected = filtered_index;
            catalog.selection_active = true;
        }
        let app_id = entry.id.clone();
        let (tx, rx) = oneshot::channel();
        tokio::spawn(async move {
            match data::api::fetch_comments(&app_id).await {
                Ok(comments) => {
                    let _ = tx.send((app_id, comments));
                }
                Err(err) => eprintln!("comments fetch failed: {err:#}"),
            }
        });
        self.comments_rx = Some(rx);
        self.verification = None;
        self.spawn_fetch_verification(entry.id.clone());
        let social_id = entry.id.clone();
        let (social_tx, social_rx) = oneshot::channel();
        tokio::spawn(async move {
            match data::api::fetch_social(&social_id).await {
                Ok(social) => {
                    let _ = social_tx.send((social_id, social));
                }
                Err(err) => eprintln!("social state fetch failed: {err:#}"),
            }
        });
        self.social_rx = Some(social_rx);
        if entry.platform == data::Platform::Theme {
            let theme_id = entry.id.clone();
            let theme_hash = entry.hash.clone();
            let (tx, rx) = oneshot::channel();
            tokio::spawn(async move {
                let detail = data::psvt::fetch_detail(&theme_id, &theme_hash).await;
                let _ = tx.send((theme_id, detail));
            });
            self.theme_detail_rx = Some(rx);
        }
        self.state = AppState::Detail {
            app: entry,
            previous: Box::new(catalog),
            scroll_delta: 0.0,
            comments: Vec::new(),
            comments_loaded: false,
            comment_entry_requested: false,
            data_prompt: false,
            data_language: 0,
            data_step: DataStep::Choice,
            uninstall_prompt: false,
            clash_prompt: None,
            lightbox: None,
            detail_focus: DetailFocus::Primary,
            verified_tab: false,
        };
        self.audio.play(crate::audio::Sfx::IntoDetail);
    }
    pub fn clear_one_shot_ui_state(&mut self) {
        self.roms.scroll_to_selected = false;
        match &mut self.state {
            AppState::Catalog(catalog) => {
                catalog.scroll_to_selected = false;
                catalog.scroll_reset = false;
                catalog.scroll_category_into_view = false;
            }
            AppState::Detail { .. } => {}
            _ => {}
        }
    }
    fn back_to_catalog(&mut self) {
        if let AppState::Detail { lightbox: Some(_), .. } = &self.state {
            if let AppState::Detail { lightbox, .. } = &mut self.state {
                *lightbox = None;
            }
            return;
        }
        if let AppState::Catalog(catalog) = &mut self.state {
            if !catalog.search_query.is_empty() || catalog.search_requested {
                catalog.search_query.clear();
                catalog.search_requested = false;
                match catalog.tab {
                    StoreTab::Library => catalog.apply_install_filter(&self.installed, false),
                    StoreTab::Updates => catalog.apply_install_filter(&self.installed, true),
                    StoreTab::Categories => catalog.refresh_filter(),
                    StoreTab::Roms => {}
                }
                return;
            }
        }
        if let AppState::Detail { app, previous, .. } = &mut self.state {
            if let Some(original) = previous.apps.iter_mut().find(|other| other.id == app.id) {
                original.user_liked = app.user_liked;
                original.user_rating = app.user_rating;
                original.likes_count = app.likes_count;
                original.ratings_count = app.ratings_count;
                original.comments_count = app.comments_count;
                original.rating = app.rating;
            }
            let mut previous = std::mem::replace(previous.as_mut(), CatalogState::empty());
            previous.search_requested = false;
            match previous.tab {
                StoreTab::Library => previous.apply_install_filter(&self.installed, false),
                StoreTab::Updates => previous.apply_install_filter(&self.installed, true),
                _ => previous.refresh_filter_preserving_selection(),
            }
            self.state = AppState::Catalog(previous);
            self.audio.play(crate::audio::Sfx::OutOfDetail);
        }
    }
}


/// Preselects the extra language matching the app's UI language, else the default (0).
fn preferred_data_language(app: &AppEntry, ui: crate::app::i18n::Language) -> usize {
    let code = ui.code();
    app.game_data_languages
        .iter()
        .position(|l| l.language.split('-').next() == Some(code))
        .map_or(0, |i| i + 1)
}


fn plugin_entries(apps: &[AppEntry]) -> Vec<AppEntry> {
    apps.iter().filter(|app| app.platform == crate::data::Platform::Plugin).cloned().collect()
}

/// Closes an open choice list; reverts any unconfirmed theme preview.
fn close_settings_sub(nav: &mut ui::settings::SettingsNav) {
    if nav.sub == Some(ui::settings::SubPage::Theme) {
        ui::theme::set_theme(nav.theme_before);
    }
    nav.sub = None;
    nav.moving = false;
}

