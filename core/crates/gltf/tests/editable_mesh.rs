//! Native save: polygon forms travel in the `MISHMESH_editable_mesh` mesh extension.

use std::sync::Arc;

use mishmesh_document as doc;
use mishmesh_gltf::{EDITABLE_MESH, export_glb, export_gltf_embedded, import, json};
use mishmesh_mesh::polygon::{SelectDomain, SelectOp};
use mishmesh_mesh::primitive::{AttributeData, ElementKind, Encoding, PrimitiveMode, Values};
use mishmesh_store::{Handle, OrderKey, Read, Store};

fn data(kind: ElementKind, values: Values) -> Arc<AttributeData> {
    Arc::new(AttributeData {
        encoding: Encoding {
            kind,
            ..Encoding::default()
        },
        values,
    })
}

/// A 2×2 grid of quads (as triangles) on a node, promoted, then edited: two faces dissolved
/// into a hexagon, an edge marked sharp and a loose edge added.
fn edited() -> (Store, Handle<doc::Mesh>) {
    let mut store = Store::new();
    doc::register(&mut store);
    let mut tx = store.begin("Build");
    tx.insert_row(doc::Asset::default());
    let material = tx.insert_row(doc::Material {
        name: Some("Paint".into()),
        ..Default::default()
    });
    let mesh = tx.insert_row(doc::Mesh::default());
    let (mut positions, mut uvs, mut indices) = (Vec::new(), Vec::new(), Vec::new());
    for z in 0..3 {
        for x in 0..3 {
            positions.extend([x as f32, 0.0, z as f32]);
            uvs.extend([x as f32 / 2.0, z as f32 / 2.0]);
        }
    }
    for z in 0..2u32 {
        for x in 0..2u32 {
            let i = z * 3 + x;
            indices.extend([i, i + 3, i + 4, i, i + 4, i + 1]);
        }
    }
    tx.insert_row(doc::Primitive {
        mesh: Some(mesh),
        order: OrderKey::first(),
        mode: PrimitiveMode::Triangles,
        material: Some(material),
        attributes: Arc::new(vec![
            (
                "NORMAL".into(),
                data(ElementKind::Vec3, Values::F32([0.0, 1.0, 0.0].repeat(9))),
            ),
            (
                "POSITION".into(),
                data(ElementKind::Vec3, Values::F32(positions)),
            ),
            (
                "TEXCOORD_0".into(),
                data(ElementKind::Vec2, Values::F32(uvs)),
            ),
        ]),
        indices: Some(data(ElementKind::Scalar, Values::U32(indices))),
        ..Default::default()
    });
    let node = tx.insert_row(doc::Node {
        name: Some("Grid".into()),
        mesh: Some(mesh),
        ..Default::default()
    });
    let scene = tx.insert_row(doc::Scene::default());
    tx.insert_row(doc::SceneRoot {
        scene: Some(scene),
        node: Some(node),
        order: OrderKey::first(),
    });
    assert!(doc::promote_mesh(&mut tx, mesh).unwrap());
    let mut editable = (*tx
        .get(doc::Mesh::POLYGONS, mesh)
        .unwrap()
        .clone()
        .unwrap()
        .0)
        .clone();
    let form = &mut editable.form;
    let two: Vec<u32> = form.faces().take(2).collect();
    form.select(SelectDomain::Face, &two, SelectOp::Replace);
    form.dissolve_selected(SelectDomain::Face).unwrap();
    form.select_all(false);
    let edge = form.edges().next().unwrap();
    form.set_sharp(edge, true);
    let far = form.add_point([5.0, 5.0, 5.0]);
    let near = form.points().next().unwrap();
    form.ensure_edge(far, near);
    tx.set(
        doc::Mesh::POLYGONS,
        mesh,
        Some(doc::Polygons(Arc::new(editable))),
    )
    .unwrap();
    doc::derive_mesh(&mut tx, mesh).unwrap();
    tx.commit();
    (store, mesh)
}

fn load(bytes: &[u8]) -> Store {
    let mut store = Store::new();
    import(bytes, &mut |uri| Err(format!("no file {uri}")), &mut store).unwrap();
    store
}

fn polygons(store: &Store) -> Option<Arc<doc::EditableMesh>> {
    let mesh = store.rows::<doc::Mesh>().next().unwrap();
    Some(
        store
            .get(doc::Mesh::POLYGONS, mesh)
            .unwrap()
            .as_ref()?
            .0
            .clone(),
    )
}

#[test]
fn saving_and_opening_keeps_the_polygon_form() {
    let (store, mesh) = edited();
    let saved = polygons(&store).unwrap();
    assert!(saved.form.faces().any(|f| saved.form.face_len(f) == 6));

    let bytes = export_glb(&store);
    let opened = load(&bytes);
    let editable = polygons(&opened).expect("the polygon form came back");
    assert_eq!(editable.form.to_flat(), saved.form.to_flat());
    // The slot still means the same material.
    let material = editable.slots[0].material.unwrap();
    assert_eq!(
        opened
            .get(doc::Material::NAME, material)
            .unwrap()
            .as_deref(),
        Some("Paint")
    );
    // The extension isn't also kept as unknown data on the mesh.
    let mesh_row = opened.rows::<doc::Mesh>().next().unwrap();
    assert!(
        opened
            .get(doc::Mesh::EXTENSIONS, mesh_row)
            .unwrap()
            .is_none()
    );
    // Saving again gives the same file.
    assert_eq!(export_glb(&opened), bytes);
    let _ = mesh;

    // Listed as used, not required, so any viewer can open the file.
    let root: json::Root = serde_json::from_str(&export_gltf_embedded(&store)).unwrap();
    assert_eq!(root.extensions_used, [EDITABLE_MESH]);
    assert!(root.extensions_required.is_empty());
    let extension = &root.meshes[0].extensions.as_ref().unwrap()[EDITABLE_MESH];
    for key in [
        "points",
        "faces",
        "corners",
        "sharpEdges",
        "looseEdges",
        "slots",
    ] {
        assert!(extension.get(key).is_some(), "{key}");
    }
}

#[test]
fn files_changed_by_other_tools_open_without_a_stale_polygon_form() {
    let (store, _) = edited();
    let text = export_gltf_embedded(&store);

    // Another tool took the material off the primitive but kept the extension.
    let mut root: json::Root = serde_json::from_str(&text).unwrap();
    root.meshes[0].primitives[0].material = None;
    let opened = load(serde_json::to_string(&root).unwrap().as_bytes());
    assert!(polygons(&opened).is_none());
    // Saving that drops the extension, and its listing.
    let again: json::Root = serde_json::from_str(&export_gltf_embedded(&opened)).unwrap();
    assert!(again.extensions_used.is_empty());
    assert!(again.meshes[0].extensions.is_none());

    // A malformed extension is ignored the same way.
    let mut root: json::Root = serde_json::from_str(&text).unwrap();
    root.meshes[0]
        .extensions
        .as_mut()
        .unwrap()
        .insert(EDITABLE_MESH.into(), serde_json::json!({ "points": 5 }));
    let opened = load(serde_json::to_string(&root).unwrap().as_bytes());
    assert!(polygons(&opened).is_none());
}

/// Every mesh of the Khronos sample models, promoted, saved and opened again: each polygon form
/// comes back as it was. Needs the samples (`python3 scripts/fetch-gltf-samples.py`):
///
/// ```sh
/// cargo test -p mishmesh-gltf --test gltf editable_mesh:: -- --ignored --nocapture
/// ```
#[test]
#[ignore = "needs the glTF samples"]
fn sample_meshes_survive_native_save() {
    let samples = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/samples");
    let mut files: Vec<std::path::PathBuf> = std::fs::read_dir(&samples)
        .expect("samples fetched")
        .filter_map(|entry| {
            let dir = entry.ok()?.path();
            std::fs::read_dir(&dir).ok()?.find_map(|f| {
                let f = f.ok()?.path();
                (f.extension()? == "glb").then_some(f)
            })
        })
        .collect();
    files.sort();
    assert!(!files.is_empty());
    let mut checked = 0;
    for file in files {
        let mut store = Store::new();
        doc::register(&mut store);
        let dir = file.parent().unwrap().to_owned();
        let bytes = std::fs::read(&file).unwrap();
        if import(
            &bytes,
            &mut |uri| std::fs::read(dir.join(uri)).map_err(|e| e.to_string()),
            &mut store,
        )
        .is_err()
        {
            continue;
        }
        let meshes: Vec<Handle<doc::Mesh>> = store.rows::<doc::Mesh>().collect();
        let mut tx = store.begin("Promote");
        for &mesh in &meshes {
            doc::promote_mesh(&mut tx, mesh).unwrap();
        }
        tx.commit();
        let forms: Vec<Option<_>> = meshes
            .iter()
            .map(|&m| {
                store
                    .get(doc::Mesh::POLYGONS, m)
                    .unwrap()
                    .as_ref()
                    .map(|p| p.0.form.to_flat())
            })
            .collect();

        let saved = export_glb(&store);
        let mut reopened = Store::new();
        doc::register(&mut reopened);
        import(
            &saved,
            &mut |uri| Err(format!("no file {uri}")),
            &mut reopened,
        )
        .unwrap();
        // Meshes left without primitives aren't written, so match by order among the rest.
        let back: Vec<Option<_>> = reopened
            .rows::<doc::Mesh>()
            .map(|m| {
                reopened
                    .get(doc::Mesh::POLYGONS, m)
                    .unwrap()
                    .as_ref()
                    .map(|p| p.0.form.to_flat())
            })
            .collect();
        let written: Vec<Option<_>> = meshes
            .iter()
            .zip(forms)
            .filter(|&(&m, _)| {
                !store
                    .rows_by_ordered(doc::Primitive::MESH, m, doc::Primitive::ORDER)
                    .is_empty()
            })
            .map(|(_, f)| f)
            .collect();
        assert_eq!(back.len(), written.len(), "{}", file.display());
        for (i, (got, want)) in back.iter().zip(&written).enumerate() {
            assert!(got == want, "{} mesh {i}", file.display());
            checked += usize::from(want.is_some());
        }
    }
    println!("{checked} polygon forms saved and opened again");
    assert!(checked > 100);
}
