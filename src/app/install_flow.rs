//! Installing from a page, the install queue and "update all", and the Downloads rows they make.

use super::*;

impl App {
    /// After choosing game data (and its language): heavy data asks how to get it,
    /// light data starts downloading right away.
    pub(super) fn continue_with_data(&mut self) -> Result<()> {
        if let AppState::Detail { app, data_language, data_step, .. } = &mut self.state
            && crate::data::is_heavy_data(&data::with_data_language(app, *data_language))
        {
            *data_step = DataStep::Method;
            self.audio.play(crate::audio::Sfx::Activation);
            return Ok(());
        }
        self.handle_command(AppCommand::InstallCurrent)
    }
    /// Installs the open page's app, or queues it behind the running install.
    pub(super) fn install_current(&mut self) {
        if let AppState::Detail { app, data_prompt, data_language, data_step, .. } =
            &mut self.state
            && app.data_url.is_some()
            && !*data_prompt
        {
            *data_prompt = true;
            *data_step = DataStep::Choice;
            *data_language = preferred_data_language(app, self.lang);
            self.audio.play(crate::audio::Sfx::ShowModal);
            return;
        }
        if let AppState::Detail { app, data_language, .. } = &self.state {
            let entry = data::with_data_language(app, *data_language);
            if crate::install::space_shortfall(&entry).is_none() {
                self.request_install(entry);
            }
        }
    }
    /// Install from a page: with another install running, ask first (queue / next / cancel)
    /// unless Settings says to queue without asking.
    pub(super) fn request_install(&mut self, entry: AppEntry) {
        if self.install_busy() && !self.queue_without_asking {
            if let AppState::Detail { data_prompt, .. } = &mut self.state {
                *data_prompt = false;
            }
            self.queue_prompt = Some(entry);
            self.audio.play(crate::audio::Sfx::ShowModal);
            return;
        }
        self.start_install(entry);
    }
    /// Starts `entry` now, or queues it while another install runs (once: a second press is a no-op).
    pub(super) fn start_install(&mut self, entry: AppEntry) {
        if self.install_busy() {
            let key = crate::install::installed::index_key(&entry);
            let running = self.install.as_ref().is_some_and(|job| job.app_id_title == key);
            if !running && !self.install_queue.iter().any(|q| crate::install::installed::index_key(q) == key) {
                self.install_queue.push_back(entry);
                self.audio.play(crate::audio::Sfx::Activation);
                let count = self.install_queue.len().to_string();
                let art = self.install_queue.back().and_then(tile_art_url).map(str::to_owned);
                self.toast = Some((self.lang.tr_args("queue-added", &[("count", &count)]), art, std::time::Instant::now()));
            }
            if let AppState::Detail { data_prompt, .. } = &mut self.state {
                *data_prompt = false;
            }
            return;
        }
        let queued_entry = Some(entry.clone());
        let app_id = entry.id.clone();
        let app_id_title = crate::install::installed::index_key(&entry);
        let title = entry.name.clone();
        let (rx, cancel) = if entry.source_catalog == "roms" {
            crate::roms::start_rom_install(entry)
        } else {
            crate::install::start(entry)
        };
        let progress = rx.borrow().clone();
        self.install = Some(InstallJob {
            app_id,
            app_id_title,
            title: title.clone(),
            progress,
            rx,
            cancel,
            queued_entry,
        });
        self.report_notice = None;
        self.audio.play(crate::audio::Sfx::Launch);
        if self.install_notifications {
            crate::install::notify::install_started(self.lang, &title);
        }
        if let AppState::Detail { data_prompt, .. } = &mut self.state {
            *data_prompt = false;
        }
    }
    /// Converts a PSP/PS1 PKG the plugin downloaded while VitaForge was closed or busy.
    pub(super) fn install_finished_bg_pkgs(&mut self) {
        if self.update_active
            || self.install.as_ref().is_some_and(|j| !j.progress.is_finished())
        {
            return;
        }
        if let Some(rx) = &self.bg_pkg_rx {
            match rx.try_recv() {
                Ok(maybe_entry) => {
                    self.bg_pkg_rx = None;
                    if let Some(entry) = maybe_entry {
                        // Show the game's own page so its conversion progress is in view, unless a page is already open.
                        if matches!(self.state, AppState::Catalog(_)) {
                            self.open_entry(entry.clone(), None);
                        }
                        self.start_install(entry);
                        if let Some(job) = &mut self.install {
                            job.queued_entry = None;
                        }
                    }
                }
                Err(std::sync::mpsc::TryRecvError::Disconnected) => self.bg_pkg_rx = None,
                Err(std::sync::mpsc::TryRecvError::Empty) => {}
            }
            return;
        }
        if self.bg_pkg_check.elapsed() < std::time::Duration::from_secs(3) {
            return;
        }
        self.bg_pkg_check = std::time::Instant::now();
        let (tx, rx) = std::sync::mpsc::channel();
        self.bg_pkg_rx = Some(rx);
        tokio::task::spawn_blocking(move || {
            let _ = tx.send(crate::install::next_bg_pkg_ready());
        });
    }
    /// What is left to do (the running install first), written only when it changed.
    pub(super) fn save_install_queue(&mut self) {
        let running = self.install.as_ref().filter(|job| !job.progress.is_finished()).and_then(|job| job.queued_entry.as_ref());
        // Runs every frame: compare in place, allocate only when the queue really changed.
        let pending = || running.into_iter().chain(&self.install_queue);
        if !pending().map(|e| e.id.as_str()).eq(self.queue_saved.iter().map(String::as_str)) {
            install_queue::save(&pending().cloned().collect::<Vec<_>>());
            self.queue_saved = pending().map(|e| e.id.clone()).collect();
        }
    }
    /// Rows for the Downloads modal: the app's own installs, then the plugin's.
    pub fn download_rows(&self) -> Vec<crate::app::ui::downloads::BgDownloadRow> {
        use crate::app::ui::downloads::{self, AppJob};
        let running = self.install.as_ref().filter(|job| !job.progress.is_finished());
        running
            .map(|job| downloads::app_row(AppJob::Running, &job.title, job.progress.label_for(self.lang), Some(&job.progress), false))
            .into_iter()
            .chain(self.install_queue.iter().enumerate().map(|(i, e)| {
                let what = self.lang.tr(if e.data_url.is_some() { "queue-with-data" } else { "queue-app-only" });
                downloads::app_row(AppJob::Queued(i), &e.name, what, None, self.queue_held)
            }))
            .chain(downloads::grouped())
            .collect()
    }
    /// For the Home downloads tile: installs running or queued in the app, and the running one's progress.
    pub fn app_jobs(&self) -> Option<(usize, Option<f32>)> {
        let running = self.install.as_ref().filter(|job| !job.progress.is_finished() && job.app_id != SELF_UPDATE_ID);
        let count = usize::from(running.is_some()) + self.install_queue.len();
        (count > 0).then(|| (count, running.and_then(|job| job.progress.fraction())))
    }
    pub fn queued_count(&self) -> usize {
        self.install_queue.len()
    }
    /// The page's app is waiting in the install queue.
    pub fn is_queued(&self, entry: &AppEntry) -> bool {
        self.install_queue.iter().any(|q| q.id == entry.id)
    }
    /// `id` is installing now or waiting in the queue.
    pub(super) fn is_pending(&self, id: &str) -> bool {
        self.install.as_ref().is_some_and(|job| job.app_id == id && !job.progress.is_finished())
            || self.install_queue.iter().any(|q| q.id == id)
    }
    /// Starts the next queued install once the running one has finished.
    pub(super) fn advance_install_queue(&mut self) {
        if self.install_busy() || (self.queue_held && !self.install_queue.is_empty()) {
            return;
        }
        self.queue_held = false;
        if self.update_active
            && let Some(job) = self.install.take()
        {
            match &job.progress {
                crate::install::Progress::Failed(_) => self.update_failed += 1,
                _ => self.update_done += 1,
            }
        }
        if let Some(next) = self.install_queue.pop_front() {
            self.start_install(next);
        } else if self.update_active {
            self.update_active = false;
            self.needs_installed_rescan = true;
            crate::install::notify::updates_finished(
                self.lang,
                self.update_done,
                self.update_failed,
            );
        }
    }
    /// What "Update all" would install now; empty while a batch runs or away from the catalog.
    pub(super) fn update_batch(&self) -> Vec<AppEntry> {
        let AppState::Catalog(catalog) = &self.state else {
            return Vec::new();
        };
        if self.update_active {
            return Vec::new();
        }
        let mut seen = std::collections::HashSet::new();
        catalog
            .apps
            .iter()
            .filter(|candidate| self.is_updatable(candidate))
            // Never let a batch update replace one app with another that shares its title id.
            .filter(|candidate| self.installed.title_clash(candidate, &catalog.apps).is_none())
            .filter(|candidate| seen.insert(crate::install::installed::index_key(candidate)))
            .cloned()
            .collect()
    }

    pub(super) fn start_update_all(&mut self) {
        let batch = self.update_batch();
        if batch.is_empty() {
            return;
        }
        // A finished job still on screen is not part of this batch.
        if self.install.as_ref().is_some_and(|job| job.progress.is_finished()) {
            self.install = None;
        }
        for mut entry in batch {
            if crate::install::update_skips_data(&entry) {
                entry.data_url = None;
            }
            self.start_install(entry);
        }
        // The batch counts everything ahead of it in the queue too: "3/7" means 7 installs to go.
        self.update_total = self.install_queue.len() + usize::from(self.install_busy());
        self.update_done = 0;
        self.update_failed = 0;
        self.update_active = true;
    }

    pub fn update_all_label(&self) -> Option<String> {
        if !self.update_active {
            return None;
        }
        let position = (self.update_done + self.update_failed + 1).min(self.update_total);
        let percent = self
            .install
            .as_ref()
            .and_then(|job| job.progress.fraction())
            .map(|fraction| format!(" {}%", (fraction * 100.0) as u32))
            .unwrap_or_default();
        Some(format!("{position}/{}{percent}", self.update_total))
    }
}
