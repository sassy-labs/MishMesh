# 0050 — Typed gizmo amounts

- Status: Proposed
- Date: 2026-12-09

## Context

ADR-0049 made modelling tools take typed values and made the last operation adjustable. Moving,
rotating and scaling with the gizmo stayed by eye: there was no way to move something exactly
2 m, or turn it 90°, short of typing numbers into the Properties panel's transform fields.
Those fields exist only for nodes, not for points in edit mode.

Blender does this with modal G, R and S: the transform follows the mouse with no button held,
X, Y and Z lock an axis, and typed numbers set the amount. In MishMesh, G, R and S switch the
gizmo between move, rotate and scale. The user chose typed gizmo moves when offered both, and
didn't pick between the two approaches. This ADR takes the one that changes no keys.

## Decision

1. **Typing during a gizmo drag sets the amount.** It works in object and edit mode while the
   button is held:

   | Handle dragged | What the typed number sets |
   | --- | --- |
   | A move arrow | the distance along it |
   | A rotation ring | the angle about its axis, in degrees (`90`, `45°`, `1.57rad`) |
   | A scale handle | the factor along its axis, its plane's two axes, or all three |

   The number reads like ADR-0049's values: lengths take units and arithmetic. Once typed,
   moving the pointer doesn't change it; Backspace back to nothing hands it back to the pointer.
   Releasing the button keeps the typed amount, and Esc cancels.

   Moving in a plane or in the screen plane can't be typed, because one number doesn't say
   where to. Those keys keep doing whatever they did before.

2. **Every gizmo drag shows its amount by the pointer**, as the modal tools do: "MOVE 0.536 M",
   "ANGLE 90°" or "SCALE 1.5". Blender shows this in the header.

3. **Three commands with parameters redo a drag:**
   - `transform.move {offset}`: a world-space vector.
   - `transform.rotate {angle, axis}`: degrees, about the node's origin or the selected points'
     centre.
   - `transform.scale {factors, axes}`: along the node's own axes, or along the gizmo's axes
     about the selected points' centre.

   A finished drag becomes the last operation as one of these, so the Adjust panel shows Move
   X, Y and Z, an Angle, or Scale X, Y and Z, and changing them redoes the drag exactly, as one
   undo step. Scripts can call them too.

   In object mode they act on the active node only, as the gizmo does. An animated node starts
   from its pose (ADR-0016).

4. **New parameter kinds:** Angle (degrees) and Scale (three plain factors). Fields format
   them as `90°` and `1.5`.

## Alternatives considered

- **Blender's modal G, R and S.** They need no gizmo and allow constraining with X, Y and Z,
  but G, R and S would stop switching the gizmo mode, which needs other keys or the toolbar
  only. Still possible later, and it would reuse everything here: the typed amounts, the
  readout and the transform commands.
- **Typed fields only in the Adjust panel**, with nothing typed during the drag. Simpler, but
  you'd always drag first and fix the value afterwards.
- **Several numbers for plane and screen moves** (Blender's Tab between X, Y and Z). Left for
  the panel, which shows all three.

## Consequences

- **Please weigh in on the main choice.** I kept G, R and S as gizmo modes and made typing
  work during drags. If you'd rather have Blender's modal G, R and S, say so; it builds on this.
- Typing means holding the mouse button while you type. That's natural on a mouse and less so
  on a trackpad, where the panel afterwards is the easier route.
- Gizmo drags are now remembered as operations, so after one the Adjust panel shows. That's
  the panel's "any change ends it" rule working as designed, but it'll appear more often now.
- The in-app check covered the readout during a drag, the Move panel after it, and setting
  X to 3 m. Typing while holding the button couldn't be driven from outside, so only the
  unit test covers it.
- Tests: `runtime/tests/adjusting.rs` (`moving_turning_and_scaling_by_an_amount`), the units
  tests for angles and scales, and the viewport's
  `typed_amounts_set_a_gizmo_drag_and_it_can_be_adjusted`.
