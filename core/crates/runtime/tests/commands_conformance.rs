//! Editing commands run on every Khronos sample model: the saved result must still validate
//! with no errors. Generating UVs and removing attributes (ADR-0040), duplicating (ADR-0041),
//! copying and pasting (ADR-0042).
//!
//! ```sh
//! cargo test --release -p mishmesh-runtime --test commands_conformance -- --ignored --nocapture
//! ```

use std::path::{Path, PathBuf};
use std::process::Command;

use mishmesh_document as doc;
use mishmesh_runtime::{Document, SelectMode, pack};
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

/// Opens `file`, runs `edit` on it, saves it to `out` and validates it; returns the problems.
fn check(file: &Path, out: &Path, edit: impl Fn(&mut Document) -> Vec<String>) -> Vec<String> {
    let bytes = std::fs::read(file).unwrap();
    let directory = file.parent().unwrap().to_owned();
    let mut resolve =
        |uri: &str| std::fs::read(directory.join(percent_decode(uri))).map_err(|e| e.to_string());
    let Ok(mut document) = Document::open(&bytes, &mut resolve) else {
        return Vec::new();
    };
    let mut problems = edit(&mut document);
    std::fs::create_dir_all(out).unwrap();
    let saved = out.join(format!(
        "{}.glb",
        file.file_stem().unwrap().to_string_lossy()
    ));
    std::fs::write(&saved, document.export_glb()).unwrap();
    problems.extend(errors(&saved));
    problems
}

/// Generates a new UV set on every mesh with faces, then removes every attribute each mesh's
/// first primitive has that the command allows, last name first.
fn generate_and_remove(document: &mut Document) -> Vec<String> {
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
    problems
}

/// Duplicates every node in the scenes (the roots, with their subtrees), then the copies again
/// linked.
fn duplicate(document: &mut Document) -> Vec<String> {
    let read = document.store();
    let roots: Vec<_> = read
        .rows::<doc::SceneRoot>()
        .filter_map(|r| *read.get(doc::SceneRoot::NODE, r).unwrap())
        .collect();
    if roots.is_empty() {
        return Vec::new();
    }
    let mut problems = Vec::new();
    document.select(&roots, SelectMode::Replace);
    for command in ["node.duplicate", "node.duplicate_linked"] {
        if let Err(e) = document.run(command, &json!({})) {
            problems.push(format!("{command}: {e}"));
        }
    }
    problems
}

/// Copies every node in the scenes, pastes them into the same document and into a new one, then
/// pastes that new one's whole scene back: the result is the document with three copies.
fn copy_and_paste(document: &mut Document) -> Vec<String> {
    let read = document.store();
    let roots: Vec<_> = read
        .rows::<doc::SceneRoot>()
        .filter_map(|r| *read.get(doc::SceneRoot::NODE, r).unwrap())
        .collect();
    if roots.is_empty() {
        return Vec::new();
    }
    let mut problems = Vec::new();
    document.select(&roots, SelectMode::Replace);
    let Some(package) = mishmesh_runtime::clipboard::package_nodes(document.store(), &roots) else {
        return vec!["nothing was copied".into()];
    };
    let data = json!({"data": mishmesh_gltf::base64_encode(&package)});
    if let Err(e) = document.run("node.paste", &data) {
        problems.push(format!("pasting here: {e}"));
    }
    let mut other = Document::new();
    if let Err(e) = other.run("node.paste", &data) {
        problems.push(format!("pasting into a new document: {e}"));
    }
    let back = json!({"data": mishmesh_gltf::base64_encode(&other.export_glb())});
    if let Err(e) = document.run("node.paste", &back) {
        problems.push(format!("pasting the new document back: {e}"));
    }
    problems
}

/// File → Import (ADR-0043): BoxTextured's model and materials into the sample, then the sample's
/// own, as a document already holding it would.
fn import(document: &mut Document) -> Vec<String> {
    let mut problems = Vec::new();
    let box_textured =
        std::fs::read(root().join("crates/gltf/tests/samples/BoxTextured/BoxTextured.glb"))
            .unwrap();
    let own = document.export_glb();
    // A file without nodes or materials is refused; that's no problem.
    let (nodes, materials) = (
        document.store().count::<doc::SceneRoot>() > 0,
        document.store().count::<doc::Material>() > 0,
    );
    for (what, bytes, has_nodes, has_materials) in [
        ("BoxTextured", &box_textured, true, true),
        ("itself", &own, nodes, materials),
    ] {
        let data = json!({"data": mishmesh_gltf::base64_encode(bytes)});
        if let Err(e) = document.run("import.model", &data)
            && has_nodes
        {
            problems.push(format!("importing {what}'s model: {e}"));
        }
        if let Err(e) = document.run("import.materials", &data)
            && has_materials
        {
            problems.push(format!("importing {what}'s materials: {e}"));
        }
    }
    problems
}

/// Restructuring meshes (ADR-0044): joins the meshed nodes, joins equal primitives, separates
/// them again, and replaces one material with another. A refusal (skins or morph
/// targets that differ, nothing to separate or join) leaves the document as it was.
fn restructure(document: &mut Document) -> Vec<String> {
    let meshed = |document: &Document| -> Vec<_> {
        let read = document.store();
        read.rows::<doc::Node>()
            .filter(|&n| read.get(doc::Node::MESH, n).unwrap().is_some())
            .collect()
    };
    let nodes = meshed(document);
    if nodes.len() > 1 {
        document.select(&nodes, SelectMode::Replace);
        let _ = document.run("node.join", &json!({}));
    }
    let nodes = meshed(document);
    if !nodes.is_empty() {
        document.select(&nodes, SelectMode::Replace);
        let _ = document.run("mesh.join_primitives", &json!({}));
        let nodes = meshed(document);
        document.select(&nodes, SelectMode::Replace);
        let _ = document.run("node.separate", &json!({}));
    }
    let materials: Vec<_> = document.store().rows::<doc::Material>().take(2).collect();
    if let [from, to] = materials[..]
        && let Err(e) = document.run(
            "material.replace",
            &json!({"from": mishmesh_runtime::pack(from), "to": mishmesh_runtime::pack(to)}),
        )
    {
        return vec![format!("replacing a material: {e}")];
    }
    Vec::new()
}

fn run_all(folder: &str, edit: fn(&mut Document) -> Vec<String>) {
    let samples = root().join("crates/gltf/tests/samples");
    let manifest: Vec<Value> = serde_json::from_slice(
        &std::fs::read(samples.join("manifest.json")).expect("run scripts/fetch-gltf-samples.py"),
    )
    .unwrap();
    let out = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(folder);
    let _ = std::fs::remove_dir_all(&out);
    let mut failures = Vec::new();
    for sample in &manifest {
        let name = sample["name"].as_str().unwrap();
        let problems = check(&samples.join(sample["file"].as_str().unwrap()), &out, edit);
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

#[test]
#[ignore = "needs scripts/fetch-gltf-samples.py and npm install --prefix tools/gltf-validator"]
fn sample_models_validate_after_duplicating() {
    run_all("duplicate", duplicate);
}

#[test]
#[ignore = "needs scripts/fetch-gltf-samples.py and npm install --prefix tools/gltf-validator"]
fn sample_models_validate_after_copying_and_pasting() {
    run_all("clipboard", copy_and_paste);
}

#[test]
#[ignore = "needs scripts/fetch-gltf-samples.py and npm install --prefix tools/gltf-validator"]
fn sample_models_validate_after_importing() {
    run_all("import", import);
}

#[test]
#[ignore = "needs scripts/fetch-gltf-samples.py and npm install --prefix tools/gltf-validator"]
fn sample_models_validate_after_restructuring() {
    run_all("restructure", restructure);
}

#[test]
#[ignore = "needs scripts/fetch-gltf-samples.py and npm install --prefix tools/gltf-validator"]
fn sample_models_validate_after_generating_and_removing() {
    run_all("attributes", generate_and_remove);
}
