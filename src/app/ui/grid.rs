use crate::app::icons::IconCache;
use crate::app::tile_art_url;
use crate::app::ui::theme::*;
use crate::app::ui::widgets::{install_marker, CardResponse};
use crate::data::{Category, Platform};
use crate::input::AppCommand;
use crate::install::installed::InstalledIndex;

pub(crate) fn cover_fit_uv(texture_size: egui::Vec2, rect: egui::Rect) -> egui::Rect {
    if texture_size.x <= 0.0 || texture_size.y <= 0.0 {
        return egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0));
    }
    let texture_ratio = texture_size.x / texture_size.y;
    let rect_ratio = rect.width() / rect.height();
    if texture_ratio > rect_ratio {
        let visible_fraction = rect_ratio / texture_ratio;
        let margin = (1.0 - visible_fraction) / 2.0;
        egui::Rect::from_min_max(egui::pos2(margin, 0.0), egui::pos2(1.0 - margin, 1.0))
    } else {
        let visible_fraction = texture_ratio / rect_ratio;
        let margin = (1.0 - visible_fraction) / 2.0;
        egui::Rect::from_min_max(egui::pos2(0.0, margin), egui::pos2(1.0, 1.0 - margin))
    }
}

/// White halos vanish on light themes; those use the accent instead.
fn focus_ink() -> egui::Color32 {
    if crate::app::ui::theme::active_theme().is_light() { pal().accent } else { egui::Color32::WHITE }
}

pub(crate) fn draw_cover(
    ui: &mut egui::Ui,
    icons: &IconCache,
    rect: egui::Rect,
    entry: &crate::data::AppEntry,
) {
    let art = tile_art_url(entry);
    if let Some(url) = art {
        if let Some(texture) = icons.get(ui.ctx(), url) {
            let texture_size = texture.size_vec2();
            ui.painter().add(
                egui::epaint::RectShape::filled(rect, CARD_RADIUS, egui::Color32::WHITE)
                    .with_texture(texture.id(), cover_fit_uv(texture_size, rect)),
            );
            return;
        }
    }

    paint_cover_placeholder(
        ui,
        rect,
        entry,
        art.is_some_and(|url| icons.is_loading(url, crate::app::icons::MAX_ICON_SIDE)),
    );
}

fn paint_cover_placeholder(
    ui: &mut egui::Ui,
    rect: egui::Rect,
    entry: &crate::data::AppEntry,
    loading: bool,
) {
    use crate::app::ui::chrome_icons::{self, ChromeIcon};

    let accent = category_color(entry.category);
    let is_plugin = matches!(entry.category, Category::Plugin)
        || matches!(entry.platform, Platform::Plugin);

    if is_plugin {
        // Material adaptive-icon vibe: saturated plate + inset squircle (not Vita LiveArea wash).
        ui.painter().rect_filled(rect, CARD_RADIUS + 2.0, PLUGIN_PLATE.lerp_to_gamma(pal().bg_deep, 0.18));
        let inset = rect.shrink((rect.width().min(rect.height()) * 0.11).clamp(8.0, 16.0));
        let squircle_r = inset.width().min(inset.height()) * 0.28;
        ui.painter().rect_filled(inset, squircle_r, PLUGIN_PLATE_HI);
        // Soft top highlight band (cheap “elevation”).
        let band = egui::Rect::from_min_max(
            inset.left_top(),
            egui::pos2(inset.right(), inset.top() + inset.height() * 0.38),
        );
        ui.painter().rect_filled(
            band,
            squircle_r,
            egui::Color32::from_rgba_unmultiplied(0xff, 0xff, 0xff, 28),
        );
    } else {
        ui.painter().rect_filled(
            rect,
            CARD_RADIUS,
            accent.gamma_multiply(0.22).lerp_to_gamma(pal().bg_card, 0.55),
        );
        let wash = egui::Rect::from_center_size(
            rect.center() - egui::vec2(0.0, rect.height() * 0.06),
            egui::vec2(rect.width() * 0.72, rect.height() * 0.55),
        );
        ui.painter().circle_filled(
            wash.center(),
            wash.width().min(wash.height()) * 0.42,
            accent.gamma_multiply(0.18),
        );
    }

    let icon = ChromeIcon::for_category(entry.category);
    let icon_side = if is_plugin {
        (rect.width().min(rect.height()) * 0.42).clamp(26.0, 52.0)
    } else {
        (rect.width().min(rect.height()) * 0.38).clamp(18.0, 42.0)
    };
    let icon_rect = egui::Rect::from_center_size(
        rect.center() - egui::vec2(0.0, if is_plugin { rect.height() * 0.04 } else { rect.height() * 0.08 }),
        egui::vec2(icon_side, icon_side),
    );
    let tint = if loading {
        pal().text.gamma_multiply(0.55)
    } else if is_plugin {
        pal().text
    } else {
        pal().text.gamma_multiply(0.88)
    };
    chrome_icons::paint(ui, icon, icon_rect, tint);

    // Monogram under glyph (Android launcher habit) — plugins included.
    let letter = entry
        .name
        .chars()
        .find(|c| !c.is_whitespace())
        .unwrap_or('?')
        .to_uppercase()
        .to_string();
    ui.painter().text(
        egui::pos2(
            rect.center().x,
            if is_plugin {
                icon_rect.bottom() + 4.0
            } else {
                icon_rect.bottom() + 6.0
            },
        ),
        egui::Align2::CENTER_TOP,
        letter,
        // Whole sizes only: the rect animates with focus, and each new size is a new font in epaint.
        font((rect.width().min(rect.height()) * if is_plugin { 0.16 } else { 0.18 }).clamp(FONT_MICRO, 18.0).round()),
        pal().text.gamma_multiply(if loading {
            0.55
        } else if is_plugin {
            0.90
        } else {
            0.75
        }),
    );

    if loading {
        let bar_w = rect.width() * 0.42;
        let bar_h = 3.0;
        let bar = egui::Rect::from_center_size(
            egui::pos2(rect.center().x, rect.bottom() - 14.0),
            egui::vec2(bar_w, bar_h),
        );
        ui.painter()
            .rect_filled(bar, 2.0, accent.gamma_multiply(0.25));
        let fill = egui::Rect::from_min_size(bar.left_top(), egui::vec2(bar_w * 0.6, bar_h));
        ui.painter()
            .rect_filled(fill, 2.0, accent.gamma_multiply(0.9));
    }
}

pub(crate) fn tile_label_below(ui: &mut egui::Ui, rect: egui::Rect, name: &str, focused: bool) {
    if rect.height() <= 0.0 || rect.width() <= 4.0 {
        return;
    }
    let label_rect = egui::Rect::from_min_max(
        rect.min,
        egui::pos2(rect.right() - 4.0, rect.bottom()),
    );
    let clip = label_rect.intersect(ui.clip_rect());
    let mut job = egui::text::LayoutJob::simple(
        name.to_owned(),
        font(FONT_SMALL),
        pal().text,
        label_rect.width(),
    );
    job.wrap.max_rows = 1;
    job.wrap.break_anywhere = false;
    job.wrap.overflow_character = Some('…');
    let galley = ui.fonts(|f| f.layout_job(job));
    if focused && galley.elided && !reduce_motion() {
        // Only the marquee needs its own clip: a clip per label would split every tile into another draw call.
        let painter = ui.painter().with_clip_rect(clip);
        // A long title on the focused tile scrolls past instead of ending in "…".
        let line = ui.fonts(|f| f.layout_no_wrap(name.to_owned(), font(FONT_SMALL), pal().text));
        let gap = 28.0;
        let span = line.size().x + gap;
        let time = ui.input(|i| i.time) as f32;
        let travel = ((time - 0.8).max(0.0) * 32.0) % span;
        let y = label_rect.top() + (label_rect.height() - line.size().y) / 2.0;
        painter.galley(
            egui::pos2(label_rect.left() - travel, y),
            line.clone(),
            pal().text,
        );
        painter.galley(egui::pos2(label_rect.left() - travel + span, y), line, pal().text);
        ui.ctx().request_repaint_after(std::time::Duration::from_millis(33));
        return;
    }
    let y = label_rect.top() + (label_rect.height() - galley.size().y) / 2.0;
    ui.painter().galley(egui::pos2(label_rect.left(), y), galley, pal().text);
}

pub(crate) fn tile_platform_badge(
    ui: &mut egui::Ui,
    rect: egui::Rect,
    entry: &crate::data::AppEntry,
) {
    let text = match entry.category {
        // ROMs carry their console code as the version.
        _ if entry.source_catalog == "roms" => entry.version.as_str(),
        Category::Port => "PORT",
        Category::PspGame => "PSP",
        Category::Ps1Game => "PS1",
        Category::Plugin => "PLUG",
        _ => match entry.platform {
            Platform::Vita | Platform::NpsVita => "VITA",
            Platform::Psp | Platform::NpsPsp => "PSP",
            Platform::NpsPsx => "PS1",
            Platform::Plugin => "PLUG",
            Platform::Theme => "THEME",
        },
    };
    let badge_ink = egui::Color32::from_gray(235);
    let galley = ui.fonts(|f| f.layout_no_wrap(text.to_owned(), font(FONT_MICRO), badge_ink));
    let size = egui::vec2(galley.size().x + 10.0, 14.0);
    let badge = egui::Rect::from_min_size(
        egui::pos2(rect.left() + 5.0, rect.bottom() - size.y - 5.0),
        size,
    );
    ui.painter().rect_filled(
        badge,
        RADIUS_XS,
        egui::Color32::from_rgba_unmultiplied(0x1a, 0x1a, 0x22, 190),
    );
    ui.painter().rect_stroke(
        badge,
        RADIUS_XS,
        egui::Stroke::new(1.0_f32, pal().glass_edge),
        egui::StrokeKind::Inside,
    );
    ui.painter()
        .galley(badge.center() - galley.size() / 2.0, galley, badge_ink);
    if entry.data_url.is_some() || entry.data_size_bytes > 0 {
        let data_badge = egui::Rect::from_min_size(
            egui::pos2(badge.right() + 3.0, badge.top()),
            egui::vec2(size.y, size.y),
        );
        ui.painter().rect_filled(
            data_badge,
            RADIUS_XS,
            pal().accent.gamma_multiply(0.86),
        );
        crate::app::ui::chrome_icons::paint(
            ui,
            crate::app::ui::chrome_icons::ChromeIcon::GameData,
            data_badge.shrink(2.0),
            egui::Color32::WHITE,
        );
    }
}

const FOCUS_LIFT: f32 = 3.0;
const ENTER_SECS: f32 = 0.28;
const ENTER_STAGGER: f32 = 0.035;
const ENTER_RISE: f32 = 18.0;

/// Seconds since this grid came on screen; it restarts after a tab or filter change.
/// "Came on screen" = skipped for a frame or more, not a gap in time: an idle screen (an open
/// modal repaints once a second) must not replay the entrance on every repaint.
fn grid_age(ctx: &egui::Context, restart: bool) -> f32 {
    let id = egui::Id::new("grid_enter");
    let now = ctx.input(|i| i.time);
    let pass = ctx.cumulative_pass_nr();
    let (start, seen) = ctx.data(|d| d.get_temp::<(f64, u64)>(id)).unwrap_or((now, pass));
    let start = if restart || seen + 1 < pass { now } else { start };
    ctx.data_mut(|d| d.insert_temp(id, (start, pass)));
    (now - start) as f32
}

fn detail_height(detail: bool) -> f32 {
    if detail { 14.0 } else { 0.0 }
}

pub(crate) fn cover_card(
    ui: &mut egui::Ui,
    icons: &IconCache,
    installed: &InstalledIndex,
    entry: &crate::data::AppEntry,
    card_width: f32,
    card_height: f32,
    focused: bool,
    detail: bool,
) -> CardResponse {
    let (full_rect, response) =
        ui.allocate_exact_size(egui::vec2(card_width, card_height), egui::Sense::click());
    if !ui.is_rect_visible(full_rect) {
        return CardResponse { clicked: false };
    }
    let ctx = ui.ctx().clone();
    let anim_id = egui::Id::new(("cover_card", entry.id.as_str()));
    let press_t = ctx.animate_bool(anim_id.with("press"), response.is_pointer_button_down_on());
    let focus_t = ctx.animate_bool_with_time(anim_id.with("focus"), focused, 0.12);
    let select_inset = ((1.0 - 1.0 / SELECT_SCALE) * full_rect.width() * 0.5).clamp(0.0, 2.0);
    let rest_inset = 1.5 + press_t * PRESS_SHRINK;
    let inset = rest_inset + (select_inset - rest_inset) * focus_t;
    let rect = full_rect.shrink(inset.max(0.0));
    let image_rect = egui::Rect::from_min_size(
        rect.left_top(),
        egui::vec2(
            rect.width(),
            (rect.height() - TILE_LABEL_HEIGHT - TILE_LABEL_GAP - detail_height(detail)).max(0.0),
        ),
    );
    // The focused cover lifts out of the row; coming back from a page (or Settings) it settles
    // from a little larger, so the eye finds where it was.
    let back_t = if focused { appear_t(&ctx, egui::Id::new("grid_focus_return"), 0.25) } else { 1.0 };
    // the lift springs (overshoots a touch, then settles), like a modern launcher
    let lift_t = ctx.animate_bool_with_time_and_easing(
        anim_id.with("lift"),
        focused,
        if reduce_motion() { 0.0 } else { 0.26 },
        egui::emath::easing::back_out,
    );
    let image_rect = image_rect.expand(FOCUS_LIFT * lift_t + 8.0 * (1.0 - back_t));
    let label_rect = egui::Rect::from_min_max(
        egui::pos2(rect.left(), image_rect.bottom() + TILE_LABEL_GAP),
        egui::pos2(rect.right(), rect.bottom() - detail_height(detail)),
    );
    if focus_t > 0.01 {
        // The halo breathes (keep_alive is false with "reduce motion") so the cursor is easy to find.
        let breath = if keep_alive(ui.ctx()) { 0.5 + 0.5 * (ui.input(|i| i.time) * 3.0).sin() as f32 } else { 1.0 };
        let glow = focus_ink().gamma_multiply((0.14 + 0.16 * breath) * focus_t);
        ui.painter().rect_stroke(
            image_rect.expand(2.0 * focus_t),
            CARD_RADIUS + 2.0 * focus_t,
            egui::Stroke::new(FOCUS_STROKE * focus_t, glow),
            egui::StrokeKind::Outside,
        );
    }
    draw_cover(ui, icons, image_rect, entry);
    tile_platform_badge(ui, image_rect, entry);
    // shadcn-style hairline: a 1px edge at rest keeps covers crisp against the dark background.
    ui.painter().rect_stroke(
        image_rect,
        CARD_RADIUS,
        egui::Stroke::new(1.0_f32, pal().separator),
        egui::StrokeKind::Inside,
    );
    install_marker(ui, image_rect, installed.state(entry));
    tile_label_below(ui, label_rect, &entry.name, focus_t > 0.5);
    if detail {
        let line = format!("{} · {}", entry.platform.label(), entry.size_label());
        let mut job = egui::text::LayoutJob::simple_singleline(line, font(FONT_MICRO), pal().text_faint);
        job.wrap = egui::text::TextWrapping::truncate_at_width(label_rect.width());
        let galley = ui.fonts(|f| f.layout_job(job));
        ui.painter().galley(label_rect.left_bottom() - egui::vec2(0.0, 2.0), galley, pal().text_faint);
    }
    if focus_t > 0.01 {
        let stroke = focus_ink().gamma_multiply(0.35 + 0.65 * focus_t);
        ui.painter().rect_stroke(
            image_rect,
            CARD_RADIUS,
            egui::Stroke::new(FOCUS_STROKE * (0.5 + 0.5 * focus_t), stroke),
            egui::StrokeKind::Outside,
        );
    }
    CardResponse {
        clicked: response.clicked(),
    }
}

/// A block that scrolls away above the first row.
pub(crate) struct GridLead<'a> {
    pub height: f32,
    pub paint: Box<dyn FnOnce(&mut egui::Ui, &mut Vec<AppCommand>) + 'a>,
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn catalog_grid(
    ui: &mut egui::Ui,
    icons: &IconCache,
    installed: &InstalledIndex,
    apps: &[crate::data::AppEntry],
    filtered_indices: &[usize],
    selected: Option<usize>,
    scroll_to_selected: bool,
    scroll_reset: bool,
    commands: &mut Vec<AppCommand>,
    columns: usize,
    lead: Option<GridLead<'_>>,
) {
    let lead_height = lead.as_ref().map_or(0.0, |lead| lead.height);
    let free_h = (ui.available_height() - GRID_BOTTOM_PAD).max(80.0);
    let available = (ui.available_width() - SCROLLBAR_RESERVE).max(0.0);
    let detail = lead.is_some();
    let label_extra = TILE_LABEL_HEIGHT + TILE_LABEL_GAP + detail_height(detail);
    let max_card_w =
        (available - GRID_COL_SPACING * (columns as f32 - 1.0)) / columns as f32;
    let card_width = max_card_w.max(1.0);
    let natural_card_height = (card_width / COVER_ASPECT).max(1.0) + label_extra;
    // Two complete rows fit in the viewport everywhere; on Home, lead_height (160) <= row_height.
    let card_height = ((free_h - GRID_ROW_SPACING * 2.0) / 2.0)
        .max(label_extra + 1.0)
        .min(natural_card_height);
    let row_height = card_height + GRID_ROW_SPACING;
    let viewport_h = (row_height * 2.0).min(free_h);
    let gaps = (columns as f32 - 1.0).max(1.0);
    let leftover =
        (available - card_width * columns as f32 - GRID_COL_SPACING * gaps).max(0.0);
    let col_spacing = GRID_COL_SPACING;
    let row_inset = leftover * 0.5;
    let total_rows = filtered_indices.len().div_ceil(columns);
    let age = grid_age(ui.ctx(), scroll_reset);
    let mut scroll_area = egui::ScrollArea::vertical()
        .id_salt("catalog_grid")
        .auto_shrink([false, false])
        .max_height(viewport_h);
    if scroll_reset {
        scroll_area = scroll_area.vertical_scroll_offset(0.0);
    }
    scroll_area.show_viewport(ui, |ui, viewport| {
        ui.set_height(lead_height + row_height * total_rows as f32 + GRID_BOTTOM_PAD);
        let origin = ui.max_rect().top();

        if scroll_to_selected
            && !scroll_reset
            && let Some(cursor) = selected
        {
            let row = cursor / columns;
            let row_top = origin + lead_height + row as f32 * row_height;

            if row == 0 {
                // Always snap all the way to the top so the Home banner is never clipped.
                let top_rect = egui::Rect::from_x_y_ranges(ui.max_rect().x_range(), origin..=(origin + 1.0));
                ui.scroll_to_rect(top_rect, Some(egui::Align::TOP));
            } else {
                let row_rect = egui::Rect::from_x_y_ranges(
                    ui.max_rect().x_range(),
                    row_top..=(row_top + row_height),
                );
                ui.scroll_to_rect(row_rect, None);
            }
        }
        if let Some(lead) = lead
            && viewport.min.y < lead.height
        {
            let rect = egui::Rect::from_min_size(ui.max_rect().min, egui::vec2(ui.max_rect().width(), lead.height));
            ui.allocate_new_ui(egui::UiBuilder::new().max_rect(rect), |ui| (lead.paint)(ui, commands));
        }
        let grid_min = (viewport.min.y - lead_height).max(0.0);
        let grid_max = (viewport.max.y - lead_height).max(0.0);
        let mut min_row = (grid_min / row_height).floor() as usize;
        let mut max_row = (grid_max / row_height).ceil() as usize;
        if max_row > total_rows {
            let diff = max_row.saturating_sub(min_row);
            max_row = total_rows;
            min_row = total_rows.saturating_sub(diff);
        }
        let y_min = origin + lead_height + min_row as f32 * row_height;
        let y_max = origin + lead_height + max_row as f32 * row_height;
        let grid_rect = egui::Rect::from_x_y_ranges(ui.max_rect().x_range(), y_min..=y_max);
        ui.allocate_new_ui(egui::UiBuilder::new().max_rect(grid_rect), |ui| {
            ui.skip_ahead_auto_ids(min_row);
            let row_range = min_row..max_row;
            let mut art_wakeup: Option<std::time::Duration> = None;
            for grid_row in row_range {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 0.0;
                    if row_inset > 0.0 {
                        ui.add_space(row_inset);
                    }
                    for column in 0..columns {
                        let item_index = grid_row * columns + column;
                        let Some(&real_index) = filtered_indices.get(item_index) else {
                            break;
                        };
                        let Some(entry) = apps.get(real_index) else {
                            continue;
                        };
                        if let Some(delay) = tile_art_url(entry).and_then(|url| {
                            icons.repaint_delay(url, crate::app::icons::MAX_ICON_SIDE)
                        }) {
                            art_wakeup =
                                Some(art_wakeup.map_or(delay, |soonest| soonest.min(delay)));
                        }
                        // Covers rise into place one after another, top left first.
                        let delay = ((grid_row - min_row) * 2 + column) as f32 * ENTER_STAGGER;
                        let t = if reduce_motion() { 1.0 } else { ((age - delay) / ENTER_SECS).clamp(0.0, 1.0) };
                        let eased = 1.0 - (1.0 - t).powi(3);
                        let card = ui
                            .push_id((entry.platform.label(), entry.id.as_str()), |ui| {
                                ui.multiply_opacity(eased);
                                let rise = egui::emath::TSTransform::from_translation(egui::vec2(0.0, ENTER_RISE * (1.0 - eased)));
                                let layer = ui.layer_id();
                                let first_shape = ui.ctx().graphics(|g| g.get(layer).map(|list| list.next_idx()));
                                let card = cover_card(
                                    ui,
                                    icons,
                                    installed,
                                    entry,
                                    card_width,
                                    card_height,
                                    selected == Some(item_index),
                                    detail,
                                );
                                if eased < 1.0
                                    && let Some(from) = first_shape
                                {
                                    ui.ctx().graphics_mut(|g| {
                                        let list = g.entry(layer);
                                        let to = list.next_idx();
                                        list.transform_range(from, to, rise);
                                    });
                                }
                                card
                            })
                            .inner;
                        if card.clicked {
                            commands.push(AppCommand::SelectApp { index: item_index });
                        }
                        if column + 1 < columns {
                            ui.add_space(col_spacing);
                        }
                    }
                });
                ui.add_space(GRID_ROW_SPACING);
            }
            let prefetch_start = min_row.saturating_sub(1) * columns;
            let prefetch_end =
                ((max_row + 1) * columns + ART_LOOKAHEAD).min(filtered_indices.len());
            if icons.can_prefetch() {
                let mut warm = Vec::new();
                for item_index in prefetch_start..prefetch_end {
                    if let Some(&real_index) = filtered_indices.get(item_index)
                        && let Some(entry) = apps.get(real_index)
                        && let Some(url) = tile_art_url(entry)
                    {
                        warm.push(url.to_owned());
                    }
                }
                icons.prefetch_urls(ui.ctx(), warm);
            }
            if let Some(delay) = art_wakeup {
                ui.ctx().request_repaint_after(delay);
            }
        });
    });
    ui.add_space(GRID_BOTTOM_PAD);
}
