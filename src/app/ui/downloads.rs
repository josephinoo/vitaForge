//! Unified Background Downloads Manager UI (native LiveArea `d0.pdb` + `vitaforge_bg.suprx` queue).
use crate::app::ui::chrome_icons::{self, ChromeIcon};
use crate::app::ui::theme::*;
use crate::app::ui::widgets::{button_texture, Glyph};
use crate::data::cache_manager::format_bytes;
use crate::install::bg_jobs::{self, Control, Kind, NativeBgdlEntry, Status};
use crate::install::bg_plugin::{self, PluginStatus};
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
        } else if r.phase.starts_with("Failed") {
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

pub struct BgDownloadRow {
    pub id: Option<String>,
    pub title: String,
    pub phase: String,
    pub fraction: Option<f32>,
    pub detail: String,
    pub active: bool,
    pub paused: bool,
    pub ready_vpk: Option<String>,
}

/// Collects a snapshot of plugin queue (`ux0:data/vitaforge/bg`) synchronized 1:1 with
/// live native BGDL progress (`ux0:bgdl/t/*/d0.pdb`).
pub fn snapshot() -> Vec<BgDownloadRow> {
    let mut native: Vec<NativeBgdlEntry> = bg_jobs::list_native_bgdl(Path::new("ux0:bgdl/t"));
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

        let matched_idx = native.iter().enumerate().position(|(idx, n)| {
            !used_native[idx]
                && ((job.size > 0 && job.size == n.total)
                    || (!n.title.is_empty() && n.title == job.name))
        });

        let (mut phase, mut frac, mut detail, mut active) = match status {
            Status::Queued => ("Queued".into(), None, format_bytes(job.size), true),
            Status::Downloading => {
                let dl = state.as_ref().map_or(0, |s| s.downloaded);
                let tot = state.as_ref().map_or(job.size, |s| if s.total > 0 { s.total } else { job.size });
                let f = (tot > 0).then(|| (dl as f32 / tot as f32).clamp(0.0, 1.0));
                ("Downloading".into(), f, format!("{} / {}", format_bytes(dl), format_bytes(tot)), true)
            }
            Status::Paused => ("Paused".into(), None, format_bytes(job.size), true),
            Status::Verifying => ("Verifying MD5".into(), None, String::new(), true),
            Status::Extracting => {
                let done = state.as_ref().map_or(0, |s| s.extract_done);
                let tot = state.as_ref().map_or(0, |s| s.extract_total);
                let f = (tot > 0).then(|| (done as f32 / tot as f32).clamp(0.0, 1.0));
                let lbl = if job.kind == Kind::Vpk { "Installing VPK" } else { "Extracting" };
                (lbl.into(), f, if tot > 0 { format!("{} / {}", format_bytes(done), format_bytes(tot)) } else { String::new() }, true)
            }
            Status::Completed => {
                let lbl = if job.kind == Kind::VpkOnly { "Ready to Install" } else { "Completed" };
                (lbl.into(), Some(1.0), String::new(), false)
            }
            Status::Cancelled => ("Cancelled".into(), None, String::new(), false),
            Status::Failed => {
                let err = state.as_ref().map(|s| s.error.clone()).unwrap_or_default();
                ("Failed".into(), None, err, false)
            }
        };

        if let Some(idx) = matched_idx {
            used_native[idx] = true;
            let n = &native[idx];
            let failed = (n.status_code & 0x8000_0000) != 0;
            if status == Status::Downloading || status == Status::Queued {
                frac = (n.total > 0).then(|| (n.downloaded as f32 / n.total as f32).clamp(0.0, 1.0));
                detail = if n.total > 0 {
                    format!("{} / {}", format_bytes(n.downloaded), format_bytes(n.total))
                } else {
                    format_bytes(n.downloaded)
                };
                if failed {
                    phase = "Failed (LiveArea)".into();
                    active = false;
                } else {
                    phase = "Downloading (LiveArea)".into();
                }
            }
        } else if status == Status::Downloading && updated > 0 && now_unix.saturating_sub(updated) > 15 {
            // LiveArea no longer has this download (cancelled or dropped from notification tray).
            phase = "Stopped (not in LiveArea)".into();
            active = false;
        }

        let ready_vpk = (status == Status::Completed && job.kind == Kind::VpkOnly).then_some(job.dest);
        rows.push(BgDownloadRow {
            id: Some(id),
            title: if job.name.is_empty() { "Background Job".into() } else { job.name },
            phase,
            fraction: frac,
            detail,
            active,
            paused: status == Status::Paused,
            ready_vpk,
        });
    }

    for (idx, n) in native.drain(..).enumerate() {
        if used_native[idx] {
            continue;
        }
        let frac = (n.total > 0).then(|| (n.downloaded as f32 / n.total as f32).clamp(0.0, 1.0));
        let failed = (n.status_code & 0x8000_0000) != 0;
        let detail = if n.total > 0 {
            format!("{} / {}", format_bytes(n.downloaded), format_bytes(n.total))
        } else {
            format_bytes(n.downloaded)
        };
        rows.push(BgDownloadRow {
            id: None,
            title: if n.title.is_empty() { n.folder } else { n.title },
            phase: if failed { "Failed (LiveArea)".into() } else { "Downloading (LiveArea)".into() },
            fraction: frac,
            detail,
            active: !failed,
            paused: false,
            ready_vpk: None,
        });
    }
    rows
}

/// Renders the Background Downloads Manager inside a Settings subpage.
pub fn render(ui: &mut egui::Ui) {
    let qdir = Path::new(bg_jobs::QUEUE_DIR);
    ui.horizontal(|ui| {
        let (st_label, st_color) = match bg_plugin::status() {
            PluginStatus::Active => ("Plugin Active", pal().success),
            PluginStatus::NeedsReboot => ("Reboot Required", pal().warning),
            PluginStatus::UpdateAvailable => ("Update Available", pal().accent),
            PluginStatus::NotInstalled => ("Plugin Not Installed", pal().danger),
        };
        ui.colored_label(st_color, st_label);
        ui.add_space(12.0);
        if ui.button("Clear Finished").clicked() {
            bg_jobs::clear_finished(qdir);
        }
        if ui.button("Cleanup Failed BGDL").clicked() {
            bg_jobs::cleanup_failed_bgdl(Path::new("ux0:bgdl/t"));
        }
    });
    ui.add_space(8.0);
    ui.separator();
    ui.add_space(8.0);

    let rows = snapshot();
    if rows.is_empty() {
        ui.label("No active or recent background downloads.");
        return;
    }

    for row in rows {
        render_row(ui, qdir, &row, None);
    }
}

fn render_row(ui: &mut egui::Ui, qdir: &Path, row: &BgDownloadRow, queue_num: Option<usize>) {
    egui::Frame::new()
        .fill(pal().bg_card)
        .corner_radius(8.0)
        .inner_margin(10.0)
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                if let Some(n) = queue_num {
                    ui.colored_label(pal().accent, format!("#{n}"));
                }
                ui.strong(&row.title);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if let Some(id) = row.id.as_deref()
                        && row.active
                    {
                        if ui.small_button("Cancel").clicked() {
                            let _ = bg_jobs::control(qdir, id, Control::Cancel);
                        }
                        let toggle_lbl = if row.paused { "Resume" } else { "Pause" };
                        if ui.small_button(toggle_lbl).clicked() {
                            let act = if row.paused { Control::Resume } else { Control::Pause };
                            let _ = bg_jobs::control(qdir, id, act);
                        }
                    }
                    if let Some(vpk_path) = row.ready_vpk.as_deref() {
                        ui.colored_label(pal().success, format!("Saved: {vpk_path}"));
                    }
                    ui.label(&row.phase);
                });
            });
            if let Some(frac) = row.fraction {
                ui.add(egui::ProgressBar::new(frac).desired_height(6.0));
            }
            if !row.detail.is_empty() {
                ui.small(&row.detail);
            }
        });
    ui.add_space(6.0);
}

fn render_grouped(ui: &mut egui::Ui) {
    let qdir = Path::new(bg_jobs::QUEUE_DIR);
    let rows = snapshot();
    if rows.is_empty() {
        ui.label("No active or queued background downloads.");
        return;
    }

    let (mut active, mut queued, mut recent) = (Vec::new(), Vec::new(), Vec::new());
    for r in rows {
        if r.phase == "Queued" {
            queued.push(r);
        } else if r.active {
            active.push(r);
        } else {
            recent.push(r);
        }
    }

    if !active.is_empty() {
        ui.colored_label(pal().accent, format!("Active ({})", active.len()));
        ui.add_space(4.0);
        for row in &active {
            render_row(ui, qdir, row, None);
        }
        ui.add_space(4.0);
    }
    if !queued.is_empty() {
        ui.colored_label(pal().warning, format!("Up Next ({})", queued.len()));
        ui.add_space(4.0);
        for (i, row) in queued.iter().enumerate() {
            render_row(ui, qdir, row, Some(i + 1));
        }
        ui.add_space(4.0);
    }
    if !recent.is_empty() {
        ui.colored_label(pal().text_dim, format!("Recent ({})", recent.len()));
        ui.add_space(4.0);
        for row in &recent {
            render_row(ui, qdir, row, None);
        }
    }
}

/// Centered glass modal showing active downloads, what's up next in the queue, and recent items.
pub fn modal(ctx: &egui::Context, commands: &mut Vec<crate::input::AppCommand>) {
    ctx.request_repaint_after(Duration::from_secs(1));
    egui::Area::new(egui::Id::new("downloads_modal_scrim"))
        .fixed_pos(egui::Pos2::ZERO)
        .order(egui::Order::Middle)
        .show(ctx, |ui| {
            let screen = ui.ctx().screen_rect();
            let (bg, response) = ui.allocate_exact_size(screen.size(), egui::Sense::click());
            ui.painter()
                .rect_filled(bg, 0.0, egui::Color32::from_black_alpha(175));
            if response.clicked() {
                commands.push(crate::input::AppCommand::CloseDownloads);
            }
        });
    egui::Area::new(egui::Id::new("downloads_modal"))
        .anchor(egui::Align2::CENTER_CENTER, egui::vec2(0.0, 0.0))
        .order(egui::Order::Foreground)
        .show(ctx, |ui| {
            egui::Frame::window(&ctx.style())
                .fill(glass_modal(pal().bg_card))
                .stroke(egui::Stroke::new(1.5_f32, pal().accent))
                .corner_radius(RADIUS_LG)
                .inner_margin(egui::vec2(16.0, 12.0))
                .show(ui, |ui| {
                    ui.set_width(480.0);
                    let qdir = Path::new(bg_jobs::QUEUE_DIR);
                    ui.horizontal(|ui| {
                        let (icon_rect, _) = ui.allocate_exact_size(egui::Vec2::splat(18.0), egui::Sense::hover());
                        chrome_icons::paint(ui, ChromeIcon::Downloads, icon_rect, pal().accent);
                        ui.label(
                            egui::RichText::new("Downloads Queue")
                                .size(FONT_LARGE)
                                .strong()
                                .color(pal().text),
                        );
                        ui.add_space(10.0);
                        let (st_icon, st_label, st_color) = match bg_plugin::status() {
                            PluginStatus::Active => (ChromeIcon::Check, "Plugin Active", pal().success),
                            PluginStatus::NeedsReboot => (ChromeIcon::Alert, "Reboot Required", pal().warning),
                            PluginStatus::UpdateAvailable => (ChromeIcon::Alert, "Update Available", pal().accent),
                            PluginStatus::NotInstalled => (ChromeIcon::Alert, "Plugin Not Installed", pal().danger),
                        };
                        let (st_rect, _) = ui.allocate_exact_size(egui::Vec2::splat(14.0), egui::Sense::hover());
                        chrome_icons::paint(ui, st_icon, st_rect, st_color);
                        ui.colored_label(st_color, st_label);
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            let close_resp = ui.horizontal(|ui| {
                                let btn = ui.button("Close");
                                if let Some(tex) = button_texture(ui.ctx(), Glyph::Circle) {
                                    let (g_rect, _) = ui.allocate_exact_size(egui::Vec2::splat(16.0), egui::Sense::hover());
                                    ui.painter().image(
                                        tex.id(),
                                        g_rect,
                                        egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
                                        egui::Color32::WHITE,
                                    );
                                }
                                btn.clicked()
                            });
                            if close_resp.inner {
                                commands.push(crate::input::AppCommand::CloseDownloads);
                            }
                        });
                    });
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        let (tr_rect, _) = ui.allocate_exact_size(egui::Vec2::splat(14.0), egui::Sense::hover());
                        chrome_icons::paint(ui, ChromeIcon::Trash, tr_rect, pal().text_dim);
                        if ui.small_button("Clear Finished").clicked() {
                            bg_jobs::clear_finished(qdir);
                        }
                        ui.add_space(8.0);
                        let (al_rect, _) = ui.allocate_exact_size(egui::Vec2::splat(14.0), egui::Sense::hover());
                        chrome_icons::paint(ui, ChromeIcon::Alert, al_rect, pal().warning);
                        if ui.small_button("Cleanup Failed BGDL").clicked() {
                            bg_jobs::cleanup_failed_bgdl(Path::new("ux0:bgdl/t"));
                        }
                    });
                    ui.add_space(6.0);
                    ui.separator();
                    ui.add_space(6.0);
                    egui::ScrollArea::vertical()
                        .max_height(175.0)
                        .show(ui, render_grouped);
                });
        });
}
