# 0058 — Carrying the view along with a move

- Status: Accepted
- Date: 2026-12-10

## Context

Moving an object a long way means dragging it to the edge of the view, letting go, panning, and
dragging again. The request asked for the view to be able to move along with the dragged object,
so it stays where it was on screen while the scene slides past it.

## Decision

1. **Holding Option/Alt during a move drag carries the view along:** the view moves as far as the
   object, so the object stays where it is on screen while the pointer moves it on. This works
   with the move gizmo in object mode and edit mode, on an arrow, a plane or the free handle.
2. **It can be pressed and let go during the drag.** The view follows from the moment Option goes
   down, without a jump; letting go leaves the view where it got to, and the object moves on
   alone.
3. **The pointer moves the object as far as it would without carrying**: the drag measures the
   pointer against the view as it was before it was carried, so carrying doesn't feed back on it.
4. **Releasing keeps the carried view; Esc puts it back** along with the object. Undo undoes the
   move but not the view, as with every other view change.
5. Rotating and scaling don't carry the view.

## Alternatives considered

- **Space** (as some apps reposition a shape being drawn): Space types into a drag's value
  (ADR-0050), which takes spaces in expressions.
- **Following the object automatically**, as a camera that tracks the selection: it would make
  every short move shift the view too.
- **Shift or Ctrl**: they already slow and snap drags.

## Consequences

- Option/Alt only means something at the start of a drag in edit mode (box select), so using it
  during one doesn't clash.
- On Windows, letting go of Alt before the mouse button could reach the menu bar's Alt handling;
  not seen yet, since the viewport window takes the keys.
- Checked by tests only (background drags don't reach the viewport): in the viewport crate,
  `option_during_a_move_carries_the_view_along`.
