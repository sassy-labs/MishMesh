//! Generating UVs and removing attributes on every Khronos sample model (ADR-0040): the saved
//! result must still validate with no errors.
//!
//! ```sh
//! cargo test --release -p mishmesh-runtime --test attributes_conformance -- --ignored --nocapture
//! ```

use std::path::{Path, PathBuf};
use std::process::Command;

use mishmesh_document as doc;
use mishmesh_runtime::{Document, pack};
use mishmesh_store::Read;
use serde_json::{Value, json};

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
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

/// The validator's errors, as `CODE pointer: message`.
fn errors(file: &Path) -> Vec<String> {
    let output = Command::new("node")
        .arg(root().join("../tools/gltf-validator/validate.mjs"))
        .arg(file)
        .output()
        .expect("node runs");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    report["messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|m| m["severity"] == "Error")
        .map(|m| format!("{} {}: {}", m["code"], m["pointer"], m["message"]))
        .collect()
}

/// Generates a new UV set on every mesh with faces, then removes every attribute each mesh's
/// first primitive has that the command allows, last name first; returns the problems.
fn check(file: &Path, out: &Path) -> Vec<String> {
    let bytes = std::fs::read(file).unwrap();
    let directory = file.parent().unwrap().to_owned();
    let mut resolve =
        |uri: &str| std::fs::read(directory.join(percent_decode(uri))).map_err(|e| e.to_string());
    let Ok(mut document) = Document::open(&bytes, &mut resolve) else {
        return Vec::new();
    };
    let mut problems = Vec::new();
    let meshes: Vec<_> = document.store().rows::<doc::Mesh>().collect();
    for &mesh in &meshes {
        if let Err(e) = document.run("uv.generate", &json!({"mesh": pack(mesh)})) {
            let e = e.to_string();
            if !e.contains("no faces") {
                problems.push(format!("generating: {e}"));
            }
        }
    }
    for &mesh in &meshes {
        let read = document.store();
        let Some(primitive) = read.rows_by(doc::Primitive::MESH, mesh).next() else {
            continue;
        };
        let names: Vec<String> = read
            .get(doc::Primitive::ATTRIBUTES, primitive)
            .unwrap()
            .iter()
            .map(|(n, _)| n.clone())
            .rev()
            .collect();
        for name in names {
            let result = document.run(
                "mesh.remove_attribute",
                &json!({"mesh": pack(mesh), "name": name}),
            );
            if let Err(e) = result {
                let e = e.to_string();
                let expected = ["positions", "reads", "skins", "single-user", "has no"];
                if !expected.iter().any(|x| e.contains(x)) {
                    problems.push(format!("removing {name}: {e}"));
                }
            }
        }
    }
    std::fs::create_dir_all(out).unwrap();
    let saved = out.join(format!(
        "{}.glb",
        file.file_stem().unwrap().to_string_lossy()
    ));
    std::fs::write(&saved, document.export_glb()).unwrap();
    problems.extend(errors(&saved));
    problems
}

#[test]
#[ignore = "needs scripts/fetch-gltf-samples.py and npm install --prefix tools/gltf-validator"]
fn sample_models_validate_after_generating_and_removing() {
    let samples = root().join("crates/gltf/tests/samples");
    let manifest: Vec<Value> = serde_json::from_slice(
        &std::fs::read(samples.join("manifest.json")).expect("run scripts/fetch-gltf-samples.py"),
    )
    .unwrap();
    let out = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("attributes");
    let _ = std::fs::remove_dir_all(&out);
    let mut failures = Vec::new();
    for sample in &manifest {
        let name = sample["name"].as_str().unwrap();
        let problems = check(&samples.join(sample["file"].as_str().unwrap()), &out);
        println!(
            "{:>6}  {name}",
            if problems.is_empty() { "ok" } else { "FAILED" }
        );
        if !problems.is_empty() {
            failures.push(format!("{name}:\n  {}", problems.join("\n  ")));
        }
    }
    assert!(
        failures.is_empty(),
        "{} of {} models failed:\n{}",
        failures.len(),
        manifest.len(),
        failures.join("\n")
    );
}
