use anyhow::{Context, Result};
use sdl2::video::Window;

#[derive(Default, Clone, Copy)]
pub struct FramePaintStats {
    pub draw_calls: u32,
    pub missing_textures: u32,
}
pub const WIDTH: u32 = 960;
pub const HEIGHT: u32 = 544;

#[cfg(target_os = "vita")]
pub struct VitaSurface {
    window: Window,
    egui_painter: crate::shell::gl_egui_painter::GlEguiPainter,
    has_common_dialog: bool,
    started_at: std::time::Instant,
}

#[cfg(not(target_os = "vita"))]
pub struct VitaSurface {
    egui_painter: crate::shell::egui_painter::SdlEguiPainter,
    canvas: sdl2::render::Canvas<Window>,
}

#[cfg(target_os = "vita")]
impl VitaSurface {
    pub fn new(video: &sdl2::VideoSubsystem) -> Result<Self> {
        use crate::shell::vgl::{
            GL_FALSE, SCE_GXM_MULTISAMPLE_NONE, vglInitExtended, vglSetCircularPoolSize,
            vglSwapBuffers,
        };

        crate::shell::vgl_splash_stub::retain_splash_stubs();
        crate::install::log_file("boot: vglInitExtended begin");
        // SAFETY: first vitaGL calls, on the thread that keeps the context; no pointers.
        unsafe {
            // Bytes, split across the display buffers. Tiny on purpose: the painter draws only from
            // VBO/IBO, so the pool is unused and this frees ~32 MiB. Drawing from client-side
            // arrays would overflow it on every draw (malloc + GC per draw): raise it first.
            vglSetCircularPoolSize(3 * 1024);
            let resolution_fallback = vglInitExtended(
                0,
                WIDTH as i32,
                HEIGHT as i32,
                0x0180_0000,
                SCE_GXM_MULTISAMPLE_NONE,
            );
            if resolution_fallback != GL_FALSE {
                anyhow::bail!("vitaGL could not use the required 960x544 resolution");
            }
        }
        crate::install::log_file("vitaGL: vglInitExtended ok (VitaDB-compatible)");

        let mut egui_painter = crate::shell::gl_egui_painter::GlEguiPainter::new();
        crate::install::log_file("boot: GL painter init");
        egui_painter
            .init(WIDTH, HEIGHT)
            .context("failed to init GL egui painter (shader compile/link)")?;
        egui_painter.prewarm();
        crate::install::log_file("vitaGL: egui painter shaders ready");

        let window = video
            .window("vitaForge", WIDTH, HEIGHT)
            .position_centered()
            .build()
            .context("failed to create SDL window")?;

        egui_painter.clear();
        // SAFETY: vitaGL is up and this is its thread.
        unsafe {
            vglSwapBuffers(GL_FALSE);
        }

        Ok(Self {
            window,
            egui_painter,
            has_common_dialog: false,
            started_at: std::time::Instant::now(),
        })
    }

    pub fn window(&self) -> &Window {
        &self.window
    }

    pub fn set_common_dialog(&mut self, active: bool) {
        self.has_common_dialog = active;
    }

    pub fn draw_scene(&mut self) {
        let p = crate::app::ui::theme::pal();
        let to_rgb = |c: egui::Color32| [c.r() as f32 / 255.0, c.g() as f32 / 255.0, c.b() as f32 / 255.0];
        self.egui_painter.draw_background(
            self.started_at.elapsed().as_secs_f32(),
            to_rgb(p.bg_deep),
            to_rgb(p.accent),
        );
    }

    pub fn pending_texture_uploads(&self) -> usize {
        self.egui_painter.pending_uploads()
    }

    pub fn take_dropped_textures(&mut self) -> Vec<egui::TextureId> {
        self.egui_painter.take_dropped_textures()
    }

    pub fn force_recover(&mut self) -> Vec<egui::TextureId> {
        self.egui_painter.force_recover()
    }

    pub fn paint_egui(
        &mut self,
        pixels_per_point: f32,
        primitives: &[egui::ClippedPrimitive],
        textures_delta: &egui::TexturesDelta,
    ) -> Result<FramePaintStats> {
        use crate::shell::gl_egui_painter::PaintStats;
        use crate::shell::vgl::{GL_FALSE, GL_TRUE, vglSwapBuffers};

        let PaintStats {
            draw_calls,
            missing_textures,
        } = self.egui_painter.paint(
            [WIDTH, HEIGHT],
            pixels_per_point,
            primitives,
            textures_delta,
        )?;
        let flag = if self.has_common_dialog {
            GL_TRUE
        } else {
            GL_FALSE
        };
        // SAFETY: vitaGL is up and this is its thread.
        unsafe {
            vglSwapBuffers(flag);
        }
        Ok(FramePaintStats {
            draw_calls,
            missing_textures,
        })
    }

    pub fn set_frame_alpha(&mut self, alpha: f32) {
        self.egui_painter.set_frame_alpha(alpha);
    }
}

#[cfg(not(target_os = "vita"))]
impl VitaSurface {
    pub fn new(video: &sdl2::VideoSubsystem) -> Result<Self> {
        use crate::shell::egui_painter::SdlEguiPainter;

        sdl2::hint::set("SDL_RENDER_SCALE_QUALITY", "1");
        let window = video
            .window("vitaForge", WIDTH, HEIGHT)
            .position_centered()
            .build()
            .context("failed to create SDL window")?;
        let mut canvas = window
            .into_canvas()
            .accelerated()
            .present_vsync()
            .build()
            .map_err(anyhow::Error::msg)
            .context("failed to create SDL renderer")?;
        canvas
            .set_logical_size(WIDTH, HEIGHT)
            .map_err(anyhow::Error::msg)
            .context("failed to set logical render size")?;
        let mut egui_painter = SdlEguiPainter::default();
        egui_painter.prewarm(&mut canvas);
        Ok(Self {
            egui_painter,
            canvas,
        })
    }

    pub fn window(&self) -> &Window {
        self.canvas.window()
    }

    pub fn set_common_dialog(&mut self, _active: bool) {}

    pub fn draw_scene(&mut self) {
        self.canvas.set_clip_rect(None);
        self.canvas.set_draw_color(sdl2::pixels::Color::BLACK);
        self.canvas.clear();
    }

    pub fn pending_texture_uploads(&self) -> usize {
        self.egui_painter.pending_uploads()
    }

    pub fn take_dropped_textures(&mut self) -> Vec<egui::TextureId> {
        self.egui_painter.take_dropped_textures()
    }

    pub fn force_recover(&mut self) -> Vec<egui::TextureId> {
        self.egui_painter.force_recover()
    }

    pub fn paint_egui(
        &mut self,
        pixels_per_point: f32,
        primitives: &[egui::ClippedPrimitive],
        textures_delta: &egui::TexturesDelta,
    ) -> Result<FramePaintStats> {
        use crate::shell::egui_painter::PaintStats;

        let PaintStats {
            draw_calls,
            missing_textures,
        } = self.egui_painter.paint(
            &mut self.canvas,
            [WIDTH, HEIGHT],
            pixels_per_point,
            primitives,
            textures_delta,
        )?;
        self.canvas.present();
        Ok(FramePaintStats {
            draw_calls,
            missing_textures,
        })
    }

    pub fn set_frame_alpha(&mut self, _alpha: f32) {}
}
