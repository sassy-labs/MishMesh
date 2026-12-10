# 0029 — Physics: glTF's rigid body extensions as data, simulated with Rapier

- Status: Accepted
- Date: 2026-10-31

## Context

Khronos' physics extensions describe how a scene behaves physically: `KHR_implicit_shapes`
defines shapes by their measurements (box, sphere, capsule, cylinder), and
`KHR_physics_rigid_bodies` gives nodes motion (mass, velocities, gravity factor, kinematic),
colliders (a shape, or a node's mesh or its convex hull), triggers, joints, physics materials
(friction, restitution and how they combine) and collision filters. Engines (Babylon, Godot,
Unity's glTFast, Three.js add-ons) read them. MishMesh dropped them on import except as unknown
extensions, and couldn't author them or show what they'd do.

## Decision

1. **The extensions are typed document data.** The root lists become tables (`Shape`,
   `PhysicsMaterial`, `CollisionFilter`, `PhysicsJoint`); a node's extension becomes rows attached
   to it (`RigidBody`, `Collider`, `Trigger`, `NodeJoint`), which the inspector shows and Add
   Component adds, with shapes, materials, filters and joints made new where they're assigned and
   listed in the asset browser. A joint definition's limits and drives, and a compound trigger's
   node list, are kept as the file gave them (edited as JSON) until they need editors of their
   own. Files requiring the extensions open.
2. **Simulation runs with Rapier** (Apache-2.0, pure Rust, WASM-friendly), stepped by the frontend
   like playback (ADR-0016): playing the simulation is viewing state, it poses the nodes it moves
   without touching the document, and stopping puts them back. Applying the simulation writes the
   current poses as the nodes' transforms, one undo step.
3. **The viewport draws colliders** of selected nodes as wireframes of their shapes.

## Alternatives considered

- **Physics as unknown extensions kept unchanged** (as `KHR_interactivity` is, ADR-0019): no
  authoring and no preview; physics is common enough in real-time scenes to deserve both.
- **Jolt or PhysX** through bindings: mature, but C++ build dependencies on every platform and the
  WASM target; Rapier is native Rust and matches the rest of the core.
- **Simulation writing into the nodes every step**: simple, but every step becomes an edit, as
  ADR-0016 rejected for animation.

## Consequences

- Simulated results only reach the file when applied.
- Joint limits and drives are JSON in the inspector until they get their own editors. Joints
  simulate between the bodies owning their two nodes, framed by the nodes: an axis limited to a
  single value is locked, a range limited, others free (an angular limit over two axes limits each
  rather than as a cone), and drives become motors.
- The simulation (Physics → Simulate, Option-Command-P, or the toolbar's atom) steps sixty times
  a second; colliders a rigid body doesn't own are fixed, a mesh geometry collides as its triangles
  or its convex hull, and gravity is the world's -Y at 9.81 m/s².

## Updates, 2026-12-10

- ADR-0059 added plane colliders. ADR-0061 changed mesh colliders: geometry names a mesh in the collider node's space (glTF's geometry.mesh), not a node.
- Kinematic bodies move at their velocity, in node space. Triangle-mesh colliders smooth their inner edges. Bodies join the simulation in the scene's order, so a run repeats exactly (ADR-0061).
- Physics also has Restart Simulation.
- Imported but not yet simulated: static friction (only dynamic friction is used), centre of mass and inertia.
