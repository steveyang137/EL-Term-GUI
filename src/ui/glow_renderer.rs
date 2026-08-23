//! Multi-pass OpenGL preview post-process for the optional EL phosphor simulation.

use std::sync::Arc;

use eframe::{egui::mutex::Mutex, glow};
use glow::HasContext as _;

use crate::domain::frame::Frame;

const VERTEX_SHADER: &str = include_str!("shaders/el_glow.vert");
const EMISSION_FRAGMENT_SHADER: &str = include_str!("shaders/emission.frag");
const BLUR_FRAGMENT_SHADER: &str = include_str!("shaders/blur.frag");
const COMPOSITE_FRAGMENT_SHADER: &str = include_str!("shaders/el_glow.frag");

const BLUR_KERNEL_SCALE: f32 = 0.25;
const FAR_GLOW_SCALE: f32 = 2.4;

pub type SharedElGlowRenderer = Arc<Mutex<ElGlowRenderer>>;

#[derive(Clone, Copy)]
pub struct PhysicalViewport {
    pub left: i32,
    pub bottom: i32,
    pub width: i32,
    pub height: i32,
}

#[derive(Clone, Copy)]
struct RenderTarget {
    texture: glow::Texture,
    framebuffer: glow::Framebuffer,
    internal_format: i32,
    format: u32,
}

pub struct ElGlowRenderer {
    emission_program: glow::Program,
    blur_program: glow::Program,
    composite_program: glow::Program,
    vertex_array: glow::VertexArray,
    frame_texture: glow::Texture,
    emission_target: RenderTarget,
    near_ping_target: RenderTarget,
    near_glow_target: RenderTarget,
    far_ping_target: RenderTarget,
    far_glow_target: RenderTarget,
    target_size: [i32; 2],
    spatial_dirty: bool,
    last_radius: Option<f32>,
    pending_upload: Option<FrameUpload>,
    emission_uniform: glow::UniformLocation,
    blur_uniforms: BlurUniforms,
    composite_uniforms: CompositeUniforms,
    destroyed: bool,
}

struct FrameUpload {
    size: [usize; 2],
    pixels: Vec<u8>,
}

struct BlurUniforms {
    source: glow::UniformLocation,
    texel_step: glow::UniformLocation,
}

struct CompositeUniforms {
    emission: glow::UniformLocation,
    near_glow: glow::UniformLocation,
    far_glow: glow::UniformLocation,
    glow_strength: glow::UniformLocation,
}

impl ElGlowRenderer {
    pub fn new(gl: &glow::Context) -> Result<Self, String> {
        let version = if gl.version().is_embedded {
            "#version 300 es"
        } else {
            "#version 330 core"
        };
        unsafe {
            let emission_program = link_program(gl, version, EMISSION_FRAGMENT_SHADER)?;
            let blur_program = link_program(gl, version, BLUR_FRAGMENT_SHADER)?;
            let composite_program = link_program(gl, version, COMPOSITE_FRAGMENT_SHADER)?;
            let vertex_array = gl.create_vertex_array().map_err(gl_error)?;
            let frame_texture =
                create_texture(gl, glow::R8 as i32, glow::RED, glow::NEAREST, &[0])?;

            let emission_target = create_target(gl, glow::R8 as i32, glow::RED)?;
            let near_ping_target = create_target(gl, glow::R8 as i32, glow::RED)?;
            let near_glow_target = create_target(gl, glow::R8 as i32, glow::RED)?;
            let far_ping_target = create_target(gl, glow::R8 as i32, glow::RED)?;
            let far_glow_target = create_target(gl, glow::R8 as i32, glow::RED)?;

            let emission_uniform = required_uniform(gl, emission_program, "u_frame")?;
            let blur_uniforms = BlurUniforms {
                source: required_uniform(gl, blur_program, "u_source")?,
                texel_step: required_uniform(gl, blur_program, "u_texel_step")?,
            };
            let composite_uniforms = CompositeUniforms {
                emission: required_uniform(gl, composite_program, "u_emission")?,
                near_glow: required_uniform(gl, composite_program, "u_near_glow")?,
                far_glow: required_uniform(gl, composite_program, "u_far_glow")?,
                glow_strength: required_uniform(gl, composite_program, "u_glow_strength")?,
            };

            Ok(Self {
                emission_program,
                blur_program,
                composite_program,
                vertex_array,
                frame_texture,
                emission_target,
                near_ping_target,
                near_glow_target,
                far_ping_target,
                far_glow_target,
                target_size: [0, 0],
                spatial_dirty: true,
                last_radius: None,
                pending_upload: None,
                emission_uniform,
                blur_uniforms,
                composite_uniforms,
                destroyed: false,
            })
        }
    }

    pub fn queue_frame(&mut self, frame: &Frame) {
        self.pending_upload = Some(FrameUpload {
            size: [frame.width, frame.height],
            pixels: frame.pixels.clone(),
        });
    }

    /// Rebuilds spatial light only when needed, then composites directly into egui's framebuffer.
    pub fn paint(
        &mut self,
        gl: &glow::Context,
        destination: Option<glow::Framebuffer>,
        viewport: PhysicalViewport,
        strength: f32,
        radius: f32,
    ) {
        if self.destroyed || viewport.width <= 0 || viewport.height <= 0 {
            return;
        }

        unsafe {
            self.configure_pipeline_state(gl);
            if self.upload_pending(gl) {
                self.spatial_dirty = true;
            }
            if self.ensure_target_size(gl, [viewport.width, viewport.height]) {
                self.spatial_dirty = true;
            }

            let radius = radius.max(1.0);
            if self.last_radius != Some(radius) {
                self.last_radius = Some(radius);
                self.spatial_dirty = true;
            }
            if self.spatial_dirty {
                self.render_spatial_light(gl, radius);
                self.spatial_dirty = false;
            }
            self.render_composite(gl, destination, viewport, strength);
        }
    }

    pub fn destroy(&mut self, gl: &glow::Context) {
        if self.destroyed {
            return;
        }
        unsafe {
            gl.delete_texture(self.frame_texture);
            for target in self.all_targets() {
                gl.delete_texture(target.texture);
                gl.delete_framebuffer(target.framebuffer);
            }
            gl.delete_vertex_array(self.vertex_array);
            gl.delete_program(self.emission_program);
            gl.delete_program(self.blur_program);
            gl.delete_program(self.composite_program);
        }
        self.destroyed = true;
    }

    unsafe fn configure_pipeline_state(&self, gl: &glow::Context) {
        unsafe {
            gl.disable(glow::BLEND);
            gl.disable(glow::DEPTH_TEST);
            gl.disable(glow::CULL_FACE);
            gl.disable(glow::SCISSOR_TEST);
            gl.bind_vertex_array(Some(self.vertex_array));
        }
    }

    unsafe fn render_spatial_light(&self, gl: &glow::Context, radius: f32) {
        unsafe {
            let [width, height] = self.target_size;

            gl.bind_framebuffer(glow::FRAMEBUFFER, Some(self.emission_target.framebuffer));
            gl.viewport(0, 0, width, height);
            gl.use_program(Some(self.emission_program));
            bind_texture(gl, self.frame_texture, 0);
            gl.uniform_1_i32(Some(&self.emission_uniform), 0);
            gl.draw_arrays(glow::TRIANGLES, 0, 3);

            let near_step = radius * BLUR_KERNEL_SCALE;
            self.blur_pass(
                gl,
                self.emission_target.texture,
                self.near_ping_target,
                [width, height],
                [near_step / width as f32, 0.0],
            );
            self.blur_pass(
                gl,
                self.near_ping_target.texture,
                self.near_glow_target,
                [width, height],
                [0.0, near_step / height as f32],
            );

            let far_size = half_size(self.target_size);
            let far_step = radius * FAR_GLOW_SCALE * BLUR_KERNEL_SCALE;
            self.blur_pass(
                gl,
                self.emission_target.texture,
                self.far_ping_target,
                far_size,
                [far_step / width as f32, 0.0],
            );
            self.blur_pass(
                gl,
                self.far_ping_target.texture,
                self.far_glow_target,
                far_size,
                [0.0, far_step / height as f32],
            );
        }
    }

    unsafe fn blur_pass(
        &self,
        gl: &glow::Context,
        source: glow::Texture,
        destination: RenderTarget,
        output_size: [i32; 2],
        texel_step: [f32; 2],
    ) {
        unsafe {
            gl.bind_framebuffer(glow::FRAMEBUFFER, Some(destination.framebuffer));
            gl.viewport(0, 0, output_size[0], output_size[1]);
            gl.use_program(Some(self.blur_program));
            bind_texture(gl, source, 0);
            gl.uniform_1_i32(Some(&self.blur_uniforms.source), 0);
            gl.uniform_2_f32(
                Some(&self.blur_uniforms.texel_step),
                texel_step[0],
                texel_step[1],
            );
            gl.draw_arrays(glow::TRIANGLES, 0, 3);
        }
    }

    unsafe fn render_composite(
        &self,
        gl: &glow::Context,
        destination: Option<glow::Framebuffer>,
        viewport: PhysicalViewport,
        strength: f32,
    ) {
        unsafe {
            gl.bind_framebuffer(glow::FRAMEBUFFER, destination);
            gl.viewport(
                viewport.left,
                viewport.bottom,
                viewport.width,
                viewport.height,
            );
            gl.use_program(Some(self.composite_program));
            bind_texture(gl, self.emission_target.texture, 0);
            bind_texture(gl, self.near_glow_target.texture, 1);
            bind_texture(gl, self.far_glow_target.texture, 2);
            gl.uniform_1_i32(Some(&self.composite_uniforms.emission), 0);
            gl.uniform_1_i32(Some(&self.composite_uniforms.near_glow), 1);
            gl.uniform_1_i32(Some(&self.composite_uniforms.far_glow), 2);
            gl.uniform_1_f32(
                Some(&self.composite_uniforms.glow_strength),
                strength.max(0.0),
            );
            gl.draw_arrays(glow::TRIANGLES, 0, 3);
        }
    }

    unsafe fn ensure_target_size(&mut self, gl: &glow::Context, size: [i32; 2]) -> bool {
        if self.target_size == size {
            return false;
        }
        unsafe {
            resize_target(gl, self.emission_target, size);
            resize_target(gl, self.near_ping_target, size);
            resize_target(gl, self.near_glow_target, size);
            let far_size = half_size(size);
            resize_target(gl, self.far_ping_target, far_size);
            resize_target(gl, self.far_glow_target, far_size);
        }
        self.target_size = size;
        true
    }

    unsafe fn upload_pending(&mut self, gl: &glow::Context) -> bool {
        let Some(upload) = self.pending_upload.take() else {
            return false;
        };
        unsafe {
            gl.bind_texture(glow::TEXTURE_2D, Some(self.frame_texture));
            gl.pixel_store_i32(glow::UNPACK_ALIGNMENT, 1);
            gl.tex_image_2d(
                glow::TEXTURE_2D,
                0,
                glow::R8 as i32,
                upload.size[0] as i32,
                upload.size[1] as i32,
                0,
                glow::RED,
                glow::UNSIGNED_BYTE,
                glow::PixelUnpackData::Slice(Some(&upload.pixels)),
            );
        }
        true
    }

    fn all_targets(&self) -> [RenderTarget; 5] {
        [
            self.emission_target,
            self.near_ping_target,
            self.near_glow_target,
            self.far_ping_target,
            self.far_glow_target,
        ]
    }
}

fn half_size(size: [i32; 2]) -> [i32; 2] {
    [((size[0] + 1) / 2).max(1), ((size[1] + 1) / 2).max(1)]
}

unsafe fn bind_texture(gl: &glow::Context, texture: glow::Texture, unit: u32) {
    unsafe {
        gl.active_texture(glow::TEXTURE0 + unit);
        gl.bind_texture(glow::TEXTURE_2D, Some(texture));
    }
}

unsafe fn create_texture(
    gl: &glow::Context,
    internal_format: i32,
    format: u32,
    filter: u32,
    initial: &[u8],
) -> Result<glow::Texture, String> {
    unsafe {
        let texture = gl.create_texture().map_err(gl_error)?;
        gl.bind_texture(glow::TEXTURE_2D, Some(texture));
        gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_MIN_FILTER, filter as i32);
        gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_MAG_FILTER, filter as i32);
        gl.tex_parameter_i32(
            glow::TEXTURE_2D,
            glow::TEXTURE_WRAP_S,
            glow::CLAMP_TO_EDGE as i32,
        );
        gl.tex_parameter_i32(
            glow::TEXTURE_2D,
            glow::TEXTURE_WRAP_T,
            glow::CLAMP_TO_EDGE as i32,
        );
        gl.tex_image_2d(
            glow::TEXTURE_2D,
            0,
            internal_format,
            1,
            1,
            0,
            format,
            glow::UNSIGNED_BYTE,
            glow::PixelUnpackData::Slice(Some(initial)),
        );
        Ok(texture)
    }
}

unsafe fn create_target(
    gl: &glow::Context,
    internal_format: i32,
    format: u32,
) -> Result<RenderTarget, String> {
    unsafe {
        let initial = if format == glow::RGBA {
            &[0, 0, 0, 255][..]
        } else {
            &[0][..]
        };
        let texture = create_texture(gl, internal_format, format, glow::LINEAR, initial)?;
        let framebuffer = gl.create_framebuffer().map_err(gl_error)?;
        gl.bind_framebuffer(glow::FRAMEBUFFER, Some(framebuffer));
        gl.framebuffer_texture_2d(
            glow::FRAMEBUFFER,
            glow::COLOR_ATTACHMENT0,
            glow::TEXTURE_2D,
            Some(texture),
            0,
        );
        if gl.check_framebuffer_status(glow::FRAMEBUFFER) != glow::FRAMEBUFFER_COMPLETE {
            gl.delete_framebuffer(framebuffer);
            gl.delete_texture(texture);
            return Err("EL glow framebuffer is incomplete".to_owned());
        }
        gl.bind_framebuffer(glow::FRAMEBUFFER, None);
        Ok(RenderTarget {
            texture,
            framebuffer,
            internal_format,
            format,
        })
    }
}

unsafe fn resize_target(gl: &glow::Context, target: RenderTarget, size: [i32; 2]) {
    unsafe {
        gl.bind_texture(glow::TEXTURE_2D, Some(target.texture));
        gl.tex_image_2d(
            glow::TEXTURE_2D,
            0,
            target.internal_format,
            size[0],
            size[1],
            0,
            target.format,
            glow::UNSIGNED_BYTE,
            glow::PixelUnpackData::Slice(None),
        );
    }
}

unsafe fn link_program(
    gl: &glow::Context,
    version: &str,
    fragment_source: &str,
) -> Result<glow::Program, String> {
    unsafe {
        let program = gl.create_program().map_err(gl_error)?;
        let vertex = compile_shader(gl, glow::VERTEX_SHADER, version, VERTEX_SHADER)?;
        let fragment = compile_shader(gl, glow::FRAGMENT_SHADER, version, fragment_source)?;
        gl.attach_shader(program, vertex);
        gl.attach_shader(program, fragment);
        gl.link_program(program);
        if !gl.get_program_link_status(program) {
            let error = gl.get_program_info_log(program);
            gl.delete_shader(vertex);
            gl.delete_shader(fragment);
            gl.delete_program(program);
            return Err(format!("EL glow shader link failed: {error}"));
        }
        gl.detach_shader(program, vertex);
        gl.detach_shader(program, fragment);
        gl.delete_shader(vertex);
        gl.delete_shader(fragment);
        Ok(program)
    }
}

unsafe fn compile_shader(
    gl: &glow::Context,
    shader_type: u32,
    version: &str,
    source: &str,
) -> Result<glow::Shader, String> {
    unsafe {
        let shader = gl.create_shader(shader_type).map_err(gl_error)?;
        gl.shader_source(shader, &format!("{version}\n{source}"));
        gl.compile_shader(shader);
        if gl.get_shader_compile_status(shader) {
            Ok(shader)
        } else {
            let error = gl.get_shader_info_log(shader);
            gl.delete_shader(shader);
            Err(format!("EL glow shader compile failed: {error}"))
        }
    }
}

fn required_uniform(
    gl: &glow::Context,
    program: glow::Program,
    name: &str,
) -> Result<glow::UniformLocation, String> {
    unsafe { gl.get_uniform_location(program, name) }
        .ok_or_else(|| format!("EL glow shader uniform is missing: {name}"))
}

fn gl_error(error: String) -> String {
    format!("EL glow OpenGL error: {error}")
}

#[cfg(test)]
mod tests {
    use super::half_size;

    #[test]
    fn half_resolution_targets_round_up_odd_viewports() {
        assert_eq!(half_size([1921, 1081]), [961, 541]);
        assert_eq!(half_size([1, 1]), [1, 1]);
    }
}
