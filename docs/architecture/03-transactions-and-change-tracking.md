# 03 — Transactions, change tracking, commands & undo

Decision: [ADR-0005 — transactions + commit journal](../adr/0005-transactions-and-commit-journal.md)

Every write happens in a transaction. Committing one appends a change set to a **commit journal**,
a log much like a database's change-data-capture feed, which each consumer (the derived tables, the
Qt app, Python subscriptions) reads through its own cursor. Chunks also carry the revision of
their last write, a cheap filter for bulk data ([02](02-data-model.md)).

## Transactions

```rust
let mut tx = store.begin("Move node");     // single writer
tx.set(Node::TRANSLATION, h, [1.0, 0.0, 0.0])?;
let child = tx.insert_row(Node { parent: Some(h), ..Node::default() });
tx.commit();                               // → ChangeSet appended to the journal
```

- **One writer at a time** (the model thread).
- A transaction sees its own writes. Nothing outside it sees them until commit.
- **Rollback** is cheap: drop the transaction and the original chunks are still there (copy-on-write).
- Index maintenance and delete *observers* (below) run inside the transaction, so every commit
  leaves the store consistent.

## The change set

```
ChangeSet {
  revision:  u64                 // global, strictly increasing
  origin:    Edit | Undo | Redo
  label:     "Move node"
  tables: [ TableChanges {
      table:     TableId,
      inserted:  [RowRef],       // RowRef = slot index + generation
      deleted:   [RowRef],       // rows are freed for real; generations protect stale handles
      updated:   [(RowRef, ColumnMask)],
  } ],
}
```

- **Row-level** records, so a consumer knows exactly which node moved and which columns changed.
  Bulk data (accessor values, a mesh's polygon form) is a single value in its row, so editing a
  mesh is one row record.
- Change sets hold **net** changes: a row inserted and deleted in the same transaction doesn't
  appear. They're computed at commit by comparing each touched table's before and after states over
  the rows the transaction touched.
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

Code that has to react inside a transaction and code that reacts to finished changes get different
contracts:

| | **Observers** (in-transaction) | **Subscribers** (post-commit) |
|---|---|---|
| Runs | synchronously, when a row is deleted in the transaction | after commit, when the consumer drains its cursor |
| Sees | uncommitted state; can write within the same transaction | committed state only; writes start a *new* transaction |
| For | cascades: deleting a node deletes its children and removes it from the selection | derived tables, UI view-models, viewport, frontends, Python subscriptions |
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
  consumer then updates through the normal journal path, with no special undo handling
  anywhere else. The state that undo replaced becomes the redo record.
- Only `Authored` tables record undo data. Derived tables are rebuilt from the journal entry that
  the undo produced.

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

## Where it lives

`mishmesh-store` implements tables, generational handles, chunked copy-on-write columns with chunk
stamps, transactions with rollback, net change sets, the journal with filtered cursors and resync,
undo/redo, undo groups, snapshots, foreign-key indexes, delete observers (with `cascade_delete`),
ordered relations (`OrderKey`, `rows_by_ordered`) and `#[derive(Table)]` with whole-row
inserts and reads. A property test checks random sequences of all of these, including cascades and
index consistency, against a reference model (`core/crates/store/tests/model.rs`).

Commands, the undo stack's interactions and the derived tables (`Document::update` and `maintain`)
are in `mishmesh-runtime`.
