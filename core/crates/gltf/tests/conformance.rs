//! Conformance against the Khronos glTF sample models and validator.
//!
//! Needs downloads, so it's ignored by default:
//!
//! ```sh
//! python3 scripts/fetch-gltf-samples.py           # core and supported-extension samples (~42 MB)
//! npm install --prefix tools/gltf-validator      # Khronos glTF validator
//! cargo test -p mishmesh-gltf --test gltf conformance:: -- --ignored --nocapture
//! ```
//!
//! For every model: import it; export `.gltf` + files, validate (no errors), re-import and compare
//! row by row; export `.glb`, validate (no errors), re-import, and re-export byte-identically.
//! Then export compressed (ADR-0018): lossless meshopt must validate and re-open to the same
//! `.glb`; quantized meshopt and Draco must validate and re-open. So must KTX2 textures without a
//! fallback (ADR-0033) and generated MikkTSpace tangents (ADR-0034).
//! The extensions the document lists as in use must be the ones export writes, and removing each
//! one (ADR-0035) must leave a valid file without it, and undo to the same document.
//! Warnings the export adds beyond the original's are reported but don't fail the test.

use crate::common;

use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::process::Command;

use mishmesh_gltf::{
    Compression, ExportOptions, Ktx2Mode, Quantization, TextureCompression, export_glb,
    export_glb_with, export_gltf, extensions_in_use, import, is_own_extension, remove_extension,
    remove_unused,
};
use mishmesh_store::Store;
use serde::Deserialize;

#[derive(Deserialize)]
struct Sample {
    name: String,
    file: String,
}

#[derive(Debug, Deserialize)]
struct Report {
    errors: usize,
    messages: Vec<Message>,
}

#[derive(Debug, Deserialize)]
struct Message {
    severity: String,
    code: String,
    message: String,
    pointer: Option<String>,
}

fn manifest_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn validator() -> PathBuf {
    manifest_dir().join("../../../tools/gltf-validator")
}

fn validate(file: &Path) -> Report {
    let output = Command::new("node")
        .arg(validator().join("validate.mjs"))
        .arg(file)
        .output()
        .expect("node runs");
    assert!(
        output.status.success(),
        "validator failed on {}: {}",
        file.display(),
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).expect("validator prints a JSON report")
}

fn warning_codes(report: &Report) -> BTreeSet<String> {
    report
        .messages
        .iter()
        .filter(|m| m.severity == "warning")
        .map(|m| m.code.clone())
        .collect()
}

/// Objects the validator reports as unused, of the kinds `remove_unused` removes.
fn unused_reported(report: &Report) -> Vec<String> {
    const KINDS: [&str; 9] = [
        "/nodes/",
        "/meshes/",
        "/cameras/",
        "/skins/",
        "/materials/",
        "/textures/",
        "/samplers/",
        "/images/",
        "/animations/",
    ];
    report
        .messages
        .iter()
        .filter(|m| m.code == "UNUSED_OBJECT")
        .filter_map(|m| m.pointer.clone())
        .filter(|p| {
            KINDS
                .iter()
                .any(|k| p.starts_with(k) && p[k.len()..].parse::<u32>().is_ok())
        })
        .collect()
}

fn describe(report: &Report) -> String {
    report
        .messages
        .iter()
        .filter(|m| m.severity == "error")
        .take(5)
        .map(|m| {
            format!(
                "{} {} ({})",
                m.code,
                m.message,
                m.pointer.as_deref().unwrap_or("-")
            )
        })
        .collect::<Vec<_>>()
        .join("; ")
}

/// Loads `file`, resolving URIs (percent-encoded, per RFC 3986) next to it.
fn load(file: &Path) -> Result<Store, String> {
    let bytes = std::fs::read(file).map_err(|e| e.to_string())?;
    let directory = file.parent().expect("file has a directory").to_owned();
    let mut resolve =
        |uri: &str| std::fs::read(directory.join(percent_decode(uri))).map_err(|e| e.to_string());
    let mut store = Store::new();
    import(&bytes, &mut resolve, &mut store).map_err(|e| e.to_string())?;
    Ok(store)
}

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

/// Runs every check on one model; returns the problems found and the warnings the export added.
fn glb_json(glb: &[u8]) -> serde_json::Value {
    let length = u32::from_le_bytes(glb[12..16].try_into().unwrap()) as usize;
    serde_json::from_slice(&glb[20..20 + length]).unwrap()
}

fn check(sample: &Sample, samples: &Path, out: &Path) -> (Vec<String>, BTreeSet<String>) {
    let mut problems = Vec::new();
    let original_file = samples.join(&sample.file);
    let original = validate(&original_file);
    let first = match load(&original_file) {
        Ok(store) => store,
        Err(error) => return (vec![format!("import: {error}")], BTreeSet::new()),
    };

    // .gltf + files: validate, re-import, compare row by row.
    let directory = out.join(&sample.name);
    std::fs::create_dir_all(&directory).unwrap();
    let exported = export_gltf(&first, "exported.bin");
    let gltf_file = directory.join("exported.gltf");
    std::fs::write(&gltf_file, &exported.json).unwrap();
    for (uri, bytes) in &exported.files {
        let path = directory.join(percent_decode(uri));
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, bytes).unwrap();
    }
    let gltf_report = validate(&gltf_file);
    if gltf_report.errors > 0 {
        problems.push(format!(
            ".gltf export: {} errors: {}",
            gltf_report.errors,
            describe(&gltf_report)
        ));
    }
    match load(&gltf_file) {
        Ok(second) => {
            if let Err(difference) = common::same_document(&first, &second) {
                problems.push(format!(".gltf round trip differs: {difference}"));
            }
        }
        Err(error) => problems.push(format!(".gltf re-import: {error}")),
    }

    // .glb: validate, re-import, re-export byte-identically.
    let glb = export_glb(&first);
    let glb_file = directory.join("exported.glb");
    std::fs::write(&glb_file, &glb).unwrap();
    let glb_report = validate(&glb_file);
    if glb_report.errors > 0 {
        problems.push(format!(
            ".glb export: {} errors: {}",
            glb_report.errors,
            describe(&glb_report)
        ));
    }
    match load(&glb_file) {
        Ok(third) => {
            if export_glb(&third) != glb {
                problems.push(".glb re-export isn't byte-identical".into());
            }
        }
        Err(error) => problems.push(format!(".glb re-import: {error}")),
    }

    // Extensions in use: as export lists them, and each one removable.
    let json = glb_json(&glb);
    let listed = |key: &str| -> BTreeSet<String> {
        json[key]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|e| e.as_str())
            .filter(|e| !is_own_extension(e))
            .map(str::to_owned)
            .collect()
    };
    let in_use = extensions_in_use(&first);
    let names: BTreeSet<String> = in_use.iter().map(|u| u.name.clone()).collect();
    let required: BTreeSet<String> = in_use
        .iter()
        .filter(|u| u.required)
        .map(|u| u.name.clone())
        .collect();
    if names != listed("extensionsUsed") || required != listed("extensionsRequired") {
        problems.push(format!(
            "extensions in use {names:?} (required {required:?}), export lists {:?} (required {:?})",
            listed("extensionsUsed"),
            listed("extensionsRequired")
        ));
    }
    let mut store = first;
    for name in &names {
        let mut tx = store.begin("Remove Extension");
        let changed = remove_extension(&mut tx, name).unwrap();
        tx.commit();
        if !changed {
            problems.push(format!("removing {name} changed nothing"));
            continue;
        }
        let bytes = export_glb(&store);
        let text = String::from_utf8_lossy(
            &bytes[20..20 + u32::from_le_bytes(bytes[12..16].try_into().unwrap()) as usize],
        )
        .into_owned();
        if text.contains(&format!("\"{name}\"")) {
            problems.push(format!("removing {name} left it in the file"));
        }
        if extensions_in_use(&store).iter().any(|u| &u.name == name) {
            problems.push(format!("removing {name} left it in use"));
        }
        let file = directory.join(format!("removed-{name}.glb"));
        std::fs::write(&file, &bytes).unwrap();
        let report = validate(&file);
        if report.errors > 0 {
            problems.push(format!(
                "without {name}: {} errors: {}",
                report.errors,
                describe(&report)
            ));
        }
        if let Err(error) = load(&file) {
            problems.push(format!("without {name}, re-import: {error}"));
        }
        store.undo();
        if export_glb(&store) != glb {
            problems.push(format!(
                "undoing the removal of {name} doesn't give back the document"
            ));
        }
    }

    // Removing unused objects: still valid, re-opens, and undoes byte-identically.
    let mut tx = store.begin("Remove Unused");
    let removed = remove_unused(&mut tx).unwrap();
    tx.commit();
    if removed.is_empty() {
        let left = unused_reported(&glb_report);
        if !left.is_empty() {
            problems.push(format!(
                "nothing unused was found, but the validator reports {left:?}"
            ));
        }
    } else {
        let bytes = export_glb(&store);
        let file = directory.join("removed-unused.glb");
        std::fs::write(&file, &bytes).unwrap();
        let report = validate(&file);
        if report.errors > 0 {
            problems.push(format!(
                "without unused objects ({removed:?}): {} errors: {}",
                report.errors,
                describe(&report)
            ));
        }
        let left = unused_reported(&report);
        if !left.is_empty() {
            problems.push(format!(
                "removing unused objects ({removed:?}) left {left:?}"
            ));
        }
        match load(&file) {
            Ok(mut again) => {
                let mut tx = again.begin("Remove Unused");
                let more = remove_unused(&mut tx).unwrap();
                tx.commit();
                if !more.is_empty() {
                    problems.push(format!("removing unused objects twice removed {more:?}"));
                }
            }
            Err(error) => problems.push(format!("without unused objects, re-import: {error}")),
        }
        store.undo();
        if export_glb(&store) != glb {
            problems.push(
                "undoing the removal of unused objects doesn't give back the document".into(),
            );
        }
        println!("unused  {removed:?}");
    }
    let first = store;

    // Compressed .glb files.
    let mut compressed_warnings = BTreeSet::new();
    let compressed = |compression| ExportOptions {
        compression,
        ..Default::default()
    };
    for (label, options) in [
        (
            "meshopt",
            compressed(Compression::Meshopt { quantization: None }),
        ),
        (
            "meshopt-quantized",
            compressed(Compression::Meshopt {
                quantization: Some(Quantization::default()),
            }),
        ),
        (
            "draco",
            compressed(Compression::Draco {
                quantization: Quantization::default(),
            }),
        ),
        (
            "tangents",
            ExportOptions {
                tangents: true,
                ..Default::default()
            },
        ),
        (
            "ktx2",
            ExportOptions {
                textures: TextureCompression::Ktx2 {
                    mode: Ktx2Mode::Automatic,
                    fallback: false,
                },
                ..Default::default()
            },
        ),
    ] {
        let bytes = export_glb_with(&first, &options);
        let file = directory.join(format!("exported-{label}.glb"));
        std::fs::write(&file, &bytes).unwrap();
        let report = validate(&file);
        if report.errors > 0 {
            problems.push(format!(
                "{label} export: {} errors: {}",
                report.errors,
                describe(&report)
            ));
        }
        compressed_warnings.extend(warning_codes(&report));
        match load(&file) {
            Ok(reopened) => {
                let lossless = !options.compression.is_lossy()
                    && options.textures == TextureCompression::Keep
                    && !options.tangents;
                if lossless && export_glb(&reopened) != glb {
                    problems.push(format!("{label} re-import doesn't give back the document"));
                }
            }
            Err(error) => problems.push(format!("{label} re-import: {error}")),
        }
    }

    let added = &(&(&warning_codes(&gltf_report) | &warning_codes(&glb_report))
        | &compressed_warnings)
        - &warning_codes(&original);
    (problems, added)
}

#[test]
#[ignore = "needs scripts/fetch-gltf-samples.py and npm install --prefix tools/gltf-validator"]
fn sample_models_round_trip_and_validate() {
    let samples = manifest_dir().join("tests/samples");
    let manifest = std::fs::read(samples.join("manifest.json"))
        .expect("no samples: run python3 scripts/fetch-gltf-samples.py");
    assert!(
        validator().join("node_modules/gltf-validator").exists(),
        "no validator: run npm install --prefix tools/gltf-validator"
    );
    let manifest: Vec<Sample> = serde_json::from_slice(&manifest).unwrap();
    let out = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("conformance");
    let _ = std::fs::remove_dir_all(&out);

    let mut failures = HashMap::new();
    let mut added_warnings = Vec::new();
    for sample in &manifest {
        let (problems, added) = check(sample, &samples, &out);
        let status = if problems.is_empty() { "ok" } else { "FAILED" };
        println!("{status:>6}  {}", sample.name);
        if !added.is_empty() {
            added_warnings.push(format!(
                "{}: {}",
                sample.name,
                added.into_iter().collect::<Vec<_>>().join(", ")
            ));
        }
        if !problems.is_empty() {
            failures.insert(sample.name.clone(), problems);
        }
    }
    for line in &added_warnings {
        println!("new warnings  {line}");
    }
    let mut report: Vec<_> = failures
        .iter()
        .map(|(name, problems)| format!("{name}:\n  {}", problems.join("\n  ")))
        .collect();
    report.sort();
    assert!(
        failures.is_empty(),
        "{} of {} models failed:\n{}",
        failures.len(),
        manifest.len(),
        report.join("\n")
    );
}
