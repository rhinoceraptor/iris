//! The passes that make a blurred copy of the frame for background blur:
//! shrink it to a quarter of its width and height, then blur that across
//! and down. The main pass mixes the copy with the sharp frame by the person
//! mask.

use wgpu::util::DeviceExt;

use super::FORMAT;

/// How much smaller than the frame the blurred copy is, each way.
const SCALE: u32 = 4;

/// The widest spacing between the blur's samples, in texels of the shrunk
/// copy. The blur reaches four samples each way, so at full strength it
/// reaches 4 × 4 × `SCALE` = 64 pixels of the frame.
const MAX_SPACING: f32 = 4.0;

/// The size-independent parts: the two render pipelines and their layout.
pub(super) struct Blur {
    downscale: wgpu::RenderPipeline,
    blur: wgpu::RenderPipeline,
    layout: wgpu::BindGroupLayout,
}

/// The parts made for one frame size.
pub(super) struct BlurTargets {
    size: (u32, u32),
    /// The shrunk copy, which ends up blurred.
    first: wgpu::Texture,
    /// The copy blurred across only.
    second: wgpu::Texture,
    downscale_group: wgpu::BindGroup,
    across_group: wgpu::BindGroup,
    down_group: wgpu::BindGroup,
    across_params: wgpu::Buffer,
    down_params: wgpu::Buffer,
}

impl Blur {
    pub(super) fn new(device: &wgpu::Device) -> Blur {
        let shader = device.create_shader_module(wgpu::include_wgsl!("blur.wgsl"));
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("iris blur"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
            ],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("iris blur"),
            bind_group_layouts: &[Some(&layout)],
            ..Default::default()
        });
        let make_pipeline = |entry_point| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(entry_point),
                layout: Some(&pipeline_layout),
                vertex: wgpu::VertexState {
                    module: &shader,
                    entry_point: Some("vertex"),
                    buffers: &[],
                    compilation_options: Default::default(),
                },
                fragment: Some(wgpu::FragmentState {
                    module: &shader,
                    entry_point: Some(entry_point),
                    targets: &[Some(FORMAT.into())],
                    compilation_options: Default::default(),
                }),
                primitive: Default::default(),
                depth_stencil: None,
                multisample: Default::default(),
                multiview_mask: None,
                cache: None,
            })
        };
        Blur {
            downscale: make_pipeline("downscale"),
            blur: make_pipeline("blur"),
            layout,
        }
    }

    /// Makes the textures and bind groups for frames of `input_size`, read
    /// from `input`.
    pub(super) fn make_targets(
        &self,
        device: &wgpu::Device,
        sampler: &wgpu::Sampler,
        input: &wgpu::Texture,
        input_size: (u32, u32),
    ) -> BlurTargets {
        let size = (
            input_size.0.div_ceil(SCALE).max(1),
            input_size.1.div_ceil(SCALE).max(1),
        );
        let texture = |label| {
            device.create_texture(&wgpu::TextureDescriptor {
                label: Some(label),
                size: wgpu::Extent3d {
                    width: size.0,
                    height: size.1,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: FORMAT,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                    | wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
                texture_binding_view_dimension: None,
            })
        };
        let first = texture("iris blur first");
        let second = texture("iris blur second");
        let params = |label, step: [f32; 2]| {
            device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some(label),
                contents: &params_bytes(step),
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            })
        };
        let one_texel = [1.0 / input_size.0 as f32, 1.0 / input_size.1 as f32];
        let downscale_params = params("iris blur downscale", one_texel);
        let across_params = params("iris blur across", [0.0; 2]);
        let down_params = params("iris blur down", [0.0; 2]);
        let group = |label, texture: &wgpu::Texture, params: &wgpu::Buffer| {
            let view = texture.create_view(&Default::default());
            device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some(label),
                layout: &self.layout,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: wgpu::BindingResource::TextureView(&view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::Sampler(sampler),
                    },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: params.as_entire_binding(),
                    },
                ],
            })
        };
        BlurTargets {
            size,
            downscale_group: group("iris blur downscale", input, &downscale_params),
            across_group: group("iris blur across", &first, &across_params),
            down_group: group("iris blur down", &second, &down_params),
            first,
            second,
            across_params,
            down_params,
        }
    }

    /// Adds the passes to `encoder`, blurring by `strength` from 0 to 1.
    /// The result is in `targets.output()`.
    pub(super) fn encode(
        &self,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        targets: &BlurTargets,
        strength: f32,
    ) {
        let spacing = strength.clamp(0.0, 1.0) * MAX_SPACING;
        let (width, height) = targets.size;
        queue.write_buffer(
            &targets.across_params,
            0,
            &params_bytes([spacing / width as f32, 0.0]),
        );
        queue.write_buffer(
            &targets.down_params,
            0,
            &params_bytes([0.0, spacing / height as f32]),
        );
        let passes = [
            (&self.downscale, &targets.downscale_group, &targets.first),
            (&self.blur, &targets.across_group, &targets.second),
            (&self.blur, &targets.down_group, &targets.first),
        ];
        for (pipeline, group, output) in passes {
            let view = output.create_view(&Default::default());
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("iris blur"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                ..Default::default()
            });
            pass.set_pipeline(pipeline);
            pass.set_bind_group(0, group, &[]);
            pass.draw(0..3, 0..1);
        }
    }
}

impl BlurTargets {
    /// The blurred copy, once `Blur::encode`'s passes have run.
    pub(super) fn output(&self) -> &wgpu::Texture {
        &self.first
    }
}

/// The `BlurParams` uniform block in blur.wgsl.
fn params_bytes(step: [f32; 2]) -> [u8; 16] {
    let mut bytes = [0; 16];
    bytes[0..4].copy_from_slice(&step[0].to_le_bytes());
    bytes[4..8].copy_from_slice(&step[1].to_le_bytes());
    bytes
}
