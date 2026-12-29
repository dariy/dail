# 0018 — Effect classes: what the user waits for runs first

- Status: accepted
- Date: 2026-12-26
- Plan: `ROADMAP.md`, Wave 19 (FLOW-17; FLOW-18 builds on it)

## Context

Each account's effects run on one lane, one at a time (ARCHITECTURE §5.1, *Effect execution*). The lane's queue
(`LaneQueue`, `crates/app-sync/src/session.rs:905`) has three tiers today: body fetches the user waits on
(`FetchBody {background: false}`, FLOW-1), every other effect in arrival order, and body pre-loads
(`background: true`, MISC-29). FLOW-2 keeps one `FetchBody` per message (`BodyKey`): a duplicate is dropped and
reported to the engine loop as an empty result (`report_dropped`), so `in_flight` and `flush()` stay right.

That is the only place where the user's action goes first. The review of 2026-12-21
(`docs/reviews/2026-12-21-mobile-responsiveness.md`, rules 1 to 3, §6 FLOW-17) asks for a general rule:

- The fetch of a mailbox the user just opened waits behind a full round of other mailboxes (F2).
- A search waits behind the same round.
- The pre-loads around the selection wait behind every resync, but they are what the next tap opens.
- Pre-loads for rows the user has left still run, and they delay the ones that matter now.
- A pre-load waits until the lane is empty, so under steady sync it can wait without bound.

The flag is a single bit set by the engine: `body_fetch_effect` sets `false` and `start_background_fetch` sets
`true` (`crates/app-core/src/engine/sync.rs`), called from `engine/preload.rs`, `engine/view.rs` and
`engine/sync.rs`. The field is `#[serde(default, skip_serializing_if = "Not::not")]`
(`crates/app-core/src/event.rs:801`).

Where effect JSON goes today:
- Replay snapshots (`crates/app-core/tests/it/snapshots/it__replay__*.snap`) print each step's `Outcome`, effects
  included: 36 `"background": true` lines in 19 snapshots.
- Replay and audit logs record inputs only (`ReplayInput`: a `Command` or an `Event`), never effects.
- The wire schema of the profile socket and of `dail serve` (`app_core::registry::wire_schema`, hashed in
  `app_sync::ipc::wire_schema`) covers `Command`, `AppState`, `CommandReceipt` and `CoreError`. `Effect` is not part
  of it: a paired device sends commands, and the server runs the effects (ADR 0017).
- `dail replay`, `dail batch` and MCP print receipts, and `preview` lists effects by name only.

So `Effect` JSON is not public API in the sense of AGENTS.md §5. Only the snapshots pin it.

## Decision

### Four classes, chosen by the engine
`app_core::EffectClass` is `interactive`, `soon`, `maintenance` or `bulk`, ordered from high to low:

- **interactive:** the user or an agent waits to see the result: the shown bodies of the open message, the mailbox
  just opened, the active search, a send, a test of an account.
- **soon:** the user caused it but does not watch it: triage reaching the server, draft saves, pre-loads around the
  selection, the quoted original of a reply.
- **maintenance:** nobody asked just now: polls, full rounds, resyncs, IDLE wakes, the unread pre-load.
- **bulk:** long work in small steps: history backfill, compaction, update downloads.

The engine chooses the class, so it is deterministic and appears in the replays. Most variants have one class,
given by `Effect::class(&self)`, an exhaustive `match` (no `_ =>` arm). Two variants have causes of different classes
and carry a `class` field: `FetchBody` and `FetchEnvelopes`. The field is left out of the JSON when it holds the
variant's default (`interactive` for `FetchBody`, `maintenance` for `FetchEnvelopes`).

### Which effects pass others
`Effect::passes(&self)`, also an exhaustive `match`, says whether an effect may run before effects queued earlier.
It holds only for effects that are read-only on the server and whose results merge the same in any order. Every
other effect keeps the lane's order. That order is relied on in three places:

- **The modseq rule** (ARCHITECTURE §5.2 step 3). A resync stores the mailbox's HIGHESTMODSEQ only when its range
  covered every cached message. The rule assumes that a message outside the range was fetched before the resync's
  `SELECT`. So `ResyncFlags` never passes a fetch queued before it: such a fetch still runs before it. A fetch that
  passes the resync runs before its `SELECT` too, and the lane reports each result before the next effect starts, so
  the rule holds.
- **Draft delete after save.** `SaveDraft` deletes older copies and `DeleteDraft` deletes every copy. A send whose
  save has not run yet would leave a server copy of a sent message.
- **The op queue.** `RunRemoteOp` steps for one message (a flag, then a move) must reach the server in order.
  `VerifyAccount` reads the password that a `StoreSecret` before it writes.

The table names every variant. "Lane" is the worker (§5.1); *beside* means it runs outside the lanes, as timers and
watches do today.

| Effect | Lane | Class | Passes |
|---|---|---|---|
| `persist_state` | local | soon | no |
| `schedule_tick` | beside | maintenance | n/a |
| `store_secret` | account | soon | no |
| `delete_secret` | account | soon | no |
| `verify_account` | account | interactive | no: reads the secret `store_secret` writes |
| `list_mailboxes` | account | maintenance | no: drops vanished mailboxes |
| `fetch_envelopes` | account | maintenance; interactive for the mailbox just opened (`open_mailbox`'s refresh, `sync_now`'s open mailbox, FLOW-9) | only when interactive |
| `resync_flags` | account | maintenance | no: the modseq rule |
| `fetch_body` | account | interactive: `open_thread`'s expanded messages, `expand_messages`, `get_thread`/`get_message` with `include_body`, `edit_draft`'s load; soon: navigation pre-loads, the collapsed messages of the open thread, a reply's original; maintenance: the unread INBOX pre-load | yes |
| `smtp_send` | account | interactive | no: draft delete after save |
| `save_draft` | account | soon | no |
| `delete_draft` | account | soon | no |
| `manage_folder` | account | soon | no: ops name the folder |
| `read_settings_blob` | account | maintenance | no: a push needs the pull before it |
| `write_settings_blob` | account | soon | no |
| `inspect_attachment` | local | soon | no |
| `read_draft` | local | interactive | no: `compact_store` may remove blobs |
| `discover_servers` | lookup | interactive | no |
| `search_index` | local | interactive | yes |
| `compact_store` | local | bulk | no |
| `fetch_older` | account | bulk | no |
| `watch_mailbox` | beside | maintenance | n/a |
| `save_attachments` | local | soon | no |
| `run_remote_op` | account | soon | no: the op queue |
| `search_mailbox` | account | interactive | yes |
| `check_for_updates` | update | maintenance | no |
| `download_update` | update | bulk | no |
| `install_update` | update | soon | no: after its download |
| `open_pairing` | lookup | interactive | no |
| `revoke_device` | lookup | soon | no |
| `set_device_accounts` | lookup | soon | no |
| `probe_server` | lookup | interactive | no |
| `pair_with_server` | lookup | interactive | no |
| `disconnect_server` | lookup | soon | no |
| `store_device_credentials` (RES-2) | account | interactive | no: forgetting comes after a test that runs |
| `forget_device_credentials` (RES-2) | account | soon | no |
| `close_connections` (RES-4) | account | soon | no |
| `drop_preloads` (new) | account | interactive | handled when queued (below) |

Nothing passes on the lookup and update lanes, so their classes only document intent there. They matter on the
account and local lanes, for ageing, and for FLOW-18.

`fetch_envelopes` passes only when interactive. Its merge already accepts any order:
- flags of messages with a pending op are overlaid (`with_pending_flags`, `engine/outbox.rs:622`);
- a moved message's placeholder is located by a later fetch;
- UIDVALIDITY is checked;
- a resync it passes does not cover the newly fetched UIDs, so the modseq rule keeps the old modseq.

A maintenance fetch stays ordered, so a full round keeps today's order.

### The scheduler
`LaneQueue` keeps one list in arrival order. Each entry has a sequence number, the class and `passes`. A pick
looks at the *candidates*: the oldest entry that does not pass, and every entry that passes. It takes the candidate
with the highest class, and the oldest among equals. So:

- A higher class goes first, and first in, first out holds within a class.
- An effect that does not pass never runs before an earlier one that does not pass.
- An interactive `FetchBody` runs before every queued maintenance step, as FLOW-1's tier does today. It now waits
  for an older interactive effect, such as a send.

A lane's backlog is short (a full round is about two effects per mailbox), so a scan per pick costs little.

### Promotion
Asking again for queued work raises its class. For `FetchBody` the key stays FLOW-2's `BodyKey`. A new fetch of a
message that is queued keeps the queued entry and its place, sets its class to the higher of the two, and drops the
new effect with an empty result. A new fetch of the message that runs is dropped the same way. The engine still emits
the wanted fetch while a body is in flight (`start_wanted_fetch`). Other variants are not deduplicated in this step.

### Ageing
After 8 picks in a row that did not take the oldest candidate, the next pick takes the oldest candidate, whatever its
class. Any pick of the oldest candidate resets the count. The bound is the same as the engine loop's fairness turn
(`FAIR_TURN`, FLOW-4). It counts picks, not milliseconds, so it depends only on the order of pushes and pops and a unit
test pins it. A step is short, because FLOW-13 caps backfill at 50 envelopes and FLOW-18 takes interactive bodies off
the shared connection. So a waiting bulk or maintenance effect waits at most 8 steps once it is a candidate.
Ageing never breaks the lane's order: it chooses among candidates only.

### Dropping pre-loads the user moved away from
The engine decides, because only the engine knows the view. It keeps the set of messages it pre-loaded at the last
navigation: the pre-loads of `preload_around` and the collapsed messages of `open_thread`. The set is derived and
never serialized, like FLOW-20's `KeptListing`. The unread pre-load is not in the set.

On each navigation, the engine takes the previous set and removes the new pre-loads and the messages of the open
thread. For each account with messages left, it emits `Effect::DropPreloads {account, messages}`, and it removes
those messages from `status.bodies_in_flight` at once.

The lane handles `DropPreloads` when the effect is queued. It never queues it, and it never runs it on the server. It
removes every queued `FetchBody` of those messages whose class is `soon` or lower. It reports an empty result for each
removed fetch and one for `DropPreloads` itself, so `in_flight` stays right. A fetch that already runs is not
interrupted. A fetch promoted to `interactive` stays.

The engine's bookkeeping stays right however the race ends:
- A dropped fetch sends no answer, and the message is no longer in flight, so a later navigation asks again.
- A fetch that ran anyway reports `BodyFetched` for a message that is not in flight. Queries do this already
  (`body_downloads`, `engine/queries.rs`), and the engine accepts it.

The other choice, a view revision in each effect checked by the lane, needs the lane to learn the current
revision. That is an effect too, so it saves nothing.

`DropPreloads` is not device-local: in mirror mode it is filtered out with the other network effects. The testkit's
fake backend and `LiveBackend` treat a `DropPreloads` they receive as a no-op with no events. That happens only if
something runs effects without a lane.

### The wire change
- `FetchBody.background: bool` becomes `class: EffectClass` (default `interactive`, left out when default), and
  `FetchEnvelopes` gains `class` (default `maintenance`).
- The old field is not read: no stored log holds effects and no paired device receives them, so `FetchBody` has
  a plain `class` field with serde's default, and a `background` in old JSON is ignored like any unknown field
  (decided 2026-12-26).
- No stored log holds effects, and no paired device receives them, so `wire_schema()` and its hash do not change. An
  older paired device or socket client keeps working. A test in the first step pins this: the hash before and after is
  the same.
- The `Effect` JSON Schema changes. Nothing outside the workspace reads it, but `dail schema` and the snapshots are
  checked before the field changes, as the review asks.
- Snapshot churn is expected and reviewed by hand: the 36 `"background": true` lines become `"class": "soon"` or
  `"class": "maintenance"`, and the interactive envelope fetches gain `"class": "interactive"`.

### What FLOW-17 ships, and what comes later
FLOW-17 ships:
1. `EffectClass`, `Effect::class`, `Effect::passes` and the two `class` fields in app-core. A test pins the table
   above, as `tests/it/registry.rs` pins the agent policy.
2. The engine sets the class by cause, and the navigation's pre-load set with `DropPreloads`. Replay fixtures pin
   them: an open of a mailbox during a round, and a navigation away from pre-loaded rows.
3. `LaneQueue` as the scheduler above, with promotion and ageing. Unit tests beside
   `background_fetches_wait_behind_every_other_effect_in_order`: class order, FIFO within a class, writes in order,
   promotion keeps the place, ageing after 8 picks, and a drop that keeps `in_flight` right.
4. ARCHITECTURE §5.1 (*Effect execution*) and §5.2 steps 3 and 4.

Later items build on it:
- **FLOW-18** runs an account's passing interactive effects on a connection of their own. Only effects that pass may
  move there, because two connections run in parallel. That is why `passes` is decided here.
- **FLOW-21** turns lane order, promotion and ageing into budgets.
- Work the runtime starts without an effect (a phone's 100 pre-loads through `blob`, the start-up re-index) can take
  a class later.

## Consequences

- An open, the mailbox just opened, and a search no longer wait for a round. Pre-loads around the selection go
  before maintenance. Pre-loads of rows the user left do not run.
- Bulk and maintenance work is never starved. It waits at most 8 steps once it is a candidate.
- Writes keep their order, so the modseq rule, draft saves and the op queue need no new proof. The cost: an
  interactive write (a send) still waits for the step ahead of it in the lane. FLOW-13 bounds that step.
- Adding an `Effect` variant means choosing its class and whether it passes, in two exhaustive matches. A test pins
  the table.
- One new effect (`DropPreloads`) and no new event. The engine gains one derived set, like `KeptListing`.
- Replay snapshots change once, on purpose. The wire schema stays the same.
- Known limit, until FLOW-18: envelope fetches are not deduplicated or promoted. After `MailboxesListed` every
  mailbox of the round is in `status.fetching`, so an `open_mailbox` during the round emits no fetch, and the opened
  mailbox's fetch already queued by the round keeps its class (`maintenance`) until FLOW-18. Body fetches are
  promoted: `open_thread`, `expand_messages`, `edit_draft` and queries with `include_body` ask again as
  `interactive`, and a navigation asks again as `soon` for a body the unread pre-load queued.
  Lifted by FLOW-18 (2026-12-26): an `open_mailbox` of a stale mailbox whose fetch is in flight emits
  `PromoteEnvelopes {account, mailbox}`, one more effect of `DropPreloads`'s shape (account lane, `interactive`, does
  not pass, never queued, no event, not device-local). The lane raises the queued `FetchEnvelopes` of that mailbox to
  `interactive`, recomputing `passes`, and leaves a running one alone. Envelope fetches are still not deduplicated.

## Alternatives considered

- **A class field on every variant.** It is uniform, but it adds noise to every snapshot, and 32 of the 34 variants have one
  class only.
- **A wrapper `Scheduled {effect, class}` in `Outcome`.** It changes every `with_effect` and every snapshot, for the
  same information.
- **Classes chosen by the runtime from the variant.** The runtime does not know why an effect was emitted (an open
  or a pre-load), and the choice would not appear in replays.
- **Conflict sets** (an effect passes the queued effects that touch other mailboxes). This lets more effects pass, but
  every new variant would need a proof against every other variant. Revisit it if FLOW-22 shows writes waiting too
  long.
- **Ageing by time** (after T ms). This needs the clock in the queue and makes tests depend on time. Counting picks
  bounds the wait just as well, because steps are short.
- **Cancelling a running pre-load.** IMAP has no clean cancel short of dropping the connection, and the next effect
  would then pay for a new login.

## Open questions for the user

1. Should the mailbox just opened pass ordered work (the argument above), or stay ordered until FLOW-18 and be helped
   only by FLOW-9's emission order?
   Answered 2026-12-26: it passes now, as the table says.
2. Ageing after 8 picks, the same number as `FAIR_TURN`: is that the bound you want, or a lower one for bulk?
   Answered 2026-12-26: 8, as written.
3. Is the legacy `background` deserializer worth keeping? No stored log or device holds effects, so it could be left
   out and the old field ignored.
   Answered 2026-12-26: left out. `class` is a plain field with a default; an old `background` is ignored.
4. Should the runtime's own pre-loads on a paired phone (`phone_link`, 100 bodies) get the `bulk` class in FLOW-17, or
   in a later item?
   Answered 2026-12-26: not in FLOW-17, which ships only what the section above lists; a later item gives the
   runtime's own work a class.
