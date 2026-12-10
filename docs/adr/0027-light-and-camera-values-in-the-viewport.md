# 0027 — Light and camera values drawn and edited in the viewport

- Status: Accepted
- Date: 2026-10-31

## Context

Lights and cameras drew as fixed-size symbols (ADR-0020's drawings, sized in pixels): a spot's
cone showed its outer angle but not how far it reaches, a point light gave no sign of its range,
and a camera's drawing said nothing of its clipping planes. Changing those values meant typing
numbers in the properties panel. Blender draws a spot's cone and a camera's clip range, and edits
spot size, blend and clip distances with handles; Maya and Unity do the same with manipulators.

## Decision

1. **Selected, they show their values in the world**: a point light's range as a sphere (three
   great circles and the outline facing the viewer), a spot's cone out to its range (the rim at
   that distance) with its inner angle inside, a camera's near and far planes joined into its view
   volume (an infinite far plane's edges run on). Unselected, they keep their symbols' size on
   screen, so a scene of lights doesn't fill the view with spheres.
2. **Edit mode on a light or a camera shows handles** (Tab, or the toolbar's Edit, with a light's
   or camera's node active and no mesh): dots on the drawing for a point light's range; a spot's
   range, outer and inner angles; a perspective camera's near and far planes and field of view;
   an orthographic one's planes and half width and height. Dragging one follows the pointer
   along its axis (distances) or around the light's or camera's axis (angles), keeping glTF's
   rules (inner below outer below 90°, near before far). Each drag is one undo step, and writes
   through `table.set`, so a value an animation pointer animates is keyed at the current frame.
   The edit mode is session state (`ValueEdit`), like mesh edit mode; the gizmo still moves the
   node.

## Alternatives considered

- **Always drawing values in the world**: true to scale, but unreadable with many lights, and a
  directional or distant light has no useful size.
- **Handles without an edit mode**: one click fewer, but dots on every selected light compete
  with the gizmo for clicks; edit mode keeps object mode for moving things.
- **Editing intensity or colour in the viewport**: no geometry to grab; the properties panel is
  better for those.

## Consequences

- A camera without its own aspect ratio draws its volume as if 3:2.
- A light without a range shows its range handle at a fixed size on screen; dragging it sets one.

## Updates, 2026-12-10

- Value edit mode also covers collider and trigger shapes (ADR-0029, ADR-0059). Dragging one is undone as Edit Shape.
- A light without a range draws no range, only its handle at a fixed size.
