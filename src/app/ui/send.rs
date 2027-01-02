//! The Send logs / Report problem dialog: each step gets a check once done, a spinner while it
//! runs and a dot until then (as OpenNOW's LiveArea bubble dialog), then how it went and ✕ OK.
use super::chrome_icons::{self, ChromeIcon};
use super::detail::prompt_chip;
use super::news::{card, scrim};
use super::theme::{FONT_BODY, FONT_LARGE, FONT_SMALL, pal};
use super::widgets::Glyph;
use crate::app::i18n::Language;
use crate::app::modals::{SEND_DONE, SEND_RATE_LIMITED, SendJob};
use crate::input::AppCommand;

pub fn modal(ctx: &egui::Context, lang: Language, job: &SendJob, commands: &mut Vec<AppCommand>) {
    // Outcome first: read the other way round, a frame could catch the old step with the end
    // already set, and no frame follows a finished dialog to fix it.
    let outcome = job.outcome();
    let current = job.step();
    let finished = outcome != 0;
    scrim(ctx, "send_scrim", commands);
    card(ctx, "send_modal", pal().accent_soft, 360.0, |ui| {
        ui.label(egui::RichText::new(lang.tr(job.kind.title())).size(FONT_LARGE).strong().color(pal().text));
        ui.add_space(10.0);
        for (index, key) in job.kind.steps().iter().enumerate() {
            let step = index as u8;
            let done = step < current;
            let running = step == current && !finished;
            let failed = step == current && finished && outcome != SEND_DONE;
            let (row, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 26.0), egui::Sense::hover());
            let icon = egui::Rect::from_center_size(egui::pos2(row.left() + 8.0, row.center().y), egui::Vec2::splat(16.0));
            if done {
                chrome_icons::paint(ui, ChromeIcon::Check, icon, pal().accent);
            } else if failed {
                chrome_icons::paint(ui, ChromeIcon::Alert, icon, pal().danger);
            } else if running {
                egui::Spinner::new().size(16.0).color(pal().accent).paint_at(ui, icon);
            } else {
                ui.painter().circle_filled(icon.center(), 3.0, pal().text_dim);
            }
            let color = if failed {
                pal().danger
            } else if done || running {
                pal().text
            } else {
                pal().text_dim
            };
            ui.painter().text(
                egui::pos2(row.left() + 26.0, row.center().y),
                egui::Align2::LEFT_CENTER,
                lang.tr(key),
                egui::FontId::proportional(FONT_BODY),
                color,
            );
        }
        ui.add_space(8.0);
        if !finished {
            ui.label(egui::RichText::new(lang.tr("send-keep-open")).size(FONT_SMALL).color(pal().text_dim));
            ui.ctx().request_repaint(); // the spinner turns every frame, and the step comes from another thread
            return;
        }
        let color = match outcome {
            SEND_DONE => pal().success,
            SEND_RATE_LIMITED => pal().warning,
            _ => pal().danger,
        };
        ui.label(egui::RichText::new(lang.tr(job.kind.outcome(outcome))).size(FONT_BODY).strong().color(color));
        ui.add_space(12.0);
        if prompt_chip(ui, Glyph::Cross, &lang.tr("send-ok"), true) {
            commands.push(AppCommand::CloseSendModal);
        }
    });
}

pub fn net_test_modal(ctx: &egui::Context, lang: Language, job: &crate::app::modals::NetTestJob, commands: &mut Vec<AppCommand>) {
    use crate::app::modals::NetProbeStatus;
    let snap = job.snapshot();
    scrim(ctx, "net_test_scrim", commands);
    card(ctx, "net_test_modal", pal().accent_soft, 380.0, |ui| {
        ui.label(egui::RichText::new(lang.tr("settings-net-test")).size(FONT_LARGE).strong().color(pal().text));
        ui.add_space(6.0);
        let wifi = match (snap.wifi_connected, snap.ip.as_deref()) {
            (true, Some(ip)) => format!("{} ({ip})", lang.tr("net-test-wifi-on")),
            (true, None) => lang.tr("net-test-wifi-on"),
            (false, _) => lang.tr("net-test-wifi-off"),
        };
        let wifi_color = if snap.wifi_connected { pal().success } else { pal().danger };
        ui.label(egui::RichText::new(wifi).size(FONT_SMALL).strong().color(wifi_color));
        ui.add_space(8.0);
        for (name, status) in &snap.probes {
            let (row, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 26.0), egui::Sense::hover());
            let icon = egui::Rect::from_center_size(egui::pos2(row.left() + 8.0, row.center().y), egui::Vec2::splat(16.0));
            let (detail, color) = match status {
                NetProbeStatus::Pending => {
                    egui::Spinner::new().size(16.0).color(pal().accent).paint_at(ui, icon);
                    (lang.tr("net-test-checking"), pal().text_dim)
                }
                NetProbeStatus::Ok(ms) => {
                    chrome_icons::paint(ui, ChromeIcon::Check, icon, pal().success);
                    (format!("OK ({ms} ms)"), pal().success)
                }
                NetProbeStatus::Err(err) => {
                    chrome_icons::paint(ui, ChromeIcon::Alert, icon, pal().danger);
                    (err.clone(), pal().danger)
                }
            };
            ui.painter().text(
                egui::pos2(row.left() + 26.0, row.center().y),
                egui::Align2::LEFT_CENTER,
                *name,
                egui::FontId::proportional(FONT_BODY),
                pal().text,
            );
            ui.painter().text(
                egui::pos2(row.right(), row.center().y),
                egui::Align2::RIGHT_CENTER,
                detail,
                egui::FontId::proportional(FONT_SMALL),
                color,
            );
        }
        ui.add_space(10.0);
        if !snap.done {
            ui.ctx().request_repaint();
            return;
        }
        if prompt_chip(ui, Glyph::Cross, &lang.tr("send-ok"), true) {
            commands.push(AppCommand::CloseNetTest);
        }
    });
}
