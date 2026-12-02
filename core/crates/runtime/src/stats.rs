//! What a document holds, counted for the toolbar's status panel.

use mishmesh_document::{Animation, Material, Mesh, Node, Primitive, Scene, Texture};
use mishmesh_mesh::primitive::PrimitiveMode;
use mishmesh_store::Read;
use serde_json::{Value, json};

/// The triangles a primitive draws.
fn triangles(primitive: &Primitive) -> usize {
    let count = match &primitive.indices {
        Some(indices) => indices.count(),
        None => primitive
            .attributes
            .iter()
            .find(|(name, _)| name == "POSITION")
            .map_or(0, |(_, data)| data.count()),
    };
    match primitive.mode {
        PrimitiveMode::Triangles => count / 3,
        PrimitiveMode::TriangleStrip | PrimitiveMode::TriangleFan => count.saturating_sub(2),
        _ => 0,
    }
}

/// `{"scenes", "nodes", "meshes", "triangles", "materials", "textures", "animations"}`.
pub fn stats(read: &impl Read) -> Value {
    let triangles: usize = read
        .rows::<Primitive>()
        .filter_map(|p| read.get_row(p).ok())
        .map(|p| triangles(&p))
        .sum();
    json!({
        "scenes": read.count::<Scene>(),
        "nodes": read.count::<Node>(),
        "meshes": read.count::<Mesh>(),
        "triangles": triangles,
        "materials": read.count::<Material>(),
        "textures": read.count::<Texture>(),
        "animations": read.count::<Animation>(),
    })
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_box_has_twelve_triangles() {
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../gltf/tests/samples/BoxTextured/BoxTextured.glb"
        );
        let document =
            crate::Document::open(&std::fs::read(path).unwrap(), &mut |_| Err(String::new()))
                .unwrap();
        let stats = super::stats(document.store());
        assert_eq!(stats["triangles"], 12);
        assert_eq!(stats["meshes"], 1);
        assert_eq!(stats["textures"], 1);
    }
}
