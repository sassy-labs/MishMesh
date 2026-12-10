//! Promoting every mesh of the Khronos sample models to the polygon form and deriving it back
//! gives the same triangles: positions, every attribute and morph target delta at every corner.
//! Only what promotion documents as dropped may differ: tangents and degenerate triangles.
//!
//! Needs the samples (`python3 scripts/fetch-gltf-samples.py`), so it's ignored by default:
//!
//! ```sh
//! cargo test -p mishmesh-gltf --test gltf polygon_form:: -- --ignored --nocapture
//! ```

use std::path::PathBuf;

use mishmesh_document as doc;
use mishmesh_gltf::import;
use mishmesh_mesh::polygon::{PromoteInput, derive, promote};
use mishmesh_mesh::primitive::{AttributeData, Attributes, PrimitiveMode};
use mishmesh_store::{Read, Store};

/// Expands any triangle mode to vertex index triples.
fn triangles(
    mode: PrimitiveMode,
    indices: Option<&AttributeData>,
    count: usize,
) -> Vec<[usize; 3]> {
    let source: Vec<usize> = match indices {
        Some(i) => (0..i.values.len())
            .map(|k| i.values.get(k) as usize)
            .collect(),
        None => (0..count).collect(),
    };
    let n = source.len();
    match mode {
        PrimitiveMode::Triangles => source.chunks_exact(3).map(|t| [t[0], t[1], t[2]]).collect(),
        PrimitiveMode::TriangleStrip => (0..n.saturating_sub(2))
            .map(|i| {
                if i % 2 == 0 {
                    [source[i], source[i + 1], source[i + 2]]
                } else {
                    [source[i + 1], source[i], source[i + 2]]
                }
            })
            .collect(),
        PrimitiveMode::TriangleFan => (1..n.saturating_sub(1))
            .map(|i| [source[0], source[i], source[i + 1]])
            .collect(),
        _ => Vec::new(),
    }
}

type Corner = Vec<u64>;

/// Triangles as corner value lists (the named attributes, then target deltas, with -0.0 as 0.0),
/// each rotated to start at its smallest corner, sorted. Triangles whose corners share a position
/// are left out.
fn triangle_set(
    names: &[String],
    attributes: &Attributes,
    targets: &[Attributes],
    triangles: &[[usize; 3]],
) -> Vec<[Corner; 3]> {
    let find =
        |set: &Attributes, name: &str| set.iter().find(|(n, _)| n == name).map(|(_, d)| d.clone());
    let position = find(attributes, "POSITION").unwrap();
    let mut columns = vec![position.clone()];
    columns.extend(names.iter().filter_map(|n| find(attributes, n)));
    for target in targets {
        columns.extend(
            target
                .iter()
                .filter(|(n, _)| n != "TANGENT")
                .map(|(_, d)| d.clone()),
        );
    }
    let corner = |v: usize| -> Corner {
        columns
            .iter()
            .flat_map(|data| {
                let w = data.encoding.kind.components();
                // `+ 0.0` folds -0.0 into 0.0: promotion welds them as the equal values they are.
                (0..w).map(move |i| (data.values.get(v * w + i) + 0.0).to_bits())
            })
            .collect()
    };
    let mut out: Vec<[Corner; 3]> = triangles
        .iter()
        .filter(|t| {
            let p = |v: usize| {
                [0, 1, 2].map(|i| (position.values.get(v * 3 + i) as f32 + 0.0).to_bits())
            };
            p(t[0]) != p(t[1]) && p(t[1]) != p(t[2]) && p(t[0]) != p(t[2])
        })
        .map(|t| {
            let mut c = t.map(corner);
            let smallest = (0..3).min_by_key(|&k| c[k].clone()).unwrap();
            c.rotate_left(smallest);
            c
        })
        .collect();
    out.sort();
    out
}

#[test]
#[ignore = "needs the glTF samples"]
fn sample_meshes_round_trip_through_the_polygon_form() {
    let samples = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/samples");
    let mut files: Vec<PathBuf> = std::fs::read_dir(&samples)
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
    let (mut meshes, mut faces, mut quads) = (0, 0, 0);
    for file in files {
        let bytes = std::fs::read(&file).unwrap();
        let mut store = Store::new();
        doc::register(&mut store);
        let dir = file.parent().unwrap().to_owned();
        if import(
            &bytes,
            &mut |uri| std::fs::read(dir.join(uri)).map_err(|e| e.to_string()),
            &mut store,
        )
        .is_err()
        {
            continue;
        }
        for mesh in store.rows::<doc::Mesh>().collect::<Vec<_>>() {
            let rows: Vec<doc::Primitive> = store
                .rows_by_ordered(doc::Primitive::MESH, mesh, doc::Primitive::ORDER)
                .into_iter()
                .map(|h| store.get_row(h).unwrap())
                .filter(|p| {
                    doc::promotes(p.mode) && p.attributes.iter().any(|(n, _)| n == "POSITION")
                })
                .collect();
            if rows.is_empty() {
                continue;
            }
            let inputs: Vec<PromoteInput> = rows
                .iter()
                .enumerate()
                .map(|(slot, p)| PromoteInput {
                    mode: p.mode,
                    attributes: &p.attributes,
                    indices: p.indices.as_deref(),
                    targets: &p.targets,
                    slot: slot as u32,
                })
                .collect();
            let form = promote(&inputs);
            form.validate().unwrap();
            meshes += 1;
            faces += form.face_count();
            quads += form.faces().filter(|&f| form.face_len(f) == 4).count();
            let derived = derive(&form);
            for (slot, original) in rows.iter().enumerate() {
                let names: Vec<String> = original
                    .attributes
                    .iter()
                    .map(|(n, _)| n.clone())
                    .filter(|n| n != "POSITION" && n != "TANGENT")
                    .collect();
                let count = original
                    .attributes
                    .iter()
                    .find(|(n, _)| n == "POSITION")
                    .unwrap()
                    .1
                    .count();
                let expected = triangle_set(
                    &names,
                    &original.attributes,
                    &original.targets,
                    &triangles(original.mode, original.indices.as_deref(), count),
                );
                let got = match derived.iter().find(|d| d.slot == slot as u32) {
                    Some(d) => {
                        let n = d.attributes[0].1.count();
                        triangle_set(
                            &names,
                            &d.attributes,
                            &d.targets,
                            &triangles(PrimitiveMode::Triangles, Some(&d.indices), n),
                        )
                    }
                    None => Vec::new(),
                };
                assert!(
                    expected == got,
                    "{}: mesh {} slot {slot}: {} triangles expected, {} derived",
                    file.display(),
                    mesh.index(),
                    expected.len(),
                    got.len()
                );
            }
        }
    }
    println!("{meshes} meshes, {faces} faces of which {quads} quads");
}
