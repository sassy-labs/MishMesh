//! Data of the glTF extensions MishMesh supports (ADR-0017), typed: a field where the data is part
//! of a value (a texture reference's transform), an attached table keyed to its owner otherwise.
//! Import fills them and export writes them back; extensions MishMesh doesn't support pass through
//! as JSON in the owners' `extensions` columns.

use mishmesh_store::{Dynamic, Handle, Reflect, ReflectError, Table};

use std::sync::Arc;

use mishmesh_mesh::primitive::{Attributes, SharedData};

use crate::{
    Animation, AnimationChannel, Asset, Camera, Extensions, Extras, Image, Material, Mesh, Node,
    Primitive, Scene, Texture,
};

/// `KHR_texture_transform`: offset, rotation (radians, counter-clockwise) and scale of a texture
/// reference's UVs, and the UV set to use instead of the reference's own.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TextureTransform {
    pub offset: [f32; 2],
    pub rotation: f32,
    pub scale: [f32; 2],
    pub tex_coord: Option<u32>,
}

impl Default for TextureTransform {
    fn default() -> Self {
        Self {
            offset: [0.0; 2],
            rotation: 0.0,
            scale: [1.0; 2],
            tex_coord: None,
        }
    }
}

impl TextureTransform {
    /// The 2×3 matrix taking UVs to transformed UVs (translation × rotation × scale), by rows.
    ///
    /// The rotation turns the way Khronos' TextureTransformTest sample and three.js do, which is
    /// the transpose of the rotation in the extension README's GLSL read literally.
    pub fn matrix(&self) -> [[f32; 3]; 2] {
        let (sin, cos) = self.rotation.sin_cos();
        let [sx, sy] = self.scale;
        [
            [cos * sx, sin * sy, self.offset[0]],
            [-sin * sx, cos * sy, self.offset[1]],
        ]
    }
}

impl Reflect for TextureTransform {
    fn reflect(&self) -> Dynamic {
        Dynamic::map([
            ("offset", self.offset.reflect()),
            ("rotation", self.rotation.reflect()),
            ("scale", self.scale.reflect()),
            ("tex_coord", self.tex_coord.reflect()),
        ])
    }

    fn from_dynamic(value: &Dynamic) -> Result<Self, ReflectError> {
        if !matches!(value, Dynamic::Map(_)) {
            return Err(ReflectError::expected("a texture transform", value));
        }
        let defaults = Self::default();
        let field = |name| value.get(name);
        Ok(Self {
            offset: field("offset").map_or(Ok(defaults.offset), <[f32; 2]>::from_dynamic)?,
            rotation: field("rotation").map_or(Ok(defaults.rotation), f32::from_dynamic)?,
            scale: field("scale").map_or(Ok(defaults.scale), <[f32; 2]>::from_dynamic)?,
            tex_coord: field("tex_coord").map_or(Ok(None), Option::<u32>::from_dynamic)?,
        })
    }
}

/// `KHR_materials_emissive_strength`: a factor on the material's emissive colour, so it can exceed
/// one.
#[derive(Table, Clone, Debug, PartialEq)]
#[table(class = Authored)]
pub struct MaterialEmissiveStrength {
    #[index]
    pub material: Option<Handle<Material>>,
    pub strength: f32,
}

impl Default for MaterialEmissiveStrength {
    fn default() -> Self {
        Self {
            material: None,
            strength: 1.0,
        }
    }
}

/// `KHR_materials_unlit`: a row marks its material unlit (shown in its base colour, without
/// lighting).
#[derive(Table, Clone, Debug, Default, PartialEq)]
#[table(class = Authored)]
pub struct MaterialUnlit {
    #[index]
    pub material: Option<Handle<Material>>,
}

/// The kind of a punctual light.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum LightKind {
    /// Infinitely far away, shining down the node's -Z axis; intensity in lux.
    Directional,
    /// Shining in all directions from the node's position; intensity in candela.
    #[default]
    Point,
    /// A cone down the node's -Z axis; intensity in candela.
    Spot,
}

mishmesh_store::reflect_unit_enum!(LightKind {
    Directional,
    Point,
    Spot
});

/// `KHR_lights_punctual`: a light, placed in the scene by the nodes that use it ([`NodeLight`]).
/// The cone angles only matter for spot lights, the range only for point and spot lights.
#[derive(Table, Clone, Debug, PartialEq)]
#[table(class = Authored)]
pub struct Light {
    pub name: Option<String>,
    pub kind: LightKind,
    /// Linear RGB.
    #[hint(color)]
    pub color: [f32; 3],
    pub intensity: f32,
    /// Where the light fades to nothing; `None` is unlimited (inverse-square falloff only).
    pub range: Option<f32>,
    /// Radians from the cone's axis where its falloff starts.
    #[hint(angle)]
    pub inner_cone_angle: f32,
    /// Radians from the cone's axis where its falloff ends.
    #[hint(angle)]
    pub outer_cone_angle: f32,
    pub extras: Extras,
    pub extensions: Extensions,
}

impl Default for Light {
    fn default() -> Self {
        Self {
            name: None,
            kind: LightKind::Point,
            color: [1.0; 3],
            intensity: 1.0,
            range: None,
            inner_cone_angle: 0.0,
            outer_cone_angle: std::f32::consts::FRAC_PI_4,
            extras: None,
            extensions: None,
        }
    }
}

/// `KHR_lights_punctual` on a node: the light the node places.
#[derive(Table, Clone, Debug, Default, PartialEq)]
#[table(class = Authored)]
pub struct NodeLight {
    #[index]
    pub node: Option<Handle<Node>>,
    #[index]
    pub light: Option<Handle<Light>>,
}

/// `EXT_mesh_gpu_instancing`: the node's mesh is drawn once per instance instead of once, each
/// instance placed by its `TRANSLATION`, `ROTATION` and `SCALE` (in the node's space, all
/// optional). Custom attributes (`_ID` and the like) are kept as they came. Every attribute has
/// one value per instance.
#[derive(Table, Clone, Debug, Default, PartialEq)]
#[table(class = Authored)]
pub struct MeshInstances {
    #[index]
    pub node: Option<Handle<Node>>,
    pub attributes: Arc<Attributes>,
}

impl MeshInstances {
    /// An attribute by name.
    pub fn attribute(&self, name: &str) -> Option<&SharedData> {
        self.attributes
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, d)| d)
    }

    /// How many instances there are.
    pub fn count(&self) -> usize {
        self.attributes.first().map_or(0, |(_, data)| data.count())
    }
}

/// A node's instances, if its mesh is instanced.
pub fn instances_of(read: &impl mishmesh_store::Read, node: Handle<Node>) -> Option<MeshInstances> {
    if !read.has_table::<MeshInstances>() {
        return None;
    }
    let row = read.rows_by(MeshInstances::NODE, node).next()?;
    read.get_row(row).ok()
}

/// `KHR_materials_variants`: one of the document's named material variants (such as colourways
/// of a product), in the order the file lists them.
#[derive(Table, Clone, Debug, Default, PartialEq)]
#[table(class = Authored)]
pub struct MaterialVariant {
    pub name: Option<String>,
    pub extras: Extras,
    pub extensions: Extensions,
}

/// `KHR_materials_variants` on a primitive: the material it shows in one variant instead of its
/// own. The primitive is named by its mesh and its position among the mesh's primitives, which
/// stays the same when an edited mesh's primitives are derived again.
#[derive(Table, Clone, Debug, Default, PartialEq)]
#[table(class = Authored)]
pub struct VariantMapping {
    #[index]
    pub mesh: Option<Handle<Mesh>>,
    /// Which of the mesh's primitives, in order.
    pub primitive: u32,
    #[index]
    pub variant: Option<Handle<MaterialVariant>>,
    #[index]
    pub material: Option<Handle<Material>>,
    /// The file's name for the mapping, if it gave one.
    pub name: Option<String>,
}

/// The material primitive `index` of `mesh` shows in `variant`, if the variant maps it.
pub fn variant_material(
    read: &impl mishmesh_store::Read,
    mesh: Handle<Mesh>,
    index: u32,
    variant: Handle<MaterialVariant>,
) -> Option<Handle<Material>> {
    if !read.has_table::<VariantMapping>() {
        return None;
    }
    read.rows_by(VariantMapping::VARIANT, variant)
        .filter_map(|row| read.get_row::<VariantMapping>(row).ok())
        .find(|m| m.mesh == Some(mesh) && m.primitive == index)?
        .material
}

/// The light a node places, if any.
pub fn light_of(read: &impl mishmesh_store::Read, node: Handle<Node>) -> Option<Handle<Light>> {
    if !read.has_table::<NodeLight>() {
        return None;
    }
    let row = read.rows_by(NodeLight::NODE, node).next()?;
    read.get(NodeLight::LIGHT, row)
        .ok()
        .copied()
        .flatten()
        .filter(|&light| read.contains(light))
}

/// A material's emissive strength (1 without the extension) and whether it's unlit.
pub fn material_extensions(
    read: &impl mishmesh_store::Read,
    material: Handle<Material>,
) -> (f32, bool) {
    let strength = read
        .rows_by(MaterialEmissiveStrength::MATERIAL, material)
        .next()
        .and_then(|row| {
            read.get(MaterialEmissiveStrength::STRENGTH, row)
                .ok()
                .copied()
        })
        .unwrap_or(1.0);
    let unlit = read
        .rows_by(MaterialUnlit::MATERIAL, material)
        .next()
        .is_some();
    (strength, unlit)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn transforms_compose_like_the_spec() {
        // A quarter turn takes u to -v, as the TextureTransformTest sample expects.
        let quarter = TextureTransform {
            rotation: std::f32::consts::FRAC_PI_2,
            ..TextureTransform::default()
        };
        let [r0, r1] = quarter.matrix();
        let (u, v) = (
            r0[0] * 1.0 + r0[1] * 0.0 + r0[2],
            r1[0] * 1.0 + r1[1] * 0.0 + r1[2],
        );
        assert!(u.abs() < 1e-6 && (v + 1.0).abs() < 1e-6, "{u}, {v}");
        // Scale applies before the rotation, the offset after.
        let t = TextureTransform {
            offset: [0.5, 0.25],
            scale: [2.0, 3.0],
            ..TextureTransform::default()
        };
        assert_eq!(t.matrix(), [[2.0, 0.0, 0.5], [-0.0, 3.0, 0.25]]);
        assert_eq!(
            TextureTransform::from_dynamic(&t.reflect()).unwrap(),
            t,
            "reflects both ways"
        );
    }
}

/// `KHR_node_visibility`: whether the node shows. A hidden node hides its descendants whatever
/// theirs say; cameras aren't affected.
#[derive(Table, Clone, Debug, PartialEq)]
#[table(class = Authored)]
pub struct NodeVisibility {
    #[index]
    pub node: Option<Handle<Node>>,
    pub visible: bool,
}

/// `KHR_node_selectability`: whether a viewer may let users select the node (and, through it,
/// its descendants). The editor itself still selects it.
#[derive(Table, Clone, Debug, PartialEq)]
#[table(class = Authored)]
pub struct NodeSelectability {
    #[index]
    pub node: Option<Handle<Node>>,
    pub selectable: bool,
}

/// `KHR_node_hoverability`: whether a viewer reacts to pointers hovering over the node (and its
/// descendants).
#[derive(Table, Clone, Debug, PartialEq)]
#[table(class = Authored)]
pub struct NodeHoverability {
    #[index]
    pub node: Option<Handle<Node>>,
    pub hoverable: bool,
}

macro_rules! default_true {
    ($table:ident, $flag:ident) => {
        impl Default for $table {
            fn default() -> Self {
                Self {
                    node: None,
                    $flag: true,
                }
            }
        }
    };
}
default_true!(NodeVisibility, visible);
default_true!(NodeSelectability, selectable);
default_true!(NodeHoverability, hoverable);

/// Whether the node's own `KHR_node_visibility` lets it show (ancestors aside).
pub fn visible(read: &impl mishmesh_store::Read, node: Handle<Node>) -> bool {
    if !read.has_table::<NodeVisibility>() {
        return true;
    }
    read.rows_by(NodeVisibility::NODE, node)
        .next()
        .and_then(|row| read.get(NodeVisibility::VISIBLE, row).ok().copied())
        .unwrap_or(true)
}

/// `KHR_xmp_json_ld`: a metadata packet (a JSON-LD object of XMP properties), in the order the
/// file lists them.
#[derive(Table, Clone, Debug, Default, PartialEq)]
#[table(class = Authored)]
pub struct XmpPacket {
    pub packet: Extras,
}

macro_rules! xmp_reference {
    ($(#[$doc:meta])* $table:ident, $owner:ident) => {
        $(#[$doc])*
        #[derive(Table, Clone, Debug, Default, PartialEq)]
        #[table(class = Authored)]
        pub struct $table {
            #[index]
            pub owner: Option<Handle<$owner>>,
            #[index]
            pub packet: Option<Handle<XmpPacket>>,
        }
    };
}

xmp_reference!(
    /// `KHR_xmp_json_ld` on the asset: the document's metadata packet.
    AssetXmp,
    Asset
);
xmp_reference!(
    /// `KHR_xmp_json_ld` on a scene.
    SceneXmp,
    Scene
);
xmp_reference!(
    /// `KHR_xmp_json_ld` on a node.
    NodeXmp,
    Node
);
xmp_reference!(
    /// `KHR_xmp_json_ld` on a mesh.
    MeshXmp,
    Mesh
);
xmp_reference!(
    /// `KHR_xmp_json_ld` on a material.
    MaterialXmp,
    Material
);
xmp_reference!(
    /// `KHR_xmp_json_ld` on an image.
    ImageXmp,
    Image
);
xmp_reference!(
    /// `KHR_xmp_json_ld` on an animation.
    AnimationXmp,
    Animation
);

/// `EXT_texture_webp`: the texture's WebP image. The texture's own source, if it has one, is the
/// fallback for viewers without WebP; MishMesh shows the fallback when there is one.
#[derive(Table, Clone, Debug, Default, PartialEq)]
#[table(class = Authored)]
pub struct TextureWebp {
    #[index]
    pub texture: Option<Handle<Texture>>,
    #[index]
    pub source: Option<Handle<Image>>,
}

/// The image a texture shows: its own source, or its WebP one (`EXT_texture_webp`).
pub fn texture_image(
    read: &impl mishmesh_store::Read,
    texture: &Texture,
    handle: Handle<Texture>,
) -> Option<Handle<Image>> {
    texture.source.or_else(|| {
        if !read.has_table::<TextureWebp>() {
            return None;
        }
        let row = read.rows_by(TextureWebp::TEXTURE, handle).next()?;
        read.get(TextureWebp::SOURCE, row).ok().copied().flatten()
    })
}

/// `KHR_animation_pointer`: the property an animation channel (target path `pointer`) animates.
/// It's named by its owner (one of the four) and its path below the owner in glTF's object model,
/// as the pointer gives it (such as `pbrMetallicRoughness/baseColorFactor`), so export can write
/// the pointer with the owner's index in the saved file. Deleting the owner leaves the row naming
/// nothing; export then leaves the channel out. Pointers MishMesh can't resolve stay in the
/// channel's target extensions instead, as they came.
#[derive(Table, Clone, Debug, Default, PartialEq)]
#[table(class = Authored)]
pub struct ChannelPointer {
    #[index]
    pub channel: Option<Handle<AnimationChannel>>,
    #[index]
    pub node: Option<Handle<Node>>,
    #[index]
    pub material: Option<Handle<Material>>,
    #[index]
    pub light: Option<Handle<Light>>,
    #[index]
    pub camera: Option<Handle<Camera>>,
    #[index]
    pub mesh: Option<Handle<Mesh>>,
    pub path: String,
}

/// The property an animation channel's pointer names, if it has one.
pub fn channel_pointer(
    read: &impl mishmesh_store::Read,
    channel: Handle<AnimationChannel>,
) -> Option<ChannelPointer> {
    if !read.has_table::<ChannelPointer>() {
        return None;
    }
    let row = read.rows_by(ChannelPointer::CHANNEL, channel).next()?;
    read.get_row(row).ok()
}

/// `KHR_gaussian_splatting`: the primitive (mode `POINTS`) is a set of 3D Gaussian splats. Each
/// point's splat is in its attributes: `POSITION`, `KHR_gaussian_splatting:ROTATION`, `:SCALE`,
/// `:OPACITY` and the spherical harmonics' coefficients `:SH_DEGREE_l_COEF_m`. The strings are
/// the extension's (only `ellipse`, `perspective` and `cameraDistance` are defined so far);
/// `extensions` holds extensions nested in it.
#[derive(Table, Clone, Debug, PartialEq)]
#[table(class = Authored)]
pub struct PrimitiveSplats {
    #[index]
    pub primitive: Option<Handle<Primitive>>,
    pub kernel: String,
    /// `srgb_rec709_display` or `lin_rec709_display`.
    pub color_space: String,
    pub projection: String,
    pub sorting_method: String,
    pub extensions: Extensions,
}

impl Default for PrimitiveSplats {
    fn default() -> Self {
        Self {
            primitive: None,
            kernel: "ellipse".into(),
            color_space: "srgb_rec709_display".into(),
            projection: "perspective".into(),
            sorting_method: "cameraDistance".into(),
            extensions: None,
        }
    }
}

/// A primitive's Gaussian splat settings, if it's a set of splats.
pub fn splats_of(
    read: &impl mishmesh_store::Read,
    primitive: Handle<Primitive>,
) -> Option<PrimitiveSplats> {
    if !read.has_table::<PrimitiveSplats>() {
        return None;
    }
    let row = read.rows_by(PrimitiveSplats::PRIMITIVE, primitive).next()?;
    read.get_row(row).ok()
}
