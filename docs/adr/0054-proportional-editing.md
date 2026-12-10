# 0054 — Proportional editing

- Status: Accepted
- Date: 2026-12-10

## Context

Moving, rotating or scaling selected points in edit mode moved only those points. Shaping a
smooth bump or bend meant selecting rings of points and moving each by hand. Blender's
proportional editing (O) takes the points around the selection along, less the further they
are. The request also asked for soft selection: each point having a selected amount from 0 to 1,
painted with selection painting, for the falloff to start from.

## Decision

1. **A setting, not document data**: on or off, a radius in world units (1 to start) and a
   falloff. It's editor state, like the brush: not saved and not undoable.
   - **`mesh.proportional`** (O in edit mode, Mesh → Proportional Editing, and a toggle on the
     edit-mode shelf) turns it on and off.
   - **`proportional.set`** `{"enabled"?, "radius"?, "falloff"?}` changes it. The shelf toggle's
     arrow menu picks the falloff.
2. **Falloffs as Blender's**: smooth (the default), sphere, root, inverse square, sharp, linear
   and constant.
3. **What moves**: every point within the radius of a selected point, by the falloff of its
   distance to the nearest selected one. Distances are in world space, straight-line, through
   the whole mesh (Blender's "connected only" isn't there yet). Rotations turn each point part of
   the way about the same pivot, and scales scale part of the way.
4. **The gizmo drag** in edit mode uses it:
   - **A circle** shows the radius around the gizmo while the button is held.
   - **The wheel** sizes the radius during the drag; the points it takes along are worked out
     again at once. The new radius stays for the next drag.
5. **`transform.move`, `.rotate` and `.scale`** take `"proportional": {"radius", "falloff"}`. A
   gizmo drag with proportional editing on remembers its radius and falloff there, so adjusting
   the last operation (ADR-0050) moves the same points.
6. **Soft selection is a separate step.** Selection is one on/off flag per element today; a
   selected amount per point needs a column of its own, a way to paint it and a way to show it.
   The falloff takes each point's starting amount already (1 for a selected point), so painted
   amounts can feed into it without changing how moves are weighted.

## Alternatives considered

- **Soft selection first, or together.** Larger, and it changes the selection data the rest of
  edit mode reads; proportional editing is useful on its own.
- **Measuring along the surface** (Blender's "connected only", Alt+O). Left for later, as an
  option of the same setting.
- **Proportional editing in object mode** (moving nearby nodes). Not asked for; nodes rarely
  benefit.

## Consequences

- The proportional radius isn't a field in the Adjust panel: params are fixed per command, and
  the radius makes no sense in object mode. Adjusting a move keeps the radius it was made with.
- A drag with proportional editing on reads every point of the mesh once at its start, and again
  for each wheel notch.
- Checked in the app: the toggle shows in the Mesh menu and on the edit-mode shelf, and turns on.
  The background clicks of the checks didn't reach the viewport, so the drag itself is covered by
  tests only.
- Tests: `runtime/tests/proportional.rs`, and in the viewport
  `proportional_editing_takes_the_points_around_along_and_the_wheel_sizes_it`.
