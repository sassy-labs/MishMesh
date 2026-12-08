# 0047 — Cleaning keys and retargeting

- Status: Accepted
- Date: 2026-12-08

## Context

Exported animations are usually baked: a key on every frame for every bone, whether it moves or
not. BrainStem, a Khronos sample, has 57 curves of up to 1,309 keys each. Most of those keys lie
on the line between their neighbours, or repeat the bone's rest pose. They cost file size and
make the dope sheet (ADR-0025) hard to read.

Animations also often come from a different character than the one that should play them. A walk
cycle made for one rig has to be moved onto another rig with the same bones but different
proportions and bone orientations. Blender cleans keys with Clean Keyframes and Clean Channels
in its Key and Channel menus. It has no retargeting of its own; add-ons such as Rokoko's do it by
pairing bones by name.

MishMesh can do neither. It's item 15 of the roadmap's gaps.

## Decision

1. **Animation → Clean Keys** (`anim.clean_keys {"channels"?, "threshold"?}`) removes the keys
   a curve can do without. It works on every channel of the active animation, or the given
   channels. The dope sheet's context menu has it for a channel, and for the channels of the
   selected keys. As Blender's Clean Keyframes:
   - **A key goes when the curve without it stays within the threshold** (Blender's 0.001 by
     default) of it and of every key removed before it:
     - **Linear curves** compare with the line between the keys either side, or with the
       shortest turn for rotations, where `q` and `-q` are the same.
     - **Step curves** lose keys that repeat the value before them.
     - **Cubic splines** lose keys only on flat stretches: the same value, with level tangents.
     - **Quantized curves** lose only keys that repeat their neighbours exactly, since their
       values aren't in the property's units.
   - **Each curve keeps its first and last key**, so the animation runs as long as before. A
     linear curve also keeps one key in every 129 in a row at most. Without that, checking every
     removed key makes long flat stretches quadratic: BrainStem took 36 s, and now takes under
     a second.
   - **A channel that holds its node's own translation, rotation or scale throughout is
     removed**, as Blender's Clean Channels removes it. The node then stays where it is anyway.
     It stays if it's the only channel reaching the animation's end, so the animation's length
     doesn't change. A glTF animation can't be left without channels either.
   - Shared samplers (ADR-0025) are cleaned once, for all their channels.
2. **Animation → Retarget to Selected Skeleton** (`anim.retarget {"animation"?}`) copies the
   active animation from the skeleton it moves onto the active node's skeleton, as a new
   animation named "… (Retargeted)", which becomes the active one:
   - **The target skeleton** is the active node's skin's joints, or, for a node without a skin,
     the node and everything below it.
   - **Joints pair up by name.** Matching ignores case, a namespace before the last `:` or `|`
     (`mixamorig:Hips`), a copy's numbering (`.001`), and spaces, dots, dashes and underscores.
     Unpaired joints keep their rest pose.
   - **Rotations carry over in world space, relative to each skeleton's rest pose.** Each joint
     turns in the world the way its partner turns from rest. So bones with different rest
     orientations still move alike, as long as both rest poses stand the same way (both in
     T-pose, say).
   - **Only the root moves.** The topmost paired joint whose partner has animated translation
     passes its movement on, scaled by how much bigger the target is: its bones' total length
     between paired joints, over the source's. Other joints keep their own bone lengths, and
     scale isn't carried over.
   - **Keys:** at every time the source keys, and on every frame where the source uses cubic
     splines. The result is linear, and cleaned of redundant keys.
   - **Refusals:** when no joint's name matches one the animation moves, and when the selected
     skeleton is the one the animation already moves.

Each is one undo step.

## Alternatives considered

- **Pairing joints by hierarchy** (the n-th child of the n-th child) instead of by name.
  Skeletons from different tools differ in their extra bones (twist bones, end bones). Names are
  what rigs share, and retargeting tools default to them.
- **Copying local rotations as they are.** That's exact when both skeletons have the same rest
  orientations, and wrong as soon as one bone's rest is rolled differently. The world-space
  difference from rest covers both.
- **Carrying every joint's translation, scaled.** Most rigs animate only the root's
  translation, and scaling the others stretches bones whenever the proportions differ.
- **Curve fitting**, replacing dense keys with fewer cubic spline keys. That rewrites curves
  instead of removing keys. Clean Keys removes keys and leaves the rest as they were.

## Consequences

- Baked animations shrink, and the dope sheet shows where things actually change.
- An animation can be shared between characters whose bones are named alike.
- Retargeting needs matching rest poses. A T-pose skeleton and an A-pose skeleton will move
  differently.
- The conformance run cleans every animation of all 112 sample models, and retargets the first
  animation of every skinned one onto a copy of itself. Every result validates with no errors.
