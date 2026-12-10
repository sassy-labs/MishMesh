//! Offscreen renders of small documents. Skipped (with a note) on machines without a GPU.

use mishmesh_store::Store;
use mishmesh_viewport::{Gpu, OrbitCamera};

/// A red, unlit-looking triangle facing +Z, with no normals (so flat normals kick in).
const TRIANGLE: &str = r#"{
  "asset": {"version": "2.0"},
  "scene": 0,
  "scenes": [{"nodes": [0]}],
  "nodes": [{"mesh": 0}],
  "meshes": [{"primitives": [{"attributes": {"POSITION": 0}, "material": 0}]}],
  "materials": [{"pbrMetallicRoughness": {"baseColorFactor": [1, 0, 0, 1], "metallicFactor": 0}}],
  "accessors": [{"bufferView": 0, "componentType": 5126, "count": 3, "type": "VEC3",
                 "min": [-1, -1, 0], "max": [1, 1, 0]}],
  "bufferViews": [{"buffer": 0, "byteLength": 36}],
  "buffers": [{"byteLength": 36, "uri": "data:application/octet-stream;base64,AACAvwAAgL8AAAAAAACAPwAAgL8AAAAAAAAAAAAAgD8AAAAA"}]
}"#;

fn gpu() -> Option<Gpu> {
    match pollster::block_on(Gpu::new()) {
        Ok(gpu) => Some(gpu),
        Err(error) => {
            eprintln!("skipping: {error}");
            None
        }
    }
}

fn pixel(image: &[u8], width: u32, x: u32, y: u32) -> [u8; 4] {
    let at = ((y * width + x) * 4) as usize;
    image[at..at + 4].try_into().unwrap()
}

#[test]
fn renders_a_lit_triangle_over_the_background() {
    let Some(gpu) = gpu() else { return };
    let mut store = Store::new();
    mishmesh_gltf::import(TRIANGLE.as_bytes(), &mut |_| Err(String::new()), &mut store).unwrap();

    let camera = OrbitCamera {
        yaw: 0.0,
        pitch: 0.0,
        distance: 4.0,
        ..OrbitCamera::default()
    };
    let (width, height) = (64, 64);
    let image = gpu.render_image(&store, &camera, width, height);
    assert_eq!(image.len(), (width * height * 4) as usize);

    let center = pixel(&image, width, 32, 34);
    assert!(
        center[0] > 80 && center[0] > 3 * center[1] && center[0] > 3 * center[2],
        "centre: {center:?}"
    );
    assert_eq!(
        pixel(&image, width, 1, 1),
        [38, 38, 41, 255],
        "background in the corner"
    );
}

#[test]
fn back_faces_are_culled_for_single_sided_materials() {
    let Some(gpu) = gpu() else { return };
    let mut store = Store::new();
    mishmesh_gltf::import(TRIANGLE.as_bytes(), &mut |_| Err(String::new()), &mut store).unwrap();
    // From behind (-Z), the single-sided triangle disappears.
    let camera = OrbitCamera {
        yaw: std::f32::consts::PI,
        pitch: 0.0,
        distance: 4.0,
        ..OrbitCamera::default()
    };
    let image = gpu.render_image(&store, &camera, 64, 64);
    assert_eq!(pixel(&image, 64, 32, 34), [38, 38, 41, 255]);
}

/// A 2 × 2 quad facing +Z with UVs 0..1, textured with `checker.png` from the resolver.
const CHECKER_QUAD: &str = r#"{
  "asset": {"version": "2.0"},
  "scene": 0,
  "scenes": [{"nodes": [0]}],
  "nodes": [{"mesh": 0}],
  "meshes": [{"primitives": [{"attributes": {"POSITION": 0, "TEXCOORD_0": 1}, "indices": 2, "material": 0}]}],
  "materials": [{"pbrMetallicRoughness": {"baseColorTexture": {"index": 0}, "metallicFactor": 0}}],
  "textures": [{"source": 0}],
  "images": [{"uri": "checker.png"}],
  "accessors": [
    {"bufferView": 0, "componentType": 5126, "count": 4, "type": "VEC3", "min": [-1, -1, 0], "max": [1, 1, 0]},
    {"bufferView": 1, "componentType": 5126, "count": 4, "type": "VEC2"},
    {"bufferView": 2, "componentType": 5123, "count": 6, "type": "SCALAR"}
  ],
  "bufferViews": [
    {"buffer": 0, "byteOffset": 0, "byteLength": 48},
    {"buffer": 0, "byteOffset": 48, "byteLength": 32},
    {"buffer": 0, "byteOffset": 80, "byteLength": 12}
  ],
  "buffers": [{"byteLength": 92, "uri": "quad.bin"}]
}"#;

fn checker_files(name: &str) -> Result<Vec<u8>, String> {
    match name {
        "quad.bin" => {
            let positions = [-1f32, -1., 0., 1., -1., 0., 1., 1., 0., -1., 1., 0.];
            let uvs = [0f32, 1., 1., 1., 1., 0., 0., 0.];
            let indices = [0u16, 1, 2, 0, 2, 3];
            let mut bytes: Vec<u8> = positions
                .iter()
                .chain(&uvs)
                .flat_map(|f| f.to_le_bytes())
                .collect();
            bytes.extend(indices.iter().flat_map(|i| i.to_le_bytes()));
            Ok(bytes)
        }
        "checker.png" => {
            // One-texel black and white checks: pure aliasing noise unless minified with mips.
            let image = image::RgbaImage::from_fn(512, 512, |x, y| {
                if (x + y) % 2 == 0 {
                    image::Rgba([255, 255, 255, 255])
                } else {
                    image::Rgba([0, 0, 0, 255])
                }
            });
            let mut png = Vec::new();
            image
                .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
                .map_err(|e| e.to_string())?;
            Ok(png)
        }
        _ => Err(format!("no {name}")),
    }
}

#[test]
fn minified_textures_average_out_instead_of_aliasing() {
    let Some(gpu) = gpu() else { return };
    let mut store = Store::new();
    mishmesh_gltf::import(CHECKER_QUAD.as_bytes(), &mut checker_files, &mut store).unwrap();
    // Far enough that the 512-texel checker covers about 32 pixels: 16 texels per pixel.
    let camera = OrbitCamera {
        yaw: 0.0,
        pitch: 0.0,
        distance: 8.0,
        ..OrbitCamera::default()
    };
    let (width, height) = (128, 128);
    let image = gpu.render_image(&store, &camera, width, height);
    // The middle 16 × 16 pixels, all on the quad.
    let values: Vec<f32> = (56..72)
        .flat_map(|y| (56..72).map(move |x| (x, y)))
        .map(|(x, y)| f32::from(pixel(&image, width, x, y)[0]))
        .collect();
    let mean = values.iter().sum::<f32>() / values.len() as f32;
    let spread = values.iter().map(|v| (v - mean).abs()).fold(0.0, f32::max);
    assert!(mean > 40.0, "lit grey, not black: {mean}");
    assert!(
        spread < 6.0,
        "even grey, not noise: mean {mean}, spread {spread}"
    );
}

/// The red triangle, either skinned to one joint moved 10 up, or with a morph target moving it 10
/// up at `weight`.
fn deformed_triangle(skinned: bool, weight: f32) -> Store {
    use std::sync::Arc;

    use mishmesh_document as doc;
    use mishmesh_mesh::primitive::{AttributeData, ElementKind, Encoding, Values};
    use mishmesh_store::{OrderKey, Read};

    let mut store = Store::new();
    mishmesh_gltf::import(TRIANGLE.as_bytes(), &mut |_| Err(String::new()), &mut store).unwrap();
    let data = |kind, values| {
        Arc::new(AttributeData {
            encoding: Encoding {
                kind,
                ..Encoding::default()
            },
            values,
        })
    };
    let node = store.rows::<doc::Node>().next().unwrap();
    let primitive = store.rows::<doc::Primitive>().next().unwrap();
    let mut tx = store.begin("Deform");
    let mut attributes = (*tx
        .get(doc::Primitive::ATTRIBUTES, primitive)
        .unwrap()
        .clone())
    .clone();
    if skinned {
        attributes.push((
            "JOINTS_0".into(),
            data(ElementKind::Vec4, Values::U32(vec![0; 12])),
        ));
        attributes.push((
            "WEIGHTS_0".into(),
            data(
                ElementKind::Vec4,
                Values::F32([1.0, 0.0, 0.0, 0.0].repeat(3)),
            ),
        ));
        let joint = tx.insert_row(doc::Node {
            translation: [0.0, 10.0, 0.0],
            ..Default::default()
        });
        let skin = tx.insert_row(doc::Skin::default());
        tx.insert_row(doc::SkinJoint {
            skin: Some(skin),
            node: Some(joint),
            order: OrderKey::first(),
        });
        tx.set(doc::Node::SKIN, node, Some(skin)).unwrap();
    } else {
        let deltas = data(ElementKind::Vec3, Values::F32([0.0, 10.0, 0.0].repeat(3)));
        tx.set(
            doc::Primitive::TARGETS,
            primitive,
            Arc::new(vec![vec![("POSITION".into(), deltas)]]),
        )
        .unwrap();
        tx.set(doc::Node::WEIGHTS, node, Some(Arc::new(vec![weight])))
            .unwrap();
    }
    tx.set(doc::Primitive::ATTRIBUTES, primitive, Arc::new(attributes))
        .unwrap();
    tx.commit();
    store
}

#[test]
fn skinning_and_morph_targets_move_vertices() {
    let Some(gpu) = gpu() else { return };
    let camera = OrbitCamera {
        yaw: 0.0,
        pitch: 0.0,
        distance: 4.0,
        ..OrbitCamera::default()
    };
    let centre = |store: &Store| pixel(&gpu.render_image(store, &camera, 64, 64), 64, 32, 34);
    let background = [38, 38, 41, 255];
    // Skinned to a joint 10 up: gone from the middle of the view.
    assert_eq!(centre(&deformed_triangle(true, 0.0)), background);
    // A morph target at weight 0 changes nothing; at weight 1 it moves the triangle away.
    let red = centre(&deformed_triangle(false, 0.0));
    assert!(red[0] > 80 && red[0] > 3 * red[1], "{red:?}");
    assert_eq!(centre(&deformed_triangle(false, 1.0)), background);
}

/// The checker quad with `material` in place of its own, and a 2 × 1 texture whose left texel is
/// red and right one green, sampled nearest.
fn halves_quad(material: serde_json::Value) -> Store {
    halves_quad_on(material, 0)
}

/// [`halves_quad`] with its UVs as `TEXCOORD_<set>`, and no lower sets.
fn halves_quad_on(material: serde_json::Value, set: u32) -> Store {
    let mut json: serde_json::Value = serde_json::from_str(CHECKER_QUAD).unwrap();
    json["materials"] = serde_json::json!([material]);
    let attributes = &mut json["meshes"][0]["primitives"][0]["attributes"];
    let uvs = attributes
        .as_object_mut()
        .unwrap()
        .remove("TEXCOORD_0")
        .unwrap();
    attributes[format!("TEXCOORD_{set}")] = uvs;
    json["samplers"] = serde_json::json!([{ "magFilter": 9728, "minFilter": 9728 }]);
    json["textures"] = serde_json::json!([{ "source": 0, "sampler": 0 }]);
    let mut store = Store::new();
    let mut files = |name: &str| match name {
        "checker.png" => {
            let image = image::RgbaImage::from_fn(2, 1, |x, _| {
                image::Rgba(if x == 0 {
                    [255, 0, 0, 255]
                } else {
                    [0, 255, 0, 255]
                })
            });
            let mut png = Vec::new();
            image
                .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
                .map_err(|e| e.to_string())?;
            Ok(png)
        }
        name => checker_files(name),
    };
    mishmesh_gltf::import(json.to_string().as_bytes(), &mut files, &mut store).unwrap();
    store
}

fn front() -> OrbitCamera {
    OrbitCamera {
        yaw: 0.0,
        pitch: 0.0,
        distance: 4.0,
        ..OrbitCamera::default()
    }
}

#[test]
fn textures_read_higher_uv_sets_without_lower_ones() {
    // glTF 2.1 lets a primitive have TEXCOORD_3 alone; textures reading it show.
    let Some(gpu) = gpu() else { return };
    for set in [1, 2, 3] {
        let store = halves_quad_on(
            serde_json::json!({ "pbrMetallicRoughness": {
                "baseColorTexture": { "index": 0, "texCoord": set },
                "metallicFactor": 0
            } }),
            set,
        );
        let image = gpu.render_image(&store, &front(), 64, 64);
        let (left, right) = (pixel(&image, 64, 24, 32), pixel(&image, 64, 40, 32));
        assert!(
            u16::from(left[0]) > 3 * u16::from(left[1]),
            "TEXCOORD_{set}: red on the left: {left:?}"
        );
        assert!(
            u16::from(right[1]) > 3 * u16::from(right[0]),
            "TEXCOORD_{set}: green on the right: {right:?}"
        );
    }
}

#[test]
fn texture_transforms_move_the_texture() {
    let Some(gpu) = gpu() else { return };
    let left_quarter =
        |store: &Store| pixel(&gpu.render_image(store, &front(), 64, 64), 64, 24, 32);
    let texture = |transform: serde_json::Value| {
        serde_json::json!({ "pbrMetallicRoughness": {
            "baseColorTexture": { "index": 0, "extensions": { "KHR_texture_transform": transform } },
            "metallicFactor": 0
        } })
    };
    let [r, g, _, _] = left_quarter(&halves_quad(texture(serde_json::json!({}))));
    assert!(
        u16::from(r) > 3 * u16::from(g),
        "red on the left without a transform: {:?}",
        [r, g]
    );
    // Half a texture to the right: the green texel comes round to the left.
    let [r, g, _, _] = left_quarter(&halves_quad(texture(
        serde_json::json!({ "offset": [0.5, 0] }),
    )));
    assert!(
        u16::from(g) > 3 * u16::from(r),
        "green on the left once offset: {:?}",
        [r, g]
    );
    // A half turn about the texture's origin, with an offset bringing it back into 0..1.
    let [r, g, _, _] = left_quarter(&halves_quad(texture(
        serde_json::json!({ "rotation": std::f32::consts::PI, "offset": [1, 1] }),
    )));
    assert!(
        u16::from(g) > 3 * u16::from(r),
        "green on the left once turned: {:?}",
        [r, g]
    );
    // A quarter turn takes u to v (the texture's halves to the quad's top and bottom), turning
    // the way Khronos' TextureTransformTest expects: red at the top, where v is small.
    let store = halves_quad(texture(
        serde_json::json!({ "rotation": std::f32::consts::FRAC_PI_2, "offset": [0, 1] }),
    ));
    let image = gpu.render_image(&store, &front(), 64, 64);
    let ([r, g, _, _], bottom) = (pixel(&image, 64, 32, 24), pixel(&image, 64, 32, 40));
    assert!(
        u16::from(r) > 3 * u16::from(g),
        "red at the top once turned a quarter: {:?}",
        [r, g]
    );
    assert!(
        u16::from(bottom[1]) > 3 * u16::from(bottom[0]),
        "green at the bottom: {bottom:?}"
    );
}

#[test]
fn unlit_materials_show_their_base_colour_and_emission_scales_with_strength() {
    let Some(gpu) = gpu() else { return };
    let centre = |material: serde_json::Value| {
        let mut json: serde_json::Value = serde_json::from_str(TRIANGLE).unwrap();
        json["materials"] = serde_json::json!([material]);
        let mut store = Store::new();
        mishmesh_gltf::import(
            json.to_string().as_bytes(),
            &mut |_| Err(String::new()),
            &mut store,
        )
        .unwrap();
        pixel(&gpu.render_image(&store, &front(), 64, 64), 64, 32, 34)
    };
    let base = serde_json::json!({ "baseColorFactor": [0.5, 0.25, 0, 1], "metallicFactor": 0 });
    let lit = centre(serde_json::json!({ "pbrMetallicRoughness": base }));
    let unlit = centre(serde_json::json!({
        "pbrMetallicRoughness": base, "extensions": { "KHR_materials_unlit": {} }
    }));
    // Linear 0.5 and 0.25 are 188 and 137 in sRGB.
    assert!(
        unlit[0].abs_diff(188) <= 1 && unlit[1].abs_diff(137) <= 1 && unlit[2] == 0,
        "unlit shows the base colour exactly: {unlit:?}"
    );
    assert_ne!(lit, unlit, "lit shading differs");

    let glow = |strength: Option<f32>| {
        let mut material = serde_json::json!({
            "pbrMetallicRoughness": { "baseColorFactor": [0, 0, 0, 1], "metallicFactor": 0, "roughnessFactor": 1 },
            "emissiveFactor": [0.05, 0, 0]
        });
        if let Some(strength) = strength {
            material["extensions"] = serde_json::json!({ "KHR_materials_emissive_strength": { "emissiveStrength": strength } });
        }
        centre(material)[0]
    };
    let (plain, strong) = (glow(None), glow(Some(8.0)));
    assert!(
        strong > plain + 60,
        "eight times the emission is brighter: {plain} vs {strong}"
    );
}

#[test]
fn previews_show_a_material_on_a_sphere_and_a_mesh_without_changing_the_document() {
    let Some(gpu) = gpu() else { return };
    let mut document =
        mishmesh_runtime::Document::open(TRIANGLE.as_bytes(), &mut |_| Err(String::new())).unwrap();
    let revision = document.revision();
    let row = |document: &mishmesh_runtime::Document, table: &str| {
        mishmesh_runtime::inspector::assets(document.store())
            .as_array()
            .unwrap()
            .iter()
            .find(|collection| collection["table"] == table)
            .and_then(|collection| collection["items"][0]["row"].as_u64())
            .unwrap()
    };
    let size = 48;

    let material = row(&document, "Material");
    let sphere = gpu
        .render_preview(&mut document, "Material", material, size)
        .expect("a preview");
    let centre = pixel(&sphere, size, size / 2, size / 2);
    assert!(
        centre[0] > 80 && centre[0] > 3 * centre[1],
        "the red sphere in the middle: {centre:?}"
    );
    assert_eq!(
        pixel(&sphere, size, 0, 0),
        [38, 38, 41, 255],
        "background in the corner"
    );
    // The sphere is round: its edge is in from the image's at mid height, out at the middle.
    let rim = pixel(&sphere, size, size / 2, 1);
    assert_eq!(rim, [38, 38, 41, 255], "above the sphere: {rim:?}");

    let mesh = row(&document, "Mesh");
    let triangle = gpu
        .render_preview(&mut document, "Mesh", mesh, size)
        .expect("a preview");
    let centre = pixel(&triangle, size, size / 2, size / 2 + 2);
    assert!(
        centre[0] > 80 && centre[0] > 3 * centre[1],
        "the triangle: {centre:?}"
    );

    // A scene shows itself, a node itself and its children: here, the triangle both times.
    for table in ["Scene", "Node"] {
        let at = row(&document, table);
        let image = gpu
            .render_preview(&mut document, table, at, size)
            .expect("a preview");
        let centre = pixel(&image, size, size / 2, size / 2 + 2);
        assert!(
            centre[0] > 80 && centre[0] > 3 * centre[1],
            "{table}: the triangle: {centre:?}"
        );
    }

    assert!(
        gpu.render_preview(&mut document, "Camera", 0, size)
            .is_none()
    );
    assert_eq!(
        document.revision(),
        revision,
        "previews leave the document alone"
    );
    assert!(document.undo_label().is_none());
}

#[test]
fn textures_show_on_a_turned_tile_and_images_flat() {
    let Some(gpu) = gpu() else { return };
    let mut document =
        mishmesh_runtime::Document::open(CHECKER_QUAD.as_bytes(), &mut checker_files).unwrap();
    let rows = mishmesh_runtime::inspector::assets(document.store());
    let row = |table: &str| {
        rows.as_array()
            .unwrap()
            .iter()
            .find(|collection| collection["table"] == table)
            .and_then(|collection| collection["items"][0]["row"].as_u64())
            .unwrap()
    };
    let size = 64;
    let image = gpu
        .render_preview(&mut document, "Image", row("Image"), size)
        .expect("an image preview");
    // Flat and filling the square: the checker's corners are its own colours, not background.
    assert_ne!(pixel(&image, size, 1, 1), [38, 38, 41, 255]);
    assert_ne!(pixel(&image, size, size - 2, size - 2), [38, 38, 41, 255]);

    let texture = gpu
        .render_preview(&mut document, "Texture", row("Texture"), size)
        .expect("a texture preview");
    // The tile is turned, so the background shows at a corner and the texture in the middle.
    let corners = [(1, 1), (size - 2, 1), (1, size - 2), (size - 2, size - 2)];
    assert!(
        corners
            .iter()
            .any(|&(x, y)| pixel(&texture, size, x, y) == [38, 38, 41, 255]),
        "a corner shows the background"
    );
    assert_ne!(pixel(&texture, size, size / 2, size / 2), [38, 38, 41, 255]);
    assert!(document.undo_label().is_none());
}
