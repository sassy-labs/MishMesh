# 0021 — Viewport navigation: orthographic views, a navigation cube, looking through cameras

- Status: Accepted
- Date: 2026-10-30

## Context

Every viewport was a perspective orbit camera that couldn't look straight down (its pitch
stopped short of 90°, because its up vector was always +Y). The split and quad layouts showed
four perspective views of the same kind, which is little use. Cameras in a file couldn't be seen
in the viewport or looked through, so placing one meant guessing. Blender, Unreal, Unity, Maya
and Fusion all answer these the same few ways: orthographic axis views, a navigation gizmo in a
corner, a camera view with a passepartout, and (Unreal) a preview of the selected camera.

The viewport is a native window (`QWindow` in a window container) that the core renders into.
Qt widgets can't be laid over it reliably, so anything drawn inside the viewport has to be drawn
by the core.

## Decision

1. **Orthographic is a projection of the orbit camera, not another camera.** The view is as tall
   at the target as the perspective view would show (`2 · distance · tan(fov / 2)`), so switching
   keeps the target's size and zoom keeps working. Its near plane is behind the eye, so nothing
   near the target clips. The camera's up vector follows the pitch, so it looks straight down and
   up; it also has a roll, used only while it stands for a scene camera. Screen-sized drawings
   (gizmo, lights, cameras) size themselves by the orbit distance in orthographic views.
2. **Axis views and a navigation cube.** Front is +Z (glTF's front), Right +X, Top +Y with the
   front at the bottom. The core draws a cube in each viewport's top right corner, turned with the
   view, its faces labelled and the X, Y and Z axes standing out of the faces they point through
   with lettered ends. Clicking a face or an axis end turns the view there over a few frames;
   dragging on it orbits. Orthographic views from the front or a side draw the grid in the plane
   they face. Choosing an axis view keeps the projection as it is: switching to orthographic is
   its own choice (Blender's "auto perspective" switches for you; we can add that later).
3. **Split and quad layouts start with orthographic views.** The first viewport keeps the user's
   perspective view; the split layout's second view looks from the front, and the quad layout
   adds the top and the right, as Blender's quad view does. Each view can still be changed.
4. **Looking through a scene camera is viewing state of a viewport.** It isn't saved or undone.
   The view follows the camera (its animation, edits to it) until it's navigated (orbit, pan,
   zoom, the cube, framing), which carries on from the camera's view with the viewport's own
   clipping. The camera's whole frame fits the viewport, with what's beyond it dimmed and the
   camera's name in the corner, so a camera's aspect ratio shows whatever the viewport's shape.
5. **A camera preview, as Unreal's.** While a camera node is selected, or pinned with the pin in
   the preview's title bar, the bottom right corner shows what it sees (the scene alone, without
   grid or overlays). A second renderer draws it into a texture that's copied into the frame.
   Clicking the preview looks through the camera; the chevron next to the pin folds it down to
   its title bar.
6. **Cameras draw as Blender draws them**: a pyramid out to a frame of the camera's aspect with a
   triangle on top, a constant size on screen, in the selection colours when selected. A click on
   their lines selects them, before the meshes behind.
7. **Screen-space drawing in the core.** The cube, the preview's frame and the passepartout are a
   screen-space overlay drawn last, with a small stroke font (capitals, digits, some punctuation)
   for their labels: no font files or textures, sharp at any pixel ratio, and the same in a web
   build. Each view's name ("User Perspective", "Top Orthographic", "Camera: …") is drawn in its
   top left corner too, and clicking it opens a Qt menu of projections, axis views and cameras;
   the core reports the click and where to open the menu. The active one of several views is
   outlined by the core, so the views need no frames or header bars and the dividers between
   them are thin dark lines (4 px, lit while hovered).
8. **Keys.** Blender's numpad keys (1 front, 3 right, 7 top, Ctrl for the opposite side, 5
   orthographic, 0 camera), and Option with the number row in the same layout for keyboards
   without a numpad (Shift for the opposite side). The number row alone stays with edit mode's
   select modes.

## Alternatives considered

- **Blender's navigation gizmo (axis balls only)** instead of a cube: smaller and familiar to
  Blender users, but the cube's labelled faces say what you'll see before you click, which
  helps people coming from Fusion, Maya or Unity. The cube has the axes too.
- **Qt widgets over the viewport** for the cube and the preview: native text and widgets, but
  overlapping a native window with widgets is unreliable on macOS and impossible to keep in
  step with the frame, and a web build would need it all again.
- **The preview as a second native window** over the viewport: interactive, but it has the same
  overlap problems and costs a second swapchain.
- **Text from a font atlas**: nicer type, but a font file, a glyph cache and a texture for a
  dozen labels. The stroke font can be replaced if labels grow.
- **Saving the viewport's camera and views in the file** (as Blender saves its UI): glTF has
  nowhere for it but extras, and viewing state shouldn't make a file dirty.

## Consequences

- Picking, the gizmo, pan and zoom work the same in every projection, since they all go through
  the camera's view and projection matrices.
- Gaussian splats project as if in perspective, so they're slightly off in orthographic views
  until their projection gets an orthographic case.
- The camera preview needs a surface that can be copied into (`COPY_DST`); where a surface can't,
  there's no preview.
- A camera view letterboxes rather than crops, so the viewport shows a little beyond the camera's
  frame, dimmed, as Blender does; there's no "lock camera to view" (navigating moves the view, not
  the camera) yet.

## Updates, 2026-12-10

- Decision 1's roll is no longer only for scene cameras: since ADR-0056 the arcball keeps a roll in ordinary views, and turning to an axis view eases it away.
- The navigation cube also turns to the opposite side when the face already looked from is clicked, and its turns level the roll (ADR-0056).
- Still open: auto-perspective, locking a camera to the view, and orthographic splats.
- On a trackpad (or Magic Mouse), scrolling no longer zooms: two fingers pan the view, as in
  Reality Composer, and with Option orbit it; pinching zooms, and a two-finger double tap frames
  the selection. Scroll events that come in phases with pixel deltas count as the trackpad's; a
  mouse wheel still zooms. While a drag, tool or flight runs, both are the wheel's as before
  (proportional editing's radius, flying speed). The UV editor pans and zooms the same way.
