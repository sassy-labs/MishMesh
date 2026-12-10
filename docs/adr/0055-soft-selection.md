# 0055 — Soft selection

- Status: Proposed
- Date: 2026-12-10

## Context

Proportional editing (ADR-0054) moves the points around a selection by their distance from
it. The request asked for more control: each point having a selected amount from 0 to 1,
painted with selection painting (ADR-0051), that moves follow and the falloff starts from.
Selection was one on/off flag per point, edge and face.

## Decision

1. **Each point can have a soft amount from 0 to 1**, kept in the polygon form beside its
   selected flag. A selected point counts as 1. The column is only made once a point gets an
   amount, so meshes without soft selection carry nothing extra. Like the selection, the amounts
   aren't saved to glTF, and changing them is an undo step.
2. **Painting:** in Paint Select (C), dragging with **Option/Alt** held raises the amounts under
   the circle instead of selecting. It works like a brush: each dab adds up to 0.2, most at the
   circle's middle and none at its edge, and repeated dabs build up. **Option+Ctrl/Cmd** lowers
   them. Points are painted whatever the select mode is, and only those not hidden behind
   something. A stroke is one undo step, "Soft Select".
3. **Moves follow the amounts.** The edit-mode gizmo and `transform.move`, `.rotate` and
   `.scale` move each point by its amount: half way for 0.5. The gizmo shows up when only soft
   amounts are painted, at the amounts' weighted centre.
4. **Proportional editing starts from the amounts.** A point within the radius of another moves
   by the other's amount times the falloff, or by its own amount if that's more.
5. **A new selection clears them.** Replacing the selection (a click, a box, Select None, Select
   All) clears every amount; adding to it or taking from it keeps them.
6. **Display:** a point's colour and size go from unselected to selected by its amount.

## Alternatives considered

- **Amounts on edges and faces too.** Moves act on points, so points are enough. Edges and faces
  could show their points' amounts later.
- **A separate soft selection tool.** Paint Select already has the circle, its sizing and the
  stroke handling; Option, the other modifier it had free, keeps it one tool.
- **Setting an amount exactly** (a field, or "set to 0.5"). Painting builds up, as Maya's paint
  selection does; an exact amount could be a setting of the stroke later.
- **Keeping amounts across a new selection.** Clearing them keeps what moves predictable: after a
  click, only what's selected moves.

## Consequences

- Modelling tools that act on the selection (extrude, inset, bevel, delete and so on) ignore soft
  amounts; only moves, rotations and scales use them.
- Operations that select their result (such as extrude) replace the selection, and so clear the
  amounts.
- The points' GPU flags carry the amount in bits 8 to 15.
- Checked by tests only: background clicks and drags didn't reach the viewport during the
  checks.
- Tests: `runtime/tests/proportional.rs`
  (`soft_selected_points_move_part_of_the_way_and_the_falloff_starts_from_them`), and in the
  viewport `option_paints_soft_selection_that_the_gizmo_moves_part_of_the_way`.
