# 0025 — An animation panel: a dope sheet of the active animation's channels

- Status: Accepted
- Date: 2026-10-31

## Context

The bottom panel's Timeline (ADR-0016) is one row: an animation menu, play, a frame slider with
ticks for the selected nodes' keys, and a frame field. It can't show what an animation is made
of, which nodes and properties it moves and when, and keys can't be selected, moved or
deleted except by Insert/Delete Keyframe on the current frame.

What people expect comes from Blender's Dope Sheet and Timeline, Maya's Time Slider and Dope
Sheet, and Unity's Animation window: a time ruler with a playhead, a channel list down the left,
and a row of keys per channel to the right, with summary rows that gather their children's keys.

glTF constrains the design:

- A channel animates one property of one target (a node's translation, rotation, scale or morph
  weights; with `KHR_animation_pointer`, any animatable property, such as a material's base
  colour). Its sampler's keys hold **all components at once**: a translation key has X, Y and Z
  at one time. So rows can stop at the property: there are no per-component keys to show apart.
- **Interpolation belongs to the sampler**, not to a key: step, linear or cubic spline for the
  whole channel.
- Channels may **share a sampler**, so moving one channel's keys can move another's.

## Decision (proposed)

1. **The Timeline view grows into a dope sheet** (its name, Shift+F12 and Option-Command-1
   stay), laid out as:

   ```
   ┌ Timeline ▾ ┐             [Walk ▾] [+]   ⏮ ◀◆ ▶ ◆▶ ⏭   [ 24 ] 0.80 s   Only Selected ◉   ⌕ Filter
   ├─────────────────────────┬──────────────────────────────────────────────────────────────────────┤
   │                         │ 0      10      20  ▼   30      40      50      60                    │
   │ ▾ Summary               │ ◆       ◆       ◆  │    ◆       ◆       ◆       ◆                    │
   │   ▾ ⬡ Hips              │ ◆       ◆       ◆  │    ◆       ◆       ◆       ◆                    │
   │       Translation  ⟋    │ ◆               ◆  │            ◆               ◆                    │
   │       Rotation     ⟋    │ ◆       ◆       ◆  │    ◆       ◆       ◆       ◆                    │
   │   ▸ ⬡ LeftLeg           │ ◆       ◆          │    ◆               ◆                            │
   │   ▾ ◐ Paint (material)  │                 ◆  │                            ◆                    │
   │       Base Color   ⌇    │                 ◆  │                            ◆                    │
   └─────────────────────────┴────────────────────┴─────────────────────────────────────────────────┘
   ```

   The header (in the bottom panel's header row, as the assets' filters are) has the animation
   menu (the rest pose, each animation, New Animation), transport buttons (first frame, previous
   key, play/pause, next key, last frame), the frame field and time, an Only Selected toggle and
   a name filter. The body is a channel list on the left and the key area on the right, sharing
   rows and vertical scrolling, with a ruler in frames across the top and the playhead as a
   vertical line through every row.

2. **Rows are Summary → target → property.** The summary row gathers every key of the
   animation; a target row (a node, or for animation pointers the material, light or camera
   they animate) gathers its properties' keys; a property row is one channel, with its
   interpolation as a small symbol (step, linear, curve). Gathered keys show as one diamond per
   time. Only Selected (on by default, as in Blender) lists only the selected nodes, the nodes
   inside them and their skins' joints (selecting a character lists its skeleton, as selecting an
   armature does in Blender), and the materials, lights and cameras they use. Clicking a target row selects that node in the scene.

3. **The core builds the rows**, as it builds the outliner's: `anim::sheet(read, animation,
   only_selected) → [{kind, depth, label, node?, channel?, interpolation?, keys: [seconds]}]`,
   so Python sees the same thing, and the frontend draws it (one custom-painted widget for both
   columns, so rows and scrolling can't drift apart).

4. **Navigating time**: dragging in the ruler scrubs (and clicking jumps); the wheel scrolls
   rows, Command-wheel (Ctrl-wheel in Blender) or a pinch zooms time around the pointer,
   horizontal scrolling or Option-wheel pans, and Home fits the animation (Blender's Home).

5. **Editing keys** (second step):
   - Keys are selected by clicking, Shift-clicking to add or remove, and dragging a box;
     A selects all, Option-A or Escape none (Blender's A and Alt+A). Selecting a summary or
     target diamond selects the keys it gathers. The key selection is the panel's (channel and
     time pairs, handed to the commands), not saved and not undoable.
   - Dragging selected keys moves them in time, snapped to frames (Shift without snapping,
     like the gizmo's slow drag); G then moving works too, as in Blender. One undo step:
     `anim.move_keys`.
   - Delete or Command-Backspace (Blender's X) deletes them: `anim.delete_keys`. A channel
     left without keys is removed.
   - T (Blender's interpolation menu) sets the selected channels' interpolation: Constant
     (step), Linear or Bézier (cubic spline, with tangents fitted from the neighbouring keys):
     `anim.set_interpolation`.
   - Command-C and Command-V copy keys and paste them at the playhead (Ctrl+C, Ctrl+V).
   - Keys on a sampler that another channel shares carry a warning symbol on their channel row,
     whose tooltip names the channels sharing it and says editing gives this channel its own
     copy. Editing them does that first (unless every channel sharing it is edited alike), so
     the other channels don't change. A channel's context menu shares keys again: Share Keys
     With lists the animation's channels of the same kind of property (`anim.assign_sampler`),
     and Give Its Own Keys copies them (`anim.unshare`).

6. **Selecting many, for lining animations up** (added after review): rows select as Finder's
   do (a click chooses a row's keys, Command-click adds or removes a row, Shift-click the rows
   between; a row whose keys are all selected is highlighted). Option-click on a key selects its
   column, every listed key at that time (Blender's Alt-click), K the columns of the selected
   keys, and [ and ] the keys before and after the playhead. Shift-S snaps (Blender's snap
   menu): Selection to Playhead moves the selection so its earliest key lands on the playhead,
   keeping the spacing, which lines up animations of several nodes; Selection to Nearest Frames
   (`anim.snap_keys`); Playhead to Selection. Clicking a node's row no longer selects the node,
   which with Only Selected would hide the other rows; its context menu does.
7. **New tracks** (added after review): "+ Track" above the channel list lists what the selected
   nodes, and the materials, lights and cameras they use, can animate, and a target's context
   menu what it can: a node's translation, rotation, scale, morph weights (with targets),
   visibility, selectability and hoverability; a material's factors, its extensions' numbers and
   colours (for extensions it uses) and its textures' transforms (for slots with a texture); a
   light's colour, intensity, range and cone angles; a camera's projection. Choosing one adds a
   track to the active animation (a new one if none) with a key at the playhead holding the
   current value (`anim.add_track`). Node transforms and weights are plain glTF channels; the
   rest are `KHR_animation_pointer` channels, saved with the extension. Booleans and integers
   step. A node flag's extension is added if the node hasn't got it. A property that has a track
   already is checked, and choosing it keys the playhead.
8. **Animated properties in the properties panel** (added after review): fields the active
   animation animates are outlined in Blender's colours, green animated, yellow keyed at the
   current frame, orange changed since (a node's transform moved, waiting for Insert Keyframe).
   Editing a property an animation pointer animates (a node's visibility, a material's colour)
   keys it at the current frame (`table.set` keys it instead of changing the rest value, which
   the animation would show over), so a visibility track's checkbox works.
9. **Keying any property** (added after review): a field an animation pointer can reach has
   Insert Keyframe on its label's context menu in the properties panel (a texture slot offers its
   transform's offset, rotation and scale), as do the node's Location, Rotation and Scale; it
   adds the track or keys the playhead (`anim.add_track`). Pointers now also reach a mesh's
   default morph weights (`/meshes/n/weights`) and the transforms of extensions' textures.
10. **The graph** (added 2026-10-31): the timeline's header switches between the dope sheet and
    a graph (Ctrl+Tab in the sheet, Blender's key), sharing the channel list, ruler, playhead
    and time zoom. The graph draws each listed property's components as curves of value over
    time (X, Y, Z, W red, green, blue, yellow; one value plain; morph weights around the colour
    wheel): steps, lines, cubic splines through their tangents, rotations as their spherical
    interpolation seen per component. Points select like keys (click, Shift, box, A, Option-A);
    dragging or G moves them in time (snapped to frames) and value (`anim.move_keys`, then
    `anim.set_values`, one undo step); Delete deletes their keys and T sets interpolation. The
    wheel moves the values over the graph, Command-Option-wheel zooms them, Home fits both.
    **Handles and rotations** (added 2026-11-01): selected keys of Bézier (cubic spline)
    channels show handles a third of the way to their neighbours along the tangent, the length
    glTF's Hermite curves imply; dragging one sets the tangent's slope, both sides together
    (aligned, as Blender's) or with Option only that side (`anim.set_values` with `"part"`
    `"in"`/`"out"`). Rotations graph as XYZ Euler degrees (the properties panel's convention)
    rather than quaternion components, which change together: the core sends each key's angles
    and the curve between keys sampled as playback slerps, unwrapped so angles run on past
    ±180°, and dragging one angle changes only it (`"part": "euler"`, the quaternion staying a
    unit one). Rotations have no handles: a quaternion spline's tangents don't map to angles.
    Each rotation has two Euler solutions; the graph takes the one nearest the sample before
    (Blender's "compatible" Euler), so a turn about Y past 90° runs on in Y rather than X and
    Z flipping to 180°, and an edited angle starts from the angles shown.
11. **Later**: a Graph view (the same channel list with value curves and tangent handles, as
   Blender's Graph Editor), an auto-key toggle, preview ranges and onion skinning.

## Alternatives considered

- **Per-component rows (X, Y, Z)**, as Blender's F-curves: glTF keys every component at the same
  times, so component rows would show identical diamonds. They belong in the Graph view, where
  each component is its own curve.
- **Keeping the Timeline and adding a separate Dope Sheet view**: two views with the same ruler,
  playhead and transport; the one-row timeline is the dope sheet with its rows collapsed.
- **A QTreeView for the channels beside a painted key area**: native expanding and keyboard
  focus, but two widgets whose row heights and scroll positions must stay in step.
- **Editing a shared sampler in place**: simplest, but moving one character's keys would
  silently move another's.

## Consequences

- Insert/Delete Keyframe stay as they are; the panel's key editing adds to them.
- Moving keys rewrites samplers' input (and for cubic splines, output) data: big animations
  rewrite their accessors on each move, which is fine at glTF sizes.
- Animations of nodes outside the shown scene still list, under their nodes.

## Review

Reviewed 2026-10-31: the view keeps the name Timeline; Only Selected is on by default; editing
keys of a shared sampler copies it, with a way to share keys again and a warning with a tooltip
on shared channels.
