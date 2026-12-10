//! Physics (ADR-0029): `KHR_implicit_shapes`' shapes and `KHR_physics_rigid_bodies`' rigid
//! bodies, colliders, triggers, joints, physics materials and collision filters, as typed tables.
//!
//! The root-level lists (shapes, physics materials, collision filters, joint definitions) are
//! tables of their own; a node's rigid body extension becomes rows attached to it: its motion
//! ([`RigidBody`]), its collider, its trigger and its joint. A collider's or trigger's geometry
//! is an implicit shape, or a node whose mesh is the shape (optionally as its convex hull).

use std::sync::Arc;

use mishmesh_store::{Handle, Table};

use crate::{Extensions, Extras, Mesh, Node};

/// The shape of an implicit shape.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ShapeKind {
    #[default]
    Box,
    Sphere,
    Capsule,
    Cylinder,
    Plane,
}

mishmesh_store::reflect_unit_enum!(ShapeKind {
    Box,
    Sphere,
    Capsule,
    Cylinder,
    Plane
});

/// `KHR_implicit_shapes`: a shape described by its measurements, centred on the node using it.
/// Boxes use `size` (full extents); spheres `radius`; capsules and cylinders run along Y, with
/// `height` between their end circles' centres and a radius at each end. Planes face +Y, `size`'s
/// X and Z their extents, 0 for endless (glTF leaves `sizeX` or `sizeZ` out); one-sided planes
/// are solid below.
#[derive(Table, Clone, Debug, PartialEq)]
#[table(class = Authored)]
pub struct Shape {
    pub name: Option<String>,
    pub kind: ShapeKind,
    pub size: [f32; 3],
    pub radius: f32,
    pub height: f32,
    pub radius_top: f32,
    pub radius_bottom: f32,
    /// A plane's: whether it stops things from both sides.
    pub double_sided: bool,
    pub extras: Extras,
    pub extensions: Extensions,
}

impl Default for Shape {
    fn default() -> Self {
        Self {
            name: None,
            kind: ShapeKind::Box,
            size: [1.0; 3],
            radius: 0.5,
            height: 0.5,
            radius_top: 0.25,
            radius_bottom: 0.25,
            double_sided: false,
            extras: None,
            extensions: None,
        }
    }
}

/// How two touching materials' friction or restitution combine.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Combine {
    #[default]
    Average,
    Minimum,
    Maximum,
    Multiply,
}

mishmesh_store::reflect_unit_enum!(Combine {
    Average,
    Minimum,
    Maximum,
    Multiply
});

/// `KHR_physics_rigid_bodies`: how a collider's surface slides and bounces.
#[derive(Table, Clone, Debug, PartialEq)]
#[table(class = Authored)]
pub struct PhysicsMaterial {
    pub name: Option<String>,
    pub static_friction: f32,
    pub dynamic_friction: f32,
    pub restitution: f32,
    pub friction_combine: Combine,
    pub restitution_combine: Combine,
    pub extras: Extras,
    pub extensions: Extensions,
}

impl Default for PhysicsMaterial {
    fn default() -> Self {
        Self {
            name: None,
            static_friction: 0.6,
            dynamic_friction: 0.6,
            restitution: 0.0,
            friction_combine: Combine::Average,
            restitution_combine: Combine::Average,
            extras: None,
            extensions: None,
        }
    }
}

/// `KHR_physics_rigid_bodies`: which collision systems a collider belongs to, and which it
/// collides with (or, if `collide_with` is empty, all but `not_collide_with`).
#[derive(Table, Clone, Debug, Default, PartialEq)]
#[table(class = Authored)]
pub struct CollisionFilter {
    pub name: Option<String>,
    pub systems: Arc<Vec<String>>,
    pub collide_with: Arc<Vec<String>>,
    pub not_collide_with: Arc<Vec<String>>,
    pub extras: Extras,
    pub extensions: Extensions,
}

/// `KHR_physics_rigid_bodies`: a joint's definition, its limits and drives as the file gave
/// them (edited as JSON for now), which node joints refer to.
#[derive(Table, Clone, Debug, Default, PartialEq)]
#[table(class = Authored)]
pub struct PhysicsJoint {
    pub name: Option<String>,
    /// The definition's `limits` and `drives`, and anything else it holds.
    pub definition: Extras,
    pub extras: Extras,
    pub extensions: Extensions,
}

/// `KHR_physics_rigid_bodies` on a node: it moves as a rigid body. Without one, a node's
/// collider is static. `None` mass and inertia are worked out from the colliders.
#[derive(Table, Clone, Debug, PartialEq)]
#[table(class = Authored)]
pub struct RigidBody {
    #[index]
    pub node: Option<Handle<Node>>,
    /// Moved by animation or code, not by forces.
    pub is_kinematic: bool,
    pub mass: Option<f32>,
    pub center_of_mass: [f32; 3],
    pub inertia_diagonal: Option<[f32; 3]>,
    pub inertia_orientation: [f32; 4],
    pub linear_velocity: [f32; 3],
    pub angular_velocity: [f32; 3],
    pub gravity_factor: f32,
}

impl Default for RigidBody {
    fn default() -> Self {
        Self {
            node: None,
            is_kinematic: false,
            mass: None,
            center_of_mass: [0.0; 3],
            inertia_diagonal: None,
            inertia_orientation: [0.0, 0.0, 0.0, 1.0],
            linear_velocity: [0.0; 3],
            angular_velocity: [0.0; 3],
            gravity_factor: 1.0,
        }
    }
}

/// `KHR_physics_rigid_bodies` on a node: the shape it collides with, an implicit `shape` or a
/// `mesh` (as its convex hull with `convex_hull`), either in the node's own space.
#[derive(Table, Clone, Debug, Default, PartialEq)]
#[table(class = Authored)]
pub struct Collider {
    #[index]
    pub node: Option<Handle<Node>>,
    pub shape: Option<Handle<Shape>>,
    pub mesh: Option<Handle<Mesh>>,
    pub convex_hull: bool,
    pub material: Option<Handle<PhysicsMaterial>>,
    pub filter: Option<Handle<CollisionFilter>>,
}

/// `KHR_physics_rigid_bodies` on a node: a volume that reports what enters it without blocking
/// it: an implicit `shape` or a `mesh` in the node's space, or the triggers of `nodes` together
/// (kept as the file gave them).
#[derive(Table, Clone, Debug, Default, PartialEq)]
#[table(class = Authored)]
pub struct Trigger {
    #[index]
    pub node: Option<Handle<Node>>,
    pub shape: Option<Handle<Shape>>,
    pub mesh: Option<Handle<Mesh>>,
    pub convex_hull: bool,
    pub filter: Option<Handle<CollisionFilter>>,
    /// A compound trigger's nodes, by their index in the file it came from.
    pub nodes: Extras,
}

/// `KHR_physics_rigid_bodies` on a node: a joint from this node to `connected`, as `joint`
/// defines it.
#[derive(Table, Clone, Debug, Default, PartialEq)]
#[table(class = Authored)]
pub struct NodeJoint {
    #[index]
    pub node: Option<Handle<Node>>,
    pub connected: Option<Handle<Node>>,
    pub joint: Option<Handle<PhysicsJoint>>,
    pub enable_collision: bool,
}
