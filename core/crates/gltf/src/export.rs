use std::collections::{BTreeMap, HashMap};
use std::hash::Hash;
use std::sync::Arc;

use mishmesh_document::{
    AlphaMode, Animation, AnimationChannel, AnimationSampler, Asset, BufferStorage, Camera,
    EditableMesh, Extensions, Extras, Image, ImageStorage, Interpolation, Light, Material,
    MaterialVariant, Mesh, Node, Primitive, Projection, Sampler, Scene, SceneRoot, Skin, SkinJoint,
    TargetPath, Texture, TextureRef, VariantMapping,
};
use mishmesh_mesh::polygon::{Domain, INDEX_ENCODING};
use mishmesh_mesh::primitive::{
    AttributeData, Attributes, ComponentType, ElementKind, Encoding, SharedData, Values,
};
use mishmesh_store::{Handle, Read, Row, RowRef, Table};
use serde_json::{Map, Value};

use crate::compress::Compression;
use crate::container::GlbVersion;
use crate::ktx2::{ImageEncoding, Ktx2Mode, TextureCompression};
use crate::{EDITABLE_MESH, accessor, container, json};

/// A `.gltf` file and the files it references, by URI: the binary buffer and any images that
/// were external when imported. Write them next to the `.gltf`.
#[derive(Debug)]
pub struct GltfFiles {
    pub json: String,
    pub files: Vec<(String, Vec<u8>)>,
}

/// What an export writes beyond the document itself (File → Export…, ADR-0018). The default is
/// what Save writes.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ExportOptions {
    pub compression: Compression,
    /// How images textures show are written (ADR-0033).
    pub textures: TextureCompression,
    /// Write MikkTSpace `TANGENT`s for triangle primitives whose material uses a tangent frame
    /// but that have none (ADR-0034). Vertices split where tangents differ.
    pub tangents: bool,
    /// The `.glb` container version: GLBv3 is the glTF 2.1 draft's (ADR-0062). `.gltf` files
    /// ignore it.
    pub glb: GlbVersion,
}

/// Writes the document as a self-contained `.glb`: every image goes in its binary chunk, whatever
/// its storage (a `.glb` with data URIs works, but the validator warns against it).
pub fn export_glb(read: &impl Read) -> Vec<u8> {
    export_glb_with(read, &ExportOptions::default())
}

/// [`export_glb`] with options.
pub fn export_glb_with(read: &impl Read, options: &ExportOptions) -> Vec<u8> {
    let (root, bin, _) = Exporter::new(read, false, options).run(None);
    let json = serde_json::to_vec(&root).expect("glTF JSON serializes");
    container::write_glb(&json, &bin, options.glb)
}

/// Writes the document as `.gltf` JSON plus one binary buffer named `bin_uri` (or the asset's
/// `buffer_uri`), or inline when
/// the document keeps it that way. Images go where their `storage` says (ADR-0036).
pub fn export_gltf(read: &impl Read, bin_uri: &str) -> GltfFiles {
    export_gltf_with(read, bin_uri, &ExportOptions::default())
}

/// [`export_gltf`] with options.
pub fn export_gltf_with(read: &impl Read, bin_uri: &str, options: &ExportOptions) -> GltfFiles {
    let asset = read.rows::<Asset>().next();
    // The name the document gives the buffer's file, if it's one inside the `.gltf`'s folder.
    let named = asset
        .and_then(|asset| read.get(Asset::BUFFER_URI, asset).ok().cloned().flatten())
        .map(|uri| uri.trim().to_owned())
        .filter(|uri| safe_relative_uri(uri));
    let bin_uri = named.as_deref().unwrap_or(bin_uri);
    let (mut root, bin, mut files) = Exporter::new(read, true, options).run(Some(bin_uri));
    let inline = asset.and_then(|asset| read.get(Asset::BUFFER_STORAGE, asset).ok().copied())
        == Some(BufferStorage::DataUri);
    if inline {
        if let Some(buffer) = root.buffers.first_mut() {
            buffer.uri = Some(format!(
                "data:application/octet-stream;base64,{}",
                container::base64_encode(&bin)
            ));
        }
    } else if !bin.is_empty() {
        files.insert(0, (bin_uri.to_owned(), bin));
    }
    GltfFiles {
        json: serde_json::to_string_pretty(&root).expect("glTF JSON serializes"),
        files,
    }
}

/// Writes the document as one self-contained `.gltf`, with the buffer inlined as a base64
/// `data:` URI. Larger than `.glb`; handy for small files and tests.
pub fn export_gltf_embedded(read: &impl Read) -> String {
    let (mut root, bin, _) = Exporter::new(read, false, &ExportOptions::default()).run(None);
    if let Some(buffer) = root.buffers.first_mut() {
        buffer.uri = Some(format!(
            "data:application/octet-stream;base64,{}",
            container::base64_encode(&bin)
        ));
    }
    serde_json::to_string_pretty(&root).expect("glTF JSON serializes")
}

/// Files referenced by URI: `(uri, bytes)`.
type Files = Vec<(String, Vec<u8>)>;

/// `asset.generator` of every exported file.
pub const GENERATOR: &str = concat!("MishMesh ", env!("CARGO_PKG_VERSION"));

const ARRAY_BUFFER: u32 = 34962;
const ELEMENT_ARRAY_BUFFER: u32 = 34963;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Usage {
    Vertex,
    Index,
    Other,
}

/// Maps row handles to glTF indices (slot order).
fn indices<T: Table>(read: &impl Read) -> (Vec<Handle<T>>, HashMap<Handle<T>, u32>) {
    let handles: Vec<Handle<T>> = read.rows::<T>().collect();
    let map = handles
        .iter()
        .enumerate()
        .map(|(i, &h)| (h, i as u32))
        .collect();
    (handles, map)
}

fn index_of<T>(map: &HashMap<Handle<T>, u32>, handle: Option<Handle<T>>) -> Option<u32>
where
    Handle<T>: Hash + Eq,
{
    handle.and_then(|handle| map.get(&handle).copied())
}

struct Exporter<'r, R: Read> {
    read: &'r R,
    root: json::Root,
    bin: Vec<u8>,
    /// Accessor index per shared data, so data shared between objects is written once.
    accessors: HashMap<*const AttributeData, u32>,
    /// Morph targets' accessors, which may be sparse (ADR-0038).
    target_accessors: HashMap<*const AttributeData, u32>,
    /// Keep images with an external URI as separate files instead of embedding them.
    external_images: bool,
    files: Files,
    /// Supported extensions (ADR-0017) the document uses, for `extensionsUsed`.
    used: std::collections::BTreeSet<&'static str>,
    /// Supported extensions (of `used`) a viewer must implement to read the file.
    required: std::collections::BTreeSet<&'static str>,
    compression: Compression,
    textures: TextureCompression,
    tangents: bool,
    /// Primitives with generated tangents, kept until the export ends: the accessor cache keys
    /// on data addresses, which freed data would hand on.
    generated: Vec<Primitive>,
}

/// What KTX2 export (ADR-0033) writes: the encoded images, which texture shows which, and which
/// images give their place to an encoding.
#[derive(Default)]
struct Ktx2Plan {
    /// KTX2 bytes per image and colour space (sRGB or linear).
    encoded: HashMap<(Handle<Image>, bool), Vec<u8>>,
    /// The encoding each texture shows.
    textures: HashMap<Handle<Texture>, (Handle<Image>, bool)>,
    /// Images written as one of their encodings (by colour space) instead of as they are, when
    /// there's no fallback and every texture referencing them shows that encoding.
    in_place: HashMap<Handle<Image>, bool>,
}

/// `CLAMP_TO_EDGE`.
const CLAMP_TO_EDGE: u32 = 33071;

impl<'r, R: Read> Exporter<'r, R> {
    fn new(read: &'r R, external_images: bool, options: &ExportOptions) -> Self {
        Self {
            read,
            root: json::Root::default(),
            bin: Vec::new(),
            accessors: HashMap::new(),
            target_accessors: HashMap::new(),
            external_images,
            files: Vec::new(),
            used: std::collections::BTreeSet::new(),
            required: std::collections::BTreeSet::new(),
            compression: options.compression,
            textures: options.textures,
            tangents: options.tangents,
            generated: Vec::new(),
        }
    }

    fn row<T: Row>(&self, handle: Handle<T>) -> T {
        self.read
            .get_row(handle)
            .expect("rows listed by the store are live")
    }

    /// A node's `KHR_node_visibility`, `_selectability` and `_hoverability` flags, into its
    /// extensions. With `core_visible` (a glTF 2.1 file whose minimum version is 2.1), visibility
    /// is returned for the node's own `visible` instead.
    fn node_flags(
        &mut self,
        node: Handle<Node>,
        map: &mut json::Extensions,
        core_visible: bool,
    ) -> Option<bool> {
        use mishmesh_document::NodeVisibility;
        let read = self.read;
        if core_visible {
            let visible = read
                .has_table::<NodeVisibility>()
                .then(|| read.rows_by(NodeVisibility::NODE, node).next())
                .flatten()
                .and_then(|row| read.get(NodeVisibility::VISIBLE, row).ok().copied());
            self.flags(node, map, false);
            return visible;
        }
        self.flags(node, map, true);
        None
    }

    fn flags(&mut self, node: Handle<Node>, map: &mut json::Extensions, visibility: bool) {
        use mishmesh_document::{NodeHoverability, NodeSelectability, NodeVisibility};
        let read = self.read;
        macro_rules! flag {
            ($table:ident, $column:ident, $name:expr, $key:literal) => {
                if read.has_table::<$table>() {
                    if let Some(value) = read
                        .rows_by($table::NODE, node)
                        .next()
                        .and_then(|row| read.get($table::$column, row).ok().copied())
                    {
                        map.get_or_insert_with(Map::new)
                            .insert($name.to_owned(), serde_json::json!({ $key: value }));
                        self.used.insert($name);
                    }
                }
            };
        }
        if visibility {
            flag!(
                NodeVisibility,
                VISIBLE,
                crate::khr::NODE_VISIBILITY,
                "visible"
            );
        }
        flag!(
            NodeSelectability,
            SELECTABLE,
            crate::khr::NODE_SELECTABILITY,
            "selectable"
        );
        flag!(
            NodeHoverability,
            HOVERABLE,
            crate::khr::NODE_HOVERABILITY,
            "hoverable"
        );
    }

    /// The JSON, the binary buffer, and external files by URI.
    fn run(mut self, bin_uri: Option<&str>) -> (json::Root, Vec<u8>, Files) {
        let read = self.read;
        let asset = read
            .rows::<Asset>()
            .next()
            .map(|a| self.row(a))
            .unwrap_or_default();
        // glTF 2.1 (ADR-0063) when the document is a 2.1 one or holds what only 2.1 can say;
        // 2.0 otherwise. External assets are always merged on open (ADR-0062).
        let v21 = writes_gltf_2_1(read);
        let target = if v21 { (2, 1) } else { (2, 0) };
        let min_version = asset
            .min_version
            .clone()
            .filter(|min| crate::import::parse_version(min).is_some_and(|min| min <= target));
        // Promoted extensions' features in their core form where the minimum version allows it.
        let core_form = v21 && min_version.as_deref() == Some("2.1");
        self.root.asset = json::Asset {
            copyright: asset.copyright.clone(),
            // This file is MishMesh's output; the imported generator stays on the Asset row.
            generator: Some(GENERATOR.to_owned()),
            version: if v21 { "2.1" } else { "2.0" }.to_owned(),
            min_version,
            thumbnail: None,
            extensions: json_extensions(&asset.extensions),
            extras: json_extras(&asset.extras),
        };
        self.root.extensions_used = asset.extensions_used.clone();
        self.root.extensions_required = asset.extensions_required.clone();
        self.root.extensions = json_extensions(&asset.root_extensions);
        self.root.extras = json_extras(&asset.root_extras);

        let (samplers, sampler_index) = indices::<Sampler>(read);
        for &handle in &samplers {
            let s = self.row(handle);
            self.root.samplers.push(json::Sampler {
                mag_filter: s.mag_filter,
                min_filter: s.min_filter,
                wrap_s: (s.wrap_s != Sampler::REPEAT).then_some(s.wrap_s),
                wrap_t: (s.wrap_t != Sampler::REPEAT).then_some(s.wrap_t),
                name: s.name,
                extensions: json_extensions(&s.extensions),
                extras: json_extras(&s.extras),
            });
        }

        let (images, image_index) = indices::<Image>(read);
        let (fallback, plan) = match self.textures {
            TextureCompression::Keep => (true, Ktx2Plan::default()),
            TextureCompression::Ktx2 { mode, fallback } => {
                (fallback, self.ktx2_plan(&images, mode, fallback))
            }
        };
        // The written image of each encoding.
        let mut ktx2_index: HashMap<(Handle<Image>, bool), u32> = HashMap::new();
        // File names already used: the buffer's, then each image file's.
        let mut taken: std::collections::HashSet<String> =
            bin_uri.map(str::to_lowercase).into_iter().collect();
        for &handle in &images {
            let image = self.row(handle);
            if let Some(&srgb) = plan.in_place.get(&handle) {
                let index = self.ktx2_image(&plan.encoded[&(handle, srgb)], image.name.clone());
                let written = &mut self.root.images[index as usize];
                written.extensions = json_extensions(&image.extensions);
                written.extras = json_extras(&image.extras);
                ktx2_index.insert((handle, srgb), index);
                continue;
            }
            // Where the image goes (ADR-0036): a `.glb` keeps every image in its binary chunk.
            let mime = || {
                image
                    .mime_type
                    .clone()
                    .unwrap_or_else(|| sniff_mime(&image.data).to_owned())
            };
            let (uri, buffer_view, mime_type) = if image.data.is_empty() {
                (image.uri.clone(), None, image.mime_type.clone())
            } else {
                match image.storage {
                    ImageStorage::DataUri if self.external_images => (
                        Some(format!(
                            "data:{};base64,{}",
                            mime(),
                            container::base64_encode(&image.data)
                        )),
                        None,
                        image.mime_type.clone(),
                    ),
                    ImageStorage::File if self.external_images => {
                        let uri = file_uri(&image, &mime(), &mut taken);
                        self.files.push((uri.clone(), image.data.to_vec()));
                        (Some(uri), None, image.mime_type.clone())
                    }
                    ImageStorage::File | ImageStorage::DataUri | ImageStorage::Buffer => {
                        (None, Some(self.view(&image.data, None, None)), Some(mime()))
                    }
                }
            };
            self.root.images.push(json::Image {
                uri,
                mime_type,
                buffer_view,
                name: image.name,
                extensions: json_extensions(&image.extensions),
                extras: json_extras(&image.extras),
            });
        }

        // Encodings that don't replace an image follow the images.
        for &handle in &images {
            for srgb in [true, false] {
                if let Some(bytes) = plan.encoded.get(&(handle, srgb))
                    && !ktx2_index.contains_key(&(handle, srgb))
                {
                    let index = self.ktx2_image(bytes, self.row(handle).name);
                    ktx2_index.insert((handle, srgb), index);
                }
            }
        }

        let (textures, texture_index) = indices::<Texture>(read);
        for &handle in &textures {
            let t = self.row(handle);
            let mut extensions = json_extensions(&t.extensions);
            // KHR_texture_basisu: replaces the texture's images when there's no fallback.
            let ktx2 = plan.textures.get(&handle).map(|key| ktx2_index[key]);
            if let Some(ktx2) = ktx2 {
                extensions.get_or_insert_with(Map::new).insert(
                    crate::compression::BASISU.to_owned(),
                    serde_json::json!({ "source": ktx2 }),
                );
                self.used.insert(crate::compression::BASISU);
                if !fallback {
                    self.required.insert(crate::compression::BASISU);
                }
            }
            let replaced = ktx2.is_some() && !fallback;
            // EXT_texture_webp: required when there's no fallback image.
            let webp = read
                .has_table::<mishmesh_document::TextureWebp>()
                .then(|| {
                    read.rows_by(mishmesh_document::TextureWebp::TEXTURE, handle)
                        .next()
                })
                .flatten()
                .and_then(|row| {
                    read.get(mishmesh_document::TextureWebp::SOURCE, row)
                        .ok()
                        .copied()
                })
                .flatten();
            let mut source = index_of(&image_index, t.source).filter(|_| !replaced);
            let webp = index_of(&image_index, webp).filter(|_| !replaced);
            // glTF 2.1 with minimum version 2.1: a WebP image without a fallback is the source.
            let webp = match webp {
                Some(webp) if core_form && source.is_none() => {
                    source = Some(webp);
                    None
                }
                webp => webp,
            };
            if let Some(webp) = webp {
                extensions.get_or_insert_with(Map::new).insert(
                    crate::khr::WEBP.to_owned(),
                    serde_json::json!({ "source": webp }),
                );
                self.used.insert(crate::khr::WEBP);
                if t.source.is_none() {
                    self.required.insert(crate::khr::WEBP);
                }
            }
            self.root.textures.push(json::Texture {
                sampler: index_of(&sampler_index, t.sampler),
                source,
                name: t.name,
                extensions,
                extras: json_extras(&t.extras),
            });
        }

        let (materials, material_index) = indices::<Material>(read);
        for &handle in &materials {
            let m = self.row(handle);
            let mut json = material(&m, &texture_index, &mut self.used);
            let (strength, unlit) = mishmesh_document::material_extensions(read, handle);
            let has_strength = read
                .rows_by(
                    mishmesh_document::MaterialEmissiveStrength::MATERIAL,
                    handle,
                )
                .next()
                .is_some();
            if has_strength && core_form {
                json.emissive_strength = Some(strength);
            } else if has_strength {
                json.extensions.get_or_insert_with(Map::new).insert(
                    crate::khr::EMISSIVE_STRENGTH.to_owned(),
                    serde_json::json!({ "emissiveStrength": strength }),
                );
                self.used.insert(crate::khr::EMISSIVE_STRENGTH);
            }
            if unlit {
                json.extensions
                    .get_or_insert_with(Map::new)
                    .insert(crate::khr::UNLIT.to_owned(), serde_json::json!({}));
                self.used.insert(crate::khr::UNLIT);
            }
            let used = &mut self.used;
            let written = crate::materials::export(read, handle, &mut json.extensions, &mut |t| {
                texture_info(t, &texture_index, used)
            });
            self.used.extend(written);
            self.root.materials.push(json);
        }

        let (cameras, camera_index) = indices::<Camera>(read);
        for &handle in &cameras {
            let c = self.row(handle);
            let (kind, perspective, orthographic) = match c.projection {
                Projection::Perspective {
                    aspect_ratio,
                    yfov,
                    zfar,
                    znear,
                } => (
                    "perspective",
                    Some(json::Perspective {
                        aspect_ratio,
                        yfov,
                        zfar,
                        znear,
                    }),
                    None,
                ),
                Projection::Orthographic {
                    xmag,
                    ymag,
                    zfar,
                    znear,
                } => (
                    "orthographic",
                    None,
                    Some(json::Orthographic {
                        xmag,
                        ymag,
                        zfar,
                        znear,
                    }),
                ),
            };
            self.root.cameras.push(json::Camera {
                orthographic,
                perspective,
                kind: kind.to_owned(),
                name: c.name,
                extensions: json_extensions(&c.extensions),
                extras: json_extras(&c.extras),
            });
        }

        // glTF meshes need at least one primitive. A mesh can lose all of them in the editor
        // (deleting every face); it's left out, and nodes using it export without a mesh.
        let meshes: Vec<Handle<Mesh>> = read
            .rows::<Mesh>()
            .filter(|&m| {
                !read
                    .rows_by_ordered(Primitive::MESH, m, Primitive::ORDER)
                    .is_empty()
            })
            .collect();
        let mesh_index: HashMap<Handle<Mesh>, u32> = meshes
            .iter()
            .enumerate()
            .map(|(i, &h)| (h, i as u32))
            .collect();
        // KHR_materials_variants: the variants at the root, each primitive's mappings on it.
        let (variants, variant_index) = if read.has_table::<MaterialVariant>() {
            indices::<MaterialVariant>(read)
        } else {
            (Vec::new(), HashMap::new())
        };
        if !variants.is_empty() {
            let json: Vec<Value> = variants
                .iter()
                .map(|&v| {
                    let variant = self.row(v);
                    let mut map = Map::new();
                    if let Some(name) = variant.name {
                        map.insert("name".into(), Value::from(name));
                    }
                    if let Some(extras) = variant.extras {
                        map.insert("extras".into(), (*extras).clone());
                    }
                    if let Some(extensions) = variant.extensions {
                        map.insert("extensions".into(), Value::Object((*extensions).clone()));
                    }
                    Value::Object(map)
                })
                .collect();
            self.root.extensions.get_or_insert_with(Map::new).insert(
                crate::khr::VARIANTS.to_owned(),
                serde_json::json!({ "variants": json }),
            );
            self.used.insert(crate::khr::VARIANTS);
        }
        for &handle in &meshes {
            let mesh = self.row(handle);
            let mut primitives = Vec::new();
            // The mesh's mappings by primitive, in row order.
            let mut mappings: HashMap<u32, Vec<VariantMapping>> = HashMap::new();
            if !variants.is_empty() {
                for row in read.rows_by(VariantMapping::MESH, handle) {
                    let mapping: VariantMapping = self.row(row);
                    mappings.entry(mapping.primitive).or_default().push(mapping);
                }
            }
            // Whether tangents were generated for any of the mesh's primitives.
            let mut generated_tangents = false;
            for (index, primitive) in read
                .rows_by_ordered(Primitive::MESH, handle, Primitive::ORDER)
                .into_iter()
                .enumerate()
            {
                let mut p = self.row(primitive);
                if self.tangents
                    && let Some(tangents) = crate::tangents::with_tangents(read, &p)
                {
                    self.generated.push(tangents.clone());
                    p = tangents;
                    generated_tangents = true;
                }
                let mut extensions = json_extensions(&p.extensions);
                if let Some(rows) = mappings.get(&(index as u32)) {
                    // One mapping per material and name, listing its variants, in the order
                    // the rows came (as import made them).
                    let mut groups: Vec<(Option<u32>, Option<String>, Vec<u32>)> = Vec::new();
                    for row in rows {
                        let Some(variant) = index_of(&variant_index, row.variant) else {
                            continue;
                        };
                        let material = index_of(&material_index, row.material);
                        match groups
                            .iter_mut()
                            .find(|g| g.0 == material && g.1 == row.name)
                        {
                            Some(group) => group.2.push(variant),
                            None => groups.push((material, row.name.clone(), vec![variant])),
                        }
                    }
                    let json: Vec<Value> = groups
                        .into_iter()
                        .filter_map(|(material, name, variants)| {
                            let mut map = Map::new();
                            map.insert("material".into(), Value::from(material?));
                            map.insert("variants".into(), Value::from(variants));
                            if let Some(name) = name {
                                map.insert("name".into(), Value::from(name));
                            }
                            Some(Value::Object(map))
                        })
                        .collect();
                    if !json.is_empty() {
                        extensions.get_or_insert_with(Map::new).insert(
                            crate::khr::VARIANTS.to_owned(),
                            serde_json::json!({ "mappings": json }),
                        );
                    }
                }
                if let Some(splats) = mishmesh_document::splats_of(read, primitive) {
                    extensions.get_or_insert_with(Map::new).insert(
                        crate::khr::SPLATS.to_owned(),
                        crate::khr::splats_json(&splats),
                    );
                    self.used.insert(crate::khr::SPLATS);
                }
                let draco = match self.compression {
                    Compression::Draco { quantization }
                        if p.mode.gl() == 4
                            && p.targets.is_empty()
                            && !extensions
                                .as_ref()
                                .is_some_and(|e| e.contains_key(crate::khr::SPLATS)) =>
                    {
                        crate::compress::draco(&p.attributes, p.indices.as_deref(), quantization)
                    }
                    _ => None,
                };
                let (attributes, indices) = match draco {
                    Some(draco) => {
                        let (attributes, indices, extension) = self.draco_accessors(&p, draco);
                        extensions
                            .get_or_insert_with(Map::new)
                            .insert(crate::compression::DRACO.to_owned(), extension);
                        (attributes, Some(indices))
                    }
                    None => (
                        self.attributes(&p.attributes, false),
                        p.indices
                            .as_ref()
                            .map(|i| self.accessor(i, Usage::Index, false)),
                    ),
                };
                let targets = p.targets.iter().map(|t| self.attributes(t, true)).collect();
                primitives.push(json::Primitive {
                    attributes,
                    indices,
                    material: index_of(&material_index, p.material),
                    mode: (p.mode.gl() != 4).then_some(p.mode.gl()),
                    targets,
                    extensions,
                    extras: json_extras(&p.extras),
                });
            }
            let mut extensions = json_extensions(&mesh.extensions);
            // Lossy compression and generated tangents change the primitives, so import would
            // drop the polygon form anyway: it no longer derives them exactly.
            if let Some(polygons) = &mesh.polygons
                && !self.compression.is_lossy()
                && !generated_tangents
                && let Some(editable) = self.editable_mesh(&polygons.0, &material_index)
            {
                extensions
                    .get_or_insert_with(Map::new)
                    .insert(EDITABLE_MESH.to_owned(), editable);
            }
            self.root.meshes.push(json::Mesh {
                primitives,
                weights: mesh.weights.as_deref().cloned(),
                name: mesh.name,
                extensions,
                extras: json_extras(&mesh.extras),
            });
        }
        // Listed when used, whatever the imported file said.
        let editable_used = self.root.meshes.iter().any(|m| {
            m.extensions
                .as_ref()
                .is_some_and(|e| e.contains_key(EDITABLE_MESH))
        });
        self.root.extensions_used.retain(|e| e != EDITABLE_MESH);
        if editable_used {
            self.root.extensions_used.push(EDITABLE_MESH.to_owned());
        }

        // KHR_lights_punctual: the lights at the root, each node's by index.
        let (lights, light_index) = if read.has_table::<Light>() {
            indices::<Light>(read)
        } else {
            (Vec::new(), HashMap::new())
        };
        if !lights.is_empty() {
            let json: Vec<_> = lights
                .iter()
                .map(|&l| crate::khr::light_json(&self.row(l)))
                .collect();
            self.root.extensions.get_or_insert_with(Map::new).insert(
                crate::khr::LIGHTS.to_owned(),
                serde_json::json!({ "lights": json }),
            );
            self.used.insert(crate::khr::LIGHTS);
        }

        let (nodes, node_index) = indices::<Node>(read);
        let (skins, skin_index) = indices::<Skin>(read);
        // KHR_implicit_shapes and KHR_physics_rigid_bodies (ADR-0029).
        let (shapes, bodies, physics_indices) = crate::physics::export_roots(read);
        // glTF 2.1 has shapes in the core: bounding volumes' and colliders'.
        let shapes = match shapes {
            Some(mut shapes) if v21 => {
                if let Some(Value::Array(list)) = shapes.get_mut("shapes").map(Value::take) {
                    self.root.shapes = list;
                }
                None
            }
            shapes => shapes,
        };
        // glTF 2.1: `mesh` and `convexMesh` shapes for bounding volumes and mesh colliders, after
        // the implicit ones, once per mesh and kind.
        let mesh_shapes = MeshShapes {
            base: self.root.shapes.len() as u32,
            mesh_index: &mesh_index,
            made: Default::default(),
        };
        if let Some(shapes) = shapes {
            self.root
                .extensions
                .get_or_insert_with(Map::new)
                .insert(crate::physics::SHAPES.to_owned(), shapes);
            self.used.insert(crate::physics::SHAPES);
        }
        if let Some(bodies) = bodies {
            self.root
                .extensions
                .get_or_insert_with(Map::new)
                .insert(crate::physics::RIGID_BODIES.to_owned(), bodies);
            self.used.insert(crate::physics::RIGID_BODIES);
        }
        for &handle in &nodes {
            let n = self.row(handle);
            // A matrix where the node asks for one and nothing animates its parts (ADR-0045).
            let as_matrix = n.transform_storage == mishmesh_document::TransformStorage::Matrix
                && !mishmesh_document::animated_parts(read, handle).contains(&true);
            let children = read
                .rows_by_ordered(Node::PARENT, handle, Node::ORDER)
                .into_iter()
                .filter_map(|child| node_index.get(&child).copied())
                .collect();
            // EXT_mesh_gpu_instancing: the instances' attributes as accessors.
            let instances = mishmesh_document::instances_of(read, handle).map(|instances| {
                let attributes: Map<String, Value> = instances
                    .attributes
                    .iter()
                    .map(|(name, data)| {
                        (
                            name.clone(),
                            Value::from(self.accessor(data, Usage::Other, false)),
                        )
                    })
                    .collect();
                self.used.insert(crate::khr::INSTANCING);
                serde_json::json!({ "attributes": attributes })
            });
            let visible;
            // glTF 2.1: the node's bounding volume, a mesh one as a `mesh` or `convexMesh` shape.
            let bounding_volume = v21
                .then(|| bounding_volume(read, handle, &physics_indices, &mesh_shapes))
                .flatten();
            let extensions = {
                let light = index_of(&light_index, mishmesh_document::light_of(read, handle));
                let mut map = json_extensions(&n.extensions);
                if let Some(light) = light {
                    map.get_or_insert_with(Map::new).insert(
                        crate::khr::LIGHTS.to_owned(),
                        serde_json::json!({ "light": light }),
                    );
                }
                if let Some(instances) = instances {
                    map.get_or_insert_with(Map::new)
                        .insert(crate::khr::INSTANCING.to_owned(), instances);
                }
                visible = self.node_flags(handle, &mut map, core_form);
                if let Some(physics) = crate::physics::export_node(
                    read,
                    handle,
                    &physics_indices,
                    &|n| node_index.get(&n).copied(),
                    &|m| mesh_index.get(&m).copied(),
                    v21.then_some(&|m, convex| mesh_shapes.shape(m, convex)),
                ) {
                    map.get_or_insert_with(Map::new)
                        .insert(crate::physics::RIGID_BODIES.to_owned(), physics);
                    self.used.insert(crate::physics::RIGID_BODIES);
                }
                map
            };
            self.root.nodes.push(json::Node {
                camera: index_of(&camera_index, n.camera),
                children,
                skin: index_of(&skin_index, n.skin),
                matrix: as_matrix.then(|| compose(&n)).filter(|m| *m != IDENTITY),
                mesh: index_of(&mesh_index, n.mesh),
                rotation: (!as_matrix && n.rotation != [0.0, 0.0, 0.0, 1.0]).then_some(n.rotation),
                scale: (!as_matrix && n.scale != [1.0; 3]).then_some(n.scale),
                translation: (!as_matrix && n.translation != [0.0; 3]).then_some(n.translation),
                weights: n.weights.as_deref().cloned(),
                visible,
                bounding_volume,
                external_asset: None,
                name: n.name,
                extensions,
                extras: json_extras(&n.extras),
            });
        }
        let (_, made) = mesh_shapes.made.into_inner();
        self.root.shapes.extend(made);
        for &handle in &skins {
            let skin = self.row(handle);
            let joints = read
                .rows_by_ordered(SkinJoint::SKIN, handle, SkinJoint::ORDER)
                .into_iter()
                .filter_map(|joint| index_of(&node_index, self.row(joint).node))
                .collect();
            let inverse_bind_matrices = skin
                .inverse_bind_matrices
                .as_ref()
                .map(|m| self.accessor(m, Usage::Other, false));
            self.root.skins.push(json::Skin {
                inverse_bind_matrices,
                skeleton: index_of(&node_index, skin.skeleton),
                joints,
                name: skin.name,
                extensions: json_extensions(&skin.extensions),
                extras: json_extras(&skin.extras),
            });
        }

        let (scenes, scene_index) = indices::<Scene>(read);
        for &handle in &scenes {
            let scene = self.row(handle);
            let roots = read
                .rows_by_ordered(SceneRoot::SCENE, handle, SceneRoot::ORDER)
                .into_iter()
                .filter_map(|root| index_of(&node_index, self.row(root).node))
                .collect();
            self.root.scenes.push(json::Scene {
                nodes: roots,
                name: scene.name,
                extensions: json_extensions(&scene.extensions),
                extras: json_extras(&scene.extras),
            });
        }
        self.root.scene = index_of(&scene_index, asset.default_scene);

        let (_, animation_index) = indices::<Animation>(read);
        if v21 {
            self.root.asset.thumbnail = read
                .has_table::<mishmesh_document::AssetThumbnail>()
                .then(|| read.rows::<mishmesh_document::AssetThumbnail>().next())
                .flatten()
                .and_then(|row| self.row(row).image)
                .and_then(|image| image_index.get(&image).copied());
            let indices = UniqueIdIndices {
                nodes: &node_index,
                meshes: &mesh_index,
                materials: &material_index,
                textures: &texture_index,
                images: &image_index,
                samplers: &sampler_index,
                cameras: &camera_index,
                scenes: &scene_index,
                skins: &skin_index,
                animations: &animation_index,
                lights: &light_index,
                shapes: &physics_indices,
            };
            self.root.unique_ids = unique_ids(read, &indices);
        }
        fn by_row<T>(map: &HashMap<Handle<T>, u32>) -> HashMap<RowRef, u32> {
            map.iter().map(|(h, &i)| (h.row(), i)).collect()
        }
        let core: crate::tables::CoreIndices = [
            ("Sampler", by_row(&sampler_index)),
            ("Image", by_row(&image_index)),
            ("Texture", by_row(&texture_index)),
            ("Material", by_row(&material_index)),
            ("Camera", by_row(&camera_index)),
            ("Mesh", by_row(&mesh_index)),
            ("Node", by_row(&node_index)),
            ("Skin", by_row(&skin_index)),
            ("Scene", by_row(&scene_index)),
            ("Animation", by_row(&animation_index)),
        ]
        .into_iter()
        .collect();
        // Supported extensions (ADR-0017) are listed where the document uses them, whatever the
        // imported file listed; quantized geometry requires its extension.
        self.root
            .extensions_used
            .retain(|e| !crate::khr::MANAGED.contains(&e.as_str()));
        self.root
            .extensions_required
            .retain(|e| !crate::khr::MANAGED.contains(&e.as_str()));
        self.root
            .extensions_used
            .extend(self.used.iter().map(|e| (*e).to_owned()));
        if self.used.contains(crate::khr::MESH_QUANTIZATION) {
            self.required.insert(crate::khr::MESH_QUANTIZATION);
        }
        self.root
            .extensions_required
            .extend(self.required.iter().map(|e| (*e).to_owned()));

        // The timeline's frame rate (ADR-0016), when it isn't the default.
        self.root.extensions_used.retain(|e| e != crate::TIMELINE);
        if asset.frame_rate != 30.0 && asset.frame_rate > 0.0 {
            self.root.extensions.get_or_insert_with(Map::new).insert(
                crate::TIMELINE.to_owned(),
                serde_json::json!({ "frameRate": asset.frame_rate }),
            );
            self.root.extensions_used.push(crate::TIMELINE.to_owned());
        }

        // Extensions' tables (ADR-0015), listed as used when there are any.
        self.root.extensions_used.retain(|e| e != crate::TABLES);
        if let Some(tables) = crate::tables::export(read, &core) {
            self.root
                .extensions
                .get_or_insert_with(Map::new)
                .insert(crate::TABLES.to_owned(), tables);
            self.root.extensions_used.push(crate::TABLES.to_owned());
        }

        let animations: Vec<Handle<Animation>> = read.rows::<Animation>().collect();
        for handle in animations {
            let animation = self.row(handle);
            let mut sampler_index = HashMap::new();
            let mut samplers = Vec::new();
            for sampler in
                read.rows_by_ordered(AnimationSampler::ANIMATION, handle, AnimationSampler::ORDER)
            {
                let s = self.row(sampler);
                sampler_index.insert(sampler, samplers.len() as u32);
                samplers.push(json::AnimationSampler {
                    input: self.accessor(&s.input, Usage::Other, true),
                    interpolation: match s.interpolation {
                        Interpolation::Linear => None,
                        Interpolation::Step => Some("STEP".to_owned()),
                        Interpolation::CubicSpline => Some("CUBICSPLINE".to_owned()),
                    },
                    output: self.accessor(&s.output, Usage::Other, false),
                    extensions: json_extensions(&s.extensions),
                    extras: json_extras(&s.extras),
                });
            }
            let mut channels = Vec::new();
            for channel in
                read.rows_by_ordered(AnimationChannel::ANIMATION, handle, AnimationChannel::ORDER)
            {
                let c = self.row(channel);
                let Some(sampler) = index_of(&sampler_index, c.sampler) else {
                    continue;
                };
                let mut target_extensions = json_extensions(&c.target_extensions);
                // glTF 2.1 with minimum version 2.1: nodes' visibility animates as their core
                // `visible`, which is where nodes keep it then.
                let mut core_visible = None;
                // KHR_animation_pointer: the pointer, with its owner's index in this file.
                let pointer = mishmesh_document::channel_pointer(read, channel);
                if let Some(pointer) = &pointer
                    && core_form
                    && pointer.path == "extensions/KHR_node_visibility/visible"
                {
                    core_visible = index_of(&node_index, pointer.node);
                }
                if let Some(pointer) = pointer.filter(|_| core_visible.is_none()) {
                    let index = |owner, row| {
                        use crate::pointer::Owner;
                        let table = match owner {
                            Owner::Node => "Node",
                            Owner::Material => "Material",
                            Owner::Camera => "Camera",
                            Owner::Mesh => "Mesh",
                            Owner::Light => {
                                return light_index
                                    .iter()
                                    .find(|(h, _)| h.row() == row)
                                    .map(|(_, &i)| i);
                            }
                        };
                        core.get(table)?.get(&row).copied()
                    };
                    let Some(Value::Object(pointer)) = crate::pointer::export(&pointer, index)
                    else {
                        continue;
                    };
                    target_extensions
                        .get_or_insert_with(Map::new)
                        .extend(pointer);
                }
                if target_extensions
                    .as_ref()
                    .is_some_and(|e| e.contains_key(crate::pointer::ANIMATION_POINTER))
                {
                    self.used.insert(crate::pointer::ANIMATION_POINTER);
                }
                channels.push(json::Channel {
                    sampler,
                    target: json::ChannelTarget {
                        node: core_visible.or(index_of(&node_index, c.target_node)),
                        path: match c.target_path {
                            _ if core_visible.is_some() => "visible".to_owned(),
                            TargetPath::Translation => "translation".to_owned(),
                            TargetPath::Rotation => "rotation".to_owned(),
                            TargetPath::Scale => "scale".to_owned(),
                            TargetPath::Weights => "weights".to_owned(),
                            TargetPath::Other(path) => path,
                        },
                        extensions: target_extensions,
                        extras: json_extras(&c.target_extras),
                    },
                    extensions: json_extensions(&c.extensions),
                    extras: json_extras(&c.extras),
                });
            }
            self.root.animations.push(json::Animation {
                channels,
                samplers,
                name: animation.name,
                extensions: json_extensions(&animation.extensions),
                extras: json_extras(&animation.extras),
            });
        }

        // Animations are written after the extensions were listed.
        if self.used.contains(crate::pointer::ANIMATION_POINTER) {
            self.root
                .extensions_used
                .push(crate::pointer::ANIMATION_POINTER.to_owned());
        }
        crate::khr::export_xmp(read, &mut self.root, &core);

        let mut fallback = None;
        if let Compression::Meshopt { quantization } = self.compression {
            let mut quantized = false;
            fallback = crate::compress::meshopt(
                &mut self.root,
                &mut self.bin,
                quantization,
                1,
                &mut quantized,
            );
            let mut list = |name: &str, required: bool| {
                for list in [
                    Some(&mut self.root.extensions_used),
                    required.then_some(&mut self.root.extensions_required),
                ]
                .into_iter()
                .flatten()
                {
                    if !list.iter().any(|e| e == name) {
                        list.push(name.to_owned());
                    }
                }
            };
            if fallback.is_some() {
                list(crate::compression::MESHOPT_EXT, true);
            }
            if quantized {
                list(crate::khr::MESH_QUANTIZATION, true);
            }
        }
        if !self.bin.is_empty() {
            self.root.buffers.push(json::Buffer {
                uri: bin_uri.map(str::to_owned),
                byte_length: self.bin.len(),
                ..Default::default()
            });
        }
        if let Some(length) = fallback {
            // Compressed views' place: a buffer without data, which viewers needn't load.
            self.root.buffers.push(json::Buffer {
                byte_length: length,
                extensions: Some(Map::from_iter([(
                    crate::compression::MESHOPT_EXT.to_owned(),
                    serde_json::json!({ "fallback": true }),
                )])),
                ..Default::default()
            });
        }
        (self.root, self.bin, self.files)
    }

    /// The `MISHMESH_editable_mesh` extension object for a polygon form (see `crate` docs), or
    /// `None` if it has no points.
    fn editable_mesh(
        &mut self,
        editable: &EditableMesh,
        material_index: &HashMap<Handle<Material>, u32>,
    ) -> Option<Value> {
        let flat = editable.form.to_flat();
        if flat.positions.is_empty() {
            return None;
        }
        let write = |exporter: &mut Self, encoding: Encoding, values: Values| {
            exporter.write_accessor(&AttributeData { encoding, values }, Usage::Other, false)
        };
        let indices = |exporter: &mut Self, values: Vec<u32>| {
            (!values.is_empty()).then(|| write(exporter, INDEX_ENCODING, Values::U32(values)))
        };

        let mut points = Map::new();
        let position = write(
            self,
            Encoding {
                kind: ElementKind::Vec3,
                ..Encoding::default()
            },
            Values::F32(flat.positions),
        );
        points.insert("POSITION".into(), position.into());
        let mut corners = Map::new();
        let mut targets: Vec<Map<String, Value>> = Vec::new();
        for attribute in flat.attributes {
            if attribute.data.values.is_empty() {
                continue;
            }
            let index = self.write_accessor(&attribute.data, Usage::Other, false);
            let map = match (attribute.domain, attribute.target) {
                (Domain::Point, None) => &mut points,
                (Domain::Point, Some(target)) => {
                    let target = target as usize;
                    if targets.len() <= target {
                        targets.resize_with(target + 1, Map::new);
                    }
                    &mut targets[target]
                }
                (Domain::Corner, _) => &mut corners,
            };
            map.insert(attribute.name, index.into());
        }

        let mut object = Map::new();
        object.insert("points".into(), points.into());
        if !targets.is_empty() {
            object.insert("targets".into(), targets.into());
        }
        let mut faces = Map::new();
        for (key, values) in [
            ("sizes", flat.face_sizes),
            ("points", flat.face_points),
            ("slots", flat.face_slots),
        ] {
            if let Some(index) = indices(self, values) {
                faces.insert(key.into(), index.into());
            }
        }
        if !faces.is_empty() {
            object.insert("faces".into(), faces.into());
        }
        if !corners.is_empty() {
            object.insert("corners".into(), corners.into());
        }
        for (key, values) in [
            ("sharpEdges", flat.sharp_edges),
            ("looseEdges", flat.loose_edges),
        ] {
            if let Some(index) = indices(self, values) {
                object.insert(key.into(), index.into());
            }
        }
        let slots: Vec<Value> = editable
            .slots
            .iter()
            .map(|slot| {
                let mut s = Map::new();
                if let Some(material) = index_of(material_index, slot.material) {
                    s.insert("material".into(), material.into());
                }
                if let Some(extras) = json_extras(&slot.extras) {
                    s.insert("extras".into(), extras);
                }
                if let Some(extensions) = json_extensions(&slot.extensions) {
                    s.insert("extensions".into(), extensions.into());
                }
                Value::Object(s)
            })
            .collect();
        object.insert("slots".into(), slots.into());
        Some(Value::Object(object))
    }

    /// A Draco-encoded primitive's accessors, which have no buffer views (the stream holds
    /// their data), and its extension object.
    fn draco_accessors(
        &mut self,
        p: &Primitive,
        draco: crate::compress::DracoPrimitive,
    ) -> (BTreeMap<String, u32>, u32, Value) {
        let view = self.view(&draco.stream, None, None);
        self.used.insert(crate::compression::DRACO);
        self.required.insert(crate::compression::DRACO);
        let mut attributes = BTreeMap::new();
        for (name, data) in p.attributes.iter() {
            if crate::khr::needs_quantization(name, data.encoding, false) {
                self.used.insert(crate::khr::MESH_QUANTIZATION);
            }
            let position = name == "POSITION";
            self.root.accessors.push(json::Accessor {
                component_type: data.encoding.component.gl(),
                normalized: data.encoding.normalized,
                count: draco.points,
                kind: data.encoding.kind.gltf().to_owned(),
                max: position.then(|| draco.max.clone()),
                min: position.then(|| draco.min.clone()),
                ..Default::default()
            });
            attributes.insert(name.clone(), (self.root.accessors.len() - 1) as u32);
        }
        self.root.accessors.push(json::Accessor {
            component_type: crate::compress::draco_index_component(draco.points),
            count: draco.triangles * 3,
            kind: "SCALAR".to_owned(),
            ..Default::default()
        });
        let indices = (self.root.accessors.len() - 1) as u32;
        (
            attributes,
            indices,
            crate::compress::draco_extension(view, &draco.ids),
        )
    }

    fn attributes(&mut self, attributes: &Attributes, target: bool) -> BTreeMap<String, u32> {
        attributes
            .iter()
            .map(|(name, data)| {
                if crate::khr::needs_quantization(name, data.encoding, target) {
                    self.used.insert(crate::khr::MESH_QUANTIZATION);
                }
                let bounds = name == "POSITION";
                let index = if target {
                    self.target_accessor(data, bounds)
                } else {
                    self.accessor(data, Usage::Vertex, bounds)
                };
                (name.clone(), index)
            })
            .collect()
    }

    /// Appends a KTX2 image in the binary buffer and returns its index.
    fn ktx2_image(&mut self, bytes: &[u8], name: Option<String>) -> u32 {
        let view = self.view(bytes, None, None);
        self.root.images.push(json::Image {
            uri: None,
            mime_type: Some("image/ktx2".to_owned()),
            buffer_view: Some(view),
            name,
            extensions: None,
            extras: None,
        });
        (self.root.images.len() - 1) as u32
    }

    /// Which images KTX2 export encodes, how, and encodes them (ADR-0033). A texture is encoded
    /// in the colour space of the slots showing it; one shown both as colour and as data, or by
    /// no material, keeps its image, as does an image that doesn't decode.
    fn ktx2_plan(&self, images: &[Handle<Image>], mode: Ktx2Mode, fallback: bool) -> Ktx2Plan {
        let read = self.read;
        // Whether each texture is shown as colour, and as data.
        let mut spaces: HashMap<Handle<Texture>, (bool, bool)> = HashMap::new();
        for material in read.rows::<Material>() {
            let row = self.row(material);
            for (texture, srgb) in crate::materials::texture_uses(read, material, &row) {
                let space = spaces.entry(texture).or_default();
                if srgb {
                    space.0 = true;
                } else {
                    space.1 = true;
                }
            }
        }
        let mut plan = Ktx2Plan::default();
        // Whether mipmap filtering wraps, per image: unless every sampler showing it clamps.
        let mut wrap: HashMap<Handle<Image>, bool> = HashMap::new();
        let mut referenced_by: HashMap<Handle<Image>, Vec<Handle<Texture>>> = HashMap::new();
        for texture in read.rows::<Texture>() {
            let row = self.row(texture);
            for image in [row.source, webp_source(read, texture)]
                .into_iter()
                .flatten()
            {
                referenced_by.entry(image).or_default().push(texture);
            }
            let Some(&(color, data)) = spaces.get(&texture) else {
                continue;
            };
            if color && data {
                continue;
            }
            let Some(image) = mishmesh_document::texture_image(read, &row, texture) else {
                continue;
            };
            plan.textures.insert(texture, (image, color));
            let clamps = row
                .sampler
                .and_then(|s| read.get_row::<Sampler>(s).ok())
                .is_some_and(|s| s.wrap_s == CLAMP_TO_EDGE && s.wrap_t == CLAMP_TO_EDGE);
            *wrap.entry(image).or_default() |= !clamps;
        }
        for &image in images {
            for srgb in [true, false] {
                if !plan.textures.values().any(|&key| key == (image, srgb)) {
                    continue;
                }
                let data = self.row(image).data;
                let encoding = ImageEncoding {
                    srgb,
                    uastc: mode.uastc(srgb),
                    wrap: wrap[&image],
                };
                if let Ok(bytes) = crate::ktx2::encode(&data, encoding) {
                    plan.encoded.insert((image, srgb), bytes);
                }
            }
        }
        let encoded = &plan.encoded;
        plan.textures.retain(|_, key| encoded.contains_key(key));
        if !fallback {
            for &image in images {
                let keys: Option<Vec<_>> = referenced_by
                    .get(&image)
                    .into_iter()
                    .flatten()
                    .map(|texture| plan.textures.get(texture).copied())
                    .collect();
                if let Some(&(shown, srgb)) = keys.as_ref().and_then(|k| k.first())
                    && shown == image
                    && keys.iter().flatten().all(|&key| key == (image, srgb))
                {
                    plan.in_place.insert(image, srgb);
                }
            }
        }
        plan
    }

    /// Appends a buffer view (4-byte aligned) and returns its index.
    fn view(&mut self, bytes: &[u8], stride: Option<usize>, target: Option<u32>) -> u32 {
        self.bin.resize(self.bin.len().next_multiple_of(4), 0);
        self.root.buffer_views.push(json::BufferView {
            buffer: 0,
            byte_offset: self.bin.len(),
            byte_length: bytes.len(),
            byte_stride: stride,
            target,
            ..Default::default()
        });
        self.bin.extend_from_slice(bytes);
        (self.root.buffer_views.len() - 1) as u32
    }

    fn accessor(&mut self, data: &SharedData, usage: Usage, bounds: bool) -> u32 {
        if let Some(&index) = self.accessors.get(&Arc::as_ptr(data)) {
            return index;
        }
        let index = self.write_accessor(data, usage, bounds);
        self.accessors.insert(Arc::as_ptr(data), index);
        index
    }

    /// A morph target's accessor: sparse when that's smaller, with no data at all when every
    /// delta is zero, dense otherwise (ADR-0038).
    fn target_accessor(&mut self, data: &SharedData, bounds: bool) -> u32 {
        if let Some(&index) = self.target_accessors.get(&Arc::as_ptr(data)) {
            return index;
        }
        let index = self
            .sparse_accessor(data, bounds)
            .unwrap_or_else(|| self.accessor(data, Usage::Vertex, bounds));
        self.target_accessors.insert(Arc::as_ptr(data), index);
        index
    }

    /// Writes `data` as a sparse accessor over zeros, if that takes fewer bytes than writing it
    /// dense as a vertex attribute; `None` otherwise.
    fn sparse_accessor(&mut self, data: &AttributeData, bounds: bool) -> Option<u32> {
        let count = data.count();
        if count == 0 {
            return None;
        }
        let encoding = data.encoding;
        let components = encoding.kind.components();
        let changed: Vec<u32> = (0..count)
            .filter(|&e| {
                (0..components)
                    .any(|c| accessor::stored(data.values.get(e * components + c), encoding) != 0.0)
            })
            .map(|e| e as u32)
            .collect();
        let size = accessor::element_size(encoding);
        let dense = size.next_multiple_of(4) * count;
        let index_type = if count <= 256 {
            ComponentType::U8
        } else if count <= 65536 {
            ComponentType::U16
        } else {
            ComponentType::U32
        };
        let sparse = (changed.len() * index_type.size()).next_multiple_of(4) + changed.len() * size;
        if !changed.is_empty() && sparse >= dense {
            return None;
        }
        // Bounds cover the zeros the sparse values replace too, and are taken from what a reader
        // gets back: a `-0.0` left out reads as `0.0`, and the bounds must not change on re-saving.
        let (min, max) = if bounds {
            let mut read_back = AttributeData {
                encoding,
                values: match &data.values {
                    Values::F32(v) => Values::F32(vec![0.0; v.len()]),
                    Values::U32(v) => Values::U32(vec![0; v.len()]),
                    Values::I32(v) => Values::I32(vec![0; v.len()]),
                    // glTF 2.1's 64-bit values are written dense.
                    Values::F64(_) | Values::I64(_) | Values::U64(_) => return None,
                },
            };
            for &e in &changed {
                let range = e as usize * components..(e as usize + 1) * components;
                match (&mut read_back.values, &data.values) {
                    (Values::F32(to), Values::F32(from)) => {
                        to[range.clone()].copy_from_slice(&from[range])
                    }
                    (Values::U32(to), Values::U32(from)) => {
                        to[range.clone()].copy_from_slice(&from[range])
                    }
                    (Values::I32(to), Values::I32(from)) => {
                        to[range.clone()].copy_from_slice(&from[range])
                    }
                    _ => unreachable!(),
                }
            }
            let encoded = accessor::encode(&read_back, size);
            (Some(encoded.min), Some(encoded.max))
        } else {
            (None, None)
        };
        let sparse = (!changed.is_empty()).then(|| {
            let indices: Vec<u8> = changed
                .iter()
                .flat_map(|&i| match index_type {
                    ComponentType::U8 => vec![i as u8],
                    ComponentType::U16 => (i as u16).to_le_bytes().to_vec(),
                    _ => i.to_le_bytes().to_vec(),
                })
                .collect();
            let values = accessor::encode(&data.gather(&changed), size).bytes;
            json::Sparse {
                count: changed.len(),
                indices: json::SparseIndices {
                    buffer_view: self.view(&indices, None, None),
                    byte_offset: 0,
                    component_type: index_type.gl(),
                },
                values: json::SparseValues {
                    buffer_view: self.view(&values, None, None),
                    byte_offset: 0,
                },
            }
        });
        self.root.accessors.push(json::Accessor {
            buffer_view: None,
            component_type: encoding.component.gl(),
            normalized: encoding.normalized,
            count,
            kind: encoding.kind.gltf().to_owned(),
            max,
            min,
            sparse,
            ..Default::default()
        });
        Some((self.root.accessors.len() - 1) as u32)
    }

    /// Writes an accessor without sharing it: for data that isn't in the document (the cache
    /// above keys on addresses, which freed data can hand on).
    fn write_accessor(&mut self, data: &AttributeData, usage: Usage, bounds: bool) -> u32 {
        let size = accessor::element_size(data.encoding);
        // Vertex attributes must start every element on a 4-byte boundary.
        let stride = if usage == Usage::Vertex {
            size.next_multiple_of(4)
        } else {
            size
        };
        let encoded = accessor::encode(data, stride);
        let target = match usage {
            Usage::Vertex => Some(ARRAY_BUFFER),
            Usage::Index => Some(ELEMENT_ARRAY_BUFFER),
            Usage::Other => None,
        };
        let view = self.view(&encoded.bytes, (stride != size).then_some(stride), target);
        let has_bounds = bounds && !encoded.min.is_empty();
        self.root.accessors.push(json::Accessor {
            buffer_view: Some(view),
            component_type: data.encoding.component.gl(),
            normalized: data.encoding.normalized,
            count: data.count(),
            kind: data.encoding.kind.gltf().to_owned(),
            max: has_bounds.then(|| encoded.max.clone()),
            min: has_bounds.then(|| encoded.min.clone()),
            ..Default::default()
        });
        (self.root.accessors.len() - 1) as u32
    }
}

/// A texture reference as glTF's texture info (with `KHR_texture_transform` if it has one).
fn texture_info(
    t: &TextureRef,
    textures: &HashMap<Handle<Texture>, u32>,
    used: &mut std::collections::BTreeSet<&'static str>,
) -> Option<json::TextureInfo> {
    let mut extensions = json_extensions(&t.extensions);
    if let Some(transform) = &t.transform {
        extensions.get_or_insert_with(Map::new).insert(
            crate::khr::TEXTURE_TRANSFORM.to_owned(),
            crate::khr::texture_transform_json(transform),
        );
        used.insert(crate::khr::TEXTURE_TRANSFORM);
    }
    Some(json::TextureInfo {
        index: *textures.get(&t.texture)?,
        tex_coord: t.tex_coord,
        extensions,
        extras: json_extras(&t.extras),
        ..Default::default()
    })
}

fn material(
    m: &Material,
    textures: &HashMap<Handle<Texture>, u32>,
    used: &mut std::collections::BTreeSet<&'static str>,
) -> json::Material {
    let defaults = Material::default();
    let mut info = |texture: &Option<TextureRef>| {
        texture
            .as_ref()
            .and_then(|t| texture_info(t, textures, used))
    };
    let pbr = json::PbrMetallicRoughness {
        base_color_factor: (m.base_color_factor != defaults.base_color_factor)
            .then_some(m.base_color_factor),
        base_color_texture: info(&m.base_color_texture),
        metallic_factor: (m.metallic_factor != defaults.metallic_factor)
            .then_some(m.metallic_factor),
        roughness_factor: (m.roughness_factor != defaults.roughness_factor)
            .then_some(m.roughness_factor),
        metallic_roughness_texture: info(&m.metallic_roughness_texture),
        extensions: json_extensions(&m.pbr_extensions),
        extras: json_extras(&m.pbr_extras),
    };
    let pbr_is_default = pbr.base_color_factor.is_none()
        && pbr.base_color_texture.is_none()
        && pbr.metallic_factor.is_none()
        && pbr.roughness_factor.is_none()
        && pbr.metallic_roughness_texture.is_none()
        && pbr.extensions.is_none()
        && pbr.extras.is_none();
    json::Material {
        name: m.name.clone(),
        pbr_metallic_roughness: (!pbr_is_default).then_some(pbr),
        normal_texture: info(&m.normal_texture).map(|mut t| {
            t.scale = (m.normal_scale != 1.0).then_some(m.normal_scale);
            t
        }),
        occlusion_texture: info(&m.occlusion_texture).map(|mut t| {
            t.strength = (m.occlusion_strength != 1.0).then_some(m.occlusion_strength);
            t
        }),
        emissive_texture: info(&m.emissive_texture),
        emissive_factor: (m.emissive_factor != defaults.emissive_factor)
            .then_some(m.emissive_factor),
        alpha_mode: match m.alpha_mode {
            AlphaMode::Opaque => None,
            AlphaMode::Mask => Some("MASK".to_owned()),
            AlphaMode::Blend => Some("BLEND".to_owned()),
        },
        alpha_cutoff: (m.alpha_mode == AlphaMode::Mask && m.alpha_cutoff != 0.5)
            .then_some(m.alpha_cutoff),
        double_sided: m.double_sided,
        emissive_strength: None,
        extensions: json_extensions(&m.extensions),
        extras: json_extras(&m.extras),
    }
}

/// The file an image stored as a file is written to, relative to the `.gltf`: its own `uri` when
/// that's a plain relative path, else one made from its name (or `image`) and its type. Never
/// one already `taken` (compared ignoring case, for case-insensitive file systems), and never a
/// path that leaves the `.gltf`'s folder.
fn file_uri(image: &Image, mime: &str, taken: &mut std::collections::HashSet<String>) -> String {
    let extension = match mime {
        "image/jpeg" => "jpg",
        "image/webp" => "webp",
        "image/ktx2" => "ktx2",
        _ => "png",
    };
    let (stem, extension) = match image.uri.as_deref().filter(|uri| safe_relative_uri(uri)) {
        Some(uri) => match uri.rsplit_once('.') {
            Some((stem, ext)) if !ext.contains('/') => (stem.to_owned(), ext.to_owned()),
            _ => (uri.to_owned(), extension.to_owned()),
        },
        None => {
            let name: String = image
                .name
                .as_deref()
                .unwrap_or("")
                .chars()
                .map(|c| {
                    if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                        c
                    } else {
                        '_'
                    }
                })
                .collect();
            let name = name.trim_matches('_');
            let stem = if name.is_empty() { "image" } else { name };
            (stem.to_owned(), extension.to_owned())
        }
    };
    let mut uri = format!("{stem}.{extension}");
    let mut number = 2;
    while !taken.insert(uri.to_lowercase()) {
        uri = format!("{stem}-{number}.{extension}");
        number += 1;
    }
    uri
}

/// Whether `uri` names a file inside the `.gltf`'s folder: relative, no scheme, no `..`
/// (percent-encoded ones included), no empty or absolute parts.
pub fn safe_relative_uri(uri: &str) -> bool {
    let decoded = container::percent_decode(uri);
    !decoded.is_empty()
        && !decoded.contains(':')
        && !decoded.starts_with(['/', '\\'])
        && decoded
            .split(['/', '\\'])
            .all(|part| !part.is_empty() && part != "." && part != "..")
}

/// The MIME type of embedded image bytes without one, from their signature.
fn sniff_mime(bytes: &[u8]) -> &'static str {
    if bytes.starts_with(b"\x89PNG") {
        "image/png"
    } else if bytes.starts_with(&[0xFF, 0xD8]) {
        "image/jpeg"
    } else if bytes.get(8..12) == Some(b"WEBP".as_slice()) {
        "image/webp"
    } else {
        "application/octet-stream"
    }
}

/// Whether export writes glTF 2.1 (ADR-0063): the document is a 2.1 one (opened from one, or
/// upgraded), or holds what only 2.1 can say: a thumbnail, bounding volumes, unique IDs, or
/// values of 2.1's component types.
pub fn writes_gltf_2_1(read: &impl Read) -> bool {
    use mishmesh_document::{AssetThumbnail, BoundingVolume, MeshInstances, UniqueId};
    let version = read
        .rows::<Asset>()
        .next()
        .and_then(|asset| read.get(Asset::VERSION, asset).ok().cloned());
    if version
        .as_deref()
        .and_then(crate::import::parse_version)
        .is_some_and(|version| version >= (2, 1))
    {
        return true;
    }
    fn any<T: Table>(read: &impl Read) -> bool {
        read.has_table::<T>() && read.rows::<T>().next().is_some()
    }
    if any::<AssetThumbnail>(read) || any::<BoundingVolume>(read) || any::<UniqueId>(read) {
        return true;
    }
    let wide = |data: &AttributeData| !data.encoding.component.in_gltf_2_0();
    let primitives = read.rows::<Primitive>().any(|p| {
        read.get_row(p).is_ok_and(|p| {
            p.attributes
                .iter()
                .chain(p.targets.iter().flatten())
                .any(|(_, data)| wide(data))
        })
    });
    let instances = read.has_table::<MeshInstances>()
        && read.rows::<MeshInstances>().any(|row| {
            read.get_row(row)
                .is_ok_and(|row| row.attributes.iter().any(|(_, data)| wide(data)))
        });
    primitives || instances
}

/// Made shapes' indices by mesh and kind, and the shapes in order.
type MadeShapes = (HashMap<(Handle<Mesh>, bool), u32>, Vec<Value>);

/// glTF 2.1 `mesh` and `convexMesh` shapes made on the way, numbered from `base`.
struct MeshShapes<'a> {
    base: u32,
    mesh_index: &'a HashMap<Handle<Mesh>, u32>,
    made: std::cell::RefCell<MadeShapes>,
}

impl MeshShapes<'_> {
    /// The index of the shape of `mesh` (convex or not), made on first use.
    fn shape(&self, mesh: Handle<Mesh>, convex: bool) -> Option<u32> {
        let index = *self.mesh_index.get(&mesh)?;
        let mut made = self.made.borrow_mut();
        let (indices, shapes) = &mut *made;
        Some(*indices.entry((mesh, convex)).or_insert_with(|| {
            let kind = if convex { "convexMesh" } else { "mesh" };
            shapes.push(serde_json::json!({ "type": kind, kind: { "mesh": index } }));
            self.base + shapes.len() as u32 - 1
        }))
    }
}

/// A node's glTF 2.1 bounding volume, if it has one.
fn bounding_volume(
    read: &impl Read,
    node: Handle<Node>,
    indices: &crate::physics::Indices,
    mesh_shapes: &MeshShapes<'_>,
) -> Option<Value> {
    use mishmesh_document::BoundingVolume;
    if !read.has_table::<BoundingVolume>() {
        return None;
    }
    let volume = read
        .get_row(read.rows_by(BoundingVolume::NODE, node).next()?)
        .ok()?;
    let shape = match (volume.shape, volume.mesh) {
        (Some(shape), _) => indices.shape(shape)? as u32,
        (None, Some(mesh)) => mesh_shapes.shape(mesh, volume.convex)?,
        (None, None) => return None,
    };
    let mut object = Map::new();
    object.insert("shape".into(), shape.into());
    if volume.translation != [0.0; 3] {
        object.insert("translation".into(), serde_json::json!(volume.translation));
    }
    if volume.rotation != [0.0, 0.0, 0.0, 1.0] {
        object.insert("rotation".into(), serde_json::json!(volume.rotation));
    }
    if volume.scale != [1.0; 3] {
        object.insert("scale".into(), serde_json::json!(volume.scale));
    }
    if let Some(extras) = &volume.extras {
        object.insert("extras".into(), (**extras).clone());
    }
    if let Some(extensions) = &volume.extensions {
        object.insert("extensions".into(), Value::Object((**extensions).clone()));
    }
    Some(Value::Object(object))
}

/// The objects' indices in the written file, for unique IDs' pointers.
struct UniqueIdIndices<'a> {
    nodes: &'a HashMap<Handle<Node>, u32>,
    meshes: &'a HashMap<Handle<Mesh>, u32>,
    materials: &'a HashMap<Handle<Material>, u32>,
    textures: &'a HashMap<Handle<Texture>, u32>,
    images: &'a HashMap<Handle<Image>, u32>,
    samplers: &'a HashMap<Handle<Sampler>, u32>,
    cameras: &'a HashMap<Handle<Camera>, u32>,
    scenes: &'a HashMap<Handle<Scene>, u32>,
    skins: &'a HashMap<Handle<Skin>, u32>,
    animations: &'a HashMap<Handle<Animation>, u32>,
    lights: &'a HashMap<Handle<Light>, u32>,
    shapes: &'a crate::physics::Indices,
}

/// glTF 2.1's `uniqueIds`, their pointers to the objects' indices in this file. IDs whose object
/// isn't written (left out of a partial export) are left out too.
fn unique_ids(read: &impl Read, indices: &UniqueIdIndices<'_>) -> Option<Map<String, Value>> {
    use mishmesh_document::UniqueId;
    if !read.has_table::<UniqueId>() {
        return None;
    }
    let mut ids = Map::new();
    for row in read.rows::<UniqueId>() {
        let Ok(u) = read.get_row(row) else { continue };
        fn at<T>(map: &HashMap<Handle<T>, u32>, h: Option<Handle<T>>) -> Option<u32> {
            map.get(&h?).copied()
        }
        let object = [
            ("nodes", at(indices.nodes, u.node)),
            ("meshes", at(indices.meshes, u.mesh)),
            ("materials", at(indices.materials, u.material)),
            ("textures", at(indices.textures, u.texture)),
            ("images", at(indices.images, u.image)),
            ("samplers", at(indices.samplers, u.sampler)),
            ("cameras", at(indices.cameras, u.camera)),
            ("scenes", at(indices.scenes, u.scene)),
            ("skins", at(indices.skins, u.skin)),
            ("animations", at(indices.animations, u.animation)),
            (
                "shapes",
                u.shape
                    .and_then(|s| indices.shapes.shape(s))
                    .map(|i| i as u32),
            ),
            (
                "extensions/KHR_lights_punctual/lights",
                at(indices.lights, u.light),
            ),
        ]
        .into_iter()
        .find_map(|(list, index)| Some((list, index?)));
        let Some((list, index)) = object else {
            continue;
        };
        let mut value = Map::new();
        value.insert(
            "pointer".into(),
            format!("/{list}/{index}{}", u.path).into(),
        );
        if let Some(extras) = &u.extras {
            value.insert("extras".into(), (**extras).clone());
        }
        if let Some(extensions) = &u.extensions {
            value.insert("extensions".into(), Value::Object((**extensions).clone()));
        }
        ids.insert(u.id, Value::Object(value));
    }
    (!ids.is_empty()).then_some(ids)
}

fn json_extras(value: &Extras) -> json::Extras {
    value.as_deref().cloned()
}

fn json_extensions(value: &Extensions) -> json::Extensions {
    value.as_deref().cloned()
}

/// A texture's `EXT_texture_webp` image.
fn webp_source(read: &impl Read, texture: Handle<Texture>) -> Option<Handle<Image>> {
    if !read.has_table::<mishmesh_document::TextureWebp>() {
        return None;
    }
    let row = read
        .rows_by(mishmesh_document::TextureWebp::TEXTURE, texture)
        .next()?;
    read.get(mishmesh_document::TextureWebp::SOURCE, row)
        .ok()
        .copied()
        .flatten()
}

const IDENTITY: [f32; 16] = [
    1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0,
];

/// A node's translation, rotation and scale as one column-major matrix (ADR-0045).
fn compose(node: &Node) -> [f32; 16] {
    // In f64, so reading the matrix back gives the same parts.
    let [x, y, z, w] = node.rotation.map(f64::from);
    let [sx, sy, sz] = node.scale.map(f64::from);
    let [tx, ty, tz] = node.translation.map(f64::from);
    // A stored quaternion is unit only to f32 precision: normalized here, the columns keep the
    // scale exactly.
    let length = (x * x + y * y + z * z + w * w).sqrt();
    let [x, y, z, w] = if length > 0.0 {
        [x, y, z, w].map(|v| v / length)
    } else {
        [0.0, 0.0, 0.0, 1.0]
    };
    let (xx, yy, zz) = (x * x, y * y, z * z);
    let (xy, xz, yz) = (x * y, x * z, y * z);
    let (wx, wy, wz) = (w * x, w * y, w * z);
    [
        (1.0 - 2.0 * (yy + zz)) * sx,
        2.0 * (xy + wz) * sx,
        2.0 * (xz - wy) * sx,
        0.0,
        2.0 * (xy - wz) * sy,
        (1.0 - 2.0 * (xx + zz)) * sy,
        2.0 * (yz + wx) * sy,
        0.0,
        2.0 * (xz + wy) * sz,
        2.0 * (yz - wx) * sz,
        (1.0 - 2.0 * (xx + yy)) * sz,
        0.0,
        tx,
        ty,
        tz,
        1.0,
    ]
    .map(|v| v as f32)
}
