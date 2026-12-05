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
const IDLE_CLOCK_AFTER: Duration = Duration::from_secs(30);
const STICK_REPEAT_DELAY: Duration = Duration::from_millis(200);
const STICK_REPEAT_INTERVAL: Duration = Duration::from_millis(70);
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
    worst: Duration,
    frames: u32,
    window: Option<Instant>,
}
impl FrameProf {
    /// Returns the overlay line once per 120-frame window.
    fn report(&mut self, frame: Duration) -> Option<String> {
        let window = *self.window.get_or_insert_with(Instant::now);
        self.total += frame;
        self.worst = self.worst.max(frame);
        self.frames += 1;
        if self.frames < 120 {
            return None;
        }
        let ms = |d: Duration| d.as_secs_f32() * 1000.0 / self.frames as f32;
        // Wall-clock fps includes the vsync wait that `total` (CPU work) leaves out.
        let fps = self.frames as f32 / window.elapsed().as_secs_f32().max(0.001);
        let mem = crate::app::sysinfo::memory_summary();
        // A ux0 write every 2 s was itself a periodic hitch (and ~43k lines a day): log once a
        // minute, or at once when this window had a real stall.
        static WINDOWS: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let n = WINDOWS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        if n % 30 == 0 || self.worst >= Duration::from_millis(100) {
        crate::install::log_file(&format!(
            "perf/frame fps {fps:.0} worst {:.1}ms · avg ms: total {:.1} pre {:.1} tick {:.1} run {:.1} tess {:.1} clear {:.1} paint {:.1} · {mem}",
            self.worst.as_secs_f32() * 1000.0,
            ms(self.total), ms(self.pre), ms(self.tick), ms(self.run), ms(self.tess), ms(self.clear), ms(self.paint)
        ));
        }
        let line = format!(
            "{fps:.0} fps · worst {:.0} ms · cpu {:.1} ms\n{mem}",
            self.worst.as_secs_f32() * 1000.0,
            ms(self.total)
        );
        *self = Self { window: Some(Instant::now()), ..Self::default() };
        Some(line)
    }
}
struct ImeSession {
    target: TextTarget,
    query_before: String,
}
pub fn run(mut app: App) -> Result<()> {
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
    crate::install::log_file("boot: surface ready");
    let egui_ctx = egui::Context::default();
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
    let mut perf_overlay = false;
    let mut first_frame_logged = false;
    let mut clocks_low = false;
    let mut perf_line = String::from("measuring…");
    loop {
        let frame_start = Instant::now();
        let mut egui_events = Vec::new();
        pointer.deferred(&mut egui_events);
        let mut direct_commands = Vec::new();
        let screen_points = (WIDTH as f32 / UI_SCALE, HEIGHT as f32 / UI_SCALE);
        for event in event_pump.poll_iter() {
            match event {
                sdl2::event::Event::Quit { .. } => {
                    #[cfg(target_os = "vita")]
                    unsafe {
                        vitasdk_sys::sceKernelExitProcess(0);
                    }
                    #[cfg(not(target_os = "vita"))]
                    return Ok(());
                }
                sdl2::event::Event::AppWillEnterBackground { .. }
                | sdl2::event::Event::AppDidEnterBackground { .. } => {
                    in_background = true;
                    held_direction = None;
                }
                sdl2::event::Event::AppWillEnterForeground { .. }
                | sdl2::event::Event::AppDidEnterForeground { .. } => {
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
            // L + R + SELECT toggles the perf overlay (FPS, frame time, memory) without a settings row.
            if let sdl2::event::Event::ControllerButtonDown { button: sdl2::controller::Button::Back, .. } = event {
                if controller.as_ref().is_some_and(|c| {
                    c.button(sdl2::controller::Button::LeftShoulder) && c.button(sdl2::controller::Button::RightShoulder)
                }) {
                    perf_overlay = !perf_overlay;
                    continue;
                }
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
                        TextTarget::Chat => app.handle_command(AppCommand::SubmitChatText(text))?,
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
                    TextTarget::Chat => app.handle_command(AppCommand::CloseChatEntry)?,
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
        for command in direct_commands {
            app.handle_command(command)?;
        }
        // Idle with nothing installing: drop the ARM clock to save battery; any input restores 444 the same frame.
        let idle = !app.install_busy() && app.last_input_at.elapsed() >= IDLE_CLOCK_AFTER;
        if idle != clocks_low {
            clocks_low = idle;
            #[cfg(target_os = "vita")]
            unsafe {
                vitasdk_sys::scePowerSetArmClockFrequency(if idle { 333 } else { 444 });
            }
            crate::install::log_file(if idle { "power: idle, arm 333" } else { "power: active, arm 444" });
        }
        let pending_gpu = surface.pending_texture_uploads();
        app.icons.set_gpu_backlog(pending_gpu);
        prof.pre += frame_start.elapsed();
        let t_tick = Instant::now();
        app.tick(&egui_ctx)?;
        prof.tick += t_tick.elapsed();
        let text_target = if app.report_entry {
            Some(TextTarget::Report)
        } else if app.profile_rename.is_some() {
            Some(TextTarget::ProfileName)
        } else if let Some(target) = app.auth_input_target {
            Some(target)
        } else if let Some(target) = app.verify_entry {
            Some(target)
        } else if app.chat.as_ref().is_some_and(|chat| chat.prompt.is_some()) {
            Some(TextTarget::Chat)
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
            events: egui_events,
            ..Default::default()
        };
        let mut ui_commands = Vec::new();
        let t_run = Instant::now();
        let full_output = egui_ctx.run(raw_input, |ctx| {
            ui_commands = build_ui(ctx, &app);
            if perf_overlay {
                let painter = ctx.layer_painter(egui::LayerId::new(egui::Order::Debug, egui::Id::new("perf")));
                let pos = egui::pos2(screen_points.0 - 6.0, 6.0);
                let galley = painter.layout_no_wrap(perf_line.clone(), egui::FontId::monospace(11.0), egui::Color32::WHITE);
                let rect = egui::Align2::RIGHT_TOP.anchor_size(pos, galley.size()).expand(4.0);
                painter.rect_filled(rect, 4.0, egui::Color32::from_black_alpha(190));
                painter.galley(rect.min + egui::vec2(4.0, 4.0), galley, egui::Color32::WHITE);
            }
        });
        prof.run += t_run.elapsed();
        app.clear_one_shot_ui_state();
        for command in ui_commands {
            app.handle_command(command)?;
        }
        let t_tess = Instant::now();
        let clipped_primitives =
            egui_ctx.tessellate(full_output.shapes, full_output.pixels_per_point);
        prof.tess += t_tess.elapsed();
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
        prof.paint += t_paint.elapsed();
        if !first_frame_logged {
            first_frame_logged = true;
            crate::install::log_file(&format!("boot: first frame after {} ms in shell", start_time.elapsed().as_millis()));
        }
        if let Some(line) = prof.report(frame_start.elapsed()) {
            perf_line = line;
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
        crate::install::process_pending_bgdl();
        #[cfg(target_os = "vita")]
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
                TextTarget::Chat => match app.chat.as_ref().and_then(|chat| chat.prompt.as_ref()) {
                    Some(crate::app::chat::Prompt::Message | crate::app::chat::Prompt::Edit(..)) => ime::ImePurpose::ChatMessage,
                    _ => ime::ImePurpose::ChatName,
                },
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
                TextTarget::Chat => {
                    initial_string = match app.chat.as_ref().and_then(|chat| chat.prompt.as_ref()) {
                        Some(crate::app::chat::Prompt::Edit(_, text)) => text.clone(),
                        _ => String::new(),
                    };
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
                    TextTarget::Chat => app.handle_command(AppCommand::CloseChatEntry)?,
                }
            }
        }
    }
}
