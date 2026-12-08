# 0046 — Making cameras

- Status: Proposed
- Date: 2026-12-08

## Context

MishMesh shows a file's cameras, looks through them (ADR-0021) and edits their values in the
viewport (ADR-0027). It can't make one. Add has empties, meshes and lights, but no camera. A
camera that shows a scene the way the editor's view shows it has to be placed by hand.

Blender has three operations for this:
- **Add → Camera** puts a camera at the 3D cursor.
- **Align Active Camera to View** (Ctrl+Alt+Numpad 0) moves the active camera to the view, then
  looks through it.
- **A camera from the view** is Add → Camera followed by that alignment, since Blender has no
  single command for it.

It's item 14 of the roadmap's gaps.

## Decision

1. **Commands get the active view.** A frontend already sets the placement point before running
   a command. It now also sets the view, as a glTF camera node would hold it:
   - the eye
   - a rotation that turns -Z to where the view looks and +Y to its up
   - a lens:
     - **A perspective view** gets its field of view and the viewport's aspect ratio. Its near
       plane is the view's own, and its far plane is infinite.
     - **An orthographic view** gets its `xmag` and `ymag`, near 0, and a far plane beyond the
       target.
   Scripts set it with `Document::set_view`.
2. **Add → Camera** (`camera.add`) adds a node named Camera, with a perspective camera, as a new
   root at the placement point (the view's orbit centre), and selects it.
   - It keeps glTF's usual lens: about 46° tall, no aspect ratio, near 0.01, and an infinite far
     plane.
   - It's turned the way the view looks, so looking through it shows the same direction. Blender
     aligns a new camera with the world instead, which looks along -Z here, wherever the view is.
     That's still what a script gets when it sets no view.
3. **Add → Camera From View** (`camera.add_from_view`) adds a camera at the view's eye with the
   view's lens, so looking through it shows what the view showed. It refuses when no view was
   set.
4. **View → Viewpoint → Align Active Camera to View** (`camera.align_to_view`; Blender's
   Ctrl+Alt+Numpad 0, and Ctrl+Alt+0 without a numpad; Cmd+Option+0 on macOS) moves the active
   node, which must have a camera, to the view's eye and direction. The view then looks through
   it.
   - **The lens stays as it was.** Blender's alignment changes only where the camera is.
   - **Its parent is taken into account** and its own scale is kept, so it lands at the eye in
     the world.
   - **Refusals:**
     - when the node's translation or rotation is animated, since the animation would move it
       back
     - when its parent would shear it
   - It runs only outside edit mode.

All three are one undo step each.

## Alternatives considered

- **Add → Camera aligned to the world**, as Blender does. In a Y-up file that looks
  horizontally along -Z, often away from what's being looked at. Turning it to the view costs
  nothing, and Camera From View covers placing it at the eye too.
- **One command, Add Camera with a "from view" option.** Two menu entries are easier to find,
  and Blender users know the alignment as an operation of its own.
- **Alignment also copying the view's lens.** A camera's lens is usually chosen on purpose, as a
  focal length or a frame shape. Camera From View makes one with the view's lens when that's
  wanted.

## Consequences

- A scene's cameras can be set up in MishMesh, from what the editor's view shows.
- Looking through a camera widens the view so the camera's whole frame fits. Camera From View
  while looking through a camera takes that wider lens.
- The conformance run adds cameras from a perspective and an orthographic view and from Add →
  Camera to all 112 sample models, and aligns every camera they already have. Every result
  validates with no errors.
