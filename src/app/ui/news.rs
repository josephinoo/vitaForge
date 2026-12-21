//! The News modal (list, then one item to read) and the urgent pop-up over Home.

use super::chrome_icons::{self, ChromeIcon};
use super::detail::prompt_chip;
use super::theme::{self, FONT_BODY, FONT_LARGE, FONT_MICRO, FONT_SMALL, FONT_TITLE, RADIUS_LG, RADIUS_SM, glass_modal, pal};
use super::widgets::Glyph;
use crate::app::NewsView;
use crate::app::i18n::Language;
use crate::data::news::{Kind, Shown};
use crate::input::{AppCommand, InputCommand};
use std::collections::HashSet;
use std::sync::atomic::{AtomicU32, Ordering};

/// How far the open item can scroll, as last drawn; ↑/↓ clamp to it (app/modals.rs).
static MAX_SCROLL: AtomicU32 = AtomicU32::new(0);
const READER_HEIGHT: f32 = 250.0;
const LIST_HEIGHT: f32 = 300.0;

pub fn max_scroll() -> f32 {
    f32::from_bits(MAX_SCROLL.load(Ordering::Relaxed))
}

fn kind_style(lang: Language, kind: Kind) -> (String, egui::Color32) {
    match kind {
        Kind::Urgent => (lang.tr("news-kind-urgent"), pal().danger),
        Kind::Notice => (lang.tr("news-kind-notice"), pal().warning),
        Kind::News => (lang.tr("news-kind-news"), pal().accent),
    }
}

fn badge(ui: &mut egui::Ui, text: &str, color: egui::Color32) {
    egui::Frame::NONE
        .fill(color.gamma_multiply(0.22))
        .corner_radius(RADIUS_SM)
        .inner_margin(egui::vec2(6.0, 1.0))
        .show(ui, |ui| {
            ui.label(egui::RichText::new(text).size(FONT_MICRO).strong().color(color));
        });
}

pub(super) fn scrim(ctx: &egui::Context, id: &str, commands: &mut Vec<AppCommand>) {
    egui::Area::new(egui::Id::new(id)).fixed_pos(egui::Pos2::ZERO).order(egui::Order::Middle).show(ctx, |ui| {
        let (bg, response) = ui.allocate_exact_size(ui.ctx().screen_rect().size(), egui::Sense::click());
        ui.painter().rect_filled(bg, 0.0, egui::Color32::from_black_alpha(175));
        if response.clicked() {
            commands.push(AppCommand::Input(InputCommand::Back));
        }
    });
}

pub(super) fn card(ctx: &egui::Context, id: &str, stroke: egui::Color32, width: f32, body: impl FnOnce(&mut egui::Ui)) {
    egui::Area::new(egui::Id::new(id))
        .anchor(egui::Align2::CENTER_CENTER, theme::rise(ctx, egui::Id::new(id)))
        .order(egui::Order::Foreground)
        .show(ctx, |ui| {
            egui::Frame::window(&ctx.style())
                .fill(glass_modal(pal().bg_card))
                .stroke(egui::Stroke::new(1.5_f32, stroke))
                .corner_radius(RADIUS_LG)
                .inner_margin(egui::vec2(18.0, 14.0))
                .show(ui, |ui| {
                    ui.set_width(width);
                    body(ui);
                });
        });
}

fn heading(ui: &mut egui::Ui, item: &Shown, lang: Language) {
    ui.horizontal(|ui| {
        let (label, color) = kind_style(lang, item.kind);
        badge(ui, &label, color);
        if !item.date.is_empty() {
            ui.label(egui::RichText::new(&item.date).size(FONT_MICRO).color(pal().text_faint));
        }
    });
    ui.add_space(4.0);
    ui.label(egui::RichText::new(&item.title).size(FONT_TITLE).strong().color(pal().text));
}

/// Urgent pop-up: ✕ close (back next time the app opens), △ never again, ←/→ between several.
pub fn urgent_modal(ctx: &egui::Context, lang: Language, items: &[&Shown], cursor: usize, scroll: f32, commands: &mut Vec<AppCommand>) {
    let Some(item) = items.get(cursor.min(items.len().saturating_sub(1))) else { return };
    scrim(ctx, "urgent_news_scrim", commands);
    card(ctx, "urgent_news", pal().danger, 520.0, |ui| {
        heading(ui, item, lang);
        ui.add_space(8.0);
        let output = egui::ScrollArea::vertical()
            .id_salt(("urgent_body", cursor))
            .max_height(200.0)
            .vertical_scroll_offset(scroll)
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.label(egui::RichText::new(&item.body).size(FONT_BODY).color(pal().text_dim));
            });
        let max = (output.content_size.y - output.inner_rect.height()).max(0.0);
        MAX_SCROLL.store(max.to_bits(), Ordering::Relaxed);
        ui.add_space(14.0);
        ui.horizontal(|ui| {
            if prompt_chip(ui, Glyph::Cross, &lang.tr("news-close"), true) {
                commands.push(AppCommand::Input(InputCommand::Confirm));
            }
            ui.add_space(8.0);
            if prompt_chip(ui, Glyph::Triangle, &lang.tr("news-hide"), false) {
                commands.push(AppCommand::CycleCategoryFilter);
            }
            if items.len() > 1 {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let count = format!("◀ {}/{} ▶", cursor + 1, items.len());
                    let response = ui.add(
                        egui::Label::new(egui::RichText::new(count).size(FONT_SMALL).color(pal().text_dim)).sense(egui::Sense::click()),
                    );
                    if response.clicked() {
                        commands.push(AppCommand::Input(InputCommand::MoveRight));
                    }
                });
            }
        });
    });
}

/// The News modal: the list, or the item open for reading.
pub fn news_modal(
    ctx: &egui::Context,
    lang: Language,
    news: &[Shown],
    read: &HashSet<String>,
    view: NewsView,
    commands: &mut Vec<AppCommand>,
) {
    scrim(ctx, "news_modal_scrim", commands);
    card(ctx, "news_modal", pal().accent_soft, 600.0, |ui| {
        let cursor = view.cursor.min(news.len().saturating_sub(1));
        match news.get(cursor) {
            Some(item) if view.reading => {
                heading(ui, item, lang);
                ui.add_space(8.0);
                let output = egui::ScrollArea::vertical()
                    .id_salt(("news_body", cursor))
                    .max_height(READER_HEIGHT)
                    .vertical_scroll_offset(view.scroll)
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.label(egui::RichText::new(&item.body).size(FONT_BODY).color(pal().text_dim));
                    });
                let max = (output.content_size.y - output.inner_rect.height()).max(0.0);
                MAX_SCROLL.store(max.to_bits(), Ordering::Relaxed);
                ui.add_space(10.0);
                ui.horizontal(|ui| {
                    if prompt_chip(ui, Glyph::Circle, lang.btn_back(), false) {
                        commands.push(AppCommand::Input(InputCommand::Back));
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let count = format!("{}/{}", cursor + 1, news.len());
                        ui.label(egui::RichText::new(count).size(FONT_SMALL).color(pal().text_faint));
                        ui.add_space(6.0);
                        ui.label(egui::RichText::new(lang.tr("lightbox-browse")).size(FONT_SMALL).color(pal().text_dim));
                        footer_glyph(ui, "L / R");
                    });
                });
            }
            _ => {
                ui.horizontal(|ui| {
                    let (icon, _) = ui.allocate_exact_size(egui::Vec2::splat(18.0), egui::Sense::hover());
                    chrome_icons::paint(ui, ChromeIcon::Bell, icon, pal().accent);
                    ui.label(egui::RichText::new(lang.tr("news-title")).size(FONT_LARGE).strong().color(pal().text));
                });
                ui.add_space(8.0);
                if news.is_empty() {
                    ui.label(egui::RichText::new(lang.tr("news-empty")).size(FONT_BODY).color(pal().text_dim));
                }
                egui::ScrollArea::vertical().max_height(LIST_HEIGHT).show(ui, |ui| {
                    for (i, item) in news.iter().enumerate() {
                        let focused = i == cursor;
                        let unread = !read.contains(&item.id);
                        let response = egui::Frame::NONE
                            .fill(if focused { pal().bg_card_hover } else { egui::Color32::TRANSPARENT })
                            .stroke(egui::Stroke::new(if focused { 2.0_f32 } else { 0.0 }, pal().accent))
                            .corner_radius(RADIUS_SM)
                            .inner_margin(egui::vec2(10.0, 6.0))
                            .show(ui, |ui| {
                                ui.set_width(ui.available_width());
                                ui.horizontal(|ui| {
                                    let (label, color) = kind_style(lang, item.kind);
                                    badge(ui, &label, color);
                                    let title = egui::RichText::new(&item.title).size(FONT_BODY).color(pal().text);
                                    ui.add(egui::Label::new(if unread { title.strong() } else { title }).truncate());
                                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                        if unread {
                                            let (dot, _) = ui.allocate_exact_size(egui::Vec2::splat(8.0), egui::Sense::hover());
                                            ui.painter().circle_filled(dot.center(), 4.0, pal().accent);
                                        }
                                        ui.label(egui::RichText::new(&item.date).size(FONT_MICRO).color(pal().text_faint));
                                    });
                                });
                            })
                            .response
                            .interact(egui::Sense::click());
                        if focused {
                            response.scroll_to_me(None);
                        }
                        if response.clicked() {
                            commands.push(AppCommand::NewsOpen(i));
                        }
                    }
                });
                ui.add_space(10.0);
                ui.horizontal(|ui| {
                    if !news.is_empty() && prompt_chip(ui, Glyph::Cross, &lang.tr("news-read"), true) {
                        commands.push(AppCommand::Input(InputCommand::Confirm));
                    }
                    ui.add_space(8.0);
                    if prompt_chip(ui, Glyph::Circle, lang.btn_back(), false) {
                        commands.push(AppCommand::Input(InputCommand::Back));
                    }
                });
            }
        }
    });
}

fn footer_glyph(ui: &mut egui::Ui, text: &str) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(28.0, 14.0), egui::Sense::hover());
    ui.painter().rect_filled(rect, theme::RADIUS_XS, pal().bg_card_hover);
    ui.painter().text(rect.center(), egui::Align2::CENTER_CENTER, text, theme::font(FONT_MICRO), pal().text_dim);
}
