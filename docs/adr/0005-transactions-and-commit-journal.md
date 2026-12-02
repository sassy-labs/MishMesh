# 0005 — Transactions + commit journal + cursors for change tracking

- Status: Accepted
- Date: 2026-10-26

## Context

Systems need to run only when the items they depend on change. Two options were floated: (a)
transactions that notify either immediately or on commit, and (b) per-row edit ticks. Ticks make
deletions awkward, because the tick has to outlive the row, which leads to tombstones and garbage
collection.

## Decision

Details in [03](../architecture/03-transactions-and-change-tracking.md).

1. **All writes go through transactions** (single writer). Commit appends a **change set** (row-level
   insert, delete and update with column masks, plus range-level records for bulk data) to an
   append-only **journal**.
2. **Consumers read through cursors** with filters. The journal is trimmed once every cursor has
   passed an entry. Laggards get a `Resync`. **Deleted rows are freed immediately**, and generational
   handles make stale references detectable, so there are no tombstones.
3. **Two notification contracts:**
   - *Observers* run inside the transaction, for core invariants and cascades only.
   - *Subscribers* run after commit, for systems, UI, viewport, frontends and Python.
4. **Ticks only at chunk granularity**, as revision stamps on storage chunks, for bulk consumers
   such as GPU upload.
5. **Undo granularity is separate from commit granularity.** Interactive drags commit every frame
   inside an undo group that coalesces into one step.
6. **Undo/redo are ordinary transactions.** They restore retained chunks and emit inverted change sets,
   so no consumer needs special undo handling.

## Alternatives considered

- **Per-row ticks + tombstones + GC:** simple to query ("changed since T") but deletion handling
  leaks into every table and every consumer, and ticks alone don't help with undo.
- **Immediate callbacks to all listeners on each write:** brings re-entrancy hazards, exposes
  half-applied state, causes N callbacks per bulk edit, and makes cross-thread or FFI delivery fragile.
- **Snapshot diffing only** (compare old and new snapshots to find changes): generic, but expensive for
  row-level detail and loses intent (origin, labels). It is kept as an internal fallback for resync.

## Consequences

- Each consumer manages a cursor. This becomes a reusable building block, for example the Qt
  `QAbstractItemModel` adapter.
- Journal memory is bounded by the slowest cursor, which the resync policy keeps under control.
- Change sets are a natural foundation for later features: macro recording, a scripting "watch" API,
  collaborative editing or networked sync (not planned, but not ruled out).
