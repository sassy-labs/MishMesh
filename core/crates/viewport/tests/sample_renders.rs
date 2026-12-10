//! Renders a few Khronos sample models to PNGs for a visual check. Needs the samples from
//! `scripts/fetch-gltf-samples.py` and a GPU:
//!
//! ```sh
//! cargo test -p mishmesh-viewport --test viewport sample_renders:: -- --ignored --nocapture
//! ```

use std::path::{Path, PathBuf};

use mishmesh_store::Store;
use mishmesh_viewport::{Gpu, OrbitCamera};

const MODELS: &[&str] = &[
    "DamagedHelmet/DamagedHelmet.glb",
    "CesiumMilkTruck/CesiumMilkTruck.glb",
    "MetalRoughSpheres/MetalRoughSpheres.glb",
    "BoxTextured/BoxTextured.glb",
    "NormalTangentTest/NormalTangentTest.glb",
    "NormalTangentMirrorTest/NormalTangentMirrorTest.glb",
    "AlphaBlendModeTest/AlphaBlendModeTest.glb",
    "TextureTransformTest/TextureTransformTest.gltf",
    "TextureTransformMultiTest/TextureTransformMultiTest.glb",
    "UnlitTest/UnlitTest.glb",
    "EmissiveStrengthTest/EmissiveStrengthTest.glb",
    "Duck@glTF-Quantized/Duck.gltf",
    "MeshoptCubeTest@glTF-Meshopt/MeshoptCubeTest.gltf",
    "BrainStem@glTF-Meshopt/BrainStem.gltf",
    "CesiumMilkTruck@glTF-Draco/CesiumMilkTruck.gltf",
    "CarConcept@glTF-KTX-BasisU-Draco/CarConcept.gltf",
    "LightsPunctualLamp/LightsPunctualLamp.glb",
    "DirectionalLight/DirectionalLight.glb",
    "PointLightIntensityTest/PointLightIntensityTest.glb",
    "SimpleInstancing/SimpleInstancing.glb",
    "CompareIor/CompareIor.glb",
    "CompareSpecular/CompareSpecular.glb",
    "SpecularTest/SpecularTest.glb",
    "IORTestGrid/IORTestGrid.glb",
    "CompareClearcoat/CompareClearcoat.glb",
    "ClearcoatWicker/ClearcoatWicker.glb",
    "CompareSheen/CompareSheen.glb",
    "SheenTestGrid/SheenTestGrid.glb",
    "CompareAnisotropy/CompareAnisotropy.glb",
    "AnisotropyStrengthTest/AnisotropyStrengthTest.glb",
    "AnisotropyRotationTest/AnisotropyRotationTest.glb",
    "AnisotropyDiscTest/AnisotropyDiscTest.glb",
    "CompareIridescence/CompareIridescence.glb",
    "IridescenceDielectricSpheres/IridescenceDielectricSpheres.gltf",
    "IridescenceMetallicSpheres/IridescenceMetallicSpheres.gltf",
    "IridescenceSuzanne/IridescenceSuzanne.glb",
    "TransmissionTest/TransmissionTest.glb",
    "TransmissionRoughnessTest/TransmissionRoughnessTest.glb",
    "TransmissionThinwallTestGrid/TransmissionThinwallTestGrid.glb",
    "TransmissionOrderTest/TransmissionOrderTest.glb",
    "CompareTransmission/CompareTransmission.glb",
    "CompareVolume/CompareVolume.glb",
    "AttenuationTest/AttenuationTest.glb",
    "DispersionTest/DispersionTest.glb",
    "CompareDispersion/CompareDispersion.glb",
    "DiffuseTransmissionTest/DiffuseTransmissionTest.glb",
    "NodeVisibilityTest/NodeVisibilityTest.glb",
];

#[test]
#[ignore = "needs the glTF samples and a GPU"]
fn render_samples() {
    let samples = Path::new(env!("CARGO_MANIFEST_DIR")).join("../gltf/tests/samples");
    let out = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("renders");
    std::fs::create_dir_all(&out).unwrap();
    let gpu = pollster::block_on(Gpu::new()).expect("a GPU");
    for model in MODELS {
        let file = samples.join(model);
        let bytes = std::fs::read(&file).expect("samples fetched");
        let mut store = Store::new();
        let directory = file.parent().unwrap();
        let mut resolve = |uri: &str| std::fs::read(directory.join(uri)).map_err(|e| e.to_string());
        mishmesh_gltf::import(&bytes, &mut resolve, &mut store).unwrap();
        let mut camera = OrbitCamera::default();
        let (min, max) = mishmesh_viewport::scene_bounds(&store).expect("geometry");
        camera.frame(min, max);
        let (width, height) = (640, 480);
        let image = gpu.render_image(&store, &camera, width, height);
        let name = model.split('/').next().unwrap().replace('@', "-");
        let path = out.join(format!("{name}.png"));
        image::save_buffer(&path, &image, width, height, image::ColorType::Rgba8).unwrap();
        println!("{}", path.display());
    }
}

/// Asset previews (ADR-0020) of a few samples' materials and meshes, with how long each took.
#[test]
#[ignore = "needs the glTF samples and a GPU"]
fn render_sample_previews() {
    let samples = Path::new(env!("CARGO_MANIFEST_DIR")).join("../gltf/tests/samples");
    let out = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("previews");
    std::fs::create_dir_all(&out).unwrap();
    let gpu = pollster::block_on(Gpu::new()).expect("a GPU");
    for model in [
        "MetalRoughSpheres/MetalRoughSpheres.glb",
        "DamagedHelmet/DamagedHelmet.glb",
        "ToyCar/ToyCar.glb",
        "CompareSheen/CompareSheen.glb",
    ] {
        let file = samples.join(model);
        let Ok(bytes) = std::fs::read(&file) else {
            println!("missing {model}");
            continue;
        };
        let directory = file.parent().unwrap();
        let mut resolve = |uri: &str| std::fs::read(directory.join(uri)).map_err(|e| e.to_string());
        let mut document = mishmesh_runtime::Document::open(&bytes, &mut resolve).unwrap();
        let assets = mishmesh_runtime::inspector::assets(document.store());
        let name = model.split('/').next().unwrap();
        for collection in assets.as_array().unwrap() {
            let table = collection["table"].as_str().unwrap();
            if !mishmesh_runtime::preview::previewable(table) {
                continue;
            }
            for (i, item) in collection["items"]
                .as_array()
                .unwrap()
                .iter()
                .enumerate()
                .take(4)
            {
                let row = item["row"].as_u64().unwrap();
                let start = std::time::Instant::now();
                let size = 128;
                let image = gpu.render_preview(&mut document, table, row, size).unwrap();
                let path = out.join(format!("{name}-{table}-{i}.png"));
                image::save_buffer(&path, &image, size, size, image::ColorType::Rgba8).unwrap();
                println!("{} in {:?}", path.display(), start.elapsed());
            }
        }
    }
}
