//! Modals that take over the buttons: the queue prompt, Downloads, News and the urgent
//! pop-up, verify, filter picker and report.

use super::*;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::Arc;

/// ✕ says yes, ○ says no; anything else leaves the "Update all" question open.
pub(crate) fn update_all_answer(command: &AppCommand) -> Option<bool> {
    match command {
        AppCommand::Input(InputCommand::Confirm) => Some(true),
        AppCommand::Input(InputCommand::Back) => Some(false),
        _ => None,
    }
}

impl App {
    /// Install pressed while another runs: ✕ queue, △ install next, ○ drop it.
    pub(super) fn handle_queue_prompt(&mut self, entry: AppEntry, command: AppCommand) -> Result<()> {
        match command {
            AppCommand::Input(InputCommand::Confirm) => self.start_install(entry),
            // △, not □: □ always cancels or removes, so it must never be the one that queues
            AppCommand::CycleCategoryFilter => {
                let before = self.install_queue.len();
                self.start_install(entry);
                // queued: move it from the back to the front ("install next")
                if self.install_queue.len() > before
                    && let Some(next) = self.install_queue.pop_back()
                {
                    self.install_queue.push_front(next);
                }
            }
            AppCommand::Input(InputCommand::Back) => self.audio.play(crate::audio::Sfx::HideModal),
            _ => self.queue_prompt = Some(entry),
        }
        return Ok(());
    }

    /// Urgent news still to show over Home: not hidden for good.
    pub fn urgent_items(&self) -> Vec<&data::news::Shown> {
        self.news
            .iter()
            .filter(|item| item.kind == data::news::Kind::Urgent && !self.news_seen.hidden.contains(&item.id))
            .collect()
    }

    /// The urgent pop-up shows on Home, only when nothing else is open; the UI asks the same.
    pub fn urgent_open(&self) -> bool {
        !self.urgent_closed
            && self.news_view.is_none()
            && !self.downloads_modal
            && self.queue_prompt.is_none()
            && self.bg_plugin_prompt.is_none()
            && self.net_test_job.is_none()
            && !self.self_update_prompt
            && self.filter_picker.is_none()
            && matches!(&self.state, AppState::Catalog(catalog) if catalog.is_home())
            && !self.urgent_items().is_empty()
    }

    pub fn news_loading(&self) -> bool {
        self.news_rx.is_some()
    }

    pub fn unread_news(&self) -> usize {
        self.news.iter().filter(|item| !self.news_seen.read.contains(&item.id)).count()
    }

    fn mark_news_read(&mut self, id: String) {
        if self.news_seen.read.insert(id) {
            self.news_seen.save(&self.news);
        }
    }

    /// ✕ closes until the app opens again, △ hides this one for good, ←/→ walk several.
    pub(super) fn handle_urgent(&mut self, command: AppCommand) -> Result<()> {
        let urgent: Vec<String> = self.urgent_items().iter().map(|item| item.id.clone()).collect();
        self.urgent_cursor = self.urgent_cursor.min(urgent.len().saturating_sub(1));
        let Some(id) = urgent.get(self.urgent_cursor).cloned() else { return Ok(()) };
        match command {
            AppCommand::Input(InputCommand::Confirm | InputCommand::Back) => {
                self.urgent_closed = true;
                self.mark_news_read(id);
                self.audio.play(crate::audio::Sfx::HideModal);
            }
            AppCommand::CycleCategoryFilter => {
                self.news_seen.hidden.insert(id.clone());
                self.news_seen.read.insert(id);
                self.news_seen.save(&self.news);
                self.audio.play(crate::audio::Sfx::HideModal);
            }
            AppCommand::Input(direction @ (InputCommand::MoveUp | InputCommand::MoveDown)) => {
                let step = if direction == InputCommand::MoveUp { -NEWS_SCROLL_STEP } else { NEWS_SCROLL_STEP };
                self.urgent_scroll = (self.urgent_scroll + step).clamp(0.0, crate::app::ui::news::max_scroll());
            }
            AppCommand::Input(step @ (InputCommand::MoveLeft | InputCommand::MoveRight | InputCommand::CategoryPrev | InputCommand::CategoryNext))
                if urgent.len() > 1 =>
            {
                let forward = matches!(step, InputCommand::MoveRight | InputCommand::CategoryNext);
                self.urgent_cursor = ring_step(self.urgent_cursor, urgent.len(), forward);
                self.urgent_scroll = 0.0;
                self.audio.play(crate::audio::Sfx::Navigate);
            }
            _ => {}
        }
        Ok(())
    }

    /// List: ↑/↓ pick, ✕ read, ○ close. Reading: ↑/↓ scroll, ←/→ (or L/R) previous/next, ○ back to the list.
    pub(super) fn handle_news(&mut self, mut view: NewsView, command: AppCommand) -> Result<()> {
        let last = self.news.len().saturating_sub(1);
        view.cursor = view.cursor.min(last);
        match command {
            AppCommand::Input(InputCommand::Back) if view.reading => {
                view.reading = false;
                self.audio.play(crate::audio::Sfx::Navigate);
            }
            AppCommand::Input(InputCommand::Back) => {
                self.news_view = None;
                self.audio.play(crate::audio::Sfx::HideModal);
                return Ok(());
            }
            AppCommand::Input(direction @ (InputCommand::MoveUp | InputCommand::MoveDown)) if view.reading => {
                let max = crate::app::ui::news::max_scroll();
                let step = if direction == InputCommand::MoveUp { -NEWS_SCROLL_STEP } else { NEWS_SCROLL_STEP };
                view.scroll = (view.scroll + step).clamp(0.0, max);
            }
            AppCommand::Input(InputCommand::MoveUp) if view.cursor > 0 => {
                view.cursor -= 1;
                self.audio.play(crate::audio::Sfx::Navigate);
            }
            AppCommand::Input(InputCommand::MoveDown) if view.cursor < last => {
                view.cursor += 1;
                self.audio.play(crate::audio::Sfx::Navigate);
            }
            AppCommand::Input(step @ (InputCommand::MoveLeft | InputCommand::MoveRight | InputCommand::CategoryPrev | InputCommand::CategoryNext))
                if view.reading =>
            {
                let back = matches!(step, InputCommand::MoveLeft | InputCommand::CategoryPrev);
                let next = if back { view.cursor.checked_sub(1) } else { (view.cursor < last).then_some(view.cursor + 1) };
                if let Some(next) = next {
                    view = NewsView { cursor: next, reading: true, scroll: 0.0 };
                    self.audio.play(crate::audio::Sfx::Navigate);
                }
            }
            AppCommand::Input(InputCommand::Confirm) if !view.reading && !self.news.is_empty() => {
                view = NewsView { cursor: view.cursor, reading: true, scroll: 0.0 };
                self.audio.play(crate::audio::Sfx::Activation);
            }
            AppCommand::NewsOpen(index) if index <= last && !self.news.is_empty() => {
                view = NewsView { cursor: index, reading: true, scroll: 0.0 };
                self.audio.play(crate::audio::Sfx::Activation);
            }
            _ => {}
        }
        if view.reading && let Some(item) = self.news.get(view.cursor) {
            self.mark_news_read(item.id.clone());
        }
        self.news_view = Some(view);
        Ok(())
    }

    /// The Downloads modal owns the buttons while it is open.
    pub(super) fn handle_downloads_modal(&mut self, command: AppCommand) -> Result<()> {
        // Rows move between sections and drop out on their own: keep the cursor on a real row.
        let rows = self.download_rows();
        let last = rows.len().saturating_sub(1);
        self.downloads_cursor = self.downloads_cursor.min(last);
        let row = rows.get(self.downloads_cursor);
        match command {
            AppCommand::CloseDownloads
            | AppCommand::Input(InputCommand::Back) => {
                self.downloads_modal = false;
                self.audio.play(crate::audio::Sfx::HideModal);
            }
            AppCommand::Input(InputCommand::MoveUp) => {
                self.downloads_cursor = self.downloads_cursor.saturating_sub(1);
                self.cancel_armed_at = None;
                self.audio.play(crate::audio::Sfx::Navigate);
            }
            AppCommand::Input(InputCommand::MoveDown) => {
                self.downloads_cursor = (self.downloads_cursor + 1).min(last);
                self.cancel_armed_at = None;
                self.audio.play(crate::audio::Sfx::Navigate);
            }
            AppCommand::DownloadsFocus(i) => {
                self.downloads_cursor = i.min(last);
                self.cancel_armed_at = None;
            }
            AppCommand::Input(InputCommand::Confirm) | AppCommand::DownloadsAct(false) => {
                use crate::app::ui::downloads::{self, Primary};
                match row.map_or(Primary::Nothing, downloads::primary) {
                    Primary::Toggle => {
                        if let Some(row) = row {
                            downloads::act(row, false);
                        }
                        self.audio.play(crate::audio::Sfx::Navigate);
                    }
                    Primary::ViewApp => {
                        let entry = match row.and_then(|r| r.app_job) {
                            Some(downloads::AppJob::Running) => self.install.as_ref().and_then(|job| job.queued_entry.clone()),
                            Some(downloads::AppJob::Queued(i)) => self.install_queue.get(i).cloned(),
                            None => None,
                        };
                        if let Some(entry) = entry {
                            self.downloads_modal = false;
                            // open_entry starts from the catalog: leave the page or Settings first
                            if matches!(self.state, AppState::Settings { .. }) {
                                self.leave_settings();
                            }
                            // leaving Settings may land back on the page START came from
                            if matches!(self.state, AppState::Detail { .. }) {
                                self.back_to_catalog();
                            }
                            if matches!(self.state, AppState::Catalog(_)) {
                                self.open_entry(entry, None);
                                self.audio.play(crate::audio::Sfx::Activation);
                            }
                        }
                    }
                    Primary::ResumeQueue => {
                        self.queue_held = false;
                        self.advance_install_queue();
                        self.audio.play(crate::audio::Sfx::Activation);
                    }
                    Primary::Launch(tid) => match crate::install::lifecycle::launch(&tid) {
                        Ok(()) => std::process::exit(0),
                        Err(err) => {
                            eprintln!("launch failed: {err:#}");
                            crate::install::notify::send(&self.lang.notify_open_failed(&tid));
                        }
                    },
                    Primary::Retry(id) => {
                        self.audio.play(crate::audio::Sfx::Activation);
                        let failed = self.lang.tr("dl-retry-failed");
                        tokio::spawn(async move {
                            if let Err(err) = crate::install::retry_native_job(id).await {
                                crate::install::log_file(&format!("bg retry failed: {err:#}"));
                                crate::install::notify::send(&failed);
                            }
                            downloads::refresh();
                        });
                    }
                    Primary::Nothing => {}
                }
            }
            AppCommand::FlipSortDirection | AppCommand::DownloadsAct(true) => {
                use crate::app::ui::downloads::{self, AppJob};
                let Some(row) = row else { return Ok(()) };
                // □ cancels a running row (on the second press) and removes a finished/failed or queued one
                if row.active || row.app_job == Some(AppJob::Running) {
                    if !self.cancel_armed() {
                        self.cancel_armed_at = Some(std::time::Instant::now());
                        return Ok(());
                    }
                    self.cancel_armed_at = None;
                    if row.app_job.is_some() {
                        return self.handle_command(AppCommand::CancelInstall);
                    }
                    downloads::act(row, true);
                } else if let Some(AppJob::Queued(i)) = row.app_job {
                    if let Some(entry) = self.install_queue.remove(i) {
                        install_queue::clear_pending_data(&entry.id);
                    }
                    if self.update_active {
                        self.update_total = self.update_total.saturating_sub(1);
                    }
                    self.save_install_queue();
                    self.downloads_cursor = self.downloads_cursor.min(last.saturating_sub(1));
                } else {
                    downloads::remove(row);
                    self.downloads_cursor = self.downloads_cursor.min(last.saturating_sub(1));
                }
                self.audio.play(crate::audio::Sfx::HideModal);
            }
            AppCommand::CycleCategoryFilter | AppCommand::DownloadsClear => {
                crate::app::ui::downloads::clear_finished();
                self.downloads_cursor = 0;
            }
            _ => {}
        }
        return Ok(());
    }
    /// Rows: 0 score field, 1 note field, 2 installs, 3 works, 4 cancel, 5 submit.
    pub(super) fn handle_verify_modal(&mut self, command: AppCommand) {
        const ROWS: usize = 6;
        let Some(draft) = &mut self.verify_modal else { return };
        match command {
            AppCommand::SubmitVerifyText(text) => {
                match self.verify_entry.take() {
                    // Whole numbers 0-100 only: keep the digits, clamp.
                    Some(crate::input::TextTarget::VerifyScore) => {
                        let digits: String = text.chars().filter(char::is_ascii_digit).take(3).collect();
                        draft.score = digits.parse::<u16>().map_or(String::new(), |n| n.min(100).to_string());
                    }
                    Some(crate::input::TextTarget::VerifyNote) => draft.note = text.trim().chars().take(500).collect(),
                    _ => {}
                }
            }
            AppCommand::CloseVerifyEntry => self.verify_entry = None,
            _ if self.verify_entry.is_some() => {}
            AppCommand::Input(InputCommand::MoveDown) => draft.focus = (draft.focus + 1) % ROWS,
            AppCommand::Input(InputCommand::MoveUp) => draft.focus = (draft.focus + ROWS - 1) % ROWS,
            AppCommand::Input(InputCommand::MoveLeft | InputCommand::MoveRight) if draft.focus >= 4 => {
                draft.focus = if draft.focus == 4 { 5 } else { 4 };
            }
            AppCommand::Input(InputCommand::Back) => {
                self.verify_modal = None;
                self.audio.play(crate::audio::Sfx::HideModal);
            }
            AppCommand::Input(InputCommand::Confirm) => {
                let row = draft.focus;
                self.verify_activate(row);
            }
            AppCommand::VerifyActivate(row) if row < ROWS => {
                draft.focus = row;
                self.verify_activate(row);
            }
            _ => {}
        }
    }

    pub(super) fn verify_activate(&mut self, row: usize) {
        let Some(draft) = &mut self.verify_modal else { return };
        match row {
            0 => self.verify_entry = Some(crate::input::TextTarget::VerifyScore),
            1 => self.verify_entry = Some(crate::input::TextTarget::VerifyNote),
            2 => draft.installs = !draft.installs,
            3 => draft.works = !draft.works,
            4 => {
                self.verify_modal = None;
                self.audio.play(crate::audio::Sfx::HideModal);
            }
            _ => {
                // A score is required; an empty field just keeps the modal open.
                if let Ok(score) = draft.score.parse::<i16>() {
                    let command = AppCommand::SubmitVerification {
                        score,
                        installs_ok: draft.installs,
                        works_ok: draft.works,
                        note: draft.note.clone(),
                    };
                    self.verify_modal = None;
                    let _ = self.handle_command(command);
                }
            }
        }
    }

    /// `(options, current)` for a picker target.
    pub(crate) fn picker_options(&self, target: PickerTarget) -> (&[(String, usize)], Option<&str>) {
        match target {
            PickerTarget::RomGenre => (&self.roms.genre_counts, self.roms.genre_filter.as_deref()),
            PickerTarget::RomRegion => (&self.roms.region_counts, self.roms.region_filter.as_deref()),
            PickerTarget::GameGenre => match &self.state {
                AppState::Catalog(catalog) => (&catalog.genre_counts, catalog.genre_filter.as_deref()),
                _ => (&[], None),
            },
        }
    }

    pub(super) fn open_filter_picker(&mut self, target: PickerTarget) {
        let (options, current) = self.picker_options(target);
        if options.is_empty() {
            return;
        }
        let cursor = current.and_then(|c| options.iter().position(|(o, _)| o == c)).map_or(0, |i| i + 1);
        self.filter_picker = Some(FilterPicker { target, cursor });
        self.audio.play(crate::audio::Sfx::ShowModal);
    }

    pub(super) fn handle_filter_picker(&mut self, picker: FilterPicker, command: AppCommand) -> Result<()> {
        let len = self.picker_options(picker.target).0.len() + 1;
        let picked = match command {
            AppCommand::Input(InputCommand::Confirm) => picker.cursor,
            AppCommand::PickFilter(row) => row,
            AppCommand::Input(InputCommand::Back)
            | AppCommand::CloseFilterPicker
            | AppCommand::CycleCategoryFilter => {
                self.filter_picker = None;
                self.audio.play(crate::audio::Sfx::HideModal);
                return Ok(());
            }
            AppCommand::Input(input) => {
                let cursor = picker_step(picker.cursor.min(len - 1), len, input);
                if cursor != picker.cursor {
                    self.filter_picker = Some(FilterPicker { cursor, ..picker });
                    self.audio.play(crate::audio::Sfx::Navigate);
                }
                return Ok(());
            }
            _ => return Ok(()),
        };
        let choice = picked
            .checked_sub(1)
            .and_then(|i| self.picker_options(picker.target).0.get(i))
            .map(|(option, _)| option.clone());
        self.filter_picker = None;
        self.handle_command(match picker.target {
            PickerTarget::RomGenre => AppCommand::RomsSetGenre(choice),
            PickerTarget::RomRegion => AppCommand::RomsSetRegion(choice),
            PickerTarget::GameGenre => AppCommand::SetGenreFilter(choice),
        })
    }

    /// Focus runs over the categories (two columns), then Cancel, then Submit.
    pub(super) fn handle_report_modal(&mut self, focus: usize, command: AppCommand) {
        let count = data::api::REPORT_CATEGORIES.len();
        let (cancel, submit) = (count, count + 1);
        let half = count.div_ceil(2);
        match command {
            AppCommand::SubmitReport(text) => {
                self.send_report(text);
                self.report_entry = false;
                self.report_modal = None;
            }
            AppCommand::CloseReportEntry => self.report_entry = false,
            _ if self.report_entry => {}
            AppCommand::Input(InputCommand::Confirm) => {
                if focus < count {
                    self.report_choice = focus;
                } else if focus == cancel {
                    self.report_modal = None;
                } else {
                    self.report_entry = true;
                }
            }
            AppCommand::ReportPick(index) if index < count => {
                self.report_choice = index;
                self.report_modal = Some(index);
            }
            AppCommand::ReportSubmit => self.report_entry = true,
            AppCommand::Input(InputCommand::MoveLeft | InputCommand::MoveRight) => {
                self.report_modal = Some(match focus {
                    f if f == cancel => submit,
                    f if f == submit => cancel,
                    f if f < half => (f + half).min(count - 1),
                    f => f - half,
                });
            }
            AppCommand::Input(InputCommand::MoveDown) => {
                self.report_modal = Some(match focus {
                    f if f >= cancel => 0,
                    f if (f + 1) % half == 0 || f + 1 == count => submit,
                    f => f + 1,
                });
            }
            AppCommand::Input(InputCommand::MoveUp) => {
                self.report_modal = Some(match focus {
                    f if f == cancel => half - 1,
                    f if f == submit => count - 1,
                    f if f % half == 0 => submit,
                    f => f - 1,
                });
            }
            AppCommand::Input(InputCommand::Back) | AppCommand::CloseReport => {
                self.report_modal = None;
                self.audio.play(crate::audio::Sfx::HideModal);
            }
            _ => {}
        }
    }

    pub(super) fn send_report(&mut self, text: String) {
        let AppState::Detail { app, .. } = &self.state else { return };
        let (code, label) = data::api::REPORT_CATEGORIES[self.report_choice];
        let text: String = text.trim().chars().take(1900).collect();
        let message = if text.is_empty() { format!("{label} (reported from VitaForge)") } else { text };
        let (app_id, version, title_id) = (app.id.parse::<i64>().ok(), app.version.clone(), app.titleid.clone());
        let Some(state) = self.open_send_job(SendKind::Report) else { return };
        tokio::spawn(async move {
            let end = match data::api::post_report(code, &message, app_id, &version, &title_id).await {
                Ok(Some(id)) => {
                    state.step.store(1, Ordering::Relaxed);
                    // The logs ride along on the same report; the report counts as sent either way,
                    // but the step only gets its check when the logs really went with it.
                    if id > 0 {
                        let logs = tokio::task::spawn_blocking(crate::install::logs_for_upload).await.unwrap_or_default();
                        match data::api::post_logs(logs, Some(id)).await {
                            Ok(true) => state.step.store(2, Ordering::Relaxed),
                            Ok(false) => crate::install::log_file(&format!("the server refused the logs for report {id}")),
                            Err(err) => crate::install::log_file(&format!("attaching logs to report {id} failed: {err:#}")),
                        }
                    }
                    SEND_DONE
                }
                Ok(None) => SEND_RATE_LIMITED,
                Err(err) => {
                    crate::install::log_file(&format!("report failed: {err:#}"));
                    SEND_FAILED
                }
            };
            state.outcome.store(end, Ordering::Release);
        });
    }

    /// Settings → About → Send logs.
    pub(super) fn send_logs(&mut self) {
        let Some(state) = self.open_send_job(SendKind::Logs) else { return };
        tokio::spawn(async move {
            let logs = tokio::task::spawn_blocking(crate::install::logs_for_upload).await.unwrap_or_default();
            state.step.store(1, Ordering::Relaxed);
            let end = match data::api::post_logs(logs, None).await {
                Ok(true) => {
                    state.step.store(2, Ordering::Relaxed);
                    SEND_DONE
                }
                Ok(false) => SEND_RATE_LIMITED,
                Err(err) => {
                    crate::install::log_file(&format!("sending logs failed: {err:#}"));
                    SEND_FAILED
                }
            };
            state.outcome.store(end, Ordering::Release);
        });
    }

    /// Opens the progress dialog; None while another upload is still on screen.
    fn open_send_job(&mut self, kind: SendKind) -> Option<Arc<SendState>> {
        if self.send_job.is_some() {
            return None;
        }
        let state = Arc::new(SendState::default());
        self.send_job = Some(SendJob { kind, state: state.clone() });
        self.audio.play(crate::audio::Sfx::ShowModal);
        Some(state)
    }

    /// Tests Wi-Fi/IP and reachability of Catalog, GitHub, and Archive.org concurrently.
    pub(super) fn run_net_test(&mut self) {
        if self.net_test_job.is_some() {
            return;
        }
        let (wifi_connected, ip) = crate::app::sysinfo::net_status();
        let state = Arc::new(std::sync::Mutex::new(NetTestState {
            wifi_connected,
            ip,
            probes: [
                ("VitaForge Catalog", NetProbeStatus::Pending),
                ("GitHub", NetProbeStatus::Pending),
                ("Archive.org", NetProbeStatus::Pending),
            ],
            done: false,
        }));
        self.net_test_job = Some(NetTestJob { state: state.clone() });
        self.audio.play(crate::audio::Sfx::ShowModal);
        let catalog_url = crate::data::api::api_url().to_owned();
        tokio::spawn(async move {
            async fn probe(url: &str) -> NetProbeStatus {
                let start = std::time::Instant::now();
                let res = crate::net::client()
                    .head(url)
                    .timeout(std::time::Duration::from_secs(5))
                    .header("User-Agent", "VitaForge")
                    .send()
                    .await;
                match res {
                    Ok(resp) if resp.status().as_u16() < 500 => {
                        NetProbeStatus::Ok(start.elapsed().as_millis().min(9999) as u32)
                    }
                    Ok(resp) => NetProbeStatus::Err(format!("HTTP {}", resp.status().as_u16())),
                    Err(_) => NetProbeStatus::Err("unreachable".to_owned()),
                }
            }
            let (cat, gh, ia) = tokio::join!(
                probe(&catalog_url),
                probe("https://api.github.com"),
                probe("https://archive.org"),
            );
            if let Ok(mut s) = state.lock() {
                s.probes[0].1 = cat;
                s.probes[1].1 = gh;
                s.probes[2].1 = ia;
                s.done = true;
            }
        });
    }
}

#[derive(Clone, Debug)]
pub enum NetProbeStatus {
    Pending,
    Ok(u32),
    Err(String),
}

#[derive(Clone, Debug)]
pub struct NetTestState {
    pub wifi_connected: bool,
    pub ip: Option<String>,
    pub probes: [(&'static str, NetProbeStatus); 3],
    pub done: bool,
}

pub struct NetTestJob {
    pub state: Arc<std::sync::Mutex<NetTestState>>,
}

impl NetTestJob {
    pub fn snapshot(&self) -> NetTestState {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }
}

/// How a Send logs / Report problem upload ended; 0 while it runs.
pub const SEND_DONE: u8 = 1;
pub const SEND_RATE_LIMITED: u8 = 2;
pub const SEND_FAILED: u8 = 3;

/// Written by the upload task, read by every frame of the dialog.
#[derive(Default)]
pub struct SendState {
    /// The step running now: the ones before it are done, and it is the one that failed.
    pub step: AtomicU8,
    pub outcome: AtomicU8,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SendKind {
    Logs,
    Report,
}

impl SendKind {
    pub fn title(self) -> &'static str {
        match self {
            Self::Logs => "settings-send-logs",
            Self::Report => "bugreport-btn",
        }
    }
    pub fn steps(self) -> [&'static str; 2] {
        match self {
            Self::Logs => ["send-step-collect", "send-step-upload"],
            Self::Report => ["send-step-report", "send-step-attach"],
        }
    }
    /// The closing line for a finished upload.
    pub fn outcome(self, state: u8) -> &'static str {
        match (self, state) {
            (_, SEND_RATE_LIMITED) => "bugreport-rate-limited",
            (Self::Logs, SEND_DONE) => "logs-sent",
            (Self::Logs, _) => "logs-failed",
            (Self::Report, SEND_DONE) => "bugreport-sent",
            (Self::Report, _) => "bugreport-failed",
        }
    }
}

pub struct SendJob {
    pub kind: SendKind,
    pub state: Arc<SendState>,
}

impl SendJob {
    pub fn step(&self) -> u8 {
        self.state.step.load(Ordering::Relaxed)
    }
    /// Read before `step`: Acquire pairs with the task's Release, so a finished job's step is final.
    pub fn outcome(&self) -> u8 {
        self.state.outcome.load(Ordering::Acquire)
    }
    pub fn finished(&self) -> bool {
        self.outcome() != 0
    }
}
