use anyhow::{Context, Result, bail};
use pixels::{
    Pixels, SurfaceTexture,
    wgpu::{self, BindGroup, BindGroupLayout, RenderPipeline, Sampler},
};
use std::sync::Arc;
use winit::{dpi::PhysicalSize, window::Window};

enum Backend {
    Gpu(Box<Pixels<'static>>),
    Cpu(softbuffer::Surface<Arc<Window>, Arc<Window>>),
}

/// GPU-backed WGPU presentation with a software window-surface fallback.
/// Terminal cells and glyph masks are rasterized into the shared CPU frame;
/// WGPU uploads/composites that frame for display when an adapter is available.
pub struct Renderer {
    backend: Backend,
    size: PhysicalSize<u32>,
    gpu_blit: Option<GpuBlit>,
}

struct GpuBlit {
    layout: BindGroupLayout,
    pipeline: RenderPipeline,
    sampler: Sampler,
    bind_group: Option<BindGroup>,
}

impl GpuBlit {
    fn new(device: &wgpu::Device, output_format: wgpu::TextureFormat) -> Self {
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("rusmux_frame_blit_layout"),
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
            ],
        });
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("rusmux_frame_blit_sampler"),
            mag_filter: wgpu::FilterMode::Nearest,
            min_filter: wgpu::FilterMode::Nearest,
            ..Default::default()
        });
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("rusmux_frame_blit_shader"),
            source: wgpu::ShaderSource::Wgsl(include_str!("renderer/frame_blit.wgsl").into()),
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("rusmux_frame_blit_pipeline_layout"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("rusmux_frame_blit_pipeline"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_main"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs_main"),
                compilation_options: Default::default(),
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
        });
        Self {
            layout,
            pipeline,
            sampler,
            bind_group: None,
        }
    }
}

impl Renderer {
    pub fn status_label(&self) -> &'static str {
        match &self.backend {
            Backend::Gpu(_) => "GPU",
            Backend::Cpu(_) => "SW",
        }
    }

    pub fn new(window: Arc<Window>, size: PhysicalSize<u32>) -> Result<Self> {
        let size = PhysicalSize::new(size.width.max(1), size.height.max(1));
        let mode = std::env::var("RUSMUX_RENDERER").unwrap_or_default();
        if mode.eq_ignore_ascii_case("software") {
            return Self::software(window, size);
        }
        let surface_texture = SurfaceTexture::new(size.width, size.height, window.clone());
        match Pixels::new(size.width, size.height, surface_texture) {
            Ok(pixels) => {
                eprintln!("rusmux: using WGPU frame presentation");
                Ok(Self {
                    backend: Backend::Gpu(Box::new(pixels)),
                    size,
                    gpu_blit: None,
                })
            }
            Err(gpu_error) => {
                if mode.eq_ignore_ascii_case("gpu") {
                    return Err(anyhow::anyhow!(
                        "WGPU renderer requested but unavailable: {gpu_error}"
                    ));
                }
                eprintln!("rusmux: WGPU unavailable ({gpu_error}); using the software renderer");
                Self::software(window, size)
            }
        }
    }

    fn software(window: Arc<Window>, size: PhysicalSize<u32>) -> Result<Self> {
        let context = softbuffer::Context::new(window.clone())
            .map_err(|e| anyhow::anyhow!("creating software graphics context: {e}"))?;
        let mut surface = softbuffer::Surface::new(&context, window)
            .map_err(|e| anyhow::anyhow!("creating software window surface: {e}"))?;
        surface
            .resize(
                size.width
                    .try_into()
                    .map_err(|_| anyhow::anyhow!("invalid framebuffer width"))?,
                size.height
                    .try_into()
                    .map_err(|_| anyhow::anyhow!("invalid framebuffer height"))?,
            )
            .map_err(|e| anyhow::anyhow!("resizing software framebuffer: {e}"))?;
        eprintln!("rusmux: using software frame presentation");
        Ok(Self {
            backend: Backend::Cpu(surface),
            size,
            gpu_blit: None,
        })
    }

    pub fn present(&mut self, frame: &[u32], width: u32, height: u32) -> Result<()> {
        if width == 0 || height == 0 {
            return Ok(());
        }
        let expected = (width as usize)
            .checked_mul(height as usize)
            .context("frame dimensions overflow")?;
        if frame.len() != expected {
            bail!("framebuffer length does not match its dimensions");
        }
        let size = PhysicalSize::new(width, height);
        if size != self.size {
            self.resize(size)?;
        }

        match &mut self.backend {
            Backend::Gpu(pixels) => {
                upload_packed_frame(frame, pixels.frame_mut());
                let gpu_blit = &mut self.gpu_blit;
                pixels
                    .render_with(|encoder, target, context| {
                        if gpu_blit.is_none() {
                            *gpu_blit = Some(GpuBlit::new(
                                &context.device,
                                pixels.render_texture_format(),
                            ));
                        }
                        let blit = gpu_blit.as_mut().expect("GPU blit was just initialized");
                        if blit.bind_group.is_none() {
                            let texture_view = context
                                .texture
                                .create_view(&wgpu::TextureViewDescriptor::default());
                            blit.bind_group = Some(context.device.create_bind_group(
                                &wgpu::BindGroupDescriptor {
                                    label: Some("rusmux_frame_blit_bind_group"),
                                    layout: &blit.layout,
                                    entries: &[
                                        wgpu::BindGroupEntry {
                                            binding: 0,
                                            resource: wgpu::BindingResource::TextureView(
                                                &texture_view,
                                            ),
                                        },
                                        wgpu::BindGroupEntry {
                                            binding: 1,
                                            resource: wgpu::BindingResource::Sampler(&blit.sampler),
                                        },
                                    ],
                                },
                            ));
                        }
                        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                            label: Some("rusmux_frame_blit_pass"),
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
                        pass.set_pipeline(&blit.pipeline);
                        pass.set_bind_group(0, blit.bind_group.as_ref().unwrap(), &[]);
                        pass.draw(0..3, 0..1);
                        Ok(())
                    })
                    .map_err(|e| anyhow::anyhow!("presenting WGPU frame: {e}"))?;
            }
            Backend::Cpu(surface) => {
                let mut buffer = surface
                    .buffer_mut()
                    .map_err(|e| anyhow::anyhow!("mapping software framebuffer: {e}"))?;
                buffer.copy_from_slice(frame);
                buffer
                    .present()
                    .map_err(|e| anyhow::anyhow!("presenting software framebuffer: {e}"))?;
            }
        }
        Ok(())
    }

    fn resize(&mut self, size: PhysicalSize<u32>) -> Result<()> {
        match &mut self.backend {
            Backend::Gpu(pixels) => {
                pixels
                    .resize_buffer(size.width, size.height)
                    .map_err(|e| anyhow::anyhow!("resizing WGPU pixel buffer: {e}"))?;
                pixels
                    .resize_surface(size.width, size.height)
                    .map_err(|e| anyhow::anyhow!("resizing WGPU surface: {e}"))?;
                if let Some(blit) = &mut self.gpu_blit {
                    blit.bind_group = None;
                }
            }
            Backend::Cpu(surface) => surface
                .resize(
                    size.width
                        .try_into()
                        .map_err(|_| anyhow::anyhow!("invalid framebuffer width"))?,
                    size.height
                        .try_into()
                        .map_err(|_| anyhow::anyhow!("invalid framebuffer height"))?,
                )
                .map_err(|e| anyhow::anyhow!("resizing software framebuffer: {e}"))?,
        }
        self.size = size;
        Ok(())
    }
}

#[cfg(target_endian = "little")]
fn upload_packed_frame(frame: &[u32], target: &mut [u8]) {
    target.copy_from_slice(bytemuck::cast_slice(frame));
}

#[cfg(target_endian = "big")]
fn upload_packed_frame(frame: &[u32], target: &mut [u8]) {
    for (pixel, rgba) in frame.iter().copied().zip(target.chunks_exact_mut(4)) {
        rgba.copy_from_slice(&[
            ((pixel >> 16) & 0xff) as u8,
            ((pixel >> 8) & 0xff) as u8,
            (pixel & 0xff) as u8,
            0xff,
        ]);
    }
}

#[cfg(test)]
mod tests {
    use super::upload_packed_frame;

    #[test]
    fn packed_frame_upload_preserves_rgb_channels() {
        let mut rgba = [0u8; 4];
        upload_packed_frame(&[0x0011_2233], &mut rgba);
        #[cfg(target_endian = "little")]
        assert_eq!(rgba, [0x33, 0x22, 0x11, 0x00]);
        #[cfg(target_endian = "big")]
        assert_eq!(rgba, [0x11, 0x22, 0x33, 0xff]);
    }

    #[test]
    fn frame_blit_shader_is_valid_wgsl() {
        let module = naga::front::wgsl::parse_str(include_str!("renderer/frame_blit.wgsl"))
            .expect("frame blit WGSL should parse");
        naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::all(),
        )
        .validate(&module)
        .expect("frame blit WGSL should validate");
    }
}
