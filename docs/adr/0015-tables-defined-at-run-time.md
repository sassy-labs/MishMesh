# 0015 — Tables defined at run time, typed, saved in `MISHMESH_tables`

- Status: Accepted
- Date: 2026-10-28

## Context

Extensions need data of their own: tags on nodes, export settings per mesh, a list of named
cameras. [02](../architecture/02-data-model.md) says extensions add *attached tables* rather than
new columns on core tables, and ADR-0008 and ADR-0014 promise that Python can define them. The
store only knows tables defined in Rust: a `#[derive(Table)]` type, registered by `TypeId`, with
columns of Rust types.

## Decision

1. **The store accepts tables defined at run time**, by name, outside any transaction. Their names
   contain a dot (`exporter.Settings`), so they never clash with core tables. They are authored
   (saved and undoable, the default) or session tables. Everything else works as for core tables:
   transactions, undo, the journal, snapshots, reflection.
2. **Columns are typed**: `bool`, `int`, `float`, `str`, a **reference** to a row of another table
   (or none), a list of floats, a fixed-size vector of floats, and `json` as an escape hatch. Cells
   hold dynamic values (ADR-0014), and every write is checked against the column's type; a
   reference must point at a live row of the named table. New rows start with each type's default.
3. **References index and can cascade.** A reference column is a foreign-key index, so "the rows
   attached to this node" is a lookup, and with `cascade` its rows are deleted along with the row
   they reference: an attached table's rows go when their node does, in the same transaction.
4. **Writes go through commands**, as always: `table.insert` and `table.delete` for rows of tables
   defined at run time (core tables keep their own commands, which own their invariants), and
   `table.set` for any column.
5. **Saved in a private root extension**, `MISHMESH_tables`: each authored table's definition and
   rows. References to glTF objects (nodes, meshes, materials and the other indexed objects) are
   saved as their glTF indices, references to rows of other saved tables as row positions. Opening
   a file recreates the tables from their saved definitions, before the script that defines them
   has run. Viewers that don't know the extension ignore it. A column's presentation hint
   ([ADR-0020](0020-inspector-from-reflection-outliner-components-content-browser.md)) is saved
   with it: `"hint": "color" | "angle" | "index" | {"choices": [...]}`.
6. **Definitions may grow.** Defining a table that exists already is fine if the definitions agree;
   columns the new definition adds are added, with their defaults in existing rows. A column whose
   type changed, or one the new definition lacks, refuses the definition and leaves the data alone.
   Real migrations come later.

## Alternatives considered

- **Per-object extras** (a node's rows in that node's `extras`): readable by other tools, but rows
  that reference nothing, or several objects, have no natural home, and the store would need a
  second representation for them.
- **Untyped JSON columns**: simplest, but nothing checks what's written, and references couldn't be
  indexed, followed or cleaned up.
- **Typed Rust columns generated at run time** (one storage type per declared type): faster cells,
  but the store's columns are monomorphised over `V`, and run-time tables would need a parallel
  implementation of every column operation.

## Consequences

- Cells of run-time tables are dynamic values: fine for extension data, too slow for bulk data
  (millions of rows); bulk data stays in core types.
- Adding a column to a live table also patches the saved table states in the undo history, so
  undoing past the addition keeps the column.
- A file can carry tables no loaded extension knows; they're kept, saved again and readable
  through reflection, but nothing uses them.
- Schema versioning and migrations need their own decision when an extension first needs one.
