# 0059 — Plane colliders

- Status: Accepted
- Date: 2026-12-10

## Context

Colliders could be boxes, spheres, capsules, cylinders, convex hulls or meshes. `KHR_implicit_shapes`
also has a plane: facing +Y in its node's space, with optional `sizeX` and `sizeZ` extents
(endless on a side left out, and above zero when given), and `doubleSided` (false by default).
The request asked for a plane collider.

## Decision

1. **A Plane shape kind.** Its extents are the shape's `size` X and Z, **0 meaning endless**,
   which the spec's rule that given sizes are above zero keeps unambiguous; a new
   `double_sided` field holds `doubleSided`. Import and export map them both ways, leaving out
   endless sizes and a false `doubleSided`.
2. **Simulation:** an endless one-sided plane is a half-space, solid below, so nothing tunnels
   through a floor. Others are a slab 1 cm thick, endless sides reaching 100 km.
3. **Node → Collider → Fit Plane Collider** puts a plane on the mesh's bounding box face across
   its thinnest side, facing away from the middle (upwards, or towards +X/+Z), sized to the box:
   a floor's top. It prefers facing up unless another side is clearly thinner, so a cube gets
   its top. Like the other fitted shapes it sits on a "… Collider" child node.
4. **In the viewport** it draws its edges (an endless side runs 10 units, left open), a cross
   through its middle and a line along its normal, both ways when double sided. Edit mode's
   handles size a sized side.
5. The inspector's shape type list gains Plane, with the Double Sided switch.

## Alternatives considered

- **A flag for each endless side** instead of 0: two more fields for what 0 says already, and 0
  isn't a valid size.
- **Always a half-space**: a sized or double-sided plane would then stop things everywhere
  below it.
- **A plane through the mesh's middle**: for a floor slab, objects would sink to its middle.

## Consequences

- Single-sided sized planes are slabs, so they also stop things coming from below; only endless
  single-sided ones are truly one-sided.
- Tests: `runtime/tests/physics.rs` (`planes_stop_the_ball_and_round_trip`) and in the runtime
  library `fitting::tests::a_plane_fits_on_top_across_the_thinnest_side`. Checked in the app:
  Fit Plane Collider on a cube draws the plane on its top.
