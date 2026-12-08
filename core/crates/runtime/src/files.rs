//! Opening and saving documents as files, for bindings on platforms with a file system. Other
//! code works with bytes ([`Document::open`], [`Document::export_glb`]).

use std::path::Path;

use mishmesh_document::{AnimationSampler, Image, Primitive, Skin};
use mishmesh_gltf::ExportOptions;
use mishmesh_mesh::primitive::{AttributeData, SharedData, Values};
use mishmesh_store::{Handle, Read};
use serde_json::Value;

use crate::Document;

/// Opens a `.gltf` or `.glb` file; files it references load from its directory.
pub fn open(path: &Path) -> Result<Document, String> {
    let bytes = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let directory = path.parent().unwrap_or(Path::new(".")).to_owned();
    let mut resolve = |uri: &str| {
        let file = directory.join(mishmesh_gltf::percent_decode(uri));
        std::fs::read(&file).map_err(|e| format!("{}: {e}", file.display()))
    };
    Document::open(&bytes, &mut resolve).map_err(|e| e.to_string())
}

/// Saves as `.glb` or `.gltf` (by extension). A `.gltf` gets its `.bin` and external images
/// written next to it. Marks the document saved.
pub fn save(document: &mut Document, path: &Path) -> Result<(), String> {
    write(document, path, &ExportOptions::default())?;
    document.mark_saved();
    Ok(())
}

/// Writes a copy as `.glb` or `.gltf` (by extension) with export options, such as compression
/// (File → Export…, ADR-0018). The document isn't marked saved: the copy may have lost precision,
/// and the document's own file is still what Save writes.
pub fn export(document: &Document, path: &Path, options: &ExportOptions) -> Result<(), String> {
    write(document, path, options)
}

/// [`export`], of the selected nodes only (ADR-0048): what Copy packages, the topmost selected
/// nodes as roots where they are in the world, with their subtrees and what they need.
pub fn export_selection(
    document: &Document,
    path: &Path,
    options: &ExportOptions,
) -> Result<(), String> {
    let packaged = crate::clipboard::package_nodes(document.store(), &document.selection())
        .ok_or_else(|| "nothing is selected".to_owned())?;
    let selection = Document::open(&packaged, &mut |uri| Err(format!("{uri}: not packaged")))
        .map_err(|e| e.to_string())?;
    write(&selection, path, options)
}

/// An image's own bytes and the file extension they call for (ADR-0048): `png`, `jpg`, `webp`
/// or `ktx2`, by MIME type or else by what the bytes start with. `table` is `Image`, or
/// `Texture` for the image a texture shows.
pub fn image_file(read: &impl Read, table: &str, row: u64) -> Option<(Vec<u8>, &'static str)> {
    let image: Handle<Image> = crate::images::image_of(read, table, row)?;
    let row = read.get_row(image).ok()?;
    let extension = match row.mime_type.as_deref() {
        Some("image/png") => "png",
        Some("image/jpeg") => "jpg",
        Some("image/webp") => "webp",
        Some("image/ktx2") => "ktx2",
        _ => match row.data.get(..12) {
            Some([0x89, b'P', b'N', b'G', ..]) => "png",
            Some([0xFF, 0xD8, ..]) => "jpg",
            Some([b'R', b'I', b'F', b'F', _, _, _, _, b'W', b'E', b'B', b'P']) => "webp",
            Some([0xAB, b'K', b'T', b'X', ..]) => "ktx2",
            _ => "bin",
        },
    };
    Some((row.data.as_ref().clone(), extension))
}

/// One accessor's data (ADR-0048), found by `{"table", "row", "column", "name"?, "target"?}`:
/// - `Primitive` `attributes` (by `name`), `indices`, or `targets` (by `target` index and
///   `name`)
/// - `Skin` `inverse_bind_matrices`
/// - `AnimationSampler` `input` or `output`
pub fn accessor_data(read: &impl Read, at: &Value) -> Result<SharedData, String> {
    let text = |key: &str| at.get(key).and_then(Value::as_str);
    let row = at
        .get("row")
        .and_then(|v| v.as_u64().or_else(|| v.as_str()?.parse().ok()))
        .ok_or("which row?")?;
    let column = text("column").ok_or("which column?")?;
    let missing = || format!("no {column} there");
    let named = |attributes: &[(String, SharedData)]| {
        let name = text("name").ok_or("which attribute?")?;
        attributes
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, data)| data.clone())
            .ok_or_else(|| format!("no {name} attribute"))
    };
    match text("table").ok_or("which table?")? {
        "Primitive" => {
            let primitive: Handle<Primitive> = crate::unpack(row);
            let row = read.get_row(primitive).map_err(|e| e.to_string())?;
            match column {
                "attributes" => named(&row.attributes),
                "indices" => row.indices.ok_or_else(missing),
                "targets" => {
                    let target = at
                        .get("target")
                        .and_then(|v| v.as_u64().or_else(|| v.as_str()?.parse().ok()))
                        .ok_or("which target?")? as usize;
                    named(row.targets.get(target).ok_or_else(missing)?)
                }
                _ => Err(missing()),
            }
        }
        "Skin" if column == "inverse_bind_matrices" => {
            let skin: Handle<Skin> = crate::unpack(row);
            read.get_row(skin)
                .map_err(|e| e.to_string())?
                .inverse_bind_matrices
                .ok_or_else(missing)
        }
        "AnimationSampler" => {
            let sampler: Handle<AnimationSampler> = crate::unpack(row);
            let row = read.get_row(sampler).map_err(|e| e.to_string())?;
            match column {
                "input" => Ok(row.input),
                "output" => Ok(row.output),
                _ => Err(missing()),
            }
        }
        _ => Err(missing()),
    }
}

/// An accessor's data as a file: `csv` has one line per element, its components decoded
/// (normalized integers as the fractions they stand for) and separated by commas; `bin` holds
/// it as a glTF buffer would ([`mishmesh_gltf::accessor_bytes`]).
pub fn accessor_file(data: &AttributeData, format: &str) -> Result<Vec<u8>, String> {
    match format {
        "bin" => Ok(mishmesh_gltf::accessor_bytes(data)),
        "csv" => {
            let width = data.encoding.kind.components().max(1);
            let mut out = String::new();
            let values: Vec<String> = match &data.values {
                Values::F32(v) => v.iter().map(f32::to_string).collect(),
                Values::U32(v) => v.iter().map(u32::to_string).collect(),
                Values::I32(v) => v.iter().map(i32::to_string).collect(),
            };
            for element in values.chunks(width) {
                out.push_str(&element.join(","));
                out.push('\n');
            }
            Ok(out.into_bytes())
        }
        other => Err(format!("{other}: not csv or bin")),
    }
}

fn write(document: &Document, path: &Path, options: &ExportOptions) -> Result<(), String> {
    let write = |file: &Path, bytes: &[u8]| {
        if let Some(parent) = file.parent() {
            std::fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
        }
        std::fs::write(file, bytes).map_err(|e| format!("{}: {e}", file.display()))
    };
    let gltf = path
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("gltf"));
    if gltf {
        let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("scene");
        let files = document.export_gltf_with(&format!("{stem}.bin"), options);
        let directory = path.parent().unwrap_or(Path::new("."));
        write(path, files.json.as_bytes())?;
        for (uri, bytes) in &files.files {
            // Export names only files inside the folder (ADR-0036); never write outside it.
            if !mishmesh_gltf::safe_relative_uri(uri) {
                return Err(format!("{uri}: not a file next to the .gltf"));
            }
            write(&directory.join(mishmesh_gltf::percent_decode(uri)), bytes)?;
        }
    } else {
        write(path, &document.export_glb_with(options))?;
    }
    Ok(())
}
