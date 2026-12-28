# 0019 — A state published without a copy

- Status: accepted (2026-12-27), with a smaller design than first proposed (see *Alternatives considered*)
- Date: 2026-12-26
- Plan: `ROADMAP.md`, Wave 19 (FLOW-19)

## Context

The engine loop publishes the state after every input the engine accepts (`EngineLoop::publish`,
`crates/app-sync/src/session.rs`). Until this change:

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

Two rules of AGENTS.md §2 bound the answer: `app-core` takes no persistent-collection crate (`im`, `rpds`), and
"Never use `Rc<RefCell<T>>` / `Arc<Mutex<T>>` in `app-core` … so state stays `Clone + Serialize`."

## Decision

### Two shared maps, written by copy-on-write
`messages` and `threads` become `SharedMap<K, V>` (`crates/app-core/src/shared.rs`), a newtype over
`Arc<IndexMap<K, Arc<V>>>`:
- A clone copies one pointer.
- The first write after a clone copies the table of pointers (20k entries of 32 bytes, and 20k reference counts) and
  the one entry it writes. It does not copy 20k envelopes. Later writes in the same input find the table unshared.
- It has the methods of `IndexMap` that the code uses (`get`, `get_mut`, `insert`, `shift_remove`, `values`, `iter`,
  indexing, …) and yields `&V`, never the `Arc`. Reads and most writes did not change.

Every other field stays a plain value. Those fields are small, or bounded by what the user does, so copying and
comparing them costs microseconds. A field that starts to grow with the mail becomes a `SharedMap` too.

### The pointers say whether there is something to publish
`publish` asks `AppState::changed_since(published)`:
- `messages` and `threads` count as changed when their table is no longer the published one (`SharedMap::ptr_eq`). The
  published state holds the old table, so a write must copy it, and the old address cannot be used again. No write can
  be missed, and nothing has to be bumped.
- The other fields compare by value, as before. A write that ends up equal is not published.

No entry is compared. The price: a write to a message that changes nothing is published. So the engine checks before
it asks for `get_mut` where nothing to write is the common case: a resync's or a fetch's unchanged flags, a thread that
a body or a flag leaves as it is. `changed_since` names every field, so a new one has to be placed there.

### Why this keeps AGENTS.md's rule
The rule exists so that a state is a value: a clone never sees a later write to the original. `Arc<T>` gives only `&T`,
without interior mutability, and `Arc::make_mut` copies whenever another handle exists. The published state never
changes after it is sent. `AppState` stays `Clone`, `Serialize`, `Deserialize`, `PartialEq`, `Eq`, `Send` and `Sync`.
AGENTS.md §2 says so in one sentence.

### Serialization stays byte for byte
`SharedMap` implements `Serialize`, `Deserialize` and `JsonSchema` as the `IndexMap<K, V>` it stands for. serde's `rc`
feature is not needed. Proof:
- A unit test compares its JSON and its schema with the `IndexMap`'s.
- No replay snapshot changed, and the golden profiles (STORE-6) open intact.
- The hash of the wire schema (`app_sync::ipc::wire_schema`) was the same before and after the change. It is not pinned
  by a test, because every new command changes it. The doc comment of `AppState` is part of that schema.

### Measured
`crates/app-core/tests/it/scale.rs`, `a_20k_publication` (`--release --ignored`): `BodyFetched` for one of 20k messages,
the check and the clone, 200 times. On the development machine: 14.2 ms each before, 0.7 to 0.8 ms after. The budget is
1 ms each.

## Consequences

- An input that changes nothing costs no walk over the mail and wakes no subscriber.
- `Engine::preview` copies no mail. A device scope's projection (`scope_state`) shares the entries it keeps.
- `StateDiff::diff` skips `messages` and `threads` when they are the same table, and an entry both states share is not
  compared. The wire format of the diffs did not change.
- Peak memory falls: the engine, the published state and `dail serve`'s recent states share what did not change.
- `values_mut` copies every shared entry. The engine does not use it; tests do.
- `revision` stays: it counts inputs, the front ends key their projections on it and `dail serve` numbers its changes
  by it.
- A write still costs O(n) pointers. At 100k messages that is a few milliseconds. A chunked map would lower it, for a
  hand-written ordered map; the scale test decides whether that is needed.
- `MailDelta` keeps `Vec<Envelope>`. It copies the entries it persists, which is not a cost that grows with the mail.

## Alternatives considered

- **Every field behind `Arc`, with write accessors and a `changes` counter** (the first proposal). About 280 write sites
  would move to accessors for fields whose copy is cheap. The counter also counts writes that change nothing, and
  `settle_view` takes `&mut view` after every input, so each query would have woken every subscriber. Pointer equality
  gives the same answer for the two collections, without a counter to keep right.
- **A persistent-collection crate** (`im`, `rpds`). Structural sharing at every size, but a new dependency of the pure
  core with other serde forms and no insertion order.
- **Only a dirty flag, still copying.** It removes the 6.0 ms compare but keeps the 10.9 ms copy on every change.
- **Diff-based publication** (publish a `StateDiff`, as `dail serve` does). Every subscriber would apply diffs to its
  own copy: the copy moves to each front end.
- **`Arc` around the whole collection only.** Each body arrival would still copy 20k envelopes.
- **`Arc` per entry only.** Every publication would copy the 20k-entry tables, even when only the view changed.

## The questions of the proposal

1. *Keep `revision`?* Yes; there is no second counter.
2. *`Arc<Envelope>` in `MailDelta`?* No (see *Consequences*).
3. *The budget?* 1 ms at 20k messages for a body's input and its publication together, enforced by the scale test.
