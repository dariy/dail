# 0019 — A state published without a copy

- Status: proposed
- Date: 2026-12-26
- Plan: `ROADMAP.md`, Wave 19 (FLOW-19)

## Context

The engine loop publishes the state after every input the engine accepts (`EngineLoop::publish`,
`crates/app-sync/src/session.rs:669`):

```rust
if self.state_tx.borrow().as_ref() != state {
    self.state_tx.send_replace(Arc::new(state.clone()));
}
```

Front ends, the bridge and `dail serve`'s watch feeds read the published `Arc<AppState>` from a `watch` channel
(`Session::subscribe`). Publishing costs two full walks of the state:

- **A compare.** `AppState: PartialEq` walks every collection. `Revision` compares equal on purpose
  (`crates/app-core/src/state.rs:120`), so the compare sees content only. It also runs for inputs that change nothing,
  such as each `get_thread` of the reader.
- **A copy.** `state.clone()` copies every envelope, thread, string and vector.

At 20k messages that is 6.0 ms and 10.9 ms on the engine's single task (review of 2026-12-21, §4, F7). A burst of
twenty body arrivals costs about 340 ms of copy and compare before any of them is seen. `Engine::preview` clones the
whole engine for each preview, and `dail serve` keeps one previous state per scope for its diffs (ADR 0017,
Amendment 1). Both are full copies too.

The big collections are `messages` (`IndexMap<MessageId, Envelope>`; each envelope holds strings, address vectors
and `references`) and `threads` (`IndexMap<ThreadId, Thread>`, one `Vec<MessageId>` each). Both grow with the mail.
Everything else (accounts, mailboxes, drafts, outbox, approvals, devices, view, settings, status, update, synced,
link) is small, or bounded by what the user does.

Two rules stand in the way:
- AGENTS.md §2 limits `app-core` to `serde`, `serde_json`, `schemars`, `thiserror`, `uuid`, `indexmap` and `slotmap`.
  A persistent-collection crate (`im`, `rpds`) is not allowed, and `serde` serializes `Arc<T>` only with its `rc`
  feature. No crate in the workspace enables `rc` today.
- AGENTS.md §2 also says: "Never use `Rc<RefCell<T>>` / `Arc<Mutex<T>>` in `app-core` … so state stays
  `Clone + Serialize`."

## Decision

### Shared parts behind `Arc`, written by copy-on-write
Every field of `AppState` except the two revisions is held behind `Arc`. Writes go through `Arc::make_mut`. It
mutates in place when the engine holds the only reference. It copies first when the published state still shares
the value.

The granularity follows the 20k numbers:
- **`messages` and `threads`: two levels,** `Arc<IndexMap<K, Arc<V>>>`. A change to one envelope copies the map's
  table of pointers (about 20k entries of 32 bytes, plus 20k reference count increments) and that one envelope. It
  does not copy 20k envelopes. Later writes in the same input find the map unshared and copy nothing.
- **Every other field: one level,** `Arc<T>` (`Option<Arc<LinkState>>` for `link`). A change copies that field
  only. These are small, so one level is enough.
- **No chunks.** A chunked map would make the first write O(n / chunk). But it means a hand-written ordered map with
  `IndexMap`'s order, `shift_remove` and `StateDiff`'s `order` rules. The scale test decides whether it is needed
  later.

Reads do not change: `Arc` derefs to its value, so `state.messages.get(&id)`, `.values()` and field access work as
before. A few forms change: `for (id, m) in &state.messages` becomes `state.messages.iter()`, and `.get(..).cloned()`
yields an `Arc<Envelope>`.

### Why this keeps AGENTS.md's rule
The rule exists so that a state is a value. A clone never sees later writes to the original. The state is `Clone`
and `Serialize`, and nothing in it is mutated through a shared reference. `Rc<RefCell<T>>` and `Arc<Mutex<T>>` break
this: a write through one handle is seen through every clone. `Arc<T>` with `Arc::make_mut` keeps it:
- `Arc<T>` gives only `&T`. There is no interior mutability.
- `make_mut` needs `&mut Arc<T>`, so the owner of the handle writes, and it copies whenever another handle exists.
  The published state therefore never changes after it is sent.
- `AppState` stays `Clone`, `Serialize`, `Deserialize`, `PartialEq`, `Eq`, `Send` and `Sync`. Its clone is cheap.

AGENTS.md §2 gains one sentence: "`Arc<T>` without interior mutability, written through `Arc::make_mut`, is allowed
(ADR 0019)."

### One content revision, bumped where writes happen
`AppState` gains `changes: Revision`, next to `revision`. Like `revision`, it is never serialized and always
compares equal. `revision` keeps counting inputs. `changes` counts the inputs that wrote.

The choke point is the write accessors in `state.rs`, the only way to change a shared field:
- `messages_mut()`, `threads_mut()`, `view_mut()`, `status_mut()`, and so on for each field;
- `message_mut(id)` and `thread_mut(id)` for one entry.

Each accessor calls `Arc::make_mut` and bumps `changes`. `Arc` has no `DerefMut`, so the compiler finds every write
site and no write can skip the bump. The engine has about 150 write sites, app-io's store about 10, and the tests of
other crates about 120. All of them move to the accessors.

A bump in `dispatch` and `ingest`, like FLOW-20's epoch, cannot work. Those two do not know whether the handler
wrote. Per-collection revisions are not needed: between two published states, `Arc::ptr_eq` per field tells which
collection changed, for free.

A write that ends up equal (a `get_mut` that changes nothing) bumps `changes` anyway. The cost is one cheap
publication, which is harmless.

`publish` becomes:

```rust
if state.changes.get() != self.published {
    self.published = state.changes.get();
    self.state_tx.send_replace(Arc::new(state.clone())); // about 15 Arc clones
}
```

### The debug check
In debug builds and in tests, `Engine::dispatch` and `Engine::ingest` keep `before = self.state.clone()` (cheap now).
If `changes` did not move, they `debug_assert!` that the state equals `before`. `before` shares every `Arc`, so a
write that bypassed the accessors had to copy, and the compare then finds the difference. `Arc<T: Eq>`'s `PartialEq`
compares pointers first, so the check walks only what was copied. Release builds skip it.

The whole `app-core` test suite and the replays then check every input. A debug run copies on every write, as a
running session does, so tests cover the same path.

### Serialization stays byte for byte
- `serde` gets its `rc` feature in app-core (`serde = { workspace = true, features = ["rc"] }`). `Arc<T>` serializes
  as `T`. Deserializing makes a fresh `Arc` per value, without sharing, which is what a loaded state needs.
- schemars forwards `JsonSchema` for `Arc<T>` to `T` (`schemars` 1.2, `json_schema_impls/wrapper.rs`), so the
  `AppState` schema, `wire_schema()` and its hash stay the same. Older paired devices and socket clients keep
  working.
- `state.redb` stores rows per entity (`MailDelta` holds `Vec<Envelope>`, `PersistDelta` the other rows), not
  `AppState`. The rows keep their types. The store loads them into the new shape.

Tests that prove it, all in the FLOW-19 change:
- The replay snapshots print each fixture's `final_state`. The change must leave every `.snap` file unchanged.
- The golden profiles (STORE-6, `crates/app-io/tests/it/golden.rs`, `v0.1.5` and `v0.1.9-remote`) open intact.
- A test pins the hex value of `app_sync::ipc::wire_schema()`. It lands in the commit before the change and stays
  green after it.
- `registry::command_schema`'s snapshot stays the same.

### The scale test
`crates/app-core/tests/it/scale.rs` gains `a_20k_publication`, `#[ignore]`, run with `--release --ignored`. At 20k
messages it measures:
- a clone of the state;
- `BodyFetched` for one message: its copy-on-write and `changes` moving once;
- a `get_thread` query: `changes` does not move.

Budgets come from the first measurement, with the same headroom as `a_100k_mailbox`. The target is under 1 ms for
the body's input and copy together, against 16.9 ms today. FLOW-21 adds the `publish` budget, and an app-sync session
test checks that an input that changes nothing wakes no subscriber.

## Consequences

- An input that changes nothing costs no compare and no copy. An input that changes one envelope costs one shallow
  copy of `messages` and the envelope. The estimate is an order of magnitude below today's cost, and the scale test
  measures it.
- `Engine::preview` and `dail serve`'s previous state per scope become cheap. `StateDiff::diff` (`diff.rs`) can skip
  a collection whose `Arc` did not change. Inside a changed collection, entries compare by pointer first. The server's
  `watch` diffs get faster without a protocol change.
- Peak memory falls: the engine and the published state share everything but what the last input changed.
- **Front ends** (app-front, app-gui, app-tui, app-mobile) read through `Deref` as before. A projection can test
  `Arc::ptr_eq(&old.messages, &new.messages)` (and `threads`, `view`) to skip work, and key on `changes` instead of
  `revision`. The GUI list, the composers and the presenter's `RowCache` (`mobile.rs:168`) key on `revision` today and
  can move one by one. A projection keyed on `revision` stays correct, but it rebuilds more often than needed.
- Test helpers that build states write through the accessors. That is mechanical churn in about 120 test sites.
- `app-core`'s dependency rule changes in AGENTS.md §2: `serde` with its `rc` feature, and the `Arc` sentence above.
  No new crate. ARCHITECTURE §4.2 shows the new field types, and §5.1 describes `publish`.
- A new field of `AppState` goes behind `Arc` with an accessor. A plain field written without a bump fails the debug
  check at once.

## Alternatives considered

- **A persistent-collection crate** (`im`, `rpds`). It gives structural sharing at every size, but it is a new
  dependency of the pure core, its serde forms differ from `IndexMap`'s, and it would need a migration of the JSON.
- **Only a dirty flag, still copying.** It removes the 6.0 ms compare but keeps the 10.9 ms copy on every change.
- **Diff-based publication** (publish a `StateDiff`, as `dail serve` does). Every subscriber would apply diffs to its
  own copy. That moves the copy to each front end, and the bridge and the GUI would need a second state.
- **Whole-collection `Arc` for `messages` and `threads`.** It is simpler, but each body arrival would still copy 20k
  envelopes, and body arrivals are the common burst.
- **`Arc` per entry only, with no outer `Arc`.** Every publication would then copy the 20k-entry tables, even when
  only the view changed.

## Open questions for the user

1. Keep both counters (`revision` for inputs, `changes` for writes), or retire `revision` once every front end keys
   on `changes`? Mobile frames carry `revision` in their contract (FLOW-6).
2. `MailDelta` could carry `Arc<Envelope>`. It serializes the same and saves a deep copy per persisted envelope.
   Should that be in FLOW-19, or later?
3. The budget: under 1 ms at 20k for a body's input and its copy together, on this review's desktop. Is that the
   number FLOW-21 should enforce?
