# 0056 — Arcball orbiting

- Status: Accepted
- Date: 2026-12-10

## Context

Orbiting is a turntable: a horizontal drag turns the view about +Y, a vertical one tilts it, up
to straight down or up, and +Y stays up on screen. The roadmap asked for an arcball as an
alternative: an orbit that tumbles freely and can roll the view about its own axis, as Blender's
Trackball orbit method and Maya's tumble do.

## Decision

1. **A preference, View → Viewpoint → Orbit Method: Turntable (the default) or Arcball**
   (a single Arcball Orbiting toggle at first; a choice of the two since 2026-12-10). It applies to every
   view, and is remembered between sessions (in the app's settings, not the file), as Blender
   keeps its Orbit Method in Preferences. It has no shortcut: it's a preference, not something
   switched mid-task.
2. **The ball fills the view.** A drag turns the scene as if the pointer were moving a ball
   centred in the view, with a radius of half the view's shorter side. Near the middle, it
   tumbles about the view's own axes, at the turntable's speed. Around and beyond the edge, it
   rolls the view about its direction. Outside the ball, the pointer follows a hyperbolic sheet
   joined smoothly to it (Holroyd's arcball), so crossing the edge doesn't jump.
3. **Nothing is levelled.** The view keeps the roll the arcball gives it, and it can go over the
   top and end up upside down. The camera stays yaw, pitch and roll about the target:
   the arcball works on the orientation those make, and sets them back from it.
4. **Levelling the view.** Turning to an axis view (the navigation cube, the number pad, View →
   Viewpoint) eases the roll away over the turn instead of jumping. With the turntable, orbiting
   levels a rolled view as before.
5. Panning, zooming and everything else about the view are unchanged.

## Alternatives considered

- **A modifier key that arcballs for one drag** (as Shift+Alt in some tools). It would take a
  modifier that already pans or selects, and people tend to stay with one orbit method.
- **The classic Shoemake arcball** (a point outside the ball is projected onto its edge). The
  turn jumps when the pointer crosses the edge; Holroyd's sheet avoids it.
- **Storing the orientation as a quaternion in the camera.** Yaw, pitch and roll already describe
  every orientation, and the cameras of the scene, the navigation cube and the axis views use
  them; converting at the arcball keeps them working.

## Consequences

- Upside-down and rolled views are now ordinary; anything reading the camera has to use its up,
  not assume +Y.
- Checked by tests only: background drags didn't reach the viewport during the checks. The menu
  item was checked in the app.
- Tests in the viewport crate: `camera::tests::the_orientation_agrees_with_yaw_pitch_and_roll`,
  `camera::tests::arcball_tumbles_in_the_middle_and_rolls_at_the_edge`, and
  `arcball_orbiting_rolls_and_turning_to_an_axis_levels_it_smoothly`.
