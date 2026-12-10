# 0053 — Reparenting nodes by dragging in the outliner

- Status: Accepted
- Date: 2026-12-10

## Context

The outliner showed the node tree but couldn't change it. Assets dragged from the bottom panel
could be dropped on nodes, but changing a node's parent, or the order of siblings and scene
roots, wasn't possible anywhere. Blender does both by dragging in its outliner.

## Decision

1. **`node.reparent`** (`{"nodes", "parent"?, "scene"?, "from"?, "before"?}`) moves nodes in
   the tree in one undo step:
   - **With `parent`**, they become its children. They stop being roots of any scene, since glTF
     scenes list only root nodes.
   - **Without it**, they become roots: of `scene` if given, otherwise of no scene. `from` is the
     scene they were dragged out of; moving to another scene takes them out of that one only, so
     other scenes keep them.
   - **`before`** is the sibling (or scene root) they go in front of; without it they go last.
   - **They keep where they are in the world**: the new local transform is the old world
     transform relative to the new parent. A result with shear (a non-uniformly scaled parent
     with a rotated child) keeps the nearest translation, rotation and scale.
   - **Several at once** keep their order. A node under another dragged node goes along with it
     and isn't pulled out.
   - **Refused** when a node would go under itself or its own children.
2. **Dragging node rows in the outliner** uses it:
   - **The middle of a node row** parents to that node; the row is highlighted.
   - **The top or bottom quarter of a row** puts them before or after it among its siblings; a
     line shows where.
   - **A scene row** makes them roots at the end of that scene. **Empty space** does the same for
     the scene the viewports show.
   - **A component row** (a mesh, a primitive) stands for its node.
3. **The drag still carries the first node as an object of the document** (ADR-0020), so it can
   also go to a scene or a viewport as before.

## Alternatives considered

- **Blender's Ctrl+P / Alt+P menus** (parent to active, clear parent, keep or drop the
  transform). Not needed for the request; `node.reparent` is what they would run.
- **Keeping the local transform** (Blender's Shift-drag / "without inverse"). Nodes would jump in
  the world; glTF has no parent-inverse matrix to hide that. Could become a modifier later.
- **A separate drop zone for "first child"** of an expanded node. The bottom quarter means
  "after it among its siblings", which is simpler to predict.

## Consequences

- Animated nodes keep their world position at rest only: channels that animate their
  translation, rotation or scale still play their old local values under the new parent.
- Joints of a skin can be reparented like any node; the skin's inverse bind matrices aren't
  changed.
- Dropping onto rows doesn't auto-scroll the outliner while dragging, since its own drop handling
  is bypassed.
- Checked in the app by hand (the background drags of the checks couldn't start a drag).
- Tests: `runtime/tests/parenting.rs`
  (`reparenting_keeps_nodes_where_they_are_and_orders_them`).
