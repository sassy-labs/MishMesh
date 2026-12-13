//! The glTF-shaped document schema.
//!
//! Declares the tables that make up a document (asset, scenes, nodes, meshes and their
//! primitives, materials, textures, samplers, images, cameras, skins, animations) on top of
//! `mishmesh-store`. Internal conventions are glTF's: right-handed, +Y up, metres,
//! `(x, y, z, w)` quaternions, column-major matrices, linear colour factors (ADR-0003).
//!
//! glTF's top-level arrays map to tables in slot order; ordered relations inside them (node
//! children, scene roots, skin joints, primitives, animation samplers and channels) use an
//! `order: OrderKey` column. Buffers, buffer views and accessors are not stored: their data is
//! decoded into `mishmesh_mesh::primitive::AttributeData`, which remembers its encoding.
//!
//! `extras` and unknown `extensions` are kept as JSON on each object and written back on export.
//! Each row struct's `Default` uses glTF's defaults, so `tx.insert_row(Node::default())` creates a
//! spec-correct node.
//!
//! See `docs/architecture/02-data-model.md#document-schema-gltf-mapping`.

mod extensions;
mod gltf21;
mod material_extensions;
mod physics;
mod polygons;
mod transform;

pub use extensions::{
    AnimationXmp, AssetXmp, ChannelPointer, ImageXmp, Light, LightKind, MaterialEmissiveStrength,
    MaterialUnlit, MaterialVariant, MaterialXmp, MeshInstances, MeshXmp, NodeHoverability,
    NodeLight, NodeSelectability, NodeVisibility, NodeXmp, PrimitiveSplats, SceneXmp,
    TextureTransform, TextureWebp, VariantMapping, XmpPacket, channel_pointer, instances_of,
    light_of, material_extensions, splats_of, texture_image, variant_material, visible,
};
pub use gltf21::{AssetThumbnail, BoundingVolume, UniqueId};
pub use material_extensions::{
    MaterialAnisotropy, MaterialClearcoat, MaterialDiffuseTransmission, MaterialDispersion,
    MaterialIor, MaterialIridescence, MaterialSheen, MaterialSpecular, MaterialTransmission,
    MaterialVolume, material_textures, renderer_uv_sets, renumber_texture_sets, tangent_set,
    texture_set,
};
pub use physics::{
    Collider, CollisionFilter, Combine, NodeJoint, PhysicsJoint, PhysicsMaterial, RigidBody, Shape,
    ShapeKind, Trigger,
};
pub use polygons::{
    Derived, EditableMesh, Polygons, Slot, derive_mesh, derive_mesh_keeping, promote_mesh,
    promoted_form, promotes, refresh_mesh,
};
pub use transform::{compose, decompose};

use std::sync::Arc;

use mishmesh_mesh::primitive::{Attributes, PrimitiveMode, SharedData};
use mishmesh_store::{Handle, OrderKey, Read, Store, Table};

/// glTF `extras`: any JSON value.
pub type Extras = Option<Arc<serde_json::Value>>;

/// glTF `extensions` this document doesn't interpret, kept as JSON for round trips.
pub type Extensions = Option<Arc<serde_json::Map<String, serde_json::Value>>>;

/// The singleton `asset` object plus the document-level glTF properties.
#[derive(Table, Clone, Debug, PartialEq)]
#[table(class = Authored, chunk_rows = 1)]
pub struct Asset {
    pub version: String,
    pub min_version: Option<String>,
    pub generator: Option<String>,
    pub copyright: Option<String>,
    /// glTF's `scene`: the scene to show by default.
    pub default_scene: Option<Handle<Scene>>,
    pub extensions_used: Vec<String>,
    pub extensions_required: Vec<String>,
    /// Where a saved `.gltf` keeps its binary buffer.
    pub buffer_storage: BufferStorage,
    /// The buffer's file, as a URI relative to the `.gltf` (`scene.bin`, `data/scene.bin`), when
    /// it's kept in a file; unset, it's named after the `.gltf`.
    pub buffer_uri: Option<String>,
    pub extras: Extras,
    pub extensions: Extensions,
    /// `extras` and `extensions` of the glTF root object.
    pub root_extras: Extras,
    pub root_extensions: Extensions,
    /// Frames per second the timeline counts in (ADR-0016); glTF itself counts seconds.
    pub frame_rate: f32,
}

impl Default for Asset {
    fn default() -> Self {
        Self {
            version: "2.0".to_owned(),
            min_version: None,
            generator: None,
            copyright: None,
            default_scene: None,
            extensions_used: Vec::new(),
            extensions_required: Vec::new(),
            buffer_storage: BufferStorage::File,
            buffer_uri: None,
            extras: None,
            extensions: None,
            root_extras: None,
            root_extensions: None,
            frame_rate: 30.0,
        }
    }
}

#[derive(Table, Clone, Debug, Default, PartialEq)]
#[table(class = Authored)]
pub struct Scene {
    pub name: Option<String>,
    pub extras: Extras,
    pub extensions: Extensions,
}

/// One root node of a scene, in order. A node may be a root of several scenes.
#[derive(Table, Clone, Debug, Default, PartialEq)]
#[table(class = Authored)]
pub struct SceneRoot {
    #[index]
    pub scene: Option<Handle<Scene>>,
    #[index]
    pub node: Option<Handle<Node>>,
    pub order: OrderKey,
}

#[derive(Table, Clone, Debug, PartialEq)]
#[table(class = Authored)]
pub struct Node {
    pub name: Option<String>,
    /// glTF nodes form a strict tree: at most one parent.
    #[index]
    pub parent: Option<Handle<Node>>,
    /// Position among the parent's children.
    pub order: OrderKey,
    pub translation: [f32; 3],
    /// Unit quaternion `(x, y, z, w)`.
    pub rotation: [f32; 4],
    pub scale: [f32; 3],
    /// How the file writes the transform (ADR-0045): as TRS, or composed into a matrix.
    pub transform_storage: TransformStorage,
    pub mesh: Option<Handle<Mesh>>,
    pub camera: Option<Handle<Camera>>,
    pub skin: Option<Handle<Skin>>,
    /// Morph target weights overriding the mesh's defaults.
    pub weights: Option<Arc<Vec<f32>>>,
    pub extras: Extras,
    pub extensions: Extensions,
}

impl Default for Node {
    fn default() -> Self {
        Self {
            name: None,
            parent: None,
            order: OrderKey::default(),
            translation: [0.0; 3],
            rotation: [0.0, 0.0, 0.0, 1.0],
            scale: [1.0; 3],
            transform_storage: TransformStorage::Trs,
            mesh: None,
            camera: None,
            skin: None,
            weights: None,
            extras: None,
            extensions: None,
        }
    }
}

#[derive(Table, Clone, Debug, Default, PartialEq)]
#[table(class = Authored)]
pub struct Mesh {
    pub name: Option<String>,
    /// Default morph target weights.
    pub weights: Option<Arc<Vec<f32>>>,
    pub extras: Extras,
    pub extensions: Extensions,
    /// The polygon form, once the mesh has been promoted for editing; its triangle primitives
    /// are derived from it then (see [`promote_mesh`]).
    pub polygons: Option<Polygons>,
}

/// One primitive of a mesh, in order: the mesh's primitive form (see
/// `docs/architecture/04-mesh-representation.md`).
#[derive(Table, Clone, Debug, Default, PartialEq)]
#[table(class = Authored)]
pub struct Primitive {
    #[index]
    pub mesh: Option<Handle<Mesh>>,
    pub order: OrderKey,
    pub mode: PrimitiveMode,
    pub material: Option<Handle<Material>>,
    pub indices: Option<SharedData>,
    pub attributes: Arc<Attributes>,
    /// Morph targets: attribute deltas, one set per target.
    pub targets: Arc<Vec<Attributes>>,
    pub extras: Extras,
    pub extensions: Extensions,
}

/// glTF's `textureInfo` (and its normal/occlusion variants, whose scale and strength live on the
/// material).
#[derive(Clone, Debug, PartialEq)]
pub struct TextureRef {
    pub texture: Handle<Texture>,
    pub tex_coord: u32,
    /// `KHR_texture_transform`.
    pub transform: Option<TextureTransform>,
    pub extras: Extras,
    pub extensions: Extensions,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum AlphaMode {
    #[default]
    Opaque,
    Mask,
    Blend,
}

/// A PBR metallic-roughness material.
#[derive(Table, Clone, Debug, PartialEq)]
#[table(class = Authored)]
pub struct Material {
    pub name: Option<String>,
    /// Linear RGBA.
    #[hint(color)]
    pub base_color_factor: [f32; 4],
    pub base_color_texture: Option<TextureRef>,
    pub metallic_factor: f32,
    pub roughness_factor: f32,
    pub metallic_roughness_texture: Option<TextureRef>,
    /// `extras` and `extensions` of `pbrMetallicRoughness`.
    pub pbr_extras: Extras,
    pub pbr_extensions: Extensions,
    pub normal_texture: Option<TextureRef>,
    pub normal_scale: f32,
    pub occlusion_texture: Option<TextureRef>,
    pub occlusion_strength: f32,
    pub emissive_texture: Option<TextureRef>,
    /// Linear RGB.
    #[hint(color)]
    pub emissive_factor: [f32; 3],
    pub alpha_mode: AlphaMode,
    pub alpha_cutoff: f32,
    pub double_sided: bool,
    pub extras: Extras,
    pub extensions: Extensions,
}

impl Default for Material {
    fn default() -> Self {
        Self {
            name: None,
            base_color_factor: [1.0; 4],
            base_color_texture: None,
            metallic_factor: 1.0,
            roughness_factor: 1.0,
            metallic_roughness_texture: None,
            pbr_extras: None,
            pbr_extensions: None,
            normal_texture: None,
            normal_scale: 1.0,
            occlusion_texture: None,
            occlusion_strength: 1.0,
            emissive_texture: None,
            emissive_factor: [0.0; 3],
            alpha_mode: AlphaMode::Opaque,
            alpha_cutoff: 0.5,
            double_sided: false,
            extras: None,
            extensions: None,
        }
    }
}

#[derive(Table, Clone, Debug, Default, PartialEq)]
#[table(class = Authored)]
pub struct Texture {
    pub name: Option<String>,
    pub sampler: Option<Handle<Sampler>>,
    pub source: Option<Handle<Image>>,
    pub extras: Extras,
    pub extensions: Extensions,
}

/// Filter and wrap modes, as glTF's OpenGL enum values.
#[derive(Table, Clone, Debug, PartialEq)]
#[table(class = Authored)]
pub struct Sampler {
    pub name: Option<String>,
    pub mag_filter: Option<u32>,
    pub min_filter: Option<u32>,
    pub wrap_s: u32,
    pub wrap_t: u32,
    pub extras: Extras,
    pub extensions: Extensions,
}

impl Sampler {
    pub const REPEAT: u32 = 10497;
}

impl Default for Sampler {
    fn default() -> Self {
        Self {
            name: None,
            mag_filter: None,
            min_filter: None,
            wrap_s: Self::REPEAT,
            wrap_t: Self::REPEAT,
            extras: None,
            extensions: None,
        }
    }
}

/// Where a saved `.gltf` keeps an image (ADR-0036). A `.glb` keeps every image inside it: `File`
/// ones in its binary chunk.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum ImageStorage {
    /// In the binary buffer, through a buffer view.
    #[default]
    Buffer,
    /// A file of its own next to the `.gltf`, named by `uri`.
    File,
    /// Inline in the JSON, as a base64 `data:` URI.
    DataUri,
}

/// How a node's transform is stored and written (ADR-0045, ADR-0064). Either way it's edited as
/// TRS; an animated node is written as TRS whatever this says, as glTF requires.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum TransformStorage {
    /// `translation`, `rotation` and `scale`.
    #[default]
    Trs,
    /// One column-major `matrix`: the one it was opened or pasted with, kept to the bit while
    /// the node's TRS is still what it decomposes to; otherwise composed from the TRS
    /// ([`Node::written_matrix`]).
    Matrix(Option<[f32; 16]>),
}

/// Where a saved `.gltf` keeps its binary buffer (ADR-0036). A `.glb` keeps it inside.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum BufferStorage {
    /// A `.bin` file next to the `.gltf`.
    #[default]
    File,
    /// Inline in the JSON, as a base64 `data:` URI: one self-contained `.gltf`.
    DataUri,
}

/// An image file (PNG or JPEG in core glTF). `data` holds its bytes; `storage` says where a
/// `.gltf` keeps them, and `uri` names the file when that's a file of its own (where it came
/// from, as glTF writes URIs: percent-encoded, relative to the `.gltf`).
#[derive(Table, Clone, Debug, Default, PartialEq)]
#[table(class = Authored)]
pub struct Image {
    pub name: Option<String>,
    pub mime_type: Option<String>,
    pub storage: ImageStorage,
    pub uri: Option<String>,
    pub data: Arc<Vec<u8>>,
    pub extras: Extras,
    pub extensions: Extensions,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Projection {
    Perspective {
        aspect_ratio: Option<f32>,
        /// Vertical field of view, radians.
        yfov: f32,
        /// `None`: infinite far plane.
        zfar: Option<f32>,
        znear: f32,
    },
    Orthographic {
        xmag: f32,
        ymag: f32,
        zfar: f32,
        znear: f32,
    },
}

impl Default for Projection {
    fn default() -> Self {
        Self::Perspective {
            aspect_ratio: None,
            yfov: 0.8,
            zfar: None,
            znear: 0.01,
        }
    }
}

#[derive(Table, Clone, Debug, Default, PartialEq)]
#[table(class = Authored)]
pub struct Camera {
    pub name: Option<String>,
    pub projection: Projection,
    pub extras: Extras,
    pub extensions: Extensions,
}

#[derive(Table, Clone, Debug, Default, PartialEq)]
#[table(class = Authored)]
pub struct Skin {
    pub name: Option<String>,
    pub skeleton: Option<Handle<Node>>,
    /// `MAT4` per joint, in joint order.
    pub inverse_bind_matrices: Option<SharedData>,
    pub extras: Extras,
    pub extensions: Extensions,
}

/// One joint of a skin, in order. A node may be a joint of several skins.
#[derive(Table, Clone, Debug, Default, PartialEq)]
#[table(class = Authored)]
pub struct SkinJoint {
    #[index]
    pub skin: Option<Handle<Skin>>,
    #[index]
    pub node: Option<Handle<Node>>,
    pub order: OrderKey,
}

#[derive(Table, Clone, Debug, Default, PartialEq)]
#[table(class = Authored)]
pub struct Animation {
    pub name: Option<String>,
    pub extras: Extras,
    pub extensions: Extensions,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Interpolation {
    #[default]
    Linear,
    Step,
    CubicSpline,
}

/// Keyframes: times (`input`) and values (`output`).
#[derive(Table, Clone, Debug, Default, PartialEq)]
#[table(class = Authored)]
pub struct AnimationSampler {
    #[index]
    pub animation: Option<Handle<Animation>>,
    pub order: OrderKey,
    pub input: SharedData,
    pub output: SharedData,
    pub interpolation: Interpolation,
    pub extras: Extras,
    pub extensions: Extensions,
}

/// The node property an animation channel drives. Extensions can define other paths.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub enum TargetPath {
    #[default]
    Translation,
    Rotation,
    Scale,
    Weights,
    Other(String),
}

#[derive(Table, Clone, Debug, Default, PartialEq)]
#[table(class = Authored)]
pub struct AnimationChannel {
    #[index]
    pub animation: Option<Handle<Animation>>,
    pub order: OrderKey,
    pub sampler: Option<Handle<AnimationSampler>>,
    #[index]
    pub target_node: Option<Handle<Node>>,
    pub target_path: TargetPath,
    pub extras: Extras,
    pub extensions: Extensions,
    /// `extras` and `extensions` of the channel's `target` object.
    pub target_extras: Extras,
    pub target_extensions: Extensions,
}

/// Which of `node`'s translation, rotation and scale animations animate, through channels or
/// `KHR_animation_pointer` (ADR-0045): a node animated so must be written as TRS.
pub fn animated_parts(read: &impl Read, node: Handle<Node>) -> [bool; 3] {
    let mut parts = [false; 3];
    if read.has_table::<AnimationChannel>() {
        for channel in read.rows_by(AnimationChannel::TARGET_NODE, node) {
            match read.get(AnimationChannel::TARGET_PATH, channel) {
                Ok(TargetPath::Translation) => parts[0] = true,
                Ok(TargetPath::Rotation) => parts[1] = true,
                Ok(TargetPath::Scale) => parts[2] = true,
                _ => {}
            }
        }
    }
    if read.has_table::<ChannelPointer>() {
        for pointer in read.rows_by(ChannelPointer::NODE, node) {
            match read.get(ChannelPointer::PATH, pointer).map(String::as_str) {
                Ok("translation") => parts[0] = true,
                Ok("rotation") => parts[1] = true,
                Ok("scale") => parts[2] = true,
                _ => {}
            }
        }
    }
    parts
}

/// Registers every document table with `store`, and the cascades that keep the document
/// consistent when rows are deleted: a node's subtree, a mesh's primitives, an animation's
/// samplers and channels, and the scene-root, skin-joint and channel rows of deleted nodes.
///
/// Registering again is a no-op.
pub fn register(store: &mut Store) {
    if store.is_registered::<Asset>() {
        return;
    }
    store.register::<Asset>();
    store.register::<Scene>();
    store.register::<SceneRoot>();
    store.register::<Node>();
    store.register::<Mesh>();
    store.register::<Primitive>();
    store.register::<Material>();
    store.register::<Texture>();
    store.register::<Sampler>();
    store.register::<Image>();
    store.register::<Camera>();
    store.register::<Skin>();
    store.register::<SkinJoint>();
    store.register::<Animation>();
    store.register::<AnimationSampler>();
    store.register::<AnimationChannel>();

    store.cascade_delete(Node::PARENT);
    store.cascade_delete(SceneRoot::SCENE);
    store.cascade_delete(SceneRoot::NODE);
    store.cascade_delete(Primitive::MESH);
    store.cascade_delete(SkinJoint::SKIN);
    store.cascade_delete(SkinJoint::NODE);
    store.cascade_delete(AnimationSampler::ANIMATION);
    store.cascade_delete(AnimationChannel::ANIMATION);
    store.cascade_delete(AnimationChannel::TARGET_NODE);
    // Extensions' data (ADR-0017) goes with its owner.
    store.register::<MaterialEmissiveStrength>();
    store.register::<MaterialUnlit>();
    store.cascade_delete(MaterialEmissiveStrength::MATERIAL);
    store.cascade_delete(MaterialUnlit::MATERIAL);
    store.register::<Light>();
    store.register::<NodeLight>();
    store.cascade_delete(NodeLight::NODE);
    store.cascade_delete(NodeLight::LIGHT);
    store.register::<MeshInstances>();
    store.cascade_delete(MeshInstances::NODE);
    material_extensions::register(store);
    store.register::<MaterialVariant>();
    store.register::<VariantMapping>();
    store.cascade_delete(VariantMapping::MESH);
    store.cascade_delete(VariantMapping::VARIANT);
    store.cascade_delete(VariantMapping::MATERIAL);
    store.register::<NodeVisibility>();
    store.register::<NodeSelectability>();
    store.register::<NodeHoverability>();
    store.cascade_delete(NodeVisibility::NODE);
    store.cascade_delete(NodeSelectability::NODE);
    store.cascade_delete(NodeHoverability::NODE);
    store.register::<XmpPacket>();
    macro_rules! xmp {
        ($($table:ident),*) => {$(
            store.register::<$table>();
            store.cascade_delete($table::OWNER);
            store.cascade_delete($table::PACKET);
        )*};
    }
    xmp!(
        AssetXmp,
        SceneXmp,
        NodeXmp,
        MeshXmp,
        MaterialXmp,
        ImageXmp,
        AnimationXmp
    );
    store.register::<TextureWebp>();
    store.cascade_delete(TextureWebp::TEXTURE);
    store.register::<PrimitiveSplats>();
    store.cascade_delete(PrimitiveSplats::PRIMITIVE);
    store.register::<ChannelPointer>();
    // Not the owners: a pointer whose owner is deleted names nothing, and export leaves its
    // channel out.
    store.cascade_delete(ChannelPointer::CHANNEL);
    // Physics (ADR-0029): a node's rigid body parts go with it.
    store.register::<Shape>();
    store.register::<PhysicsMaterial>();
    store.register::<CollisionFilter>();
    store.register::<PhysicsJoint>();
    store.register::<RigidBody>();
    store.cascade_delete(RigidBody::NODE);
    store.register::<Collider>();
    store.cascade_delete(Collider::NODE);
    store.register::<Trigger>();
    store.cascade_delete(Trigger::NODE);
    store.register::<NodeJoint>();
    store.cascade_delete(NodeJoint::NODE);
    gltf21::register(store);
}

// ---- Reflection (ADR-0014) ----

use mishmesh_store::{Dynamic, Hint, Reflect, ReflectError, reflect_unit_enum};

reflect_unit_enum!(AlphaMode {
    Opaque,
    Mask,
    Blend
});
reflect_unit_enum!(ImageStorage {
    Buffer,
    File,
    DataUri
});
reflect_unit_enum!(BufferStorage { File, DataUri });
reflect_unit_enum!(Interpolation {
    Linear,
    Step,
    CubicSpline,
});

/// A field of a reflected map, or the type's default when it's missing.
fn field<T: Reflect + Default>(map: &Dynamic, name: &str) -> Result<T, ReflectError> {
    map.get(name).map_or(Ok(T::default()), T::from_dynamic)
}

/// A number in a map, or `default` where it's missing or unset.
fn number_or(map: &Dynamic, name: &str, default: f32) -> Result<f32, ReflectError> {
    match map.get(name) {
        None | Some(Dynamic::None) => Ok(default),
        Some(value) => f32::from_dynamic(value),
    }
}

impl Reflect for TextureRef {
    fn reflect(&self) -> Dynamic {
        Dynamic::map([
            ("texture", self.texture.reflect()),
            ("tex_coord", self.tex_coord.reflect()),
            ("transform", self.transform.reflect()),
            ("extras", self.extras.reflect()),
            ("extensions", self.extensions.reflect()),
        ])
    }

    fn from_dynamic(value: &Dynamic) -> Result<Self, ReflectError> {
        if !matches!(value, Dynamic::Map(_)) {
            return Err(ReflectError::expected("a texture reference", value));
        }
        Ok(Self {
            texture: Handle::from_dynamic(value.get("texture").ok_or_else(|| {
                ReflectError::Invalid("a texture reference needs a texture".into())
            })?)?,
            tex_coord: field(value, "tex_coord")?,
            transform: field(value, "transform")?,
            extras: field(value, "extras")?,
            extensions: field(value, "extensions")?,
        })
    }

    fn hints() -> Vec<(&'static str, Hint)> {
        vec![
            ("tex_coord", Hint::Index),
            ("transform.rotation", Hint::Angle),
            ("transform.tex_coord", Hint::Index),
        ]
    }
}

/// "TRS" or "Matrix", the choices the inspector offers; a kept matrix reflects as
/// `{type: "Matrix", matrix: [16 numbers]}`, so copies (duplicate, paste) keep it. "Trs" reads
/// as "TRS".
impl Reflect for TransformStorage {
    fn reflect(&self) -> Dynamic {
        match self {
            Self::Trs => Dynamic::String("TRS".into()),
            Self::Matrix(None) => Dynamic::String("Matrix".into()),
            Self::Matrix(Some(matrix)) => Dynamic::map([
                ("type", Dynamic::String("Matrix".into())),
                ("matrix", matrix.to_vec().reflect()),
            ]),
        }
    }

    fn from_dynamic(value: &Dynamic) -> Result<Self, ReflectError> {
        let (name, matrix) = match value {
            Dynamic::String(name) => (name.as_str(), None),
            Dynamic::Map(_) => (
                match value.get("type") {
                    Some(Dynamic::String(name)) => name.as_str(),
                    other => {
                        return Err(ReflectError::expected(
                            "a type name",
                            other.unwrap_or(&Dynamic::None),
                        ));
                    }
                },
                value.get("matrix"),
            ),
            other => return Err(ReflectError::expected("TRS or Matrix", other)),
        };
        match name {
            "TRS" | "Trs" => Ok(Self::Trs),
            "Matrix" => Ok(Self::Matrix(match matrix {
                None | Some(Dynamic::None) => None,
                Some(list) => Some(
                    <[f32; 16]>::try_from(Vec::<f32>::from_dynamic(list)?)
                        .map_err(|_| ReflectError::Invalid("a matrix has 16 numbers".into()))?,
                ),
            })),
            other => Err(ReflectError::Invalid(format!(
                "a transform is stored as TRS or Matrix, not {other}"
            ))),
        }
    }

    fn choices() -> Option<&'static [&'static str]> {
        Some(&["TRS", "Matrix"])
    }
}

/// glTF's names for animated paths; other paths (from extensions) as they are.
impl Reflect for TargetPath {
    fn reflect(&self) -> Dynamic {
        Dynamic::String(
            match self {
                Self::Translation => "translation",
                Self::Rotation => "rotation",
                Self::Scale => "scale",
                Self::Weights => "weights",
                Self::Other(path) => path,
            }
            .to_owned(),
        )
    }

    fn from_dynamic(value: &Dynamic) -> Result<Self, ReflectError> {
        Ok(match String::from_dynamic(value)?.as_str() {
            "translation" => Self::Translation,
            "rotation" => Self::Rotation,
            "scale" => Self::Scale,
            "weights" => Self::Weights,
            other => Self::Other(other.to_owned()),
        })
    }
}

impl Reflect for Projection {
    fn reflect(&self) -> Dynamic {
        match *self {
            Self::Perspective {
                aspect_ratio,
                yfov,
                zfar,
                znear,
            } => Dynamic::map([
                ("type", Dynamic::String("perspective".into())),
                ("aspect_ratio", aspect_ratio.reflect()),
                ("yfov", yfov.reflect()),
                ("zfar", zfar.reflect()),
                ("znear", znear.reflect()),
            ]),
            Self::Orthographic {
                xmag,
                ymag,
                zfar,
                znear,
            } => Dynamic::map([
                ("type", Dynamic::String("orthographic".into())),
                ("xmag", xmag.reflect()),
                ("ymag", ymag.reflect()),
                ("zfar", zfar.reflect()),
                ("znear", znear.reflect()),
            ]),
        }
    }

    fn from_dynamic(value: &Dynamic) -> Result<Self, ReflectError> {
        let kind = value
            .get("type")
            .ok_or_else(|| ReflectError::expected("a projection with a type", value))?;
        match String::from_dynamic(kind)?.as_str() {
            // Fields the other type has are dropped, and missing ones get a usable default, so
            // switching a camera's type keeps what carries over (its near and far planes).
            "perspective" => Ok(Self::Perspective {
                aspect_ratio: field(value, "aspect_ratio")?,
                yfov: number_or(value, "yfov", 0.8)?,
                zfar: field(value, "zfar")?,
                znear: number_or(value, "znear", 0.01)?,
            }),
            "orthographic" => Ok(Self::Orthographic {
                xmag: number_or(value, "xmag", 1.0)?,
                ymag: number_or(value, "ymag", 1.0)?,
                // Orthographic cameras need a far plane.
                zfar: number_or(value, "zfar", 100.0)?,
                znear: number_or(value, "znear", 0.01)?,
            }),
            other => Err(ReflectError::Invalid(format!("no projection type {other}"))),
        }
    }

    fn hints() -> Vec<(&'static str, Hint)> {
        vec![
            ("type", Hint::choices(&["perspective", "orthographic"])),
            ("yfov", Hint::Angle),
            ("aspect_ratio", Hint::Optional),
            ("zfar", Hint::Optional),
        ]
    }
}
