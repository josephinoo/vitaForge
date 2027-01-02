use crate::app::i18n::Language;
use crate::app::icons::IconCache;
use crate::app::ui::chrome_icons::{self, ChromeIcon};
use crate::app::ui::theme::*;
use crate::app::ui::widgets::button_texture;
use crate::input::{AppCommand, StoreTab};
use crate::install::installed::InstalledIndex;

pub(crate) use crate::app::ui::widgets::Glyph;

pub(crate) enum StatusNote {
    RateLimited(String),
    Overview {
        installed: usize,
        updates: usize,
        storage: Option<(f64, f64)>,
    },
}

pub(crate) fn status_note(installed: &InstalledIndex, icons: &IconCache) -> StatusNote {
    if let Some(left) = icons.rate_limited_for() {
        let secs = left.as_secs();
        return StatusNote::RateLimited(if secs >= 60 {
            format!("{}m {:02}s", secs / 60, secs % 60)
        } else {
            format!("{}s", secs.max(1))
        });
    }
    let (installed_count, outdated_count) = installed.counts();
    let storage = crate::app::sysinfo::storage("ux0:").map(|(used, total)| {
        let gb = |bytes: u64| bytes as f64 / (1024.0 * 1024.0 * 1024.0);
        (gb(used), gb(total))
    });
    StatusNote::Overview {
        installed: installed_count,
        updates: outdated_count,
        storage,
    }
}

/// `reserve` is the width the button hints need; a chip that would eat into it is skipped.
fn status_note_widget(ui: &mut egui::Ui, lang: Language, note: StatusNote, reserve: f32) -> Option<StoreTab> {
    let mut clicked = None;
    match note {
        StatusNote::RateLimited(time) => {
            let message = lang.tr_args("artwork-resumes", &[("time", &time)]);
            let _ = status_chip_inline(
                ui,
                "status_chip_rate_limited",
                &message,
                ChromeIcon::Alert,
                pal().warning,
                reserve,
                false,
            );
        }
        StatusNote::Overview {
            installed,
            updates,
            storage,
        } => {
            if updates > 0 {
                let label = lang.status_updates(updates);
                if status_chip_inline(
                    ui,
                    "status_chip_updates",
                    &label,
                    ChromeIcon::UpdateAvailable,
                    pal().warning,
                    reserve,
                    true,
                ) {
                    clicked = Some(StoreTab::Updates);
                }
            }
            let installed_label = lang.status_installed(installed);
            if status_chip_inline(
                ui,
                "status_chip_installed",
                &installed_label,
                ChromeIcon::Installed,
                pal().success,
                reserve,
                true,
            ) {
                clicked = Some(StoreTab::Library);
            }
            if let Some((used, total)) = storage {
                let _ = status_chip_inline(
                    ui,
                    "status_chip_storage",
                    &format!("{used:.1}/{total:.1} GB"),
                    ChromeIcon::Storage,
                    pal().text_dim,
                    reserve,
                    false,
                );
            }
        }
    }
    clicked
}

fn status_chip_inline(
    ui: &mut egui::Ui,
    id: &'static str,
    text: &str,
    icon: ChromeIcon,
    color: egui::Color32,
    reserve: f32,
    clickable: bool,
) -> bool {
    let galley = ui.fonts(|fonts| fonts.layout_no_wrap(text.to_owned(), font(FONT_MICRO), color));
    // 8 pad + 12 icon + 4 gap + text + 8 pad = 32.
    let size = egui::vec2(galley.size().x + 32.0, 26.0);
    if size.x > ui.available_width() - reserve {
        return false;
    }
    let (rect, _) = ui.allocate_exact_size(size, egui::Sense::hover());
    let clicked = if clickable {
        let touch_rect = rect.expand2(egui::vec2(4.0, 6.0));
        ui.interact(touch_rect, ui.id().with(id), egui::Sense::click()).clicked()
    } else {
        false
    };
    ui.painter()
        .rect_filled(rect, 13.0, color.gamma_multiply(0.13));
    ui.painter().rect_stroke(
        rect,
        13.0,
        egui::Stroke::new(1.0_f32, color.gamma_multiply(0.34)),
        egui::StrokeKind::Inside,
    );
    chrome_icons::paint(
        ui,
        icon,
        egui::Rect::from_center_size(
            egui::pos2(rect.left() + 14.0, rect.center().y),
            egui::Vec2::splat(12.0),
        ),
        color,
    );
    ui.painter().galley(
        egui::pos2(rect.left() + 24.0, rect.center().y - galley.size().y * 0.5),
        galley,
        color,
    );
    clicked
}

pub(crate) fn button_hints(
    ctx: &egui::Context,
    lang: Language,
    hints: &[(Glyph, &str)],
    note: Option<StatusNote>,
) -> Vec<AppCommand> {
    let mut commands = Vec::new();
    const PAD_Y: f32 = 8.0;
    egui::TopBottomPanel::bottom("hints")
        .exact_height(HINT_BAR_HEIGHT)
        .frame(
            egui::Frame::NONE.fill(egui::Color32::TRANSPARENT),
        )
        .show(ctx, |ui| {
            let panel = ui.max_rect();
            let row = egui::Rect::from_min_max(
                egui::pos2(panel.left() + SCREEN_MARGIN, panel.top() + PAD_Y),
                egui::pos2(panel.right() - SCREEN_MARGIN, panel.bottom() - PAD_Y),
            );
            ui.allocate_new_ui(egui::UiBuilder::new().max_rect(row), |ui| {
                ui.set_min_height(row.height());
                ui.spacing_mut().item_spacing.x = 5.0;

                ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                    ui.set_min_height(row.height());
                    if let Some(note) = note
                        && let Some(tab) = status_note_widget(ui, lang, note, hints_width(ui, hints) + 16.0)
                    {
                        commands.push(AppCommand::SetStoreTab(tab));
                    }

                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.set_min_height(row.height());
                        paint_hints_row(ui, hints, row.top(), row.bottom());
                    });
                });
            });
        });
    commands
}

pub(crate) fn floating_button_hints(ctx: &egui::Context, hints: &[(Glyph, &str)]) {
    if hints.is_empty() {
        return;
    }
    egui::Area::new(egui::Id::new("floating_hints"))
        .anchor(egui::Align2::RIGHT_BOTTOM, egui::vec2(-SCREEN_MARGIN, -8.0))
        .order(egui::Order::Foreground)
        .interactable(false)
        .show(ctx, |ui| {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.set_min_height(14.0);
                let rect = ui.max_rect();
                paint_hints_row(ui, hints, rect.top(), rect.bottom());
            });
        });
}

fn paint_hints_row(ui: &mut egui::Ui, hints: &[(Glyph, &str)], top: f32, bottom: f32) {
    const GLYPH: f32 = 14.0;
    ui.spacing_mut().item_spacing.x = 3.0;
    // PS5 keeps the hints in a dark box in the corner, not a full-width bar.
    let width = hints_width(ui, hints);
    if width > 0.0 {
        let right = ui.max_rect().right();
        let box_rect = egui::Rect::from_min_max(
            egui::pos2(right - width - 8.0, top - 2.0),
            egui::pos2(right + 6.0, bottom + 2.0),
        );
        paint_frosted(ui.painter(), box_rect, RADIUS_XS, 0x90);
    }
    for (i, (glyph, label)) in hints.iter().enumerate().rev() {
        let visual_i = i;
        if visual_i == 2 || visual_i == 4 {
            ui.add_space(5.0);
        }
        let galley = ui.fonts(|f| {
            f.layout_no_wrap((*label).to_owned(), font(FONT_MICRO), pal().text_dim)
        });
        let (text_rect, _) = ui.allocate_exact_size(
            egui::vec2(galley.size().x, GLYPH),
            egui::Sense::hover(),
        );
        ui.painter().galley(
            egui::pos2(
                text_rect.left(),
                text_rect.center().y - galley.size().y * 0.5,
            ),
            galley,
            pal().text_dim,
        );
        match glyph {
            Glyph::Shoulders | Glyph::Start | Glyph::Select => {
                let text = match glyph { Glyph::Start => "START", Glyph::Select => "SELECT", _ => "L / R" };
                let (rect, _) = ui.allocate_exact_size(
                    egui::vec2(match glyph { Glyph::Start => 36.0, Glyph::Select => 40.0, _ => 28.0 }, GLYPH),
                    egui::Sense::hover(),
                );
                ui.painter().rect_filled(rect, RADIUS_XS, pal().bg_card);
                ui.painter().text(
                    rect.center(),
                    egui::Align2::CENTER_CENTER,
                    text,
                    font(FONT_MICRO),
                    pal().text_dim,
                );
            }
            _ => {
                let (rect, _) = ui.allocate_exact_size(
                    egui::vec2(GLYPH, GLYPH),
                    egui::Sense::hover(),
                );
                if let Some(texture) = button_texture(ui.ctx(), *glyph) {
                    ui.painter().image(
                        texture.id(),
                        rect,
                        egui::Rect::from_min_max(
                            egui::pos2(0.0, 0.0),
                            egui::pos2(1.0, 1.0),
                        ),
                        egui::Color32::WHITE,
                    );
                }
            }
        }
        ui.add_space(5.0);
    }
}

/// Width the right-hand hints take; mirrors the layout in `button_hints`.
fn hints_width(ui: &egui::Ui, hints: &[(Glyph, &str)]) -> f32 {
    hints
        .iter()
        .enumerate()
        .map(|(i, (glyph, label))| {
            let text = ui.fonts(|f| f.layout_no_wrap((*label).to_owned(), font(FONT_MICRO), pal().text_dim).size().x);
            let icon = match glyph {
                Glyph::Start => 36.0,
                Glyph::Select => 40.0,
                Glyph::Shoulders => 28.0,
                _ => 14.0,
            };
            text + icon + 3.0 + 5.0 + if i == 2 || i == 4 { 5.0 } else { 0.0 }
        })
        .sum()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_longest_hint_row_fits_the_screen_in_every_language() {
        let ctx = egui::Context::default();
        apply_theme(&ctx);
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(738.0, 418.0));
        let input = egui::RawInput { screen_rect: Some(screen), ..Default::default() };
        let mut widths = Vec::new();
        let _ = ctx.run(input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                for lang in Language::ALL {
                    // the Updates tab: every button has a job there
                    let (update_all, downloads) = (lang.update_all(88), lang.tr("dl-title"));
                    let hints = [
                        (Glyph::Cross, lang.btn_open()),
                        (Glyph::Circle, lang.btn_back()),
                        (Glyph::Triangle, update_all.as_str()),
                        (Glyph::Square, lang.btn_sort()),
                        (Glyph::Shoulders, lang.btn_tabs()),
                        (Glyph::Start, lang.btn_settings()),
                        (Glyph::Select, downloads.as_str()),
                    ];
                    // paint_hints_row spaces both widgets of a hint by 3; hints_width counts one of them
                    widths.push((lang.label(), hints_width(ui, &hints) + 3.0 * hints.len() as f32));
                }
            });
        });
        for (lang, width) in widths {
            assert!(width <= screen.width() - 2.0 * SCREEN_MARGIN, "{lang}: {width}");
        }
    }
}
