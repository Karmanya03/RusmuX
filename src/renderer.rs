use anyhow::{Context, Result, bail};
use pixels::{Pixels, SurfaceTexture};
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
}

impl Renderer {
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
        let surface = softbuffer::Surface::new(&context, window)
            .map_err(|e| anyhow::anyhow!("creating software window surface: {e}"))?;
        eprintln!("rusmux: using software frame presentation");
        Ok(Self {
            backend: Backend::Cpu(surface),
            size,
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
                let (rgba_pixels, _) = pixels.frame_mut().as_chunks_mut::<4>();
                for (rgba, rgb) in rgba_pixels.iter_mut().zip(frame.iter().copied()) {
                    rgba[0] = ((rgb >> 16) & 0xff) as u8;
                    rgba[1] = ((rgb >> 8) & 0xff) as u8;
                    rgba[2] = (rgb & 0xff) as u8;
                    rgba[3] = 0xff;
                }
                pixels
                    .render()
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
