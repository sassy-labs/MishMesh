//! Simulating the document's rigid bodies with Rapier (ADR-0029).
//!
//! Starting the simulation builds a Rapier world from the shown scene: a body for each node with
//! a [`RigidBody`] (dynamic, or kinematic: moving at its velocity, as if of infinite mass), a
//! fixed one for a collider no rigid body owns, and a collider for each [`Collider`] (attached to
//! the nearest rigid body at or above its node) and [`Trigger`] (a sensor). Velocities are in the
//! node's space. Shapes take the node's scale; a mesh geometry is in its node's space, as a
//! convex hull or a triangle mesh. Physics materials give friction and restitution and how they
//! combine, collision filters the groups that collide. A joint connects the bodies owning its two
//! nodes, each framed by its node, its definition's limits locking or limiting axes and its
//! drives becoming motors.
//!
//! Like playback (ADR-0016), the simulation is viewing state: each step writes the moved nodes'
//! local transforms into [`PhysicsPose`] (a session table the pose reads, after the animation's),
//! never the document. Stopping clears them; `physics.apply` writes them into the nodes' own
//! transforms as one undo step.

use std::collections::HashMap;

use mishmesh_document::{
    Collider, CollisionFilter, Combine, Mesh, Node, NodeJoint, PhysicsJoint, PhysicsMaterial,
    Primitive, RigidBody, Shape, ShapeKind, Trigger,
};
use mishmesh_store::{Handle, Read, Table, Transaction};
use rapier3d::prelude::*;
use serde_json::Value;

use crate::command::{Command, CommandError, CommandInfo, Context, Registry};

/// A node the simulation moves, at its local translation and rotation now. Session state.
#[derive(Table, Clone, Debug, Default, PartialEq)]
#[table(class = Session)]
pub struct PhysicsPose {
    #[index]
    pub node: Option<Handle<Node>>,
    pub translation: [f32; 3],
    pub rotation: [f32; 4],
}

/// A node's pose from the simulation, if it's running and moving the node.
pub fn pose_of(read: &impl Read, node: Handle<Node>) -> Option<([f32; 3], [f32; 4])> {
    if !read.has_table::<PhysicsPose>() {
        return None;
    }
    let row = read.rows_by(PhysicsPose::NODE, node).next()?;
    let pose = read.get_row(row).ok()?;
    Some((pose.translation, pose.rotation))
}

pub(crate) fn register(registry: &mut Registry) {
    registry.register(Apply);
}

type V = rapier3d::math::Vector;
/// How thick a plane collider is, other than an endless one-sided one.
const PLANE_THICKNESS: f32 = 0.01;
type Q = rapier3d::math::Rotation;

/// A node's transform in the world, as translation, rotation and scale (shear ignored), at its
/// shown pose.
fn world(read: &impl Read, node: Handle<Node>) -> (V, Q, V) {
    let mut chain = Vec::new();
    let mut at = Some(node);
    for _ in 0..256 {
        let Some(n) = at else { break };
        chain.push(n);
        at = read.get(Node::PARENT, n).ok().copied().flatten();
    }
    let (mut t, mut r, mut s) = (V::ZERO, Q::IDENTITY, V::ONE);
    for &n in chain.iter().rev() {
        let (lt, lr, ls) = crate::anim::posed_trs(read, n);
        let (lt, lr, ls) = (V::from(lt), Q::from_array(lr).normalize(), V::from(ls));
        t += r * (s * lt);
        r = (r * lr).normalize();
        s *= ls;
    }
    (t, r, s)
}

/// The nodes of the shown scene, roots first.
fn shown(read: &impl Read) -> Vec<Handle<Node>> {
    let Some(scene) = crate::scenes::shown_scene(read) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let mut stack: Vec<Handle<Node>> = read
        .rows_by_ordered(
            mishmesh_document::SceneRoot::SCENE,
            scene,
            mishmesh_document::SceneRoot::ORDER,
        )
        .into_iter()
        .filter_map(|root| {
            read.get(mishmesh_document::SceneRoot::NODE, root)
                .ok()
                .copied()
                .flatten()
        })
        .collect();
    stack.reverse();
    while let Some(node) = stack.pop() {
        out.push(node);
        let mut children = read.rows_by_ordered(Node::PARENT, node, Node::ORDER);
        children.reverse();
        stack.extend(children);
    }
    out
}

fn combine(c: Combine) -> CoefficientCombineRule {
    match c {
        Combine::Average => CoefficientCombineRule::Average,
        Combine::Minimum => CoefficientCombineRule::Min,
        Combine::Maximum => CoefficientCombineRule::Max,
        Combine::Multiply => CoefficientCombineRule::Multiply,
    }
}

/// A mesh's triangles' corners, in its node's space.
fn mesh_points(read: &impl Read, mesh: Handle<Mesh>) -> (Vec<[f32; 3]>, Vec<[u32; 3]>) {
    let mut points = Vec::new();
    let mut triangles = Vec::new();
    for primitive in read.rows_by(Primitive::MESH, mesh) {
        let Ok(p) = read.get_row(primitive) else {
            continue;
        };
        let Some((_, positions)) = p.attributes.iter().find(|(name, _)| name == "POSITION") else {
            continue;
        };
        let base = points.len() as u32;
        let count = positions.count();
        for i in 0..count {
            points.push([0, 1, 2].map(|c| positions.values.get(i * 3 + c) as f32));
        }
        let index = |i: usize| -> u32 {
            match &p.indices {
                Some(indices) => indices.values.get(i) as u32,
                None => i as u32,
            }
        };
        let corners = p.indices.as_ref().map_or(count, |i| i.count());
        for t in 0..corners / 3 {
            triangles.push([
                base + index(t * 3),
                base + index(t * 3 + 1),
                base + index(t * 3 + 2),
            ]);
        }
    }
    (points, triangles)
}

/// A collider or trigger's geometry as a Rapier collider: `node`'s shape, or its mesh in its
/// space, with `body_pose` the body's frame and `scale` the node's world scale.
fn shape_collider(
    read: &impl Read,
    node: Handle<Node>,
    shape: Option<Handle<Shape>>,
    mesh: Option<Handle<Mesh>>,
    convex_hull: bool,
    scale: V,
    body_pose: (V, Q),
) -> Option<ColliderBuilder> {
    if let Some(shape) = shape.and_then(|s| read.get_row(s).ok()) {
        let s = scale.abs();
        let across = s.x.max(s.z);
        return Some(match shape.kind {
            ShapeKind::Box => ColliderBuilder::cuboid(
                shape.size[0] * 0.5 * s.x,
                shape.size[1] * 0.5 * s.y,
                shape.size[2] * 0.5 * s.z,
            ),
            ShapeKind::Sphere => ColliderBuilder::ball(shape.radius * s.max_element()),
            ShapeKind::Capsule => ColliderBuilder::capsule_y(
                shape.height * 0.5 * s.y,
                shape.radius_top.max(shape.radius_bottom) * across,
            ),
            ShapeKind::Cylinder => ColliderBuilder::cylinder(
                shape.height * 0.5 * s.y,
                shape.radius_top.max(shape.radius_bottom) * across,
            ),
            // An endless one-sided plane is solid below; otherwise a thin slab, endless sides
            // reaching far.
            ShapeKind::Plane
                if !shape.double_sided && shape.size[0] <= 0.0 && shape.size[2] <= 0.0 =>
            {
                ColliderBuilder::halfspace(rapier3d::na::Unit::new_unchecked(V::Y))
            }
            ShapeKind::Plane => {
                let half = |size: f32, scale: f32| {
                    if size > 0.0 { size * 0.5 * scale } else { 1e5 }
                };
                ColliderBuilder::cuboid(
                    half(shape.size[0], s.x),
                    PLANE_THICKNESS * 0.5,
                    half(shape.size[2], s.z),
                )
            }
        });
    }
    // The mesh, its points carried from the node's space into the body's frame.
    let mesh = mesh.filter(|&m| read.contains(m))?;
    let (points, triangles) = mesh_points(read, mesh);
    if points.is_empty() {
        return None;
    }
    let (t, r, s) = world(read, node);
    let (body_t, body_r) = body_pose;
    let inverse = body_r.inverse();
    let local: Vec<V> = points
        .iter()
        .map(|&p| inverse * ((t + r * (s * V::from(p))) - body_t))
        .collect();
    if convex_hull {
        ColliderBuilder::convex_hull(&local)
    } else {
        // Contacts take the neighbouring triangles into account, so a ball rolling across the
        // edges between them doesn't catch on them. Two-sided: a mesh is solid from either side,
        // whichever way its triangles face.
        ColliderBuilder::trimesh_with_flags(
            local,
            triangles,
            rapier3d::prelude::TriMeshFlags::FIX_INTERNAL_EDGES_TWO_SIDED,
        )
        .ok()
    }
}

/// A body that moves, its node, and the node's parent's world translation, rotation and scale.
type Moving = (RigidBodyHandle, Handle<Node>, (V, Q, V));

/// A joint definition's limits and drives as a Rapier joint: an axis whose limit has the same
/// minimum and maximum is locked, one with a range is limited, one without a limit is free; a
/// drive becomes a motor (spring to its position target, at its velocity target).
fn joint(definition: Option<&Value>) -> GenericJointBuilder {
    const LINEAR: [JointAxis; 3] = [JointAxis::LinX, JointAxis::LinY, JointAxis::LinZ];
    const ANGULAR: [JointAxis; 3] = [JointAxis::AngX, JointAxis::AngY, JointAxis::AngZ];
    let mask = |axis: JointAxis| match axis {
        JointAxis::LinX => JointAxesMask::LIN_X,
        JointAxis::LinY => JointAxesMask::LIN_Y,
        JointAxis::LinZ => JointAxesMask::LIN_Z,
        JointAxis::AngX => JointAxesMask::ANG_X,
        JointAxis::AngY => JointAxesMask::ANG_Y,
        JointAxis::AngZ => JointAxesMask::ANG_Z,
    };
    let number = |v: &Value, key: &str| v.get(key).and_then(Value::as_f64).map(|x| x as f32);
    let axes = |v: &Value, key: &str, of: [JointAxis; 3]| -> Vec<JointAxis> {
        v.get(key)
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(|i| of.get(i.as_u64()? as usize).copied())
                    .collect()
            })
            .unwrap_or_default()
    };
    let limits = definition
        .and_then(|d| d.get("limits"))
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let mut locked = JointAxesMask::empty();
    let mut ranges = Vec::new();
    for limit in &limits {
        let (min, max) = (
            number(limit, "min").unwrap_or(f32::NEG_INFINITY),
            number(limit, "max").unwrap_or(f32::INFINITY),
        );
        for axis in
            axes(limit, "linearAxes", LINEAR)
                .into_iter()
                .chain(axes(limit, "angularAxes", ANGULAR))
        {
            if (max - min).abs() < 1e-6 {
                locked |= mask(axis);
            } else {
                ranges.push((axis, [min, max]));
            }
        }
    }
    let mut builder = GenericJointBuilder::new(locked);
    for (axis, range) in ranges {
        builder = builder.limits(axis, range);
    }
    for drive in definition
        .and_then(|d| d.get("drives"))
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let of = if drive.get("type").and_then(Value::as_str) == Some("angular") {
            ANGULAR
        } else {
            LINEAR
        };
        let Some(axis) = drive
            .get("axis")
            .and_then(Value::as_u64)
            .and_then(|i| of.get(i as usize).copied())
        else {
            continue;
        };
        builder = builder.set_motor(
            axis,
            number(drive, "positionTarget").unwrap_or(0.0),
            number(drive, "velocityTarget").unwrap_or(0.0),
            number(drive, "stiffness").unwrap_or(0.0),
            number(drive, "damping").unwrap_or(0.0),
        );
        if let Some(force) = number(drive, "maxForce") {
            builder = builder.motor_max_force(axis, force);
        }
    }
    builder
}

/// A running simulation: Rapier's world and which body moves which node.
pub(crate) struct Simulation {
    bodies: RigidBodySet,
    colliders: ColliderSet,
    impulse_joints: ImpulseJointSet,
    multibody_joints: MultibodyJointSet,
    soft_bodies: SoftBodySet,
    pipeline: PhysicsPipeline,
    islands: IslandManager,
    broad_phase: DefaultBroadPhase,
    narrow_phase: NarrowPhase,
    ccd: CCDSolver,
    parameters: IntegrationParameters,
    /// The bodies that move, their nodes and the nodes' parents' world transforms.
    moving: Vec<Moving>,
    /// Time not yet simulated, below a step.
    pending: f32,
}

/// The simulation's step: Rapier's default, sixty a second.
const STEP: f32 = 1.0 / 60.0;

impl Simulation {
    pub(crate) fn new(read: &impl Read) -> Self {
        let mut bodies = RigidBodySet::new();
        let mut colliders = ColliderSet::new();
        let nodes = shown(read);
        let has = |table: bool| table;
        let bodies_of: HashMap<Handle<Node>, RigidBody> = if has(read.has_table::<RigidBody>()) {
            nodes
                .iter()
                .filter_map(|&n| {
                    Some((
                        n,
                        read.get_row(read.rows_by(RigidBody::NODE, n).next()?)
                            .ok()?,
                    ))
                })
                .collect()
        } else {
            HashMap::new()
        };
        // Collision systems by name, a bit each (Rapier has 32).
        let mut systems: HashMap<String, u32> = HashMap::new();
        let mut bit = |name: &String| -> u32 {
            let next = systems.len() as u32;
            1 << (*systems.entry(name.clone()).or_insert(next.min(31)))
        };
        let mut groups = |filter: Option<Handle<CollisionFilter>>| -> InteractionGroups {
            let Some(f) = filter.and_then(|f| read.get_row(f).ok()) else {
                return InteractionGroups::all();
            };
            let member: u32 = f.systems.iter().map(&mut bit).fold(0, |a, b| a | b);
            let with: u32 = f.collide_with.iter().map(&mut bit).fold(0, |a, b| a | b);
            let without: u32 = f
                .not_collide_with
                .iter()
                .map(&mut bit)
                .fold(0, |a, b| a | b);
            let filter = if with != 0 { with } else { !without };
            InteractionGroups::new(
                Group::from_bits_truncate(if member == 0 { u32::MAX } else { member }),
                Group::from_bits_truncate(filter),
                InteractionTestMode::And,
            )
        };

        let mut handles: HashMap<Handle<Node>, (RigidBodyHandle, (V, Q))> = HashMap::new();
        let mut moving = Vec::new();
        // In the scene's order, so a file simulates the same way every time (the solver works
        // through bodies in the order they're added).
        for (node, body) in nodes.iter().filter_map(|n| Some((*n, bodies_of.get(n)?))) {
            let (t, r, _) = world(read, node);
            // A kinematic body keeps its velocity: it moves at it, pushing what it meets.
            let builder = if body.is_kinematic {
                RigidBodyBuilder::kinematic_velocity_based()
            } else {
                RigidBodyBuilder::dynamic()
            };
            // Velocities are in the node's space.
            let mut builder = builder
                .pose(Pose::from_parts(t, r))
                .linvel(r * V::from(body.linear_velocity))
                .angvel(r * V::from(body.angular_velocity))
                .gravity_scale(body.gravity_factor);
            if let Some(mass) = body.mass {
                builder = builder.additional_mass(mass.max(0.0));
            }
            let handle = bodies.insert(builder);
            handles.insert(node, (handle, (t, r)));
            let parent = read.get(Node::PARENT, node).ok().copied().flatten();
            let parent_world = parent.map_or((V::ZERO, Q::IDENTITY, V::ONE), |p| world(read, p));
            moving.push((handle, node, parent_world));
        }
        // The rigid body a collider at `node` belongs to: its own or its nearest ancestor's.
        let owner = |node: Handle<Node>| {
            let mut at = Some(node);
            for _ in 0..256 {
                let n = at?;
                if bodies_of.contains_key(&n) {
                    return Some(n);
                }
                at = read.get(Node::PARENT, n).ok().copied().flatten();
            }
            None
        };
        let place = |node: Handle<Node>,
                     builder: ColliderBuilder,
                     bodies: &mut RigidBodySet,
                     colliders: &mut ColliderSet,
                     handles: &HashMap<Handle<Node>, (RigidBodyHandle, (V, Q))>,
                     from_mesh: bool| {
            let (t, r, _) = world(read, node);
            match owner(node).and_then(|o| handles.get(&o).copied()) {
                Some((body, (bt, br))) => {
                    // In the body's frame (a mesh's points are already).
                    let builder = if from_mesh {
                        builder
                    } else {
                        builder.position(Pose::from_parts(
                            br.inverse() * (t - bt),
                            (br.inverse() * r).normalize(),
                        ))
                    };
                    colliders.insert_with_parent(builder, body, bodies);
                }
                None => {
                    let body =
                        bodies.insert(RigidBodyBuilder::fixed().pose(Pose::from_parts(t, r)));
                    colliders.insert_with_parent(builder, body, bodies);
                }
            }
        };
        for &node in &nodes {
            let frame = |node: Handle<Node>| {
                owner(node)
                    .and_then(|o| handles.get(&o).map(|h| h.1))
                    .unwrap_or_else(|| {
                        let (t, r, _) = world(read, node);
                        (t, r)
                    })
            };
            if read.has_table::<Collider>()
                && let Some(row) = read.rows_by(Collider::NODE, node).next()
                && let Ok(c) = read.get_row(row)
            {
                let (_, _, scale) = world(read, node);
                if let Some(mut builder) = shape_collider(
                    read,
                    node,
                    c.shape,
                    c.mesh,
                    c.convex_hull,
                    scale,
                    frame(node),
                ) {
                    if let Some(m) = c
                        .material
                        .and_then(|m| read.get_row::<PhysicsMaterial>(m).ok())
                    {
                        builder = builder
                            .friction(m.dynamic_friction)
                            .restitution(m.restitution)
                            .friction_combine_rule(combine(m.friction_combine))
                            .restitution_combine_rule(combine(m.restitution_combine));
                    }
                    // A body with its own mass takes it from there, not from its colliders.
                    if owner(node)
                        .and_then(|o| bodies_of.get(&o))
                        .is_some_and(|b| b.mass.is_some())
                    {
                        builder = builder.density(0.0);
                    }
                    let builder = builder.collision_groups(groups(c.filter));
                    place(
                        node,
                        builder,
                        &mut bodies,
                        &mut colliders,
                        &handles,
                        c.shape.is_none(),
                    );
                }
            }
            if read.has_table::<Trigger>()
                && let Some(row) = read.rows_by(Trigger::NODE, node).next()
                && let Ok(t) = read.get_row(row)
            {
                let (_, _, scale) = world(read, node);
                if let Some(builder) = shape_collider(
                    read,
                    node,
                    t.shape,
                    t.mesh,
                    t.convex_hull,
                    scale,
                    frame(node),
                ) {
                    let builder = builder
                        .sensor(true)
                        .density(0.0)
                        .collision_groups(groups(t.filter));
                    place(
                        node,
                        builder,
                        &mut bodies,
                        &mut colliders,
                        &handles,
                        t.shape.is_none(),
                    );
                }
            }
        }
        // Joints: between the bodies owning each end (a fixed one where none does), framed by the
        // two nodes.
        let mut impulse_joints = ImpulseJointSet::new();
        if read.has_table::<NodeJoint>() {
            let mut fixed: HashMap<Handle<Node>, (RigidBodyHandle, (V, Q))> = HashMap::new();
            let mut body_of = |node: Handle<Node>, bodies: &mut RigidBodySet| {
                if let Some(found) = owner(node).and_then(|o| handles.get(&o).copied()) {
                    return found;
                }
                *fixed.entry(node).or_insert_with(|| {
                    let (t, r, _) = world(read, node);
                    (
                        bodies.insert(RigidBodyBuilder::fixed().pose(Pose::from_parts(t, r))),
                        (t, r),
                    )
                })
            };
            for &node in &nodes {
                let Some(row) = read.rows_by(NodeJoint::NODE, node).next() else {
                    continue;
                };
                let Ok(link) = read.get_row(row) else {
                    continue;
                };
                let Some(connected) = link.connected.filter(|&c| read.contains(c)) else {
                    continue;
                };
                let definition = link.joint.and_then(|j| {
                    read.get(PhysicsJoint::DEFINITION, j)
                        .ok()
                        .cloned()
                        .flatten()
                });
                let (a, (at, ar)) = body_of(node, &mut bodies);
                let (b, (bt, br)) = body_of(connected, &mut bodies);
                let frame = |n: Handle<Node>, t: V, r: Q| {
                    let (nt, nr, _) = world(read, n);
                    Pose::from_parts(r.inverse() * (nt - t), (r.inverse() * nr).normalize())
                };
                let joint = joint(definition.as_deref())
                    .local_frame1(frame(node, at, ar))
                    .local_frame2(frame(connected, bt, br))
                    .contacts_enabled(link.enable_collision);
                impulse_joints.insert(a, b, joint, true);
            }
        }
        Self {
            bodies,
            colliders,
            impulse_joints,
            multibody_joints: MultibodyJointSet::new(),
            soft_bodies: SoftBodySet::new(),
            pipeline: PhysicsPipeline::new(),
            islands: IslandManager::new(),
            broad_phase: DefaultBroadPhase::new(),
            narrow_phase: NarrowPhase::new(),
            ccd: CCDSolver::new(),
            parameters: IntegrationParameters::default(),
            moving,
            pending: 0.0,
        }
    }

    /// Advances by `seconds`, in fixed steps.
    pub(crate) fn advance(&mut self, seconds: f32) {
        self.pending += seconds.clamp(0.0, 0.25);
        while self.pending >= STEP {
            self.pending -= STEP;
            self.pipeline.step(
                V::new(0.0, -9.81, 0.0),
                &self.parameters,
                &mut self.islands,
                &mut self.broad_phase,
                &mut self.narrow_phase,
                &mut self.bodies,
                &mut self.colliders,
                &mut self.impulse_joints,
                &mut self.multibody_joints,
                &mut self.soft_bodies,
                &mut self.ccd,
                &(),
                &(),
            );
        }
    }

    /// The moving nodes' local translations and rotations now.
    pub(crate) fn poses(&self) -> Vec<(Handle<Node>, [f32; 3], [f32; 4])> {
        self.moving
            .iter()
            .filter_map(|&(handle, node, (pt, pr, ps))| {
                let body = self.bodies.get(handle)?;
                let pose = body.position();
                let inverse = pr.inverse();
                let translation = (inverse * (pose.translation - pt)) / ps.max(V::splat(1e-9));
                let rotation = (inverse * pose.rotation).normalize();
                Some((node, translation.to_array(), rotation.to_array()))
            })
            .collect()
    }
}

/// Writes the simulation's poses (replacing the last ones).
pub(crate) fn write_poses(tx: &mut Transaction<'_>, poses: &[(Handle<Node>, [f32; 3], [f32; 4])]) {
    for row in tx.rows::<PhysicsPose>().collect::<Vec<_>>() {
        let _ = tx.delete(row);
    }
    for &(node, translation, rotation) in poses {
        tx.insert_row(PhysicsPose {
            node: Some(node),
            translation,
            rotation,
        });
    }
}

/// Writes the simulated poses into the nodes' own transforms (one undo step); the frontend stops
/// the simulation afterwards.
struct Apply;

impl Command for Apply {
    fn info(&self) -> CommandInfo {
        CommandInfo {
            id: "physics.apply",
            label: "Apply Simulation",
            menu: None,
            shortcuts: &[],
        }
    }

    fn run(&self, tx: &mut Transaction<'_>, _: &Context, _: &Value) -> Result<(), CommandError> {
        let poses: Vec<PhysicsPose> = tx
            .rows::<PhysicsPose>()
            .filter_map(|row| tx.get_row(row).ok())
            .collect();
        for pose in poses {
            let Some(node) = pose.node.filter(|&n| tx.contains(n)) else {
                continue;
            };
            tx.set(Node::TRANSLATION, node, pose.translation)?;
            tx.set(Node::ROTATION, node, pose.rotation)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use mishmesh_store::Read;
    use serde_json::json;

    use crate::Document;

    #[test]
    fn bodies_join_the_simulation_in_the_scenes_order() {
        // The solver works through bodies in the order they're added, and a scene like a marble
        // run comes out differently for each order: in the scene's, it's the same every time.
        let nodes: Vec<_> = (0..16)
            .map(|i| {
                json!({"name": format!("Body {i}"), "translation": [i as f32, 0.0, 0.0],
                       "extensions": {"KHR_physics_rigid_bodies": {"motion": {"mass": 1.0}}}})
            })
            .collect();
        let json = json!({
            "asset": {"version": "2.0"},
            "extensionsUsed": ["KHR_physics_rigid_bodies"],
            "scenes": [{"nodes": (0..16).collect::<Vec<_>>()}],
            "nodes": nodes
        });
        let document =
            Document::open(json.to_string().as_bytes(), &mut |_| Err(String::new())).unwrap();
        let scene = super::shown(document.store());
        for _ in 0..4 {
            let simulation = super::Simulation::new(document.store());
            let order: Vec<_> = simulation.moving.iter().map(|m| m.1).collect();
            assert_eq!(order, scene);
        }
        assert_eq!(document.store().count::<mishmesh_document::RigidBody>(), 16);
    }
}
