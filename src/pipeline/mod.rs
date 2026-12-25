//! The frame pipeline on the GPU, through wgpu: crop and digital zoom,
//! mirror, a 9:16 vertical crop, and brightness, contrast and saturation.
//!
//! Frames go in and come out as RGBA in memory, so the pipeline sits between
//! decoding and the outputs. Each frame is uploaded, drawn in one pass, and
//! read back.
//!
//! A colour lookup table (`lut`), set with `Pipeline::set_lut`, is applied
//! last. Background blur needs a person mask, set with `Pipeline::set_mask`,
//! and three more passes first (`blur`).

mod blur;
pub mod lut;

use anyhow::{Context, Result, bail};
use wgpu::util::DeviceExt;

use crate::decode::Frame;
use crate::vision::segmentation::{self, Mask};
use lut::Lut;

/// What the pipeline does to each frame. The default changes nothing.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Settings {
    /// Flips the picture left to right, as a mirror would.
    pub mirror: bool,
    /// 1.0 shows the whole frame, 2.0 half its width and height.
    pub zoom: f32,
    /// The centre of the view, from (0, 0) at the source's top left to
    /// (1, 1). Moved as needed to keep the view inside the frame.
    pub center: [f32; 2],
    pub aspect: Aspect,
    /// Added to each channel, from -1.0 to 1.0.
    pub brightness: f32,
    /// Scales each channel around the middle; 1.0 changes nothing.
    pub contrast: f32,
    /// 1.0 changes nothing, 0.0 is greyscale.
    pub saturation: f32,
    /// The chosen LUT file's `lut::LutFile::id`, or 0 for none. The
    /// pipeline doesn't read this: whoever drives it loads the file and
    /// passes it to `Pipeline::set_lut`.
    pub lut: u32,
    /// How strongly to blur everything but people, from 0.0 (not at all)
    /// to 1.0. Needs a mask from `Pipeline::set_mask`.
    pub background_blur: f32,
}

/// The shape of the output.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Aspect {
    /// The same size as the source.
    Source,
    /// 9:16, cut from the middle of the source at its full height, for
    /// vertical video.
    Vertical,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            mirror: false,
            zoom: 1.0,
            center: [0.5, 0.5],
            aspect: Aspect::Source,
            brightness: 0.0,
            contrast: 1.0,
            saturation: 1.0,
            lut: 0,
            background_blur: 0.0,
        }
    }
}

impl Settings {
    /// Returns the output size for a source of this size.
    pub fn output_size(&self, width: u32, height: u32) -> (u32, u32) {
        match self.aspect {
            Aspect::Source => (width, height),
            Aspect::Vertical => {
                // Even, since YUY2 shares chroma between pairs of pixels.
                let vertical_width = (height * 9 / 16) & !1;
                (vertical_width.min(width), height)
            }
        }
    }

    /// Returns the part of the source to show, as an origin and size in
    /// texture coordinates (0 to 1).
    fn view(&self, width: u32, height: u32) -> ([f32; 2], [f32; 2]) {
        let (out_width, out_height) = self.output_size(width, height);
        let zoom = self.zoom.max(1.0);
        // At zoom 1 the view is as tall as the source, and as wide as the
        // output's shape allows.
        let source_aspect = width as f32 / height as f32;
        let output_aspect = out_width as f32 / out_height as f32;
        let size = [(output_aspect / source_aspect).min(1.0) / zoom, 1.0 / zoom];
        let origin = [
            (self.center[0] - size[0] / 2.0).clamp(0.0, 1.0 - size[0]),
            (self.center[1] - size[1] / 2.0).clamp(0.0, 1.0 - size[1]),
        ];
        (origin, size)
    }
}

/// The uniform block in shader.wgsl.
#[repr(C)]
#[derive(Clone, Copy)]
struct Params {
    origin: [f32; 2],
    size: [f32; 2],
    mirror: f32,
    brightness: f32,
    contrast: f32,
    saturation: f32,
    use_lut: f32,
    lut_scale: f32,
    lut_offset: f32,
    use_mask: f32,
}

impl Params {
    fn as_bytes(&self) -> [u8; 48] {
        let values = [
            self.origin[0],
            self.origin[1],
            self.size[0],
            self.size[1],
            self.mirror,
            self.brightness,
            self.contrast,
            self.saturation,
            self.use_lut,
            self.lut_scale,
            self.lut_offset,
            self.use_mask,
        ];
        let mut bytes = [0; 48];
        let (chunks, _) = bytes.as_chunks_mut::<4>();
        for (chunk, value) in chunks.iter_mut().zip(values) {
            chunk.copy_from_slice(&value.to_le_bytes());
        }
        bytes
    }
}

/// The GPU objects that depend on the frame sizes, made again when they
/// change.
struct Targets {
    input_size: (u32, u32),
    output_size: (u32, u32),
    input: wgpu::Texture,
    output: wgpu::Texture,
    readback: wgpu::Buffer,
    bind_group: wgpu::BindGroup,
    blur: blur::BlurTargets,
    /// The mask and the blurred copy, for the main pass.
    mask_group: wgpu::BindGroup,
    /// Bytes per row in `readback`, padded as wgpu requires.
    padded_row: u32,
}

pub struct Pipeline {
    device: wgpu::Device,
    queue: wgpu::Queue,
    render_pipeline: wgpu::RenderPipeline,
    bind_group_layout: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
    params: wgpu::Buffer,
    targets: Option<Targets>,
    lut_layout: wgpu::BindGroupLayout,
    lut_bind_group: wgpu::BindGroup,
    /// The size of the table set with `set_lut`, or `None` for none.
    lut_size: Option<usize>,
    blur: blur::Blur,
    mask_layout: wgpu::BindGroupLayout,
    mask_texture: wgpu::Texture,
    /// Whether `set_mask` has given a mask.
    has_mask: bool,
    /// The adapter's name, such as "NVIDIA GeForce RTX 4070 SUPER".
    pub adapter_name: String,
}

const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;
const BYTES_PER_PIXEL: u32 = 4;

impl Pipeline {
    /// Sets up the pipeline on the best GPU wgpu can find. Fails if there's
    /// none, not even a software one such as lavapipe.
    pub fn new() -> Result<Pipeline> {
        let instance =
            wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env());
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            ..Default::default()
        }))
        .context("found no GPU to run the frame pipeline on")?;
        let adapter_name = adapter.get_info().name;
        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            label: Some("iris pipeline"),
            ..Default::default()
        }))
        .with_context(|| format!("couldn't open {adapter_name}"))?;

        let shader = device.create_shader_module(wgpu::include_wgsl!("shader.wgsl"));
        let bind_group_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("iris pipeline"),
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
        let lut_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("iris pipeline LUT"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Float { filterable: true },
                    view_dimension: wgpu::TextureViewDimension::D3,
                    multisampled: false,
                },
                count: None,
            }],
        });
        let texture_entry = |binding| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: true },
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        };
        let mask_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("iris pipeline mask"),
            entries: &[texture_entry(0), texture_entry(1)],
        });
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("iris pipeline"),
            bind_group_layouts: &[
                Some(&bind_group_layout),
                Some(&lut_layout),
                Some(&mask_layout),
            ],
            ..Default::default()
        });
        let render_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("iris pipeline"),
            layout: Some(&layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vertex"),
                buffers: &[],
                compilation_options: Default::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fragment"),
                targets: &[Some(FORMAT.into())],
                compilation_options: Default::default(),
            }),
            primitive: Default::default(),
            depth_stencil: None,
            multisample: Default::default(),
            multiview_mask: None,
            cache: None,
        });
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("iris pipeline"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let params = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("iris pipeline parameters"),
            contents: &[0; 48],
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        });
        // A placeholder until a LUT is set, since the bind group needs a
        // texture.
        let lut_bind_group = make_lut_bind_group(&device, &queue, &lut_layout, &Lut::identity(2));
        let mask_size = segmentation::SIZE as u32;
        let mask_texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("iris pipeline mask"),
            size: wgpu::Extent3d {
                width: mask_size,
                height: mask_size,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::R8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
            texture_binding_view_dimension: None,
        });
        let blur = blur::Blur::new(&device);
        Ok(Pipeline {
            device,
            queue,
            render_pipeline,
            bind_group_layout,
            sampler,
            params,
            targets: None,
            lut_layout,
            lut_bind_group,
            lut_size: None,
            blur,
            mask_layout,
            mask_texture,
            has_mask: false,
            adapter_name,
        })
    }

    /// Sets the colour lookup table applied to every frame, or none.
    pub fn set_lut(&mut self, lut: Option<&Lut>) {
        if let Some(lut) = lut {
            self.lut_bind_group =
                make_lut_bind_group(&self.device, &self.queue, &self.lut_layout, lut);
        }
        self.lut_size = lut.map(|lut| lut.size);
    }

    /// Sets the person mask that background blur keeps sharp, or none, which
    /// turns background blur off.
    pub fn set_mask(&mut self, mask: Option<&Mask>) {
        if let Some(mask) = mask {
            let size = segmentation::SIZE as u32;
            self.queue.write_texture(
                self.mask_texture.as_image_copy(),
                &mask.values,
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(size),
                    rows_per_image: Some(size),
                },
                self.mask_texture.size(),
            );
        }
        self.has_mask = mask.is_some();
    }

    /// Runs one frame through the pipeline, into `output`.
    pub fn process(
        &mut self,
        input: &Frame,
        settings: &Settings,
        output: &mut Frame,
    ) -> Result<()> {
        let input_size = (input.width, input.height);
        if input.pixels.len() != (input.width * input.height * BYTES_PER_PIXEL) as usize {
            bail!(
                "an RGBA frame of {}x{} needs {} bytes, not {}",
                input.width,
                input.height,
                input.width * input.height * BYTES_PER_PIXEL,
                input.pixels.len()
            );
        }
        let output_size = settings.output_size(input.width, input.height);
        let stale = self.targets.as_ref().is_none_or(|targets| {
            targets.input_size != input_size || targets.output_size != output_size
        });
        if stale {
            self.targets = Some(self.make_targets(input_size, output_size));
        }
        // unwrap(): set just above if it wasn't already.
        let targets = self.targets.as_ref().unwrap();

        self.queue.write_texture(
            targets.input.as_image_copy(),
            &input.pixels,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(input.width * BYTES_PER_PIXEL),
                rows_per_image: Some(input.height),
            },
            targets.input.size(),
        );
        let use_mask = self.has_mask && settings.background_blur > 0.0;
        let (origin, size) = settings.view(input.width, input.height);
        let params = Params {
            origin,
            size,
            mirror: if settings.mirror { 1.0 } else { 0.0 },
            brightness: settings.brightness,
            contrast: settings.contrast,
            saturation: settings.saturation,
            use_lut: if self.lut_size.is_some() { 1.0 } else { 0.0 },
            // Sampling at 0 and 1 would land between texels at the edges.
            lut_scale: self
                .lut_size
                .map_or(1.0, |size| (size - 1) as f32 / size as f32),
            lut_offset: self.lut_size.map_or(0.0, |size| 0.5 / size as f32),
            use_mask: if use_mask { 1.0 } else { 0.0 },
        };
        self.queue.write_buffer(&self.params, 0, &params.as_bytes());

        let mut encoder = self.device.create_command_encoder(&Default::default());
        if use_mask {
            self.blur.encode(
                &self.queue,
                &mut encoder,
                &targets.blur,
                settings.background_blur,
            );
        }
        {
            let view = targets.output.create_view(&Default::default());
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("iris pipeline"),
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
            pass.set_pipeline(&self.render_pipeline);
            pass.set_bind_group(0, &targets.bind_group, &[]);
            pass.set_bind_group(1, &self.lut_bind_group, &[]);
            pass.set_bind_group(2, &targets.mask_group, &[]);
            pass.draw(0..3, 0..1);
        }
        encoder.copy_texture_to_buffer(
            targets.output.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &targets.readback,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(targets.padded_row),
                    rows_per_image: Some(output_size.1),
                },
            },
            targets.output.size(),
        );
        self.queue.submit([encoder.finish()]);

        // Read the result back, dropping each row's padding.
        let slice = targets.readback.slice(..);
        let (sender, receiver) = std::sync::mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |result| {
            let _ = sender.send(result);
        });
        self.device
            .poll(wgpu::PollType::wait_indefinitely())
            .context("the GPU didn't finish the frame")?;
        receiver
            .recv()
            .context("the GPU dropped the frame")?
            .context("couldn't read the frame back from the GPU")?;
        {
            let mapped = slice
                .get_mapped_range()
                .context("couldn't map the frame read back from the GPU")?;
            let row = (output_size.0 * BYTES_PER_PIXEL) as usize;
            output.width = output_size.0;
            output.height = output_size.1;
            output.pixels.clear();
            for padded in mapped.chunks_exact(targets.padded_row as usize) {
                output.pixels.extend_from_slice(&padded[..row]);
            }
        }
        targets.readback.unmap();
        Ok(())
    }

    fn make_targets(&self, input_size: (u32, u32), output_size: (u32, u32)) -> Targets {
        let texture = |(width, height): (u32, u32), usage, label| {
            self.device.create_texture(&wgpu::TextureDescriptor {
                label: Some(label),
                size: wgpu::Extent3d {
                    width,
                    height,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: FORMAT,
                usage,
                view_formats: &[],
                texture_binding_view_dimension: None,
            })
        };
        let input = texture(
            input_size,
            wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            "iris pipeline input",
        );
        let output = texture(
            output_size,
            wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            "iris pipeline output",
        );
        let row = output_size.0 * BYTES_PER_PIXEL;
        let padded_row =
            row.div_ceil(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT) * wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
        let readback = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("iris pipeline readback"),
            size: u64::from(padded_row) * u64::from(output_size.1),
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let input_view = input.create_view(&Default::default());
        let bind_group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("iris pipeline"),
            layout: &self.bind_group_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&input_view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(&self.sampler),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: self.params.as_entire_binding(),
                },
            ],
        });
        let blur = self
            .blur
            .make_targets(&self.device, &self.sampler, &input, input_size);
        let mask_view = self.mask_texture.create_view(&Default::default());
        let blurred_view = blur.output().create_view(&Default::default());
        let mask_group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("iris pipeline mask"),
            layout: &self.mask_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&mask_view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(&blurred_view),
                },
            ],
        });
        Targets {
            input_size,
            output_size,
            input,
            output,
            readback,
            bind_group,
            blur,
            mask_group,
            padded_row,
        }
    }
}

/// Uploads `lut` as a 3D texture, as half floats, which unlike 32-bit
/// floats every GPU can filter.
fn make_lut_bind_group(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    layout: &wgpu::BindGroupLayout,
    lut: &Lut,
) -> wgpu::BindGroup {
    let size = lut.size as u32;
    let extent = wgpu::Extent3d {
        width: size,
        height: size,
        depth_or_array_layers: size,
    };
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("iris pipeline LUT"),
        size: extent,
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D3,
        format: wgpu::TextureFormat::Rgba16Float,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
        texture_binding_view_dimension: None,
    });
    let mut bytes = Vec::with_capacity(lut.entries.len() * 8);
    for [red, green, blue] in &lut.entries {
        for value in [*red, *green, *blue, 1.0] {
            bytes.extend_from_slice(&half::f16::from_f32(value).to_le_bytes());
        }
    }
    // Red changes fastest in a `.cube` file, then green, then blue, which
    // is x, y and z in the texture.
    queue.write_texture(
        texture.as_image_copy(),
        &bytes,
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(size * 8),
            rows_per_image: Some(size),
        },
        extent,
    );
    let view = texture.create_view(&Default::default());
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("iris pipeline LUT"),
        layout,
        entries: &[wgpu::BindGroupEntry {
            binding: 0,
            resource: wgpu::BindingResource::TextureView(&view),
        }],
    })
}

#[cfg(test)]
mod tests;
