# 0051 — Box and paint selection

- Status: Proposed
- Date: 2026-12-09

## Context

Edit mode selected one element per click, with Shift toggling. Selecting a row of points or a
patch of faces meant clicking each one. Blender has box select (B, or dragging with the Select
Box tool) and circle select (C).

In MishMesh a left drag over empty space orbits the view. That's the only way to orbit on a
trackpad without a middle button, so a plain drag can't become a selection box.

## Decision

1. **Box select** (`mesh.select_box`) starts with:
   - B (Blender's key), or
   - its button on the edit-mode tool shelf, or Mesh → Box Select.

   The next drag draws a rectangle, and releasing the button selects what it covers:
   - plain: replaces the selection
   - Shift: adds to it
   - Ctrl/Cmd: takes away from it

   One box ends the tool. A click without a drag keeps it waiting, and Esc or a right click
   cancels.

2. **Option/Alt-drag** draws a box straight away in edit mode, wherever it starts, with the same
   modifiers checked on release. This is the macOS-native route: one gesture and no key first,
   like a marquee. It also works on Windows with Alt.

3. **Paint select** (`mesh.select_paint`) starts with:
   - C (Blender's circle select), or
   - its shelf button, or Mesh → Paint Select.

   A circle follows the pointer until Esc, Return or a right click ends the tool:
   - Dragging selects what the circle passes over; Ctrl/Cmd deselects instead.
   - The wheel sizes the circle, and the size is kept for next time.
   - Each stroke is one undo step.

4. **What counts as covered** depends on the select mode:
   - Points: inside the area.
   - Edges: both ends inside a box, or passing through the circle.
   - Faces: their centre inside the area.

   Only what nothing in the scene hides is taken, as clicks already work. There's no X-ray
   selection yet.

5. **Not scriptable as commands.** The two commands only start the tools in a viewport. Run on
   their own, they fail with a message saying so.

## Alternatives considered

- **Left-drag over empty space draws the box**, as in Blender's default tool. That suits a
  three-button mouse but takes orbiting away from trackpads. It could become a preference later.
- **Ctrl/Cmd-drag for the box.** Ctrl/Cmd already means "take away" for selections, and
  Ctrl-click is a right click on macOS.
- **Selecting hidden elements too (X-ray).** That's a separate toggle, for later.

## Consequences

- **Please weigh in on the keys.** B and C have no Cmd variants: Cmd+B is bevel and Cmd+C is
  copy. Option-drag stands in as the macOS route for boxes. Paint select has only C and its
  button.
- Paint select is the start of the roadmap's soft selection (request 7). Painting an amount
  from 0 to 1 instead of on/off would build on this tool.
- Checking visibility casts a ray per element in the area, which may be slow for boxes over
  large meshes.
- Checked in the app: B then a drag over a cube's right half selected the three corners the box
  covered. Paint select couldn't be driven from outside (a window manager's overlay took the
  clicks), so only the unit test covers it.
- Tests: the viewport's `box_and_paint_select_take_what_they_cover`.
