use std::sync::Arc;

use mishmesh_document::{
    AlphaMode, Animation, AnimationChannel, AnimationSampler, Asset, BufferStorage, Camera,
    EditableMesh, Extensions, Extras, Image, ImageStorage, Interpolation, Light, Material,
    MaterialEmissiveStrength, MaterialUnlit, MaterialVariant, Mesh, MeshInstances, Node, NodeLight,
    Polygons, Primitive, Projection, Sampler, Scene, SceneRoot, Skin, SkinJoint, Slot, TargetPath,
    Texture, TextureRef, VariantMapping,
};
use mishmesh_mesh::polygon::{self, Domain, FlatAttribute, FlatMesh, PolygonMesh};
use mishmesh_mesh::primitive::{
    AttributeData, Attributes, ComponentType, ElementKind, PrimitiveMode, SharedData, Values,
};
use mishmesh_store::{Handle, OrderKey, Read, Store, Transaction};
use serde_json::{Map, Value};

use crate::{EDITABLE_MESH, ImportError, accessor, compression, container, json};

/// What an import created, by glTF index.
#[derive(Debug)]
pub struct Imported {
    pub asset: Handle<Asset>,
    pub scenes: Vec<Handle<Scene>>,
    pub nodes: Vec<Handle<Node>>,
    pub meshes: Vec<Handle<Mesh>>,
    pub materials: Vec<Handle<Material>>,
}

/// Loads a `.gltf` or `.glb` file into an empty document, as one undoable transaction.
///
/// `resolve` returns the bytes of external files (buffers, images, external glTF assets) by their
/// relative URI; this crate never touches the file system, so it also works on WASM.
///
/// glTF 2.1 files (the Khronos draft, ADR-0062) load too: GLBv3 containers, buffers in named
/// chunks, and external assets, whose default scenes become children of the nodes that include
/// them.
pub fn import(
    bytes: &[u8],
    resolve: &mut dyn FnMut(&str) -> Result<Vec<u8>, String>,
    store: &mut Store,
) -> Result<Imported, ImportError> {
    let (root, glb) = parse(bytes)?;

    mishmesh_document::register(store);
    if store.count::<Asset>() > 0 {
        return Err(ImportError::DocumentNotEmpty);
    }

    let Loaded {
        root,
        buffers,
        images,
        octahedral,
    } = load(root, glb.as_ref(), resolve)?;
    // Extensions' tables (ADR-0015) are defined before the transaction that fills them.
    let saved = root
        .extensions
        .as_ref()
        .and_then(|e| e.get(crate::TABLES))
        .map(|tables| crate::tables::define(store, tables))
        .unwrap_or_default();

    let mut tx = store.begin("Import glTF");
    let imported = Importer::new(&root, &buffers, &octahedral).run(&mut tx, images)?;
    attach_external_assets(
        &mut tx,
        &root,
        &buffers,
        &imported.nodes,
        resolve,
        &mut Vec::new(),
        "",
    )?;
    crate::khr::import_xmp(&mut tx);
    crate::tables::insert(&mut tx, &saved);
    tx.commit();
    Ok(imported)
}

/// The glTF JSON of a `.gltf` or `.glb` file, checked for what MishMesh can load.
fn parse(bytes: &[u8]) -> Result<(json::Root, Option<container::Glb<'_>>), ImportError> {
    let glb = container::is_glb(bytes)
        .then(|| container::read_glb(bytes))
        .transpose()?;
    let root: json::Root = serde_json::from_slice(glb.as_ref().map_or(bytes, |glb| glb.json))?;

    // glTF 2.1's version syntax is "major.minor"; 2.0 files written before it was strict, such
    // as "2.0.1", still open by their major version.
    let version = &root.asset.version;
    let major = parse_version(version).map(|(major, _)| major);
    if major != Some(2) && !(major.is_none() && version.starts_with("2.")) {
        return Err(ImportError::UnsupportedVersion(version.clone()));
    }
    // A minimum version is a version MishMesh must implement: up to 2.1, the draft (ADR-0062).
    if let Some(min) = &root.asset.min_version {
        if !parse_version(min).is_some_and(|min| min >= (2, 0) && min <= SUPPORTED_VERSION) {
            return Err(ImportError::UnsupportedVersion(min.clone()));
        }
    }
    // A required extension is fine once MishMesh supports it (ADR-0017).
    let unsupported: Vec<String> = root
        .extensions_required
        .iter()
        .filter(|e| {
            !crate::khr::SUPPORTED.contains(&e.as_str())
                && !crate::khr::PRESERVED.contains(&e.as_str())
        })
        .cloned()
        .collect();
    if !unsupported.is_empty() {
        return Err(ImportError::UnsupportedExtensions(unsupported));
    }
    Ok((root, glb))
}

/// Whether image `index` is a WebP image, by its media type or file name.
fn is_webp(root: &json::Root, index: u32) -> bool {
    root.images.get(index as usize).is_some_and(|image| {
        image.mime_type.as_deref() == Some("image/webp")
            || image
                .uri
                .as_deref()
                .is_some_and(|uri| !uri.starts_with("data:") && uri.ends_with(".webp"))
            || image
                .uri
                .as_deref()
                .is_some_and(|uri| uri.starts_with("data:image/webp"))
    })
}

/// The newest glTF version MishMesh implements.
pub(crate) const SUPPORTED_VERSION: (u32, u32) = (2, 1);

/// A version string as glTF 2.1 defines it: two decimal numbers up to 999999999, without
/// leading zeros, joined by a dot. Compared as pairs.
pub(crate) fn parse_version(version: &str) -> Option<(u32, u32)> {
    let component = |text: &str| {
        let valid = !text.is_empty()
            && text.len() <= 9
            && text.bytes().all(|b| b.is_ascii_digit())
            && (text == "0" || !text.starts_with('0'));
        valid.then(|| text.parse().ok()).flatten()
    };
    let (major, minor) = version.split_once('.')?;
    Some((component(major)?, component(minor)?))
}

/// A glTF file's JSON with its buffers and images loaded.
struct Loaded {
    root: json::Root,
    buffers: Vec<Vec<u8>>,
    images: Vec<Image>,
    octahedral: Vec<u32>,
}

fn load(
    mut root: json::Root,
    glb: Option<&container::Glb<'_>>,
    resolve: &mut dyn FnMut(&str) -> Result<Vec<u8>, String>,
) -> Result<Loaded, ImportError> {
    let mut buffers = load_buffers(&root, glb, resolve)?;
    let octahedral = compression::decode_meshopt_views(&mut root, &mut buffers)?;
    let images = load_images(&root, &buffers, resolve)?;
    Ok(Loaded {
        root,
        buffers,
        images,
        octahedral,
    })
}

/// How deep external assets may nest: deeper is taken for a cycle MishMesh couldn't name.
const MAX_EXTERNAL_DEPTH: usize = 16;

/// glTF 2.1 (draft): each node's external asset, loaded in the same transaction as copies of its
/// default scene's root nodes under the node, after its own children. A node per reference gets
/// its own copy, as the spec asks.
///
/// `chain` holds the files being expanded, as paths relative to the opened file, to refuse
/// cycles; `base` is the folder of the file whose nodes these are, relative to the same.
fn attach_external_assets(
    tx: &mut Transaction<'_>,
    root: &json::Root,
    buffers: &[Vec<u8>],
    nodes: &[Handle<Node>],
    resolve: &mut dyn FnMut(&str) -> Result<Vec<u8>, String>,
    chain: &mut Vec<String>,
    base: &str,
) -> Result<(), ImportError> {
    for (index, node) in root.nodes.iter().enumerate() {
        let Some(asset) = node.external_asset else {
            continue;
        };
        let external = root
            .external_assets
            .get(asset as usize)
            .ok_or_else(|| ImportError::Invalid(format!("external asset {asset} doesn't exist")))?;
        let file = root
            .files
            .get(external.file as usize)
            .ok_or_else(|| ImportError::Invalid(format!("file {} doesn't exist", external.file)))?;
        if !matches!(
            file.mime_type.as_str(),
            "model/gltf-binary" | "model/gltf+json"
        ) {
            return Err(ImportError::Invalid(format!(
                "external asset {asset} is a {}, not a glTF file",
                file.mime_type
            )));
        }
        // An external file's own relative URIs start from its folder; an embedded one's from
        // its parent's (the spec's implementation note).
        let folder = match &file.uri {
            Some(uri) if is_relative(uri) => uri.rfind('/').map_or("", |i| &uri[..=i]),
            _ => "",
        };
        let path = file
            .uri
            .as_deref()
            .filter(|uri| !uri.starts_with("data:"))
            .map(|uri| normalize(&format!("{base}{uri}")));
        if let Some(path) = &path {
            if chain.contains(path) {
                return Err(ImportError::Invalid(format!(
                    "external assets form a cycle through {path}"
                )));
            }
        }
        if chain.len() >= MAX_EXTERNAL_DEPTH {
            return Err(ImportError::Invalid(
                "external assets nest too deep (a cycle?)".into(),
            ));
        }
        let bytes = file_bytes(root, buffers, external.file, resolve)?;
        // Aliases redirect URIs inside the file to files of this one; they aren't inherited.
        let aliases = file
            .aliases
            .iter()
            .map(|alias| {
                Ok((
                    alias.alias.clone(),
                    file_bytes(root, buffers, alias.file, resolve)?,
                ))
            })
            .collect::<Result<std::collections::HashMap<_, _>, ImportError>>()?;
        let mut nested = |uri: &str| match aliases.get(uri) {
            Some(bytes) => Ok(bytes.clone()),
            None if is_relative(uri) => resolve(&format!("{folder}{uri}")),
            None => resolve(uri),
        };

        let context = |error: ImportError| match error {
            ImportError::Invalid(reason) => {
                ImportError::Invalid(format!("external asset {asset}: {reason}"))
            }
            other => other,
        };
        let (child, glb) = parse(&bytes).map_err(context)?;
        // An asset without a default scene is valid, but has nothing to include.
        let Some(scene) = child.scene else {
            continue;
        };
        let Loaded {
            root: child,
            buffers: child_buffers,
            images,
            octahedral,
        } = load(child, glb.as_ref(), &mut nested).map_err(context)?;
        let scene = child
            .scenes
            .get(scene as usize)
            .ok_or_else(|| context(ImportError::Invalid(format!("scene {scene} doesn't exist"))))?;
        let content = Importer::new(&child, &child_buffers, &octahedral)
            .content(tx, images)
            .map_err(context)?;
        content.import_pointers(tx);
        let orders = order_keys().skip(node.children.len());
        for (&root_node, order) in scene.nodes.iter().zip(orders) {
            let root_node = lookup(&content.nodes, Some(root_node), "node")
                .map_err(context)?
                .expect("an index was given");
            tx.set(Node::PARENT, root_node, Some(nodes[index]))
                .expect("node is live");
            tx.set(Node::ORDER, root_node, order).expect("node is live");
        }

        let child_base = format!("{base}{folder}");
        chain.push(path.unwrap_or_else(|| format!("{child_base}#{index}")));
        attach_external_assets(
            tx,
            &child,
            &child_buffers,
            &content.nodes,
            &mut nested,
            chain,
            &child_base,
        )?;
        chain.pop();
    }
    Ok(())
}

/// glTF 2.1: the file-unique IDs whose pointers name an object MishMesh keeps as a row (or a
/// value inside one). Pointers into what import doesn't keep (accessors, buffers, files, external
/// assets) or that name nothing are left out.
fn import_unique_ids(
    tx: &mut Transaction<'_>,
    root: &json::Root,
    content: &Content,
    scenes: &[Handle<Scene>],
) {
    let Some(ids) = &root.unique_ids else {
        return;
    };
    for (id, value) in ids {
        let Some(pointer) = value.get("pointer").and_then(Value::as_str) else {
            continue;
        };
        let Some((kind, index, path)) = split_pointer(pointer) else {
            continue;
        };
        let mut row = mishmesh_document::UniqueId {
            id: id.clone(),
            path: path.to_owned(),
            extras: value.get("extras").cloned().map(Arc::new),
            extensions: value
                .get("extensions")
                .and_then(Value::as_object)
                .cloned()
                .map(Arc::new),
            ..Default::default()
        };
        fn at<T>(list: &[Handle<T>], index: usize) -> Option<Handle<T>> {
            list.get(index).copied()
        }
        let found = match kind {
            "nodes" => at(&content.nodes, index).map(|h| row.node = Some(h)),
            "meshes" => at(&content.meshes, index).map(|h| row.mesh = Some(h)),
            "materials" => at(&content.materials, index).map(|h| row.material = Some(h)),
            "textures" => at(&content.textures, index).map(|h| row.texture = Some(h)),
            "images" => at(&content.images, index).map(|h| row.image = Some(h)),
            "samplers" => at(&content.samplers, index).map(|h| row.sampler = Some(h)),
            "cameras" => at(&content.cameras, index).map(|h| row.camera = Some(h)),
            "scenes" => at(scenes, index).map(|h| row.scene = Some(h)),
            "skins" => at(&content.skins, index).map(|h| row.skin = Some(h)),
            "animations" => at(&content.animations, index).map(|h| row.animation = Some(h)),
            "shapes" => content
                .shapes
                .get(index)
                .copied()
                .flatten()
                .map(|h| row.shape = Some(h)),
            "lights" => at(&content.lights, index).map(|h| row.light = Some(h)),
            _ => None,
        };
        if found.is_some() {
            tx.insert_row(row);
        }
    }
}

/// A JSON pointer to a top-level object (or `KHR_lights_punctual`'s lights, as `"lights"`): its
/// list, index, and the rest of the pointer below it (`""` or starting with `/`).
pub(crate) fn split_pointer(pointer: &str) -> Option<(&str, usize, &str)> {
    let rest = pointer.strip_prefix('/')?;
    let (kind, rest) = match rest.strip_prefix("extensions/KHR_lights_punctual/lights/") {
        Some(rest) => ("lights", rest),
        None => rest.split_once('/')?,
    };
    let (index, path) = match rest.find('/') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, ""),
    };
    // Indices are plain decimals, without leading zeros.
    if index.is_empty() || (index.len() > 1 && index.starts_with('0')) {
        return None;
    }
    Some((kind, index.parse().ok()?, path))
}

/// The bytes of an entry of the `files` array: external, a data URI or a buffer view.
fn file_bytes(
    root: &json::Root,
    buffers: &[Vec<u8>],
    index: u32,
    resolve: &mut dyn FnMut(&str) -> Result<Vec<u8>, String>,
) -> Result<Vec<u8>, ImportError> {
    let file = root
        .files
        .get(index as usize)
        .ok_or_else(|| ImportError::Invalid(format!("file {index} doesn't exist")))?;
    match (&file.uri, file.buffer_view) {
        (_, Some(view)) => buffer_view_bytes(root, buffers, view).map(<[u8]>::to_vec),
        (Some(uri), None) => Ok(load_uri(uri, resolve)?.1),
        (None, None) => Err(ImportError::Invalid(format!(
            "file {index} has neither uri nor bufferView"
        ))),
    }
}

fn buffer_view_bytes<'a>(
    root: &json::Root,
    buffers: &'a [Vec<u8>],
    view: u32,
) -> Result<&'a [u8], ImportError> {
    let view = root
        .buffer_views
        .get(view as usize)
        .ok_or_else(|| ImportError::Invalid(format!("buffer view {view} doesn't exist")))?;
    buffers
        .get(view.buffer as usize)
        .and_then(|b| b.get(view.byte_offset..view.byte_offset.checked_add(view.byte_length)?))
        .ok_or_else(|| ImportError::Invalid("buffer view out of range".into()))
}

/// Whether a URI is a relative path, to be resolved against a folder.
fn is_relative(uri: &str) -> bool {
    !uri.starts_with('/') && !uri.starts_with("data:") && !uri.contains("://")
}

/// A relative path with `.` and `x/..` segments removed, to compare files for cycles.
fn normalize(path: &str) -> String {
    let mut parts: Vec<&str> = Vec::new();
    for part in path.split('/') {
        match part {
            "." | "" => {}
            ".." if parts.last().is_some_and(|last| *last != "..") => {
                parts.pop();
            }
            part => parts.push(part),
        }
    }
    parts.join("/")
}

fn load_buffers(
    root: &json::Root,
    glb: Option<&container::Glb<'_>>,
    resolve: &mut dyn FnMut(&str) -> Result<Vec<u8>, String>,
) -> Result<Vec<Vec<u8>>, ImportError> {
    let bin = glb.and_then(|glb| glb.bin);
    root.buffers
        .iter()
        .enumerate()
        .map(|(index, buffer)| {
            let mut data = match (&buffer.uri, buffer.chunk) {
                // glTF 2.1: a GLB chunk named by index, of any type.
                (_, Some(chunk)) => glb
                    .ok_or_else(|| {
                        ImportError::Invalid(format!(
                            "buffer {index} names a GLB chunk, but the file isn't a GLB"
                        ))
                    })?
                    .chunk(chunk)?
                    .to_vec(),
                // A placeholder for compressed views, which decode into buffers of their own.
                (None, None)
                    if compression::is_fallback(buffer) && !(index == 0 && bin.is_some()) =>
                {
                    return Ok(Vec::new());
                }
                (None, None) if index == 0 => bin
                    .ok_or_else(|| {
                        ImportError::Invalid("buffer 0 has no URI and no GLB binary chunk".into())
                    })?
                    .to_vec(),
                (None, None) => {
                    return Err(ImportError::Invalid(format!("buffer {index} has no URI")));
                }
                (Some(uri), None) => load_uri(uri, resolve)?.1,
            };
            if data.len() < buffer.byte_length {
                return Err(ImportError::Invalid(format!(
                    "buffer {index} has {} bytes, expected {}",
                    data.len(),
                    buffer.byte_length
                )));
            }
            data.truncate(buffer.byte_length);
            Ok(data)
        })
        .collect()
}

/// Bytes of a `data:` URI or an external file. The MIME type comes from data URIs.
fn load_uri(
    uri: &str,
    resolve: &mut dyn FnMut(&str) -> Result<Vec<u8>, String>,
) -> Result<(Option<String>, Vec<u8>), ImportError> {
    match container::decode_data_uri(uri) {
        Some(decoded) => decoded.map(|(mime, bytes)| (mime.map(str::to_owned), bytes)),
        None => resolve(uri)
            .map(|bytes| (None, bytes))
            .map_err(|message| ImportError::Resolve {
                uri: uri.to_owned(),
                message,
            }),
    }
}

fn load_images(
    root: &json::Root,
    buffers: &[Vec<u8>],
    resolve: &mut dyn FnMut(&str) -> Result<Vec<u8>, String>,
) -> Result<Vec<Image>, ImportError> {
    root.images
        .iter()
        .enumerate()
        .map(|(index, image)| {
            let storage = match (&image.buffer_view, &image.uri) {
                (None, Some(uri)) if uri.starts_with("data:") => ImageStorage::DataUri,
                (None, Some(_)) => ImageStorage::File,
                _ => ImageStorage::Buffer,
            };
            let (mime, uri, data) = match (&image.buffer_view, &image.uri) {
                (Some(view), _) => (
                    None,
                    None,
                    buffer_view_bytes(root, buffers, *view)?.to_vec(),
                ),
                (None, Some(uri)) => {
                    let (mime, bytes) = load_uri(uri, resolve)?;
                    let external = (!uri.starts_with("data:")).then(|| uri.clone());
                    (mime, external, bytes)
                }
                (None, None) => {
                    return Err(ImportError::Invalid(
                        "image without uri or bufferView".into(),
                    ));
                }
            };
            let mut mime = image.mime_type.clone().or(mime);
            let (mut uri, mut data) = (uri, data);
            // KTX2 (`KHR_texture_basisu`) is transcoded on open and saves as PNG (ADR-0017).
            if mime.as_deref() == Some("image/ktx2") || compression::is_ktx2(&data) {
                data = compression::ktx2_to_png(&data).map_err(|reason| {
                    ImportError::Invalid(format!("image {index}: KTX2: {reason}"))
                })?;
                mime = Some("image/png".to_owned());
                uri = uri.map(|uri| match uri.strip_suffix(".ktx2") {
                    Some(stem) => format!("{stem}.png"),
                    None => format!("{uri}.png"),
                });
            }
            Ok(Image {
                name: image.name.clone(),
                mime_type: mime,
                storage,
                uri,
                data: Arc::new(data),
                extras: extras(&image.extras),
                extensions: extensions(&image.extensions),
            })
        })
        .collect()
}

struct Importer<'a> {
    root: &'a json::Root,
    buffers: &'a [Vec<u8>],
    /// Decoded accessors, shared by everything that references the same index.
    accessors: Vec<Option<SharedData>>,
    /// The same, with integer values as floats, for quantized geometry (`KHR_mesh_quantization`).
    float_accessors: Vec<Option<SharedData>>,
    /// Buffer views decoded through meshopt's octahedral filter.
    octahedral: &'a [u32],
}

/// What [`Importer::content`] created, by glTF index.
struct Content {
    nodes: Vec<Handle<Node>>,
    meshes: Vec<Handle<Mesh>>,
    materials: Vec<Handle<Material>>,
    textures: Vec<Handle<Texture>>,
    images: Vec<Handle<Image>>,
    samplers: Vec<Handle<Sampler>>,
    cameras: Vec<Handle<Camera>>,
    lights: Vec<Handle<Light>>,
    skins: Vec<Handle<Skin>>,
    animations: Vec<Handle<Animation>>,
    channels: Vec<Handle<AnimationChannel>>,
    /// The root shapes' implicit shapes, by index (`None` for mesh shapes).
    shapes: Vec<Option<Handle<mishmesh_document::Shape>>>,
}

impl Content {
    /// Resolves this file's `KHR_animation_pointer` channels against its own objects.
    fn import_pointers(&self, tx: &mut Transaction<'_>) {
        crate::pointer::import(
            tx,
            &crate::pointer::Targets {
                channels: &self.channels,
                nodes: &self.nodes,
                materials: &self.materials,
                lights: &self.lights,
                cameras: &self.cameras,
                meshes: &self.meshes,
            },
        );
    }
}

impl<'a> Importer<'a> {
    fn new(root: &'a json::Root, buffers: &'a [Vec<u8>], octahedral: &'a [u32]) -> Self {
        Self {
            root,
            buffers,
            accessors: vec![None; root.accessors.len()],
            float_accessors: vec![None; root.accessors.len()],
            octahedral,
        }
    }

    fn run(
        mut self,
        tx: &mut Transaction<'_>,
        images: Vec<Image>,
    ) -> Result<Imported, ImportError> {
        let root = self.root;
        let asset = tx.insert_row(Asset {
            version: root.asset.version.clone(),
            min_version: root.asset.min_version.clone(),
            generator: root.asset.generator.clone(),
            copyright: root.asset.copyright.clone(),
            default_scene: None,
            // Supported extensions become typed data; export lists them again where used.
            extensions_used: unmanaged(&root.extensions_used),
            extensions_required: unmanaged(&root.extensions_required),
            // A self-contained `.gltf` stays one when saved.
            buffer_storage: match root.buffers.first().and_then(|b| b.uri.as_deref()) {
                Some(uri) if uri.starts_with("data:") => BufferStorage::DataUri,
                _ => BufferStorage::File,
            },
            // Named after the file it's saved as, so saving a copy beside it never writes over
            // its buffer.
            buffer_uri: None,
            extras: extras(&root.asset.extras),
            extensions: extensions(&root.asset.extensions),
            root_extras: extras(&root.extras),
            // Tables and the frame rate are rebuilt from these, not kept as unknown extensions.
            root_extensions: extensions(&root.extensions.clone().and_then(|mut e| {
                e.remove(crate::TABLES);
                e.remove(crate::TIMELINE);
                e.remove(crate::khr::LIGHTS);
                e.remove(crate::khr::VARIANTS);
                e.remove(crate::physics::SHAPES);
                e.remove(crate::physics::RIGID_BODIES);
                (!e.is_empty()).then_some(e)
            })),
            frame_rate: root
                .extensions
                .as_ref()
                .and_then(|e| e.get(crate::TIMELINE)?.get("frameRate")?.as_f64())
                .filter(|fps| fps.is_finite() && *fps > 0.0)
                .map_or(30.0, |fps| fps as f32),
        });
        let content = self.content(tx, images)?;
        content.import_pointers(tx);
        // glTF 2.1: the asset's thumbnail.
        if let Some(image) = lookup(&content.images, root.asset.thumbnail, "image")? {
            tx.insert_row(mishmesh_document::AssetThumbnail {
                asset: Some(asset),
                image: Some(image),
            });
        }
        let nodes = &content.nodes;

        let mut scenes = Vec::with_capacity(root.scenes.len());
        for scene in &root.scenes {
            let handle = tx.insert_row(Scene {
                name: scene.name.clone(),
                extras: extras(&scene.extras),
                extensions: extensions(&scene.extensions),
            });
            for (&node, order) in scene.nodes.iter().zip(order_keys()) {
                tx.insert_row(SceneRoot {
                    scene: Some(handle),
                    node: lookup(nodes, Some(node), "node")?,
                    order,
                });
            }
            scenes.push(handle);
        }
        if let Some(scene) = lookup(&scenes, root.scene, "scene")? {
            tx.set(Asset::DEFAULT_SCENE, asset, Some(scene))
                .expect("asset is live");
        }
        import_unique_ids(tx, root, &content, &scenes);
        Ok(Imported {
            asset,
            scenes,
            nodes: content.nodes,
            meshes: content.meshes,
            materials: content.materials,
        })
    }

    /// Everything but the asset and scenes, which an external asset doesn't bring.
    fn content(
        &mut self,
        tx: &mut Transaction<'_>,
        images: Vec<Image>,
    ) -> Result<Content, ImportError> {
        let root = self.root;
        let samplers: Vec<_> = root
            .samplers
            .iter()
            .map(|s| {
                tx.insert_row(Sampler {
                    name: s.name.clone(),
                    mag_filter: s.mag_filter,
                    min_filter: s.min_filter,
                    wrap_s: s.wrap_s.unwrap_or(Sampler::REPEAT),
                    wrap_t: s.wrap_t.unwrap_or(Sampler::REPEAT),
                    extras: extras(&s.extras),
                    extensions: extensions(&s.extensions),
                })
            })
            .collect();
        let images: Vec<_> = images
            .into_iter()
            .map(|image| tx.insert_row(image))
            .collect();
        let textures = root
            .textures
            .iter()
            .map(|t| {
                // A KTX2 source, transcoded on open, wins over the fallback one.
                let mut json_extensions = t.extensions.clone();
                let source = compression::take_basisu_source(&mut json_extensions).or(t.source);
                // EXT_texture_webp: the WebP image, besides the fallback source if any.
                let mut webp = crate::khr::take(&mut json_extensions, crate::khr::WEBP)
                    .and_then(|v| v.get("source").and_then(Value::as_u64))
                    .map(|i| i as u32);
                // glTF 2.1 lets `source` be a WebP image itself: kept as the extension keeps
                // it, so a 2.0 file can say so.
                let mut source = source;
                if webp.is_none() && source.is_some_and(|i| is_webp(root, i)) {
                    webp = source.take();
                }
                let handle = tx.insert_row(Texture {
                    name: t.name.clone(),
                    sampler: lookup(&samplers, t.sampler, "sampler")?,
                    source: lookup(&images, source, "image")?,
                    extras: extras(&t.extras),
                    extensions: extensions(&json_extensions),
                });
                if let Some(webp) = lookup(&images, webp, "image")? {
                    tx.insert_row(mishmesh_document::TextureWebp {
                        texture: Some(handle),
                        source: Some(webp),
                    });
                }
                Ok(handle)
            })
            .collect::<Result<Vec<_>, ImportError>>()?;
        let materials = root
            .materials
            .iter()
            .map(|m| {
                let row = material(m, &textures)?;
                let mut json_extensions = m.extensions.clone();
                let (strength, unlit) = crate::khr::take_material_extensions(&mut json_extensions);
                // glTF 2.1 promotes the strength to the material; the extension, if there too,
                // wins.
                let strength = strength.or(m.emissive_strength);
                let spec_gloss =
                    crate::khr::take(&mut json_extensions, crate::spec_gloss::SPEC_GLOSS);
                let handle = tx.insert_row(row);
                // KHR_materials_pbrSpecularGlossiness becomes metallic-roughness.
                if let Some(value) = &spec_gloss {
                    crate::spec_gloss::import(tx, handle, value, &|info| {
                        let info: json::TextureInfo = serde_json::from_value(info.clone()).ok()?;
                        texture_ref(&Some(info), &textures).ok().flatten()
                    });
                }
                // The PBR material extensions (ADR-0018) become their tables' rows.
                crate::materials::import(tx, handle, &mut json_extensions, &|info| {
                    Ok(texture_ref(&Some(info.clone()), &textures)?.expect("an info was given"))
                })?;
                tx.set(Material::EXTENSIONS, handle, extensions(&json_extensions))
                    .expect("material is live");
                if let Some(strength) = strength {
                    tx.insert_row(MaterialEmissiveStrength {
                        material: Some(handle),
                        strength,
                    });
                }
                if unlit {
                    tx.insert_row(MaterialUnlit {
                        material: Some(handle),
                    });
                }
                Ok(handle)
            })
            .collect::<Result<Vec<_>, ImportError>>()?;
        let cameras = root
            .cameras
            .iter()
            .map(|c| Ok(tx.insert_row(camera(c)?)))
            .collect::<Result<Vec<_>, ImportError>>()?;
        let lights = root
            .extensions
            .as_ref()
            .and_then(|e| e.get(crate::khr::LIGHTS)?.get("lights")?.as_array())
            .map_or(&[][..], Vec::as_slice)
            .iter()
            .map(|l| {
                let light = crate::khr::light(l)
                    .map_err(|reason| ImportError::Invalid(format!("light: {reason}")))?;
                Ok(tx.insert_row(light))
            })
            .collect::<Result<Vec<_>, ImportError>>()?;
        let variants: Vec<Handle<MaterialVariant>> = root
            .extensions
            .as_ref()
            .and_then(|e| e.get(crate::khr::VARIANTS)?.get("variants")?.as_array())
            .map_or(&[][..], Vec::as_slice)
            .iter()
            .map(|v| {
                tx.insert_row(MaterialVariant {
                    name: v.get("name").and_then(Value::as_str).map(str::to_owned),
                    extras: v.get("extras").cloned().map(Arc::new),
                    extensions: v
                        .get("extensions")
                        .and_then(Value::as_object)
                        .cloned()
                        .map(Arc::new),
                })
            })
            .collect();

        let mut meshes = Vec::with_capacity(root.meshes.len());
        for mesh in &root.meshes {
            // The polygon form isn't kept as an unknown extension; it's rebuilt below.
            let mut mesh_extensions = mesh.extensions.clone();
            let editable = mesh_extensions
                .as_mut()
                .and_then(|e| e.remove(EDITABLE_MESH));
            if mesh_extensions.as_ref().is_some_and(Map::is_empty) {
                mesh_extensions = None;
            }
            let handle = tx.insert_row(Mesh {
                name: mesh.name.clone(),
                weights: mesh.weights.clone().map(Arc::new),
                extras: extras(&mesh.extras),
                extensions: extensions(&mesh_extensions),
                polygons: None,
            });
            let mut triangles = Vec::new();
            for (index, (primitive, order)) in mesh.primitives.iter().zip(order_keys()).enumerate()
            {
                let mut primitive_extensions = primitive.extensions.clone();
                // KHR_materials_variants: one row per variant a mapping lists.
                if let Some(value) =
                    crate::khr::take(&mut primitive_extensions, crate::khr::VARIANTS)
                {
                    let mappings = value.get("mappings").and_then(Value::as_array);
                    for mapping in mappings.into_iter().flatten() {
                        let material = mapping.get("material").and_then(Value::as_u64);
                        let material = lookup(&materials, material.map(|m| m as u32), "material")?;
                        let name = mapping.get("name").and_then(Value::as_str);
                        let listed = mapping.get("variants").and_then(Value::as_array);
                        for variant in listed.into_iter().flatten() {
                            let variant = variant.as_u64().map(|v| v as u32);
                            tx.insert_row(VariantMapping {
                                mesh: Some(handle),
                                primitive: index as u32,
                                variant: lookup(&variants, variant, "material variant")?,
                                material,
                                name: name.map(str::to_owned),
                            });
                        }
                    }
                }
                let mut mode = PrimitiveMode::from_gl(primitive.mode.unwrap_or(4))
                    .ok_or_else(|| ImportError::Invalid("unknown primitive mode".into()))?;
                let draco = compression::take_draco(&mut primitive_extensions);
                let splats = crate::khr::take_splats(&mut primitive_extensions);
                let compressed = draco.is_some();
                let (indices, attributes) = match draco {
                    Some(extension) => {
                        if !matches!(
                            mode,
                            PrimitiveMode::Triangles | PrimitiveMode::TriangleStrip
                        ) {
                            return Err(ImportError::Invalid(
                                "Draco primitives must be triangles".into(),
                            ));
                        }
                        // Draco decodes faces: strips come out as lists.
                        mode = PrimitiveMode::Triangles;
                        self.draco_primitive(&extension, primitive)?
                    }
                    None => (
                        primitive.indices.map(|i| self.accessor(i)).transpose()?,
                        self.attributes(&primitive.attributes)?,
                    ),
                };
                let row = Primitive {
                    mesh: Some(handle),
                    order,
                    mode,
                    material: lookup(&materials, primitive.material, "material")?,
                    indices,
                    attributes: Arc::new(attributes),
                    targets: Arc::new(
                        primitive
                            .targets
                            .iter()
                            .map(|target| self.attributes(target))
                            .collect::<Result<_, _>>()?,
                    ),
                    extras: extras(&primitive.extras),
                    extensions: extensions(&primitive_extensions),
                };
                // Draco may add vertices (splitting non-manifold ones); attributes and targets
                // outside its stream have to be written for the decoded vertices.
                if compressed {
                    let counts = row
                        .attributes
                        .iter()
                        .chain(row.targets.iter().flatten())
                        .map(|(_, data)| data.count());
                    if counts.collect::<std::collections::BTreeSet<_>>().len() > 1 {
                        return Err(ImportError::Invalid(
                            "a Draco primitive's other attributes or targets don't match its \
                             decoded vertex count"
                                .into(),
                        ));
                    }
                }
                if row.mode == PrimitiveMode::Triangles {
                    triangles.push(row.clone());
                }
                let primitive = tx.insert_row(row);
                if let Some(splats) = splats {
                    tx.insert_row(mishmesh_document::PrimitiveSplats {
                        primitive: Some(primitive),
                        ..splats
                    });
                }
            }
            if let Some(editable) =
                editable.and_then(|value| self.editable_mesh(&value, &materials, &triangles))
            {
                tx.set(Mesh::POLYGONS, handle, Some(editable))
                    .expect("mesh is live");
            }
            meshes.push(handle);
        }

        let (nodes, physics_roots) = self.nodes(tx, &meshes, &cameras, &lights)?;
        let skins = self.skins(tx, &nodes)?;
        let (animations, channels) = self.animations(tx, &nodes)?;
        let shapes = (0..root.shapes.len())
            .map(|i| match physics_roots.shape(i) {
                Some(crate::physics::ShapeRef::Implicit(shape)) => Some(shape),
                _ => None,
            })
            .collect();
        Ok(Content {
            nodes,
            meshes,
            materials,
            textures,
            images,
            samplers,
            cameras,
            lights,
            skins,
            animations,
            channels,
            shapes,
        })
    }

    fn accessor(&mut self, index: u32) -> Result<SharedData, ImportError> {
        let slot = self
            .accessors
            .get_mut(index as usize)
            .ok_or_else(|| ImportError::Invalid(format!("accessor {index} doesn't exist")))?;
        if let Some(data) = slot {
            return Ok(data.clone());
        }
        let data = Arc::new(accessor::read_accessor(self.root, self.buffers, index)?);
        self.accessors[index as usize] = Some(data.clone());
        Ok(data)
    }

    /// A mesh's polygon form from its `MISHMESH_editable_mesh` object, if that's well formed and
    /// still derives the mesh's triangle primitives exactly (see the crate docs).
    fn editable_mesh(
        &mut self,
        value: &Value,
        materials: &[Handle<Material>],
        triangles: &[Primitive],
    ) -> Option<Polygons> {
        let object = value.as_object()?;
        let mut accessor = |value: Option<&Value>| -> Option<Option<SharedData>> {
            match value {
                None => Some(None),
                Some(v) => Some(Some(self.accessor(u32::try_from(v.as_u64()?).ok()?).ok()?)),
            }
        };
        let mut indices = |value: Option<&Value>| -> Option<Vec<u32>> {
            Some(match accessor(value)? {
                None => Vec::new(),
                Some(data) => (0..data.values.len())
                    .map(|i| {
                        let v = data.values.get(i);
                        (v >= 0.0 && v.fract() == 0.0 && v <= f64::from(u32::MAX))
                            .then_some(v as u32)
                    })
                    .collect::<Option<_>>()?,
            })
        };
        let faces = object.get("faces").and_then(Value::as_object);
        let mut flat = FlatMesh {
            face_sizes: indices(faces.and_then(|f| f.get("sizes")))?,
            face_points: indices(faces.and_then(|f| f.get("points")))?,
            face_slots: indices(faces.and_then(|f| f.get("slots")))?,
            sharp_edges: indices(object.get("sharpEdges"))?,
            loose_edges: indices(object.get("looseEdges"))?,
            ..FlatMesh::default()
        };
        let mut attributes = |map: Option<&Value>,
                              domain: Domain,
                              target: Option<u32>|
         -> Option<Vec<FlatAttribute>> {
            let Some(map) = map else {
                return Some(Vec::new());
            };
            map.as_object()?
                .iter()
                .map(|(name, index)| {
                    let data = accessor(Some(index))??;
                    Some(FlatAttribute {
                        name: name.clone(),
                        domain,
                        target,
                        data: (*data).clone(),
                    })
                })
                .collect()
        };
        let mut points = attributes(object.get("points"), Domain::Point, None)?;
        let position = points.iter().position(|a| a.name == "POSITION")?;
        let position = points.remove(position);
        match position.data.values {
            Values::F32(values) if position.data.encoding.kind == ElementKind::Vec3 => {
                flat.positions = values;
            }
            _ => return None,
        }
        flat.attributes.extend(points);
        if let Some(targets) = object.get("targets") {
            for (i, target) in targets.as_array()?.iter().enumerate() {
                flat.attributes
                    .extend(attributes(Some(target), Domain::Point, Some(i as u32))?);
            }
        }
        flat.attributes
            .extend(attributes(object.get("corners"), Domain::Corner, None)?);
        let form = PolygonMesh::from_flat(&flat).ok()?;

        let slots: Vec<Slot> = object
            .get("slots")?
            .as_array()?
            .iter()
            .map(|slot| {
                let slot = slot.as_object()?;
                let material = match slot.get("material") {
                    None => None,
                    Some(m) => Some(*materials.get(usize::try_from(m.as_u64()?).ok()?)?),
                };
                Some(Slot {
                    material,
                    extras: slot.get("extras").cloned().map(Arc::new),
                    extensions: slot
                        .get("extensions")
                        .and_then(Value::as_object)
                        .cloned()
                        .map(Arc::new),
                })
            })
            .collect::<Option<_>>()?;

        // Stale if another tool changed the primitives since: they must be what derive gives.
        let derived = polygon::derive(&form);
        let same = derived.len() == triangles.len()
            && derived.iter().zip(triangles).all(|(d, p)| {
                let same_attributes = |a: &Attributes, b: &Attributes| {
                    a.len() == b.len() && a.iter().zip(b).all(|((n, x), (m, y))| n == m && x == y)
                };
                slots.get(d.slot as usize).map(|s| s.material) == Some(p.material)
                    && p.indices.as_ref().is_some_and(|i| *i == d.indices)
                    && same_attributes(&d.attributes, &p.attributes)
                    && d.targets.len() == p.targets.len()
                    && d.targets
                        .iter()
                        .zip(p.targets.iter())
                        .all(|(a, b)| same_attributes(a, b))
            });
        same.then(|| Polygons(Arc::new(EditableMesh { form, slots })))
    }

    fn attributes(
        &mut self,
        map: &std::collections::BTreeMap<String, u32>,
    ) -> Result<Attributes, ImportError> {
        map.iter()
            .map(|(name, &index)| {
                let data = if crate::khr::float_attribute(name) {
                    self.float_accessor(index)?
                } else {
                    self.accessor(index)?
                };
                Ok((name.clone(), data))
            })
            .collect()
    }

    /// A Draco-compressed primitive's indices and attributes: the ones in its stream decoded, any
    /// others read from their accessors.
    fn draco_primitive(
        &mut self,
        extension: &Value,
        primitive: &json::Primitive,
    ) -> Result<(Option<SharedData>, Attributes), ImportError> {
        let decoded = compression::decode_draco(extension, primitive, self.root, self.buffers)?;
        let mut attributes: Attributes = decoded
            .attributes
            .into_iter()
            .map(|(name, data)| {
                let data = Arc::new(data);
                let data = if crate::khr::float_attribute(&name) {
                    as_floats(data)
                } else {
                    data
                };
                (name, data)
            })
            .collect();
        let rest = primitive
            .attributes
            .iter()
            .filter(|(name, _)| !attributes.iter().any(|(n, _)| n == *name))
            .map(|(name, &index)| (name.clone(), index))
            .collect();
        attributes.extend(self.attributes(&rest)?);
        attributes.sort_by(|a, b| a.0.cmp(&b.0));
        Ok((Some(Arc::new(decoded.indices)), attributes))
    }

    /// An accessor whose integer values (quantized geometry) are read as floats, keeping the
    /// integer encoding so it saves the same way.
    fn float_accessor(&mut self, index: u32) -> Result<SharedData, ImportError> {
        if let Some(Some(data)) = self.float_accessors.get(index as usize) {
            return Ok(data.clone());
        }
        let float = as_floats(self.accessor(index)?);
        let view = self
            .root
            .accessors
            .get(index as usize)
            .and_then(|a| a.buffer_view);
        let float = match view {
            Some(view) if self.octahedral.contains(&view) => unit_vectors(&float),
            _ => float,
        };
        self.float_accessors[index as usize] = Some(float.clone());
        Ok(float)
    }

    fn nodes(
        &mut self,
        tx: &mut Transaction<'_>,
        meshes: &[Handle<Mesh>],
        cameras: &[Handle<Camera>],
        lights: &[Handle<Light>],
    ) -> Result<(Vec<Handle<Node>>, crate::physics::Roots), ImportError> {
        let root = self.root;
        let mut parents = vec![None; root.nodes.len()];
        for (parent, node) in root.nodes.iter().enumerate() {
            for &child in &node.children {
                let slot = parents
                    .get_mut(child as usize)
                    .ok_or_else(|| ImportError::Invalid(format!("node {child} doesn't exist")))?;
                if slot.replace(parent).is_some() {
                    return Err(ImportError::Invalid(format!(
                        "node {child} has two parents"
                    )));
                }
            }
        }
        for start in 0..parents.len() {
            let mut steps = 0;
            let mut at = start;
            while let Some(parent) = parents[at] {
                steps += 1;
                if steps > parents.len() {
                    return Err(ImportError::Invalid(
                        "the node hierarchy has a cycle".into(),
                    ));
                }
                at = parent;
            }
        }

        // KHR_implicit_shapes and KHR_physics_rigid_bodies (ADR-0029): the root lists now, each
        // node's parts once every node exists.
        let physics_roots =
            crate::physics::import_roots(tx, root.extensions.as_ref(), &root.shapes, meshes);
        let mut physics = Vec::with_capacity(root.nodes.len());
        let mut handles = Vec::with_capacity(root.nodes.len());
        for node in &root.nodes {
            let (translation, rotation, scale) = match node.matrix {
                Some(matrix) => decompose(&matrix),
                None => (
                    node.translation.unwrap_or([0.0; 3]),
                    node.rotation.unwrap_or([0.0, 0.0, 0.0, 1.0]),
                    node.scale.unwrap_or([1.0; 3]),
                ),
            };
            let mut node_extensions = node.extensions.clone();
            physics.push(crate::khr::take(
                &mut node_extensions,
                crate::physics::RIGID_BODIES,
            ));
            let instances = crate::khr::take(&mut node_extensions, crate::khr::INSTANCING)
                .map(|value| self.instances(&value))
                .transpose()?;
            let light = crate::khr::take(&mut node_extensions, crate::khr::LIGHTS)
                .map(|value| {
                    let index = value.get("light").and_then(Value::as_u64).map(|i| i as u32);
                    lookup(lights, index, "light")?
                        .ok_or_else(|| ImportError::Invalid("node light without an index".into()))
                })
                .transpose()?;
            // KHR_node_visibility, _selectability and _hoverability: a flag each, true unless
            // the file says otherwise.
            let mut flag = |name: &str, key: &str| {
                crate::khr::take(&mut node_extensions, name)
                    .map(|value| value.get(key).and_then(Value::as_bool).unwrap_or(true))
            };
            // glTF 2.1 (draft) promotes `visible` to the node itself; the extension, when the
            // node has it too, wins.
            let visible = flag(crate::khr::NODE_VISIBILITY, "visible").or(node.visible);
            let selectable = flag(crate::khr::NODE_SELECTABILITY, "selectable");
            let hoverable = flag(crate::khr::NODE_HOVERABILITY, "hoverable");
            let handle = tx.insert_row(Node {
                name: node.name.clone(),
                parent: None,
                order: OrderKey::default(),
                translation,
                rotation,
                scale,
                transform_storage: if node.matrix.is_some() {
                    mishmesh_document::TransformStorage::Matrix
                } else {
                    mishmesh_document::TransformStorage::Trs
                },
                mesh: lookup(meshes, node.mesh, "mesh")?,
                camera: lookup(cameras, node.camera, "camera")?,
                skin: None,
                weights: node.weights.clone().map(Arc::new),
                extras: extras(&node.extras),
                extensions: extensions(&node_extensions),
            });
            if let Some(light) = light {
                tx.insert_row(NodeLight {
                    node: Some(handle),
                    light: Some(light),
                });
            }
            if let Some(visible) = visible {
                tx.insert_row(mishmesh_document::NodeVisibility {
                    node: Some(handle),
                    visible,
                });
            }
            if let Some(selectable) = selectable {
                tx.insert_row(mishmesh_document::NodeSelectability {
                    node: Some(handle),
                    selectable,
                });
            }
            if let Some(hoverable) = hoverable {
                tx.insert_row(mishmesh_document::NodeHoverability {
                    node: Some(handle),
                    hoverable,
                });
            }
            if let Some(attributes) = instances {
                tx.insert_row(MeshInstances {
                    node: Some(handle),
                    attributes: Arc::new(attributes),
                });
            }
            // glTF 2.1: a bounding volume, its shape from the root list.
            if let Some(volume) = &node.bounding_volume {
                let shape = volume
                    .get("shape")
                    .and_then(Value::as_u64)
                    .and_then(|i| physics_roots.shape(i as usize));
                let (shape, mesh, convex) = match shape {
                    Some(crate::physics::ShapeRef::Implicit(shape)) => (Some(shape), None, false),
                    Some(crate::physics::ShapeRef::Mesh(mesh, convex)) => {
                        (None, Some(mesh), convex)
                    }
                    None => (None, None, false),
                };
                tx.insert_row(mishmesh_document::BoundingVolume {
                    node: Some(handle),
                    shape,
                    mesh,
                    convex,
                    translation: crate::physics::vector(volume, "translation", [0.0; 3]),
                    rotation: crate::physics::vector(volume, "rotation", [0.0, 0.0, 0.0, 1.0]),
                    scale: crate::physics::vector(volume, "scale", [1.0; 3]),
                    extras: volume.get("extras").cloned().map(Arc::new),
                    extensions: volume
                        .get("extensions")
                        .and_then(Value::as_object)
                        .cloned()
                        .map(Arc::new),
                });
            }
            handles.push(handle);
        }
        for (handle, value) in handles.iter().zip(&physics) {
            if let Some(value) = value {
                crate::physics::import_node(tx, *handle, value, &physics_roots, &handles, meshes);
            }
        }
        for (parent, node) in root.nodes.iter().enumerate() {
            for (&child, order) in node.children.iter().zip(order_keys()) {
                let child = handles[child as usize];
                tx.set(Node::PARENT, child, Some(handles[parent]))
                    .expect("node is live");
                tx.set(Node::ORDER, child, order).expect("node is live");
            }
        }
        Ok((handles, physics_roots))
    }

    /// A node's `EXT_mesh_gpu_instancing` attributes, all with one value per instance.
    fn instances(&mut self, extension: &Value) -> Result<Attributes, ImportError> {
        let map: std::collections::BTreeMap<String, u32> = extension
            .get("attributes")
            .and_then(Value::as_object)
            .into_iter()
            .flatten()
            .map(|(name, index)| {
                let index = index.as_u64().ok_or_else(|| {
                    ImportError::Invalid(format!("instance attribute {name} isn't an accessor"))
                })?;
                Ok((name.clone(), index as u32))
            })
            .collect::<Result<_, ImportError>>()?;
        let attributes = self.attributes(&map)?;
        let counts: std::collections::BTreeSet<_> =
            attributes.iter().map(|(_, data)| data.count()).collect();
        if counts.len() > 1 {
            return Err(ImportError::Invalid(
                "instance attributes have different counts".into(),
            ));
        }
        Ok(attributes)
    }

    fn skins(
        &mut self,
        tx: &mut Transaction<'_>,
        nodes: &[Handle<Node>],
    ) -> Result<Vec<Handle<Skin>>, ImportError> {
        let root = self.root;
        let mut skins = Vec::with_capacity(root.skins.len());
        for skin in &root.skins {
            let handle = tx.insert_row(Skin {
                name: skin.name.clone(),
                skeleton: lookup(nodes, skin.skeleton, "node")?,
                inverse_bind_matrices: skin
                    .inverse_bind_matrices
                    .map(|i| self.accessor(i))
                    .transpose()?,
                extras: extras(&skin.extras),
                extensions: extensions(&skin.extensions),
            });
            for (&joint, order) in skin.joints.iter().zip(order_keys()) {
                tx.insert_row(SkinJoint {
                    skin: Some(handle),
                    node: lookup(nodes, Some(joint), "node")?,
                    order,
                });
            }
            skins.push(handle);
        }
        for (node, json) in nodes.iter().zip(&root.nodes) {
            if let Some(skin) = lookup(&skins, json.skin, "skin")? {
                tx.set(Node::SKIN, *node, Some(skin)).expect("node is live");
            }
        }
        Ok(skins)
    }

    fn animations(
        &mut self,
        tx: &mut Transaction<'_>,
        nodes: &[Handle<Node>],
    ) -> Result<Animations, ImportError> {
        let mut animations = Vec::with_capacity(self.root.animations.len());
        let mut channels = Vec::new();
        for animation in &self.root.animations {
            let handle = tx.insert_row(Animation {
                name: animation.name.clone(),
                extras: extras(&animation.extras),
                extensions: extensions(&animation.extensions),
            });
            let mut samplers = Vec::with_capacity(animation.samplers.len());
            for (sampler, order) in animation.samplers.iter().zip(order_keys()) {
                let interpolation = match sampler.interpolation.as_deref() {
                    None | Some("LINEAR") => Interpolation::Linear,
                    Some("STEP") => Interpolation::Step,
                    Some("CUBICSPLINE") => Interpolation::CubicSpline,
                    Some(other) => {
                        return Err(ImportError::Invalid(format!(
                            "unknown interpolation {other}"
                        )));
                    }
                };
                samplers.push(tx.insert_row(AnimationSampler {
                    animation: Some(handle),
                    order,
                    input: self.accessor(sampler.input)?,
                    output: self.accessor(sampler.output)?,
                    interpolation,
                    extras: extras(&sampler.extras),
                    extensions: extensions(&sampler.extensions),
                }));
            }
            for (channel, order) in animation.channels.iter().zip(order_keys()) {
                let target_path = match channel.target.path.as_str() {
                    "translation" => TargetPath::Translation,
                    "rotation" => TargetPath::Rotation,
                    "scale" => TargetPath::Scale,
                    "weights" => TargetPath::Weights,
                    other => TargetPath::Other(other.to_owned()),
                };
                let target_node = lookup(nodes, channel.target.node, "node")?;
                // glTF 2.1: `visible` animates as `KHR_node_visibility`'s flag, through a pointer
                // channel as `KHR_animation_pointer` gives it.
                let visibility =
                    target_path == TargetPath::Other("visible".into()) && target_node.is_some();
                let row = tx.insert_row(AnimationChannel {
                    animation: Some(handle),
                    order,
                    sampler: lookup(&samplers, Some(channel.sampler), "animation sampler")?,
                    target_node: if visibility { None } else { target_node },
                    target_path: if visibility {
                        TargetPath::Other("pointer".into())
                    } else {
                        target_path
                    },
                    extras: extras(&channel.extras),
                    extensions: extensions(&channel.extensions),
                    target_extras: extras(&channel.target.extras),
                    target_extensions: extensions(&channel.target.extensions),
                });
                if visibility {
                    tx.insert_row(mishmesh_document::ChannelPointer {
                        channel: Some(row),
                        node: target_node,
                        path: "extensions/KHR_node_visibility/visible".into(),
                        ..Default::default()
                    });
                }
                channels.push(row);
            }
            animations.push(handle);
        }
        Ok((animations, channels))
    }
}

/// The animations imported, and their channels in file order.
type Animations = (Vec<Handle<Animation>>, Vec<Handle<AnimationChannel>>);

fn material(m: &json::Material, textures: &[Handle<Texture>]) -> Result<Material, ImportError> {
    let pbr = m.pbr_metallic_roughness.clone().unwrap_or_default();
    let defaults = Material::default();
    Ok(Material {
        name: m.name.clone(),
        base_color_factor: pbr.base_color_factor.unwrap_or(defaults.base_color_factor),
        base_color_texture: texture_ref(&pbr.base_color_texture, textures)?,
        metallic_factor: pbr.metallic_factor.unwrap_or(defaults.metallic_factor),
        roughness_factor: pbr.roughness_factor.unwrap_or(defaults.roughness_factor),
        metallic_roughness_texture: texture_ref(&pbr.metallic_roughness_texture, textures)?,
        pbr_extras: extras(&pbr.extras),
        pbr_extensions: extensions(&pbr.extensions),
        normal_texture: texture_ref(&m.normal_texture, textures)?,
        normal_scale: m
            .normal_texture
            .as_ref()
            .and_then(|t| t.scale)
            .unwrap_or(defaults.normal_scale),
        occlusion_texture: texture_ref(&m.occlusion_texture, textures)?,
        occlusion_strength: m
            .occlusion_texture
            .as_ref()
            .and_then(|t| t.strength)
            .unwrap_or(defaults.occlusion_strength),
        emissive_texture: texture_ref(&m.emissive_texture, textures)?,
        emissive_factor: m.emissive_factor.unwrap_or(defaults.emissive_factor),
        alpha_mode: match m.alpha_mode.as_deref() {
            None | Some("OPAQUE") => AlphaMode::Opaque,
            Some("MASK") => AlphaMode::Mask,
            Some("BLEND") => AlphaMode::Blend,
            Some(other) => return Err(ImportError::Invalid(format!("unknown alphaMode {other}"))),
        },
        alpha_cutoff: m.alpha_cutoff.unwrap_or(defaults.alpha_cutoff),
        double_sided: m.double_sided,
        extras: extras(&m.extras),
        extensions: extensions(&m.extensions),
    })
}

fn texture_ref(
    info: &Option<json::TextureInfo>,
    textures: &[Handle<Texture>],
) -> Result<Option<TextureRef>, ImportError> {
    info.as_ref()
        .map(|info| {
            let mut json_extensions = info.extensions.clone();
            let transform = crate::khr::take_texture_transform(&mut json_extensions);
            Ok(TextureRef {
                texture: lookup(textures, Some(info.index), "texture")?.expect("index given"),
                tex_coord: info.tex_coord,
                transform,
                extras: extras(&info.extras),
                extensions: extensions(&json_extensions),
            })
        })
        .transpose()
}

fn camera(c: &json::Camera) -> Result<Camera, ImportError> {
    let projection = match (c.kind.as_str(), &c.perspective, &c.orthographic) {
        ("perspective", Some(p), _) => Projection::Perspective {
            aspect_ratio: p.aspect_ratio,
            yfov: p.yfov,
            zfar: p.zfar,
            znear: p.znear,
        },
        ("orthographic", _, Some(o)) => Projection::Orthographic {
            xmag: o.xmag,
            ymag: o.ymag,
            zfar: o.zfar,
            znear: o.znear,
        },
        (kind, _, _) => {
            return Err(ImportError::Invalid(format!(
                "camera of type {kind:?} lacks its projection"
            )));
        }
    };
    Ok(Camera {
        name: c.name.clone(),
        projection,
        extras: extras(&c.extras),
        extensions: extensions(&c.extensions),
    })
}

fn lookup<T>(
    handles: &[Handle<T>],
    index: Option<u32>,
    what: &str,
) -> Result<Option<Handle<T>>, ImportError> {
    index
        .map(|index| {
            handles
                .get(index as usize)
                .copied()
                .ok_or_else(|| ImportError::Invalid(format!("{what} {index} doesn't exist")))
        })
        .transpose()
}

/// Keys for an ordered list, in order.
fn order_keys() -> impl Iterator<Item = OrderKey> {
    std::iter::successors(Some(OrderKey::first()), |key| Some(key.after()))
}

fn extras(value: &json::Extras) -> Extras {
    value.clone().map(Arc::new)
}

fn extensions(value: &json::Extensions) -> Extensions {
    value.clone().map(Arc::new)
}

/// Splits a column-major affine matrix into translation, rotation `(x, y, z, w)` and scale. glTF
/// requires node matrices to be decomposable (no shear).
pub(crate) fn decompose(matrix: &[f32; 16]) -> ([f32; 3], [f32; 4], [f32; 3]) {
    // In f64, so writing the parts back as a matrix gives the same f32s.
    let m = matrix.map(f64::from);
    let translation = [matrix[12], matrix[13], matrix[14]];
    let column = |c: usize| [m[c * 4], m[c * 4 + 1], m[c * 4 + 2]];
    let length = |v: [f64; 3]| (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
    let (x, y, z) = (column(0), column(1), column(2));
    let mut scale = [length(x), length(y), length(z)];
    let determinant = x[0] * (y[1] * z[2] - y[2] * z[1]) - y[0] * (x[1] * z[2] - x[2] * z[1])
        + z[0] * (x[1] * y[2] - x[2] * y[1]);
    if determinant < 0.0 {
        scale[0] = -scale[0];
    }
    if scale.contains(&0.0) {
        return (translation, [0.0, 0.0, 0.0, 1.0], scale.map(|v| v as f32));
    }
    // Rotation matrix r[row][column].
    let r = |row: usize, col: usize| m[col * 4 + row] / scale[col];
    let trace = r(0, 0) + r(1, 1) + r(2, 2);
    let rotation = if trace > 0.0 {
        let s = (trace + 1.0).sqrt() * 2.0;
        [
            (r(2, 1) - r(1, 2)) / s,
            (r(0, 2) - r(2, 0)) / s,
            (r(1, 0) - r(0, 1)) / s,
            0.25 * s,
        ]
    } else if r(0, 0) > r(1, 1) && r(0, 0) > r(2, 2) {
        let s = (1.0 + r(0, 0) - r(1, 1) - r(2, 2)).sqrt() * 2.0;
        [
            0.25 * s,
            (r(0, 1) + r(1, 0)) / s,
            (r(0, 2) + r(2, 0)) / s,
            (r(2, 1) - r(1, 2)) / s,
        ]
    } else if r(1, 1) > r(2, 2) {
        let s = (1.0 + r(1, 1) - r(0, 0) - r(2, 2)).sqrt() * 2.0;
        [
            (r(0, 1) + r(1, 0)) / s,
            0.25 * s,
            (r(1, 2) + r(2, 1)) / s,
            (r(0, 2) - r(2, 0)) / s,
        ]
    } else {
        let s = (1.0 + r(2, 2) - r(0, 0) - r(1, 1)).sqrt() * 2.0;
        [
            (r(0, 2) + r(2, 0)) / s,
            (r(1, 2) + r(2, 1)) / s,
            0.25 * s,
            (r(1, 0) - r(0, 1)) / s,
        ]
    };
    (
        translation,
        rotation.map(|v| v as f32),
        scale.map(|v| v as f32),
    )
}

/// Integer values as floats, keeping their encoding.
fn as_floats(data: SharedData) -> SharedData {
    let values = match &data.values {
        Values::F32(_) => return data,
        Values::U32(v) => v.iter().map(|&x| x as f32).collect(),
        Values::I32(v) => v.iter().map(|&x| x as f32).collect(),
        Values::F64(v) => v.iter().map(|&x| x as f32).collect(),
        Values::I64(v) => v.iter().map(|&x| x as f32).collect(),
        Values::U64(v) => v.iter().map(|&x| x as f32).collect(),
    };
    Arc::new(AttributeData {
        encoding: data.encoding,
        values: Values::F32(values),
    })
}

/// Unit vectors (normals, tangents) out of meshopt's octahedral filter, normalized again. The filter
/// rounds them to their components' precision, which leaves 8-bit vectors too far from unit length
/// for validators, so those save with 16-bit components instead. The values are rounded to what
/// their encoding stores, so saving and opening them again changes nothing.
fn unit_vectors(data: &AttributeData) -> SharedData {
    let width = data.encoding.kind.components();
    let mut values: Vec<f32> = (0..data.values.len())
        .map(|i| data.values.get(i) as f32)
        .collect();
    if width >= 3 {
        for element in values.chunks_mut(width) {
            let length =
                (element[0] * element[0] + element[1] * element[1] + element[2] * element[2])
                    .sqrt();
            if length > 0.0 {
                element[..3].iter_mut().for_each(|c| *c /= length);
            }
        }
    }
    let mut encoding = data.encoding;
    if encoding.component == ComponentType::I8 {
        encoding.component = ComponentType::I16;
    }
    if encoding.normalized {
        values
            .iter_mut()
            .for_each(|v| *v = accessor::round_to(*v, encoding.component));
    }
    Arc::new(AttributeData {
        encoding,
        values: Values::F32(values),
    })
}

/// An extension list without the extensions MishMesh manages itself.
fn unmanaged(extensions: &[String]) -> Vec<String> {
    extensions
        .iter()
        .filter(|e| !crate::khr::MANAGED.contains(&e.as_str()))
        .cloned()
        .collect()
}

#[cfg(test)]
mod tests {
    use super::{decompose, parse_version, split_pointer};

    #[test]
    fn versions_parse_as_gltf_2_1_defines_them() {
        for (text, parsed) in [
            ("2.0", Some((2, 0))),
            ("2.10", Some((2, 10))),
            ("0.0", Some((0, 0))),
            ("999999999.999999999", Some((999_999_999, 999_999_999))),
            ("2.0.1", None),
            ("2.00", None),
            ("01.1", None),
            ("+1.0", None),
            ("2", None),
            ("1000000000.0", None),
        ] {
            assert_eq!(parse_version(text), parsed, "{text}");
        }
        assert!(parse_version("2.1") < parse_version("2.10"));
    }

    #[test]
    fn pointers_split_into_object_and_path() {
        assert_eq!(split_pointer("/nodes/3"), Some(("nodes", 3, "")));
        assert_eq!(
            split_pointer("/nodes/12/translation"),
            Some(("nodes", 12, "/translation"))
        );
        assert_eq!(
            split_pointer("/extensions/KHR_lights_punctual/lights/1/color"),
            Some(("lights", 1, "/color"))
        );
        assert_eq!(split_pointer("/nodes/01"), None);
        assert_eq!(split_pointer("nodes/1"), None);
        assert_eq!(split_pointer("/asset"), None);
    }

    #[test]
    fn decomposes_translation_rotation_scale() {
        // 90° about +Y, scale (2, 3, 4), translation (1, 2, 3).
        let m = [
            0.0, 0.0, -2.0, 0.0, //
            0.0, 3.0, 0.0, 0.0, //
            4.0, 0.0, 0.0, 0.0, //
            1.0, 2.0, 3.0, 1.0,
        ];
        let (t, r, s) = decompose(&m);
        assert_eq!(t, [1.0, 2.0, 3.0]);
        assert_eq!(s, [2.0, 3.0, 4.0]);
        let half = std::f32::consts::FRAC_1_SQRT_2;
        for (got, want) in r.iter().zip([0.0, half, 0.0, half]) {
            assert!((got - want).abs() < 1e-6, "{r:?}");
        }
    }
}
