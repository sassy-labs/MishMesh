//! Extraction: what to draw, read from the document.

use glam::{Mat4, Quat, Vec3};
use mishmesh_document::{Node, Primitive, SceneRoot};
use mishmesh_mesh::primitive::{PrimitiveMode, Values};
use mishmesh_runtime::scenes::shown_scene;

use crate::gizmo::Ray;
use crate::renderer::{Topology, expand};
use mishmesh_store::{Handle, Read};

/// One primitive to draw, with its node and the node's world transform.
pub(crate) struct DrawItem {
    pub node: Handle<Node>,
    pub primitive: Primitive,
    pub world: Mat4,
    /// Gaussian splat settings, if the primitive is a set of splats (`KHR_gaussian_splatting`).
    pub splats: Option<mishmesh_document::PrimitiveSplats>,
}

/// A node's local transform as shown: its animation pose where it has one (ADR-0016), else its
/// own (rest) transform.
fn local(read: &impl Read, node: Handle<Node>) -> Mat4 {
    let (translation, [x, y, z, w], scale) = mishmesh_runtime::anim::posed_trs(read, node);
    Mat4::from_scale_rotation_translation(
        Vec3::from(scale),
        Quat::from_xyzw(x, y, z, w).normalize(),
        Vec3::from(translation),
    )
}

/// Every node of the shown scene with its world transform (at the animation pose).
pub(crate) fn shown_nodes(read: &impl Read) -> Vec<(Handle<Node>, Mat4)> {
    let mut nodes = Vec::new();
    let Some(scene) = shown_scene(read) else {
        return nodes;
    };
    let mut stack: Vec<(Handle<Node>, Mat4, u32)> = read
        .rows_by_ordered(SceneRoot::SCENE, scene, SceneRoot::ORDER)
        .into_iter()
        .filter_map(|root| read.get(SceneRoot::NODE, root).ok().copied().flatten())
        .map(|node| (node, Mat4::IDENTITY, 0))
        .collect();
    while let Some((node, parent, depth)) = stack.pop() {
        // A hidden node (KHR_node_visibility) hides its descendants too.
        if !read.contains(node) || depth > 1024 || !mishmesh_document::visible(read, node) {
            continue;
        }
        let world = parent * local(read, node);
        nodes.push((node, world));
        for child in read.rows_by_ordered(Node::PARENT, node, Node::ORDER) {
            stack.push((child, world, depth + 1));
        }
    }
    nodes
}

/// Every primitive of every mesh in the shown scene, with world transforms; an instanced mesh
/// (`EXT_mesh_gpu_instancing`) once per instance instead of once. Primitives show the shown
/// material variant's material (`KHR_materials_variants`) where it maps them.
pub(crate) fn extract(read: &impl Read) -> Vec<DrawItem> {
    let mut items = Vec::new();
    let variant = mishmesh_runtime::variants::shown_variant(read);
    for (node, world) in shown_nodes(read) {
        let Some(mesh) = read.get(Node::MESH, node).ok().copied().flatten() else {
            continue;
        };
        let worlds = match mishmesh_document::instances_of(read, node) {
            Some(instances) => instance_matrices(&instances)
                .into_iter()
                .map(|instance| world * instance)
                .collect(),
            None => vec![world],
        };
        let primitives = read.rows_by_ordered(Primitive::MESH, mesh, Primitive::ORDER);
        for (index, handle) in primitives.into_iter().enumerate() {
            if let Ok(mut primitive) = read.get_row::<Primitive>(handle) {
                let splats = mishmesh_document::splats_of(read, handle);
                if let Some(material) = variant.and_then(|variant| {
                    mishmesh_document::variant_material(read, mesh, index as u32, variant)
                }) {
                    primitive.material = Some(material);
                }
                for &world in &worlds {
                    items.push(DrawItem {
                        node,
                        primitive: primitive.clone(),
                        world,
                        splats: splats.clone(),
                    });
                }
            }
        }
    }
    items
}

/// Each instance's transform in its node's space: translation × rotation × scale, each one
/// left out where the instances don't have it.
pub(crate) fn instance_matrices(instances: &mishmesh_document::MeshInstances) -> Vec<Mat4> {
    let vector = |name: &str, i: usize, n: usize| {
        let data = instances.attribute(name)?;
        Some(
            (0..n)
                .map(|c| data.values.get(i * n + c) as f32)
                .collect::<Vec<_>>(),
        )
    };
    (0..instances.count())
        .map(|i| {
            let translation =
                vector("TRANSLATION", i, 3).map_or(Vec3::ZERO, |v| Vec3::from_slice(&v));
            let rotation = vector("ROTATION", i, 4)
                .map_or(Quat::IDENTITY, |v| Quat::from_slice(&v).normalize());
            let scale = vector("SCALE", i, 3).map_or(Vec3::ONE, |v| Vec3::from_slice(&v));
            Mat4::from_scale_rotation_translation(scale, rotation, translation)
        })
        .collect()
}

/// World-space bounds of the shown scene's geometry, if it has any.
pub(crate) fn bounds(read: &impl Read) -> Option<(Vec3, Vec3)> {
    let mut bounds = Bounds::default();
    for item in extract(read) {
        bounds.add_item(read, &item);
    }
    bounds.get()
}

/// World-space bounds of what's selected: in edit mode the selected elements, otherwise the
/// selected nodes with everything under them (a node without geometry, such as a camera, counts
/// as its position). `None` if nothing is selected.
pub(crate) fn selection_bounds(document: &mishmesh_runtime::Document) -> Option<(Vec3, Vec3)> {
    use mishmesh_mesh::polygon::SelectDomain;
    let read = document.store();
    let mut bounds = Bounds::default();
    if let (Some(state), Some(editable)) = (document.edit_mode(), document.editable()) {
        let form = &editable.form;
        let world = world_matrix(read, state.node);
        let mut add =
            |point: u32| bounds.add(world.transform_point3(Vec3::from(form.position(point))));
        match state.domain {
            SelectDomain::Point => form
                .points()
                .filter(|&p| form.is_selected(SelectDomain::Point, p))
                .for_each(&mut add),
            SelectDomain::Edge => form
                .edges()
                .filter(|&e| form.is_selected(SelectDomain::Edge, e))
                .flat_map(|e| form.edge_points(e))
                .for_each(&mut add),
            SelectDomain::Face => form
                .faces()
                .filter(|&f| form.is_selected(SelectDomain::Face, f))
                .flat_map(|f| form.face_points(f).collect::<Vec<_>>())
                .for_each(&mut add),
        }
        // Soft selected points too (ADR-0055).
        if form.soft_column().is_some() {
            form.weighted_points().into_iter().for_each(|(p, _)| add(p));
        }
        return bounds.get();
    }
    let selection = document.selection();
    if selection.is_empty() {
        return None;
    }
    // A node counts if it or one of its ancestors is selected.
    let selected = |node: Handle<Node>| {
        let mut at = Some(node);
        let mut depth = 0;
        while let Some(node) = at.filter(|_| depth < 1024) {
            if selection.contains(&node) {
                return true;
            }
            at = read.get(Node::PARENT, node).ok().copied().flatten();
            depth += 1;
        }
        false
    };
    let mut with_geometry = Vec::new();
    for item in extract(read) {
        if selected(item.node) {
            with_geometry.push(item.node);
            bounds.add_item(read, &item);
        }
    }
    for (node, world) in shown_nodes(read) {
        if selected(node) && !with_geometry.contains(&node) {
            bounds.add(world.w_axis.truncate());
        }
    }
    bounds.get()
}

/// A growing world-space box.
struct Bounds {
    min: Vec3,
    max: Vec3,
}

impl Default for Bounds {
    fn default() -> Self {
        Self {
            min: Vec3::splat(f32::INFINITY),
            max: Vec3::splat(f32::NEG_INFINITY),
        }
    }
}

impl Bounds {
    fn add(&mut self, point: Vec3) {
        self.min = self.min.min(point);
        self.max = self.max.max(point);
    }

    fn get(&self) -> Option<(Vec3, Vec3)> {
        self.min.is_finite().then_some((self.min, self.max))
    }

    /// A primitive as shown: its deformed points, or else its local box's corners.
    fn add_item(&mut self, read: &impl Read, item: &DrawItem) {
        // Skinned or morphed: the shape as shown.
        if crate::deform::deformed(read, item) {
            for p in crate::deform::world_positions(read, item).unwrap_or_default() {
                self.add(p);
            }
            return;
        }
        let Some((_, position)) = item
            .primitive
            .attributes
            .iter()
            .find(|(name, _)| name == "POSITION")
        else {
            return;
        };
        let Values::F32(values) = &position.values else {
            return;
        };
        // The corners of the local bounds are enough for a framing box.
        let mut local = Bounds::default();
        for p in values.chunks_exact(3) {
            local.add(Vec3::new(p[0], p[1], p[2]));
        }
        let Some((min, max)) = local.get() else {
            return;
        };
        for i in 0..8 {
            let corner = Vec3::new(
                if i & 1 == 0 { min.x } else { max.x },
                if i & 2 == 0 { min.y } else { max.y },
                if i & 4 == 0 { min.z } else { max.z },
            );
            self.add(item.world.transform_point3(corner));
        }
    }
}

/// Every vertex of the shown scene's geometry in world space, as shown (skinned or morphed), for
/// fitting a view to its silhouette rather than its box.
pub(crate) fn points(read: &impl Read) -> Vec<Vec3> {
    let mut points = Vec::new();
    for item in extract(read) {
        if crate::deform::deformed(read, &item) {
            points.extend(crate::deform::world_positions(read, &item).unwrap_or_default());
            continue;
        }
        let position = item
            .primitive
            .attributes
            .iter()
            .find(|(name, _)| name == "POSITION");
        if let Some((_, position)) = position
            && let Values::F32(values) = &position.values
        {
            points.extend(
                values
                    .chunks_exact(3)
                    .map(|p| item.world.transform_point3(Vec3::new(p[0], p[1], p[2]))),
            );
        }
    }
    points
}

/// A node's world transform: its parents' transforms times its own.
pub(crate) fn world_matrix(read: &impl Read, node: Handle<Node>) -> Mat4 {
    let mut matrix = Mat4::IDENTITY;
    let mut at = Some(node);
    let mut depth = 0;
    while let Some(node) = at.filter(|&n| read.contains(n) && depth < 1024) {
        matrix = local(read, node) * matrix;
        at = read.get(Node::PARENT, node).ok().copied().flatten();
        depth += 1;
    }
    matrix
}

/// The nearest node whose triangles the ray hits, in the shown scene.
pub(crate) fn pick(read: &impl Read, ray: &Ray) -> Option<Handle<Node>> {
    hit(read, ray).map(|(_, node)| node)
}

/// The nearest hit of the ray on the shown scene's triangles: world distance and node.
pub(crate) fn hit(read: &impl Read, ray: &Ray) -> Option<(f32, Handle<Node>)> {
    // What's hidden at the current pose can't be clicked.
    let posed = mishmesh_runtime::posed::Posed::new(read);
    let read = &posed;
    let mut best: Option<(f32, Handle<Node>)> = None;
    for item in extract(read) {
        if !matches!(
            item.primitive.mode,
            PrimitiveMode::Triangles | PrimitiveMode::TriangleStrip | PrimitiveMode::TriangleFan
        ) {
            continue;
        }
        let Some((_, positions)) = item
            .primitive
            .attributes
            .iter()
            .find(|(name, _)| name == "POSITION")
        else {
            continue;
        };
        let Values::F32(values) = &positions.values else {
            continue;
        };
        let vertex = |i: u32| {
            let i = i as usize * 3;
            values.get(i..i + 3).map(|p| Vec3::new(p[0], p[1], p[2]))
        };
        let source: Vec<u32> = match &item.primitive.indices {
            Some(indices) => (0..indices.values.len())
                .map(|i| indices.values.get(i) as u32)
                .collect(),
            None => (0..(values.len() / 3) as u32).collect(),
        };
        let (Topology::Triangles, triangles) = expand(item.primitive.mode, &source) else {
            continue;
        };
        // Skinned or morphed: test against the shape as shown, in world space.
        if crate::deform::deformed(read, &item) {
            let Some(world) = crate::deform::world_positions(read, &item) else {
                continue;
            };
            for triangle in triangles.chunks_exact(3) {
                let (Some(&a), Some(&b), Some(&c)) = (
                    world.get(triangle[0] as usize),
                    world.get(triangle[1] as usize),
                    world.get(triangle[2] as usize),
                ) else {
                    continue;
                };
                if let Some(t) = intersect_triangle(ray.origin, ray.direction, a, b, c) {
                    let distance = t * ray.direction.length();
                    if best.is_none_or(|(nearest, _)| distance < nearest) {
                        best = Some((distance, item.node));
                    }
                }
            }
            continue;
        }
        // Test in the primitive's local space, compare in world space.
        let inverse = item.world.inverse();
        let origin = inverse.transform_point3(ray.origin);
        let direction = inverse.transform_vector3(ray.direction);
        for triangle in triangles.chunks_exact(3) {
            let (Some(a), Some(b), Some(c)) = (
                vertex(triangle[0]),
                vertex(triangle[1]),
                vertex(triangle[2]),
            ) else {
                continue;
            };
            let Some(t) = intersect_triangle(origin, direction, a, b, c) else {
                continue;
            };
            let distance = item
                .world
                .transform_point3(origin + direction * t)
                .distance(ray.origin);
            if best.is_none_or(|(nearest, _)| distance < nearest) {
                best = Some((distance, item.node));
            }
        }
    }
    best
}

/// Möller–Trumbore ray/triangle intersection, both sides; distance along `direction`.
pub(crate) fn intersect_triangle(
    origin: Vec3,
    direction: Vec3,
    a: Vec3,
    b: Vec3,
    c: Vec3,
) -> Option<f32> {
    let (ab, ac) = (b - a, c - a);
    let p = direction.cross(ac);
    let determinant = ab.dot(p);
    if determinant.abs() < 1e-12 {
        return None;
    }
    let inverse = 1.0 / determinant;
    let s = origin - a;
    let u = s.dot(p) * inverse;
    if !(0.0..=1.0).contains(&u) {
        return None;
    }
    let q = s.cross(ab);
    let v = direction.dot(q) * inverse;
    if v < 0.0 || u + v > 1.0 {
        return None;
    }
    let t = ac.dot(q) * inverse;
    (t > 0.0).then_some(t)
}

#[cfg(test)]
mod tests {
    use super::intersect_triangle;
    use glam::Vec3;

    #[test]
    fn world_matrices_follow_the_animation_pose() {
        use std::sync::Arc;

        use mishmesh_document::{Animation, AnimationChannel, AnimationSampler, Node};
        use mishmesh_mesh::primitive::{AttributeData, ElementKind, Encoding, Values};
        use mishmesh_runtime::{Document, pack};
        use mishmesh_store::OrderKey;
        use serde_json::json;

        let data = |kind, values| {
            Arc::new(AttributeData {
                encoding: Encoding {
                    kind,
                    ..Encoding::default()
                },
                values: Values::F32(values),
            })
        };
        let mut document = Document::new();
        document.run("node.add", &json!({})).unwrap();
        let parent = *document.selection().last().unwrap();
        document.run("node.add", &json!({})).unwrap();
        let child = *document.selection().last().unwrap();
        let animation = document.with_transaction("Animate", |tx| {
            tx.set(Node::TRANSLATION, child, [0.0, 1.0, 0.0]).unwrap();
            let animation = tx.insert_row(Animation::default());
            let sampler = tx.insert_row(AnimationSampler {
                animation: Some(animation),
                order: OrderKey::first(),
                input: data(ElementKind::Scalar, vec![0.0, 2.0]),
                output: data(ElementKind::Vec3, vec![0.0, 0.0, 0.0, 4.0, 0.0, 0.0]),
                ..Default::default()
            });
            tx.insert_row(AnimationChannel {
                animation: Some(animation),
                order: OrderKey::first(),
                sampler: Some(sampler),
                target_node: Some(parent),
                ..Default::default()
            });
            animation
        });
        let at = |document: &Document| {
            super::world_matrix(document.store(), child)
                .w_axis
                .truncate()
        };
        assert_eq!(at(&document), Vec3::new(0.0, 1.0, 0.0), "rest pose");
        document
            .run(
                "playback.set_animation",
                &json!({ "animation": pack(animation).to_string() }),
            )
            .unwrap();
        document
            .run("playback.set_time", &json!({ "time": 1.0 }))
            .unwrap();
        document.update();
        assert_eq!(
            at(&document),
            Vec3::new(2.0, 1.0, 0.0),
            "the child goes with its posed parent"
        );
    }

    #[test]
    fn rays_hit_triangles_from_both_sides() {
        let (a, b, c) = (
            Vec3::new(-1.0, -1.0, 0.0),
            Vec3::new(1.0, -1.0, 0.0),
            Vec3::new(0.0, 1.0, 0.0),
        );
        assert_eq!(
            intersect_triangle(Vec3::new(0.0, 0.0, 5.0), Vec3::NEG_Z, a, b, c),
            Some(5.0)
        );
        assert_eq!(
            intersect_triangle(Vec3::new(0.0, 0.0, -2.0), Vec3::Z, a, b, c),
            Some(2.0)
        );
        assert_eq!(
            intersect_triangle(Vec3::new(3.0, 0.0, 5.0), Vec3::NEG_Z, a, b, c),
            None
        );
        assert_eq!(
            intersect_triangle(Vec3::new(0.0, 0.0, 5.0), Vec3::Z, a, b, c),
            None,
            "behind"
        );
    }

    #[test]
    fn instanced_meshes_draw_pick_and_frame_at_each_instance() {
        use std::sync::Arc;

        use mishmesh_document::{MeshInstances, Node, Primitive};
        use mishmesh_mesh::primitive::{AttributeData, ElementKind, Encoding, Values};
        use mishmesh_runtime::Document;
        use mishmesh_store::OrderKey;
        use serde_json::json;

        use crate::gizmo::Ray;

        let data = |kind, values: Vec<f32>| {
            Arc::new(AttributeData {
                encoding: Encoding {
                    kind,
                    ..Encoding::default()
                },
                values: Values::F32(values),
            })
        };
        let mut document = Document::new();
        document
            .run("node.add", &json!({ "name": "Trees" }))
            .unwrap();
        let node = *document.selection().last().unwrap();
        document.with_transaction("Instances", |tx| {
            let mesh = tx.insert_row(mishmesh_document::Mesh::default());
            tx.insert_row(Primitive {
                mesh: Some(mesh),
                order: OrderKey::first(),
                attributes: Arc::new(vec![(
                    "POSITION".into(),
                    data(
                        ElementKind::Vec3,
                        vec![-1., -1., 0., 1., -1., 0., 0., 1., 0.],
                    ),
                )]),
                ..Default::default()
            });
            tx.set(Node::MESH, node, Some(mesh)).unwrap();
            // Two instances: at x = 5, and at x = 10 twice as large.
            tx.insert_row(MeshInstances {
                node: Some(node),
                attributes: Arc::new(vec![
                    (
                        "SCALE".into(),
                        data(ElementKind::Vec3, vec![1., 1., 1., 2., 2., 2.]),
                    ),
                    (
                        "TRANSLATION".into(),
                        data(ElementKind::Vec3, vec![5., 0., 0., 10., 0., 0.]),
                    ),
                ]),
            });
        });
        let store = document.store();
        assert_eq!(
            super::extract(store).len(),
            2,
            "one draw per instance, none for the mesh itself"
        );
        let ray = |x: f32, y: f32| Ray {
            origin: Vec3::new(x, y, 10.0),
            direction: Vec3::NEG_Z,
        };
        assert_eq!(super::pick(store, &ray(5.0, 0.0)), Some(node));
        // Inside the doubled triangle only: an unscaled one would end at x = 11.
        assert_eq!(
            super::pick(store, &ray(11.5, -1.5)),
            Some(node),
            "the larger instance"
        );
        assert_eq!(
            super::pick(store, &ray(0.0, 0.0)),
            None,
            "not where the mesh itself is"
        );
        let (min, max) = super::bounds(store).unwrap();
        assert!((min - Vec3::new(4.0, -2.0, 0.0)).length() < 1e-5, "{min}");
        assert!((max - Vec3::new(12.0, 2.0, 0.0)).length() < 1e-5, "{max}");
    }
}
