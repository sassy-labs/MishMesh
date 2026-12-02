//! KTX2 textures on export (`KHR_texture_basisu`, ADR-0033).

use std::collections::HashMap;

use mishmesh_document as doc;
use mishmesh_gltf::{
    ExportOptions, Ktx2Mode, TextureCompression, export_glb, export_glb_with, import,
};
use mishmesh_store::{Read, Store};
use serde_json::{Value, json};

fn png(width: u32, height: u32, pixel: impl Fn(u32, u32) -> [u8; 4]) -> Vec<u8> {
    let image = image::RgbaImage::from_fn(width, height, |x, y| image::Rgba(pixel(x, y)));
    let mut bytes = std::io::Cursor::new(Vec::new());
    image.write_to(&mut bytes, image::ImageFormat::Png).unwrap();
    bytes.into_inner()
}

/// Left half red, right half blue: 10 × 6, so not a multiple of 4.
fn colour() -> Vec<u8> {
    png(10, 6, |x, _| {
        if x < 5 {
            [255, 0, 0, 255]
        } else {
            [0, 0, 255, 255]
        }
    })
}

/// A flat normal map, 8 × 8.
fn normal() -> Vec<u8> {
    png(8, 8, |_, _| [128, 128, 255, 255])
}

/// Opens `json` with its images as files.
fn load(json: &Value, files: &HashMap<String, Vec<u8>>) -> Store {
    let mut store = Store::new();
    let mut resolve = |uri: &str| files.get(uri).cloned().ok_or_else(|| format!("no {uri}"));
    import(json.to_string().as_bytes(), &mut resolve, &mut store).unwrap();
    store
}

fn reopen(glb: &[u8]) -> Store {
    let mut store = Store::new();
    import(glb, &mut |uri| Err(format!("no {uri}")), &mut store).unwrap();
    store
}

/// A material with a base colour texture and a normal map, each with its own image. With
/// `shared`, a second material shows the colour image as occlusion, through another texture.
fn document(shared: bool) -> Store {
    let mut json = json!({
        "asset": { "version": "2.0" },
        "images": [{ "uri": "colour.png" }, { "uri": "normal.png" }],
        "textures": [{ "source": 0 }, { "source": 1 }],
        "materials": [{
            "pbrMetallicRoughness": { "baseColorTexture": { "index": 0 } },
            "normalTexture": { "index": 1 }
        }]
    });
    if shared {
        json["textures"]
            .as_array_mut()
            .unwrap()
            .push(json!({ "source": 0 }));
        json["materials"]
            .as_array_mut()
            .unwrap()
            .push(json!({ "occlusionTexture": { "index": 2 } }));
    }
    let files = HashMap::from([
        ("colour.png".to_owned(), colour()),
        ("normal.png".to_owned(), normal()),
    ]);
    load(&json, &files)
}

fn ktx2(mode: Ktx2Mode, fallback: bool) -> ExportOptions {
    ExportOptions {
        textures: TextureCompression::Ktx2 { mode, fallback },
        ..Default::default()
    }
}

/// The JSON and binary chunk of a `.glb`.
fn glb_parts(glb: &[u8]) -> (Value, &[u8]) {
    let json_length = u32::from_le_bytes(glb[12..16].try_into().unwrap()) as usize;
    let json = serde_json::from_slice(&glb[20..20 + json_length]).unwrap();
    (json, &glb[20 + json_length + 8..])
}

/// An image's bytes, from its buffer view.
fn image_bytes<'a>(json: &Value, bin: &'a [u8], image: usize) -> &'a [u8] {
    let view = &json["bufferViews"][json["images"][image]["bufferView"].as_u64().unwrap() as usize];
    let offset = view["byteOffset"].as_u64().unwrap_or(0) as usize;
    &bin[offset..offset + view["byteLength"].as_u64().unwrap() as usize]
}

/// A KTX2 file's size, mip level count, and colour model, primaries and transfer function.
fn header(ktx2: &[u8]) -> ((u32, u32), u32, [u8; 3]) {
    let word = |at: usize| u32::from_le_bytes(ktx2[at..at + 4].try_into().unwrap());
    let dfd = word(48) as usize;
    (
        (word(20), word(24)),
        word(40),
        [ktx2[dfd + 12], ktx2[dfd + 13], ktx2[dfd + 14]],
    )
}

const ETC1S: u8 = 163;
const UASTC: u8 = 166;
const BT709: u8 = 1;
const UNSPECIFIED: u8 = 0;
const LINEAR: u8 = 1;
const SRGB: u8 = 2;

#[test]
fn ktx2_replaces_images_and_is_required_without_a_fallback() {
    let store = document(false);
    let glb = export_glb_with(&store, &ktx2(Ktx2Mode::Automatic, false));
    let (json, bin) = glb_parts(&glb);
    assert_eq!(json["extensionsUsed"], json!(["KHR_texture_basisu"]));
    assert_eq!(json["extensionsRequired"], json!(["KHR_texture_basisu"]));
    let images = json["images"].as_array().unwrap();
    assert_eq!(images.len(), 2, "each image is replaced in place");
    for (index, texture) in json["textures"].as_array().unwrap().iter().enumerate() {
        assert!(texture.get("source").is_none(), "{texture}");
        assert_eq!(texture["extensions"]["KHR_texture_basisu"]["source"], index);
        assert_eq!(images[index]["mimeType"], "image/ktx2");
    }
    // Colour: ETC1S, sRGB, resized to multiples of 4, with every mip level.
    let (size, levels, colour) = header(image_bytes(&json, bin, 0));
    assert_eq!(size, (12, 8));
    assert_eq!(levels, 4);
    assert_eq!(colour, [ETC1S, BT709, SRGB]);
    // Data: UASTC, linear, unspecified primaries.
    let (size, levels, colour) = header(image_bytes(&json, bin, 1));
    assert_eq!((size, levels), ((8, 8), 4));
    assert_eq!(colour, [UASTC, UNSPECIFIED, LINEAR]);

    // It opens, the KTX2 decoded again, close to the original pixels.
    let reopened = reopen(&glb);
    let material: doc::Material = reopened
        .get_row(reopened.rows::<doc::Material>().next().unwrap())
        .unwrap();
    let texture: doc::Texture = reopened
        .get_row(material.base_color_texture.unwrap().texture)
        .unwrap();
    let image: doc::Image = reopened.get_row(texture.source.unwrap()).unwrap();
    let pixels = image::load_from_memory(&image.data).unwrap().to_rgba8();
    assert_eq!(pixels.dimensions(), (12, 8));
    for (x, expected) in [(1, [255, 0, 0]), (10, [0, 0, 255])] {
        let pixel = pixels.get_pixel(x, 4).0;
        assert!(
            pixel[..3]
                .iter()
                .zip(expected)
                .all(|(a, b)| a.abs_diff(b) <= 24),
            "{x}: {pixel:?}"
        );
    }
}

#[test]
fn ktx2_with_a_fallback_keeps_the_images() {
    let store = document(false);
    let glb = export_glb_with(&store, &ktx2(Ktx2Mode::Uastc, true));
    let (json, bin) = glb_parts(&glb);
    assert_eq!(json["extensionsUsed"], json!(["KHR_texture_basisu"]));
    assert!(json.get("extensionsRequired").is_none());
    let images = json["images"].as_array().unwrap();
    assert_eq!(images.len(), 4);
    for (index, texture) in json["textures"].as_array().unwrap().iter().enumerate() {
        assert_eq!(texture["source"], index);
        let ktx2 = texture["extensions"]["KHR_texture_basisu"]["source"]
            .as_u64()
            .unwrap() as usize;
        assert!(ktx2 >= 2);
        assert_eq!(images[ktx2]["mimeType"], "image/ktx2");
        assert_eq!(header(image_bytes(&json, bin, ktx2)).2[0], UASTC);
    }
    reopen(&glb);
}

#[test]
fn ktx2_etc1s_everywhere() {
    let store = document(false);
    let glb = export_glb_with(&store, &ktx2(Ktx2Mode::Etc1s, false));
    let (json, bin) = glb_parts(&glb);
    assert_eq!(header(image_bytes(&json, bin, 0)).2, [ETC1S, BT709, SRGB]);
    assert_eq!(
        header(image_bytes(&json, bin, 1)).2,
        [ETC1S, UNSPECIFIED, LINEAR]
    );
}

#[test]
fn an_image_shown_as_colour_and_as_data_is_encoded_twice() {
    let store = document(true);
    let glb = export_glb_with(&store, &ktx2(Ktx2Mode::Automatic, false));
    let (json, bin) = glb_parts(&glb);
    let textures = json["textures"].as_array().unwrap();
    let source = |texture: usize| {
        textures[texture]["extensions"]["KHR_texture_basisu"]["source"]
            .as_u64()
            .unwrap() as usize
    };
    // Texture 0 shows the colour image as colour, texture 2 as data: two encodings, neither
    // in the image's place, which still holds the PNG.
    assert_ne!(source(0), source(2));
    assert_eq!(json["images"][0]["mimeType"], "image/png");
    assert_eq!(header(image_bytes(&json, bin, source(0))).2[2], SRGB);
    assert_eq!(header(image_bytes(&json, bin, source(2))).2[2], LINEAR);
    // The normal map's image has only the one texture: replaced in place.
    assert_eq!(source(1), 1);
    reopen(&glb);
}

#[test]
fn keep_writes_what_save_writes() {
    let store = document(false);
    assert_eq!(
        export_glb_with(&store, &ExportOptions::default()),
        export_glb(&store)
    );
}
