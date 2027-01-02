#[link(name = "SDL2", kind = "static")]
unsafe extern "C" {}
#[cfg(target_os = "vita")]
#[link(name = "vitaGL", kind = "static")]
#[link(name = "vitashark", kind = "static")]
#[link(name = "SceShaccCgExt", kind = "static")]
#[link(name = "SceShaccCg_stub")]
#[link(name = "taihen_stub")]
#[link(name = "SceKernelDmacMgr_stub")]
#[link(name = "vita2d", kind = "static")]
#[link(name = "mathneon", kind = "static")]
#[link(name = "stdc++")]
unsafe extern "C" {}
#[cfg(target_os = "vita")]
mod vgl;
#[cfg(target_os = "vita")]
mod gl_fx;
#[cfg(target_os = "vita")]
pub(crate) mod vgl_splash_stub;
#[cfg(target_os = "vita")]
mod gl_egui_painter;
#[cfg(not(target_os = "vita"))]
mod egui_painter;
mod ime;
mod surface;
use crate::app::App;
use crate::app::ui::build_ui;
use crate::input::{
    AppCommand, Pointer, TextTarget, held_direction_of, map_controller_button_event,
    map_keyboard_event, open_first_controller, register_vita_controller_mapping,
};
use anyhow::Result;
use std::time::{Duration, Instant};
use surface::{FramePaintStats, HEIGHT, VitaSurface, WIDTH};
const UI_SCALE: f32 = 1.3;
const ACTIVE_FRAME_TIME: Duration = Duration::from_millis(16);
const STICK_REPEAT_DELAY: Duration = Duration::from_millis(200);
const STICK_REPEAT_INTERVAL: Duration = Duration::from_millis(70);
/// Longest nap of the idle loop, so input and background work are still polled every frame.
const IDLE_POLL: Duration = Duration::from_millis(16);
/// Latin scripts only: 1024 wide holds every glyph size the UI uses.
const FONT_ATLAS_SIDE: usize = 1024;
/// Writes per-phase frame timings to the log. Off in normal builds: it hits ux0: from the render thread.
const PERF_LOG: bool = cfg!(feature = "perf-log");
/// Per-phase frame cost, logged every 120 frames to ux0:data/vitaforge/vitaforge.log.
#[derive(Default)]
struct FrameProf {
    pre: Duration,
    clear: Duration,
    tick: Duration,
    run: Duration,
    tess: Duration,
    paint: Duration,
    total: Duration,
    frames: u32,
}
/// Frames slower than this (two refreshes and a bit) are visible stutter.
const SLOW_FRAME: Duration = Duration::from_millis(40);
/// At most one slow-frame line per this long: the log is on ux0: and this is the render thread.
const SLOW_REPORT_EVERY: Duration = Duration::from_secs(60);
/// Slow frames since the last log line, so the logs users send show whether and where the UI lags.
struct SlowFrames {
    since: Instant,
    painted: u32,
    slow: u32,
    worst: Duration,
    /// App tick, UI layout, tessellation and paint of the worst frame.
    worst_phases: [Duration; 4],
}
impl SlowFrames {
    fn new(now: Instant) -> Self {
        Self { since: now, painted: 0, slow: 0, worst: Duration::ZERO, worst_phases: [Duration::ZERO; 4] }
    }
    /// Counts a painted frame; hands back a line to log once a minute, if any frame was slow.
    fn add(&mut self, now: Instant, frame: Duration, phases: [Duration; 4]) -> Option<String> {
        self.painted += 1;
        if frame > SLOW_FRAME {
            self.slow += 1;
            if frame > self.worst {
                (self.worst, self.worst_phases) = (frame, phases);
            }
        }
        if now.duration_since(self.since) < SLOW_REPORT_EVERY {
            return None;
        }
        let done = std::mem::replace(self, Self::new(now));
        let [tick, run, tess, paint] = done.worst_phases.map(|d| d.as_millis());
        (done.slow > 0).then(|| {
            format!(
                "perf/slow: {} of {} frames over {} ms, worst {} ms (tick {tick} ui {run} tess {tess} paint {paint})",
                done.slow, done.painted, SLOW_FRAME.as_millis(), done.worst.as_millis()
            )
        })
    }
}
impl FrameProf {
    fn report(&mut self, frame: Duration) {
        if !PERF_LOG {
            return;
        }
        self.total += frame;
        self.frames += 1;
        if self.frames < 120 {
            return;
        }
        let ms = |d: Duration| d.as_secs_f32() * 1000.0 / self.frames as f32;
        crate::install::log_file(&format!(
            "perf/frame avg ms: total {:.1} pre {:.1} tick {:.1} run {:.1} tess {:.1} clear {:.1} paint {:.1}",
            ms(self.total), ms(self.pre), ms(self.tick), ms(self.run), ms(self.tess), ms(self.clear), ms(self.paint)
        ));
        *self = Self::default();
    }
}
struct ImeSession {
    target: TextTarget,
    query_before: String,
}
pub fn run(mut app: App) -> Result<()> {
    let egui_ctx = egui::Context::default();
    app.icons.preload_home(&egui_ctx);
    crate::install::log_file("boot: SDL init");
    let sdl = sdl2::init().map_err(anyhow::Error::msg)?;
    crate::install::log_file("boot: SDL video init");
    let video = sdl.video().map_err(anyhow::Error::msg)?;
    register_vita_controller_mapping(&sdl).map_err(anyhow::Error::msg)?;
    let controllers = sdl.game_controller().map_err(anyhow::Error::msg)?;
    let mut controller = open_first_controller(&controllers);
    let mut event_pump = sdl.event_pump().map_err(anyhow::Error::msg)?;
    crate::install::log_file("boot: surface init");
    let mut surface = VitaSurface::new(&video)?;
    crate::install::log_boot("surface ready");
    crate::app::ui::apply_theme(&egui_ctx);
    let start_time = Instant::now();
    let mut pointer = Pointer::new();
    let mut ime: Option<ImeSession> = None;
    let mut held_direction = None;
    let mut held_since = Instant::now();
    let mut last_repeat_at = Instant::now();
    let mut last_state_kind = std::mem::discriminant(&app.state);
    let mut transition_started_at = Instant::now();
    const SCREEN_FADE_SECS: f32 = 0.15;
    let mut stalled_frames = 0u32;
    let mut in_background = false;
    let mut prof = FrameProf::default();
    let mut slow_frames = SlowFrames::new(Instant::now());
    // Earliest moment egui (or a worker thread) asked for the next frame.
    let wake_at = std::sync::Arc::new(std::sync::Mutex::new(Instant::now()));
    {
        let wake_at = wake_at.clone();
        egui_ctx.set_request_repaint_callback(move |info| {
            let Some(at) = Instant::now().checked_add(info.delay) else { return };
            let mut wake = wake_at.lock().unwrap_or_else(|e| e.into_inner());
            if at < *wake {
                *wake = at;
            }
        });
    }
    let lower_wake = |at: Instant| {
        let mut wake = wake_at.lock().unwrap_or_else(|e| e.into_inner());
        if at < *wake {
            *wake = at;
        }
    };
    loop {
        let frame_start = Instant::now();
        let mut egui_events = Vec::new();
        pointer.deferred(&mut egui_events);
        let mut direct_commands = Vec::new();
        let screen_points = (WIDTH as f32 / UI_SCALE, HEIGHT as f32 / UI_SCALE);
        for event in event_pump.poll_iter() {
            match event {
                sdl2::event::Event::Quit { .. } => {
                    crate::data::settings::flush();
                    #[cfg(target_os = "vita")]
                    // SAFETY: plain system call, takes no pointers.
                    unsafe {
                        vitasdk_sys::sceKernelExitProcess(0);
                    }
                    #[cfg(not(target_os = "vita"))]
                    return Ok(());
                }
                sdl2::event::Event::AppWillEnterBackground { .. }
                | sdl2::event::Event::AppDidEnterBackground { .. } => {
                    if !in_background && !app.install_busy() {
                        crate::idle_clocks();
                    }
                    in_background = true;
                    held_direction = None;
                }
                sdl2::event::Event::AppWillEnterForeground { .. }
                | sdl2::event::Event::AppDidEnterForeground { .. } => {
                    // Back from LiveArea: apps may have changed, so scan once now.
                    if in_background {
                        app.needs_installed_rescan = true;
                        crate::boost_clocks();
                    }
                    in_background = false;
                    egui_ctx.request_repaint();
                }
                sdl2::event::Event::ControllerDeviceAdded { .. } if controller.is_none() => {
                    controller = open_first_controller(&controllers);
                }
                sdl2::event::Event::ControllerDeviceRemoved { .. } => controller = None,
                _ => {}
            }
            if in_background {
                continue;
            }
            if ime.is_some() {
                ime::feed_event(&event);
                app.last_input_at = Instant::now();
                continue;
            }
            if let Some(command) = map_keyboard_event(&event) {
                app.last_input_at = Instant::now();
                direct_commands.push(command);
            }
            let prev_pointer_events = egui_events.len();
            pointer.map_event(&event, screen_points, UI_SCALE, &mut egui_events);
            if egui_events.len() > prev_pointer_events {
                app.last_input_at = Instant::now();
            }
            if let Some(command) = map_controller_button_event(&event) {
                app.last_input_at = Instant::now();
                direct_commands.push(command);
            }
        }
        if in_background {
            app.tick(&egui_ctx)?;
            crate::install::process_pending_bgdl();
            #[cfg(target_os = "vita")]
            // SAFETY: plain system call, takes no pointers.
            unsafe {
                vitasdk_sys::sceKernelPowerTick(vitasdk_sys::SCE_KERNEL_POWER_TICK_DEFAULT);
            }
            std::thread::sleep(Duration::from_millis(50));
            continue;
        }
        if ime.is_some() {
            if let Some(result) = ime::poll() {
                let session = ime.take().expect("IME session was open");
                ime::close(&video);
                match result {
                    ime::ImeResult::Confirmed(text) => match session.target {
                        TextTarget::Search => {
                            app.handle_command(AppCommand::SetSearchQuery(text))?
                        }
                        TextTarget::Comment => {
                            if !text.is_empty() {
                                app.handle_command(AppCommand::SubmitComment(text))?;
                            }
                        }
                        TextTarget::Report => {
                            app.handle_command(AppCommand::SubmitReport(text))?;
                        }
                        TextTarget::ProfileName => {
                            app.handle_command(AppCommand::SubmitProfileName(text))?;
                        }
                        TextTarget::AuthUsername | TextTarget::AuthPassword | TextTarget::AuthEmail | TextTarget::RomsDir(_) => {
                            app.handle_command(AppCommand::SubmitAuthInput(text))?;
                        }
                        TextTarget::VerifyScore | TextTarget::VerifyNote => {
                            app.handle_command(AppCommand::SubmitVerifyText(text))?;
                        }
                    },
                    ime::ImeResult::Canceled if session.target == TextTarget::Search => {
                        app.handle_command(AppCommand::SetSearchQuery(session.query_before))?;
                    }
                    ime::ImeResult::Canceled => {}
                }
                match session.target {
                    TextTarget::Search => app.handle_command(AppCommand::CloseSearch)?,
                    TextTarget::Comment => app.handle_command(AppCommand::CloseCommentEntry)?,
                    TextTarget::Report => app.handle_command(AppCommand::CloseReportEntry)?,
                    TextTarget::ProfileName => app.handle_command(AppCommand::CloseProfileEntry)?,
                    TextTarget::AuthUsername | TextTarget::AuthPassword | TextTarget::AuthEmail | TextTarget::RomsDir(_) => {
                        app.handle_command(AppCommand::CloseAuthInput)?
                    }
                    TextTarget::VerifyScore | TextTarget::VerifyNote => app.handle_command(AppCommand::CloseVerifyEntry)?,
                }
                held_direction = None;
                held_since = Instant::now();
                last_repeat_at = Instant::now();
            }
        }
        let current_state_kind = std::mem::discriminant(&app.state);
        if current_state_kind != last_state_kind {
            last_state_kind = current_state_kind;
            transition_started_at = Instant::now();
            held_direction = None;
            held_since = Instant::now();
            last_repeat_at = Instant::now();
        }
        let fade_t = (transition_started_at.elapsed().as_secs_f32() / SCREEN_FADE_SECS)
            .clamp(0.0, 1.0);
        let fade_alpha = fade_t * fade_t * (3.0 - 2.0 * fade_t);
        surface.set_frame_alpha(0.82 + 0.18 * fade_alpha);
        if ime.is_none() {
            match held_direction_of(controller.as_ref(), held_direction) {
                Some((direction, _)) if held_direction == Some(direction) => {
                    app.last_input_at = Instant::now();
                    if held_since.elapsed() >= STICK_REPEAT_DELAY
                        && last_repeat_at.elapsed() >= STICK_REPEAT_INTERVAL
                    {
                        direct_commands.push(direction.into());
                        last_repeat_at = Instant::now();
                    }
                }
                Some((direction, from_dpad)) => {
                    app.last_input_at = Instant::now();
                    if !from_dpad {
                        direct_commands.push(direction.into());
                    }
                    held_direction = Some(direction);
                    held_since = Instant::now();
                    last_repeat_at = Instant::now();
                }
                None => held_direction = None,
            }
        }
        let had_input = !egui_events.is_empty() || !direct_commands.is_empty();
        for command in direct_commands {
            app.handle_command(command)?;
        }
        let pending_gpu = surface.pending_texture_uploads();
        app.icons.set_gpu_backlog(pending_gpu);
        prof.pre += frame_start.elapsed();
        let t_tick = Instant::now();
        app.tick(&egui_ctx)?;
        let tick_time = t_tick.elapsed();
        prof.tick += tick_time;
        let text_target = if app.report_entry {
            Some(TextTarget::Report)
        } else if app.profile_rename.is_some() {
            Some(TextTarget::ProfileName)
        } else if let Some(target) = app.auth_input_target {
            Some(target)
        } else if let Some(target) = app.verify_entry {
            Some(target)
        } else {
            None
        };
        let text_target = text_target.or(match &app.state {
            crate::app::AppState::Catalog(catalog) if catalog.search_requested => {
                Some(TextTarget::Search)
            }
            crate::app::AppState::Detail {
                comment_entry_requested: true,
                ..
            } => Some(TextTarget::Comment),
            _ => None,
        });
        // Nothing changed and nothing asked for a frame: the last one stays on screen,
        // so skip layout, tessellation and the GPU submit instead of redrawing it at 60 fps.
        let idle = !had_input
            && ime.is_none()
            && text_target.is_none()
            && held_direction.is_none()
            && fade_t >= 1.0
            && surface.pending_texture_uploads() == 0;
        if idle {
            let wait = wake_at
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .saturating_duration_since(Instant::now());
            if !wait.is_zero() {
                crate::install::process_pending_bgdl();
                #[cfg(target_os = "vita")]
                // SAFETY: plain system call, takes no pointers.
                unsafe {
                    vitasdk_sys::sceKernelPowerTick(vitasdk_sys::SCE_KERNEL_POWER_TICK_DEFAULT);
                }
                std::thread::sleep(wait.min(IDLE_POLL));
                continue;
            }
        }
        // Requests made during this pass lower it again; the output's repaint_delay does too.
        *wake_at.lock().unwrap_or_else(|e| e.into_inner()) = Instant::now() + Duration::from_secs(3600);
        let raw_input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(WIDTH as f32 / UI_SCALE, HEIGHT as f32 / UI_SCALE),
            )),
            viewport_id: egui::ViewportId::ROOT,
            viewports: std::iter::once((
                egui::ViewportId::ROOT,
                egui::ViewportInfo {
                    native_pixels_per_point: Some(UI_SCALE),
                    ..Default::default()
                },
            ))
            .collect(),
            time: Some(start_time.elapsed().as_secs_f64()),
            predicted_dt: ACTIVE_FRAME_TIME.as_secs_f32(),
            // A narrower font atlas: vitaGL copies the whole texture on each patch while it is in use.
            max_texture_side: Some(FONT_ATLAS_SIDE),
            events: egui_events,
            ..Default::default()
        };
        let mut ui_commands = Vec::new();
        let t_run = Instant::now();
        let full_output = egui_ctx.run(raw_input, |ctx| {
            ui_commands = build_ui(ctx, &app);
        });
        let run_time = t_run.elapsed();
        prof.run += run_time;
        if let Some(out) = full_output.viewport_output.get(&egui::ViewportId::ROOT)
            && let Some(at) = Instant::now().checked_add(out.repaint_delay)
        {
            lower_wake(at);
        }
        app.clear_one_shot_ui_state();
        for command in ui_commands {
            app.handle_command(command)?;
        }
        let t_tess = Instant::now();
        let clipped_primitives =
            egui_ctx.tessellate(full_output.shapes, full_output.pixels_per_point);
        let tess_time = t_tess.elapsed();
        prof.tess += tess_time;
        surface.set_common_dialog(ime.is_some());
        let t_clear = Instant::now();
        surface.draw_scene();
        prof.clear += t_clear.elapsed();
        let t_paint = Instant::now();
        let paint_stats: FramePaintStats = surface.paint_egui(
            full_output.pixels_per_point,
            &clipped_primitives,
            &full_output.textures_delta,
        )?;
        let paint_time = t_paint.elapsed();
        prof.paint += paint_time;
        let frame_time = frame_start.elapsed();
        prof.report(frame_time);
        if let Some(line) = slow_frames.add(Instant::now(), frame_time, [tick_time, run_time, tess_time, paint_time]) {
            crate::install::log_file(&line);
        }
        app.icons.set_gpu_backlog(surface.pending_texture_uploads());
        let mut dropped = surface.take_dropped_textures();
        if paint_stats.draw_calls == 0 && paint_stats.missing_textures == 0 {
            stalled_frames += 1;
        } else {
            stalled_frames = 0;
        }
        if stalled_frames >= 30 {
            stalled_frames = 0;
            dropped.extend(surface.force_recover());
            egui_ctx.request_repaint();
        }
        if !dropped.is_empty() {
            app.icons.forget_textures(&egui_ctx, &dropped);
            egui_ctx.request_repaint();
        }
        if paint_stats.missing_textures > 0 {
            lower_wake(Instant::now());
        }
        crate::install::process_pending_bgdl();
        #[cfg(target_os = "vita")]
        // SAFETY: plain system call, takes no pointers.
        unsafe {
            vitasdk_sys::sceKernelPowerTick(vitasdk_sys::SCE_KERNEL_POWER_TICK_DEFAULT);
        }
        if ime.is_none()
            && let Some(target) = text_target
        {
            let purpose = match target {
                TextTarget::Search => ime::ImePurpose::Search,
                TextTarget::Comment => ime::ImePurpose::Comment,
                TextTarget::Report => ime::ImePurpose::Report,
                TextTarget::ProfileName => ime::ImePurpose::ProfileName,
                TextTarget::AuthUsername => ime::ImePurpose::AuthUsername,
                TextTarget::AuthPassword => ime::ImePurpose::AuthPassword,
                TextTarget::AuthEmail => ime::ImePurpose::AuthEmail,
                TextTarget::VerifyScore => ime::ImePurpose::VerifyScore,
                TextTarget::VerifyNote => ime::ImePurpose::VerifyNote,
                TextTarget::RomsDir(_) => ime::ImePurpose::ProfileName,
            };
            let query_before = match &app.state {
                crate::app::AppState::Catalog(catalog) => catalog.search_query.clone(),
                _ => String::new(),
            };
            let initial_string;
            let initial = match target {
                TextTarget::Search => query_before.as_str(),
                TextTarget::Comment | TextTarget::Report => "",
                TextTarget::ProfileName => app.profile_rename.as_deref().unwrap_or(""),
                TextTarget::AuthUsername => {
                    initial_string = app.auth_form.username.clone();
                    initial_string.as_str()
                }
                TextTarget::AuthPassword => {
                    initial_string = app.auth_form.password.clone();
                    initial_string.as_str()
                }
                TextTarget::AuthEmail => {
                    initial_string = app.auth_form.email.clone();
                    initial_string.as_str()
                }
                TextTarget::VerifyScore => {
                    initial_string = app.verify_modal.as_ref().map(|d| d.score.clone()).unwrap_or_default();
                    initial_string.as_str()
                }
                TextTarget::VerifyNote => {
                    initial_string = app.verify_modal.as_ref().map(|d| d.note.clone()).unwrap_or_default();
                    initial_string.as_str()
                }
                TextTarget::RomsDir(index) => {
                    initial_string = app.roms_dirs.get(index as usize).cloned().unwrap_or_default();
                    initial_string.as_str()
                }
            };
            if ime::open(&video, surface.window(), purpose, initial) {
                ime = Some(ImeSession {
                    target,
                    query_before,
                });
                pointer.forget_touch(); // the keyboard eats the events that would have ended this touch
            } else {
                match target {
                    TextTarget::Search => app.handle_command(AppCommand::CloseSearch)?,
                    TextTarget::Comment => app.handle_command(AppCommand::CloseCommentEntry)?,
                    TextTarget::Report => app.handle_command(AppCommand::CloseReportEntry)?,
                    TextTarget::ProfileName => app.handle_command(AppCommand::CloseProfileEntry)?,
                    TextTarget::AuthUsername | TextTarget::AuthPassword | TextTarget::AuthEmail | TextTarget::RomsDir(_) => {
                        app.handle_command(AppCommand::CloseAuthInput)?
                    }
                    TextTarget::VerifyScore | TextTarget::VerifyNote => app.handle_command(AppCommand::CloseVerifyEntry)?,
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slow_frames_are_logged_once_a_minute_with_the_worst_one() {
        let start = Instant::now();
        let ms = Duration::from_millis;
        let mut slow = SlowFrames::new(start);
        assert_eq!(slow.add(start, ms(16), [ms(4); 4]), None);
        assert_eq!(slow.add(start, ms(90), [ms(5), ms(60), ms(10), ms(20)]), None);
        assert_eq!(slow.add(start, ms(50), [ms(10); 4]), None);
        let line = slow.add(start + SLOW_REPORT_EVERY, ms(16), [ms(4); 4]).unwrap();
        assert_eq!(line, "perf/slow: 2 of 4 frames over 40 ms, worst 90 ms (tick 5 ui 60 tess 10 paint 20)");
        // a smooth minute writes nothing
        assert_eq!(slow.add(start + SLOW_REPORT_EVERY * 2, ms(16), [ms(4); 4]), None);
    }


    #[test]
    fn idle_poll_stays_within_one_frame() {
        assert!(IDLE_POLL <= Duration::from_millis(16));
    }
}
