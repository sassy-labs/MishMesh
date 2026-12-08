# 0048 — Partial export

- Status: Accepted
- Date: 2026-12-08

## Context

Export (ADR-0018) writes the whole document. Often only part of it is wanted:
- one prop out of a scene, for another project or a bug report
- one texture, to touch up in an image editor
- one accessor's values (positions, keyframe times, inverse bind matrices), to check in a
  spreadsheet or feed to another tool

Blender's glTF exporter has Limit to → Selected Objects. Its image editor has Image → Save As.
For raw data, glTF tools usually mean reading the buffer by hand. MishMesh has none of these.
It's item 16 of the roadmap's gaps.

## Decision

1. **File → Export… → Selected nodes only** writes the selected nodes, and nothing else, with
   the export's other options (compression, textures, tangents):
   - **What goes is what Copy packages** (ADR-0042):
     - the topmost selected nodes and everything below them
     - the meshes, materials, textures, images, skins, cameras and lights they use
     - the animation channels on them
   - **The exported roots stay where they are in the world:** their parents' transforms fold
     into their own.
   - The option is off, and can't be ticked, when nothing is selected. The suggested file name
     gets "-selection".
   - Scripts call `files::export_selection`.
2. **Save Image…**, in the content browser's context menu on an image or texture, writes the
   image's own bytes as the document holds them, unconverted. The extension (`png`, `jpg`,
   `webp`, `ktx2`) comes from its MIME type, or else from what its bytes start with. Converting
   is a step of its own, Convert Image To (ADR-0033).
3. **Save Data…**, in the context menu of an accessor's summary in the inspector ("VEC3 F32 ×
   24"), writes its values to a file. The file name's extension picks the format:
   - **CSV** (`.csv`): one line per element, its components separated by commas, as the
     values mean. Normalized integers are written as the fractions they stand for, other
     integers as integers.
   - **Binary** (`.bin`): as a glTF buffer holds it, tightly packed. That's its component type,
     little-endian, with normalized integers as stored and matrix columns padded to 4 bytes.
   The inspector shows accessors for primitives' attributes and indices, skins' inverse bind
   matrices, and animation samplers' times and values. Scripts also reach morph targets through
   `files::accessor_data`.

## Alternatives considered

- **Export Selection as a menu entry of its own**, beside Export…. The selection is one more
  thing to limit an export by, as in Blender. As an option in the dialog it combines with
  compression and the rest.
- **Saving images in a chosen format.** Convert Image To already changes an image's format in
  the document. Saving converted bytes would make a file that differs from what the document
  exports.
- **Accessors as JSON arrays.** CSV opens in spreadsheets and reads line by line, and binary
  matches what glTF tools expect.

## Consequences

- Part of a scene can leave MishMesh without deleting the rest first.
- Textures and raw data can go to other tools and come back: an image through Replace or
  import, and values through Python.
- The conformance run exports the first mesh node of each of the 112 sample models alone,
  reopens it, and validates it with no errors.
