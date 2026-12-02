# 0014 — Columns reflect to dynamic values; Python reads tables and writes through commands

- Status: Accepted
- Date: 2026-10-27

## Context

M6 brings the `mishmesh` Python module ([ADR-0008](0008-python-and-pyside6-extensions.md)). It
should expose documents, tables, queries, commands and change subscriptions, and later let
extensions define tables of their own. The store's columns are typed Rust values with no
reflection: a column knows its name and its Rust type name, and nothing outside Rust can read it.
The cxx bridge got by with hand-written view models (outliner rows, node properties), which
doesn't scale to every table, to Python, or to the generic property editors the docs promise
([02](../architecture/02-data-model.md), [03](../architecture/03-transactions-and-change-tracking.md)).

## Decision

1. **Every column value reflects.** The store's `Value` trait requires `Reflect`, whose
   `reflect(&self) -> Dynamic` turns a value into a small dynamic value: none, bool, integer,
   float, string, list, map, a **handle** (its table's name plus the packed id), or **data**, a
   summary standing in for bulk arrays. Any table can then be read generically, by table name,
   column name and row. The store implements `Reflect` for primitives, strings, options, arrays,
   vectors, `Arc`s, handles and order keys; each crate implements it for its own column types.
2. **Bulk data isn't converted element by element.** Accessor data, image bytes and polygon forms
   reflect as summaries (kind, encoding, count); dedicated readers hand their arrays over whole
   (in Python as `bytes` that NumPy can view without copying).
3. **Writes only go through commands**, as everywhere else: Python never touches the store
   directly. Simple columns also reflect back (`Reflect::from_dynamic`, which bulk and derived
   values refuse), so one generic command, `table.set` (table, row, column, value), covers
   property edits from Python and from future property editors, journaled and undoable like any
   other command.
4. **The Python surface** follows from that:
   - `Document()` / `Document.open(path)`, `save(path)`, `undo()`, `redo()`;
   - `commands()` and `run(id, **args)`, with arguments as JSON, as the cxx bridge passes them;
   - `tables()`, and `table(name)` with its columns and rows; a row reads its columns as
     attributes (`row.name`), and assigning one (`row.name = "Duck"`) runs `table.set`;
   - handles as Python objects (table, id) that commands accept as arguments;
   - change subscriptions with the post-commit contract
     ([ADR-0005](0005-transactions-and-commit-journal.md)): callbacks get which tables changed;
   - `@mishmesh.command` registers a Python function as a command. It runs other commands, all
     inside one interaction, so it's one undo step and an exception rolls it back.

## Alternatives considered

- **Hand-written typed wrappers** (`Node`, `Mesh`, `Material` Python classes): nicer
  autocompletion, but every table needs binding code, property editors would need another layer,
  and tables defined by extensions couldn't fit in.
- **serde as the reflection layer** (`Value: Serialize`, converted with pythonize): standard, but a
  handle would serialize as a bare number that's lost its table, bulk data would serialize
  element by element unless every type special-cased it, and nothing would say which columns
  accept writes.
- **Python writing columns directly** (outside commands): fast, but it would bypass the journal,
  undo and the invariants commands keep.

## Consequences

- Every new column type implements `Reflect`; for most types that's a few lines (enums reflect as
  their variant name).
- Typed Python stubs (`.pyi`) can still be generated from the reflected schema later, for
  autocompletion.
- `table.set` must refuse columns that commands own the invariants of (a node's parent, which
  must not form a cycle; order keys); those stay with their specific commands.
- Python-defined tables (later in M6) need the store to accept tables defined at run time; their
  columns will hold dynamic values directly. That gets an ADR of its own.
