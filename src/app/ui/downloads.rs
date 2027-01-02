//! Unified Background Downloads Manager UI (native LiveArea `d0.pdb` + `vitaforge_bg.suprx` queue).
use crate::app::ui::chrome_icons::{self, ChromeIcon};
use crate::app::ui::theme::*;
use crate::app::ui::widgets::Glyph;
use crate::app::i18n::Language;
use crate::data::cache_manager::format_bytes;
use crate::install::bg_jobs::{self, Control, Kind, NativeBgdlEntry, Status};
use crate::install::bg_plugin::{self, PluginStatus};
use std::collections::HashMap;
use std::path::Path;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

#[derive(Clone, Debug, Default)]
pub struct QueueSummary {
    pub active: usize,
    pub failed: usize,
    /// Jobs seen finished so far (only ever grows); App rescans installed apps when it does.
    pub finished: usize,
    pub progress: Option<f32>,
}

impl QueueSummary {
    /// Home tile text, e.g. "2 active · 40%", "1 failed", "Downloads".
    pub fn label(&self, lang: Language) -> String {
        let n = |k: &str, v: usize| lang.tr_args(k, &[("n", &v.to_string())]);
        let mut parts = Vec::new();
        if self.active > 0 {
            parts.push(n("dl-tile-active", self.active));
            if let Some(p) = self.progress {
                parts.push(format!("{}%", (p * 100.0) as u32));
            }
        }
        if self.failed > 0 {
            parts.push(n("dl-tile-failed", self.failed));
        }
        if parts.is_empty() { lang.tr("dl-title") } else { parts.join(" · ") }
    }
}

/// Cached background queue summary for the Home tile (refreshed at most every 2s).
pub fn cached_summary() -> QueueSummary {
    static CACHE: OnceLock<Mutex<(Instant, QueueSummary, std::collections::HashSet<String>)>> = OnceLock::new();
    let lock = CACHE.get_or_init(|| {
        Mutex::new((Instant::now() - Duration::from_secs(10), QueueSummary::default(), Default::default()))
    });
    let mut guard = lock.lock().unwrap_or_else(|e| e.into_inner());
    if guard.0.elapsed() < Duration::from_secs(2) {
        return guard.1.clone();
    }
    let rows = grouped(); // same corrections as the modal (a retrying download is not "failed")
    let mut active = 0usize;
    let mut failed = 0usize;
    let mut finished = guard.1.finished;
    let mut sum = 0.0_f32;
    let mut count = 0usize;
    for r in &rows {
        if r.active {
            active += 1;
            if let Some(f) = r.fraction {
                sum += f;
                count += 1;
            }
        } else if r.tone == Tone::Bad {
            failed += 1;
        } else if r.tone == Tone::Good && guard.2.insert(r.key.clone()) {
            // counted once per job: a row flickering in and out of "finished" must not rescan again
            finished += 1;
        }
    }
    let progress = (count > 0).then(|| (sum / count as f32).clamp(0.0, 1.0));
    let summary = QueueSummary { active, failed, finished, progress };
    guard.0 = Instant::now();
    guard.1 = summary.clone();
    summary
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Section {
    Active,
    Queued,
    Recent,
}

/// Drives the row's accent colour.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Tone {
    Busy,
    Paused,
    Good,
    Bad,
}

#[derive(Clone)]
pub struct BgDownloadRow {
    /// Stable key for speed tracking: job id, or `n:<folder>` for foreign native downloads.
    key: String,
    pub id: Option<String>,
    pub title: String,
    /// i18n key (`dl-phase-*`).
    pub phase: &'static str,
    pub fraction: Option<f32>,
    pub done_bytes: u64,
    pub total_bytes: u64,
    /// Error text for failed rows, empty otherwise.
    pub detail: String,
    /// Pause/resume/cancel apply.
    pub active: bool,
    pub paused: bool,
    pub ready_vpk: Option<String>,
    /// Installed app to open from a finished row.
    pub launch: Option<String>,
    /// Its native card, `ux0:bgdl/t/<folder>`, when one is known.
    pub folder: Option<String>,
    pub section: Section,
    pub tone: Tone,
    /// Bytes per second, smoothed; only while bytes are moving.
    pub speed: Option<u64>,
    /// An install VitaForge runs itself (not the plugin): the running one or a queued one.
    pub app_job: Option<AppJob>,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum AppJob {
    Running,
    /// Index in the app's install queue.
    Queued(usize),
}

/// A row for an install VitaForge runs itself; `held` = left from last time, waiting for ✕.
/// `detail` says what it is doing (data or app, how far) or, queued, what it will fetch.
pub fn app_row(job: AppJob, title: &str, detail: String, progress: Option<&crate::install::Progress>, held: bool) -> BgDownloadRow {
    use crate::install::Progress;
    let (phase, section, tone) = match (job, progress) {
        (AppJob::Queued(_), _) if held => ("dl-phase-paused", Section::Queued, Tone::Paused),
        (AppJob::Queued(_), _) => ("dl-phase-queued", Section::Queued, Tone::Busy),
        (AppJob::Running, Some(Progress::Downloading { .. } | Progress::DownloadingData { .. } | Progress::Resolving)) => {
            ("dl-phase-downloading", Section::Active, Tone::Busy)
        }
        (AppJob::Running, Some(Progress::Finishing { .. })) => ("dl-phase-finishing", Section::Active, Tone::Busy),
        (AppJob::Running, _) => ("dl-phase-installing", Section::Active, Tone::Busy),
    };
    BgDownloadRow {
        key: format!("app:{title}"),
        id: None,
        title: title.to_owned(),
        phase,
        fraction: progress.and_then(|p| p.fraction()),
        done_bytes: 0,
        total_bytes: 0,
        detail,
        active: false,
        paused: held,
        ready_vpk: None,
        launch: None,
        folder: None,
        section,
        tone,
        speed: None,
        app_job: Some(job),
    }
}

/// Collects a snapshot of the plugin queue (`ux0:data/vitaforge/bg`) joined with live native
/// BGDL progress (`ux0:bgdl/t/*/d0.pdb`), matched by job id (the proxy file name) first.
pub fn snapshot() -> Vec<BgDownloadRow> {
    let native: Vec<NativeBgdlEntry> = bg_jobs::list_native_bgdl(Path::new("ux0:bgdl/t"));
    let mut used_native = vec![false; native.len()];
    let mut rows: Vec<BgDownloadRow> = Vec::new();
    let now_unix = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());

    let qdir = Path::new(bg_jobs::QUEUE_DIR);
    for id in bg_jobs::list(qdir) {
        let Some(job) = bg_jobs::read_job(qdir, &id) else {
            continue;
        };
        let state = bg_jobs::read_state(qdir, &id);
        let status = state.as_ref().map_or(Status::Queued, |s| s.status);
        let updated = state.as_ref().map_or(0, |s| s.updated);

        let free = |idx: usize| !used_native[idx];
        let matched_idx = native
            .iter()
            .enumerate()
            .position(|(idx, n)| free(idx) && n.job_id.as_deref() == Some(id.as_str()))
            .or_else(|| {
                native.iter().enumerate().position(|(idx, n)| {
                    free(idx)
                        && n.job_id.is_none()
                        && ((job.size > 0 && job.size == n.total) || (!n.title.is_empty() && n.title == job.name))
                })
            });

        let st = |f: fn(&bg_jobs::State) -> u64| state.as_ref().map_or(0, f);
        let total = match st(|s| s.total) {
            0 => job.size,
            t => t,
        };
        let (mut phase, mut section, mut tone, mut active) = match status {
            Status::Queued => ("dl-phase-queued", Section::Queued, Tone::Busy, true),
            Status::Downloading => ("dl-phase-downloading", Section::Active, Tone::Busy, true),
            Status::Paused => ("dl-phase-paused", Section::Active, Tone::Paused, true),
            Status::Verifying => ("dl-phase-verifying", Section::Active, Tone::Busy, true),
            Status::Extracting if job.kind == Kind::Vpk => ("dl-phase-installing", Section::Active, Tone::Busy, true),
            Status::Extracting => ("dl-phase-extracting", Section::Active, Tone::Busy, true),
            Status::Completed if job.kind == Kind::VpkOnly => ("dl-phase-ready", Section::Recent, Tone::Good, false),
            Status::Completed => ("dl-phase-installed", Section::Recent, Tone::Good, false),
            Status::Cancelled => ("dl-phase-cancelled", Section::Recent, Tone::Paused, false),
            Status::Failed => ("dl-phase-failed", Section::Recent, Tone::Bad, false),
        };
        let (mut done_bytes, mut total_bytes) = match status {
            Status::Extracting => (st(|s| s.extract_done), st(|s| s.extract_total)),
            Status::Completed => (total, total),
            _ => (st(|s| s.downloaded), total),
        };

        if let Some(idx) = matched_idx {
            used_native[idx] = true;
            let n = &native[idx];
            // A progress-only card (1 MB stand-in) says nothing about the real job: the plugin
            // downloads it either way, so neither its bytes nor its failure apply.
            let mirror = n.total == bg_jobs::MIRROR_SIZE;
            if !mirror && matches!(status, Status::Downloading | Status::Queued) {
                (done_bytes, total_bytes) = (n.downloaded, n.total);
                section = Section::Active;
                if n.status_code & 0x8000_0000 != 0 {
                    (phase, section, tone, active) = ("dl-phase-failed-livearea", Section::Recent, Tone::Bad, false);
                } else if n.done {
                    phase = "dl-phase-finishing";
                    done_bytes = n.total;
                } else {
                    phase = "dl-phase-downloading";
                }
            }
        } else if status == Status::Downloading && updated > 0 && now_unix.saturating_sub(updated) > 15 {
            // LiveArea no longer has this download (cancelled or dropped from the notification tray).
            (phase, section, tone, active) = ("dl-phase-stopped", Section::Recent, Tone::Bad, false);
        }

        let fraction = match status {
            Status::Completed => Some(1.0),
            _ => (total_bytes > 0).then(|| (done_bytes as f32 / total_bytes as f32).clamp(0.0, 1.0)),
        };
        let detail = if tone == Tone::Bad {
            state.as_ref().map(|s| s.error.clone()).unwrap_or_default()
        } else {
            String::new()
        };
        let folder = matched_idx.map(|idx| native[idx].folder.clone());
        let tid = job.title_id.trim();
        let launch = (status == Status::Completed
            && job.kind != Kind::VpkOnly
            && tid.len() == 9
            && Path::new(&format!("ux0:app/{tid}")).exists())
        .then(|| tid.to_owned());
        rows.push(BgDownloadRow {
            key: id.clone(),
            // PSP/PS1 PKGs (and ROMs) are kept files too, but VitaForge installs those itself
            ready_vpk: (status == Status::Completed && job.kind == Kind::VpkOnly && job.dest.to_ascii_lowercase().ends_with(".vpk"))
                .then(|| job.dest.clone()),
            launch,
            folder,
            id: Some(id),
            title: if job.name.is_empty() { "…".into() } else { job.name },
            phase,
            fraction,
            done_bytes,
            total_bytes,
            detail,
            active,
            paused: status == Status::Paused,
            section,
            tone,
            speed: None,
            app_job: None,
        });
    }

    for (idx, n) in native.into_iter().enumerate() {
        // ours but already cleared from the queue: the card is the plugin's business now
        if used_native[idx] || n.job_id.is_some() {
            continue;
        }
        let failed = n.status_code & 0x8000_0000 != 0;
        let (phase, section, tone) = if failed {
            ("dl-phase-failed-livearea", Section::Recent, Tone::Bad)
        } else if n.done {
            ("dl-phase-completed", Section::Recent, Tone::Good)
        } else {
            ("dl-phase-downloading", Section::Active, Tone::Busy)
        };
        rows.push(BgDownloadRow {
            folder: Some(n.folder.clone()),
            key: format!("n:{}", n.folder),
            id: None,
            title: if n.title.is_empty() { n.folder } else { n.title },
            phase,
            fraction: (n.total > 0).then(|| (n.downloaded as f32 / n.total as f32).clamp(0.0, 1.0)),
            done_bytes: n.downloaded,
            total_bytes: n.total,
            detail: String::new(),
            active: false,
            paused: false,
            ready_vpk: None,
            launch: None,
            section,
            tone,
            speed: None,
            app_job: None,
        });
    }
    let rank = |s: Section| s as u8;
    rows.sort_by_key(|r| rank(r.section));
    rows
}

struct Cache {
    at: Option<Instant>,
    /// A disk read is running on its own thread.
    busy: bool,
    /// refresh() came while a read was running: that read may predate the action.
    dirty: bool,
    rows: Vec<BgDownloadRow>,
    /// key -> (when, bytes, smoothed speed, last time the bytes grew)
    seen: HashMap<String, (Instant, u64, f64, Option<Instant>)>,
}

fn cache() -> &'static Mutex<Cache> {
    static CACHE: OnceLock<Mutex<Cache>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(Cache { at: None, busy: false, dirty: false, rows: Vec::new(), seen: HashMap::new() }))
}

/// Rows in display order (active, queued, recent). Cached 1s so the modal doesn't hit the
/// disk every frame; `refresh` forces a re-read. Speeds come from the byte delta between reads.
/// The running or queued background download of title `name`, if any (detail button, duplicate guard).
/// Called every frame on the detail page: finds the row under the lock instead of cloning them all.
pub fn in_flight(name: &str) -> Option<BgDownloadRow> {
    rows_locked().rows.iter().find(|r| {
        r.title.strip_suffix(" (Data)").unwrap_or(&r.title) == name
            && matches!(r.section, Section::Active | Section::Queued)
            && matches!(r.tone, Tone::Busy | Tone::Paused)
    }).cloned()
}

pub fn grouped() -> Vec<BgDownloadRow> {
    rows_locked().rows.clone()
}

/// The cache, with a background re-read started when it is due.
fn rows_locked() -> std::sync::MutexGuard<'static, Cache> {
    let mut c = cache().lock().unwrap_or_else(|e| e.into_inner());
    // snapshot() lists the queue and every LiveArea card on the card: a stall of several
    // frames that made Home flicker under the open modal (2026-12-05). Read it off the UI thread.
    // Nothing moving: the queue only changes through our own actions (which call refresh())
    // or the plugin finishing, so re-read every 10 s instead of every second.
    let idle = !c.rows.iter().any(|r| matches!(r.section, Section::Active | Section::Queued));
    let every = Duration::from_secs(if idle { 10 } else { 1 });
    if !c.busy && c.at.is_none_or(|t| t.elapsed() >= every) {
        c.busy = true;
        // 256 KiB like the tokio workers: std's default reserved 2 MiB for every re-read
        let spawned = std::thread::Builder::new().name("dl-rows".into()).stack_size(256 * 1024).spawn(|| {
            crate::lower_background_priority();
            let rows = snapshot();
            let mut c = cache().lock().unwrap_or_else(|e| e.into_inner());
            apply(&mut c, rows);
            c.busy = false;
            if std::mem::take(&mut c.dirty) {
                c.at = None;
            }
        });
        if spawned.is_err() {
            c.busy = false;
        }
    }
    c
}

fn apply(c: &mut Cache, mut rows: Vec<BgDownloadRow>) {
    {
        let now = Instant::now();
        let mut seen = HashMap::new();
        for row in &mut rows {
            let mut speed = 0.0;
            let mut grew_at = None;
            let mut anchor = (now, row.done_bytes);
            if let Some(&(at, bytes, old, grew)) = c.seen.get(&row.key) {
                if row.done_bytes > bytes {
                    let inst = (row.done_bytes - bytes) as f64 / now.duration_since(at).as_secs_f64().max(0.2);
                    speed = if old > 0.0 { old * 0.6 + inst * 0.4 } else { inst };
                    grew_at = Some(now);
                } else if row.done_bytes == bytes {
                    // the plugin saves .state every 2 s and this reads every 1 s: an unchanged read is
                    // no sample, so keep the speed and measure the next growth from the last one
                    (speed, grew_at, anchor) = (old, grew, (at, bytes));
                }
            }
            // SceDownload leaves an error code in d0.pdb while it retries a slow link; bytes still
            // arriving in the last 30 s mean it is downloading, whatever that code says
            if row.phase == "dl-phase-failed-livearea" && grew_at.is_some_and(|t| now.duration_since(t) < Duration::from_secs(30)) {
                row.phase = "dl-phase-downloading";
                row.tone = Tone::Busy;
                row.section = Section::Active;
                row.active = row.id.is_some();
            }
            let moving = row.tone == Tone::Busy && row.section == Section::Active;
            // nothing for 6 s (three missed saves): a stale speed would promise a wrong ETA
            let fresh = grew_at.is_some_and(|t| now.duration_since(t) < Duration::from_secs(6));
            row.speed = (moving && fresh && speed >= 1.0).then_some(speed as u64);
            seen.insert(row.key.clone(), (anchor.0, anchor.1, if moving { speed } else { 0.0 }, grew_at));
        }
        rows.sort_by_key(|r| r.section as u8);
        c.seen = seen;
        c.rows = rows;
        c.at = Some(now);
    }
}

/// Drops the cached rows so the next frame reads fresh state (on open and after an action).
pub fn refresh() {
    let mut c = cache().lock().unwrap_or_else(|e| e.into_inner());
    c.at = None;
    c.dirty = c.busy;
}

/// What ✕ does on a row.
pub enum Primary {
    /// Pause or resume (handled by `act`).
    Toggle,
    /// Start the install queue left from last time.
    ResumeQueue,
    /// Show the game's page: its install progress, or its place in the queue.
    ViewApp,
    Launch(String),
    Retry(String),
    Nothing,
}

pub fn primary(row: &BgDownloadRow) -> Primary {
    match (&row.id, &row.launch) {
        _ if row.app_job.is_some() => if row.paused { Primary::ResumeQueue } else { Primary::ViewApp },
        _ if row.active => Primary::Toggle,
        (_, Some(tid)) => Primary::Launch(tid.clone()),
        (Some(id), None) if row.tone == Tone::Bad || row.phase == "dl-phase-cancelled" => Primary::Retry(id.clone()),
        _ => Primary::Nothing,
    }
}

/// Pause/resume (✕) or cancel (□) a plugin row.
pub fn act(row: &BgDownloadRow, cancel: bool) {
    let (Some(id), true) = (row.id.as_deref(), row.active) else { return };
    let act = if cancel {
        Control::Cancel
    } else if row.paused {
        Control::Resume
    } else {
        Control::Pause
    };
    let _ = bg_jobs::control(Path::new(bg_jobs::QUEUE_DIR), id, act);
    refresh();
}

/// Removes one finished/failed row: its queue files and, if it failed, its native card.
/// Goes by what the row shows, because a LiveArea failure never reaches the plugin's state file.
fn remove_row(row: &BgDownloadRow) {
    if row.active {
        return;
    }
    if let Some(id) = &row.id {
        bg_jobs::forget(Path::new(bg_jobs::QUEUE_DIR), id);
    }
    if let (Tone::Bad, Some(folder)) = (row.tone, &row.folder) {
        let _ = std::fs::remove_dir_all(Path::new("ux0:bgdl/t").join(folder));
    }
}

/// □ on a finished/failed row.
pub fn remove(row: &BgDownloadRow) {
    remove_row(row);
    refresh();
}

/// △: everything in RECENT (finished, failed, cancelled), plus leftover failed native cards.
pub fn clear_finished() {
    for row in grouped().iter().filter(|r| r.section == Section::Recent) {
        remove_row(row);
    }
    bg_jobs::cleanup_failed_bgdl(Path::new("ux0:bgdl/t"));
    bg_jobs::cleanup_orphaned_parts(Path::new(bg_jobs::QUEUE_DIR));
    refresh();
}

fn tone_color(tone: Tone) -> egui::Color32 {
    match tone {
        Tone::Busy => pal().accent,
        Tone::Paused => pal().warning,
        Tone::Good => pal().success,
        Tone::Bad => pal().danger,
    }
}

fn eta(lang: Language, secs: u64) -> String {
    let time = match secs {
        0..60 => format!("{secs}s"),
        60..3600 => format!("{}m {:02}s", secs / 60, secs % 60),
        _ => format!("{}h {:02}m", secs / 3600, secs % 3600 / 60),
    };
    lang.tr_args("dl-left", &[("time", &time)])
}

/// One row as a card: status bar, title + phase pill, progress track, bytes · speed · ETA.
/// Returns true when tapped.
fn row_card(ui: &mut egui::Ui, lang: Language, row: &BgDownloadRow, focused: bool) -> bool {
    let width = ui.available_width();
    let has_bar = row.fraction.is_some() && row.tone != Tone::Bad;
    let height = if has_bar { 52.0 } else { 40.0 };
    let (rect, response) = ui.allocate_exact_size(egui::vec2(width, height), egui::Sense::click());
    let mut painter = ui.painter_at(rect.expand(2.0));
    // New rows (one just queued, say) fade in instead of popping into the list.
    painter.multiply_opacity(crate::app::ui::theme::appear_t(ui.ctx(), egui::Id::new(("dl_row_in", row.key.as_str())), 0.25));
    let color = tone_color(row.tone);
    let fill = if focused { pal().bg_card_hover } else { pal().bg_card };
    painter.rect_filled(rect, RADIUS_MD, fill);
    if focused {
        let ring = crate::app::ui::theme::glide_rect(ui.ctx(), egui::Id::new("downloads_focus"), rect);
        ui.painter().rect_stroke(ring, RADIUS_MD, egui::Stroke::new(2.0_f32, pal().accent), egui::StrokeKind::Inside);
        crate::app::ui::widgets::scroll_on_focus_arrival(ui, &response);
    }
    // status stripe
    painter.rect_filled(
        egui::Rect::from_min_size(rect.min + egui::vec2(6.0, 8.0), egui::vec2(3.0, height - 16.0)),
        1.5_f32,
        color,
    );

    let left = rect.left() + 18.0;
    let right = rect.right() - 12.0;
    // phase pill, right-aligned on the title line
    let pill = painter.layout_no_wrap(lang.tr(row.phase), font(FONT_MICRO), color);
    let pill_rect = egui::Rect::from_min_size(
        egui::pos2(right - pill.size().x - 14.0, rect.top() + 6.0),
        egui::vec2(pill.size().x + 14.0, 18.0),
    );
    painter.rect_filled(pill_rect, 10.0, color.gamma_multiply(0.18));
    painter.galley(pill_rect.center() - pill.size() * 0.5, pill, color);

    let title_w = (pill_rect.left() - left - 10.0).max(40.0);
    let title = painter.layout(
        row.title.clone(),
        font(FONT_BODY),
        pal().text,
        title_w,
    );
    // single line: clip anything that wraps
    let title_clip = egui::Rect::from_min_size(egui::pos2(left, rect.top() + 6.0), egui::vec2(title_w, 19.0));
    ui.painter_at(title_clip).galley(title_clip.min, title, pal().text);

    let mut info = Vec::new();
    // two queues share this list and behave differently (only the plugin's pause and survive a
    // closed app): say which one each row belongs to
    if row.app_job.is_some() {
        info.push(lang.tr("dl-source-app"));
    } else if row.id.is_some() {
        info.push(lang.tr("dl-source-bg"));
    }
    if !row.detail.is_empty() {
        info.push(row.detail.clone());
    } else if row.total_bytes > 0 {
        info.push(format!("{} / {}", format_bytes(row.done_bytes), format_bytes(row.total_bytes)));
    } else if row.done_bytes > 0 {
        info.push(format_bytes(row.done_bytes));
    }
    if let Some(speed) = row.speed {
        info.push(format!("{}/s", format_bytes(speed)));
        if row.total_bytes > row.done_bytes {
            info.push(eta(lang, (row.total_bytes - row.done_bytes) / speed.max(1)));
        }
    }
    if let Some(path) = &row.ready_vpk {
        info.push(path.clone());
    }
    let info_y = if has_bar { rect.top() + 26.0 } else { rect.top() + 24.0 };
    let info_clip = egui::Rect::from_min_max(egui::pos2(left, info_y), egui::pos2(right, info_y + 16.0));
    ui.painter_at(info_clip).text(
        info_clip.left_top(),
        egui::Align2::LEFT_TOP,
        info.join("  ·  "),
        font(FONT_SMALL),
        if row.tone == Tone::Bad { pal().danger } else { pal().text_dim },
    );
    if let (true, Some(f)) = (has_bar, row.fraction) {
        let f = crate::app::ui::theme::glide(ui.ctx(), egui::Id::new(("install_bar", row.key.as_str())), f);
        let track = egui::Rect::from_min_max(egui::pos2(left, rect.bottom() - 9.0), egui::pos2(right, rect.bottom() - 5.0));
        painter.rect_filled(track, 2.5, pal().text.gamma_multiply(0.10));
        if f > 0.0 {
            let mut fill = track;
            fill.set_right(track.left() + track.width() * f);
            painter.rect_filled(fill, 2.5, color);
        }
        let pct = format!("{}%", (f * 100.0) as u32);
        painter.text(
            egui::pos2(right, info_y),
            egui::Align2::RIGHT_TOP,
            pct,
            font(FONT_SMALL),
            pal().text,
        );
    }
    response.clicked()
}

fn section_label(lang: Language, section: Section) -> (String, egui::Color32) {
    match section {
        Section::Active => (lang.tr("dl-section-active"), pal().accent),
        Section::Queued => (lang.tr("dl-section-queued"), pal().warning),
        Section::Recent => (lang.tr("dl-section-recent"), pal().text_dim),
    }
}

/// The list with section headers; `cursor` = focused row (None in Settings). Pushes taps as focus commands.
fn render_list(ui: &mut egui::Ui, lang: Language, rows: &[BgDownloadRow], cursor: Option<usize>, commands: &mut Vec<crate::input::AppCommand>) {
    ui.spacing_mut().item_spacing.y = 4.0;
    let mut last = None;
    for (i, row) in rows.iter().enumerate() {
        if last != Some(row.section) {
            let (label, color) = section_label(lang, row.section);
            let count = rows.iter().filter(|r| r.section == row.section).count();
            if last.is_some() {
                ui.add_space(4.0);
            }
            ui.label(egui::RichText::new(format!("{label}  {count}")).size(FONT_MICRO).strong().color(color));
            last = Some(row.section);
        }
        if row_card(ui, lang, row, cursor == Some(i)) {
            commands.push(crate::input::AppCommand::DownloadsFocus(i));
        }
    }
}

fn empty_state(ui: &mut egui::Ui, lang: Language) {
    ui.add_space(14.0);
    ui.vertical_centered(|ui| {
        let (r, _) = ui.allocate_exact_size(egui::Vec2::splat(26.0), egui::Sense::hover());
        chrome_icons::paint(ui, ChromeIcon::Downloads, r, pal().text_faint);
        ui.add_space(4.0);
        ui.label(egui::RichText::new(lang.tr("dl-empty")).size(FONT_BODY).color(pal().text_dim));
        ui.label(
            egui::RichText::new(lang.tr("dl-empty-sub"))
                .size(FONT_SMALL)
                .color(pal().text_faint),
        );
    });
    ui.add_space(14.0);
}

fn plugin_badge(ui: &mut egui::Ui, lang: Language) {
    let bg_off = crate::data::settings::bg_download_mode() == crate::data::settings::BackgroundDownloadMode::Off;
    let (key, color) = match bg_plugin::status() {
        PluginStatus::Active if bg_off => ("dl-plugin-off", pal().warning),
        PluginStatus::Active => ("dl-plugin-active", pal().success),
        PluginStatus::NeedsReboot => ("dl-plugin-reboot", pal().warning),
        PluginStatus::UpdateAvailable => ("dl-plugin-update", pal().accent),
        PluginStatus::NotInstalled => ("dl-plugin-missing", pal().danger),
    };
    let galley = ui.painter().layout_no_wrap(lang.tr(key), font(FONT_MICRO), color);
    let (rect, _) = ui.allocate_exact_size(egui::vec2(galley.size().x + 26.0, 22.0), egui::Sense::hover());
    ui.painter().rect_filled(rect, 11.0, color.gamma_multiply(0.16));
    ui.painter().circle_filled(egui::pos2(rect.left() + 11.0, rect.center().y), 3.5, color);
    ui.painter().galley(egui::pos2(rect.left() + 19.0, rect.center().y - galley.size().y / 2.0), galley, color);
}

/// Centered glass modal: active downloads, what's up next, and recent results.
/// `rows`: the app's own installs first, then `grouped()`.
pub fn modal(ctx: &egui::Context, lang: Language, rows: &[BgDownloadRow], cursor: usize, cancel_armed: bool, commands: &mut Vec<crate::input::AppCommand>) {
    use crate::app::ui::detail::prompt_chip;
    use crate::input::AppCommand;
    ctx.request_repaint_after(Duration::from_secs(1));
    egui::Area::new(egui::Id::new("downloads_modal_scrim"))
        .fixed_pos(egui::Pos2::ZERO)
        .order(egui::Order::Middle)
        .show(ctx, |ui| {
            let screen = ui.ctx().screen_rect();
            let (bg, response) = ui.allocate_exact_size(screen.size(), egui::Sense::click());
            ui.painter().rect_filled(bg, 0.0, egui::Color32::from_black_alpha(175));
            if response.clicked() {
                commands.push(AppCommand::CloseDownloads);
            }
        });
    let cursor = cursor.min(rows.len().saturating_sub(1));
    egui::Area::new(egui::Id::new("downloads_modal"))
        .anchor(egui::Align2::CENTER_CENTER, crate::app::ui::theme::rise(ctx, egui::Id::new("downloads_modal")))
        .order(egui::Order::Foreground)
        .show(ctx, |ui| {
            egui::Frame::window(&ctx.style())
                .fill(glass_modal(pal().bg_card))
                .stroke(egui::Stroke::new(1.5_f32, pal().accent_soft))
                .corner_radius(RADIUS_LG)
                .inner_margin(egui::vec2(14.0, 10.0))
                .show(ui, |ui| {
                    ui.set_width(560.0);
                    // header: icon, title, live summary, plugin state
                    ui.horizontal(|ui| {
                        let (icon_rect, _) = ui.allocate_exact_size(egui::Vec2::splat(18.0), egui::Sense::hover());
                        chrome_icons::paint(ui, ChromeIcon::Downloads, icon_rect, pal().accent);
                        ui.add_space(4.0);
                        ui.vertical(|ui| {
                            ui.spacing_mut().item_spacing.y = 0.0;
                            ui.label(egui::RichText::new(lang.tr("dl-title")).size(FONT_LARGE).strong().color(pal().text));
                            let active = rows.iter().filter(|r| r.section == Section::Active).count();
                            let queued = rows.iter().filter(|r| r.section == Section::Queued).count();
                            let speed: u64 = rows.iter().filter_map(|r| r.speed).sum();
                            let mut sub = lang.tr_args(
                                "dl-summary",
                                &[("active", &active.to_string()), ("queued", &queued.to_string())],
                            );
                            if speed > 0 {
                                sub += &format!(" · {}/s", format_bytes(speed));
                            }
                            if let Some((used, total)) = crate::app::sysinfo::storage("ux0:") {
                                sub += " · ";
                                sub += &lang.tr_args("dl-free", &[("size", &format_bytes(total.saturating_sub(used)))]);
                            }
                            ui.label(egui::RichText::new(sub).size(FONT_SMALL).color(pal().text_dim));
                        });
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| plugin_badge(ui, lang));
                    });
                    ui.add_space(6.0);
                    egui::ScrollArea::vertical()
                        .max_height(200.0)
                        .auto_shrink([false, true])
                        .show(ui, |ui| {
                            if rows.is_empty() {
                                empty_state(ui, lang);
                            } else {
                                render_list(ui, lang, rows, Some(cursor), commands);
                            }
                        });
                    ui.add_space(8.0);
                    // actions: only the ones that apply to the focused row
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 8.0;
                        if let Some(row) = rows.get(cursor) {
                            let cross = match primary(row) {
                                Primary::Toggle if row.paused => Some("dl-resume"),
                                Primary::Toggle => Some("dl-pause"),
                                Primary::ResumeQueue => Some("dl-resume"),
                                Primary::ViewApp => Some("dl-view"),
                                Primary::Launch(_) => Some("dl-open"),
                                Primary::Retry(_) => Some("dl-retry"),
                                Primary::Nothing => None,
                            };
                            if let Some(key) = cross
                                && prompt_chip(ui, Glyph::Cross, &lang.tr(key), true)
                            {
                                commands.push(AppCommand::DownloadsAct(false));
                            }
                            let square = match (row.active || row.app_job == Some(AppJob::Running), cancel_armed) {
                                (true, true) => lang.cancel_confirm().to_owned(),
                                (true, false) => lang.tr("dl-cancel"),
                                (false, _) => lang.tr("dl-remove"),
                            };
                            // another app's LiveArea card: nothing of ours to remove unless it failed
                            let foreign = row.id.is_none() && row.app_job.is_none() && row.tone != Tone::Bad;
                            if !foreign && prompt_chip(ui, Glyph::Square, &square, false) {
                                commands.push(AppCommand::DownloadsAct(true));
                            }
                        }
                        if rows.iter().any(|r| r.section == Section::Recent)
                            && prompt_chip(ui, Glyph::Triangle, &lang.tr("dl-clear"), false)
                        {
                            commands.push(AppCommand::DownloadsClear);
                        }
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if prompt_chip(ui, Glyph::Circle, &lang.tr("dl-close"), false) {
                                commands.push(AppCommand::CloseDownloads);
                            }
                        });
                    });
                });
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(active: bool, tone: Tone, phase: &'static str, launch: Option<&str>) -> BgDownloadRow {
        BgDownloadRow {
            key: "k".into(),
            id: Some("j1".into()),
            title: "T".into(),
            phase,
            fraction: None,
            done_bytes: 0,
            total_bytes: 0,
            detail: String::new(),
            active,
            paused: false,
            ready_vpk: None,
            launch: launch.map(str::to_owned),
            folder: None,
            section: Section::Recent,
            tone,
            speed: None,
            app_job: None,
        }
    }

    #[test]
    fn cross_does_what_the_row_needs() {
        assert!(matches!(primary(&row(true, Tone::Busy, "dl-phase-downloading", None)), Primary::Toggle));
        assert!(matches!(primary(&row(false, Tone::Good, "dl-phase-installed", Some("PCSE00001"))), Primary::Launch(t) if t == "PCSE00001"));
        assert!(matches!(primary(&row(false, Tone::Bad, "dl-phase-failed", None)), Primary::Retry(id) if id == "j1"));
        assert!(matches!(primary(&row(false, Tone::Paused, "dl-phase-cancelled", None)), Primary::Retry(_)));
        assert!(matches!(primary(&row(false, Tone::Good, "dl-phase-ready", None)), Primary::Nothing));
        let foreign = BgDownloadRow { id: None, ..row(false, Tone::Bad, "dl-phase-failed-livearea", None) };
        assert!(matches!(primary(&foreign), Primary::Nothing));
    }

    #[test]
    fn tile_label_mixes_active_and_failed() {
        let s = QueueSummary { active: 2, failed: 1, finished: 0, progress: Some(0.4) };
        assert_eq!(s.label(Language::English), "2 active · 40% · 1 failed");
        assert_eq!(QueueSummary::default().label(Language::Spanish), "Descargas");
    }


    fn moving_row(done: u64) -> BgDownloadRow {
        BgDownloadRow {
            key: "k".into(),
            id: Some("k".into()),
            title: "t".into(),
            phase: "dl-phase-downloading",
            fraction: None,
            done_bytes: done,
            total_bytes: 100 << 20,
            detail: String::new(),
            active: true,
            paused: false,
            ready_vpk: None,
            launch: None,
            folder: None,
            section: Section::Active,
            tone: Tone::Busy,
            speed: None,
            app_job: None,
        }
    }

    #[test]
    fn speed_survives_unchanged_reads_and_hides_when_stalled() {
        let mut c = Cache { at: None, busy: false, dirty: false, rows: Vec::new(), seen: HashMap::new() };
        c.seen.insert("k".into(), (Instant::now() - Duration::from_secs(2), 0, 0.0, None));
        apply(&mut c, vec![moving_row(2 << 20)]); // 2 MiB in 2 s
        let first = c.rows[0].speed.expect("speed after growth");
        assert!((900_000..1_200_000).contains(&first), "{first}");
        apply(&mut c, vec![moving_row(2 << 20)]); // read between two plugin saves
        assert_eq!(c.rows[0].speed, Some(first));
        let (at, bytes, speed, _) = c.seen["k"];
        c.seen.insert("k".into(), (at, bytes, speed, Some(Instant::now() - Duration::from_secs(7))));
        apply(&mut c, vec![moving_row(2 << 20)]);
        assert_eq!(c.rows[0].speed, None);
    }
}
