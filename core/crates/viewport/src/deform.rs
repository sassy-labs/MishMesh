//! Skinning and morph targets (glTF's mesh deformation), as shown at the current animation pose.
//!
//! A draw item's morph weights come from the pose, else its node, else its mesh's defaults. A
//! skinned item's vertices follow its skin's joints: each joint's posed world matrix times its
//! inverse bind matrix, blended by the vertex's `JOINTS_0` and `WEIGHTS_0`; the item's own node
//! transform doesn't apply, as glTF specifies. The renderer does this on the GPU
//! (`pbr.wgsl`); [`world_positions`] does the same on the CPU for picking and bounds.

use glam::{Mat4, Vec3};
use mishmesh_document::{Mesh, Node, Skin, SkinJoint};
use mishmesh_mesh::primitive::{Attributes, SharedData};
use mishmesh_store::{Handle, Read};

use crate::scene::{DrawItem, world_matrix};

/// Morph weights for an item: one per target of its primitive.
pub(crate) fn morph_weights(read: &impl Read, item: &DrawItem) -> Vec<f32> {
    let targets = item.primitive.targets.len();
    if targets == 0 {
        return Vec::new();
    }
    let weights = mishmesh_runtime::anim::posed_weights(read, item.node).or_else(|| {
        let mesh = read.get(Node::MESH, item.node).ok().copied().flatten()?;
        read.get(Mesh::WEIGHTS, mesh).ok().cloned().flatten()
    });
    let mut weights = weights.map(|w| w.to_vec()).unwrap_or_default();
    weights.resize(targets, 0.0);
    weights
}

/// A skin's joint matrices at the current pose, in joint order.
pub(crate) fn joint_matrices(read: &impl Read, skin: Handle<Skin>) -> Vec<Mat4> {
    let inverse_bind = read
        .get(Skin::INVERSE_BIND_MATRICES, skin)
        .ok()
        .cloned()
        .flatten();
    read.rows_by_ordered(SkinJoint::SKIN, skin, SkinJoint::ORDER)
        .into_iter()
        .enumerate()
        .map(|(i, joint)| {
            let world = read
                .get(SkinJoint::NODE, joint)
                .ok()
                .copied()
                .flatten()
                .map_or(Mat4::IDENTITY, |node| world_matrix(read, node));
            world * inverse_bind_matrix(inverse_bind.as_ref(), i)
        })
        .collect()
}

fn inverse_bind_matrix(data: Option<&SharedData>, joint: usize) -> Mat4 {
    let Some(data) = data else {
        return Mat4::IDENTITY;
    };
    if (joint + 1) * 16 > data.values.len() {
        return Mat4::IDENTITY;
    }
    let mut columns = [0.0f32; 16];
    for (i, value) in columns.iter_mut().enumerate() {
        *value = data.values.get(joint * 16 + i) as f32;
    }
    Mat4::from_cols_array(&columns)
}

/// The skin that deforms an item, if its node has one and its primitive carries joints and
/// weights.
pub(crate) fn skin_of(read: &impl Read, item: &DrawItem) -> Option<Handle<Skin>> {
    let skin = read.get(Node::SKIN, item.node).ok().copied().flatten()?;
    let has = |name: &str| item.primitive.attributes.iter().any(|(n, _)| n == name);
    (has("JOINTS_0") && has("WEIGHTS_0") && read.contains(skin)).then_some(skin)
}

/// Whether an item shows deformed: skinned, or with a morph weight that isn't zero.
pub(crate) fn deformed(read: &impl Read, item: &DrawItem) -> bool {
    skin_of(read, item).is_some() || morph_weights(read, item).iter().any(|&w| w != 0.0)
}

fn attribute<'a>(attributes: &'a Attributes, name: &str) -> Option<&'a SharedData> {
    attributes.iter().find(|(n, _)| n == name).map(|(_, d)| d)
}

/// The item's vertex positions in world space as shown: morphed, then skinned (or placed by the
/// item's world transform). `None` without positions.
pub(crate) fn world_positions(read: &impl Read, item: &DrawItem) -> Option<Vec<Vec3>> {
    let positions = attribute(&item.primitive.attributes, "POSITION")?;
    let count = positions.count();
    let mut out: Vec<Vec3> = (0..count)
        .map(|v| {
            Vec3::new(
                positions.values.get(v * 3) as f32,
                positions.values.get(v * 3 + 1) as f32,
                positions.values.get(v * 3 + 2) as f32,
            )
        })
        .collect();
    for (target, weight) in item.primitive.targets.iter().zip(morph_weights(read, item)) {
        let Some(deltas) = attribute(target, "POSITION").filter(|_| weight != 0.0) else {
            continue;
        };
        for (v, p) in out.iter_mut().enumerate().take(deltas.count()) {
            *p += weight
                * Vec3::new(
                    deltas.values.get(v * 3) as f32,
                    deltas.values.get(v * 3 + 1) as f32,
                    deltas.values.get(v * 3 + 2) as f32,
                );
        }
    }
    match skin_of(read, item) {
        Some(skin) => {
            let joints_matrices = joint_matrices(read, skin);
            let joints = attribute(&item.primitive.attributes, "JOINTS_0")?;
            let weights = attribute(&item.primitive.attributes, "WEIGHTS_0")?;
            for (v, p) in out.iter_mut().enumerate() {
                let mut matrix = Mat4::ZERO;
                for i in 0..4 {
                    let joint = joints.values.get(v * 4 + i) as usize;
                    let weight = weights.values.get(v * 4 + i) as f32;
                    if weight != 0.0
                        && let Some(m) = joints_matrices.get(joint)
                    {
                        matrix += *m * weight;
                    }
                }
                *p = matrix.transform_point3(*p);
            }
        }
        None => {
            for p in &mut out {
                *p = item.world.transform_point3(*p);
            }
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use mishmesh_document::{Node, Primitive, Skin, SkinJoint};
    use mishmesh_mesh::primitive::{AttributeData, ElementKind, Encoding, Values};
    use mishmesh_runtime::Document;
    use mishmesh_store::OrderKey;
    use serde_json::json;

    use crate::gizmo::Ray;
    use glam::Vec3;

    #[test]
    fn picking_and_bounds_follow_the_skinned_shape() {
        let data = |kind, values| {
            Arc::new(AttributeData {
                encoding: Encoding {
                    kind,
                    ..Encoding::default()
                },
                values,
            })
        };
        let mut document = Document::new();
        document
            .run("node.add", &json!({ "name": "Skinned" }))
            .unwrap();
        let node = *document.selection().last().unwrap();
        document.with_transaction("Skin", |tx| {
            let mesh = tx.insert_row(mishmesh_document::Mesh::default());
            tx.insert_row(Primitive {
                mesh: Some(mesh),
                order: OrderKey::first(),
                attributes: Arc::new(vec![
                    (
                        "JOINTS_0".into(),
                        data(ElementKind::Vec4, Values::U32(vec![0; 12])),
                    ),
                    (
                        "POSITION".into(),
                        data(
                            ElementKind::Vec3,
                            Values::F32(vec![-1., -1., 0., 1., -1., 0., 0., 1., 0.]),
                        ),
                    ),
                    (
                        "WEIGHTS_0".into(),
                        data(
                            ElementKind::Vec4,
                            Values::F32([1.0, 0.0, 0.0, 0.0].repeat(3)),
                        ),
                    ),
                ]),
                ..Default::default()
            });
            let joint = tx.insert_row(Node {
                translation: [5.0, 0.0, 0.0],
                ..Default::default()
            });
            let skin = tx.insert_row(Skin::default());
            tx.insert_row(SkinJoint {
                skin: Some(skin),
                node: Some(joint),
                order: OrderKey::first(),
            });
            tx.set(Node::MESH, node, Some(mesh)).unwrap();
            tx.set(Node::SKIN, node, Some(skin)).unwrap();
            // The skinned node's own transform doesn't apply.
            tx.set(Node::TRANSLATION, node, [0.0, 100.0, 0.0]).unwrap();
        });
        let store = document.store();
        let ray = |x: f32| Ray {
            origin: Vec3::new(x, 0.0, 10.0),
            direction: Vec3::NEG_Z,
        };
        assert_eq!(
            crate::scene::pick(store, &ray(5.0)),
            Some(node),
            "where the joint put it"
        );
        assert_eq!(
            crate::scene::pick(store, &ray(0.0)),
            None,
            "not where the mesh was"
        );
        let (min, max) = crate::scene::bounds(store).unwrap();
        assert!((min - Vec3::new(4.0, -1.0, 0.0)).length() < 1e-5, "{min}");
        assert!((max - Vec3::new(6.0, 1.0, 0.0)).length() < 1e-5, "{max}");
    }
}
