# dail — Mobile responsiveness review: "what the user touches comes first"

Reviewed on 2026-12-21 at commit `604fdf1` (branch `go/misc`, 21 commits ahead of `main`, latest tag `v0.1.16`). The
question: what makes the phone app feel slow or unpredictable, and what has to change so that the user's own action,
above all opening a message, always goes before long background work? This file is a task source for `ROADMAP.md`.

**Scheduled on 2026-12-21** in `ROADMAP.md` as Wave 19 (FLOW-1 to FLOW-22), and FLOW-23 under *future waves*.

**How it was checked.** The code was read along the path of one tap, from Kotlin and Swift to the IMAP server and back.
One throwaway measurement ran in release mode on the desktop (section 4) and was then removed. No device, emulator or
simulator was used, and no screen was looked at. Every finding names its code anchor. Findings marked *not seen* are
conclusions from the code that a device check must confirm (FLOW-22, QA-3).

**Task format.** As in `docs/reviews/2026-11-11-ux-parity-and-distribution.md`: `ID (size) [touches]`, sizes S, M and
L, the tags of the roadmap legend. The prefix `FLOW` is new and collides with no existing ID.

## 1. Verdict

The structure is right for a fast app: one engine, an effect lane per account, optimistic triage, a windowed list, and
a presenter that keeps its listing between frames. What is missing is a rule that the user's action goes first. Today
it holds in one place only: body pre-loads (`background: true`) wait behind the other work of their lane. Everything
else is first come, first served:

1. **Server side.** A body the user opens queues behind sync rounds, flag resyncs, backfill and searches, on one IMAP
   connection per account (F1 to F5).
2. **Session.** The engine does not prefer commands over effect results, and every state change costs a full compare
   and a full copy of the state (F6, F7).
3. **Phone.** A tap queues behind frame rebuilds on one thread and can be dropped when the frames move on. A full
   frame, with the open message's whole body, is rebuilt every second (F8 to F10).
4. **Motion the user did not ask for.** The pull spinner turns for every background sync (F11), and a refresh does
   more than the screen needs (F12).
5. **A paired phone** asks the dail server for every message it opens, even one it already holds (F13).

Stage A (section 6) needs no new architecture: each fix is a few dozen lines in the lane queue, the engine's body
requests, the engine loop, the presenter or the two hosts. Two later items need an ADR: classes for every effect
(FLOW-17) and a state that is published without a copy (FLOW-19).

## 2. One open, step by step

What happens between a tap on a row and the body on screen, and what can make each step wait:

1. Kotlin's `send` runs `Native.event` on the single thread `dail-ui` (`Host.kt:36`, `Host.kt:169`). *It waits for
   every frame job queued before it (F8).*
2. `Host::event` → `Mobile::event` → `act` (`mobile.rs:728`) looks the action ID up among the last four frames'
   actions. *An ID from an older frame does nothing (F9).*
3. The request enters the bridge's queue. `serve` (`bridge.rs:162`) submits one command at a time and awaits each
   answer. *It waits for earlier commands, a body parse among them (F5), or on a paired phone a server round trip
   (F13).*
4. The engine loop takes it from its input channel. `select!` picks at random between inputs and finished effects
   (`session.rs:471`). *It waits for about half of the effect results already queued, and each of them costs a compare
   and a copy of the state (F6, F7).*
5. `open_thread` (`engine/view.rs:155`) emits one `FetchBody` per missing body, oldest first (F3), and none for a body
   that is already in flight as a pre-load (F1). `preload_around` lists every thread again (F7).
6. The account's lane (`session.rs:736`). *The fetch waits behind every queued effect but the background pre-loads
   (F2), and behind the one that runs, which cannot be interrupted.*
7. The backend sends `NOOP` on the cached session (`live.rs:363`), `EXAMINE` (`imap.rs:738`) and
   `UID FETCH … BODY.PEEK[]` (the whole message, attachments included). Then `store_blob` (`live.rs:248`) writes the
   blob, indexes the body (a full parse), and parses it twice more. Only then does `BodyFetched` go out (F4).
8. The engine ingests it. The state is compared and copied (F7), and the bridge's watcher wakes the host.
9. The wake queues a frame job on `dail-ui` (F8). Before the frame, `Mobile::refresh` asks for the thread's bodies:
   `get_thread {include_body, rich_body}` (`app-front/src/body.rs:94`).
10. The bridge runs it after the commands before it. `attach_bodies` (`bodies.rs:37`) reads every fetched body of the
    thread and parses it, HTML into a document, on an async worker (the phone's runtime has two). *A tap made meanwhile
    waits for it (F5).*
11. The reply wakes the host. The frame now carries the body, Kotlin decodes it and Compose draws it. From then on, the
    same frame, body included, is rebuilt and decoded every second (F10).

## 3. Findings

**F1 — An opened body can wait for its own pre-load.** After each INBOX fetch the engine pre-loads the 20 newest unread
bodies (`PREFETCH_BODIES`, `engine/sync.rs:47`) as background effects, and each navigation pre-loads up to 8 more
(`engine/preload.rs`). `start_body_fetch` (`engine/sync.rs:921`) emits nothing for a message in
`status.bodies_in_flight`. When the user opens one of them (the newest unread message is the most likely tap), no
foreground fetch is made. The reader waits for the background fetch, which runs only when its lane has nothing else
queued. Nothing promotes it.

**F2 — A foreground body waits behind sync.** `LaneQueue` (`app-sync/src/session.rs:736`) has two tiers: background
body fetches, and everything else in order. A body the user opens queues behind every `FetchEnvelopes` and
`ResyncFlags` of a full round (`MailboxesListed` emits one fetch per mailbox, and each fetch a resync), `FetchOlder`
batches of 200 (`BACKFILL_BATCH`, `engine/backfill.rs:22`), searches and draft saves. Full rounds run every 15 minutes
(`full_sync_secs` 900). They also run at once after a pull on the list, after `UiEvent::Online` while the app is visible
(`mobile.rs:549`), and after the reader's pull to reload (`mobile.rs:767`, MISC-57). All of an account's effects share
one IMAP connection, and an effect that runs is never interrupted.

**F3 — The message on screen downloads last.** `open_thread` (`engine/view.rs:165`) emits the missing fetches in
`thread.messages` order, which is oldest first (`message.rs:236`), all in the foreground. The reader expands the newest
message and the unread ones (`listing::is_expanded`, `listing.rs:155`), so the collapsed, read messages above them are
fetched first. `expand_messages` (`engine/view.rs:215`) fetches nothing, because the open asked for every body.

**F4 — Work before the body is reported.** Every body costs a `NOOP` on the cached session (`live.rs:363`, kept because
a dead connection can look like an empty answer) and an `EXAMINE` even when the mailbox is already selected
(`imap.rs:738`), before the `FETCH`. `BODY.PEEK[]` downloads the attachments too. Then `store_blob` (`live.rs:248`)
writes the blob, adds the body to the full-text index (`app-io/src/fulltext.rs:116`, a full parse), and parses it twice
more, for `has_attachments` (`mime.rs:462`) and `snippet` (`mime.rs:144`), before `BodyFetched` goes out. The index
writer's lock is the one `commit` holds, also for the start-up re-index thread (`app-sync/src/fulltext.rs`).

**F5 — The display parse blocks the next tap.** `attach_bodies` (`app-sync/src/bodies.rs:37`) parses every fetched body
of the thread, HTML into a document, on a tokio worker (not `spawn_blocking`) inside `SessionClient::submit`. The
bridge's `serve` (`bridge.rs:162`) awaits each submission before the next, so a tap after the open (archive, Back, the
next thread) waits for the parse. `BodyKey` (`app-front/src/body.rs:67`) changes whenever one body state of the thread
changes, so each arriving body asks for all bodies of the thread and parses them again: n arrivals cost about n²/2
parses.

**F6 — The engine loop does not prefer the user.** `EngineLoop::run` (`session.rs:471`) selects without `biased`, so a
submitted command competes at random with queued effect results and timers. During a burst (twenty pre-loads arriving,
a round's fetches) a command waits for about half of the backlog.

**F7 — Every state change compares and copies the whole state.** `publish` (`session.rs:594`) compares the new state
with the last one (`AppState: PartialEq`, a full walk: `Revision` compares equal on purpose, `state.rs:103`) and
copies it (`state.clone()`) to publish it. At 20k messages that is 6.0 ms and 10.9 ms (section 4), on the engine's
single task, for every command and event that changes anything. The compare alone also runs for inputs that change
nothing, such as every `get_thread` of the reader. `preload_around` (`engine/preload.rs:23`) also lists every thread
again on each `open_thread` and `select_threads`: 4.1 ms per open at 20k threads.

**F8 — Taps queue behind frame jobs.** Kotlin runs `event` and `frame` on one executor, `dail-ui` (`Host.kt:36`).
Every wake queues a frame job (`Host.kt:53`) and nothing coalesces them; a tap (`send`, `Host.kt:169`) queues behind
them. iOS does the same on its `dail-ui` queue (`Host.swift:20`, `Host.swift:106`), and posts every decoded screen to
the main queue (`Host.swift:129`), where Kotlin's `StateFlow` keeps only the newest. `blob()` and `background()` wait
on the same executor only to read `handle` (`Host.kt:160`, `Host.kt:94`), so inline pictures and attachment previews
wait for frame jobs too.

**F9 — A tap can be dropped (*not seen*).** The presenter gives every action a fresh ID in every frame (`Mobile::add`,
`mobile.rs:1106`) and keeps the actions of the last four frames (`KEPT_FRAMES`, `mobile.rs:128`). A tap on a button of
a frame that is four builds old by the time the tap is read does nothing (`act`, `mobile.rs:728`). Four wake jobs
queued before the tap on `dail-ui` (F8), which a sync burst produces, are enough: the tap is lost without a word. Fresh
IDs also make every frame differ from the last, links and fold toggles in the body included (`DocSpan.link`,
`DocBlock::Fold.toggle`, `frame.rs`), so Compose and SwiftUI can skip no row and no message card.

**F10 — A full frame every second.** `wants_tick` (`mobile.rs:715`) is true whenever an account exists, so Android
sends `tick` every second while visible (`MainActivity.kt:351`). Each tick rebuilds, serializes, decodes and redraws
the whole frame. With a message open the frame carries its whole body: 255 KB of JSON for a 228 KB message (section 4).
The body is one `Column` of all its blocks inside one lazy item (`ReaderScreen.kt:412`, `ReaderScreen.kt:450`), and
with F9's fresh IDs Compose cannot skip it. The cost is battery, garbage, and a dropped frame when a tick lands during a
fling (*not seen*). iOS has the `tick` event but never sends it (`UiEvent.swift:27`), so on an iPhone a send's
countdown, the snackbar's end and the mark-as-read timer advance only when another frame comes. The TUI ticks only
while a countdown or an age is on screen (`Tui::wants_tick`, ARCHITECTURE §7.4).

**F11 — The pull spinner turns on its own.** `List.refreshing` and `Reader.refreshing` are `!can_sync(state)`
(`mobile.rs:1762`, `mobile/reader.rs:498`, `app-front/src/status.rs:436`): true whenever any account has a sync step
pending, which every poll, IDLE wake, refresh on open and resync causes. The spinner of a gesture the user did not make
appears and disappears over the list.

**F12 — A refresh does more than the screen needs.** A pull on the list and `UiEvent::Online` submit `sync_now` for
every account (`mobile.rs:543`, `mobile.rs:549`): a full round of every mailbox, in F2's lane order, so the open
mailbox's new mail arrives when its turn comes. The reader's pull (MISC-57) submits `sync_now` for its account
(`mobile.rs:767`): a full round of that account, ahead of any body fetch the reload needs.

**F13 — A paired phone asks the server for every message it opens.** `RemoteSession::submit` (`link.rs:946`) sends every
query to the server while connected (`link.rs:952`), the reader's `get_thread {include_body}` included, even when the
mirror's store holds the body (the phone pre-loads 100, `phone_link`, `app-host/src/host.rs:666`). Each open costs a
round trip, the server's parse and the parsed document over the network. A mutation (an archive) waits for the
server's answer inside the bridge's loop (`link.rs:1033`), so a body request queued after it waits two round trips.

## 4. Measurements

A throwaway `#[ignore]` test in `crates/app-mobile/tests/it/list.rs` (its `large` helper: 20,002 threads of one message
each), run with `--release` on the desktop of this review: an Intel Core i3-4170 (2014). A phone's big cores are of a
similar class and its little cores several times slower. Nothing was measured on a phone (QA-3, FLOW-22).

| What | Result |
|---|---|
| `AppState::clone`, once per published change (F7) | 10.9 ms |
| `AppState == AppState`, once per input (F7) | 6.0 ms |
| `open_thread` dispatch, mostly `preload_around`'s listing (F7) | 4.1 ms |
| List frame: build and JSON | 0.11 ms, 20 KB |
| Reader frame with a 228 KB plain body: build and JSON | 1.6 ms, 255 KB, every second (F10) |

The presenter itself is cheap (`RowCache`, the windowed list). The costs are in the session's publication, in what
each frame carries and in how often frames are made.

## 5. Rules for a predictable, fast flow

1. **Every effect has a class,** chosen by the engine (so it is deterministic and in the replays): *interactive* (the
   user waits to see it: the shown bodies of the open message, the mailbox just opened, the active search, a send),
   *soon* (triage reaching the server, draft saves, pre-loads around the selection), *maintenance* (polls, full rounds,
   resyncs, the unread pre-load) and *bulk* (backfill, re-indexing, compaction, update downloads). A lane runs the
   highest class first and keeps the order within a class. Only read-only effects may pass others. Writes keep the
   lane's order, which deleting a draft after its save, the op queue and the modseq rule of ARCHITECTURE §5.2 step 3
   rely on.
2. **Promote, and drop what is no longer wanted.** Asking for what is already queued raises its class. Speculative work
   for rows the user has left is dropped before it starts.
3. **Bound the wait behind a running step.** Bulk work goes in small steps; interactive work gets a connection of its
   own.
4. **Report first, then finish.** A body is shown as soon as it is stored, and indexed after. It is parsed once, off
   the async workers, and only what shows. The result is kept by blob ID: blobs are content-addressed, so the key never
   goes stale.
5. **The UI thread draws only the newest state.** One frame job is pending at most, and events go before frame jobs.
   An action keeps its ID while it is on screen. Heavy content that does not change (a body) crosses once. A tick comes
   only when something on screen changes with the clock, and at that moment.
6. **Motion only answers the user.** A spinner shows for the user's own pull, until what is on screen is fresh;
   background sync shows only in the subtitle. *Loading…* waits about 300 ms (most opens finish sooner), then stays at
   least about 400 ms, so it does not flicker. The card keeps its place while the body loads, and says what is
   happening: loading, waiting for the connection, or failed and how to retry.
7. **Refresh what is on screen first.** A pull on the list fetches the open mailbox first and the rest after. A pull on
   the reader fetches its bodies and its mailbox. A network that comes back acts like a pull.
8. **Budgets are tests,** as QA-2's frame budgets are: lane order, promotion, no lost tap, frame size, the cost of a
   publication. Debug builds trace the time from a tap to its body, and QA-3 gives the device numbers before and after.

## 6. Tasks

Replay snapshots pin effects (`crates/app-core/tests/it/snapshots/it__replay__*.snap`), so FLOW-3, FLOW-9 and FLOW-17
change them on purpose. Each task updates the ARCHITECTURE sections it names.

### Stage A — the user's action first

- **FLOW-1 (S) [sync].** A lane runs the user's body fetches first: `LaneQueue` gets a first tier for
  `FetchBody {background: false}`. Only `FetchBody` moves. It is read-only (`BODY.PEEK[]`, UIDVALIDITY checked) and its
  result merges the same in any order; every other effect keeps the lane's order (rule 1). A unit test beside
  `background_fetches_wait_behind_every_other_effect_in_order`. ARCHITECTURE §5.1 (*Effect execution*), §5.2 step 4.
- **FLOW-2 (S) [core][sync].** A pre-load the user opens is promoted (F1). The engine emits a foreground `FetchBody` for
  a body the user wants (`open_thread`, `expand_messages`) even while it is in flight. The lane keeps one `FetchBody`
  per message, in the higher tier: it drops a queued duplicate, and a duplicate of the fetch that runs, whose
  `BodyFetched` answers both. A dropped effect still sends an empty result to `done`, or the loop's `in_flight` count
  and `flush()` go wrong (`session.rs:493`). This needs no new state field. Check that a second `BodyFetched` for a
  message is harmless (the blob is the same). A replay fixture: the INBOX pre-load, then `open_thread` of the newest
  unread message emits a foreground `FetchBody`.
- **FLOW-3 (S) [core].** An open fetches what shows first (F3). `open_thread` emits the fetches of the expanded messages
  first, newest first, in the foreground, and those of the collapsed read messages as background pre-loads.
  `expand_messages` emits a foreground fetch for a message it expands that has no body (FLOW-2 promotes one in flight).
  A replay fixture with a five-message thread.
- **FLOW-4 (S) [sync].** The engine loop takes inputs before effect results (F6): `biased;` in `EngineLoop::run`'s
  `select!`, in the order stop, inputs, effect results, timers. A fairness bound (one queued result after at most 8
  inputs in a row) keeps a burst of agent commands from starving the effects. A session test: a command submitted
  while results are queued is dispatched before them (the audit log records the order). ARCHITECTURE §5.1.
- **FLOW-5 (S) [kt][ios].** One pending frame job (F8). `Listener.wake` (Kotlin) and `wake()` (Swift) queue a frame job
  only when none is queued: an atomic flag that the job clears when it starts, so a later wake queues the next one. iOS
  posts only the newest screen to the main queue. `blob`, `background` and `import` read the handle from a volatile
  field instead of waiting on `dail-ui`. A JVM test over the frame pump with a fake frame source, and the same in
  `HostTests`. ARCHITECTURE §7.5, §7.6.
- **FLOW-6 (S) [mobile].** An action keeps its ID while it stays on screen (F9). `Mobile::add` gives an action that a
  kept frame already has (the same `Act`) that frame's ID. New actions get new IDs, and an ID is still never given to
  another action. `Act` has no `Hash` today, so the lookup needs an index of its own, not a scan per action. A tap on a
  frame some builds old then works, and frames over an unchanged state are equal but for `revision`, so the apps can
  skip what did not change (FLOW-15). Presenter tests: ten frames between a frame and a tap on its row, and the tap
  opens the thread; two frames over one state are equal but for `revision`. ARCHITECTURE §7.5 (*Frames*).
- **FLOW-7 (S) [mobile][kt][ios].** Ticks only when the screen changes with the clock (F10). The frame's
  `wants_tick: bool` becomes `next_tick_ms`: the milliseconds until the next change, or none. Each cause `wants_tick`
  lists today gets its due time: a send's countdown, the snackbar's end, the undo window, the mark-as-read timer, and
  ages (*synced 2m ago*, the list's dates) at their next minute. Kotlin waits that long, re-armed by each frame, and so
  does Swift, which today never ticks. A quiet inbox then makes no frame between minutes, and an open message none
  after it is marked read. A frame contract change (`ContractTest`, `ContractTests`, the schema snapshot). Presenter
  tests per cause. ARCHITECTURE §7.5 (*Frames*), §7.6.
- **FLOW-8 (S) [mobile].** The pull spinner answers the user's pull only (F11). `refreshing` is set by `refresh` and by
  the reader's reload, and cleared when what the screen shows is fresh (the open mailbox's fetch or the thread's body
  fetches ended, with or without success) or after 15 s. Background sync shows only in the top bar's subtitle. No new
  control. Presenter tests: a poll's pending step does not turn the spinner; a pull turns it until the open mailbox's
  `EnvelopesFetched`. ARCHITECTURE §7.5.
- **FLOW-9 (M) [core][mobile].** Refresh what is on screen first (F12). `sync_now` emits the fetch of the open mailbox
  (`view.mailbox`; the inboxes for the unified inbox) before the round's listing, and the round skips its own fetch of
  it while `status.fetching` holds it. The reader's reload (MISC-57) submits `open_thread` for the thread (missing and
  failed bodies fetched again, in the foreground) and `sync_now` for its account. `UiEvent::Online` acts like a pull.
  No new control. A replay fixture pins the order. ARCHITECTURE §5.2 (*Periodic sync*), §7.5.

### Stage B — less work on the way

- **FLOW-10 (M) [sync][io].** Report the body before indexing it (F4). `FetchBody` writes the blob, parses it once for
  `has_attachments` and `snippet` (twice today), reports `BodyFetched`, and then hands the body to the full-text index:
  a queue that the index's own thread drains, reusing the parsed text (`FullText::add` parses a third time today).
  `index_missing` already indexes, at the next start, a body a crash left out. A test: with the index blocked,
  `BodyFetched` still arrives. ARCHITECTURE §5.2 steps 4 and 10.
- **FLOW-11 (M) [sync][front][host].** The reader's bodies cost the user nothing (F5). `attach_bodies` parses on a
  blocking thread. The session keeps parsed bodies by blob ID and `rich` (bounded, a few MB), so a later request for
  the same thread parses nothing again. The bridge runs the reader's body requests (`Purpose::Bodies`) on a queue of
  their own, so a tap never waits for a parse, and on a paired phone a body request never waits for a mutation's round
  trip. A body request is a query: it reads the state as the engine has it when it takes the request. Tests: a slow
  parse does not delay the reply to a later command; a thread whose bodies arrive one by one parses each body once.
  ARCHITECTURE §5.1 (`app_sync::bodies`), §7.5.
- **FLOW-12 (S) [sync].** Fewer round trips per body (F4). The cached IMAP session records when it was last used and
  which mailbox it has selected. `FetchBody` skips the `NOOP` when the session was used within 30 s, and the `EXAMINE`
  when its mailbox is selected with the same UIDVALIDITY. Only `FetchBody` skips them: its empty answer is an error,
  which `with_session` already retries on a fresh session, so a dead connection cannot pass for an empty mailbox (the
  reason for the `NOOP`). A scripted-server test: two bodies of one mailbox in a row send one `EXAMINE` and no `NOOP`.
  ARCHITECTURE §5.1.
- **FLOW-13 (S) [core][sync].** Bound how long one step holds a lane (F2). Backfill batches of 50 instead of 200
  (`BACKFILL_BATCH`): about 50 KB of headers, under a second on a slow mobile link. The first fetch of a large mailbox
  (500 envelopes) goes in batches only if FLOW-22 shows it holding the lane. Until FLOW-18, this bounds how long an
  open can wait behind a step that runs. ARCHITECTURE §5.2 step 12.
- **FLOW-14 (M) [sync].** A paired phone opens what it holds without the server (F13). `RemoteSession::submit` answers
  `get_thread` and `get_message` with `include_body` from the mirror when every body they return is `fetched` there
  (`RemoteBackend::get_blob` reads the local store first, then the server's blob). It asks the server only for a thread
  with a missing body, which the server then downloads. A test in `app-testkit`: a pre-loaded body opens with no
  request to the server. ARCHITECTURE §5.6; ADR 0017's routing gets the exception.
- **FLOW-15 (M) [mobile][kt][ios].** Bodies cross once (F10). The reader's frame carries an expanded body's blocks only
  when they change, keyed by blob and fold state; the apps keep them by key, so a frame without a change stays small.
  Kotlin draws the body's top-level blocks as lazy items and marks the frame types `@Immutable`, so unchanged rows and
  blocks skip recomposition (needs FLOW-6's stable IDs); SwiftUI does the same with `Equatable` views. A frame contract
  change. ARCHITECTURE §7.5, §7.6.
- **FLOW-16 (S) [front][mobile][kt][ios].** The open message while its body loads (rule 6). The card keeps its place (a
  placeholder of fixed height under the header). It shows nothing for the first 300 ms, then *Loading…* for at least
  400 ms (FLOW-7's `next_tick_ms` gives those moments). It says *Waiting for the connection* while the account is
  offline or its last sync step could not connect (`app_front::status`), and a failure says that a pull down tries
  again (MISC-57). New text in the 7 languages. No new control. ARCHITECTURE §7.5.

### Stage C — architecture

- **FLOW-17 (M) [docs][core][sync].** An ADR and its first step: effect classes (rule 1). Every `Effect` gets a class
  that the engine chooses from what caused it, and FLOW-1's tiers become the general scheduler. The ADR decides which
  effects may pass others (read-only ones: bodies, the fetch of a mailbox just opened, searches) and which keep their
  order (writes, and a resync with the fetch before it: the modseq rule). It also decides ageing, so that bulk work is
  never starved, and the dropping of pre-loads the user has moved away from, before they start. The class replaces
  `FetchBody.background` (check `dail schema` and the snapshots before changing the field). ARCHITECTURE §5.1, §5.2.
- **FLOW-18 (M) [sync][core].** A connection for the user (rule 3). An account's interactive effects run on an IMAP
  connection of their own, opened on first use and closed after 5 idle minutes, beside the shared one and the IDLE
  watch, so a step that runs never delays an open. The most connections a server allows becomes preset data
  (`ProviderPreset`). Gmail documents 15 per account; check it, and Hostinger's, before relying on them. A
  scripted-server test: an open during a running backfill batch is answered before the batch ends. ARCHITECTURE §5.1,
  §5.3.
- **FLOW-19 (L) [docs][core][sync].** An ADR and its change: a state published without a copy (F7). The engine knows
  whether an input changed anything (a content revision that every mutation bumps, checked against the full compare in
  debug builds and tests), and the published state shares what did not change (collections or entries behind `Arc`
  with copy-on-write). `app-core`'s dependency list allows no persistent-collection crate and serde needs its `rc`
  feature, hence the ADR. Golden profiles (STORE-6) must open intact. A scale test in `app-core` at 20k messages
  (`--release --ignored`). ARCHITECTURE §4, §5.1.
- **FLOW-20 (S) [core].** The engine's listing kept between navigations (F7). `preload_around` lists every thread on
  each `open_thread` and `select_threads`; keep the rows until an input changes what they depend on (the cache, the
  open mailbox, the search, the filter). A scale test. ARCHITECTURE §5.2 step 4.

### Stage D — proof

- **FLOW-21 (S) [sync][core][mobile].** Budgets as tests, as QA-2's are: lane order and promotion (FLOW-1, FLOW-2), no
  tap lost while ten frames are built (FLOW-6), no tick from a quiet screen (FLOW-7), the frame of an unchanged open
  message under 30 KB (FLOW-15), and `publish` and `open_thread` under a budget at 20k messages (`--release
  --ignored`; FLOW-19, FLOW-20). Debug builds log a `time_to_body` trace: from the tap's `open_thread` to the first
  frame that shows the body, with the steps it waited for (lane, fetch, parse).
- **FLOW-22 [user].** The device check, with QA-3, before stage A and after stage B. On 4G with `ai@darii.net`: open the
  newest unread message during a full round (the body within about a second), scroll the list while it syncs (no
  placeholder rows, no lost tap), and read a long newsletter for a minute (no ticks, no dropped frames). The numbers go
  into ARCHITECTURE §7.5 with QA-3's.

### Later

- **FLOW-23 (L) [sync][io][core].** Text before attachments: `BODYSTRUCTURE` first, then the text parts, and the
  attachments when they are opened or saved. The blob is the raw RFC 822 message today, so this needs an ADR. It pays
  off for large messages on slow links.

## 7. Suggested order

1. **Baseline:** FLOW-22's first run, with QA-3.
2. **Stage A, before STORE-24's closed test:** FLOW-1 to FLOW-4 (the open), FLOW-5 and FLOW-6 (the tap), FLOW-7 to
   FLOW-9 (what moves on its own). Testers would otherwise report the lag, the lost taps and the restless spinner.
3. **Stage B:** FLOW-10 to FLOW-16, in order.
4. **Stage C:** FLOW-17 to FLOW-20, each ADR accepted before its code.
5. **Proof:** FLOW-21 as stage A lands (each item adds its own test; FLOW-21 adds the budgets and the trace), and
   FLOW-22's second run after stage B.

## 8. What this review did not establish

- **Nothing ran on a device.** F9 (lost taps) and F10's dropped frames are read from the code. The cost on a phone is
  an estimate from desktop numbers.
- **How long each step holds a lane on a mobile link.** FLOW-13 and FLOW-22 measure it.
- **IMAP connection limits.** Gmail's 15 is from prior knowledge, and Hostinger's is unknown (FLOW-18).
- **iOS views.** The host's queue and the tick were read; the SwiftUI views were not checked for eager layout of long
  bodies.
- **The desktop and the TUI.** They share the session, the lanes and `app_front::body`, so stages A and B speed them up
  too. Their own frame paths were not reviewed (egui coalesces repaints; the TUI coalesces redraws).
