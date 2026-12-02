#!/usr/bin/env python3
"""Downloads models of KhronosGroup/glTF-Sample-Assets for the glTF conformance tests
(core/crates/gltf/tests/conformance.rs) into core/crates/gltf/tests/samples/ (git-ignored).

Picks every model tagged "core" in the official model index, except a few large showcase models,
preferring the .glb variant, then the embedded .gltf, then the multi-file .gltf with its buffers
and images. Adds the test models of the extensions MishMesh supports (ADR-0017), and the variants
of the picked models that use them (saved as Model@variant). Writes samples/manifest.json listing
the main file of each model.

Usage: python3 scripts/fetch-gltf-samples.py
"""

import json
import pathlib
import sys
import urllib.parse
import urllib.request

BASE = "https://raw.githubusercontent.com/KhronosGroup/glTF-Sample-Assets/main/Models"
DEST = pathlib.Path(__file__).resolve().parent.parent / "core/crates/gltf/tests/samples"
# Showcase models with large textures; the suite stays at a few tens of MB without them.
EXCLUDE = {
    "AntiqueCamera", "Avocado", "BarramundiFish", "BoomBox", "BoomBoxWithAxes", "Corset",
    "Lantern", "SciFiHelmet", "Sponza", "VirtualCity", "WaterBottle",
}
VARIANTS = ["glTF-Binary", "glTF-Embedded", "glTF"]
# Test models of supported extensions (the index doesn't say which extensions a model uses).
EXTENSION_MODELS = {
    "CompareEmissiveStrength", "EmissiveStrengthTest", "TextureTransformMultiTest",
    "TextureTransformTest", "UnlitTest", "MeshoptCubeTest", "DirectionalLight", "LightsPunctualLamp",
    "PointLightIntensityTest", "SimpleInstancing", "MaterialsVariantsShoe",
    # PBR material extensions (ADR-0018).
    "AnisotropyDiscTest", "AnisotropyRotationTest", "AnisotropyStrengthTest", "AttenuationTest",
    "ClearcoatWicker", "CompareAnisotropy", "CompareClearcoat", "CompareDispersion", "CompareIor",
    "CompareIridescence", "CompareSheen", "CompareSpecular", "CompareTransmission", "CompareVolume",
    "DiffuseTransmissionTest", "DispersionTest", "IORTestGrid", "IridescenceDielectricSpheres",
    "IridescenceMetallicSpheres", "IridescenceSuzanne", "SheenTestGrid", "SpecularTest",
    "TransmissionOrderTest", "TransmissionRoughnessTest", "TransmissionTest",
    "TransmissionThinwallTestGrid",
    # Node flags, metadata and animation pointers.
    "AnimationPointerUVs", "PotOfCoalsAnimationPointer", "CubeVisibility", "LightVisibility",
    "NodeVisibilityTest", "XmpMetadataRoundedCube",
}
# Variants that use supported extensions, fetched alongside a picked model's main variant.
EXTENSION_VARIANTS = ["glTF-Quantized", "glTF-Meshopt", "glTF-Meshopt-EXT", "glTF-Draco"]
# Showcase models only fetched in a variant that uses supported extensions (their main variants are
# large), for extensions no core or test model covers. CarConcept has ETC1S and UASTC textures; the
# other KTX2 showcases require material extensions that come in M9.
EXTENSION_ONLY = {"CarConcept": "glTF-KTX-BasisU-Draco"}


def fetch(path: str) -> bytes:
    url = BASE + "/" + urllib.parse.quote(path)
    with urllib.request.urlopen(url, timeout=60) as response:
        return response.read()


def save(model: str, variant: str, relative: str, directory: str) -> int:
    data = fetch(f"{model}/{variant}/{relative}")
    target = DEST / directory / relative
    target.parent.mkdir(parents=True, exist_ok=True)
    target.write_bytes(data)
    return len(data)


def save_model(entry: dict, variant: str, directory: str) -> tuple[int, str]:
    """Saves one variant of a model with its files; returns its size and main file."""
    main_file = entry["variants"][variant]
    size = save(entry["name"], variant, main_file, directory)
    if main_file.endswith(".gltf"):
        gltf = json.loads((DEST / directory / main_file).read_text(encoding="utf-8"))
        for item in gltf.get("buffers", []) + gltf.get("images", []):
            uri = item.get("uri")
            if uri and not uri.startswith("data:"):
                size += save(entry["name"], variant, urllib.parse.unquote(uri), directory)
    return size, main_file


def main() -> int:
    index = json.loads(fetch("model-index.json"))
    manifest, total = [], 0
    for entry in index:
        name = entry["name"]
        core = "core" in entry.get("tags", [])
        if name in EXTENSION_ONLY:
            main_variant, variants = None, [EXTENSION_ONLY[name]]
        elif not (core or name in EXTENSION_MODELS) or name in EXCLUDE:
            continue
        else:
            extra = [v for v in EXTENSION_VARIANTS if v in entry["variants"]]
            # Some extension test models only come in an extension's variant.
            main_variant = next((v for v in VARIANTS if v in entry["variants"]), None) or extra.pop(0)
            variants = [main_variant, *extra]
        for variant in variants:
            directory = name if variant == main_variant else f"{name}@{variant}"
            size, main_file = save_model(entry, variant, directory)
            total += size
            manifest.append(
                {"name": directory, "variant": variant, "file": f"{directory}/{main_file}"}
            )
            print(f"{size / 1e6:7.2f} MB  {name} ({variant})")
    (DEST / "manifest.json").write_text(json.dumps(manifest, indent=1, ensure_ascii=False))
    print(f"{total / 1e6:.1f} MB in {len(manifest)} models -> {DEST}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
