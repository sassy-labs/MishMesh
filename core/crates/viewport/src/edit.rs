//! Drawing edit mode: the edited mesh's points (in point select mode), edges and selected faces
//! over the shaded scene.
//!
//! Points and edges are pulled in the vertex shader from storage buffers that mirror the polygon
//! form's columns slot for slot (`edit.wgsl`). The mirror remembers which chunk `Arc`s it uploaded
//! and writes only the chunks that changed, so dragging a few points re-uploads a chunk of
//! positions, not the mesh. Selected faces are triangulated on the CPU when the form changes.

use std::sync::Arc;

use bytemuck::{Pod, Zeroable};
use glam::Mat4;
use mishmesh_document::EditableMesh;
use mishmesh_mesh::polygon::{Chunked, PolygonMesh, SelectDomain, triangulate};

use crate::renderer::{DEPTH_FORMAT, SAMPLES};

/// What edit mode draws: the edited mesh, where its node is, and which elements clicks select.
#[derive(Clone)]
pub(crate) struct EditOverlay {
    pub editable: Arc<EditableMesh>,
    pub world: Mat4,
    pub domain: SelectDomain,
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct EditUniform {
    world: [[f32; 4]; 4],
    /// Viewport width and height, point size, line width (pixels).
    params: [f32; 4],
    /// Unselected edges' and points' colour (linear): light over wireframe shading's dark
    /// background, black over shaded surfaces.
    unselected: [f32; 4],
}

/// Elements per mirrored chunk; must match the polygon form's.
const CHUNK: usize = 4096;
const POINT_SIZE: f32 = 6.0;
const LINE_WIDTH: f32 = 1.5;

/// A storage buffer mirroring chunked columns. `keys` holds, per chunk, the `Arc`s it was
/// uploaded from: an unchanged chunk is the same `Arc`.
struct Mirror {
    label: &'static str,
    buffer: wgpu::Buffer,
    /// Bytes per element.
    stride: usize,
    capacity: usize,
    keys: Vec<Vec<usize>>,
    _keep: Vec<Vec<Arc<dyn std::any::Any + Send + Sync>>>,
}

impl Mirror {
    fn new(device: &wgpu::Device, label: &'static str, stride: usize) -> Self {
        Self {
            label,
            buffer: Self::buffer(device, label, stride * CHUNK),
            stride,
            capacity: CHUNK,
            keys: Vec::new(),
            _keep: Vec::new(),
        }
    }

    fn buffer(device: &wgpu::Device, label: &str, size: usize) -> wgpu::Buffer {
        device.create_buffer(&wgpu::BufferDescriptor {
            label: Some(label),
            size: size as u64,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        })
    }

    /// Makes room for `chunks` chunks. Returns true if the buffer was replaced (so bind groups
    /// must be rebuilt and every chunk uploaded again).
    fn reserve(&mut self, device: &wgpu::Device, chunks: usize) -> bool {
        let elements = chunks.max(1) * CHUNK;
        if elements <= self.capacity {
            return false;
        }
        self.capacity = elements.next_power_of_two();
        self.buffer = Self::buffer(device, self.label, self.capacity * self.stride);
        self.keys.clear();
        self._keep.clear();
        true
    }

    /// Uploads chunk `index` with `bytes` unless it was last uploaded from the same `sources`.
    fn update(
        &mut self,
        queue: &wgpu::Queue,
        index: usize,
        sources: Vec<Arc<dyn std::any::Any + Send + Sync>>,
        bytes: impl FnOnce() -> Vec<u8>,
    ) {
        let key: Vec<usize> = sources
            .iter()
            .map(|s| Arc::as_ptr(s) as *const u8 as usize)
            .collect();
        if self.keys.len() <= index {
            self.keys.resize(index + 1, Vec::new());
            self._keep.resize_with(index + 1, Vec::new);
        }
        if self.keys[index] == key {
            return;
        }
        queue.write_buffer(&self.buffer, (index * CHUNK * self.stride) as u64, &bytes());
        self.keys[index] = key;
        self._keep[index] = sources;
    }
}

fn erase<T: Send + Sync + 'static>(chunk: &Arc<Vec<T>>) -> Arc<dyn std::any::Any + Send + Sync> {
    chunk.clone()
}

/// Per chunk: live flag in bit 0, selected in bit 1.
fn flags(live: &Chunked<bool>, selected: Option<&Chunked<bool>>, chunk: usize) -> Vec<u8> {
    point_flags(live, selected, None, chunk)
}

/// [`flags`] with points' soft selection amounts (ADR-0055) in bits 8 to 15, 0 to 255.
fn point_flags(
    live: &Chunked<bool>,
    selected: Option<&Chunked<bool>>,
    soft: Option<&Chunked<f32>>,
    chunk: usize,
) -> Vec<u8> {
    let live = &live.chunks()[chunk];
    let selected = selected.and_then(|s| s.chunks().get(chunk));
    let soft = soft.and_then(|s| s.chunks().get(chunk));
    let words: Vec<u32> = (0..CHUNK)
        .map(|i| {
            let amount = soft.map_or(0, |s| (s[i].clamp(0.0, 1.0) * 255.0).round() as u32);
            u32::from(live[i]) | u32::from(selected.is_some_and(|s| s[i])) << 1 | amount << 8
        })
        .collect();
    bytemuck::cast_slice(&words).to_vec()
}

pub(crate) struct EditRenderer {
    device: wgpu::Device,
    queue: wgpu::Queue,
    layout: wgpu::BindGroupLayout,
    point_pipeline: wgpu::RenderPipeline,
    edge_pipeline: wgpu::RenderPipeline,
    face_pipeline: wgpu::RenderPipeline,
    uniform: wgpu::Buffer,
    positions: Mirror,
    point_flags: Mirror,
    edge_points: Mirror,
    edge_flags: Mirror,
    bind_group: Option<wgpu::BindGroup>,
    /// Selected faces' triangles, and the polygon form they were built from.
    faces: Option<(wgpu::Buffer, u32)>,
    faces_from: Option<Arc<EditableMesh>>,
    point_slots: u32,
    edge_slots: u32,
}

impl EditRenderer {
    pub fn new(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        frame_layout: &wgpu::BindGroupLayout,
        format: wgpu::TextureFormat,
    ) -> Self {
        let storage = |binding| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::VERTEX,
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Storage { read_only: true },
                has_dynamic_offset: false,
                min_binding_size: None,
            },
            count: None,
        };
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("edit"),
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
                storage(1),
                storage(2),
                storage(3),
                storage(4),
            ],
        });
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("edit"),
            source: wgpu::ShaderSource::Wgsl(include_str!("edit.wgsl").into()),
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("edit"),
            bind_group_layouts: &[Some(frame_layout), Some(&layout)],
            ..Default::default()
        });
        let face_attributes = wgpu::vertex_attr_array![0 => Float32x3];
        let pipeline = |entry: &str, buffers: &[Option<wgpu::VertexBufferLayout>]| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("edit"),
                layout: Some(&pipeline_layout),
                vertex: wgpu::VertexState {
                    module: &shader,
                    entry_point: Some(entry),
                    compilation_options: Default::default(),
                    buffers,
                },
                fragment: Some(wgpu::FragmentState {
                    module: &shader,
                    entry_point: Some("fs_main"),
                    compilation_options: Default::default(),
                    targets: &[Some(wgpu::ColorTargetState {
                        format,
                        blend: Some(wgpu::BlendState::ALPHA_BLENDING),
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                }),
                primitive: wgpu::PrimitiveState::default(),
                depth_stencil: Some(wgpu::DepthStencilState {
                    format: DEPTH_FORMAT,
                    depth_write_enabled: Some(false),
                    depth_compare: Some(wgpu::CompareFunction::LessEqual),
                    stencil: Default::default(),
                    bias: Default::default(),
                }),
                multisample: wgpu::MultisampleState {
                    count: SAMPLES,
                    ..Default::default()
                },
                multiview_mask: None,
                cache: None,
            })
        };
        let point_pipeline = pipeline("vs_point", &[]);
        let edge_pipeline = pipeline("vs_edge", &[]);
        let face_pipeline = pipeline(
            "vs_face",
            &[Some(wgpu::VertexBufferLayout {
                array_stride: 12,
                step_mode: wgpu::VertexStepMode::Vertex,
                attributes: &face_attributes,
            })],
        );
        Self {
            uniform: device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("edit"),
                size: size_of::<EditUniform>() as u64,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            }),
            positions: Mirror::new(device, "edit positions", 12),
            point_flags: Mirror::new(device, "edit point flags", 4),
            edge_points: Mirror::new(device, "edit edge points", 8),
            edge_flags: Mirror::new(device, "edit edge flags", 4),
            device: device.clone(),
            queue: queue.clone(),
            layout,
            point_pipeline,
            edge_pipeline,
            face_pipeline,
            bind_group: None,
            faces: None,
            faces_from: None,
            point_slots: 0,
            edge_slots: 0,
        }
    }

    /// Brings the GPU mirror up to date with `overlay`'s polygon form.
    /// `wireframe` is wireframe shading: edges over the background rather than surfaces.
    pub fn prepare(&mut self, overlay: &EditOverlay, size: (u32, u32), wireframe: bool) {
        let form: &PolygonMesh = &overlay.editable.form;
        self.queue.write_buffer(
            &self.uniform,
            0,
            bytemuck::bytes_of(&EditUniform {
                world: overlay.world.to_cols_array_2d(),
                params: [size.0 as f32, size.1 as f32, POINT_SIZE, LINE_WIDTH],
                unselected: if wireframe {
                    // About #D0D0D0 on screen.
                    [0.63, 0.63, 0.63, 1.0]
                } else {
                    [0.0, 0.0, 0.0, 0.9]
                },
            }),
        );
        self.point_slots = form.point_slots();
        self.edge_slots = form.edge_slots();
        let point_chunks = form.point_live_column().chunks().len();
        let edge_chunks = form.edge_live_column().chunks().len();
        let mut rebind = self.bind_group.is_none();
        rebind |= self.positions.reserve(&self.device, point_chunks);
        rebind |= self.point_flags.reserve(&self.device, point_chunks);
        rebind |= self.edge_points.reserve(&self.device, edge_chunks);
        rebind |= self.edge_flags.reserve(&self.device, edge_chunks);

        if let Some(positions) = form.position_column() {
            for (i, chunk) in positions.chunks().iter().enumerate() {
                self.positions
                    .update(&self.queue, i, vec![erase(chunk)], || {
                        bytemuck::cast_slice(chunk.as_slice()).to_vec()
                    });
            }
        }
        let live = form.point_live_column();
        let selected = form.selected_column(SelectDomain::Point);
        let soft = form.soft_column();
        for (i, chunk) in live.chunks().iter().enumerate() {
            let mut sources = vec![erase(chunk)];
            sources.extend(selected.and_then(|s| s.chunks().get(i)).map(erase));
            sources.extend(soft.and_then(|s| s.chunks().get(i)).map(erase));
            self.point_flags.update(&self.queue, i, sources, || {
                point_flags(live, selected, soft, i)
            });
        }
        if let Some(points) = form.edge_points_column() {
            for (i, chunk) in points.chunks().iter().enumerate() {
                self.edge_points
                    .update(&self.queue, i, vec![erase(chunk)], || {
                        bytemuck::cast_slice(chunk.as_slice()).to_vec()
                    });
            }
        }
        let live = form.edge_live_column();
        let selected = form.selected_column(SelectDomain::Edge);
        for (i, chunk) in live.chunks().iter().enumerate() {
            let mut sources = vec![erase(chunk)];
            sources.extend(selected.and_then(|s| s.chunks().get(i)).map(erase));
            self.edge_flags
                .update(&self.queue, i, sources, || flags(live, selected, i));
        }

        if rebind {
            fn entry(binding: u32, buffer: &wgpu::Buffer) -> wgpu::BindGroupEntry<'_> {
                wgpu::BindGroupEntry {
                    binding,
                    resource: buffer.as_entire_binding(),
                }
            }
            self.bind_group = Some(self.device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("edit"),
                layout: &self.layout,
                entries: &[
                    entry(0, &self.uniform),
                    entry(1, &self.positions.buffer),
                    entry(2, &self.point_flags.buffer),
                    entry(3, &self.edge_points.buffer),
                    entry(4, &self.edge_flags.buffer),
                ],
            }));
        }

        if !self
            .faces_from
            .as_ref()
            .is_some_and(|from| Arc::ptr_eq(from, &overlay.editable))
        {
            self.faces = selected_face_triangles(&self.device, form);
            self.faces_from = Some(overlay.editable.clone());
        }
    }

    /// Draws into a pass whose group 0 is the frame bind group.
    pub fn draw(&self, pass: &mut wgpu::RenderPass<'_>, domain: SelectDomain) {
        let Some(bind_group) = &self.bind_group else {
            return;
        };
        pass.set_bind_group(1, bind_group, &[]);
        if let Some((buffer, count)) = &self.faces {
            pass.set_pipeline(&self.face_pipeline);
            pass.set_vertex_buffer(0, buffer.slice(..));
            pass.draw(0..*count, 0..1);
        }
        pass.set_pipeline(&self.edge_pipeline);
        pass.draw(0..6, 0..self.edge_slots);
        if domain == SelectDomain::Point {
            pass.set_pipeline(&self.point_pipeline);
            pass.draw(0..6, 0..self.point_slots);
        }
    }
}

fn selected_face_triangles(
    device: &wgpu::Device,
    form: &PolygonMesh,
) -> Option<(wgpu::Buffer, u32)> {
    use wgpu::util::DeviceExt;
    let mut vertices: Vec<[f32; 3]> = Vec::new();
    for face in form
        .faces()
        .filter(|&f| form.is_selected(SelectDomain::Face, f))
    {
        let points: Vec<[f32; 3]> = form.face_points(face).map(|p| form.position(p)).collect();
        let positions: Vec<glam::Vec3> =
            points.iter().map(|&p| glam::Vec3::from_array(p)).collect();
        for triangle in triangulate(&positions) {
            vertices.extend(triangle.map(|k| points[k]));
        }
    }
    if vertices.is_empty() {
        return None;
    }
    let buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
        label: Some("selected faces"),
        contents: bytemuck::cast_slice(&vertices),
        usage: wgpu::BufferUsages::VERTEX,
    });
    Some((buffer, vertices.len() as u32))
}

/// Pixels from the pointer within which a point or edge can be clicked.
const PICK_RADIUS: f32 = 10.0;

/// The element of `domain` under `pixel`: the nearest point or edge on screen within a few
/// pixels that no surface hides, or the nearest face the pointer's ray hits. `world` places the
/// form; `read` is the scene, for occlusion.
pub(crate) fn pick(
    read: &impl mishmesh_store::Read,
    form: &PolygonMesh,
    world: Mat4,
    domain: SelectDomain,
    view: &crate::gizmo::View,
    pixel: glam::Vec2,
) -> Option<u32> {
    use glam::Vec3;
    let at = |p: u32| world.transform_point3(Vec3::from_array(form.position(p)));
    // Whether nothing in the scene is in front of `point` (its own surface aside).
    let visible = |point: Vec3| {
        let Some(screen) = view.project(point) else {
            return false;
        };
        let ray = view.ray(screen);
        let distance = point.distance(ray.origin);
        crate::scene::hit(read, &ray).is_none_or(|(t, _)| t >= distance * 0.995)
    };
    match domain {
        SelectDomain::Point => {
            let mut candidates: Vec<(f32, u32)> = form
                .points()
                .filter_map(|p| {
                    let d = view.project(at(p))?.distance(pixel);
                    (d <= PICK_RADIUS).then_some((d, p))
                })
                .collect();
            candidates.sort_by(|a, b| a.0.total_cmp(&b.0));
            candidates
                .into_iter()
                .find(|&(_, p)| visible(at(p)))
                .map(|(_, p)| p)
        }
        SelectDomain::Edge => {
            let mut candidates: Vec<(f32, u32, Vec3)> = form
                .edges()
                .filter_map(|e| {
                    let [a, b] = form.edge_points(e).map(at);
                    let (sa, sb) = (view.project(a)?, view.project(b)?);
                    let ab = sb - sa;
                    let t = if ab.length_squared() > 0.0 {
                        ((pixel - sa).dot(ab) / ab.length_squared()).clamp(0.0, 1.0)
                    } else {
                        0.0
                    };
                    let d = (sa + ab * t).distance(pixel);
                    (d <= PICK_RADIUS).then_some((d, e, a.lerp(b, t)))
                })
                .collect();
            candidates.sort_by(|a, b| a.0.total_cmp(&b.0));
            candidates
                .into_iter()
                .find(|&(_, _, p)| visible(p))
                .map(|(_, e, _)| e)
        }
        SelectDomain::Face => {
            let ray = view.ray(pixel);
            let mut best: Option<(f32, u32)> = None;
            for face in form.faces() {
                let points: Vec<Vec3> = form.face_points(face).map(at).collect();
                for [a, b, c] in triangulate(&points) {
                    if let Some(t) = crate::scene::intersect_triangle(
                        ray.origin,
                        ray.direction,
                        points[a],
                        points[b],
                        points[c],
                    ) {
                        let distance = (ray.direction * t).length();
                        if best.is_none_or(|(d, _)| distance < d) {
                            best = Some((distance, face));
                        }
                    }
                }
            }
            let (distance, face) = best?;
            // Another surface in front hides it.
            crate::scene::hit(read, &ray)
                .is_none_or(|(t, _)| t >= distance * 0.995)
                .then_some(face)
        }
    }
}

/// A part of the view that box and paint selection select in (ADR-0051), in pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Region {
    /// A rectangle between two corners, in either order.
    Rect(glam::Vec2, glam::Vec2),
    /// A circle: its centre and radius.
    Circle(glam::Vec2, f32),
}

impl Region {
    fn contains(&self, pixel: glam::Vec2) -> bool {
        match *self {
            Self::Rect(a, b) => pixel.cmpge(a.min(b)).all() && pixel.cmple(a.max(b)).all(),
            Self::Circle(centre, radius) => pixel.distance(centre) <= radius,
        }
    }
}

/// The edited mesh's elements of `domain` that `region` takes and nothing in the scene hides:
/// points inside it; edges with both ends inside a rectangle, or passing through a circle; faces
/// whose centre is inside it.
pub(crate) fn inside(
    read: &impl mishmesh_store::Read,
    form: &PolygonMesh,
    world: Mat4,
    domain: SelectDomain,
    view: &crate::gizmo::View,
    region: Region,
) -> Vec<u32> {
    use glam::Vec3;
    let at = |p: u32| world.transform_point3(Vec3::from_array(form.position(p)));
    let visible = |point: Vec3| {
        let Some(screen) = view.project(point) else {
            return false;
        };
        let ray = view.ray(screen);
        let distance = point.distance(ray.origin);
        crate::scene::hit(read, &ray).is_none_or(|(t, _)| t >= distance * 0.995)
    };
    let taken = |point: Vec3| view.project(point).is_some_and(|s| region.contains(s));
    match domain {
        SelectDomain::Point => form
            .points()
            .filter(|&p| taken(at(p)) && visible(at(p)))
            .collect(),
        SelectDomain::Edge => form
            .edges()
            .filter(|&e| {
                let [a, b] = form.edge_points(e).map(at);
                match region {
                    Region::Rect(..) => taken(a) && taken(b) && visible((a + b) * 0.5),
                    Region::Circle(centre, radius) => {
                        let (Some(sa), Some(sb)) = (view.project(a), view.project(b)) else {
                            return false;
                        };
                        let ab = sb - sa;
                        let t = if ab.length_squared() > 0.0 {
                            ((centre - sa).dot(ab) / ab.length_squared()).clamp(0.0, 1.0)
                        } else {
                            0.0
                        };
                        (sa + ab * t).distance(centre) <= radius && visible(a.lerp(b, t))
                    }
                }
            })
            .collect(),
        SelectDomain::Face => form
            .faces()
            .filter(|&f| {
                let points: Vec<Vec3> = form.face_points(f).map(at).collect();
                let centre = points.iter().sum::<Vec3>() / points.len().max(1) as f32;
                taken(centre) && visible(centre)
            })
            .collect(),
    }
}
