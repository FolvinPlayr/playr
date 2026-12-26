//! The visualizer styles drawn on the graphics card. Like the old MilkDrop ones they work by
//! feedback: every step takes the picture so far, bends and recolours it, and adds something
//! new. The shaders (`shaders/`) do the drawing; this keeps the pictures and moves things along.

use eframe::egui_glow::ShaderVersion;
use eframe::glow::{self, HasContext};
use egui::Vec2;
use std::collections::HashMap;
use std::f32::consts::TAU;

/// Steps per second of music.
pub const RATE: f32 = 60.0;
/// A picture that wasn't on screen for a while doesn't catch up on more steps than this.
const MAX_STEPS: u64 = 4;

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Style {
    Ink,
    Neon,
    Patchwork,
}

impl Style {
    /// Its two shaders: the step from picture to picture, and how the picture is shown.
    fn sources(self) -> (&'static str, &'static str) {
        match self {
            Style::Ink => (include_str!("shaders/ink_step.glsl"), include_str!("shaders/ink_show.glsl")),
            Style::Neon => (include_str!("shaders/neon_step.glsl"), include_str!("shaders/neon_show.glsl")),
            Style::Patchwork => (include_str!("shaders/patch_step.glsl"), include_str!("shaders/patch_show.glsl")),
        }
    }
}

/// What the music is doing in this frame.
#[derive(Clone, Copy)]
pub struct Moment {
    /// Steps since the start.
    pub step: u64,
    /// Beats so far.
    pub beats: u32,
    pub pulse: f32,
    /// Bass, middle, treble: about 1 is usual for the song.
    pub loud: [f32; 3],
}

/// Which of the visualizers on a page this is; each has a picture of its own.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub enum Place {
    Main,
    Radio,
}

struct Program {
    id: glow::Program,
    at: HashMap<&'static str, Option<glow::UniformLocation>>,
}

struct Picture {
    tex: glow::Texture,
    fbo: glow::Framebuffer,
    size: [i32; 2],
}

struct Canvas {
    style: Style,
    size: [i32; 2],
    /// The picture so far, and the one being made of it.
    pics: [Picture; 2],
    /// Blurred a little (half the size) and a lot (an eighth), each with a helper.
    near: [Picture; 2],
    wide: [Picture; 2],
    last: Moment,
    scene: Scene,
}

/// Things that move from step to step, for all styles.
#[derive(Default)]
struct Scene {
    rng: u32,
    time: f32,
    seed: f32,
    /// Sum of the loudness: things that turn faster when it's loud.
    travel: f32,
    lo: [f32; 3],
    hi: [f32; 3],
    /// x, y, size, angle of Ink's pentagon or Neon's frame.
    shape: [f32; 4],
    glow: f32,
    color: [f32; 3],
    heading: f32,
    fly: f32,
    push: f32,
    /// Neon tears its picture in this step.
    tear: bool,
    beats: u32,
}

#[derive(Default)]
pub struct Engine {
    programs: HashMap<(Option<Style>, bool), Program>,
    canvases: HashMap<Place, Canvas>,
    vao: Option<glow::VertexArray>,
    /// The graphics driver can't do it: the plain line is drawn instead.
    pub failed: bool,
}

const NAMES: [&str; 11] = ["prev", "near", "wide", "res", "time", "hit", "pulse", "seed", "loud", "u", "corner"];
/// A triangle that covers everything.
const COVER: &str = "out vec2 uv;\nvoid main() {\n    uv = vec2(gl_VertexID == 1 ? 2.0 : 0.0, gl_VertexID == 2 ? 2.0 : 0.0);\n    gl_Position = vec4(uv * 2.0 - 1.0, 0.0, 1.0);\n}\n";

impl Engine {
    /// Moves the picture on to this moment and draws it. Called while egui paints.
    pub fn paint(&mut self, gl: &glow::Context, place: Place, style: Style, now: Moment, size: Vec2) {
        if self.failed {
            return;
        }
        if let Err(e) = unsafe { self.try_paint(gl, place, style, now, size) } {
            eprintln!("visualizer: {e}");
            self.failed = true;
        }
    }

    unsafe fn try_paint(&mut self, gl: &glow::Context, place: Place, style: Style, now: Moment, size: Vec2) -> Result<(), String> {
        let screen = gl.get_parameter_framebuffer(glow::DRAW_FRAMEBUFFER_BINDING);
        let mut view = [0; 4];
        gl.get_parameter_i32_slice(glow::VIEWPORT, &mut view);
        if self.vao.is_none() {
            self.vao = Some(gl.create_vertex_array()?);
        }
        for key in [(None, false), (Some(style), false), (Some(style), true)] {
            if !self.programs.contains_key(&key) {
                self.programs.insert(key, compile(gl, key.0, key.1)?);
            }
        }
        gl.bind_vertex_array(self.vao);
        gl.disable(glow::SCISSOR_TEST);
        gl.disable(glow::BLEND);

        // Pictures are as big as on screen in points: finer detail is lost on them anyway.
        let size = [(size.x.round() as i32).clamp(16, 2048), (size.y.round() as i32).clamp(16, 1024)];
        let mut canvas = match self.canvases.remove(&place) {
            Some(c) if c.style == style && c.size == size => c,
            old => {
                // At a new size the picture carries on; another style starts afresh.
                let new = Canvas::new(gl, style, size, now, old.as_ref().filter(|c| c.style == style))?;
                if let Some(old) = old {
                    old.free(gl);
                }
                new
            }
        };
        let steps = now.step.saturating_sub(canvas.last.step).min(MAX_STEPS);
        for i in 0..steps {
            let beat = i == 0 && now.beats != canvas.last.beats;
            canvas.scene.step(style, &now, beat);
            canvas.step(gl, &self.programs, &now, beat);
        }
        canvas.last = now;

        gl.bind_framebuffer(glow::FRAMEBUFFER, screen);
        gl.viewport(view[0], view[1], view[2], view[3]);
        gl.enable(glow::SCISSOR_TEST);
        gl.enable(glow::BLEND);
        let show = &self.programs[&(Some(style), true)];
        canvas.bind(gl, show, &now, false);
        gl.uniform_1_f32(show.at["corner"].as_ref(), 6.0);
        gl.draw_arrays(glow::TRIANGLES, 0, 3);
        for unit in (0..3).rev() {
            gl.active_texture(glow::TEXTURE0 + unit);
            gl.bind_texture(glow::TEXTURE_2D, None);
        }
        self.canvases.insert(place, canvas);
        Ok(())
    }

    /// Gives back the graphics memory.
    pub fn free(&mut self, gl: &glow::Context) {
        for (_, c) in self.canvases.drain() {
            unsafe { c.free(gl) };
        }
        for (_, p) in self.programs.drain() {
            unsafe { gl.delete_program(p.id) };
        }
        if let Some(v) = self.vao.take() {
            unsafe { gl.delete_vertex_array(v) };
        }
    }
}

/// The blur (no style), a style's step, or how it's shown.
unsafe fn compile(gl: &glow::Context, style: Option<Style>, show: bool) -> Result<Program, String> {
    let version = match ShaderVersion::get(gl) {
        ShaderVersion::Gl140 => "#version 140\n",
        ShaderVersion::Es300 => "#version 300 es\n",
        _ => return Err("the graphics driver is too old".into()),
    };
    let body = match style {
        None => include_str!("shaders/blur.glsl").to_string(),
        Some(s) if show => format!("{}\n{}", s.sources().1, include_str!("shaders/screen.glsl")),
        Some(s) => s.sources().0.to_string(),
    };
    let fragment = format!("{version}{}\n{body}", include_str!("shaders/common.glsl"));
    let id = gl.create_program()?;
    for (kind, source) in [(glow::VERTEX_SHADER, format!("{version}{COVER}")), (glow::FRAGMENT_SHADER, fragment)] {
        let shader = gl.create_shader(kind)?;
        gl.shader_source(shader, &source);
        gl.compile_shader(shader);
        if !gl.get_shader_compile_status(shader) {
            return Err(format!("{style:?}: {}", gl.get_shader_info_log(shader)));
        }
        gl.attach_shader(id, shader);
        // Goes away together with the program.
        gl.delete_shader(shader);
    }
    gl.link_program(id);
    if !gl.get_program_link_status(id) {
        return Err(format!("{style:?}: {}", gl.get_program_info_log(id)));
    }
    let at = NAMES.iter().map(|n| (*n, gl.get_uniform_location(id, n))).collect();
    Ok(Program { id, at })
}

impl Picture {
    unsafe fn new(gl: &glow::Context, size: [i32; 2], wrap: u32) -> Result<Self, String> {
        let tex = gl.create_texture()?;
        gl.active_texture(glow::TEXTURE0);
        gl.bind_texture(glow::TEXTURE_2D, Some(tex));
        gl.tex_image_2d(glow::TEXTURE_2D, 0, glow::RGBA8 as i32, size[0], size[1], 0, glow::RGBA, glow::UNSIGNED_BYTE, glow::PixelUnpackData::Slice(None));
        for (name, value) in [
            (glow::TEXTURE_MIN_FILTER, glow::LINEAR),
            (glow::TEXTURE_MAG_FILTER, glow::LINEAR),
            (glow::TEXTURE_WRAP_S, wrap),
            (glow::TEXTURE_WRAP_T, wrap),
        ] {
            gl.tex_parameter_i32(glow::TEXTURE_2D, name, value as i32);
        }
        let fbo = gl.create_framebuffer()?;
        gl.bind_framebuffer(glow::FRAMEBUFFER, Some(fbo));
        gl.framebuffer_texture_2d(glow::FRAMEBUFFER, glow::COLOR_ATTACHMENT0, glow::TEXTURE_2D, Some(tex), 0);
        if gl.check_framebuffer_status(glow::FRAMEBUFFER) != glow::FRAMEBUFFER_COMPLETE {
            return Err("can't draw into a texture".into());
        }
        gl.clear_color(0.0, 0.0, 0.0, 1.0);
        gl.clear(glow::COLOR_BUFFER_BIT);
        Ok(Picture { tex, fbo, size })
    }

    unsafe fn target(&self, gl: &glow::Context) {
        gl.bind_framebuffer(glow::FRAMEBUFFER, Some(self.fbo));
        gl.viewport(0, 0, self.size[0], self.size[1]);
    }

    unsafe fn free(self, gl: &glow::Context) {
        gl.delete_framebuffer(self.fbo);
        gl.delete_texture(self.tex);
    }
}

impl Canvas {
    /// A new canvas; `old`, the same one at another size, carries on in it.
    unsafe fn new(gl: &glow::Context, style: Style, size: [i32; 2], now: Moment, old: Option<&Canvas>) -> Result<Self, String> {
        let wrap = glow::REPEAT;
        let part = |n: i32| [(size[0] / n).max(4), (size[1] / n).max(4)];
        let pic = |size| Picture::new(gl, size, wrap);
        let mut canvas = Canvas {
            style,
            size,
            pics: [pic(size)?, pic(size)?],
            near: [pic(part(2))?, pic(part(2))?],
            wide: [pic(part(8))?, pic(part(8))?],
            last: Moment { step: now.step.saturating_sub(1), ..now },
            scene: Scene { rng: chance(), ..Default::default() },
        };
        canvas.scene.begin();
        if let Some(old) = old {
            gl.bind_framebuffer(glow::READ_FRAMEBUFFER, Some(old.pics[0].fbo));
            gl.bind_framebuffer(glow::DRAW_FRAMEBUFFER, Some(canvas.pics[0].fbo));
            gl.blit_framebuffer(0, 0, old.size[0], old.size[1], 0, 0, size[0], size[1], glow::COLOR_BUFFER_BIT, glow::LINEAR);
            canvas.last = old.last;
            canvas.scene = Scene { ..old.scene };
        }
        Ok(canvas)
    }

    unsafe fn step(&mut self, gl: &glow::Context, programs: &HashMap<(Option<Style>, bool), Program>, now: &Moment, beat: bool) {
        let program = &programs[&(Some(self.style), false)];
        self.pics[1].target(gl);
        self.bind(gl, program, now, beat);
        gl.draw_arrays(glow::TRIANGLES, 0, 3);
        self.pics.swap(0, 1);

        let blur = &programs[&(None, false)];
        gl.use_program(Some(blur.id));
        gl.active_texture(glow::TEXTURE0);
        gl.uniform_1_i32(blur.at["prev"].as_ref(), 0);
        let pass = |from: &Picture, to: &Picture, across: bool, reach: f32| {
            let d = if across { [reach / to.size[0] as f32, 0.0] } else { [0.0, reach / to.size[1] as f32] };
            to.target(gl);
            gl.bind_texture(glow::TEXTURE_2D, Some(from.tex));
            gl.uniform_4_f32(blur.at["u"].as_ref(), d[0], d[1], 0.0, 0.0);
            gl.draw_arrays(glow::TRIANGLES, 0, 3);
        };
        pass(&self.pics[0], &self.near[1], true, 1.0);
        pass(&self.near[1], &self.near[0], false, 1.0);
        pass(&self.near[0], &self.wide[1], true, 1.0);
        pass(&self.wide[1], &self.wide[0], false, 1.0);
    }

    /// Hands a shader the pictures and numbers.
    unsafe fn bind(&self, gl: &glow::Context, p: &Program, now: &Moment, beat: bool) {
        gl.use_program(Some(p.id));
        for (unit, (name, pic)) in [("prev", &self.pics[0]), ("near", &self.near[0]), ("wide", &self.wide[0])].into_iter().enumerate() {
            gl.active_texture(glow::TEXTURE0 + unit as u32);
            gl.bind_texture(glow::TEXTURE_2D, Some(pic.tex));
            gl.uniform_1_i32(p.at[name].as_ref(), unit as i32);
        }
        let s = &self.scene;
        gl.uniform_2_f32(p.at["res"].as_ref(), self.size[0] as f32, self.size[1] as f32);
        gl.uniform_1_f32(p.at["time"].as_ref(), s.time);
        gl.uniform_1_f32(p.at["hit"].as_ref(), if beat { 1.0 } else { 0.0 });
        gl.uniform_1_f32(p.at["pulse"].as_ref(), now.pulse);
        gl.uniform_1_f32(p.at["seed"].as_ref(), s.seed);
        gl.uniform_3_f32(p.at["loud"].as_ref(), now.loud[0], now.loud[1], now.loud[2]);
        gl.uniform_4_f32_slice(p.at["u"].as_ref(), &s.numbers(self.style, now));
    }

    unsafe fn free(self, gl: &glow::Context) {
        for p in self.pics.into_iter().chain(self.near).chain(self.wide) {
            p.free(gl);
        }
    }
}

/// A different number every time.
fn chance() -> u32 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(1, |t| t.subsec_nanos() ^ t.as_secs() as u32) | 1
}

/// A full colour, by its place on the colour wheel (0..1).
fn hue(h: f32) -> [f32; 3] {
    [0.0, 1.0 / 3.0, 2.0 / 3.0].map(|o| 0.5 + 0.5 * ((h - o) * TAU).cos())
}

impl Scene {
    fn rand(&mut self) -> f32 {
        let mut x = if self.rng == 0 { 0x9e37_79b9 } else { self.rng };
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        self.rng = x;
        (x >> 8) as f32 / (1u32 << 24) as f32
    }

    fn begin(&mut self) {
        for _ in 0..4 {
            self.rand();
        }
        self.time = self.rand() * 60.0;
        self.new_windows();
        self.new_shape();
    }

    fn new_windows(&mut self) {
        for i in 0..3 {
            self.lo[i] = 0.1 + 0.4 * self.rand();
            self.hi[i] = self.lo[i] + 0.12 + 0.3 * self.rand();
        }
        // The white one stays rare.
        self.hi[1] = self.lo[1] + 0.05 + 0.06 * self.rand();
    }

    fn new_shape(&mut self) {
        self.shape = [0.08 + 0.84 * self.rand(), 0.15 + 0.7 * self.rand(), 0.1 + 0.22 * self.rand(), self.rand() * TAU];
        self.color = hue(self.rand());
        self.glow = 1.0;
    }

    fn step(&mut self, style: Style, now: &Moment, beat: bool) {
        let dt = 1.0 / RATE;
        let before = self.time;
        self.time += dt;
        let all = now.loud.iter().sum::<f32>() / 3.0;
        self.travel += dt * all;
        if beat {
            self.seed = self.rand();
        }
        match style {
            Style::Ink => {
                // A new chemistry now and then.
                if (before / 11.0).floor() != (self.time / 11.0).floor() {
                    self.new_windows();
                }
                self.glow *= 0.86;
                if beat || (self.glow < 0.002 && self.rand() < 0.03) {
                    self.new_shape();
                    self.shape[2] *= if beat { 0.8 + 0.4 * now.loud[0] } else { 0.5 };
                }
            }
            Style::Neon => {
                self.tear = false;
                if beat {
                    self.beats += 1;
                    self.tear = self.beats % 4 == 0;
                    self.new_shape();
                    // Softer than pure neon colours.
                    self.color = self.color.map(|c| 0.15 + 0.75 * c);
                    self.heading += TAU / 4.0;
                    self.push = (now.loud[0] - 0.7).clamp(-0.4, 1.0);
                }
                let speed = dt * (0.05 + 0.05 * all);
                self.shape[0] = (self.shape[0] + self.heading.cos() * speed).rem_euclid(1.0);
                self.shape[1] = (self.shape[1] + self.heading.sin() * speed).rem_euclid(1.0);
                self.shape[3] += dt * (0.4 + 0.9 * all) * if self.seed > 0.5 { 1.0 } else { -1.0 };
                self.fly += dt * (0.05 + 0.16 * self.push);
            }
            Style::Patchwork => {
                if beat {
                    self.color = hue(self.rand());
                }
            }
        }
    }

    /// The four `u` of the style's shaders.
    fn numbers(&self, style: Style, now: &Moment) -> [f32; 16] {
        let mut n = [0.0; 16];
        match style {
            Style::Ink => {
                n[..3].copy_from_slice(&self.lo);
                n[4..7].copy_from_slice(&self.hi);
                n[8..12].copy_from_slice(&self.shape);
                n[12] = self.glow;
                n[13..16].copy_from_slice(&hue(self.time * 0.028));
            }
            Style::Neon => {
                n[..4].copy_from_slice(&self.shape);
                n[4..7].copy_from_slice(&self.color);
                n[7] = if self.tear { 1.0 } else { 0.0 };
                n[8] = self.fly;
                n[9] = 0.35 * (self.travel * 0.11).sin();
                n[10] = 0.25 * (self.travel * 0.083).cos();
                n[11] = now.loud.iter().sum::<f32>() / 3.0;
            }
            Style::Patchwork => {
                n[0] = 38.0;
                n[4..7].copy_from_slice(&self.color);
            }
        }
        n
    }
}
