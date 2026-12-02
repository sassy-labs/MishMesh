//! Opening and saving documents as files, for bindings on platforms with a file system. Other
//! code works with bytes ([`Document::open`], [`Document::export_glb`]).

use std::path::Path;

use mishmesh_gltf::ExportOptions;

use crate::Document;

/// Opens a `.gltf` or `.glb` file; files it references load from its directory.
pub fn open(path: &Path) -> Result<Document, String> {
    let bytes = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let directory = path.parent().unwrap_or(Path::new(".")).to_owned();
    let mut resolve = |uri: &str| {
        let file = directory.join(percent_decode(uri));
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
            write(&directory.join(percent_decode(uri)), bytes)?;
        }
    } else {
        write(path, &document.export_glb_with(options))?;
    }
    Ok(())
}

/// glTF URIs are percent-encoded (RFC 3986); file names aren't.
fn percent_decode(uri: &str) -> String {
    let bytes = uri.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let hex = bytes
            .get(i + 1..i + 3)
            .and_then(|h| u8::from_str_radix(std::str::from_utf8(h).ok()?, 16).ok());
        match (bytes[i], hex) {
            (b'%', Some(byte)) => {
                out.push(byte);
                i += 3;
            }
            (byte, _) => {
                out.push(byte);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}
