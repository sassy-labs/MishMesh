//! The viewport renderer.
//!
//! Renders with `wgpu` on Vulkan, Metal and DX12 (the GL backend stays disabled) into native
//! surfaces provided by the frontend. Extraction is journal-driven and incremental; frames are
//! drawn on demand. Tools, gizmos and camera navigation receive input here, so every frontend
//! gets the same viewport behaviour.
//!
//! A viewport draws the document's shown scene with glTF PBR materials (see `renderer`) from an
//! orbit camera that its pointer input drives. Each frame re-extracts the scene from the store;
//! GPU meshes, textures and materials are cached between frames.
//!
//! See `docs/architecture/06-rendering.md`.

mod brushes;
mod camera;
mod cameras;
mod colliders;
mod deform;
mod edit;
mod environment;
mod fly;
mod gizmo;
mod handles;
mod hud;
mod input;
mod lights;
mod mipmap;
mod navcube;
pub mod occlusion;
#[cfg(test)]
mod profile;
mod renderer;
mod scene;
mod slicing;
mod splats;
mod uvview;
mod variants;

use std::ffi::c_void;
use std::fmt;
use std::ptr::NonNull;
use std::sync::{Arc, Mutex};

use glam::Vec2;
use mishmesh_runtime::Document;
use mishmesh_store::Read;
use wgpu::rwh;

pub use camera::{AxisView, OrbitCamera};
use environment::Environment;
pub use fly::keys as fly_keys;
pub use gizmo::{GizmoHandle, GizmoMode};
use input::Controller;
pub use input::{Orientation, ToolValue};
pub use renderer::{Display, Lighting};

/// The camera nodes of the shown scene, for choosing one to look through.
pub fn scene_camera_nodes(
    read: &impl Read,
) -> Vec<mishmesh_store::Handle<mishmesh_document::Node>> {
    cameras::scene_cameras(read)
        .into_iter()
        .map(|camera| camera.node)
        .collect()
}

/// The view label's text height, in points.
const LABEL_TEXT: f32 = 7.5;

/// What the UV editor offers for the mesh it shows (the edited one, else the active node's), as
/// JSON: `{"mesh": id|null, "sets": [0, 1], "textures": [{"texture": id, "label": "Duck · Base
/// Color", "set": 0}]}`.
pub fn uv_choices(document: &Document) -> serde_json::Value {
    let Some(mesh) = uvview::shown_mesh(document) else {
        return serde_json::json!({"mesh": null, "sets": [], "textures": []});
    };
    let read = document.store();
    let sets = match mishmesh_runtime::edit::editable(read, mesh) {
        Some(editable) => mishmesh_mesh::polygon::uv::sets(&editable.form),
        None => mishmesh_document::promoted_form(read, mesh)
            .ok()
            .flatten()
            .map(|(editable, _)| mishmesh_mesh::polygon::uv::sets(&editable.form))
            .unwrap_or_default(),
    };
    let textures: Vec<serde_json::Value> = mishmesh_runtime::uv::mesh_textures(read, mesh)
        .into_iter()
        .map(|t| {
            serde_json::json!({
                "texture": mishmesh_runtime::pack(t.texture).to_string(),
                "label": t.label,
                "set": t.set,
            })
        })
        .collect();
    serde_json::json!({
        "mesh": mishmesh_runtime::pack(mesh).to_string(),
        "sets": sets,
        "textures": textures,
    })
}

/// Where a viewport draws its camera preview (pixels, min and max corners), for clicks on it.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct PreviewLayout {
    /// The camera node it shows.
    pub node: mishmesh_store::Handle<mishmesh_document::Node>,
    pub image: (Vec2, Vec2),
    /// Its title bar, with the camera's name, and the pin button in it.
    pub title: (Vec2, Vec2),
    pub pin: (Vec2, Vec2),
    /// The button folding the preview down to its title bar, left of the pin.
    pub collapse: (Vec2, Vec2),
    /// Folded: only the title bar shows, along the bottom, and `image` has no height.
    pub collapsed: bool,
}

/// World-space bounds of the shown scene's geometry, for framing.
pub fn scene_bounds(read: &impl Read) -> Option<(glam::Vec3, glam::Vec3)> {
    scene::bounds(read)
}
use renderer::{Overlays, Renderer, Resources};

/// A native window to render into. The frontend owns it; it must outlive the [`Viewport`].
#[derive(Clone, Copy, Debug)]
#[non_exhaustive]
pub enum NativeSurface {
    /// An AppKit `NSView*` (macOS). Qt's `QWindow::winId()` returns one.
    AppKit { ns_view: NonNull<c_void> },
    /// A Win32 `HWND` (Windows). Qt's `QWindow::winId()` returns one.
    Win32 { hwnd: NonNull<c_void> },
    /// An X11 window on an XCB connection (Linux, also under XWayland). Qt's `QWindow::winId()`
    /// returns the window; the connection comes from Qt's `QX11Application` native interface.
    Xcb {
        connection: NonNull<c_void>,
        window: std::num::NonZeroU32,
    },
}

/// Errors from setting up or presenting a viewport.
#[derive(Debug)]
pub enum Error {
    /// No GPU adapter for the enabled backends (Vulkan, Metal, DX12).
    NoAdapter(wgpu::RequestAdapterError),
    /// The adapter refused to open a device.
    Device(wgpu::RequestDeviceError),
    /// The native window couldn't be turned into a surface.
    CreateSurface(wgpu::CreateSurfaceError),
    /// The adapter can't present to this surface.
    UnsupportedSurface,
    /// The surface was lost or failed validation and has to be recreated.
    SurfaceLost,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoAdapter(e) => write!(f, "no GPU adapter: {e}"),
            Self::Device(e) => write!(f, "could not open GPU device: {e}"),
            Self::CreateSurface(e) => write!(f, "could not create surface: {e}"),
            Self::UnsupportedSurface => f.write_str("the GPU adapter can't present to this window"),
            Self::SurfaceLost => f.write_str("the surface was lost"),
        }
    }
}

impl std::error::Error for Error {}

/// The GPU instance, adapter and device. One per application, shared by all viewports.
pub struct Gpu {
    instance: wgpu::Instance,
    adapter: wgpu::Adapter,
    device: wgpu::Device,
    queue: wgpu::Queue,
    /// The environment lighting everything (see `set_environment`).
    environment: Mutex<Environment>,
    /// Shared by every viewport, so a texture is decoded and uploaded once however many views
    /// show it.
    resources: Arc<Mutex<Resources>>,
    /// The renderer offscreen renders reuse, with resources of their own (so they never evict
    /// what the viewports draw) cached between renders: a preview turned by the pointer
    /// re-renders the same meshes and textures every frame.
    offscreen: Mutex<Option<Offscreen>>,
    /// A texture limit offscreen renders use instead of the device's (0: none), so tests can
    /// render as a smaller adapter would.
    #[cfg(test)]
    texture_limit: std::sync::atomic::AtomicU32,
}

impl Gpu {
    /// Picks a high-performance adapter and opens a device.
    ///
    /// This is `async` so it also works on WASM, where blocking isn't possible. Native callers
    /// can simply block on it.
    pub async fn new() -> Result<Self, Error> {
        let mut descriptor = wgpu::InstanceDescriptor::new_without_display_handle();
        // On Windows, DX12: Qt's Direct3D windows have no redirection bitmap, which Vulkan
        // drivers can refuse to present to.
        descriptor.backends = if cfg!(windows) {
            wgpu::Backends::DX12
        } else {
            wgpu::Backends::PRIMARY
        };
        let instance = wgpu::Instance::new(descriptor);
        let adapter = instance
            .request_adapter(&wgpu::RequestAdapterOptions {
                power_preference: wgpu::PowerPreference::HighPerformance,
                ..Default::default()
            })
            .await
            .map_err(Error::NoAdapter)?;
        let (device, queue) = adapter
            .request_device(&wgpu::DeviceDescriptor {
                label: Some("mishmesh"),
                // Material extensions bind more textures than the default 16 (ADR-0018); take
                // what the adapter offers, and variants leave textures out where that's less.
                required_limits: wgpu::Limits {
                    max_sampled_textures_per_shader_stage: adapter
                        .limits()
                        .max_sampled_textures_per_shader_stage,
                    ..Default::default()
                },
                ..Default::default()
            })
            .await
            .map_err(Error::Device)?;
        let environment = Environment::studio(&device, &queue);
        let resources = Arc::new(Mutex::new(Resources::new(&device, &queue, &environment)));
        Ok(Self {
            instance,
            adapter,
            device,
            queue,
            environment: Mutex::new(environment),
            resources,
            offscreen: Mutex::new(None),
            #[cfg(test)]
            texture_limit: Default::default(),
        })
    }

    /// A tracer for ambient occlusion and thickness bakes on this device, for another thread.
    pub fn tracer(&self) -> occlusion::Tracer {
        occlusion::Tracer {
            device: self.device.clone(),
            queue: self.queue.clone(),
        }
    }

    /// Name and backend of the adapter in use, e.g. `Apple M3 Pro (Metal)`.
    pub fn adapter_summary(&self) -> String {
        let info = self.adapter.get_info();
        format!("{} ({:?})", info.name, info.backend)
    }

    /// Creates a viewport that renders into `target` at `width` × `height` physical pixels.
    ///
    /// # Safety
    ///
    /// `target` must refer to a live native window that outlives the returned viewport.
    pub unsafe fn create_viewport(
        &self,
        target: NativeSurface,
        width: u32,
        height: u32,
    ) -> Result<Viewport, Error> {
        let (raw_display_handle, raw_window_handle) = match target {
            NativeSurface::AppKit { ns_view } => (
                rwh::RawDisplayHandle::AppKit(rwh::AppKitDisplayHandle::new()),
                rwh::RawWindowHandle::AppKit(rwh::AppKitWindowHandle::new(ns_view)),
            ),
            NativeSurface::Win32 { hwnd } => (
                rwh::RawDisplayHandle::Windows(rwh::WindowsDisplayHandle::new()),
                // An HWND is a pointer; non-null, it is a non-zero address.
                rwh::RawWindowHandle::Win32(rwh::Win32WindowHandle::new(
                    std::num::NonZeroIsize::new(hwnd.as_ptr().addr().cast_signed())
                        .expect("a non-null pointer has a non-zero address"),
                )),
            ),
            // The screen number only matters to GL; Vulkan's XCB surfaces take the connection
            // and window alone.
            NativeSurface::Xcb { connection, window } => (
                rwh::RawDisplayHandle::Xcb(rwh::XcbDisplayHandle::new(Some(connection), 0)),
                rwh::RawWindowHandle::Xcb(rwh::XcbWindowHandle::new(window)),
            ),
        };
        // SAFETY: the caller guarantees the window is valid and outlives the surface.
        let surface = unsafe {
            self.instance
                .create_surface_unsafe(wgpu::SurfaceTargetUnsafe::RawHandle {
                    raw_display_handle: Some(raw_display_handle),
                    raw_window_handle,
                })
        }
        .map_err(Error::CreateSurface)?;

        let mut config = surface
            .get_default_config(&self.adapter, width.max(1), height.max(1))
            .ok_or(Error::UnsupportedSurface)?;
        // Shading happens in linear space; an sRGB swapchain encodes on store.
        let capabilities = surface.get_capabilities(&self.adapter);
        if let Some(format) = capabilities.formats.iter().copied().find(|f| f.is_srgb()) {
            config.format = format;
        }
        config.present_mode = wgpu::PresentMode::AutoVsync;
        // The camera preview is rendered apart and copied into the frame.
        let copy_into = capabilities.usages.contains(wgpu::TextureUsages::COPY_DST);
        if copy_into {
            config.usage |= wgpu::TextureUsages::COPY_DST;
        }
        // We render on demand, one frame per display refresh at most, so a deeper queue only adds
        // latency: with two frames queued, a gizmo visibly trails the pointer.
        config.desired_maximum_frame_latency = 1;
        surface.configure(&self.device, &config);

        Ok(Viewport {
            renderer: Renderer::new(Arc::clone(&self.resources), config.format),
            preview: copy_into.then(|| PreviewTarget {
                renderer: Renderer::new(Arc::clone(&self.resources), config.format),
                texture: None,
            }),
            surface: Some(surface),
            config,
            device: self.device.clone(),
            queue: self.queue.clone(),
            controller: Controller::default(),
            grid: true,
            lighting: Lighting::default(),
            display: Display::default(),
            drop_target: None,
            label: String::new(),
            label_hot: false,
            highlight: None,
            corner_button: false,
            corner_hot: false,
            uv: Default::default(),
            uv_painter: None,
            fly_clock: None,
        })
    }

    /// A viewport with no window, `width` × `height` pixels, which draws only with
    /// [`Viewport::render_offscreen`]: for tests, and for checking what a viewport shows without
    /// a display.
    pub fn create_offscreen_viewport(&self, width: u32, height: u32) -> Viewport {
        let format = wgpu::TextureFormat::Rgba8UnormSrgb;
        Viewport {
            renderer: Renderer::new(Arc::clone(&self.resources), format),
            preview: Some(PreviewTarget {
                renderer: Renderer::new(Arc::clone(&self.resources), format),
                texture: None,
            }),
            surface: None,
            config: wgpu::SurfaceConfiguration {
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_DST,
                format,
                width: width.max(1),
                height: height.max(1),
                present_mode: wgpu::PresentMode::AutoVsync,
                desired_maximum_frame_latency: 1,
                alpha_mode: wgpu::CompositeAlphaMode::Auto,
                view_formats: Vec::new(),
                color_space: Default::default(),
            },
            device: self.device.clone(),
            queue: self.queue.clone(),
            controller: Controller::default(),
            grid: true,
            lighting: Lighting::default(),
            display: Display::default(),
            drop_target: None,
            label: String::new(),
            label_hot: false,
            highlight: None,
            corner_button: false,
            corner_hot: false,
            uv: Default::default(),
            uv_painter: None,
            fly_clock: None,
        }
    }

    /// Renders the document's shown scene offscreen and returns `width` × `height` RGBA8 pixels
    /// (sRGB, rows top to bottom). Blocks until the GPU is done; for tests and thumbnails.
    pub fn render_image(
        &self,
        read: &impl Read,
        camera: &OrbitCamera,
        width: u32,
        height: u32,
    ) -> Vec<u8> {
        self.render_image_with(read, camera, width, height, &Overlays::default())
    }

    /// Lights every viewport with an equirectangular HDR image (`.hdr` or `.exr` bytes; any
    /// image the `image` crate reads works, as linear light), or with the studio again for
    /// `None`. Images wider than 4096 texels are scaled down first. Viewing state: not saved.
    pub fn set_environment(&self, image: Option<&[u8]>) -> Result<(), String> {
        let environment = match image {
            None => Environment::studio(&self.device, &self.queue),
            Some(bytes) => {
                let mut picture = image::load_from_memory(bytes)
                    .map_err(|e| format!("couldn't read the image: {e}"))?
                    .to_rgba32f();
                if picture.width() > 4096 {
                    let height =
                        (picture.height() as u64 * 4096 / picture.width() as u64).max(1) as u32;
                    picture = image::imageops::resize(
                        &picture,
                        4096,
                        height,
                        image::imageops::FilterType::Triangle,
                    );
                }
                Environment::equirect(
                    &self.device,
                    &self.queue,
                    picture.width(),
                    picture.height(),
                    picture.as_raw(),
                )
            }
        };
        self.resources
            .lock()
            .expect("no draw panicked")
            .set_environment(&environment);
        if let Some(offscreen) = &*self.offscreen.lock().expect("no offscreen render panicked") {
            offscreen
                .resources
                .lock()
                .expect("no draw panicked")
                .set_environment(&environment);
        }
        *self
            .environment
            .lock()
            .expect("no environment change panicked") = environment;
        Ok(())
    }

    /// Renders an asset's preview (ADR-0020), `size` × `size` RGBA8 pixels as `render_image`
    /// returns them: a material on a sphere seen from the front, a mesh from the front and a
    /// little above, a texture on a tile turned away a little (so it reads as a surface), or an
    /// image flat, as it is, over a checkerboard where it's transparent. `None` for objects without previews or that no longer exist. The document
    /// is left as it was.
    pub fn render_preview(
        &self,
        document: &mut Document,
        table: &str,
        row: u64,
        size: u32,
    ) -> Option<Vec<u8>> {
        self.render_preview_turned(document, table, row, size, 0.0, 0.0)
    }

    /// [`render_preview`](Self::render_preview) with the camera turned `yaw` and `pitch` radians
    /// further about its target, for a larger preview the pointer turns.
    pub fn render_preview_turned(
        &self,
        document: &mut Document,
        table: &str,
        row: u64,
        size: u32,
        yaw: f32,
        pitch: f32,
    ) -> Option<Vec<u8>> {
        if table == "Image" {
            return image_preview(document.store(), row, size);
        }
        document.with_scratch(|tx| {
            mishmesh_runtime::preview::stage(tx, table, row).ok()?;
            let (min, max) = scene_bounds(&*tx)?;
            let mut camera = OrbitCamera::default();
            if table == "Texture" {
                // Square on, so the turned tile shows its perspective.
                camera.yaw = 0.0;
                camera.pitch = 0.0;
                camera.target = (min + max) * 0.5;
                camera.distance = fitting_distance(&camera, &tile_corners(), 0.9);
            } else if table == "Material" {
                // The sphere fills the image, lit by the studio's key light from the upper left.
                camera.yaw = 0.0;
                camera.pitch = 0.15;
                camera.target = (min + max) * 0.5;
                camera.distance = 1.0 / (camera.fov_y * 0.5).sin() * 1.12;
            } else {
                camera.frame(min, max);
                let points = scene::points(&*tx);
                if !points.is_empty() {
                    camera.distance = fitting_distance(&camera, &points, 0.86);
                }
            }
            camera.yaw += yaw;
            camera.pitch = (camera.pitch + pitch).clamp(-1.5, 1.5);
            Some(self.render_offscreen(&*tx, &camera, (size, size), &Overlays::default(), true))
        })
    }

    /// `render_image` with a selection highlight, gizmo or grid, for tests.
    pub(crate) fn render_image_with(
        &self,
        read: &impl Read,
        camera: &OrbitCamera,
        width: u32,
        height: u32,
        overlays: &Overlays,
    ) -> Vec<u8> {
        self.render_offscreen(read, camera, (width, height), overlays, false)
    }

    /// Renders offscreen, with the renderer and resources kept from the last render where
    /// `reuse` (previews, which re-render one document's objects), or fresh ones (anything may
    /// have changed since).
    fn render_offscreen(
        &self,
        read: &impl Read,
        camera: &OrbitCamera,
        (width, height): (u32, u32),
        overlays: &Overlays,
        reuse: bool,
    ) -> Vec<u8> {
        let format = wgpu::TextureFormat::Rgba8UnormSrgb;
        let mut offscreen = self.offscreen.lock().expect("no offscreen render panicked");
        // Tests limiting textures render with fresh resources, as a smaller adapter would.
        #[cfg(test)]
        let reuse = reuse
            && self
                .texture_limit
                .load(std::sync::atomic::Ordering::Relaxed)
                == 0;
        if !reuse {
            *offscreen = None;
        }
        let offscreen = offscreen.get_or_insert_with(|| {
            #[allow(unused_mut)]
            let mut resources = Resources::new(
                &self.device,
                &self.queue,
                &self
                    .environment
                    .lock()
                    .expect("no environment change panicked"),
            );
            #[cfg(test)]
            match self
                .texture_limit
                .load(std::sync::atomic::Ordering::Relaxed)
            {
                0 => {}
                limit => resources.set_texture_limit(limit),
            }
            let resources = Arc::new(Mutex::new(resources));
            Offscreen {
                renderer: Renderer::new(resources.clone(), format),
                resources,
                target: None,
            }
        });
        let target = match &offscreen.target {
            Some(texture) if texture.width() == width && texture.height() == height => {
                texture.clone()
            }
            _ => {
                let texture = self.device.create_texture(&wgpu::TextureDescriptor {
                    label: Some("offscreen"),
                    size: wgpu::Extent3d {
                        width,
                        height,
                        depth_or_array_layers: 1,
                    },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format,
                    usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
                    view_formats: &[],
                });
                offscreen.target = Some(texture.clone());
                texture
            }
        };
        let view = target.create_view(&wgpu::TextureViewDescriptor::default());
        offscreen
            .renderer
            .draw(read, camera, &view, (width, height), overlays);

        readback(&self.device, &self.queue, &target)
    }
}

/// The renderer offscreen renders reuse, its resources and its last target.
struct Offscreen {
    renderer: Renderer,
    resources: Arc<Mutex<Resources>>,
    target: Option<wgpu::Texture>,
}

/// Copies a texture's pixels back from the GPU, 4 bytes each, rows top to bottom. Blocks.
fn readback(device: &wgpu::Device, queue: &wgpu::Queue, texture: &wgpu::Texture) -> Vec<u8> {
    let (width, height) = (texture.width(), texture.height());
    let row = (width * 4).next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
    let buffer = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("readback"),
        size: u64::from(row * height),
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
        label: Some("readback"),
    });
    encoder.copy_texture_to_buffer(
        wgpu::TexelCopyTextureInfo {
            texture,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        wgpu::TexelCopyBufferInfo {
            buffer: &buffer,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(row),
                rows_per_image: Some(height),
            },
        },
        wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
    );
    queue.submit([encoder.finish()]);
    buffer
        .slice(..)
        .map_async(wgpu::MapMode::Read, |result| result.expect("readback maps"));
    device
        .poll(wgpu::PollType::wait_indefinitely())
        .expect("the GPU finishes");
    let mapped = buffer
        .slice(..)
        .get_mapped_range()
        .expect("readback is mapped");
    // A copy a row at a time: byte by byte through iterators, unoptimised builds took 60 ms
    // for a 1000-pixel square.
    let mut pixels = Vec::with_capacity((width * height * 4) as usize);
    for line in mapped.chunks(row as usize) {
        pixels.extend_from_slice(&line[..(width * 4) as usize]);
    }
    pixels
}

/// The corners of a texture preview's tile, turned as `preview::stage` turns it.
fn tile_corners() -> Vec<glam::Vec3> {
    let (yaw, tip) = mishmesh_runtime::preview::TILE_TURN;
    let turn = glam::Quat::from_rotation_y(yaw) * glam::Quat::from_rotation_x(tip);
    [(-1.0, -1.0), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)]
        .map(|(x, y)| turn * glam::Vec3::new(x, y, 0.0))
        .to_vec()
}

/// An image's picture scaled to fit `size` × `size`, centred over a checkerboard showing through
/// where it's transparent, on the previews' background.
fn image_preview(read: &impl Read, row: u64, size: u32) -> Option<Vec<u8>> {
    let image: mishmesh_store::Handle<mishmesh_document::Image> = mishmesh_runtime::unpack(row);
    let data = read.get(mishmesh_document::Image::DATA, image).ok()?;
    let picture = image::load_from_memory(data).ok()?;
    let fitted = picture
        .resize(size, size, image::imageops::FilterType::Triangle)
        .to_rgba8();
    let (width, height) = fitted.dimensions();
    let (left, top) = ((size - width) / 2, (size - height) / 2);
    let cell = (size / 8).max(2);
    let mut pixels = Vec::with_capacity((size * size * 4) as usize);
    for y in 0..size {
        for x in 0..size {
            let inside = (left..left + width).contains(&x) && (top..top + height).contains(&y);
            if !inside {
                pixels.extend(renderer::BACKGROUND_SRGB);
                continue;
            }
            let checker = if (x / cell + y / cell).is_multiple_of(2) {
                204.0
            } else {
                153.0
            };
            let [r, g, b, a] = fitted.get_pixel(x - left, y - top).0;
            let alpha = f32::from(a) / 255.0;
            let over = |c: u8| (f32::from(c) * alpha + checker * (1.0 - alpha)).round() as u8;
            pixels.extend([over(r), over(g), over(b), 255]);
        }
    }
    Some(pixels)
}

/// How far from its target `camera` has to be for `points` to fill `fill` of a square image's
/// width or height, whichever they reach first: tighter than `OrbitCamera::frame`, which fits a
/// bounding sphere from any side.
fn fitting_distance(camera: &OrbitCamera, points: &[glam::Vec3], fill: f32) -> f32 {
    let back = (camera.eye() - camera.target).normalize();
    let right = glam::Vec3::Y.cross(back).normalize();
    let up = back.cross(right);
    let reach = (camera.fov_y * 0.5).tan() * fill;
    points
        .iter()
        .map(|&point| {
            let point = point - camera.target;
            // A point stays in view where its depth exceeds its offset over the reach.
            let offset = point.dot(right).abs().max(point.dot(up).abs());
            point.dot(back) + offset / reach
        })
        .fold(1e-3, f32::max)
}

/// Renders the view through `camera` into the preview's texture and copies it into `frame` where
/// `layout` puts it: the scene alone, without grid or overlays, as the camera would show it.
#[allow(clippy::too_many_arguments)]
fn draw_preview(
    target: &mut PreviewTarget,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    document: &Document,
    camera: &cameras::SceneCamera,
    layout: &PreviewLayout,
    frame: &wgpu::Texture,
    lighting: Lighting,
) {
    let (min, max) = layout.image;
    let width = ((max.x - min.x) as u32).min(frame.width().saturating_sub(min.x as u32));
    let height = ((max.y - min.y) as u32).min(frame.height().saturating_sub(min.y as u32));
    if width == 0 || height == 0 {
        return;
    }
    let reuse = target
        .texture
        .as_ref()
        .is_some_and(|t| t.width() == width && t.height() == height);
    if !reuse {
        target.texture = Some(device.create_texture(&wgpu::TextureDescriptor {
            label: Some("camera preview"),
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: frame.format(),
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        }));
    }
    let texture = target.texture.as_ref().expect("made above");
    let size = Vec2::new(width as f32, height as f32);
    let (lens, _, _) = cameras::lens(camera, size, 5.0);
    let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
    target.renderer.draw(
        document.store(),
        &lens,
        &view,
        (width, height),
        &Overlays {
            lighting,
            ..Overlays::default()
        },
    );
    let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
        label: Some("camera preview"),
    });
    encoder.copy_texture_to_texture(
        texture.as_image_copy(),
        wgpu::TexelCopyTextureInfo {
            texture: frame,
            mip_level: 0,
            origin: wgpu::Origin3d {
                x: min.x as u32,
                y: min.y as u32,
                z: 0,
            },
            aspect: wgpu::TextureAspect::All,
        },
        wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
    );
    queue.submit([encoder.finish()]);
}

/// Mouse buttons the viewport reacts to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Button {
    Left,
    Middle,
    Right,
}

/// Keyboard modifiers held during pointer input.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Modifiers {
    pub shift: bool,
    pub ctrl: bool,
    pub alt: bool,
}

/// A camera preview's own renderer and the texture it draws into, copied into the frame.
struct PreviewTarget {
    renderer: Renderer,
    texture: Option<wgpu::Texture>,
}

/// One view onto the scene, rendering into one native window.
pub struct Viewport {
    /// `None` for an offscreen viewport, which only renders with `render_offscreen`.
    surface: Option<wgpu::Surface<'static>>,
    config: wgpu::SurfaceConfiguration,
    device: wgpu::Device,
    queue: wgpu::Queue,
    renderer: Renderer,
    /// `None` where the surface can't be copied into.
    preview: Option<PreviewTarget>,
    controller: Controller,
    grid: bool,
    lighting: Lighting,
    display: Display,
    /// The node an object dragged over the view would land on, drawn highlighted.
    drop_target: Option<mishmesh_store::Handle<mishmesh_document::Node>>,
    /// The view's name ("User Perspective"), shown in its top left corner as a menu button the
    /// owner opens (see `view_label_at`); empty for none.
    label: String,
    label_hot: bool,
    /// The outline drawn around the view while it's the active one of several (linear RGBA).
    highlight: Option<[f32; 4]>,
    /// A button in the bottom right corner that shows the hidden bottom panel again, drawn
    /// where the panel's own toggle was; the owner handles clicks (see `corner_button_at`).
    corner_button: bool,
    corner_hot: bool,
    /// The UV editor, while the view is one (ADR-0023), and what draws it.
    uv: uvview::UvView,
    /// When the last frame moved the view in fly mode, for how far the next moves it.
    fly_clock: Option<std::time::Instant>,
    uv_painter: Option<uvview::Painter>,
}

impl Viewport {
    /// What dropping an object at `x`, `y` (physical pixels) lands on: the node under the pointer,
    /// if any, and the point dropped on (the surface there, else the ground, else the orbit
    /// target), in world space.
    pub fn drop_at(
        &self,
        read: &impl Read,
        x: f32,
        y: f32,
    ) -> (
        Option<mishmesh_store::Handle<mishmesh_document::Node>>,
        [f32; 3],
    ) {
        let view = gizmo::View::new(&self.controller.camera, self.extent());
        let ray = view.ray(Vec2::new(x, y));
        if let Some((distance, node)) = scene::hit(read, &ray) {
            let point = ray.origin + ray.direction.normalize() * distance;
            return (Some(node), point.to_array());
        }
        let point = ray
            .plane(glam::Vec3::ZERO, glam::Vec3::Y)
            .map(|t| ray.at(t))
            .unwrap_or(self.controller.camera.target);
        (None, point.to_array())
    }

    /// Highlights `node` as where a dragged object would land (`None` once the drag leaves or
    /// drops). Returns whether that changed, i.e. whether to redraw.
    pub fn set_drop_target(
        &mut self,
        node: Option<mishmesh_store::Handle<mishmesh_document::Node>>,
    ) -> bool {
        std::mem::replace(&mut self.drop_target, node) != node
    }

    /// Resizes the swapchain to `width` × `height` physical pixels. Zero sizes (a minimised
    /// window) are ignored.
    pub fn resize(&mut self, width: u32, height: u32) {
        if width == 0 || height == 0 || (width, height) == self.size() {
            return;
        }
        self.config.width = width;
        self.config.height = height;
        if let Some(surface) = &self.surface {
            surface.configure(&self.device, &self.config);
        }
    }

    /// Swapchain size in physical pixels.
    pub fn size(&self) -> (u32, u32) {
        (self.config.width, self.config.height)
    }

    /// The view as a glTF camera node would hold it (ADR-0046), for Camera From View and Align
    /// Active Camera to View: its eye and direction, and a lens with its field of view and
    /// shape.
    pub fn view_pose(&self) -> mishmesh_runtime::ViewPose {
        let camera = &self.controller.camera;
        let (width, height) = self.size();
        let aspect = width as f32 / height.max(1) as f32;
        let projection = if camera.orthographic {
            let half = camera.half_height();
            mishmesh_document::Projection::Orthographic {
                xmag: half * aspect,
                ymag: half,
                // The camera sits at the eye, which sees as deep again past the target.
                zfar: camera.distance * 2.0 + 100.0,
                znear: 0.0,
            }
        } else {
            let (znear, zfar) = camera
                .clip
                .unwrap_or(((camera.distance * 0.005).max(1e-4), f32::INFINITY));
            mishmesh_document::Projection::Perspective {
                aspect_ratio: Some(aspect),
                yfov: camera.fov_y,
                zfar: zfar.is_finite().then_some(zfar),
                znear,
            }
        };
        mishmesh_runtime::cameras::view_pose(
            camera.eye(),
            camera.target - camera.eye(),
            camera.up(),
            projection,
        )
    }

    pub fn camera(&self) -> &OrbitCamera {
        &self.controller.camera
    }

    pub fn set_camera(&mut self, camera: OrbitCamera) {
        self.controller.camera = camera;
    }

    fn extent(&self) -> Vec2 {
        Vec2::new(self.config.width as f32, self.config.height as f32)
    }

    /// Points the camera at the shown scene's geometry. False if there's nothing to frame.
    pub fn frame_scene(&mut self, read: &impl Read) -> bool {
        if self.uv.on {
            let size = self.extent();
            self.uv.reset(size);
            return true;
        }
        match scene::bounds(read) {
            Some((min, max)) => {
                self.controller.leave_camera();
                self.controller.camera.frame(min, max);
                true
            }
            None => false,
        }
    }

    /// Frames what's selected (see [`scene::selection_bounds`]): the view centres it and backs
    /// off until it fits; a single point is only centred. False if nothing is selected.
    pub fn frame_selection(&mut self, document: &Document) -> bool {
        if self.uv.on {
            let size = self.extent();
            self.uv.frame(document, size, true);
            return true;
        }
        let Some((min, max)) = scene::selection_bounds(document) else {
            return false;
        };
        self.controller.leave_camera();
        self.controller.turn = None;
        if (max - min).length() < 1e-5 {
            self.controller.camera.target = min;
        } else {
            self.controller.camera.frame(min, max);
        }
        true
    }

    /// Orbits around what's selected from now on: the view pans to centre it, keeping its
    /// direction and distance. False if nothing is selected.
    pub fn center_on_selection(&mut self, document: &Document) -> bool {
        let Some((min, max)) = scene::selection_bounds(document) else {
            return false;
        };
        self.controller.leave_camera();
        self.controller.turn = None;
        self.controller.camera.target = (min + max) * 0.5;
        true
    }

    /// A button went down at `x`, `y` (physical pixels). See the `input` module for what each
    /// button does. Returns whether to redraw.
    pub fn pointer_down(
        &mut self,
        document: &mut Document,
        x: f32,
        y: f32,
        button: Button,
        modifiers: Modifiers,
    ) -> bool {
        let size = self.extent();
        if self.uv.on {
            return self
                .uv
                .pointer_down(document, size, Vec2::new(x, y), button, modifiers);
        }
        self.controller
            .pointer_down(document, size, Vec2::new(x, y), button, modifiers)
    }

    /// The pointer moved (with or without a button held); returns whether to redraw.
    pub fn pointer_move(&mut self, document: &mut Document, x: f32, y: f32) -> bool {
        let size = self.extent();
        let label_hot = self.view_label_at(x, y);
        let corner_hot = self.corner_button_at(x, y);
        let changed = (std::mem::replace(&mut self.label_hot, label_hot) != label_hot)
            | (std::mem::replace(&mut self.corner_hot, corner_hot) != corner_hot);
        if self.uv.on {
            return self.uv.pointer_move(Vec2::new(x, y)) | changed;
        }
        self.controller
            .pointer_move(document, size, Vec2::new(x, y))
            | changed
    }

    /// Which way the gizmo's axes point (see [`Orientation`]).
    pub fn orientation(&self) -> Orientation {
        self.controller.orientation
    }

    pub fn set_orientation(&mut self, orientation: Orientation) -> bool {
        std::mem::replace(&mut self.controller.orientation, orientation) != orientation
    }

    /// The keys held now, for drags in progress: Shift makes them a tenth as fast, Ctrl snaps
    /// them to increments.
    pub fn set_modifiers(&mut self, modifiers: Modifiers) {
        self.controller.modifiers = modifiers;
        self.uv.modifiers = modifiers;
    }

    /// The pointer left the view: nothing is highlighted under it any more. Returns whether to
    /// redraw.
    pub fn pointer_leave(&mut self) -> bool {
        std::mem::take(&mut self.label_hot)
            | std::mem::take(&mut self.corner_hot)
            | self.controller.pointer_leave()
    }

    /// Names the view (as "User Perspective"), shown in its top left corner. Returns whether to
    /// redraw.
    pub fn set_view_label(&mut self, label: &str) -> bool {
        if self.label == label {
            return false;
        }
        self.label = label.to_owned();
        true
    }

    /// Whether `x`, `y` (physical pixels) is over the view's label, which opens the owner's menu
    /// of views.
    pub fn view_label_at(&self, x: f32, y: f32) -> bool {
        let pixel = Vec2::new(x, y);
        self.label_rect()
            .is_some_and(|(min, max)| pixel.cmpge(min).all() && pixel.cmple(max).all())
    }

    /// The label's bottom left corner (physical pixels), where its menu opens.
    pub fn view_label_anchor(&self) -> (f32, f32) {
        let (min, max) = self.label_rect().unwrap_or((Vec2::ZERO, Vec2::ZERO));
        (min.x, max.y)
    }

    /// Outlines the view in `color` (sRGB, 0–1), as the active one of several; `None` for none.
    /// Returns whether to redraw.
    pub fn set_highlight(&mut self, color: Option<[f32; 3]>) -> bool {
        let linear = color.map(|c| {
            let [r, g, b] = c.map(|v| {
                if v <= 0.04045 {
                    v / 12.92
                } else {
                    ((v + 0.055) / 1.055).powf(2.4)
                }
            });
            [r, g, b, 1.0]
        });
        std::mem::replace(&mut self.highlight, linear) != linear
    }

    /// Whether the camera preview is folded down to its title bar.
    pub fn preview_collapsed(&self) -> bool {
        self.controller.preview_collapsed
    }

    pub fn set_preview_collapsed(&mut self, collapsed: bool) -> bool {
        std::mem::replace(&mut self.controller.preview_collapsed, collapsed) != collapsed
    }

    /// Whether the view is a UV editor (ADR-0023) rather than a 3D view.
    pub fn uv_editor(&self) -> bool {
        self.uv.on
    }

    pub fn set_uv_editor(&mut self, on: bool) -> bool {
        std::mem::replace(&mut self.uv.on, on) != on
    }

    /// The UV set the UV editor shows.
    pub fn uv_set(&self) -> u32 {
        self.uv.set
    }

    pub fn set_uv_set(&mut self, set: u32) -> bool {
        std::mem::replace(&mut self.uv.set, set) != set
    }

    /// The texture behind the UV editor's UVs; `None` shows a checkerboard.
    pub fn uv_texture(&self) -> Option<mishmesh_store::Handle<mishmesh_document::Texture>> {
        self.uv.texture
    }

    pub fn set_uv_texture(
        &mut self,
        texture: Option<mishmesh_store::Handle<mishmesh_document::Texture>>,
    ) -> bool {
        std::mem::replace(&mut self.uv.texture, texture) != texture
    }

    /// The faces of the UV editor's selected islands.
    pub fn uv_selected_faces(&self) -> &[u32] {
        self.uv.selected_faces()
    }

    /// Shows or hides the corner button that brings the bottom panel back. Returns whether to
    /// redraw.
    pub fn set_corner_button(&mut self, on: bool) -> bool {
        self.corner_hot &= on;
        std::mem::replace(&mut self.corner_button, on) != on
    }

    /// Whether `x`, `y` (physical pixels) is over the corner button.
    pub fn corner_button_at(&self, x: f32, y: f32) -> bool {
        let pixel = Vec2::new(x, y);
        self.corner_rect()
            .is_some_and(|(min, max)| pixel.cmpge(min).all() && pixel.cmple(max).all())
    }

    /// The corner button's square, at the bottom right, if it shows.
    fn corner_rect(&self) -> Option<(Vec2, Vec2)> {
        if !self.corner_button {
            return None;
        }
        let scale = self.controller.ui_scale;
        let max = (self.extent() - Vec2::splat(6.0 * scale)).round();
        Some(((max - Vec2::splat(26.0 * scale)).round(), max))
    }

    /// Where the view's label goes: its name and a chevron, in the top left corner.
    fn label_rect(&self) -> Option<(Vec2, Vec2)> {
        if self.label.is_empty() {
            return None;
        }
        let scale = self.controller.ui_scale;
        let width = hud::text_width(&self.label.to_uppercase(), LABEL_TEXT * scale) + 28.0 * scale;
        let min = Vec2::splat(6.0 * scale).round();
        Some((min, (min + Vec2::new(width, 20.0 * scale)).round()))
    }

    pub fn pointer_up(&mut self, document: &mut Document, button: Button) -> bool {
        if self.uv.on {
            return self.uv.pointer_up(document);
        }
        let size = self.extent();
        self.controller.pointer_up(document, size, button)
    }

    /// Esc: abandons a gizmo drag or modal tool. Returns whether to redraw.
    pub fn cancel(&mut self, document: &mut Document) -> bool {
        if self.uv.on {
            return self.uv.cancel();
        }
        self.controller.cancel(document)
    }

    /// Return: confirms a modal tool. Returns whether there was one (and to redraw).
    pub fn confirm(&mut self, document: &mut Document) -> bool {
        let size = self.extent();
        self.controller.confirm(document, size)
    }

    /// The running modal tool's value, if it has one: what the viewport shows by the pointer
    /// (ADR-0049).
    pub fn tool_value(&self) -> Option<ToolValue> {
        self.controller.tool_value()
    }

    /// Typing while a modal tool runs (ADR-0049): `text` adds to what's been typed, `erase` takes
    /// back a character. Returns whether the tool took it (redraw); if not, the key is the
    /// frontend's.
    pub fn type_value(&mut self, document: &mut Document, text: &str, erase: bool) -> bool {
        let size = self.extent();
        self.controller.type_value(document, size, text, erase)
    }

    /// Starts the modal tool for command `id` (inset, so far) with the pointer at `x`, `y`.
    /// Returns whether it started; if not, run the command as usual.
    pub fn start_tool(&mut self, document: &mut Document, id: &str, x: f32, y: f32) -> bool {
        let size = self.extent();
        self.controller
            .start_tool(document, size, Vec2::new(x, y), id)
    }

    /// Wheel `steps` (one notch is 1; positive zooms in, or adds a loop cut while that tool runs).
    /// Returns whether to redraw.
    pub fn wheel(&mut self, document: &mut Document, steps: f32) -> bool {
        if self.uv.on {
            let size = self.extent();
            self.uv.wheel(size, steps);
            return true;
        }
        if !self.controller.wheel(document, steps) {
            self.controller.leave_camera();
            self.controller.camera.zoom(steps);
        }
        true
    }

    /// A trackpad's two-finger move of `dx`, `dy` pixels: pans the view (with `orbit`, Option
    /// held, turns it), or the UV editor's. While a drag, tool or flight runs it's the wheel's
    /// instead (proportional editing's radius, flying speed), `dy` a notch per 120 pixels.
    pub fn scroll(&mut self, document: &mut Document, dx: f32, dy: f32, orbit: bool) -> bool {
        let size = self.extent();
        if self.uv.on {
            self.uv.scroll(size, Vec2::new(dx, dy));
            return true;
        }
        if !self.idle() {
            return self.controller.wheel(document, dy / 120.0);
        }
        self.controller.scroll(size, Vec2::new(dx, dy), orbit);
        true
    }

    /// A trackpad pinch: `scale` is how much closer, 0.1 for 10%. During a drag or tool it's
    /// the wheel's (proportional editing's radius grows as the fingers part).
    pub fn pinch(&mut self, document: &mut Document, scale: f32) -> bool {
        let steps = (1.0 + scale).max(1e-3).ln() / 1.1f32.ln();
        if self.uv.on {
            let size = self.extent();
            self.uv.wheel(size, steps);
            return true;
        }
        if !self.idle() {
            return self.controller.wheel(document, steps);
        }
        self.controller.leave_camera();
        self.controller.camera.zoom(steps);
        true
    }

    pub fn grid_visible(&self) -> bool {
        self.grid
    }

    /// Shows or hides the ground grid; returns whether that changed.
    pub fn set_grid_visible(&mut self, visible: bool) -> bool {
        std::mem::replace(&mut self.grid, visible) != visible
    }

    /// Whether orbiting is arcball rather than turntable (ADR-0056).
    pub fn arcball(&self) -> bool {
        self.controller.arcball
    }

    /// Makes orbiting arcball (tumbling and rolling freely) or turntable (+Y up).
    pub fn set_arcball(&mut self, arcball: bool) {
        self.controller.arcball = arcball;
    }

    pub fn lighting(&self) -> Lighting {
        self.lighting
    }

    /// Sets what lights the scene; returns whether that changed.
    pub fn set_lighting(&mut self, lighting: Lighting) -> bool {
        std::mem::replace(&mut self.lighting, lighting) != lighting
    }

    /// How surfaces show: wires over them or alone, or a UV checker.
    pub fn display(&self) -> Display {
        self.display
    }

    /// Returns whether that changed (redraw if so).
    pub fn set_display(&mut self, display: Display) -> bool {
        std::mem::replace(&mut self.display, display) != display
    }

    pub fn gizmo_mode(&self) -> GizmoMode {
        self.controller.mode
    }

    /// Switches between the move, rotate and scale gizmos. Ignored mid-drag; returns whether
    /// the mode changed (and the viewport needs a redraw).
    pub fn set_gizmo_mode(&mut self, mode: GizmoMode) -> bool {
        self.controller.set_mode(mode)
    }

    /// Pixels per point, which the navigation cube and the camera preview are sized by.
    pub fn set_ui_scale(&mut self, scale: f32) -> bool {
        let scale = scale.max(0.5);
        std::mem::replace(&mut self.controller.ui_scale, scale) != scale
    }

    pub fn orthographic(&self) -> bool {
        self.controller.camera.orthographic
    }

    /// Switches between perspective and orthographic; returns whether that changed.
    pub fn set_orthographic(&mut self, orthographic: bool) -> bool {
        self.controller.leave_camera();
        std::mem::replace(&mut self.controller.camera.orthographic, orthographic) != orthographic
    }

    /// The axis the view looks along, if it does (once any turn to it has finished).
    pub fn axis_view(&self) -> Option<AxisView> {
        if self.controller.turn.is_some() || self.controller.through.is_some() {
            return None;
        }
        self.controller.camera.axis_view()
    }

    /// Looks from `view`'s side, turning there over a few frames if `animate` (keep rendering
    /// while [`animating`](Self::animating)).
    pub fn view_from(&mut self, view: AxisView, animate: bool) {
        self.controller.turn_to(view);
        if !animate {
            while self.controller.step_turn() {}
        }
    }

    /// Whether the view is turning or flying and needs more frames.
    pub fn animating(&self) -> bool {
        self.controller.turn.is_some() || self.controller.fly_moving()
    }

    /// Starts fly mode (ADR-0057). Returns whether it started (redraw).
    pub fn start_fly(&mut self) -> bool {
        self.fly_clock = None;
        !self.uv.on && self.controller.start_fly()
    }

    pub fn flying(&self) -> bool {
        self.controller.flying()
    }

    /// Whether no drag or modal tool is running: a right click then is the frontend's (its
    /// context menu), not a cancel.
    pub fn idle(&self) -> bool {
        self.controller.idle() && !self.controller.flying()
    }

    /// A fly key ([`fly_keys`]) going down or up. Returns whether flying took it (redraw).
    pub fn fly_key(&mut self, key: u8, down: bool) -> bool {
        self.controller.fly_key(key, down)
    }

    /// The pointer moving `dx`, `dy` pixels while flying: looks around. Returns whether flying
    /// took it.
    pub fn fly_look(&mut self, dx: f32, dy: f32) -> bool {
        self.controller.fly_look(dx, dy)
    }

    /// The camera node the view looks through, if any.
    pub fn looking_through(&self) -> Option<mishmesh_store::Handle<mishmesh_document::Node>> {
        self.controller.through
    }

    /// Looks through `node`'s camera, following it, until the view is navigated (`None` stops).
    pub fn look_through(
        &mut self,
        node: Option<mishmesh_store::Handle<mishmesh_document::Node>>,
    ) -> bool {
        if node.is_none() {
            let was = self.controller.through.is_some();
            self.controller.leave_camera();
            return was;
        }
        self.controller.turn = None;
        std::mem::replace(&mut self.controller.through, node) != node
    }

    /// The camera node the preview stays on, if pinned.
    pub fn pinned_camera(&self) -> Option<mishmesh_store::Handle<mishmesh_document::Node>> {
        self.controller.pinned
    }

    pub fn pin_camera(
        &mut self,
        node: Option<mishmesh_store::Handle<mishmesh_document::Node>>,
    ) -> bool {
        std::mem::replace(&mut self.controller.pinned, node) != node
    }

    /// Where the camera preview goes: the pinned camera, else the active node's, unless the view
    /// already looks through it.
    fn preview_layout(
        &self,
        document: &Document,
        size: Vec2,
    ) -> Option<(PreviewLayout, cameras::SceneCamera)> {
        self.preview.as_ref()?;
        let store = document.store();
        let node = self
            .controller
            .pinned
            .filter(|&node| cameras::camera_of(store, node).is_some())
            .or_else(|| document.selection().last().copied())
            .filter(|&node| Some(node) != self.controller.through)?;
        let camera = cameras::camera_of(store, node)?;
        let scale = self.controller.ui_scale;
        let aspect = camera.aspect(16.0 / 9.0).clamp(0.3, 4.0);
        let margin = 12.0 * scale;
        // Above the corner button, while it shows.
        let bottom = if self.corner_button {
            margin + 30.0 * scale
        } else {
            margin
        };
        let title = 20.0 * scale;
        let mut width = (size.x * 0.3)
            .clamp(150.0 * scale, 360.0 * scale)
            .min(size.x * 0.5);
        let mut height = width / aspect;
        let tallest = (size.y * 0.45 - title).max(40.0 * scale);
        if height > tallest {
            height = tallest;
            width = height * aspect;
        }
        if width < 40.0 || height < 24.0 {
            return None;
        }
        let collapsed = self.controller.preview_collapsed;
        let max = Vec2::new(size.x - margin, size.y - bottom).round();
        let mut min = (max - Vec2::new(width, height)).round();
        if collapsed {
            min.y = max.y;
        }
        let title_min = Vec2::new(min.x, min.y - title);
        let button = |from_right: f32| {
            (
                Vec2::new(max.x - title * (from_right + 1.0), title_min.y),
                Vec2::new(max.x - title * from_right, min.y),
            )
        };
        Some((
            PreviewLayout {
                node,
                image: (min, max),
                title: (title_min, Vec2::new(max.x, min.y)),
                pin: button(0.0),
                collapse: button(1.0),
                collapsed,
            },
            camera,
        ))
    }

    /// The view's name in its corner, a menu button lit while the pointer is over it, and the
    /// outline of the active view.
    fn chrome(&self, hud: &mut hud::Hud, size: Vec2) {
        let scale = self.controller.ui_scale;
        // The view's name, a menu button: lit while the pointer is over it.
        if let Some((min, max)) = self.label_rect() {
            let fill = if self.label_hot {
                [0.3, 0.3, 0.32, 0.85]
            } else {
                [0.0, 0.0, 0.0, 0.32]
            };
            hud.rounded_rect(min, max, 5.0 * scale, fill);
            let height = LABEL_TEXT * scale;
            let text = self.label.to_uppercase();
            let middle = (min.y + max.y) * 0.5;
            hud.text(
                &text,
                Vec2::new(
                    min.x + 8.0 * scale + hud::text_width(&text, height) * 0.5,
                    middle,
                ),
                height,
                [0.88, 0.88, 0.9, 1.0],
            );
            let r = 2.6 * scale;
            let at = Vec2::new(max.x - 10.0 * scale, middle);
            hud.polyline(
                &[
                    at + Vec2::new(-r, -r * 0.5),
                    at + Vec2::new(0.0, r * 0.5),
                    at + Vec2::new(r, -r * 0.5),
                ],
                (1.3 * scale).max(1.0),
                [0.75, 0.75, 0.78, 1.0],
            );
        }
        // The bottom panel's toggle, as the panel's header and the toolbar draw it: a window with
        // its bottom third filled.
        if let Some((min, max)) = self.corner_rect() {
            let fill = if self.corner_hot {
                [0.3, 0.3, 0.32, 0.85]
            } else {
                [0.0, 0.0, 0.0, 0.32]
            };
            hud.rounded_rect(min, max, 6.0 * scale, fill);
            let centre = (min + max) * 0.5;
            let half = Vec2::new(7.5, 6.0) * scale;
            let (a, b) = (centre - half, centre + half);
            let line = (1.3 * scale).max(1.0);
            let ink = [0.85, 0.85, 0.87, 1.0];
            hud.polyline(
                &[a, Vec2::new(b.x, a.y), b, Vec2::new(a.x, b.y), a],
                line,
                ink,
            );
            hud.rect(Vec2::new(a.x, b.y - half.y * 0.75), b, ink);
        }
        if let Some(color) = self.highlight {
            hud.frame(Vec2::ZERO, size, (1.5 * scale).round().max(1.0), color);
        }
    }

    /// The screen overlay: a camera view's passepartout, the camera preview's frame and the
    /// navigation cube.
    fn screen_overlay(
        &self,
        document: &Document,
        size: Vec2,
        frame: Option<(Vec2, Vec2)>,
        preview: Option<&PreviewLayout>,
    ) -> Vec<gizmo::OverlayVertex> {
        let mut hud = hud::Hud::new(size);
        let scale = self.controller.ui_scale;
        let name = |node| {
            document
                .store()
                .get(mishmesh_document::Node::NAME, node)
                .ok()
                .cloned()
                .flatten()
                .unwrap_or_else(|| "Camera".to_owned())
        };
        let label = [0.85, 0.85, 0.85, 1.0];
        // Box select's rectangle, or paint select's circle (ADR-0051).
        match self.controller.selection_region() {
            Some(edit::Region::Rect(a, b)) => {
                let (min, max) = (a.min(b), a.max(b));
                hud.rect(min, max, [1.0, 1.0, 1.0, 0.06]);
                hud.frame(min, max, scale, [0.9, 0.9, 0.9, 0.9]);
            }
            Some(edit::Region::Circle(centre, radius)) => {
                let ring: Vec<Vec2> = (0..=48)
                    .map(|i| {
                        let angle = i as f32 / 48.0 * std::f32::consts::TAU;
                        centre + Vec2::new(angle.cos(), angle.sin()) * radius
                    })
                    .collect();
                hud.polyline(&ring, 1.5 * scale, [0.9, 0.9, 0.9, 0.9]);
            }
            None => {}
        }
        // Proportional editing's radius during a gizmo drag (ADR-0054).
        if let Some((centre, radius)) = self.controller.proportional_circle(size) {
            let ring: Vec<Vec2> = (0..=64)
                .map(|i| {
                    let angle = i as f32 / 64.0 * std::f32::consts::TAU;
                    centre + Vec2::new(angle.cos(), angle.sin()) * radius
                })
                .collect();
            hud.polyline(&ring, 1.5 * scale, [0.9, 0.9, 0.9, 0.7]);
        }
        // A running tool's value, by the pointer (ADR-0049).
        if let Some(tool) = self.controller.tool_value() {
            let height = 8.0 * scale;
            let value = match &tool.typed {
                Some(typed) => format!("{typed}_"),
                None => mishmesh_runtime::units::format(tool.value, tool.kind),
            };
            let text = format!("{}  {}", tool.label, value).to_uppercase();
            let width = hud::text_width(&text, height);
            let pad = Vec2::new(6.0, 5.0) * scale;
            let corner = (self.controller.pointer_pixel() + Vec2::new(18.0, 18.0) * scale)
                .min(size - Vec2::new(width, height) - pad * 2.0)
                .max(Vec2::ZERO);
            hud.rect(
                corner,
                corner + Vec2::new(width, height) + pad * 2.0,
                [0.012, 0.012, 0.014, 0.85],
            );
            let color = if tool.valid {
                if tool.typed.is_some() {
                    [1.0, 0.75, 0.0, 1.0]
                } else {
                    label
                }
            } else {
                [1.0, 0.25, 0.2, 1.0]
            };
            hud.text(
                &text,
                corner + pad + Vec2::new(width, height) * 0.5,
                height,
                color,
            );
        }
        if let (Some((min, max)), Some(node)) = (frame, self.controller.through) {
            // Outside the camera's frame is dimmed.
            let shade = [0.0, 0.0, 0.0, 0.55];
            hud.rect(Vec2::ZERO, Vec2::new(size.x, min.y), shade);
            hud.rect(Vec2::new(0.0, max.y), size, shade);
            hud.rect(Vec2::new(0.0, min.y), Vec2::new(min.x, max.y), shade);
            hud.rect(Vec2::new(max.x, min.y), Vec2::new(size.x, max.y), shade);
            hud.frame(min, max, (1.0 * scale).max(1.0), [0.5, 0.5, 0.5, 0.9]);
            // The view's label names the camera where there is one.
            if self.label.is_empty() {
                let text = name(node).to_uppercase();
                let height = 8.0 * scale;
                let at = min
                    + Vec2::new(
                        10.0 * scale + hud::text_width(&text, height) * 0.5,
                        14.0 * scale,
                    );
                hud.text(&text, at, height, label);
            }
        }
        if let Some(preview) = preview {
            let (min, max) = preview.image;
            let (title_min, _) = preview.title;
            let border = (1.0 * scale).max(1.0);
            let dark = [0.012, 0.012, 0.014, 0.96];
            if preview.collapsed {
                hud.rect(title_min - border, max + border, dark);
            } else {
                hud.rect(
                    title_min - border,
                    Vec2::new(max.x, min.y) + Vec2::new(border, 0.0),
                    dark,
                );
                hud.frame(min - border, max + border, border, dark);
            }
            let height = 7.0 * scale;
            let text = name(preview.node).to_uppercase();
            let centre = Vec2::new(
                title_min.x + 8.0 * scale + hud::text_width(&text, height) * 0.5,
                (title_min.y + min.y) * 0.5,
            );
            hud.text(&text, centre, height, label);
            let idle = [0.45, 0.45, 0.47, 1.0];
            // A chevron: down to fold the preview away, up to unfold it.
            let (fold_min, fold_max) = preview.collapse;
            let centre = (fold_min + fold_max) * 0.5;
            let r = 3.0 * scale;
            let tip = if preview.collapsed { -r * 0.5 } else { r * 0.5 };
            hud.polyline(
                &[
                    centre + Vec2::new(-r, -tip),
                    centre + Vec2::new(0.0, tip),
                    centre + Vec2::new(r, -tip),
                ],
                (1.4 * scale).max(1.0),
                [0.7, 0.7, 0.72, 1.0],
            );
            // A pushpin: its head and needle, lit while pinned.
            let (pin_min, pin_max) = preview.pin;
            let centre = (pin_min + pin_max) * 0.5;
            let pinned = self.controller.pinned == Some(preview.node);
            let color = if pinned { [0.1, 0.4, 1.0, 1.0] } else { idle };
            let r = 3.2 * scale;
            hud.circle(centre + Vec2::new(r * 0.5, -r * 0.5), r, color);
            hud.line(
                centre + Vec2::new(-r * 0.2, r * 0.2),
                centre + Vec2::new(-r * 1.4, r * 1.4),
                (1.4 * scale).max(1.0),
                color,
            );
        }
        self.chrome(&mut hud, size);
        let cube = self.controller.nav_cube(size);
        cube.draw(&mut hud, self.controller.cube_hot);
        hud.vertices
    }

    /// Renders the document's shown scene and presents it. Returns `Ok(false)` if the frame was
    /// skipped (occluded window, timeout, outdated surface); render again on the next update.
    pub fn render(&mut self, document: &Document) -> Result<bool, Error> {
        let Some(surface) = &self.surface else {
            return Err(Error::SurfaceLost);
        };
        let (frame, suboptimal) = match surface.get_current_texture() {
            wgpu::CurrentSurfaceTexture::Success(frame) => (frame, false),
            wgpu::CurrentSurfaceTexture::Suboptimal(frame) => (frame, true),
            wgpu::CurrentSurfaceTexture::Timeout | wgpu::CurrentSurfaceTexture::Occluded => {
                return Ok(false);
            }
            wgpu::CurrentSurfaceTexture::Outdated => {
                surface.configure(&self.device, &self.config);
                return Ok(false);
            }
            wgpu::CurrentSurfaceTexture::Lost | wgpu::CurrentSurfaceTexture::Validation => {
                return Err(Error::SurfaceLost);
            }
        };
        self.draw_frame(document, &frame.texture);
        self.queue.present(frame);

        if suboptimal && let Some(surface) = &self.surface {
            surface.configure(&self.device, &self.config);
        }
        Ok(true)
    }

    /// Renders a frame as `render` presents it, offscreen, and returns its RGBA8 pixels (sRGB,
    /// rows top to bottom), for tests and for checking the viewport without a display.
    pub fn render_offscreen(&mut self, document: &Document) -> Vec<u8> {
        let (width, height) = self.size();
        let texture = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("offscreen frame"),
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: self.config.format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                | wgpu::TextureUsages::COPY_SRC
                | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        self.draw_frame(document, &texture);
        let mut pixels = readback(&self.device, &self.queue, &texture);
        // A BGRA swapchain reads back blue first.
        if matches!(
            self.config.format,
            wgpu::TextureFormat::Bgra8UnormSrgb | wgpu::TextureFormat::Bgra8Unorm
        ) {
            for pixel in pixels.chunks_mut(4) {
                pixel.swap(0, 2);
            }
        }
        pixels
    }

    /// Draws everything a frame shows into `target`, a texture of the viewport's size and format.
    fn draw_frame(&mut self, document: &Document, target: &wgpu::Texture) {
        let view = target.create_view(&wgpu::TextureViewDescriptor::default());
        let size = self.extent();
        if self.uv.on {
            let mut hud = hud::Hud::new(size);
            let frame = self
                .uv
                .draw(document, size, &mut hud, self.controller.ui_scale);
            self.chrome(&mut hud, size);
            let painter = self.uv_painter.get_or_insert_with(|| {
                uvview::Painter::new(&self.device, &self.queue, target.format())
            });
            painter.draw(
                &self.device,
                &self.queue,
                document.store(),
                self.uv.texture,
                &frame,
                &hud.vertices,
                target,
            );
            return;
        }
        self.controller.step_turn();
        // Flying keys held: as far as the time since the last frame, at most a twentieth of a
        // second's worth (after a stall), and a sixtieth on the first.
        if self.controller.fly_moving() {
            let now = std::time::Instant::now();
            let seconds = self
                .fly_clock
                .map_or(1.0 / 60.0, |last| (now - last).as_secs_f32().min(0.05));
            self.fly_clock = Some(now);
            self.controller.fly_step(seconds);
        } else {
            self.fly_clock = None;
        }
        // Looking through a camera: the view follows it (its animation, edits to it).
        let mut camera_frame = None;
        if let Some(node) = self.controller.through {
            match cameras::camera_of(document.store(), node) {
                Some(camera) => {
                    let (lens, min, max) =
                        cameras::lens(&camera, size, self.controller.camera.distance);
                    self.controller.camera = lens;
                    camera_frame = Some((min, max));
                }
                None => self.controller.leave_camera(),
            }
        }
        let preview = self.preview_layout(document, size);
        self.controller.preview = preview.as_ref().map(|(layout, _)| layout.clone());
        let screen = self.screen_overlay(
            document,
            size,
            camera_frame,
            preview.as_ref().map(|(layout, _)| layout),
        );
        // In edit mode the edited mesh shows its elements instead of a selection highlight; with
        // a brush, just itself (and its weights, painting them).
        let brush = mishmesh_runtime::brush::mode(document.store());
        let painting = document
            .edit_mode()
            .filter(|_| brush == mishmesh_runtime::brush::BrushMode::Weights)
            .map(|state| {
                (
                    state.node,
                    mishmesh_runtime::brush::state(document.store()).joint,
                )
            });
        let edit = document
            .edit_mode()
            .filter(|_| brush == mishmesh_runtime::brush::BrushMode::None)
            .and_then(|state| {
                Some(edit::EditOverlay {
                    editable: document.editable()?,
                    world: scene::world_matrix(document.store(), state.node),
                    domain: state.domain,
                })
            });
        // While an object is dragged over the view, the node it would land on is highlighted
        // in place of the selection.
        let selection = if let Some(target) = self.drop_target {
            vec![target]
        } else if document.edit_mode().is_some() {
            Vec::new()
        } else {
            document.selection()
        };
        // Lights first, so the gizmo draws over them; a running tool draws its own overlay in
        // place of the gizmo.
        let mut overlay = Vec::new();
        let screen_view = gizmo::View::new(&self.controller.camera, size);
        lights::overlay(
            &lights::scene_lights(document.store()),
            &screen_view,
            &document.selection(),
            &mut overlay,
        );
        let mut scene_cameras = cameras::scene_cameras(document.store());
        scene_cameras.retain(|camera| Some(camera.node) != self.controller.through);
        cameras::overlay(
            &scene_cameras,
            &screen_view,
            &document.selection(),
            &mut overlay,
        );
        // The selected nodes' colliders and triggers (ADR-0029).
        colliders::overlay(
            document.store(),
            &screen_view,
            &document.selection(),
            &mut overlay,
        );
        // A brush: its ring under the pointer.
        if brush != mishmesh_runtime::brush::BrushMode::None
            && let Some(hover) = self.controller.brush_hover
        {
            brushes::overlay(hover, &screen_view, &mut overlay);
        }
        // Edit mode on a light or a camera: its value handles.
        if let Some(node) = mishmesh_runtime::edit::value_edit(document.store()) {
            handles::overlay(
                document.store(),
                node,
                &screen_view,
                self.controller.value_hot,
                &mut overlay,
            );
        }
        overlay.extend(
            self.controller
                .tool_overlay(document, size)
                .unwrap_or_else(|| {
                    self.controller
                        .gizmo(document, size)
                        .map(|gizmo| gizmo.geometry(self.controller.hot))
                        .unwrap_or_default()
                }),
        );
        self.renderer.draw(
            document.store(),
            &self.controller.camera,
            &view,
            (self.config.width, self.config.height),
            &Overlays {
                selection: &selection,
                gizmo: &overlay,
                screen: &screen,
                grid: self.grid && self.controller.through.is_none(),
                edit: edit.as_ref(),
                lighting: self.lighting,
                display: self.display,
                weights: painting,
            },
        );
        if let (Some((layout, camera)), Some(preview_target)) = (preview, self.preview.as_mut()) {
            draw_preview(
                preview_target,
                &self.device,
                &self.queue,
                document,
                &camera,
                &layout,
                target,
                self.lighting,
            );
        }
    }
}
