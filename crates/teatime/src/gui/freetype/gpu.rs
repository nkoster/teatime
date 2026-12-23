//! Draw one instanced strip per glyph. The second fragment output controls
//! how much of each destination channel survives, including at glyph overlaps.
use eframe::{
    egui, egui_glow,
    glow::{self, HasContext as _},
};

const VERTEX: &str = r#"#version 330 core
layout(location = 0) in vec2 origin;
layout(location = 1) in vec2 tile;
layout(location = 2) in vec2 extent;
layout(location = 3) in vec4 color;
uniform vec4 viewport;
out vec2 texel;
out vec4 ink;
void main() {
    vec2 delta = vec2(gl_VertexID & 1, gl_VertexID >> 1) * extent;
    vec2 p = (origin + delta - viewport.xy) / viewport.zw;
    gl_Position = vec4(p * vec2(2, -2) + vec2(-1, 1), 0, 1);
    texel = tile + delta;
    ink = color;
}
"#;

const FRAGMENT: &str = r#"#version 330 core
uniform sampler2D atlas;
in vec2 texel;
in vec4 ink;
layout(location = 0, index = 0) out vec4 source;
layout(location = 0, index = 1) out vec4 coverage;
void main() {
    vec3 mask = texelFetch(atlas, ivec2(texel), 0).rgb;
    // The alpha component only matters for grayscale on translucent panes.
    source = ink * vec4(mask, mask.g);
    coverage = ink.a * vec4(mask, mask.g);
}
"#;

#[derive(Clone, Copy)]
pub(super) struct Pipeline {
    program: glow::Program,
    vao: glow::VertexArray,
    buffer: glow::Buffer,
}

const STRIDE: i32 = 28;

impl Pipeline {
    pub(super) fn new(gl: &glow::Context) -> Result<Self, String> {
        let version = gl.version();
        if version.is_embedded || (version.major, version.minor) < (3, 3) {
            return Err("desktop OpenGL 3.3 required".into());
        }
        // SAFETY: eframe makes the GUI context current during app creation.
        // Each handle belongs to this context and is released on failure or exit.
        unsafe {
            let program = gl.create_program()?;
            let result = Self::link(gl, program).and_then(|()| {
                let vao = gl.create_vertex_array()?;
                let buffer = gl
                    .create_buffer()
                    .inspect_err(|_| gl.delete_vertex_array(vao))?;
                gl.bind_vertex_array(Some(vao));
                gl.bind_buffer(glow::ARRAY_BUFFER, Some(buffer));
                for (location, offset) in [(0, 0), (1, 8), (2, 16)] {
                    gl.vertex_attrib_pointer_f32(location, 2, glow::FLOAT, false, STRIDE, offset);
                }
                gl.vertex_attrib_pointer_f32(3, 4, glow::UNSIGNED_BYTE, true, STRIDE, 24);
                for location in 0..4 {
                    gl.enable_vertex_attrib_array(location);
                    gl.vertex_attrib_divisor(location, 1);
                }
                gl.bind_vertex_array(None);
                gl.bind_buffer(glow::ARRAY_BUFFER, None);
                Ok(Self {
                    program,
                    vao,
                    buffer,
                })
            });
            result.inspect_err(|_| gl.delete_program(program))
        }
    }

    fn link(gl: &glow::Context, program: glow::Program) -> Result<(), String> {
        // SAFETY: new() supplies a live program on the current context. GL
        // retains attached shaders until their owning program is deleted.
        unsafe {
            for (kind, source) in [
                (glow::VERTEX_SHADER, VERTEX),
                (glow::FRAGMENT_SHADER, FRAGMENT),
            ] {
                let shader = gl.create_shader(kind)?;
                gl.shader_source(shader, source);
                gl.compile_shader(shader);
                gl.attach_shader(program, shader);
                gl.delete_shader(shader);
                if !gl.get_shader_compile_status(shader) {
                    return Err(gl.get_shader_info_log(shader));
                }
            }
            gl.link_program(program);
            if !gl.get_program_link_status(program) {
                return Err(gl.get_program_info_log(program));
            }
        }
        Ok(())
    }

    pub(super) fn destroy(self, gl: &glow::Context) {
        // SAFETY: called once by the owning app after the last paint.
        unsafe {
            gl.delete_vertex_array(self.vao);
            gl.delete_buffer(self.buffer);
            gl.delete_program(self.program);
        }
    }

    pub(super) fn paint(
        self,
        painter: &egui::Painter,
        texture: egui::TextureHandle,
        bytes: Vec<u8>,
    ) {
        let callback = egui_glow::CallbackFn::new(move |info, painter| {
            let Some(mask) = painter.texture(texture.id()) else {
                return;
            };
            let v = info.viewport_in_pixels();
            if v.width_px <= 0 || v.height_px <= 0 {
                return;
            }
            let gl = painter.gl();
            // SAFETY: the glow paint callback runs in the creating context.
            // Each instance consumes exactly six native floats and four color
            // bytes. egui restores the blend function, program and VAO on return.
            unsafe {
                gl.use_program(Some(self.program));
                gl.bind_vertex_array(Some(self.vao));
                gl.bind_buffer(glow::ARRAY_BUFFER, Some(self.buffer));
                gl.buffer_data_u8_slice(glow::ARRAY_BUFFER, &bytes, glow::STREAM_DRAW);
                gl.active_texture(glow::TEXTURE0);
                gl.bind_texture(glow::TEXTURE_2D, Some(mask));
                gl.uniform_4_f32(
                    gl.get_uniform_location(self.program, "viewport").as_ref(),
                    v.left_px as f32,
                    v.top_px as f32,
                    v.width_px as f32,
                    v.height_px as f32,
                );
                gl.blend_func_separate(
                    glow::ONE,
                    glow::ONE_MINUS_SRC1_COLOR,
                    glow::ONE,
                    glow::ONE_MINUS_SRC_ALPHA,
                );
                let dither = gl.is_enabled(glow::DITHER);
                gl.disable(glow::DITHER);
                gl.draw_arrays_instanced(
                    glow::TRIANGLE_STRIP,
                    0,
                    4,
                    (bytes.len() / STRIDE as usize) as i32,
                );
                if dither {
                    gl.enable(glow::DITHER);
                }
                gl.bind_buffer(glow::ARRAY_BUFFER, None);
            }
        });
        painter.add(egui::PaintCallback {
            rect: painter.clip_rect(),
            callback: std::sync::Arc::new(callback),
        });
    }
}
