# 0012 — glTF I/O: own serde model, extension passthrough, bytes in and out

- Status: Accepted
- Date: 2026-10-26

## Context

M2 needed answers to two open questions: how to parse glTF (the `gltf` crate or our own model),
and what to do with extensions MishMesh doesn't implement. The core must also stay WASM-compatible
(ADR-0011), so I/O can't assume a file system.

## Decision

1. **Our own serde model** of the glTF 2.0 JSON (`mishmesh_gltf::json`). Every object keeps its
   `extras` and `extensions` as raw JSON. Optional properties with spec defaults stay `Option`, so
   export can leave defaults out.
2. **Unknown extensions pass through.** They're stored as JSON on the object they belong to
   (`extensions` columns) and written back on export, along with `extensionsUsed`. Data an
   extension refers to by index isn't remapped; that's acceptable as long as the referenced
   objects keep their index.
3. **Required extensions are refused.** A file listing anything in `extensionsRequired` fails to
   import, as the spec requires of loaders. Supported `KHR_*` extensions will be accepted as they're
   implemented.
4. **Bytes in, bytes out.** `import(bytes, resolve, store)` takes the `.gltf` or `.glb` bytes plus a
   resolver for external URIs. Export returns `.glb` bytes, `.gltf` JSON plus the files it references
   (the buffer and any images that were external when imported), or a self-contained `.gltf` with
   data URIs.
5. **Accessors are decoded**, not stored. Each accessor's data becomes shared, typed
   `AttributeData` that remembers its encoding. Export re-encodes it the same way and writes data
   shared between objects once. Byte-identical files are a non-goal; semantic round trips are the
   goal, and re-exporting an exported file is byte-stable.
6. **Import is one undoable transaction into an empty document.** Any error rolls it back.

## Alternatives considered

- **The `gltf` crate:** mature and validating, but it exposes its own read-only document wrapper,
  and keeping unknown extensions and writing them back would mean working around it.
- **Drop unknown extensions with a warning:** safer when edits invalidate them, but loses data in
  every round trip.

## Consequences

- Node matrices are decomposed to TRS on import and written as TRS.
- Export always writes `asset.generator: "MishMesh <version>"`, since the file is MishMesh's output.
  The imported file's generator stays on the `Asset` row as provenance.
- Sparse accessors are densified, and buffer layout isn't preserved; export writes one buffer with
  4-byte-aligned buffer views.
- Conformance: the 55 core-spec Khronos sample models round-trip, and their exports validate
  without errors (`core/crates/gltf/tests/conformance.rs`). It runs locally for now, and moves to CI
  once there is CI.
