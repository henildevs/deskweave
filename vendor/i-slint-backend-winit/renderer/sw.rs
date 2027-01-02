// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0

//! Delegate the rendering to the [`i_slint_renderer_software::SoftwareRenderer`]

#[cfg(not(target_os = "macos"))]
use core::num::NonZeroU32;
#[cfg(not(target_os = "macos"))]
use core::ops::DerefMut;
#[cfg(not(target_os = "macos"))]
use i_slint_core::graphics::Rgb8Pixel;
use i_slint_core::platform::PlatformError;
use i_slint_core::renderer::DrawOutcome;
pub use i_slint_renderer_software::SoftwareRenderer;
use i_slint_renderer_software::{PremultipliedRgbaColor, RepaintBufferType, TargetPixel};
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;
use winit::event_loop::ActiveEventLoop;

use super::WinitCompatibleRenderer;

#[cfg(target_os = "macos")]
#[path = "layer.rs"]
mod layer;

pub struct WinitSoftwareRenderer {
    renderer: SoftwareRenderer,
    #[cfg(not(target_os = "macos"))]
    _context: RefCell<Option<softbuffer::Context<Arc<winit::window::Window>>>>,
    #[cfg(not(target_os = "macos"))]
    surface: RefCell<
        Option<softbuffer::Surface<Arc<winit::window::Window>, Arc<winit::window::Window>>>,
    >,
    #[cfg(target_os = "macos")]
    layer: Rc<RefCell<Option<(layer::Layer, Arc<winit::window::Window>)>>>,
    /// Until nothing has moved for a second.
    #[cfg(target_os = "macos")]
    rests: i_slint_core::timers::Timer,
}

#[repr(transparent)]
#[derive(Copy, Clone, bytemuck::Pod, bytemuck::Zeroable)]
struct SoftBufferPixel(pub u32);

impl From<SoftBufferPixel> for PremultipliedRgbaColor {
    #[inline]
    fn from(pixel: SoftBufferPixel) -> Self {
        let v = pixel.0;
        PremultipliedRgbaColor {
            red: (v >> 16) as u8,
            green: (v >> 8) as u8,
            blue: v as u8,
            alpha: (v >> 24) as u8,
        }
    }
}

impl From<PremultipliedRgbaColor> for SoftBufferPixel {
    #[inline]
    fn from(pixel: PremultipliedRgbaColor) -> Self {
        Self(
            (pixel.alpha as u32) << 24
                | ((pixel.red as u32) << 16)
                | ((pixel.green as u32) << 8)
                | (pixel.blue as u32),
        )
    }
}

impl TargetPixel for SoftBufferPixel {
    fn blend(&mut self, color: PremultipliedRgbaColor) {
        let mut x = PremultipliedRgbaColor::from(*self);
        x.blend(color);
        *self = x.into();
    }

    fn from_rgb(r: u8, g: u8, b: u8) -> Self {
        Self(0xff000000 | ((r as u32) << 16) | ((g as u32) << 8) | (b as u32))
    }

    fn background() -> Self {
        Self(0)
    }
}

impl WinitSoftwareRenderer {
    pub fn new_suspended(
        shared_backend_data: &Rc<crate::SharedBackendData>,
    ) -> Result<Box<dyn WinitCompatibleRenderer>, PlatformError> {
        if shared_backend_data.requested_graphics_api.is_some() {
            return Err("The software renderer doesn't support a graphics API selection".into());
        }
        Ok(Box::new(Self {
            renderer: SoftwareRenderer::new(),
            #[cfg(not(target_os = "macos"))]
            _context: RefCell::new(None),
            #[cfg(not(target_os = "macos"))]
            surface: RefCell::new(None),
            #[cfg(target_os = "macos")]
            layer: Default::default(),
            #[cfg(target_os = "macos")]
            rests: Default::default(),
        }))
    }
}

impl super::WinitCompatibleRenderer for WinitSoftwareRenderer {
    #[cfg(target_os = "macos")]
    fn render(&self, window: &i_slint_core::api::Window) -> Result<DrawOutcome, PlatformError> {
        let size = window.size();
        let mut layer = self.layer.borrow_mut();
        let Some((layer, winit_window)) = layer.as_mut().filter(|_| size.width > 0 && size.height > 0) else {
            // Nothing to render
            return Ok(DrawOutcome::Success);
        };
        let display = || winit_window.current_monitor().map_or((0, 0), |it| it.size().into());
        let is_drawn = layer.draw((size.width, size.height), display, |dots, row, is_all| {
            self.renderer.set_repaint_buffer_type(if is_all {
                RepaintBufferType::NewBuffer
            } else {
                RepaintBufferType::ReusedBuffer
            });
            let dots: &mut [SoftBufferPixel] = bytemuck::cast_slice_mut(dots);
            let region = self.renderer.render(dots, row);
            let (at, size) = (region.bounding_box_origin(), region.bounding_box_size());
            let (left, top) = (at.x.max(0) as usize, at.y.max(0) as usize);
            [left, top, left + size.width as usize, top + size.height as usize]
        });
        if !is_drawn {
            // Slint asks for it again with the next picture of the display.
            return Ok(DrawOutcome::Skipped);
        }
        let layer = self.layer.clone();
        self.rests.start(
            i_slint_core::timers::TimerMode::SingleShot,
            std::time::Duration::from_secs(1),
            move || {
                if let Some((layer, window)) = layer.borrow_mut().as_mut()
                    && layer.rests()
                {
                    window.request_redraw();
                }
            },
        );
        Ok(DrawOutcome::Success)
    }

    #[cfg(not(target_os = "macos"))]
    fn render(&self, window: &i_slint_core::api::Window) -> Result<DrawOutcome, PlatformError> {
        let size = window.size();

        let Some((width, height)) = size.width.try_into().ok().zip(size.height.try_into().ok())
        else {
            // Nothing to render
            return Ok(DrawOutcome::Success);
        };

        let mut borrowed_surface = self.surface.borrow_mut();
        let Some(surface) = borrowed_surface.as_mut() else {
            // Nothing to render
            return Ok(DrawOutcome::Success);
        };

        let winit_window = surface.window().clone();

        surface
            .resize(width, height)
            .map_err(|e| format!("Error resizing softbuffer surface: {e}"))?;

        let mut target_buffer = surface
            .buffer_mut()
            .map_err(|e| format!("Error retrieving softbuffer rendering buffer: {e}"))?;

        let age = target_buffer.age();
        self.renderer.set_repaint_buffer_type(match age {
            1 => RepaintBufferType::ReusedBuffer,
            2 => RepaintBufferType::SwappedBuffers,
            _ => RepaintBufferType::NewBuffer,
        });

        let region = if std::env::var_os("SLINT_LINE_BY_LINE").is_none() {
            let buffer: &mut [SoftBufferPixel] =
                bytemuck::cast_slice_mut(target_buffer.deref_mut());
            self.renderer.render(buffer, width.get() as usize)
        } else {
            // SLINT_LINE_BY_LINE is set and this is a debug mode where we also render in a Rgb565Pixel
            struct FrameBuffer<'a> {
                buffer: &'a mut [u32],
                line: Vec<i_slint_renderer_software::Rgb565Pixel>,
            }
            impl i_slint_renderer_software::LineBufferProvider for FrameBuffer<'_> {
                type TargetPixel = i_slint_renderer_software::Rgb565Pixel;
                fn process_line(
                    &mut self,
                    line: usize,
                    range: core::ops::Range<usize>,
                    render_fn: impl FnOnce(&mut [Self::TargetPixel]),
                ) {
                    let line_begin = line * self.line.len();
                    let sub = &mut self.line[..range.len()];
                    render_fn(sub);
                    for (dst, src) in self.buffer[line_begin..][range].iter_mut().zip(sub) {
                        let p = Rgb8Pixel::from(*src);
                        *dst =
                            0xff000000 | ((p.r as u32) << 16) | ((p.g as u32) << 8) | (p.b as u32);
                    }
                }
            }
            self.renderer.render_by_line(FrameBuffer {
                buffer: &mut target_buffer,
                line: vec![Default::default(); width.get() as usize],
            })
        };

        let damage = region
            .iter()
            .filter_map(|(pos, size)| {
                Some(softbuffer::Rect {
                    x: pos.x as u32,
                    y: pos.y as u32,
                    width: NonZeroU32::new(size.width)?,
                    height: NonZeroU32::new(size.height)?,
                })
            })
            .collect::<Vec<_>>();
        if !damage.is_empty() {
            winit_window.pre_present_notify();
            target_buffer
                .present_with_damage(&damage)
                .map_err(|e| format!("Error presenting softbuffer buffer: {e}"))?;
        }
        Ok(DrawOutcome::Success)
    }

    fn as_core_renderer(&self) -> &dyn i_slint_core::renderer::Renderer {
        &self.renderer
    }

    #[cfg_attr(not(target_os = "windows"), allow(unused_variables))]
    fn occluded(&self, is_hidden: bool) {
        // Weave: while it is put away it needs no memory for its picture. The next one is drawn whole.
        #[cfg(target_os = "windows")]
        if is_hidden && let Some(surface) = self.surface.borrow_mut().as_mut() {
            surface.resize(NonZeroU32::MIN, NonZeroU32::MIN).ok();
        }
        // On X11 and Windows, the buffer is completely cleared when the window is hidden
        // and the buffer age doesn't respect that, so clean the partial rendering cache
        self.renderer.set_repaint_buffer_type(RepaintBufferType::NewBuffer);
    }

    fn resume(
        &self,
        active_event_loop: &ActiveEventLoop,
        window_attributes: winit::window::WindowAttributes,
        _window_adapter_weak: std::rc::Weak<crate::winitwindowadapter::WinitWindowAdapter>,
    ) -> Result<Arc<winit::window::Window>, PlatformError> {
        let winit_window =
            active_event_loop.create_window(window_attributes).map_err(|winit_os_error| {
                PlatformError::from(format!(
                    "Error creating native window for software rendering: {winit_os_error}"
                ))
            })?;
        let winit_window = Arc::new(winit_window);

        #[cfg(target_os = "macos")]
        {
            let view = crate::macos::ns_view(&winit_window).ok_or("The window has no view")?;
            view.setWantsLayer(true);
            let below = view.layer().ok_or("The view has no layer")?;
            *self.layer.borrow_mut() = Some((layer::Layer::new(below), winit_window.clone()));
        }
        #[cfg(not(target_os = "macos"))]
        self.surface_for(&winit_window)?;

        Ok(winit_window)
    }

    fn suspend(&self) -> Result<(), PlatformError> {
        #[cfg(target_os = "macos")]
        drop(self.layer.borrow_mut().take());
        #[cfg(not(target_os = "macos"))]
        {
            drop(self.surface.borrow_mut().take());
            drop(self._context.borrow_mut().take());
        }
        Ok(())
    }
}

#[cfg(not(target_os = "macos"))]
impl WinitSoftwareRenderer {
    fn surface_for(&self, winit_window: &Arc<winit::window::Window>) -> Result<(), PlatformError> {
        let context = softbuffer::Context::new(winit_window.clone())
            .map_err(|e| format!("Error creating softbuffer context: {e}"))?;

        let surface = softbuffer::Surface::new(&context, winit_window.clone()).map_err(
            |softbuffer_error| format!("Error creating softbuffer surface: {softbuffer_error}"),
        )?;

        *self._context.borrow_mut() = Some(context);
        *self.surface.borrow_mut() = Some(surface);
        Ok(())
    }
}
