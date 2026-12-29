# dail — Roadmap

Each checkbox is roughly one agent-sized change. A box is ticked only when all gates in `AGENTS.md §6` are green.
An item that adds a control names where it appears on each front end (GUI, TUI, touch) or cites the reach table (`app_front::reach`, PAR-2).
Command names refer to the catalogue in [`ARCHITECTURE.md §8`](ARCHITECTURE.md#8-initial-command-catalogue-mvp).

Legend: **[core]** app-core · **[io]** app-io · **[sync]** app-sync · **[mcp]** · **[cli]** · **[gui]** · **[tk]** app-testkit · **[front]** app-front · **[tui]** app-tui
· **[mobile]** app-mobile · **[android]** app-android · **[kt]** the Kotlin app (`android/`) · **[ios]** the SwiftUI app (`ios/`)
· **[host]** app-host · **[tls]** app-tls · **[xtask]** · **[ci]** the workflows · **[packaging]** `packaging/` · **[docs]** · **[user]** a step only the user can do

---

## Wave 1 — MVP: "a daily-drivable client for Hostinger + Gmail, fully agent-controllable"

**Exit criteria**
- One Hostinger and one Gmail (App Password) account work side by side.
- Sync, read, triage, compose/send and search all work offline-tolerant.
- Every catalogue command works via GUI/palette, `dail exec`, `dail batch` and MCP. The parity test is green.
- An agent attached via `dail mcp` to a running GUI can triage the inbox and draft replies. Sending needs user approval.
- A replay log from a real session reproduces the same state offline.

### M0 — Foundation
- [x] Scaffold all crates (`[lints] workspace = true`, workspace deps), `xtask verify` running the gates from AGENTS.md §6
- [x] [core] typed IDs, `Ctx`, `Origin`, `AppState` skeleton, `Engine::{dispatch, ingest}`, `Outcome`, `CommandReceipt`, `CoreError`
- [x] [core] `CommandKind`, `CommandSpec`, `Command::specs()` (exhaustive), history stack with `undo`/`redo`
- [x] [core] JSONL replay format + replay test harness; first fixture
- [x] [tk] `MemoryBackend` (fake IMAP/SMTP), `MemoryStore`, fixture loader
- [x] [sync] `Session` single-writer loop, `Backend` trait, effect executor skeleton, virtual clock for tests
- [x] [cli] `dail exec`, `dail batch` (file/stdin, `--keep-going`, `--backend memory`), `dail schema`; `tests/smoke/basic.jsonl`
- [x] [mcp] stdio server; tools generated from registry with kind annotations; registry ⇔ MCP ⇔ CLI parity test
- [x] CI-ready: `cargo deny check` passes with `deny.toml`

### M1 — Accounts
- [x] [core] `Account`, `ProviderPreset {hostinger, gmail, custom}`, `add_account` / `update_account` / `remove_account` (Destructive) / `test_account`
- [x] [io] `config.toml` read/write (no secrets), profile dirs via `directories`
- [x] [sync] keyring `StoreSecret` / `DeleteSecret`; `VerifyAccount` (IMAP LOGIN + SMTP AUTH, TLS via rustls; crypto from app-tls since ADR 0003)
- [x] [cli] alias `dail account add --preset gmail --email …` (password from prompt or `--password-stdin`, never argv)
- [x] Live test (ignored): verify Hostinger + Gmail with `DAIL_IT_*` creds

### M2 — Sync (read path)
- [x] [sync] `ListMailboxes` with SPECIAL-USE + preset mapping + name heuristics → `MailboxesListed`
- [x] [sync] `FetchEnvelopes` (initial window N, incremental by `uid_next`, UIDVALIDITY reset) → `EnvelopesFetched`
- [x] [io] `RedbStore` (tables, schema_version, migrations), content-addressed blobs; `PersistState` effect
- [x] [core] threading (Message-ID / In-Reply-To / References, subject fallback) — pure + tests
- [x] [core] `sync_now`, `list_mailboxes`, `list_threads`; poll `Tick` scheduling; `SyncStatus` in state
- [x] [sync] flag resync for the cached window; lazy `FetchBody` + top-20 unread prefetch
- [x] [io] MIME: text/plain + text/html → text (`html2text`), attachments list, charsets; `.eml` corpus snapshot tests

### M3 — Read & triage
- [x] [core] View: `open_mailbox`, `select_threads`, `open_thread`, `close_thread`; Query: `get_thread`, `get_message`
- [x] [core] `mark_read`/`mark_unread`, `star`/`unstar` with inverse + `PendingOp`
- [x] [core] `archive_threads`, `trash_threads`, `move_threads` (preset-aware: Gmail All Mail, Hostinger Archive auto-create)
- [x] [sync] `RunRemoteOp`: UID STORE / UID MOVE (COPY+EXPUNGE fallback), retries with back-off, reconcile on success/failure
- [x] [core] undo cancels a still-pending op instead of issuing a compensating op; proptest undo round trip over random op sequences
- [x] [core] `list_pending_ops`, `retry_pending_ops`, `discard_pending_op`; failures visible in state
- [x] Offline test: triage with the backend down → ops queue → backend up → server state matches

### M4 — Compose & send
- [x] [core] `Draft`; `create_draft`, `reply`, `reply_all`, `forward` (quoting, `In-Reply-To`/`References`, Re:/Fwd:), `update_draft`, `discard_draft`
- [x] [core] `attach_file` / `remove_attachment` (path recorded, read by runtime); size limit check
- [x] [io] `mail-builder` rendering of drafts (plain text, attachments, Message-ID from Ctx)
- [x] [sync] Drafts: local-first, `SaveDraft` (APPEND, replacing older copies) to Drafts on idle/close
- [x] [core] `send_draft` (Outbound, `send_at = now + undo_send_ms`), `cancel_send`; tick-driven dispatch → `SmtpSend`
- [x] [sync] SMTP send; APPEND to Sent unless the preset says the server saves it (Gmail); `SendFailed` → draft restored with error
- [x] Virtual-clock tests: undo inside the window cancels; after the window it's irreversible

### M5 — Search
- [x] [core] query language parser (`from: to: subject: is: has:attachment in: before: after: "…" -x`) + tests
- [x] [core] `search` over the cached envelopes (Query), `set_search`/`clear_search` (View)
- [x] [sync] server fallback: IMAP `UID SEARCH` translation; Gmail `X-GM-RAW` passthrough; merge results into cache

### M6 — GUI
- [x] [gui] app shell: `Session` on a background tokio runtime, frame command queue, `request_repaint` on `StateChanged`
- [x] [gui] three-pane layout (collapsible sidebar, virtualized thread list, reader), light/dark, one accent colour
- [x] [gui] command palette (Ctrl+K): nucleo fuzzy over available specs + mailboxes + recent threads; second-step arg pickers
- [x] [gui] keymap from `CommandSpec.default_keys` (`j/k e # s u r a f c / z g i`), shortcut hints in palette
- [x] [gui] composer (chips, attachments via `rfd`, send with undo toast)
- [x] [gui] account wizard (preset picker → email → password → test → sync)
- [x] [gui] status bar: sync state, pending ops, errors, undo toast
- [x] [gui] reader: text rendering of HTML, link targets shown, "open original" in browser
- [x] [core] View/App commands `open_composer`, `focus_pane` (`open_palette`, `close_palette`, `set_setting` landed in M0)

### M7 — Agent surface
- [x] [sync] single-instance lock + IPC listener (Unix socket / named pipe); `exec`/`batch`/`mcp` auto-attach
- [x] [mcp] resources (`dail://mailboxes`, `dail://mailbox/{id}/threads`, `dail://thread/{id}`, `dail://state/view`)
- [x] [mcp] `untrusted_content` envelopes everywhere; server instructions on prompt injection and approvals
- [x] [core] `ApprovalRequest` for `Outbound` from `Origin::Mcp`; `approve_request`/`reject_request` (GUI/CLI origin only); `--allow-send`
- [x] [gui] approvals tray (approve / edit / reject)
- [x] Audit: replay log with origin, redacted bodies/secrets; `dail replay <log>` command
- [x] E2E script: agent triages inbox and drafts a reply via MCP against the memory backend (CI)

---

## Wave 1.5 — TUI: "mail from a phone or an iPad over SSH"

A terminal front-end, `dail tui`, for reading, triaging and answering mail from a mobile SSH client (Termius, Blink),
and for testing: under `tmux` an agent can type into it (`send-keys`) and read the screen (`capture-pane -p`), which
the GUI does not allow without desktop automation. Same engine, registry, keymap and palette flows as the GUI; one pane
at a time on a phone, the GUI's three panes on a wide terminal. Every item updates `ARCHITECTURE.md` in the same change
(a new §7.4 TUI, and §3, §5.4, §9, §11 and §12 where it touches them).

**Exit criteria**
- On a phone in portrait (40 columns, 12 rows and up), on an iPad and in an 80×24 terminal, `dail tui` reads mail,
  triages (archive, trash, move, star, read/unread, undo/redo), searches, composes, replies, forwards, sends with the
  undo window, and approves or rejects an agent's send request.
- It attaches to the profile's running owner (the GUI or `dail mcp`), so an agent's changes show up live. With no owner
  it opens the profile itself and lets `dail exec` and `dail mcp` attach to it.
- Every registry command can be reached by a default key that a plain terminal delivers or through the palette, with
  the GUI palette's exceptions (parity test).
- Email content cannot send control sequences to the terminal (test). The TUI never opens a browser or a file dialog:
  over SSH they would open on the host.
- It works inside tmux and mosh. Quitting or a dropped connection saves the drafts; a send still inside its undo window
  is cancelled visibly, never silently.
- The GUI and the TUI share the palette flows, the keymap and the session bridge. All gates are green, and the TUI
  tests run headless (no TTY in CI).

**Decisions** (recorded in ADR 0004, the first item of T0)
- **Crates.** `app-tui` (← app-core, app-sync, app-front) uses `ratatui` 0.30, its `ratatui::crossterm` re-export
  (crossterm 0.29, so the two never drift) and `ratatui-textarea` 0.9: all MIT, MSRV ≤ 1.88. A new `app-front`
  (← app-core only: no toolkit, no tokio) takes the toolkit-free half of app-gui — palette flows, fuzzy ranking,
  keymap, formatting, status and approval projections — so that neither front-end re-derives the other's rules. The
  TUI never links egui; app-gui and app-tui do not depend on each other.
- **Session.** Attach first, like `dail mcp` (ARCHITECTURE §5.4); else own the profile and listen on its socket.
  Attached front-ends share one `ViewState`: what the phone opens, the desktop shows, and the other way round.
- **Origin.** A new user origin `tui`. It may approve agent sends, and an IPC client may claim it, like `cli`.
- **Layout** is a function of `ViewState` and the terminal size. A resize never dispatches a command: the view is
  shared with the GUI and with agents.
- **Keys.** One keymap, from `CommandSpec.default_keys`. Assume a plain xterm-like terminal: Ctrl+Enter arrives as
  Enter and Ctrl+Shift+letter as Ctrl+letter, F-keys and Esc may be missing (iPad keyboards), Ctrl+B and Ctrl+A belong
  to tmux and screen, and there is no clipboard escape (OSC 52) and no kitty keyboard protocol. TUI-local keys only
  scroll, show help (`?`), stand in for Escape (`q`, Backspace) or quit.
- **Terminal hygiene.** Email text is sanitized before it is drawn; no OSC 8 links, no window title. The terminal's own
  colours (default foreground and background, bold, dim, reverse; `NO_COLOR` respected) and single-width glyphs only,
  so that light and dark terminal themes both work. In TUI mode `tracing` writes to a file in the profile's `logs/`,
  because stderr is the screen.
- **Tests.** ratatui's `TestBackend` with a real `Engine`, like `app-gui/tests`; `insta` snapshots of the buffer at
  40×20, 80×24 and 120×40; the clock injected. Look at it under tmux:
  `tmux new -d -s t -x 50 -y 20 'cargo run -p app-tui --example tui-demo'`, then `tmux send-keys -t t j Enter` and
  `tmux capture-pane -p -t t`.

**Out of scope** (Wave 2, for both front-ends): multi-select, collapsed quotes and signatures, HTML rendering.

**Known limitations**
- A profile opened from a plain SSH login often cannot reach the OS keyring (no D-Bus session, or a locked keyring), so
  it cannot log in; the status line shows the keyring error. Attach to a GUI that runs in the desktop session, or start
  the TUI inside tmux from the desktop session and `tmux attach` over SSH.
- The TUI still shows plain text as the sender wrapped it, and HTML at 100 columns (`app_io::mime::TEXT_WIDTH`); the
  GUI and the phone reflow paragraphs since MISC-28a. The TUI's reflow and markers are MISC-28b.
- An attached TUI reads the whole state snapshot again after each change. That is fine for a few thousand messages;
  deltas come later.

### T0 — Groundwork (no TUI yet; the GUI works as before and its tests stay green)
- [x] ADR 0004 (the decisions above); `app-front` and `app-tui` in ARCHITECTURE §3 and in the dependency rules of AGENTS.md §2
- [x] [front] Scaffold `app-front` and move the toolkit-free helpers out of app-gui: `format`, `reader::links`, the body tracking (`Bodies`, working on receipts), `statusbar::{problems, sync_text}`, `approvals::cards`, `composer::parse_addr`, `sidebar::mailbox_name`, receipt → notice text and undo label
- [x] [front] Palette logic: `flow`/`Ask`/`Choice`/`AskKind`, `targets`, `current_account` and the nucleo ranking of commands, mailboxes and recent threads; the flow walk of the palette parity test moves with it
- [x] [front] Keymap: a toolkit-neutral `Chord` (modifiers + named key or character), `bindings()`, `resolve()` and the sequence state (`g i` within 1.5 s, the time passed in); app-gui maps egui events onto it (`tests/it/keys.rs` stays green)
- [x] [core] `Origin::Tui`, a user origin (`is_user`: it may approve agent sends); [sync] IPC clients may claim `tui` (still not `gui` or `runtime`); tests in `app-core/tests/it/agents.rs` and `app-sync/tests/it/ipc.rs`
- [x] [sync] IPC `watch`: on a connection of its own the owner sends a `changed` notification after state changes (coalesced); `Connection::subscribe()` gives local and attached front-ends the same `watch::Receiver<Arc<AppState>>` (attached: `state` is read again after a notification, one read at a time)
- [x] [sync] Move `Bridge` from app-gui to app-sync: it runs over a `Connection`, submits with the front-end's origin, wakes the front-end through a callback, tags each result for it, and shuts the session down only if it owns it; opening the browser stays in app-gui (`tests/it/bridge.rs` stays green)

### T1 — Terminal shell
- [x] [tui] Scaffold `app-tui`: `Tui`, a projection like `Shell` (`draw(frame, &state)`, `input(event, &state) -> Vec<Request>`, the clock injected); test support (`TestBackend`, a real `Engine`, `insta` buffer snapshots); `examples/tui-demo.rs` like the GUI's (memory backend, `basic` fixture, account synced; `open`, `compose`, `agent`)
- [x] [tui] Terminal lifecycle: raw mode, alternate screen and bracketed paste, restored on quit, on error and on panic; one input queue for keys, resizes, pastes, bridge wake-ups and a 1 s tick while a countdown or an age is shown; redraws coalesced; a dead terminal, SIGHUP or SIGTERM (console close on Windows) shuts the session down cleanly (drafts saved)
- [x] [cli] `dail tui` (the global flags apply): attaches to the profile's owner, or owns the profile and listens; an attached TUI whose owner goes away says so and exits; without accounts it shows the `dail account add` line to run in another shell (the account then appears live); plain `dail` starts the TUI on Linux when neither `DISPLAY` nor `WAYLAND_DISPLAY` is set and it runs in a terminal; `tracing` goes to a log file

### T2 — Read
- [x] [tui] Adaptive layout: ≥ 120 columns sidebar, list and reader (or composer); 80–119 list and reader, the mailboxes in the list's place while the sidebar has the focus; < 80 one pane: the mailboxes while the sidebar has the focus, else the composer, else the open thread, else the list. Below 40×12 a "terminal too small" notice. One header line and one status line; borders only from 80 columns. Snapshots at the three test sizes
- [x] [tui] Mailboxes (`listing::mailboxes`: accounts, roles, unread counts) and the thread list (`listing::visible_threads` and `ThreadSummary`: unread `●`, starred `★`, attachment, sender, subject, date); the cursor is `view.selected`, as in the GUI, and the list scrolls to keep it visible
- [x] [tui] Reader: bodies through the shared body tracking (`get_thread {include_body: true}`), a header per message (from, to, cc, date), the text, the attachments and *Links (N)* with their full targets; Space/PageDown and `b`/PageUp scroll, and ↑/↓ too when the reader is the only pane or has the focus (`j`/`k` still move between threads); no browser and no "open original"
- [x] [tui] Untrusted text: every widget draws email text through one sanitizer (C0 and C1 controls, ESC, DEL and bidi overrides replaced, tabs expanded). Test: a fixture whose subject, names and body carry `ESC ]52;…`, `ESC [2J`, `\r` and U+202E leaves none of them in the buffer of the list, the reader, the palette or the approvals

### T3 — Act
- [x] [core] Registry keys that a plain terminal delivers, next to the existing ones (the GUI gets them too): `send_draft` `Ctrl+S` (for Ctrl+Enter), `redo` `Shift+Z` (for Ctrl+Shift+Z), `open_palette` `:` (for Ctrl+Shift+P), `toggle_sidebar` `[` (for Ctrl+B), `sync_now` `Ctrl+R` (for F5). A TUI test checks that every command with default keys has one that a plain terminal delivers
- [x] [tui] Keys through the app-front keymap (`j k Enter o e # s u v z / Tab Escape c r a f`, the `g` sequences, arguments from the view, a missing argument opens the palette at that step); TUI-local keys only as above: `?`, scrolling, `q`/Backspace as Escape outside text fields, `q` on the top level and Ctrl+C to quit. A paste outside a text field is dropped, never run as keys
- [x] [tui] Palette overlay (`Ctrl+K`, `:`): fuzzy over the commands (with their keys), the mailboxes, recent threads and "Search mail for …"; second-step pickers from the app-front flows; query results in a scrollable read-only view marked as untrusted data; the parity walk covers the TUI palette
- [x] [tui] Status line: `syncing…` / `synced 2m ago`, pending and failed ops (retry from the palette), store, keyring, login and sync errors, the last undoable action with `z`, *Sending in N s*; rejections and runtime failures show there for a few seconds, like the GUI's toasts. `?` lists every registry binding and the TUI-local keys
- [x] [tui] Agent send requests: a banner while `state.approvals` is not empty; the requests view shows each request in full (account, every recipient, the first lines of the text, every attachment with its full path and its size or state); approve (after a confirmation), edit (opens the composer) or reject

### T4 — Compose & send
- [x] [tui] Composer for `c`/`r`/`a`/`f` and `open_composer`: To/Cc/Bcc (`parse_addr`; invalid text stays in the field), Subject, the body in `ratatui-textarea` and the quote read-only below it; typing goes back as one `update_draft` per pause, field change or key command, like the GUI; an agent's edit reloads the fields unless there is unsaved typing. The registry's Ctrl chords win over the editor's own shortcuts, as in the GUI
- [x] [tui] `$VISUAL`/`$EDITOR` for the body (a key in the composer's footer): the TUI leaves the alternate screen and stops reading input while the editor runs; the text goes through a private temporary file (0700 directory, 0600 file, removed afterwards) and comes back as one `update_draft`; without an editor a notice says so
- [x] [tui] Send (`Ctrl+S` or the palette) with the undo window (*Sending in N s*, `z` cancels); `attach_file` from a typed absolute path of a file on the host (`~/` expanded; no file dialog), attachment chips with checking, size or error; quitting a TUI that owns the session while a send is scheduled asks first, because closing inside the undo window cancels the send (ARCHITECTURE §4.4)

### T5 — On the device
- [x] [tui] Attached end-to-end, like `app-gui/tests/it/bridge.rs`: a `Tui` over an IPC client of a running session shows an agent's archive without polling, and its `approve_request` goes through with origin `tui`
- [ ] Device check with Termius on an iPhone and an iPad (Blink if at hand), against the demo and a live profile: portrait, landscape and rotation, the rows left with the on-screen keyboard up, Esc, Ctrl and arrows from the extra-keys bar, paste, tmux and mosh, a dropped connection. What works and what does not goes into ARCHITECTURE §7.4; adjust the breakpoints and keys

### Stretch
- [x] [tui] Mouse and touch: the wheel (a swipe) scrolls, a tap selects or opens; a key turns mouse capture off, so that the terminal's own selection can copy a link
- [x] [tui] Account setup: preset → address (servers for custom) → masked password (straight into `add_account` as a `Secret`, the buffer cleared) → `test_account` → `sync_now`. Until then `dail account add` in a shell does it

---

## Wave 2 — Polish: "pleasant, fast, robust"

**Reading & rendering**
- [x] HTML subset renderer in egui (paragraphs, headings, lists, blockquotes, links, tables-lite)
- [x] Inline images opt-in per sender: `cid:` parts of the message drawn in place once the user allows the sender
  (`show_images_from` / `hide_images_from`); remote images stay off
- [x] Conversation view: collapsed quoted text, per-message expand, signature folding
- [x] Attachments: save / save-all to a folder (`save_attachments`, user only: agents don't write files), never
  overwriting a file
- [x] Attachments: preview images and text in the reader; PDFs open in the browser's viewer (a private temporary
  copy). Other types are saved, not opened: there is no "open with" for attacker files
- [x] Attachments: drag files into the composer to attach them
- [ ] Attachments: drag out of the reader — blocked: eframe 0.38 / winit 0.30 cannot start an OS drag; revisit when egui can

**Sync & performance**
- [x] IMAP IDLE push for INBOX (+ fallback polling)
- [x] CONDSTORE fast resync: only the flags changed since the last resync (`CHANGEDSINCE`), expunges from a UID search
- [x] QRESYNC: VANISHED instead of the UID search. `ENABLE QRESYNC` runs on the shared connection when it opens (no third
  connection: the expunge responses it turns into VANISHED are never read); VANISHED comes from async-imap's bounded
  unsolicited queue, drained after the SELECT, and an overflowed queue falls back to the search. A resync keeps its
  mod-sequence only if it covered every cached message (the fix also closes a stale-flags race of CONDSTORE)
- [x] Full mailbox backfill in background with progress; configurable window per mailbox
- [x] 100k-message mailboxes: scale measurements (`app-core` and `app-gui` `scale` tests, `--release --ignored`); the
  fetch merge was quadratic (change lists, placeholder lookup): a 50k first fetch went from 13 s to 0.2 s
- [x] Incremental threading: the engine keeps each account's `Threader` between merges (a backfill batch at 100k cached
  messages went from ~66 ms to ~8 ms, an incremental fetch from 91 ms to 15 ms)
- [x] List projection kept between state changes (`AppState.revision`): a GUI frame with 100k threads went from ~46 ms
  to ~0.5 ms (the rows and the header's unread count were recomputed every pass)
- [x] Store compaction: redb `compact()` and garbage collection of blobs no message refers to (`compact_store`)
- [x] Full-text search index (`tantivy`, native only) over downloaded bodies (ADR 0005)
- [x] Search ranking + highlighting: `search {order: relevance}` in score order; the search words marked in the list and the reader
- [x] Per-account effect workers (one slow or unreachable server no longer delays the other accounts), store writes kept in order

**Productivity**
- [x] Multi-select + bulk ops (shift/ctrl click, `x` select, select-all-matching)
- [x] Contacts harvested from mail → recipient autocomplete (`list_contacts`; the GUI composer suggests them)
- [x] TUI: recipient completion from `list_contacts` (Tab in a recipient field)
- [x] Identities/aliases per account, signatures, default From per mailbox
- [x] Unified inbox across accounts; per-account colour tag
- [x] Palette: recents/frecency, arg flows for all commands, inline help from doc comments
- [x] Configurable keymap (`config.toml` + `set_keybinding` command), vim/Gmail presets

**UX & platform**
- [x] Onboarding: autoconfig over HTTPS (`autoconfig.<domain>`, `/.well-known/autoconfig`, Mozilla ISPDB) for
  unknown domains: `discover_servers`, *Find servers* in the wizards (ADR 0006)
- [ ] Onboarding: DNS SRV records (RFC 6186) as one more source — split from autoconfig: needs a pure-Rust DNS resolver
  crate (a new dependency class, its own ADR)
- [x] Desktop notifications (new mail, send failed, approval needed) while the window is in the background;
  `notifications` setting
- [ ] Optional tray icon — split from notifications: a StatusNotifierItem over D-Bus on Linux (the GTK-based `tray-icon`
  links C libraries) and `Shell_NotifyIcon` on Windows, plus hiding/restoring eframe's window from it
- [x] Error & retry UX: actionable messages (auth failed → re-enter password with `set_password`; quota; TLS
  ciphers and certificates; network → retry), in the GUI status bar, the composer, the TUI and `dail account password`
- [x] Accessibility pass (AccessKit labels, focus order, high-contrast theme), font scaling, themes: named list and
  mailbox rows, high-contrast dark/light (`theme` 3/4), `text_scale` setting
- [x] i18n scaffolding (UI strings table): `app_front::i18n` keys with English templates and a pseudo-locale
  (`DAIL_LANG=pseudo`); the shared status texts use it
- [x] i18n: move the GUI's and TUI's own labels into the strings table; a first real translation (French)
- [x] i18n: command titles, shared `app_front` texts, the mobile apps' labels; `language` setting in Settings
- [x] i18n: engine texts (`app-core` errors and undo labels, translated for display in `app_front::i18n`)
- [x] i18n: the TUI's named language choice
- [x] i18n: Spanish, then Romanian (both in one change: every table gained two columns; `language` 3 and 4)
- [x] i18n: Brazilian and European Portuguese, and Latin (`language` 5, 6 and 7; `values-pt`, `values-pt-rPT`,
  `values-la`)
- [x] i18n: Italian (`language` 8; `values-it`)
- [ ] RTL layout — split from i18n, blocked: egui 0.38 has no bidirectional text or mirrored layouts (RTL mail shows in
  logical order); bidi controls from mail already cannot reorder the UI
- [x] Packaging: `.deb` for Ubuntu (`cargo deb -p app-cli`: binary, desktop entry, icon; `packaging/`); the GitHub
  Actions matrix CI (Ubuntu + Windows) exists already
- [x] Packaging: AppImage and MSI — moved to Wave 7 R1 (done there). Was: a release workflow that builds all three on tags — split from the `.deb`: needs
  `appimagetool` and WiX on the CI runners, which this machine can't run or check; `cargo-dist` makes neither `.deb`
  nor AppImage, so the tool choice is open
- [x] Crash-safe store with backups; `dail doctor` diagnostics command (durable atomic writes, daily backups of
  `config.toml` + `state.redb`, a cache that does not open restored from the newest backup)

**Build & dependencies**
- [x] No C in the build: replace rustls's `ring` with `app-tls`, a crypto provider for dail's TLS client in safe Rust
  (ChaCha20-Poly1305, X25519, RSA/ECDSA verification; ADR 0003, `docs/plan-tls.md`)

**Agent ergonomics**
- [x] MCP prompts (e.g. "triage inbox", "summarize thread") shipped as templates: `triage_inbox`, `summarize_thread`,
  `draft_reply`
- [x] Streamable HTTP MCP transport (localhost, token-protected) in addition to stdio: `dail mcp --http` (ADR 0007)
- [x] Rich receipts: diffs of changed entities for agents; `dry_run: true` flag for every Mutation — `Engine::preview`:
  the receipt, effects by name and the changed fields of each affected entity, on `dail exec --dry-run`, batch lines
  and every data-changing MCP tool
- [ ] Diffs in the receipts of real (not dry-run) commands too — split from the dry runs: needs the affected entities'
  JSON before each dispatch, a cost every command would pay; to be measured at 100k first

## Wave 3 — Visual refresh: "the mockups, built from a theme library"

The GUI restyled after the Stitch mockups in `docs/ui/`, on top of a toolkit-free library of design tokens. The plan,
the review of the mockups and the recorded choices (D1–D10) are in
[`docs/requests/2026-10-21-ui.md`](docs/requests/2026-10-21-ui.md); each item below names its section there. The IDs
are the build order: part A before part B (B uses the kit), UI-5 first in part B, UI-11 before UI-12. Part D items are
independent.

**Exit criteria**
- Widgets read colour roles and metrics only: the style check's allowlist is empty (UI-10).
- `dail-dark`, `dail-light`, `dail-dark-hc` and `dail-light-hc` pass the contrast audit, and the user picks them by
  name (`set_theme`, the settings page). Old `theme` 3 and 4 values keep working.
- Geist, JetBrains Mono and the Material Symbols subset are bundled with their licences; no emoji glyph is left in the
  GUI's own chrome.
- The AccessKit names do not change; every GUI test stays green or moves with its widget. Each part B item reports
  before and after screenshots against `docs/ui/*/screen.png` (plan §5).

### A — The library
- [x] UI-1: ADR 0008 and the `app-theme` crate: colour roles, type scale, metrics, built-in themes, contrast audit
- [x] UI-2 [gui]: Fonts: Geist and JetBrains Mono (variable) in `app-theme/assets/fonts/`, three weights through
  `FontTweak::coords`, egui's fonts as fallbacks, `TextStyle` mapped onto the type scale; licence texts in the `.deb`;
  binary size measured before and after (release `dail`: 37 583 824 → 38 000 464 bytes, +407 KB)
- [x] UI-3 [gui]: Icons: a Material Symbols Outlined subset and `app_theme::Icon` replace every emoji glyph; role icons
  total over `MailboxRole`; ARCHITECTURE §7.1 (the missing `✓`) (release `dail` +37 KB, 38 038 224 bytes)
- [x] UI-4 [gui]: egui adapter (`app_gui::theme` → `Tokens`, `Visuals` per theme, chrome visuals), component kit
  `app_gui::ui` replacing `widgets.rs`, `gallery` example, style check (`tests/it/style.rs`) with an allowlist

### B — The surfaces
- [x] UI-5 [gui]: Frame: sidebar (brand, *Compose*, nav rows, *Settings*), 56 px rail, top bar (search pill → palette,
  sync state, status chip); the status bar goes away and its parts move (D7, D8); ARCHITECTURE §7.1
- [x] UI-6 [gui] [front]: Thread list: 48 px header with unread badge, cozy (48) and compact (40) rows, footer with key
  hints, undo label and count; `scale` tests before and after (100k threads: 0.76 → 0.73 ms a frame)
- [x] UI-7 [gui]: Reader: 48 px toolbar, `headline_xl` subject, sender card, collapsed messages, body, attachment
  cards, links, empty state
- [x] UI-8 [gui]: Composer: header with save state, labelled hairline fields, chips, `body_lg` body, footer, drop zone
- [x] UI-9 [gui] [front]: Palette: `overlay` frame, sections for an empty query (grouping helper in
  `app_front::palette`), icons, key caps, footer
- [x] UI-10 [gui]: Overlays: toasts (fixes the 1.70:1 error toast), approvals tray, account wizard, query window,
  menus and tooltips; the style check's allowlist is empty

### C — Settings
- [x] UI-11 [core] [io] [front] [gui]: `set_theme { mode?, light?, dark? }` (Mutation, agents allowed); settings
  `theme_light`, `theme_dark`, `list_density`; legacy `theme` 3/4 mapped in config and engine; replay fixture
  `set_theme.jsonl`; ARCHITECTURE §7.1, §8
- [x] UI-12 [core] [front] [gui] [tui]: Settings page: `open_settings { section? }` (`Ctrl+,`, `g ,`) and
  `close_settings` (View); tabs Appearance, Keyboard, General, Accounts; the TUI's key/value lists; ARCHITECTURE §7.1,
  §7.4, §8

### D — Optional
- [x] UI-13 [gui]: Reply composer docked under the conversation (a presentation of `view.composer`, no new command)
- [x] UI-14 [core] [io] [sync] [tk] [gui]: Snippets in the list rows: `Envelope.snippet` from fetched bodies, untrusted
  in MCP/CLI output, a "preview" density (72 px)
- [x] UI-15: System fonts for scripts the bundled fonts lack (eframe `system_fonts`; deny and no-C gates, Windows too)
- [x] UI-16 [tui]: Opt-in TUI colours from `app-theme` (`tui_colors`); amends ADR 0004

---

## Wave 4 — Android: "a native phone app on the same engine"

dail as an Android app (Android 10+; phones first, tablets, foldables and Chromebooks with two or three panes) on the
same engine, registry, keymap, palette flows and agent policy as the desktop. Kotlin and Jetpack Compose draw screen
models that a new Rust crate, `app-mobile`, computes from `AppState` — the TUI's pattern, with JSON frames instead of a
terminal buffer — and do what only Android can: text input through any IME, TalkBack, notifications, background work,
the Keystore, file pickers and intents. The plan, the options weighed, the platform facts and the review of the agent
part are in [`docs/plans/2026-10-22-android.md`](docs/plans/2026-10-22-android.md); ADR 0009 (the first item of A0)
records its decisions. Every item updates `ARCHITECTURE.md` in the same change (a new §5.5 Android host and §7.5
Android, and §2, §3, §8, §9, §11 and §12 where it touches them).

**Exit criteria**
- On an Android 10+ phone, a Hostinger and a Gmail account work side by side: read, triage (swipes, checked threads,
  undo and redo), search, compose with any keyboard (swipe typing, CJK, voice), reply, forward, attachments in and out,
  send with the undo window. Tablets and foldables show two or three panes.
- Leaving the app never loses work: a send inside its undo window still leaves (or is cancelled visibly), and queued
  triage and drafts reach the servers. New mail notifies within the background interval (30 min by default), or within
  about a minute with push turned on.
- Every registry command is reachable from the mobile palette (parity walk). In debug builds, an agent drives and
  reads the app through the adb bridge.
- Email content cannot spoof the UI: control and bidi characters are replaced, links show their full target before
  they open, remote images never load. A shared file or a `mailto:` link only creates a draft, and no intent can attach
  the app's private files.
- Passwords live only in Keystore-protected storage; nothing secret in logs, logcat, backups or the audit log.
- Kotlin holds no rules: it draws frames, returns events and carries out host actions. The APK carries no native code
  but dail's Rust library (16 KB pages, target API 36). All desktop gates stay green, plus the `android` gate and the
  emulator job.

**Decisions** (ADR 0009, from the plan; chosen with the user on 2026-10-22)
- **UI.** Kotlin + Jetpack Compose over a Rust presenter. Not egui: winit 0.30 on NativeActivity has no IME
  composition, and GameActivity compiles C++. Not UniFFI: its Kotlin bindings load JNA's prebuilt C library.
- **Crates.** `app-mobile` (← app-core, app-front, app-theme; no toolkit, no tokio, no JNI): `Mobile` with
  `frame(&state) -> Frame`, `event(UiEvent, &state) -> Vec<Request>`, `replies` and `externals`; every model
  `Serialize + JsonSchema`. `app-android` (← app-core, app-io, app-sync, app-mobile; cdylib `libdail.so`): the `Host`
  and six JNI calls (`open`, `event`, `frame`, `blob`, `background`, `close`) through `jni` 0.22, carrying the JSON the
  command bus speaks. Its `[lints]` allow `unsafe` only in `src/jni.rs` (the exports); every other crate keeps
  `forbid`.
- **Origin.** The app is the user's graphical front-end, in-process like the GUI: `Origin::Gui`. Background checks
  submit as `runtime`.
- **Process.** One session per process, opened lazily and kept while the process lives (redb holds every change). A
  foreground service carries a send from `send_draft` to its result; a one-off job flushes queued work when the app
  leaves the screen; a periodic JobScheduler job checks mail (`background_sync` 1, the default, every
  `background_interval_mins` = 30); push (`background_sync` 2) is a `specialUse` foreground service around the
  engine's IMAP IDLE watches, like Thunderbird for Android's.
- **Platform.** minSdk 29 (Android 10), compile and target SDK 36; arm64-v8a and x86_64; no Google Play Services,
  Firebase or WorkManager. The first release is a signed APK per ABI on GitHub releases.
- **Secrets and files.** keyring 4 with `android-native-keyring-store` (Keystore-wrapped, in SharedPreferences); the
  profile in `filesDir/profiles/default`, backups off; picked and shared files are copied into the app before
  `attach_file`; saving goes through the Storage Access Framework, never "open with".
- **Agents.** No agent channel in release builds, because no on-device client could use one: Gemma 4 on the phone gets
  4k–10k tokens of context, dail's MCP tool list is ~22k, and the system assistant reaches apps through AppFunctions,
  which only privileged apps may call (plan §4.7). A desktop agent triages the same mailboxes from the desktop. A
  debug-only adb bridge (`adb shell content call …`, shell UID only) submits commands as `cli` or `mcp`; with
  `uiautomator dump`, `screencap` and `input` an agent drives and reads the app like the TUI under tmux.
- **Tests.** `app-mobile` frames over a real `Engine` as `insta` JSON snapshots at three window sizes; contract
  fixtures that the Kotlin types decode strictly; Compose tests on the JVM (Robolectric) over the host-built
  `libdail.so` and the memory backend (*not landed*; STORE-9b adds an emulator UI test instead); the Rust tests on an emulator; instrumented smoke tests.

**Out of scope** (plan §10): an agent channel and approvals on the phone, Google Play and F-Droid, iOS (a SwiftUI host
over `app-mobile`), OAuth2 (with the desktop item), PDF viewing and "open original", widgets, Wear OS, at-rest
encryption (SEC-1), 32-bit ARM.

**Known limitations**
- Periodic checks wait for Doze's maintenance windows, and some vendors' battery managers stop background work until
  the user exempts the app; push is the remedy, at the cost of a permanent notification.
- If Android kills the process inside a send's undo window anyway, the send comes back cancelled (ARCHITECTURE §4.4)
  and the app says so in a notification.
- Agents work on the desktop: their triage reaches the phone through the servers, and their send requests are approved
  on the desktop.
- User-installed CA certificates are not trusted (webpki roots, as on the desktop). *(Since CA-1, ADR 0016, they are.)*
- No in-app updates: Obtainium can follow the GitHub releases.

### A0 — Groundwork (no Android app yet; the desktop works as before)
- [x] ADR 0009 (the decisions above, from plan §1–§4); `app-mobile` and `app-android` in ARCHITECTURE §3 and in the
  dependency rules of AGENTS.md §2; AGENTS.md §0 (targets), §1 (channel parity on Android), §5 (Kotlin, the lint
  exception) and §6 (the `android` gate)
- [x] [front] [io] Move what the new crates share, behaviour unchanged: the sanitizer `app_tui::text::{is_unsafe,
  clean, clean_lines}` → `app_front::text`; the rows' accessible names (`app_gui::list::row_name`, the sidebar's) →
  `app_front::a11y`; the pane choice of `app_tui::layout::arrange` → `app_front::panes`; `app_gui::images::decode`
  (formats, size limits) → `app_io::images`. The GUI's and TUI's tests stay green
- [x] `cargo xtask android check`: clippy (`-D warnings`) for `aarch64-linux-android` and `x86_64-linux-android` over
  the crates the app links (the rustup targets only: clippy never links, so cargo-ndk and the NDK wait for A1's
  library build); the `android` gate (`cargo xtask verify android`, reported as not run without
  the NDK); a CI job
- [x] `cargo xtask android test`: the test binaries of app-core, app-io, app-tls and app-sync built for
  `x86_64-linux-android` and run on an emulator through adb (redb, tantivy's mmap, getrandom, tokio and TLS on
  bionic); a CI emulator job

### A1 — The Rust side (no UI yet)
- [x] [mobile] Scaffold `app-mobile`: `Mobile`, `Frame`, `UiEvent`, `External`, `Request`/`Purpose`; window classes
  (compact < 600 dp: one pane, as the TUI below 80 columns; medium: list and detail; expanded: drawer, list and
  detail); the action table; the clock injected; tests over a real `Engine` with `insta` JSON snapshots at 360×800,
  700×1000 and 1280×800 dp; `examples/frames.rs` prints the demo's frames
- [x] [mobile] Contract: the tests write every snapshot frame and event as JSON fixtures into
  `android/app/src/test/resources/contract/` (a stale fixture fails; `DAIL_UPDATE_CONTRACT=1` rewrites them); the JSON
  Schema of `Frame` and `UiEvent`
- [x] [android] Scaffold `app-android` (cdylib + rlib, `libdail.so`): `Host` opens a profile directory
  (`ProfileDirs::at`) with `LiveBackend`, or the memory backend behind the `demo` feature, and runs `Bridge::own` with
  `Origin::Gui`, the presenter and `event`/`frame`/`blob`/`background`; tests on the desktop, without JNI
- [x] [android] JNI: `JNI_OnLoad` and the six calls (`jni` 0.22), handles that are small integers, the wake-up
  callback through attached threads (`Listener.alert` comes with the notifications, A5), panics caught at the boundary, errors as JSON; `tracing` to logcat (`warn`
  in release) and to `<profile>/logs/android.log`; the lint exception confined to `src/jni.rs` (a test pins the
  crate's `[lints]` to the workspace's but for `unsafe_code`)
- [x] [android] Secrets: keyring 4's `android-native-keyring-store` as the default store (ndk-context set up in
  `open`); `deny.toml` for its dependencies; a live round trip on a device (ignored test); the Kotlin Keystore vault
  behind `SecretStore` only if the crate fails review

### A2 — Android shell
- [x] [kt] Gradle project `android/`: version catalog, Kotlin, Compose, compile and target SDK 36, minSdk 29, ABI
  splits; a Gradle task builds `libdail.so` with cargo-ndk (16 KB pages); `DailApplication` holds the `Host`;
  `MainActivity` draws frames taken on a single "dail-ui" thread (edge to edge, predictive back from `frame.back`);
  flavours `live` and `demo` (memory backend, `basic` fixture, like the GUI's demo example)
- [x] [kt] The Gradle side of `cargo deny`: dependency verification (checksums), a licence allowlist, a formatter and
  Android Lint with warnings as errors; `cargo xtask android apk-check`: nothing but `libdail.so` (or an allowlisted
  prebuilt) under `lib/`, 16 KB alignment, the permissions pinned; all of it in `cargo xtask verify android`
- [x] [kt] Debug adb bridge (debug builds only): a content provider that answers only the shell UID — `exec` (origin
  `cli`), `exec_agent` (origin `mcp`), `state`, `frame`; the instrumented tests use it, and so do agents, with
  `uiautomator dump`, `screencap` and `input` (plan Appendix D)
- [x] [mobile] [kt] Theme: `app-theme`'s tokens in the frame (roles, type scale, metrics; only when they change) mapped
  onto Material 3; Geist, JetBrains Mono and the Material Symbols subset from `crates/app-theme/assets/fonts`, with
  their licences on an About screen; the light, dark and high-contrast themes; the mode follows `theme` and the system

### A3 — Read & triage
- [x] [mobile] [kt] Drawer (modal on phones, permanent on wide screens, a rail after `toggle_sidebar`): accounts with
  their colour tags, mailboxes with role icons and unread counts, *All inboxes*, *Settings*, *Add account*; opening it
  is `focus_pane sidebar`, as in the TUI
- [x] [mobile] [kt] Thread list: rows in the three densities (sender, subject, snippet, date, unread, star, attachment,
  account tag), a window of rows around what is visible (a `scale` test: a frame over 100k threads within budget), pull
  to refresh (`sync_now`), empty states; the top bar's sync text and a banner with the first problem and its fix
  (`app_front::status`); the undo snackbar (`LastAction`, `undo`)
- [x] [mobile] [kt] Gestures and checked threads: swipe left archives, right trashes; a long press checks
  (`check_threads`) and shows the bulk bar (archive, trash, read, unread, star, uncheck); haptic feedback
- [x] [mobile] [kt] Reader: collapsed and expanded messages, HTML drawn natively from `app_core::document`
  (paragraphs, headings, lists, quotes, preformatted text, tables, links), plain text with folds; the toolbar (archive,
  trash, star, read, *Move…* opens the palette at its step), the previous and next conversation; *Links (N)*; a tap on
  a link shows its full target first (*Open* in the browser, *Copy*); Back is the `Escape` binding
- [x] [mobile] [kt] Attachments out and images: image and text previews in the app (bytes through `blob`, decoded by
  `app_io::images`); *Save* and *Save all* through the Storage Access Framework (names from `safe_file_name`, never
  overwriting); no "open with"; inline `cid:` images for senders in `images_from` (`show_images_from`)
- [x] [mobile] Untrusted text: every string from mail goes through `app_front::text` before it enters a frame. Test
  like `app-tui/tests/it/untrusted.rs`: ESC, C1 controls, `\r` and U+202E in subjects, names, addresses, bodies, link
  texts and attachment names leave none of them in any frame, at every window class
- [x] [mobile] [kt] Search and the palette: the top bar's search opens the palette (commands, mailboxes, recent
  threads, *Search mail for …*), like the desktop's search pill; second-step pickers from `app_front::palette`; query
  results in a read-only view marked as untrusted; search results with highlights and the server search's state; the
  parity walk reaches every registry command by taps

### A4 — Compose & send
- [x] [mobile] [kt] Composer: From (identities), To/Cc/Bcc chips (`parse_addr`) with contact suggestions
  (`list_contacts`), subject, the body in a native text field (any IME), the quote read-only and folded; typing goes
  back as one `update_draft` per pause, field change or command; a change from elsewhere reloads a field unless it has
  unsaved typing; *Discard*
- [x] [kt] [mobile] Attachments in: the system file picker; each file copied into `filesDir/outgoing/<uuid>/`
  (`safe_file_name`, 25 MiB) and attached by its path; chips with checking, size or error; copies that no draft names
  are removed at start
- [x] [mobile] [kt] Send with the undo window (*Sending in N s · Undo*), `cancel_send`; a foreground service from the
  scheduled send to `MessageSent` or `SendFailed` (`shortService` from Android 14, `dataSync` before); *Not sent* once
  for a send that a restart cancelled
- [x] [kt] `mailto:` links and the share sheet (text, files) open a new draft in the composer — never a send;
  `file://` URIs and the app's own content URIs refused, shared files copied like picked ones (tests)

### A5 — Background & notifications
- [x] [core] Settings `background_sync` (0 while open, 1 periodic, 2 push; default 1) and `background_interval_mins`
  (15–720, default 30) in `config.toml` and `set_setting`, read only by the Android host; replay fixture;
  ARCHITECTURE §8
- [x] [android] [kt] Leaving the app: a one-off job flushes queued triage, draft saves and attachment saves (at most
  3 min); a periodic job (network required, kept across reboots) runs `sync_now` as `runtime` and waits for the
  accounts; a network change while the app is visible syncs
- [x] [kt] [front] Notifications from `app_front::alerts` while no activity is visible (alerts carry their thread or
  draft), through the host's alert watcher and `Listener.alert` (called from an attached runtime thread): channels *New mail*, *Not sent* and *Background*; `POST_NOTIFICATIONS` asked when first needed; lock-screen
  versions without sender or subject; *Archive* and *Mark read* actions; a tap opens the thread
- [x] [kt] [android] Push: a `specialUse` foreground service (`dataSync` before Android 14) while `background_sync` is
  2, around the engine's IMAP IDLE watches, with a silent notification (*Watching N inboxes*, *Stop*); started from
  Settings and after a reboot; a link to the battery-optimization screen; the periodic job stays the fallback

### A6 — Settings, setup & keyboards
- [x] [mobile] [kt] Settings (`open_settings`): Appearance, Keyboard, General, Accounts, Background & notifications;
  account setup (preset → address → password with autofill hints → `test_account` → `sync_now`; *Find servers* for
  other domains; *re-enter password* from a problem's fix)
- [x] [mobile] [kt] Hardware keyboards: Android key events → `app_front::keymap` chords, so the desktop's keys work on
  tablets and Chromebooks; a test that every bound command has a key Android delivers

### A7 — Release & devices
- [x] Release: a signed APK per ABI from `release.yml` with a `.sha256` each (the key from repository secrets, never in
  the repository); the version code from the workspace version; R8 keep rules for the JNI and serialization classes;
  the size measured; an About screen with the licences of the fonts, the Rust crates and the Android libraries
- [ ] Device check: a Pixel, a Samsung (One UI's battery limits), a tablet or foldable, a Chromebook if at hand — Gboard
  swipe and CJK input, TalkBack, 200 % font scale, dark mode, rotation and process death, a night of push and of
  periodic checks under Doze, battery use, memory with a large cache. What works and what does not goes into
  ARCHITECTURE §7.5; adjust the breakpoints and defaults

### Stretch
- [ ] Home-screen widget (unread count) and app shortcuts (Compose, Search) *(now TCH-12, future waves, *Touch*)*
- [ ] `dail` for Termux (`aarch64-linux-android`; app-cli with the GUI made optional): the TUI in the phone's terminal.
  Termux has no keyring, so it runs a demo on the memory backend until a secret store exists there

---

## Wave 5 — Open repository and iOS: "dail on the user's iPad, built without a Mac"

Make the repository public, so that GitHub's macOS runners are free. Then run dail on iOS/iPadOS as a SwiftUI app that
draws `app-mobile`'s frames through a C ABI. This is Android's pattern (ADR 0009) with Swift instead of Kotlin. There
is no local Mac: Xcode, Swift, linking, the simulator and the IPA all run on `macos-latest` runners, and the Rust side
is checked on Linux with clippy for `aarch64-apple-ios`. The plan, the options, the crate split and the signing routes
are in [`docs/plans/2026-10-24-ios.md`](docs/plans/2026-10-24-ios.md). ADR 0010 (item I0.1) records them. Every item
updates `AGENTS.md`/`ARCHITECTURE.md` where it touches them (plan §7).

**Exit criteria**
- The repository is public, with a licence, a README and hardened workflows, and no secret anywhere in its history.
- `ci.yml` runs an `ios` job (XCFramework, simulator build, XCTest over the contract fixtures), and it is green.
- `release.yml` makes an unsigned IPA (demo and live) with a `.sha256`.
- The user has re-signed and installed it with a free Apple ID, and on their iPad has read the demo mailbox and a live
  account, triaged with undo, and reached every command from the palette.

### O — Open the repository (plan §1)
- [x] Secret scan of the whole history (gitleaks, trufflehog). Rotate and rewrite only if the user decides to
- [x] Review what strangers will see: `docs/requests`, `docs/reviews`, fixtures (real addresses and hosts)
- [x] LICENSE (the user chooses: MIT OR Apache-2.0), with `license.workspace = true` in every crate and `deny.toml` checked;
  README.md, SECURITY.md, CONTRIBUTING.md
- [x] Workflow hardening: `permissions: contents: read`, actions pinned to SHAs, Dependabot for actions, release jobs
  on `workflow_dispatch` only
- [x] The user sets the repository settings (fork-PR approval, branch protection, secret scanning and push
  protection, a `release` environment) and makes the repository public. `ci.yml` is green on the public runners

### I0 — Groundwork (no iOS code yet; desktop and Android unchanged)
- [x] ADR 0010: an iOS host over `app-mobile` through a C ABI, `app-host` split out, the lint exception, no-Mac CI.
  Ask the user for the iPad's model and iPadOS version (deployment target: iOS 17 unless it is older; the user: 17+)
- [x] `app-host`: move `host.rs`, `calls.rs`, `config.rs`, `outgoing.rs` and `error.rs` out of `app-android` as they
  are, with their tests. app-android keeps only JNI, Keystore and logcat. `cargo xtask verify` and
  `verify android` stay green

### I1 — The Rust side (no Swift yet)
- [x] Portability: `rustup target add aarch64-apple-ios aarch64-apple-ios-sim`; clippy over app-host's tree for both.
  `cargo tree -i cc` is empty, `cargo deny` passes, and the iOS keyring store is chosen (or the Swift Keychain
  fallback, plan §3)
- [x] `app-ios`: staticlib `libdail.a`, the six calls plus two frees in `src/ffi.rs` (the only unsafe module, pinned
  lints), `include/dail.h` with a test that matches it against the exports, the callback for alerts and wakes,
  `demo` feature, os_log or file logging. Tests on Linux
- [x] `cargo xtask ios check` (runs on Linux) and `ios xcframework` (macOS; otherwise "cannot run")

### I2 — CI on macOS
- [x] `ios/project.yml` (XcodeGen), an empty SwiftUI app linking `DailCore.xcframework`, and `Native.swift` opening the
  demo host and showing the first frame's title. The `ios` job in `ci.yml` (path-filtered, `macos-latest`) builds it
  for the simulator
- [x] `DailTests`: decode every contract fixture strictly; open the demo host in the simulator and take a frame
- [x] `cargo xtask ios app`: the unsigned archive packed as `dail-<v>[-demo]-unsigned.ipa`. A `release.yml` `ios` job
  uploads both with `.sha256`. AGENTS.md §6 gains the `ios` gate

### I3 — The app
- [x] Mailbox list, thread list, message view (text, remote images off), mark read/star/archive with undo, through
  frames and `UiEvent`s only
- [x] The palette, with a parity test that walks every command, and account setup and settings through the palette
  flows; Keychain secrets in a live session
- [x] Measure memory, redb and tantivy in the simulator on a large demo cache (plan §9)

### I4 — On the device
- [ ] The user installs the demo IPA, then the live one, on their iPad (free Apple ID re-signing, Developer Mode).
  The steps that worked go into ARCHITECTURE §7.6
- [ ] Device check: VoiceOver, Dynamic Type, dark mode, rotation, a hardware keyboard, being killed in the background
- [ ] (Optional, paid account) A signed ad-hoc or TestFlight build from `release.yml`: the certificate and profile from
  repository secrets in a temporary keychain (plan §6) *(required by IOS-3, Wave 17)*

---

## Wave 6 — UX refinements: "the requests from daily use"

The UX requests of 2026-10-21 and the small requests in `docs/requests/misc.md`. Each item keeps its request ID; the
details, decisions and open questions are in [`docs/requests/2026-10-21.md`](docs/requests/2026-10-21.md) (UX) and
[`docs/requests/misc.md`](docs/requests/misc.md) (MISC). SEC-1 (at-rest encryption) is not scheduled here: it needs
its own wave and ADR.

**Exit criteria**
- Every item below is ticked, with all gates green; mobile items also pass `verify android` and CI's `ios` job.
- View preferences survive a restart, and every new command is in the registry, reachable from every surface.

### U — Desktop and shared UX (build order of the request file)
- [x] UX-1 [core][io]: persisted view preferences — `[view]` table in `config.toml`, `PersistDelta::View` emitted by
  View commands
- [x] UX-2 [front][gui][tui]: folder tree in the sidebar instead of a flat list
- [x] UX-3 [core][front][gui][tui]: collapsible folders and accounts — `collapse_folders`, `expand_folders`; persisted via UX-1
- [x] UX-4 [core][front][gui][tui]: focus mode on one mailbox — `focus_mailbox`, `clear_focus`; persisted via UX-1
- [x] UX-5 [front]: mark as read after a delay (setting `mark_read_after_ms`)
- [x] UX-6 [core][sync]: automatic periodic sync of all folders, refresh on open (settings)
- [x] UX-7 [core][gui][tui]: list toolbar — select all, mark all read, refresh, filters; `mark_mailbox_read`,
  `set_list_filter`
- [x] UX-8 [core][front]: pinned and hidden folders — `pin_mailbox`, `hide_mailbox` and their inverses
- [x] UX-9 [gui][tui]: sync state per account in the sidebar
- [x] UX-10 [gui]: row hover actions and context menu
- [x] UX-11 [gui]: drag threads onto sidebar folders (`move_threads`)
- [x] UX-12 [front]: auto-advance after triage (setting)
- [x] UX-13 [front][gui]: date group headers and row density
- [x] UX-14 [core][io][sync][tk][front][gui][tui]: folder management — `create_folder`, `rename_folder`, `delete_folder`

### M — Mobile and misc (`docs/requests/misc.md`)
- [x] MISC-1 [kt][mobile]: Android list swipes do nothing on release — left archives, right trashes, with undo
- [x] MISC-2 [kt][mobile]: Android *Mailboxes* button as a menu icon button (accessible name kept)
- [x] MISC-3 [mobile][kt][ios]: About as a sidebar entry after *Settings*, with a close button in its top bar
- [x] MISC-4 [core][io][sync][tk][front][gui][tui][mobile][kt][ios]: pin threads to the top of the list —
  `pin_threads`, `unpin_threads` (Mutation, agents `any`); IMAP keyword `$Pinned`, device-only without `\*`
- [x] MISC-5 [mobile][kt][ios]: swipe the message body for the previous/next thread; drop the pager bar
- [x] MISC-6 [mobile][kt][ios]: pinch steps the pane layout; landscape sidebar as an icon rail; fix Android landscape
  alignment (and check iOS landscape in CI)
- [x] MISC-7 [mobile][kt][ios]: close (×) button on the open message

## Wave 7 — Updates: "new versions arrive without effort"

A tag publishes a release; dail finds, verifies and installs it on the user's word; dependency and toolchain updates
arrive as PRs the gates check. Decisions go in ADR 0011 (manifest at
`releases/latest/download/manifest.json`, Ed25519 signature with the public key built in, opt-in checks with no
identifiers sent, install strategy per install kind as data, `install_update` is `user_only`).

**Exit criteria**
- Pushing `vX.Y.Z` publishes a GitHub Release with every artifact, `.sha256`s and a signed `manifest.json`.
- A desktop build updates itself end to end from the testkit's fake update server; a tampered manifest, signature or
  artifact fails with `UpdateFailed`. MCP gets `origin_not_allowed` for `install_update`.
- Cargo and Gradle update PRs pass CI unattended. *(Restored by STORE-2.)*

### R — Release pipeline
- [x] ADR 0011: update manifest, signing key handling, HTTPS client on `app-tls`, privacy, install kinds, agent policy
- [x] R1: AppImage and MSI in `release.yml` (moves the open Wave 2 packaging item here)
- [x] R2: `release.yml` on `v*` tags (dispatch kept for dry runs); a guard job checks the tag against every version site
- [x] R3: `cargo xtask release manifest` — `manifest.json` from the artifacts (sha256, size), signed with the key from
  the environment
- [x] R4: `publish` job in the `release` environment (`contents: write` only there): `gh release create`, notes from
  `CHANGELOG.md`
- [x] R5: `cargo xtask release bump <x.y.z>` — every version site and a CHANGELOG stub; a test pins the sites

### C — Core
- [x] C1 [core]: `UpdateState` (idle, checking, available, downloading, ready, failed; last check; skipped version)
- [x] C2 [core]: `check_for_updates`, `download_update`, `install_update` (`user_only`), `skip_update_version`,
  `set_update_policy`; effects and events; version comparison in core
- [x] C3 [core][sync]: periodic check, due-ness from `Ctx::now_ms` (like UX-6)

### S — Runtime
- [x] S1 [sync]: HTTPS GET on `app-tls` (hyper client), redirects only to GitHub hosts
- [x] S2 [io]: manifest parse and signature verify (pure Rust)
- [x] S3 [sync]: download to the profile's `updates/` with sha256 check
- [x] S4 [sync]: installers per kind — AppImage/exe self-replace, `.deb` via `pkexec`, MSI via `msiexec`, mobile
  notify only
- [x] S5 [tk][cli]: fake update server with a test key; smoke step; `dail update check|install`

### F — Front ends
- [x] F1 [gui][tui]: update badge, version and check button (Settings › General; the desktop has no About), settings
  toggle and interval
- [x] F2 [mobile][kt][ios]: update banner in the frame; the apps open the release page
- [x] F3 [front][io]: first-run opt-in, `[settings.updates]` in `config.toml`

### D — Dependency automation
- [x] D1: Dependabot for `cargo` and `gradle` (grouped minor/patch) beside actions
- [x] D2: Gradle verification metadata regenerated on Dependabot Gradle PRs
- [x] D3: monthly toolchain PR (Rust, NDK, Xcode)
- [x] D4: nightly `cargo deny` advisories on `main`, an issue on failure

## Wave 8 — Mobile polish and release hygiene: "it releases itself, and the phone feels finished"

The requests of 2026-10-27. Details, decisions and open questions are in
[`docs/requests/misc.md`](docs/requests/misc.md) (MISC-8 to MISC-16). Do the release items first: they unblock
shipping the rest.

**Exit criteria**
- CI runs only on PRs into `main` and on `main`; `main` accepts no direct pushes; merging a PR publishes a release
  with a higher version, green in every job.
- The mobile left pane is a folder tree; landscape switches between icon rail and icon + text; the message pane can be
  maximized; About closes on both platforms and shows the version.
- Mobile items pass `cargo xtask verify android` and CI's `ios` job (read with `gh run view`, never assumed).

### R — Release
- [x] MISC-8 [ci]: install `desktop-file-utils` for the AppImage step; a dry-run `release` on `main` is green
- [x] MISC-15 [ci]: `ci.yml` and `gradle-verification.yml` run only on PRs into `main` (and `ci.yml` on `main`)
- [x] MISC-9 [ci][xtask]: merge into `main` → bump job (`cargo xtask release next`, `release bump`, patch unless a
  `release:minor|major|skip` label) commits and tags `vX.Y.Z` with a GitHub App token → `release.yml`
- [x] MISC-16 [repo]: ruleset on `main` in `.github/rulesets/main.json` — PR required, CI checks required, no direct
  pushes; bypass: admins and the release App. Confirm with the user before applying

### M — Mobile
- [x] MISC-10 [mobile][kt][ios]: folder tree in the left pane (depth, collapse via `collapse_folders`/`expand_folders`)
- [x] MISC-11 [core][io][mobile][kt][ios]: landscape left pane toggles icon rail ↔ icon + text; persisted view
  preference (`View` command, agents `any`)
- [x] MISC-12 [ios]: About closes (close action drawn, view stack follows the frame); `DailTests` UI test
- [x] MISC-13 [mobile][kt][ios]: About shows `× About dail (<version>)` and a mobile description
- [x] MISC-14 [mobile][kt][ios]: maximize / restore button for the message pane

## Wave 9 — Mobile UX: "it slides, zooms and lines up"

The requests of 2026-10-28. Details, decisions and open questions are in
[`docs/requests/misc.md`](docs/requests/misc.md) (MISC-17 to MISC-24). Every item covers Android and iOS. Build the
host-only items first (MISC-20, 21, 23, 24), then MISC-22, MISC-17, MISC-18, and MISC-19 (ADR 0012 first).

**Exit criteria**
- On a phone the open message is a page that slides in from the right; a swipe right goes back, and the list under it
  keeps its place. Pulling past a message's top or bottom turns to the previous or next conversation, with a peek.
- Camera JPGs (large ones downscaled, EXIF-rotated) and PDFs open in the app and zoom; PDF pages are rendered by
  memory-safe Rust.
- No palette query shows raw JSON unless asked, on any front end (Android, iOS, GUI, TUI).
- The list, the drawer's tree and the settings page sit on the top bar's keylines on both platforms.
- Mobile items pass `cargo xtask verify android` and CI's `ios` job (read with `gh run view`, never assumed).

### M — Mobile
- [x] MISC-17 [mobile][kt][ios]: the open message is a sheet over the list on compact windows (`layout.sheet`):
  slides up on open, a drag down closes it (`close_thread`), the list keeps its scroll position. Superseded by
  MISC-18's page
- [x] MISC-18 [mobile][kt][ios]: the open message is a page from the right on compact windows (`layout.page`), a swipe
  right goes back; pulling past its top or bottom turns to the previous or next conversation; `Reader.previous` /
  `next` carry a peek (sender, subject, date)
- [x] MISC-19 [io][host][mobile][kt][ios]: JPG and PDF attachments in the app with pinch and double-tap zoom;
  oversized JPEGs downscaled, EXIF orientation; PDF pages and zoom tiles by `hayro` (upstream `main` + a vendored
  `hayro-postscript` fix) in `app_io::pdf` (ADR 0012); Android viewer adapted from pdfcraft-android; iOS preview
  through `dail_blob`
- [x] MISC-20 [kt][ios]: list rows on the top bar's keylines (icon column 16–40, text at 56), constants in
  `Keylines.kt` / `Metrics.swift`
- [x] MISC-21 [kt][ios]: Compose as a round icon button; the accessible name stays "Compose"
- [x] MISC-22 [front][mobile][kt][ios][gui][tui]: query results as views (`app_front::result`, exhaustive over the
  queries), *Raw data* one tap away
- [x] MISC-23 [kt][ios]: folder tree alignment — the chevron column reserved on every row, half an icon of indent
  per level
- [x] MISC-24 [kt][ios]: settings content on the title's keyline

---

## Wave 10 — Daily-use requests: "it reads well and gets out of the way"

The requests of 2026-10-29 to 2026-11-01. Details are in [`docs/requests/misc.md`](docs/requests/misc.md) (MISC-25 to
MISC-35). Small fixes first, then the mobile composers, then MISC-28. MISC-32 builds on the i18n work and lands with it.

The open items now follow the Android launch's order: MISC-34, MISC-31 and MISC-28 are done in Wave 11's stages A and C;
MISC-29, MISC-25 and MISC-30 wait until after the launch.

**Exit criteria**
- The settings page gets out of the way of navigation, and every setting row goes straight to its value.
- The desktop reaches *About*; Appearance previews density and text size.
- Moving through the list does not wait on a body fetch for nearby threads.
- Composing works on iOS and is comfortable on Android.
- Mail reads as reflowed paragraphs with numbered link markers; no English is left in a translated session.

- [x] MISC-33 [front][tui]: TUI setting rows open the value step of `set_setting` directly
- [x] MISC-26 [core][gui][tui][mobile]: navigation closes the settings page (decided: every command that changes the
  main view, mailbox, thread and search, in the engine)
- [x] MISC-27 [front][gui]: the app title opens *About* (decided: a page in the main pane, like *Settings*)
- [x] MISC-25 [gui][mobile][kt][ios]: Appearance previews density and text size (decided: all apps, sample rows only)
  *(`app_front::sample`: three threads in a state of their own, in the UI language; the GUI draws them with its list's
  `row` below *Text size*, the touch frame sends them as `SettingsPage::preview` and Android and iOS draw them with
  their list-row views; on the phones text size follows the system's font size, which scales the preview as well)*
- [x] MISC-29 [core][sync][tk]: pre-load bodies around the selection, bounded, behind user fetches *(no control: the
  engine pre-loads on `View` navigation from every front end; window fixed at 3 ahead, 1 behind, 8 messages; none
  while metered)*
- [x] MISC-30 [ios][mobile]: the iOS composer draws its editor and lets go of the content pane *(`ComposerView.swift`:
  title, state and actions, problems, *From*, recipients with chips and suggestions, subject, body, files, quote; a
  field reloads only on a new `version`. A list row tapped beside the composer closes it and opens the thread, the
  draft kept, on every touch front end. Not yet seen on a device: CI builds and tests it, I4a checks it)*
- [x] MISC-31 [kt]: the Android composer scrolls, keeps the caret above the keyboard, ignores auto-saves *(the
  auto-save race is fixed and tested in `app-mobile`; the keyboard insets are not yet seen on a device, STORE-23)*
- MISC-28 [io][core][front][gui][tui][mobile][kt][ios]: message bodies normalised for reading; numbered link markers.
  Split in Wave 11, because it spans eight surfaces:
  - [x] MISC-28a [io][core][front][gui][mobile][kt]: plain-text bodies as documents (reflowed paragraphs, one gap for a
    run of blank lines, headings by Markdown, underline, capitals and guess, safe Markdown, folds), links numbered in
    HTML and plain text alike; the GUI and Android draw the raised markers and the numbered *Links* list
  - [x] MISC-28b [tui][ios]: the TUI draws documents with `[n]` markers in the link colour; iOS draws the markers
    (after the Android launch, as Wave 11 decides for iOS) *(TUI: `app_tui::document`, rich bodies; iOS: raised
    markers and the *Links* list in `ReaderPane.swift`)*
- [x] MISC-32 [core][front][gui][tui][mobile]: translate every remaining UI string, settings tips and engine texts included
- [x] MISC-34 [android][ios][xtask][kt]: fix the `libdail.rlib` output filename collision
- [x] MISC-35 [core][io][sync][mcp][cli][front][gui][tui][mobile]: stable error codes, independent of the UI language;
  error slugs become `error_<code>_<slug>` (decided: errors have their own codes, separate from command ids; codes cover
  `CoreError` and every failure that reaches the user)

---

## Wave 10.5 — Loose ends: "close every open tab before the launch"

Remaining unchecked items from Waves 1.5, 2, 4, 5 and 10 that are achievable now, not blocked by
external tooling, and not already absorbed into Wave 11. Do them in this order; the device checks
come last because they are **[user]** steps. Wave 11 starts only when every box here is ticked.

Items explicitly deferred to after the Android launch (per Wave 11's "After launch" list): MISC-25,
MISC-29, MISC-30, i18n Spanish and Romanian, RTL layout, live diffs in receipts. Technically blocked
items that stay in Wave 2: attachment drag-out (winit), DNS SRV (needs a pure-Rust resolver ADR),
tray icon (GTK / D-Bus), RTL (egui has no bidi).

**Exit criteria**
- The TUI's language setting is a named choice, not a raw string; the system choice and both
  implemented languages (English, French) appear in the list.
- The TUI's Termius/Blink device report is written and ARCHITECTURE §7.4 is updated.
- The iOS demo and live IPAs install on the user's iPad; the device report is written and
  ARCHITECTURE §7.6 is updated; I4's box is ticked.
- Every other open box in this wave is ticked and all gates are green.

### P — Pre-launch polish

- [x] i18n: the TUI's named language choice (`language` setting in the TUI's Settings › General:
  a list of implemented locales by display name, not a raw string; the `language` command stays
  `set_setting { key: "language", value: <0|1|2> }`)
- [x] MISC-37 (S) [gui]: list and reader toolbars as icon buttons with tooltips that fit small windows; the
  conversation navigation (up/down buttons, "n of N") leaves the desktop reader
- [x] MISC-38 (S) [gui]: settings rows wrap their control to a new line below the title and detail when the
  window is too narrow for both, so no control goes off the screen
- [x] MISC-39 (M) [gui] [cli] [xtask] [ios] [ci]: the dail icon on the desktop window (`with_icon`), in `dail.exe`
  and the MSI, and as the iOS `AppIcon`; PNG and ICO renderings of `packaging/linux/dail.svg` committed, regenerated
  by `cargo xtask icons` and an `icons.yml` workflow that runs only when the SVG changes
- [x] MISC-40 (S) [gui]: the message list's hover actions (move to trash, archive, star, read, pin) run on a
  pointer click; before, the icons vanished from the frame of the click (bug)
- [x] MISC-41 (M) [core] [sync] [front] [gui] [tui]: "Empty Trash" in the Trash folder: `Destructive`
  `empty_trash { account, confirm }` that expunges every Trash message on the server too, after a confirmation with
  the count
- [x] MISC-42 (M) [core] [sync] [front] [gui] [tui]: "Junk" / "Not junk" buttons: `mark_junk` / `mark_not_junk`
  `Mutation`s that move messages to the account's Junk role or back to the inbox and set `$Junk` / `$NotJunk`; undoable
- [x] MISC-43 (S) [core] [front] [gui]: "Empty Junk" in the Junk folder: `Destructive` `empty_junk { account, confirm }`,
  the sibling of `empty_trash` (same `empty_mailbox` op), after a confirmation with the count

### T — TUI device check (Wave 1.5, T5)

- [ ] T5 [user]: device check with Termius on an iPhone and an iPad (Blink if at hand), against
  the demo and a live profile — portrait, landscape and rotation, the rows left with the on-screen
  keyboard up, Esc, Ctrl and arrows from the extra-keys bar, paste, tmux and mosh, a dropped
  connection. What works and what does not goes into ARCHITECTURE §7.4; adjust the breakpoints
  and keys; tick T5

### I — iOS device check (Wave 5, I4)

- [ ] I4a [user]: install the demo IPA on the iPad with a free Apple ID (Developer Mode, re-sign
  with `ios-deploy` or AltStore); walk through the demo mailbox — read, triage, palette, account
  setup. Steps that worked go into ARCHITECTURE §7.6
- [ ] I4b [user]: install the live IPA; add a Hostinger account and a Gmail App Password account.
  Read, triage, search, compose and send with the undo window
- [ ] I4c [user]: device check — VoiceOver, Dynamic Type, dark mode, rotation, a hardware keyboard,
  being killed in the background. Results go into ARCHITECTURE §7.6; tick I4

---

## Wave 11 — Android stores: "dail on Google Play and F-Droid"

dail 1.0.0 in production on Google Play and published by F-Droid. The engine is strong and most of Play's technical
baseline is met. What remains is a set of specific gaps: servers that cannot connect, crash and data-loss paths in the
Android and session layers, the store packaging itself, and no recorded device check. The review, its evidence and the
source of every store rule are in
[`docs/reviews/2026-11-02-store-readiness.md`](docs/reviews/2026-11-02-store-readiness.md).

The stages run in order. Sizes follow `docs/requests/misc.md`. **[user]** marks a step only the user can do. All new
text ships in English and French.

**Exit criteria**
- 1.0.0 is in production on Google Play and published in F-Droid's main repository.
- The closed test ends with at least 99.5 % crash-free users and no open data-loss bug.
- All gates and CI jobs are green, and bot PRs pass unattended.
- Every signing key is registered for Android developer verification.

**Decisions** (chosen with the user on 2026-11-02)
- **Play account.** A new personal account, so 12 testers stay opted in to a closed test for 14 straight days before
  production can be requested.
- **Accounts in 1.0.** Passwords and app passwords only. Microsoft addresses get a clear "not supported yet"; OAuth2
  follows the launch.
- **TLS.** `app-tls` keeps only the rustls glue (ADR 0014, amending ADR 0003). Ciphers, curves and RSA come from crates:
  `chacha20poly1305`, `aes-gcm`, `x25519-dalek`, `p256`, `p384` and `rsa`. About 1,100 of its 1,720 code lines go, and
  about 600 lines of glue stay. The audits differ: NCC Group reviewed the AEADs in 2020 and Include Security reviewed
  `rsa`, but `p256`, `p384` and `ecdsa` say they have never been independently audited. `rsa`'s unpatched Marvin advisory
  concerns private keys, which dail doesn't have. The review's section 7 has the details.
- **F-Droid.** F-Droid builds and signs. Reproducible builds are not needed for the launch.
- **Play signing.** Play generates and holds the app-signing key. The existing release key stays as the upload key and
  keeps signing the GitHub APKs: one secret, and no change to CI.
- **No update checks on Android.** The stores and Obtainium do this job. `install: None` turns off the check and the
  banner, and ADR 0011 is amended. The app then talks only to mail servers, plus autoconfig hosts on *Find servers*.
- **One build.** The `live` flavour serves every channel, with no store flavours.
- **Foreground services.** `shortService` and `specialUse` only. Dropping `dataSync` removes one Play declaration.
- **Fuzzing.** `cargo-fuzz` in a `fuzz/` crate outside the workspace, run nightly. It compiles libFuzzer, so AGENTS.md
  §5 gets a one-line exception for tooling that never ships.
- **iOS.** No new features until Android launches. The `ios` CI job stays green.
- **Wave 14 first** (review of 2026-11-11, DIST-8). The P0 items of Wave 14 are done before STORE-18's screenshots and
  STORE-24's closed test, so that testers do not spend 14 days reporting known gaps.
- **Versions.** Closed-test builds are 0.9.x and production is 1.0.0. Merges keep releasing on GitHub and uploading to
  Play's internal track; promotion to users stays manual.

### A — A clean base
- [x] STORE-1 (S): translate the hard-coded `setup.rs:509` note; correct the docs that disagree with the code (review
  §4); open the `go/misc` → `main` PR and read every job, including Windows, iOS and the emulator *(the note is
  `Key::ServersNote`; every §4 doc agrees with the code; PR #33 is green in every job, 2026-11-05)*
- [x] STORE-2 (S) [ci]: the Dependabot refresh job also regenerates the licence lists, and its commit's CI run no longer
  stops at `action_required`; merge #19–#21 (merged 2026-11-01), so that Wave 7's "pass CI unattended" is true again
- MISC-34 from Wave 10 comes here

### B — Hardening: it survives real users
- [x] STORE-3 (S) [kt]: every foreground-service start is guarded; a refused start falls back to the flush job instead
  of crashing
- [x] STORE-4 (M) [android][sync]: a panic hook logs to `android.log`; a panicking effect becomes that effect's failure
  event and its worker keeps running; if the engine loop dies, the app says so instead of showing a stale screen
- [x] STORE-5 (S) [kt][mobile]: *Restart* and *Copy diagnostics* (version, device, recent log lines; nothing sent
  automatically) replace the raw `Screen.Failed` text. Its strings live in `values` and `values-fr`, because Rust may be
  dead at that point
- [x] STORE-6 (M) [io][tk]: a golden profile frozen from the first closed-test build (v0.1.5 now; that build adds its own with `DAIL_GOLDEN_FREEZE`); every later version opens it with
  accounts, drafts, queued ops and blobs intact. Unreadable drafts and outbox rows are quarantined and shown, never
  dropped. AGENTS.md §5's stability rule extends to stored rows and `config.toml`
- [x] STORE-7 (L) [io][host]: fuzz targets for MIME, HTML documents, images and PDF, run nightly, and what they find
  fixed. A crash-loop breaker: a message is marked before it is parsed, and if the process dies, that message is skipped
  and flagged at the next start
- [x] STORE-8 (M) [core][sync][kt]: prefetch skips messages over 1 MiB; Kotlin reports metered networks as an `Event`,
  and prefetch and backfill pause while metered (this answers MISC-29's open question)
- [x] STORE-9 (S) [kt][host]: *Save* streams attachments through a file descriptor, like `Host.import`, not through a
  JNI byte array
- [x] STORE-9b (M) [kt]: a golden-path UI test over the demo build in the emulator job: open, read, archive and undo,
  compose, send and undo. The test found a bug: in the list and composer the snackbar sat under a 3-button navigation
  bar, so its *Undo* opened Recents; it now keeps above the bar. `golden-path.yml` runs the test alone, by hand, with
  a screenshot before each tap
- [x] STORE-10 (S) [android][host]: `android.log` rotates at 1 MiB and replay logs are kept for 14 days, swept at open

### C — It connects and reads well
- [x] STORE-11 (L) [tls]: ADR 0014, then the hand-written primitives replaced by `chacha20poly1305`, `x25519-dalek`,
  `p256`, `p384` and `rsa` (the stable 0.9 line), with AES-128/256-GCM from `aes-gcm` and P-256/P-384 key exchange added.
  The Wycheproof and handshake tests stay and run against the new crates. `deny.toml` ignores RUSTSEC-2023-0071 with its
  reason. ADR 0014 retires ADR 0003's review promise, because no hand-written primitive remains, and records each crate's
  audit status. AGENTS.md §2 follows. The provider list is probed again and the results recorded
- [x] STORE-12 (S) [front][mobile]: an OAuth-only domain table as provider data, so that Microsoft addresses stop before
  the password step; a *Create an App Password* link in Gmail setup
- MISC-31, then MISC-28, from Wave 10 come here
- [x] MISC-36 (M) [core][sync][front][mobile][kt]: reply from any connected account: `set_draft_from` accepts an address
  from any account and moves the draft there, and every composer's From field offers them all. Reproduce the docked reply
  layout on Linux and fix what is found. Following the iOS decision above, `ios/` only stays green

### D — Store packaging
- [x] STORE-13 (S) [kt][xtask]: `versionCode = major×10⁸ + minor×10⁵ + patch×10 + abi` (AAB 0, arm64 1, x86_64 2), pinned
  by a test. It must be final before the first upload
- [x] STORE-14 (S) [kt]: drop `dataSync`; below Android 14, `startForeground` without a type. Checked on API 29 and 33
  emulators; `APK_PERMISSIONS` follows *(the API 29 and 33 runs wait for a machine with KVM or CI; STORE-23 covers devices)*
- [x] STORE-15 (S) [android]: no update checks on Android; ADR 0011 amended
- [x] STORE-16 (M) [kt][xtask]: an AAB through `bundleLiveRelease`, with language splits off because the in-app language
  can differ from the device's. `dependenciesInfo` off, and `apk-check` fails if the block returns. Native symbols go
  into the AAB while the APK stays stripped
- [ ] STORE-17 (M) [user][kt]: adaptive and monochrome launcher icon, dail's own notification icon, 512 px store icon,
  feature graphic *(made from the desktop logo, `packaging/store/`; waits for the user's approval of the art)*
- [x] STORE-18 (M): `fastlane/metadata/android/{en-US,fr-FR}` as the single source for both stores: title, descriptions,
  and phone and tablet screenshots from the demo build. `cargo xtask release bump` writes a user-facing
  `changelogs/<versionCode>.txt` (500 characters at most) *(the screenshots come from `store-screenshots.yml`:
  `StoreScreenshotsTest` reaches five screens by command in English and French, on a phone and a Pixel Tablet AVD;
  run it again and commit its artifact when the screens change; since 2026-12-28 the listing text is also in Spanish,
  Italian, Romanian and both Portuguese, which show the English images)*
- [x] STORE-19 (S): `PRIVACY.md`, linked from About and the listing; `docs/store/play-console.md` with drafted answers
  (Data safety, foreground services, content rating, target audience)
- [x] STORE-20 (S) [ci]: `release.yml` uploads the AAB to Play's internal track from the `release` environment, with the
  action pinned to a SHA

### E — Closed test
- [ ] STORE-21 [user]: Play Console account and identity verification; the app created and enrolled in Play App Signing;
  `net.darii.dail` and the release key registered for developer verification
- [ ] STORE-22 [user]: a dedicated reviewer mailbox for *App access*, not `ai@darii.net`, and the declarations submitted.
  If Play refuses `specialUse`, push leaves the Play build and stays on F-Droid
- [ ] STORE-23 (L) [user]: the device check of A7 on a Pixel, a Samsung and a tablet or foldable, across Android 10 and
  16. Provisional budgets: first frame within 2 s on a mid-range phone, under 300 MiB at default settings. Push latency
  measured overnight (dail holds no wake lock, has no TCP keepalive and refreshes IDLE every 25 minutes). The provider
  matrix, with human testers: Gmail, Hostinger, Yahoo, iCloud, Fastmail, GMX and one Dovecot server. Results go into
  ARCHITECTURE §7.5, and A7's box is ticked with this one. QA-5 (Wave 14) adds a UX section: three journeys by hand
- [ ] STORE-24 [user]: about 20 testers recruited so that at least 12 stay opted in, for 14 days or more (a tester who
  opts out restarts their own count); weekly triage from Android vitals and diagnostics, and what comes up fixed.
  It starts after Wave 14

### F — Launch
- [ ] STORE-25 [user]: 1.0.0 tagged, production requested (review usually takes up to 7 days), a staged rollout
- [ ] STORE-26 (M): the F-Droid recipe (Rust toolchain, `cargo-ndk`, NDK r28, `-Pdail.abis=…` per ABI, `live` only),
  tested locally, then the inclusion request. F-Droid wants 3 months of active development, which dail reaches on
  2027-01-16, unless the app has "proven to have some users"; the closed test can support that earlier *(the recipe
  is in `packaging/fdroid/` and builds locally in fdroid's buildserver image; the request is still to do)*
- [ ] STORE-27 [user]: after F-Droid's first publish, its signing key added to `net.darii.dail`

### After launch, in this order
1. Microsoft OAuth2 (needs STORE-11)
2. System and user CA trust, plus per-account certificate trust for self-hosters (ADR 0016)
   - [x] CA-1 (S) [sync][host][kt]: one root set in `app_sync::tls`: Mozilla, the OS store (`rustls-native-certs`,
     desktop), and Android's `AndroidCAStore` passed in `Config.ca_certs`; SMTP gets the same roots
   - [x] CA-2 (M) [core][io][sync][tk]: `Event::CertificateOffered` from a capturing verifier (SMTP runs over dail's own TLS, so no probe);
     `trust_certificate` (user only) and `forget_certificate`; `Account.trusted_certs` in `config.toml`; extra anchors
     per account in `ImapLogin` / `SmtpLogin`
   - [x] CA-3 (M) [front][gui][tui][mobile]: the certificate problem's *trust…* fix opens a step whose option shows the
     subject, issuer, dates and SHA-256 (choosing it is the confirmation); the account's actions gain *Trust
     certificate…* while a server offers one and *Forget certificate…* while it trusts one (GUI account settings, touch
     account sheet; the TUI names the palette command). Kotlin and SwiftUI draw them from the frame unchanged
3. MISC-29 pre-loading, then MISC-25 previews and MISC-30 on iOS
4. Spanish, then Romanian
5. targetSdk 37, before the deadline expected in August 2027
6. At-rest encryption (SEC-1), reproducible builds, and a separate decision on Gmail OAuth2, whose yearly CASA assessment
   has widely varying reported costs

---

## Wave 12 — Settings on the server: "set it once, every device follows"

Theme, preferences and sorting rules live in the mail account itself, in a `dail/Settings` folder, and sorting rules run
in every dail instance (ADR 0015). It starts after the Android launch (Wave 11). All new text ships in English and French.

**Exit criteria**
- A theme or rule changed on the desktop appears on Android and in the TUI after their next sync, on Gmail and Hostinger.
- A rule sorts new mail the same way whichever device fetches it, and its actions can be undone.
- Agents can list, propose and save rules over MCP; pushing settings and choosing the settings account stay user-only.

### A — The document
- [x] SET-1 (M) [core][io]: `SyncedSettings` and `Rule` types, the pure field/rule merge with tombstones (proptest),
  JSON schema and a golden document
- [x] SET-2 (M) [core][sync][tk]: `pull_settings` / `push_settings` commands and the `ReadSettingsBlob` /
  `WriteSettingsBlob` effects over the `dail/Settings` folder (APPEND, newest UID wins, old copies expunged); pull on
  connect and on IDLE change; the fake IMAP implements the folder; the folder is hidden from mailbox lists
- [x] SET-3 (S) [core][front]: choose the settings account per profile (`UserOnly`); validation errors and the 256 KiB cap
  surface in state with ERR codes

### B — Rules
- [x] SET-4 (L) [core]: the rule evaluator (conditions over envelopes, actions as commands with `Origin::Rule`), run on
  `EnvelopesFetched`; `save_rule`, `delete_rule`, `enable_rule`, `apply_rules { mailbox }`; undo and replay fixtures
- [x] SET-5 (M) [gui][tui][mobile][kt]: a Rules screen in Settings on every front end, plus *Make a rule from this
  message* in the palette
- [x] SET-6 (S) [mcp]: rule tools described for agents; a test that rules cannot forward or reply

### C — Theme and preferences
- [x] SET-7 (M) [front][mobile]: theme and the shared preferences read from and written to `SyncedSettings`; local-only
  settings listed in ARCHITECTURE

### D — Server-side execution
- [x] SET-8 (S) [sync]: a `ProviderPreset` field for ManageSieve (Hostinger and Gmail: none, probed 2026-11-04), so
  that self-hosted Dovecot servers can turn it on
- SET-9 (split 2026-11-06, too large for one change): compile rules to Sieve and upload over ManageSieve where the
  preset says it exists; rules Sieve cannot express are marked client-only
  *(postponed 2026-11-20: neither Hostinger nor Gmail offers ManageSieve; Wave 18's `dail serve` runs rules on an
  always-on machine instead, ADR 0017)*
  - [ ] SET-9a (S) [core][io]: a pure classifier in `app-core` (`Server` or `ClientOnly(reason)`: mailbox tests,
    has attachment, add_label, and archive without a known special-use folder are client-only) and a deterministic
    script `dail` in `app-io` (`fileinto`, `imap4flags`), strings escaped per RFC 5228; hostile-pattern and snapshot tests
  - [ ] SET-9b (M) [core][sync][tk]: `UploadSieve` effect carrying the rules (app-sync compiles through app-io),
    `SieveUploaded` / `SieveFailed` with status and ERR codes in state, fired after a successful `push_settings` when
    `managesieve()` is set; a ManageSieve client (STARTTLS, PLAIN, PUTSCRIPT, SETACTIVE) and a fake in app-testkit
  - [ ] SET-9c (S) [front][gui][tui][mobile][kt]: rule rows say *client-only (reason)* or *also on the server*
- Gmail filter export waits for Gmail OAuth2 (Wave 11, *After launch*, item 6)

---

## Wave 13 — Refinement: "every message has its own buttons"

The requests of 2026-11-05. Details are in [`docs/requests/misc.md`](docs/requests/misc.md) (MISC-44 to MISC-49).
Following Wave 11's iOS decision, `ios/` only takes the shared presenter changes and stays green. All new text ships in
English and French.

**Exit criteria**
- A draft in a conversation can be edited or discarded from its own card, and the conversation stays.
- Every message card in the reader has its own actions (reply, forward, read, star, trash), on every front end.
- An Android new-mail notification has *Delete*, *Mark read* and *Archive*, and a tap opens that message.

- MISC-44 (split 2026-11-06, too large for one change): per-message actions in the reader; `edit_draft`, drafts in a
  thread edited or discarded on their own
  - [x] MISC-44a [core][sync][tk]: `edit_draft { message }` (Mutation, agents allowed; undo discards a draft it
    created; a server-only draft becomes local once its body is fetched); `get_thread` gives each message `draft` and
    `is_draft`; `discard_draft` drops the cached server copy at once; the thread's Reply and Star skip drafts
  - [x] MISC-44b [front][gui][tui]: `app_front::message_actions` (Reply, Reply all, Forward, Read/Unread, Star/Unstar,
    Move to Trash with `messages`; Edit and Discard on a draft) on every GUI message card, and a TUI message cursor
  - [x] MISC-44c [mobile][kt][ios]: the presenter's message cards carry those actions; contract frames, Kotlin card
    actions, iOS decoding
  - [x] MISC-44d [core][io][sync][tk]: `edit_draft` on a server-only draft also brings its attachments into the
    local draft (requested 2026-11-06)
  - [x] MISC-44e [mobile][kt][ios]: on mobile, the message cards' button row is replaced by swipes on the card, as in
    the message list pane (requested 2026-11-06)
- [x] MISC-45 [front][mobile][host][kt]: one notification per new conversation with *Delete*, *Mark read* and
  *Archive* on its new messages; a tap opens the mailbox, the thread and the message
- [x] MISC-46 [front][gui][tui][mobile]: dates in local time, not UTC
- [x] MISC-47 [mobile]: the phone marks an open message read after `mark_read_after_ms`
- [x] MISC-48 [core][front][gui][tui][mobile]: mark read / unread changes the folders' unread counts at once (undo
  too); a parent folder shows its own unread plus all below it (requested 2026-11-07)
- [x] MISC-49 [mobile][kt][ios]: the mobile About is a list of pages, one per licence, plus the privacy policy, as the
  desktop's About; Back returns from a page to the list; licence prose is reflowed to the screen width
  (`app_front::text::reflow`, desktop too) (requested 2026-11-07)
- [x] MISC-50 [mobile][kt][ios]: in the reader a horizontal drag only closes the message (a drag to the right, from
  anywhere on the page, with the slide) or scrolls a wide block; the cards' archive and trash swipes of MISC-44e are
  gone, *Archive* (this message) joins the card's long-press menu (requested 2026-11-16)
- [x] MISC-51 [gui][kt][ios]: copy text from the message pane: Ctrl+C reaches the system clipboard (eframe's
  `clipboard` feature was off), a right click on the body offers *Copy* and *Copy all text*; on Android and iOS the
  body's text is selectable (requested 2026-11-16)
- [x] MISC-52 [mobile]: a tap on the frame on screen is not lost when a tick or a reply has made a newer one: the
  presenter keeps the action tables of the four newest frames (found by QA-1's golden path)
- [x] MISC-53 [front][gui]: heavy work is named in the sync status: `loading folders…`, `loading new mail · Inbox
  (+3)`, `loading older mail · 1240 of 8000` (with a progress bar in the GUI's top bar), `downloading 12 messages`,
  instead of a bare `syncing…` *(GUI top bar; TUI status line and touch through `status::sync_text`; requested
  2026-11-25)*
- [ ] MISC-54 (S) [mobile][kt][xtask]: new-mail notifications read well on a watch (Wear OS mirrors the phone's; no
  watch app): an icon on each action, *Archive* and *Mark read* before *Delete*, the sender as title and the subject
  plus a preview as text (`BigTextStyle`), alerts once per conversation, and the push service's *Watching N inboxes*
  and the battery notice stay on the phone (`setLocalOnly`); checked on a Wear OS emulator paired with the phone
  emulator. Apple Watch gets the same from IOS-2. Reply from the wrist is not part of it (an Outbound send needs its
  own item) *(requested 2026-12-03; details in `docs/requests/misc.md`)*
- [x] MISC-55 (S) [host][kt]: an Android APK installed from outside a store (GitHub, adb) checks for updates and shows
  the notify-only banner, which opens the release page; *Check for updates* works there instead of `ERR002`. Kotlin
  reports the installing package (`Config::installer`); one in `UPDATING_INSTALLERS` (Google Play, F-Droid clients,
  Obtainium, other stores) still checks nothing, as STORE-15, and so does the demo (memory backend). ADR 0011 amended
  *(requested 2026-12-03)*
- [x] MISC-56 (S) [mobile][sync][host][kt][ios]: touch fixes for a phone in a bumper case and a server over a VPN.
  (a) A list row's swipe (archive left, trash right) arms after 72 dp (at most 30 % of the row), shows it (solid
  colour, larger icon, a haptic tick) and acts on release however the thumb slowed; a flick acts from 24 dp. Material's
  `SwipeToDismissBox` read a slowing thumb's lift as a flick back and cancelled. The reader's close drag needs 96 dp (at
  most a quarter of the width) or 800 dp/s. (b) A device of a dail server dials it again at once when the app comes
  to the front or the user pulls to refresh (`RemoteSession::dial_now`, now also over a dial that hangs), and on a new
  default network even over a live connection (`network_changed`): a VPN switched on in another app was heard only
  after a back-off of up to a minute, often not until the app restarted. (c) Before a mailbox is open, a tap anywhere
  on the empty list opens the drawer (`List.empty_action`, compact windows; Android and iOS) *(requested 2026-12-20)*
- [x] MISC-57 (S) [mobile][front][kt][ios]: a pull past the top of the open message has two stages. Beyond 48 dp
  it reloads the message (`Reader.refresh`: `sync_now` for its account, then its bodies read again; a thin bar
  while the sync runs); beyond 140 dp, when there is a conversation above, its peek shows and a release turns to it,
  as MISC-18 did from 80 dp. The pull past the end (next conversation) is unchanged. TalkBack and VoiceOver offer
  *Refresh* as a custom action *(requested 2026-12-20)*
- [x] MISC-58 [io]: a message body as safe Markdown (`app_io::markdown`), and HTML bodies read without losing vital
  facts: receipt rows stay rows, `$39<sup>99</sup>` reads `$39.99`, links survive deep nesting, wrapped targets and
  images without alt text, struck-out prices stay struck out, calendar-only messages say what and when. Checked on 414
  real messages. No control or command: the readers get the better documents, the Markdown is a library function
  *(requested 2026-12-28)*
- [x] MISC-59 [core][io][front][gui][tui][mobile]: the readers show a message's HTML version by default (it was the plain
  text whenever there was one), and `show_body_as` switches a message between the two to compare them: an icon button on
  the GUI's card, the TUI's message actions, touch's long press on the card, `Shift+H`, the palette (reach table: a
  control on all three). HTML split around attachments (Apple Mail) is read whole *(requested 2026-12-28)*
- [x] MISC-60 [gui]: a right click on a message's body keeps the selected text selected and highlighted while the copy
  menu is open (egui collapsed it on any press) *(requested 2026-12-28)*
- [x] MISC-61 [gui]: the subject, sender, date and recipients of an open message are selected and copied as its body is
  (drag, Ctrl+C, a right click for *Copy* and *Copy all text*), also in a conversation, where the header's click to
  collapse now takes the space beside the texts *(requested 2026-12-28)*

---

## Wave 14 — Every action within reach: "what the desktop can do, a thumb can do"

The P0 tasks of the review of 2026-11-11. Findings, code anchors and the table of where each action has a control are in
[`docs/reviews/2026-11-11-ux-parity-and-distribution.md`](docs/reviews/2026-11-11-ux-parity-and-distribution.md); each
item keeps its review ID. Each front end chose its own buttons, and on touch the palette, which is the fallback, could
not be opened from an open message or from the bulk bar. This wave gives every front end one list of actions and puts
the palette within reach of every touch state.

**It runs before STORE-18's screenshots and STORE-24's closed test** (DIST-8). Testers would otherwise report these gaps
for 14 days, and the store screenshots would show a UI that is about to change. Do the items in the order below: the
touch items consume PAR-1. Each touch item changes the presenter and the frame contract first, then Kotlin; following
Wave 11's decision, `ios/` takes the contract change and stays green, and its drawing is IOS-6 (Wave 17). All new text
ships in English and French.

**Exit criteria**
- The desktop's bulk bar and the phone's bulk bar show the same actions, from one function in `app-front`.
- On a phone the palette opens from the open message, the bulk bar, the maximized reader, the composer and settings.
- On a phone, by touch alone: two checked threads move to a folder; a rule is made from the open message; *Rules* is one
  tap from the settings root.
- A new command does not compile without a reach decision for every front end.

### R — Release
- [x] REL-1 (S) [user]: merge `go/misc` into `main`, and from then on at least once per finished wave stage, so that an
  item ticked here is on the user's phone within one merge *(merged; v0.1.8 of 2026-11-08 and v0.1.9 carry Waves 12 and
  13. The rule stays)*
- [x] REL-2 (S) [docs]: each roadmap item that adds a control says where it appears on each front end, or cites PAR-2's
  table. AGENTS.md §3's sequence gets the step

### P — One action model
- [x] PAR-1 (M) [front][gui][tui][mobile]: `app_front::actions`, next to `message_actions`: `thread_actions(state, ids)`
  for one or many threads (archive, trash, junk or not junk, read or unread by state, star or unstar by state, pin or
  unpin, *Move…*, *Make a rule…* for one thread), `mailbox_actions(state, id)` (new subfolder, rename, delete, pin, hide,
  focus, mark all read, empty for Trash and Junk, apply rules, offline window) and `account_actions(state, id)` (test,
  password, servers, addresses, remove). An entry is a label key, an icon name, a `Command` or a palette `Flow`, and a
  `primary` flag. The GUI's bulk bar and context menus, the TUI and the mobile presenter draw from these lists and keep
  none of their own. A unit test pins each list *(done without the* Servers *entry: no flow sends `imap` or `smtp`
  yet, PAR-5 adds it. The TUI has no thread or folder menus, so it draws nothing from the lists)*
- [x] PAR-2 (S) [front][gui][tui][mobile]: a reach table, pinned by a test as `registry.rs` pins agent access: for every
  `CommandName` and every front end, one of `Control`, `Flow`, `Palette` or `Never`, from an exhaustive `match`. The test
  enforces two rules: on touch no `Mutation` of category *Mail* is `Palette`, and nothing is `Never` unless an ADR says
  so. The table also shows the TUI's gaps, which the review did not check
- [x] DSK-1 (S) [gui]: *Move…* in the desktop bulk bar (free with PAR-1); a row's context menu acts on every checked
  thread when the clicked row is checked (check it first; the review did not)

### T — Touch
- [x] TCH-2 (M) [mobile][kt][ios]: overflow menus in the frame contract. `Reader.actions`, `Bulk.actions` and
  `TopBar.actions` split by PAR-1's `primary` flag: at most four icons on a compact window, the rest under a ⋮ menu with
  text labels. The presenter decides the split by window class; Kotlin draws it
- [x] TCH-1 (S) [mobile][kt][ios]: the palette opens from every touch state, through TCH-2's overflow: the open message
  on a phone, the bulk bar, the maximized reader, the composer and settings (AGENTS.md §1's Android rule). A presenter
  test builds a frame for each state and asserts that some button runs `open_palette`
- [x] TCH-3 (S) [mobile][kt][ios]: the bulk bar from `thread_actions`: adds *Move…*, Junk or Not junk and *Select all*,
  and shows one read toggle and one star toggle by the state of the checked threads
- [x] TCH-8 (S) [front][mobile][kt][ios]: *Make a rule from this message* in the message card's menu and in the reader's
  overflow, through `message_actions` and `thread_actions`, so the desktop cards get it too
- [x] TCH-4 (M) [mobile][kt][ios]: a folder's actions in the drawer: a long press on a folder (`DrawerItem` gets
  `long_press`) opens a sheet of `mailbox_actions`. New names are typed in a text step; everything else is a tap
- [x] TCH-6 (M) [mobile][kt][ios]: settings as a list of sections on a compact window, not five scrolling tabs:
  *Accounts*, *Rules*, *Appearance*, *General*, *Notifications & background*, *Keyboard*, *About*. *Keyboard* shows only
  while a hardware keyboard is attached and is otherwise the last, folded entry. Medium and expanded windows keep tabs
  or a two-pane layout
- [x] TCH-7 (S) [mobile][kt][ios]: settings sync on the phone: the settings account as a row with a picker, *Pull now*,
  when settings were last pulled and stored, and the last error with its ERR code

### Q — Proof
- [x] QA-2 (S) [mobile]: frame budgets as presenter tests at 360×640 dp: at most four primary icons per bar, a palette
  entry in every state, and no settings section more than one tap from the settings root
- [x] QA-1 (M) [kt]: the golden-path test (STORE-9b) grows three journeys: check two threads and move them; open a
  message, open the palette, make a rule from it; open settings, find *Rules*, add a rule and switch it off *(one
  `@Test` each in `GoldenPathTest`; green at 519c5e3 in CI's `android-emulator` job and in four `golden-path` runs)*
- [ ] QA-5 [user]: the three journeys of QA-1 by hand, one-handed, on the smallest phone at hand, as the UX section of
  STORE-23's device check. It also confirms what the review read from code and did not see: the cramped bars and the
  off-screen *Rules* tab

---

## Wave 15 — Forms, not prompts: "pick it, do not type it"

The P1 tasks of the same review for the front ends. Chained palette prompts and typed answers become pickers and forms,
with each model in `app-front` and drawn by every front end. It needs Wave 14's action lists and overflow menus. `ios/`
stays green as above. All new text ships in English and French.

**Exit criteria**
- No palette step asks for typed text where the answers are a closed set; a test walks every flow.
- An account's servers, its sending addresses and a rule with several conditions and actions can be edited in a form on
  the desktop, in the TUI and on Android.
- Frame times on a mid-range phone are measured and recorded, not assumed.

- [x] PAR-3 (M) [front]: closed sets become `AskKind::Options` or a list of the existing values: `set_key_preset`,
  `set_theme`, `remove_identity`, `set_draft_from`, `set_mailbox_identity`, `set_update_policy`, and `set_sync_window`
  as presets (200, 500, 1000, 5000, all). The test fails on an `AskKind::Text` whose command takes an enum or an existing
  entity *(also `set_list_filter`, the command of `set_keybinding`, and `set_setting` for the settings that are not
  numbers (`palette::setting_choices`, shared with the phone's settings); the current value is marked *current*.
  `set_theme` lists `app_theme::builtin::all()`: `app-front ← app-theme`, ADR 0004 amendment. Reach unchanged: the
  palette's steps, drawn by every front end. Tests: `app-front/tests/it/palette.rs`
  (`text_is_asked_only_for_open_answers` pins the open text steps). ARCHITECTURE §7.1)*
- [x] PAR-4 (S) [front][mobile]: on mobile, `save_attachments` and `attach_file` lead to `External::SaveFiles` and
  `External::PickFiles` instead of asking for an absolute path; the mobile parity walk fails on any path prompt
  *(`palette::Ask::files` (`Files::Attach(draft)`, `Files::Save(message)`) marks the two path steps, and
  `Chosen::files` reports it; the GUI and the TUI still type a path, touch closes the palette and asks the host. A
  message not downloaded yet says so. No Kotlin or Swift change. Tests: `app-front/tests/it/palette.rs`
  (`path_steps_name_their_files`), `app-mobile/tests/it/palette.rs`. ARCHITECTURE §7.5)*
- [x] PAR-5 (M) [front][gui][tui][mobile][kt]: edit an account's servers: the wizard's server step reused as an *Edit
  servers* form that sends `update_account`'s `imap` and `smtp`, then runs `test_account`. Today only the CLI can
  *(`app_front::servers::Form`: the two servers, what is wrong with them, only the changed ones sent, the test's answer
  as a change of status; `Flow::Servers` / `Run::Servers`. GUI: *Edit servers…* in the account's card, a step of the
  account wizard; TUI: a row under each account in the Accounts settings opens a step of the setup (Tab, Enter saves
  and tests, `e` edits again); touch: *Servers* beside *Test* and *Password*, drawn in the setup sheet (no Kotlin or
  Swift change, the contract fixture refreshed). Reach: `update_account` is `Control` on every front end. Tests:
  `app-front/tests/it/servers.rs`, `app-gui/tests/it/wizard.rs`, `app-tui/tests/it/setup.rs`,
  `app-mobile/tests/it/settings.rs`. ARCHITECTURE §3 (`app-front`), §7.1)*
- [x] PAR-6 (M) [front][gui][tui][mobile][kt]: a form for sending addresses: name, address and a multi-line signature. A
  folder's sending address becomes a picker of the account's addresses *(`app_front::identities::Form`, checked with the
  engine's `Identity::checked`; `Flow::Addresses` / `Run::Addresses`, `Run::SendFrom`. GUI: *Sending addresses…* in the
  account's card; TUI: a row under each account; touch: *Addresses* beside *Servers*, with a multi-line field in Kotlin
  and Swift. *Send from…* in the folder menu of the GUI and touch. Reach: `set_identity` and `remove_identity` are
  `Control` on every front end. Tests: `app-front/tests/it/identities.rs` and one per front end. ARCHITECTURE §3, §7.1)*
- [ ] PAR-7 (L) [front][gui][tui][mobile][kt]: a rule editor as a form, with its model in `app-front` (a `RuleDraft`:
  name, *all* or *any*, a list of conditions, a list of actions; validation from `app-core`). It replaces the chained
  prompts for add and edit, opens compound rules (today JSON only), and shows a dry run before *Save*: "matches N
  conversations in this mailbox". Split it when it is picked: model, then one front end per change
- DSK-6 is the [gui][tui] drawing of PAR-5, PAR-6 and PAR-7; it is ticked with them
- [ ] TCH-9 (M) [mobile][kt][ios]: draw PAR-7's rule editor: a full-screen form with add and remove rows for conditions
  and actions
- [ ] TCH-5 (S) [mobile][kt][ios]: the list header: the desktop's filter chips (unread, starred, attachments), and in the
  list's overflow *Mark all read*, *Empty Trash* or *Empty Junk* in those folders, and *Select all*
- [ ] PAR-8 (S) [front][gui][tui][mobile]: Redo and the undo history as visible entries (an *Edit* group in the palette's
  first rows and in the phone's overflow menu)
- [ ] QA-3 (M) [kt][mobile]: the time to build, serialize and decode a frame per event over the `large` fixture on a
  mid-range phone, and dropped frames while scrolling the list and sliding the reader page. Budget 16 ms per frame;
  results go into ARCHITECTURE §7.5 with STORE-23's
- [ ] QA-4 (S) [kt][ios]: accessibility of the new controls: 48 dp touch targets, TalkBack and VoiceOver names for every
  overflow entry, and the bars at font scales 1.3 and 2.0

---

## Wave 16 — Desktop distribution: "dail in the package managers"

winget, an apt repository, Homebrew and, last, Flathub. Distribution stops at GitHub Releases today. The stages run in
order: no package manager before DIST-1 and DIST-2. The review took the rules of winget, Homebrew and Flathub from prior
knowledge: **read the current rules before DIST-3, DIST-5 and DIST-6.** It does not depend on Waves 14 and 15.

**Exit criteria**
- `winget install`, `apt install` from dail's own repository and `brew install` from the user's tap each install the
  current release, and each release updates all three without a manual step.
- A copy installed by a package manager never replaces its own files.
- dail can be the system's default mail app on Linux and Windows.

### A — Before any package manager
- [ ] DIST-1 (M) [core][sync][cli]: an install channel fixed at build time (an environment variable read by `build.rs`)
  that turns the updater into *notify only* or off for apt, Homebrew and Flatpak, as STORE-15 did for Android;
  `InstallKind::Binary` would otherwise replace a managed file in place. An MSI installed through winget keeps updating
  itself. ADR 0011 is amended
- [ ] DIST-2 (M) [packaging][xtask]: AppStream metadata `net.darii.dail.metainfo.xml` (summary, description, releases
  from `CHANGELOG.md`, screenshots, content rating), the desktop file under the same ID, and hicolor PNG icons beside
  the SVG; `appstreamcli validate` joins the release script

### B — A good desktop citizen
- [ ] DSK-2 (M) [cli][gui][packaging]: dail as the default mail app: `dail gui <mailto-url>` (through the IPC attach
  when an instance runs; `app_front::mailto` already parses the links), `MimeType=x-scheme-handler/mailto;` with `%u` in
  `dail.desktop`, and the Windows registration in the MSI
- [x] DSK-3 (S) [packaging]: `dail` on `PATH` after the MSI, so that `dail mcp`, `dail exec` and `dail tui` are found in
  a terminal and by an agent's MCP configuration *(`dail.wxs` appends the install folder to the system `PATH`; not yet
  seen on a Windows machine)*
- [ ] DSK-4 (M) [user][ci][packaging]: sign the Windows exe and MSI. The certificate or signing service is the user's
  choice and cost

### C — The package managers
- [ ] DIST-3 (S) [packaging][ci]: winget: a manifest for the MSI (identifier, silent install, machine scope, SHA-256
  from the release), submitted to `microsoft/winget-pkgs`, and a release step that opens the update PR. After DSK-3;
  better after DSK-4 *(package `dariy.dail`; `scripts/release-winget.sh` and `release.yml`'s `winget` job, komac
  pinned, done. Open: the `WINGET_TOKEN` secret and the first submission, `scripts/release-winget.sh new`, of the first
  release with DSK-3's MSI; tick when it is merged into `winget-pkgs`)*
- [ ] DIST-4 (M) [packaging][ci]: an apt repository: signed, built in `release.yml` from the `.deb`s and published on
  static hosting, with a `dail.sources` file and its keyring, and install lines in the README. A Launchpad PPA or Debian
  itself is not worth it before 1.0
- [ ] DIST-5 (M) [packaging][ci]: Homebrew: the user's own tap with a formula that builds the tagged source, Linux only
  until a macOS build exists. `homebrew-core` comes later
- [ ] DIST-7 (S) [xtask]: one source for store text: a check keeps the `.deb` description, the metainfo, the winget
  manifest, the Homebrew `desc` and the iOS metadata in step with `fastlane/metadata/android`, as `release versions`
  does for the version

### D — Wider reach
- [ ] DSK-5 (M) [ci][packaging]: arm64 builds for Linux (`.deb`, AppImage, tarball) and Windows
- [ ] DIST-6 (L) [packaging][ci]: Flathub. Needs DIST-2, an offline build (vendored crates, the git dependency of ADR
  0012 pinned), the Secret Service for the keyring from inside the sandbox, and the notification portal. Decide with
  the user whether it replaces the AppImage as the recommended download

---

## Wave 17 — The App Store: "dail on the iPhone and the iPad, from the store"

It starts after the Android launch (Wave 11's iOS decision). The iOS app cannot write mail today, so it cannot pass App
Review. There is still no Mac: every item is built and debugged through CI runs, so the sizes are less certain than
elsewhere. The review took App Review's rules from prior knowledge: **read the current rules before IOS-4.**

**Exit criteria**
- A user can write, reply and forward with attachments on iOS, and is told of new mail as far as iOS allows without a
  push server.
- Every contract change of Waves 14 and 15 is drawn in SwiftUI.
- A signed build is in TestFlight and the store submission is complete.

- [ ] IOS-3 [user][ci]: a paid Apple Developer account, signing in `release.yml` and TestFlight. Wave 5's optional I4
  item becomes required and is ticked with this one
- [ ] IOS-1 (L) [ios]: the composer's files: `pick_files`, `import_files` and the share sheet (the editor itself, for
  write, reply and forward, is MISC-30's `ComposerView.swift`)
- [ ] IOS-6 (M) [ios]: draw the contract changes of Waves 14 and 15 (overflow menus, folder sheet, section list, rule
  editor) and any sheet still drawn as a title only (none since MISC-30)
- [ ] IOS-2 (M) [ios][host]: new-mail notifications and background refresh. Without a push server, iOS gives only
  background app refresh, at times the system chooses; the listing must say so plainly
- [ ] IOS-4 (S) [ios][docs]: `docs/store/app-store.md`, as `play-console.md`: App Privacy answers, the privacy manifest
  (`PrivacyInfo.xcprivacy`) with the required-reason APIs the Rust code touches, the export-compliance answer (dail
  ships its own TLS code from RustCrypto crates, not the system's), and a reviewer mailbox (STORE-22's)
- [ ] IOS-5 (M) [ios][xtask]: `fastlane/metadata/ios` and iPhone and iPad screenshots from `DailDemo`
- [ ] IOS-7 [user]: the device check, I4a to I4c of Wave 10.5, if it is still open then

---

## Wave 18 — Self-hosted server: "one dail that never sleeps"

`dail serve` runs one headless dail on an always-on machine (a home server, a VPS, behind Tailscale). It holds the
accounts and runs sync, rules, polling and scheduled sends. The desktop, the TUI, the CLI and MCP, Android and iOS
connect to it as remote profiles. They send it commands over the network, mirror its state, and keep working offline.
Design in ADR 0017. All new text ships in the 7 languages.

**Exit criteria**
- With every device closed, rules sort new mail and scheduled sends leave, from `dail serve` alone.
- A phone pairs by scanning a QR code. A desktop pairs with a typed code. Both pin the server's certificate.
- A device that loses the server keeps reading cached mail and queues triage. On reconnect the queue reaches the server
  in order, and anything refused shows as a problem.
- Passwords exist only on the server. Revoking a device ends its access at once.

- [x] SRV-0 (S) [docs]: ADR 0017 and this wave *(ADR 0017 proposed 2026-11-20)*
- [x] SRV-1 (M) [core]: `Command::placement()` (exhaustive; `Server`, `Client`, `ServerWithUpload`, `ClientWithBlob`),
  `StateDiff` (`diff`/`apply` without `view`, a proptest round trip), `Event::RemoteSynced`, `state.link` (status, queue,
  rejections) and mirror mode (no network effects); a replay fixture `remote_offline.jsonl`
- [x] SRV-2 (S) [core][front]: `list_devices`, `start_pairing` (code in the receipt only), `revoke_device`,
  `connect_server`, `trust_server`, `disconnect_server`, `retry_offline`, `dismiss_offline_rejection`, with agent access,
  placement, reach and actions
- [x] SRV-3 (M) [sync]: the socket's JSON-RPC over any stream, a TLS listener and dialer, the self-signed P-256
  certificate (`x509-cert`), pairing, device tokens and roles, `hello`, idempotent `submit` (`request_id`, `seed`),
  `watch` with diffs, `blob`, `put_file`
- [x] SRV-4 (M) [cli]: `dail serve`, `dail serve pair|devices|revoke`, `dail remote add|status`; a systemd user unit
  in `packaging/systemd/`, a Tailscale how-to, ARCHITECTURE §5.6 *Serving*; a smoke step against `--backend memory`
- [x] SRV-5a (M) [sync][io][tk]: the remote profile (`[remote]`, a new golden), `RemoteClient`, `RemoteBackend`,
  `Connection::Remote`, online only
- [x] SRV-5b (M) [sync][io][tk]: the persisted offline queue and its replay, the blob cache and pre-loading, and the
  offline refusals (a new error code)
- [x] SRV-QR1 (S) [front][cli][tui][gui]: `app_front::qr` (`qrcode`) and `app_front::pairing` (the `dail://pair` URI
  and its strict parser); half-blocks in the terminal and the TUI, the *Pair a device…* dialog in the GUI; a round trip
  through `rqrr` in tests
- [x] SRV-6 (M) [front][gui][tui]: *Connect to a dail server* in the account wizards, the link in the status bar,
  offline rejections in the problems list, and *Devices* in settings
  *(GUI: the wizard's first step and the Accounts settings' *Connect to a dail server*, a link chip in the top bar
  with its details popover, refusals with *Retry all* / *Dismiss* in the status chip's popover, the *dail server*
  and *Devices* cards in the Accounts settings; TUI: the setup's last choice, the link in the status line (a tap
  opens the Accounts settings), refusals in the status line and `?`, the *dail server* and *Devices* rows in the
  Accounts settings; touch: palette until SRV-7. `list_devices` stays palette-only: the Devices settings draw
  `state.devices`. ARCHITECTURE §5.6 *In the front ends*, §7.1, §7.4.)*
- [x] SRV-7 (M) [host][mobile][kt][ios]: `BackendChoice::Remote` in app-host, the onboarding on phones, uploads
  through `External::PickFiles`
- [x] SRV-QR2 (S) [kt][ios][host]: the `dail://pair` deep link (Android intent filter, iOS URL type)
- [x] SRV-QR3 (M) [kt][ios][mobile]: the in-app scanner (CameraX with `zxing-core`; AVFoundation), with the camera
  permission asked for when it opens
- [x] SRV-9 (S) [sync][cli]: the profile socket says `hello` (version and wire-schema hash); a `dail` of another build
  than the owner (`dail serve` left running across an upgrade) is refused at once with `ERR214`, both versions named,
  instead of misreading the owner's JSON *(CLI stderr; the GUI's and TUI's start errors are the same message)*
- [x] SRV-10 (S) [cli]: the desktop beside a running `dail serve`: plain `dail` opens the companion profile `local`
  (`<name>-local`), paired with the local server over loopback on its first start (a code through the profile socket,
  the fingerprint from `serve/listening.json`), instead of refusing to start *(GUI only: the TUI, exec, batch and mcp
  already attach to the socket. ARCHITECTURE §5.4)*
- [x] SRV-8 [user]: live check: `dail serve` under systemd on the home server with the `ai@darii.net` profile, the
  desktop over Tailscale, then the phone. Covers triage offline and reconnect, an MCP send approved from the phone,
  and rules sorting overnight with every device closed *(2026-12-01: an Android client against a Linux
  server works as expected)*

---

## Wave 18.5 — Accounts from devices: "carry what you need"

A paired device manages the server's accounts, and each device carries only the accounts it needs: a phone 3 of the
server's 5, the desktop all of them. Design in ADR 0017, *Amendment 1*. All new text ships in the 7 languages.

**Exit criteria**
- From a paired phone, a user adds an account, changes its password and adds a sending address. All three work on the
  server, and the password exists only there.
- A phone scoped to 3 of 5 accounts stores, shows and pre-loads only those 3. A command naming one of the other 2 is
  refused by the server.
- Changing a device's scope takes effect at once on that device, online or at its next connection.

- [x] SRV-14 (S) [sync][tk]: every `Secret` of a command on the wire from a client to a server (an exhaustive match
  over the commands that hold one; fixes `set_password` reaching the server and the local profile socket as
  `<redacted>`), and device-path tests of every account command through `RemoteSession` that check what the server
  stores. One way only: nothing a server sends to a device (receipts, `state`, `watch`, approvals, errors) ever carries
  a secret, by design and pinned by a test; only the server's own connections to mail servers use them
  *(`app_sync::wire`: `add_account`, `set_password`, `trust_server`; a test checks the match against the schema's
  `writeOnly` fields. Tests: `app-testkit/tests/it/remote_accounts.rs`, the frames of `serve.rs` and `ipc.rs`.
  ARCHITECTURE §5.4)*
- [x] SRV-15 (M) [core][io]: `AccountScope` on `Device` and `[[serve.devices]]` (`accounts`, missing = all),
  `set_device_accounts` (UserOnly, Server, refused offline), `start_pairing {accounts?}`, `state.link.device` from
  `hello`, an account added from a scoped device joins its scope; agent access, placement, offline policy, reach;
  a replay fixture `device_scope.jsonl` *(the adding device is `Ctx.device`, set by the server per submission;
  not in the undo history; a removed account leaves every scope; `hello` and `pair` answer the scope. Reach:
  palette only on every front end (device, then *Every account* or one account to toggle) until SRV-17.
  ARCHITECTURE §4.7, §5.6, catalogue)*
- [x] SRV-16 (M) [sync][tk]: the server enforces the scope: per-scope `state`, `watch` diffs, `blob` and search
  answers, `resync` on a change of scope, out-of-scope commands refused (a new error code); the device drops the
  mirror and cached bodies of an account that leaves its scope *(`app_core::scoping`: `scope_state` decides every
  field, `Command::account_reach` is an exhaustive match; `ERR015` `error_015_outside_device_scope` for an account
  not carried and for an unknown ID alike; rule edits need every account; queries and `client` commands of a scoped
  device run on its projection; one `watch` feed per scope; `PersistDelta::BlobsDropped`; a queued command for an
  account that left is refused on replay. Tests: `app-core/tests/it/scoped.rs`, `serve.rs`,
  `app-testkit/tests/it/remote_scope.rs`. ARCHITECTURE §4.7, §5.4, §5.6, §10)*
- [x] SRV-17 (M) [front][gui][tui][mobile][kt][ios]: the account checklist per device in *Devices*, *Accounts on this
  device* on a linked device, the choice in *Pair a device…*, account controls on a linked device labelled as acting
  on the server *(`app_front::scope`: the checklist rows, the scope a tap gives, who may change it and why not.
  GUI: checkboxes under each device in the Accounts settings' *Devices*, an *Accounts on this device* card under the
  accounts, *Which accounts does it carry?* in the *Pair a device…* dialog, the note above the account cards; TUI:
  `[x]` rows under each device and under *Accounts on this device* (Enter ticks), the same choice in the pairing
  form (Tab to it, Space ticks), the note as the Accounts section's first row; touch: an *Accounts on this device*
  group and an *Accounts on <device>* group per device with *On* / *Off*, the note as the Accounts group's hint,
  drawn by the existing settings frames (no Kotlin or Swift change); phones pair no devices, so their `start_pairing`
  stays the palette's, with every account. Other devices' boxes only on the server and on a device that carries every
  account (read-only with the reason elsewhere); disabled offline. A scoped device shows the rules without their edit
  controls. ARCHITECTURE §5.6, §7.1, §7.4, §7.5; ADR 0017 Amendment 1)*
- [ ] SRV-18 [user]: live check with the `ai@darii.net` server: a phone scoped to a subset, an account added and its
  password changed from the phone, a scope change while the phone is offline

---

## Wave 19 — User first: "what the user touches comes first"

The review of 2026-12-21. Findings (F1 to F13), code anchors and measurements are in
[`docs/reviews/2026-12-21-mobile-responsiveness.md`](docs/reviews/2026-12-21-mobile-responsiveness.md); each item
keeps its review ID, and the review's section 6 holds each item's details. Today only body pre-loads yield to other
work. A message the user opens waits behind sync rounds, resyncs and backfill on one IMAP connection. A tap waits
behind frame rebuilds on one thread and can be dropped. A full frame, with the open message's whole body, is rebuilt
every second. This wave makes the user's action go first, from the effect lane to the screen. The phone gains most;
the desktop and the TUI share the session and gain too. All new text ships in the 7 languages.

**Suggested:** stage A before STORE-24's closed test, with FLOW-22's first run (and QA-3) before it as the baseline.

**Exit criteria**
- Opening the newest unread message during a full round shows its body after at most the step that runs and its own
  fetch, never after the round.
- No tap is ignored because frames moved on, and a tap waits for at most one frame job.
- With nothing changing on screen, no frame is built.
- The pull spinner turns only after the user's pull.
- A paired phone opens a message it holds without asking the server.
- FLOW-21's budgets are green, and FLOW-22's numbers before and after are in ARCHITECTURE §7.5.

### A — The user's action first
- [x] FLOW-1 (S) [sync]: a lane runs the user's body fetches first: `LaneQueue` gets a first tier for
  `FetchBody {background: false}`. Only `FetchBody` moves (read-only, UIDVALIDITY checked); every other effect keeps
  the lane's order, which draft deletes, the op queue and the modseq rule rely on
- [x] FLOW-2 (S) [core][sync]: a pre-load the user opens is promoted: the engine emits a foreground `FetchBody` even
  while the body is in flight; the lane keeps one fetch per message in the higher tier, and a dropped duplicate still
  reports an empty result to `done` (`in_flight`, `flush`). A replay fixture: the INBOX pre-load, then an open of the
  newest unread message
- [x] FLOW-3 (S) [core]: an open fetches what shows first: the expanded messages newest first in the foreground, the
  collapsed read ones as background pre-loads; `expand_messages` fetches a body it shows in the foreground
- [x] FLOW-4 (S) [sync]: the engine loop takes inputs before effect results (`biased;`, with a fairness bound of one
  result after at most 8 inputs in a row)
- [x] FLOW-5 (S) [kt][ios]: one pending frame job: a wake queues a frame only when none is queued; iOS publishes only
  the newest screen; `blob`, `background` and `import` read the handle without waiting on `dail-ui`
- [x] FLOW-6 (S) [mobile]: an action keeps its ID while it stays on screen, so a tap on a frame some builds old still
  works (today a tap behind four frame jobs is ignored) and frames over one state are equal but for `revision`
- [x] FLOW-7 (S) [mobile][kt][ios]: `next_tick_ms` replaces `wants_tick`: the next moment something on screen changes
  with the clock (countdown, snackbar, undo window, mark-as-read timer, ages at the minute). No more frame every second
  on Android; iOS, which never ticks today, ticks when due. A frame contract change
- [x] FLOW-8 (S) [mobile]: the pull spinner answers the user's pull only, until what the screen shows is fresh or 15 s
  pass; background sync shows in the top bar's subtitle only. No new control
- [x] FLOW-9 (M) [core][mobile]: refresh what is on screen first: `sync_now` fetches the open mailbox before the round's
  listing; the reader's reload is `open_thread` (its bodies again, in the foreground) and `sync_now` of its account;
  `Online` acts like a pull. No new control. A replay fixture pins the order

### B — Less work on the way
- [x] FLOW-10 (M) [sync][io]: report the body before indexing it: the blob written, one parse for `has_attachments` and
  `snippet` (two today), `BodyFetched`, and then the full-text index from a queue on its own thread, reusing the text
- [x] FLOW-11 (M) [sync][front][host]: the reader's bodies cost the user nothing: parsed on a blocking thread, kept by
  blob ID (a thread whose bodies arrive one by one parses each once), and asked for on a bridge queue of their own, so a
  tap never waits for a parse nor, on a paired phone, a body request for a mutation's round trip
- [x] FLOW-12 (S) [sync]: fewer round trips per body: `FetchBody` skips the `NOOP` on a session used within 30 s and
  the `EXAMINE` of a mailbox already selected with the same UIDVALIDITY (a dead connection is retried on a fresh one)
- [x] FLOW-13 (S) [core][sync]: bound how long one step holds a lane: backfill batches of 50 instead of 200; the first
  fetch of a large mailbox in batches only if FLOW-22 shows it holding the lane
- [x] FLOW-14 (M) [sync]: a paired phone opens what it holds without the server: `get_thread` and `get_message` with
  `include_body` are answered from the mirror when every body is `fetched` there; ADR 0017's routing gets the exception
- [x] FLOW-15 (M) [mobile][kt][ios]: bodies cross once: an expanded body's blocks travel only when they change (keyed
  by blob and fold state); Kotlin draws them as lazy items and marks the frame types `@Immutable` (after FLOW-6),
  SwiftUI uses `Equatable` views. A frame contract change
- [x] FLOW-16 (S) [front][mobile][kt][ios]: the open message while its body loads: the card keeps its place, shows
  *Loading…* only after 300 ms and then for at least 400 ms, says *Waiting for the connection* while its account is
  offline, and a failure says that a pull down tries again. No new control

### C — Architecture (each ADR accepted before its code)
- [x] FLOW-17 (M) [docs][core][sync]: an ADR and its first step: every `Effect` has a class (interactive, soon,
  maintenance, bulk) chosen by the engine; only read-only effects pass others; ageing for bulk work; pre-loads the user
  moved away from are dropped before they start. The class replaces `FetchBody.background`
- [x] FLOW-18 (M) [sync][core]: an IMAP connection of its own for an account's interactive effects, opened on first use
  and closed after 5 idle minutes, with each server's connection limit as preset data (Gmail's 15 and Hostinger's
  limit checked first); the opened mailbox's envelope fetch already queued by a round is raised to interactive (ADR 0018,
  *Consequences*)
- [x] FLOW-19 (L) [docs][core][sync]: an ADR and its change (ADR 0019): a state published without a copy: `messages`
  and `threads` share what did not change (`SharedMap`, copy-on-write), and their pointers say whether an input wrote
  them. A body's input and its publication at 20k messages: 14.2 ms before, 0.8 ms after
- [x] FLOW-20 (S) [core]: the engine's listing kept between navigations: `preload_around` lists every thread on each
  open (4.1 ms at 20k threads)

### D — Proof
- [x] FLOW-21 (S) [sync][core][mobile]: budgets as tests: lane order and promotion, no tap lost while ten frames are
  built, no tick from a quiet screen, the frame of an unchanged open message under 30 KB, and `publish` and
  `open_thread` under a budget at 20k messages (ARCHITECTURE §11, *user first*); a `time_to_body` trace in debug builds
- [ ] FLOW-22 [user]: the device check, with QA-3, before stage A and after stage B: on 4G, open the newest unread
  message during a full round, scroll the list while it syncs, read a long newsletter for a minute. The numbers go into
  ARCHITECTURE §7.5

---

## Wave 20 — Server blackout: "the mail goes on without the server"

A linked device keeps its one profile. Per account, the user may also keep the username and password on the device,
typed there and never sent to the server. While the server is unreachable, those accounts go direct: the device
syncs, runs the server's rules and sends by itself, starting from its mirror, and goes back to the server on its own
when it answers. The server never hands a device a password or a username. Design notes in
[`docs/requests/2026-12-26-server-blackout.md`](docs/requests/2026-12-26-server-blackout.md); ADR 0017 *Amendment 3*
is accepted (2026-12-28). All new text ships in the 8 languages.

**Exit criteria**
- With the server stopped, a linked desktop and a linked phone that hold credentials go direct without a question,
  fetch new mail, triage and send. When the server is back they return on their own and show the server's state.
- A device without credentials, or after *Remove from this device*, behaves as today: cached mail, queued triage.
- While the server answers, no device talks to the mail servers, even with credentials.
- With the server running but out of this device's reach, both sync without conflict: rules do no harm twice, and no
  message leaves twice.
- No device state holds a password or a username (a test pins it): devices store the e-mail address, the display name
  and the dail account ID.

- [x] RES-0 (S) [docs]: ADR 0017 *Amendment 3*: device credentials and direct mode, the situations of the design notes,
  the return, and the revoked-device caveat *(accepted by the user on 2026-12-28 with five answers: grace of 60 s and
  two failed dials; a changed endpoint or pin waits for a confirmation on the device; no agents in direct mode, unlike
  the design notes; offline on another protocol version; message IDs translated once at the return)*
- [x] RES-1 (M) [core][io]: `Account.login` (the username; missing means the e-mail address), kept on the server and
  left out of every device's state by `scope_state`; a golden profile and its migration (STORE-6); a test that device
  state carries no username and no secret *(`Account::username()` logs in; `login` is an argument
  of `add_account` and `update_account`, a `Secret`, and `dail account add --login`; no form asks for it yet. The
  engine hides it in failure texts (`app_core::login`), and a device refuses to send it to a server too old to know it
  (`hello.features`). No migration step: the field is optional, so older profiles open unchanged; golden profile
  `v0.1.17-login`. Tests: `app-core/tests/it/scoped.rs`, `accounts.rs`, `app-testkit/tests/it/remote_accounts.rs`;
  replay `account_login.jsonl`. ARCHITECTURE §4)*
- [x] RES-2 (M) [core][sync][front]: `set_device_credentials` and `forget_device_credentials` (`UserOnly`,
  `Placement::Client`, never on the wire: a test), stored in the device's `SecretStore`, one test login on entry;
  `set_password` from a device offers to keep the new password too; a revoked device or an account leaving its scope
  deletes them; agent access, reach, actions; a replay fixture *(core `engine/credentials.rs`, keyring entry
  `device/<link>/<account>` holding both; a refused login keeps nothing, a mail server that is away keeps them untested;
  `ERR215` keeps device-only commands off the link; a revoked device forgets the whole link (`ERR216`,
  `status.revoked_by`). Reach: *Remove from this device…* and, after *Change the password*, *Keep it on this device
  too* on every front end; the first credentials only through `dail account password --this-device` until RES-5's form.
  Tests: `app-core/tests/it/credentials.rs`, `app-testkit/tests/it/device_credentials.rs`; replay
  `device_credentials.jsonl`. ARCHITECTURE §4)*
- [x] RES-3 (M) [core]: direct mode per account: lifted from mirror mode when the device holds credentials and the link
  has been offline for the grace period; sync from the mirrored cursors; rules on fetch; the offline queue's entries of
  direct accounts run directly and leave it; rule, account and device commands queued or refused as offline; *send
  later* refused with a reason; the server's scheduled sends never sent; replay fixtures
- [x] RES-4 (M) [sync][host]: the direct connections from the mirrored endpoints, the device credentials and the
  account's trusted certificates; the server probed meanwhile; the return without asking after `hello` and a full
  resync: finish direct ops and sends, take the server's state, switch
  *(core `engine/returning.rs`, runtime `Returns` in `app-sync/src/link.rs`, logins in `live.rs`; no control of its
  own: the states show with RES-5. Tests: `app-core/tests/it/direct.rs`, `app-testkit/tests/it/direct.rs`,
  `app-sync/tests/it/live.rs`; replay `direct_return.jsonl`. ARCHITECTURE §4)*
- [x] RES-5 (M) [front][gui][tui][mobile][kt][ios]: per account *On the server only* / *Also on this device* and
  *Remove from this device*; the credentials dialog (username and password; host, port and security shown; an endpoint
  changed since last time flagged; inherited certificate pins listed); the link chip and account rows say *Direct*;
  *Password needed on this device*; the *Revoke…* confirmation and *Also on this device* say that a device that
  never connects again keeps the passwords typed on it, so a lost one needs new passwords at the provider
- [x] RES-6 (M) [sync][tk]: scripted tests of the design notes' situations: server down with and without
  credentials, split brain with rules and sends on both sides, a flapping link, a wrong password, credentials removed
  while direct, the return *(`app-testkit/tests/it/blackout.rs`; ADR 0017 lists the tests of each situation. With it the
  user's decision of 2026-12-29: no account goes direct before the first dial of a run is answered)*
- [ ] RES-7 [user]: live check with `ai@darii.net`: stop `dail serve` on the home server, the desktop and the phone go
  direct, read, triage and send, start the server, both return

---

## Roadmap — future waves (unordered within themes)

**Responsiveness** (review of 2026-12-21)
- FLOW-23 (L) [sync][io][core]: text before attachments: `BODYSTRUCTURE` first, then the text parts, and the
  attachments when opened or saved. The blob is the raw RFC 822 message today, so this needs an ADR

**Touch** (review of 2026-11-11, P2)
- TCH-10 (M) [mobile][kt][ios]: search apart from the palette: its own field with recent searches and the filter chips,
  and the palette as its own entry. Decide with the user first: one entry is simpler, two are what phone users expect
- TCH-11 (S) [core][mobile][kt][ios]: the two list swipes as settings (archive, trash, read or unread, move, none)
- TCH-12 (S) [kt]: app shortcuts (Compose, Search) and the unread widget (Wave 4's stretch item)

**Accounts & protocols**
- OAuth2 XOAUTH2 for Gmail and Microsoft 365 (loopback redirect flow, token refresh in keyring)
- Native Gmail labels (`X-GM-LABELS`, `X-GM-THRID`); optional Gmail API backend
- JMAP backend (Fastmail, Stalwart) with push
- Exchange/M365 via Graph API

**Dependencies**
- hayro back to crates.io once a release carries the fixes; drop the vendored `hayro-postscript` once upstream reads
  `<<`/`>>` without recursion (`vendor/README.md`, ADR 0012)

**Automation (ArtCraft dividends)**
- Rules engine: Wave 12 (ADR 0015)
- Macros: record a slice of the command log, replay with parameters; bind to keys/palette
- Snooze, scheduled send, follow-up reminders (all `Ctx`-timed, deterministic)
- Templates/snippets with variables

**AI / agent features** (bring-your-own model through MCP; nothing hard-wired)
- Thread summaries, triage suggestions (archive/label/reply-needed) shown as reviewable proposals
- Reply drafting via MCP sampling; the user edits and sends
- Natural-language search → query language translation
- Agent-proposed rules ("you always archive X") produced as a reviewable rule draft
- Compact MCP tool profiles for small models: a few tools, short descriptions, small results (on-device Gemma 4 gets
  4k–10k tokens of context, dail's full tool list is ~22k; `docs/plans/2026-10-22-android.md` §4.7)
- Cross-device approvals: approve the desktop agent's send requests from the phone (the request travels with the
  draft's server copy in Drafts; needs its own design and threat review)

**Security & trust**
- OpenPGP sign/encrypt/verify (`pgp` crate, pure Rust); Autocrypt
- S/MIME
- DKIM/SPF/DMARC/ARC verdict display (`mail-auth`), lookalike-domain and phishing warnings
- One-click unsubscribe (RFC 8058 `List-Unsubscribe-Post`)
- At-rest encryption of the local cache (key in keyring)

**Ecosystem**
- ICS invites: parse, render, RSVP; CalDAV calendar view
- CardDAV contacts sync
- Import/export: mbox, Maildir, `.eml`; migrate from Thunderbird
- Plugin API over the command bus (out-of-process, JSON-RPC)

**Platforms**
- macOS build (Keychain via `keyring`)
- iOS parity after Wave 5: the composer, background refresh, notifications, the share sheet and the App Store are
  Wave 17; iPad multi-column, keyboard shortcuts and Files stay here
- Android releases on Google Play and F-Droid: Wave 11
- winget, apt, Homebrew and Flathub: Wave 16
- Android agent channel: AppFunctions for the system assistant once Gemini's integration opens; MCP on the phone only
  once a mobile MCP client can use a compact tool profile
- `dail serve`: headless daemon exposing the command bus over WebSocket JSON-RPC + HTTP MCP
- Web/PWA client in the browser on top of `dail serve` (revisit egui-wasm vs a DOM UI such as Dioxus then; restore the wasm gate for `app-core`)
- Direct-JMAP serverless web mode
