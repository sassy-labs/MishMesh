# 0033 — KTX2 textures on export, encoded with imgio

- Status: Proposed
- Date: 2026-12-02

## Context

`KHR_texture_basisu` (KTX2 images with Basis Universal data) is read but never written: on open,
KTX2 is transcoded to PNG ([ADR-0017](0017-gltf-extensions-typed-and-decoded.md)) and Save writes
the PNG. A file that came with KTX2 textures loses the extension on a round trip, and the editor
can't produce the GPU-ready textures real-time pipelines ship. Gestaltor can (its `convertImage`
operation). Geometry already compresses on export ([ADR-0018](0018-material-extensions-pipeline-variants-and-property-pointers.md));
textures don't.

The extension's rules for a writer:

- ETC1S with BasisLZ, or UASTC with or without Zstandard; 2D images only.
- Width and height **must** be multiples of 4. A full mip chain **should** be there when the
  sampler uses mipmaps (or there's no sampler).
- Colour data (base colour, emissive, sheen colour, specular colour, diffuse transmission colour)
  **must** be flagged sRGB with BT.709 primaries. Other data **must** be linear with unspecified
  primaries.
- Exporters **should** use ETC1S for colour and UASTC for other data, such as normal and
  metallic-roughness maps.
- `KTXorientation` is `rd` or absent.
- With a fallback, the texture's `source` keeps a PNG or JPEG image. Without one, `source` is
  omitted and the extension is required.

The `basisu` crate MishMesh decodes with is a transcoder only, so writing needs an encoder.

A spike encoded three of DamagedHelmet's 2048² textures with both candidates, generating mipmaps.
Each result was decoded with the `basisu` crate MishMesh already uses. Reference settings were
matched: ETC1S at quality 128, and UASTC at level 2.

| | ETC1S size, PSNR | UASTC size, PSNR | Time (one thread) |
|---|---|---|---|
| Binomial's encoder (C++, `basisu_c_sys`) | 33–244 KB, 37.8–47.0 dB | 144 KB–2.35 MB, 50.3–55.7 dB | 2.8–14 s |
| imgio (Rust) | 33–194 KB, 37.1–46.8 dB | 144 KB–2.31 MB, 50.3–55.7 dB | 0.8–16 s |

imgio's UASTC decodes to exactly the reference's pixels. Its ETC1S is within 0.2–0.7 dB of the
reference, at a smaller size. Every file decoded with MishMesh's own transcoder.

## Decision

1. **Encode with imgio** (Apache 2.0 and MIT, pure Rust): a port of the current Basis Universal
   encoder. Pin it to an exact release, with default features off, as with the other young
   codecs ([ADR-0017](0017-gltf-extensions-typed-and-decoded.md)). It builds for WASM unchanged.
2. **KTX2 is written by File → Export… only.** Save keeps writing the decoded images losslessly,
   as ADR-0017 decided. Basis Universal is lossy, and re-encoding on every save would degrade the
   textures generation by generation. This mirrors geometry compression in ADR-0018.
3. **`ExportOptions` gains `textures`.** Its values are:
   - `Keep`: the default, the same images Save writes.
   - `Ktx2 { mode, fallback }`, where `mode` is one of:
     - `Automatic`: ETC1S for colour and UASTC for other data, as the spec recommends.
     - `Etc1s`: smallest.
     - `Uastc`: highest quality.

   UASTC is Zstandard-supercompressed. The encoder defaults are ETC1S quality 128 and UASTC
   level 2, the `basisu` tool's defaults.
4. **Each image's colour space comes from the slots that use it.** An image shown as colour by one
   texture and as data by another is written twice, once per colour space. A single texture shown
   both ways (rare) keeps its image unencoded, since one texture can point at only one KTX2 image.
   Export sets the descriptor's primaries and transfer function itself: BT.709 and sRGB, or
   unspecified and linear. imgio writes BT.709 for linear data, as the reference encoder does, and
   0.2.0 also flags linear UASTC as sRGB.
5. **Images are made export-ready.** Dimensions that aren't multiples of 4 are resized to the
   nearest ones (texture coordinates are normalised, so this only resamples). Every image gets a
   full mip chain. Mipmap filtering wraps at the edges unless every sampler that uses the image
   clamps.
6. **Fallback.** With `fallback`, each texture keeps its `source` image, the KTX2 image is
   appended, and the extension is used but not required. Without it, the texture's `source` and
   `EXT_texture_webp` are dropped and `KHR_texture_basisu` is required. The KTX2 image takes the
   original image's index when every texture showing that image shows the same encoding, so
   references from extensions MishMesh keeps as JSON still resolve. Otherwise it's appended.
   KTX2 images always go in the binary buffer, in `.gltf` exports too.
7. **Only images textures use are encoded.** Images that don't decode stay as they are.

## Alternatives considered

- **Binomial's encoder through `basisu_c_sys`.** This is the reference, and current (2.x, with
  KTX2 output). But it compiles the C++ encoder and zstd on every platform, and it needs bindgen,
  and with it libclang, at build time. It was also slower single-threaded on ETC1S in the spike.
  It stays the fallback if imgio falls behind: the encoder sits behind one function.
- **Writing KTX2 on Save when the file came with it.** This is closer to the source file, but it
  re-encodes lossy data on every save. Keeping the original KTX2 bytes for unedited images and
  writing them back would avoid that; it's a later refinement.
- **Per-texture codec choice in the document.** This would be more control, saved with the file.
  The three modes cover the common pipelines (gltf-transform and gltfpack offer the same split);
  a per-image override can come later as a column.
- **A pure-Rust encoder of our own.** UASTC and ETC1S encoders are each thousands of lines of
  tuned code; imgio already ports them.

## Consequences

- A second young codec dependency, pinned. The conformance run exports every model with KTX2
  textures, validates the result and re-opens it, so a regression in imgio shows up there. All
  112 models pass. The Khronos validator (2.0.0-dev.3.10) doesn't implement
  `KHR_texture_basisu`, so it warns about every KTX2 image: `image/ktx2` isn't in its MIME list
  (core glTF requires a MIME type on images in buffer views), and it can't read the format.
  Khronos' own KTX2 sample gets the second warning too.
- Export with KTX2 is slow: seconds per 2K texture. For now it runs where export already runs, on
  the UI thread under a busy cursor. Moving export to a background task with progress, as baking
  does, is a follow-up.
- KTX2 textures opened from a file and exported again as KTX2 are encoded a second time from
  their decoded pixels: a second generation of loss.
- `KHR_texture_basisu` joins the extensions MishMesh writes. The export dialog and the Python
  module expose the option.
