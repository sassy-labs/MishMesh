# 0038 — Sparse morph targets on export

- Status: Proposed
- Date: 2026-12-03

## Context

A morph target stores a delta per vertex, and most targets move only part of a mesh (a blink
moves the eyelids), so most deltas are zero. glTF's sparse accessors store just the elements
that differ from a base, which may be all zeros with no buffer view at all. Import reads
sparse accessors into plain values ([the data model](../architecture/02-data-model.md) keeps no
accessors), and export wrote every accessor dense. A file whose targets were sparse
grew on Save, and dense files never shrank. It's item 6 of the roadmap's gaps.

## Decision

1. **Each morph target accessor is written in whichever of three forms is smallest:**
   - **No data:** when every delta is zero, the accessor has neither a buffer view nor sparse
     values, which glTF defines as all zeros.
   - **Sparse over zeros:** the indices of the elements that differ (8-, 16- or 32-bit,
     whichever fits the element count) and their values, with no base buffer view.
   - **Dense**, as before, when the sparse form would take as many bytes or more.

   An element counts as zero when it's stored as zero, so quantized deltas that round to zero
   are zero. `POSITION` targets keep their `min` and `max`, computed over all elements as a
   reader gets them back: zeros included, and a `-0.0` left out counted as `0.0`, so bounds
   don't change on the next Save.
2. **It's always on**, for Save and Export alike. Sparse accessors are core glTF 2.0, and every
   conformant viewer reads them. It's chosen from the values each time, so saving the same
   document twice gives the same bytes.
3. **Only morph targets.** Other accessors are rarely mostly zero, and vertex attributes and
   indices are what compression (meshopt, Draco) works on; it leaves sparse accessors alone.
   MishMesh's own polygon form (`MISHMESH_editable_mesh`) stays dense too.

## Alternatives considered

- **Remembering which accessors were sparse on import** and writing those sparse. That keeps
  dense files dense even when sparse would be smaller, and needs a flag on decoded data that
  every edit would have to keep right. The size test gives the same result for sparse files
  and better results for dense ones.
- **A ratio threshold**, as glTF-Transform's `sparse()` uses (sparse below a third non-zero).
  Comparing exact byte counts is just as cheap and never makes a file larger.
- **An export option.** There's nothing to trade: sparse is never larger and is part of core
  glTF.

## Consequences

- Files with morph targets usually get smaller, often much smaller. A file written dense by
  another tool changes on its first Save from MishMesh, then stays the same on every Save after.
- The conformance run validates every sample model's export, morph samples included, with no
  errors. Meshopt and Draco exports still compress vertex attributes; sparse targets stay
  uncompressed.
