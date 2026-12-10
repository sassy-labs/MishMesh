//! The UV editor (ADR-0023): a viewport showing a mesh's UV set over a texture, in UV space.
//!
//! The view shows the edited mesh, or else the active node's: its polygon form, or the form its
//! primitives would promote to, so a mesh needn't be edited to show its UVs. UV (0, 0) is the
//! texture's top left corner, as glTF has it, and V grows downwards on screen. Clicking selects
//! an island (Shift adds or removes one), dragging moves the selected islands (`uv.translate`,
//! one undo step; Esc cancels), dragging empty space or with the middle button pans, and the
//! wheel zooms around the pointer.

use std::sync::Arc;

use glam::Vec2;
use mishmesh_document::{EditableMesh, Image, Mesh, Node, Texture};
use mishmesh_mesh::polygon::uv;
use mishmesh_runtime::{Document, pack};
use mishmesh_store::{Handle, Read};
use serde_json::json;

use crate::hud::{Color, Hud};
use crate::{Button, Modifiers};

/// How far the pointer moves before a press on an island becomes a drag, in pixels.
const DRAG_SLOP: f32 = 3.0;

const EDGE: Color = [0.82, 0.82, 0.84, 0.55];
const SELECTED_EDGE: Color = [1.0, 0.22, 0.0, 1.0];
const SELECTED_FILL: Color = [1.0, 0.2, 0.0, 0.3];

/// The mesh shown and its islands, kept until the mesh changes.
struct Shown {
    mesh: Handle<Mesh>,
    /// What the form was made from: the stored polygon form, or the primitives' data.
    key: Vec<usize>,
    form: Arc<EditableMesh>,
    set: u32,
    islands: Vec<Vec<u32>>,
    /// Each face's island, by face id.
    island_of: Vec<u32>,
}

#[derive(Clone, Debug, Default)]
enum Gesture {
    #[default]
    Idle,
    Pan {
        last: Vec2,
    },
    /// A press on an island: a drag moves the selected islands. The view draws them moved by
    /// `offset` (UV units, before snapping) until the release writes the move.
    Move {
        start: Vec2,
        last: Vec2,
        mesh: Handle<Mesh>,
        began: bool,
        offset: Vec2,
    },
}

/// A viewport's UV editor state.
#[derive(Default)]
pub(crate) struct UvView {
    pub on: bool,
    pub set: u32,
    pub texture: Option<Handle<Texture>>,
    /// The UV at the view's centre, and pixels per UV unit (0 until first fitted).
    centre: Vec2,
    zoom: f32,
    /// Selected faces (whole islands), ascending, of `selected_mesh`.
    selected: Vec<u32>,
    selected_mesh: Option<Handle<Mesh>>,
    gesture: Gesture,
    pointer: Vec2,
    /// Shift: drags move a tenth as far; Ctrl: moves snap to the grid's step.
    pub modifiers: Modifiers,
    shown: Option<Shown>,
    /// The next refresh keeps the islands: our own move only moved them.
    keep_islands: bool,
    /// Bumped whenever the selection changes, to rebuild the unselected edges.
    selection_generation: u64,
    /// The unselected faces' edges in UV space, two points a line, and what they were made
    /// from (form, set, selection) and a generation number for the painter.
    wire: Arc<Vec<[f32; 2]>>,
    wire_key: Option<(Vec<usize>, u32, u64)>,
    wire_generation: u64,
}

/// What the painter draws of a UV view besides the screen overlay.
pub(crate) struct UvFrame {
    /// Where the texture goes, in pixels.
    pub square: (Vec2, Vec2),
    /// The unselected edges in UV space, their generation, and UV to clip space (scale and
    /// offset, x then y).
    pub wire: (u64, Arc<Vec<[f32; 2]>>),
    pub transform: [f32; 4],
}

/// The grid step snapping uses at `zoom` pixels per UV unit: a power of ten at least 16 pixels
/// across.
fn snap_step(zoom: f32) -> f32 {
    10f32.powf((16.0 / zoom.max(1e-6)).log10().ceil())
}

/// The mesh the UV editor shows: the edited one, else the active node's.
pub(crate) fn shown_mesh(document: &Document) -> Option<Handle<Mesh>> {
    if let Some(state) = document.edit_mode() {
        return Some(state.mesh);
    }
    let node: Handle<Node> = *document.selection().last()?;
    document
        .store()
        .get(Node::MESH, node)
        .ok()
        .copied()
        .flatten()
}

impl UvView {
    /// Fits the unit square.
    pub fn reset(&mut self, size: Vec2) {
        self.fit(size);
    }

    fn fit(&mut self, size: Vec2) {
        self.centre = Vec2::splat(0.5);
        self.zoom = size.x.min(size.y) * 0.85;
    }

    fn to_screen(&self, size: Vec2, uv: [f32; 2]) -> Vec2 {
        size * 0.5 + (Vec2::from(uv) - self.centre) * self.zoom
    }

    fn to_uv(&self, size: Vec2, pixel: Vec2) -> Vec2 {
        self.centre + (pixel - size * 0.5) / self.zoom
    }

    /// Brings the shown mesh up to date with the document; during a drag the islands are kept,
    /// since moving them doesn't change them.
    fn refresh(&mut self, document: &Document) {
        let Some(mesh) = shown_mesh(document) else {
            self.shown = None;
            return;
        };
        let read = document.store();
        let (key, form) = match mishmesh_runtime::edit::editable(read, mesh) {
            Some(form) => (vec![Arc::as_ptr(&form) as usize], Some(form)),
            None => {
                let key: Vec<usize> = read
                    .rows_by_ordered(
                        mishmesh_document::Primitive::MESH,
                        mesh,
                        mishmesh_document::Primitive::ORDER,
                    )
                    .into_iter()
                    .filter_map(|p| read.get(mishmesh_document::Primitive::ATTRIBUTES, p).ok())
                    .flat_map(|attributes| {
                        attributes
                            .iter()
                            .map(|(_, data)| Arc::as_ptr(data) as usize)
                            .collect::<Vec<_>>()
                    })
                    .collect();
                (key, None)
            }
        };
        if let Some(shown) = &self.shown
            && shown.mesh == mesh
            && shown.key == key
            && shown.set == self.set
        {
            return;
        }
        let form = match form {
            Some(form) => form,
            None => match mishmesh_document::promoted_form(read, mesh) {
                Ok(Some((form, _))) => Arc::new(form),
                _ => {
                    self.shown = None;
                    return;
                }
            },
        };
        let keep = std::mem::take(&mut self.keep_islands);
        let (islands, island_of) = match self.shown.take() {
            Some(shown) if keep && shown.mesh == mesh && shown.set == self.set => {
                (shown.islands, shown.island_of)
            }
            _ => {
                let islands = uv::islands(&form.form, &uv::set_name(self.set));
                let mut island_of =
                    vec![u32::MAX; form.form.faces().max().map_or(0, |f| f as usize + 1)];
                for (i, island) in islands.iter().enumerate() {
                    for &face in island {
                        island_of[face as usize] = i as u32;
                    }
                }
                (islands, island_of)
            }
        };
        if self.selected_mesh != Some(mesh) {
            self.selected.clear();
            self.selected_mesh = Some(mesh);
            self.selection_generation += 1;
        }
        self.shown = Some(Shown {
            mesh,
            key,
            form,
            set: self.set,
            islands,
            island_of,
        });
    }

    /// The island whose faces contain `pixel`, if any.
    fn island_at(&self, size: Vec2, pixel: Vec2) -> Option<usize> {
        let shown = self.shown.as_ref()?;
        let form = &shown.form.form;
        let attribute = form.attribute(&uv::set_name(shown.set))?;
        let point = self.to_uv(size, pixel);
        form.faces()
            .find(|&face| {
                let corners: Vec<Vec2> = form
                    .face_corners(face)
                    .map(|c| Vec2::from(uv::corner_uv(form, attribute, c)))
                    .collect();
                inside(&corners, point)
            })
            .and_then(|face| shown.island_of.get(face as usize).copied())
            .filter(|&i| i != u32::MAX)
            .map(|i| i as usize)
    }

    pub fn pointer_down(
        &mut self,
        document: &mut Document,
        size: Vec2,
        pixel: Vec2,
        button: Button,
        modifiers: Modifiers,
    ) -> bool {
        self.refresh(document);
        self.pointer = pixel;
        let before = self.selected.len();
        let changed = self.press(size, pixel, button, modifiers);
        if changed || self.selected.len() != before {
            self.selection_generation += 1;
        }
        changed
    }

    fn press(&mut self, size: Vec2, pixel: Vec2, button: Button, modifiers: Modifiers) -> bool {
        match button {
            Button::Left => {
                let Some(island) = self.island_at(size, pixel) else {
                    if !modifiers.shift {
                        self.selected.clear();
                    }
                    self.gesture = Gesture::Pan { last: pixel };
                    return true;
                };
                let shown = self.shown.as_ref().expect("an island was hit");
                let faces = &shown.islands[island];
                let selected = self.selected.binary_search(&faces[0]).is_ok();
                if modifiers.shift && selected {
                    self.selected.retain(|f| faces.binary_search(f).is_err());
                    self.gesture = Gesture::Idle;
                    return true;
                }
                if !selected {
                    if !modifiers.shift {
                        self.selected.clear();
                    }
                    self.selected.extend_from_slice(faces);
                    self.selected.sort_unstable();
                }
                self.gesture = Gesture::Move {
                    start: pixel,
                    last: pixel,
                    mesh: shown.mesh,
                    began: false,
                    offset: Vec2::ZERO,
                };
                true
            }
            Button::Middle => {
                self.gesture = Gesture::Pan { last: pixel };
                false
            }
            Button::Right => false,
        }
    }

    /// A trackpad's two-finger move: the view slides with the fingers.
    pub fn scroll(&mut self, size: Vec2, delta: Vec2) {
        if self.zoom <= 0.0 {
            self.fit(size);
        }
        self.centre -= delta / self.zoom.max(1e-6);
    }

    pub fn pointer_move(&mut self, pixel: Vec2) -> bool {
        self.pointer = pixel;
        let precise = if self.modifiers.shift { 0.1 } else { 1.0 };
        match &mut self.gesture {
            Gesture::Idle => false,
            Gesture::Pan { last } => {
                let delta = pixel - *last;
                *last = pixel;
                self.centre -= delta / self.zoom.max(1e-6);
                true
            }
            Gesture::Move {
                start,
                last,
                began,
                offset,
                ..
            } => {
                if !*began {
                    if pixel.distance(*start) <= DRAG_SLOP {
                        return false;
                    }
                    *began = true;
                }
                *offset += (pixel - *last) / self.zoom.max(1e-6) * precise;
                *last = pixel;
                true
            }
        }
    }

    /// How far the selected islands are being moved, snapped while Ctrl is held.
    fn moving(&self) -> Vec2 {
        match self.gesture {
            Gesture::Move {
                offset,
                began: true,
                ..
            } if self.modifiers.ctrl => {
                let step = snap_step(self.zoom);
                (offset / step).round() * step
            }
            Gesture::Move {
                offset,
                began: true,
                ..
            } => offset,
            _ => Vec2::ZERO,
        }
    }

    /// A drag's release writes the move (`uv.translate`, one undo step).
    pub fn pointer_up(&mut self, document: &mut Document) -> bool {
        let offset = self.moving();
        match std::mem::take(&mut self.gesture) {
            Gesture::Move {
                began: true, mesh, ..
            } => {
                if offset != Vec2::ZERO {
                    let args = json!({
                        "mesh": pack(mesh),
                        "set": self.set,
                        "faces": self.selected,
                        "offset": [offset.x, offset.y],
                    });
                    // Moving islands doesn't change them; a failure (the mesh went) changes nothing.
                    self.keep_islands = document.run("uv.translate", &args).is_ok();
                }
                true
            }
            _ => false,
        }
    }

    /// Esc: drops a drag's move. Returns whether there was one.
    pub fn cancel(&mut self) -> bool {
        matches!(
            std::mem::take(&mut self.gesture),
            Gesture::Move { began: true, .. }
        )
    }

    /// Zooms around the pointer, 10% a notch.
    pub fn wheel(&mut self, size: Vec2, steps: f32) {
        if self.zoom <= 0.0 {
            self.fit(size);
        }
        let under = self.to_uv(size, self.pointer);
        self.zoom = (self.zoom * 1.1f32.powf(steps)).clamp(8.0, 1e6);
        // The UV under the pointer stays there.
        self.centre = under - (self.pointer - size * 0.5) / self.zoom;
    }

    /// Fits the selected islands, or else the unit square.
    pub fn frame(&mut self, document: &Document, size: Vec2, selection: bool) {
        self.refresh(document);
        self.fit(size);
        if !selection || self.selected.is_empty() {
            return;
        }
        let Some(shown) = &self.shown else {
            return;
        };
        let Some(attribute) = shown.form.form.attribute(&uv::set_name(shown.set)) else {
            return;
        };
        let faces: Vec<u32> = self
            .selected
            .iter()
            .copied()
            .filter(|&f| shown.form.form.is_face(f))
            .collect();
        let (min, max) = uv::bounds(&shown.form.form, attribute, &faces);
        let extent = Vec2::from(max) - Vec2::from(min);
        if extent.is_finite() {
            self.centre = (Vec2::from(min) + Vec2::from(max)) * 0.5;
            self.zoom = (size / extent.max(Vec2::splat(1e-4))).min_element() * 0.85;
        }
    }

    pub fn selected_faces(&self) -> &[u32] {
        &self.selected
    }

    /// The view's drawing: the unit square and its grid, the UV edges and the selected islands.
    /// Returns where the texture goes (pixels, min and max corners).
    pub fn draw(&mut self, document: &Document, size: Vec2, hud: &mut Hud, scale: f32) -> UvFrame {
        if self.zoom <= 0.0 {
            self.fit(size);
        }
        self.refresh(document);
        self.update_wire();
        let square = (
            self.to_screen(size, [0.0, 0.0]),
            self.to_screen(size, [1.0, 1.0]),
        );
        let x = 2.0 * self.zoom / size.x;
        let y = -2.0 * self.zoom / size.y;
        let frame = UvFrame {
            square,
            wire: (self.wire_generation, self.wire.clone()),
            transform: [x, y, -self.centre.x * x, -self.centre.y * y],
        };
        let hairline = scale.max(1.0);
        // The grid in tenths, faint beyond the square.
        for i in 1..10 {
            let t = i as f32 / 10.0;
            let grid = [1.0, 1.0, 1.0, 0.07];
            hud.line(
                self.to_screen(size, [t, 0.0]),
                self.to_screen(size, [t, 1.0]),
                hairline,
                grid,
            );
            hud.line(
                self.to_screen(size, [0.0, t]),
                self.to_screen(size, [1.0, t]),
                hairline,
                grid,
            );
        }
        let border = [1.0, 1.0, 1.0, 0.35];
        let (a, b) = square;
        hud.polyline(
            &[a, Vec2::new(b.x, a.y), b, Vec2::new(a.x, b.y), a],
            hairline,
            border,
        );

        let Some(shown) = &self.shown else {
            hud.text(
                "SELECT A MESH TO SEE ITS UVS",
                size * 0.5,
                9.0 * scale,
                [0.85, 0.85, 0.87, 0.9],
            );
            return frame;
        };
        let form = &shown.form.form;
        let Some(attribute) = form.attribute(&uv::set_name(shown.set)) else {
            hud.text(
                "THIS MESH HAS NO SUCH UV SET",
                size * 0.5,
                9.0 * scale,
                [0.85, 0.85, 0.87, 0.9],
            );
            return frame;
        };
        // The selected islands, filled and outlined, drawn moved while they're dragged and over
        // islands sharing their UV space (mirrored halves do).
        let offset = self.moving();
        let corners_of = |face: u32| -> Vec<Vec2> {
            form.face_corners(face)
                .map(|c| {
                    self.to_screen(
                        size,
                        (Vec2::from(uv::corner_uv(form, attribute, c)) + offset).into(),
                    )
                })
                .collect()
        };
        for &face in self.selected.iter().filter(|&&f| form.is_face(f)) {
            hud.polygon(&corners_of(face), SELECTED_FILL);
        }
        for &face in self.selected.iter().filter(|&&f| form.is_face(f)) {
            let mut corners = corners_of(face);
            if let Some(&first) = corners.first() {
                corners.push(first);
            }
            hud.polyline(&corners, hairline, SELECTED_EDGE);
        }
        frame
    }

    /// Rebuilds the unselected faces' edges when the form, set or selection changed.
    fn update_wire(&mut self) {
        let Some(shown) = &self.shown else {
            if self.wire_key.take().is_some() {
                self.wire = Arc::new(Vec::new());
                self.wire_generation += 1;
            }
            return;
        };
        let key = (shown.key.clone(), shown.set, self.selection_generation);
        if self.wire_key.as_ref() == Some(&key) {
            return;
        }
        let form = &shown.form.form;
        let mut lines = Vec::new();
        if let Some(attribute) = form.attribute(&uv::set_name(shown.set)) {
            for face in form
                .faces()
                .filter(|f| self.selected.binary_search(f).is_err())
            {
                let corners: Vec<[f32; 2]> = form
                    .face_corners(face)
                    .map(|c| uv::corner_uv(form, attribute, c))
                    .collect();
                for i in 0..corners.len() {
                    lines.push(corners[i]);
                    lines.push(corners[(i + 1) % corners.len()]);
                }
            }
        }
        self.wire = Arc::new(lines);
        self.wire_key = Some(key);
        self.wire_generation += 1;
    }
}

/// Whether `point` is inside the polygon `corners` (any shape), by crossings.
fn inside(corners: &[Vec2], point: Vec2) -> bool {
    let mut crossings = false;
    for i in 0..corners.len() {
        let (a, b) = (corners[i], corners[(i + 1) % corners.len()]);
        if (a.y > point.y) != (b.y > point.y) {
            let x = a.x + (point.y - a.y) / (b.y - a.y) * (b.x - a.x);
            if point.x < x {
                crossings = !crossings;
            }
        }
    }
    crossings
}

/// The texture the UV editor shows, decoded, its key the image data it came from.
fn picture(read: &impl Read, texture: Handle<Texture>) -> Option<(usize, Arc<Vec<u8>>)> {
    let row = read.get_row::<Texture>(texture).ok()?;
    let image = mishmesh_document::texture_image(read, &row, texture)?;
    let data = read.get(Image::DATA, image).ok()?.clone();
    Some((Arc::as_ptr(&data) as usize, data))
}

/// Draws the UV editor: its texture (or a checkerboard), then the screen overlay, 4× multisampled.
pub(crate) struct Painter {
    image_pipeline: wgpu::RenderPipeline,
    line_pipeline: wgpu::RenderPipeline,
    layout: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
    quad: wgpu::Buffer,
    mips: crate::mipmap::MipGenerator,
    /// The texture shown: the image data it came from, and its bind group.
    picture: Option<(usize, wgpu::BindGroup)>,
    blank: wgpu::BindGroup,
    lines: Option<wgpu::Buffer>,
    multisampled: Option<wgpu::Texture>,
    wire_pipeline: wgpu::RenderPipeline,
    wire_uniform: wgpu::Buffer,
    wire_group: wgpu::BindGroup,
    /// The UV edges uploaded, by generation, and how many points.
    wire: Option<(u64, wgpu::Buffer, u32)>,
}

const SAMPLES: u32 = 4;

impl Painter {
    pub fn new(device: &wgpu::Device, queue: &wgpu::Queue, format: wgpu::TextureFormat) -> Self {
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("uv picture"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::VERTEX,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });
        let multisample = wgpu::MultisampleState {
            count: SAMPLES,
            ..Default::default()
        };
        let image_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("uv picture"),
            source: wgpu::ShaderSource::Wgsl(include_str!("uv.wgsl").into()),
        });
        let image_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("uv picture"),
            bind_group_layouts: &[Some(&layout)],
            ..Default::default()
        });
        let image_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("uv picture"),
            layout: Some(&image_layout),
            vertex: wgpu::VertexState {
                module: &image_shader,
                entry_point: Some("vs_main"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            fragment: Some(wgpu::FragmentState {
                module: &image_shader,
                entry_point: Some("fs_main"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format,
                    blend: None,
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleStrip,
                ..Default::default()
            },
            depth_stencil: None,
            multisample,
            multiview_mask: None,
            cache: None,
        });
        let line_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("uv lines"),
            source: wgpu::ShaderSource::Wgsl(include_str!("overlay.wgsl").into()),
        });
        let attributes = wgpu::vertex_attr_array![0 => Float32x3, 1 => Float32x4];
        let line_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("uv lines"),
            layout: None,
            vertex: wgpu::VertexState {
                module: &line_shader,
                entry_point: Some("vs_screen"),
                compilation_options: Default::default(),
                buffers: &[Some(wgpu::VertexBufferLayout {
                    array_stride: size_of::<crate::gizmo::OverlayVertex>() as u64,
                    step_mode: wgpu::VertexStepMode::Vertex,
                    attributes: &attributes,
                })],
            },
            fragment: Some(wgpu::FragmentState {
                module: &line_shader,
                entry_point: Some("fs_main"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format,
                    blend: Some(wgpu::BlendState::ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample,
            multiview_mask: None,
            cache: None,
        });
        let wire_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("uv wire"),
            layout: None,
            vertex: wgpu::VertexState {
                module: &image_shader,
                entry_point: Some("vs_wire"),
                compilation_options: Default::default(),
                buffers: &[Some(wgpu::VertexBufferLayout {
                    array_stride: 8,
                    step_mode: wgpu::VertexStepMode::Vertex,
                    attributes: &wgpu::vertex_attr_array![0 => Float32x2],
                })],
            },
            fragment: Some(wgpu::FragmentState {
                module: &image_shader,
                entry_point: Some("fs_wire"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format,
                    blend: Some(wgpu::BlendState::ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::LineList,
                ..Default::default()
            },
            depth_stencil: None,
            multisample,
            multiview_mask: None,
            cache: None,
        });
        let wire_uniform = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("uv wire"),
            size: 32,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let wire_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("uv wire"),
            layout: &wire_pipeline.get_bind_group_layout(0),
            entries: &[wgpu::BindGroupEntry {
                binding: 3,
                resource: wire_uniform.as_entire_binding(),
            }],
        });
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("uv picture"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Linear,
            ..Default::default()
        });
        let quad = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("uv quad"),
            size: 16,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        // A transparent texel: the shader's checkerboard shows through.
        let blank_texture = Self::upload(device, queue, None, &image::RgbaImage::new(1, 1));
        let blank = Self::bind_group(device, &layout, &quad, &blank_texture, &sampler);
        Self {
            image_pipeline,
            line_pipeline,
            layout,
            sampler,
            quad,
            mips: crate::mipmap::MipGenerator::new(device),
            picture: None,
            blank,
            lines: None,
            multisampled: None,
            wire_pipeline,
            wire_uniform,
            wire_group,
            wire: None,
        }
    }

    fn upload(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        mips: Option<&mut crate::mipmap::MipGenerator>,
        image: &image::RgbaImage,
    ) -> wgpu::Texture {
        let (width, height) = image.dimensions();
        let size = wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        };
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("uv picture"),
            size,
            mip_level_count: if mips.is_some() {
                crate::mipmap::level_count(width, height)
            } else {
                1
            },
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8UnormSrgb,
            usage: wgpu::TextureUsages::TEXTURE_BINDING
                | wgpu::TextureUsages::COPY_DST
                | wgpu::TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
        });
        queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &texture,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            image.as_raw(),
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(width * 4),
                rows_per_image: Some(height),
            },
            size,
        );
        if let Some(mips) = mips {
            mips.generate(device, queue, &texture);
        }
        texture
    }

    fn bind_group(
        device: &wgpu::Device,
        layout: &wgpu::BindGroupLayout,
        quad: &wgpu::Buffer,
        texture: &wgpu::Texture,
        sampler: &wgpu::Sampler,
    ) -> wgpu::BindGroup {
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("uv picture"),
            layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: quad.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(&view),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::Sampler(sampler),
                },
            ],
        })
    }

    /// Draws `texture` (or a checkerboard) over the square `min`..`max` (pixels) and then
    /// `overlay` (screen triangles) into `target`, cleared first.
    #[allow(clippy::too_many_arguments)]
    pub fn draw(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        read: &impl Read,
        texture: Option<Handle<Texture>>,
        frame: &UvFrame,
        overlay: &[crate::gizmo::OverlayVertex],
        target: &wgpu::Texture,
    ) {
        let (min, max) = frame.square;
        // The edges, uploaded again only when they change.
        let (generation, points) = &frame.wire;
        if self.wire.as_ref().is_none_or(|(g, _, _)| g != generation) {
            self.wire = (!points.is_empty()).then(|| {
                let buffer = device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("uv wire"),
                    size: (points.len() * 8) as u64,
                    usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                });
                queue.write_buffer(&buffer, 0, bytemuck::cast_slice(points.as_slice()));
                (*generation, buffer, points.len() as u32)
            });
        }
        let [r, g, b, a] = EDGE;
        let uniform: [f32; 8] = [
            frame.transform[0],
            frame.transform[1],
            frame.transform[2],
            frame.transform[3],
            r,
            g,
            b,
            a,
        ];
        queue.write_buffer(&self.wire_uniform, 0, bytemuck::cast_slice(&uniform));
        let (width, height) = (target.width(), target.height());
        // The picture, decoded and uploaded once per image.
        let picture = texture.and_then(|t| picture(read, t));
        match (&picture, &self.picture) {
            (Some((key, _)), Some((shown, _))) if key == shown => {}
            (Some((key, data)), _) => {
                self.picture = image::load_from_memory(data).ok().map(|decoded| {
                    let texture =
                        Self::upload(device, queue, Some(&mut self.mips), &decoded.to_rgba8());
                    (
                        *key,
                        Self::bind_group(device, &self.layout, &self.quad, &texture, &self.sampler),
                    )
                });
            }
            (None, _) => self.picture = None,
        }
        let size = Vec2::new(width as f32, height as f32);
        let ndc = |p: Vec2| Vec2::new(p.x / size.x * 2.0 - 1.0, 1.0 - p.y / size.y * 2.0);
        let (a, b) = (ndc(min), ndc(max));
        queue.write_buffer(&self.quad, 0, bytemuck::cast_slice(&[a.x, a.y, b.x, b.y]));
        let bytes = bytemuck::cast_slice::<_, u8>(overlay);
        if self
            .lines
            .as_ref()
            .is_none_or(|b| b.size() < bytes.len() as u64)
        {
            self.lines = Some(device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("uv lines"),
                size: (bytes.len() as u64).next_power_of_two().max(1024),
                usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            }));
        }
        let lines = self.lines.as_ref().expect("made above");
        queue.write_buffer(lines, 0, bytes);
        if self.multisampled.as_ref().is_none_or(|t| {
            t.width() != width || t.height() != height || t.format() != target.format()
        }) {
            self.multisampled = Some(device.create_texture(&wgpu::TextureDescriptor {
                label: Some("uv multisampled"),
                size: wgpu::Extent3d {
                    width,
                    height,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: SAMPLES,
                dimension: wgpu::TextureDimension::D2,
                format: target.format(),
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
                view_formats: &[],
            }));
        }
        let multisampled = self
            .multisampled
            .as_ref()
            .expect("made above")
            .create_view(&wgpu::TextureViewDescriptor::default());
        let resolve = target.create_view(&wgpu::TextureViewDescriptor::default());
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("uv editor"),
        });
        {
            let [r, g, b, _] = crate::renderer::BACKGROUND_SRGB.map(|c| f64::from(c) / 255.0);
            let linear = |c: f64| {
                if c <= 0.04045 {
                    c / 12.92
                } else {
                    ((c + 0.055) / 1.055).powf(2.4)
                }
            };
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("uv editor"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &multisampled,
                    depth_slice: None,
                    resolve_target: Some(&resolve),
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color {
                            r: linear(r),
                            g: linear(g),
                            b: linear(b),
                            a: 1.0,
                        }),
                        store: wgpu::StoreOp::Discard,
                    },
                })],
                ..Default::default()
            });
            pass.set_pipeline(&self.image_pipeline);
            pass.set_bind_group(
                0,
                self.picture
                    .as_ref()
                    .map_or(&self.blank, |(_, group)| group),
                &[],
            );
            pass.draw(0..4, 0..1);
            if let Some((_, buffer, count)) = &self.wire {
                pass.set_pipeline(&self.wire_pipeline);
                pass.set_bind_group(0, &self.wire_group, &[]);
                pass.set_vertex_buffer(0, buffer.slice(..));
                pass.draw(0..*count, 0..1);
            }
            if !overlay.is_empty() {
                pass.set_pipeline(&self.line_pipeline);
                pass.set_vertex_buffer(0, lines.slice(..bytes.len() as u64));
                pass.draw(0..overlay.len() as u32, 0..1);
            }
        }
        queue.submit([encoder.finish()]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn points_inside_any_polygon() {
        // An L shape: the notch is outside.
        let l = [
            Vec2::new(0.0, 0.0),
            Vec2::new(2.0, 0.0),
            Vec2::new(2.0, 1.0),
            Vec2::new(1.0, 1.0),
            Vec2::new(1.0, 2.0),
            Vec2::new(0.0, 2.0),
        ];
        assert!(inside(&l, Vec2::new(0.5, 1.5)));
        assert!(!inside(&l, Vec2::new(1.5, 1.5)));
    }

    #[test]
    fn zooming_keeps_the_uv_under_the_pointer() {
        let size = Vec2::new(400.0, 300.0);
        let mut view = UvView::default();
        view.fit(size);
        view.pointer = Vec2::new(100.0, 50.0);
        let before = view.to_uv(size, view.pointer);
        view.wheel(size, 3.0);
        assert!(view.to_uv(size, view.pointer).distance(before) < 1e-5);
    }
}
