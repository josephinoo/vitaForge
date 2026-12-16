use crate::app::i18n::Language;
use crate::app::ui::chrome_icons::ChromeIcon;
use crate::app::ui::theme::*;
use crate::app::ui::widgets::{search_chip_sized, search_field, top_nav_button, NAV_PILL};
use crate::input::{AppCommand, ContentTypeGroup, StoreTab};

pub(crate) fn catalog_header(
    ui: &mut egui::Ui,
    lang: Language,
    tab: StoreTab,
    content_type_group: ContentTypeGroup,
    search_query: &str,
    search_active: bool,
    update_all: &crate::app::ui::UpdateAllUi,
    commands: &mut Vec<AppCommand>,
) {
    status_bar(ui.ctx(), lang, update_all);
    let show_search_field = search_active || !search_query.trim().is_empty();
    let auth = crate::data::auth::current();

    ui.allocate_ui_with_layout(
        egui::vec2(ui.available_width(), HEADER_HEIGHT),
        egui::Layout::left_to_right(egui::Align::Center),
        |ui| {
            ui.spacing_mut().item_spacing = egui::vec2(4.0, 0.0);

            // One glass pill holds the tabs; its size is only known after they are laid out.
            let tray = ui.painter().add(egui::Shape::Noop);
            // reserved under the tabs: the active pill slides here once every tab is laid out
            let pill = ui.painter().add(egui::Shape::Noop);
            ui.ctx().data_mut(|d| d.remove::<(egui::Rect, bool)>(egui::Id::new(NAV_PILL)));
            ui.add_space(4.0);
            let tabs_left = ui.cursor().left() - 4.0;

            for group in ContentTypeGroup::ALL {
                let active = tab == StoreTab::Categories && content_type_group == group;
                if top_nav_button(
                    ui,
                    ChromeIcon::for_group(group),
                    lang.group_label(group),
                    active,
                ) {
                    commands.push(AppCommand::SetContentTypeGroup(group));
                }
            }

            if top_nav_button(
                ui,
                ChromeIcon::for_store_tab(StoreTab::Roms),
                "ROMs",
                tab == StoreTab::Roms,
            ) {
                commands.push(AppCommand::SetStoreTab(StoreTab::Roms));
            }

            let center = ui.max_rect().center().y;
            let tray_rect = egui::Rect::from_min_max(
                egui::pos2(tabs_left, center - TAB_PILL_HEIGHT / 2.0 - 4.0),
                egui::pos2(ui.cursor().left(), center + TAB_PILL_HEIGHT / 2.0 + 4.0),
            );
            ui.painter().set(
                tray,
                egui::Shape::rect_filled(tray_rect, tray_rect.height() / 2.0, glass(pal().bg_card)),
            );
            if let Some((active, home)) = ui.ctx().data(|d| d.get_temp::<(egui::Rect, bool)>(egui::Id::new(NAV_PILL))) {
                let rect = glide_rect(ui.ctx(), egui::Id::new("nav_pill_glide"), active);
                let fill = if home { pal().bg_card_hover } else { pal().primary };
                ui.painter().set(pill, egui::Shape::rect_filled(rect, rect.height() / 2.0, fill));
            }

            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.spacing_mut().item_spacing = egui::vec2(8.0, 0.0);

                // User Avatar button (circular, rightmost)
                let avatar_size = egui::vec2(32.0, 32.0);
                let (avatar_rect, avatar_resp) = ui.allocate_exact_size(avatar_size, egui::Sense::click());
                let avatar_hover = avatar_resp.hovered();

                if let Some(session) = &auth {
                    let initial = session.username.chars().next().unwrap_or('U').to_ascii_uppercase().to_string();
                    let bg_color = if avatar_hover {
                        pal().primary_hover
                    } else {
                        pal().primary
                    };
                    ui.painter().circle_filled(avatar_rect.center(), 15.0, bg_color);
                    ui.painter().circle_stroke(
                        avatar_rect.center(),
                        15.0,
                        egui::Stroke::new(1.5_f32, pal().glass_edge),
                    );
                    ui.painter().text(
                        avatar_rect.center(),
                        egui::Align2::CENTER_CENTER,
                        initial,
                        font(FONT_BODY),
                        egui::Color32::WHITE,
                    );

                    // Green online indicator dot at bottom right
                    let dot_pos = egui::pos2(avatar_rect.right() - 3.0, avatar_rect.bottom() - 3.0);
                    ui.painter().circle_filled(dot_pos, 4.5, pal().bg_header);
                    ui.painter().circle_filled(dot_pos, 3.5, pal().success);
                } else {
                    let bg_color = if avatar_hover {
                        pal().bg_card_hover
                    } else {
                        pal().bg_card
                    };
                    ui.painter().circle_filled(avatar_rect.center(), 15.0, bg_color);
                    ui.painter().circle_stroke(
                        avatar_rect.center(),
                        15.0,
                        egui::Stroke::new(1.0_f32, pal().separator),
                    );
                    let ic_rect = egui::Rect::from_center_size(avatar_rect.center(), egui::Vec2::splat(16.0));
                    crate::app::ui::chrome_icons::paint(ui, ChromeIcon::User, ic_rect, pal().text_dim);
                }

                if avatar_resp.clicked() {
                    commands.push(AppCommand::OpenSettings);
                }

                // Search field / button
                let fill = ui.available_width().clamp(70.0, 140.0);
                if show_search_field {
                    let field =
                        search_field(ui, search_query, lang.search_placeholder(), search_active);
                    if field.cleared {
                        commands.push(AppCommand::SetSearchQuery(String::new()));
                    }
                    if field.open_requested {
                        commands.push(AppCommand::RequestSearch);
                    }
                } else if search_chip_sized(ui, lang.tab_search(), Some(fill)) {
                    commands.push(AppCommand::RequestSearch);
                }
            });
        },
    );
}

/// The console's own status line: tiny "Fri, 28 Nov  14:32" and battery in the top right corner,
/// plus the active "Update All" progress indicator on the top left.
fn status_bar(ctx: &egui::Context, lang: Language, update_all: &crate::app::ui::UpdateAllUi) {
    let painter = ctx.layer_painter(egui::LayerId::background());
    let screen = ctx.screen_rect();
    let middle = screen.top() + 10.0;
    if let crate::app::ui::UpdateAllUi::Running(label) = update_all {
        let left = screen.left() + SCREEN_MARGIN;
        painter.circle_filled(egui::pos2(left + 3.0, middle), 3.0, pal().warning);
        painter.text(
            egui::pos2(left + 10.0, middle),
            egui::Align2::LEFT_CENTER,
            format!("{} {label}", lang.update()),
            font(FONT_MICRO),
            pal().warning,
        );
    }
    let mut right = screen.right() - SCREEN_MARGIN;
    if let Some(percent) = crate::app::sysinfo::battery_percent() {
        let color = if crate::app::sysinfo::battery_charging() {
            pal().success
        } else if percent <= 15 {
            pal().danger
        } else {
            pal().text
        };
        let body = egui::Rect::from_min_size(egui::pos2(right - 18.0, middle - 4.5), egui::vec2(16.0, 9.0));
        painter.rect_stroke(body, 2.0, egui::Stroke::new(1.0_f32, color), egui::StrokeKind::Inside);
        let tip = egui::Rect::from_min_size(egui::pos2(body.right() + 0.5, middle - 2.0), egui::vec2(1.5, 4.0));
        painter.rect_filled(tip, 0.5, color);
        let full = body.shrink(2.0);
        let level = egui::vec2((full.width() * f32::from(percent) / 100.0).max(1.0), full.height());
        painter.rect_filled(egui::Rect::from_min_size(full.min, level), 0.5, color);
        let pct_rect = painter.text(
            egui::pos2(body.left() - 4.0, middle),
            egui::Align2::RIGHT_CENTER,
            format!("{percent}%"),
            font(FONT_MICRO),
            color,
        );
        right = pct_rect.left() - 8.0;
    }
    let mut stamp = crate::app::sysinfo::clock_hhmm();
    if let Some((weekday, day, month)) = crate::app::sysinfo::local_date() {
        let days = lang.tr("weekdays-short");
        let months = lang.tr("months-short");
        if let (Some(weekday), Some(month)) =
            (days.split(' ').nth(weekday), months.split(' ').nth(usize::from(month) - 1))
        {
            stamp = format!("{weekday}, {day} {month}  {stamp}");
        }
    }
    painter.text(egui::pos2(right, middle), egui::Align2::RIGHT_CENTER, stamp, font(FONT_MICRO), pal().text);
}
