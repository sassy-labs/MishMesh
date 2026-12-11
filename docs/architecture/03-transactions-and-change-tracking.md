# 03 — Transactions, change tracking, systems & undo

Decision: [ADR-0005 — transactions + commit journal](../adr/0005-transactions-and-commit-journal.md)

## The problem

Systems (viewport, outliner, properties panel, transform propagation, triangulation) should run only
when something they depend on changes. Two candidate mechanisms were on the table:

1. **Transactions with commits**, notifying either immediately on each modification or on commit.
2. **Edit ticks stored with the data** (Bevy-style). Deletions are the weak point: the tick has to
   survive the row, so rows become tombstones that need garbage collection.

The proposal combines the strengths of both. Change capture is a **commit journal**, a log much like a
database write-ahead log or change-data-capture feed. Each consumer reads it through its own cursor.
Ticks are kept only at **chunk** granularity, as a cheap filter for bulk data.

## Transactions

```rust
let mut tx = store.begin("Move node");     // single writer
tx.update::<Node>(h).translation(Vec3::new(1.0, 0.0, 0.0));
let child = tx.insert::<Node>(NodeInit { parent: Some(h), ..default() });
tx.commit();                               // → ChangeSet appended to the journal
```

- **One writer at a time** (the model thread). Readers use snapshots.
- A transaction sees its own writes. Nothing outside it sees them until commit.
- **Rollback** is cheap: drop the transaction and the original chunks are still there (copy-on-write).
- Index maintenance and *observers* (below) run inside the transaction, so every commit leaves the
  store consistent.

## The change set

```
ChangeSet {
  revision:  u64                 // global, strictly increasing
  origin:    Command(id) | Undo | Redo | Script | Load | System(id)
  label:     "Move node"
  tables: [ TableChanges {
      table:     TableId,
      inserted:  [RowRef],       // RowRef = slot index + generation
      deleted:   [RowRef],       // rows are freed for real; generations protect stale handles
      updated:   [(RowRef, ColumnMask)],
  } ],
  bulk: [ ColumnRanges { table, column, ranges } ]   // coarse records for mesh-scale data
}
```

- **Row-level** records for document-sized tables, so a consumer knows exactly which node moved and
  which columns changed.
- **Range-level** records for bulk data (planned; today every change is a row record). Moving a
  million vertices will produce one range record, not a million row records.
- Change sets hold **net** changes: a row inserted and deleted in the same transaction doesn't
  appear. They're computed at commit by comparing each touched table's before and after states over
  the rows the transaction touched. Today `origin` is `Edit`, `Undo` or `Redo`.
- A consumer that needs the *old* values of deleted or updated rows can take the snapshot from before
  the commit, which is cheap because of copy-on-write. Change sets don't duplicate values.

## The journal and cursors

```
journal:  [cs#41][cs#42][cs#43][cs#44] …            append-only, in commit order
              ▲             ▲         ▲
      outliner cursor   viewport   python sub
```

- Each consumer owns a **cursor** with a filter (tables and columns of interest). It drains the change
  sets it hasn't seen yet, whenever it chooses.
- The journal is trimmed once every cursor has passed an entry. A consumer that falls too far behind,
  or past a configured memory limit, gets a single **`Resync`** event and rebuilds from a snapshot
  instead of holding the journal open.
- Deletions need no tombstones, because a deletion is simply a journal record. This removes the
  garbage-collection problem that comes with the tick approach.

## Two notification contracts

You asked for "notify immediately on modification *or* on commit". Both make sense, but for different
audiences, so they get different contracts:

| | **Observers** (in-transaction) | **Subscribers** (post-commit) |
|---|---|---|
| Runs | synchronously, during the transaction | after commit, when the consumer drains its cursor |
| Sees | uncommitted state; can write within the same transaction | committed state only; writes start a *new* transaction |
| For | invariants and cascades: deleting a node deletes its children and removes it from the selection; index upkeep; validation | systems, UI view-models, viewport, frontends, Python subscriptions |
| Who | core code only; deterministic, no I/O, never crosses the FFI | anyone, including the Qt app (cxx bridge) and Python |
| Analogy | database triggers | change-data-capture |

Frontends and Python only ever get the post-commit contract. Pushing notifications into UI code in
the middle of a transaction leads to re-entrancy bugs: a callback reads half-applied state or tries to
write while a write is in progress. It also turns one bulk operation into N callbacks.

## Interactive edits: notification granularity ≠ undo granularity

Dragging a gizmo should update the viewport, the properties panel and so on **every frame**, but undo
should see **one** step. So these two are decoupled:

- Each frame of the drag commits a transaction, so every subscriber updates live.
- The drag runs inside an **undo group**, which coalesces those commits into one undo step labelled
  "Move". Pressing Esc reverts the group.
- The group keeps each table's state from before the group's *first* commit. The commits in between
  hold no undo memory.

## Undo / redo

- An **undo record** is each undoable table's state from before the step (sharing every unchanged
  chunk) plus the rows the step touched.
- **Undo** is a commit of its own. It swaps those states in and emits the inverse change set (computed
  the same way as a commit's, so insert ↔ delete and update stays update), with `origin: Undo`.
  Restored chunks are stamped with the undo's revision, so bulk consumers notice them too. Every
  system and frontend then updates through the normal journal path, with no special undo handling
  anywhere else. The state that undo replaced becomes the redo record.
- Only `Authored` tables (and Session tables marked undoable) record undo data. Derived tables are
  recomputed by their systems from the journal entry that the undo produced.

## Systems & the scheduler

```rust
struct WorldTransformSystem;
impl System for WorldTransformSystem {
    fn describe(&self) -> SystemDesc {
        SystemDesc::new("world_transform")
            .triggers::<Node>(cols![parent, translation, rotation, scale])
            .reads::<Node>()
            .writes::<WorldTransform>()
    }
    fn run(&mut self, changes: &Changes, ctx: &mut SystemCtx) { /* incremental update */ }
}
```

- Systems declare their **triggers** (journal filters), what they **read**, and the **derived tables
  they write**. The scheduler orders them topologically by writes and reads. The renderer's extraction
  depends on `WorldTransform`, so it runs after the transform system.
- A scheduler **tick** happens after a command commits, or once per frame during interaction. It drains
  pending change sets, runs the triggered systems in order (each derived write is a transaction with
  its own journal entry), then wakes the frontends.
- Later, systems whose write sets don't overlap can run in parallel on snapshots. The API is designed
  for this, but the first implementation runs them in sequence.

## Commands

Every user-facing mutation is a **command**:

```rust
pub trait Command: Send + Sync + 'static {
    fn info(&self) -> CommandInfo;                           // id, label, menu path, shortcuts
    fn poll(&self, context: &Context) -> bool { true }       // whether it can run now
    fn checked(&self, context: &Context) -> Option<bool> { None }  // modes, such as edit mode
    fn params(&self) -> &'static [Param] { &[] }             // arguments worth a field
    fn run(&self, tx: &mut Transaction<'_>, context: &Context, args: &serde_json::Value)
        -> Result<(), CommandError>;
}
```

- Arguments are JSON. `params()` declares the ones worth a field (length, count, factor, vector),
  so frontends can build menus, shortcuts and redo panels generically, Python can call them, and
  macro recording works. Adjust Last Operation re-runs the last command with changed arguments
  while its undo step is still the last one (ADR-0049).
- Interactive tools (gizmo drag, loop cut) are modal commands that receive viewport input events from
  the core's viewport input handler, not from the frontend.
- The undo stack labels its steps with command labels.
- Commands that add objects (the Add menu, Shift+A: Empty, Mesh shapes, Light, Camera) put them
  at the document's *placement* point, which frontends set to the active view's orbit target
  before running a menu command (`Viewport::place_at_target`); Blender uses its 3D cursor for
  this. Lights, meshes and cameras go in at the scene root (a mesh shape goes into the edited mesh
  in edit mode); Add Empty adds under the active node; Camera From View takes the view's eye and
  direction (ADR-0046).

## Implementation status (M1)

`mishmesh-store` implements tables, generational handles, chunked copy-on-write columns with chunk
stamps, transactions with rollback, net change sets, the journal with filtered cursors and resync,
undo/redo, undo groups, snapshots, foreign-key indexes, delete observers (with `cascade_delete`),
ordered relations (`OrderKey`, `rows_by_ordered`) and `#[derive(Table)]` with whole-row
inserts and reads. A property test checks random sequences of all of these, including cascades and
index consistency, against a reference model (`core/crates/store/tests/model.rs`).

Commands are in `mishmesh-runtime`, and reflection covers enum variants (as choices). Not yet:
observers for inserts and updates, docs in reflection, range records for bulk data, and the
system scheduler (`mishmesh-runtime` rebuilds its derived tables in `Document::maintain`).
