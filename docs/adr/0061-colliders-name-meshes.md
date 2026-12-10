# 0061 — Colliders name meshes; kinematic bodies move at their velocity

- Status: Proposed
- Date: 2026-12-10

## Context

The Marbles Forever asset (Khronos, exported by the Blender glTF I/O 5.0) didn't work: its
marbles fell through every track, its spiral elevator stood still, and so its wheel never turned.

- `KHR_physics_rigid_bodies` gives a collider's or trigger's `geometry` as an implicit `shape`
  **or a `mesh`, a mesh index**, "parameterized in local space of the node" holding it. MishMesh
  (ADR-0029) followed an earlier draft whose geometry named a `node` whose mesh it was, so the
  asset's `"geometry": {"mesh": 8}` colliders imported as nothing.
- Its kinematic spiral has `"angularVelocity": [0, 0, 6]`. The extension says a kinematic body's
  "velocity will be constant during simulation", and that velocities are "in node space".
  MishMesh moved kinematic bodies only by position, and read velocities in world space.

## Decision

1. **A collider or trigger names a mesh**, as glTF does, in its node's space. Import reads
   `geometry.mesh`, and reads a draft's `geometry.node` as that node's mesh; export writes `mesh`.
   Removing unused objects keeps meshes colliders use.
2. **Fit Convex Hull puts the hull on the node itself:** the collider names the new hull mesh,
   which no node shows. This replaces ADR-0030 item 5's hidden child for hulls (fitted shapes
   still go on a child, as implicit shapes can't be offset). Fitting again removes a hull mesh
   nothing else uses; older files' hidden "… Collider" children are still cleared. The hull is
   drawn as edges when the node is selected.
3. **Kinematic bodies move at their velocity**, turning and pushing what they meet, and
   velocities (a dynamic body's starting ones too) are in the node's space.

## Alternatives considered

- **Keeping the node reference and converting on import and export**: a mesh has no node to
  name unless one is made for it, which is what the hidden child was.
- **Reading velocities in world space**: the asset's spiral, whose node is turned from Blender's
  Z-up, would turn about a level axis.

## Consequences

- The marbles now land on the tracks, roll down them, turn the wheel and reach the spiral, which
  lifts them. They slip back down once lifted about a third of its height, so they don't yet go
  round forever; that is left to tune (contact, friction and step settings), with no reference
  simulation to compare against.
- A fitted hull can no longer be reshaped in edit mode, as it isn't on a node.
- Test: `runtime/tests/physics.rs`
  (`mesh_colliders_are_meshes_in_their_nodes_space_and_kinematic_bodies_spin`): a floor mesh in a
  turned node's XY plane, by `mesh` and by `node`, stops a ball and round-trips as `mesh`; a turned
  kinematic body spins about its own Z. `fitting.rs`'s test checks the hull and mesh colliders sit
  on the node.
