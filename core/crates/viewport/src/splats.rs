//! `KHR_gaussian_splatting`: primitives of 3D Gaussian splats, drawn by their own pipeline (see
//! `splat.wgsl`). Each set's splats are uploaded once, and sorted back to front on the CPU each
//! frame.

use std::collections::HashMap;
use std::sync::Arc;

use bytemuck::{Pod, Zeroable};
use glam::{Mat4, Vec3};
use mishmesh_document::PrimitiveSplats;
use mishmesh_mesh::primitive::Attributes;
use wgpu::util::DeviceExt;

const PREFIX: &str = "KHR_gaussian_splatting:";

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct SplatUniform {
    view: [[f32; 4]; 4],
    projection: [[f32; 4]; 4],
    model: [[f32; 4]; 4],
    unrotate: [[f32; 4]; 4],
    camera: [f32; 4],
    viewport: [f32; 4],
    layout: [u32; 4],
}

/// One primitive's splats on the GPU, and their centres for sorting.
struct GpuSplats {
    data: wgpu::Buffer,
    order: wgpu::Buffer,
    centers: Vec<Vec3>,
    stride: u32,
    coefficients: u32,
    used: bool,
    _keep: Arc<Attributes>,
}

/// A splat primitive to draw: its attributes, settings and world transform.
pub(crate) struct SplatItem {
    pub attributes: Arc<Attributes>,
    pub splats: PrimitiveSplats,
    pub world: Mat4,
}

pub(crate) struct SplatRenderer {
    pipeline: wgpu::RenderPipeline,
    layout: wgpu::BindGroupLayout,
    sets: HashMap<usize, GpuSplats>,
}

/// The highest spherical harmonics degree whose coefficients are all there (0 to 3), as a count
/// of coefficients: 1, 4, 9 or 16.
fn coefficient_names(attributes: &Attributes) -> Vec<String> {
    let has = |name: &str| attributes.iter().any(|(n, _)| n == name);
    let mut names = vec![format!("{PREFIX}SH_DEGREE_0_COEF_0")];
    for degree in 1..=3 {
        let degree_names: Vec<String> = (0..2 * degree + 1)
            .map(|m| format!("{PREFIX}SH_DEGREE_{degree}_COEF_{m}"))
            .collect();
        if !degree_names.iter().all(|n| has(n)) {
            break;
        }
        names.extend(degree_names);
    }
    names
}

impl SplatRenderer {
    pub fn new(device: &wgpu::Device, format: wgpu::TextureFormat) -> Self {
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("splats"),
            source: wgpu::ShaderSource::Wgsl(include_str!("splat.wgsl").into()),
        });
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
            label: Some("splats"),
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
            ],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("splats"),
            bind_group_layouts: &[Some(&layout)],
            ..Default::default()
        });
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("splats"),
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
                    format,
                    blend: Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleStrip,
                ..Default::default()
            },
            // Behind opaque surfaces, without hiding each other: blending sorts them out.
            depth_stencil: Some(wgpu::DepthStencilState {
                format: crate::renderer::DEPTH_FORMAT,
                depth_write_enabled: Some(false),
                depth_compare: Some(wgpu::CompareFunction::LessEqual),
                stencil: Default::default(),
                bias: Default::default(),
            }),
            multisample: wgpu::MultisampleState {
                count: crate::renderer::SAMPLES,
                ..Default::default()
            },
            multiview_mask: None,
            cache: None,
        });
        Self {
            pipeline,
            layout,
            sets: HashMap::new(),
        }
    }

    /// Uploads each item's splats on first use and sorts them for this view; returns what to
    /// draw (a bind group and a splat count per item).
    pub fn prepare(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        items: &[SplatItem],
        camera: &crate::camera::OrbitCamera,
        size: (u32, u32),
    ) -> Vec<(wgpu::BindGroup, u32)> {
        for set in self.sets.values_mut() {
            set.used = false;
        }
        let view = camera.view();
        let projection = camera.projection(size.0 as f32 / size.1 as f32);
        let mut prepared = Vec::new();
        for item in items {
            let key = Arc::as_ptr(&item.attributes) as usize;
            let set = self
                .sets
                .entry(key)
                .or_insert_with(|| upload(device, &item.attributes));
            set.used = true;
            let count = set.centers.len() as u32;
            if count == 0 {
                continue;
            }
            // Back to front: the most negative view depth first.
            let to_view = view * item.world;
            let depths: Vec<f32> = set
                .centers
                .iter()
                .map(|&c| to_view.transform_point3(c).z)
                .collect();
            let mut order: Vec<u32> = (0..count).collect();
            order.sort_unstable_by(|&a, &b| depths[a as usize].total_cmp(&depths[b as usize]));
            queue.write_buffer(&set.order, 0, bytemuck::cast_slice(&order));
            let (_, rotation, _) = item.world.to_scale_rotation_translation();
            let uniform = SplatUniform {
                view: view.to_cols_array_2d(),
                projection: projection.to_cols_array_2d(),
                model: item.world.to_cols_array_2d(),
                unrotate: Mat4::from_quat(rotation.inverse()).to_cols_array_2d(),
                camera: camera.eye().extend(1.0).to_array(),
                viewport: [
                    size.0 as f32,
                    size.1 as f32,
                    projection.x_axis.x * size.0 as f32 / 2.0,
                    projection.y_axis.y * size.1 as f32 / 2.0,
                ],
                layout: [
                    set.stride,
                    set.coefficients,
                    u32::from(item.splats.color_space == "srgb_rec709_display"),
                    count,
                ],
            };
            let buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("splats"),
                contents: bytemuck::bytes_of(&uniform),
                usage: wgpu::BufferUsages::UNIFORM,
            });
            let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("splats"),
                layout: &self.layout,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: buffer.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: set.data.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: set.order.as_entire_binding(),
                    },
                ],
            });
            prepared.push((bind_group, count));
        }
        self.sets.retain(|_, set| set.used);
        prepared
    }

    pub fn draw(&self, pass: &mut wgpu::RenderPass<'_>, prepared: &[(wgpu::BindGroup, u32)]) {
        if prepared.is_empty() {
            return;
        }
        pass.set_pipeline(&self.pipeline);
        for (bind_group, count) in prepared {
            pass.set_bind_group(0, bind_group, &[]);
            pass.draw(0..4, 0..*count);
        }
    }
}

/// Packs a primitive's splats (see `splat.wgsl`) into a storage buffer.
fn upload(device: &wgpu::Device, attributes: &Arc<Attributes>) -> GpuSplats {
    let find = |name: &str| attributes.iter().find(|(n, _)| n == name).map(|(_, d)| d);
    let position = find("POSITION");
    let count = position.map_or(0, |p| p.count());
    let read = |name: &str, i: usize, width: usize, fallback: &[f32]| -> Vec<f32> {
        match find(name) {
            Some(data) if data.count() > i => {
                let w = data.encoding.kind.components();
                (0..width)
                    .map(|c| {
                        if c < w {
                            data.values.get(i * w + c) as f32
                        } else {
                            fallback[c]
                        }
                    })
                    .collect()
            }
            _ => fallback.to_vec(),
        }
    };
    let names = coefficient_names(attributes);
    let stride = 12 + 4 * names.len();
    let mut data = Vec::with_capacity(count.max(1) * stride);
    let mut centers = Vec::with_capacity(count);
    for i in 0..count {
        let center = read("POSITION", i, 3, &[0.0; 3]);
        centers.push(Vec3::from_slice(&center));
        data.extend(&center);
        data.extend(read(&format!("{PREFIX}OPACITY"), i, 1, &[1.0]));
        data.extend(read(
            &format!("{PREFIX}ROTATION"),
            i,
            4,
            &[0.0, 0.0, 0.0, 1.0],
        ));
        data.extend(read(&format!("{PREFIX}SCALE"), i, 3, &[0.0; 3]));
        data.push(0.0);
        for name in &names {
            data.extend(read(name, i, 3, &[0.0; 3]));
            data.push(0.0);
        }
    }
    if data.is_empty() {
        data.resize(stride, 0.0);
    }
    GpuSplats {
        data: device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("splat data"),
            contents: bytemuck::cast_slice(&data),
            usage: wgpu::BufferUsages::STORAGE,
        }),
        order: device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("splat order"),
            size: (count.max(1) * 4) as u64,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        }),
        centers,
        stride: stride as u32,
        coefficients: names.len() as u32,
        used: true,
        _keep: Arc::clone(attributes),
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_splat_shader_is_valid_wgsl() {
        let source = include_str!("splat.wgsl");
        let module = naga::front::wgsl::parse_str(source)
            .unwrap_or_else(|e| panic!("{}", e.emit_to_string(source)));
        naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::default(),
        )
        .validate(&module)
        .unwrap_or_else(|e| panic!("{e:?}"));
    }
}
