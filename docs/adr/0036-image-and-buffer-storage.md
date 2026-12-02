# 0036 — Where a saved file keeps each image and its buffer

- Status: Proposed
- Date: 2026-12-02

## Context

glTF can keep an image in three places: in a buffer (through a buffer view), in a file next to
the `.gltf`, or inline as a base64 `data:` URI. The binary buffer of a `.gltf` is likewise
either a `.bin` file or a data URI. MishMesh decided this by file type alone:

- A `.glb` embedded every image.
- A `.gltf` kept an image as a file only if it was opened from one, and put every other image
  in the buffer.
- Data URIs became buffer views, and a self-contained `.gltf` (with an inline buffer) saved as
  a `.gltf` plus a `.bin`.

Gestaltor sets this per image. It's item 4 of the roadmap's gaps.

Saving also wrote each file image to its URI exactly as the file named it. A `.gltf` naming an
image `../../something` would, once saved, write outside its folder.

## Decision

1. **`Image` gains `storage`:** `Buffer` (the default), `File` or `DataUri`. Opening a file sets
   it to where the image was, so Save keeps the file's layout. `uri` becomes the file name a
   `File` image is written to. The inspector shows `storage` as a choice; changing it is an
   ordinary undoable edit.
2. **`Asset` gains `buffer_storage`:** `File` (a `.bin`, the default) or `DataUri` (one
   self-contained `.gltf`). Opening a `.gltf` whose buffer is a data URI sets `DataUri`.
3. **A `.glb` keeps every image in its binary chunk**, whatever its storage. glTF allows data
   URIs in a `.glb`, but the validator warns against them (`DATA_URI_GLB`), and MishMesh's
   `.glb` is self-contained by design. A `.glb` opened again reads its images as `Buffer`.
4. **File names are safe and unique.**
   - An image's `uri` is used when it's a plain relative path: no scheme, no `..`, nothing
     absolute, percent escapes decoded before checking.
   - Otherwise the name is made from the image's name (or `image`) and its type, such as
     `Albedo.png`.
   - Names are never repeated, comparing case-insensitively for macOS and Windows, and never
     the buffer's own: a later clash gets `-2`, `-3`. Two images that shared a file get one
     each.
   - Saving also refuses any unsafe file name it's handed, as a second line of defence.
5. **KTX2 textures written on export** ([ADR-0033](0033-ktx2-textures-on-export.md)) still go
   in the buffer.

The inspector's choices now show their names as words ("Data URI", "Cubic Spline") rather than
as written in code.

## Alternatives considered

- **One choice for the whole file** (images in the buffer, as files, or inline). This is simpler,
  but loses a layout that mixes them, and Gestaltor's per-image control is the gap.
- **An export option instead of document data.** Save is the common path, and a choice made in
  the dialog would be lost on the next Save.
- **External files or data URIs in a `.glb`.** glTF allows both, but MishMesh's `.glb` is
  self-contained by design, its export returns bytes only, and the validator warns about data
  URIs there. The choice therefore only shapes `.gltf` files.
- **Keeping an unsafe URI and sanitising it at write time only.** The JSON would then name a
  file that wasn't written. Choosing the name once, in export, keeps the JSON and the files in
  agreement.

## Consequences

- Images opened from data URIs now save as data URIs, not in the buffer: such `.gltf` files
  stay the same shape on a round trip, as do files with an inline buffer.
- Opening an untrusted `.gltf` and saving it can't write outside the chosen folder.
- New images (baked, imported, converted) go in the buffer until the user chooses otherwise.
