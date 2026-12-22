//! Runtime-compiled Cg shaders for VitaForge's GPU UI effects (PS Vita / vitaGL):
//! 1. Animated wave background with 8-bit dithering (eliminates OLED/LCD color banding).
//! 2. Quarter-resolution 2-pass Kawase blur FBO for modals and header glassmorphism.
//!
//! Gracefully returns `None` if `libshacccg.suprx` is unavailable on the console.
#![allow(dead_code)]

use super::vgl::*;
use std::ffi::CStr;

const QUAD_VS_CG: &CStr = c"
void main(
    float2 aPos,
    float2 out vUv : TEXCOORD0,
    float4 out vPos : POSITION
) {
    vUv = aPos * 0.5 + 0.5;
    vPos = float4(aPos, 0.0, 1.0);
}
";

const BG_FS_CG: &CStr = c"
uniform float uTime;
uniform float4 uBaseColor;
uniform float4 uAccentColor;

float4 main(float2 vUv : TEXCOORD0) : COLOR {
    // Two flowing LiveArea-style wave ribbons (branchless, fast on SGX543MP4+).
    float wave1 = 0.55 + 0.14 * sin(vUv.x * 3.2 + uTime * 0.65) + 0.06 * cos(vUv.x * 5.4 - uTime * 0.45);
    float wave2 = 0.35 + 0.12 * cos(vUv.x * 2.6 - uTime * 0.50 + 1.2);
    float band1 = exp(-abs(vUv.y - wave1) * 9.0);
    float band2 = exp(-abs(vUv.y - wave2) * 7.0);
    float blend = clamp(0.10 + (1.0 - vUv.y) * 0.14 + band1 * 0.34 + band2 * 0.22, 0.0, 0.65);
    float3 col = lerp(uBaseColor.rgb, uAccentColor.rgb, blend);
    // Screen-space 8-bit dithering to eliminate banding on 8-bit panels.
    float n = frac(sin(dot(vUv * float2(960.0, 544.0), float2(12.9898, 78.233))) * 43758.5453);
    col += (n - 0.5) * (1.0 / 255.0);
    return float4(col, 1.0);
}
";

const BLUR_FS_CG: &CStr = c"
uniform sampler2D uTex;
uniform float2 uTexel;
uniform float uOffset;

float4 main(float2 vUv : TEXCOORD0) : COLOR {
    // 4-tap Kawase blur (branchless, fast on SGX543MP4+).
    float2 d = uTexel * (uOffset + 0.5);
    float4 c = tex2D(uTex, vUv + float2( d.x,  d.y));
    c       += tex2D(uTex, vUv + float2(-d.x,  d.y));
    c       += tex2D(uTex, vUv + float2( d.x, -d.y));
    c       += tex2D(uTex, vUv + float2(-d.x, -d.y));
    return c * 0.25;
}
";

const FULLSCREEN_QUAD: [f32; 8] = [-1.0, -1.0, 1.0, -1.0, -1.0, 1.0, 1.0, 1.0];

pub struct GlFx {
    quad_vbo: GLuint,
    bg_prog: GLuint,
    bg_attr_pos: GLint,
    bg_u_time: GLint,
    bg_u_base: GLint,
    bg_u_accent: GLint,
    blur_prog: GLuint,
    blur_attr_pos: GLint,
    blur_u_texel: GLint,
    blur_u_offset: GLint,
    fbo_w: i32,
    fbo_h: i32,
    fbo_a: GLuint,
    tex_a: GLuint,
    fbo_b: GLuint,
    tex_b: GLuint,
}

impl GlFx {
    pub fn try_init(screen_w: u32, screen_h: u32) -> Option<Self> {
        // SAFETY: on the thread that owns the vitaGL context (the UI thread); names and sources are C strings, FULLSCREEN_QUAD is
        // uploaded with its real size, and every object is checked before use.
        unsafe {
            let bg_prog = compile_cg_program(QUAD_VS_CG, BG_FS_CG)?;
            let blur_prog = match compile_cg_program(QUAD_VS_CG, BLUR_FS_CG) {
                Some(p) => p,
                None => {
                    glDeleteProgram(bg_prog);
                    return None;
                }
            };
            let bg_attr_pos = glGetAttribLocation(bg_prog, c"aPos".as_ptr() as *const GLchar);
            let bg_u_time = glGetUniformLocation(bg_prog, c"uTime".as_ptr() as *const GLchar);
            let bg_u_base = glGetUniformLocation(bg_prog, c"uBaseColor".as_ptr() as *const GLchar);
            let bg_u_accent = glGetUniformLocation(bg_prog, c"uAccentColor".as_ptr() as *const GLchar);
            let blur_attr_pos = glGetAttribLocation(blur_prog, c"aPos".as_ptr() as *const GLchar);
            let blur_u_texel = glGetUniformLocation(blur_prog, c"uTexel".as_ptr() as *const GLchar);
            let blur_u_offset = glGetUniformLocation(blur_prog, c"uOffset".as_ptr() as *const GLchar);
            if bg_attr_pos < 0 || blur_attr_pos < 0 {
                glDeleteProgram(bg_prog);
                glDeleteProgram(blur_prog);
                return None;
            }

            let mut quad_vbo = 0;
            glGenBuffers(1, &mut quad_vbo);
            glBindBuffer(GL_ARRAY_BUFFER, quad_vbo);
            glBufferData(
                GL_ARRAY_BUFFER,
                std::mem::size_of_val(&FULLSCREEN_QUAD) as GLsizeiptr,
                FULLSCREEN_QUAD.as_ptr().cast(),
                GL_STATIC_DRAW,
            );
            glBindBuffer(GL_ARRAY_BUFFER, 0);

            let fbo_w = (screen_w / 4).max(64) as i32;
            let fbo_h = (screen_h / 4).max(64) as i32;
            let Some((fbo_a, tex_a)) = create_fbo_target(fbo_w, fbo_h) else {
                glDeleteBuffers(1, &quad_vbo);
                glDeleteProgram(bg_prog);
                glDeleteProgram(blur_prog);
                return None;
            };
            let Some((fbo_b, tex_b)) = create_fbo_target(fbo_w, fbo_h) else {
                destroy_fbo_target(fbo_a, tex_a);
                glDeleteBuffers(1, &quad_vbo);
                glDeleteProgram(bg_prog);
                glDeleteProgram(blur_prog);
                return None;
            };

            crate::install::log_file("gl_fx: Cg shaders + FBOs ready");
            Some(Self {
                quad_vbo,
                bg_prog,
                bg_attr_pos,
                bg_u_time,
                bg_u_base,
                bg_u_accent,
                blur_prog,
                blur_attr_pos,
                blur_u_texel,
                blur_u_offset,
                fbo_w,
                fbo_h,
                fbo_a,
                tex_a,
                fbo_b,
                tex_b,
            })
        }
    }

    /// Renders the animated dithered background directly into the bound framebuffer.
    pub fn draw_background(&self, screen_w: u32, screen_h: u32, time: f32, base: [f32; 3], accent: [f32; 3]) {
        // SAFETY: on the thread that owns the vitaGL context (the UI thread); the program and buffer live as long as `self`.
        unsafe {
            glViewport(0, 0, screen_w as i32, screen_h as i32);
            glDisable(GL_SCISSOR_TEST);
            glDisable(GL_BLEND);
            glUseProgram(self.bg_prog);
            if self.bg_u_time >= 0 {
                glUniform1f(self.bg_u_time, time);
            }
            if self.bg_u_base >= 0 {
                glUniform4f(self.bg_u_base, base[0], base[1], base[2], 1.0);
            }
            if self.bg_u_accent >= 0 {
                glUniform4f(self.bg_u_accent, accent[0], accent[1], accent[2], 1.0);
            }
            self.draw_quad(self.bg_attr_pos as GLuint);
            glEnable(GL_BLEND);
        }
    }

    /// Runs a 2-pass quarter-resolution Kawase blur on `src_tex` and returns the blurred texture ID.
    pub fn blur_texture(&self, src_tex: GLuint, screen_w: u32, screen_h: u32) -> GLuint {
        // SAFETY: on the thread that owns the vitaGL context (the UI thread); programs, textures and framebuffers live as long as `self`.
        unsafe {
            glDisable(GL_SCISSOR_TEST);
            glDisable(GL_BLEND);
            glViewport(0, 0, self.fbo_w, self.fbo_h);
            glUseProgram(self.blur_prog);
            if self.blur_u_texel >= 0 {
                glUniform2f(self.blur_u_texel, 1.0 / self.fbo_w as f32, 1.0 / self.fbo_h as f32);
            }

            // Pass 1: src_tex -> fbo_b (offset 1.0)
            glBindFramebuffer(GL_FRAMEBUFFER, self.fbo_b);
            glActiveTexture(GL_TEXTURE0);
            glBindTexture(GL_TEXTURE_2D, src_tex);
            if self.blur_u_offset >= 0 {
                glUniform1f(self.blur_u_offset, 1.0);
            }
            self.draw_quad(self.blur_attr_pos as GLuint);

            // Pass 2: tex_b -> fbo_a (offset 2.0)
            glBindFramebuffer(GL_FRAMEBUFFER, self.fbo_a);
            glBindTexture(GL_TEXTURE_2D, self.tex_b);
            if self.blur_u_offset >= 0 {
                glUniform1f(self.blur_u_offset, 2.0);
            }
            self.draw_quad(self.blur_attr_pos as GLuint);

            // Restore default framebuffer & viewport.
            glBindFramebuffer(GL_FRAMEBUFFER, 0);
            glViewport(0, 0, screen_w as i32, screen_h as i32);
            glEnable(GL_BLEND);
            self.tex_a
        }
    }

    /// # Safety
    /// Needs the vitaGL thread; `attr_pos` must come from the program in use.
    unsafe fn draw_quad(&self, attr_pos: GLuint) {
        unsafe {
            glBindBuffer(GL_ARRAY_BUFFER, self.quad_vbo);
            glEnableVertexAttribArray(attr_pos);
            glVertexAttribPointer(attr_pos, 2, GL_FLOAT, GL_FALSE, 0, std::ptr::null());
            glDrawArrays(GL_TRIANGLE_STRIP, 0, 4);
            glDisableVertexAttribArray(attr_pos);
            glBindBuffer(GL_ARRAY_BUFFER, 0);
        }
    }
}

impl Drop for GlFx {
    fn drop(&mut self) {
        // SAFETY: on the thread that owns the vitaGL context (the UI thread); try_init created these names and nothing uses them after Drop.
        unsafe {
            destroy_fbo_target(self.fbo_a, self.tex_a);
            destroy_fbo_target(self.fbo_b, self.tex_b);
            glDeleteBuffers(1, &self.quad_vbo);
            glDeleteProgram(self.bg_prog);
            glDeleteProgram(self.blur_prog);
        }
    }
}

/// # Safety
/// Needs the vitaGL thread.
unsafe fn compile_cg_shader(kind: GLenum, src: &CStr) -> Option<GLuint> {
    unsafe {
        let shader = glCreateShader(kind);
        if shader == 0 {
            return None;
        }
        let ptr = src.as_ptr() as *const GLchar;
        let len = src.to_bytes().len() as GLint;
        glShaderSource(shader, 1, &ptr, &len);
        glCompileShader(shader);
        let mut status = 0;
        glGetShaderiv(shader, GL_COMPILE_STATUS, &mut status);
        if status == 0 {
            let mut buf = [0u8; 256];
            let mut out_len = 0;
            glGetShaderInfoLog(shader, buf.len() as GLsizei, &mut out_len, buf.as_mut_ptr() as *mut GLchar);
            let msg = std::str::from_utf8(&buf[..(out_len.max(0) as usize).min(buf.len())]).unwrap_or("?");
            crate::install::log_file(&format!("gl_fx: shader compile failed: {msg}"));
            glDeleteShader(shader);
            return None;
        }
        Some(shader)
    }
}

/// # Safety
/// Needs the vitaGL thread.
unsafe fn compile_cg_program(vs_src: &CStr, fs_src: &CStr) -> Option<GLuint> {
    unsafe {
        let vs = compile_cg_shader(GL_VERTEX_SHADER, vs_src)?;
        let fs = match compile_cg_shader(GL_FRAGMENT_SHADER, fs_src) {
            Some(s) => s,
            None => {
                glDeleteShader(vs);
                return None;
            }
        };
        let prog = glCreateProgram();
        glAttachShader(prog, vs);
        glAttachShader(prog, fs);
        glLinkProgram(prog);
        glDeleteShader(vs);
        glDeleteShader(fs);
        let mut status = 0;
        glGetProgramiv(prog, GL_LINK_STATUS, &mut status);
        if status == 0 {
            glDeleteProgram(prog);
            return None;
        }
        Some(prog)
    }
}

/// # Safety
/// Needs the vitaGL thread.
unsafe fn create_fbo_target(w: i32, h: i32) -> Option<(GLuint, GLuint)> {
    unsafe {
        let mut tex = 0;
        glGenTextures(1, &mut tex);
        glBindTexture(GL_TEXTURE_2D, tex);
        glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_MIN_FILTER, GL_LINEAR as GLint);
        glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_MAG_FILTER, GL_LINEAR as GLint);
        glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_WRAP_S, GL_CLAMP_TO_EDGE as GLint);
        glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_WRAP_T, GL_CLAMP_TO_EDGE as GLint);
        glTexImage2D(GL_TEXTURE_2D, 0, GL_RGBA as GLint, w, h, 0, GL_RGBA, GL_UNSIGNED_BYTE, std::ptr::null());

        let mut fbo = 0;
        glGenFramebuffers(1, &mut fbo);
        glBindFramebuffer(GL_FRAMEBUFFER, fbo);
        glFramebufferTexture2D(GL_FRAMEBUFFER, GL_COLOR_ATTACHMENT0, GL_TEXTURE_2D, tex, 0);
        let complete = glCheckFramebufferStatus(GL_FRAMEBUFFER) == GL_FRAMEBUFFER_COMPLETE;
        glBindFramebuffer(GL_FRAMEBUFFER, 0);
        if !complete {
            destroy_fbo_target(fbo, tex);
            return None;
        }
        Some((fbo, tex))
    }
}

/// # Safety
/// Needs the vitaGL thread; both names must be live and not used again.
unsafe fn destroy_fbo_target(fbo: GLuint, tex: GLuint) {
    unsafe {
        glDeleteFramebuffers(1, &fbo);
        glDeleteTextures(1, &tex);
    }
}
