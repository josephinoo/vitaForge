use crate::app::detail_actions::{self, DetailAction};
use crate::app::i18n::Language;
use crate::app::icons::IconCache;
use crate::app::tile_art_url;
use crate::app::ui::footer::{button_hints, status_note};
use crate::app::ui::grid::cover_fit_uv;
use crate::app::ui::theme::*;
use crate::app::ui::widgets::*;
use crate::data::{Category, Platform};
use crate::input::{AppCommand, DetailFocus};
use crate::install::installed::{InstallState, InstalledIndex};

/// What the detail page draws this frame.
pub(crate) struct DetailScreen<'a> {
    pub(crate) icons: &'a IconCache,
    pub(crate) installed: &'a InstalledIndex,
    pub(crate) lang: Language,
    pub(crate) entry: &'a crate::data::AppEntry,
    pub(crate) install: Option<&'a crate::install::Progress>,
    /// false for a background (plugin/BGDL) job: it shows on the button only, never as the blocking modal
    pub(crate) install_modal: bool,
    pub(crate) cancel_armed: bool,
    pub(crate) scroll_delta: f32,
    pub(crate) comments: &'a [crate::data::api::Comment],
    pub(crate) comments_loaded: bool,
    pub(crate) verification: Option<&'a crate::data::api::Verification>,
    pub(crate) comment_entry_requested: bool,
    pub(crate) lightbox: Option<usize>,
    pub(crate) data_prompt: bool,
    pub(crate) data_language: usize,
    pub(crate) data_step: crate::input::DataStep,
    pub(crate) uninstall_prompt: bool,
    /// A modal drawn by the caller (clash, downloads) owns the buttons: no footer hints.
    pub(crate) other_modal: bool,
    pub(crate) report_notice: Option<&'a str>,
    pub(crate) apps: &'a [crate::data::AppEntry],
    pub(crate) dep_job: Option<(&'a str, &'a crate::install::Progress)>,
    /// Ids waiting in the install queue.
    pub(crate) queued: Vec<&'a str>,
    pub(crate) detail_focus: DetailFocus,
    pub(crate) verified_tab: bool,
    pub(crate) report_modal: Option<usize>,
    pub(crate) report_choice: usize,
    pub(crate) verify_modal: Option<&'a crate::app::VerifyDraft>,
    pub(crate) dimmed: bool,
}

pub(crate) fn detail_screen(ctx: &egui::Context, view: DetailScreen<'_>) -> Vec<AppCommand> {
    let DetailScreen {
        icons, installed, lang, entry, install, install_modal, cancel_armed, scroll_delta, comments,
        comments_loaded, verification, comment_entry_requested, lightbox, data_prompt, data_language,
        data_step, uninstall_prompt, other_modal, report_notice, apps, dep_job, queued, detail_focus, verified_tab,
        report_modal, report_choice, verify_modal, dimmed,
    } = view;
    let mut commands = Vec::new();
    let state = installed.state(entry);
    egui::TopBottomPanel::top("detail_header")
        .exact_height(46.0)
        .frame(
            egui::Frame::NONE
                .fill(glass(pal().bg_header))
                .inner_margin(egui::vec2(SCREEN_MARGIN, 8.0)),
        )
        .show(ctx, |ui| {
            ui.horizontal(|ui| {
                // An install never pins the page: it keeps running (and others queue) while the user browses.
                if back_button(ui, lang.back()) {
                    commands.push(AppCommand::BackToCatalog);
                }
            });
        });
    let cancellable = install.is_some_and(|job| job.is_cancellable());
    let primary = detail_actions::primary(entry, state);
    let failed = install.is_some_and(|job| matches!(job, crate::install::Progress::Failed(_)));
    if other_modal {
    } else if install_modal && cancellable {
        // ○ leaves (the install keeps going); □ cancels it on the second press.
        let cancel = if cancel_armed { lang.cancel_confirm() } else { lang.cancel_btn() };
        // same words as the modal's own buttons
        let keep = lang.tr("install-keep-browsing");
        let hints = [(Glyph::Circle, keep.as_str()), (Glyph::Square, cancel)];
        commands.extend(button_hints(ctx, lang, &hints, None));
    } else if install.is_some() {
        let mut hints = vec![(Glyph::Circle, lang.btn_back())];
        if failed {
            hints.push((Glyph::Square, lang.report_btn()));
        }
        commands.extend(button_hints(
            ctx,
            lang,
            &hints,
            Some(status_note(installed, icons)),
        ));
    } else if uninstall_prompt {
        let hints = [
            (Glyph::Cross, lang.uninstall_btn()),
            (Glyph::Circle, lang.cancel_btn()),
        ];
        commands.extend(button_hints(ctx, lang, &hints, None));
    } else if data_prompt || report_modal.is_some() || verify_modal.is_some() {
        // past the first data screen ○ steps back a screen instead of cancelling
        let back = if data_prompt && data_step != crate::input::DataStep::Choice { lang.btn_back() } else { lang.cancel_btn() };
        let hints = [
            (Glyph::Cross, lang.btn_choose()),
            (Glyph::Circle, back),
        ];
        commands.extend(button_hints(ctx, lang, &hints, None));
    } else if lightbox.is_some() {
        let browse = lang.tr("lightbox-browse");
        let hints = [(Glyph::Circle, lang.btn_back()), (Glyph::Shoulders, browse.as_str())];
        commands.extend(button_hints(ctx, lang, &hints, None));
    } else {
        let mut hints = vec![(Glyph::Circle, lang.btn_back())];
        match detail_focus {
            DetailFocus::Author => {
                hints.push((Glyph::Cross, lang.see_all()));
            }
            DetailFocus::Screenshots => {
                hints.push((Glyph::Cross, lang.btn_open()));
            }
            DetailFocus::Requirements => {
                hints.push((Glyph::Cross, lang.get_btn()));
            }
            DetailFocus::Like
            | DetailFocus::Report
            | DetailFocus::Comment
            | DetailFocus::Verify
            | DetailFocus::Rating(_)
            | DetailFocus::CommentTab => {
                hints.push((Glyph::Cross, lang.btn_choose()));
            }
            DetailFocus::CommentReply(_) => {
                hints.push((Glyph::Cross, lang.reply_comment()));
            }
            DetailFocus::Primary => {
                hints.push((Glyph::Cross, action_label(lang, primary)));
                if let Some(action) = detail_actions::secondary(entry, state) {
                    hints.push((Glyph::Triangle, action_label(lang, action)));
                }
                if let Some(action) = detail_actions::tertiary(entry, state) {
                    hints.push((Glyph::Square, action_label(lang, action)));
                }
            }
        }
        let report = lang.tr("bugreport-btn");
        hints.push((Glyph::Select, report.as_str()));
        commands.extend(button_hints(
            ctx,
            lang,
            &hints,
            Some(status_note(installed, icons)),
        ));
    }

    if data_prompt {
        data_prompt_modal(ctx, entry, data_language, data_step, lang, &mut commands);
    }

    if let Some(focus) = report_modal {
        report_modal_ui(ctx, lang, focus, report_choice, &mut commands);
    }
    if let Some(draft) = verify_modal {
        verify_modal_ui(ctx, lang, draft, &mut commands);
    }

    if uninstall_prompt {
        paint_modal_scrim(ctx);
        egui::Area::new(egui::Id::new("uninstall_prompt"))
            .anchor(egui::Align2::CENTER_CENTER, modal_center_offset(ctx) + crate::app::ui::theme::rise(ctx, egui::Id::new("uninstall_prompt")))
            .order(egui::Order::Foreground)
            .show(ctx, |ui| {
                egui::Frame::window(&ctx.style())
                    .fill(glass_modal(pal().bg_card))
                    .stroke(egui::Stroke::new(
                        1.5_f32,
                        pal().danger,
                    ))
                    .corner_radius(RADIUS_LG)
                    .inner_margin(egui::vec2(24.0, 18.0))
                    .show(ui, |ui| {
                        ui.set_width(340.0);
                        ui.vertical_centered(|ui| {
                            ui.label(
                                egui::RichText::new(lang.uninstall_title(&entry.name))
                                    .size(FONT_LARGE)
                                    .strong()
                                    .color(pal().text),
                            );
                            ui.add_space(10.0);
                            ui.label(
                                egui::RichText::new(lang.uninstall_body())
                                    .size(FONT_BODY)
                                    .color(pal().text_dim),
                            );
                            ui.add_space(18.0);
                            crate::app::ui::widgets::centered_row(ui, |ui| {
                                if prompt_chip(ui, Glyph::Cross, lang.uninstall_btn(), true) {
                                    commands.push(AppCommand::ConfirmUninstall);
                                }
                                ui.add_space(10.0);
                                if prompt_chip(ui, Glyph::Circle, lang.cancel_btn(), false) {
                                    commands.push(AppCommand::CancelUninstall);
                                }
                            });
                        });
                    });
            });
    }

    if let Some(shot_idx) = lightbox {
        if let Some(url) = entry.screenshot_urls.get(shot_idx) {
            egui::Area::new(egui::Id::new("screenshot_lightbox"))
                .anchor(egui::Align2::CENTER_CENTER, egui::vec2(0.0, 0.0))
                .order(egui::Order::Foreground)
                .show(ctx, |ui| {
                    let screen = ui.ctx().screen_rect();
                    let (bg, bg_resp) = ui.allocate_exact_size(screen.size(), egui::Sense::click());
                    ui.painter()
                        .rect_filled(bg, 0.0, egui::Color32::from_black_alpha(200));
                    if bg_resp.clicked() {
                        commands.push(AppCommand::CloseScreenshot);
                    }
                    let frame = egui::Rect::from_center_size(
                        detail_content_center(ui.ctx()),
                        egui::vec2(720.0, 405.0),
                    );
                    ui.allocate_new_ui(egui::UiBuilder::new().max_rect(frame), |ui| {
                        let (rect, _) = ui.allocate_exact_size(frame.size(), egui::Sense::hover());
                        draw_screenshot(ui, icons, rect, url, entry.category, true, lang);
                    });
                    let total = entry.screenshot_urls.len();
                    if total > 1 {
                        ui.painter().text(
                            egui::pos2(screen.center().x, frame.bottom() + 16.0),
                            egui::Align2::CENTER_CENTER,
                            format!("{} / {total}", shot_idx + 1),
                            font(FONT_BODY),
                            pal().text_dim,
                        );
                        for (step, label, x) in [
                            (-1, "<", screen.center().x - 400.0),
                            (1, ">", screen.center().x + 400.0),
                        ] {
                            let rect = egui::Rect::from_center_size(
                                egui::pos2(x, screen.center().y),
                                egui::vec2(40.0, 60.0),
                            );
                            let response = ui.interact(
                                rect,
                                egui::Id::new(("shot_step", step)),
                                egui::Sense::click(),
                            );
                            ui.painter().rect_filled(
                                rect,
                                RADIUS_MD,
                                if response.hovered() {
                                    pal().bg_card_hover
                                } else {
                                    pal().bg_card
                                },
                            );
                            ui.painter().text(
                                rect.center(),
                                egui::Align2::CENTER_CENTER,
                                label,
                                font(FONT_HEADLINE),
                                pal().text,
                            );
                            if response.clicked() {
                                commands.push(AppCommand::ScreenshotStep(step));
                            }
                        }
                    }
                    ui.allocate_new_ui(
                        egui::UiBuilder::new().max_rect(egui::Rect::from_min_size(
                            egui::pos2(screen.right() - 120.0, screen.top() + 16.0),
                            egui::vec2(100.0, 36.0),
                        )),
                        |ui| {
                            if back_button(ui, lang.back()) {
                                commands.push(AppCommand::CloseScreenshot);
                            }
                        },
                    );
                });
        }
    }

    if let Some(job) = install.filter(|_| install_modal) {
        install_progress_modal_opt(ctx, lang, &entry.name, job, cancellable, cancel_armed, dimmed, true, &mut commands);
    }

    egui::CentralPanel::default()
        .frame(egui::Frame::NONE.inner_margin(SCREEN_MARGIN))
        .show(ctx, |ui| {
            if paint_hero(ui, icons, entry, scroll_delta) {
                ui.ctx()
                    .request_repaint_after(std::time::Duration::from_millis(200));
            }
            // Stop short of the hint bar so the last visible card is not cut flush against it.
            let scroll_h = (ui.available_height() - 12.0).max(80.0);
            let viewport_w = ui.available_width();
            let enter_t = detail_enter_t(ui.ctx(), egui::Id::new(("detail_enter", entry.id.as_str())));
            // Drawing with an offset past the end shows one frame of empty space, so clamp to last frame's limit first.
            let max_id = egui::Id::new(("detail_max_scroll", entry.id.as_str()));
            let known_max = ui.ctx().data(|d| d.get_temp::<f32>(max_id));
            let scroll_offset = known_max.map_or(scroll_delta, |max| scroll_delta.min(max));
            let scroll_output = egui::ScrollArea::vertical()
                .id_salt(&entry.id)
                .auto_shrink([false, false])
                .max_height(scroll_h)
                .vertical_scroll_offset(scroll_offset)
                .show(ui, |ui| {
                    ui.set_max_width(viewport_w);
                    ui.multiply_opacity(enter_t);
                    // title and buttons rise into place as the page fades in
                    if !crate::app::ui::theme::reduce_motion() {
                        ui.add_space((1.0 - enter_t) * 16.0);
                    }
                    if entry.platform == Platform::Theme || entry.source_catalog == "roms" {
                        theme_detail(ui, icons, lang, entry, state, install, install_modal, viewport_w, apps, dep_job, &queued, detail_focus, &mut commands);
                        return;
                    }
                    let gap = 18.0;
                    let col_w = ((viewport_w - gap) / 2.0).floor();
                    ui.horizontal_top(|ui| {
                        ui.allocate_ui_with_layout(
                            egui::vec2(col_w, 0.0),
                            egui::Layout::top_down(egui::Align::Min),
                            |ui| {
                                ui.set_max_width(col_w);
                                left_column(
                                    ui,
                                    icons,
                                    installed,
                                    lang,
                                    entry,
                                    state,
                                    install,
                                    install_modal,
                                    report_notice,
                                    detail_focus,
                                    verification,
                                    &mut commands,
                                );
                            },
                        );
                        ui.add_space(gap);
                        ui.allocate_ui_with_layout(
                            egui::vec2(col_w, 0.0),
                            egui::Layout::top_down(egui::Align::Min),
                            |ui| {
                                ui.set_max_width(col_w);
                                right_column(
                                    ui,
                                    icons,
                                    lang,
                                    entry,
                                    state,
                                    apps,
                                    dep_job,
                                    &queued,
                                    detail_focus,
                                    &mut commands,
                                );
                            },
                        );
                    });
                    ui.add_space(20.0);
                    // With screenshots, full width: no blank column beside a long description.
                    if !entry.screenshot_urls.is_empty() {
                        about_block(ui, lang, entry);
                    }
                    if !entry.changelog.trim().is_empty() {
                        ui.add_space(16.0);
                        egui::Frame::NONE
                            .fill(glass(pal().bg_card))
                            .corner_radius(CARD_RADIUS)
                            .stroke(egui::Stroke::new(1.0_f32, pal().accent_soft.gamma_multiply(0.45)))
                            .inner_margin(14.0)
                            .show(ui, |ui| {
                                section_label(ui, lang.changelog());
                                ui.add_space(6.0);
                                ui.label(
                                    egui::RichText::new(entry.changelog.trim())
                                        .size(FONT_BODY)
                                        .color(pal().text),
                                );
                            });
                        ui.add_space(16.0);
                    }
                    if crate::install::installs_through_app(entry) {
                        text_panel(ui, &lang.tr("plugin-installer-note"), pal().warning);
                        ui.add_space(22.0);
                    } else if crate::install::manual_only(entry) {
                        text_panel(ui, &lang.tr("plugin-manual-download-note"), pal().warning);
                        ui.add_space(22.0);
                    } else if entry.platform == Platform::Plugin {
                        text_panel(ui, lang.plugin_manual_note(), pal().warning);
                        ui.add_space(22.0);
                    }
                    if !entry.overview.is_empty() {
                        section_label(ui, lang.overview());
                        ui.add_space(8.0);
                        for (key, value) in &entry.overview {
                            info_row(ui, key, value);
                        }
                        ui.add_space(22.0);
                    }
                    section_label(ui, lang.technical_info());
                    ui.add_space(8.0);
                    info_row(
                        ui,
                        lang.installed_version(),
                        match state {
                            InstallState::Absent => "-",
                            InstallState::Installed => lang.installed(),
                            InstallState::Outdated => lang.update_available(),
                        },
                    );
                    info_row(ui, lang.version(), &entry.version);
                    info_row(ui, lang.size(), &entry.size_label());
                    if entry.data_size_bytes > 0 {
                        info_row(ui, lang.needs_game_data(), &entry.data_size_label());
                    }
                    info_row(ui, lang.downloads(), &entry.downloads.to_string());
                    info_row(ui, lang.rating(), &format!("{:.1} / 5", entry.rating));
                    info_row(ui, lang.updated(), &entry.updated_at);
                    if !entry.titleid.is_empty() {
                        info_row(ui, &lang.tr("detail-title-id"), &entry.titleid);
                    }
                    if let Some(page) = &entry.release_page {
                        info_row(ui, lang.release_page(), page);
                    }
                    ui.add_space(22.0);
                    section_label(ui, lang.community());
                    ui.add_space(8.0);
                    let focused_star = match detail_focus {
                        DetailFocus::Rating(star) => Some(star),
                        _ => None,
                    };
                    let rating = ui.horizontal(|ui| {
                        ui.label(
                            egui::RichText::new(lang.your_rating())
                                .size(FONT_BODY)
                                .color(pal().text_dim),
                        );
                        ui.add_space(8.0);
                        if let Some(score) = tappable_stars(ui, entry.user_rating, focused_star) {
                            commands.push(AppCommand::RateCurrent(score));
                        }
                    });
                    // Scroll offset from which the rating row is fully on screen.
                    let rating_at = (rating.response.rect.bottom() - ui.min_rect().top() + 8.0 - scroll_h).max(0.0);
                    commands.push(AppCommand::SetDetailRatingAt(rating_at));
                    info_row(ui, lang.ratings_count(), &entry.ratings_count.to_string());
                    ui.add_space(16.0);
                    ui.horizontal(|ui| {
                        ui.label(
                            egui::RichText::new(format!(
                                "{} ({})",
                                lang.comments(),
                                entry.comments_count
                            ))
                            .size(FONT_BODY)
                            .strong()
                            .color(pal().text),
                        );
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if !comment_entry_requested
                                && ui
                                    .add(
                                        egui::Button::new(
                                            egui::RichText::new(lang.add_comment())
                                                .size(FONT_SMALL)
                                                .color(pal().accent_soft),
                                        )
                                        .frame(false),
                                    )
                                    .clicked()
                            {
                                commands.push(AppCommand::RequestCommentEntry);
                            }
                        });
                    });
                    ui.add_space(8.0);
                    let tab_resp = ui.horizontal(|ui| {
                        if pill_button(ui, lang.tab_community(), !verified_tab) {
                            commands.push(AppCommand::SetCommentTab(false));
                        }
                        if pill_button(ui, lang.tab_verified(), verified_tab) {
                            commands.push(AppCommand::SetCommentTab(true));
                        }
                    });
                    if detail_focus == DetailFocus::CommentTab {
                        ui.painter().rect_stroke(
                            tab_resp.response.rect.expand(3.0),
                            RADIUS_MD,
                            egui::Stroke::new(FOCUS_STROKE, pal().focus),
                            egui::StrokeKind::Outside,
                        );
                        crate::app::ui::widgets::scroll_on_focus_arrival(ui, &tab_resp.response);
                    }
                    ui.add_space(8.0);
                    if verified_tab {
                        egui::Frame::NONE
                            .fill(glass(pal().bg_header))
                            .corner_radius(RADIUS_MD)
                            .stroke(egui::Stroke::new(1.0_f32, pal().glass_edge))
                            .inner_margin(12.0)
                            .show(ui, |ui| {
                                ui.set_width(ui.available_width());
                                if let Some(v) = verification {
                                    ui.horizontal(|ui| {
                                        ui.label(
                                            egui::RichText::new(if v.count > 0 { format!("{:.0}", v.average_score) } else { "-".to_owned() })
                                                .size(FONT_TITLE)
                                                .strong()
                                                .color(pal().text),
                                        );
                                        ui.vertical(|ui| {
                                            ui.label(egui::RichText::new(format!("{} /100", lang.game_score())).size(FONT_SMALL).color(pal().text_faint));
                                            ui.label(
                                                egui::RichText::new(format!(
                                                    "{} {}  |  {} {}/{}  |  {} {}/{}",
                                                    v.count,
                                                    lang.verifiers_count(),
                                                    lang.verify_installs(),
                                                    v.installs_ok_count,
                                                    v.count,
                                                    lang.verify_works(),
                                                    v.works_ok_count,
                                                    v.count,
                                                ))
                                                .size(FONT_SMALL)
                                                .color(pal().text),
                                            );
                                        });
                                    });
                                }
                                // Only a logged-in verifier sees the form; the server enforces the role again.
                                if verification.is_some_and(|v| v.can_verify) || crate::data::auth::is_verifier() {
                                    ui.add_space(8.0);
                                    ui.horizontal(|ui| {
                                        if let Some(m) = verification.and_then(|v| v.mine.as_ref()) {
                                            ui.label(
                                                egui::RichText::new(format!("{}: {}/100", lang.verify_yours(), m.score))
                                                    .size(FONT_SMALL)
                                                    .color(pal().text_dim),
                                            );
                                        }
                                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                            if pill_button(ui, lang.verify_add(), true) {
                                                commands.push(AppCommand::OpenVerifyModal);
                                            }
                                        });
                                    });
                                }
                            });
                        ui.add_space(8.0);
                    }
                    if !comments_loaded {
                        ui.label(
                            egui::RichText::new(lang.loading_comments())
                                .size(FONT_SMALL)
                                .color(pal().text_faint),
                        );
                    } else if comments.is_empty() && !verified_tab {
                        ui.label(
                            egui::RichText::new(lang.no_comments_yet())
                                .size(FONT_SMALL)
                                .color(pal().text_faint),
                        );
                    } else {
                        // Two levels: top-level comments, each followed by its replies (server order, newest first).
                        let mut rows: Vec<(&crate::data::api::Comment, bool)> = Vec::new();
                        for top in comments.iter().filter(|c| c.parent_id.is_none() && c.verified == verified_tab) {
                            rows.push((top, false));
                            rows.extend(
                                comments
                                    .iter()
                                    .rev()
                                    .filter(|c| !top.id.is_empty() && c.parent_id.as_deref() == Some(top.id.as_str()))
                                    .map(|c| (c, true)),
                            );
                        }
                        if rows.is_empty() {
                            ui.label(
                                egui::RichText::new(if verified_tab { lang.no_verified_comments() } else { lang.no_comments_yet() })
                                    .size(FONT_SMALL)
                                    .color(pal().text_faint),
                            );
                        }
                        // Thread line: from the parent's avatar down and into each reply's avatar.
                        let mut parent_anchor: Option<egui::Pos2> = None;
                        const AVATARS: [egui::Color32; 6] = [
                            egui::Color32::from_rgb(59, 130, 246),
                            egui::Color32::from_rgb(168, 85, 247),
                            egui::Color32::from_rgb(236, 72, 153),
                            egui::Color32::from_rgb(249, 115, 22),
                            egui::Color32::from_rgb(20, 184, 166),
                            egui::Color32::from_rgb(234, 179, 8),
                        ];
                        let mut reply_idx = 0usize;
                        for (comment, is_reply) in rows {
                            let this_reply_idx = if !is_reply && !comment.id.is_empty() {
                                let i = reply_idx;
                                reply_idx += 1;
                                Some(i)
                            } else {
                                None
                            };
                            let avatar = if is_reply { 30.0 } else { 36.0 };
                            let hue = AVATARS[comment.author_name.bytes().fold(0usize, |a, b| a.wrapping_add(b as usize)) % AVATARS.len()];
                            ui.horizontal_top(|ui| {
                                ui.spacing_mut().item_spacing.x = 10.0;
                                if is_reply {
                                    ui.add_space(46.0);
                                }
                                let (rect, _) = ui.allocate_exact_size(egui::vec2(avatar, avatar), egui::Sense::hover());
                                ui.painter().circle_filled(rect.center(), avatar / 2.0, hue);
                                ui.painter().text(
                                    rect.center(),
                                    egui::Align2::CENTER_CENTER,
                                    comment.author_name.chars().next().map(|c| c.to_uppercase().to_string()).unwrap_or_default(),
                                    font(avatar * 0.5),
                                    egui::Color32::WHITE,
                                );
                                if is_reply {
                                    if let Some(from) = parent_anchor {
                                        let end = egui::pos2(rect.left() - 2.0, rect.center().y);
                                        let r = 10.0;
                                        let stroke = egui::Stroke::new(1.5_f32, pal().glass_edge);
                                        let corner = egui::pos2(from.x, end.y);
                                        ui.painter().line_segment([from, egui::pos2(from.x, end.y - r)], stroke);
                                        ui.painter().line_segment([egui::pos2(corner.x + r, end.y), end], stroke);
                                        ui.painter().line_segment([egui::pos2(from.x, end.y - r), egui::pos2(corner.x + r, end.y)], stroke);
                                    }
                                } else {
                                    parent_anchor = Some(egui::pos2(rect.center().x, rect.bottom() + 2.0));
                                }
                                ui.vertical(|ui| {
                                    egui::Frame::NONE
                                        .fill(glass(pal().bg_header))
                                        .corner_radius(16.0)
                                        .inner_margin(egui::Margin::symmetric(14, 8))
                                        .show(ui, |ui| {
                                            ui.set_width((ui.available_width() - 4.0).max(80.0));
                                            ui.horizontal(|ui| {
                                                ui.label(
                                                    egui::RichText::new(&comment.author_name)
                                                        .size(FONT_BODY)
                                                        .strong()
                                                        .color(pal().text),
                                                );
                                                if let Some(secs) = crate::data::api::age_secs(&comment.created_at) {
                                                    let ago = if secs < 60 {
                                                        lang.ago_now().to_owned()
                                                    } else if secs < 3600 {
                                                        lang.ago_min().replace("%n", &(secs / 60).to_string())
                                                    } else if secs < 86400 {
                                                        lang.ago_hour().replace("%n", &(secs / 3600).to_string())
                                                    } else {
                                                        lang.ago_day().replace("%n", &(secs / 86400).to_string())
                                                    };
                                                    ui.label(egui::RichText::new(ago).size(FONT_SMALL).color(pal().text_faint));
                                                }
                                            });
                                            ui.label(egui::RichText::new(&comment.content).size(FONT_BODY).color(pal().text));
                                            // Replies of replies are rejected by the server; an id-less comment is not posted yet.
                                            if !is_reply && !comment.id.is_empty() && !comment_entry_requested {
                                                ui.add_space(4.0);
                                                let reply_focused = this_reply_idx
                                                    .is_some_and(|i| detail_focus == DetailFocus::CommentReply(i));
                                                let resp = ui.add(
                                                    egui::Button::new(
                                                        egui::RichText::new(lang.reply_comment()).size(FONT_SMALL).color(pal().accent_soft),
                                                    )
                                                    .fill(egui::Color32::TRANSPARENT)
                                                    .stroke(egui::Stroke::new(
                                                        if reply_focused { FOCUS_STROKE } else { 1.0_f32 },
                                                        if reply_focused { pal().focus } else { pal().accent_soft },
                                                    ))
                                                    .corner_radius(14.0),
                                                );
                                                if reply_focused {
                                                    crate::app::ui::widgets::scroll_on_focus_arrival(ui, &resp);
                                                }
                                                if resp.clicked() {
                                                    commands.push(AppCommand::RequestCommentReply(comment.id.clone()));
                                                }
                                            }
                                        });
                                });
                            });
                            ui.add_space(8.0);
                        }
                    }
                    ui.add_space(20.0);
                });
            // A finger drag (or scroll-to-focus) moved the page: keep it, or the next frame snaps back.
            if (scroll_output.state.offset.y - scroll_offset).abs() > 0.5 {
                commands.push(AppCommand::SetDetailScroll(scroll_output.state.offset.y));
            }
            // egui clamps what it draws; hand the real limit back so the stored offset cannot run past the content.
            let max_scroll = (scroll_output.content_size.y - scroll_output.inner_rect.height()).max(0.0);
            ui.ctx().data_mut(|d| d.insert_temp(max_id, max_scroll));
            commands.push(AppCommand::SetDetailMaxScroll(max_scroll));
            if scroll_delta > max_scroll + 0.5 {
                commands.push(AppCommand::SetDetailScroll(max_scroll));
            }
            fade_into_footer(ui, scroll_output.inner_rect);
        });
    commands
}

/// Lets the scrolling content dissolve into the hint bar instead of being cut
/// flush against it: a short gradient over the last rows, then solid bar colour
/// down to the bar itself.
const REPORT_BTN_H: f32 = 34.0;

/// Fills the rect: blue and checked when `checked`, an outline otherwise; `focused` adds the gamepad ring.
fn report_button(ui: &mut egui::Ui, size: egui::Vec2, label: &str, checked: bool, focused: bool, filled: bool) -> bool {
    let (rect, response) = ui.allocate_exact_size(size, egui::Sense::click());
    let lit = checked || filled;
    let fill = if lit {
        pal().accent
    } else if response.hovered() {
        pal().bg_card_hover
    } else {
        pal().bg_deep
    };
    ui.painter().rect_filled(rect, RADIUS_XS, fill);
    if !lit {
        ui.painter()
            .rect_stroke(rect, RADIUS_XS, egui::Stroke::new(1.0_f32, pal().separator), egui::StrokeKind::Inside);
    }
    if focused {
        ui.painter().rect_stroke(
            rect.expand(1.5),
            RADIUS_XS,
            egui::Stroke::new(FOCUS_STROKE, pal().focus),
            egui::StrokeKind::Outside,
        );
    }
    let color = if lit { egui::Color32::WHITE } else { pal().text };
    let galley = ui.fonts(|f| f.layout_no_wrap(label.to_owned(), font(FONT_BODY), color));
    let icon = 16.0;
    let gap = if checked { icon + 8.0 } else { 0.0 };
    let start = rect.center().x - (galley.size().x + gap) / 2.0;
    if checked {
        let icon_rect = egui::Rect::from_min_size(
            egui::pos2(start, rect.center().y - icon / 2.0),
            egui::vec2(icon, icon),
        );
        crate::app::ui::chrome_icons::paint(ui, crate::app::ui::chrome_icons::ChromeIcon::Check, icon_rect, color);
    }
    ui.painter()
        .galley(egui::pos2(start + gap, rect.center().y - galley.size().y / 2.0), galley, color);
    response.clicked()
}

/// Two-column category picker; Submit then asks for the message.
fn report_modal_ui(ctx: &egui::Context, lang: Language, focus: usize, choice: usize, commands: &mut Vec<AppCommand>) {
    let categories = crate::data::api::REPORT_CATEGORIES;
    let (cancel, submit) = (categories.len(), categories.len() + 1);
    paint_modal_scrim(ctx);
    egui::Area::new(egui::Id::new("report_prompt"))
        .anchor(egui::Align2::CENTER_CENTER, modal_center_offset(ctx) + crate::app::ui::theme::rise(ctx, egui::Id::new("report_prompt")))
        .order(egui::Order::Foreground)
        .show(ctx, |ui| {
            egui::Frame::window(&ctx.style())
                .fill(glass_modal(pal().bg_card))
                .stroke(egui::Stroke::new(1.5_f32, pal().accent_soft))
                .corner_radius(RADIUS_LG)
                .inner_margin(egui::vec2(20.0, 14.0))
                .show(ui, |ui| {
                    let col_w = 200.0;
                    ui.set_width(col_w * 2.0 + 8.0);
                    ui.vertical_centered(|ui| {
                        ui.horizontal(|ui| {
                            let title = lang.tr("bugreport-title");
                            let galley = ui.fonts(|f| f.layout_no_wrap(title.clone(), font(FONT_LARGE), pal().text));
                            let icon = 20.0;
                            ui.add_space((ui.available_width() - galley.size().x - icon - 8.0) / 2.0);
                            let (icon_rect, _) = ui.allocate_exact_size(egui::vec2(icon, icon), egui::Sense::hover());
                            crate::app::ui::chrome_icons::paint(
                                ui,
                                crate::app::ui::chrome_icons::ChromeIcon::Alert,
                                icon_rect,
                                pal().text,
                            );
                            ui.label(egui::RichText::new(title).size(FONT_LARGE).strong().color(pal().text));
                        });
                        ui.label(
                            egui::RichText::new(lang.tr("bugreport-hint"))
                                .size(FONT_SMALL)
                                .color(pal().text_dim),
                        );
                    });
                    ui.add_space(12.0);
                    let per_column = categories.len().div_ceil(2);
                    ui.horizontal_top(|ui| {
                        ui.spacing_mut().item_spacing = egui::vec2(8.0, 8.0);
                        for column in 0..2 {
                            ui.vertical(|ui| {
                                ui.spacing_mut().item_spacing.y = 8.0;
                                for (i, (code, _)) in categories.iter().enumerate().skip(column * per_column).take(per_column) {
                                    // the English label stays the server copy; the button shows the translation
                                    let label = lang.tr(&format!("report-cat-{code}"));
                                    if report_button(ui, egui::vec2(col_w, REPORT_BTN_H), &label, i == choice, i == focus, false) {
                                        commands.push(AppCommand::ReportPick(i));
                                    }
                                }
                            });
                        }
                    });
                    ui.add_space(12.0);
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 8.0;
                        ui.add_space(ui.available_width() - 2.0 * 112.0 - 8.0);
                        if report_button(ui, egui::vec2(112.0, REPORT_BTN_H), &lang.cancel_btn().to_uppercase(), false, focus == cancel, false) {
                            commands.push(AppCommand::CloseReport);
                        }
                        if report_button(ui, egui::vec2(112.0, REPORT_BTN_H), &lang.tr("bugreport-submit"), false, focus == submit, true) {
                            commands.push(AppCommand::ReportSubmit);
                        }
                    });
                });
        });
}

/// Field button: caption on the left, current value (or a placeholder) filling the rest.
fn verify_field(ui: &mut egui::Ui, caption: &str, value: &str, focused: bool) -> bool {
    let size = egui::vec2(ui.available_width(), 38.0);
    let (rect, response) = ui.allocate_exact_size(size, egui::Sense::click());
    let fill = if response.hovered() { pal().bg_card_hover } else { pal().bg_deep };
    ui.painter().rect_filled(rect, RADIUS_MD, fill);
    let edge = if focused { pal().focus } else { pal().glass_edge };
    ui.painter().rect_stroke(rect, RADIUS_MD, egui::Stroke::new(if focused { FOCUS_STROKE } else { 1.0 }, edge), egui::StrokeKind::Inside);
    ui.painter().text(rect.left_center() + egui::vec2(12.0, 0.0), egui::Align2::LEFT_CENTER, caption, font(FONT_SMALL), pal().text_faint);
    let shown = if value.is_empty() { "-" } else { value };
    let clipped: String = shown.chars().take(28).collect();
    ui.painter().text(rect.right_center() - egui::vec2(12.0, 0.0), egui::Align2::RIGHT_CENTER, clipped, font(FONT_BODY), pal().text);
    response.clicked()
}

/// Verifier modal: score typed as a whole number, installs/works toggles, optional comment.
/// Rows match `App::handle_verify_modal`: 0 score, 1 note, 2 installs, 3 works, 4 cancel, 5 submit.
fn verify_modal_ui(ctx: &egui::Context, lang: Language, draft: &crate::app::VerifyDraft, commands: &mut Vec<AppCommand>) {
    paint_modal_scrim(ctx);
    egui::Area::new(egui::Id::new("verify_modal"))
        .order(egui::Order::Foreground)
        .anchor(egui::Align2::CENTER_CENTER, crate::app::ui::theme::rise(ctx, egui::Id::new("verify_modal")))
        .show(ctx, |ui| {
            egui::Frame::window(&ctx.style())
                .fill(glass_modal(pal().bg_card))
                .stroke(egui::Stroke::new(1.5_f32, pal().accent_soft))
                .corner_radius(RADIUS_LG)
                .inner_margin(egui::vec2(20.0, 14.0))
                .show(ui, |ui| {
                    ui.set_width(420.0);
                    ui.vertical_centered(|ui| {
                        ui.label(egui::RichText::new(lang.verify_add()).size(FONT_LARGE).strong().color(pal().text));
                    });
                    ui.add_space(10.0);
                    ui.spacing_mut().item_spacing.y = 8.0;
                    if verify_field(ui, lang.verify_score_field(), &draft.score, draft.focus == 0) {
                        commands.push(AppCommand::VerifyActivate(0));
                    }
                    if verify_field(ui, lang.verify_note_field(), &draft.note, draft.focus == 1) {
                        commands.push(AppCommand::VerifyActivate(1));
                    }
                    ui.horizontal(|ui| {
                        let half = (ui.available_width() - 8.0) / 2.0;
                        if report_button(ui, egui::vec2(half, REPORT_BTN_H), lang.verify_installs(), draft.installs, draft.focus == 2, false) {
                            commands.push(AppCommand::VerifyActivate(2));
                        }
                        if report_button(ui, egui::vec2(half, REPORT_BTN_H), lang.verify_works(), draft.works, draft.focus == 3, false) {
                            commands.push(AppCommand::VerifyActivate(3));
                        }
                    });
                    ui.add_space(4.0);
                    ui.horizontal(|ui| {
                        ui.add_space(ui.available_width() - 2.0 * 112.0 - 8.0);
                        if report_button(ui, egui::vec2(112.0, REPORT_BTN_H), &lang.cancel_btn().to_uppercase(), false, draft.focus == 4, false) {
                            commands.push(AppCommand::VerifyActivate(4));
                        }
                        if report_button(ui, egui::vec2(112.0, REPORT_BTN_H), &lang.verify_submit().to_uppercase(), false, draft.focus == 5, true) {
                            commands.push(AppCommand::VerifyActivate(5));
                        }
                    });
                });
        });
}

fn fade_into_footer(ui: &egui::Ui, viewport: egui::Rect) {
    const FADE_H: f32 = 26.0;
    let bar = pal().bg_header;
    let clear = egui::Color32::from_rgba_unmultiplied(bar.r(), bar.g(), bar.b(), 0);
    let left = viewport.left() - SCREEN_MARGIN;
    let right = viewport.right() + SCREEN_MARGIN;
    let top = viewport.bottom() - FADE_H;
    let mut mesh = egui::Mesh::default();
    let base = mesh.vertices.len() as u32;
    mesh.colored_vertex(egui::pos2(left, top), clear);
    mesh.colored_vertex(egui::pos2(right, top), clear);
    mesh.colored_vertex(egui::pos2(right, viewport.bottom()), bar);
    mesh.colored_vertex(egui::pos2(left, viewport.bottom()), bar);
    mesh.add_triangle(base, base + 1, base + 2);
    mesh.add_triangle(base, base + 2, base + 3);
    ui.painter().add(egui::Shape::mesh(mesh));
    let below = egui::Rect::from_min_max(
        egui::pos2(left, viewport.bottom()),
        egui::pos2(right, ui.max_rect().bottom() + SCREEN_MARGIN),
    );
    ui.painter().rect_filled(below, 0.0, bar);
}

fn detail_content_center(ctx: &egui::Context) -> egui::Pos2 {
    let screen = ctx.screen_rect();
    egui::Rect::from_min_max(
        egui::pos2(screen.left(), screen.top() + 46.0),
        egui::pos2(screen.right(), screen.bottom() - HINT_BAR_HEIGHT),
    )
    .center()
}

/// Offset so `Align2::CENTER_CENTER` lands on the content area (not under header/hint bar).
fn modal_center_offset(ctx: &egui::Context) -> egui::Vec2 {
    detail_content_center(ctx) - ctx.screen_rect().center()
}

fn paint_modal_scrim(ctx: &egui::Context) {
    // Middle, not Foreground: a clickable Foreground area is raised on press and would end up over its own dialog.
    egui::Area::new(egui::Id::new("modal_scrim"))
        .fixed_pos(egui::Pos2::ZERO)
        .order(egui::Order::Middle)
        .show(ctx, |ui| {
            let screen = ui.ctx().screen_rect();
            let (bg, _) = ui.allocate_exact_size(screen.size(), egui::Sense::click());
            paint_frosted(ui.painter(), bg, 0.0, 150);
        });
}

pub(crate) fn install_progress_modal_opt(
    ctx: &egui::Context,
    lang: Language,
    title: &str,
    job: &crate::install::Progress,
    cancellable: bool,
    cancel_armed: bool,
    dimmed: bool,
    // a game's page (not the store's own update): the user may leave while it installs
    can_leave: bool,
    commands: &mut Vec<AppCommand>,
) {
    let finished = job.is_finished();
    if dimmed && !finished {
        return; // the OLED saver covers every screen (ui::build_ui)
    }
    paint_modal_scrim(ctx);

    egui::Area::new(egui::Id::new("install_progress_modal"))
        .anchor(egui::Align2::CENTER_CENTER, crate::app::ui::theme::rise(ctx, egui::Id::new("install_progress_modal")))
        .order(egui::Order::Foreground)
        .show(ctx, |ui| {
            let bg_color = if dimmed && !finished {
                egui::Color32::from_rgb(10, 10, 12)
            } else {
                glass_modal(pal().bg_card)
            };
            egui::Frame::window(&ctx.style())
                .fill(bg_color)
                .stroke(egui::Stroke::new(
                    if cancel_armed { 2.5_f32 } else { 1.5_f32 },
                    if cancel_armed { pal().danger } else { pal().accent },
                ))
                .corner_radius(RADIUS_LG)
                .inner_margin(egui::vec2(28.0, 20.0))
                .show(ui, |ui| {
                    ui.set_width(400.0);
                    ui.vertical_centered(|ui| {
                        if let Some(pct) = crate::app::sysinfo::battery_percent() {
                            let charging = crate::app::sysinfo::battery_charging();
                            let bat_color = if pct <= 15 {
                                pal().danger
                            } else if pct <= 25 {
                                pal().warning
                            } else {
                                pal().text_dim
                            };
                            let bat_str = lang.tr_args(if charging { "battery-charging" } else { "battery-level" }, &[("pct", &pct.to_string())]);
                            ui.label(
                                egui::RichText::new(bat_str)
                                    .size(FONT_MICRO)
                                    .color(bat_color),
                            );
                            ui.add_space(4.0);
                        }

                        ui.label(
                            egui::RichText::new(title)
                                .size(FONT_LARGE)
                                .strong()
                                .color(pal().text),
                        );
                        ui.add_space(16.0);
                        if !matches!(job, crate::install::Progress::Failed(_) | crate::install::Progress::Cancelling) {
                            install_stepper(ui, job, lang);
                        }
                        ui.add_space(16.0);
                        if !finished {
                            if let Some(fraction) = job.fraction() {
                                let fraction = crate::app::ui::theme::glide(ctx, egui::Id::new(("install_bar", title)), fraction);
                                ui.add(egui::ProgressBar::new(fraction).desired_width(360.0).fill(pal().accent));
                            } else {
                                let (bar_rect, _) = ui.allocate_exact_size(egui::vec2(360.0, 8.0), egui::Sense::hover());
                                ui.painter().rect_filled(bar_rect, 4.0, pal().separator);
                                let t = ui.input(|i| i.time) as f32;
                                let phase = (t * 0.85).fract();
                                let ease = phase * phase * (3.0 - 2.0 * phase);
                                let pill_w = bar_rect.width() * 0.32;
                                let x0 = bar_rect.left() + (bar_rect.width() - pill_w) * ease;
                                let pill = egui::Rect::from_min_size(egui::pos2(x0, bar_rect.top()), egui::vec2(pill_w, bar_rect.height()));
                                ui.painter().rect_filled(pill, 4.0, pal().accent);
                                ui.ctx().request_repaint();
                            }
                            ui.add_space(8.0);
                        }
                        let status_color = if matches!(job, crate::install::Progress::Failed(_)) {
                            pal().danger
                        } else {
                            pal().text_dim
                        };
                        ui.add(
                            egui::Label::new(
                                egui::RichText::new(job.label_for(lang))
                                    .size(FONT_SMALL)
                                    .color(status_color),
                            )
                            .wrap(),
                        );
                        if cancellable && can_leave {
                            // Say what leaving does, and offer both ways out as real buttons:
                            // a bare "○" in the footer read as "cancel" to people.
                            ui.add_space(12.0);
                            ui.add(
                                egui::Label::new(
                                    egui::RichText::new(lang.tr("install-leave-hint")).size(FONT_SMALL).color(pal().text),
                                )
                                .wrap(),
                            );
                            ui.add_space(14.0);
                            let cancel = if cancel_armed { lang.cancel_confirm() } else { lang.cancel_btn() };
                            crate::app::ui::widgets::centered_row(ui, |ui| {
                                if prompt_chip(ui, Glyph::Circle, &lang.tr("install-keep-browsing"), true) {
                                    commands.push(AppCommand::BackToCatalog);
                                }
                                ui.add_space(12.0);
                                // two presses, so a stray tap can't throw a download away
                                if prompt_chip(ui, Glyph::Square, cancel, false) {
                                    commands.push(AppCommand::RequestCancelInstall);
                                }
                            });
                        } else if cancellable {
                            ui.add_space(14.0);
                            if cancel_armed {
                                ui.label(
                                    egui::RichText::new(lang.cancel_confirm())
                                        .size(FONT_SMALL)
                                        .strong()
                                        .color(pal().danger),
                                );
                                ui.add_space(6.0);
                            }
                            // Two presses, like ○, so a stray tap can't throw a download away.
                            if cancel_button(ui, lang.cancel_btn()) {
                                commands.push(AppCommand::RequestCancelInstall);
                            }
                        } else if finished {
                            ui.add_space(14.0);
                            if pill_button(ui, lang.back(), true) {
                                commands.push(AppCommand::DismissInstall);
                            }
                        }
                    });
                });
        });
    if !finished {
        ctx.request_repaint_after(std::time::Duration::from_millis(250));
    }
}

/// Idle-install saver: an all-black OLED with the game, its stage and percentage, what is
/// still queued and the battery, centred and dim. It drifts a few points every 30 s against burn-in.
pub(crate) fn saver_screen(ctx: &egui::Context, lang: Language, title: &str, job: &crate::install::Progress, queued: usize) {
    let screen = ctx.screen_rect();
    let stage = lang.tr(match stage_index(job) {
        1 => "step-download",
        2 => "step-verify",
        3 => "step-extract",
        _ => "step-install",
    });
    let line = match job.fraction() {
        Some(f) => format!("{stage} - {:.0}%", f * 100.0),
        None => format!("{stage}…"),
    };
    let battery = crate::app::sysinfo::battery_percent().map(|pct| {
        let charging = crate::app::sysinfo::battery_charging();
        format!("{} {pct}%", if charging { "CHG" } else { "BAT" })
    });
    let slot = (ctx.input(|i| i.time) / 30.0) as i64;
    let drift = egui::vec2(((slot * 37) % 41 - 20) as f32, ((slot * 53) % 31 - 15) as f32);
    let center = screen.center() + drift;
    egui::Area::new(egui::Id::new("dim_saver_backdrop"))
        .fixed_pos(egui::pos2(0.0, 0.0))
        .order(egui::Order::Foreground)
        .show(ctx, |ui| {
            let (bg, _) = ui.allocate_exact_size(screen.size(), egui::Sense::click());
            let painter = ui.painter();
            painter.rect_filled(bg, 0.0, egui::Color32::BLACK);
            painter.text(center - egui::vec2(0.0, 26.0), egui::Align2::CENTER_CENTER, title, egui::FontId::proportional(FONT_BODY), egui::Color32::from_gray(110));
            painter.text(center, egui::Align2::CENTER_CENTER, line, egui::FontId::proportional(FONT_BODY), egui::Color32::from_gray(90));
            let mut below = center + egui::vec2(0.0, 26.0);
            if queued > 0 {
                let waiting = lang.tr_args("saver-queued", &[("count", &queued.to_string())]);
                painter.text(below, egui::Align2::CENTER_CENTER, waiting, egui::FontId::proportional(FONT_SMALL), egui::Color32::from_gray(70));
                below.y += 22.0;
            }
            if let Some(battery) = battery {
                painter.text(below, egui::Align2::CENTER_CENTER, battery, egui::FontId::proportional(FONT_SMALL), egui::Color32::from_gray(60));
            }
        });
    ctx.request_repaint_after(std::time::Duration::from_secs(2));
}
fn stage_index(progress: &crate::install::Progress) -> usize {
    use crate::install::Progress;
    match progress {
        Progress::Resolving
        | Progress::WaitingForNetwork
        | Progress::Cancelling
        | Progress::DownloadingData { .. }
        | Progress::Downloading { .. } => 1,
        Progress::Finishing { .. } => 2,
        Progress::Decrypting | Progress::Extracting { .. } => 3,
        _ => 4,
    }
}
fn install_stepper(ui: &mut egui::Ui, progress: &crate::install::Progress, lang: Language) {
    let steps = ["step-download", "step-verify", "step-extract", "step-install"].map(|id| lang.tr(id));
    use crate::install::Progress;
    let failed = matches!(progress, Progress::Failed(_));
    let current = stage_index(progress);
    let circle_r = 14.0;
    let spacing = 90.0;
    let total_width = spacing * (steps.len() as f32 - 1.0);
    let (rect, _) = ui.allocate_exact_size(
        egui::vec2(total_width, circle_r * 2.0 + 22.0),
        egui::Sense::hover(),
    );
    let center_y = rect.top() + circle_r;
    let start_x = rect.center().x - total_width / 2.0;
    for (index, label) in steps.iter().enumerate() {
        let step = index + 1;
        let center = egui::pos2(start_x + index as f32 * spacing, center_y);
        if index > 0 {
            let previous = egui::pos2(start_x + (index - 1) as f32 * spacing, center_y);
            let color = if step <= current && !(failed && step == current) {
                pal().accent
            } else {
                pal().separator
            };
            ui.painter().line_segment(
                [
                    egui::pos2(previous.x + circle_r, center_y),
                    egui::pos2(center.x - circle_r, center_y),
                ],
                egui::Stroke::new(2.0_f32, color),
            );
        }
        let is_current = step == current;
        let is_done = step < current || (is_current && !failed && progress.is_finished());
        let (fill, text) = if failed && is_current {
            (
                pal().danger_bg,
                pal().danger,
            )
        } else if is_done || is_current {
            (pal().accent, pal().text)
        } else {
            (pal().bg_card_hover, pal().text_dim)
        };
        ui.painter().circle_filled(center, circle_r, fill);
        if !is_done && !is_current {
            ui.painter()
                .circle_stroke(center, circle_r, egui::Stroke::new(1.0_f32, pal().separator));
        }
        ui.painter().text(
            center,
            egui::Align2::CENTER_CENTER,
            step.to_string(),
            font(FONT_BODY),
            text,
        );
        ui.painter().text(
            egui::pos2(center.x, center.y + circle_r + 14.0),
            egui::Align2::CENTER_CENTER,
            label,
            font(FONT_SMALL),
            if is_current { pal().text } else { pal().text_dim },
        );
    }
}

fn rgb_dark() -> egui::Color32 {
    egui::Color32::from_rgb(0x12, 0x13, 0x14)
}

fn text_panel(ui: &mut egui::Ui, text: &str, color: egui::Color32) {
    egui::Frame::NONE
        .inner_margin(egui::vec2(0.0, 4.0))
        .show(ui, |ui| {
            ui.label(egui::RichText::new(text).size(FONT_BODY).color(color));
        });
}

/// Fade-in when opening a detail page (new id resets the clock).
fn detail_enter_t(ctx: &egui::Context, id: egui::Id) -> f32 {
    const SECS: f64 = 0.18;
    let now = ctx.input(|i| i.time);
    let start = ctx.data_mut(|d| *d.get_temp_mut_or_insert_with(id, || now));
    let t = ((now - start) / SECS).clamp(0.0, 1.0) as f32;
    let t = t * t * (3.0 - 2.0 * t);
    if t < 1.0 {
        ctx.request_repaint();
    }
    t
}

fn entry_needs_game_data(entry: &crate::data::AppEntry) -> bool {
    if entry.has_game_data() {
        return true;
    }
    is_game_data_req_text(&entry.requirements)
}

fn is_game_data_req_text(text: &str) -> bool {
    let lower = text.to_lowercase();
    lower.contains("data files") || lower.contains("game files") || lower.contains("game data")
}

fn section_label(ui: &mut egui::Ui, text: &str) {
    ui.label(
        egui::RichText::new(text.to_uppercase())
            .color(pal().accent_soft)
            .size(FONT_SMALL)
            .strong(),
    );
    ui.add_space(4.0);
}

fn version_info_block(
    ui: &mut egui::Ui,
    lang: Language,
    installed: &InstalledIndex,
    entry: &crate::data::AppEntry,
    state: InstallState,
) {
    let catalog_date = entry
        .updated_at
        .get(..10)
        .unwrap_or(entry.updated_at.as_str());
    ui.vertical(|ui| {
        ui.add_space(2.0);
        ui.label(
            egui::RichText::new(format!(
                "{}: {} · {}",
                lang.version(),
                entry.version,
                catalog_date
            ))
            .size(FONT_SMALL)
            .color(pal().text_dim),
        );
        if state != InstallState::Absent {
            let info = installed
                .installed_info(ui.ctx(), entry)
                .unwrap_or_default();
            let installed_line = match (&info.app_ver, &info.installed_at) {
                (Some(ver), _) => format!("{}: {ver}", lang.installed_version_value()),
                (None, Some(date)) => format!("{}: {date}", lang.installed_version_value()),
                (None, None) => format!("{}: —", lang.installed_version_value()),
            };
            ui.label(
                egui::RichText::new(installed_line)
                    .size(FONT_SMALL)
                    .color(pal().text_faint),
            );
        }
    });
}

fn cancel_button(ui: &mut egui::Ui, label: &str) -> bool {
    let galley = ui.fonts(|f| f.layout_no_wrap(label.to_owned(), font(FONT_SMALL), pal().text));
    let desired = egui::vec2(galley.size().x + 24.0, 30.0);
    let (rect, response) = ui.allocate_exact_size(desired, egui::Sense::hover());
    let response = touch_target(ui, rect, response.id.with("touch"));
    let (fill, stroke) = if response.hovered() {
        (
            pal().danger_bg,
            pal().danger,
        )
    } else {
        (pal().bg_card_hover, pal().separator)
    };
    ui.painter().rect_filled(rect, RADIUS_SM, fill);
    ui.painter().rect_stroke(
        rect,
        RADIUS_SM,
        egui::Stroke::new(1.0_f32, stroke),
        egui::StrokeKind::Inside,
    );
    ui.painter().text(
        rect.center(),
        egui::Align2::CENTER_CENTER,
        label,
        font(FONT_SMALL),
        pal().text,
    );
    response.clicked()
}

const THUMB_SIZE: egui::Vec2 = egui::vec2(132.0, 74.0);

fn screenshots_row(
    ui: &mut egui::Ui,
    icons: &IconCache,
    entry: &crate::data::AppEntry,
    commands: &mut Vec<AppCommand>,
    skip: usize,
    lang: Language,
) {
    egui::ScrollArea::horizontal()
        .id_salt("screenshots")
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                for (index, url) in entry.screenshot_urls.iter().enumerate().skip(skip) {
                    let (rect, response) = ui.allocate_exact_size(THUMB_SIZE, egui::Sense::click());
                    let nearby = rect.right() > ui.clip_rect().left()
                        && rect.left() < ui.clip_rect().right();
                    draw_screenshot(ui, icons, rect, url, entry.category, nearby, lang);
                    if response.clicked() {
                        commands.push(AppCommand::OpenScreenshot(index));
                    }
                    ui.add_space(8.0);
                }
            });
        });
}

fn draw_screenshot(
    ui: &mut egui::Ui,
    icons: &IconCache,
    rect: egui::Rect,
    url: &str,
    category: Category,
    fetch: bool,
    lang: Language,
) {
    ui.painter().rect_filled(rect, RADIUS_MD, pal().bg_deep);
    ui.painter().rect_stroke(
        rect,
        RADIUS_MD,
        egui::Stroke::new(1.0_f32, pal().separator),
        egui::StrokeKind::Inside,
    );
    if !fetch {
        return;
    }
    if let Some(texture) = icons.get_sized(ui.ctx(), url, crate::app::icons::MAX_SCREENSHOT_SIDE) {
        let uv = egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0));
        ui.painter().add(
            egui::epaint::RectShape::filled(rect, RADIUS_MD, egui::Color32::WHITE)
                .with_texture(texture.id(), uv),
        );
        ui.painter().rect_stroke(
            rect,
            RADIUS_MD,
            egui::Stroke::new(1.0_f32, pal().separator),
            egui::StrokeKind::Inside,
        );
        return;
    }
    if icons.is_loading(url, crate::app::icons::MAX_SCREENSHOT_SIDE) {
        let time = ui.input(|i| i.time);
        let angle = time * 4.0;
        let center = rect.center();
        let radius = 12.0;
        let color = category_color(category);
        let n_dots = 8;
        for i in 0..n_dots {
            let dot_angle = angle + (i as f64 * std::f64::consts::TAU / n_dots as f64);
            let pos = center + egui::vec2(dot_angle.cos() as f32, dot_angle.sin() as f32) * radius;
            let alpha = (i as f32 / n_dots as f32).powf(1.5);
            ui.painter()
                .circle_filled(pos, 2.5, color.gamma_multiply(0.2 + 0.8 * alpha));
        }
        ui.ctx()
            .request_repaint_after(std::time::Duration::from_millis(200));
    } else {
        ui.painter().text(
            rect.center(),
            egui::Align2::CENTER_CENTER,
            lang.tr("no-image"),
            font(FONT_SMALL),
            pal().text_dim,
        );
    }
}

fn draw_icon(
    ui: &mut egui::Ui,
    icons: &IconCache,
    rect: egui::Rect,
    entry: &crate::data::AppEntry,
) {
    use crate::app::ui::chrome_icons::{self, ChromeIcon};

    let color = category_color(entry.category);
    let corner_r = rect.width() * 0.22;
    let plate = color.lerp_to_gamma(pal().bg_deep, 0.62);
    ui.painter().rect_filled(rect, corner_r, plate);
    let art = tile_art_url(entry);
    if let Some(url) = art {
        if let Some(texture) = icons.get(ui.ctx(), url) {
            ui.painter().add(
                egui::epaint::RectShape::filled(rect, corner_r, egui::Color32::WHITE)
                    .with_texture(texture.id(), cover_fit_uv(texture.size_vec2(), rect)),
            );
            return;
        }
    }
    let is_plugin = matches!(entry.category, Category::Plugin)
        || matches!(entry.platform, Platform::Plugin);
    let loading = art.is_some_and(|url| icons.is_loading(url, crate::app::icons::MAX_ICON_SIDE));
    let pulse = if loading {
        let t = ui.input(|i| i.time);
        0.55 + 0.35 * ((t * 3.0).sin() as f32 * 0.5 + 0.5)
    } else {
        1.0
    };
    if is_plugin {
        // Match grid: teal adaptive plate + puzzle glyph.
        ui.painter().rect_filled(rect, corner_r, PLUGIN_PLATE);
        let side = rect.width().min(rect.height()) * 0.48;
        let icon_rect = egui::Rect::from_center_size(rect.center(), egui::vec2(side, side));
        chrome_icons::paint(
            ui,
            ChromeIcon::Plugins,
            icon_rect,
            pal().text.gamma_multiply(pulse),
        );
    } else {
        let letter = entry
            .name
            .chars()
            .find(|c| !c.is_whitespace())
            .unwrap_or('?')
            .to_uppercase()
            .to_string();
        ui.painter().text(
            rect.center(),
            egui::Align2::CENTER_CENTER,
            letter,
            font((rect.width() * 0.42).round()),
            pal().text.gamma_multiply(pulse),
        );
    }
    if loading {
        ui.ctx()
            .request_repaint_after(std::time::Duration::from_millis(80));
    }
}

fn action_label(lang: Language, action: DetailAction) -> &'static str {
    match action {
        DetailAction::Install => lang.install(),
        DetailAction::Update => lang.update(),
        DetailAction::Reinstall => lang.reinstall(),
        DetailAction::Open => lang.open_btn(),
        DetailAction::Download => lang.download(),
        DetailAction::Uninstall => lang.uninstall_btn(),
    }
}

fn short_count(n: u64) -> String {
    match n {
        1_000_000.. => format!("{:.1}M", n as f64 / 1_000_000.0),
        10_000.. => format!("{}K", n / 1000),
        1_000.. => format!("{:.1}K", n as f64 / 1000.0),
        _ => n.to_string(),
    }
}

fn stats_row(ui: &mut egui::Ui, lang: Language, entry: &crate::data::AppEntry, verification: Option<&crate::data::api::Verification>) {
    let version = if entry.version.trim().is_empty() {
        "-".to_owned()
    } else {
        entry.version.clone()
    };
    let dl_count = short_count(entry.downloads);
    let size_label = entry.size_label();
    let (size_cap, size_color) = if let Some((used, total)) = crate::app::sysinfo::storage("ux0:") {
        let available = total.saturating_sub(used);
        let free_gb = available as f64 / (1024.0 * 1024.0 * 1024.0);
        let is_short = crate::install::space_shortfall_cached(entry).is_some();
        (
            format!("{free_gb:.1} GB ux0:"),
            if is_short { pal().danger } else { pal().text },
        )
    } else {
        (lang.size().to_owned(), pal().text)
    };
    let mut cells: Vec<(&str, String, egui::Color32)> = vec![
        (&dl_count, lang.downloads().to_owned(), pal().text),
        (&size_label, size_cap, size_color),
        (&version, lang.version().to_owned(), pal().text),
    ];
    // Average of the verifiers' scores, only once someone has verified.
    let score_label = verification.filter(|v| v.count > 0).map(|v| format!("{:.0}", v.average_score));
    if let Some(label) = &score_label {
        cells.push((label, lang.game_score().to_owned(), pal().success));
    }
    let width = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(egui::vec2(width, 34.0), egui::Sense::hover());
    let cell_w = width / cells.len() as f32;
    for (index, (value, caption, val_color)) in cells.iter().enumerate() {
        let center_x = rect.left() + cell_w * (index as f32 + 0.5);
        if index > 0 {
            let x = rect.left() + cell_w * index as f32;
            ui.painter().line_segment(
                [
                    egui::pos2(x, rect.top() + 4.0),
                    egui::pos2(x, rect.bottom() - 4.0),
                ],
                egui::Stroke::new(1.0_f32, pal().separator),
            );
        }
        ui.painter().text(
            egui::pos2(center_x, rect.top() + 9.0),
            egui::Align2::CENTER_CENTER,
            *value,
            font(FONT_TITLE),
            *val_color,
        );
        ui.painter().text(
            egui::pos2(center_x, rect.top() + 27.0),
            egui::Align2::CENTER_CENTER,
            caption,
            font(FONT_SMALL),
            pal().text_faint,
        );
    }
}

/// The one big action under the stats: Install / Update / Reinstall, which turns
/// into the progress bar while a job runs and into its result once it ends.
fn install_action(
    ui: &mut egui::Ui,
    lang: Language,
    entry: &crate::data::AppEntry,
    state: InstallState,
    install: Option<&crate::install::Progress>,
    focused: bool,
    commands: &mut Vec<AppCommand>,
) {
    use crate::install::Progress;
    let size = egui::vec2(ui.available_width(), 40.0);
    let sense = match install {
        Some(job) if !job.is_finished() => egui::Sense::hover(),
        _ => egui::Sense::click(),
    };
    let (rect, response) = ui.allocate_exact_size(size, sense);
    let radius = size.y / 2.0;
    let painter = ui.painter();
    match install {
        None => {
            let action = detail_actions::primary(entry, state);
            let short = matches!(
                action,
                DetailAction::Install | DetailAction::Update | DetailAction::Reinstall
            )
            .then(|| crate::install::space_shortfall_cached(entry))
            .flatten();
            let (base, hover) = if short.is_some() {
                let red = pal().danger_bg;
                (red, red)
            } else {
                // PS5 primary action: a plain white pill.
                (egui::Color32::WHITE, egui::Color32::WHITE)
            };
            let enabled = short.is_none();
            let press_t = ui.ctx().animate_bool_with_time(
                ui.id().with("install_press"),
                enabled && response.is_pointer_button_down_on(),
                0.12,
            );
            let hover_t = ui.ctx().animate_bool_with_time(
                ui.id().with("install_hover"),
                enabled && response.hovered(),
                0.14,
            );
            let rect = rect.shrink(PRESS_SHRINK * press_t);
            painter.rect_filled(rect, radius, base.lerp_to_gamma(hover, hover_t));
            let label = if let Some((required, _)) = short {
                lang.no_space(&crate::data::cache_manager::format_bytes(required))
            } else {
                match action {
                    DetailAction::Update => lang.update_to(&entry.version),
                    DetailAction::Reinstall => lang.installed_reinstall().to_owned(),
                    other => action_label(lang, other).to_owned(),
                }
            };
            let _ = action;
            let text_color = if enabled { rgb_dark() } else { pal().text };
            let galley = ui.fonts(|f| f.layout_no_wrap(label, font(FONT_LARGE), text_color));
            let glyph = enabled
                .then(|| button_texture(ui.ctx(), Glyph::Cross))
                .flatten();
            let icon = 22.0;
            let total = galley.size().x + if glyph.is_some() { icon + 10.0 } else { 0.0 };
            let mut x = rect.center().x - total / 2.0;
            if let Some(tex) = glyph {
                ui.painter().image(
                    tex.id(),
                    egui::Rect::from_center_size(
                        egui::pos2(x + icon / 2.0, rect.center().y),
                        egui::vec2(icon, icon),
                    ),
                    egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
                    egui::Color32::WHITE,
                );
                x += icon + 10.0;
            }
            ui.painter().galley(
                egui::pos2(x, rect.center().y - galley.size().y / 2.0),
                galley,
                text_color,
            );
            if enabled && focused {
                let glow_t = 0.55 + 0.45 * hover_t;
                ui.painter().rect_stroke(
                    rect.expand(1.5 + 0.5 * hover_t),
                    radius + 2.0,
                    egui::Stroke::new(
                        FOCUS_STROKE * glow_t,
                        pal().accent_soft
                            .gamma_multiply(0.65)
                            .lerp_to_gamma(pal().focus_glow, hover_t),
                    ),
                    egui::StrokeKind::Outside,
                );
            }
            if enabled && response.clicked() {
                commands.push(if action == DetailAction::Open {
                    AppCommand::LaunchCurrent
                } else {
                    AppCommand::InstallCurrent
                });
            }
        }
        Some(job) => {
            let finished = job.is_finished();
            // A short pop when the button turns to "Queued" or the install is done, so the change is seen.
            let pop = match job {
                Progress::Queued | Progress::DataQueued => Some("queued_pop"),
                Progress::Done => Some("done_pop"),
                _ => None,
            };
            let pop_t = pop.map_or(1.0, |key| {
                crate::app::ui::theme::appear_t(ui.ctx(), egui::Id::new((key, entry.id.as_str())), 0.35)
            });
            let rect = rect.expand(4.0 * (pop_t * std::f32::consts::PI).sin());
            let (fill, text_color, track) = match job {
                Progress::Done | Progress::RebootRequired | Progress::Restarting => (
                    pal().success.gamma_multiply(0.30),
                    pal().success_hover,
                    pal().success.gamma_multiply(0.30),
                ),
                Progress::Queued | Progress::DataQueued => (
                    pal().warning.gamma_multiply(0.2),
                    pal().warning,
                    pal().warning.gamma_multiply(0.2),
                ),
                Progress::Failed(_) => (
                    pal().danger_bg,
                    pal().danger,
                    pal().danger_bg,
                ),
                _ => (pal().accent, pal().text, pal().bg_card_hover),
            };
            painter.rect_filled(rect, radius, track);
            if matches!(job, Progress::Done) && pop_t < 1.0 {
                // done: a green flash that settles into the finished colour
                painter.rect_filled(rect, radius, pal().success.gamma_multiply(0.6 * (1.0 - pop_t)));
            }
            if !finished {
                match job.fraction() {
                    Some(frac) => {
                        let frac = crate::app::ui::theme::glide(ui.ctx(), egui::Id::new(("install_bar", entry.name.as_str())), frac);
                        let fill_w = (rect.width() * frac).max(size.y);
                        let bar = egui::Rect::from_min_size(rect.min, egui::vec2(fill_w, size.y));
                        painter.rect_filled(bar, radius, fill);
                    }
                    None => {
                        let t = ui.input(|i| i.time);
                        let pulse = 0.45 + 0.35 * ((t * 3.0).sin() as f32 * 0.5 + 0.5);
                        painter.rect_filled(rect, radius, fill.gamma_multiply(pulse));
                    }
                }
                ui.ctx()
                    .request_repaint_after(std::time::Duration::from_millis(250));
            }
            ui.painter().text(
                rect.center(),
                egui::Align2::CENTER_CENTER,
                if !finished {
                    let label = job.label_for(lang);
                    let phase = label.split('·').next().unwrap_or(&label).trim();
                    match job.fraction() {
                        Some(fraction) => format!("{phase} · {:.0}%", fraction * 100.0),
                        None => phase.to_owned(),
                    }
                } else {
                    job.label_for(lang)
                },
                font(FONT_BODY),
                text_color,
            );
            if finished && response.clicked() {
                commands.push(AppCommand::DismissInstall);
            }
        }
    }
}

fn left_column(
    ui: &mut egui::Ui,
    icons: &IconCache,
    installed: &InstalledIndex,
    lang: Language,
    entry: &crate::data::AppEntry,
    state: InstallState,
    install: Option<&crate::install::Progress>,
    install_modal: bool,
    report_notice: Option<&str>,
    detail_focus: DetailFocus,
    verification: Option<&crate::data::api::Verification>,
    commands: &mut Vec<AppCommand>,
) {
    ui.vertical_centered(|ui| {
        ui.horizontal(|ui| {
            let icon_rect = ui
                .allocate_exact_size(egui::vec2(72.0, 72.0), egui::Sense::hover())
                .0;
            draw_icon(ui, icons, icon_rect, entry);
            ui.add_space(12.0);
            ui.vertical(|ui| {
                ui.label(
                    egui::RichText::new(&entry.name)
                        .size(FONT_HEADLINE)
                        .strong()
                        .color(pal().text),
                );
                let is_author_focused = detail_focus == DetailFocus::Author;
                let author_btn = ui.add(
                    egui::Button::new(
                        egui::RichText::new(&entry.author)
                            .color(if is_author_focused { pal().focus } else { pal().accent_soft })
                            .size(FONT_BODY)
                            .strong(),
                    )
                    .frame(false),
                );
                if is_author_focused {
                    ui.painter().rect_stroke(
                        author_btn.rect.expand(2.0),
                        RADIUS_XS,
                        egui::Stroke::new(FOCUS_STROKE, pal().focus),
                        egui::StrokeKind::Outside,
                    );
                }
                if author_btn.clicked() {
                    commands.push(AppCommand::SetDetailFocus(DetailFocus::Author));
                    commands.push(AppCommand::MoreByAuthor(entry.author.clone()));
                }
                let ver = entry
                    .version
                    .trim()
                    .trim_start_matches(['v', 'V'])
                    .trim_start_matches('.');
                if !ver.is_empty() {
                    ui.label(
                        egui::RichText::new(format!("v.{ver}"))
                            .size(FONT_SMALL)
                            .color(pal().text_faint),
                    );
                }
                ui.add_space(2.0);
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing.x = 4.0;
                    category_badge(ui, entry.category);
                    if entry_needs_game_data(entry) {
                        game_data_badge(ui, lang.game_data_badge());
                    }
                    if entry.platform.is_commercial() {
                        for genre in entry
                            .genres
                            .iter()
                            .filter(|genre| !genre.eq_ignore_ascii_case("other"))
                        {
                            genre_badge(ui, lang, genre);
                        }
                    }
                    if entry.platform != Platform::Vita {
                        platform_badge(ui, entry.platform);
                    }
                    if let Some(region) = &entry.region {
                        region_badge(ui, region);
                    }
                });
                ui.add_space(4.0);
                ui.horizontal_wrapped(|ui| {
                    rating_stars(ui, entry.rating);
                    ui.add_space(8.0);
                    let ring = |ui: &egui::Ui, rect: egui::Rect, on: bool| {
                        if on {
                            ui.painter().rect_stroke(
                                rect.expand(2.0),
                                RADIUS_XS,
                                egui::Stroke::new(FOCUS_STROKE, pal().focus),
                                egui::StrokeKind::Outside,
                            );
                        }
                    };
                    // like_button only reports clicks, so take its rect from the cursor.
                    let like = ui.scope(|ui| like_button(ui, entry.user_liked, entry.likes_count));
                    ring(ui, like.response.rect, detail_focus == DetailFocus::Like);
                    if like.inner {
                        commands.push(AppCommand::ToggleLike);
                    }
                    ui.add_space(8.0);
                    let link = |ui: &mut egui::Ui, text: String| {
                        ui.add(egui::Button::new(egui::RichText::new(text).size(FONT_SMALL).color(pal().text_dim)).frame(false))
                    };
                    let report = link(ui, lang.tr("bugreport-btn").to_string());
                    ring(ui, report.rect, detail_focus == DetailFocus::Report);
                    if report.clicked() {
                        commands.push(AppCommand::RequestReport);
                    }
                    ui.add_space(8.0);
                    let comment = link(ui, lang.add_comment().to_string());
                    ring(ui, comment.rect, detail_focus == DetailFocus::Comment);
                    if comment.clicked() {
                        commands.push(AppCommand::RequestCommentEntry);
                    }
                    if verification.is_some_and(|v| v.can_verify) {
                        ui.add_space(8.0);
                        let verify = link(ui, lang.verify_add().to_string());
                        ring(ui, verify.rect, detail_focus == DetailFocus::Verify);
                        if verify.clicked() {
                            commands.push(AppCommand::OpenVerifyModal);
                        }
                    }
                });
                if state != InstallState::Absent {
                    install_pill(ui, lang, state);
                }
            });
        });
    });
    ui.add_space(12.0);
    stats_row(ui, lang, entry, verification);
    ui.add_space(12.0);
    // This page's own install shows in the modal above. A queued or background job has no modal,
    // so it shows here: without it the page had no button at all.
    if !install_modal {
        install_action(
            ui,
            lang,
            entry,
            state,
            install,
            detail_focus == DetailFocus::Primary,
            commands,
        );
        ui.add_space(8.0);
    }
    if entry.platform == crate::data::Platform::Theme && state != InstallState::Absent {
        ui.label(egui::RichText::new(lang.tr("theme-apply-hint")).size(FONT_SMALL).color(pal().success));
        ui.add_space(6.0);
    }
    match install {
        None => {
            let secondary = detail_actions::secondary(entry, state);
            let tertiary = detail_actions::tertiary(entry, state);
            if secondary.is_some() || tertiary.is_some() {
                ui.horizontal(|ui| {
                    if let Some(action) = secondary
                        && action_chip(ui, Glyph::Triangle, action_label(lang, action))
                    {
                        commands.push(if action == DetailAction::Open {
                            AppCommand::LaunchCurrent
                        } else {
                            AppCommand::InstallCurrent
                        });
                    }
                    if let Some(action) = tertiary
                        && action_chip(ui, Glyph::Square, action_label(lang, action))
                    {
                        commands.push(AppCommand::UninstallCurrent);
                    }
                });
            }
        }
        Some(crate::install::Progress::Failed(_)) => {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                if action_chip(ui, Glyph::Square, lang.report_btn()) {
                    commands.push(AppCommand::ReportError);
                }
                if action_chip(ui, Glyph::Triangle, &lang.tr("settings-net-test")) {
                    commands.push(AppCommand::RunNetTest);
                }
            });
            if let Some(notice) = report_notice {
                ui.label(
                    egui::RichText::new(notice)
                        .size(FONT_SMALL)
                        .color(pal().success),
                );
            }
        }
        Some(_) => {}
    }
    if install.is_none()
        && state == InstallState::Outdated
        && !matches!(entry.platform, crate::data::Platform::Plugin | crate::data::Platform::Theme)
        && !crate::install::is_self(entry)
        && action_chip(ui, Glyph::Shoulders, &lang.tr("mark-updated"))
    {
        commands.push(AppCommand::MarkUpdated);
    }
    version_info_block(ui, lang, installed, entry, state);
    ui.add_space(10.0);
}

fn about_block(ui: &mut egui::Ui, lang: Language, entry: &crate::data::AppEntry) {
    section_label(ui, lang.about_app());
    let body = if entry.long_description.trim().is_empty() {
        &entry.description
    } else {
        &entry.long_description
    };
    text_panel(ui, body, pal().text);
}

fn right_column(
    ui: &mut egui::Ui,
    icons: &IconCache,
    lang: Language,
    entry: &crate::data::AppEntry,
    state: InstallState,
    apps: &[crate::data::AppEntry],
    dep_job: Option<(&str, &crate::install::Progress)>,
    queued: &[&str],
    detail_focus: DetailFocus,
    commands: &mut Vec<AppCommand>,
) {
    if let Some(first) = entry.screenshot_urls.first() {
        let width = ui.available_width();
        let (rect, response) = ui.allocate_exact_size(
            egui::vec2(width, (width * 9.0 / 16.0).round()),
            egui::Sense::click(),
        );
        let is_shot_focused = detail_focus == DetailFocus::Screenshots;
        draw_screenshot(ui, icons, rect, first, entry.category, true, lang);
        if is_shot_focused {
            ui.painter().rect_stroke(
                rect.expand(2.0),
                RADIUS_MD,
                egui::Stroke::new(FOCUS_STROKE, pal().focus),
                egui::StrokeKind::Outside,
            );
        }
        if response.clicked() {
            commands.push(AppCommand::SetDetailFocus(DetailFocus::Screenshots));
            commands.push(AppCommand::OpenScreenshot(0));
        }
        if entry.screenshot_urls.len() > 1 {
            ui.add_space(8.0);
            screenshots_row(ui, icons, entry, commands, 1, lang);
        }
        ui.add_space(14.0);
    }
    requirements_block(ui, lang, entry, state, apps, dep_job, queued, detail_focus, commands);
    // Without screenshots this column would sit mostly empty, so the description fills it.
    if entry.screenshot_urls.is_empty() {
        ui.add_space(14.0);
        about_block(ui, lang, entry);
    }
}

fn requirements_block(
    ui: &mut egui::Ui,
    lang: Language,
    entry: &crate::data::AppEntry,
    state: InstallState,
    apps: &[crate::data::AppEntry],
    dep_job: Option<(&str, &crate::install::Progress)>,
    queued: &[&str],
    detail_focus: DetailFocus,
    commands: &mut Vec<AppCommand>,
) {
    use crate::install::requirements::{ReqStatus, Verdict};
    let installed = state != InstallState::Absent;
    let items = crate::install::requirements::items(
        ui.ctx(),
        &entry.id,
        &entry.titleid,
        &entry.requirements,
    );
    let nps = entry.platform.is_nps();
    let show_data = entry_needs_game_data(entry);
    let data_hint = items
        .iter()
        .find(|item| is_game_data_req_text(&item.text))
        .map(|item| item.text.as_str());
    let plugin_items: Vec<_> = items
        .iter()
        .filter(|item| !is_game_data_req_text(&item.text))
        .collect();
    if plugin_items.is_empty() && !nps && !show_data {
        return;
    }
    let verdict = crate::install::requirements::verdict(&items, installed);
    let (heading, color) = match verdict {
        Verdict::Ready => (lang.ready_to_play(), pal().success),
        Verdict::NeedsFiles => (lang.needs_your_files(), pal().warning),
        Verdict::Plain => (lang.also_needs(), pal().warning),
    };
    egui::Frame::NONE
        .fill(glass(pal().bg_card))
        .corner_radius(CARD_RADIUS)
        .stroke(egui::Stroke::new(1.0_f32, pal().glass_edge))
        .inner_margin(egui::vec2(12.0, 10.0))
        .show(ui, |ui| {
            ui.label(
                egui::RichText::new(heading)
                    .size(FONT_LARGE)
                    .strong()
                    .color(color),
            );
            ui.add_space(8.0);
            if show_data {
                game_data_callout(ui, lang, entry, data_hint);
                if !plugin_items.is_empty() || nps {
                    ui.add_space(8.0);
                }
            }
            // ✕ takes the first one that isn't on its way yet, so only that one is highlighted.
            let mut is_next = true;
            for item in &plugin_items {
                ui.horizontal_wrapped(|ui| {
                    if installed || item.status != ReqStatus::Unknown {
                        let dot = match item.status {
                            ReqStatus::Found => pal().success,
                            ReqStatus::Missing => pal().warning,
                            ReqStatus::Unknown => pal().text.gamma_multiply(0.25),
                        };
                        let (rect, _) =
                            ui.allocate_exact_size(egui::vec2(10.0, 14.0), egui::Sense::hover());
                        ui.painter().circle_filled(rect.center(), 4.0, dot);
                    }
                    ui.label(
                        egui::RichText::new(&item.text)
                            .size(FONT_BODY)
                            .color(pal().text),
                    );
                    if item.status == ReqStatus::Missing
                        && let Some(dep) =
                            crate::install::requirements::dependency(apps, &item.text)
                    {
                        ui.add_space(6.0);
                        let job = dep_job.filter(|(id, _)| *id == dep.id).map(|(_, progress)| progress);
                        let waiting = queued.contains(&dep.id.as_str());
                        if waiting {
                            ui.label(egui::RichText::new(lang.tr("dl-phase-queued")).size(FONT_SMALL).color(pal().text_dim));
                        } else if let Some(progress) = job {
                            ui.label(egui::RichText::new(progress.label_for(lang)).size(FONT_SMALL).color(pal().warning));
                        }
                        // A failed one keeps its button, to try again.
                        if !waiting && job.is_none_or(|progress| progress.is_finished()) {
                            let is_req_focused = detail_focus == DetailFocus::Requirements && is_next;
                            is_next = false;
                            if pill_button_focused(ui, lang.get_btn(), false, is_req_focused) {
                                commands.push(AppCommand::SetDetailFocus(DetailFocus::Requirements));
                                commands.push(AppCommand::InstallDependency {
                                    id: dep.id.clone(),
                                    dir: dep.dir.clone(),
                                    file: dep.file.clone(),
                                });
                            }
                        }
                    }
                });
            }
            if nps {
                ui.add_space(4.0);
                ui.label(
                    egui::RichText::new(lang.needs_nonpdrm())
                        .size(FONT_SMALL)
                        .color(pal().warning),
                );
            }
        });
}

fn game_data_callout(
    ui: &mut egui::Ui,
    lang: Language,
    entry: &crate::data::AppEntry,
    req_hint: Option<&str>,
) {
    let appear = detail_enter_t(ui.ctx(), egui::Id::new(("gdata_enter", entry.id.as_str())));
    let prev = ui.opacity();
    ui.set_opacity(prev * appear);
    ui.add_space((1.0 - appear) * 6.0);
    egui::Frame::NONE
        .fill(pal().warning.gamma_multiply(0.12))
        .corner_radius(RADIUS_MD)
        .stroke(egui::Stroke::new(1.0_f32, pal().warning.gamma_multiply(0.55)))
        .inner_margin(egui::vec2(10.0, 8.0))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                game_data_badge(ui, lang.game_data_badge());
                ui.add_space(6.0);
                ui.vertical(|ui| {
                    ui.label(
                        egui::RichText::new(lang.needs_game_data())
                            .size(FONT_SMALL)
                            .strong()
                            .color(pal().warning),
                    );
                    let mut detail = String::new();
                    if entry.data_size_bytes > 0 {
                        detail.push_str(&entry.data_size_label());
                    }
                    if let Some(path) = entry.data_extract_path.as_deref() {
                        if !detail.is_empty() {
                            detail.push_str(" · ");
                        }
                        detail.push_str(path);
                    } else if let Some(hint) = req_hint {
                        if !detail.is_empty() {
                            detail.push_str(" · ");
                        }
                        detail.push_str(hint);
                    }
                    if !detail.is_empty() {
                        ui.label(
                            egui::RichText::new(detail)
                                .size(FONT_MICRO)
                                .color(pal().text_dim),
                        );
                    }
                    if entry.data_url.is_none() {
                        ui.label(
                            egui::RichText::new(lang.data_not_auto())
                                .size(FONT_MICRO)
                                .color(pal().text_faint),
                        );
                    }
                });
            });
        });
    ui.set_opacity(prev);
}

fn action_chip(ui: &mut egui::Ui, glyph: Glyph, label: &str) -> bool {
    prompt_chip(ui, glyph, label, false)
}

/// Chip showing which pad button triggers it; `primary` is the solid blue action.
pub(crate) fn prompt_chip(ui: &mut egui::Ui, glyph: Glyph, label: &str, primary: bool) -> bool {
    let galley = ui.fonts(|f| f.layout_no_wrap(label.to_owned(), font(FONT_SMALL), pal().text));
    let icon = 16.0;
    // 14 left + icon + 6 gap + text + 14 right, so the content sits centred.
    let size = egui::vec2(galley.size().x + icon + 34.0, 28.0);
    let (rect, response) = ui.allocate_exact_size(size, egui::Sense::hover());
    let response = touch_target(ui, rect, response.id.with("touch"));
    let t = if response.hovered() { 1.0_f32 } else { 0.0_f32 };
    // pressed: the chip sinks a little under the finger
    let press = ui.ctx().animate_bool_with_time(response.id.with("press"), response.is_pointer_button_down_on(), 0.08);
    let rect = rect.shrink(1.5 * press);
    let (fill, stroke) = if primary {
        (pal().primary.lerp_to_gamma(pal().primary_hover, t), egui::Stroke::NONE)
    } else {
        (pal().text.gamma_multiply(0.08 + 0.06 * t), egui::Stroke::NONE)
    };
    ui.painter().rect_filled(rect, size.y / 2.0, fill);
    ui.painter().rect_stroke(rect, size.y / 2.0, stroke, egui::StrokeKind::Inside);
    if let Some(tex) = button_texture(ui.ctx(), glyph) {
        ui.painter().image(
            tex.id(),
            egui::Rect::from_center_size(
                egui::pos2(rect.left() + 14.0 + icon / 2.0, rect.center().y),
                egui::vec2(icon, icon),
            ),
            egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
            egui::Color32::WHITE,
        );
    }
    ui.painter().galley(
        egui::pos2(
            rect.left() + 14.0 + icon + 6.0,
            rect.center().y - galley.size().y / 2.0,
        ),
        galley,
        pal().text,
    );
    if glyph == Glyph::Shoulders {
        ui.painter().text(
            egui::pos2(rect.left() + 14.0 + icon / 2.0, rect.center().y),
            egui::Align2::CENTER_CENTER,
            "L/R",
            font(FONT_MICRO),
            pal().text_dim,
        );
    }
    response.clicked()
}

pub(crate) fn clash_modal(
    ctx: &egui::Context,
    lang: Language,
    installed: &str,
    commands: &mut Vec<AppCommand>,
) {
    paint_modal_scrim(ctx);
    egui::Area::new(egui::Id::new("clash_prompt"))
        .anchor(egui::Align2::CENTER_CENTER, modal_center_offset(ctx) + crate::app::ui::theme::rise(ctx, egui::Id::new("clash_prompt")))
        .order(egui::Order::Foreground)
        .show(ctx, |ui| {
            egui::Frame::window(&ctx.style())
                .fill(glass_modal(pal().bg_card))
                .stroke(egui::Stroke::new(1.5_f32, pal().warning))
                .corner_radius(RADIUS_LG)
                .inner_margin(egui::vec2(24.0, 18.0))
                .show(ui, |ui| {
                    ui.set_width(420.0);
                    ui.label(egui::RichText::new(lang.tr("clash-title")).size(FONT_LARGE).strong().color(pal().warning));
                    ui.add_space(10.0);
                    let body = lang.tr_args("clash-body", &[("name", installed)]);
                    ui.add(egui::Label::new(egui::RichText::new(body).size(FONT_BODY).color(pal().text_dim)).wrap());
                    ui.add_space(18.0);
                    crate::app::ui::widgets::centered_row(ui, |ui| {
                        if prompt_chip(ui, Glyph::Cross, &lang.tr("clash-confirm"), true) {
                            commands.push(AppCommand::ConfirmClash);
                        }
                        ui.add_space(10.0);
                        if prompt_chip(ui, Glyph::Circle, lang.cancel_btn(), false) {
                            commands.push(AppCommand::CancelClash);
                        }
                    });
                });
        });
}

#[cfg(test)]
mod tests {
    use super::is_game_data_req_text;

    #[test]
    fn detects_game_data_requirement_lines() {
        assert!(is_game_data_req_text(
            "Game Data Files: Android in ux0:data/gtasa"
        ));
        assert!(is_game_data_req_text("- data files required"));
        assert!(!is_game_data_req_text("kubridge.skprx in ur0:tai"));
        assert!(!is_game_data_req_text("libshacccg.suprx"));
    }

    #[test]
    fn data_prompt_modal_renders_all_steps() {
        let ctx = egui::Context::default();
        let mut entry = crate::app::sort_tests::entry("dragon-ball-z", "vitadb", 0, 350 * 1024 * 1024, 0.0, "");
        entry.data_size_bytes = 350 * 1024 * 1024;
        entry.game_data_languages = vec![
            crate::data::GameDataLanguage {
                language: "es".into(),
                size_bytes: 350 * 1024 * 1024,
                url: "https://example.com/data_es.zip".into(),
                extract_path: None,
            },
        ];

        for step in [
            crate::input::DataStep::Choice,
            crate::input::DataStep::Language,
            crate::input::DataStep::Method,
        ] {
            let mut commands = Vec::new();
            let _ = ctx.run(egui::RawInput::default(), |ctx| {
                super::data_prompt_modal(
                    ctx,
                    &entry,
                    1,
                    step,
                    crate::app::Language::English,
                    &mut commands,
                );
            });
        }
    }

    /// A plain page with nothing open; each test changes what it looks at.
    fn page<'a>(icons: &'a super::IconCache, installed: &'a super::InstalledIndex, entry: &'a crate::data::AppEntry) -> super::DetailScreen<'a> {
        super::DetailScreen {
            icons,
            installed,
            lang: super::Language::English,
            entry,
            install: None,
            install_modal: false,
            cancel_armed: false,
            scroll_delta: 0.0,
            comments: &[],
            comments_loaded: true,
            verification: None,
            comment_entry_requested: false,
            lightbox: None,
            data_prompt: false,
            data_language: 0,
            data_step: crate::input::DataStep::Choice,
            uninstall_prompt: false,
            other_modal: false,
            report_notice: None,
            apps: &[],
            dep_job: None,
            queued: Vec::new(),
            detail_focus: super::DetailFocus::Primary,
            verified_tab: false,
            report_modal: None,
            report_choice: 0,
            verify_modal: None,
            dimmed: false,
        }
    }

    #[tokio::test]
    async fn uninstall_prompt_overrides_footer_hints() {
        let ctx = egui::Context::default();
        super::apply_theme(&ctx);
        let icons = super::IconCache::new();
        let installed = super::InstalledIndex::default();
        let entry = crate::app::sort_tests::entry("demo", "vitadb", 0, 1024, 0.0, "");
        let lang = super::Language::English;
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(960.0, 544.0))),
            ..Default::default()
        };
        let output = ctx.run(input, |ctx| {
            let _ = super::detail_screen(ctx, super::DetailScreen { uninstall_prompt: true, ..page(&icons, &installed, &entry) });
        });
        let footer_texts: Vec<&str> = output
            .shapes
            .iter()
            .filter_map(|c| match &c.shape {
                egui::Shape::Text(t) if t.pos.y > 500.0 => Some(t.galley.text()),
                _ => None,
            })
            .collect();
        assert!(footer_texts.contains(&lang.uninstall_btn()), "expected uninstall hint in footer: {footer_texts:?}");
        assert!(footer_texts.contains(&lang.cancel_btn()), "expected cancel hint in footer: {footer_texts:?}");
        assert!(!footer_texts.contains(&lang.btn_back()), "background back hint should be hidden: {footer_texts:?}");
    }

    #[tokio::test]
    async fn a_background_job_shows_on_the_page_instead_of_no_button() {
        let ctx = egui::Context::default();
        super::apply_theme(&ctx);
        let icons = super::IconCache::new();
        let installed = super::InstalledIndex::default();
        let mut entry = crate::app::sort_tests::entry("demo", "vitadb", 0, 1024, 0.0, "");
        let job = crate::install::Progress::DataQueued;
        let label = job.label_for(super::Language::English);
        for platform in [crate::data::Platform::Vita, crate::data::Platform::Theme] {
            entry.platform = platform;
            // the first frame is the fade-in at zero opacity: look once it has finished
            let frame = |time: f64| ctx.run(egui::RawInput {
                time: Some(time),
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(960.0, 544.0))),
                ..Default::default()
            }, |ctx| {
                let _ = super::detail_screen(ctx, super::DetailScreen { install: Some(&job), ..page(&icons, &installed, &entry) });
            });
            for i in 0..60 {
                let _ = frame(i as f64 * 0.016);
            }
            let output = frame(1.0);
            let shown = output.shapes.iter().any(|c| matches!(&c.shape, egui::Shape::Text(t) if t.galley.text() == label));
            assert!(shown, "{platform:?} page shows no state for its background job");
        }
    }

    #[tokio::test]
    async fn a_dreamcast_page_offers_what_it_needs() {
        let ctx = egui::Context::default();
        super::apply_theme(&ctx);
        let icons = super::IconCache::new();
        let installed = super::InstalledIndex::default();
        let rom: crate::roms::RomEntry = serde_json::from_str(r#"{"id":"dc","title":"Game (USA)","filename":"Game.zip","download_url":"u"}"#).unwrap();
        let rom = rom.to_app_entry_in("dreamcast", std::path::Path::new("ux0:data/flycast/roms"));
        // Same ids as the requirements tests: the lookup is remembered for the whole process.
        let mut flycast = crate::app::sort_tests::entry("3", "vitadb", 0, 1, 0.0, "");
        flycast.id = "3".to_owned();
        flycast.titleid = "FLYCASTDC".to_owned();
        let mut kubridge = flycast.clone();
        kubridge.id = "kub".to_owned();
        kubridge.platform = crate::data::Platform::Plugin;
        kubridge.download_url = "https://x/kubridge.skprx".to_owned();
        let apps = [flycast, kubridge];
        let failed = crate::install::Progress::Failed("x".to_owned());
        let running = crate::install::Progress::Resolving;
        let lang = super::Language::English;
        let mut time = 0.0;
        let mut texts = |queued: Vec<&str>, dep_job| {
            let mut output = None;
            for _ in 0..80 {
                time += 0.016;
                std::thread::sleep(std::time::Duration::from_millis(1)); // the card check runs on a worker
                let input = egui::RawInput {
                    time: Some(time),
                    screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(960.0, 544.0))),
                    ..Default::default()
                };
                output = Some(ctx.run(input, |ctx| {
                    let _ = super::detail_screen(ctx, super::DetailScreen { apps: &apps, queued: queued.clone(), dep_job, ..page(&icons, &installed, &rom) });
                }));
            }
            output.unwrap().shapes.iter().filter_map(|c| match &c.shape {
                egui::Shape::Text(t) => Some((t.galley.text().to_owned(), t.pos)),
                _ => None,
            }).collect::<Vec<_>>()
        };
        let gets = |texts: &[(String, egui::Pos2)]| texts.iter().filter(|(t, _)| t == lang.get_btn()).count();
        let idle = texts(vec![], None);
        let row = idle.iter().find(|(t, _)| t.starts_with("Flycast in")).expect("no Flycast row");
        assert!(row.1.x > 480.0 && row.1.y < 300.0, "{row:?}");
        assert_eq!(gets(&idle), 2, "{idle:?}");
        let busy = texts(vec!["kub"], Some(("3", &running)));
        assert_eq!(gets(&busy), 0, "{busy:?}");
        assert!(busy.iter().any(|(t, _)| *t == lang.tr("dl-phase-queued")), "{busy:?}");
        assert_eq!(gets(&texts(vec![], Some(("3", &failed)))), 2, "a failed install can be retried");
    }

    #[tokio::test]
    async fn a_finger_drag_scrolls_the_page() {
        let ctx = egui::Context::default();
        super::apply_theme(&ctx);
        let icons = super::IconCache::new();
        let installed = super::InstalledIndex::default();
        let mut entry = crate::app::sort_tests::entry("demo", "vitadb", 0, 1024, 0.0, "");
        entry.long_description = "line\n".repeat(80);
        let at = |y| egui::pos2(200.0, y);
        let button = |y, pressed| egui::Event::PointerButton { pos: at(y), button: egui::PointerButton::Primary, pressed, modifiers: Default::default() };
        let frames = [
            vec![], vec![],
            vec![egui::Event::PointerMoved(at(400.0)), button(400.0, true)],
            vec![egui::Event::PointerMoved(at(300.0))],
            vec![egui::Event::PointerMoved(at(200.0))],
        ];
        let mut offset = 0.0;
        for (i, events) in frames.into_iter().enumerate() {
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(960.0, 544.0))),
                time: Some(i as f64 * 0.016),
                events,
                ..Default::default()
            };
            let _ = ctx.run(input, |ctx| {
                for command in super::detail_screen(ctx, super::DetailScreen { scroll_delta: offset, ..page(&icons, &installed, &entry) }) {
                    if let crate::input::AppCommand::SetDetailScroll(y) = command {
                        offset = y;
                    }
                }
            });
        }
        assert!(offset > 100.0, "drag was snapped back: {offset}");
    }

    #[tokio::test]
    async fn community_gamepad_focus_states_render() {
        let ctx = egui::Context::default();
        super::apply_theme(&ctx);
        let icons = super::IconCache::new();
        let installed = super::InstalledIndex::default();
        let entry = crate::app::sort_tests::entry("demo", "vitadb", 0, 1024, 0.0, "");
        let comments = vec![crate::data::api::Comment {
            id: "c1".into(),
            parent_id: None,
            author_name: "Alice".into(),
            content: "Works great".into(),
            created_at: String::new(),
            verified: false,
        }];
        for focus in [
            super::DetailFocus::Rating(4),
            super::DetailFocus::CommentTab,
            super::DetailFocus::CommentReply(0),
        ] {
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(960.0, 544.0))),
                ..Default::default()
            };
            let _ = ctx.run(input, |ctx| {
                let _ = super::detail_screen(ctx, super::DetailScreen { comments: &comments, detail_focus: focus, ..page(&icons, &installed, &entry) });
            });
        }
    }
}

/// Two-step game data modal: pick a language (only when the game has extra
/// languages), then confirm how to get the data for that choice.
fn data_prompt_modal(
    ctx: &egui::Context,
    entry: &crate::data::AppEntry,
    data_language: usize,
    step: crate::input::DataStep,
    lang: Language,
    commands: &mut Vec<AppCommand>,
) {
    use crate::input::DataStep;
    paint_modal_scrim(ctx);
    let chosen = crate::data::with_data_language(entry, data_language);
    egui::Area::new(egui::Id::new("data_prompt").with(step as u8))
        .anchor(egui::Align2::CENTER_CENTER, modal_center_offset(ctx) + crate::app::ui::theme::rise(ctx, egui::Id::new("data_prompt").with(step as u8)))
        .order(egui::Order::Foreground)
        .show(ctx, |ui| {
            egui::Frame::window(&ctx.style())
                .fill(glass_modal(pal().bg_card))
                .stroke(egui::Stroke::new(1.0_f32, pal().separator))
                .corner_radius(RADIUS_LG)
                .inner_margin(egui::vec2(20.0, 14.0))
                .show(ui, |ui| {
                    match step {
                        DataStep::Choice => choice_step(ui, entry, lang, commands),
                        DataStep::Language => language_step(ui, entry, data_language, lang, commands),
                        DataStep::Method => heavy_data_prompt(
                            ui,
                            &chosen,
                            chosen_language_label(entry, data_language, lang),
                            lang,
                            commands,
                        ),
                    }
                });
        });
}

/// Name of the chosen variant, only when the game offers more than one.
fn chosen_language_label(entry: &crate::data::AppEntry, choice: usize, lang: Language) -> Option<String> {
    if entry.game_data_languages.is_empty() {
        return None;
    }
    Some(match choice.checked_sub(1).and_then(|i| entry.game_data_languages.get(i)) {
        Some(l) => language_name(&l.language),
        None => lang.data_language_default(),
    })
}

fn language_step(
    ui: &mut egui::Ui,
    entry: &crate::data::AppEntry,
    selected: usize,
    lang: Language,
    commands: &mut Vec<AppCommand>,
) {
    ui.set_width(380.0);
    ui.label(egui::RichText::new(lang.data_language_title()).size(FONT_LARGE).strong().color(pal().text));
    ui.add_space(12.0);
    let options = std::iter::once((lang.data_language_default(), entry.data_size_bytes)).chain(
        entry.game_data_languages.iter().map(|l| (language_name(&l.language), l.size_bytes)),
    );
    for (i, (name, size)) in options.enumerate() {
        if language_row(ui, &name, size, i == selected) {
            commands.push(AppCommand::SelectDataLanguage(i));
        }
        ui.add_space(6.0);
    }
    ui.add_space(12.0);
    ui.horizontal(|ui| {
        if prompt_chip(ui, Glyph::Cross, &lang.data_language_continue(), true) {
            commands.push(AppCommand::ConfirmDataLanguage);
        }
        ui.add_space(10.0);
        if prompt_chip(ui, Glyph::Circle, lang.cancel_btn(), false) {
            commands.push(AppCommand::CancelDataPrompt);
        }
    });
}

/// One selectable line: radio + name, size on the right.
fn language_row(ui: &mut egui::Ui, name: &str, size: u64, selected: bool) -> bool {
    let size = (size > 0).then(|| crate::data::cache_manager::format_bytes(size));
    crate::app::ui::widgets::radio_row(ui, name, size.as_deref(), selected, selected)
}

/// First question: just the app (VPK), or the app plus its game data.
fn choice_step(
    ui: &mut egui::Ui,
    entry: &crate::data::AppEntry,
    lang: Language,
    commands: &mut Vec<AppCommand>,
) {
    ui.set_width(420.0);
    ui.label(egui::RichText::new(lang.data_choice_title()).size(FONT_LARGE).strong().color(pal().text));
    ui.add_space(8.0);
    let body = if crate::install::is_bg_queue_ready() {
        lang.tr("data-prompt-body-bg")
    } else {
        lang.data_prompt_body().to_owned()
    };
    ui.add(egui::Label::new(egui::RichText::new(body).size(FONT_BODY).color(pal().text_dim)).wrap());
    if entry.data_size_bytes > 0 {
        ui.add_space(4.0);
        ui.label(egui::RichText::new(entry.data_size_label()).size(FONT_BODY).strong().color(pal().warning));
    }
    ui.add_space(14.0);
    if prompt_chip(ui, Glyph::Cross, &lang.data_choice_with_data(), true) {
        commands.push(AppCommand::WantGameData);
    }
    ui.add_space(8.0);
    if prompt_chip(ui, Glyph::Triangle, &lang.data_choice_app_only(), false) {
        commands.push(AppCommand::InstallAppOnly);
    }
    ui.add(egui::Label::new(egui::RichText::new(lang.data_choice_app_only_hint()).size(FONT_SMALL).color(pal().text_faint)).wrap());
    ui.add_space(12.0);
    if prompt_chip(ui, Glyph::Circle, lang.cancel_btn(), false) {
        commands.push(AppCommand::CancelDataPrompt);
    }
}

/// Big data: two clearly separated ways to get it, each with its own button.
fn heavy_data_prompt(
    ui: &mut egui::Ui,
    entry: &crate::data::AppEntry,
    language: Option<String>,
    lang: Language,
    commands: &mut Vec<AppCommand>,
) {
    let url = format!("https://vitaforge.josephinoo.dev/apps/{}", entry.id);
    let path = entry.data_extract_path.as_deref().unwrap_or("ux0:data/");
    ui.set_width(640.0);
    let mut title = lang.data_heavy_title(&entry.data_size_label());
    if let Some(language) = language {
        title = format!("{title} · {language}");
    }
    ui.label(egui::RichText::new(title).size(FONT_LARGE).strong().color(pal().warning));
    ui.label(egui::RichText::new(lang.data_heavy_choose()).size(FONT_BODY).color(pal().text_dim));
    ui.add_space(12.0);
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = 0.0;
        option_card(ui, 220.0, |ui| {
            ui.label(egui::RichText::new(lang.data_heavy_vita_title()).size(FONT_BODY).strong().color(pal().text));
            ui.add_space(6.0);
            ui.add(egui::Label::new(egui::RichText::new(lang.data_heavy_vita_body()).size(FONT_SMALL).color(pal().text_dim)).wrap());
            ui.add_space(12.0);
            if prompt_chip(ui, Glyph::Triangle, &lang.data_heavy_download_here(), false) {
                commands.push(AppCommand::InstallCurrent);
            }
        });
        ui.add_space(12.0);
        option_card(ui, 360.0, |ui| {
            ui.label(egui::RichText::new(lang.data_heavy_pc_title()).size(FONT_BODY).strong().color(pal().warning));
            ui.add_space(6.0);
            let qr_size = 96.0;
            ui.horizontal_top(|ui| {
                paint_qr(ui, &url, qr_size);
                ui.add_space(10.0);
                ui.allocate_ui_with_layout(
                    egui::vec2(360.0 - qr_size - 10.0, 0.0),
                    egui::Layout::top_down(egui::Align::Min),
                    |ui| {
                        for step in lang.data_heavy_pc_steps(path) {
                            ui.add(egui::Label::new(egui::RichText::new(step).size(FONT_SMALL).color(pal().text_dim)).wrap());
                        }
                    },
                );
            });
            ui.add_space(6.0);
            ui.add(egui::Label::new(egui::RichText::new(&url).size(FONT_MICRO).color(pal().text_faint)).truncate());
            ui.add_space(8.0);
            if prompt_chip(ui, Glyph::Cross, &lang.data_heavy_pc_done(), true) {
                commands.push(AppCommand::InstallAppOnly);
            }
        });
    });
    ui.add_space(12.0);
    if prompt_chip(ui, Glyph::Circle, lang.cancel_btn(), false) {
        commands.push(AppCommand::CancelDataPrompt);
    }
}

fn option_card(ui: &mut egui::Ui, width: f32, add: impl FnOnce(&mut egui::Ui)) {
    egui::Frame::NONE
        .fill(pal().bg_deep)
        .stroke(egui::Stroke::new(1.0_f32, pal().separator))
        .corner_radius(RADIUS_MD)
        .inner_margin(egui::vec2(12.0, 10.0))
        .show(ui, |ui| {
            ui.allocate_ui_with_layout(
                egui::vec2(width, 0.0),
                egui::Layout::top_down(egui::Align::Min),
                |ui| {
                    ui.set_min_width(width);
                    ui.set_max_width(width);
                    add(ui);
                },
            );
        });
}

/// Native name for common codes; the font has no CJK glyphs, so those stay as codes.
fn language_name(code: &str) -> String {
    match code.split('-').next().unwrap_or(code) {
        "en" => "English".to_owned(),
        "es" => "Español".to_owned(),
        "fr" => "Français".to_owned(),
        "it" => "Italiano".to_owned(),
        "pt" => "Português".to_owned(),
        "de" => "Deutsch".to_owned(),
        _ => code.to_uppercase(),
    }
}

/// Draws `text` as a QR code (black modules on a white quiet zone) in a `side` px square.
pub(crate) fn paint_qr(ui: &mut egui::Ui, text: &str, side: f32) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(side, side), egui::Sense::hover());
    let painter = ui.painter();
    painter.rect_filled(rect, 4.0, egui::Color32::WHITE);
    // Encoding runs Reed-Solomon over the whole text: do it once per URL, not every frame.
    thread_local! {
        static MEMO: std::cell::RefCell<Option<(String, Option<qrcodegen::QrCode>)>> = const { std::cell::RefCell::new(None) };
    }
    let qr = MEMO.with(|memo| {
        let mut memo = memo.borrow_mut();
        if memo.as_ref().is_none_or(|(k, _)| k != text) {
            *memo = Some((text.to_owned(), qrcodegen::QrCode::encode_text(text, qrcodegen::QrCodeEcc::Medium).ok()));
        }
        memo.as_ref().and_then(|(_, qr)| qr.clone())
    });
    let Some(qr) = qr else {
        return;
    };
    let n = qr.size();
    let module = side / (n + 4) as f32; // 2-module quiet zone each side
    let origin = rect.min + egui::vec2(2.0 * module, 2.0 * module);
    for y in 0..n {
        for x in 0..n {
            if qr.get_module(x, y) {
                let min = origin + egui::vec2(x as f32 * module, y as f32 * module);
                painter.rect_filled(
                    egui::Rect::from_min_size(min, egui::vec2(module + 0.5, module + 0.5)),
                    0.0,
                    egui::Color32::BLACK,
                );
            }
        }
    }
}

/// Theme page: the facts and the install button on the left, a big preview on the right.
/// Themes have no ratings, comments or game data, so none of that is shown.
fn theme_detail(
    ui: &mut egui::Ui,
    icons: &IconCache,
    lang: Language,
    entry: &crate::data::AppEntry,
    state: InstallState,
    install: Option<&crate::install::Progress>,
    install_modal: bool,
    width: f32,
    apps: &[crate::data::AppEntry],
    dep_job: Option<(&str, &crate::install::Progress)>,
    queued: &[&str],
    detail_focus: DetailFocus,
    commands: &mut Vec<AppCommand>,
) {
    let gap = 18.0;
    let col_w = ((width - gap) / 2.0).floor();
    ui.horizontal_top(|ui| {
        ui.allocate_ui_with_layout(egui::vec2(col_w, 0.0), egui::Layout::top_down(egui::Align::Min), |ui| {
            ui.set_max_width(col_w);
            ui.add(egui::Label::new(egui::RichText::new(&entry.name).size(FONT_HEADLINE).strong().color(pal().text)).wrap());
            // The list only knows "psvt.ovh"; the real author comes with the detail page. Keep the line's
            // height so nothing below jumps when it arrives.
            if entry.overview.is_empty() && entry.author == "psvt.ovh" {
                ui.add_space(FONT_BODY + 6.0);
            } else if ui
                .add(egui::Button::new(egui::RichText::new(&entry.author).size(FONT_BODY).strong().color(pal().accent_soft)).frame(false))
                .clicked()
            {
                commands.push(AppCommand::MoreByAuthor(entry.author.clone()));
            }
            ui.add_space(4.0);
            // The list row's subtitle is "a, b" tags for most themes but a free-text sentence for some.
            // The detail page later rewrites real tags as "#a  #b". Tags are short; anything longer is
            // a description, shown as plain text instead of one giant chip.
            let tags: Vec<String> = if entry.description.contains('#') {
                entry.description.split('#').map(|t| t.trim().to_owned()).collect()
            } else {
                entry.description.split(',').map(|t| t.trim().to_owned()).collect()
            };
            let looks_like_tags = tags.iter().all(|t| t.chars().count() <= 28);
            if looks_like_tags {
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = egui::vec2(4.0, 4.0);
                    for tag in tags.iter().filter(|t| !t.is_empty()).take(8).map(|t| format!("#{t}")) {
                        let galley = ui.fonts(|f| f.layout_no_wrap(tag, font(FONT_MICRO), pal().accent_soft));
                        let rect = ui.allocate_exact_size(egui::vec2(galley.size().x + 12.0, 16.0), egui::Sense::hover()).0;
                        ui.painter().rect_filled(rect, RADIUS_XS, pal().accent_soft.gamma_multiply(0.18));
                        ui.painter().galley(rect.center() - galley.size() / 2.0, galley, pal().accent_soft);
                    }
                });
            } else {
                ui.add(egui::Label::new(egui::RichText::new(entry.description.trim()).size(FONT_SMALL).color(pal().text_dim)).wrap());
            }
            ui.add_space(12.0);
            theme_stats(ui, lang, entry);
            ui.add_space(14.0);
            if !install_modal {
                install_action(ui, lang, entry, state, install, true, commands);
                ui.add_space(6.0);
            }
            if entry.platform == crate::data::Platform::Theme && state != InstallState::Absent {
                ui.label(egui::RichText::new(lang.tr("theme-apply-hint")).size(FONT_SMALL).color(pal().success));
                ui.add_space(6.0);
            }
            if install.is_none() {
                let secondary = detail_actions::secondary(entry, state);
                let tertiary = detail_actions::tertiary(entry, state);
                ui.horizontal(|ui| {
                    if let Some(action) = secondary
                        && action_chip(ui, Glyph::Triangle, action_label(lang, action))
                    {
                        commands.push(if action == DetailAction::Open {
                            AppCommand::LaunchCurrent
                        } else {
                            AppCommand::InstallCurrent
                        });
                    }
                    if let Some(action) = tertiary
                        && action_chip(ui, Glyph::Square, action_label(lang, action))
                    {
                        commands.push(AppCommand::UninstallCurrent);
                    }
                });
            }
            // Validation and the date added go underneath.
            let extra: Vec<_> = entry.overview.iter().filter(|(k, _)| k != "Source").collect();
            if !extra.is_empty() {
                ui.add_space(10.0);
                for (key, value) in extra {
                    info_row(ui, key, value);
                }
            }
        });
        ui.add_space(gap);
        ui.allocate_ui_with_layout(egui::vec2(col_w, 0.0), egui::Layout::top_down(egui::Align::Min), |ui| {
            ui.set_max_width(col_w);
            // ROMs have no screenshots: the emulator they need goes there.
            if entry.source_catalog == "roms" {
                requirements_block(ui, lang, entry, state, apps, dep_job, queued, detail_focus, commands);
                return;
            }
            let (rect, response) = ui.allocate_exact_size(egui::vec2(col_w, (col_w * 9.0 / 16.0).floor()), egui::Sense::click());
            if let Some(url) = entry.screenshot_urls.first() {
                draw_screenshot(ui, icons, rect, url, entry.category, true, lang);
                if response.clicked() {
                    commands.push(AppCommand::OpenScreenshot(0));
                }
            }
        });
    });
    ui.add_space(20.0);
}

/// Downloads / size / version / added, in one card. A cell with no value is left out instead of
/// showing "0 KB" or "-" (psvt.ovh doesn't always give a size).
fn theme_stats(ui: &mut egui::Ui, lang: Language, entry: &crate::data::AppEntry) {
    // Until the theme's page answers there is no size or version; hold their places with "..." so the
    // card doesn't grow cell by cell. Once it has answered, a missing value just drops its cell.
    let answered = !entry.overview.is_empty();
    let mut cells: Vec<(String, String)> = vec![(short_count(entry.downloads), lang.downloads().to_owned())];
    if entry.size_bytes > 0 {
        cells.push((entry.size_label(), lang.size().to_owned()));
    } else if !answered {
        cells.push(("...".to_owned(), lang.size().to_owned()));
    }
    if !entry.version.trim().is_empty() {
        cells.push((entry.version.trim().to_owned(), lang.version().to_owned()));
    } else if !answered {
        cells.push(("...".to_owned(), lang.version().to_owned()));
    }
    let width = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(egui::vec2(width, 50.0), egui::Sense::hover());
    ui.painter().rect_filled(rect, CARD_RADIUS, glass(pal().bg_card));
    ui.painter().rect_stroke(rect, CARD_RADIUS, egui::Stroke::new(1.0_f32, pal().separator), egui::StrokeKind::Inside);
    let cell_w = width / cells.len() as f32;
    for (index, (value, caption)) in cells.iter().enumerate() {
        let x = rect.left() + cell_w * index as f32;
        if index > 0 {
            ui.painter().line_segment(
                [egui::pos2(x, rect.top() + 10.0), egui::pos2(x, rect.bottom() - 10.0)],
                egui::Stroke::new(1.0_f32, pal().separator),
            );
        }
        let center_x = x + cell_w / 2.0;
        ui.painter().text(egui::pos2(center_x, rect.top() + 18.0), egui::Align2::CENTER_CENTER, value, font(FONT_TITLE), pal().text);
        ui.painter().text(egui::pos2(center_x, rect.top() + 36.0), egui::Align2::CENTER_CENTER, caption, font(FONT_SMALL), pal().text_faint);
    }
}
