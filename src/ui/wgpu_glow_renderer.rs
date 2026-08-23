//! WGPU implementation of the high-resolution EL preview pipeline.

use std::{num::NonZeroU64, sync::Arc};

use bytemuck::{Pod, Zeroable};
use eframe::{
    egui::{self, mutex::Mutex},
    egui_wgpu::{self, wgpu},
};
use wgpu::util::DeviceExt as _;

use crate::domain::frame::Frame;

const EMISSION_SHADER: &str = include_str!("shaders/emission.wgsl");
const BLUR_SHADER: &str = include_str!("shaders/blur.wgsl");
const COMPOSITE_SHADER: &str = include_str!("shaders/el_glow.wgsl");
const BLUR_KERNEL_SCALE: f32 = 0.25;
const FAR_GLOW_SCALE: f32 = 2.4;

#[derive(Clone)]
pub struct WgpuElGlowRenderer {
    input: Arc<Mutex<PendingInput>>,
    backend_label: String,
}

#[derive(Default)]
struct PendingInput {
    upload: Option<FrameUpload>,
}

struct FrameUpload {
    size: [u32; 2],
    pixels: Vec<u8>,
}

struct WgpuGlowCallback {
    input: Arc<Mutex<PendingInput>>,
    rect: egui::Rect,
    strength: f32,
    radius: f32,
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct BlurParams {
    texel_step: [f32; 2],
    padding: [f32; 2],
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct CompositeParams {
    glow_strength: f32,
    padding: [f32; 3],
}

struct SampledTexture {
    _texture: wgpu::Texture,
    view: wgpu::TextureView,
    size: [u32; 2],
}

struct RenderTarget {
    _texture: wgpu::Texture,
    view: wgpu::TextureView,
}

struct WgpuGlowResources {
    emission_pipeline: wgpu::RenderPipeline,
    blur_pipeline: wgpu::RenderPipeline,
    composite_pipeline: wgpu::RenderPipeline,
    emission_layout: wgpu::BindGroupLayout,
    blur_layout: wgpu::BindGroupLayout,
    composite_layout: wgpu::BindGroupLayout,
    nearest_sampler: wgpu::Sampler,
    linear_sampler: wgpu::Sampler,
    source: SampledTexture,
    emission_target: RenderTarget,
    near_ping_target: RenderTarget,
    near_glow_target: RenderTarget,
    far_ping_target: RenderTarget,
    far_glow_target: RenderTarget,
    target_size: [u32; 2],
    emission_bind_group: wgpu::BindGroup,
    blur_bind_groups: [wgpu::BindGroup; 4],
    composite_bind_group: wgpu::BindGroup,
    blur_uniforms: [wgpu::Buffer; 4],
    composite_uniform: wgpu::Buffer,
    spatial_dirty: bool,
    last_radius: Option<f32>,
}

impl WgpuElGlowRenderer {
    pub fn new(render_state: &egui_wgpu::RenderState) -> Self {
        let resources = WgpuGlowResources::new(&render_state.device, render_state.target_format);
        render_state
            .renderer
            .write()
            .callback_resources
            .insert(resources);

        let info = render_state.adapter.get_info();
        let backend_label = format!("wgpu / {:?} / {}", info.backend, info.name);
        eprintln!("EL preview renderer: {backend_label}");
        Self {
            input: Arc::new(Mutex::new(PendingInput::default())),
            backend_label,
        }
    }

    pub fn queue_frame(&self, frame: &Frame) {
        let pixels = frame
            .pixels
            .iter()
            .map(|pixel| if *pixel == 0 { 0 } else { 255 })
            .collect();
        self.input.lock().upload = Some(FrameUpload {
            size: [frame.width as u32, frame.height as u32],
            pixels,
        });
    }

    pub fn backend_label(&self) -> &str {
        &self.backend_label
    }

    pub fn paint_callback(
        &self,
        rect: egui::Rect,
        strength: f32,
        radius: f32,
    ) -> egui::PaintCallback {
        egui_wgpu::Callback::new_paint_callback(
            rect,
            WgpuGlowCallback {
                input: Arc::clone(&self.input),
                rect,
                strength,
                radius,
            },
        )
    }
}

impl egui_wgpu::CallbackTrait for WgpuGlowCallback {
    fn prepare(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        screen_descriptor: &egui_wgpu::ScreenDescriptor,
        encoder: &mut wgpu::CommandEncoder,
        callback_resources: &mut egui_wgpu::CallbackResources,
    ) -> Vec<wgpu::CommandBuffer> {
        let resources = callback_resources
            .get_mut::<WgpuGlowResources>()
            .expect("EL preview WGPU resources must be installed at startup");
        if let Some(upload) = self.input.lock().upload.take() {
            resources.upload_frame(device, queue, upload);
        }

        let viewport = egui::epaint::ViewportInPixels::from_points(
            &self.rect,
            screen_descriptor.pixels_per_point,
            screen_descriptor.size_in_pixels,
        );
        if viewport.width_px <= 0 || viewport.height_px <= 0 {
            return Vec::new();
        }
        let target_size = [viewport.width_px as u32, viewport.height_px as u32];
        resources.ensure_target_size(device, target_size);
        resources.update_parameters(queue, self.radius, self.strength);
        resources.encode_spatial_light(encoder);
        Vec::new()
    }

    fn paint(
        &self,
        _info: egui::PaintCallbackInfo,
        render_pass: &mut wgpu::RenderPass<'static>,
        callback_resources: &egui_wgpu::CallbackResources,
    ) {
        let resources = callback_resources
            .get::<WgpuGlowResources>()
            .expect("EL preview WGPU resources must be installed at startup");
        render_pass.set_pipeline(&resources.composite_pipeline);
        render_pass.set_bind_group(0, &resources.composite_bind_group, &[]);
        render_pass.draw(0..3, 0..1);
    }
}

impl WgpuGlowResources {
    fn new(device: &wgpu::Device, target_format: wgpu::TextureFormat) -> Self {
        let emission_layout = texture_layout(device, "el emission layout", false);
        let blur_layout = texture_layout(device, "el blur layout", true);
        let composite_layout = composite_layout(device);
        let emission_pipeline = create_pipeline(
            device,
            "el emission pipeline",
            EMISSION_SHADER,
            &emission_layout,
            wgpu::TextureFormat::R8Unorm,
        );
        let blur_pipeline = create_pipeline(
            device,
            "el blur pipeline",
            BLUR_SHADER,
            &blur_layout,
            wgpu::TextureFormat::R8Unorm,
        );
        let composite_pipeline = create_pipeline(
            device,
            "el composite pipeline",
            COMPOSITE_SHADER,
            &composite_layout,
            target_format,
        );

        let nearest_sampler =
            create_sampler(device, "el nearest sampler", wgpu::FilterMode::Nearest);
        let linear_sampler = create_sampler(device, "el linear sampler", wgpu::FilterMode::Linear);
        let source = create_source_texture(device, [1, 1]);
        let emission_target = create_render_target(device, "el emission", [1, 1]);
        let near_ping_target = create_render_target(device, "el near ping", [1, 1]);
        let near_glow_target = create_render_target(device, "el near glow", [1, 1]);
        let far_ping_target = create_render_target(device, "el far ping", [1, 1]);
        let far_glow_target = create_render_target(device, "el far glow", [1, 1]);
        let blur_uniforms = [
            create_uniform_buffer(device, "el near horizontal", &BlurParams::zeroed()),
            create_uniform_buffer(device, "el near vertical", &BlurParams::zeroed()),
            create_uniform_buffer(device, "el far horizontal", &BlurParams::zeroed()),
            create_uniform_buffer(device, "el far vertical", &BlurParams::zeroed()),
        ];
        let composite_uniform = create_uniform_buffer(
            device,
            "el composite parameters",
            &CompositeParams {
                glow_strength: 1.0,
                padding: [0.0; 3],
            },
        );

        let emission_bind_group =
            emission_bind_group(device, &emission_layout, &source.view, &nearest_sampler);
        let blur_bind_groups = blur_bind_groups(
            device,
            &blur_layout,
            &linear_sampler,
            [
                &emission_target.view,
                &near_ping_target.view,
                &emission_target.view,
                &far_ping_target.view,
            ],
            &blur_uniforms,
        );
        let composite_bind_group = composite_bind_group(
            device,
            &composite_layout,
            &emission_target.view,
            &near_glow_target.view,
            &far_glow_target.view,
            &linear_sampler,
            &composite_uniform,
        );

        Self {
            emission_pipeline,
            blur_pipeline,
            composite_pipeline,
            emission_layout,
            blur_layout,
            composite_layout,
            nearest_sampler,
            linear_sampler,
            source,
            emission_target,
            near_ping_target,
            near_glow_target,
            far_ping_target,
            far_glow_target,
            target_size: [1, 1],
            emission_bind_group,
            blur_bind_groups,
            composite_bind_group,
            blur_uniforms,
            composite_uniform,
            spatial_dirty: true,
            last_radius: None,
        }
    }

    fn upload_frame(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, upload: FrameUpload) {
        if self.source.size != upload.size {
            self.source = create_source_texture(device, upload.size);
            self.rebuild_bind_groups(device);
        }
        queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &self.source._texture,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            &upload.pixels,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(upload.size[0]),
                rows_per_image: Some(upload.size[1]),
            },
            extent(upload.size),
        );
        self.spatial_dirty = true;
    }

    fn ensure_target_size(&mut self, device: &wgpu::Device, size: [u32; 2]) {
        if self.target_size == size {
            return;
        }
        let far_size = half_size(size);
        self.emission_target = create_render_target(device, "el emission", size);
        self.near_ping_target = create_render_target(device, "el near ping", size);
        self.near_glow_target = create_render_target(device, "el near glow", size);
        self.far_ping_target = create_render_target(device, "el far ping", far_size);
        self.far_glow_target = create_render_target(device, "el far glow", far_size);
        self.target_size = size;
        self.last_radius = None;
        self.rebuild_bind_groups(device);
        self.spatial_dirty = true;
    }

    fn update_parameters(&mut self, queue: &wgpu::Queue, radius: f32, strength: f32) {
        let radius = radius.max(1.0);
        if self.last_radius != Some(radius) {
            let [width, height] = self.target_size.map(|value| value.max(1) as f32);
            let near_step = radius * BLUR_KERNEL_SCALE;
            let far_step = radius * FAR_GLOW_SCALE * BLUR_KERNEL_SCALE;
            let params = [
                BlurParams {
                    texel_step: [near_step / width, 0.0],
                    padding: [0.0; 2],
                },
                BlurParams {
                    texel_step: [0.0, near_step / height],
                    padding: [0.0; 2],
                },
                BlurParams {
                    texel_step: [far_step / width, 0.0],
                    padding: [0.0; 2],
                },
                BlurParams {
                    texel_step: [0.0, far_step / height],
                    padding: [0.0; 2],
                },
            ];
            for (buffer, params) in self.blur_uniforms.iter().zip(params) {
                queue.write_buffer(buffer, 0, bytemuck::bytes_of(&params));
            }
            self.last_radius = Some(radius);
            self.spatial_dirty = true;
        }
        queue.write_buffer(
            &self.composite_uniform,
            0,
            bytemuck::bytes_of(&CompositeParams {
                glow_strength: strength.max(0.0),
                padding: [0.0; 3],
            }),
        );
    }

    fn encode_spatial_light(&mut self, encoder: &mut wgpu::CommandEncoder) {
        if !self.spatial_dirty {
            return;
        }
        encode_pass(
            encoder,
            "el emission pass",
            &self.emission_target.view,
            &self.emission_pipeline,
            &self.emission_bind_group,
        );
        encode_pass(
            encoder,
            "el near horizontal pass",
            &self.near_ping_target.view,
            &self.blur_pipeline,
            &self.blur_bind_groups[0],
        );
        encode_pass(
            encoder,
            "el near vertical pass",
            &self.near_glow_target.view,
            &self.blur_pipeline,
            &self.blur_bind_groups[1],
        );
        encode_pass(
            encoder,
            "el far horizontal pass",
            &self.far_ping_target.view,
            &self.blur_pipeline,
            &self.blur_bind_groups[2],
        );
        encode_pass(
            encoder,
            "el far vertical pass",
            &self.far_glow_target.view,
            &self.blur_pipeline,
            &self.blur_bind_groups[3],
        );
        self.spatial_dirty = false;
    }

    fn rebuild_bind_groups(&mut self, device: &wgpu::Device) {
        self.emission_bind_group = emission_bind_group(
            device,
            &self.emission_layout,
            &self.source.view,
            &self.nearest_sampler,
        );
        self.blur_bind_groups = blur_bind_groups(
            device,
            &self.blur_layout,
            &self.linear_sampler,
            [
                &self.emission_target.view,
                &self.near_ping_target.view,
                &self.emission_target.view,
                &self.far_ping_target.view,
            ],
            &self.blur_uniforms,
        );
        self.composite_bind_group = composite_bind_group(
            device,
            &self.composite_layout,
            &self.emission_target.view,
            &self.near_glow_target.view,
            &self.far_glow_target.view,
            &self.linear_sampler,
            &self.composite_uniform,
        );
    }
}

fn texture_layout(
    device: &wgpu::Device,
    label: &'static str,
    with_uniform: bool,
) -> wgpu::BindGroupLayout {
    let mut entries = vec![texture_entry(0), sampler_entry(1)];
    if with_uniform {
        entries.push(uniform_entry::<BlurParams>(2));
    }
    device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some(label),
        entries: &entries,
    })
}

fn composite_layout(device: &wgpu::Device) -> wgpu::BindGroupLayout {
    device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("el composite layout"),
        entries: &[
            texture_entry(0),
            texture_entry(1),
            texture_entry(2),
            sampler_entry(3),
            uniform_entry::<CompositeParams>(4),
        ],
    })
}

fn texture_entry(binding: u32) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::FRAGMENT,
        ty: wgpu::BindingType::Texture {
            multisampled: false,
            sample_type: wgpu::TextureSampleType::Float { filterable: true },
            view_dimension: wgpu::TextureViewDimension::D2,
        },
        count: None,
    }
}

fn sampler_entry(binding: u32) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::FRAGMENT,
        ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
        count: None,
    }
}

fn uniform_entry<T>(binding: u32) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::FRAGMENT,
        ty: wgpu::BindingType::Buffer {
            ty: wgpu::BufferBindingType::Uniform,
            has_dynamic_offset: false,
            min_binding_size: NonZeroU64::new(std::mem::size_of::<T>() as u64),
        },
        count: None,
    }
}

fn create_pipeline(
    device: &wgpu::Device,
    label: &'static str,
    source: &'static str,
    bind_group_layout: &wgpu::BindGroupLayout,
    output_format: wgpu::TextureFormat,
) -> wgpu::RenderPipeline {
    let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some(label),
        source: wgpu::ShaderSource::Wgsl(source.into()),
    });
    let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some(label),
        bind_group_layouts: &[Some(bind_group_layout)],
        immediate_size: 0,
    });
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some(label),
        layout: Some(&layout),
        vertex: wgpu::VertexState {
            module: &shader,
            entry_point: Some("vs_main"),
            compilation_options: wgpu::PipelineCompilationOptions::default(),
            buffers: &[],
        },
        fragment: Some(wgpu::FragmentState {
            module: &shader,
            entry_point: Some("fs_main"),
            compilation_options: wgpu::PipelineCompilationOptions::default(),
            targets: &[Some(wgpu::ColorTargetState {
                format: output_format,
                blend: None,
                write_mask: wgpu::ColorWrites::ALL,
            })],
        }),
        primitive: wgpu::PrimitiveState::default(),
        depth_stencil: None,
        multisample: wgpu::MultisampleState::default(),
        multiview_mask: None,
        cache: None,
    })
}

fn create_sampler(
    device: &wgpu::Device,
    label: &'static str,
    filter: wgpu::FilterMode,
) -> wgpu::Sampler {
    device.create_sampler(&wgpu::SamplerDescriptor {
        label: Some(label),
        mag_filter: filter,
        min_filter: filter,
        address_mode_u: wgpu::AddressMode::ClampToEdge,
        address_mode_v: wgpu::AddressMode::ClampToEdge,
        ..Default::default()
    })
}

fn create_source_texture(device: &wgpu::Device, size: [u32; 2]) -> SampledTexture {
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("el binary frame"),
        size: extent(size),
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::R8Unorm,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    });
    let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
    SampledTexture {
        _texture: texture,
        view,
        size,
    }
}

fn create_render_target(
    device: &wgpu::Device,
    label: &'static str,
    size: [u32; 2],
) -> RenderTarget {
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
        size: extent(size),
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::R8Unorm,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
        view_formats: &[],
    });
    let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
    RenderTarget {
        _texture: texture,
        view,
    }
}

fn create_uniform_buffer<T: Pod>(
    device: &wgpu::Device,
    label: &'static str,
    value: &T,
) -> wgpu::Buffer {
    device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
        label: Some(label),
        contents: bytemuck::bytes_of(value),
        usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
    })
}

fn emission_bind_group(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    source: &wgpu::TextureView,
    sampler: &wgpu::Sampler,
) -> wgpu::BindGroup {
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("el emission bind group"),
        layout,
        entries: &[texture_binding(0, source), sampler_binding(1, sampler)],
    })
}

fn blur_bind_groups(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    sampler: &wgpu::Sampler,
    sources: [&wgpu::TextureView; 4],
    uniforms: &[wgpu::Buffer; 4],
) -> [wgpu::BindGroup; 4] {
    std::array::from_fn(|index| {
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("el blur bind group"),
            layout,
            entries: &[
                texture_binding(0, sources[index]),
                sampler_binding(1, sampler),
                buffer_binding(2, &uniforms[index]),
            ],
        })
    })
}

fn composite_bind_group(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    emission: &wgpu::TextureView,
    near_glow: &wgpu::TextureView,
    far_glow: &wgpu::TextureView,
    sampler: &wgpu::Sampler,
    uniform: &wgpu::Buffer,
) -> wgpu::BindGroup {
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("el composite bind group"),
        layout,
        entries: &[
            texture_binding(0, emission),
            texture_binding(1, near_glow),
            texture_binding(2, far_glow),
            sampler_binding(3, sampler),
            buffer_binding(4, uniform),
        ],
    })
}

fn texture_binding(binding: u32, view: &wgpu::TextureView) -> wgpu::BindGroupEntry<'_> {
    wgpu::BindGroupEntry {
        binding,
        resource: wgpu::BindingResource::TextureView(view),
    }
}

fn sampler_binding(binding: u32, sampler: &wgpu::Sampler) -> wgpu::BindGroupEntry<'_> {
    wgpu::BindGroupEntry {
        binding,
        resource: wgpu::BindingResource::Sampler(sampler),
    }
}

fn buffer_binding(binding: u32, buffer: &wgpu::Buffer) -> wgpu::BindGroupEntry<'_> {
    wgpu::BindGroupEntry {
        binding,
        resource: buffer.as_entire_binding(),
    }
}

fn encode_pass(
    encoder: &mut wgpu::CommandEncoder,
    label: &'static str,
    target: &wgpu::TextureView,
    pipeline: &wgpu::RenderPipeline,
    bind_group: &wgpu::BindGroup,
) {
    let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some(label),
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
            view: target,
            resolve_target: None,
            ops: wgpu::Operations {
                load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                store: wgpu::StoreOp::Store,
            },
            depth_slice: None,
        })],
        depth_stencil_attachment: None,
        timestamp_writes: None,
        occlusion_query_set: None,
        multiview_mask: None,
    });
    pass.set_pipeline(pipeline);
    pass.set_bind_group(0, bind_group, &[]);
    pass.draw(0..3, 0..1);
}

fn extent(size: [u32; 2]) -> wgpu::Extent3d {
    wgpu::Extent3d {
        width: size[0].max(1),
        height: size[1].max(1),
        depth_or_array_layers: 1,
    }
}

fn half_size(size: [u32; 2]) -> [u32; 2] {
    [size[0].div_ceil(2).max(1), size[1].div_ceil(2).max(1)]
}

#[cfg(test)]
mod tests {
    use super::half_size;

    #[test]
    fn half_resolution_rounds_up() {
        assert_eq!(half_size([1921, 1081]), [961, 541]);
    }
}
