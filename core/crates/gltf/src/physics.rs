//! `KHR_implicit_shapes` and `KHR_physics_rigid_bodies` (ADR-0029) between their JSON and the
//! document's physics tables.

use std::collections::HashMap;
use std::sync::Arc;

use mishmesh_document::{
    Collider, CollisionFilter, Combine, Mesh, Node, NodeJoint, PhysicsJoint, PhysicsMaterial,
    RigidBody, Shape, ShapeKind, Trigger,
};
use mishmesh_store::{Handle, Read, Transaction};
use serde_json::{Map, Value, json};

pub const SHAPES: &str = "KHR_implicit_shapes";
pub const RIGID_BODIES: &str = "KHR_physics_rigid_bodies";

fn number(value: &Value, key: &str, default: f32) -> f32 {
    value
        .get(key)
        .and_then(Value::as_f64)
        .map_or(default, |v| v as f32)
}

pub(crate) fn vector<const N: usize>(value: &Value, key: &str, default: [f32; N]) -> [f32; N] {
    let Some(array) = value.get(key).and_then(Value::as_array) else {
        return default;
    };
    let mut out = default;
    for (i, v) in array.iter().take(N).enumerate() {
        out[i] = v.as_f64().unwrap_or(f64::from(default[i])) as f32;
    }
    out
}

fn strings(value: &Value, key: &str) -> Arc<Vec<String>> {
    Arc::new(
        value
            .get(key)
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(|s| s.as_str().map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default(),
    )
}

fn extras_of(value: &Value) -> mishmesh_document::Extras {
    value.get("extras").cloned().map(Arc::new)
}

fn extensions_of(value: &Value) -> mishmesh_document::Extensions {
    value
        .get("extensions")
        .and_then(Value::as_object)
        .cloned()
        .map(Arc::new)
}

fn combine(value: &Value, key: &str) -> Combine {
    match value.get(key).and_then(Value::as_str) {
        Some("minimum") => Combine::Minimum,
        Some("maximum") => Combine::Maximum,
        Some("multiply") => Combine::Multiply,
        _ => Combine::Average,
    }
}

fn combine_json(c: Combine) -> &'static str {
    match c {
        Combine::Average => "average",
        Combine::Minimum => "minimum",
        Combine::Maximum => "maximum",
        Combine::Multiply => "multiply",
    }
}

/// A shape of the root list: implicit, or a mesh (glTF 2.1's `mesh` and `convexMesh` shapes,
/// `true` for convex).
#[derive(Clone, Copy, Debug)]
pub(crate) enum ShapeRef {
    Implicit(Handle<Shape>),
    Mesh(Handle<Mesh>, bool),
}

/// The root lists, in file order, for nodes to refer to.
#[derive(Default)]
pub(crate) struct Roots {
    shapes: Vec<Option<ShapeRef>>,
    materials: Vec<Handle<PhysicsMaterial>>,
    filters: Vec<Handle<CollisionFilter>>,
    joints: Vec<Handle<PhysicsJoint>>,
}

impl Roots {
    /// The shape at `index` in the root list.
    pub(crate) fn shape(&self, index: usize) -> Option<ShapeRef> {
        self.shapes.get(index).copied().flatten()
    }
}

/// Imports the root-level shapes, physics materials, collision filters and joint definitions.
/// Shapes are glTF 2.1's core `shapes` when the file has them, else `KHR_implicit_shapes`'.
pub(crate) fn import_roots(
    tx: &mut Transaction<'_>,
    extensions: Option<&Map<String, Value>>,
    core_shapes: &[Value],
    meshes: &[Handle<Mesh>],
) -> Roots {
    let mut roots = Roots::default();
    let list = |name: &str, key: &str| -> Vec<Value> {
        extensions
            .and_then(|e| e.get(name)?.get(key)?.as_array().cloned())
            .unwrap_or_default()
    };
    let shapes = if core_shapes.is_empty() {
        list(SHAPES, "shapes")
    } else {
        core_shapes.to_vec()
    };
    for shape in shapes {
        let kind = shape.get("type").and_then(Value::as_str).unwrap_or("box");
        if let "mesh" | "convexMesh" = kind {
            let mesh = shape
                .get(kind)
                .and_then(|params| params.get("mesh")?.as_u64())
                .and_then(|i| meshes.get(i as usize).copied());
            roots
                .shapes
                .push(mesh.map(|mesh| ShapeRef::Mesh(mesh, kind == "convexMesh")));
            continue;
        }
        let params = shape.get(kind).cloned().unwrap_or(Value::Null);
        let defaults = Shape::default();
        let mut row = Shape {
            name: shape.get("name").and_then(Value::as_str).map(str::to_owned),
            extras: extras_of(&shape),
            extensions: extensions_of(&shape),
            ..defaults.clone()
        };
        match kind {
            "sphere" => {
                row.kind = ShapeKind::Sphere;
                row.radius = number(&params, "radius", defaults.radius);
            }
            "capsule" | "cylinder" => {
                row.kind = if kind == "capsule" {
                    ShapeKind::Capsule
                } else {
                    ShapeKind::Cylinder
                };
                row.height = number(&params, "height", defaults.height);
                row.radius_top = number(&params, "radiusTop", defaults.radius_top);
                row.radius_bottom = number(&params, "radiusBottom", defaults.radius_bottom);
            }
            // Endless along a side it gives no size for.
            "plane" => {
                row.kind = ShapeKind::Plane;
                row.size = [
                    number(&params, "sizeX", 0.0),
                    0.0,
                    number(&params, "sizeZ", 0.0),
                ];
                row.double_sided = params
                    .get("doubleSided")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
            }
            _ => {
                row.kind = ShapeKind::Box;
                row.size = vector(&params, "size", defaults.size);
            }
        }
        roots
            .shapes
            .push(Some(ShapeRef::Implicit(tx.insert_row(row))));
    }
    for material in list(RIGID_BODIES, "physicsMaterials") {
        roots.materials.push(
            tx.insert_row(PhysicsMaterial {
                name: material
                    .get("name")
                    .and_then(Value::as_str)
                    .map(str::to_owned),
                static_friction: number(&material, "staticFriction", 0.6),
                dynamic_friction: number(&material, "dynamicFriction", 0.6),
                restitution: number(&material, "restitution", 0.0),
                friction_combine: combine(&material, "frictionCombine"),
                restitution_combine: combine(&material, "restitutionCombine"),
                extras: extras_of(&material),
                extensions: extensions_of(&material),
            }),
        );
    }
    for filter in list(RIGID_BODIES, "collisionFilters") {
        roots.filters.push(
            tx.insert_row(CollisionFilter {
                name: filter
                    .get("name")
                    .and_then(Value::as_str)
                    .map(str::to_owned),
                systems: strings(&filter, "collisionSystems"),
                collide_with: strings(&filter, "collideWithSystems"),
                not_collide_with: strings(&filter, "notCollideWithSystems"),
                extras: extras_of(&filter),
                extensions: extensions_of(&filter),
            }),
        );
    }
    for joint in list(RIGID_BODIES, "physicsJoints") {
        let mut definition = joint.as_object().cloned().unwrap_or_default();
        let name = definition
            .remove("name")
            .and_then(|n| n.as_str().map(str::to_owned));
        let extras = definition.remove("extras").map(Arc::new);
        let extensions = definition
            .remove("extensions")
            .and_then(|e| e.as_object().cloned())
            .map(Arc::new);
        roots.joints.push(tx.insert_row(PhysicsJoint {
            name,
            definition: (!definition.is_empty()).then(|| Arc::new(Value::Object(definition))),
            extras,
            extensions,
        }));
    }
    roots
}

/// A collider's or trigger's geometry: an implicit shape, or a mesh (convex hull or not) in the
/// node's space. Drafts of the extension named a node whose mesh it was; that node's mesh is
/// taken.
fn geometry(
    tx: &Transaction<'_>,
    value: &Value,
    roots: &Roots,
    nodes: &[Handle<Node>],
    meshes: &[Handle<Mesh>],
) -> (Option<Handle<Shape>>, Option<Handle<Mesh>>, bool) {
    let Some(geometry) = value.get("geometry") else {
        return (None, None, false);
    };
    let index = |key: &str| {
        geometry
            .get(key)
            .and_then(Value::as_u64)
            .map(|i| i as usize)
    };
    let convex_hull = geometry
        .get("convexHull")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    // glTF 2.1's `mesh` and `convexMesh` shapes are the extension's own mesh geometry.
    match index("shape").and_then(|i| roots.shape(i)) {
        Some(ShapeRef::Mesh(mesh, convex)) => return (None, Some(mesh), convex),
        Some(ShapeRef::Implicit(shape)) => return (Some(shape), None, convex_hull),
        None => {}
    }
    (
        None,
        index("mesh")
            .and_then(|i| meshes.get(i).copied())
            .or_else(|| {
                let node = index("node").and_then(|i| nodes.get(i).copied())?;
                tx.get(Node::MESH, node).ok().copied().flatten()
            }),
        convex_hull,
    )
}

/// Imports a node's `KHR_physics_rigid_bodies`, once every node exists (it names others).
pub(crate) fn import_node(
    tx: &mut Transaction<'_>,
    node: Handle<Node>,
    value: &Value,
    roots: &Roots,
    nodes: &[Handle<Node>],
    meshes: &[Handle<Mesh>],
) {
    let index = |v: &Value, key: &str| v.get(key).and_then(Value::as_u64).map(|i| i as usize);
    if let Some(motion) = value.get("motion") {
        tx.insert_row(RigidBody {
            node: Some(node),
            is_kinematic: motion
                .get("isKinematic")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            mass: motion.get("mass").and_then(Value::as_f64).map(|m| m as f32),
            center_of_mass: vector(motion, "centerOfMass", [0.0; 3]),
            inertia_diagonal: motion
                .get("inertiaDiagonal")
                .map(|_| vector(motion, "inertiaDiagonal", [1.0; 3])),
            inertia_orientation: vector(motion, "inertiaOrientation", [0.0, 0.0, 0.0, 1.0]),
            linear_velocity: vector(motion, "linearVelocity", [0.0; 3]),
            angular_velocity: vector(motion, "angularVelocity", [0.0; 3]),
            gravity_factor: number(motion, "gravityFactor", 1.0),
        });
    }
    if let Some(collider) = value.get("collider") {
        let (shape, mesh, convex_hull) = geometry(tx, collider, roots, nodes, meshes);
        tx.insert_row(Collider {
            node: Some(node),
            shape,
            mesh,
            convex_hull,
            material: index(collider, "physicsMaterial")
                .and_then(|i| roots.materials.get(i).copied()),
            filter: index(collider, "collisionFilter").and_then(|i| roots.filters.get(i).copied()),
        });
    }
    if let Some(trigger) = value.get("trigger") {
        let (shape, mesh, convex_hull) = geometry(tx, trigger, roots, nodes, meshes);
        tx.insert_row(Trigger {
            node: Some(node),
            shape,
            mesh,
            convex_hull,
            filter: index(trigger, "collisionFilter").and_then(|i| roots.filters.get(i).copied()),
            nodes: trigger.get("nodes").cloned().map(Arc::new),
        });
    }
    if let Some(joint) = value.get("joint") {
        tx.insert_row(NodeJoint {
            node: Some(node),
            connected: index(joint, "connectedNode").and_then(|i| nodes.get(i).copied()),
            joint: index(joint, "joint").and_then(|i| roots.joints.get(i).copied()),
            enable_collision: joint
                .get("enableCollision")
                .and_then(Value::as_bool)
                .unwrap_or(false),
        });
    }
}

/// Each root list's rows by their index in the file being written.
pub(crate) struct Indices {
    shapes: HashMap<Handle<Shape>, usize>,
    materials: HashMap<Handle<PhysicsMaterial>, usize>,
    filters: HashMap<Handle<CollisionFilter>, usize>,
    joints: HashMap<Handle<PhysicsJoint>, usize>,
}

impl Indices {
    /// A shape's index in the root list.
    pub(crate) fn shape(&self, shape: Handle<Shape>) -> Option<usize> {
        self.shapes.get(&shape).copied()
    }
}

fn named(
    mut object: Map<String, Value>,
    name: &Option<String>,
    extras: &mishmesh_document::Extras,
    extensions: &mishmesh_document::Extensions,
) -> Value {
    if let Some(name) = name {
        object.insert("name".into(), json!(name));
    }
    if let Some(extras) = extras {
        object.insert("extras".into(), (**extras).clone());
    }
    if let Some(extensions) = extensions {
        object.insert("extensions".into(), Value::Object((**extensions).clone()));
    }
    Value::Object(object)
}

/// The root extensions (each `None` if the document has nothing for it) and the rows' indices.
pub(crate) fn export_roots(read: &impl Read) -> (Option<Value>, Option<Value>, Indices) {
    fn rows<T: mishmesh_store::Table>(read: &impl Read) -> Vec<Handle<T>> {
        if read.has_table::<T>() {
            read.rows::<T>().collect()
        } else {
            Vec::new()
        }
    }
    let shapes: Vec<Handle<Shape>> = rows(read);
    let materials: Vec<Handle<PhysicsMaterial>> = rows(read);
    let filters: Vec<Handle<CollisionFilter>> = rows(read);
    let joints: Vec<Handle<PhysicsJoint>> = rows(read);
    let shape_json: Vec<Value> = shapes
        .iter()
        .filter_map(|&h| read.get_row(h).ok())
        .map(|s| {
            let (kind, params) = match s.kind {
                ShapeKind::Box => ("box", json!({ "size": s.size })),
                ShapeKind::Sphere => ("sphere", json!({ "radius": s.radius })),
                ShapeKind::Capsule => ("capsule", json!({ "height": s.height, "radiusTop": s.radius_top, "radiusBottom": s.radius_bottom })),
                ShapeKind::Cylinder => ("cylinder", json!({ "height": s.height, "radiusTop": s.radius_top, "radiusBottom": s.radius_bottom })),
                ShapeKind::Plane => {
                    let mut plane = Map::new();
                    if s.size[0] > 0.0 {
                        plane.insert("sizeX".into(), json!(s.size[0]));
                    }
                    if s.size[2] > 0.0 {
                        plane.insert("sizeZ".into(), json!(s.size[2]));
                    }
                    if s.double_sided {
                        plane.insert("doubleSided".into(), json!(true));
                    }
                    ("plane", Value::Object(plane))
                }
            };
            let mut object = Map::new();
            object.insert("type".into(), json!(kind));
            object.insert(kind.into(), params);
            named(object, &s.name, &s.extras, &s.extensions)
        })
        .collect();
    let material_json: Vec<Value> = materials
        .iter()
        .filter_map(|&h| read.get_row(h).ok())
        .map(|m| {
            let object = json!({
                "staticFriction": m.static_friction,
                "dynamicFriction": m.dynamic_friction,
                "restitution": m.restitution,
                "frictionCombine": combine_json(m.friction_combine),
                "restitutionCombine": combine_json(m.restitution_combine),
            });
            named(
                object.as_object().cloned().unwrap_or_default(),
                &m.name,
                &m.extras,
                &m.extensions,
            )
        })
        .collect();
    let filter_json: Vec<Value> = filters
        .iter()
        .filter_map(|&h| read.get_row(h).ok())
        .map(|f| {
            let mut object = Map::new();
            object.insert("collisionSystems".into(), json!(*f.systems));
            if !f.collide_with.is_empty() {
                object.insert("collideWithSystems".into(), json!(*f.collide_with));
            }
            if !f.not_collide_with.is_empty() {
                object.insert("notCollideWithSystems".into(), json!(*f.not_collide_with));
            }
            named(object, &f.name, &f.extras, &f.extensions)
        })
        .collect();
    let joint_json: Vec<Value> = joints
        .iter()
        .filter_map(|&h| read.get_row(h).ok())
        .map(|j| {
            let object = j
                .definition
                .as_deref()
                .and_then(Value::as_object)
                .cloned()
                .unwrap_or_default();
            named(object, &j.name, &j.extras, &j.extensions)
        })
        .collect();
    let shapes_extension = (!shape_json.is_empty()).then(|| json!({ "shapes": shape_json }));
    let mut bodies = Map::new();
    if !material_json.is_empty() {
        bodies.insert("physicsMaterials".into(), json!(material_json));
    }
    if !filter_json.is_empty() {
        bodies.insert("collisionFilters".into(), json!(filter_json));
    }
    if !joint_json.is_empty() {
        bodies.insert("physicsJoints".into(), json!(joint_json));
    }
    fn index<T>(rows: Vec<Handle<T>>) -> HashMap<Handle<T>, usize> {
        rows.into_iter().enumerate().map(|(i, h)| (h, i)).collect()
    }
    (
        shapes_extension,
        (!bodies.is_empty()).then_some(Value::Object(bodies)),
        Indices {
            shapes: index(shapes),
            materials: index(materials),
            filters: index(filters),
            joints: index(joints),
        },
    )
}

/// A node's `KHR_physics_rigid_bodies`, if it has any physics. `node_index` and `mesh_index`
/// give other nodes' and meshes' indices in the file. With `mesh_shape` (glTF 2.1 output), mesh
/// geometry names the core `mesh` or `convexMesh` shape it gives.
pub(crate) fn export_node(
    read: &impl Read,
    node: Handle<Node>,
    indices: &Indices,
    node_index: &dyn Fn(Handle<Node>) -> Option<u32>,
    mesh_index: &dyn Fn(Handle<Mesh>) -> Option<u32>,
    mesh_shape: Option<&dyn Fn(Handle<Mesh>, bool) -> Option<u32>>,
) -> Option<Value> {
    let mut object = Map::new();
    let geometry = |shape: Option<Handle<Shape>>, mesh: Option<Handle<Mesh>>, convex: bool| {
        let mut g = Map::new();
        if let Some(i) = shape.and_then(|s| indices.shapes.get(&s)) {
            g.insert("shape".into(), json!(i));
        }
        if let (Some(mesh), Some(mesh_shape)) = (mesh, mesh_shape) {
            if let Some(i) = mesh_shape(mesh, convex) {
                g.insert("shape".into(), json!(i));
            }
        } else if let Some(i) = mesh.and_then(mesh_index) {
            g.insert("mesh".into(), json!(i));
            if convex {
                g.insert("convexHull".into(), json!(true));
            }
        }
        Value::Object(g)
    };
    if let Some(row) = read
        .has_table::<RigidBody>()
        .then(|| read.rows_by(RigidBody::NODE, node).next())
        .flatten()
        && let Ok(m) = read.get_row(row)
    {
        let mut motion = Map::new();
        if m.is_kinematic {
            motion.insert("isKinematic".into(), json!(true));
        }
        if let Some(mass) = m.mass {
            motion.insert("mass".into(), json!(mass));
        }
        if m.center_of_mass != [0.0; 3] {
            motion.insert("centerOfMass".into(), json!(m.center_of_mass));
        }
        if let Some(inertia) = m.inertia_diagonal {
            motion.insert("inertiaDiagonal".into(), json!(inertia));
            motion.insert("inertiaOrientation".into(), json!(m.inertia_orientation));
        }
        if m.linear_velocity != [0.0; 3] {
            motion.insert("linearVelocity".into(), json!(m.linear_velocity));
        }
        if m.angular_velocity != [0.0; 3] {
            motion.insert("angularVelocity".into(), json!(m.angular_velocity));
        }
        if m.gravity_factor != 1.0 {
            motion.insert("gravityFactor".into(), json!(m.gravity_factor));
        }
        object.insert("motion".into(), Value::Object(motion));
    }
    if let Some(row) = read
        .has_table::<Collider>()
        .then(|| read.rows_by(Collider::NODE, node).next())
        .flatten()
        && let Ok(c) = read.get_row(row)
    {
        let mut collider = Map::new();
        collider.insert("geometry".into(), geometry(c.shape, c.mesh, c.convex_hull));
        if let Some(i) = c.material.and_then(|m| indices.materials.get(&m)) {
            collider.insert("physicsMaterial".into(), json!(i));
        }
        if let Some(i) = c.filter.and_then(|f| indices.filters.get(&f)) {
            collider.insert("collisionFilter".into(), json!(i));
        }
        object.insert("collider".into(), Value::Object(collider));
    }
    if let Some(row) = read
        .has_table::<Trigger>()
        .then(|| read.rows_by(Trigger::NODE, node).next())
        .flatten()
        && let Ok(t) = read.get_row(row)
    {
        let mut trigger = Map::new();
        if let Some(nodes) = &t.nodes {
            trigger.insert("nodes".into(), (**nodes).clone());
        } else {
            trigger.insert("geometry".into(), geometry(t.shape, t.mesh, t.convex_hull));
        }
        if let Some(i) = t.filter.and_then(|f| indices.filters.get(&f)) {
            trigger.insert("collisionFilter".into(), json!(i));
        }
        object.insert("trigger".into(), Value::Object(trigger));
    }
    if let Some(row) = read
        .has_table::<NodeJoint>()
        .then(|| read.rows_by(NodeJoint::NODE, node).next())
        .flatten()
        && let Ok(j) = read.get_row(row)
    {
        let mut joint = Map::new();
        if let Some(i) = j.connected.and_then(node_index) {
            joint.insert("connectedNode".into(), json!(i));
        }
        if let Some(i) = j.joint.and_then(|d| indices.joints.get(&d)) {
            joint.insert("joint".into(), json!(i));
        }
        if j.enable_collision {
            joint.insert("enableCollision".into(), json!(true));
        }
        object.insert("joint".into(), Value::Object(joint));
    }
    (!object.is_empty()).then_some(Value::Object(object))
}
