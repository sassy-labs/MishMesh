# 0004 — Custom columnar store over an off-the-shelf ECS or DB

- Status: Accepted
- Date: 2026-10-26

## Context

The business logic should follow data-oriented design: data in efficient, queryable structures, much
like a relational database, with systems acting on top. The store also has to support transactions,
change capture, undo, snapshots for background readers, and runtime reflection for the bindings
(Qt, Python), the generic UI and serialisation.

## Decision

Build a small, purpose-made store (`mishmesh-store`), described in
[02](../architecture/02-data-model.md):

- Fixed-schema tables in struct-of-arrays layout, generational handles, foreign-key columns, attached
  tables, declared indexes.
- Chunked copy-on-write column storage with per-chunk revision stamps.
- Table classes: Authored, Session, Derived.
- Transactions, commit journal and cursors ([ADR-0005](0005-transactions-and-commit-journal.md)).
- Runtime reflection generated from schema declarations.

## Alternatives considered

| Option | Strengths | Why not |
|---|---|---|
| `bevy_ecs` | Fast, well designed, has change ticks and removal events | No transactions, rollback, snapshots or undo. Archetype moves on component add/remove. Reflection is separate (`bevy_reflect`). Breaking releases roughly quarterly. Removal detection has the tombstone/buffering trade-off we want to avoid. |
| `flecs` (C) | Excellent relationships and queries | Same gaps as bevy_ecs, and adds a C dependency to the Rust core |
| SQLite / DuckDB | Real relational queries and transactions | Per-row latency far too high for per-frame interaction. Poor fit for 10M-element `Vec3` columns. Change capture through hooks is limited. |
| Plain Rust structs + `Vec`s | Simplest | No uniform change tracking, undo or reflection. Every feature would reinvent them. |

## Consequences

- More code to own. We keep it small: no query language, no on-disk format (saving goes through glTF),
  single writer.
- The store needs heavy property-based and fuzz testing, especially rollback, undo and redo
  round-trips and journal consistency.
- If an ECS ever offers transactions and snapshots, the schema and reflection layer should make
  migrating possible, but we don't plan for that.
