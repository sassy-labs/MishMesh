//! glTF 2.1 (the Khronos draft, ADR-0063): what a 2.1 file holds that 2.0 has no place for: the
//! asset's thumbnail, nodes' bounding volumes and file-unique IDs.

use mishmesh_store::{Handle, Table};

use crate::{
    Animation, Asset, Camera, Extensions, Extras, Image, Light, Material, Mesh, Node, Sampler,
    Scene, Shape, Skin, Texture,
};

/// `asset.thumbnail`: the image showing the asset.
#[derive(Table, Clone, Debug, Default, PartialEq)]
#[table(class = Authored)]
pub struct AssetThumbnail {
    #[index]
    pub asset: Option<Handle<Asset>>,
    #[index]
    pub image: Option<Handle<Image>>,
}

/// `node.boundingVolume`: a shape that should enclose the node's geometry, placed in the node's
/// space by its own translation, rotation and scale. The shape is an implicit [`Shape`] or a
/// `mesh` (a `convexMesh` shape with `convex`), as colliders name theirs.
#[derive(Table, Clone, Debug, PartialEq)]
#[table(class = Authored)]
pub struct BoundingVolume {
    #[index]
    pub node: Option<Handle<Node>>,
    pub shape: Option<Handle<Shape>>,
    pub mesh: Option<Handle<Mesh>>,
    pub convex: bool,
    pub translation: [f32; 3],
    pub rotation: [f32; 4],
    pub scale: [f32; 3],
    pub extras: Extras,
    pub extensions: Extensions,
}

impl Default for BoundingVolume {
    fn default() -> Self {
        Self {
            node: None,
            shape: None,
            mesh: None,
            convex: false,
            translation: [0.0; 3],
            rotation: [0.0, 0.0, 0.0, 1.0],
            scale: [1.0; 3],
            extras: None,
            extensions: None,
        }
    }
}

/// A file-unique ID (`uniqueIds`): a stable name for an object, or for a value inside one
/// (`path`, a JSON pointer below the object, empty for the object itself). Exactly one of the
/// object columns is set; the row goes when its object does.
#[derive(Table, Clone, Debug, Default, PartialEq)]
#[table(class = Authored)]
pub struct UniqueId {
    pub id: String,
    #[index]
    pub node: Option<Handle<Node>>,
    #[index]
    pub mesh: Option<Handle<Mesh>>,
    #[index]
    pub material: Option<Handle<Material>>,
    #[index]
    pub texture: Option<Handle<Texture>>,
    #[index]
    pub image: Option<Handle<Image>>,
    #[index]
    pub sampler: Option<Handle<Sampler>>,
    #[index]
    pub camera: Option<Handle<Camera>>,
    #[index]
    pub scene: Option<Handle<Scene>>,
    #[index]
    pub skin: Option<Handle<Skin>>,
    #[index]
    pub animation: Option<Handle<Animation>>,
    #[index]
    pub shape: Option<Handle<Shape>>,
    #[index]
    pub light: Option<Handle<Light>>,
    pub path: String,
    pub extras: Extras,
    pub extensions: Extensions,
}

pub(crate) fn register(store: &mut mishmesh_store::Store) {
    store.register::<AssetThumbnail>();
    store.cascade_delete(AssetThumbnail::ASSET);
    store.cascade_delete(AssetThumbnail::IMAGE);
    store.register::<BoundingVolume>();
    store.cascade_delete(BoundingVolume::NODE);
    store.register::<UniqueId>();
    store.cascade_delete(UniqueId::NODE);
    store.cascade_delete(UniqueId::MESH);
    store.cascade_delete(UniqueId::MATERIAL);
    store.cascade_delete(UniqueId::TEXTURE);
    store.cascade_delete(UniqueId::IMAGE);
    store.cascade_delete(UniqueId::SAMPLER);
    store.cascade_delete(UniqueId::CAMERA);
    store.cascade_delete(UniqueId::SCENE);
    store.cascade_delete(UniqueId::SKIN);
    store.cascade_delete(UniqueId::ANIMATION);
    store.cascade_delete(UniqueId::SHAPE);
    store.cascade_delete(UniqueId::LIGHT);
}
