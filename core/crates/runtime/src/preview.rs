//! Preview scenes for asset thumbnails (ADR-0020): a material on a sphere, a mesh on its own,
//! turned as the first node that shows it is, so a Z-up mesh stands as it does in the scene, and
//! a texture on a tile turned a little away from the viewer, sampled as materials sample it (an
//! image's preview is the picture itself, flat, which the renderer makes without a scene).
//!
//! [`stage`] adds a scene showing the object to a transaction and makes it the shown one; a
//! renderer draws that transaction and [`Document::with_scratch`](crate::Document::with_scratch)
//! rolls it back, so previews never touch the document or its history.

use std::f32::consts::PI;
use std::sync::Arc;

use mishmesh_document::{
    Material, MaterialUnlit, Mesh, Node, Primitive, Scene, SceneRoot, Texture, TextureRef,
};
use mishmesh_mesh::primitive::{AttributeData, ComponentType, ElementKind, Encoding, Values};
use mishmesh_store::{Handle, OrderKey, Read, Transaction};

use crate::command::{CommandError, unpack};
use crate::scenes::ViewedScene;

/// Whether objects of `table` have previews.
pub fn previewable(table: &str) -> bool {
    matches!(
        table,
        "Material" | "Mesh" | "Texture" | "Image" | "Scene" | "Node"
    )
}

/// How a texture's tile is turned: about Y, then tipped back about X, so it reads as a surface
/// rather than a flat picture.
pub const TILE_TURN: (f32, f32) = (-0.45, -0.35);

/// Adds a scene showing the `table` row `row` (a packed handle) and shows it: a material on a
/// unit sphere, a mesh at the origin, a texture on a unit tile facing +Z, turned by
/// [`TILE_TURN`], or a node with its children, turned as in the scene. A scene shows itself.
/// Meant for a transaction that's rolled back afterwards. Images have no scene.
pub fn stage(tx: &mut Transaction<'_>, table: &str, row: u64) -> Result<(), CommandError> {
    let stale = || CommandError::Stale("that object no longer exists".into());
    match table {
        "Scene" => {
            let scene: Handle<Scene> = unpack(row);
            if !tx.contains(scene) {
                return Err(stale());
            }
            return show(tx, scene);
        }
        "Node" => {
            let node: Handle<Node> = unpack(row);
            if !tx.contains(node) {
                return Err(stale());
            }
            // Out of its parent, as a root, keeping the way it's turned in the scene.
            let rotation = world_rotation(tx, node);
            tx.set(Node::PARENT, node, None)?;
            tx.set(Node::ROTATION, node, rotation)?;
            let scene = tx.insert_row(Scene::default());
            tx.insert_row(SceneRoot {
                scene: Some(scene),
                node: Some(node),
                order: OrderKey::first(),
            });
            return show(tx, scene);
        }
        _ => {}
    }
    let mut rotation = [0.0, 0.0, 0.0, 1.0];
    let mesh = match table {
        "Material" => {
            let material: Handle<Material> = unpack(row);
            if !tx.contains(material) {
                return Err(stale());
            }
            let mesh = tx.insert_row(Mesh::default());
            tx.insert_row(sphere(mesh, Some(material)));
            mesh
        }
        "Mesh" => {
            let mesh: Handle<Mesh> = unpack(row);
            if !tx.contains(mesh) {
                return Err(stale());
            }
            let user = tx
                .rows::<Node>()
                .find(|&node| tx.get(Node::MESH, node).is_ok_and(|m| *m == Some(mesh)));
            if let Some(user) = user {
                rotation = world_rotation(tx, user);
            }
            mesh
        }
        "Texture" => {
            let texture: Handle<Texture> = unpack(row);
            if !tx.contains(texture) {
                return Err(stale());
            }
            // Unlit, so the tile shows the texture's own colours.
            let material = tx.insert_row(Material {
                base_color_texture: Some(TextureRef {
                    texture,
                    tex_coord: 0,
                    transform: None,
                    extras: None,
                    extensions: None,
                }),
                metallic_factor: 0.0,
                double_sided: true,
                ..Material::default()
            });
            tx.insert_row(MaterialUnlit {
                material: Some(material),
            });
            let mesh = tx.insert_row(Mesh::default());
            tx.insert_row(tile(mesh, material));
            let (yaw, tip) = TILE_TURN;
            let (sy, cy) = (yaw * 0.5).sin_cos();
            let (sx, cx) = (tip * 0.5).sin_cos();
            rotation = multiply([0.0, sy, 0.0, cy], [sx, 0.0, 0.0, cx]);
            mesh
        }
        _ => {
            return Err(CommandError::InvalidArguments(format!(
                "{table} has no preview"
            )));
        }
    };
    let scene = tx.insert_row(Scene::default());
    let node = tx.insert_row(Node {
        mesh: Some(mesh),
        rotation,
        ..Node::default()
    });
    tx.insert_row(SceneRoot {
        scene: Some(scene),
        node: Some(node),
        order: OrderKey::first(),
    });
    show(tx, scene)
}

/// Makes `scene` the shown one.
fn show(tx: &mut Transaction<'_>, scene: Handle<Scene>) -> Result<(), CommandError> {
    for viewed in tx.rows::<ViewedScene>().collect::<Vec<_>>() {
        tx.delete(viewed)?;
    }
    tx.insert_row(ViewedScene { scene: Some(scene) });
    Ok(())
}

/// `node`'s rotation in world space: its own and its ancestors'.
fn world_rotation(read: &impl Read, node: Handle<Node>) -> [f32; 4] {
    let mut rotation = [0.0, 0.0, 0.0, 1.0];
    let mut at = Some(node);
    // Bounded, in case of a parent cycle in a broken file.
    for _ in 0..256 {
        let Some(node) = at else { break };
        let Ok(row) = read.get_row(node) else { break };
        rotation = multiply(row.rotation, rotation);
        at = row.parent;
    }
    rotation
}

/// The Hamilton product `a b` of quaternions stored `[x, y, z, w]`: `b`, then `a`.
fn multiply(a: [f32; 4], b: [f32; 4]) -> [f32; 4] {
    let [ax, ay, az, aw] = a;
    let [bx, by, bz, bw] = b;
    [
        aw * bx + ax * bw + ay * bz - az * by,
        aw * by - ax * bz + ay * bw + az * bx,
        aw * bz + ax * by - ay * bx + az * bw,
        aw * bw - ax * bx - ay * by - az * bz,
    ]
}

/// A 2 × 2 square facing +Z with the whole texture on it, top up (glTF's UV origin is the top
/// left).
fn tile(mesh: Handle<Mesh>, material: Handle<Material>) -> Primitive {
    let positions = vec![
        -1.0, -1.0, 0.0, 1.0, -1.0, 0.0, 1.0, 1.0, 0.0, -1.0, 1.0, 0.0,
    ];
    let normals = [0.0, 0.0, 1.0].repeat(4);
    let uvs = vec![0.0, 1.0, 1.0, 1.0, 1.0, 0.0, 0.0, 0.0];
    primitive(
        mesh,
        Some(material),
        positions,
        normals,
        uvs,
        vec![0, 1, 2, 0, 2, 3],
    )
}

/// A UV sphere of radius 1 with normals and texture coordinates, for material previews.
fn sphere(mesh: Handle<Mesh>, material: Option<Handle<Material>>) -> Primitive {
    const RINGS: u32 = 32;
    const SEGMENTS: u32 = 64;
    let mut positions = Vec::new();
    let mut normals = Vec::new();
    let mut uvs = Vec::new();
    for ring in 0..=RINGS {
        let v = ring as f32 / RINGS as f32;
        let theta = v * PI;
        for segment in 0..=SEGMENTS {
            let u = segment as f32 / SEGMENTS as f32;
            let phi = u * 2.0 * PI;
            // Seam at the back (-Z), so a texture's middle faces the camera.
            let normal = [
                -theta.sin() * phi.sin(),
                theta.cos(),
                -theta.sin() * phi.cos(),
            ];
            positions.extend(normal);
            normals.extend(normal);
            uvs.extend([u, v]);
        }
    }
    let mut indices = Vec::new();
    let stride = SEGMENTS + 1;
    for ring in 0..RINGS {
        for segment in 0..SEGMENTS {
            let a = ring * stride + segment;
            let b = a + stride;
            // Counter-clockwise seen from outside.
            indices.extend([a, b, a + 1, a + 1, b, b + 1]);
        }
    }
    primitive(mesh, material, positions, normals, uvs, indices)
}

/// A triangle list with positions, normals and texture coordinates.
fn primitive(
    mesh: Handle<Mesh>,
    material: Option<Handle<Material>>,
    positions: Vec<f32>,
    normals: Vec<f32>,
    uvs: Vec<f32>,
    indices: Vec<u32>,
) -> Primitive {
    let floats = |kind, values| {
        Arc::new(AttributeData {
            encoding: Encoding {
                component: ComponentType::F32,
                normalized: false,
                kind,
            },
            values: Values::F32(values),
        })
    };
    Primitive {
        mesh: Some(mesh),
        order: OrderKey::first(),
        material,
        attributes: Arc::new(vec![
            ("POSITION".into(), floats(ElementKind::Vec3, positions)),
            ("NORMAL".into(), floats(ElementKind::Vec3, normals)),
            ("TEXCOORD_0".into(), floats(ElementKind::Vec2, uvs)),
        ]),
        indices: Some(Arc::new(AttributeData {
            encoding: Encoding {
                component: ComponentType::U32,
                normalized: false,
                kind: ElementKind::Scalar,
            },
            values: Values::U32(indices),
        })),
        ..Primitive::default()
    }
}
