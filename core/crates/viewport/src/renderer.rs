//! Draws the document: meshes with glTF PBR materials, into any colour target.
//!
//! GPU meshes, textures, samplers and materials are cached between frames in [`Resources`],
//! which every viewport on a device shares. Cache entries hold the `Arc`s they're keyed by (so an
//! address can't be reused while cached), and anything a frame doesn't draw is evicted at the end
//! of it. Viewports all show the same scene, so one viewport's frame never evicts what another
//! still draws.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use bytemuck::{Pod, Zeroable};
use glam::{Mat4, Vec3};
use mishmesh_document::{
    AlphaMode, Image, Material, Node, Primitive, Sampler, Texture, TextureRef,
};
use mishmesh_mesh::primitive::{Attributes, PrimitiveMode, SharedData};
use mishmesh_store::{Handle, Read};
use wgpu::util::DeviceExt;

use crate::camera::OrbitCamera;
use crate::edit::{EditOverlay, EditRenderer};
use crate::environment::{self, Environment};
use crate::gizmo::OverlayVertex;
use crate::lights::GpuLight;
use crate::mipmap::{self, MipGenerator};
use crate::scene;
use crate::variants::{Fallback, Features, SAMPLERS, SLOT_CAPACITY, SLOTS, Shape, TEXTURE_BINDING};

/// Viewport background in linear colour (about `#262626` on an sRGB display).
pub(crate) const BACKGROUND: wgpu::Color = wgpu::Color {
    r: 0.019,
    g: 0.019,
    b: 0.022,
    a: 1.0,
};

/// Which plane the grid lies in for `camera` (see `FrameUniform::grid`).
fn grid_plane(camera: &OrbitCamera) -> f32 {
    use crate::camera::AxisView;
    match camera.axis_view().filter(|_| camera.orthographic) {
        Some(AxisView::Front | AxisView::Back) => 1.0,
        Some(AxisView::Left | AxisView::Right) => 2.0,
        _ => 0.0,
    }
}

/// [`BACKGROUND`] as it shows on screen, sRGB-encoded RGBA8.
pub(crate) const BACKGROUND_SRGB: [u8; 4] = [38, 38, 41, 255];

/// The light that shows as `colour` after `pbr.wgsl`'s tone mapping, for dark colours (below
/// its highlight compression): PBR Neutral's toe subtracts an offset set by the darkest channel,
/// which is undone here. Transmissive surfaces see the background as this, so it looks the same
/// through them as around them.
fn untone_mapped(colour: wgpu::Color) -> wgpu::Color {
    let darkest = colour.r.min(colour.g).min(colour.b);
    // The toe: x - 6.25 x² for x below 0.08 (shown below 0.04), 0.04 above.
    let offset = if darkest < 0.04 {
        let x = (darkest / 6.25).sqrt();
        x - darkest
    } else {
        0.04
    };
    wgpu::Color {
        r: colour.r + offset,
        g: colour.g + offset,
        b: colour.b + offset,
        a: colour.a,
    }
}

pub(crate) const SAMPLES: u32 = 4;
pub(crate) const DEPTH_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Depth32Float;
/// The opaque scene for transmissive surfaces to see through: linear light, not tone-mapped,
/// single-sampled.
const TRANSMISSION_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;
/// Per-draw uniforms sit at 256-byte offsets (WebGPU's dynamic offset alignment).
const DRAW_STRIDE: u64 = 256;

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct Vertex {
    position: [f32; 3],
    normal: [f32; 3],
    uv0: [f32; 2],
    uv1: [f32; 2],
    color: [f32; 4],
    /// Skinning: `JOINTS_0` and `WEIGHTS_0` (zero weights for unskinned meshes).
    joints: [u32; 4],
    weights: [f32; 4],
    /// `TANGENT`, or MikkTSpace's when the primitive has none (ADR-0034).
    tangent: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct FrameUniform {
    view_proj: [[f32; 4]; 4],
    camera: [f32; 4],
    /// Environment intensity, highest prefiltered specular mip level, punctual light count.
    environment: [f32; 4],
    /// Orbit target, camera distance.
    target: [f32; 4],
    /// The grid's plane: 0 the ground, 1 the XY plane (seen from the front or back), 2 the YZ
    /// plane (from a side), so orthographic views along an axis see a grid face on.
    grid: [f32; 4],
    /// The world direction through a pixel, for the background: forward + x · right + y · up,
    /// for x and y in normalized device coordinates.
    sky_right: [f32; 4],
    sky_up: [f32; 4],
    sky_forward: [f32; 4],
}

/// The background's ray basis for `camera` (see `FrameUniform::sky_right`): the eye's right, up
/// and forward, scaled by the field of view. Orthographic views use it too, so they show the
/// environment as a perspective view looking the same way would.
fn sky_basis(camera: &OrbitCamera, aspect: f32) -> [[f32; 4]; 3] {
    let view = camera.view();
    let half = (camera.fov_y * 0.5).tan();
    let right = view.row(0).truncate() * half * aspect.max(1e-3);
    let up = view.row(1).truncate() * half;
    let forward = -view.row(2).truncate();
    [
        right.extend(0.0).to_array(),
        up.extend(0.0).to_array(),
        forward.extend(0.0).to_array(),
    ]
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct MaterialUniform {
    base_color: [f32; 4],
    emissive: [f32; 4],
    params: [f32; 4],
    /// Cutoff, mode, unlit (`KHR_materials_unlit`).
    alpha: [f32; 4],
    /// Index of refraction (`KHR_materials_ior`), specular strength (`KHR_materials_specular`).
    ior_specular: [f32; 4],
    /// Specular colour (`KHR_materials_specular`).
    specular_color: [f32; 4],
    /// Clearcoat strength, roughness, normal scale (`KHR_materials_clearcoat`).
    clearcoat: [f32; 4],
    /// Sheen colour and roughness (`KHR_materials_sheen`).
    sheen: [f32; 4],
    /// Anisotropy strength, and its rotation's cosine and sine (`KHR_materials_anisotropy`).
    anisotropy: [f32; 4],
    /// Iridescence strength, the film's index of refraction, and its thickness range in
    /// nanometres (`KHR_materials_iridescence`).
    iridescence: [f32; 4],
    /// Transmission strength (`KHR_materials_transmission`); thickness and attenuation distance
    /// (0: none) (`KHR_materials_volume`); dispersion (`KHR_materials_dispersion`).
    transmission: [f32; 4],
    /// Attenuation colour (`KHR_materials_volume`).
    attenuation_color: [f32; 4],
    /// Diffuse transmission colour and strength (`KHR_materials_diffuse_transmission`).
    diffuse_transmission: [f32; 4],
    /// Per texture slot (see `variants::SLOTS`), its UV set, four to a vector.
    uv_sets: [[u32; 4]; SLOT_CAPACITY / 4],
    /// Per texture slot, which of the material's samplers it uses, four to a vector.
    samplers: [[u32; 4]; SLOT_CAPACITY / 4],
    /// Per texture slot, its UV transform's two rows (`KHR_texture_transform`).
    transforms: [[f32; 4]; SLOT_CAPACITY * 2],
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct DrawUniform {
    model: [[f32; 4]; 4],
    normal: [[f32; 4]; 4],
    flags: [u32; 4],
    /// First joint matrix, joint count (0: not skinned), first morph weight, morph target count.
    deform: [u32; 4],
    /// The mesh's vertex count, to find a vertex's morph deltas.
    mesh: [u32; 4],
    _pad: [f32; 20],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Topology {
    Triangles,
    Lines,
    Points,
}

struct GpuMesh {
    vertices: wgpu::Buffer,
    indices: wgpu::Buffer,
    count: u32,
    vertex_count: u32,
    topology: Topology,
    has_normals: bool,
    /// Whether `tangent` holds tangents: the primitive's, or generated (ADR-0034).
    has_tangents: bool,
    /// Morph target deltas (position and normal per target and vertex), for the vertex shader.
    morph: wgpu::BindGroup,
    targets: u32,
    used: bool,
    /// The wireframe's lines, made the first time it's shown: index buffer and count.
    wire: Option<(wgpu::Buffer, u32)>,
    _keep: (Arc<Attributes>, Option<SharedData>, Arc<Vec<Attributes>>),
}

/// Attributes, indices, morph targets, mode, and the UV set tangents are generated from
/// (`u32::MAX`: none).
type MeshKey = (usize, usize, usize, PrimitiveMode, u32, [u32; 2]);

struct GpuTexture {
    view: wgpu::TextureView,
    used: bool,
    _keep: Arc<Vec<u8>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct SamplerKey {
    mag: Option<u32>,
    min: Option<u32>,
    wrap_s: u32,
    wrap_t: u32,
}

impl SamplerKey {
    fn of(sampler: &Sampler) -> Self {
        Self {
            mag: sampler.mag_filter,
            min: sampler.min_filter,
            wrap_s: sampler.wrap_s,
            wrap_t: sampler.wrap_t,
        }
    }
}

struct GpuMaterial {
    row: Material,
    /// Emissive strength and unlit, from the material's extension tables.
    extensions: (f32, bool),
    /// The PBR material extensions' rows.
    pbr_extensions: PbrExtensions,
    shape: Shape,
    bind_group: wgpu::BindGroup,
    blend: bool,
    double_sided: bool,
    used: bool,
}

/// Size-dependent render targets.
struct Targets {
    size: (u32, u32),
    color: wgpu::TextureView,
    depth: wgpu::TextureView,
    /// The opaque scene in linear light, mipmapped, for transmissive surfaces to see through
    /// (`KHR_materials_transmission`): the whole chain, its top level to render into, and its
    /// depth.
    transmission: wgpu::Texture,
    transmission_view: wgpu::TextureView,
    transmission_top: wgpu::TextureView,
    transmission_depth: wgpu::TextureView,
}

struct DrawCall {
    /// 0 none, 1 selected, 2 active.
    highlight: u32,
    /// The joint whose weights show instead of the material, painting them.
    paint: Option<u32>,
    /// See `DrawUniform::deform`.
    deform: [u32; 4],
    mesh: MeshKey,
    material: Option<Handle<Material>>,
    world: Mat4,
    blend: bool,
    depth: f32,
}

/// What the renderer draws on top of the scene.
#[derive(Clone, Copy, Default)]
pub(crate) struct Overlays<'a> {
    /// Highlighted nodes, the active one last.
    pub selection: &'a [Handle<Node>],
    /// Gizmo triangles, drawn over everything.
    pub gizmo: &'a [OverlayVertex],
    /// Triangles in normalised device coordinates, drawn over the gizmo.
    pub screen: &'a [OverlayVertex],
    /// The ground grid.
    pub grid: bool,
    /// Edit mode's points, edges and selected faces.
    pub edit: Option<&'a EditOverlay>,
    pub lighting: Lighting,
    pub display: Display,
    /// Weight painting: the node whose mesh shows one joint's skin weights, and the joint.
    pub weights: Option<(Handle<Node>, u32)>,
}

/// How surfaces show, besides their materials.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Display {
    /// Edges drawn over the shaded surfaces (Blender's wireframe overlay).
    pub wireframe: bool,
    /// Only edges, seen through the surfaces (Blender's wireframe shading).
    pub wireframe_only: bool,
    /// A UV checker instead of each surface's base colour.
    pub uv_checker: bool,
}

/// What lights the scene.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Lighting {
    /// The document's punctual lights (`KHR_lights_punctual`).
    pub scene_lights: bool,
    /// The studio environment's image-based light.
    pub studio: bool,
    /// The environment drawn behind the scene instead of the plain background colour.
    pub background: bool,
}

impl Default for Lighting {
    fn default() -> Self {
        Self {
            scene_lights: true,
            studio: true,
            background: false,
        }
    }
}

/// A PBR shader variant (ADR-0018): its shader and the layouts that bind its material's textures.
struct Variant {
    shader: wgpu::ShaderModule,
    material_layout: wgpu::BindGroupLayout,
    pipeline_layout: wgpu::PipelineLayout,
}

/// A material's rows in the PBR material extension tables the renderer draws.
#[derive(Clone, Debug, Default, PartialEq)]
struct PbrExtensions {
    ior: Option<mishmesh_document::MaterialIor>,
    specular: Option<mishmesh_document::MaterialSpecular>,
    clearcoat: Option<mishmesh_document::MaterialClearcoat>,
    sheen: Option<mishmesh_document::MaterialSheen>,
    anisotropy: Option<mishmesh_document::MaterialAnisotropy>,
    iridescence: Option<mishmesh_document::MaterialIridescence>,
    transmission: Option<mishmesh_document::MaterialTransmission>,
    volume: Option<mishmesh_document::MaterialVolume>,
    dispersion: Option<mishmesh_document::MaterialDispersion>,
    diffuse_transmission: Option<mishmesh_document::MaterialDiffuseTransmission>,
}

impl PbrExtensions {
    fn of(read: &impl Read, material: Option<Handle<Material>>) -> Self {
        let Some(material) =
            material.filter(|_| read.has_table::<mishmesh_document::MaterialIor>())
        else {
            return Self::default();
        };
        macro_rules! row {
            ($table:ident) => {
                read.rows_by(mishmesh_document::$table::MATERIAL, material)
                    .next()
                    .and_then(|row| read.get_row::<mishmesh_document::$table>(row).ok())
            };
        }
        Self {
            ior: row!(MaterialIor),
            specular: row!(MaterialSpecular),
            clearcoat: row!(MaterialClearcoat),
            sheen: row!(MaterialSheen),
            anisotropy: row!(MaterialAnisotropy),
            iridescence: row!(MaterialIridescence),
            transmission: row!(MaterialTransmission),
            volume: row!(MaterialVolume),
            dispersion: row!(MaterialDispersion),
            diffuse_transmission: row!(MaterialDiffuseTransmission),
        }
    }

    fn features(&self) -> Features {
        let mut features = Features::default();
        if self.specular.is_some() {
            features.insert(Features::SPECULAR);
        }
        if self.clearcoat.is_some() {
            features.insert(Features::CLEARCOAT);
        }
        if self.sheen.is_some() {
            features.insert(Features::SHEEN);
        }
        if self.anisotropy.is_some() {
            features.insert(Features::ANISOTROPY);
        }
        if self.iridescence.is_some() {
            features.insert(Features::IRIDESCENCE);
        }
        if self.transmission.is_some() {
            features.insert(Features::TRANSMISSION);
        }
        if self.diffuse_transmission.is_some() {
            features.insert(Features::DIFFUSE_TRANSMISSION);
        }
        // A volume only shapes light passing through.
        let through = self.transmission.is_some() || self.diffuse_transmission.is_some();
        if self.volume.is_some() && through {
            features.insert(Features::VOLUME);
        }
        features
    }
}

/// What every viewport on one device shares: layouts, PBR pipelines (per target format) and the
/// GPU copies of the document's meshes, textures, samplers and materials.
pub(crate) struct Resources {
    device: wgpu::Device,
    queue: wgpu::Queue,
    frame_layout: wgpu::BindGroupLayout,
    /// Shader, material layout and pipeline layout per variant, made on first use.
    variants: HashMap<Shape, Variant>,
    /// The device's sampled textures per shader stage, which picks the variants' texture slots.
    texture_limit: u32,
    /// Whether a variant left textures out for the limit, which is reported once.
    reduced: bool,
    draw_layout: wgpu::BindGroupLayout,
    morph_layout: wgpu::BindGroupLayout,
    /// The environment's specular, irradiance and BRDF views and its sampler, for frame bind
    /// groups.
    environment: (
        wgpu::TextureView,
        wgpu::TextureView,
        wgpu::TextureView,
        wgpu::TextureView,
        wgpu::Sampler,
    ),
    /// Counts environment changes, so renderers rebuild their frame bind groups.
    environment_generation: u64,
    /// The environment's radiance cube for the background, and the layout binding it with the
    /// environment's sampler.
    background: wgpu::TextureView,
    background_layout: wgpu::BindGroupLayout,
    pipelines: HashMap<(wgpu::TextureFormat, Topology, bool, bool, Shape), wgpu::RenderPipeline>,
    /// Wire pipelines, by format, whether they're seen through, and shader variant.
    wire_pipelines: HashMap<(wgpu::TextureFormat, bool, Shape), wgpu::RenderPipeline>,
    meshes: HashMap<MeshKey, GpuMesh>,
    textures: HashMap<(usize, bool), GpuTexture>,
    samplers: HashMap<SamplerKey, wgpu::Sampler>,
    mips: MipGenerator,
    materials: HashMap<Option<Handle<Material>>, GpuMaterial>,
    white_srgb: wgpu::TextureView,
    white_linear: wgpu::TextureView,
    flat_normal: wgpu::TextureView,
    tangent: wgpu::TextureView,
    /// Meshes and textures uploaded so far, for tests.
    #[cfg_attr(not(test), allow(dead_code))]
    uploads: usize,
}

/// One view's renderer: its frame and per-draw uniforms, overlay pipelines and render targets,
/// drawing with the shared [`Resources`].
pub(crate) struct Renderer {
    resources: Arc<Mutex<Resources>>,
    device: wgpu::Device,
    queue: wgpu::Queue,
    format: wgpu::TextureFormat,
    overlay_pipeline: wgpu::RenderPipeline,
    /// Overlays drawn in screen space over everything: the navigation cube, the camera preview's
    /// frame.
    screen_pipeline: wgpu::RenderPipeline,
    grid_pipeline: wgpu::RenderPipeline,
    /// The environment behind the scene, into the view's target and into the transmission
    /// texture.
    background_pipeline: wgpu::RenderPipeline,
    transmission_background_pipeline: wgpu::RenderPipeline,
    /// The environment's radiance cube and sampler, made again when the environment changes.
    background_bind_group: Option<wgpu::BindGroup>,
    frame_buffer: wgpu::Buffer,
    /// The same with linear output, for rendering the opaque scene for transmission.
    linear_frame_buffer: wgpu::Buffer,
    /// The frame's punctual lights, and how many fit.
    light_buffer: wgpu::Buffer,
    light_capacity: u64,
    /// Made again when the lights outgrow their buffer or the targets change size: one with
    /// the transmission texture, and one with linear output for the pass that renders into it
    /// (where binding it would conflict) with a placeholder.
    frame_bind_group: Option<(wgpu::BindGroup, wgpu::BindGroup)>,
    /// The environment generation `frame_bind_group` was made with.
    environment_generation: u64,
    draw_buffer: wgpu::Buffer,
    draw_capacity: u64,
    /// The frame's joint matrices and morph weights, for every draw, and how many fit.
    joint_buffer: wgpu::Buffer,
    joint_capacity: u64,
    weight_buffer: wgpu::Buffer,
    weight_capacity: u64,
    draw_bind_group: wgpu::BindGroup,
    targets: Option<Targets>,
    /// Created on first use of edit mode.
    edit: Option<EditRenderer>,
    splats: crate::splats::SplatRenderer,
}

fn uniform_entry(binding: u32, dynamic: bool) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
        ty: wgpu::BindingType::Buffer {
            ty: wgpu::BufferBindingType::Uniform,
            has_dynamic_offset: dynamic,
            min_binding_size: None,
        },
        count: None,
    }
}

impl Resources {
    pub fn new(device: &wgpu::Device, queue: &wgpu::Queue, environment: &Environment) -> Self {
        let environment_texture = |binding, view_dimension| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: true },
                view_dimension,
                multisampled: false,
            },
            count: None,
        };
        let frame_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("frame"),
            entries: &[
                uniform_entry(0, false),
                environment_texture(1, wgpu::TextureViewDimension::Cube),
                environment_texture(2, wgpu::TextureViewDimension::Cube),
                environment_texture(3, wgpu::TextureViewDimension::D2),
                wgpu::BindGroupLayoutEntry {
                    binding: 4,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 5,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Storage { read_only: true },
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                environment_texture(6, wgpu::TextureViewDimension::Cube),
                environment_texture(7, wgpu::TextureViewDimension::D2),
            ],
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
        let background_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("background"),
            entries: &[
                environment_texture(0, wgpu::TextureViewDimension::Cube),
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });
        // Per draw: its uniforms, and the frame's joint matrices and morph weights.
        let draw_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("draw"),
            entries: &[uniform_entry(0, true), storage(1), storage(2)],
        });
        let morph_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("morph"),
            entries: &[storage(0)],
        });
        let solid = |rgba: [u8; 4], format| {
            let texture = device.create_texture_with_data(
                queue,
                &wgpu::TextureDescriptor {
                    label: Some("fallback"),
                    size: wgpu::Extent3d {
                        width: 1,
                        height: 1,
                        depth_or_array_layers: 1,
                    },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format,
                    usage: wgpu::TextureUsages::TEXTURE_BINDING,
                    view_formats: &[],
                },
                wgpu::util::TextureDataOrder::LayerMajor,
                &rgba,
            );
            texture.create_view(&wgpu::TextureViewDescriptor::default())
        };
        Self {
            white_srgb: solid([255; 4], wgpu::TextureFormat::Rgba8UnormSrgb),
            white_linear: solid([255; 4], wgpu::TextureFormat::Rgba8Unorm),
            flat_normal: solid([128, 128, 255, 255], wgpu::TextureFormat::Rgba8Unorm),
            tangent: solid([255, 128, 255, 255], wgpu::TextureFormat::Rgba8Unorm),
            device: device.clone(),
            queue: queue.clone(),
            frame_layout,
            variants: HashMap::new(),
            texture_limit: device.limits().max_sampled_textures_per_shader_stage,
            reduced: false,
            draw_layout,
            morph_layout,
            environment: (
                environment.specular.clone(),
                environment.irradiance.clone(),
                environment.brdf_lut.clone(),
                environment.sheen.clone(),
                environment.sampler.clone(),
            ),
            environment_generation: 0,
            background: environment.background.clone(),
            background_layout,
            pipelines: HashMap::new(),
            wire_pipelines: HashMap::new(),
            meshes: HashMap::new(),
            textures: HashMap::new(),
            samplers: HashMap::new(),
            mips: MipGenerator::new(device),
            materials: HashMap::new(),
            uploads: 0,
        }
    }

    #[cfg(test)]
    pub(crate) fn set_texture_limit(&mut self, limit: u32) {
        self.texture_limit = limit;
    }

    /// The PBR shader variant for `shape`, made on first use.
    fn variant(&mut self, shape: Shape) -> &Variant {
        let device = &self.device;
        let (frame_layout, draw_layout, morph_layout) =
            (&self.frame_layout, &self.draw_layout, &self.morph_layout);
        self.variants.entry(shape).or_insert_with(|| {
            let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("pbr"),
                source: wgpu::ShaderSource::Wgsl(shape.source().into()),
            });
            let mut entries = vec![uniform_entry(0, false)];
            for index in 0..SAMPLERS as u32 {
                entries.push(wgpu::BindGroupLayoutEntry {
                    binding: 1 + index,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                });
            }
            for index in (0..SLOTS.len()).filter(|&i| shape.has(i)) {
                entries.push(wgpu::BindGroupLayoutEntry {
                    binding: TEXTURE_BINDING + index as u32,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                });
            }
            let material_layout =
                device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                    label: Some("material"),
                    entries: &entries,
                });
            let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("pbr"),
                bind_group_layouts: &[
                    Some(frame_layout),
                    Some(&material_layout),
                    Some(draw_layout),
                    Some(morph_layout),
                ],
                ..Default::default()
            });
            Variant {
                shader,
                material_layout,
                pipeline_layout,
            }
        })
    }

    fn pipeline(
        &mut self,
        format: wgpu::TextureFormat,
        topology: Topology,
        blend: bool,
        double_sided: bool,
        shape: Shape,
    ) {
        let key = (format, topology, blend, double_sided, shape);
        if self.pipelines.contains_key(&key) {
            return;
        }
        self.variant(shape);
        let variant = &self.variants[&shape];
        let attributes = wgpu::vertex_attr_array![0 => Float32x3, 1 => Float32x3, 2 => Float32x2, 3 => Float32x2, 4 => Float32x4, 5 => Uint32x4, 6 => Float32x4, 7 => Float32x4];
        let pipeline = self
            .device
            .create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("pbr"),
                layout: Some(&variant.pipeline_layout),
                vertex: wgpu::VertexState {
                    module: &variant.shader,
                    entry_point: Some("vs_main"),
                    compilation_options: Default::default(),
                    buffers: &[Some(wgpu::VertexBufferLayout {
                        array_stride: size_of::<Vertex>() as u64,
                        step_mode: wgpu::VertexStepMode::Vertex,
                        attributes: &attributes,
                    })],
                },
                fragment: Some(wgpu::FragmentState {
                    module: &variant.shader,
                    entry_point: Some("fs_main"),
                    compilation_options: Default::default(),
                    targets: &[Some(wgpu::ColorTargetState {
                        format,
                        blend: blend.then_some(wgpu::BlendState::ALPHA_BLENDING),
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                }),
                primitive: wgpu::PrimitiveState {
                    topology: match topology {
                        Topology::Triangles => wgpu::PrimitiveTopology::TriangleList,
                        Topology::Lines => wgpu::PrimitiveTopology::LineList,
                        Topology::Points => wgpu::PrimitiveTopology::PointList,
                    },
                    front_face: wgpu::FrontFace::Ccw,
                    cull_mode: (topology == Topology::Triangles && !double_sided)
                        .then_some(wgpu::Face::Back),
                    ..Default::default()
                },
                depth_stencil: Some(wgpu::DepthStencilState {
                    format: DEPTH_FORMAT,
                    depth_write_enabled: Some(!blend),
                    depth_compare: Some(wgpu::CompareFunction::Less),
                    stencil: Default::default(),
                    bias: Default::default(),
                }),
                multisample: wgpu::MultisampleState {
                    // The transmission texture is single-sampled.
                    count: if format == TRANSMISSION_FORMAT {
                        1
                    } else {
                        SAMPLES
                    },
                    ..Default::default()
                },
                multiview_mask: None,
                cache: None,
            });
        self.pipelines.insert(key, pipeline);
    }

    /// The pipeline drawing a variant's wires: over the surfaces, or seen `through` them.
    fn wire_pipeline(&mut self, format: wgpu::TextureFormat, through: bool, shape: Shape) {
        let key = (format, through, shape);
        if self.wire_pipelines.contains_key(&key) {
            return;
        }
        self.variant(shape);
        let variant = &self.variants[&shape];
        let attributes = wgpu::vertex_attr_array![0 => Float32x3, 1 => Float32x3, 2 => Float32x2, 3 => Float32x2, 4 => Float32x4, 5 => Uint32x4, 6 => Float32x4, 7 => Float32x4];
        let pipeline = self
            .device
            .create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("wires"),
                layout: Some(&variant.pipeline_layout),
                vertex: wgpu::VertexState {
                    module: &variant.shader,
                    entry_point: Some("vs_wire"),
                    compilation_options: Default::default(),
                    buffers: &[Some(wgpu::VertexBufferLayout {
                        array_stride: size_of::<Vertex>() as u64,
                        step_mode: wgpu::VertexStepMode::Vertex,
                        attributes: &attributes,
                    })],
                },
                fragment: Some(wgpu::FragmentState {
                    module: &variant.shader,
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
                depth_stencil: Some(wgpu::DepthStencilState {
                    format: DEPTH_FORMAT,
                    depth_write_enabled: Some(false),
                    depth_compare: Some(if through {
                        wgpu::CompareFunction::Always
                    } else {
                        wgpu::CompareFunction::LessEqual
                    }),
                    stencil: Default::default(),
                    bias: Default::default(),
                }),
                multisample: wgpu::MultisampleState {
                    count: SAMPLES,
                    ..Default::default()
                },
                multiview_mask: None,
                cache: None,
            });
        self.wire_pipelines.insert(key, pipeline);
    }

    /// Makes the mesh's wires if it has none yet: its triangles' edges, leaving out the
    /// diagonals that split flat polygons (see [`wire_edges`]).
    fn wire(&mut self, key: MeshKey) {
        let Some(mesh) = self.meshes.get_mut(&key) else {
            return;
        };
        if mesh.wire.is_some() || mesh.topology != Topology::Triangles {
            return;
        }
        let (attributes, indices, _) = &mesh._keep;
        let Some((_, positions)) = attributes.iter().find(|(n, _)| n == "POSITION") else {
            return;
        };
        let points: Vec<[f32; 3]> = (0..positions.count())
            .map(|e| [0, 1, 2].map(|i| positions.values.get(e * 3 + i) as f32))
            .collect();
        let source: Vec<u32> = match indices {
            Some(indices) => (0..indices.values.len())
                .map(|i| indices.values.get(i) as u32)
                .collect(),
            None => (0..points.len() as u32).collect(),
        };
        let (_, triangles) = expand(key.3, &source);
        let lines = wire_edges(&points, &triangles);
        if lines.is_empty() {
            return;
        }
        let buffer = self
            .device
            .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("wires"),
                contents: bytemuck::cast_slice(&lines),
                usage: wgpu::BufferUsages::INDEX,
            });
        mesh.wire = Some((buffer, lines.len() as u32));
    }

    /// The cached GPU mesh for a primitive, uploading it if needed. `None` without positions.
    /// `tangent_set` is the UV set to generate MikkTSpace tangents from when the primitive has
    /// none and its material needs a tangent frame. `uv_sets` are the UV sets that feed the two UV
    /// inputs (`renderer_uv_sets`).
    fn mesh(
        &mut self,
        primitive: &Primitive,
        tangent_set: Option<u32>,
        uv_sets: [u32; 2],
    ) -> Option<MeshKey> {
        let key = (
            Arc::as_ptr(&primitive.attributes) as usize,
            primitive
                .indices
                .as_ref()
                .map_or(0, |i| Arc::as_ptr(i) as usize),
            Arc::as_ptr(&primitive.targets) as usize,
            primitive.mode,
            tangent_set.unwrap_or(u32::MAX),
            uv_sets,
        );
        if let Some(mesh) = self.meshes.get_mut(&key) {
            mesh.used = true;
            return Some(key);
        }
        let attribute = |name: &str| {
            primitive
                .attributes
                .iter()
                .find(|(n, _)| n == name)
                .map(|(_, data)| data)
        };
        let positions = attribute("POSITION")?;
        let count = positions.count();
        let component = |data: Option<&SharedData>, element: usize, index: usize, fallback: f32| {
            data.and_then(|data| {
                let width = data.encoding.kind.components();
                (index < width && element < data.count())
                    .then(|| data.values.get(element * width + index) as f32)
            })
            .unwrap_or(fallback)
        };
        let (normals, uv0, uv1, colors, joints, weights) = (
            attribute("NORMAL"),
            attribute(&format!("TEXCOORD_{}", uv_sets[0])),
            attribute(&format!("TEXCOORD_{}", uv_sets[1])),
            attribute("COLOR_0"),
            attribute("JOINTS_0"),
            attribute("WEIGHTS_0"),
        );
        let source: Vec<u32> = match &primitive.indices {
            Some(indices) => (0..indices.values.len())
                .map(|i| indices.values.get(i) as u32)
                .collect(),
            None => (0..count as u32).collect(),
        };
        let (topology, indices) = expand(primitive.mode, &source);
        let tangents = tangents(
            attribute("TANGENT"),
            positions,
            normals,
            tangent_set.and_then(|set| attribute(&format!("TEXCOORD_{set}"))),
            (topology == Topology::Triangles).then_some(&indices[..]),
            count,
        );
        let vertices: Vec<Vertex> = (0..count)
            .map(|e| Vertex {
                position: [0, 1, 2].map(|i| component(Some(positions), e, i, 0.0)),
                normal: [0, 1, 2].map(|i| component(normals, e, i, 0.0)),
                uv0: [0, 1].map(|i| component(uv0, e, i, 0.0)),
                uv1: [0, 1].map(|i| component(uv1, e, i, 0.0)),
                color: [0, 1, 2, 3].map(|i| component(colors, e, i, 1.0)),
                joints: [0, 1, 2, 3].map(|i| component(joints, e, i, 0.0) as u32),
                weights: [0, 1, 2, 3].map(|i| component(weights, e, i, 0.0)),
                tangent: tangents
                    .as_ref()
                    .map_or(mishmesh_mesh::tangents::DEFAULT_TANGENT, |t| t[e]),
            })
            .collect();
        // Morph deltas: per target and vertex, the position's then the normal's, as vec4s.
        let mut morph: Vec<[f32; 4]> = Vec::with_capacity(primitive.targets.len() * count * 2);
        for target in primitive.targets.iter() {
            let delta = |name: &str| target.iter().find(|(n, _)| n == name).map(|(_, d)| d);
            let (position, normal) = (delta("POSITION"), delta("NORMAL"));
            for e in 0..count {
                for data in [position, normal] {
                    let [x, y, z] = [0, 1, 2].map(|i| component(data, e, i, 0.0));
                    morph.push([x, y, z, 0.0]);
                }
            }
        }
        if morph.is_empty() {
            // Storage buffers can't be empty.
            morph.push([0.0; 4]);
        }
        if indices.is_empty() || vertices.is_empty() {
            return None;
        }
        let buffer = |label, contents: &[u8], usage| {
            self.device
                .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                    label: Some(label),
                    contents,
                    usage,
                })
        };
        let morph = buffer(
            "morph targets",
            bytemuck::cast_slice(&morph),
            wgpu::BufferUsages::STORAGE,
        );
        let morph = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("morph targets"),
            layout: &self.morph_layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: morph.as_entire_binding(),
            }],
        });
        let mesh = GpuMesh {
            vertices: buffer(
                "vertices",
                bytemuck::cast_slice(&vertices),
                wgpu::BufferUsages::VERTEX,
            ),
            indices: buffer(
                "indices",
                bytemuck::cast_slice(&indices),
                wgpu::BufferUsages::INDEX,
            ),
            count: indices.len() as u32,
            vertex_count: count as u32,
            topology,
            has_normals: normals.is_some(),
            has_tangents: tangents.is_some(),
            morph,
            targets: primitive.targets.len() as u32,
            used: true,
            wire: None,
            _keep: (
                primitive.attributes.clone(),
                primitive.indices.clone(),
                primitive.targets.clone(),
            ),
        };
        self.meshes.insert(key, mesh);
        self.uploads += 1;
        Some(key)
    }

    /// Makes sure the material's bind group is current; returns (blend, double sided).
    fn material(&mut self, read: &impl Read, handle: Option<Handle<Material>>) -> (bool, bool) {
        let row = handle
            .and_then(|h| read.get_row::<Material>(h).ok())
            .unwrap_or_default();
        let extensions = handle
            .filter(|_| read.has_table::<mishmesh_document::MaterialUnlit>())
            .map_or((1.0, false), |h| {
                mishmesh_document::material_extensions(read, h)
            });
        let pbr_extensions = PbrExtensions::of(read, handle);
        let shape = Shape::new(pbr_extensions.features(), self.texture_limit);
        if shape.is_reduced() && !self.reduced {
            self.reduced = true;
            eprintln!(
                "mishmesh: this GPU allows {} textures per shader stage; some material extension \
                 textures render with their factors only",
                self.texture_limit
            );
        }
        if let Some(material) = self.materials.get_mut(&handle) {
            if material.row == row
                && material.extensions == extensions
                && material.pbr_extensions == pbr_extensions
            {
                material.used = true;
                return (material.blend, material.double_sided);
            }
        }
        let specular = pbr_extensions.specular.clone().unwrap_or_default();
        let clearcoat = pbr_extensions.clearcoat.clone().unwrap_or_default();
        let sheen = pbr_extensions.sheen.clone().unwrap_or_default();
        let anisotropy = pbr_extensions.anisotropy.clone().unwrap_or_default();
        let iridescence = pbr_extensions.iridescence.clone().unwrap_or_default();
        let transmission = pbr_extensions.transmission.clone().unwrap_or_default();
        let volume = pbr_extensions.volume.clone().unwrap_or_default();
        let diffuse_transmission = pbr_extensions
            .diffuse_transmission
            .clone()
            .unwrap_or_default();
        // Every slot's texture reference, in `SLOTS` order.
        let textures: [&Option<TextureRef>; SLOTS.len()] = [
            &row.base_color_texture,
            &row.metallic_roughness_texture,
            &row.normal_texture,
            &row.occlusion_texture,
            &row.emissive_texture,
            &specular.specular_texture,
            &specular.specular_color_texture,
            &clearcoat.clearcoat_texture,
            &clearcoat.clearcoat_roughness_texture,
            &clearcoat.clearcoat_normal_texture,
            &sheen.sheen_color_texture,
            &sheen.sheen_roughness_texture,
            &anisotropy.anisotropy_texture,
            &iridescence.iridescence_texture,
            &iridescence.iridescence_thickness_texture,
            &transmission.transmission_texture,
            &volume.thickness_texture,
            &diffuse_transmission.diffuse_transmission_texture,
            &diffuse_transmission.diffuse_transmission_color_texture,
        ];
        // The variant's slots' textures (uploaded on first use) and samplers.
        let resolved: Vec<_> = SLOTS
            .iter()
            .zip(textures)
            .enumerate()
            .map(|(index, (slot, texture))| {
                shape
                    .has(index)
                    .then(|| self.texture(read, texture, slot.srgb))
            })
            .collect();
        // The distinct samplers of the slots with textures, the first `SAMPLERS` of them; slots
        // past those, and slots without textures, use the first.
        let mut samplers: Vec<SamplerKey> = Vec::new();
        for (_, key) in resolved.iter().flatten().filter(|(t, _)| t.is_some()) {
            if !samplers.contains(key) && samplers.len() < SAMPLERS {
                samplers.push(*key);
            }
        }
        let sampler_index = |key: &SamplerKey| samplers.iter().position(|k| k == key).unwrap_or(0);
        // A transform's texCoord overrides the reference's own UV set; the shader picks the UV
        // input the mesh fed that set into.
        let inputs = handle.map_or([0, 1], |h| mishmesh_document::renderer_uv_sets(read, h));
        let uv_set = |t: &Option<mishmesh_document::TextureRef>| {
            t.as_ref().map_or(0, |t| {
                let set = mishmesh_document::texture_set(t);
                inputs.iter().position(|&input| input == set).unwrap_or(0) as u32
            })
        };
        let uniform = MaterialUniform {
            base_color: row.base_color_factor,
            emissive: (Vec3::from(row.emissive_factor) * extensions.0)
                .extend(0.0)
                .to_array(),
            params: [
                row.metallic_factor,
                row.roughness_factor,
                row.normal_scale,
                row.occlusion_strength,
            ],
            alpha: [
                row.alpha_cutoff,
                match row.alpha_mode {
                    AlphaMode::Opaque => 0.0,
                    AlphaMode::Mask => 1.0,
                    AlphaMode::Blend => 2.0,
                },
                if extensions.1 { 1.0 } else { 0.0 },
                0.0,
            ],
            ior_specular: [
                pbr_extensions.ior.as_ref().map_or(1.5, |i| i.ior),
                specular.specular_factor,
                0.0,
                0.0,
            ],
            specular_color: Vec3::from(specular.specular_color_factor)
                .extend(0.0)
                .to_array(),
            // A material without the extension has no clearcoat (strength 0) and no sheen
            // (black), whatever its variant.
            clearcoat: [
                pbr_extensions
                    .clearcoat
                    .as_ref()
                    .map_or(0.0, |c| c.clearcoat_factor),
                clearcoat.clearcoat_roughness_factor,
                clearcoat.clearcoat_normal_scale,
                0.0,
            ],
            sheen: Vec3::from(
                pbr_extensions
                    .sheen
                    .as_ref()
                    .map_or([0.0; 3], |s| s.sheen_color_factor),
            )
            .extend(sheen.sheen_roughness_factor)
            .to_array(),
            anisotropy: [
                anisotropy.anisotropy_strength,
                anisotropy.anisotropy_rotation.cos(),
                anisotropy.anisotropy_rotation.sin(),
                0.0,
            ],
            iridescence: [
                iridescence.iridescence_factor,
                iridescence.iridescence_ior,
                iridescence.iridescence_thickness_minimum,
                iridescence.iridescence_thickness_maximum,
            ],
            transmission: [
                transmission.transmission_factor,
                volume.thickness_factor,
                volume.attenuation_distance.unwrap_or(0.0),
                pbr_extensions
                    .dispersion
                    .as_ref()
                    .map_or(0.0, |d| d.dispersion),
            ],
            attenuation_color: Vec3::from(volume.attenuation_color).extend(0.0).to_array(),
            diffuse_transmission: Vec3::from(
                diffuse_transmission.diffuse_transmission_color_factor,
            )
            .extend(diffuse_transmission.diffuse_transmission_factor)
            .to_array(),
            uv_sets: {
                let mut sets = [[0u32; 4]; SLOT_CAPACITY / 4];
                for (slot, texture) in textures.iter().enumerate() {
                    sets[slot / 4][slot % 4] = uv_set(texture);
                }
                sets
            },
            samplers: {
                let mut indices = [[0u32; 4]; SLOT_CAPACITY / 4];
                for (slot, resolved) in resolved.iter().enumerate() {
                    if let Some((Some(_), key)) = resolved {
                        indices[slot / 4][slot % 4] = sampler_index(key) as u32;
                    }
                }
                indices
            },
            transforms: {
                let mut rows = [[0.0f32; 4]; SLOT_CAPACITY * 2];
                for (slot, texture) in textures.iter().enumerate() {
                    let [r0, r1] = texture
                        .as_ref()
                        .and_then(|t| t.transform)
                        .unwrap_or_default()
                        .matrix();
                    rows[slot * 2] = [r0[0], r0[1], r0[2], 0.0];
                    rows[slot * 2 + 1] = [r1[0], r1[1], r1[2], 0.0];
                }
                rows
            },
        };
        let buffer = self
            .device
            .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("material"),
                contents: bytemuck::bytes_of(&uniform),
                usage: wgpu::BufferUsages::UNIFORM,
            });
        self.variant(shape);
        let default_sampler = SamplerKey::of(&Sampler::default());
        self.sampler(default_sampler);
        let mut entries = vec![wgpu::BindGroupEntry {
            binding: 0,
            resource: buffer.as_entire_binding(),
        }];
        for index in 0..SAMPLERS {
            let key = samplers.get(index).unwrap_or(&default_sampler);
            entries.push(wgpu::BindGroupEntry {
                binding: 1 + index as u32,
                resource: wgpu::BindingResource::Sampler(&self.samplers[key]),
            });
        }
        for (index, (slot, resolved)) in SLOTS.iter().zip(&resolved).enumerate() {
            let Some((texture, _)) = resolved else {
                continue;
            };
            let fallback = match (slot.fallback, slot.srgb) {
                (Fallback::FlatNormal, _) => &self.flat_normal,
                (Fallback::Tangent, _) => &self.tangent,
                (Fallback::White, true) => &self.white_srgb,
                (Fallback::White, false) => &self.white_linear,
            };
            let view = texture
                .and_then(|key| self.textures.get(&key))
                .map_or(fallback, |t| &t.view);
            entries.push(wgpu::BindGroupEntry {
                binding: TEXTURE_BINDING + index as u32,
                resource: wgpu::BindingResource::TextureView(view),
            });
        }
        let bind_group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("material"),
            layout: &self.variants[&shape].material_layout,
            entries: &entries,
        });
        let blend = row.alpha_mode == AlphaMode::Blend;
        let double_sided = row.double_sided;
        self.materials.insert(
            handle,
            GpuMaterial {
                extensions,
                pbr_extensions,
                shape,
                row,
                bind_group,
                blend,
                double_sided,
                used: true,
            },
        );
        (blend, double_sided)
    }

    /// The texture (if it decodes) and sampler for a material slot.
    fn texture(
        &mut self,
        read: &impl Read,
        slot: &Option<TextureRef>,
        srgb: bool,
    ) -> (Option<(usize, bool)>, SamplerKey) {
        let texture = slot
            .as_ref()
            .and_then(|slot| read.get_row::<Texture>(slot.texture).ok());
        let sampler = texture
            .as_ref()
            .and_then(|t| t.sampler)
            .and_then(|s| read.get_row::<Sampler>(s).ok())
            .unwrap_or_default();
        let sampler_key = SamplerKey::of(&sampler);
        self.sampler(sampler_key);
        let data = texture
            .and_then(|t| mishmesh_document::texture_image(read, &t, slot.as_ref()?.texture))
            .and_then(|image| read.get(Image::DATA, image).ok().cloned());
        let Some(data) = data else {
            return (None, sampler_key);
        };
        let key = (Arc::as_ptr(&data) as usize, srgb);
        if let Some(texture) = self.textures.get_mut(&key) {
            texture.used = true;
            return (Some(key), sampler_key);
        }
        let Ok(image) = image::load_from_memory(&data) else {
            return (None, sampler_key);
        };
        let image = image.to_rgba8();
        let (width, height) = image.dimensions();
        let format = if srgb {
            wgpu::TextureFormat::Rgba8UnormSrgb
        } else {
            wgpu::TextureFormat::Rgba8Unorm
        };
        let size = wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        };
        let texture = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("image"),
            size,
            mip_level_count: mipmap::level_count(width, height),
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::TEXTURE_BINDING
                | wgpu::TextureUsages::COPY_DST
                | wgpu::TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
        });
        self.queue.write_texture(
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
        self.mips.generate(&self.device, &self.queue, &texture);
        self.uploads += 1;
        self.textures.insert(
            key,
            GpuTexture {
                view: texture.create_view(&wgpu::TextureViewDescriptor::default()),
                used: true,
                _keep: data,
            },
        );
        (Some(key), sampler_key)
    }

    fn sampler(&mut self, key: SamplerKey) {
        if !self.samplers.contains_key(&key) {
            let sampler = self.device.create_sampler(&sampler_descriptor(key));
            self.samplers.insert(key, sampler);
        }
    }
}

impl Resources {
    /// Lights everything with `environment` from the next frame on.
    pub(crate) fn set_environment(&mut self, environment: &Environment) {
        self.environment = (
            environment.specular.clone(),
            environment.irradiance.clone(),
            environment.brdf_lut.clone(),
            environment.sheen.clone(),
            environment.sampler.clone(),
        );
        self.background = environment.background.clone();
        self.environment_generation += 1;
    }
}

impl Renderer {
    pub fn new(resources: Arc<Mutex<Resources>>, format: wgpu::TextureFormat) -> Self {
        let shared = resources.lock().expect("no draw panicked");
        let device = shared.device.clone();
        let splats = crate::splats::SplatRenderer::new(&device, format);
        let queue = shared.queue.clone();
        let frame_uniform = |label| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(label),
                size: size_of::<FrameUniform>() as u64,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            })
        };
        let (frame_buffer, linear_frame_buffer) =
            (frame_uniform("frame"), frame_uniform("linear frame"));
        let light_buffer = Self::buffer(
            &device,
            "lights",
            4 * size_of::<GpuLight>() as u64,
            wgpu::BufferUsages::STORAGE,
        );
        let draw_buffer = Self::buffer(
            &device,
            "draws",
            64 * DRAW_STRIDE,
            wgpu::BufferUsages::UNIFORM,
        );
        let joint_buffer = Self::buffer(&device, "joints", 64 * 64, wgpu::BufferUsages::STORAGE);
        let weight_buffer = Self::buffer(
            &device,
            "morph weights",
            64 * 4,
            wgpu::BufferUsages::STORAGE,
        );
        let draw_bind_group = Self::draw_bind_group(
            &device,
            &shared.draw_layout,
            &draw_buffer,
            &joint_buffer,
            &weight_buffer,
        );
        let overlay_pipeline =
            Self::overlay_pipeline(&device, &shared.frame_layout, format, "vs_main");
        let screen_pipeline =
            Self::overlay_pipeline(&device, &shared.frame_layout, format, "vs_screen");
        let grid_pipeline = Self::grid_pipeline(&device, &shared.frame_layout, format);
        let background_pipeline = Self::background_pipeline(&device, &shared, format, SAMPLES);
        let transmission_background_pipeline =
            Self::background_pipeline(&device, &shared, TRANSMISSION_FORMAT, 1);
        drop(shared);
        Self {
            resources,
            device,
            queue,
            format,
            overlay_pipeline,
            screen_pipeline,
            grid_pipeline,
            background_pipeline,
            transmission_background_pipeline,
            background_bind_group: None,
            frame_buffer,
            linear_frame_buffer,
            light_buffer,
            light_capacity: 4,
            frame_bind_group: None,
            environment_generation: 0,
            draw_buffer,
            draw_capacity: 64,
            joint_buffer,
            joint_capacity: 64,
            weight_buffer,
            weight_capacity: 64,
            draw_bind_group,
            targets: None,
            edit: None,
            splats,
        }
    }

    /// The environment behind the scene: drawn first, over the whole view, without touching
    /// depth.
    fn background_pipeline(
        device: &wgpu::Device,
        shared: &Resources,
        format: wgpu::TextureFormat,
        samples: u32,
    ) -> wgpu::RenderPipeline {
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("background"),
            source: wgpu::ShaderSource::Wgsl(
                concat!(include_str!("brdf.wgsl"), include_str!("background.wgsl")).into(),
            ),
        });
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("background"),
            bind_group_layouts: &[Some(&shared.frame_layout), Some(&shared.background_layout)],
            ..Default::default()
        });
        device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("background"),
            layout: Some(&layout),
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
                    blend: None,
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: Some(wgpu::DepthStencilState {
                format: DEPTH_FORMAT,
                depth_write_enabled: Some(false),
                depth_compare: Some(wgpu::CompareFunction::Always),
                stencil: Default::default(),
                bias: Default::default(),
            }),
            multisample: wgpu::MultisampleState {
                count: samples,
                ..Default::default()
            },
            multiview_mask: None,
            cache: None,
        })
    }

    /// The ground grid: depth-tested against the scene but never writing depth, so meshes hide it
    /// and transparent ones blend over it.
    fn grid_pipeline(
        device: &wgpu::Device,
        frame_layout: &wgpu::BindGroupLayout,
        format: wgpu::TextureFormat,
    ) -> wgpu::RenderPipeline {
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("grid"),
            source: wgpu::ShaderSource::Wgsl(include_str!("grid.wgsl").into()),
        });
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("grid"),
            bind_group_layouts: &[Some(frame_layout)],
            ..Default::default()
        });
        device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("grid"),
            layout: Some(&layout),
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
    }

    /// Overlay triangles in world space (`vs_main`) or in normalised device coordinates
    /// (`vs_screen`).
    fn overlay_pipeline(
        device: &wgpu::Device,
        frame_layout: &wgpu::BindGroupLayout,
        format: wgpu::TextureFormat,
        entry_point: &str,
    ) -> wgpu::RenderPipeline {
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("overlay"),
            source: wgpu::ShaderSource::Wgsl(include_str!("overlay.wgsl").into()),
        });
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("overlay"),
            bind_group_layouts: &[Some(frame_layout)],
            ..Default::default()
        });
        let attributes = wgpu::vertex_attr_array![0 => Float32x3, 1 => Float32x4];
        device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("overlay"),
            layout: Some(&layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some(entry_point),
                compilation_options: Default::default(),
                buffers: &[Some(wgpu::VertexBufferLayout {
                    array_stride: size_of::<OverlayVertex>() as u64,
                    step_mode: wgpu::VertexStepMode::Vertex,
                    attributes: &attributes,
                })],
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
            // Always on top of the scene.
            depth_stencil: Some(wgpu::DepthStencilState {
                format: DEPTH_FORMAT,
                depth_write_enabled: Some(false),
                depth_compare: Some(wgpu::CompareFunction::Always),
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
    }

    fn buffer(
        device: &wgpu::Device,
        label: &str,
        size: u64,
        usage: wgpu::BufferUsages,
    ) -> wgpu::Buffer {
        device.create_buffer(&wgpu::BufferDescriptor {
            label: Some(label),
            size,
            usage: usage | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        })
    }

    /// The frame's bind group: its uniform, the environment, the lights and the opaque scene
    /// for transmission.
    fn frame_bind_group(
        device: &wgpu::Device,
        shared: &Resources,
        frame_buffer: &wgpu::Buffer,
        light_buffer: &wgpu::Buffer,
        transmission: &wgpu::TextureView,
    ) -> wgpu::BindGroup {
        let (specular, irradiance, brdf_lut, sheen, sampler) = &shared.environment;
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("frame"),
            layout: &shared.frame_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: frame_buffer.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(specular),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::TextureView(irradiance),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: wgpu::BindingResource::TextureView(brdf_lut),
                },
                wgpu::BindGroupEntry {
                    binding: 4,
                    resource: wgpu::BindingResource::Sampler(sampler),
                },
                wgpu::BindGroupEntry {
                    binding: 5,
                    resource: light_buffer.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 6,
                    resource: wgpu::BindingResource::TextureView(sheen),
                },
                wgpu::BindGroupEntry {
                    binding: 7,
                    resource: wgpu::BindingResource::TextureView(transmission),
                },
            ],
        })
    }

    fn draw_bind_group(
        device: &wgpu::Device,
        layout: &wgpu::BindGroupLayout,
        draws: &wgpu::Buffer,
        joints: &wgpu::Buffer,
        weights: &wgpu::Buffer,
    ) -> wgpu::BindGroup {
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("draws"),
            layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                        buffer: draws,
                        offset: 0,
                        size: wgpu::BufferSize::new(size_of::<DrawUniform>() as u64),
                    }),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: joints.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: weights.as_entire_binding(),
                },
            ],
        })
    }

    /// Draws the document's shown scene into `target` (`size` pixels, the renderer's format),
    /// highlighting `selection` (active node last) and drawing `overlay` triangles on top.
    pub fn draw(
        &mut self,
        read: &impl Read,
        camera: &OrbitCamera,
        target: &wgpu::TextureView,
        size: (u32, u32),
        overlays: &Overlays,
    ) {
        // Animated properties (KHR_animation_pointer) show at their pose.
        let posed = mishmesh_runtime::posed::Posed::new(read);
        let read = &posed;
        let Overlays {
            selection,
            gizmo: overlay,
            screen,
            grid,
            edit,
            lighting,
            display,
            weights: painted,
        } = *overlays;
        let size = (size.0.max(1), size.1.max(1));
        self.ensure_targets(size);
        let resources = Arc::clone(&self.resources);
        let mut resources = resources.lock().expect("no draw panicked");
        let res = &mut *resources;
        for mesh in res.meshes.values_mut() {
            mesh.used = false;
        }
        for texture in res.textures.values_mut() {
            texture.used = false;
        }
        for material in res.materials.values_mut() {
            material.used = false;
        }

        let view = camera.view();
        let view_proj = camera.projection(size.0 as f32 / size.1 as f32) * view;
        let mut calls = Vec::new();
        // Every skin's joint matrices (each skin once) and every draw's morph weights.
        let mut joints: Vec<Mat4> = Vec::new();
        let mut skins: HashMap<Handle<mishmesh_document::Skin>, (u32, u32)> = HashMap::new();
        let mut weights: Vec<f32> = Vec::new();
        let mut splat_items = Vec::new();
        for item in scene::extract(read) {
            if let Some(splats) = item.splats {
                splat_items.push(crate::splats::SplatItem {
                    attributes: item.primitive.attributes,
                    splats,
                    world: item.world,
                });
                continue;
            }
            let tangent_set = item
                .primitive
                .material
                .and_then(|m| mishmesh_document::tangent_set(read, m));
            let uv_sets = item
                .primitive
                .material
                .map_or([0, 1], |m| mishmesh_document::renderer_uv_sets(read, m));
            let Some(mesh) = res.mesh(&item.primitive, tangent_set, uv_sets) else {
                continue;
            };
            let material = item.primitive.material;
            let (blend, _) = res.material(read, material);
            let depth = view.transform_point3(item.world.w_axis.truncate()).z;
            let highlight = match selection.iter().position(|&node| node == item.node) {
                Some(index) if index + 1 == selection.len() => 2,
                Some(_) => 1,
                None => 0,
            };
            let skin = crate::deform::skin_of(read, &item).map(|skin| {
                *skins.entry(skin).or_insert_with(|| {
                    let matrices = crate::deform::joint_matrices(read, skin);
                    let range = (joints.len() as u32, matrices.len() as u32);
                    joints.extend(matrices);
                    range
                })
            });
            let morph = crate::deform::morph_weights(read, &item);
            let deform = [
                skin.map_or(0, |(first, _)| first),
                skin.map_or(0, |(_, count)| count),
                weights.len() as u32,
                morph.len() as u32,
            ];
            weights.extend(morph);
            calls.push(DrawCall {
                highlight,
                paint: painted
                    .filter(|&(node, _)| node == item.node)
                    .map(|(_, joint)| joint),
                deform,
                mesh,
                material,
                world: item.world,
                blend,
                depth,
            });
        }
        res.meshes.retain(|_, mesh| mesh.used);
        res.textures.retain(|_, texture| texture.used);
        res.materials.retain(|_, material| material.used);
        // Opaque first, transmissive after them (they see the opaque scene through themselves);
        // blended back to front (more negative view z is further away).
        let transmissive = |call: &DrawCall| {
            !call.blend
                && res.materials[&call.material]
                    .shape
                    .features
                    .contains(Features::TRANSMISSION)
        };
        calls.sort_by(|a, b| {
            (a.blend, transmissive(a))
                .cmp(&(b.blend, transmissive(b)))
                .then(if a.blend {
                    a.depth.total_cmp(&b.depth)
                } else {
                    std::cmp::Ordering::Equal
                })
        });
        let opaque = calls
            .iter()
            .take_while(|call| !call.blend && !transmissive(call))
            .count();
        let refracting = calls.iter().take_while(|call| !call.blend).count() - opaque;

        let lights: Vec<GpuLight> = if lighting.scene_lights {
            crate::lights::scene_lights(read)
                .iter()
                .map(GpuLight::from)
                .collect()
        } else {
            Vec::new()
        };
        if lights.len() as u64 > self.light_capacity {
            self.light_capacity = (lights.len() as u64).next_power_of_two();
            self.light_buffer = Self::buffer(
                &self.device,
                "lights",
                self.light_capacity * size_of::<GpuLight>() as u64,
                wgpu::BufferUsages::STORAGE,
            );
            self.frame_bind_group = None;
        }
        if self.environment_generation != res.environment_generation {
            self.environment_generation = res.environment_generation;
            self.frame_bind_group = None;
            self.background_bind_group = None;
        }
        let background_bind_group = lighting.background.then(|| {
            self.background_bind_group
                .get_or_insert_with(|| {
                    self.device.create_bind_group(&wgpu::BindGroupDescriptor {
                        label: Some("background"),
                        layout: &res.background_layout,
                        entries: &[
                            wgpu::BindGroupEntry {
                                binding: 0,
                                resource: wgpu::BindingResource::TextureView(&res.background),
                            },
                            wgpu::BindGroupEntry {
                                binding: 1,
                                resource: wgpu::BindingResource::Sampler(&res.environment.4),
                            },
                        ],
                    })
                })
                .clone()
        });
        let targets = self.targets.as_ref().expect("ensured above");
        let (frame_bind_group, linear_bind_group) = self
            .frame_bind_group
            .get_or_insert_with(|| {
                let group = |frame, transmission| {
                    Self::frame_bind_group(
                        &self.device,
                        res,
                        frame,
                        &self.light_buffer,
                        transmission,
                    )
                };
                (
                    group(&self.frame_buffer, &targets.transmission_view),
                    group(&self.linear_frame_buffer, &res.white_srgb),
                )
            })
            .clone();
        if !lights.is_empty() {
            self.queue
                .write_buffer(&self.light_buffer, 0, bytemuck::cast_slice(&lights));
        }
        let sky = sky_basis(camera, size.0 as f32 / size.1 as f32);
        for (buffer, linear) in [(&self.frame_buffer, 0.0), (&self.linear_frame_buffer, 1.0)] {
            self.queue.write_buffer(
                buffer,
                0,
                bytemuck::bytes_of(&FrameUniform {
                    view_proj: view_proj.to_cols_array_2d(),
                    camera: camera.eye().extend(1.0).to_array(),
                    environment: [
                        if lighting.studio { 1.0 } else { 0.0 },
                        (environment::SPECULAR_LEVELS - 1) as f32,
                        lights.len() as f32,
                        linear,
                    ],
                    target: camera.target.extend(camera.distance).to_array(),
                    grid: [grid_plane(camera), 0.0, 0.0, 0.0],
                    sky_right: sky[0],
                    sky_up: sky[1],
                    sky_forward: sky[2],
                }),
            );
        }
        let mut regrow = false;
        if calls.len() as u64 > self.draw_capacity {
            self.draw_capacity = (calls.len() as u64).next_power_of_two();
            self.draw_buffer = Self::buffer(
                &self.device,
                "draws",
                self.draw_capacity * DRAW_STRIDE,
                wgpu::BufferUsages::UNIFORM,
            );
            regrow = true;
        }
        if joints.len() as u64 > self.joint_capacity {
            self.joint_capacity = (joints.len() as u64).next_power_of_two();
            self.joint_buffer = Self::buffer(
                &self.device,
                "joints",
                self.joint_capacity * 64,
                wgpu::BufferUsages::STORAGE,
            );
            regrow = true;
        }
        if weights.len() as u64 > self.weight_capacity {
            self.weight_capacity = (weights.len() as u64).next_power_of_two();
            self.weight_buffer = Self::buffer(
                &self.device,
                "morph weights",
                self.weight_capacity * 4,
                wgpu::BufferUsages::STORAGE,
            );
            regrow = true;
        }
        if regrow {
            self.draw_bind_group = Self::draw_bind_group(
                &self.device,
                &res.draw_layout,
                &self.draw_buffer,
                &self.joint_buffer,
                &self.weight_buffer,
            );
        }
        if !joints.is_empty() {
            let columns: Vec<[f32; 16]> = joints.iter().map(Mat4::to_cols_array).collect();
            self.queue
                .write_buffer(&self.joint_buffer, 0, bytemuck::cast_slice(&columns));
        }
        if !weights.is_empty() {
            self.queue
                .write_buffer(&self.weight_buffer, 0, bytemuck::cast_slice(&weights));
        }
        let mut draws = vec![0u8; calls.len() * DRAW_STRIDE as usize];
        for (index, call) in calls.iter().enumerate() {
            let mesh = &res.meshes[&call.mesh];
            let uniform = DrawUniform {
                model: call.world.to_cols_array_2d(),
                normal: call.world.inverse().transpose().to_cols_array_2d(),
                flags: [
                    u32::from(mesh.has_normals),
                    u32::from(mesh.topology != Topology::Triangles),
                    call.highlight,
                    u32::from(display.uv_checker)
                        | (u32::from(display.wireframe_only) << 1)
                        | (u32::from(call.paint.is_some()) << 2)
                        | (u32::from(mesh.has_tangents) << 3),
                ],
                deform: call.deform,
                mesh: [mesh.vertex_count, mesh.targets, call.paint.unwrap_or(0), 0],
                _pad: [0.0; 20],
            };
            let start = index * DRAW_STRIDE as usize;
            draws[start..start + size_of::<DrawUniform>()]
                .copy_from_slice(bytemuck::bytes_of(&uniform));
        }
        if !draws.is_empty() {
            self.queue.write_buffer(&self.draw_buffer, 0, &draws);
        }

        for call in &calls {
            let topology = res.meshes[&call.mesh].topology;
            let material = &res.materials[&call.material];
            let (double_sided, shape) = (material.double_sided, material.shape);
            res.pipeline(self.format, topology, call.blend, double_sided, shape);
        }
        let wires = display.wireframe || display.wireframe_only;
        if wires {
            for call in &calls {
                let shape = res.materials[&call.material].shape;
                res.wire_pipeline(self.format, display.wireframe_only, shape);
                res.wire(call.mesh);
            }
        }
        if refracting > 0 {
            for call in &calls[..opaque] {
                let topology = res.meshes[&call.mesh].topology;
                let material = &res.materials[&call.material];
                let (double_sided, shape) = (material.double_sided, material.shape);
                res.pipeline(TRANSMISSION_FORMAT, topology, false, double_sided, shape);
            }
        }

        let vertices = |label, vertices: &[OverlayVertex]| {
            (!vertices.is_empty()).then(|| {
                self.device
                    .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                        label: Some(label),
                        contents: bytemuck::cast_slice(vertices),
                        usage: wgpu::BufferUsages::VERTEX,
                    })
            })
        };
        let overlay_buffer = vertices("overlay", overlay);
        let screen_buffer = vertices("screen overlay", screen);

        if let Some(edit) = edit {
            let (device, queue, format) = (&self.device, &self.queue, self.format);
            self.edit
                .get_or_insert_with(|| EditRenderer::new(device, queue, &res.frame_layout, format))
                .prepare(edit, size, display.wireframe_only);
        }

        let splats = self
            .splats
            .prepare(&self.device, &self.queue, &splat_items, camera, size);
        let targets = self.targets.as_ref().expect("ensured above");
        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("viewport"),
            });
        // With transmissive surfaces, the opaque scene first goes into the transmission texture,
        // in linear light, whose mips they then sample (as the glTF Sample Viewer does).
        if refracting > 0 {
            {
                let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("transmission"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &targets.transmission_top,
                        depth_slice: None,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Clear(untone_mapped(BACKGROUND)),
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                        view: &targets.transmission_depth,
                        depth_ops: Some(wgpu::Operations {
                            load: wgpu::LoadOp::Clear(1.0),
                            store: wgpu::StoreOp::Discard,
                        }),
                        stencil_ops: None,
                    }),
                    ..Default::default()
                });
                pass.set_bind_group(0, &linear_bind_group, &[]);
                if let Some(background) = &background_bind_group {
                    self.draw_background(
                        &mut pass,
                        &self.transmission_background_pipeline,
                        background,
                    );
                }
                self.draw_calls(&mut pass, res, &calls, 0..opaque, TRANSMISSION_FORMAT);
            }
            self.queue.submit([encoder.finish()]);
            res.mips
                .generate(&self.device, &self.queue, &targets.transmission);
            encoder = self
                .device
                .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                    label: Some("viewport"),
                });
        }
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("scene"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &targets.color,
                    depth_slice: None,
                    resolve_target: Some(target),
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(BACKGROUND),
                        store: wgpu::StoreOp::Discard,
                    },
                })],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &targets.depth,
                    depth_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Clear(1.0),
                        store: wgpu::StoreOp::Discard,
                    }),
                    stencil_ops: None,
                }),
                ..Default::default()
            });
            pass.set_bind_group(0, &frame_bind_group, &[]);
            if let Some(background) = &background_bind_group {
                self.draw_background(&mut pass, &self.background_pipeline, background);
            }
            let solid = opaque + refracting;
            if display.wireframe_only {
                // Only lines and points keep their own look; surfaces are their wires.
                if grid {
                    self.draw_grid(&mut pass);
                }
                self.draw_wires(&mut pass, res, &calls, true);
            } else {
                self.draw_calls(&mut pass, res, &calls, 0..solid, self.format);
                if grid {
                    self.draw_grid(&mut pass);
                }
                self.splats.draw(&mut pass, &splats);
                self.draw_calls(&mut pass, res, &calls, solid..calls.len(), self.format);
                if display.wireframe {
                    self.draw_wires(&mut pass, res, &calls, false);
                }
            }
            if let (Some(edit), Some(renderer)) = (edit, &self.edit) {
                renderer.draw(&mut pass, edit.domain);
            }
            if let Some(buffer) = &overlay_buffer {
                pass.set_pipeline(&self.overlay_pipeline);
                pass.set_vertex_buffer(0, buffer.slice(..));
                pass.draw(0..overlay.len() as u32, 0..1);
            }
            if let Some(buffer) = &screen_buffer {
                pass.set_pipeline(&self.screen_pipeline);
                pass.set_vertex_buffer(0, buffer.slice(..));
                pass.draw(0..screen.len() as u32, 0..1);
            }
        }
        self.queue.submit([encoder.finish()]);
    }

    fn draw_calls(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        res: &Resources,
        calls: &[DrawCall],
        range: std::ops::Range<usize>,
        format: wgpu::TextureFormat,
    ) {
        for index in range {
            let call = &calls[index];
            let mesh = &res.meshes[&call.mesh];
            let material = &res.materials[&call.material];
            pass.set_pipeline(
                &res.pipelines[&(
                    format,
                    mesh.topology,
                    call.blend,
                    material.double_sided,
                    material.shape,
                )],
            );
            pass.set_bind_group(1, &material.bind_group, &[]);
            pass.set_bind_group(
                2,
                &self.draw_bind_group,
                &[(index as u64 * DRAW_STRIDE) as u32],
            );
            pass.set_bind_group(3, &mesh.morph, &[]);
            pass.set_vertex_buffer(0, mesh.vertices.slice(..));
            pass.set_index_buffer(mesh.indices.slice(..), wgpu::IndexFormat::Uint32);
            pass.draw_indexed(0..mesh.count, 0, 0..1);
        }
    }

    /// Every triangle mesh's wires (see `Resources::wire`), over the surfaces or seen through.
    fn draw_wires(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        res: &Resources,
        calls: &[DrawCall],
        through: bool,
    ) {
        for (index, call) in calls.iter().enumerate() {
            let mesh = &res.meshes[&call.mesh];
            let Some((wire, count)) = &mesh.wire else {
                continue;
            };
            let material = &res.materials[&call.material];
            pass.set_pipeline(&res.wire_pipelines[&(self.format, through, material.shape)]);
            pass.set_bind_group(1, &material.bind_group, &[]);
            pass.set_bind_group(
                2,
                &self.draw_bind_group,
                &[(index as u64 * DRAW_STRIDE) as u32],
            );
            pass.set_bind_group(3, &mesh.morph, &[]);
            pass.set_vertex_buffer(0, mesh.vertices.slice(..));
            pass.set_index_buffer(wire.slice(..), wgpu::IndexFormat::Uint32);
            pass.draw_indexed(0..*count, 0, 0..1);
        }
    }

    /// First in its pass, with no depth test or write, so everything drawn after covers it.
    fn draw_background(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        pipeline: &wgpu::RenderPipeline,
        background: &wgpu::BindGroup,
    ) {
        pass.set_pipeline(pipeline);
        pass.set_bind_group(1, background, &[]);
        pass.draw(0..3, 0..1);
    }

    fn draw_grid(&self, pass: &mut wgpu::RenderPass<'_>) {
        pass.set_pipeline(&self.grid_pipeline);
        pass.draw(0..6, 0..1);
    }

    fn ensure_targets(&mut self, size: (u32, u32)) {
        if self.targets.as_ref().is_some_and(|t| t.size == size) {
            return;
        }
        let texture = |format, label| {
            self.device
                .create_texture(&wgpu::TextureDescriptor {
                    label: Some(label),
                    size: wgpu::Extent3d {
                        width: size.0,
                        height: size.1,
                        depth_or_array_layers: 1,
                    },
                    mip_level_count: 1,
                    sample_count: SAMPLES,
                    dimension: wgpu::TextureDimension::D2,
                    format,
                    usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
                    view_formats: &[],
                })
                .create_view(&wgpu::TextureViewDescriptor::default())
        };
        let transmission = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("transmission"),
            size: wgpu::Extent3d {
                width: size.0,
                height: size.1,
                depth_or_array_layers: 1,
            },
            mip_level_count: mipmap::level_count(size.0, size.1),
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: TRANSMISSION_FORMAT,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        let transmission_depth = self
            .device
            .create_texture(&wgpu::TextureDescriptor {
                label: Some("transmission depth"),
                size: wgpu::Extent3d {
                    width: size.0,
                    height: size.1,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: DEPTH_FORMAT,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
                view_formats: &[],
            })
            .create_view(&wgpu::TextureViewDescriptor::default());
        self.targets = Some(Targets {
            size,
            color: texture(self.format, "msaa colour"),
            depth: texture(DEPTH_FORMAT, "depth"),
            transmission_view: transmission.create_view(&wgpu::TextureViewDescriptor::default()),
            transmission_top: transmission.create_view(&wgpu::TextureViewDescriptor {
                base_mip_level: 0,
                mip_level_count: Some(1),
                ..Default::default()
            }),
            transmission,
            transmission_depth,
        });
        self.frame_bind_group = None;
    }
}

/// A triangle list's edges as line-list indices, each once. An edge between two triangles is left
/// out when they lie in one plane and it's the longest side of both: the diagonal splitting a
/// flat quad, so polygon meshes show their polygons. Vertices at the same place count as one, so
/// UV and normal seams don't break edges apart.
pub(crate) fn wire_edges(points: &[[f32; 3]], triangles: &[u32]) -> Vec<u32> {
    use glam::Vec3;
    let key = |p: [f32; 3]| p.map(|v| (f64::from(v) * 1e5).round() as i64);
    let mut welded: HashMap<[i64; 3], u32> = HashMap::new();
    let place: Vec<u32> = points
        .iter()
        .enumerate()
        .map(|(i, &p)| *welded.entry(key(p)).or_insert(i as u32))
        .collect();
    // Each edge (by welded ends): a vertex pair to draw it with, and its triangles.
    type Edge = ((u32, u32), Vec<usize>);
    let mut edges: HashMap<(u32, u32), Edge> = HashMap::new();
    let triangle_count = triangles.len() / 3;
    for t in 0..triangle_count {
        let tri = &triangles[t * 3..t * 3 + 3];
        for k in 0..3 {
            let (a, b) = (tri[k], tri[(k + 1) % 3]);
            let (pa, pb) = (place[a as usize], place[b as usize]);
            if pa == pb {
                continue;
            }
            let entry = edges
                .entry((pa.min(pb), pa.max(pb)))
                .or_insert(((a, b), Vec::new()));
            entry.1.push(t);
        }
    }
    let at = |v: u32| Vec3::from(points[v as usize]);
    let normal = |t: usize| {
        let tri = &triangles[t * 3..t * 3 + 3];
        (at(tri[1]) - at(tri[0]))
            .cross(at(tri[2]) - at(tri[0]))
            .normalize_or_zero()
    };
    let longest = |t: usize, edge: (u32, u32)| {
        let tri = &triangles[t * 3..t * 3 + 3];
        let length = |a: u32, b: u32| (at(a) - at(b)).length_squared();
        let own = length(edge.0, edge.1);
        (0..3).all(|k| length(tri[k], tri[(k + 1) % 3]) <= own * (1.0 + 1e-4))
    };
    let mut lines = Vec::with_capacity(edges.len() * 2);
    let mut keys: Vec<_> = edges.into_iter().collect();
    keys.sort_unstable_by_key(|(k, _)| *k);
    for (_, (pair, faces)) in keys {
        if let [t0, t1] = faces[..]
            && normal(t0).dot(normal(t1)) > 0.9999
            && longest(t0, pair)
            && longest(t1, pair)
        {
            continue;
        }
        lines.extend([pair.0, pair.1]);
    }
    lines
}

/// A sampler matching a glTF sampler's filters and wrap modes.
fn sampler_descriptor(key: SamplerKey) -> wgpu::SamplerDescriptor<'static> {
    // glTF uses OpenGL's enums: NEAREST 9728, LINEAR 9729, then {NEAREST, LINEAR}_MIPMAP_
    // {NEAREST, LINEAR} 9984–9987. Undefined filters are ours to choose: trilinear.
    let nearest = |code: Option<u32>| matches!(code, Some(9728 | 9984 | 9986));
    let filter = |code: Option<u32>| {
        if nearest(code) {
            wgpu::FilterMode::Nearest
        } else {
            wgpu::FilterMode::Linear
        }
    };
    let mipmap_filter = match key.min {
        Some(9984 | 9985) => wgpu::MipmapFilterMode::Nearest,
        _ => wgpu::MipmapFilterMode::Linear,
    };
    // Plain NEAREST and LINEAR minification read only the top level.
    let lod_max_clamp = if matches!(key.min, Some(9728 | 9729)) {
        0.0
    } else {
        32.0
    };
    // Anisotropic filtering needs every filter to be linear; it keeps textures seen at
    // grazing angles sharp.
    let trilinear = !nearest(key.mag) && matches!(key.min, None | Some(9987));
    let wrap = |code: u32| match code {
        33071 => wgpu::AddressMode::ClampToEdge,
        33648 => wgpu::AddressMode::MirrorRepeat,
        _ => wgpu::AddressMode::Repeat,
    };
    wgpu::SamplerDescriptor {
        label: Some("gltf"),
        address_mode_u: wrap(key.wrap_s),
        address_mode_v: wrap(key.wrap_t),
        mag_filter: filter(key.mag),
        min_filter: filter(key.min),
        mipmap_filter,
        lod_max_clamp,
        anisotropy_clamp: if trilinear { 16 } else { 1 },
        ..Default::default()
    }
}

/// Converts any glTF primitive mode to an indexed list topology.
/// Per-vertex tangents: `TANGENT` when the primitive has it, else MikkTSpace's from the normals
/// and `uvs` over `triangles` (ADR-0034). `None` when neither is possible.
fn tangents(
    authored: Option<&SharedData>,
    positions: &SharedData,
    normals: Option<&SharedData>,
    uvs: Option<&SharedData>,
    triangles: Option<&[u32]>,
    count: usize,
) -> Option<Vec<[f32; 4]>> {
    fn elements<const N: usize>(data: &SharedData, count: usize) -> Option<Vec<[f32; N]>> {
        let width = data.encoding.kind.components();
        (width >= N && data.count() >= count).then(|| {
            (0..count)
                .map(|e| std::array::from_fn(|i| data.values.get(e * width + i) as f32))
                .collect()
        })
    }
    if let Some(authored) = authored {
        return elements::<4>(authored, count);
    }
    let (normals, uvs, triangles) = (normals?, uvs?, triangles?);
    let triangles: Vec<[u32; 3]> = triangles
        .chunks_exact(3)
        .map(|t| [t[0], t[1], t[2]])
        .collect();
    let corners = mishmesh_mesh::tangents::corner_tangents(
        &elements::<3>(positions, count)?,
        &elements::<3>(normals, count)?,
        &elements::<2>(uvs, count)?,
        &triangles,
    )?;
    Some(mishmesh_mesh::tangents::vertex_tangents(
        count, &triangles, &corners,
    ))
}

pub(crate) fn expand(mode: PrimitiveMode, source: &[u32]) -> (Topology, Vec<u32>) {
    let n = source.len();
    match mode {
        PrimitiveMode::Triangles => (Topology::Triangles, source[..n - n % 3].to_vec()),
        PrimitiveMode::TriangleStrip => (
            Topology::Triangles,
            (0..n.saturating_sub(2))
                .flat_map(|i| {
                    // Every other triangle swaps its first two vertices to keep the winding.
                    if i % 2 == 0 {
                        [source[i], source[i + 1], source[i + 2]]
                    } else {
                        [source[i + 1], source[i], source[i + 2]]
                    }
                })
                .collect(),
        ),
        PrimitiveMode::TriangleFan => (
            Topology::Triangles,
            (1..n.saturating_sub(1))
                .flat_map(|i| [source[0], source[i], source[i + 1]])
                .collect(),
        ),
        PrimitiveMode::Lines => (Topology::Lines, source[..n - n % 2].to_vec()),
        PrimitiveMode::LineStrip => (
            Topology::Lines,
            (0..n.saturating_sub(1))
                .flat_map(|i| [source[i], source[i + 1]])
                .collect(),
        ),
        PrimitiveMode::LineLoop => (
            Topology::Lines,
            (0..n)
                .filter(|_| n > 1)
                .flat_map(|i| [source[i], source[(i + 1) % n]])
                .collect(),
        ),
        PrimitiveMode::Points => (Topology::Points, source.to_vec()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use glam::Mat4;

    #[test]
    fn wires_leave_out_flat_quads_diagonals() {
        // A 2 × 2 grid of quads, each split in two: 12 edges, no diagonals.
        let mut points = Vec::new();
        for y in 0..3 {
            for x in 0..3 {
                points.push([x as f32, y as f32, 0.0]);
            }
        }
        let mut triangles = Vec::new();
        for y in 0..2u32 {
            for x in 0..2u32 {
                let i = y * 3 + x;
                triangles.extend([i, i + 1, i + 4, i, i + 4, i + 3]);
            }
        }
        assert_eq!(wire_edges(&points, &triangles).len() / 2, 12);
        // Folded along the diagonal, it's an edge again.
        let folded = [
            [0.0, 0.0, 0.0],
            [1.0, 0.0, 0.0],
            [1.0, 1.0, 0.5],
            [0.0, 1.0, 0.0],
        ];
        assert_eq!(wire_edges(&folded, &[0, 1, 2, 0, 2, 3]).len() / 2, 5);
    }

    #[test]
    fn wireframes_and_the_uv_checker_draw() {
        let Ok(gpu) = pollster::block_on(crate::Gpu::new()) else {
            return;
        };
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../gltf/tests/samples/Duck/Duck.glb"
        );
        let bytes = std::fs::read(path).unwrap();
        let document =
            mishmesh_runtime::Document::open(&bytes, &mut |_| Err(String::new())).unwrap();
        let mut camera = OrbitCamera::default();
        let (min, max) = scene::bounds(document.store()).unwrap();
        camera.frame(min, max);
        let render = |display: Display| {
            gpu.render_image_with(
                document.store(),
                &camera,
                96,
                96,
                &Overlays {
                    display,
                    ..Overlays::default()
                },
            )
        };
        let plain = render(Display::default());
        let differs = |image: &[u8]| {
            image
                .chunks_exact(4)
                .zip(plain.chunks_exact(4))
                .filter(|(a, b)| a != b)
                .count()
        };
        for display in [
            Display {
                wireframe: true,
                ..Display::default()
            },
            Display {
                wireframe_only: true,
                ..Display::default()
            },
            Display {
                uv_checker: true,
                ..Display::default()
            },
        ] {
            let changed = differs(&render(display));
            assert!(changed > 200, "{display:?} changed {changed} pixels");
        }
    }

    #[test]
    fn the_grid_draws_the_axes_on_the_ground() {
        let Ok(gpu) = pollster::block_on(crate::Gpu::new()) else {
            return;
        };
        let mut store = mishmesh_store::Store::new();
        mishmesh_document::register(&mut store);
        // Looking down at the origin from above and in front.
        let camera = OrbitCamera {
            yaw: 0.3,
            pitch: -0.6,
            distance: 8.0,
            ..OrbitCamera::default()
        };
        let (width, height) = (200, 150);
        let render = |grid| {
            gpu.render_image_with(
                &store,
                &camera,
                width,
                height,
                &Overlays {
                    grid,
                    ..Overlays::default()
                },
            )
        };
        let (plain, gridded) = (render(false), render(true));
        let view = crate::gizmo::View::new(&camera, glam::Vec2::new(width as f32, height as f32));
        let pixel = |image: &[u8], point: Vec3| {
            let p = view.project(point).unwrap();
            let at = ((p.y.round() as u32 * width + p.x.round() as u32) * 4) as usize;
            [image[at], image[at + 1], image[at + 2]]
        };
        let background = pixel(&plain, Vec3::new(2.0, 0.0, 0.0));
        let [r, g, b] = pixel(&gridded, Vec3::new(2.0, 0.0, 0.0));
        assert!(
            r > background[0] + 40 && r > g + 30 && r > b + 20,
            "red X axis: {:?}",
            [r, g, b]
        );
        let [r, g, b] = pixel(&gridded, Vec3::new(0.0, 0.0, 2.0));
        assert!(
            b > background[2] + 40 && b > r + 30,
            "blue Z axis: {:?}",
            [r, g, b]
        );
        let line = pixel(&gridded, Vec3::new(1.0, 0.0, 1.5));
        let cell = pixel(&gridded, Vec3::new(1.5, 0.0, 1.5));
        assert!(
            line[1] > cell[1] + 5,
            "unit lines show: line {line:?}, cell {cell:?}"
        );
        assert_eq!(
            cell,
            pixel(&plain, Vec3::new(1.5, 0.0, 1.5)),
            "cells are clear"
        );
    }

    #[test]
    fn edit_mode_draws_points_and_edges_over_the_mesh() {
        let Ok(gpu) = pollster::block_on(crate::Gpu::new()) else {
            return;
        };
        use mishmesh_mesh::polygon::{SelectDomain, SelectOp};
        // A square seen from above: two triangles that promote to one quad.
        let positions = vec![
            -1.0, 0.0, 1.0, 1.0, 0.0, 1.0, 1.0, 0.0, -1.0, -1.0, 0.0, -1.0,
        ];
        let attributes = vec![(
            "POSITION".to_owned(),
            Arc::new(mishmesh_mesh::primitive::AttributeData {
                encoding: mishmesh_mesh::primitive::Encoding {
                    kind: mishmesh_mesh::primitive::ElementKind::Vec3,
                    ..Default::default()
                },
                values: mishmesh_mesh::primitive::Values::F32(positions),
            }),
        )];
        let indices = mishmesh_mesh::primitive::AttributeData {
            encoding: mishmesh_mesh::primitive::Encoding::default(),
            values: mishmesh_mesh::primitive::Values::U32(vec![0, 1, 2, 0, 2, 3]),
        };
        let mut form = mishmesh_mesh::polygon::promote(&[mishmesh_mesh::polygon::PromoteInput {
            mode: mishmesh_mesh::primitive::PrimitiveMode::Triangles,
            attributes: &attributes,
            indices: Some(&indices),
            targets: &[],
            slot: 0,
        }]);
        assert_eq!(form.face_count(), 1);
        let corner = form
            .points()
            .find(|&p| form.position(p) == [1.0, 0.0, 1.0])
            .unwrap();
        form.select(SelectDomain::Point, &[corner], SelectOp::Replace);
        let overlay = EditOverlay {
            editable: Arc::new(mishmesh_document::EditableMesh {
                form,
                slots: Vec::new(),
            }),
            world: Mat4::IDENTITY,
            domain: SelectDomain::Point,
        };
        let mut store = mishmesh_store::Store::new();
        mishmesh_document::register(&mut store);
        let camera = OrbitCamera {
            yaw: 0.0,
            pitch: 1.2,
            distance: 6.0,
            ..OrbitCamera::default()
        };
        let (width, height) = (160, 120);
        let image = gpu.render_image_with(
            &store,
            &camera,
            width,
            height,
            &Overlays {
                edit: Some(&overlay),
                ..Overlays::default()
            },
        );
        let view = crate::gizmo::View::new(&camera, glam::Vec2::new(width as f32, height as f32));
        let pixel = |point: Vec3| {
            let p = view.project(point).unwrap();
            let at = ((p.y.round() as u32 * width + p.x.round() as u32) * 4) as usize;
            [image[at], image[at + 1], image[at + 2]]
        };
        let [r, g, b] = pixel(Vec3::new(1.0, 0.0, 1.0));
        assert!(
            r > 200 && g > 100 && b < 80,
            "the selected point is orange: {:?}",
            [r, g, b]
        );
        let unselected = pixel(Vec3::new(-1.0, 0.0, -1.0));
        assert!(
            unselected.iter().all(|&c| c < 10),
            "other points are black: {unselected:?}"
        );
        // The edge's darkest pixel across its width (it straddles two rows).
        let p = view.project(Vec3::new(0.0, 0.0, -1.0)).unwrap();
        let edge = (p.y as u32 - 1..=p.y as u32 + 1)
            .map(|y| image[((y * width + p.x as u32) * 4) as usize])
            .min()
            .unwrap();
        assert!(edge < 10, "edges are drawn: {edge}");
        let background = pixel(Vec3::new(0.0, 0.0, -2.0));
        assert!(
            background.iter().all(|&c| c > 30),
            "background stays: {background:?}"
        );

        // In wireframe shading, over the dark background, they're light instead, and a point's
        // square has a dark rim.
        let image = gpu.render_image_with(
            &store,
            &camera,
            width,
            height,
            &Overlays {
                edit: Some(&overlay),
                display: Display {
                    wireframe_only: true,
                    ..Display::default()
                },
                ..Overlays::default()
            },
        );
        let at = |x: u32, y: u32| {
            let at = ((y * width + x) * 4) as usize;
            [image[at], image[at + 1], image[at + 2]]
        };
        let centre = view.project(Vec3::new(-1.0, 0.0, -1.0)).unwrap();
        let (x, y) = (centre.x.round() as u32, centre.y.round() as u32);
        assert!(
            at(x, y).iter().all(|&c| c > 150),
            "unselected points are light: {:?}",
            at(x, y)
        );
        let rim = (x - 4..=x + 4).map(|x| at(x, y)[0]).min().unwrap();
        assert!(rim < 10, "a point's square has a dark rim: {rim}");
        let edge = (p.y as u32 - 1..=p.y as u32 + 1)
            .map(|y| at(p.x as u32, y)[0])
            .max()
            .unwrap();
        assert!(edge > 150, "edges are light: {edge}");
    }

    #[test]
    fn viewports_share_uploaded_meshes_and_textures() {
        let Ok(gpu) = pollster::block_on(crate::Gpu::new()) else {
            return;
        };
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../gltf/tests/samples/Duck/Duck.glb"
        );
        let bytes = std::fs::read(path).unwrap();
        let document =
            mishmesh_runtime::Document::open(&bytes, &mut |_| Err(String::new())).unwrap();
        let format = wgpu::TextureFormat::Rgba8UnormSrgb;
        let target = gpu.device.create_texture(&wgpu::TextureDescriptor {
            label: None,
            size: wgpu::Extent3d {
                width: 64,
                height: 64,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
        });
        let view = target.create_view(&Default::default());
        let mut camera = OrbitCamera::default();
        let (min, max) = scene::bounds(document.store()).unwrap();
        camera.frame(min, max);
        let uploads = || gpu.resources.lock().unwrap().uploads;
        let before = uploads();
        let draw = |renderer: &mut Renderer| {
            renderer.draw(
                document.store(),
                &camera,
                &view,
                (64, 64),
                &Overlays::default(),
            )
        };

        let mut first = Renderer::new(Arc::clone(&gpu.resources), format);
        draw(&mut first);
        assert_eq!(uploads() - before, 2, "the duck's mesh and texture");
        let mut second = Renderer::new(Arc::clone(&gpu.resources), format);
        draw(&mut second);
        draw(&mut first);
        assert_eq!(uploads() - before, 2, "nothing uploaded twice");
    }

    #[test]
    fn samplers_follow_gltf_filters() {
        let sampler = |mag, min| {
            sampler_descriptor(SamplerKey {
                mag,
                min,
                wrap_s: 10497,
                wrap_t: 33071,
            })
        };
        let unset = sampler(None, None);
        assert_eq!(unset.min_filter, wgpu::FilterMode::Linear);
        assert_eq!(unset.mipmap_filter, wgpu::MipmapFilterMode::Linear);
        assert_eq!(
            unset.anisotropy_clamp, 16,
            "trilinear and anisotropic by default"
        );
        assert_eq!(unset.address_mode_u, wgpu::AddressMode::Repeat);
        assert_eq!(unset.address_mode_v, wgpu::AddressMode::ClampToEdge);

        let pixel_art = sampler(Some(9728), Some(9984));
        assert_eq!(pixel_art.mag_filter, wgpu::FilterMode::Nearest);
        assert_eq!(pixel_art.min_filter, wgpu::FilterMode::Nearest);
        assert_eq!(pixel_art.mipmap_filter, wgpu::MipmapFilterMode::Nearest);
        assert_eq!(pixel_art.anisotropy_clamp, 1);

        let linear_mipmap_nearest = sampler(Some(9729), Some(9985));
        assert_eq!(linear_mipmap_nearest.min_filter, wgpu::FilterMode::Linear);
        assert_eq!(
            linear_mipmap_nearest.mipmap_filter,
            wgpu::MipmapFilterMode::Nearest
        );
        assert_eq!(linear_mipmap_nearest.anisotropy_clamp, 1);

        // LINEAR without a mipmap mode reads only the top level.
        let no_mips = sampler(Some(9729), Some(9729));
        assert_eq!(no_mips.lod_max_clamp, 0.0);
        assert_eq!(sampler(None, Some(9987)).lod_max_clamp, 32.0);
    }

    #[test]
    fn primitive_modes_expand_to_lists() {
        let s = [0, 1, 2, 3, 4];
        assert_eq!(
            expand(PrimitiveMode::TriangleStrip, &s).1,
            [0, 1, 2, 2, 1, 3, 2, 3, 4]
        );
        assert_eq!(
            expand(PrimitiveMode::TriangleFan, &s).1,
            [0, 1, 2, 0, 2, 3, 0, 3, 4]
        );
        assert_eq!(
            expand(PrimitiveMode::LineLoop, &[0, 1, 2]).1,
            [0, 1, 1, 2, 2, 0]
        );
        assert_eq!(expand(PrimitiveMode::LineStrip, &[0, 1, 2]).1, [0, 1, 1, 2]);
        assert_eq!(expand(PrimitiveMode::Triangles, &s).1, [0, 1, 2]);
        assert_eq!(
            expand(PrimitiveMode::Points, &s),
            (Topology::Points, s.to_vec())
        );
    }

    /// A white 2 × 2 quad facing +Z at the origin, lit by `lights` (KHR_lights_punctual JSON)
    /// placed by nodes with `translations` and `rotations`.
    fn lit_quad(
        lights: serde_json::Value,
        placements: &[([f32; 3], [f32; 4])],
    ) -> mishmesh_store::Store {
        let white = serde_json::json!({
            "pbrMetallicRoughness": { "metallicFactor": 0, "roughnessFactor": 1 }
        });
        lit_material_quad(white, &[], lights, placements)
    }

    /// The same quad with `material`, which may use textures made from the 1 × 1 RGBA `texels`
    /// (texture `i` shows texel `i`).
    fn lit_material_quad(
        material: serde_json::Value,
        texels: &[[u8; 4]],
        lights: serde_json::Value,
        placements: &[([f32; 3], [f32; 4])],
    ) -> mishmesh_store::Store {
        import_json(&lit_material_json(material, texels, lights, placements))
    }

    fn import_json(json: &serde_json::Value) -> mishmesh_store::Store {
        let mut store = mishmesh_store::Store::new();
        mishmesh_gltf::import(
            json.to_string().as_bytes(),
            &mut |_| Err(String::new()),
            &mut store,
        )
        .unwrap();
        store
    }

    /// A 2 × 2 quad facing +Z without normals or UVs, with `material`, the 1 × 1 images
    /// `texels` (texture `i` shows image `i`), and `lights` placed by `placements`.
    fn lit_material_json(
        material: serde_json::Value,
        texels: &[[u8; 4]],
        lights: serde_json::Value,
        placements: &[([f32; 3], [f32; 4])],
    ) -> serde_json::Value {
        let positions = [-1f32, -1., 0., 1., -1., 0., 1., 1., 0., -1., 1., 0.];
        let indices = [0u16, 1, 2, 0, 2, 3];
        let mut bytes: Vec<u8> = positions.iter().flat_map(|f| f.to_le_bytes()).collect();
        bytes.extend(indices.iter().flat_map(|i| i.to_le_bytes()));
        let data = format!("data:application/octet-stream;base64,{}", base64(&bytes));
        let mut nodes = vec![serde_json::json!({ "mesh": 0 })];
        for (i, (translation, rotation)) in placements.iter().enumerate() {
            nodes.push(serde_json::json!({
                "translation": translation, "rotation": rotation,
                "extensions": { "KHR_lights_punctual": { "light": i } }
            }));
        }
        let roots: Vec<usize> = (0..nodes.len()).collect();
        let json = serde_json::json!({
            "asset": { "version": "2.0" },
            "extensionsUsed": ["KHR_lights_punctual"],
            "extensions": { "KHR_lights_punctual": { "lights": lights } },
            "scenes": [{ "nodes": roots }],
            "nodes": nodes,
            "meshes": [{ "primitives": [{ "attributes": { "POSITION": 0 }, "indices": 1, "material": 0 }] }],
            "materials": [material],
            "images": texels.iter().map(|&texel| {
                let mut png = Vec::new();
                image::RgbaImage::from_pixel(1, 1, image::Rgba(texel))
                    .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
                    .unwrap();
                serde_json::json!({ "uri": format!("data:image/png;base64,{}", base64(&png)) })
            }).collect::<Vec<_>>(),
            "textures": (0..texels.len()).map(|i| serde_json::json!({ "source": i })).collect::<Vec<_>>(),
            "accessors": [
                { "bufferView": 0, "componentType": 5126, "count": 4, "type": "VEC3",
                  "min": [-1, -1, 0], "max": [1, 1, 0] },
                { "bufferView": 1, "componentType": 5123, "count": 6, "type": "SCALAR" }
            ],
            "bufferViews": [
                { "buffer": 0, "byteLength": 48 },
                { "buffer": 0, "byteOffset": 48, "byteLength": 12 }
            ],
            "buffers": [{ "byteLength": 60, "uri": data }]
        });
        json
    }

    fn base64(bytes: &[u8]) -> String {
        const TABLE: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        bytes
            .chunks(3)
            .flat_map(|chunk| {
                let n = chunk
                    .iter()
                    .enumerate()
                    .fold(0u32, |n, (i, &b)| n | u32::from(b) << (16 - 8 * i));
                (0..4).map(move |i| {
                    if i <= chunk.len() {
                        TABLE[(n >> (18 - 6 * i) & 63) as usize] as char
                    } else {
                        '='
                    }
                })
            })
            .collect()
    }

    #[test]
    fn punctual_lights_light_the_scene() {
        let Ok(gpu) = pollster::block_on(crate::Gpu::new()) else {
            return;
        };
        let camera = OrbitCamera {
            yaw: 0.0,
            pitch: 0.0,
            distance: 4.0,
            ..OrbitCamera::default()
        };
        // The centre of the quad, with only the scene's lights (or nothing) shining on it.
        let centre = |store: &mishmesh_store::Store, scene_lights: bool| {
            let image = gpu.render_image_with(
                store,
                &camera,
                64,
                64,
                &Overlays {
                    lighting: Lighting {
                        scene_lights,
                        studio: false,
                        background: false,
                    },
                    ..Overlays::default()
                },
            );
            image[(32 * 64 + 32) * 4]
        };
        let identity = [0.0, 0.0, 0.0, 1.0];
        let point = |intensity: f32, range: Option<f32>| {
            let mut light = serde_json::json!({ "type": "point", "intensity": intensity });
            if let Some(range) = range {
                light["range"] = serde_json::json!(range);
            }
            serde_json::json!([light])
        };
        let in_front = [([0.0, 0.0, 2.0], identity)];
        let dark = centre(&lit_quad(point(4.0, None), &in_front), false);
        assert_eq!(dark, 0, "no studio, scene lights off: black");
        let lit = centre(&lit_quad(point(4.0, None), &in_front), true);
        assert!(lit > 100, "a point light in front lights it: {lit}");
        let farther = centre(
            &lit_quad(point(4.0, None), &[([0.0, 0.0, 4.0], identity)]),
            true,
        );
        assert!(
            farther < lit && farther > 20,
            "inverse-square falloff: {farther} vs {lit}"
        );
        let behind = centre(
            &lit_quad(point(4.0, None), &[([0.0, 0.0, -2.0], identity)]),
            true,
        );
        assert_eq!(behind, 0, "the quad's back faces the light");
        let out_of_range = centre(&lit_quad(point(4.0, Some(1.5)), &in_front), true);
        assert_eq!(out_of_range, 0, "beyond its range");

        // Directional and spot lights shine down their node's -Z: unturned, onto the quad's front
        // from +Z; turned half round, away from it.
        let half_turn = [0.0, 1.0, 0.0, 0.0];
        let sun = serde_json::json!([{ "type": "directional", "intensity": 1.0 }]);
        let towards = centre(&lit_quad(sun.clone(), &[([0.0, 0.0, 5.0], identity)]), true);
        assert!(towards > 100, "a sun shining at the quad: {towards}");
        let away = centre(&lit_quad(sun, &[([0.0, 0.0, 5.0], half_turn)]), true);
        assert_eq!(away, 0, "a sun shining away from the quad");
        let spot = serde_json::json!([{ "type": "spot", "intensity": 4.0,
            "spot": { "innerConeAngle": 0.1, "outerConeAngle": 0.3 } }]);
        let aimed = centre(&lit_quad(spot.clone(), &in_front), true);
        assert!(aimed > 100, "a spot aimed at the quad: {aimed}");
        let tilted = [0.0, (0.25f32).sin(), 0.0, (0.25f32).cos()]; // 0.5 rad about Y
        let outside = centre(&lit_quad(spot, &[([0.0, 0.0, 2.0], tilted)]), true);
        assert_eq!(outside, 0, "the quad's centre outside the spot's cone");
    }

    #[test]
    fn the_shown_material_variant_changes_what_primitives_show() {
        let Ok(gpu) = pollster::block_on(crate::Gpu::new()) else {
            return;
        };
        let positions = [-1f32, -1., 0., 1., -1., 0., 1., 1., 0., -1., 1., 0.];
        let indices = [0u16, 1, 2, 0, 2, 3];
        let mut bytes: Vec<u8> = positions.iter().flat_map(|f| f.to_le_bytes()).collect();
        bytes.extend(indices.iter().flat_map(|i| i.to_le_bytes()));
        let paint = |color: [f32; 4]| serde_json::json!({ "pbrMetallicRoughness": { "baseColorFactor": color, "metallicFactor": 0 } });
        let file = serde_json::json!({
            "asset": { "version": "2.0" },
            "extensions": { "KHR_materials_variants": { "variants": [{ "name": "Blue" }] } },
            "scenes": [{ "nodes": [0] }],
            "nodes": [{ "mesh": 0 }],
            "meshes": [{ "primitives": [{
                "attributes": { "POSITION": 0 }, "indices": 1, "material": 0,
                "extensions": { "KHR_materials_variants": { "mappings": [{ "material": 1, "variants": [0] }] } }
            }] }],
            "materials": [paint([1.0, 0.0, 0.0, 1.0]), paint([0.0, 0.0, 1.0, 1.0])],
            "accessors": [
                { "bufferView": 0, "componentType": 5126, "count": 4, "type": "VEC3",
                  "min": [-1, -1, 0], "max": [1, 1, 0] },
                { "bufferView": 1, "componentType": 5123, "count": 6, "type": "SCALAR" }
            ],
            "bufferViews": [
                { "buffer": 0, "byteLength": 48 },
                { "buffer": 0, "byteOffset": 48, "byteLength": 12 }
            ],
            "buffers": [{ "byteLength": 60, "uri": format!(
                "data:application/octet-stream;base64,{}", base64(&bytes)
            ) }]
        });
        let mut document =
            mishmesh_runtime::Document::open(file.to_string().as_bytes(), &mut |_| {
                Err(String::new())
            })
            .unwrap();
        let camera = OrbitCamera {
            yaw: 0.0,
            pitch: 0.0,
            distance: 4.0,
            ..OrbitCamera::default()
        };
        let centre = |document: &mishmesh_runtime::Document| {
            let image = gpu.render_image(document.store(), &camera, 64, 64);
            let at = (32 * 64 + 32) * 4;
            [u16::from(image[at]), u16::from(image[at + 2])]
        };
        let [r, b] = centre(&document);
        assert!(r > 3 * b.max(1), "red by default: {:?}", [r, b]);
        let variant = document
            .store()
            .rows::<mishmesh_document::MaterialVariant>()
            .next()
            .unwrap();
        document
            .run(
                "variant.show",
                &serde_json::json!({ "variant": mishmesh_runtime::pack(variant).to_string() }),
            )
            .unwrap();
        let [r, b] = centre(&document);
        assert!(b > 3 * r.max(1), "blue in the variant: {:?}", [r, b]);
    }

    #[test]
    fn ior_and_specular_change_the_dielectric_reflection() {
        let Ok(gpu) = pollster::block_on(crate::Gpu::new()) else {
            return;
        };
        let camera = OrbitCamera {
            yaw: 0.0,
            pitch: 0.0,
            distance: 4.0,
            ..OrbitCamera::default()
        };
        // A black, fairly rough dielectric under a point light beside the camera: what shows is
        // its specular reflection alone. The centre pixel's RGB.
        let reflection = |extensions: serde_json::Value, texels: &[[u8; 4]]| {
            let material = serde_json::json!({
                "pbrMetallicRoughness": {
                    "baseColorFactor": [0, 0, 0, 1], "metallicFactor": 0, "roughnessFactor": 0.4
                },
                "extensions": extensions
            });
            let lights = serde_json::json!([{ "type": "point", "intensity": 40.0 }]);
            let store = lit_material_quad(
                material,
                texels,
                lights,
                &[([0.0, 0.0, 3.0], [0.0, 0.0, 0.0, 1.0])],
            );
            let image = gpu.render_image_with(
                &store,
                &camera,
                64,
                64,
                &Overlays {
                    lighting: Lighting {
                        scene_lights: true,
                        studio: false,
                        background: false,
                    },
                    ..Overlays::default()
                },
            );
            let at = (32 * 64 + 32) * 4;
            [image[at], image[at + 1], image[at + 2]].map(u16::from)
        };
        let plain = reflection(serde_json::json!({}), &[]);
        assert!(
            plain[0] > 20 && plain[0] == plain[2],
            "a neutral highlight: {plain:?}"
        );
        let ior = |ior: f32| {
            reflection(
                serde_json::json!({ "KHR_materials_ior": { "ior": ior } }),
                &[],
            )
        };
        assert_eq!(ior(1.5), plain, "1.5 is glTF's default");
        let (low, high) = (ior(1.2), ior(2.5));
        assert!(
            low[0] + 10 < plain[0] && high[0] > plain[0] + 10,
            "{low:?} < {plain:?} < {high:?}"
        );

        let specular = |json: serde_json::Value, texels: &[[u8; 4]]| {
            reflection(
                serde_json::json!({ "KHR_materials_specular": json }),
                texels,
            )
        };
        assert_eq!(
            specular(serde_json::json!({ "specularFactor": 0.0 }), &[]),
            [0, 0, 0]
        );
        let red = specular(
            serde_json::json!({ "specularColorFactor": [1.0, 0.0, 0.0] }),
            &[],
        );
        assert!(
            red[0] > 20 && red[1] < red[0] / 3 && red[2] < red[0] / 3,
            "a red highlight: {red:?}"
        );
        // The specular texture's alpha scales the strength: zero alpha removes the reflection.
        let textured = specular(
            serde_json::json!({ "specularTexture": { "index": 0 } }),
            &[[255, 255, 255, 0]],
        );
        assert_eq!(textured, [0, 0, 0], "the texture's alpha");
        let tinted = specular(
            serde_json::json!({ "specularColorTexture": { "index": 0 } }),
            &[[0, 0, 255, 255]],
        );
        assert!(
            tinted[2] > 20 && tinted[0] < tinted[2] / 3,
            "the colour texture: {tinted:?}"
        );
    }

    #[test]
    fn clearcoat_and_sheen_layer_over_the_base() {
        let Ok(gpu) = pollster::block_on(crate::Gpu::new()) else {
            return;
        };
        let head_on = OrbitCamera {
            yaw: 0.0,
            pitch: 0.0,
            distance: 4.0,
            ..OrbitCamera::default()
        };
        // Seen from 75° off the normal, where sheen shows.
        let grazing = OrbitCamera {
            yaw: 75f32.to_radians(),
            ..head_on
        };
        // A black, fairly rough dielectric with `extensions`: the centre pixel's RGB, lit by a
        // point light at the camera or by the studio alone.
        let render = |extensions: serde_json::Value,
                      texels: &[[u8; 4]],
                      camera: &OrbitCamera,
                      studio: bool| {
            let material = serde_json::json!({
                "pbrMetallicRoughness": {
                    "baseColorFactor": [0, 0, 0, 1], "metallicFactor": 0, "roughnessFactor": 0.4
                },
                "extensions": extensions
            });
            let (lights, placements) = if studio {
                (serde_json::json!([]), Vec::new())
            } else {
                (
                    serde_json::json!([{ "type": "point", "intensity": 40.0 }]),
                    vec![((camera.eye() * 0.75).to_array(), [0.0, 0.0, 0.0, 1.0])],
                )
            };
            let store = lit_material_quad(material, texels, lights, &placements);
            let image = gpu.render_image_with(
                &store,
                camera,
                64,
                64,
                &Overlays {
                    lighting: Lighting {
                        scene_lights: !studio,
                        studio,
                        background: false,
                    },
                    ..Overlays::default()
                },
            );
            let at = (32 * 64 + 32) * 4;
            [image[at], image[at + 1], image[at + 2]].map(u16::from)
        };
        let clearcoat = |json: serde_json::Value, texels: &[[u8; 4]]| {
            render(
                serde_json::json!({ "KHR_materials_clearcoat": json }),
                texels,
                &head_on,
                false,
            )
        };
        let plain = render(serde_json::json!({}), &[], &head_on, false);
        assert!(plain[0] > 10, "the base's highlight: {plain:?}");
        assert_eq!(
            clearcoat(serde_json::json!({ "clearcoatFactor": 0.0 }), &[]),
            plain,
            "no coat"
        );
        // A smooth coat's highlight is far sharper and brighter than the rough base's.
        let coated = clearcoat(serde_json::json!({ "clearcoatFactor": 1.0 }), &[]);
        assert!(coated[0] > plain[0] + 40, "{coated:?} over {plain:?}");
        // Its strength comes from the texture's red...
        assert_eq!(
            clearcoat(
                serde_json::json!({ "clearcoatFactor": 1.0, "clearcoatTexture": { "index": 0 } }),
                &[[0, 255, 255, 255]],
            ),
            plain,
            "the strength texture"
        );
        // ...its roughness from the roughness texture's green...
        let rough = clearcoat(
            serde_json::json!({ "clearcoatFactor": 1.0, "clearcoatRoughnessFactor": 1.0 }),
            &[],
        );
        assert!(rough[0] + 40 < coated[0], "a rough coat: {rough:?}");
        assert_eq!(
            clearcoat(
                serde_json::json!({
                    "clearcoatFactor": 1.0, "clearcoatRoughnessFactor": 1.0,
                    "clearcoatRoughnessTexture": { "index": 0 }
                }),
                &[[255, 0, 255, 255]],
            ),
            coated,
            "the roughness texture"
        );
        // ...and its normal map tilts its highlight away, leaving the base's.
        let tilted = clearcoat(
            serde_json::json!({ "clearcoatFactor": 1.0, "clearcoatNormalTexture": { "index": 0 } }),
            &[[255, 128, 160, 255]],
        );
        assert!(
            tilted[0] < plain[0] + 10,
            "the coat's normal map: {tilted:?}"
        );
        // The coat covers what's under it by its Fresnel, emission too: at a grazing angle, a
        // good share.
        let glowing = |extensions: serde_json::Value| {
            let material = serde_json::json!({
                "pbrMetallicRoughness": { "baseColorFactor": [0, 0, 0, 1] },
                "emissiveFactor": [1, 0, 0],
                "extensions": extensions
            });
            let store = lit_material_quad(material, &[], serde_json::json!([]), &[]);
            let image = gpu.render_image_with(
                &store,
                &grazing,
                64,
                64,
                &Overlays {
                    lighting: Lighting {
                        scene_lights: false,
                        studio: false,
                        background: false,
                    },
                    ..Overlays::default()
                },
            );
            image[(32 * 64 + 32) * 4]
        };
        let (bare, under) = (
            glowing(serde_json::json!({})),
            glowing(serde_json::json!({ "KHR_materials_clearcoat": { "clearcoatFactor": 1.0 } })),
        );
        assert!(
            under + 10 < bare,
            "emission under the coat: {under}, bare {bare}"
        );

        let sheen = |json: serde_json::Value, texels: &[[u8; 4]], camera, studio| {
            render(
                serde_json::json!({ "KHR_materials_sheen": json }),
                texels,
                camera,
                studio,
            )
        };
        let white =
            serde_json::json!({ "sheenColorFactor": [1, 1, 1], "sheenRoughnessFactor": 0.5 });
        // Lights glance off the sheen...
        let plain_grazing = render(serde_json::json!({}), &[], &grazing, false);
        let lit = sheen(white.clone(), &[], &grazing, false);
        assert!(
            lit[0] > plain_grazing[0] + 30,
            "punctual sheen: {lit:?} over {plain_grazing:?}"
        );
        // ...and so does the environment, seen head-on too.
        let plain_studio = render(serde_json::json!({}), &[], &head_on, true);
        assert_eq!(
            sheen(serde_json::json!({}), &[], &head_on, true),
            plain_studio,
            "black sheen is none"
        );
        let studio = sheen(white, &[], &head_on, true);
        assert!(
            studio[1] > plain_studio[1] + 10,
            "environment sheen: {studio:?} over {plain_studio:?}"
        );
        let blue = sheen(
            serde_json::json!({
                "sheenColorFactor": [1, 1, 1], "sheenRoughnessFactor": 0.5,
                "sheenColorTexture": { "index": 0 }
            }),
            &[[0, 0, 255, 255]],
            &head_on,
            true,
        );
        assert!(blue[2] > blue[0] + 10, "the colour texture: {blue:?}");
        // The sheen takes its albedo's share of the light from the layers under it: a red sheen
        // over a blue base dims the blue, which the sheen itself doesn't add to.
        let blue_base = |extensions: serde_json::Value| {
            let material = serde_json::json!({
                "pbrMetallicRoughness": {
                    "baseColorFactor": [0, 0, 1, 1], "metallicFactor": 0, "roughnessFactor": 1
                },
                "extensions": extensions
            });
            let store = lit_material_quad(material, &[], serde_json::json!([]), &[]);
            let image = gpu.render_image_with(&store, &head_on, 64, 64, &Overlays::default());
            image[(32 * 64 + 32) * 4 + 2]
        };
        let (bare, under) = (
            blue_base(serde_json::json!({})),
            blue_base(serde_json::json!({
                "KHR_materials_sheen": { "sheenColorFactor": [1, 0, 0], "sheenRoughnessFactor": 1.0 }
            })),
        );
        assert!(
            under + 5 < bare,
            "albedo scaling: {under} under, {bare} bare"
        );
        // The roughness texture's alpha: rougher sheen spreads wider, so at grazing it differs.
        let smooth = sheen(
            serde_json::json!({
                "sheenColorFactor": [1, 1, 1], "sheenRoughnessFactor": 1.0,
                "sheenRoughnessTexture": { "index": 0 }
            }),
            &[[255, 255, 255, 51]],
            &grazing,
            false,
        );
        let factor = sheen(
            serde_json::json!({ "sheenColorFactor": [1, 1, 1], "sheenRoughnessFactor": 0.2 }),
            &[],
            &grazing,
            false,
        );
        let full = sheen(
            serde_json::json!({ "sheenColorFactor": [1, 1, 1], "sheenRoughnessFactor": 1.0 }),
            &[],
            &grazing,
            false,
        );
        assert!(
            smooth[0].abs_diff(factor[0]) <= 2 && smooth[0].abs_diff(full[0]) > 10,
            "the roughness texture: {smooth:?}, 0.2 {factor:?}, 1.0 {full:?}"
        );
    }

    /// The 64 × 64 render's RGB at `(x, y)`, lit by a point light at 3/4 of the way to the
    /// camera, or by the studio alone.
    fn render_quad(
        gpu: &crate::Gpu,
        store: &mishmesh_store::Store,
        camera: &OrbitCamera,
        studio: bool,
        points: &[(usize, usize)],
    ) -> Vec<[u16; 3]> {
        let image = gpu.render_image_with(
            store,
            camera,
            64,
            64,
            &Overlays {
                lighting: Lighting {
                    scene_lights: !studio,
                    studio,
                    background: false,
                },
                ..Overlays::default()
            },
        );
        points
            .iter()
            .map(|&(x, y)| {
                let at = (y * 64 + x) * 4;
                [image[at], image[at + 1], image[at + 2]].map(u16::from)
            })
            .collect()
    }

    /// A black, fairly rough dielectric quad with `extensions`, lit by a point light near the
    /// camera (or by the studio alone).
    fn black_quad(
        extensions: serde_json::Value,
        texels: &[[u8; 4]],
        camera: &OrbitCamera,
        studio: bool,
    ) -> mishmesh_store::Store {
        let material = serde_json::json!({
            "pbrMetallicRoughness": {
                "baseColorFactor": [0, 0, 0, 1], "metallicFactor": 0, "roughnessFactor": 0.4
            },
            "extensions": extensions
        });
        if studio {
            lit_material_quad(material, texels, serde_json::json!([]), &[])
        } else {
            lit_material_quad(
                material,
                texels,
                serde_json::json!([{ "type": "point", "intensity": 40.0 }]),
                &[((camera.eye() * 0.75).to_array(), [0.0, 0.0, 0.0, 1.0])],
            )
        }
    }

    #[test]
    fn anisotropy_stretches_the_highlight_along_its_direction() {
        let Ok(gpu) = pollster::block_on(crate::Gpu::new()) else {
            return;
        };
        let camera = OrbitCamera {
            yaw: 0.0,
            pitch: 0.0,
            distance: 4.0,
            ..OrbitCamera::default()
        };
        // The highlight 12 pixels right of its centre and 12 below. Without UVs the tangent
        // frame's tangent is the quad's +X, which shows as screen right.
        let spread = |extensions: serde_json::Value, texels: &[[u8; 4]]| {
            let store = black_quad(extensions, texels, &camera, false);
            let [across, down] =
                render_quad(&gpu, &store, &camera, false, &[(44, 32), (32, 44)])[..]
            else {
                unreachable!()
            };
            (across[0], down[0])
        };
        let (across, down) = spread(serde_json::json!({}), &[]);
        assert!(across.abs_diff(down) <= 2, "round without: {across} {down}");
        let anisotropy = |json: serde_json::Value, texels: &[[u8; 4]]| {
            spread(
                serde_json::json!({ "KHR_materials_anisotropy": json }),
                texels,
            )
        };
        let (across, down) = anisotropy(serde_json::json!({ "anisotropyStrength": 0.8 }), &[]);
        assert!(across > down + 20, "stretched along +X: {across} {down}");
        // The rotation turns the direction: a quarter turn stretches it along Y.
        let (across, down) = anisotropy(
            serde_json::json!({ "anisotropyStrength": 0.8, "anisotropyRotation": std::f32::consts::FRAC_PI_2 }),
            &[],
        );
        assert!(down > across + 20, "turned to Y: {across} {down}");
        // The texture's red and green are a direction, its blue scales the strength.
        let (across, down) = anisotropy(
            serde_json::json!({ "anisotropyStrength": 0.8, "anisotropyTexture": { "index": 0 } }),
            &[[128, 255, 255, 255]],
        );
        assert!(
            down > across + 20,
            "the texture's direction: {across} {down}"
        );
        let (across, down) = anisotropy(
            serde_json::json!({ "anisotropyStrength": 0.8, "anisotropyTexture": { "index": 0 } }),
            &[[255, 128, 0, 255]],
        );
        assert!(
            across.abs_diff(down) <= 2,
            "the texture's strength: {across} {down}"
        );
        // The environment's reflection bends too: a smooth metal's, along a row and a column.
        let studio = |extensions: serde_json::Value| {
            let material = serde_json::json!({
                "pbrMetallicRoughness": { "metallicFactor": 1, "roughnessFactor": 0.3 },
                "extensions": extensions
            });
            let store = lit_material_quad(material, &[], serde_json::json!([]), &[]);
            let points: Vec<_> = (20..44)
                .step_by(4)
                .flat_map(|i| [(i, 32), (32, i)])
                .collect();
            render_quad(&gpu, &store, &camera, true, &points)
        };
        let (plain, stretched) = (
            studio(serde_json::json!({})),
            studio(
                serde_json::json!({ "KHR_materials_anisotropy": { "anisotropyStrength": 1.0 } }),
            ),
        );
        let difference: u16 = plain
            .iter()
            .zip(&stretched)
            .map(|(a, b)| (0..3).map(|i| a[i].abs_diff(b[i])).sum::<u16>())
            .sum();
        assert!(difference > 60, "environment: {plain:?} {stretched:?}");
    }

    #[test]
    fn iridescence_tints_the_reflection_by_film_thickness() {
        let Ok(gpu) = pollster::block_on(crate::Gpu::new()) else {
            return;
        };
        let camera = OrbitCamera {
            yaw: 0.0,
            pitch: 0.0,
            distance: 4.0,
            ..OrbitCamera::default()
        };
        let centre = |extensions: serde_json::Value, texels: &[[u8; 4]], studio: bool| {
            let store = black_quad(extensions, texels, &camera, studio);
            render_quad(&gpu, &store, &camera, studio, &[(32, 32)])[0]
        };
        let iridescence = |json: serde_json::Value, texels: &[[u8; 4]]| {
            centre(
                serde_json::json!({ "KHR_materials_iridescence": json }),
                texels,
                false,
            )
        };
        let colourful = |[r, g, b]: [u16; 3]| r.max(g).max(b) - r.min(g).min(b);
        let plain = centre(serde_json::json!({}), &[], false);
        assert_eq!(colourful(plain), 0, "{plain:?}");
        let thick = iridescence(serde_json::json!({ "iridescenceFactor": 1.0 }), &[]);
        assert!(colourful(thick) > 30, "a coloured highlight: {thick:?}");
        // No film: a zero strength from the texture, or no thickness.
        assert_eq!(
            iridescence(
                serde_json::json!({ "iridescenceFactor": 1.0, "iridescenceTexture": { "index": 0 } }),
                &[[0, 255, 255, 255]],
            ),
            plain
        );
        assert_eq!(
            iridescence(
                serde_json::json!({ "iridescenceFactor": 1.0, "iridescenceThicknessMaximum": 0.0 }),
                &[],
            ),
            plain
        );
        // The thickness texture's green picks between the minimum and maximum.
        let thin = iridescence(
            serde_json::json!({
                "iridescenceFactor": 1.0, "iridescenceThicknessMinimum": 250.0,
                "iridescenceThicknessTexture": { "index": 0 }
            }),
            &[[255, 0, 255, 255]],
        );
        let thin_factor = iridescence(
            serde_json::json!({
                "iridescenceFactor": 1.0, "iridescenceThicknessMaximum": 250.0
            }),
            &[],
        );
        let near = |a: [u16; 3], b: [u16; 3]| (0..3).all(|i| a[i].abs_diff(b[i]) <= 2);
        assert!(
            near(thin, thin_factor) && !near(thin, thick),
            "{thin:?} {thin_factor:?} {thick:?}"
        );
        // The film's index of refraction changes the colours.
        let denser = iridescence(
            serde_json::json!({ "iridescenceFactor": 1.0, "iridescenceIor": 1.8 }),
            &[],
        );
        assert!(!near(denser, thick), "{denser:?} {thick:?}");
        // The environment's reflection is tinted too.
        let studio = centre(
            serde_json::json!({ "KHR_materials_iridescence": { "iridescenceFactor": 1.0 } }),
            &[],
            true,
        );
        let plain_studio = centre(serde_json::json!({}), &[], true);
        assert!(
            colourful(studio) > colourful(plain_studio) + 5,
            "environment: {studio:?} {plain_studio:?}"
        );
    }

    #[test]
    fn textures_of_one_material_keep_their_own_samplers() {
        let Ok(gpu) = pollster::block_on(crate::Gpu::new()) else {
            return;
        };
        let camera = OrbitCamera {
            yaw: 0.0,
            pitch: 0.0,
            distance: 4.0,
            ..OrbitCamera::default()
        };
        // A 2 × 1 image, red then green, sampled at u = 1.25 (the quad has no UVs, so u is the
        // transform's offset): wrapping finds red, clamping green.
        let mut png = Vec::new();
        image::RgbaImage::from_fn(2, 1, |x, _| {
            image::Rgba(if x == 0 {
                [255, 0, 0, 255]
            } else {
                [0, 255, 0, 255]
            })
        })
        .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
        .unwrap();
        let shifted = |texture: usize| {
            serde_json::json!({
                "index": texture,
                "extensions": { "KHR_texture_transform": { "offset": [1.25, 0.5] } }
            })
        };
        let material = serde_json::json!({
            "pbrMetallicRoughness": {
                "baseColorFactor": [0, 0, 0, 1], "baseColorTexture": shifted(0)
            },
            "emissiveFactor": [1, 1, 1],
            "emissiveTexture": shifted(1)
        });
        let mut json = lit_material_json(material, &[], serde_json::json!([]), &[]);
        json["images"] = serde_json::json!([{
            "uri": format!("data:image/png;base64,{}", base64(&png))
        }]);
        // The base colour texture clamps (the material's first sampler); the emissive one
        // repeats (its second). Both filter to the nearest texel.
        json["samplers"] = serde_json::json!([
            { "magFilter": 9728, "minFilter": 9728, "wrapS": 33071, "wrapT": 33071 },
            { "magFilter": 9728, "minFilter": 9728, "wrapS": 10497, "wrapT": 10497 }
        ]);
        json["textures"] = serde_json::json!([
            { "source": 0, "sampler": 0 },
            { "source": 0, "sampler": 1 }
        ]);
        json["extensionsUsed"] =
            serde_json::json!(["KHR_lights_punctual", "KHR_texture_transform"]);
        let store = import_json(&json);
        let [r, g, _] = render_quad(&gpu, &store, &camera, false, &[(32, 32)])[0];
        assert!(r > g + 100, "the emissive texture repeats: {:?}", [r, g]);
    }

    #[test]
    fn a_low_texture_limit_renders_the_last_textures_as_factors() {
        let Ok(gpu) = pollster::block_on(crate::Gpu::new()) else {
            return;
        };
        let camera = OrbitCamera {
            yaw: 0.0,
            pitch: 0.0,
            distance: 4.0,
            ..OrbitCamera::default()
        };
        // Every extension so far: 15 material textures and the environment's 4.
        let everything = |thickness_texture: bool| {
            let mut iridescence = serde_json::json!({ "iridescenceFactor": 1.0 });
            if thickness_texture {
                iridescence["iridescenceThicknessTexture"] = serde_json::json!({ "index": 0 });
            }
            serde_json::json!({
                "KHR_materials_specular": {},
                "KHR_materials_clearcoat": { "clearcoatFactor": 0.2 },
                "KHR_materials_sheen": { "sheenColorFactor": [0.2, 0.2, 0.2] },
                "KHR_materials_anisotropy": { "anisotropyStrength": 0.3 },
                "KHR_materials_iridescence": iridescence
            })
        };
        let centre = |thickness_texture: bool| {
            let store = black_quad(
                everything(thickness_texture),
                &[[0, 0, 0, 255]],
                &camera,
                false,
            );
            render_quad(&gpu, &store, &camera, false, &[(32, 32)])[0]
        };
        // With the adapter's limit the thickness texture (green 0: the minimum) shows.
        let (full, textured) = (centre(false), centre(true));
        assert_ne!(full, textured);
        // As WebGPU's default.
        gpu.texture_limit
            .store(16, std::sync::atomic::Ordering::Relaxed);
        let limited = centre(true);
        assert_eq!(
            limited, full,
            "the thickness texture is left out: the maximum"
        );
    }

    /// A transmissive quad with `material` at the origin, turned `turn` radians about Y, before a
    /// backdrop at z = -1, red left of x = 0 and blue right of it; no light but `lights`. The
    /// backdrop glows (lit and tone-mapped like the scene) or is `unlit` (unaffected by lights).
    fn transmission_scene(
        material: serde_json::Value,
        unlit: bool,
        texels: &[[u8; 4]],
        turn: f32,
        lights: serde_json::Value,
        placements: &[([f32; 3], [f32; 4])],
    ) -> mishmesh_store::Store {
        let mut json = lit_material_json(material, texels, lights, placements);
        json["nodes"][0]["rotation"] =
            serde_json::json!([0.0, (turn / 2.0).sin(), 0.0, (turn / 2.0).cos()]);
        for (index, (x, colour)) in [(-1.0, [1.0, 0.0, 0.0]), (1.0, [0.0, 0.0, 1.0])]
            .into_iter()
            .enumerate()
        {
            json["materials"].as_array_mut().unwrap().push(if unlit {
                serde_json::json!({
                    "pbrMetallicRoughness": {
                        "baseColorFactor": [colour[0], colour[1], colour[2], 1.0]
                    },
                    "extensions": { "KHR_materials_unlit": {} }
                })
            } else {
                serde_json::json!({
                    "pbrMetallicRoughness": { "baseColorFactor": [0, 0, 0, 1] },
                    "emissiveFactor": colour
                })
            });
            json["meshes"].as_array_mut().unwrap().push(serde_json::json!({
                "primitives": [{ "attributes": { "POSITION": 0 }, "indices": 1, "material": index + 1 }]
            }));
            let node = json["nodes"].as_array().unwrap().len();
            json["nodes"]
                .as_array_mut()
                .unwrap()
                .push(serde_json::json!({
                    "mesh": index + 1, "translation": [x, 0.0, -1.0], "scale": [1.0, 3.0, 1.0]
                }));
            json["scenes"][0]["nodes"]
                .as_array_mut()
                .unwrap()
                .push(serde_json::json!(node));
        }
        import_json(&json)
    }

    /// A smooth dielectric of `base` colour with `extensions`.
    fn glass(base: [f32; 3], extensions: serde_json::Value) -> serde_json::Value {
        serde_json::json!({
            "pbrMetallicRoughness": {
                "baseColorFactor": [base[0], base[1], base[2], 1.0],
                "metallicFactor": 0, "roughnessFactor": 0.05
            },
            "extensions": extensions
        })
    }

    #[test]
    fn transmission_shows_the_scene_behind() {
        let Ok(gpu) = pollster::block_on(crate::Gpu::new()) else {
            return;
        };
        let camera = OrbitCamera {
            yaw: 0.0,
            pitch: 0.0,
            distance: 4.0,
            ..OrbitCamera::default()
        };
        // A row through the middle, from x = 30 (left of the backdrop's edge) to 45.
        let row = |material: serde_json::Value, texels: &[[u8; 4]], turn: f32| {
            let store =
                transmission_scene(material, false, texels, turn, serde_json::json!([]), &[]);
            // And x = 58, beside the glass.
            let points: Vec<_> = (30..46).chain([58]).map(|x| (x, 32)).collect();
            render_quad(&gpu, &store, &camera, false, &points)
        };
        let white = |extensions| glass([1.0; 3], extensions);
        let through = |factor: f32| serde_json::json!({ "transmissionFactor": factor });
        let difference = |a: &[[u16; 3]], b: &[[u16; 3]]| {
            a.iter()
                .zip(b)
                .flat_map(|(a, b)| (0..3).map(move |i| a[i].abs_diff(b[i])))
                .max()
                .unwrap()
        };
        let (left, right) = (0, 15);
        // Where the backdrop's edge shows: the first pixel more blue than red.
        let edge = |row: &[[u16; 3]]| row.iter().position(|p| p[2] > p[0]);

        let plain = row(white(serde_json::json!({})), &[], 0.0);
        assert!(
            plain[..16].iter().all(|p| *p == [0, 0, 0]),
            "opaque: {plain:?}"
        );
        let full = row(
            white(serde_json::json!({ "KHR_materials_transmission": through(1.0) })),
            &[],
            0.0,
        );
        assert!(
            full[left][0] > 200
                && full[left][2] < 60
                && full[right][2] > 200
                && full[right][0] < 60,
            "red left, blue right: {full:?}"
        );
        // Seen through clear glass, the backdrop looks as it does beside it: the scene behind
        // isn't tone-mapped twice.
        let beside = full[16];
        assert!(
            (0..3).all(|i| full[10][i].abs_diff(beside[i]) <= 6),
            "through and beside: {:?} {beside:?}",
            full[10],
        );
        let half = row(
            white(serde_json::json!({ "KHR_materials_transmission": through(0.5) })),
            &[],
            0.0,
        );
        assert!(
            half[left][0] > 100 && half[left][0] + 30 < full[left][0],
            "half: {half:?}"
        );
        // The base colour tints it: green lets no red through.
        let green = row(
            glass(
                [0.0, 1.0, 0.0],
                serde_json::json!({ "KHR_materials_transmission": through(1.0) }),
            ),
            &[],
            0.0,
        );
        assert!(green[left][0] < 10, "tinted: {green:?}");
        // The texture's red scales the strength.
        assert_eq!(
            row(
                white(serde_json::json!({ "KHR_materials_transmission": {
                    "transmissionFactor": 1.0, "transmissionTexture": { "index": 0 }
                } })),
                &[[0, 255, 255, 255]],
                0.0,
            ),
            plain,
            "the strength texture"
        );

        // A volume absorbs by its attenuation colour over the distance through it.
        let volume =
            |volume: serde_json::Value, more: serde_json::Value, texels: &[[u8; 4]], turn| {
                let mut extensions = serde_json::json!({
                    "KHR_materials_transmission": through(1.0), "KHR_materials_volume": volume
                });
                for (key, value) in more.as_object().unwrap() {
                    extensions[key] = value.clone();
                }
                row(white(extensions), texels, turn)
            };
        let none = serde_json::json!({});
        let absorbing = serde_json::json!({
            "thicknessFactor": 1.0, "attenuationDistance": 0.5, "attenuationColor": [0.2, 1.0, 1.0]
        });
        let absorbed = volume(absorbing.clone(), none.clone(), &[], 0.0);
        assert!(
            absorbed[left][0] < 60 && absorbed[right][2] > 200,
            "red absorbed: {absorbed:?}"
        );
        let mut thin_by_texture = absorbing;
        thin_by_texture["thicknessTexture"] = serde_json::json!({ "index": 0 });
        assert_eq!(
            volume(thin_by_texture, none.clone(), &[[255, 0, 255, 255]], 0.0),
            full,
            "the thickness texture"
        );

        // Turned, a thick volume refracts the backdrop's edge sideways; at IOR 1 it doesn't.
        let turn = 0.8;
        let thin = row(
            white(serde_json::json!({ "KHR_materials_transmission": through(1.0) })),
            &[],
            turn,
        );
        let thick = serde_json::json!({ "thicknessFactor": 1.5 });
        let refracted = volume(thick.clone(), none, &[], turn);
        assert!(
            edge(&refracted) > edge(&thin).map(|x| x + 3),
            "{refracted:?} {thin:?}"
        );
        let straight = volume(
            thick.clone(),
            serde_json::json!({ "KHR_materials_ior": { "ior": 1.0 } }),
            &[],
            turn,
        );
        assert_eq!(edge(&straight), edge(&thin), "{straight:?} {thin:?}");
        // Dispersion refracts each channel by its own IOR, splitting the edge.
        let dispersed = volume(
            thick,
            serde_json::json!({ "KHR_materials_dispersion": { "dispersion": 10.0 } }),
            &[],
            turn,
        );
        assert!(
            difference(&dispersed, &refracted) > 60,
            "{dispersed:?} {refracted:?}"
        );

        // Light passing through replaces the diffuse light: a light in front leaves green glass
        // dark but for its highlight.
        let lit_from_front = |extensions: serde_json::Value| {
            let store = transmission_scene(
                glass([0.0, 1.0, 0.0], extensions),
                true,
                &[],
                0.0,
                serde_json::json!([{ "type": "point", "intensity": 20.0 }]),
                &[([0.0, 0.0, 3.0], [0.0, 0.0, 0.0, 1.0])],
            );
            render_quad(&gpu, &store, &camera, false, &[(26, 32)])[0]
        };
        let diffuse = lit_from_front(serde_json::json!({}));
        let clear =
            lit_from_front(serde_json::json!({ "KHR_materials_transmission": through(1.0) }));
        assert!(diffuse[1] > 100 && clear[1] < 20, "{diffuse:?} {clear:?}");
        // A light behind shines through.
        let lit_from_behind = |material: serde_json::Value| {
            let store = transmission_scene(
                material,
                true,
                &[],
                0.0,
                serde_json::json!([{ "type": "point", "intensity": 20.0 }]),
                &[([0.0, 0.0, -0.5], [0.0, 0.0, 0.0, 1.0])],
            );
            render_quad(&gpu, &store, &camera, false, &[(32, 32)])[0]
        };
        assert_eq!(lit_from_behind(white(serde_json::json!({}))), [0, 0, 0]);
        let shining = lit_from_behind(white(
            serde_json::json!({ "KHR_materials_transmission": through(1.0) }),
        ));
        assert!(shining[1] > 150, "{shining:?}");
    }

    #[test]
    fn the_background_seen_through_glass_tone_maps_back_to_itself() {
        // pbr.wgsl's `neutral` below its highlight compression.
        let neutral = |c: [f64; 3]| {
            let x = c[0].min(c[1]).min(c[2]);
            let offset = if x < 0.08 { x - 6.25 * x * x } else { 0.04 };
            c.map(|v| v - offset)
        };
        for colour in [
            BACKGROUND,
            wgpu::Color {
                r: 0.3,
                g: 0.2,
                b: 0.1,
                a: 1.0,
            },
        ] {
            let light = untone_mapped(colour);
            let shown = neutral([light.r, light.g, light.b]);
            for (shown, wanted) in shown.iter().zip([colour.r, colour.g, colour.b]) {
                assert!((shown - wanted).abs() < 1e-9, "{shown} {wanted}");
            }
        }
    }

    #[test]
    fn diffuse_transmission_scatters_light_from_behind() {
        let Ok(gpu) = pollster::block_on(crate::Gpu::new()) else {
            return;
        };
        let camera = OrbitCamera {
            yaw: 0.0,
            pitch: 0.0,
            distance: 4.0,
            ..OrbitCamera::default()
        };
        // A rough white quad lit by a point light behind it (or in front), or by the studio.
        let centre = |extensions: serde_json::Value, texels: &[[u8; 4]], light_z: Option<f32>| {
            let material = serde_json::json!({
                "pbrMetallicRoughness": { "metallicFactor": 0, "roughnessFactor": 1 },
                "extensions": extensions
            });
            let (lights, placements) = match light_z {
                Some(z) => (
                    serde_json::json!([{ "type": "point", "intensity": 10.0 }]),
                    vec![([0.0, 0.0, z], [0.0, 0.0, 0.0, 1.0])],
                ),
                None => (serde_json::json!([]), Vec::new()),
            };
            let store = lit_material_quad(material, texels, lights, &placements);
            render_quad(&gpu, &store, &camera, light_z.is_none(), &[(32, 32)])[0]
        };
        let behind = Some(-1.0);
        let diffuse = |json: serde_json::Value, texels: &[[u8; 4]], light| {
            centre(
                serde_json::json!({ "KHR_materials_diffuse_transmission": json }),
                texels,
                light,
            )
        };
        let full = serde_json::json!({ "diffuseTransmissionFactor": 1.0 });
        assert_eq!(centre(serde_json::json!({}), &[], behind), [0, 0, 0]);
        let through = diffuse(full.clone(), &[], behind);
        assert!(through[0] > 80, "light from behind: {through:?}");
        let half = diffuse(
            serde_json::json!({ "diffuseTransmissionFactor": 0.5 }),
            &[],
            behind,
        );
        assert!(
            half[0] + 20 < through[0] && half[0] > 20,
            "{half:?} {through:?}"
        );
        // From in front, the diffuse light is all passing through instead.
        let front_plain = centre(serde_json::json!({}), &[], Some(1.0));
        let front = diffuse(full.clone(), &[], Some(1.0));
        assert!(front[0] + 80 < front_plain[0], "{front:?} {front_plain:?}");
        // Its colour, and the textures for strength (alpha) and colour.
        let red = diffuse(
            serde_json::json!({ "diffuseTransmissionFactor": 1.0, "diffuseTransmissionColorFactor": [1, 0, 0] }),
            &[],
            behind,
        );
        assert!(red[0] > 80 && red[1] < 10, "{red:?}");
        assert_eq!(
            diffuse(
                serde_json::json!({ "diffuseTransmissionFactor": 1.0, "diffuseTransmissionTexture": { "index": 0 } }),
                &[[255, 255, 255, 0]],
                behind,
            ),
            [0, 0, 0]
        );
        let blue = diffuse(
            serde_json::json!({ "diffuseTransmissionFactor": 1.0, "diffuseTransmissionColorTexture": { "index": 0 } }),
            &[[0, 0, 255, 255]],
            behind,
        );
        assert!(blue[2] > 80 && blue[0] < 10, "{blue:?}");
        // A volume absorbs it over its thickness.
        let absorbed = centre(
            serde_json::json!({
                "KHR_materials_diffuse_transmission": full,
                "KHR_materials_volume": {
                    "thicknessFactor": 1.0, "attenuationDistance": 0.5, "attenuationColor": [1.0, 0.2, 0.2]
                }
            }),
            &[],
            behind,
        );
        assert!(
            absorbed[0] > 80 && absorbed[1] + 40 < absorbed[0],
            "{absorbed:?}"
        );
        // The environment behind scatters through too: the studio is darker below than above,
        // and this quad's back faces away from the camera, into the studio's front.
        let studio_plain = centre(serde_json::json!({}), &[], None);
        let studio = diffuse(
            serde_json::json!({ "diffuseTransmissionFactor": 1.0 }),
            &[],
            None,
        );
        assert_ne!(studio, studio_plain);
    }

    #[test]
    fn hidden_nodes_hide_their_subtrees_and_webp_textures_show() {
        let Ok(gpu) = pollster::block_on(crate::Gpu::new()) else {
            return;
        };
        let camera = OrbitCamera {
            yaw: 0.0,
            pitch: 0.0,
            distance: 4.0,
            ..OrbitCamera::default()
        };
        let mut webp = Vec::new();
        image::RgbaImage::from_pixel(1, 1, image::Rgba([200, 40, 10, 255]))
            .write_with_encoder(image::codecs::webp::WebPEncoder::new_lossless(&mut webp))
            .unwrap();
        // An unlit quad showing a WebP-only texture, under a parent node.
        let material = serde_json::json!({
            "pbrMetallicRoughness": { "baseColorTexture": { "index": 0 } },
            "extensions": { "KHR_materials_unlit": {} }
        });
        let mut json = lit_material_json(material, &[], serde_json::json!([]), &[]);
        json["images"] = serde_json::json!([{
            "uri": format!("data:image/webp;base64,{}", base64(&webp)), "mimeType": "image/webp"
        }]);
        json["textures"] =
            serde_json::json!([{ "extensions": { "EXT_texture_webp": { "source": 0 } } }]);
        json["nodes"] = serde_json::json!([{ "children": [1] }, { "mesh": 0 }]);
        json["scenes"] = serde_json::json!([{ "nodes": [0] }]);
        let centre = |json: &serde_json::Value| {
            render_quad(&gpu, &import_json(json), &camera, true, &[(32, 32)])[0]
        };
        assert_eq!(centre(&json), [200, 40, 10], "the WebP image");
        json["nodes"][0]["extensions"] =
            serde_json::json!({ "KHR_node_visibility": { "visible": false } });
        let background = [38, 38, 41];
        let hidden = centre(&json);
        assert!(
            (0..3).all(|i| hidden[i].abs_diff(background[i]) <= 2),
            "the hidden parent hides its child: {hidden:?}"
        );
    }

    #[test]
    fn pointer_animated_properties_render_at_their_pose() {
        let Ok(gpu) = pollster::block_on(crate::Gpu::new()) else {
            return;
        };
        let camera = OrbitCamera {
            yaw: 0.0,
            pitch: 0.0,
            distance: 4.0,
            ..OrbitCamera::default()
        };
        // An unlit quad whose base colour goes from white to blue over a second.
        let material = serde_json::json!({
            "pbrMetallicRoughness": { "baseColorFactor": [1, 1, 1, 1] },
            "extensions": { "KHR_materials_unlit": {} }
        });
        let mut json = lit_material_json(material, &[], serde_json::json!([]), &[]);
        let floats: Vec<u8> = [0.0f32, 1.0, 1.0, 1.0, 1.0, 1.0, 0.0, 0.0, 1.0, 1.0]
            .iter()
            .flat_map(|f| f.to_le_bytes())
            .collect();
        json["buffers"].as_array_mut().unwrap().push(serde_json::json!({
            "byteLength": 40, "uri": format!("data:application/octet-stream;base64,{}", base64(&floats))
        }));
        json["bufferViews"].as_array_mut().unwrap().extend([
            serde_json::json!({ "buffer": 1, "byteLength": 8 }),
            serde_json::json!({ "buffer": 1, "byteOffset": 8, "byteLength": 32 }),
        ]);
        json["accessors"].as_array_mut().unwrap().extend([
            serde_json::json!({ "bufferView": 2, "componentType": 5126, "count": 2, "type": "SCALAR",
                                "min": [0], "max": [1] }),
            serde_json::json!({ "bufferView": 3, "componentType": 5126, "count": 2, "type": "VEC4" }),
        ]);
        json["animations"] = serde_json::json!([{
            "samplers": [{ "input": 2, "output": 3 }],
            "channels": [{ "sampler": 0, "target": { "path": "pointer", "extensions": {
                "KHR_animation_pointer": { "pointer": "/materials/0/pbrMetallicRoughness/baseColorFactor" }
            } } }]
        }]);
        let mut document =
            mishmesh_runtime::Document::open(json.to_string().as_bytes(), &mut |_| {
                Err(String::new())
            })
            .unwrap();
        let centre = |document: &mishmesh_runtime::Document| {
            render_quad(&gpu, document.store(), &camera, true, &[(32, 32)])[0]
        };
        assert_eq!(centre(&document), [255, 255, 255], "the rest pose");
        let animation = document
            .store()
            .rows::<mishmesh_document::Animation>()
            .next()
            .unwrap();
        document
            .run(
                "playback.set_animation",
                &serde_json::json!({ "animation": mishmesh_runtime::pack(animation).to_string() }),
            )
            .unwrap();
        document
            .run("playback.set_time", &serde_json::json!({ "time": 1.0 }))
            .unwrap();
        document.update();
        assert_eq!(centre(&document), [0, 0, 255], "posed blue");
    }

    /// A test splat: centre, scale, colour and opacity.
    type TestSplat = ([f32; 3], [f32; 3], [f32; 3], f32);

    /// Gaussian splats (`KHR_gaussian_splatting`): each a centre, scale, colour (linear, made
    /// from the zeroth harmonic) and opacity, with no rotation.
    fn splat_json(splats: &[TestSplat], color_space: &str) -> serde_json::Value {
        let c0 = 0.282_094_8f32;
        let mut floats: Vec<f32> = Vec::new();
        for (center, ..) in splats {
            floats.extend(center);
        }
        for (_, scale, ..) in splats {
            floats.extend(scale);
        }
        for (.., color, _) in splats {
            floats.extend(color.map(|c| (c - 0.5) / c0));
        }
        for &(.., opacity) in splats {
            floats.push(opacity);
        }
        for _ in splats {
            floats.extend([0.0, 0.0, 0.0, 1.0]);
        }
        let n = splats.len();
        let bytes: Vec<u8> = floats.iter().flat_map(|f| f.to_le_bytes()).collect();
        let view = |offset: usize, floats: usize| serde_json::json!({ "buffer": 0, "byteOffset": offset * 4, "byteLength": floats * 4 });
        let accessor = |view: usize, kind: &str| serde_json::json!({ "bufferView": view, "componentType": 5126, "count": n, "type": kind });
        let (min, max) = splats
            .iter()
            .fold(([f32::MAX; 3], [f32::MIN; 3]), |(lo, hi), (c, ..)| {
                (
                    [0, 1, 2].map(|i| lo[i].min(c[i])),
                    [0, 1, 2].map(|i| hi[i].max(c[i])),
                )
            });
        let mut position = accessor(0, "VEC3");
        position["min"] = serde_json::json!(min);
        position["max"] = serde_json::json!(max);
        serde_json::json!({
            "asset": { "version": "2.0" },
            "extensionsUsed": ["KHR_gaussian_splatting"],
            "scenes": [{ "nodes": [0] }],
            "nodes": [{ "mesh": 0 }],
            "meshes": [{ "primitives": [{ "mode": 0, "attributes": {
                "POSITION": 0, "KHR_gaussian_splatting:SCALE": 1,
                "KHR_gaussian_splatting:SH_DEGREE_0_COEF_0": 2,
                "KHR_gaussian_splatting:OPACITY": 3, "KHR_gaussian_splatting:ROTATION": 4
            }, "extensions": { "KHR_gaussian_splatting": { "kernel": "ellipse", "colorSpace": color_space } } }] }],
            "accessors": [
                position, accessor(1, "VEC3"), accessor(2, "VEC3"), accessor(3, "SCALAR"), accessor(4, "VEC4")
            ],
            "bufferViews": [view(0, 3 * n), view(3 * n, 3 * n), view(6 * n, 3 * n), view(9 * n, n), view(10 * n, 4 * n)],
            "buffers": [{ "byteLength": bytes.len(), "uri": format!("data:application/octet-stream;base64,{}", base64(&bytes)) }]
        })
    }

    #[test]
    fn gaussian_splats_render_as_sorted_blended_ellipses() {
        let Ok(gpu) = pollster::block_on(crate::Gpu::new()) else {
            return;
        };
        let camera = OrbitCamera {
            yaw: 0.0,
            pitch: 0.0,
            distance: 4.0,
            ..OrbitCamera::default()
        };
        let background = [38u16, 38, 41];
        let near = |a: [u16; 3], b: [u16; 3], tolerance: u16| {
            (0..3).all(|i| a[i].abs_diff(b[i]) <= tolerance)
        };
        let render = |json: &serde_json::Value, camera: &OrbitCamera, points: &[(usize, usize)]| {
            render_quad(&gpu, &import_json(json), camera, true, points)
        };
        // An opaque red splat: its colour at the centre, nothing a few deviations out.
        let red = splat_json(
            &[([0.0; 3], [0.15; 3], [1.0, 0.0, 0.0], 1.0)],
            "lin_rec709_display",
        );
        let [centre, far] = render(&red, &camera, &[(32, 32), (32, 6)])[..] else {
            unreachable!()
        };
        assert!(near(centre, [255, 0, 0], 3), "{centre:?}");
        assert!(near(far, background, 2), "{far:?}");
        // Stretched along X: it reaches further across than down.
        let wide = splat_json(
            &[([0.0; 3], [0.6, 0.05, 0.05], [1.0, 0.0, 0.0], 1.0)],
            "lin_rec709_display",
        );
        let [across, down] = render(&wide, &camera, &[(44, 32), (32, 44)])[..] else {
            unreachable!()
        };
        assert!(
            across[0] > 150 && near(down, background, 2),
            "{across:?} {down:?}"
        );
        // Colour spaces: display sRGB values show as they are, linear ones are encoded.
        let grey = |space| splat_json(&[([0.0; 3], [0.15; 3], [0.5; 3], 1.0)], space);
        let srgb = render(&grey("srgb_rec709_display"), &camera, &[(32, 32)])[0];
        let linear = render(&grey("lin_rec709_display"), &camera, &[(32, 32)])[0];
        assert!(
            near(srgb, [128; 3], 4) && near(linear, [188; 3], 4),
            "{srgb:?} {linear:?}"
        );
        // Back to front: a half-transparent blue one in front of a red one mostly shows blue,
        // and from behind mostly red.
        let pair = splat_json(
            &[
                ([0.0, 0.0, -0.5], [0.2; 3], [1.0, 0.0, 0.0], 1.0),
                ([0.0, 0.0, 0.5], [0.2; 3], [0.0, 0.0, 1.0], 0.8),
            ],
            "lin_rec709_display",
        );
        let front = render(&pair, &camera, &[(32, 32)])[0];
        assert!(front[2] > front[0] + 60, "{front:?}");
        let behind = OrbitCamera {
            yaw: std::f32::consts::PI,
            ..camera
        };
        let back = render(&pair, &behind, &[(32, 32)])[0];
        assert!(back[0] > back[2] + 60, "{back:?}");
        // An opaque surface in front hides them.
        let mut hidden = red.clone();
        let quad = lit_material_json(
            serde_json::json!({ "pbrMetallicRoughness": { "baseColorFactor": [0, 1, 0, 1] },
                                "extensions": { "KHR_materials_unlit": {} } }),
            &[],
            serde_json::json!([]),
            &[],
        );
        let offset = hidden["buffers"][0]["byteLength"].as_u64().unwrap();
        let _ = offset;
        hidden["buffers"]
            .as_array_mut()
            .unwrap()
            .push(quad["buffers"][0].clone());
        let views = hidden["bufferViews"].as_array().unwrap().len();
        for v in quad["bufferViews"].as_array().unwrap() {
            let mut v = v.clone();
            v["buffer"] = serde_json::json!(1);
            hidden["bufferViews"].as_array_mut().unwrap().push(v);
        }
        let accessors = hidden["accessors"].as_array().unwrap().len();
        for a in quad["accessors"].as_array().unwrap() {
            let mut a = a.clone();
            a["bufferView"] = serde_json::json!(a["bufferView"].as_u64().unwrap() as usize + views);
            hidden["accessors"].as_array_mut().unwrap().push(a);
        }
        hidden["materials"] = quad["materials"].clone();
        hidden["extensionsUsed"] =
            serde_json::json!(["KHR_gaussian_splatting", "KHR_materials_unlit"]);
        hidden["meshes"]
            .as_array_mut()
            .unwrap()
            .push(serde_json::json!({ "primitives": [{
            "attributes": { "POSITION": accessors }, "indices": accessors + 1, "material": 0
        }] }));
        hidden["nodes"]
            .as_array_mut()
            .unwrap()
            .push(serde_json::json!({ "mesh": 1, "translation": [0, 0, 1] }));
        hidden["scenes"][0]["nodes"] = serde_json::json!([0, 1]);
        let covered = render(&hidden, &camera, &[(32, 32)])[0];
        assert!(near(covered, [0, 255, 0], 2), "{covered:?}");
    }
}
