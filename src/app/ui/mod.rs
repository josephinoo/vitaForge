pub mod chrome_icons;
pub mod detail;
pub mod downloads;
pub mod footer;
pub mod grid;
pub mod header;
pub mod home;
pub mod loading;
pub mod news;
pub mod roms;
pub mod send;
pub mod settings;
pub mod sidebar;
pub mod theme;
pub mod widgets;

pub use theme::{apply_theme, GRID_COLUMNS};

use crate::app::i18n::Language;
use crate::app::icons::IconCache;
use crate::app::{App, AppState, CatalogState, SELF_UPDATE_ID};
use crate::data::{Category, SortOrder};
use crate::input::{AppCommand, ContentTypeGroup, StoreTab};
use crate::install::installed::InstalledIndex;

use self::detail::detail_screen;
use self::footer::{button_hints, status_note};
use self::grid::catalog_grid;
use self::header::catalog_header;
use self::loading::loading_screen;
use self::settings::{settings_page, SettingsView};
use self::sidebar::catalog_sidebar;
use self::theme::*;
use self::widgets::*;

pub(crate) enum UpdateAllUi {
    Hidden,
    Available(usize),
    Running(String),
}

pub fn build_ui(ctx: &egui::Context, app: &App) -> Vec<AppCommand> {
    theme::sync_visuals(ctx);
    theme::set_lively(ctx, app.last_input_at.elapsed() < theme::LIVELY_AFTER_INPUT);
    let self_update = app.self_update.as_ref();
    // Fades and slides the settings modal in; snaps back to 0 while it is closed.
    let appear = ctx.animate_bool_with_time(
        egui::Id::new("settings_appear"),
        matches!(app.state, AppState::Settings { .. }),
        if matches!(app.state, AppState::Settings { .. }) { 0.15 } else { 0.0 },
    );
    let mut commands = match &app.state {
        AppState::Loading => loading_screen(
            ctx,
            app.lang,
            app.pending_catalog.is_some() && app.load_rx.is_none(),
            app.install.as_ref().map(|j| &j.progress),
            self_update,
        ),
        AppState::Catalog(catalog) => {
            catalog_view(ctx, app, catalog)
        }
        AppState::Detail {
            app: entry,
            scroll_delta,
            comments,
            comments_loaded,
            comment_entry_requested,
            lightbox,
            data_prompt,
            data_language,
            data_step,
            uninstall_prompt,
            clash_prompt,
            detail_focus,
            verified_tab,
            previous,
        } => {
            let foreground = app.install.as_ref().is_some_and(|job| job.app_id == entry.id);
            let progress = app
                .install
                .as_ref()
                .filter(|job| job.app_id == entry.id)
                .map(|job| shown_progress(job).clone())
                .or_else(|| app.is_queued(entry).then_some(crate::install::Progress::Queued))
                // a background job for this title shows on the same button, so it no longer reads "Install"
                .or_else(|| {
                    downloads::in_flight(&entry.name).map(|row| {
                        let is_data = row.title.ends_with(" (Data)");
                        if row.paused || row.section == downloads::Section::Queued {
                            if is_data {
                                crate::install::Progress::DataQueued
                            } else {
                                crate::install::Progress::Queued
                            }
                        } else if row.phase == "dl-phase-extracting" {
                            crate::install::Progress::Extracting {
                                done: (row.done_bytes / (1024 * 1024)) as u32,
                                total: (row.total_bytes / (1024 * 1024)) as u32,
                                file: 0,
                                files: 0,
                            }
                        } else if is_data {
                            crate::install::Progress::DownloadingData {
                                received: row.done_bytes,
                                total: (row.total_bytes > 0).then_some(row.total_bytes),
                                elapsed_secs: 0,
                            }
                        } else {
                            crate::install::Progress::Downloading {
                                received: row.done_bytes,
                                total: (row.total_bytes > 0).then_some(row.total_bytes),
                                elapsed_secs: 0,
                            }
                        }
                    })
                });
            let mut commands = detail_screen(
                ctx,
                detail::DetailScreen {
                    icons: &app.icons,
                    installed: &app.installed,
                    lang: app.lang,
                    entry,
                    install: progress.as_ref(),
                    install_modal: foreground,
                    cancel_armed: app.cancel_armed(),
                    scroll_delta: *scroll_delta,
                    comments,
                    comments_loaded: *comments_loaded,
                    verification: app.verification.as_ref().filter(|(id, _)| *id == entry.id).map(|(_, v)| v),
                    comment_entry_requested: *comment_entry_requested,
                    lightbox: *lightbox,
                    data_prompt: *data_prompt,
                    data_language: *data_language,
                    data_step: *data_step,
                    uninstall_prompt: *uninstall_prompt,
                    other_modal: clash_prompt.is_some() || app.downloads_modal,
                    report_notice: app.report_notice.as_deref(),
                    apps: &previous.apps,
                    dep_job: app.install
                    .as_ref()
                    .filter(|job| job.app_id != entry.id)
                    .map(|job| (job.app_id.as_str(), &job.progress)),
                    queued: app.install_queue.iter().map(|q| q.id.as_str()).collect(),
                    detail_focus: *detail_focus,
                    verified_tab: *verified_tab,
                    report_modal: app.report_modal,
                    report_choice: app.report_choice,
                    verify_modal: app.verify_modal.as_ref(),
                    dimmed: app.is_dimmed(),
                },
            );
            if let Some(other) = clash_prompt {
                detail::clash_modal(ctx, app.lang, other, &mut commands);
            }
            commands
        }
        AppState::Settings { nav, previous } => {
            // The catalog still draws the footer hints; the page covers the rest.
            let mut commands = catalog_view(ctx, app, previous);
            commands.extend(settings_page(
                ctx,
                SettingsView {
                    lang: app.lang,
                    nav,
                    catalog_count: previous.apps.len(),
                    stats: &app.cache_stats,
                    cache_notice: app.cache_notice.as_deref(),
                    install_notifications: app.install_notifications,
                    queue_without_asking: app.queue_without_asking,
                    sound_effects: app.audio.is_enabled(),
                    psp_install_target: app.psp_install_target,
                    psp_storage: app.psp_storage,
                    roms_dirs: &app.roms_dirs,
                    purge_armed: app.purge_armed,
                    logout_armed: app.logout_armed,
                    plugins: settings::PluginsView {
                        tai: app.tai.as_ref(),
                        outdated: &app.tai_outdated,
                        pending_reboot: app.pending_reboot,
                        reboot_armed: app.reboot_armed,
                        armed: app.tai_armed,
                        notice: app.tai_notice.as_deref(),
                        notice_error: app.tai_notice_error,
                    },
                    auth_form: &app.auth_form,
                    auth_busy: app.auth_busy,
                    auth_status: app.auth_status_message.as_ref(),
                    verifier_status: app.verifier_status.as_deref(),
                    appear,
                },
            ));
            commands
        }
    };
    if let Some(picker) = app.filter_picker {
        filter_picker_modal(ctx, app, picker, &mut commands);
    }
    if app.downloads_modal {
        downloads::modal(ctx, app.lang, &app.download_rows(), app.downloads_cursor, app.cancel_armed(), &mut commands);
    }
    if let Some(entry) = &app.queue_prompt {
        let current = app.install.as_ref().map_or("", |job| job.title.as_str());
        queue_prompt_modal(ctx, app.lang, &entry.name, current, &mut commands);
    }
    if let Some(count) = app.update_all_prompt {
        update_all_modal(ctx, app.lang, count, &mut commands);
    }
    if let Some(view) = app.news_view {
        news::news_modal(ctx, app.lang, &app.news, &app.news_seen.read, view, &mut commands);
    }
    if app.urgent_open() {
        news::urgent_modal(ctx, app.lang, &app.urgent_items(), app.urgent_cursor, app.urgent_scroll, &mut commands);
    }
    if app.news_loading() {
        // the answer is polled in tick: keep a slow frame coming until it lands
        ctx.request_repaint_after(std::time::Duration::from_millis(500));
    }
    if app.bg_plugin_prompt.is_some() {
        bg_plugin_modal(ctx, app.lang, crate::install::bg_plugin::status(), &mut commands);
    }
    if let Some(job) = &app.send_job {
        send::modal(ctx, app.lang, job, &mut commands);
    }
    if let Some(job) = &app.net_test_job {
        send::net_test_modal(ctx, app.lang, job, &mut commands);
    }
    app.icons.maintain(ctx);
    if app.icons.rate_limited_for().is_some() {
        ctx.request_repaint_after(std::time::Duration::from_secs(1));
    }
    if app.self_update_prompt && let Some(info) = &app.self_update {
        self_update_modal(ctx, app.lang, &info.tag, &mut commands);
    } else if let Some(job) = app.install.as_ref().filter(|job| job.app_id == SELF_UPDATE_ID) {
        crate::app::ui::detail::install_progress_modal_opt(
            ctx,
            app.lang,
            &job.title,
            shown_progress(job),
            shown_progress(job).is_cancellable(),
            app.cancel_armed(),
            app.is_dimmed(),
            false,
            &mut commands,
        );
    }
    if let Some((text, art, at)) = &app.toast {
        let art = art.as_deref().and_then(|url| app.icons.get_sized(ctx, url, crate::app::icons::MAX_ICON_SIDE));
        theme::toast(ctx, text, art.map(|t| t.id()), at.elapsed());
    }
    theme::fade_out_closed_modals(ctx);
    // Idle while an install (or the queue) runs: the OLED saver over whatever screen is open.
    // A still screen (Home) asks for no frames, so ask for the one that turns the saver on.
    if app.install_busy() && !app.is_dimmed() {
        ctx.request_repaint_after(App::DIM_AFTER.saturating_sub(app.last_input_at.elapsed()));
    }
    if app.is_dimmed()
        && let Some(job) = &app.install
    {
        crate::app::ui::detail::saver_screen(ctx, app.lang, &job.title, shown_progress(job), app.queued_count());
    }
    commands
}

/// The job's progress, or "cancelling" while the worker is still winding down.
fn shown_progress(job: &crate::app::InstallJob) -> &crate::install::Progress {
    if job.progress.is_cancellable() && job.cancel.load(std::sync::atomic::Ordering::Relaxed) {
        &crate::install::Progress::Cancelling
    } else {
        &job.progress
    }
}

/// "Update all" pressed: nothing starts until ✕.
fn update_all_modal(ctx: &egui::Context, lang: Language, count: usize, commands: &mut Vec<AppCommand>) {
    use crate::input::InputCommand;
    news::scrim(ctx, "update_all_scrim", commands);
    news::card(ctx, "update_all_prompt", pal().accent, 380.0, |ui| {
        ui.vertical_centered(|ui| {
            ui.label(egui::RichText::new(lang.tr("update-all-ask-title")).size(theme::FONT_LARGE).strong().color(pal().text));
            ui.add_space(8.0);
            let body = lang.tr_args("update-all-ask-body", &[("count", &count.to_string())]);
            ui.label(egui::RichText::new(body).size(FONT_BODY).color(pal().text_dim));
            ui.add_space(18.0);
            crate::app::ui::widgets::centered_row(ui, |ui| {
                if self::detail::prompt_chip(ui, Glyph::Cross, lang.update(), true) {
                    commands.push(AppCommand::Input(InputCommand::Confirm));
                }
                ui.add_space(10.0);
                if self::detail::prompt_chip(ui, Glyph::Circle, lang.cancel_btn(), false) {
                    commands.push(AppCommand::Input(InputCommand::Back));
                }
            });
        });
    });
}

/// Install pressed while another runs: queue it (✕), put it first (△) or drop it (○).
fn queue_prompt_modal(ctx: &egui::Context, lang: Language, title: &str, current: &str, commands: &mut Vec<AppCommand>) {
    use crate::input::InputCommand;
    egui::Area::new(egui::Id::new("queue_prompt_scrim"))
        .fixed_pos(egui::Pos2::ZERO)
        .order(egui::Order::Middle)
        .show(ctx, |ui| {
            let screen = ui.ctx().screen_rect();
            let (bg, response) = ui.allocate_exact_size(screen.size(), egui::Sense::click());
            ui.painter().rect_filled(bg, 0.0, egui::Color32::from_black_alpha(175));
            if response.clicked() {
                commands.push(AppCommand::Input(InputCommand::Back));
            }
        });
    egui::Area::new(egui::Id::new("queue_prompt"))
        .anchor(egui::Align2::CENTER_CENTER, theme::rise(ctx, egui::Id::new("queue_prompt")))
        .order(egui::Order::Foreground)
        .show(ctx, |ui| {
            egui::Frame::window(&ctx.style())
                .fill(theme::glass_modal(theme::pal().bg_card))
                .stroke(egui::Stroke::new(1.5_f32, theme::pal().accent))
                .corner_radius(theme::RADIUS_LG)
                .inner_margin(egui::vec2(28.0, 20.0))
                .show(ui, |ui| {
                    ui.set_width(440.0);
                    ui.vertical_centered(|ui| {
                        ui.label(egui::RichText::new(lang.tr("queue-prompt-title")).size(theme::FONT_LARGE).strong().color(theme::pal().text));
                        ui.add_space(8.0);
                        let body = lang.tr_args("queue-prompt-body", &[("title", title), ("current", current)]);
                        ui.label(egui::RichText::new(body).size(theme::FONT_BODY).color(theme::pal().text_dim));
                        ui.add_space(8.0);
                        ui.label(egui::RichText::new(lang.tr("queue-prompt-setting")).size(theme::FONT_SMALL).color(theme::pal().text_dim));
                        ui.add_space(18.0);
                        crate::app::ui::widgets::centered_row(ui, |ui| {
                            if self::detail::prompt_chip(ui, self::widgets::Glyph::Cross, &lang.tr("queue-prompt-add"), true) {
                                commands.push(AppCommand::Input(InputCommand::Confirm));
                            }
                            ui.add_space(10.0);
                            if self::detail::prompt_chip(ui, self::widgets::Glyph::Triangle, &lang.tr("queue-prompt-next"), false) {
                                commands.push(AppCommand::CycleCategoryFilter);
                            }
                            ui.add_space(10.0);
                            if self::detail::prompt_chip(ui, self::widgets::Glyph::Circle, lang.cancel_btn(), false) {
                                commands.push(AppCommand::Input(InputCommand::Back));
                            }
                        });
                    });
                });
        });
}

fn bg_plugin_modal(ctx: &egui::Context, lang: Language, status: crate::install::bg_plugin::PluginStatus, commands: &mut Vec<AppCommand>) {
    use crate::input::InputCommand;
    use crate::install::bg_plugin::PluginStatus;
    let (title_key, confirm_key) = match status {
        PluginStatus::UpdateAvailable => ("bgp-title-update", "bgp-confirm-update"),
        PluginStatus::NotInstalled => ("bgp-title-offer", "bgp-confirm-install"),
        PluginStatus::Active | PluginStatus::NeedsReboot => ("bgp-title-offer", "bgp-confirm-enable"),
    };
    egui::Area::new(egui::Id::new("bg_plugin_modal_scrim"))
        .fixed_pos(egui::Pos2::ZERO)
        .order(egui::Order::Middle)
        .show(ctx, |ui| {
            let screen = ui.ctx().screen_rect();
            let (bg, response) = ui.allocate_exact_size(screen.size(), egui::Sense::click());
            ui.painter()
                .rect_filled(bg, 0.0, egui::Color32::from_black_alpha(175));
            if response.clicked() {
                commands.push(AppCommand::Input(InputCommand::Back));
            }
        });
    egui::Area::new(egui::Id::new("bg_plugin_modal"))
        .anchor(egui::Align2::CENTER_CENTER, crate::app::ui::theme::rise(ctx, egui::Id::new("bg_plugin_modal")))
        .order(egui::Order::Foreground)
        .show(ctx, |ui| {
            egui::Frame::window(&ctx.style())
                .fill(theme::glass_modal(theme::pal().bg_card))
                .stroke(egui::Stroke::new(1.5_f32, theme::pal().accent))
                .corner_radius(theme::RADIUS_LG)
                .inner_margin(egui::vec2(28.0, 20.0))
                .show(ui, |ui| {
                    ui.set_width(400.0);
                    ui.vertical_centered(|ui| {
                        let title = lang.tr(title_key);
                        ui.label(
                            egui::RichText::new(title)
                                .size(theme::FONT_LARGE)
                                .strong()
                                .color(theme::pal().text),
                        );
                        ui.add_space(4.0);
                        ui.label(
                            egui::RichText::new(lang.tr("bgp-beta"))
                                .size(theme::FONT_SMALL)
                                .strong()
                                .color(theme::pal().warning),
                        );
                        ui.add_space(12.0);
                        // what changes, what doesn't, and the cost: one line each so the reboot isn't a surprise
                        let mut points = vec![("bgp-point-data", theme::pal().text), ("bgp-point-vita", theme::pal().text_dim)];
                        if !matches!(status, PluginStatus::Active | PluginStatus::NeedsReboot) {
                            points.push(("bgp-point-reboot", theme::pal().warning));
                        }
                        for (key, color) in points {
                            ui.label(egui::RichText::new(format!("- {}", lang.tr(key))).size(theme::FONT_BODY).color(color));
                            ui.add_space(4.0);
                        }
                        ui.add_space(6.0);
                        ui.label(egui::RichText::new(lang.tr("bgp-later")).size(theme::FONT_SMALL).color(theme::pal().text_dim));
                        ui.add_space(18.0);
                        crate::app::ui::widgets::centered_row(ui, |ui| {
                            // drawn button icons: the UI font has no ✕ ○ glyphs (showed as a box and an "O")
                            let confirm = lang.tr(confirm_key);
                            if self::detail::prompt_chip(ui, self::widgets::Glyph::Cross, &confirm, true) {
                                commands.push(AppCommand::Input(InputCommand::Confirm));
                            }
                            ui.add_space(12.0);
                            if self::detail::prompt_chip(ui, self::widgets::Glyph::Circle, &lang.tr("bgp-not-now"), false) {
                                commands.push(AppCommand::Input(InputCommand::Back));
                            }
                        });
                    });
                });
        });
}

fn self_update_modal(
    ctx: &egui::Context,
    lang: Language,
    tag: &str,
    commands: &mut Vec<AppCommand>,
) {
    let tag = if tag.starts_with('v') || tag.starts_with('V') {
        tag.to_owned()
    } else {
        format!("v{tag}")
    };
    egui::Area::new(egui::Id::new("self_update_modal_scrim"))
        .fixed_pos(egui::Pos2::ZERO)
        .order(egui::Order::Middle)
        .show(ctx, |ui| {
            let screen = ui.ctx().screen_rect();
            let (bg, response) = ui.allocate_exact_size(screen.size(), egui::Sense::click());
            ui.painter()
                .rect_filled(bg, 0.0, egui::Color32::from_black_alpha(175));
            if response.clicked() {
                commands.push(AppCommand::DismissSelfUpdate);
            }
        });
    egui::Area::new(egui::Id::new("self_update_modal"))
        .anchor(egui::Align2::CENTER_CENTER, crate::app::ui::theme::rise(ctx, egui::Id::new("self_update_modal")))
        .order(egui::Order::Foreground)
        .show(ctx, |ui| {
            egui::Frame::window(&ctx.style())
                .fill(theme::glass_modal(theme::pal().bg_card))
                .stroke(egui::Stroke::new(1.5_f32, theme::pal().accent))
                .corner_radius(theme::RADIUS_LG)
                .inner_margin(egui::vec2(28.0, 20.0))
                .show(ui, |ui| {
                    ui.set_width(360.0);
                    ui.vertical_centered(|ui| {
                        ui.label(
                            egui::RichText::new("VitaForge")
                                .size(theme::FONT_LARGE)
                                .strong()
                                .color(theme::pal().text),
                        );
                        ui.add_space(8.0);
                        let title = format!("{} {tag}", lang.update_available());
                        ui.label(
                            egui::RichText::new(title)
                                .size(theme::FONT_BODY)
                                .strong()
                                .color(theme::pal().text),
                        );
                        ui.add_space(20.0);
                        ui.with_layout(egui::Layout::top_down(egui::Align::Center), |ui| {
                            crate::app::ui::widgets::centered_row(ui, |ui| {
                                if crate::app::ui::detail::prompt_chip(ui, Glyph::Cross, lang.update(), true) {
                                    commands.push(AppCommand::SelfUpdate);
                                }
                                ui.add_space(14.0);
                                if crate::app::ui::detail::prompt_chip(ui, Glyph::Circle, lang.cancel_btn(), false) {
                                    commands.push(AppCommand::DismissSelfUpdate);
                                }
                            });
                        });
                    });
                });
        });
}

fn filter_picker_modal(
    ctx: &egui::Context,
    app: &App,
    picker: crate::app::FilterPicker,
    commands: &mut Vec<AppCommand>,
) {
    use crate::app::PickerTarget;
    let lang = app.lang;
    let (options, _) = app.picker_options(picker.target);
    let region = picker.target == PickerTarget::RomRegion;
    let title = lang.tr(if region { "filter-region" } else { "filter-genre" });
    egui::Area::new(egui::Id::new("filter_picker_scrim"))
        .fixed_pos(egui::Pos2::ZERO)
        .order(egui::Order::Middle)
        .show(ctx, |ui| {
            let screen = ui.ctx().screen_rect();
            let (bg, response) = ui.allocate_exact_size(screen.size(), egui::Sense::click());
            ui.painter().rect_filled(bg, 0.0, egui::Color32::from_black_alpha(175));
            if response.clicked() {
                commands.push(AppCommand::CloseFilterPicker);
            }
        });
    egui::Area::new(egui::Id::new("filter_picker"))
        .anchor(egui::Align2::CENTER_CENTER, crate::app::ui::theme::rise(ctx, egui::Id::new("filter_picker")))
        .order(egui::Order::Foreground)
        .show(ctx, |ui| {
            egui::Frame::window(&ctx.style())
                .fill(theme::glass_modal(pal().bg_card))
                .stroke(egui::Stroke::new(1.5_f32, pal().accent_soft))
                .corner_radius(RADIUS_LG)
                .inner_margin(egui::vec2(16.0, 12.0))
                .show(ui, |ui| {
                    ui.set_width(360.0);
                    ui.label(egui::RichText::new(title).size(FONT_LARGE).strong().color(pal().text));
                    ui.add_space(6.0);
                    egui::ScrollArea::vertical().max_height(344.0).auto_shrink([false, true]).show(ui, |ui| {
                        ui.spacing_mut().item_spacing.y = 2.0;
                        for row in 0..=options.len() {
                            let label = match row.checked_sub(1).map(|i| &options[i]) {
                                None if region => lang.tr("filter-all-regions"),
                                None => lang.all_genres_label(),
                                Some((name, count)) if region => format!("{} ({count})", lang.region_label(name)),
                                Some((name, count)) => format!("{} ({count})", lang.genre_label(name)),
                            };
                            let (rect, response) = ui.allocate_exact_size(
                                egui::vec2(ui.available_width(), 41.0),
                                egui::Sense::click(),
                            );
                            let focused = row == picker.cursor;
                            if focused {
                                ui.painter().rect_filled(rect, RADIUS_SM, pal().primary);
                                crate::app::ui::widgets::scroll_on_focus_arrival(ui, &response);
                            }
                            ui.painter().text(
                                rect.left_center() + egui::vec2(12.0, 0.0),
                                egui::Align2::LEFT_CENTER,
                                label,
                                font(FONT_BODY),
                                if focused { egui::Color32::WHITE } else { pal().text },
                            );
                            if response.clicked() {
                                commands.push(AppCommand::PickFilter(row));
                            }
                        }
                    });
                });
        });
}

fn catalog_view(
    ctx: &egui::Context,
    app: &App,
    catalog: &CatalogState,
) -> Vec<AppCommand> {
    if catalog.scroll_to_selected {
        app.icons.note_scrolling();
    }
    let update_all = match app.update_all_label() {
        Some(label) => UpdateAllUi::Running(label),
        None => match app.updatable_count(&catalog.apps) {
            0 => UpdateAllUi::Hidden,
            updatable => UpdateAllUi::Available(updatable),
        },
    };
    catalog_screen(
        ctx,
        CatalogScreen {
            icons: &app.icons,
            installed: &app.installed,
            lang: app.lang,
            apps: &catalog.apps,
            filtered_indices: &catalog.filtered_indices,
            search_query: &catalog.search_query,
            search_active: catalog.search_requested,
            category_filter: catalog.category_filter,
            content_type_group: catalog.content_type_group,
            favorites_filter: catalog.favorites_filter,
            genre_filter: catalog.genre_filter.as_deref(),
            sort_order: catalog.sort_order,
            sort_direction: catalog.sort_direction,
            selected: catalog
            .selection_active
            .then_some(catalog.selected)
            .filter(|_| catalog.focus_pane == crate::app::FocusPane::Grid),
            scroll_to_selected: catalog.scroll_to_selected,
            scroll_reset: catalog.scroll_reset,
            category_counts: &catalog.group_category_counts,
            group_total: catalog.group_total,
            genre_counts: &catalog.genre_counts,
            tab: catalog.tab,
            show_sidebar: catalog.shows_sidebar(),
            sidebar_focus: catalog.focus_pane == crate::app::FocusPane::Sidebar,
            home_focus: match catalog.focus_pane {
            crate::app::FocusPane::HomeLead(lead) => Some(lead),
            _ => None,
        },
            sidebar_cursor: catalog.sidebar_cursor,
            update_all: &update_all,
            settings_open: matches!(app.state, crate::app::AppState::Settings { .. }),
            settings_level: match &app.state {
            crate::app::AppState::Settings { nav, .. } if nav.sub.is_some() || nav.moving => SettingsLevel::SubPage,
            crate::app::AppState::Settings { nav, .. } if nav.rail => SettingsLevel::Rail,
            _ => SettingsLevel::Rows,
        },
            self_update_prompt: app.self_update_prompt,
            picking: app.filter_picker.is_some(),
            roms_view_data: app.roms.view(),
            app_jobs: app.app_jobs(),
            news_unread: (!app.news.is_empty()).then(|| app.unread_news()),
        },
    )
}

/// Where the focus is inside Settings, for the footer's ✕ / ○ words.
#[derive(Clone, Copy)]
enum SettingsLevel {
    Rail,
    Rows,
    SubPage,
}

/// What the catalog page draws this frame.
struct CatalogScreen<'a> {
    icons: &'a IconCache,
    installed: &'a InstalledIndex,
    lang: Language,
    apps: &'a [crate::data::AppEntry],
    filtered_indices: &'a [usize],
    search_query: &'a str,
    search_active: bool,
    category_filter: Option<Category>,
    content_type_group: ContentTypeGroup,
    favorites_filter: bool,
    genre_filter: Option<&'a str>,
    sort_order: SortOrder,
    sort_direction: crate::data::SortDirection,
    selected: Option<usize>,
    scroll_to_selected: bool,
    scroll_reset: bool,
    category_counts: &'a [(Category, usize)],
    group_total: usize,
    genre_counts: &'a [(String, usize)],
    tab: StoreTab,
    show_sidebar: bool,
    sidebar_focus: bool,
    home_focus: Option<crate::app::HomeLeadFocus>,
    sidebar_cursor: usize,
    update_all: &'a UpdateAllUi,
    settings_open: bool,
    settings_level: SettingsLevel,
    self_update_prompt: bool,
    picking: bool,
    roms_view_data: self::roms::RomsView<'a>,
    app_jobs: Option<(usize, Option<f32>)>,
    /// None: nothing published in this language; Some(unread)
    news_unread: Option<usize>,
}

fn catalog_screen(ctx: &egui::Context, view: CatalogScreen<'_>) -> Vec<AppCommand> {
    let CatalogScreen {
        icons, installed, lang, apps, filtered_indices, search_query, search_active, category_filter,
        content_type_group, favorites_filter, genre_filter, sort_order, sort_direction, selected,
        scroll_to_selected, scroll_reset, category_counts, group_total, genre_counts, tab, show_sidebar,
        sidebar_focus, home_focus, sidebar_cursor, update_all, settings_open, settings_level,
        self_update_prompt, picking, roms_view_data, app_jobs, news_unread,
    } = view;
    let mut commands = Vec::new();
    let update_all_hint = match update_all {
        UpdateAllUi::Available(count) if tab == StoreTab::Updates => lang.update_all(*count),
        _ => String::new(),
    };
    let home = tab == StoreTab::Categories && content_type_group == ContentTypeGroup::Home;
    // ○ only does something here when there is a sidebar focus, search or filter to leave.
    let can_go_back = sidebar_focus
        || search_active
        || !search_query.is_empty()
        || (tab == StoreTab::Categories && (category_filter.is_some() || favorites_filter));
    let roms_genre = lang.tr("filter-genre");
    let roms_region = lang.tr("filter-region");
    let retry = lang.tr("roms-retry");
    let settings_exit = lang.tr("settings-exit");
    let settings_sections = lang.tr("settings-sections");
    let downloads = lang.tr("dl-title");
    let mut hints = if picking {
        vec![(Glyph::Cross, lang.btn_choose()), (Glyph::Circle, lang.btn_back())]
    } else if self_update_prompt {
        vec![
            (Glyph::Cross, lang.update()),
            (Glyph::Circle, lang.btn_back()),
        ]
    } else if settings_open {
        // ○ names the level it goes back to: Settings closes, the section list, or the section
        let (cross, circle) = match settings_level {
            SettingsLevel::Rail => (lang.btn_open(), settings_exit.as_str()),
            SettingsLevel::Rows => (lang.btn_choose(), settings_sections.as_str()),
            SettingsLevel::SubPage => (lang.btn_choose(), lang.btn_back()),
        };
        vec![(Glyph::Cross, cross), (Glyph::Circle, circle), (Glyph::Shoulders, settings_sections.as_str())]
    } else {
        vec![
            (
                Glyph::Cross,
                if tab == StoreTab::Roms && roms_view_data.failed { retry.as_str() } else { lang.btn_open() },
            ),
            (Glyph::Circle, lang.btn_back()),
            (
                Glyph::Triangle,
                if update_all_hint.is_empty() {
                    if tab == StoreTab::Roms { roms_genre.as_str() } else { lang.btn_filter() }
                } else {
                    update_all_hint.as_str()
                },
            ),
            (Glyph::Square, if tab == StoreTab::Roms { roms_region.as_str() } else { lang.btn_sort() }),
            (Glyph::Shoulders, lang.btn_tabs()),
            (Glyph::Start, lang.btn_settings()),
            (Glyph::Select, if tab == StoreTab::Updates { downloads.as_str() } else { lang.tab_updates() }),
        ]
    };
    // △ filters only in Categories (and updates all in Updates): elsewhere it's not offered.
    if !picking && !self_update_prompt && !settings_open && tab != StoreTab::Roms && tab != StoreTab::Categories && update_all_hint.is_empty() {
        hints.retain(|(glyph, _)| *glyph != Glyph::Triangle);
    }
    if !picking && !self_update_prompt && !settings_open && home {
        // Home has no filters or sorting: △ does nothing and □ opens Search (app/mod.rs).
        hints.retain(|(glyph, _)| *glyph != Glyph::Triangle);
        for hint in hints.iter_mut().filter(|(glyph, _)| *glyph == Glyph::Square) {
            hint.1 = lang.tab_search();
        }
    }
    if !picking && !self_update_prompt && !settings_open && !can_go_back {
        hints.retain(|(glyph, _)| *glyph != Glyph::Circle);
    }
    // Browsing and Settings get the whole screen with floating corner hints;
    // the full bottom bar only explains modal pickers / prompts.
    if picking || self_update_prompt {
        commands.extend(button_hints(ctx, lang, &hints, Some(status_note(installed, icons))));
    } else {
        footer::floating_button_hints(ctx, &hints);
    }
    // Settings fills the space above the footer itself; the catalog body would only sit under it.
    if settings_open {
        return commands;
    }
    egui::CentralPanel::default()
        // The deeper top margin is the status line's room; the header gives the same height back.
        .frame(egui::Frame::NONE.inner_margin(egui::Margin { left: SCREEN_MARGIN as i8, right: SCREEN_MARGIN as i8, top: 14, bottom: 6 }))
        .show(ctx, |ui| {
            #[cfg(not(target_os = "vita"))]
            paint_background(ui.painter(), ui.clip_rect());
            if home && home_focus.is_some() {
                self::home::home_glow(ui, apps, filtered_indices);
            } else if tab != StoreTab::Roms
                && let Some(entry) = filtered_indices.get(selected.unwrap_or(0)).and_then(|&i| apps.get(i))
            {
                selection_glow(ui, icons, entry);
            } else if tab == StoreTab::Roms
                && let Some(entry) = self::roms::selected_tile(&roms_view_data, search_query)
            {
                selection_glow(ui, icons, entry);
            }

            catalog_header(
                ui,
                lang,
                tab,
                content_type_group,
                search_query,
                search_active,
                update_all,
                &mut commands,
            );
            ui.add_space(18.0);

            ui.horizontal_top(|ui| {
                if show_sidebar {
                    let focus_index = sidebar_focus.then_some(sidebar_cursor);
                    ui.allocate_ui_with_layout(
                        egui::vec2(SIDEBAR_WIDTH, ui.available_height()),
                        egui::Layout::top_down(egui::Align::Min),
                        |ui| {
                            catalog_sidebar(
                                ui,
                                lang,
                                group_total,
                                category_counts,
                                category_filter,
                                favorites_filter,
                                sort_order,
                                focus_index,
                                &mut commands,
                            );
                        },
                    );
                    ui.add_space(SIDEBAR_GAP);
                }

                ui.vertical(|ui| {
                    if tab == StoreTab::Categories
                        && !favorites_filter
                        && let Some(current) = category_filter.filter(|c| c.is_ps())
                    {
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 6.0;
                            for category in std::iter::once(Category::PsGames).chain(Category::PS) {
                                let label = if category == Category::PsGames {
                                    lang.category_label(None)
                                } else {
                                    lang.sidebar_platform_label(category)
                                };
                                if platform_pill(ui, label, current == category) {
                                    commands.push(AppCommand::SetCategoryFilter(Some(category)));
                                }
                            }
                        });
                        ui.add_space(4.0);
                    }
                    if tab == StoreTab::Categories && !home {
                        ui.horizontal(|ui| {
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    if content_type_group == ContentTypeGroup::Games
                                        && let Some(picked) =
                                            genre_dropdown(ui, lang, genre_counts, genre_filter)
                                    {
                                        commands.push(AppCommand::SetGenreFilter(picked));
                                    }
                                    if let Some(picked) =
                                        sort_dropdown(ui, lang, sort_order, sort_direction)
                                    {
                                        commands.push(AppCommand::SetSortOrder(picked));
                                    }
                                },
                            );
                        });
                        ui.add_space(4.0);
                    }

                    if tab == StoreTab::Roms {
                        self::roms::roms_view(ui, lang, icons, installed, search_query, roms_view_data, &mut commands);
                    } else if filtered_indices.is_empty()
                        && content_type_group == ContentTypeGroup::Themes
                        && crate::data::psvt::searching()
                    {
                        // The site is still answering the search.
                        ui.add_space(18.0);
                        let dots = ".".repeat(1 + (ui.input(|i| i.time) * 3.0) as usize % 3);
                        ui.label(
                            egui::RichText::new(format!("{}{dots}", lang.tr("themes-searching").trim_end_matches('…')))
                                .size(FONT_LARGE)
                                .color(pal().text_dim),
                        );
                        ui.ctx().request_repaint_after(std::time::Duration::from_millis(300));
                    } else if apps.is_empty() && !crate::net::is_online() {
                        // No catalog and no network: say so, instead of "try changing filters".
                        ui.add_space(18.0);
                        ui.label(egui::RichText::new(lang.tr("catalog-offline")).size(FONT_LARGE).color(pal().text_dim));
                        ui.add_space(4.0);
                        ui.label(egui::RichText::new(lang.tr("catalog-offline-sub")).size(FONT_BODY).color(pal().text_faint));
                    } else if filtered_indices.is_empty() {
                        ui.add_space(18.0);
                        let empty = match tab {
                            StoreTab::Library => lang.library_empty(),
                            StoreTab::Updates => lang.updates_empty(),
                            _ => lang.no_results(),
                        };
                        ui.label(egui::RichText::new(empty).size(FONT_LARGE).color(pal().text_dim));
                        if !matches!(tab, StoreTab::Library | StoreTab::Updates) {
                            ui.add_space(4.0);
                            ui.label(
                                egui::RichText::new(lang.no_results_sub())
                                    .size(FONT_BODY)
                                    .color(pal().text_faint),
                            );
                        }
                    } else {
                        if tab == StoreTab::Updates {
                            update_all_bar(ui, lang, update_all, filtered_indices.len(), &mut commands);
                        }
                        let banner_label = if favorites_filter {
                            lang.sidebar_favorites()
                        } else if let Some(category) = category_filter {
                            lang.sidebar_platform_label(category)
                        } else {
                            match sort_order {
                                SortOrder::Downloads => lang.sidebar_downloads(),
                                SortOrder::Rating => lang.sidebar_featured(),
                                SortOrder::Recent => lang.sidebar_recent(),
                                SortOrder::Size | SortOrder::Name => lang.category_label(None),
                            }
                        };
                        let lead = home
                            .then(|| {
                                self::home::home_lead(
                                    lang,
                                    icons,
                                    installed,
                                    apps,
                                    filtered_indices,
                                    banner_label,
                                    home_focus,
                                    app_jobs,
                                    news_unread,
                                )
                            })
                            .flatten();
                        catalog_grid(
                            ui,
                            icons,
                            installed,
                            apps,
                            filtered_indices,
                            selected,
                            scroll_to_selected,
                            scroll_reset,
                            &mut commands,
                            content_type_group.grid_columns(),
                            lead,
                        );
                    }
                });
            });
        });
    commands
}

fn platform_pill(ui: &mut egui::Ui, label: &str, active: bool) -> bool {
    let galley = ui.painter().layout_no_wrap(
        label.to_owned(),
        font(FONT_SMALL),
        if active { pal().text } else { pal().text_dim },
    );
    let size = egui::vec2(galley.size().x + 18.0, 26.0);
    let (rect, response) = ui.allocate_exact_size(size, egui::Sense::click());
    let fill = if active {
        pal().primary
    } else if response.hovered() {
        pal().bg_card_hover
    } else {
        pal().bg_card
    };
    ui.painter().rect_filled(rect, 13.0, fill);
    if !active {
        ui.painter().rect_stroke(
            rect,
            13.0,
            egui::Stroke::new(1.0_f32, pal().separator),
            egui::StrokeKind::Inside,
        );
    }
    ui.painter().galley(
        rect.center() - galley.size() * 0.5,
        galley,
        if active { pal().text } else { pal().text_dim },
    );
    response.clicked()
}

/// Top of the Updates tab: the "Update all" button (△ does the same), or its progress, and how
/// many updates it leaves out (games with data, plugins: one by one, they ask something first).
fn update_all_bar(ui: &mut egui::Ui, lang: Language, update_all: &UpdateAllUi, listed: usize, commands: &mut Vec<AppCommand>) {
    let vpks = match update_all {
        UpdateAllUi::Available(n) => *n,
        UpdateAllUi::Running(label) => {
            ui.add_space(6.0);
            ui.label(egui::RichText::new(format!("{} {label}", lang.tr("update-all-running"))).size(FONT_BODY).color(pal().text_dim));
            ui.add_space(6.0);
            return;
        }
        UpdateAllUi::Hidden => 0,
    };
    ui.add_space(6.0);
    ui.horizontal(|ui| {
        if vpks > 0 && self::detail::prompt_chip(ui, Glyph::Triangle, &lang.update_all(vpks), true) {
            commands.push(AppCommand::UpdateAll);
        }
        let left_out = listed.saturating_sub(vpks);
        if left_out > 0 {
            ui.add_space(10.0);
            ui.label(
                egui::RichText::new(lang.tr_args("update-all-left-out", &[("count", &left_out.to_string())]))
                    .size(FONT_SMALL)
                    .color(pal().text_faint),
            );
        }
    });
    ui.add_space(8.0);
}

#[cfg(test)]
mod update_all_tests {
    use crate::input::{AppCommand, InputCommand};

    #[test]
    fn tapping_outside_the_question_says_no_and_only_cross_says_yes() {
        let ctx = egui::Context::default();
        super::apply_theme(&ctx);
        let at = egui::pos2(5.0, 5.0);
        let button = |pressed| egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() };
        let mut commands = Vec::new();
        for events in [vec![], vec![egui::Event::PointerMoved(at)], vec![button(true)], vec![button(false)]] {
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(738.0, 418.0))),
                events,
                ..Default::default()
            };
            let _ = ctx.run(input, |ctx| super::update_all_modal(ctx, crate::app::Language::English, 3, &mut commands));
        }
        let answers: Vec<_> = commands.iter().map(crate::app::update_all_answer).collect();
        assert_eq!(answers, [Some(false)]);
        assert_eq!(crate::app::update_all_answer(&AppCommand::Input(InputCommand::Confirm)), Some(true));
        // pressing the button that opened it again must not start the batch
        assert_eq!(crate::app::update_all_answer(&AppCommand::UpdateAll), None);
    }
}
