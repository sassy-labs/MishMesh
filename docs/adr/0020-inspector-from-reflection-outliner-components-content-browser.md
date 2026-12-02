# 0020 — An inspector built from reflection; components in the outliner; a content browser

- Status: Accepted
- Date: 2026-10-29

## Context

The properties panel showed a node's name and transform, plus a hand-built section for its
light. The document holds far more: meshes and their primitives, materials with up to a dozen
extensions, cameras, skins, node flags, metadata, and tables Python defines at run time. Writing
a panel per table doesn't scale, and Python's tables would never get one.

glTF also makes editing unintuitive in a particular way. Most things are "children of the root":
objects in root-level lists that others reference by index. A mesh, material, camera, light or
skin can be shared by many users, so editing it changes all of them. Editors handle this in
different ways:
- Blender shows the users count on a datablock and offers "Make Single User".
- Unity edits the shared asset in its own inspector, with prefab overrides.

## Decision

1. **The inspector is a view model in the core, drawn generically.**
   `runtime::inspector::inspect(table, row)` returns, as JSON, sections for:
   - the object itself;
   - the components it references (a node's mesh, camera and skin);
   - the rows attached to it. Those are rows of tables whose first column is an indexed
     reference to it: a node's flags, a material's extensions, a mesh's primitives, any Python
     table keyed the same way.

   A pure link table (only references, such as `NodeLight`) shows what it links to. Fields come
   from reflection, read through `Posed` so animated values show at their pose. Frontends draw:
   - one collapsible section per row and one editor per value: number, vector, colour (sRGB
     swatch over linear values), angle (degrees over radians), enum choices, optional number,
     text, or a nested map such as a texture reference or a camera projection;
   - references as links that inspect their target.

   Edits use `table.set`.

   **How a value is shown is declared, not guessed.** A column's definition carries a hint
   (`Hint`: colour, angle, index, or choices), and structured types say how their fields are shown
   (a texture reference's UV sets are indices and its transform's rotation an angle):
   - Rust tables mark columns `#[hint(color)]`, `#[hint(angle)]` or `#[hint(index)]`; an enum's
     variants are its choices, from `reflect_unit_enum!`.
   - Python tables use `mishmesh.Color()`, `mishmesh.Angle()` and `mishmesh.Choice([...])`. Their
     hints are saved with the table in `MISHMESH_tables`; when the extension has defined the
     table already, its own hints win over the file's.
   - The view model gives each field its `hints` by path (`""` for the value itself) and its
     `options`; the inspector falls back to the plain editor for the type.

   **References are chosen.** A reference field is a menu of its table's rows (with None when it
   can be empty) and a link to inspect the row; `table.set` refuses handles to rows that don't
   exist. A material's texture slot takes a texture when it has none, and one it has can be
   removed, or given a `KHR_texture_transform` (at the identity) and lose it again.

   **New objects are made where they're assigned.** `object.new` makes a material, a texture
   (from a PNG or JPEG, embedded), a sampler, a camera or a light, named after its table
   ("Material 2" when "Material" is taken), and assigns it in the same undo step: to a reference
   column or a field within one (a slot's texture), or by linking a light to a node that has none.
   Pickers whose target can be made end with "New …" ("New Texture from Image…" asks for the
   file), and a node's Add Component offers a new camera and light when it lacks them.
2. **Sharing is explicit.** Every section says how many objects use it ("shared by 3").
   `object.make_single_user` gives one user its own copy, with what's attached to it: a copied
   material keeps its extensions, a copied mesh its primitives. Copies are typed where tables
   hold bulk data.
3. **Components are added and removed per object.** The inspector lists what can be attached
   but isn't: material extensions, node flags, Python tables. "Add Component", at the bottom as
   in Unity, runs `object.add_component`. Every component section has a remove button: an attached
   row is deleted (`object.remove_component`), a used component (a node's mesh, camera, skin) is
   let go of by clearing the column that uses it, and a linked one (a node's light) loses its
   link. The objects themselves stay in the file. A component's own attached rows (a mesh's
   primitives, each with its material) are listed under it, numbered.
4. **The outliner shows what nodes use.** Under each node come its mesh, light, camera and skin,
   with their names and user counts, and under a mesh its primitives with their materials
   (collapsed at first). Selecting one selects the node, as in Unity and Blender; double-clicking
   one inspects it.

   **Scenes are viewed separately from the default.** The outliner lists every scene, marking
   the default one (the one viewers show) and dimming those the viewports don't show:
   - "View Scene" (or a double-click) shows a scene (`scene.view`). This is viewing state, like
     the shown material variant: it's kept in a session table, so it isn't saved, doesn't modify
     the file and isn't undoable. New nodes go into the viewed scene.
   - "Set as Default Scene" (`scene.set_default`) is an edit of the file, undoable.
   - Files open showing their default scene. `runtime::scenes::shown_scene` (the viewed scene,
     else the default, else the first) is what the viewport, picking, lights and `node.add` use.
5. **A content browser lists the root-level objects** (`runtime::inspector::assets`): meshes,
   materials, textures, images, samplers, cameras, lights, skins, animations, material variants
   and metadata packets, each with its users (or "unused"). It's a grid in the bottom panel,
   filtered by kind and name. Materials, meshes, textures and images show previews
   (`runtime::preview`, `Gpu::render_preview`): a material on a sphere, a mesh turned as the
   first node using it is and framed to its silhouette, a texture on a tile turned a little away
   from the viewer (sampled as materials sample it, so it reads as a surface), and an image flat,
   as the picture itself, over a checkerboard where it's transparent. Textures and images look
   alike otherwise, so the turned tile is what tells them apart. A preview is staged as a scene
   in a transaction that's rolled back (`Document::with_scratch`), so it never touches the
   document or its history; frontends render them one at a time while idle and again once edits
   settle, and share them: the inspector's reference menus show each row's preview, as Unity's
   object fields do. Other objects show their kind's symbol.
   Choosing an object inspects it in the properties panel, which makes the inspector for a
   material the material editor. Dragging one onto a reference of its kind in the inspector (a
   primitive's material, a texture slot's texture) assigns it. Dragged into a viewport
   (`object.drop`), a material or texture lands on the object under the pointer, which is
   highlighted while dragged over (a material becomes its mesh's, a texture its materials' base
   colour, with a new material if it has none), and a mesh, camera or light becomes a new object
   where it's dropped (on a surface, else on the ground). Dropped onto a node in the outliner or
   onto a node's properties (`object.drop` with `attach`), a mesh, camera or light becomes that
   node's instead, and a material or texture dresses its mesh as in the viewport. Each drop is one
   undo step. The outliner's context menu adds a child node, adds what the inspector's Add
   Component offers, and deletes.

## Alternatives considered

- **Presentation from column names** (`*color*` is a colour, `*angle*` and `*fov*` in degrees):
  works with no schema change, but guesses wrong for Python tables and breaks on renames.
- **Hand-written panels per table**: richer layouts, but one per table forever, none for
  Python's tables, and they drift from the schema.
- **Showing a shared component inline without saying it's shared**: simpler, and the usual
  source of "why did my other object change?".
- **Unity-style prefab overrides** for shared components: powerful, but glTF has no notion of
  overrides to save them as.
- **Viewing a scene by making it the default**, as first built: one concept fewer, but looking
  at another scene edited the file and the undo history.

## Consequences

- New tables, Python's included, show up in the inspector and the content browser without UI
  code. Presentation hints are part of a column's schema, so a Python table's colours and angles
  show as such without the inspector knowing its names.
- Things the generic inspector can't do yet: editing raw JSON (extras, unknown extensions),
  per-field undo labels beyond "Edit <column>", and making meshes, skins or animations, which
  need tools of their own.
- User counts scan the document's references on every refresh. That's fine for typical files,
  and an index can come when large ones need it.
- Replaces the hand-built light section; the generic one shows the same fields (with angles in
  degrees and the colour as a swatch), though not the light-specific touches such as "Sun"
  naming and lux/candela units.
