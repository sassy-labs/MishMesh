# Architecture Decision Records

Each ADR records one decision: its context, the options considered, and the consequences. ADRs are
short and get superseded rather than rewritten. Status is one of
`Proposed → Accepted → (Superseded by NNNN | Rejected)`.

| ADR | Title | Status | Differs from the original brief? |
|-----|-------|--------|---------------------------|
| [0001](0001-rust-core-cpp-qt-frontend.md) | Rust core, C++/Qt Widgets frontend | **Accepted**; C-ABI part superseded by 0011 | Partly: Rust, but no Rust Qt bindings |
| [0002](0002-repository-layout.md) | Workspace meta-repo with component repositories | Superseded by 0010 | — |
| [0003](0003-gltf-conventions-are-internal-conventions.md) | glTF conventions are the internal conventions | **Accepted** | — |
| [0004](0004-custom-columnar-store.md) | Custom columnar store over an off-the-shelf ECS or DB | **Accepted** | — |
| [0005](0005-transactions-and-commit-journal.md) | Transactions + commit journal + cursors for change tracking | **Accepted** | Refines: both notification modes, with different contracts |
| [0006](0006-mesh-storage-slot-columns-not-piece-table.md) | Mesh storage: chunked copy-on-write slot columns, not a piece table | **Accepted** | **Yes** |
| [0007](0007-wgpu-viewport-in-core.md) | wgpu (not Dawn) viewport inside the core | **Accepted** | Partly: wgpu rather than Dawn |
| [0008](0008-python-and-pyside6-extensions.md) | Python: a standalone `mishmesh` module plus PySide6 UI extensions | **Accepted** | — |
| [0009](0009-qt-frontend-toolchain.md) | Qt frontend toolchain: Qt 6 Widgets from vcpkg | **Accepted** | Consequence: we build our own PySide6 |
| [0010](0010-single-repository.md) | Single repository | **Accepted** | Reverses the separate UI/core repos (SwiftUI dropped) |
| [0011](0011-bindings-as-leaf-crates-cxx-for-qt.md) | Bindings are leaf crates; the Qt frontend uses cxx | **Accepted** | — |
| [0012](0012-gltf-io.md) | glTF I/O: own serde model, extension passthrough, bytes in and out | **Accepted** | — |
| [0013](0013-polygon-form-per-mesh-value.md) | The polygon form is a per-mesh value; derive writes ordinary primitives | **Accepted** | — |
| [0014](0014-reflection-and-the-python-surface.md) | Columns reflect to dynamic values; Python reads tables and writes through commands | **Accepted** | — |
| [0015](0015-tables-defined-at-run-time.md) | Tables defined at run time, typed, saved in `MISHMESH_tables` | **Accepted** | — |
| [0016](0016-animation-pose-layer-and-keying.md) | Animation plays into a derived pose layer; keys are inserted explicitly | **Accepted** | — |
| [0017](0017-gltf-extensions-typed-and-decoded.md) | Supported glTF extensions get typed data; compression is decoded on open | **Accepted** | — |
| [0018](0018-material-extensions-pipeline-variants-and-property-pointers.md) | Material extensions render through pipeline variants; animation pointers pose any property | **Accepted** | — |
| [0019](0019-interactivity-preserved-not-run.md) | KHR_interactivity is kept as it came, not run (yet) | **Accepted** | — |
| [0020](0020-inspector-from-reflection-outliner-components-content-browser.md) | An inspector built from reflection; components in the outliner; a content browser | **Accepted** | — |
| [0021](0021-viewport-navigation-orthographic-and-camera-views.md) | Viewport navigation: orthographic views, a navigation cube, looking through cameras | **Accepted** | — |
| [0022](0022-flat-theme-over-fusion.md) | A flat theme of our own over Qt's Fusion style | **Accepted** | — |
| [0023](0023-uv-editor-islands-and-baking.md) | A UV editor in the viewport: islands, moving them, packing and rebaking | **Accepted** | — |
| [0024](0024-scenes-nodes-in-assets-and-variant-mapping.md) | Scenes and nodes in the asset browser; mapping material variants per mesh | **Accepted** | — |
| [0025](0025-animation-panel-dope-sheet.md) | An animation panel: a dope sheet of the active animation's channels | **Accepted** | — |
| [0026](0026-assets-between-documents-and-windows.md) | Assets move between documents as small glTF packages; several windows | **Accepted**; amended by 0042 | — |
| [0027](0027-light-and-camera-values-in-the-viewport.md) | Light and camera values drawn and edited in the viewport | **Accepted** | — |
| [0028](0028-baking-ambient-occlusion-and-thickness.md) | Ambient occlusion and thickness baked by ray tracing | **Accepted** | — |
| [0029](0029-physics-rigid-bodies-and-simulation.md) | Physics: glTF's rigid body extensions as data, simulated with Rapier | **Accepted** | — |
| [0030](0030-modelling-brushes-skinning-and-morph-editing.md) | Modelling, brushes, skinning and morph targets on the polygon form | **Accepted**; decision 5 replaced by 0061 | — |
| [0031](0031-viewport-tool-shelf.md) | A tool shelf down the viewport's left side | **Accepted** | — |
| [0032](0032-knife-and-bisect.md) | Slicing: the knife and bisect | **Accepted** | — |
| [0033](0033-ktx2-textures-on-export.md) | KTX2 textures on export, encoded with imgio | **Accepted** | — |
| [0034](0034-mikktspace-tangents.md) | MikkTSpace tangents: drawn when missing, written on export | **Accepted** | — |
| [0035](0035-listing-and-removing-extensions.md) | Listing and removing glTF extensions | **Accepted** | — |
| [0036](0036-image-and-buffer-storage.md) | Where a saved file keeps each image and its buffer | **Accepted** | — |
| [0037](0037-removing-unused-objects.md) | Removing unused objects | **Accepted** | — |
| [0038](0038-sparse-morph-targets.md) | Sparse morph targets on export | **Accepted** | — |
| [0039](0039-ci-builds-and-draft-releases.md) | CI builds on three platforms, icon stand-ins and draft releases | **Accepted** | — |
| [0040](0040-generating-uvs-and-removing-attributes.md) | Generating UV sets and removing vertex attributes | **Accepted** | — |
| [0041](0041-duplicating-nodes.md) | Duplicating nodes | **Accepted** | — |
| [0042](0042-copy-cut-and-paste.md) | Copy, Cut and Paste | **Accepted** | — |
| [0043](0043-importing-files.md) | Importing files | **Accepted** | — |
| [0044](0044-restructuring-meshes.md) | Restructuring meshes | **Accepted** | — |
| [0045](0045-node-transforms.md) | Node transforms | **Accepted** | — |
| [0046](0046-making-cameras.md) | Making cameras | **Accepted** | — |
| [0047](0047-cleaning-keys-and-retargeting.md) | Cleaning keys and retargeting | **Accepted** | — |
| [0048](0048-partial-export.md) | Partial export | **Accepted** | — |
| [0049](0049-typed-values-and-adjust-last-operation.md) | Typed values and Adjust Last Operation | **Accepted** | — |
| [0050](0050-typed-gizmo-amounts.md) | Typed gizmo amounts | **Accepted** | — |
| [0051](0051-box-and-paint-selection.md) | Box and paint selection | **Accepted** | — |
| [0052](0052-separate-selection.md) | Separate the selection in edit mode | **Accepted** | — |
| [0053](0053-reparenting-by-dragging.md) | Reparenting nodes by dragging in the outliner | **Accepted** | — |
| [0054](0054-proportional-editing.md) | Proportional editing | **Accepted** | — |
| [0055](0055-soft-selection.md) | Soft selection | **Accepted** | — |
| [0056](0056-arcball-orbiting.md) | Arcball orbiting | **Accepted** | — |
| [0057](0057-fly-mode.md) | Fly mode | **Accepted** | — |
| [0058](0058-carrying-the-view-along.md) | Carrying the view along with a move | **Accepted** | — |
| [0059](0059-plane-colliders.md) | Plane colliders | **Accepted** | — |
| [0060](0060-origin-to-geometry.md) | Origin to Geometry | **Accepted** | — |
| [0061](0061-colliders-name-meshes.md) | Colliders name meshes; kinematic bodies move at their velocity | **Accepted** | — |
| [0062](0062-gltf-2-1-draft.md) | glTF 2.1 (draft): GLBv3, chunk buffers and external assets | **Accepted** | — |
| [0063](0063-gltf-2-1-in-full.md) | glTF 2.1 (draft) in full: the rest of the draft, and saving as 2.1 | **Accepted** | — |
| [0064](0064-matrix-nodes-kept-to-the-bit.md) | Matrix nodes keep their matrix | **Accepted** | — |

## Template

```markdown
# NNNN — Title

- Status: Proposed
- Date: YYYY-MM-DD

## Context
## Decision
## Alternatives considered
## Consequences
```
