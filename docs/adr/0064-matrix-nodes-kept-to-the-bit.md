# 0064 — Matrix nodes keep their matrix

- Status: Accepted
- Date: 2026-12-13
- Amends: [ADR-0045](0045-node-transforms.md), decision 1 and its first alternative

## Context

ADR-0045 lets a node say whether it's written as TRS or as a matrix. It always stored TRS and
composed the matrix on save, on the grounds that composing from TRS gives "the same matrix up to
float rounding". That rounding shows: three Khronos sample models (OrientationTest,
CompareAlphaCoverage, CarConcept) come back with a rotation or scale one float step off after a
round trip. Their re-saved files aren't byte-identical, and the conformance run fails on them. A
file that used a matrix should get that matrix back.

## Decision

1. **The storage enum carries the matrix**: `TransformStorage` is `Trs` or `Matrix(kept)`, where
   `kept` is the matrix the node was opened with (or pasted or duplicated with), or `None` for a
   node switched to Matrix in the editor.
2. **TRS stays the edited form.** Translation, rotation and scale remain the node's columns; the
   inspector, the gizmos, animation and every command work on them as before. The inspector
   always shows them, with the storage as a dropdown under them, **Stored As**: **TRS** or
   **Matrix**.
3. **A kept matrix is written while it's still the node's**: when the node's TRS is exactly what
   the matrix decomposes to (`Node::written_matrix`). Once the node moves, the matrix is
   composed from its TRS. Moved back exactly, it's the kept matrix again. A stale matrix never
   has to be cleared, and no edit has to know about matrices.
4. **compose and decompose live in the document crate** (`document/src/transform.rs`), so import,
   export and the check use the same arithmetic.
5. **Reflection**: storage reflects as `"TRS"` or `"Matrix"`, the dropdown's choices; a kept
   matrix as `{type: "Matrix", matrix: [...]}`, so duplicate and paste, which copy through
   reflection, keep it. The inspector shows a choice carrying data as its choice. `"Trs"`, the
   old name, still reads.

## Alternatives considered

- **Replacing the TRS columns with one `Transform` enum** (TRS fields or a matrix): about 250
  places read the columns directly, animation channels and pointers target them by name, and
  every one would need a decomposition for matrix nodes. Rendering and editing would gain
  nothing: a glTF matrix holds nothing TRS can't.
- **Refreshing the kept matrix on every TRS edit**: every command that moves nodes would have to
  do it. Checking at save time is exact and needs none of them.
- **Making compose(decompose(m)) give back m**: f32 rounding allows no such guarantee for every
  matrix.

## Consequences

- Files whose nodes use matrices save them to the bit; the conformance run's three round-trip
  failures are gone.
- The viewport still draws a matrix node from its TRS, which is within a float step of the matrix.
- Tests: `runtime/tests/transforms.rs` (`a_matrix_is_written_back_to_the_bit_until_the_node_moves`)
  saves OrientationTest's matrices unchanged, through a second save too. It also covers the
  inspector's choices, a duplicate keeping the matrix, and an edit composing a new one and
  undoing it giving the old one back. `document/src/transform.rs` unit-tests `written_matrix`.
