# 0016 — Animation plays into a derived pose layer; keys are inserted explicitly

- Status: Accepted
- Date: 2026-10-28

## Context

M7 brings animation playback, keyframe editing for node transforms and morph weights, and skin
preview. The document already holds glTF's animations as authored tables (`Animation`,
`AnimationSampler` with input times and output values as bulk data, `AnimationChannel` naming a
node and a path) and skins (`Skin`, `SkinJoint`), but nothing evaluates them: models show in their
rest pose. Decisions were needed on where an animated pose lives, how editing interacts with it,
and how time is counted.

## Decision

1. **Playback state is editor state.** A session table holds the active animation, the current
   time (seconds, as glTF counts) and whether it's playing. Changing frame doesn't touch the
   document: it isn't undoable and doesn't mark the file modified.
2. **The pose is a derived layer.** The runtime evaluates the active animation at the current time
   into a derived table: per animated node, its translation, rotation, scale and morph weights.
   Rendering, picking, skinning and the gizmo read a node's posed values where the pose has them
   and its authored ones otherwise. The authored node transforms are the rest pose and never
   change during playback.
3. **Evaluation follows the glTF spec**: step, linear (rotations by spherical interpolation) and
   cubic spline with its tangents; times before the first key hold the first value, after the
   last the last.
4. **Keys are inserted explicitly, as in Blender.** Insert Keyframe (I outside edit mode; inset
   keeps I in edit mode) keys the selected nodes' translation, rotation and scale at the current
   time, in the active animation, creating the animation, channels and samplers it needs (linear
   interpolation). Moving an animated property with the gizmo changes a temporary pose, shown
   until it's keyed or the frame changes; moving an unanimated one changes the rest pose, as
   before. An auto-key toggle can come later.
5. **The timeline counts frames.** It shows and snaps to frames at the document's frame rate (30
   by default), saved with the document in a private `MISHMESH_timeline` root extension. Keys
   inserted from the timeline land on frames; keys a file brings keep their exact times.
6. **Order:** evaluation and playback with a timeline first, then GPU skinning and morph targets,
   then keyframe editing.

**Amended 2026-10-31 (ADR-0025's review):** Insert Keyframe keys only what changed: an animated
translation, rotation or scale moved since the frame changed (its temporary pose), and an
unanimated one away from its default (morph weights away from zero). Tracks left alone keep
their keys, so keying a move doesn't re-key a rotation the animation already has (which, between
half-turn keys such as AnimatedCube's, could bake in the other direction), and no empty scale
track appears. A node the animation doesn't move yet, at rest, gets translation and rotation
keys, so I always starts something.

## Alternatives considered

- **Playback writing into the nodes' transforms**: simpler, but every frame becomes a document
  change, filling the journal and the undo history, and the rest pose is lost unless restored.
- **Auto-keying animated properties** whenever they're moved: no temporary state, but it's easy
  to change an animation by accident; it can come as an opt-in toggle.
- **Seconds on the timeline**: glTF's own unit, but frames are what animators work in and snap to.

## Consequences

- Everything that reads node transforms for display (world matrices, bounds, picking, the gizmo)
  goes through one posed lookup.
- The pose is rebuilt when the time, the active animation or its data changes; evaluation is
  cheap next to drawing.
- Python sees the pose like any derived table, and can scrub through the playback commands.
