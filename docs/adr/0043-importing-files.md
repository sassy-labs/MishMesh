# 0043 — Importing files

- Status: Accepted
- Date: 2026-12-04

## Context

File → Open replaces what's in the window. Getting a model, a material, an image or a metadata
packet from a file into the open document takes detours today: open the file in a second
window and drag its assets over (ADR-0026), copy and paste its nodes (ADR-0042), or drop images
onto the asset browser. Blender has File → Import → glTF 2.0, which adds a file's scene to the
open one; images go in through the image editor or a texture node. It's item 11 of the roadmap's
gaps.

## Decision

1. **File → Import**, a submenu with four entries, each opening a file dialog. Each import is one
   undo step, and none runs in edit mode. Blender has no key for importing, so none of them has one.
   - **Model…** (`.gltf`, `.glb`)
   - **Materials…** (`.gltf`, `.glb`)
   - **Image…** (PNG, JPEG, WebP)
   - **XMP Metadata…** (`.jsonld`, `.json`)
2. **A model** is added the way a paste is (ADR-0042), with `import.model {"data": base64}`:
   - The default scene's roots are added to the shown scene, after its own roots, and become the
     selection.
   - Everything the nodes need comes along, including their skins and animation channels. The
     channels join the document's animations of the same name.
   - Equal images, samplers, textures and materials are reused, and taken names get Blender's
     numbering.
   - The file's other scenes and its metadata stay behind.
   - A `.gltf` loads its `.bin` and images from its own folder. The frontend reads the file through
     the bindings, which pack it into one glTF binary for the command.
3. **Materials** come in as assets with `import.materials {"data": base64}`, and the asset browser
   shows the last of them:
   - Every material of the file comes along, with its textures, images, samplers and extensions,
     whether anything in the file uses it or not.
   - Equal materials are reused. Importing the same library twice adds nothing.
   - A new material whose name is taken gets Blender's numbering.
   - Picking a single material stays what dragging between windows does.
4. **An image** becomes a texture showing it, as dropping it onto the asset browser does
   (`object.new` with `image`). The asset browser shows the texture.
   - PNG and JPEG are the texture's core source.
   - WebP is its `EXT_texture_webp` source, as `image.convert` makes it. `object.new` now takes
     WebP too.
5. **XMP metadata** is a JSON-LD object with an `@context`, the packet `KHR_xmp_json_ld` holds,
   added with `import.xmp {"packet": {...}}`:
   - If the document has no metadata of its own, the packet becomes the document's (the asset's).
   - Otherwise it's only added to the metadata packets, for attaching where it belongs in the
     inspector.

## Alternatives considered

- **Importing every scene of a model**, each as a new scene. A file's other scenes are usually
  variants of its default one, and Blender's importer takes the active scene. A whole file with
  all its scenes is what Open is for.
- **A dialog for choosing one material** from a file. Opening the file beside the document and
  dragging the material over already does that, with previews. Importing all of a library's
  materials is the case drags make tedious.
- **Reading `.xmp` sidecar files** (RDF/XML). Converting RDF/XML to JSON-LD is a project of its
  own, and the tools that write `KHR_xmp_json_ld` write JSON-LD.
- **Importing by dropping a glTF onto a viewport**, instead of opening it as dropping onto the
  window does now. That could follow, using the same command, once the window tells a drop onto
  a viewport apart from one onto the window.

## Consequences

- A scene can be built up from several files. A material or texture library comes in with one
  dialog.
- The conformance run imports every one of the 112 sample models, and its materials, into a
  document already holding one of them. Every result validates with no errors.
- An imported `.gltf` gets embedded into the open document's storage, as any added image does.
