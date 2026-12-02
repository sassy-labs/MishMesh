//! KHR_materials_pbrSpecularGlossiness converts to metallic-roughness on import.

use mishmesh_document as doc;
use mishmesh_runtime::Document;
use mishmesh_store::Read;
use serde_json::json;

#[test]
fn spec_gloss_materials_open_as_metallic_roughness() {
    // A 2×1 PNG: a dark red texel and a white one.
    let mut png = Vec::new();
    let image = image::RgbaImage::from_raw(2, 1, vec![128, 0, 0, 255, 255, 255, 255, 255]).unwrap();
    image
        .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
        .unwrap();
    let uri = format!(
        "data:image/png;base64,{}",
        mishmesh_gltf::base64_encode(&png)
    );
    let json = json!({
        "asset": {"version": "2.0"},
        "extensionsUsed": ["KHR_materials_pbrSpecularGlossiness"],
        "extensionsRequired": ["KHR_materials_pbrSpecularGlossiness"],
        "images": [{"uri": uri}],
        "textures": [{"source": 0}],
        "materials": [
            {"name": "Gold", "extensions": {"KHR_materials_pbrSpecularGlossiness": {
                "diffuseFactor": [0.0, 0.0, 0.0, 1.0], "specularFactor": [1.0, 0.77, 0.34], "glossinessFactor": 0.8}}},
            {"name": "Painted", "extensions": {"KHR_materials_pbrSpecularGlossiness": {
                "diffuseTexture": {"index": 0}, "specularFactor": [0.04, 0.04, 0.04], "glossinessFactor": 0.5}}}
        ]
    });
    let document =
        Document::open(json.to_string().as_bytes(), &mut |_| Err(String::new())).unwrap();
    let store = document.store();
    let material = |name: &str| {
        store
            .rows::<doc::Material>()
            .find(|&m| store.get(doc::Material::NAME, m).unwrap().as_deref() == Some(name))
            .map(|m| store.get_row(m).unwrap())
            .unwrap()
    };
    let gold = material("Gold");
    assert!(gold.metallic_factor > 0.95);
    assert!((gold.roughness_factor - 0.2).abs() < 1e-5);
    assert!(
        gold.extensions
            .as_ref()
            .is_none_or(|e| !e.contains_key("KHR_materials_pbrSpecularGlossiness"))
    );
    let painted = material("Painted");
    let base = painted.base_color_texture.unwrap();
    let data = store
        .get(
            doc::Image::DATA,
            store
                .get(doc::Texture::SOURCE, base.texture)
                .unwrap()
                .unwrap(),
        )
        .unwrap();
    let pixels = image::load_from_memory(data).unwrap().to_rgba8();
    // A dielectric: the base colour is the diffuse (within rounding).
    assert!(
        (i32::from(pixels.get_pixel(0, 0).0[0]) - 128).abs() <= 3,
        "{:?}",
        pixels.get_pixel(0, 0)
    );
    let mr = painted.metallic_roughness_texture.unwrap();
    let data = store
        .get(
            doc::Image::DATA,
            store
                .get(doc::Texture::SOURCE, mr.texture)
                .unwrap()
                .unwrap(),
        )
        .unwrap();
    let pixels = image::load_from_memory(data).unwrap().to_rgba8();
    assert_eq!(pixels.get_pixel(0, 0).0[2], 0, "not metallic");
    assert_eq!(pixels.get_pixel(0, 0).0[1], 128, "roughness 0.5");
    // It saves as metallic-roughness: the extension is gone.
    let saved = String::from_utf8_lossy(&document.export_glb()).into_owned();
    assert!(!saved.contains("KHR_materials_pbrSpecularGlossiness"));
}
