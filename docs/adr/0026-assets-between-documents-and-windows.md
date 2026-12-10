# 0026 — Assets move between documents as small glTF packages; several windows

- Status: Accepted
- Date: 2026-10-31

## Context

Dragging an asset (a material, a mesh, a texture) worked within one document: the drag named
the object by its row, which means nothing to another document. People expect to drag assets
between open files, between windows of one app and between running copies of it, as they do
between Finder windows, and to drop image files from Finder to make textures. There was also no
way to open a second document beside the first.

## Decision

1. **A drag carries a package.** Besides its table and row, an object drag names the document it
   came from (an id per open document) and carries a package: a glTF binary holding the object
   and what it needs (a material's textures, their images and samplers, its extensions; a mesh's
   primitives and their materials; a camera; a light). Dropped on its own document the row is
   used as before; dropped on another, `object.receive` copies the package's object in, and the
   drop (assigning it, placing it in the viewport, attaching it to a node) runs on the copy, one
   undo step for both. glTF is the format because it's what both sides read and write already,
   it works across processes, and a package is a valid file someone could save.
2. **Copying between documents** goes table by table: each row is copied as its typed value (so
   bulk data such as image bytes and vertex buffers comes along), then its references are pointed
   at copies through reflection, and rows attached to it (extensions, primitives) are copied too.
   A mesh's polygon form names materials by handle and is fixed up by hand. Material variant
   mappings stay behind: variants are the document's own. Scenes and nodes don't travel.
3. **Files from Finder.** PNG and JPEG files dropped on the asset browser become textures with
   their images embedded; dropped on an object in a viewport, a texture on its material, as a
   dragged texture does. A `.glb` or `.gltf` dropped on the window opens it. Assets dragged from
   another document onto the asset browser are copied in without being assigned.
4. **File → New Window** (Option-Command-N, as Finder's and Safari's; Blender's New Main Window
   has no key) opens another window with its own document. The app's one Python interpreter
   stays with the first window; others have no Python console.

## Alternatives considered

- **Sharing rows across documents** (one store, several documents): documents are separate files
  with separate undo; sharing would tie their histories together.
- **A custom serialization of rows**: tighter than glTF, but a second format to keep in step with
  the schema, which glTF export and import already follow.
- **Copying the whole source document** into the drag and picking the object out on the other
  side: simple, but a material from a 200 MB scene would carry the scene.

## Consequences

- A drag builds its package when it starts, so dragging a heavy mesh costs an export up front.
- Objects copied in are new rows: dragging the same material twice makes two copies.
- Python scripts can't reach documents in windows after the first.

## Updates, 2026-12-10

- Decision 2's copying of each row as its typed value is amended by ADR-0042 §5: every table is copied with Transaction::copy_row_from.
