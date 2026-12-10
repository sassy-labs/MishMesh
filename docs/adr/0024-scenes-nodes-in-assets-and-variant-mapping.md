# 0024 — Scenes and nodes in the asset browser; mapping material variants per mesh

- Status: Accepted
- Date: 2026-10-31

## Context

The asset browser (ADR-0020) listed glTF's root-level objects but left scenes and nodes to the
outliner, so there was no way to make a scene, and switching scenes meant finding it in the
outliner. `KHR_materials_variants` variants could be made on the glTF asset, but which material a
primitive shows in a variant was only editable as raw `VariantMapping` rows added to the mesh
(a primitive index, a variant and a material per row), with nothing showing which primitives a
variant leaves alone.

## Decision

1. **Scenes are assets.** The asset browser lists them first, previewed as they render, the
   default one in bold. Double-clicking one opens it in the viewports (`scene.view`, viewing
   state); its context menu also sets it as the default. The browser's New menu (and its context
   menu) makes scenes, materials, cameras, lights, samplers and material variants
   (`object.new`); a new scene opens at once and shows in the properties to be named.
2. **Nodes are browsed as folders.** The browser lists the root nodes (those without a parent),
   each previewed with its children and badged with how many it has. Double-clicking one with
   children shows them instead, with a path above the grid back to the root nodes. Clicking a
   node selects it, as in the outliner. A root node dragged onto a scene's row in the outliner
   (or onto one of its nodes' rows) becomes one of that scene's roots too, and dragged into a
   viewport, one of the shown scene's (`object.drop {"table": "Node", "row", "scene"?}`); glTF
   lets a node be a root of several scenes. Nodes inside others and scenes don't drag.
3. **Previews carry their kind.** Each preview has its kind's symbol (the outliner's) in a badge
   at its upper left, so scenes, nodes and meshes, which can look alike, are told apart in a
   mixed grid. Objects without previews show the symbol alone.
4. **Variants are mapped per mesh, in a Material Variants section.** Under a mesh's primitives,
   the inspector lists every variant of the document, each with a material menu per primitive:
   "Its Own (…)" keeps the primitive's material in that variant, any other choice maps it
   (`variant.map {mesh, primitive, variant, material | null}`, which adds, changes or removes the
   one mapping). An eye button beside each variant shows it in the viewports (`variant.show`),
   and New Variant makes another. The raw `VariantMapping` rows no longer show as components.

## Alternatives considered

- **Nodes expanding in place in the grid**, as a tree would: an icon grid has no room for
  indentation, so children would be hard to tell from their parent's siblings. Folders (as
  Finder or Unity's project browser) keep one level at a time.
- **Grouping the grid by kind under headers**, instead of badges: clearer with "All Objects",
  but Qt's icon grid has no section headers, so it would mean one grid per kind stacked in a
  scroll area, with selection and keyboard movement split between them. The grid already lists
  kinds in order; the badge tells them apart where they meet.
- **Every node in the grid**: thousands in a big file, most meaningless out of context.
- **A primitives × variants table**: clearer at a glance, but too wide for the properties panel
  past two variants; one block per variant stays narrow.
- **A recording mode** (show a variant, then assigning a primitive's material maps it): quick,
  but the same field would edit different things depending on viewing state. It can come later
  on top of `variant.map`.

## Consequences

- A variant's view of other meshes isn't shown from the variant itself; the variant's inspector
  could list its mappings later.
- Mappings name primitives by position, as glTF does; reordering or deleting primitives can leave
  them pointing at others.
- Node previews render the node apart from its parents, turned as in the scene.

## Updates, 2026-12-10

- Decisions renumbered 1 to 4 (there was no 3).
- Each variant also has a remove button (variant.remove).
