# 0035 — Listing and removing glTF extensions

- Status: Accepted
- Date: 2026-12-02

## Context

A document can't show which glTF extensions it uses. Supported extensions are typed data
([ADR-0017](0017-gltf-extensions-typed-and-decoded.md)), and export lists them only where that
data exists. The asset's `extensions_used` and `extensions_required` hold only the unknown ones,
and the inspector showed those as raw text lists. Nothing removes an extension, though pipelines
need to: to target a viewer without it, to drop a vendor's leftovers, or to shed a required
extension. Gestaltor can (its `removeExtension` operation); it's item 3 of the roadmap's gaps.

## Decision

1. **`extensions_in_use(read)`** (gltf crate) lists every extension the document uses, by
   asking the questions export asks: is there an extension row, a transform, a quantized
   attribute? It's cheap, with no encoding. Each entry says whether it's required and whether
   MishMesh supports it. MishMesh's own `MISHMESH_` extensions are left out: they're how Save
   keeps its data. The conformance run checks the list against what export writes on all 112
   models.
2. **`remove_extension(tx, name)`** removes an extension as one undoable command,
   `document.remove_extension`. Unknown extensions are removed from every extensions object of
   every authored table through reflection, nested ones included, and from the asset's lists.
   For supported extensions, removal means what a viewer without the extension would show:
   - **Material extensions, emissive strength, unlit, lights, instancing, variants, node
     visibility, selectability and hoverability, XMP:** their rows are deleted.
   - **`KHR_texture_transform`:** every texture reference loses its transform. Its `texCoord`
     override goes too; the reference's own `texCoord` stays.
   - **`EXT_texture_webp`:** a texture with only a WebP image keeps that image as its source,
     converted to PNG, since core glTF has no WebP. WebP images no texture needs are deleted.
   - **`KHR_mesh_quantization`:** quantized attributes and morph targets are stored as floats.
     Their values are already decoded, so only the encoding changes.
   - **`KHR_gaussian_splatting`:** the primitive stays as points. Its
     `KHR_gaussian_splatting:` attributes go, since core glTF doesn't allow those names.
   - **`KHR_animation_pointer`:** channels that animate through a pointer are deleted, then
     samplers nothing uses, then animations left without channels (glTF requires one).
   - **`KHR_implicit_shapes`:** shapes are deleted, with the colliders and triggers they shape
     (those would have no geometry left). Rigid bodies' motion stays.
   - **`KHR_physics_rigid_bodies`:** rigid bodies, colliders, triggers, joints, physics
     materials and collision filters are deleted. Shapes stay.
   - **Compression and KTX2:** never in the document; they're export options.
3. **The document's Properties show an Extensions section.** It lists each extension in use,
   marks it if required, and has a remove button whose tooltip says what removing does. The raw
   `extensions_used` and `extensions_required` fields leave the inspector. Python gets
   `document.extensions()`.

## Alternatives considered

- **Removing only the JSON, as Gestaltor's operation does.** This is simpler, but supported
  extensions aren't JSON here. The command would do nothing for most extensions, or leave typed
  data that export writes straight back.
- **Listing extensions by exporting.** This is exact by construction, but encodes every buffer
  on each refresh of the panel. The conformance check keeps the cheap list honest instead.
- **"Remove all unknown extensions" as its own command.** Every unknown extension is one click
  in the list; a bulk action can follow if files with many turn up.
- **Asking for confirmation.** Removing an extension is one undo step, like deleting a node.

## Consequences

- Each supported extension now has a removal rule, and new extensions need one (the
  conformance run fails if one is listed but not removable).
- The unknown-extension walk reflects every column of every row. That's fine for a one-off
  command, but too slow to run on every edit.
- Removal is tested on 106 real removals across the sample models, each validated with no
  errors, re-opened and undone byte-identically. WebP, splats, physics and selectability have
  no sample models, so unit tests cover them.
