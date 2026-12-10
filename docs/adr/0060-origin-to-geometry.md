# 0060 — Origin to Geometry

- Status: Accepted
- Date: 2026-12-10

## Context

A node turns and scales about its origin. A mesh modelled away from its origin (or imported that
way) then swings around a point outside it. The request asked to move a node's origin to the
middle of its mesh, for rotating it about its middle.

## Decision

1. **Node → Set Origin → Origin to Geometry** (`node.origin_to_geometry`), with Blender's
   Shift+Ctrl+Alt+C (Shift+Cmd+Option+C on macOS). It works on every selected node with a mesh,
   in object mode, as one undo step.
2. **The middle is the middle of the mesh's bounds** (its rest positions, in its own space), so
   a mesh with more points on one side still turns about its visual middle.
3. **Nothing moves in the world:** the node's translation moves to the middle; its mesh (points,
   morph deltas, the polygon form) and its children move back as far. It shares Node → Apply's
   machinery (ADR-0045): a mesh other nodes use is copied for the node first, and skinned,
   instanced, camera and light nodes, and nodes with animated translation, are refused.

## Alternatives considered

- **The median of the points** (Blender's default): a mesh with dense detail on one side would
  turn about a point off its middle.
- **Origin to 3D cursor, or geometry to origin**: Blender's other Set Origin choices. Neither was
  asked for, and there's no 3D cursor; the menu leaves room for them.

## Consequences

- Test: `runtime/tests/transforms.rs`
  (`origin_to_geometry_moves_the_origin_to_the_middle_and_nothing_else`). Checked in the app that
  the menu item is there.
