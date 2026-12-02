//! Unified Background Downloads Manager UI (native LiveArea `d0.pdb` + `vitaforge_bg.suprx` queue).
use crate::app::ui::chrome_icons::{self, ChromeIcon};
use crate::app::ui::theme::*;
use crate::app::ui::widgets::Glyph;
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
    pub progress: Option<f32>,
    pub label: String,
}

/// Cached background queue summary for the Home tile (refreshed at most every 2s).
pub fn cached_summary() -> QueueSummary {
    static CACHE: OnceLock<Mutex<(Instant, QueueSummary)>> = OnceLock::new();
    let lock = CACHE.get_or_init(|| {
        Mutex::new((Instant::now() - Duration::from_secs(10), QueueSummary::default()))
    });
    let mut guard = lock.lock().unwrap_or_else(|e| e.into_inner());
    if guard.0.elapsed() < Duration::from_secs(2) && !guard.1.label.is_empty() {
        return guard.1.clone();
    }
    let rows = snapshot();
    let mut active = 0usize;
    let mut failed = 0usize;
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
        }
    }
    let progress = (count > 0).then(|| (sum / count as f32).clamp(0.0, 1.0));
    let label = if active > 0 {
        if let Some(pct) = progress {
            format!("{active} active · {}%", (pct * 100.0) as u32)
        } else {
            format!("{active} active")
        }
    } else if failed > 0 {
        format!("{failed} failed")
    } else {
        "Downloads".to_owned()
    };
    let summary = QueueSummary { active, failed, progress, label };
    *guard = (Instant::now(), summary.clone());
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
    pub phase: String,
    pub fraction: Option<f32>,
    pub done_bytes: u64,
    pub total_bytes: u64,
    /// Error text for failed rows, empty otherwise.
    pub detail: String,
    /// Pause/resume/cancel apply.
    pub active: bool,
    pub paused: bool,
    pub ready_vpk: Option<String>,
    pub section: Section,
    pub tone: Tone,
    /// Bytes per second, smoothed; only while bytes are moving.
    pub speed: Option<u64>,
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
            Status::Queued => ("Queued", Section::Queued, Tone::Busy, true),
            Status::Downloading => ("Downloading", Section::Active, Tone::Busy, true),
            Status::Paused => ("Paused", Section::Active, Tone::Paused, true),
            Status::Verifying => ("Verifying", Section::Active, Tone::Busy, true),
            Status::Extracting if job.kind == Kind::Vpk => ("Installing", Section::Active, Tone::Busy, true),
            Status::Extracting => ("Extracting", Section::Active, Tone::Busy, true),
            Status::Completed if job.kind == Kind::VpkOnly => ("Ready to install", Section::Recent, Tone::Good, false),
            Status::Completed => ("Installed", Section::Recent, Tone::Good, false),
            Status::Cancelled => ("Cancelled", Section::Recent, Tone::Paused, false),
            Status::Failed => ("Failed", Section::Recent, Tone::Bad, false),
        };
        let (mut done_bytes, mut total_bytes) = match status {
            Status::Extracting => (st(|s| s.extract_done), st(|s| s.extract_total)),
            Status::Completed => (total, total),
            _ => (st(|s| s.downloaded), total),
        };

        if let Some(idx) = matched_idx {
            used_native[idx] = true;
            let n = &native[idx];
            if matches!(status, Status::Downloading | Status::Queued) {
                (done_bytes, total_bytes) = (n.downloaded, n.total);
                section = Section::Active;
                if n.status_code & 0x8000_0000 != 0 {
                    (phase, section, tone, active) = ("Failed in LiveArea", Section::Recent, Tone::Bad, false);
                } else if n.done {
                    phase = "Finishing";
                    done_bytes = n.total;
                } else {
                    phase = "Downloading";
                }
            }
        } else if status == Status::Downloading && updated > 0 && now_unix.saturating_sub(updated) > 15 {
            // LiveArea no longer has this download (cancelled or dropped from the notification tray).
            (phase, section, tone, active) = ("Stopped in LiveArea", Section::Recent, Tone::Bad, false);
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
        rows.push(BgDownloadRow {
            key: id.clone(),
            ready_vpk: (status == Status::Completed && job.kind == Kind::VpkOnly).then(|| job.dest.clone()),
            id: Some(id),
            title: if job.name.is_empty() { "Background job".into() } else { job.name },
            phase: phase.into(),
            fraction,
            done_bytes,
            total_bytes,
            detail,
            active,
            paused: status == Status::Paused,
            section,
            tone,
            speed: None,
        });
    }

    for (idx, n) in native.into_iter().enumerate() {
        // ours but already cleared from the queue: the card is the plugin's business now
        if used_native[idx] || n.job_id.is_some() {
            continue;
        }
        let failed = n.status_code & 0x8000_0000 != 0;
        let (phase, section, tone) = if failed {
            ("Failed in LiveArea", Section::Recent, Tone::Bad)
        } else if n.done {
            ("Completed", Section::Recent, Tone::Good)
        } else {
            ("Downloading", Section::Active, Tone::Busy)
        };
        rows.push(BgDownloadRow {
            key: format!("n:{}", n.folder),
            id: None,
            title: if n.title.is_empty() { n.folder } else { n.title },
            phase: phase.into(),
            fraction: (n.total > 0).then(|| (n.downloaded as f32 / n.total as f32).clamp(0.0, 1.0)),
            done_bytes: n.downloaded,
            total_bytes: n.total,
            detail: String::new(),
            active: false,
            paused: false,
            ready_vpk: None,
            section,
            tone,
            speed: None,
        });
    }
    let rank = |s: Section| s as u8;
    rows.sort_by_key(|r| rank(r.section));
    rows
}

struct Cache {
    at: Option<Instant>,
    rows: Vec<BgDownloadRow>,
    /// key -> (when, bytes, smoothed speed)
    seen: HashMap<String, (Instant, u64, f64)>,
}

fn cache() -> &'static Mutex<Cache> {
    static CACHE: OnceLock<Mutex<Cache>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(Cache { at: None, rows: Vec::new(), seen: HashMap::new() }))
}

/// Rows in display order (active, queued, recent). Cached 1s so the modal doesn't hit the
/// disk every frame; `refresh` forces a re-read. Speeds come from the byte delta between reads.
pub fn grouped() -> Vec<BgDownloadRow> {
    let mut c = cache().lock().unwrap_or_else(|e| e.into_inner());
    if c.at.is_none_or(|t| t.elapsed() >= Duration::from_secs(1)) {
        let now = Instant::now();
        let mut rows = snapshot();
        let mut seen = HashMap::new();
        for row in &mut rows {
            let mut speed = 0.0;
            if let Some(&(at, bytes, old)) = c.seen.get(&row.key) {
                let dt = now.duration_since(at).as_secs_f64();
                let inst = if dt > 0.2 { row.done_bytes.saturating_sub(bytes) as f64 / dt } else { old };
                speed = if old > 0.0 { old * 0.6 + inst * 0.4 } else { inst };
            }
            let moving = row.tone == Tone::Busy && row.section == Section::Active;
            row.speed = (moving && speed >= 1.0).then_some(speed as u64);
            seen.insert(row.key.clone(), (now, row.done_bytes, if moving { speed } else { 0.0 }));
        }
        c.seen = seen;
        c.rows = rows;
        c.at = Some(now);
    }
    c.rows.clone()
}

/// Drops the cached rows so the next frame reads fresh state (on open and after an action).
pub fn refresh() {
    cache().lock().unwrap_or_else(|e| e.into_inner()).at = None;
}

/// Pause/resume (✕) or cancel (□) the row at `cursor`.
pub fn act(cursor: usize, cancel: bool) {
    let rows = grouped();
    let Some(row) = rows.get(cursor) else { return };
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

/// △: forgets finished jobs and the failed native cards they left behind.
pub fn clear_finished() {
    bg_jobs::clear_finished(Path::new(bg_jobs::QUEUE_DIR));
    bg_jobs::cleanup_failed_bgdl(Path::new("ux0:bgdl/t"));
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

fn eta(secs: u64) -> String {
    match secs {
        0..60 => format!("{secs}s left"),
        60..3600 => format!("{}m {:02}s left", secs / 60, secs % 60),
        _ => format!("{}h {:02}m left", secs / 3600, secs % 3600 / 60),
    }
}

/// One row as a card: status bar, title + phase pill, progress track, bytes · speed · ETA.
/// Returns true when tapped.
fn row_card(ui: &mut egui::Ui, row: &BgDownloadRow, focused: bool) -> bool {
    let width = ui.available_width();
    let has_bar = row.fraction.is_some() && row.tone != Tone::Bad;
    let height = if has_bar { 62.0 } else { 46.0 };
    let (rect, response) = ui.allocate_exact_size(egui::vec2(width, height), egui::Sense::click());
    let painter = ui.painter_at(rect.expand(2.0));
    let color = tone_color(row.tone);
    let fill = if focused { pal().bg_card_hover } else { pal().bg_card };
    painter.rect_filled(rect, RADIUS_MD, fill);
    if focused {
        painter.rect_stroke(rect, RADIUS_MD, egui::Stroke::new(2.0_f32, pal().accent), egui::StrokeKind::Inside);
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
    let pill = painter.layout_no_wrap(row.phase.clone(), font(FONT_MICRO), color);
    let pill_rect = egui::Rect::from_min_size(
        egui::pos2(right - pill.size().x - 16.0, rect.top() + 9.0),
        egui::vec2(pill.size().x + 16.0, 20.0),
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
    let title_clip = egui::Rect::from_min_size(egui::pos2(left, rect.top() + 8.0), egui::vec2(title_w, 20.0));
    ui.painter_at(title_clip).galley(title_clip.min, title, pal().text);

    let mut info = Vec::new();
    if row.tone == Tone::Bad && !row.detail.is_empty() {
        info.push(row.detail.clone());
    } else if row.total_bytes > 0 {
        info.push(format!("{} / {}", format_bytes(row.done_bytes), format_bytes(row.total_bytes)));
    } else if row.done_bytes > 0 {
        info.push(format_bytes(row.done_bytes));
    }
    if let Some(speed) = row.speed {
        info.push(format!("{}/s", format_bytes(speed)));
        if row.total_bytes > row.done_bytes {
            info.push(eta((row.total_bytes - row.done_bytes) / speed.max(1)));
        }
    }
    if let Some(path) = &row.ready_vpk {
        info.push(path.clone());
    }
    let info_y = if has_bar { rect.top() + 33.0 } else { rect.top() + 30.0 };
    let info_clip = egui::Rect::from_min_max(egui::pos2(left, info_y), egui::pos2(right, info_y + 16.0));
    ui.painter_at(info_clip).text(
        info_clip.left_top(),
        egui::Align2::LEFT_TOP,
        info.join("  ·  "),
        font(FONT_SMALL),
        if row.tone == Tone::Bad { pal().danger } else { pal().text_dim },
    );
    if let (true, Some(f)) = (has_bar, row.fraction) {
        let track = egui::Rect::from_min_max(egui::pos2(left, rect.bottom() - 12.0), egui::pos2(right, rect.bottom() - 7.0));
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

fn section_label(section: Section) -> (&'static str, egui::Color32) {
    match section {
        Section::Active => ("ACTIVE", pal().accent),
        Section::Queued => ("UP NEXT", pal().warning),
        Section::Recent => ("RECENT", pal().text_dim),
    }
}

/// The list with section headers; `cursor` = focused row (None in Settings). Pushes taps as focus commands.
fn render_list(ui: &mut egui::Ui, rows: &[BgDownloadRow], cursor: Option<usize>, commands: &mut Vec<crate::input::AppCommand>) {
    ui.spacing_mut().item_spacing.y = 6.0;
    let mut last = None;
    for (i, row) in rows.iter().enumerate() {
        if last != Some(row.section) {
            let (label, color) = section_label(row.section);
            let count = rows.iter().filter(|r| r.section == row.section).count();
            if last.is_some() {
                ui.add_space(4.0);
            }
            ui.label(egui::RichText::new(format!("{label}  {count}")).size(FONT_MICRO).strong().color(color));
            last = Some(row.section);
        }
        if row_card(ui, row, cursor == Some(i)) {
            commands.push(crate::input::AppCommand::DownloadsFocus(i));
        }
    }
}

fn empty_state(ui: &mut egui::Ui) {
    ui.add_space(28.0);
    ui.vertical_centered(|ui| {
        let (r, _) = ui.allocate_exact_size(egui::Vec2::splat(34.0), egui::Sense::hover());
        chrome_icons::paint(ui, ChromeIcon::Downloads, r, pal().text_faint);
        ui.add_space(8.0);
        ui.label(egui::RichText::new("No background downloads").size(FONT_BODY).color(pal().text_dim));
        ui.label(
            egui::RichText::new("Downloads keep running here even after you close VitaForge.")
                .size(FONT_SMALL)
                .color(pal().text_faint),
        );
    });
    ui.add_space(28.0);
}

fn plugin_badge(ui: &mut egui::Ui) {
    let (label, color) = match bg_plugin::status() {
        PluginStatus::Active => ("Plugin active", pal().success),
        PluginStatus::NeedsReboot => ("Reboot required", pal().warning),
        PluginStatus::UpdateAvailable => ("Plugin update", pal().accent),
        PluginStatus::NotInstalled => ("Plugin not installed", pal().danger),
    };
    let galley = ui.painter().layout_no_wrap(label.to_owned(), font(FONT_MICRO), color);
    let (rect, _) = ui.allocate_exact_size(egui::vec2(galley.size().x + 26.0, 22.0), egui::Sense::hover());
    ui.painter().rect_filled(rect, 11.0, color.gamma_multiply(0.16));
    ui.painter().circle_filled(egui::pos2(rect.left() + 11.0, rect.center().y), 3.5, color);
    ui.painter().galley(egui::pos2(rect.left() + 19.0, rect.center().y - galley.size().y / 2.0), galley, color);
}

/// Renders the Background Downloads Manager inside a Settings subpage.
pub fn render(ui: &mut egui::Ui) {
    ui.horizontal(|ui| {
        plugin_badge(ui);
        ui.add_space(8.0);
        if ui.button("Clear finished").clicked() {
            clear_finished();
        }
    });
    ui.add_space(8.0);
    let rows = grouped();
    if rows.is_empty() {
        empty_state(ui);
    } else {
        render_list(ui, &rows, None, &mut Vec::new());
    }
}

/// Centered glass modal: active downloads, what's up next, and recent results.
pub fn modal(ctx: &egui::Context, cursor: usize, commands: &mut Vec<crate::input::AppCommand>) {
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
    let rows = grouped();
    let cursor = cursor.min(rows.len().saturating_sub(1));
    egui::Area::new(egui::Id::new("downloads_modal"))
        .anchor(egui::Align2::CENTER_CENTER, egui::vec2(0.0, 0.0))
        .order(egui::Order::Foreground)
        .show(ctx, |ui| {
            egui::Frame::window(&ctx.style())
                .fill(glass_modal(pal().bg_card))
                .stroke(egui::Stroke::new(1.5_f32, pal().accent_soft))
                .corner_radius(RADIUS_LG)
                .inner_margin(egui::vec2(18.0, 14.0))
                .show(ui, |ui| {
                    ui.set_width(600.0);
                    // header: icon, title, live summary, plugin state
                    ui.horizontal(|ui| {
                        let (icon_rect, _) = ui.allocate_exact_size(egui::Vec2::splat(22.0), egui::Sense::hover());
                        chrome_icons::paint(ui, ChromeIcon::Downloads, icon_rect, pal().accent);
                        ui.add_space(4.0);
                        ui.vertical(|ui| {
                            ui.spacing_mut().item_spacing.y = 0.0;
                            ui.label(egui::RichText::new("Downloads").size(FONT_TITLE).strong().color(pal().text));
                            let active = rows.iter().filter(|r| r.section == Section::Active).count();
                            let queued = rows.iter().filter(|r| r.section == Section::Queued).count();
                            let speed: u64 = rows.iter().filter_map(|r| r.speed).sum();
                            let mut sub = format!("{active} active · {queued} queued");
                            if speed > 0 {
                                sub += &format!(" · {}/s", format_bytes(speed));
                            }
                            ui.label(egui::RichText::new(sub).size(FONT_SMALL).color(pal().text_dim));
                        });
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), plugin_badge);
                    });
                    ui.add_space(10.0);
                    egui::ScrollArea::vertical()
                        .max_height(300.0)
                        .auto_shrink([false, true])
                        .show(ui, |ui| {
                            if rows.is_empty() {
                                empty_state(ui);
                            } else {
                                render_list(ui, &rows, Some(cursor), commands);
                            }
                        });
                    ui.add_space(10.0);
                    // actions: only the ones that apply to the focused row
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 8.0;
                        if let Some(row) = rows.get(cursor).filter(|r| r.active) {
                            if prompt_chip(ui, Glyph::Cross, if row.paused { "Resume" } else { "Pause" }, true) {
                                commands.push(AppCommand::DownloadsAct(false));
                            }
                            if prompt_chip(ui, Glyph::Square, "Cancel", false) {
                                commands.push(AppCommand::DownloadsAct(true));
                            }
                        }
                        if rows.iter().any(|r| r.section == Section::Recent)
                            && prompt_chip(ui, Glyph::Triangle, "Clear finished", false)
                        {
                            commands.push(AppCommand::DownloadsClear);
                        }
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if prompt_chip(ui, Glyph::Circle, "Close", false) {
                                commands.push(AppCommand::CloseDownloads);
                            }
                        });
                    });
                });
        });
}
