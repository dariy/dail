# 0017 — Self-hosted server: `dail serve` and remote profiles

- Status: proposed
- Date: 2026-11-20
- Plan: `ROADMAP.md`, Wave 18 (SRV-0 to SRV-8, SRV-QR1 to SRV-QR3)

## Context

Sorting rules, polling and scheduled sends run only while a dail is open (ADR 0015: "rules run in dail"). The plan was
to export rules as a Sieve script (SET-9). Neither reference provider offers ManageSieve (Hostinger and Gmail, probed
2026-11-04), so that export would help only self-hosted Dovecot users. Every device also repeats the same work: each one
syncs, runs rules and holds the account passwords.

Self-hosters and users with a home server or a VPS often already run an always-on machine on a private network such as
Tailscale. A dail on that machine could do the work for every other device. Three shapes were considered:

1. **An IMAP and SMTP server in front of dail's cache.** Any mail client could use it. But it means writing an
   IMAP4rev1 server (UIDs, UIDVALIDITY, IDLE, flags, MOVE, CONDSTORE), which is many times the size of the other two
   options. dail's own features (approvals, undo, receipts, the registry) would not cross it.
2. **An effect-level proxy.** Each device keeps its own engine and forwards its network effects to the server. Two
   engines would then decide about the same mail, and keeping them consistent is the hard part.
3. **The command bus over the network.** The server runs the only engine that talks to mail servers. Devices send it
   `Command`s, as `dail tui` and `dail mcp` already do to a GUI over the profile socket (ARCHITECTURE §5.4).

## Decision

Shape 3, with offline use on the devices from the first version.

### The server (A)
- `dail serve [--listen <addr:port>]… [--advertise <host>] [--allow-send]` owns a profile headless. It runs a live
  session (sync, rules, retries, IDLE, the outbox, scheduled sends) and the local profile socket, and logs through
  `tracing`. It has no GUI. It never updates itself unless the user runs `dail update` there.
- Any listen address is allowed, because the transport is always TLS with a device token. Addresses that are neither
  loopback, private (RFC 1918), CGNAT (`100.64.0.0/10`, Tailscale) nor ULA get a warning.

### Transport and authentication
- TLS always, one code path, even inside Tailscale. The server's P-256 key is generated once into `<profile>/serve/`
  with user-only permissions. Its self-signed certificate is built with RustCrypto's `x509-cert` and signed with `p256`,
  which is already a dependency. `rcgen` is not used: its key generation needs ring or aws-lc (AGENTS.md §5). The
  server side uses `tokio-rustls` with the app-tls provider (ADR 0003, 0014).
- Clients pin the certificate's SHA-256 fingerprint. They never consult web roots for the server.
- **Pairing.** `start_pairing {role, name}` (UserOnly; also `dail serve pair`) creates a single-use code: 8 base32
  characters, valid 10 minutes. After five wrong attempts per minute from one peer, the code is burnt. The code
  appears in the receipt and never in state. Exchanging it returns a device token of 32 bytes from `getrandom`. The
  device keeps the token in its OS keyring behind a `SecretRef`. The server keeps only the token's SHA-256, with the
  device ID, name, role and times, in `config.toml` `[[serve.devices]]`. `revoke_device` is Destructive and UserOnly.
- **QR code.** The code is also shown as a QR code of the URI
  `dail://pair?v=1&h=<host>&p=<port>&c=<code>&fp=<sha256 hex>&n=<name>`. The QR code appears in the terminal
  (half-blocks), in the TUI, and in the GUI's *Pair a device…* dialog, so a phone can be paired from any connected
  desktop. Phones read it through a `dail://pair` deep link (from the system camera) or through an in-app scanner:
  CameraX with `zxing-core` on Android (pure Java, no Play services), and AVFoundation on iOS. The raw string goes to
  Rust, and `app_front::pairing::parse_uri` validates it strictly as untrusted input. The matrix comes from the pure-Rust
  `qrcode` crate without its `image` feature, in `app_front::qr`. This adds the dependency edge `app-cli ← app-front`.
- **Roles.** A `user` device may claim the `gui`, `tui`, `cli` and `batch` origins, so a remote GUI can approve. An
  `agent` device may claim only `mcp` (`mcp_allow_send` when the server runs `--allow-send`). The agent policy
  (ADR 0002) and approvals apply on the server unchanged.

### Protocol
The newline-delimited JSON-RPC 2.0 of the profile socket, generalized over any byte stream:
- `hello {token, protocol, client_version}` comes first. In version 1 the protocol numbers must match exactly.
- `submit {origin, command, request_id, seed}`. `seed` is the client's `id_seed`, so IDs created offline (a draft) are
  the same on the server and later commands still name them. `request_id` makes a resend after a dropped connection
  harmless: the server answers the last 1024 per device from memory.
- `preview` and `flush` (as today), `state` (a snapshot with a `revision`), and `watch {since}`. `watch` sends
  `changed {revision, diff}`, or `resync` when the client is too far behind or the server restarted.
- `blob {id}` for bodies and attachments, and `put_file` for files attached on a device.

### The device (B)
- A **remote profile**: `config.toml` `[remote] host, port, fingerprint, token`, and no accounts. A config with both
  is refused.
- B runs its own engine over a **mirror** of the server's state. The engine gains two pure pieces:
  - `Command::placement()`, an exhaustive match. `Server` covers mutations, outbound, destructive, account and rule
    commands, and searches. `Client` covers every `View` command (each device keeps its own view) and update commands
    (they concern the device's own binary). Commands with local paths are `ServerWithUpload` (`attach_file`) or
    `ClientWithBlob` (`save_attachments`).
  - `StateDiff` (`diff`, `apply`; `view` excluded) and `Event::RemoteSynced`, ingested through the existing second
    entry point. The Core Law keeps exactly two entry points.
- **Mirror mode.** While `state.link` is set, B applies server commands locally at once (optimistic) but emits no
  network effects. The server's next diff overwrites the result. Rules, polling and scheduled sends run only on the
  server.
- **Offline.** Commands are queued in `state.link.queued` (persisted) and replayed in order on reconnect, before the
  snapshot is taken (so the snapshot already holds them, and takes back only what the server refused). A rejected command becomes `state.link.rejected`, visible like any other problem (AGENTS.md §4).
  Destructive and UserOnly account commands are refused offline with a new error code instead of being queued.
  Outbound commands are queued, and the server applies its undo window when they arrive.
- **Bodies offline.** B caches blobs in its own store and pre-loads the newest bodies through `blob`.

## Consequences

- Rules, polling and scheduled sends run all the time for users with a server, on every provider, without Sieve.
  SET-9 is postponed, not dropped.
- Passwords live on the server only. A phone holds a revocable device token, so a lost phone is one `revoke_device`.
- Every front end gets the remote mode from one `Connection::Remote`, because they all reach a session through
  `Connection` and `Bridge`.
- dail now listens on the network. The attack surface is TLS, `hello` with a 256-bit token, and pairing with
  rate-limited single-use codes. A stolen token can do what its role allows until it is revoked. A user token can
  approve sends.
- Only dail can be a client. Other mail clients keep using the mail servers directly.
- New dependencies: `x509-cert` (with `der` and `spki`) and `qrcode` (`rqrr` for tests only). On Android, CameraX and
  `zxing-core`. Each is checked against `deny.toml` or the Gradle licence allowlist when it is added. Their exact
  feature sets are confirmed in SRV-3 and SRV-QR1.
  - SRV-3: `x509-cert` 0.3 with `default-features = false, features = ["builder", "std"]` (`der` and `spki` through
    its re-exports, not as direct dependencies), `p256` with `pkcs8` in app-sync, and `base64ct` (`alloc`) for the wire.
  - SRV-5a: `[remote]` in `config.toml` is the source of truth for the link (`state.link.server` mirrors it; the engine
    writes it through `PersistDelta::Remote`). A forwarded command returns the server's receipt; a refusal of what the
    mirror applied resets the mirror to a fresh snapshot. Until SRV-5b the runtime is online only: a server command
    while the link is down is refused with `ERR212` and nothing is applied (ARCHITECTURE §5.6).
  - SRV-QR3: CameraX 1.7.0 (`camera-core`, `camera-camera2`, `camera-lifecycle`, `camera-compose` for a Compose
    preview; not `camera-view`, which brings `camera-video` and media3) and `com.google.zxing:core` 3.5.4, all
    Apache-2.0, with checksums in `verification-metadata.xml`. `camera-core` ships two AOSP-built JNI libraries
    (`libimage_processing_util_jni.so`, `libsurface_util_jni.so`) that CameraX loads itself, so they join
    `PREBUILT_ALLOWLIST` beside Compose's graphics-path one, each with its reason (AGENTS.md §5); like it, they come
    from Google's Maven repository, which F-Droid accepts for AndroidX. `android.permission.CAMERA` is asked for only
    when the scanner opens. iOS uses AVFoundation, and its camera prompt is the app's first localised resource
    (`InfoPlist.strings` in seven `.lproj` folders, written from the i18n table).
- The wire format is public API like `Command` JSON (AGENTS.md §5): versioned through `hello.protocol`.

## Amendment 1 — accounts from devices (2026-11-21, proposed)

Plan: `ROADMAP.md`, Wave 18.5 (SRV-14 to SRV-17; renumbered from SRV-9 to SRV-12, whose numbers Wave 18 had used).

### Context
The mail accounts live on the server. A paired user device can already send the account commands (`add_account`,
`update_account`, `set_password`, `set_identity`, `remove_identity`, `remove_account`, `test_account`,
`discover_servers`), because they are Server-placed and a `user` role may claim the `gui`, `tui`, `cli` and `batch`
origins. But two things are missing:

1. **A bug.** The wire form of a command (`wire_command`, app-sync) restores the real value of a `Secret` only for
   `add_account`. `set_password` therefore reaches the server, or the owner of a local profile socket, as the literal
   text `<redacted>`, which would then be stored as the password. The local socket has had this bug since Wave 1.
2. **No choice per device.** Every device mirrors every account. A user wants, for example, a phone to carry 3 of the
   server's 5 accounts while the desktop carries all 5.

A device keeping accounts of its own next to the server's (a hybrid profile) was considered and left out: it would
undo the rule that only the server talks to mail servers, and with it mirror mode, the offline queue and the
"passwords only on the server" guarantee.

### Decision
- **Secrets on the wire.** Every `Secret` field of a `Command` is carried by the wire form. The commands that hold one
  are named by an exhaustive match (no `_ =>`), so a new one cannot be forgotten. Receipts, logs and replay files keep
  `<redacted>`.
  Secrets travel one way only, from a client to the server (or to the owner of a local profile socket). Nothing the
  server sends to a device carries one: receipts, `state`, `watch`, approvals and errors keep `<redacted>` by design,
  and a test pins it. The only other place a secret goes is the server's own connection to a mail server.
- **Account scope per device.** `Device` gains `accounts: AccountScope` (`All` | `Only(set of AccountId)`), kept by the
  server in `state.devices` and in `config.toml` `[[serve.devices]]` (`accounts = [..]`; missing means `All`, so
  existing servers keep their behaviour).
  - `set_device_accounts {device, accounts}` sets it: UserOnly, Server-placed, refused offline. A device learns its own
    `DeviceId` from the `hello` answer (`state.link.device`).
  - `start_pairing` takes an optional `accounts`, so a phone can be paired with its scope chosen in advance.
  - An account added from a scoped device joins that device's scope. Other scoped devices do not get it.
- **The server enforces the scope.** It is not only a filter on the screen:
  - `state`, `watch` diffs, `blob` and search answers for a device contain only its accounts and what belongs to them
    (mailboxes, threads, messages, drafts, outbox, approvals, per-account status). A change of scope sends that device
    a `resync`.
  - A command from a device that names an account outside its scope is refused with a new error code.
  - The device drops the mirror and the cached bodies of an account that leaves its scope.
  - So an `agent` device limited to one account can neither read nor act on the others. A `user` device can widen
    its own scope, so for user devices the scope is a choice of what to carry, not a security boundary.
- **Front ends.** *Devices* in settings gets an account checklist per device. A linked device gets *Accounts on this
  device* in its Accounts settings, and the *Pair a device…* dialog offers the choice. The account controls of a
  linked device act on the server's accounts, and say so.

### Consequences
- A phone stores, downloads and pre-loads only the accounts it carries. A lost phone exposes fewer accounts.
- `watch` computes a diff per scope instead of one for every watcher, and the server keeps one previous state per
  scope.
- The wire protocol gains the scope in `hello`'s answer and in `state`/`watch`. Protocol version 1 is not yet
  released, so it stays 1. After the first release, a change like this needs version 2.
- Rules, polling and scheduled sends still run for every account on the server, whatever the devices carry.
- SRV-15 settled the core side: `AccountScope` is `"all"` or `{"only": [ids]}` in JSON (sorted), and
  `accounts = [..]` in `config.toml` (missing is all, an empty list is none). The engine learns which device added an
  account from `Ctx.device`, set by the server for an authenticated submission (and kept in the audit log), not from
  the command. `set_device_accounts` is a Mutation outside the undo history, because `undo` is open to agents. A removed
  account leaves every scope. `ServeHub` stores a scope through `Effect::SetDeviceAccounts`, like a revocation.
- SRV-16 settled the enforcement. The projection a device sees (`app_core::scope_state`) is decided field by field:
  the mail collections keep the carried accounts' entries; every device stays listed, each `only` scope cut to the
  carried accounts (no other account's ID shows); the settings, the synced document and the rules are server-wide,
  but the settings account, the pinned and hidden mailboxes and the settings sync's source account show only when
  carried; the per-account status (sync, searches, certificate offers, and what names a carried mailbox, message or
  draft) is cut to the carried accounts; the server-wide status (keyring error, next poll, discovery, the server's
  own) stays. Which accounts a command reaches is an exhaustive match in app-core (`Command::account_reach`), next
  to `placement()`; `undo` and `redo` reach what they would apply. A command from a scoped device that names an
  account it does not carry, or an ID the server lacks, is refused with `ERR015` (`error_015_outside_device_scope`):
  one refusal for both, so it does not tell an agent whether something exists in another account. Rule edits act on
  every account, so they need a device that carries every account. `sync_now {}` and `retry_pending_ops {}` act on
  the carried accounts only. A scoped device's queries and its `client` commands run on the projection, so their
  answers hold only what it carries, and its preview runs as its submission would. `watch` keeps one feed per scope;
  a change of a device's scope moves its watch to the new scope with a `resync`. `blob` answers `null` for a body
  no carried message names. On the device, an account leaving the mirror drops its cached bodies
  (`PersistDelta::BlobsDropped`), and a queued command for it is refused on replay with `ERR015` (a problem, like any
  refusal).
- SRV-17 settled the front ends (`app_front::scope`). A device's checklist is *Every account* (ticked is `all`, which
  also takes accounts added later; unticked is exactly the accounts there are now), then a box per account (unticking
  one under `all` keeps the others). Another device's checklist can be changed only on the server itself or on a device
  that carries every account: a scoped device sees the other scopes cut to its own accounts, so a change from there
  would silently drop the accounts it does not see. There the checklist is read-only: the device's row says
  *Accounts: Every account* or *Chosen accounts*, with the reason. A device the server has not named yet counts as
  not carrying every account. *Accounts on this device* (a device of the user only) edits its own entry, which is
  never cut; on a scoped device it lists the accounts it carries, and *Every account* is how it widens. While the
  link is not online the boxes are drawn disabled with the reason (`set_device_accounts` is refused offline). The
  *Pair a device…* dialog of the GUI and the TUI has the same checklist, *Every account* by default; the palette's
  `start_pairing` and phones (which pair no devices) keep `all`. A scoped device shows the rules without their edit
  controls and says why. On a linked device the Accounts settings start with *These accounts live on <server>;
  changes apply there.*

## Amendment 2 — bodies the device holds (2026-12-23, FLOW-14)

A query for the server goes to the server while the link is online (*The device (B)*). One exception: `get_thread`
and `get_message` with `include_body` are answered by the device's mirror when every message they return has its
body `fetched` in the mirror and that body is in the device's own store (pre-loaded, or downloaded there, as for
`save_attachments`). A body the server's answer carried is not kept in the store, so it does not count. The answer
is the one the server would give: the same engine query and the same body parse (`app_sync::bodies`). The query
runs with the caller's origin, after the same check of the origin against the device's role. An origin that only
the server can accept (`mcp_allow_send`, which depends on its `--allow-send`) always goes to the server. A query changes
nothing, so the server's audit log misses nothing it would replay; the device's own log records the query. If a body
is missing from the store, the query goes to the server, which downloads the body if it does not have it either. A
paired phone then opens what it holds with no round trip, no parse on the server and no parsed document on the
network (docs/reviews/2026-12-21-mobile-responsiveness.md, F13).

## Amendment 3 — device credentials and direct mode (2026-12-28, accepted)

- Status: accepted by the user on 2026-12-28 (RES-0), with the answers at the end.
- Plan: `ROADMAP.md`, Wave 20 (RES-1 to RES-7). Input: `docs/requests/2026-12-26-server-blackout.md`, cited below as
  *notes*, with its situations as S1 to S14.

### Context
A linked device reaches its mail only through the server. While the server is away the device shows cached mail and
queues triage (*Offline*), but it gets no new mail and sends nothing. The user wants the mail to go on, without a
second profile for the same mailbox.

Two sentences of this ADR stand in the way: "Passwords live on the server only", and "the server runs the only engine
that talks to mail servers". The intent of the first is narrower: the server never hands credentials to a device. A
password the user types on a device leaks nothing.

What the code does today, where it matters here:
- `Engine::mirror` (`app-core/src/engine/link.rs`) is the one place where a mirror drops effects: it keeps those with
  `Effect::is_device_local`. The bookkeeping of a dropped effect stays (an op is `running`, a draft is `sending`).
- `[remote]` profiles already open over a full `LiveBackend` (`Session::open_remote`, behind `RemoteBackend`), so a
  device has the IMAP and SMTP code. It never gets an effect for it.
- The mirrored `Mailbox` holds the sync cursors (`uid_validity`, `uid_next`, `highest_modseq`), and `Account` the
  endpoints, identities and `trusted_certs`.
- The link task (`app-sync/src/link.rs`) dials for ever with a back-off of 1 s to 60 s. Each dial sets the status to
  `connecting` and each failure to `offline`, so the status alone does not say how long the server has been away.
- `Account.email` is also the login (`imap_login`, `smtp_login`), and `scope_state` returns the state unchanged for a
  device that carries every account.
- `Account.secret` is `account/<account id>`, and a mirror holds the server's account ID.

### Decision

#### Credentials on a device
- **The rule.** Nothing the server sends to a device carries a password or a username. A device may keep, per account,
  a username and a password that the user typed on it. They never travel to the server.
- **`Account.login`** is the username; missing means the e-mail address. It stays on the server. Every projection for a
  device leaves it out, also for the scope `all`, where `scope_state` returns early today. Receipts and previews for a
  device leave it out too. The argument `login` of `add_account` and `update_account` is a `Secret`, so the exhaustive
  `wire::secrets`, the redacted logs and the rule "never in the offline queue" cover it. A mirror that applies such a
  command does not store it. Failure texts may quote a server's answer, so the login
  is taken out of them (`<username>`).
- **Two commands.** `set_device_credentials {account, login?, password}` and `forget_device_credentials {account}`, both
  `UserOnly`, `Placement::Client` and `OfflinePolicy::Local`. `login` and `password` are `Secret`s. `RemoteClient`
  refuses to send a `Client` command, and a test pins it. The local profile socket does carry them, as it carries
  `set_password`: it ends on the same machine, and the CLI needs it for channel parity.
- **Storage.** One `SecretStore` entry per account holds the username and the password together, so they cannot get out
  of step. Its `SecretRef` is new: `device/<link id>/<account id>`, with the link ID of the device token. The mirrored
  `Account.secret` must not be used: with a server and a device profile on one machine, both would name the same
  keyring entry, and *Remove from this device* would delete the server's password.
- **What is remembered in the clear** (`config.toml`, under `[remote]`): the accounts that have an entry, and for each
  the endpoints and certificate pins the user confirmed. It is there, not in `state.redb`, so that a rebuilt store
  still knows which entries to delete. No username is in it.
- **One test login** runs from the device when the credentials are typed, also while the server answers. A refused
  login keeps nothing. If the mail server cannot be reached, the credentials are kept and shown as not tested.
- **Who may hold them.** Only a device with the role `user`. An `agent` device holds none, because the server's agent
  policy and approvals are its boundary.
- **Per account** the user sees *On the server only* or *Also on this device*. When `set_password` from a device
  succeeds and the device holds credentials for the account, the front end offers to keep the new password too.
- **Deleted** by `forget_device_credentials`, when the account leaves the mirror (removed, or out of the device's
  scope), by `disconnect_server`, and when the device learns that it is revoked.

#### When an account is direct
- Direct mode is per account and kept in `state.link`. An account is direct when, and only when, the device holds
  usable credentials for it **and** the server has been unreachable for the grace period. Nobody is asked.
- **Grace.** The link records when it went down (`down_since_ms`) and how many dials failed since. An account goes
  direct after 60 s and at least two failed dials. `Connecting` does not reset the count; a `hello` that succeeds
  does. The engine decides on a `Tick`, from `Ctx::now_ms`, so a replay reproduces it.
- **Unreachable** means that no server with the pinned certificate answered: no route, a timeout, or another
  certificate. An attacker who can present another certificate can also drop packets, so this gives him nothing new.
  A server that answers and refuses is reachable. `Event::LinkFailed` therefore gets a reason (`unreachable`, `refused`,
  `revoked`); today the runtime flattens the JSON-RPC code of `hello` into text.
- `down_since_ms` and the direct accounts are persisted with the offline queue (`OfflineQueue`, new fields with serde
  defaults; the golden profile `v0.1.9-remote` must open). A phone's short background check can then go direct, and a
  device restarted in direct mode still does the return below.

#### What the device runs
- `Engine::mirror` keeps an effect of a direct account if a second exhaustive match, next to `is_device_local`, says
  so. **Yes:** listing, envelopes, flag resyncs, bodies, older messages, IDLE, remote ops, folder changes, draft saves
  and deletes, reading a server draft, IMAP search, SMTP, `drop_preloads` and `promote_envelopes`. **No:** the account's
  password entry, the settings blob (ADR 0015), discovery, the server's full-text index, and everything about devices.
  The effects keep their classes and lanes (ADR 0018).
- **The switch.** The account starts from the mirror: same IDs, same cursors. The engine first resets the account's
  stale bookkeeping, as `Engine::new` does after a restart (ops `running`, drafts being saved, searches and bodies in
  flight). A body the state calls `fetched` but the device's store lacks is fetched from IMAP when it is opened.
- **Logins.** The effects of a direct account name the device's `SecretRef`, and the runtime reads the username and the
  password from that entry. So no state and no effect holds the username.
- **The offline queue.** An entry made offline for direct accounts leaves the queue, and the pending ops it created in
  the mirror run directly. An entry that names direct and other accounts is split. Server-wide entries (settings,
  pins, rules) stay queued. A queued `send_draft` starts its undo window at the switch.
- **An entry the server may have run.** A command can be queued because its answer was lost (`Event::Requeued`), or the
  connection can break during a replay. Such an entry is marked before it is sent. Flags and moves run directly all the
  same, because doing them twice changes nothing. A send, a copy or the creation of a folder does not: it stays
  queued, and the server answers it from its memory of request IDs. Without this mark a message could leave twice.
- **The server's own work** is not taken over. The mirrored pending ops the server created still show their effect,
  but only the server runs them. A mirrored draft with a send of the server's (`send_at` or `sending`) is locked on the
  device until the return.
- **Sends.** A send within the undo window goes out from the device. There is no *send later* command today:
  `send_draft` has only the undo window. The rule for a future one is decided here: in direct mode it is refused with
  the reason that scheduling needs the server, so a scheduled send has one owner.
- **Rules.** The device runs the mirrored rules on the mail its fetches add, as any engine does. ADR 0015 rules set
  flags and move, and leave out what is already done.
- **Refused or queued as offline today:** rule edits, account, device and settings commands. `sync_now`,
  `delete_folder`, `empty_trash` and `empty_junk` of a direct account run (with `confirm` where they need it): they were
  refused only because nothing could run them.
- **Agents.** The device's role still decides who may submit: a `user` device refuses `mcp`, as its server would. So no
  approval is created in direct mode. An approval that waits on the server is decided on the server only, else the
  same message could be sent from both sides.
- **Connections.** They count against the provider's limit together with the server's. FLOW-18's
  `PresetProfile::imap_connections` bounds the device's own (at most three).

#### The return
The link task goes on dialing in direct mode. When `hello` succeeds, linked accounts come back at once, as today. A
direct account returns on its own, step by step, and stays direct until the last step. While it is direct, the engine
ignores what the server's snapshot and diffs say about it, except that the account is gone (S11).

1. **Finish.** The device completes the account's running step, its pending ops and its sends within the undo window.
   New commands on the account still run directly. This step takes at most two minutes. An op that is not done by
   then becomes an entry of `link.rejected`, so it is visible and can be retried.
2. **The server catches up.** The device submits `sync_now {account}` and waits until that round has finished in the
   server's status. This is needed because a server that has just started answers with the state it had before it went
   down, and a snapshot of it would undo on screen what the device did. A round that fails, or takes over two minutes,
   does not hold the device: it switches, and the account shows the server's sync error.
3. **Drafts.** The device hands over the drafts it created, changed, sent or discarded in direct mode, with
   `restore_draft`, `update_draft`, `attach_file` (after `put_file`) and `discard_draft`. Draft IDs stay the same, so an
   open composer stays open. The last save wins.
4. **Switch.** The device takes a fresh snapshot, now with this account, clears its direct mark and its undo steps, and
   sends new commands to the server.

If the link drops during these steps, the account stays direct and the next `hello` starts them again. Each step can
be repeated without harm.

**IDs.** Mail that the device fetched itself has IDs the server does not know. At steps 3 and 4 the engine translates
them once, by the IMAP key `(mailbox, uid_validity, uid)`, else by `Message-ID`. A reply's draft needs it for the
message it quotes, and the open thread and the selection use it too. What has no match is reset.

### The situations

| # | Situation | Result |
|---|---|---|
| S1 | Server reachable, no credentials | Linked, as today. |
| S2 | Server reachable, credentials | Linked. The credentials rest. Only the test login when they are typed goes to the mail servers. |
| S3 | Server away, no credentials | Offline, as today: cached mail, queued triage. |
| S4 | Server away, credentials | Direct after the grace period, without a question. |
| S5 | Server running, but not reachable from this device | Direct, while the server syncs too: two IMAP clients of one mailbox. Rules do no harm twice, each send has one owner, the last save of a draft wins. |
| S6 | Link that comes and goes | The grace period delays the switch. The return is complete only at its step 4. |
| S7 | Server back | The return, without a question. |
| S8 | Credentials removed while direct | The account stops at once and is offline. Its unfinished ops and changed drafts go into the offline queue. |
| S9 | Wrong or changed password | *Password needed on this device*. The account is offline, and the login is not tried again until new credentials are typed. The runtime must tell a refused login from a failed connection by type, not by text. |
| S10 | Endpoints changed on the server meanwhile | The device cannot know, and uses the last mirrored ones. |
| S11 | Account removed, or out of the device's scope | At the next `hello` the device drops the account's mirror, bodies and credentials. Work it had not finished is lost, as today's queue is refused with `ERR015`. |
| S12 | Device revoked | See below. |
| S13 | Two devices direct at once | As S5. |
| S14 | Connection limits | As *Connections* above. |

### Security
- **A revoked device.** `hello` with an unknown token is refused with `NOT_AUTHORIZED`, over a connection whose
  certificate is pinned, so only the server can say it. The device then deletes the mirror, the offline queue and every
  credential it holds. **A revoked device that never connects again keeps the passwords that were typed on it, and goes
  on reading and sending mail in direct mode.** For a lost device, `revoke_device` is therefore not enough: change the
  password at the provider. The *Revoke…* confirmation and *Also on this device* say so. This weakens a consequence
  above ("a lost phone is one `revoke_device`"), which stays true only for a device without credentials.
- A server that lost its `[[serve.devices]]` gives the same answer, so its devices wipe themselves too. They must be
  paired again and the passwords typed again. This also happens when `config.toml` is restored from a backup older than
  the pairing, because the server keeps its key and with it the certificate the devices pin.
- **Local state is not vital** (decided by the user on 2026-12-29). The mail server holds the truth, drafts included: a
  dail server saves drafts there by itself. Offline work is an addition, synchronized when the link returns. So a device
  that the server no longer knows wipes itself, and its pending offline work goes with it: queued triage, drafts not
  yet saved to the mail server, queued sends. That is an accepted cost, also when nobody revoked the device and an older
  backup was restored. Two softer ways were considered and not taken: a server that remembers which devices it revoked,
  and a device that deletes only its credentials.
- **A server that lies.** A compromised server could mirror a hostile endpoint to collect a password. The credentials
  dialog shows host, port, security and the inherited certificate pins (ADR 0016), and flags what changed since the
  last time. The dialog alone is not enough: the server could change the endpoint after the password was typed. So
  credentials are bound to the endpoints and pins the user confirmed. If the mirror later names others, the account
  is not direct until the user confirms them on the device (answer 2).

### Alternatives considered
- **A second, standby profile** on the device: rejected by the user (two profiles for one mailbox).
- **The server sends credentials to its devices:** no typing, but one stolen token would give every password.
- **Direct whenever credentials exist, also while the server answers:** two sync engines all the time, and rules, drafts
  and connection limits to reconcile for no benefit.
- **The whole profile direct, not each account:** simpler, but accounts without credentials would lose the queue.

### Consequences
- With credentials, a device works through a blackout. Without them nothing changes.
- "Passwords live on the server only" becomes "the server never gives a password or a username to a device".
- Two engines may work on one mailbox (S5). A server that went down with pending ops runs them when it comes back, and
  can so undo a later change the device made to the same message. A message the user moved back to the Inbox in direct
  mode can be sorted again by the server's rules, because its new UID looks like new mail. Both are what two ordinary
  mail clients do.
- After a restart the server cancels its scheduled sends (`Engine::new`), and the draft says so. A send the server had
  accepted just before it went down is then sent by nobody until the user sends it again. That is the chosen side: it
  never leaves twice.
- `LinkState`, `LinkFailed`, `Account`, `OfflineQueue` and `[remote]` gain fields, all optional with defaults. The link
  protocol stays at version 1: a device sees nothing new. A device does not send `login` to a server whose
  `hello.server_version` is older than the field, because that server would ignore it.
- Every new text ships in all UI languages.

### Settled while building
- RES-1: the engine, not the runtime, takes the usernames out of failure texts (`app_core::login`, `<username>`), when it
  ingests the event: one place, covered by the replays. What the engine runs for a scoped device's query keeps the
  username (`carried_state`), and only what is sent leaves it out (`scope_state`). `hello` names `features`, with
  `account_login` for a server that knows the field; a device checks that instead of comparing versions, and refuses a
  `login` for an older server (`ERR213`). An empty `login` in `update_account` means the e-mail address again.

- RES-2: the login test and the write to the keyring are one effect (`store_device_credentials`), so nothing is stored
  before the answer. The account is written into `[[remote.credentials]]` before the effect runs: an entry that dail did
  not live to confirm can still be deleted. A missing `login` keeps the username the device has, else the e-mail
  address. The device learns its role from `hello` and keeps it in `[remote]`; before its first connection with this
  version it refuses credentials. A revoked device also deletes the cached bodies; it becomes a plain profile, and
  `status.revoked_by` says why until it is linked again or restarted.

- RES-3: the runtime says that it can connect directly (`direct_available`); without that no account goes direct, so the
  core is ready before RES-4 makes the connections and the return. What a queued command made is found by its seed,
  because IDs count up from it. Entries queued by an older version name no accounts and stay with the server. Every
  `mcp` command is refused while an account is direct, queries too. A draft cannot change between a direct account and
  one that is not. A server draft with attachments has its files on the server: the device cannot save or send it with
  them, and says so on the draft.

- RES-4: the return is a state of the account in the engine (`returning`), and the runtime only does what a step needs of
  the server and reports it right before the snapshot taken after it (`return_ready`). So two snapshots are taken: one
  after `sync_now`, which also tells which drafts the server really has, and one after the drafts. New ops, sends or
  folder changes in between start the steps over; typing in a draft does not, and what was typed is sent after the
  switch. Step 1 waits longer than two minutes for a send that has begun, because it may have left. An op of a rule
  that is given up has no entry in `link.rejected`: the server runs the same rules. An `undo` made in direct mode is
  kept as the commands it ran, because the server has no such step. What the device hands over is submitted as `batch`:
  a server takes no `runtime` from a device. A login refused for too many connections is no refused password.
- RES-4, a restart (decided by the user on 2026-12-29): `down_since_ms` and the failed dials survive a restart, as
  answer 1 says, but no account goes direct before the first dial of the new run is answered: it failed, was refused or
  timed out. The server may be back by then. After that answer the rule above applies unchanged, so one failed dial
  after an old outage is enough. An account that was direct when dail stopped waits too (`link.dialed`, not stored):
  what the user does meanwhile is kept, and nothing is asked of the mail servers. If the server answers, the device only
  finishes what it had not, without a sync of its own, and the account returns by the steps above. The first dial has
  a limit (`RemoteOptions::first_dial`, 30 s) that a nudge does not start over, so a dial that hangs cannot hold it.

- RES-5: *Password needed on this device* is for an account the user chose to keep here: its login was refused, nothing
  is kept, or the dail server names other servers or certificates than the confirmed ones (answer 2). An account without
  an entry is *On the server only* and asks for nothing (S3). The dialog starts with the e-mail address as the
  username; where the device keeps one already, which it cannot show, the field is empty and empty keeps it. The dialog sends nothing while the
  mirror's servers are not the ones on screen, and `set_device_credentials` carries the servers the user confirmed
  (`servers`): the engine refuses others (`ERR017`) before a login runs, so a change on the way is caught too. *Keep it
  on this device too* shows the servers and is offered only while they are the ones confirmed before.

### Tests of the situations (RES-6)
End to end means a dail server, its devices and the one fake mail server they share, in `app-testkit/tests/it/`:
`blackout.rs` and `direct.rs`. *core* is `app-core/tests/it/direct.rs`.

| # | Tests |
|---|---|
| S1 | `remote.rs`, `remote_offline.rs` |
| S2 | `device_credentials.rs`; `a_device_goes_back_when_the_server_is_up_again` (nothing is asked of the mail server after the return) |
| S3 | `without_credentials_the_account_is_only_offline` |
| S4 | `a_device_goes_back_when_the_server_is_up_again`, `a_draft_written_in_direct_mode_is_in_the_drafts_folder`; core `an_account_goes_direct_after_a_minute_and_two_failed_dials`, `it_needs_usable_credentials_a_user_device_and_a_runtime_that_can`; restarts: `a_device_restarted_*`, `a_dial_that_never_ends_does_not_hold_direct_mode` |
| S5 | `split_brain_rules_and_sends_do_nothing_twice`; core `each_send_has_one_owner`, `offline_work_leaves_the_queue_and_the_servers_work_stays` |
| S6 | `a_flapping_link_never_goes_direct`, `a_link_that_breaks_during_the_return_goes_back_to_direct` |
| S7 | `a_device_goes_back_when_the_server_is_up_again`, `two_direct_accounts_return_at_once`, `drafts_with_files_go_back_and_a_discarded_one_goes`, `a_server_that_cannot_sync_does_not_hold_the_device`; core for each step |
| S8 | `credentials_removed_while_direct_leave_the_rest_to_the_server` |
| S9 | `a_changed_password_waits_for_the_new_one`, `only_a_refused_login_ends_direct_mode`; `app-sync/tests/it/live.rs`, `a_refused_device_login_is_reported_and_not_tried_again` |
| S10 | `servers_that_changed_meanwhile_are_confirmed_before_the_next_time`; core `credentials.rs` |
| S11 | `an_account_removed_meanwhile_goes_with_its_credentials` |
| S12 | `a_device_revoked_while_direct_wipes_itself_when_it_learns_it`; `device_credentials.rs` |
| S13 | `two_devices_direct_at_once_meet_at_the_mail_server` |
| S14 | `app-sync/tests/it/user_connection.rs`, `a_known_limit_below_three_keeps_interactive_effects_on_the_shared_connection` |

### Answers of the user (2026-12-28)
The proposal asked five questions. The user accepted the proposed answer to each:
1. **The grace period** is 60 s **and** two failed dials, counted across restarts of the app. Two failed dials alone
   take only about three seconds, so a restart of the server would already switch.
2. **An endpoint or a certificate pin that changed after the password was typed** stops direct mode for the account
   until the user confirms it on this device. The other choice, to trust the mirror and only warn in the dialog, would
   let a server that lies collect a password it could not show in the dialog.
3. **Agents' sends are refused in direct mode**, as is everything else submitted as `mcp` on a `user` device. This departs
   from the design notes, which let the device approve them: an agent would get access exactly while the server is away.
4. **A server that answers but speaks another protocol version** is reachable, so the device stays offline and says
   that dail must be updated.
5. **Message IDs** are translated once, at the return. They are not derived from the IMAP key everywhere, which would
   change the identity of threads and stored rows.
