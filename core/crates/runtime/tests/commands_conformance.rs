//! Editing commands run on every Khronos sample model: the saved result must still validate
//! with no errors. Generating UVs and removing attributes (ADR-0040), duplicating (ADR-0041),
//! copying and pasting (ADR-0042).
//!
//! ```sh
//! cargo test --release -p mishmesh-runtime --test runtime commands_conformance:: -- --ignored --nocapture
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

/// The world-space extent, centroid and count of every mesh vertex: what the scene looks like,
/// cheaply.
fn world_extent(document: &Document) -> (glam::Vec3, glam::Vec3, glam::Vec3, usize) {
    let read = document.store();
    let world = |node| {
        let mut matrix = glam::Mat4::IDENTITY;
        let mut at = Some(node);
        while let Some(n) = at {
            let row: doc::Node = read.get_row(n).unwrap();
            matrix = glam::Mat4::from_scale_rotation_translation(
                glam::Vec3::from(row.scale),
                glam::Quat::from_array(row.rotation),
                glam::Vec3::from(row.translation),
            ) * matrix;
            at = row.parent;
        }
        matrix
    };
    let (mut min, mut max, mut sum, mut count) = (
        glam::Vec3::splat(f32::MAX),
        glam::Vec3::splat(f32::MIN),
        glam::Vec3::ZERO,
        0,
    );
    for node in read.rows::<doc::Node>() {
        let Some(mesh) = *read.get(doc::Node::MESH, node).unwrap() else {
            continue;
        };
        let matrix = world(node);
        for p in read.rows_by_ordered(doc::Primitive::MESH, mesh, doc::Primitive::ORDER) {
            let row: doc::Primitive = read.get_row(p).unwrap();
            let Some((_, data)) = row.attributes.iter().find(|(n, _)| n == "POSITION") else {
                continue;
            };
            for i in 0..data.count() {
                let v = matrix.transform_point3(glam::Vec3::new(
                    data.values.get(i * 3) as f32,
                    data.values.get(i * 3 + 1) as f32,
                    data.values.get(i * 3 + 2) as f32,
                ));
                (min, max, sum, count) = (min.min(v), max.max(v), sum + v, count + 1);
            }
        }
    }
    (min, max, sum / count.max(1) as f32, count)
}

/// Node transforms (ADR-0045): every node stored as a matrix, then All Transforms applied to
/// every node that can take it, parents first. The scene must look as it did.
fn apply_transforms(document: &mut Document) -> Vec<String> {
    let before = world_extent(document);
    let nodes: Vec<_> = document.store().rows::<doc::Node>().collect();
    for &node in &nodes {
        if let Err(e) = document.run(
            "table.set",
            &json!({"table": "Node", "row": mishmesh_runtime::pack(node), "column": "transform_storage", "value": "Matrix"}),
        ) {
            return vec![format!("storing as a matrix: {e}")];
        }
    }
    let depth = |document: &Document, node| {
        let read = document.store();
        let mut depth = 0;
        let mut at = *read.get(doc::Node::PARENT, node).unwrap();
        while let Some(p) = at {
            depth += 1;
            at = *read.get(doc::Node::PARENT, p).unwrap();
        }
        depth
    };
    let mut ordered = nodes.clone();
    ordered.sort_by_key(|&n| depth(document, n));
    for node in ordered {
        document.select(&[node], SelectMode::Replace);
        // Refusals (skins, cameras, animation, shear) leave the node as it was.
        let _ = document.run("node.apply_all_transforms", &json!({}));
    }
    let after = world_extent(document);
    let size = (before.1 - before.0).abs().max_element().max(1.0);
    let close = |a: glam::Vec3, b: glam::Vec3| a.abs_diff_eq(b, 1e-3 * size);
    if before.3 != after.3
        || !close(before.0, after.0)
        || !close(before.1, after.1)
        || !close(before.2, after.2)
    {
        return vec![format!("the scene moved: {before:?} became {after:?}")];
    }
    Vec::new()
}

/// Cameras from a perspective and an orthographic view of the scene, Add → Camera, and every
/// camera the file has aligned to the view (ADR-0046).
fn make_cameras(document: &mut Document) -> Vec<String> {
    let (min, max, ..) = world_extent(document);
    let centre = (min + max) * 0.5;
    let size = (max - min).length().max(1.0);
    let eye = centre + glam::Vec3::new(1.0, 0.7, 1.2).normalize() * size * 1.5;
    let perspective = mishmesh_runtime::cameras::view_pose(
        eye,
        centre - eye,
        glam::Vec3::Y,
        doc::Projection::Perspective {
            aspect_ratio: Some(16.0 / 9.0),
            yfov: 0.8,
            zfar: None,
            znear: size * 0.001,
        },
    );
    let orthographic = mishmesh_runtime::cameras::view_pose(
        eye,
        centre - eye,
        glam::Vec3::Y,
        doc::Projection::Orthographic {
            xmag: size,
            ymag: size * 0.6,
            zfar: size * 4.0,
            znear: 0.0,
        },
    );
    let existing: Vec<_> = {
        let read = document.store();
        read.rows::<doc::Node>()
            .filter(|&n| read.get(doc::Node::CAMERA, n).unwrap().is_some())
            .collect()
    };
    for view in [perspective, orthographic] {
        document.set_view(Some(view));
        if let Err(e) = document.run("camera.add_from_view", &json!({})) {
            return vec![format!("camera from view: {e}")];
        }
    }
    document.set_placement(centre.to_array());
    if let Err(e) = document.run("camera.add", &json!({})) {
        return vec![format!("adding a camera: {e}")];
    }
    document.set_view(Some(perspective));
    for node in existing {
        document.select(&[node], SelectMode::Replace);
        if let Err(e) = document.run("camera.align_to_view", &json!({})) {
            let e = e.to_string();
            if !e.contains("animated") && !e.contains("shear") {
                return vec![format!("aligning a camera: {e}")];
            }
        }
    }
    let read = document.store();
    let cameras = read
        .rows::<doc::Node>()
        .filter(|&n| read.get(doc::Node::CAMERA, n).unwrap().is_some())
        .count();
    if cameras < 3 {
        return vec![format!("only {cameras} camera nodes")];
    }
    Vec::new()
}

/// Every animation cleaned of redundant keys, then, where the scene has a skin, its first
/// animation retargeted onto a copy of the scene (ADR-0047).
fn clean_and_retarget(document: &mut Document) -> Vec<String> {
    use mishmesh_runtime::anim::Playback;
    let show = |document: &mut Document, animation| {
        document.with_transaction("Show", |tx| {
            let row = tx.rows::<Playback>().next();
            let row = row.unwrap_or_else(|| tx.insert_row(Playback::default()));
            tx.set(Playback::ANIMATION, row, Some(animation)).unwrap();
        });
    };
    let animations: Vec<_> = document.store().rows::<doc::Animation>().collect();
    for &animation in &animations {
        show(document, animation);
        if let Err(e) = document.run("anim.clean_keys", &json!({})) {
            return vec![format!("cleaning keys: {e}")];
        }
    }
    let skinned = {
        let read = document.store();
        read.rows::<doc::Node>()
            .any(|n| read.get(doc::Node::SKIN, n).unwrap().is_some())
    };
    let Some(&first) = animations.first() else {
        return Vec::new();
    };
    if !skinned {
        return Vec::new();
    }
    let originals: Vec<_> = document.store().rows::<doc::Node>().collect();
    let data = mishmesh_gltf::base64_encode(&document.export_glb());
    if let Err(e) = document.run("import.model", &json!({"data": data})) {
        return vec![format!("importing a copy: {e}")];
    }
    // The copy's channels joined the animations: only the originals move.
    let copy_skinned = document.with_transaction("Set up", |tx| {
        let channels: Vec<_> = tx
            .rows::<doc::AnimationChannel>()
            .filter(|&c| {
                tx.get(doc::AnimationChannel::TARGET_NODE, c)
                    .unwrap()
                    .is_some_and(|n| !originals.contains(&n))
            })
            .collect();
        for c in channels {
            tx.delete(c).unwrap();
        }
        tx.rows::<doc::Node>()
            .find(|&n| !originals.contains(&n) && tx.get(doc::Node::SKIN, n).unwrap().is_some())
    });
    let Some(copy_skinned) = copy_skinned else {
        return vec!["the copy has no skin".into()];
    };
    if !document.store().contains(first) {
        return Vec::new();
    }
    show(document, first);
    document.select(&[copy_skinned], SelectMode::Replace);
    match document.run("anim.retarget", &json!({})) {
        Ok(()) => Vec::new(),
        // A skin the animation doesn't move.
        Err(e) if e.to_string().contains("no joint") => Vec::new(),
        Err(e) => vec![format!("retargeting: {e}")],
    }
}

/// The first node with a mesh, exported alone through Export's "Selected nodes only"
/// (ADR-0048), becomes the document that's checked.
fn export_selection(document: &mut Document) -> Vec<String> {
    let node = {
        let read = document.store();
        read.rows::<doc::Node>()
            .find(|&n| read.get(doc::Node::MESH, n).unwrap().is_some())
    };
    let Some(node) = node else {
        return Vec::new();
    };
    document.select(&[node], SelectMode::Replace);
    let path = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("selection.glb");
    if let Err(e) = mishmesh_runtime::files::export_selection(document, &path, &Default::default())
    {
        return vec![format!("exporting the selection: {e}")];
    }
    match mishmesh_runtime::files::open(&path) {
        Ok(exported) => *document = exported,
        Err(e) => return vec![format!("reopening the selection: {e}")],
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
fn sample_models_validate_after_applying_transforms() {
    run_all("transforms", apply_transforms);
}

#[test]
#[ignore = "needs scripts/fetch-gltf-samples.py and npm install --prefix tools/gltf-validator"]
fn sample_models_validate_after_making_cameras() {
    run_all("cameras", make_cameras);
}

#[test]
#[ignore = "needs scripts/fetch-gltf-samples.py and npm install --prefix tools/gltf-validator"]
fn sample_models_validate_after_cleaning_and_retargeting() {
    run_all("animation", clean_and_retarget);
}

#[test]
#[ignore = "needs scripts/fetch-gltf-samples.py and npm install --prefix tools/gltf-validator"]
fn sample_models_validate_after_exporting_the_selection() {
    run_all("selection", export_selection);
}

#[test]
#[ignore = "needs scripts/fetch-gltf-samples.py and npm install --prefix tools/gltf-validator"]
fn sample_models_validate_after_generating_and_removing() {
    run_all("attributes", generate_and_remove);
}
