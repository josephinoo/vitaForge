//! Home: a rotating featured card (and pending updates) that scrolls away above the grid.

use crate::app::HomeLeadFocus;
use crate::app::i18n::Language;
use crate::app::icons::IconCache;
use crate::app::ui::chrome_icons::{self, ChromeIcon};
use crate::app::ui::grid::{GridLead, cover_fit_uv};
use crate::app::ui::theme::*;
use crate::data::AppEntry;
use crate::input::{AppCommand, StoreTab};
use crate::install::installed::InstalledIndex;
use std::sync::atomic::{AtomicUsize, Ordering};

static CURRENT_HOME_SLIDE: AtomicUsize = AtomicUsize::new(0);

pub(crate) fn current_slide() -> usize {
    CURRENT_HOME_SLIDE.load(Ordering::Relaxed)
}

const BANNER: f32 = 124.0;
const SLIDES: usize = 5;
const SLIDE_SECS: f64 = 6.0;
const FADE_SECS: f64 = 0.6;
/// How much the art drifts closer while its slide is up.
const ZOOM: f32 = 0.08;
/// Leaves the focused cover, which lifts above its row, clear of the section title.
const SECTION: f32 = 36.0;
const SIDE_WIDTH: f32 = 186.0;
const SIDE_GAP: f32 = 4.0;
/// With a two-line tile below it, the first row still fits the 418-point-tall screen.
const LEAD_HEIGHT: f32 = BANNER + SECTION;

/// Slide on screen, how far its fade-in is (0..1) and how far through its turn it is (0..1).
fn slide_at(time: f64, count: usize) -> (usize, f32, f32) {
    let into = time % SLIDE_SECS;
    let index = (time / SLIDE_SECS) as usize % count.max(1);
    let fade = (into / FADE_SECS).min(1.0) as f32;
    (index, fade * fade * (3.0 - 2.0 * fade), (into / SLIDE_SECS) as f32)
}

/// The block above the grid; the featured card rotates through the first few entries.
pub(crate) fn home_lead<'a>(
    lang: Language,
    icons: &'a IconCache,
    installed: &InstalledIndex,
    apps: &'a [AppEntry],
    filtered: &'a [usize],
    section: &'a str,
    home_focus: Option<HomeLeadFocus>,
    app_jobs: Option<(usize, Option<f32>)>,
    news_unread: Option<usize>,
) -> Option<GridLead<'a>> {
    filtered.first().and_then(|&i| apps.get(i))?;
    let (on_console, updates) = installed.counts();
    let storage = crate::app::sysinfo::storage("ux0:");
    let paint = move |ui: &mut egui::Ui, commands: &mut Vec<AppCommand>| {
        let area = ui.max_rect();
        let side = SIDE_WIDTH + GRID_COL_SPACING;
        let card = egui::Rect::from_min_size(area.min, egui::vec2(area.width() - side - SCROLLBAR_RESERVE, BANNER));
        banner(ui, lang, icons, apps, filtered, card, home_focus == Some(HomeLeadFocus::Banner), commands);

        // Beside the banner: updates (optional), installed library, and background downloads queue.
        let column = egui::Rect::from_min_size(
            egui::pos2(card.right() + GRID_COL_SPACING, card.top()),
            egui::vec2(SIDE_WIDTH, BANNER),
        );
        let rows = 2.0 + (updates > 0) as u8 as f32 + news_unread.is_some() as u8 as f32;
        let row_h = (BANNER - SIDE_GAP * (rows - 1.0)) / rows;
        let mut y_cursor = column.top();

        if updates > 0 {
            let r = egui::Rect::from_min_size(egui::pos2(column.left(), y_cursor), egui::vec2(SIDE_WIDTH, row_h));
            let label = lang.status_updates(updates);
            if tile(
                ui,
                "home_updates",
                r,
                ChromeIcon::UpdateAvailable,
                pal().warning,
                &label,
                None,
                home_focus == Some(HomeLeadFocus::Updates),
            ) {
                commands.push(AppCommand::SetStoreTab(StoreTab::Updates));
            }
            y_cursor = r.bottom() + SIDE_GAP;
        }

        let lib_rect = egui::Rect::from_min_size(egui::pos2(column.left(), y_cursor), egui::vec2(SIDE_WIDTH, row_h));
        let label = lang.status_installed(on_console);
        let lib_bar = storage.filter(|&(_, total)| total > 0).map(|(used, total)| {
            let free = crate::data::cache_manager::format_bytes(total.saturating_sub(used));
            (free, (used as f32 / total as f32).min(1.0))
        });
        if tile(
            ui,
            "home_library",
            lib_rect,
            ChromeIcon::Installed,
            pal().success,
            &label,
            lib_bar,
            home_focus == Some(HomeLeadFocus::Library),
        ) {
            commands.push(AppCommand::SetStoreTab(StoreTab::Library));
        }
        y_cursor = lib_rect.bottom() + SIDE_GAP;

        let dl_rect = egui::Rect::from_min_size(egui::pos2(column.left(), y_cursor), egui::vec2(SIDE_WIDTH, row_h));
        let mut summary = crate::app::ui::downloads::cached_summary();
        // the app's own installs (and their queue) count too, not only the plugin's downloads
        if let Some((count, progress)) = app_jobs {
            summary.active += count;
            summary.progress = progress.or(summary.progress);
        }
        let dl_color = if summary.active > 0 {
            pal().accent
        } else if summary.failed > 0 {
            pal().danger
        } else {
            pal().text_dim
        };
        let dl_bar = summary.progress.map(|f| (String::new(), f));
        // nothing running: say a reboot is pending here, not only deep in Settings
        let reboot = summary.active == 0
            && summary.failed == 0
            && crate::app::REBOOT_PENDING.load(std::sync::atomic::Ordering::Relaxed);
        let dl_color = if reboot { pal().warning } else { dl_color };
        let dl_label = if reboot { lang.tr("dl-plugin-reboot") } else { summary.label(lang) };
        if tile(
            ui,
            "home_downloads",
            dl_rect,
            ChromeIcon::Downloads,
            dl_color,
            &dl_label,
            dl_bar,
            home_focus == Some(HomeLeadFocus::Downloads),
        ) {
            commands.push(AppCommand::OpenDownloads);
        }
        if let Some(unread) = news_unread {
            let r = egui::Rect::from_min_size(egui::pos2(column.left(), dl_rect.bottom() + SIDE_GAP), egui::vec2(SIDE_WIDTH, row_h));
            let color = if unread > 0 { pal().accent } else { pal().text_dim };
            if tile(ui, "home_news", r, ChromeIcon::Bell, color, &lang.tr("news-title"), None, home_focus == Some(HomeLeadFocus::News)) {
                commands.push(AppCommand::OpenNews);
            }
            if unread > 0 {
                let c = egui::pos2(r.right() - 8.0, r.top() + 8.0);
                ui.painter().circle_filled(c, 9.0, pal().accent);
                ui.painter().text(c, egui::Align2::CENTER_CENTER, unread.min(99).to_string(), font(FONT_MICRO), egui::Color32::WHITE);
            }
        }
        if summary.failed > 0 {
            // failures stand out even while others download: red count badge on the tile corner
            let n = summary.failed.min(99).to_string();
            let c = egui::pos2(dl_rect.right() - 8.0, dl_rect.top() + 8.0);
            ui.painter().circle_filled(c, 9.0, pal().danger);
            ui.painter().text(c, egui::Align2::CENTER_CENTER, n, font(FONT_MICRO), egui::Color32::WHITE);
        }

        let y = card.bottom() + 7.0;
        text(ui, egui::pos2(area.left(), y), 300.0, section.to_owned(), FONT_LARGE, pal().text);
        let count = ui.fonts(|f| f.layout_no_wrap(filtered.len().to_string(), font(FONT_SMALL), pal().text_faint));
        let at = egui::pos2(area.right() - SCROLLBAR_RESERVE - count.size().x, y + 2.0);
        ui.painter().galley(at, count, pal().text_faint);
    };
    Some(GridLead { height: LEAD_HEIGHT, paint: Box::new(paint) })
}

/// One side card: icon and label, plus an optional sub-label and progress bar. True when tapped.
fn tile(
    ui: &mut egui::Ui,
    id: &str,
    rect: egui::Rect,
    icon: ChromeIcon,
    color: egui::Color32,
    label: &str,
    sub_bar: Option<(String, f32)>,
    focused: bool,
) -> bool {
    let response = ui.interact(rect, ui.id().with(id), egui::Sense::click());
    let rect = rect.shrink(if response.is_pointer_button_down_on() { PRESS_SHRINK } else { 0.0 });
    let fill = if focused || response.hovered() { pal().bg_card_hover } else { pal().bg_card };
    ui.painter().rect_filled(rect, RADIUS_LG, fill);
    if focused {
        ui.painter().rect_stroke(
            rect,
            RADIUS_LG,
            egui::Stroke::new(2.0_f32, pal().accent),
            egui::StrokeKind::Inside,
        );
    }
    let compact = rect.height() < 44.0;
    let has_text = !compact && sub_bar.as_ref().is_some_and(|(s, _)| !s.is_empty());
    let middle = if has_text {
        rect.center().y - 9.0
    } else if sub_bar.is_some() {
        rect.center().y - 2.0
    } else {
        rect.center().y
    };
    let icon_sz = if compact { 14.0 } else { 16.0 };
    let font_sz = if compact { FONT_SMALL } else { FONT_BODY };
    let icon_rect = egui::Rect::from_center_size(egui::pos2(rect.left() + 20.0, middle), egui::Vec2::splat(icon_sz));
    chrome_icons::paint(ui, icon, icon_rect, color);
    let at = egui::pos2(rect.left() + 34.0, middle - if compact { 7.5 } else { 9.0 });
    text(ui, at, rect.width() - 42.0, label.to_owned(), font_sz, pal().text);
    if let Some((sub_text, frac)) = sub_bar {
        let bar = egui::Rect::from_min_size(
            egui::pos2(rect.left() + 12.0, rect.bottom() - if compact { 5.0 } else { 8.0 }),
            egui::vec2(rect.width() - 24.0, if compact { 2.5 } else { 3.0 }),
        );
        ui.painter().rect_filled(bar, 1.5, pal().separator);
        let filled = egui::vec2(bar.width() * frac.clamp(0.0, 1.0), bar.height());
        ui.painter().rect_filled(egui::Rect::from_min_size(bar.min, filled), 1.5, color);
        if has_text {
            text(ui, egui::pos2(bar.left(), bar.top() - 15.0), bar.width(), sub_text, FONT_MICRO, pal().text_faint);
        }
    }
    response.clicked()
}

fn text(ui: &egui::Ui, at: egui::Pos2, width: f32, value: String, size: f32, color: egui::Color32) {
    let mut job = egui::text::LayoutJob::simple_singleline(value, font(size), color);
    job.wrap = egui::text::TextWrapping::truncate_at_width(width);
    let galley = ui.fonts(|f| f.layout_job(job));
    ui.painter().galley(at, galley, color);
}

fn slide_art(ui: &egui::Ui, icons: &IconCache, entry: &AppEntry) -> Option<egui::TextureHandle> {
    // The cover stands in until the wide art arrives (or if it never does).
    backdrop_url(entry).and_then(|url| icons.get_hero(ui.ctx(), url)).or_else(|| {
        icons.get_sized(ui.ctx(), crate::app::tile_art_url(entry)?, crate::app::icons::MAX_ICON_SIDE)
    })
}

fn paint_art(ui: &egui::Ui, texture: &egui::TextureHandle, rect: egui::Rect, progress: f32, alpha: f32) {
    let full = cover_fit_uv(texture.size_vec2(), rect);
    let uv = egui::Rect::from_center_size(full.center(), full.size() * (1.0 - ZOOM * progress));
    ui.painter().add(
        egui::epaint::RectShape::filled(rect, RADIUS_LG, egui::Color32::WHITE.gamma_multiply(alpha))
            .with_texture(texture.id(), uv),
    );
}

fn banner(
    ui: &mut egui::Ui,
    lang: Language,
    icons: &IconCache,
    apps: &[AppEntry],
    filtered: &[usize],
    rect: egui::Rect,
    focused: bool,
    commands: &mut Vec<AppCommand>,
) {
    let count = filtered.len().min(SLIDES);
    // "Reduce motion" holds the banner still, like focus does.
    let (index, fade, progress) = if focused || reduce_motion() {
        let locked = CURRENT_HOME_SLIDE.load(Ordering::Relaxed).min(count.saturating_sub(1));
        (locked, 1.0, 0.0)
    } else {
        keep_alive(ui.ctx());
        let state = slide_at(ui.input(|i| i.time), count);
        CURRENT_HOME_SLIDE.store(state.0, Ordering::Relaxed);
        state
    };
    let slide = |i: usize| filtered.get(i).and_then(|&app| apps.get(app));
    let Some(entry) = slide(index) else {
        return;
    };
    let response = ui.interact(rect, ui.id().with("home_banner"), egui::Sense::click());
    let rect = rect.shrink(if response.is_pointer_button_down_on() { PRESS_SHRINK } else { 0.0 });
    ui.painter().rect_filled(rect, RADIUS_LG, pal().bg_card);
    if fade < 1.0
        && let Some(previous) = slide((index + count - 1) % count)
        && let Some(texture) = slide_art(ui, icons, previous)
    {
        paint_art(ui, &texture, rect, 1.0, 1.0);
    }
    if let Some(texture) = slide_art(ui, icons, entry) {
        paint_art(ui, &texture, rect, progress, fade);
    }
    // Asked for early (only when idle, never mid-scroll), so the next fade starts with its art in place.
    if !icons.is_scrolling()
        && let Some(next) = slide((index + 1) % count)
    {
        slide_art(ui, icons, next);
    }
    ui.painter().rect_filled(rect, RADIUS_LG, egui::Color32::from_black_alpha(120));

    let white = egui::Color32::WHITE.gamma_multiply(fade);
    let dim = white.gamma_multiply(0.75);
    let width = rect.width() - 150.0;
    // Text slides in from the left as the art fades.
    let at = rect.min + egui::vec2(18.0 - 24.0 * (1.0 - fade), 22.0);
    text(ui, at, width, entry.platform.label().to_uppercase(), FONT_MICRO, dim);
    text(ui, at + egui::vec2(0.0, 18.0), width, entry.name.clone(), 30.0, white);
    text(ui, at + egui::vec2(0.0, 58.0), width, entry.author.clone(), FONT_BODY, dim);

    let button = egui::Rect::from_min_size(
        egui::pos2(rect.right() - 114.0, rect.bottom() - 48.0),
        egui::vec2(98.0, 34.0),
    );
    ui.painter().rect_filled(button, 17.0, egui::Color32::WHITE);
    let label = ui.fonts(|f| f.layout_no_wrap(lang.btn_open().to_owned(), font(FONT_BODY), egui::Color32::BLACK));
    ui.painter().galley(button.center() - label.size() / 2.0, label, egui::Color32::BLACK);

    // One bar per slide; the current one fills as its turn runs out.
    for i in 0..count {
        let dot = egui::Rect::from_min_size(
            egui::pos2(rect.right() - 16.0 - (count - i) as f32 * 22.0, rect.top() + 12.0),
            egui::vec2(18.0, 3.0),
        );
        ui.painter().rect_filled(dot, 1.5, egui::Color32::from_white_alpha(60));
        if i == index {
            let filled = egui::Rect::from_min_size(dot.min, egui::vec2(dot.width() * progress, dot.height()));
            ui.painter().rect_filled(filled, 1.5, egui::Color32::WHITE);
        }
    }
    if focused {
        ui.painter().rect_stroke(
            rect,
            RADIUS_LG,
            egui::Stroke::new(2.0_f32, pal().accent),
            egui::StrokeKind::Inside,
        );
    }
    if response.clicked() {
        commands.push(AppCommand::SelectApp { index });
    }
}

/// A soft wash of the current slide's category color behind the whole page.
pub(crate) fn home_glow(ui: &egui::Ui, apps: &[AppEntry], filtered: &[usize]) {
    let index = if reduce_motion() { current_slide() } else { slide_at(ui.input(|i| i.time), filtered.len().min(SLIDES)).0 };
    let Some(entry) = filtered.get(index).and_then(|&i| apps.get(i)) else {
        return;
    };
    let target = category_color(entry.category);
    let channel = |name: &str, value: u8| {
        ui.ctx().animate_value_with_time(egui::Id::new(("home_glow", name)), f32::from(value), 1.2) as u8
    };
    let color = egui::Color32::from_rgb(channel("r", target.r()), channel("g", target.g()), channel("b", target.b()))
        .gamma_multiply(0.30);
    let screen = ui.clip_rect();
    let low = screen.top() + screen.height() * 0.8;
    let mut mesh = egui::Mesh::default();
    mesh.colored_vertex(screen.left_top(), color);
    mesh.colored_vertex(screen.right_top(), color.gamma_multiply(0.35));
    mesh.colored_vertex(egui::pos2(screen.right(), low), egui::Color32::TRANSPARENT);
    mesh.colored_vertex(egui::pos2(screen.left(), low), egui::Color32::TRANSPARENT);
    mesh.add_triangle(0, 1, 2);
    mesh.add_triangle(0, 2, 3);
    ui.painter().add(egui::Shape::mesh(mesh));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slides_rotate_and_wrap() {
        assert_eq!(slide_at(0.0, 5), (0, 0.0, 0.0));
        let (index, fade, progress) = slide_at(SLIDE_SECS * 1.5, 5);
        assert_eq!((index, fade, progress), (1, 1.0, 0.5));
        assert_eq!(slide_at(SLIDE_SECS * 5.0, 5).0, 0);
        assert_eq!(slide_at(SLIDE_SECS * 3.0, 0).0, 0);
    }
}
