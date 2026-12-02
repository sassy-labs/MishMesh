# 0006 — Mesh storage: chunked copy-on-write slot columns, not a piece table

- Status: Accepted — **this differs from the original brief**
- Date: 2026-10-26

## Context

The brief proposed a piece table for binary data that needs in-place editing (insertions, deletions),
such as mesh attributes.

## Decision

Mesh element tables (points, edges, faces, corners) and their attribute columns use the store's
standard **slot columns**: appending to a free slot, deleting by freeing the slot, never shifting
positions. Storage is **chunked copy-on-write**. Topology uses BMesh-style linked cycles, so local
insertions (edge splits, new edges in a fan) take O(1). Holes are compacted only on save or export, or
past a fill threshold. Full reasoning is in [04](../architecture/04-mesh-representation.md#storage-why-not-a-piece-table).

## Why not a piece table

1. Its strength is cheap **positional** insertion. Mesh references are positional indices, so a
   positional insert shifts every later index and forces rewriting every face that references them,
   which is O(n) again. With stable IDs there's no reason to insert in the middle: you append.
2. The insertions mesh editing really needs are local (one face's corner cycle, one point's edge fan),
   and linked cycles solve them.
3. Random access is O(log pieces), and storage isn't contiguous, which hurts GPU upload and SIMD.
4. Its undo advantage (immutable buffers) is fully provided by chunked copy-on-write.

## Consequences

- Indices stay stable while editing, so GPU buffers can mirror columns one-to-one with partial uploads.
- Memory has holes until compaction. Compaction is a well-defined pass that runs at save or export.
- A piece table remains an option for genuinely ordered, user-edited byte streams (embedded text or
  scripts). None are planned.
