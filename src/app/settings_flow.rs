//! Settings: confirming rows, and the taiHEN plugin list, backups and profiles.

use super::*;

impl App {
    pub(super) fn sync_account_rows(&mut self) {
        let can_verify = matches!(self.verifier_status.as_deref(), Some("not_applied" | "rejected" | "unavailable"));
        let rows = ui::settings::account_rows(crate::data::auth::current().is_some(), self.auth_form.is_register, can_verify);
        if let AppState::Settings { nav, .. } = &mut self.state {
            nav.account = rows;
            nav.row = nav.row.min(nav.rows().len().saturating_sub(1));
        }
    }
    /// ✕ inside Settings: enter the rows, open a choice list, or run the row.
    pub(super) fn settings_confirm(&mut self) -> Result<()> {
        use ui::settings::{Row, SubPage};
        use ui::theme::ThemeId;
        let AppState::Settings { nav, .. } = &mut self.state else { return Ok(()) };
        if let Some(sub) = nav.sub {
            let index = nav.sub_index;
            return match sub {
                SubPage::Language => self.handle_command(AppCommand::SetLanguage(Language::ALL[index])),
                SubPage::Theme => self.handle_command(AppCommand::SetTheme(ThemeId::ALL[index])),
                SubPage::Plugins => {
                    if nav.moving {
                        self.tai_save_move();
                    } else {
                        self.tai_toggle(index);
                    }
                    Ok(())
                }
                SubPage::Config => Ok(()),
                SubPage::Backups => {
                    self.tai_restore(index);
                    Ok(())
                }
                SubPage::Profiles => {
                    self.tai_profile_confirm(index);
                    Ok(())
                }
            };
        }
        if nav.rail {
            nav.rail = nav.rows().is_empty();
            return Ok(());
        }
        let command = match nav.current_row() {
            Some(Row::Language) => {
                nav.sub = Some(SubPage::Language);
                nav.sub_index = Language::ALL.iter().position(|&l| l == self.lang).unwrap_or(0);
                return Ok(());
            }
            Some(Row::Theme) => {
                let theme = ui::theme::active_theme();
                nav.theme_before = theme;
                nav.sub = Some(SubPage::Theme);
                nav.sub_index = ThemeId::ALL.iter().position(|&t| t == theme).unwrap_or(0);
                return Ok(());
            }
            Some(Row::RomsDir(index)) => {
                AppCommand::RequestAuthInput(crate::input::TextTarget::RomsDir(index))
            }
            Some(Row::PluginManager | Row::ConfigViewer | Row::ConfigBackups | Row::Profiles) => {
                let sub = match nav.current_row() {
                    Some(Row::PluginManager) => SubPage::Plugins,
                    Some(Row::ConfigViewer) => SubPage::Config,
                    Some(Row::Profiles) => SubPage::Profiles,
                    _ => SubPage::Backups,
                };
                nav.sub = Some(sub);
                nav.sub_index = 0;
                self.tai_armed = None;
                self.tai_notice = None;
                self.refresh_tai();
                return Ok(());
            }
            Some(Row::SafeMode) => {
                let on = !self.tai.as_ref().is_some_and(crate::install::tai::Snapshot::safe_mode);
                let store = crate::install::tai::store::Store::system();
                let result = crate::install::tai::set_safe_mode(&store, on);
                let notice = self.lang.tr(if on { "tai-safe-enabled" } else { "tai-safe-disabled" });
                self.tai_finish(result, notice);
                return Ok(());
            }
            Some(Row::MigrateConfig) => {
                if self.tai.as_ref().is_some_and(|t| t.both_exist) {
                    let result = crate::install::tai::store::Store::system().migrate_to_ur0();
                    let notice = self.lang.tr("tai-migrated");
                    self.tai_finish(result, notice);
                }
                return Ok(());
            }
            Some(Row::BgDownloadMode | Row::BgDownloadPlugin) if !crate::data::settings::BG_DOWNLOADS_AVAILABLE => {
                self.tai_ok(self.lang.tr("bg-downloads-in-development"));
                return Ok(());
            }
            Some(Row::BgDownloadMode) => {
                use crate::data::settings::BackgroundDownloadMode;
                use crate::install::bg_plugin::{self, PluginStatus};
                let next = crate::data::settings::load().bg_download_mode.cycle();
                if next != BackgroundDownloadMode::Off
                    && matches!(bg_plugin::status(), PluginStatus::NotInstalled | PluginStatus::UpdateAvailable)
                {
                    self.bg_plugin_prompt = Some(next);
                    self.audio.play(crate::audio::Sfx::ShowModal);
                } else {
                    crate::data::settings::set_bg_download_mode(next);
                }
                return Ok(());
            }
            Some(Row::BgDownloadPlugin) => {
                use crate::data::settings::BackgroundDownloadMode;
                use crate::install::bg_plugin::{self, PluginStatus};
                match bg_plugin::status() {
                    PluginStatus::Active | PluginStatus::NeedsReboot => {
                        if crate::data::settings::bg_download_mode() == BackgroundDownloadMode::Off {
                            crate::data::settings::set_bg_download_mode(BackgroundDownloadMode::DownloadAndInstall);
                            self.tai_ok(self.lang.tr("bgp-enabled"));
                        } else {
                            self.tai_ok("Already installed — use Plugin Manager to disable".to_owned());
                        }
                    }
                    PluginStatus::NotInstalled | PluginStatus::UpdateAvailable => {
                        self.bg_plugin_prompt = Some(BackgroundDownloadMode::DownloadAndInstall);
                        self.audio.play(crate::audio::Sfx::ShowModal);
                    }
                }
                return Ok(());
            }
            // The downloads modal already works with the pad; a second, touch-only copy here did not.
            Some(Row::BgDownloadsManager) => return self.handle_command(AppCommand::OpenDownloads),
            Some(Row::Reboot) => {
                // Destructive: the first press only arms it, the second one reboots.
                self.reboot_armed = !self.reboot_armed;
                if !self.reboot_armed
                    && let Err(err) = crate::install::lifecycle::reboot()
                {
                    let reason = format!("{err:#}");
                    self.tai_error(self.lang.tr_args("tai-reboot-failed", &[("reason", &reason)]));
                }
                return Ok(());
            }
            Some(Row::Notifications) => AppCommand::ToggleInstallNotifications,
            Some(Row::SoundEffects) => AppCommand::ToggleSoundEffects,
            Some(Row::ReduceMotion) => AppCommand::ToggleReduceMotion,
            Some(Row::QueueWithoutAsking) => AppCommand::ToggleQueueWithoutAsking,
            Some(Row::PspTarget) => AppCommand::TogglePspInstallTarget,
            Some(Row::PspStorage) => AppCommand::TogglePspStorage,
            Some(Row::ClearIcons) => AppCommand::ClearIconCache,
            Some(Row::ClearCatalog) => AppCommand::ClearCatalogCache,
            Some(Row::PurgeAll) => AppCommand::PurgeAllCache,
            Some(Row::NetworkTest) => AppCommand::RunNetTest,
            Some(Row::SendLogs) => AppCommand::SendLogs,
            Some(Row::AccountUsername) => AppCommand::RequestAuthInput(crate::input::TextTarget::AuthUsername),
            Some(Row::AccountPassword) => AppCommand::RequestAuthInput(crate::input::TextTarget::AuthPassword),
            Some(Row::AccountEmail) => AppCommand::RequestAuthInput(crate::input::TextTarget::AuthEmail),
            Some(Row::AccountSubmit) => AppCommand::AuthSubmit,
            Some(Row::AccountToggleMode) => AppCommand::AuthToggleMode,
            Some(Row::AccountLogout) => AppCommand::AuthLogout,
            Some(Row::AccountVerifier) => AppCommand::VerifierApply,
            Some(Row::AccountStatus) => return Ok(()),
            None => return Ok(()),
        };
        self.handle_command(command)
    }

    pub(super) fn in_plugin_list(&self) -> bool {
        matches!(&self.state, AppState::Settings { nav, .. } if nav.sub == Some(ui::settings::SubPage::Plugins))
    }

    /// Rereads config.txt and the registry, and tells the install index which
    /// catalog plugins are installed or outdated.
    pub(super) fn refresh_tai(&mut self) {
        let plugins = match &self.state {
            AppState::Catalog(catalog) => plugin_entries(&catalog.apps),
            AppState::Detail { previous, .. } | AppState::Settings { previous, .. } => plugin_entries(&previous.apps),
            AppState::Loading => Vec::new(),
        };
        self.refresh_tai_with(&plugins);
    }

    pub(super) fn refresh_tai_with(&mut self, plugins: &[AppEntry]) {
        use crate::install::installed::InstallState;
        let snapshot = crate::install::tai::Snapshot::read(&crate::install::tai::store::Store::system(), plugins);
        self.tai_outdated = crate::install::tai::outdated(&snapshot.registry, plugins);
        self.installed.set_plugin_states(snapshot.registry.plugins.iter().map(|record| {
            let state = if self.tai_outdated.contains(&record.id) { InstallState::Outdated } else { InstallState::Installed };
            (record.id.clone(), state)
        }));
        if let AppState::Settings { nav, .. } = &mut self.state {
            nav.list_len = match nav.sub {
                Some(ui::settings::SubPage::Plugins) => snapshot.entries.len(),
                Some(ui::settings::SubPage::Config) => snapshot.config.line_count(),
                Some(ui::settings::SubPage::Backups) => snapshot.backups.len(),
                Some(ui::settings::SubPage::Profiles) => snapshot.profiles.len() + snapshot.importable.len() + 1,
                _ => 0,
            };
            nav.sub_index = nav.sub_index.min(nav.list_len.saturating_sub(1));
        }
        self.tai = Some(snapshot);
    }

    /// After a config.txt edit: remember a reboot is due and show what happened.
    pub(super) fn tai_finish<T>(&mut self, result: Result<T>, notice: String) {
        match result {
            Ok(_) => {
                self.pending_reboot = true;
                REBOOT_PENDING.store(true, std::sync::atomic::Ordering::Relaxed);
                self.tai_ok(notice);
            }
            Err(err) => {
                let reason = format!("{err:#}");
                crate::install::log_file(&format!("config.txt edit failed: {reason}"));
                self.tai_error(self.lang.tr_args("tai-error", &[("reason", &reason)]));
            }
        }
        self.refresh_tai();
    }

    pub(super) fn tai_entry(&self, index: usize) -> Option<crate::install::tai::config::EntryView> {
        self.tai.as_ref()?.entries.get(index).cloned()
    }

    pub(super) fn tai_toggle(&mut self, index: usize) {
        self.tai_armed = None;
        let Some(entry) = self.tai_entry(index) else { return };
        let store = crate::install::tai::store::Store::system();
        let result = crate::install::tai::set_enabled(&store, entry.line, !entry.enabled);
        let mut notice = self.lang.tr("tai-saved");
        if entry.enabled {
            let catalog = match &self.state {
                AppState::Settings { previous, .. } => plugin_entries(&previous.apps),
                _ => Vec::new(),
            };
            let needed_by = self.tai.as_ref().zip(self.tai.as_ref().and_then(|t| t.registry.owner_of(&entry.path).map(|r| r.id.clone())))
                .map(|(t, id)| crate::install::tai::dependents_of(&id, &t.registry, &catalog))
                .unwrap_or_default();
            if !needed_by.is_empty() {
                notice = self.lang.tr_args("tai-needed-by", &[("names", &needed_by.join(", "))]);
            }
        }
        self.tai_finish(result, notice);
        self.audio.play(crate::audio::Sfx::Activation);
    }

    pub(super) fn tai_remove(&mut self) -> Result<()> {
        let AppState::Settings { nav, .. } = &self.state else { return Ok(()) };
        let Some(entry) = self.tai_entry(nav.sub_index) else { return Ok(()) };
        if entry.protected || nav.moving {
            return Ok(());
        }
        if !self.tai_arm(TaiArm::Remove) {
            return Ok(());
        }
        let store = crate::install::tai::store::Store::system();
        let result = crate::install::tai::remove(&store, entry.line);
        let notice = self.lang.tr("tai-saved");
        self.tai_finish(result, notice);
        self.audio.play(crate::audio::Sfx::Activation);
        Ok(())
    }

    pub(super) fn tai_start_move(&mut self) -> Result<()> {
        let AppState::Settings { nav, .. } = &self.state else { return Ok(()) };
        let index = nav.sub_index;
        let Some(tai) = &self.tai else { return Ok(()) };
        if tai.entries.get(index).is_none_or(|e| e.protected) {
            return Ok(());
        }
        self.tai_move_base = Some(tai.config.render());
        self.tai_armed = None;
        if let AppState::Settings { nav, .. } = &mut self.state {
            nav.moving = true;
        }
        self.audio.play(crate::audio::Sfx::Activation);
        Ok(())
    }

    /// Moves the picked-up line in the on-screen copy only; ✕ writes it.
    pub(super) fn tai_move(&mut self, up: bool) {
        let (AppState::Settings { nav, .. }, Some(tai)) = (&mut self.state, &mut self.tai) else { return };
        let Some(entry) = tai.entries.get(nav.sub_index).cloned() else { return };
        let mut config = tai.config.clone();
        if let Ok(Some(line)) = config.move_entry(entry.line, up) {
            tai.set_config(config);
            if let Some(index) = tai.entries.iter().position(|e| e.line == line) {
                nav.sub_index = index;
            }
            self.audio.play(crate::audio::Sfx::Navigate);
        }
    }

    pub(super) fn tai_save_move(&mut self) {
        let Some(base) = self.tai_move_base.take() else { return };
        if let AppState::Settings { nav, .. } = &mut self.state {
            nav.moving = false;
        }
        let Some(edited) = self.tai.as_ref().map(|t| t.config.clone()) else { return };
        if edited.render() == base {
            return;
        }
        let store = crate::install::tai::store::Store::system();
        let result = store.edit("reorder", |config| {
            // Another writer got there first: don't overwrite its change.
            if config.render() != base {
                anyhow::bail!("config.txt changed while reordering");
            }
            *config = edited;
            Ok(())
        });
        let notice = self.lang.tr("tai-saved");
        self.tai_finish(result, notice);
        self.audio.play(crate::audio::Sfx::Activation);
    }

    /// ✕ on the Profiles page: row 0 saves the current setup, a profile row applies it on the second press.
    pub(super) fn tai_profile_confirm(&mut self, index: usize) {
        use crate::install::tai::profile;
        let dir = std::path::Path::new(profile::PROFILE_DIR);
        if index == 0 {
            self.tai_armed = None;
            let Some(tai) = &self.tai else { return };
            let mut n = tai.profiles.len() + 1;
            while tai.profiles.iter().any(|p| p.name == format!("Profile {n}")) {
                n += 1;
            }
            let saved = profile::save(dir, &profile::capture(&format!("Profile {n}"), &tai.config));
            let notice = self.lang.tr("tai-profile-saved");
            match saved {
                Ok(()) => self.tai_ok(notice),
                Err(err) => self.tai_error(self.lang.tr_args("tai-error", &[("reason", &format!("{err:#}"))])),
            }
            self.refresh_tai();
            self.audio.play(crate::audio::Sfx::Activation);
            return;
        }
        let saved = self.tai.as_ref().map_or(0, |t| t.profiles.len());
        if index > saved {
            self.tai_armed = None;
            let Some((path, _)) = self.tai.as_ref().and_then(|t| t.importable.get(index - saved - 1).cloned()) else { return };
            let result = profile::import(&path, dir);
            let notice = self.lang.tr("tai-profile-imported");
            match result {
                Ok(_) => self.tai_ok(notice),
                Err(err) => self.tai_error(self.lang.tr_args("tai-error", &[("reason", &format!("{err:#}"))])),
            }
            self.refresh_tai();
            self.audio.play(crate::audio::Sfx::Activation);
            return;
        }
        let Some(profile) = self.tai.as_ref().and_then(|t| t.profiles.get(index - 1).cloned()) else { return };
        if !self.tai_arm(TaiArm::ProfileApply) {
            return;
        }
        let store = crate::install::tai::store::Store::system();
        let result = profile::apply(&store, &profile, |path| std::path::Path::new(path).exists());
        let notice = match &result {
            Ok(report) if !report.missing.is_empty() => {
                self.lang.tr_args("tai-profile-missing", &[("count", &report.missing.len().to_string())])
            }
            _ => self.lang.tr("tai-profile-applied"),
        };
        self.tai_finish(result, notice);
        self.audio.play(crate::audio::Sfx::Activation);
    }

    /// △ on the Profiles page: deletes the focused profile on the second press.
    pub(super) fn tai_profile_delete(&mut self) {
        let AppState::Settings { nav, .. } = &self.state else { return };
        let index = nav.sub_index;
        let Some(name) = index.checked_sub(1).and_then(|i| self.tai.as_ref()?.profiles.get(i)).map(|p| p.name.clone()) else { return };
        if !self.tai_arm(TaiArm::ProfileDelete) {
            return;
        }
        let result = crate::install::tai::profile::delete(std::path::Path::new(crate::install::tai::profile::PROFILE_DIR), &name);
        match result {
            Ok(()) => self.tai_ok(self.lang.tr("tai-profile-deleted")),
            Err(err) => self.tai_error(self.lang.tr_args("tai-error", &[("reason", &format!("{err:#}"))])),
        }
        self.refresh_tai();
    }

    pub(super) fn focused_profile_name(&self) -> Option<String> {
        let AppState::Settings { nav, .. } = &self.state else { return None };
        let index = nav.sub_index.checked_sub(1)?;
        self.tai.as_ref()?.profiles.get(index).map(|p| p.name.clone())
    }

    /// □ on a saved profile: opens the keyboard with its current name.
    pub(super) fn tai_profile_start_rename(&mut self) {
        self.tai_armed = None;
        self.profile_rename = self.focused_profile_name();
    }

    pub(super) fn tai_profile_rename(&mut self, old: &str, new: &str) {
        if new.trim().is_empty() || new.trim() == old {
            return;
        }
        let result = crate::install::tai::profile::rename(std::path::Path::new(crate::install::tai::profile::PROFILE_DIR), old, new);
        match result {
            Ok(()) => self.tai_ok(self.lang.tr("tai-profile-renamed")),
            Err(err) => self.tai_error(self.lang.tr_args("tai-error", &[("reason", &format!("{err:#}"))])),
        }
        self.refresh_tai();
    }

    /// Select on a saved profile: copies it to the export folder.
    pub(super) fn tai_profile_export(&mut self) {
        let Some(name) = self.focused_profile_name() else { return };
        let result = crate::install::tai::profile::export(
            std::path::Path::new(crate::install::tai::profile::PROFILE_DIR),
            &name,
            std::path::Path::new(crate::install::tai::profile::EXPORT_DIR),
        );
        match result {
            Ok(_) => self.tai_ok(self.lang.tr("tai-profile-exported")),
            Err(err) => self.tai_error(self.lang.tr_args("tai-error", &[("reason", &format!("{err:#}"))])),
        }
        self.refresh_tai();
    }

    /// First press arms `action`; the same action again confirms (true). Any other action re-arms instead,
    /// so "apply" armed by ✕ can never be confirmed by △ (delete), nor the other way round.
    pub(super) fn tai_arm(&mut self, action: TaiArm) -> bool {
        arm_twice(&mut self.tai_armed, action)
    }

    pub(super) fn in_profiles(&self) -> bool {
        matches!(&self.state, AppState::Settings { nav, .. } if nav.sub == Some(ui::settings::SubPage::Profiles))
    }

    pub(super) fn tai_restore(&mut self, index: usize) {
        let Some(backup) = self.tai.as_ref().and_then(|t| t.backups.get(index).cloned()) else { return };
        if !self.tai_arm(TaiArm::Restore) {
            return;
        }
        let result = crate::install::tai::store::Store::system().restore(&backup);
        let notice = self.lang.tr("tai-restored");
        self.tai_finish(result, notice);
        if let AppState::Settings { nav, .. } = &mut self.state {
            nav.sub_index = 0;
        }
        self.audio.play(crate::audio::Sfx::Activation);
    }

    pub(super) fn settings_moving(&self) -> bool {
        matches!(&self.state, AppState::Settings { nav, .. } if nav.moving)
    }
    pub(super) fn leave_settings(&mut self) {
        self.purge_armed = false;
        self.logout_armed = false;
        self.reboot_armed = false;
        self.tai_armed = None;
        if let AppState::Settings { previous, nav } = &mut self.state {
            close_settings_sub(nav);
            let previous = std::mem::replace(previous.as_mut(), CatalogState::empty());
            self.state = match self.settings_return.take() {
                // back to the page START was pressed on, with the catalog Settings kept up to date
                Some(mut detail @ AppState::Detail { .. }) => {
                    if let AppState::Detail { previous: page_previous, .. } = &mut detail {
                        **page_previous = previous;
                    }
                    detail
                }
                _ => AppState::Catalog(previous),
            };
            self.audio.play(crate::audio::Sfx::MenuFlyOut);
        }
    }
}
