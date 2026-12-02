# 0019 — KHR_interactivity is kept as it came, not run (yet)

- Status: Accepted
- Date: 2026-10-29

## Context

`KHR_interactivity` is ratified. A file can carry behaviour graphs at the root: event nodes
(start, tick, user input), flow, maths, variables, and nodes that read and write object-model
properties through JSON pointers (as `KHR_animation_pointer` names them). A pointer may be a
template whose index is a value computed while the graph runs, for example
`/nodes/{index}/translation`.

MishMesh can't run graphs: that needs an interpreter for the extension's node library, a play
mode separate from editing, and a pose layer the graph writes into. Without support, files that
list the extension in `extensionsRequired` were refused, and the root JSON already passed through
for files that only use it.

## Decision

1. **Keep the graphs as they came.** `KHR_interactivity` is on a list of *preserved*
   extensions: a file requiring it opens, and its root JSON and its `extensionsUsed` and
   `extensionsRequired` entries save unchanged. The static scene shows as it would in a viewer
   before any graph runs.
2. **Don't re-index anything inside a graph.** Templated pointers can't be rewritten statically,
   and literal ones are rare enough that rewriting only them would mislead. Export keeps nodes,
   materials and the other objects in the order the document has them. Deleting or reordering
   objects in a file with graphs can change what their pointers name.
3. **Warn, don't block.** Opening a file with graphs shows a one-time notice that they're kept
   but not run. An edit that deletes or reorders objects of a kind graphs can point to (nodes,
   materials, meshes, lights, cameras, animations) warns that the graphs may now name different
   objects; the edit still goes ahead and undoes as usual. The runtime reports such deletions
   (`Changes::interactivity`, user edits only, not undo or redo); the app warns with a dialog the
   first time per document and in the status bar after that.

## Alternatives considered

- **An interpreter now.** It's the real support, but a project of its own: the node library is
  large, and running graphs needs a play mode and input handling the editor doesn't have.
- **Re-indexing literal pointers on export.** It fixes some cases and silently breaks the
  templated ones, which would be worse than a documented rule.
- **Refusing files that require it**, as before. Safe, but it keeps files out that the editor
  can show and save without loss.
- **Blocking deletions in files with graphs.** Nothing breaks silently, but it gets in the way of
  ordinary edits, most of which touch objects no graph names.

## Consequences

- Files with behaviour graphs open, show their static scene, and save without changing the
  graphs.
- Editing the object lists of such a file stays the user's call, but never a silent one. The
  warning is coarse: it can't tell which objects a templated pointer reaches, so it fires for any
  deletion of a kind graphs can name.
- Later: an interpreter in the runtime, writing into the pose layer the way animation pointers
  do (ADR-0018), with a play mode; then a graph view, likely a content-browser asset (see the UI
  work after M9).
