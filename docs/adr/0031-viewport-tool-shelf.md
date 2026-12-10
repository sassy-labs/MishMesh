# 0031 — A tool shelf down the viewport's left side

- Status: Accepted
- Date: 2026-11-05

## Context

Edit mode's modelling tools (extrude, inset, loop cut, merge, dissolve, delete) were buttons in
the title bar's toolbar, next to the mode switch and select modes. The toolbar was getting full,
bevel and subdivide had no button at all, and Blender users look for these tools on the viewport's
left edge (Blender's toolbar, T).

The viewport is a native Metal surface embedded with `QWidget::createWindowContainer`. Qt widgets
can't float over it reliably on macOS (the native view draws above them), and the core's screen
overlay (`hud.rs`) draws only vector shapes and stroke text: no icons, tooltips or menus.

## Decision

1. **A vertical toolbar beside the views, not over them.** The central widget is the tool shelf
   (a fixed, vertical `QToolBar`) followed by the viewport area. Its buttons are native tool
   buttons with SF Symbols, tooltips with shortcuts, and enabled states taken from their commands,
   exactly as the title bar's were.
2. **It holds the current mode's tools.** Object mode: Add (menu) and Delete. Edit mode on a mesh,
   grouped: Extrude, Inset, Bevel | Loop Cut, Knife, Bisect, Subdivide | Merge (menu), Dissolve, Delete. Sculpt
   Mode: its brushes (Draw, Inflate, Smooth, Flatten, Pinch, Grab) as checkable tools, one
   checked. The shelf is as wide as its widest mode and always shows, so switching modes never
   moves the views.
3. **Buttons run commands, as the menus do.** They are one-shot operators (modal ones start from
   the active view's centre), not Blender's sticky "active tool" that changes what a drag does.
4. **Brush settings stay in the title bar**: size, strength and symmetry, and Weight Paint's
   joint. Weight Paint has no tools of its own yet, so its shelf is empty.
5. Without a GPU (no viewport) the buttons stay in the title bar.

## Consequences

- One more place to look for tools, but the one Blender users expect; the title bar keeps modes,
  selection modes, shading and layout.
- The brushes have no keys of their own yet (Blender's X, I, Shift+S, …); several clash with edit
  mode's, so they'd need to be scoped to Sculpt Mode first.
- Tools without commands yet (spin) have no button until they exist; the knife and bisect
  joined the shelf with ADR-0032.

## Alternatives considered

- **Floating widgets over the view**: would need native child windows over the Metal layer, with
  the stacking and transparency problems Quick Look ran into (see commit 72672f7).
- **Drawing the shelf in the core's HUD**: per-view and truly overlaid, like Blender, but needs
  icons drawn as vector shapes, hover tooltips and menus routed through the viewport window.
  Worth revisiting if views need their own shelves in split layouts.

## Updates, 2026-12-10

- The edit-mode shelf now starts with Box Select and Paint Select (ADR-0051) and Proportional Editing with its falloff menu (ADR-0054): Box | Paint | Proportional | Extrude, Inset, Bevel | Loop Cut, Knife, Bisect, Subdivide | Merge, Dissolve, Delete.

## Updates, 2026-12-11

- The shelf floats over the views' left edge instead of taking a column beside them. It's a
  half-transparent palette with rounded corners: on macOS a child window on a blurred native
  material (it moves with the main window and stays just above it), elsewhere a translucent
  frameless window. It sits below the view label, and is never taller than the view; the tool
  bar's » button holds what doesn't fit. Adjust Last Operation moves to the right of it.
- Every button is the same 30-point square with its icon centred. A button with a menu
  (Add, Proportional Editing, Merge) shows a small triangle in its corner instead of an arrow
  beside the icon. Proportional Editing toggles on a click; holding it or a right click opens
  the falloffs.
- Wayland doesn't let an app place its own windows, so there the shelf may not sit over the views.
- Decision 4 is replaced: the brush's settings and Weight Paint's joint leave the title bar for
  **tool options**, a palette of the same kind to the right of the shelf, titled with the tool in
  use and holding only its settings. A sculpt brush ("Grab Brush") has its radius, strength and
  mirroring; Weight Paint adds the joint; proportional editing, while on in edit mode, its falloff
  and its radius in scene units. It hides when the tool in use has none, and the shelf hides in a
  mode without tools (Weight Paint), the options taking its place. Changing a setting gives the
  keyboard back to the main window. The palette catches up when the event loop goes idle, since
  these settings are session state that changes without the document reporting it (O, [ and ],
  the wheel during a proportional drag).
- Right-clicking a 3D view while nothing is in progress opens its context menu, as Blender's
  with left-click select: the mode's common operations (in Object Mode copying, duplicating,
  deleting, joining and separating; in Edit Mode the mesh tools, dissolving, selecting and
  proportional editing; while sculpting or painting the brushes), with their keys, under a
  search field that takes typing at once and finds any command in the menu bar by name or
  menu, with where it lives. Return runs the first match, Down goes into the list. A right
  click still cancels a drag or tool in progress, and the UV editor has no such menu.
