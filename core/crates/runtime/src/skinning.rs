//! Skinning a mesh to joints: binding it with automatic weights, and the weights themselves.
//!
//! A mesh's skin weights live in its polygon form as `JOINTS_0` and `WEIGHTS_0` point attributes
//! (four influences a point, as glTF has them), indices into the node's skin's joints.
//!
//! - `skin.bind`: the active node's mesh is skinned to the other selected node and the nodes
//!   below it (the joints), with automatic weights: each point leans on the bones nearest it (a
//!   bone runs from a joint to its children), smoothed over the surface, four at most. The skin's
//!   inverse bind matrices hold the joints where they are now. Replaces the node's skin.
//! - `skin.normalize`: rescales every point's weights to sum to one.
//!
//! [`joint_weight`] and [`set_joint_weight`] read and paint one joint's weight at a point, the
//! others rescaled so they still sum to one.

use std::collections::HashMap;
use std::sync::Arc;

use glam::{Mat4, Vec3};
use mishmesh_document::{Mesh, Node, Skin, SkinJoint};
use mishmesh_mesh::polygon::{AttributeValues, Chunked, Domain, PolygonMesh};
use mishmesh_mesh::primitive::{AttributeData, ComponentType, ElementKind, Encoding, Values};
use mishmesh_store::{Handle, OrderKey, Read, Transaction};
use serde_json::Value;

use crate::command::{Command, CommandError, CommandInfo, Context, Registry};
use crate::edit::{Edited, modify};
use crate::modeling::world_matrix;

pub(crate) fn register(registry: &mut Registry) {
    registry.register(Bind);
    registry.register(Normalize);
}

fn index(form: &PolygonMesh, name: &str) -> Option<usize> {
    form.attributes()
        .iter()
        .position(|a| a.name == name && a.target.is_none() && a.domain == Domain::Point)
}

/// A point's four influences: joint indices and weights.
pub fn influences(form: &PolygonMesh, p: u32) -> ([u32; 4], [f32; 4]) {
    let (Some(j), Some(w)) = (index(form, "JOINTS_0"), index(form, "WEIGHTS_0")) else {
        return ([0; 4], [0.0; 4]);
    };
    let joints = form.attributes()[j].values.get_f64(p);
    let weights = form.attributes()[w].values.get_f64(p);
    (
        [0, 1, 2, 3].map(|k| joints.get(k).copied().unwrap_or(0.0) as u32),
        [0, 1, 2, 3].map(|k| weights.get(k).copied().unwrap_or(0.0) as f32),
    )
}

/// `joint`'s weight at point `p`.
pub fn joint_weight(form: &PolygonMesh, p: u32, joint: u32) -> f32 {
    let (joints, weights) = influences(form, p);
    (0..4)
        .filter(|&k| joints[k] == joint)
        .map(|k| weights[k])
        .sum()
}

/// Makes sure the form has `JOINTS_0` and `WEIGHTS_0`; returns their indices.
fn ensure_attributes(form: &mut PolygonMesh) -> (usize, usize) {
    let joints = index(form, "JOINTS_0").unwrap_or_else(|| {
        form.add_attribute(
            "JOINTS_0",
            Domain::Point,
            None,
            Encoding {
                component: ComponentType::U16,
                normalized: false,
                kind: ElementKind::Vec4,
            },
            AttributeValues::U32(Chunked::new(4)),
        )
    });
    let weights = index(form, "WEIGHTS_0").unwrap_or_else(|| {
        form.add_attribute(
            "WEIGHTS_0",
            Domain::Point,
            None,
            Encoding {
                component: ComponentType::F32,
                normalized: false,
                kind: ElementKind::Vec4,
            },
            AttributeValues::F32(Chunked::new(4)),
        )
    });
    // Joint numbers past what the encoding holds need a wider one.
    (joints, weights)
}

fn write(form: &mut PolygonMesh, p: u32, joints: [u32; 4], weights: [f32; 4]) {
    let (j, w) = ensure_attributes(form);
    let largest = joints.iter().copied().max().unwrap_or(0);
    let attribute = form.attribute_at_mut(j);
    if largest > 255 && attribute.encoding.component == ComponentType::U8 {
        attribute.encoding.component = ComponentType::U16;
    }
    if largest > 65535 {
        attribute.encoding.component = ComponentType::U32;
    }
    attribute.values.set_f64(p, &joints.map(f64::from));
    form.attribute_at_mut(w)
        .values
        .set_f64(p, &weights.map(f64::from));
}

/// Sets `joint`'s weight at `p` to `weight`, rescaling the other influences to make up the rest.
/// A point leaning on nothing else keeps its whole weight on `joint`.
pub fn set_joint_weight(form: &mut PolygonMesh, p: u32, joint: u32, weight: f32) {
    let (mut joints, mut weights) = influences(form, p);
    let weight = weight.clamp(0.0, 1.0);
    let slot = (0..4)
        .find(|&k| joints[k] == joint && weights[k] > 0.0)
        .unwrap_or_else(|| {
            // The weakest influence makes room.
            (0..4)
                .min_by(|&a, &b| weights[a].total_cmp(&weights[b]))
                .expect("four slots")
        });
    joints[slot] = joint;
    let others: f32 = (0..4).filter(|&k| k != slot).map(|k| weights[k]).sum();
    if others <= 1e-6 {
        weights = [0.0; 4];
        weights[slot] = 1.0;
    } else {
        let scale = (1.0 - weight) / others;
        for k in (0..4).filter(|&k| k != slot) {
            weights[k] *= scale;
        }
        weights[slot] = weight;
    }
    write(form, p, joints, weights);
}

/// The nearest point on segment `a`–`b` to `p`.
fn distance_to_segment(p: Vec3, a: Vec3, b: Vec3) -> f32 {
    let ab = b - a;
    let t = if ab.length_squared() > 0.0 {
        ((p - a).dot(ab) / ab.length_squared()).clamp(0.0, 1.0)
    } else {
        0.0
    };
    p.distance(a + ab * t)
}

/// Automatic weights for every point, from `bones` (each joint's segment, in the mesh's space):
/// inverse distance to the fourth power, smoothed over the surface's edges, the four strongest
/// kept and normalized.
pub fn automatic_weights(
    form: &PolygonMesh,
    bones: &[(Vec3, Vec3)],
) -> HashMap<u32, ([u32; 4], [f32; 4])> {
    const CANDIDATES: usize = 6;
    let mut weights: HashMap<u32, Vec<(u32, f32)>> = form
        .points()
        .map(|p| {
            let at = Vec3::from(form.position(p));
            let mut all: Vec<(u32, f32)> = bones
                .iter()
                .enumerate()
                .map(|(j, &(a, b))| {
                    let d = distance_to_segment(at, a, b).max(1e-4);
                    (j as u32, 1.0 / d.powi(4))
                })
                .collect();
            all.sort_by(|a, b| b.1.total_cmp(&a.1));
            all.truncate(CANDIDATES);
            let total: f32 = all.iter().map(|w| w.1).sum::<f32>().max(1e-12);
            (p, all.into_iter().map(|(j, w)| (j, w / total)).collect())
        })
        .collect();
    // Smoothing over the edges evens the bends at joints; long edges (a coarse mesh's) count
    // for less, so weights don't spread across the whole of a long face.
    let lengths: Vec<f32> = form
        .edges()
        .map(|e| {
            let [a, b] = form.edge_points(e);
            Vec3::from(form.position(a)).distance(Vec3::from(form.position(b)))
        })
        .collect();
    let mean = lengths.iter().sum::<f32>() / lengths.len().max(1) as f32;
    for _ in 0..3 {
        let mut next = HashMap::with_capacity(weights.len());
        for (&p, own) in &weights {
            let mut sum: HashMap<u32, f32> = own.iter().map(|&(j, w)| (j, w)).collect();
            let mut count = 1.0;
            let at = Vec3::from(form.position(p));
            for e in form.point_edges(p) {
                let other = form.other_point(e, p);
                if let Some(theirs) = weights.get(&other) {
                    let length = at.distance(Vec3::from(form.position(other))).max(1e-6);
                    let pull = (mean / length).powi(2).min(1.0);
                    for &(j, w) in theirs {
                        *sum.entry(j).or_default() += w * pull;
                    }
                    count += pull;
                }
            }
            let mut all: Vec<(u32, f32)> = sum.into_iter().map(|(j, w)| (j, w / count)).collect();
            all.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
            all.truncate(CANDIDATES);
            next.insert(p, all);
        }
        weights = next;
    }
    weights
        .into_iter()
        .map(|(p, mut all)| {
            all.truncate(4);
            let total: f32 = all.iter().map(|w| w.1).sum::<f32>().max(1e-12);
            let mut joints = [0u32; 4];
            let mut values = [0.0f32; 4];
            for (k, (j, w)) in all.into_iter().enumerate() {
                joints[k] = j;
                values[k] = w / total;
            }
            (p, (joints, values))
        })
        .collect()
}

/// `root` and the nodes below it, root first, depth first, leaving out `except` and its subtree.
fn subtree(read: &impl Read, root: Handle<Node>, except: Handle<Node>) -> Vec<Handle<Node>> {
    let mut out = Vec::new();
    let mut stack = vec![root];
    while let Some(node) = stack.pop() {
        if node == except || out.len() > 4096 {
            continue;
        }
        out.push(node);
        let mut children = read.rows_by_ordered(Node::PARENT, node, Node::ORDER);
        children.reverse();
        stack.extend(children);
    }
    out
}

/// Skins the active node's mesh to the joints under the other selected node (see the module
/// docs).
struct Bind;

impl Command for Bind {
    fn info(&self) -> CommandInfo {
        CommandInfo {
            id: "skin.bind",
            label: "Bind to Joints with Automatic Weights",
            menu: Some("Node"),
            shortcuts: &[],
        }
    }

    fn poll(&self, context: &Context) -> bool {
        context.edit.is_none() && context.active_mesh.is_some() && context.selection.len() > 1
    }

    fn run(
        &self,
        tx: &mut Transaction<'_>,
        context: &Context,
        _args: &Value,
    ) -> Result<(), CommandError> {
        let node = context
            .active()
            .ok_or(CommandError::Disabled("skin.bind"))?;
        let mesh = tx
            .get(Node::MESH, node)?
            .ok_or_else(|| CommandError::InvalidArguments("the active node has no mesh".into()))?;
        let root = context
            .selection
            .iter()
            .copied()
            .find(|&n| n != node && tx.contains(n))
            .ok_or_else(|| {
                CommandError::InvalidArguments("select the joints' root node too".into())
            })?;
        let joints = subtree(tx, root, node);
        let mesh_world = world_matrix(tx, node);
        let to_mesh = mesh_world.inverse();
        let worlds: Vec<Mat4> = joints.iter().map(|&j| world_matrix(tx, j)).collect();
        let heads: Vec<Vec3> = worlds
            .iter()
            .map(|w| to_mesh.transform_point3(w.transform_point3(Vec3::ZERO)))
            .collect();
        // A bone runs from its joint to its children's middle; a last one carries on a little
        // the way its parent's came, or is a point.
        let position: HashMap<Handle<Node>, usize> =
            joints.iter().enumerate().map(|(i, &j)| (j, i)).collect();
        let bones: Vec<(Vec3, Vec3)> = joints
            .iter()
            .enumerate()
            .map(|(i, &j)| {
                let children: Vec<Vec3> = tx
                    .rows_by(Node::PARENT, j)
                    .filter_map(|c| position.get(&c).map(|&k| heads[k]))
                    .collect();
                let tail = if children.is_empty() {
                    let parent = tx
                        .get(Node::PARENT, j)
                        .ok()
                        .copied()
                        .flatten()
                        .and_then(|p| position.get(&p).map(|&k| heads[k]));
                    parent.map_or(heads[i], |parent| heads[i] + (heads[i] - parent) * 0.5)
                } else {
                    children.iter().sum::<Vec3>() / children.len() as f32
                };
                (heads[i], tail)
            })
            .collect();

        // The skin: joints in order, each one's inverse bind matrix holding the mesh where it is.
        let matrices: Vec<f32> = worlds
            .iter()
            .flat_map(|w| (w.inverse() * mesh_world).to_cols_array())
            .collect();
        let name = tx
            .get(Node::NAME, node)?
            .clone()
            .unwrap_or_else(|| "Mesh".into());
        let skin = tx.insert_row(Skin {
            name: Some(format!("{name} Skin")),
            skeleton: Some(root),
            inverse_bind_matrices: Some(Arc::new(AttributeData {
                encoding: Encoding {
                    component: ComponentType::F32,
                    normalized: false,
                    kind: ElementKind::Mat4,
                },
                values: Values::F32(matrices),
            })),
            extras: None,
            extensions: None,
        });
        let mut order: Option<OrderKey> = None;
        for &joint in &joints {
            let key = order.as_ref().map_or_else(OrderKey::first, OrderKey::after);
            tx.insert_row(SkinJoint {
                skin: Some(skin),
                node: Some(joint),
                order: key.clone(),
            });
            order = Some(key);
        }
        tx.set(Node::SKIN, node, Some(skin))?;

        mishmesh_document::promote_mesh(tx, mesh)?;
        modify(tx, mesh, |editable| {
            let weights = automatic_weights(&editable.form, &bones);
            for (p, (joints, values)) in weights {
                write(&mut editable.form, p, joints, values);
            }
            (
                (),
                Edited {
                    moved: Vec::new(),
                    geometry: true,
                },
            )
        })?
        .ok_or_else(|| CommandError::InvalidArguments("the mesh has no triangles".into()))?;
        Ok(())
    }
}

/// Rescales the active mesh's weights to sum to one at every point.
struct Normalize;

impl Command for Normalize {
    fn info(&self) -> CommandInfo {
        CommandInfo {
            id: "skin.normalize",
            label: "Normalize Weights",
            menu: Some("Mesh"),
            shortcuts: &[],
        }
    }

    fn poll(&self, context: &Context) -> bool {
        context.edit.is_some() || context.active_mesh.is_some()
    }

    fn run(
        &self,
        tx: &mut Transaction<'_>,
        context: &Context,
        _args: &Value,
    ) -> Result<(), CommandError> {
        let mesh: Handle<Mesh> = context
            .edit
            .map(|e| e.mesh)
            .or(context.active_mesh)
            .ok_or(CommandError::Disabled("skin.normalize"))?;
        mishmesh_document::promote_mesh(tx, mesh)?;
        modify(tx, mesh, |editable| {
            let form = &mut editable.form;
            if index(form, "WEIGHTS_0").is_none() {
                return ((), Edited::default());
            }
            for p in form.points().collect::<Vec<_>>() {
                let (joints, weights) = influences(form, p);
                let total: f32 = weights.iter().sum();
                if total > 1e-6 && (total - 1.0).abs() > 1e-6 {
                    write(form, p, joints, weights.map(|w| w / total));
                }
            }
            (
                (),
                Edited {
                    moved: Vec::new(),
                    geometry: true,
                },
            )
        })?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::Document;

    #[test]
    fn painting_a_weight_rescales_the_rest() {
        let mut form = mishmesh_mesh::polygon::shapes::Shape::Cube { size: 1.0, cuts: 1 }.build();
        let p = form.points().next().unwrap();
        set_joint_weight(&mut form, p, 2, 0.3);
        assert_eq!(joint_weight(&form, p, 2), 1.0, "nothing else to lean on");
        set_joint_weight(&mut form, p, 5, 0.25);
        assert!((joint_weight(&form, p, 5) - 0.25).abs() < 1e-6);
        assert!((joint_weight(&form, p, 2) - 0.75).abs() < 1e-6);
        let (_, weights) = influences(&form, p);
        assert!((weights.iter().sum::<f32>() - 1.0).abs() < 1e-6);
    }

    #[test]
    fn binding_a_cylinder_to_a_two_joint_chain() {
        let mut document = Document::new();
        document
            .run("mesh.add_cylinder", &json!({"depth": 4.0, "radius": 0.5}))
            .unwrap();
        let mesh_node = *document.selection().last().unwrap();
        // Two joints up the cylinder: one at its bottom, one at its middle.
        document.select(&[], crate::SelectMode::Replace);
        document.run("node.add", &json!({"name": "Hip"})).unwrap();
        let hip = *document.selection().last().unwrap();
        document
            .run(
                "node.set_transform",
                &json!({"node": crate::pack(hip), "translation": [0.0, -2.0, 0.0]}),
            )
            .unwrap();
        document.run("node.add", &json!({"name": "Knee"})).unwrap();
        let knee = *document.selection().last().unwrap();
        document
            .run(
                "node.set_transform",
                &json!({"node": crate::pack(knee), "translation": [0.0, 2.0, 0.0]}),
            )
            .unwrap();
        document.select(&[hip, mesh_node], crate::SelectMode::Replace);
        document.run("skin.bind", &json!({})).unwrap();

        let read = document.store();
        let skin = read.get(Node::SKIN, mesh_node).unwrap().unwrap();
        assert_eq!(read.rows_by(SkinJoint::SKIN, skin).count(), 2);
        let mesh = read.get(Node::MESH, mesh_node).unwrap().unwrap();
        let form = &crate::edit::editable(read, mesh).unwrap().form;
        for p in form.points() {
            let y = form.position(p)[1];
            let (_, weights) = influences(form, p);
            assert!((weights.iter().sum::<f32>() - 1.0).abs() < 1e-4);
            // The bottom leans on the hip, the top on the knee.
            if y < -1.5 {
                assert!(joint_weight(form, p, 0) > 0.6, "{y}: {weights:?}");
            }
            if y > 1.5 {
                assert!(joint_weight(form, p, 1) > 0.6, "{y}: {weights:?}");
            }
        }
        // The derived primitive carries them.
        let primitive = read
            .rows_by(mishmesh_document::Primitive::MESH, mesh)
            .next()
            .unwrap();
        let attributes = read
            .get(mishmesh_document::Primitive::ATTRIBUTES, primitive)
            .unwrap();
        assert!(attributes.iter().any(|(n, _)| n == "JOINTS_0"));
        assert!(attributes.iter().any(|(n, _)| n == "WEIGHTS_0"));
    }
}
