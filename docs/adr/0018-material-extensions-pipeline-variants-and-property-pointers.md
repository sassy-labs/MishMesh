# 0018 — Material extensions render through pipeline variants; animation pointers pose any property

- Status: Accepted
- Date: 2026-10-28

## Context

M9 brings glTF's PBR material extensions (`KHR_materials_ior`, `_specular`, `_clearcoat`,
`_sheen`, `_transmission`, `_volume`, `_iridescence`, `_anisotropy`, `_dispersion`,
`_diffuse_transmission`) into the viewport and the editor, `KHR_animation_pointer` into
animation, and compression into export. Today these material extensions pass through as JSON
and are refused when a file requires them. Three things needed deciding.

- **Texture slots.** The extensions add 14 texture slots to the core five. With the environment
  maps and the screen texture transmission samples, a material using everything would bind about
  23 textures. wgpu's default limit, and what many WebGPU adapters offer, is 16 per shader stage.
- **Editing.** There's no material editor yet; the properties panel only edits node names and
  transforms.
- **Animation pointers.** These can animate any property the spec lets them reach: material
  factors and texture transforms, lights, cameras, node transforms. The pose layer
  ([ADR-0016](0016-animation-pose-layer-and-keying.md)) only holds node TRS and morph weights.

## Decision

1. **Each material extension is an attached table**, as
   [ADR-0017](0017-gltf-extensions-typed-and-decoded.md) decides for supported extensions: one
   row per material that uses the extension, holding its factors and its `TextureRef`s. Examples
   are `MaterialClearcoat(material, factor, texture, roughness_factor, roughness_texture,
   normal_texture)` and `MaterialTransmission(material, factor, texture)`. A material without the
   row doesn't use the extension. The material extensions become supported, so files requiring
   them open.
2. **Shading follows the spec and Khronos's glTF Sample Viewer**:
   - ior and specular change the dielectric Fresnel.
   - Anisotropy stretches the specular lobe, and iridescence tints the Fresnel.
   - Sheen and clearcoat layer on top, with the spec's albedo scaling.
   - Transmission, volume and dispersion are rendered in screen space. In frames with
     transmissive surfaces, the opaque scene is first rendered into a mipmapped texture in linear
     light, without tone mapping, as the sample viewer does. Transmissive surfaces sample it
     along their refracted ray, blurred by roughness, attenuated by thickness, and split per
     channel for dispersion. As in the sample viewer, transmissive surfaces don't see each
     other. (Copying the finished colour target instead, as first proposed, would tone-map
     transmitted light twice; undoing the tone mapping isn't possible near white in 8 bits.)
   - Diffuse transmission adds light from behind the surface.
3. **Pipeline variants.** The PBR shader source is specialised per *feature set*, meaning which
   extensions a material uses. A small preprocessor of our own works on the WGSL text, because
   WGSL has no `#if`. Each variant binds only its own textures, and samplers are shared where
   textures use the same one. Variants are built when first needed and cached per feature set
   and target format, so common materials render exactly as fast as today. The device asks for
   the adapter's own texture limit when it's created, which desktop adapters set well above what
   any variant needs. Where a variant needs more than the adapter allows, the least important
   textures fall back to their factors, and this is logged once.
4. **Editing goes through the generic inspector** of
   [ADR-0020](0020-inspector-from-reflection-outliner-components-content-browser.md), not a
   hand-built material panel: each extension is a section with its factors, added and removed as
   a component. (This first proposed a Material section of its own.)
5. **Animation pointers pose properties.**
   - A channel can target a pointer: its path stays `pointer`, and a `ChannelPointer` row next
     to it names the property's owner (node, material, light or camera) and the path below it.
   - Import resolves the JSON pointer against the file, for example
     `/materials/2/pbrMetallicRoughness/baseColorFactor`, and a path map takes object-model
     paths to columns. Export turns the row back into a pointer with the owner's index in the
     saved file. Pointers MishMesh can't resolve leave their channel as it came, so it
     round-trips.
   - Evaluation writes a derived `PropertyPose(table, row, column, fields, value)` next to
     `NodePose` (node transforms and weights go into `NodePose` as before).
   - Everything that shows a value (the renderer, the properties panel, reflection) reads it
     through one posed lookup: `Posed`, a reader that overlays the property poses on their
     columns, as node transforms already are.
   - Keying stays with node transforms and morph weights in M9.
6. **Compression is an export option.** File → Export… writes a copy as `.glb` or `.gltf`
   with one of:
   - **meshopt** (`EXT_meshopt_compression`, through the meshopt crate) on every buffer view it
     can encode: vertex attributes, indices, animation and skin data.
     - Without quantization it's exact: indices use the order-preserving sequence codec, so the
       copy opens to the same document, polygon form included.
     - With quantization, meshopt's filters do it: positions and texture coordinates keep the
       chosen bits as floats (exponential filter, one exponent per component), and normals and
       tangents are stored octahedrally (`KHR_mesh_quantization`). Accessors stay floats, so no
       node needs a dequantizing transform. Colours and other attributes stay exact.
   - **Draco** (`KHR_draco_mesh_compression`, through draco-oxide's encoder) on triangle
     primitives without morph targets, always quantized; other data stays plain. Each stream is
     decoded once on export for the accessors' counts and bounds, since Draco reorders and merges
     vertices.

   Lossy exports leave out the polygon form, which wouldn't derive the changed triangles. The
   document isn't marked saved, and Save keeps writing uncompressed data, as ADR-0017 says.
   Encoding KTX2 waits for a Basis encoder.

## Alternatives considered

- **One uber-shader binding every slot**, with the adapter's full limit requested. That's
  simpler, but every material pays for every feature, and WebGPU would need a different path.
- **Texture arrays per material.** These fit any limit, but resizing textures to one size loses
  detail and costs memory and load time.
- **A full material editor in M9**, with texture assignment and material creation. That's
  useful, but a lot of UI next to an already large rendering milestone.
- **Animation pointers for materials and lights only.** That covers the common cases, but would
  leave a partial mechanism to extend later. One generic property pose covers every target.
- **KTX2 encoding on export now.** This needs Binomial's C++ encoder or libktx, which is a large
  native dependency. It can follow on its own.

## Consequences

- The PBR shader becomes a template with feature blocks. Pipelines multiply per feature set and
  format, so the cache and its warm-up matter, especially when opening files with many distinct
  materials.
- Transmission costs drawing the opaque scene a second time, into a linear texture, and its
  mips, but only in frames that draw transmissive materials.
- The posed lookup grows from node transforms to any column. Readers that bypass it would show
  rest values while an animation plays.
- Export grows an options dialog, and the conformance run checks compressed exports round-trip
  within the quantization's error rather than exactly.
- Each extension gets its Khronos test models (the `Compare…` series and the per-extension
  tests) in the conformance run and in the sample renders.
