# dail — Design notes: working through a server blackout ("standby")

Recorded 2026-12-26 from a brainstorm with the user. Scheduled as `ROADMAP.md` Wave 20 (RES-0 to RES-9). These notes
are the input for ADR 0020 (RES-0); the ADR decides, and is accepted before any code.

## 1. The situation

`dail serve` runs on the tailnet and holds the accounts (ADR 0017). The desktop, the TUI and the phones are linked
devices: they mirror its state, send it commands, and hold no passwords. When the server goes down or the tailnet
cannot reach it, a device keeps reading cached mail and queues triage (SRV-5b), but it cannot fetch new mail or send.
For a long blackout (the home server is off, the VPS is down, the device is on a network without Tailscale), the
user wants to keep working against the real mail servers until the server is back.

## 2. Two modes

1. **Linked** (today, plus one addition). The device works through `dail serve`. While it is online it keeps a
   **standby seed**: everything a direct connection needs except usernames and passwords. That is each account's
   IMAP and SMTP endpoints (host, port, security), provider preset, identities and signatures, the certificates the
   account trusts (ADR 0016), the mailbox roles, the rules and the synced settings. The seed is refreshed on every
   `RemoteSynced` and is stored on the device. It holds no secret.
2. **Standby** (new). The server is unreachable. The user chooses *Work directly with the mail servers*. The device
   opens a **standby profile** built from the seed. For each account the user types the username and the password
   (the endpoints are filled in from the seed and shown). The standby profile syncs, runs rules and sends on its
   own, like any local profile, until the user goes back to the server.

The user switches by hand. The link chip suggests standby when the server has been unreachable for a while; it never
switches on its own, because standby asks for passwords.

## 3. Why a separate profile, not a hybrid one

A paired profile mixing mirrored and direct accounts was considered and rejected in ADR 0017 Amendment 1: it breaks
mirror mode (no network effects), the offline queue and "passwords only on the server". Today a profile is either
remote or local (`config.rs` refuses `[remote]` with accounts). A **standby profile** keeps both modes as they are
and tested:

- It follows SRV-10's companion profile (`<name>-local`): the standby profile is `<name>-standby`, created and
  refreshed by the runtime from the seed.
- The linked profile, its mirror, its offline queue and its token stay untouched while standby runs.
- The amendment it needs is narrow: in standby only, a password lives on the device, typed by the user, stored in the
  device's keyring (`SecretStore`: desktop keyring, Android Keystore, iOS Keychain), and never sent to the server.
  SRV-14's one-way rule still holds: nothing from the server ever carries a secret.

## 4. What the seed carries, and what it does not

| Carried (open information) | Not carried |
|---|---|
| IMAP and SMTP host, port, security; provider preset | usernames (`Account.email` is the login today, so the field is shown empty or as a hint only: see question 1) |
| identities, signatures | passwords, app passwords, device tokens |
| trusted certificates per account (ADR 0016) | the server's own pairing secrets |
| mailbox roles (special use) | other devices and their scopes |
| rules (`synced.rules`), synced settings | approvals, the audit log |

Only the accounts in the device's scope (Wave 18.5) are in its seed.

## 5. Rules

Rules are server-wide, mirrored, and run only on the server (`Placement::Server`). In standby they run on the
standby profile, on fetch, as on any local profile. ADR 0015's rules cannot forward or reply: every action is an
IMAP move, flag or label, so a rule that runs twice (once in standby, once on the server when it catches up) does no
harm. A move of a message that is already moved fails and is treated as done.

Edits: in standby the rules are read-only ("edit them on the server"), unless the profile uses ADR 0015's settings
folder, which merges per rule and would carry the edit to the server. Question 3.

## 6. Mail, sends and the outbox

- IMAP is the shared truth. Whatever the standby profile does (read, move, archive, delete, draft saves) reaches the
  mail server, and the server sees it on its next sync when it is back.
- New sends in standby go out through SMTP from the device. The Sent copy follows the preset ("SMTP saves Sent").
- Scheduled sends belong to the server and stay there. Standby shows them as waiting for the server and never sends
  them, so a message cannot leave twice.
- The linked profile's offline queue (triage made before the switch) stays queued for the server by default. A warm
  standby (§8) could replay it directly instead.

## 7. Going back

The standby profile keeps probing the server with the linked profile's endpoint and token. When the server answers,
it offers *The server is back: return*. Returning:

1. finishes what standby has in flight (its own op queue and outbox reach the mail servers, or the user is told what
   is left);
2. forgets the typed passwords, unless the user chose to keep them on this device for the next blackout;
3. reopens the linked profile, which resyncs; the server has caught up from IMAP in the meantime.

The standby cache can be kept for the next time, refreshed from the seed.

## 8. Cold and warm standby

- **Cold** (first step): the standby profile starts with an empty cache and fetches its initial window. Simple and
  safe. Costs a download on a phone.
- **Warm** (later): the standby profile starts from a copy of the mirror (same IDs, the bodies the device holds), then
  syncs like a profile resuming its own cache. Message identity is `(mailbox, uidvalidity, uid)` on the same mail
  server, so the mirror's IDs stay valid, but the engine makes new IDs from `Ctx::id_seed` on fetch, so a warm start
  needs the sync to match the existing rows by their IMAP key. If it does, the offline queue (server IDs) can replay
  into standby. ADR 0020 decides whether warm is in Wave 20.

## 9. Security

- **A server that lies.** A compromised server could put a hostile host in the seed and harvest the typed password.
  The password dialog shows each host, port and security; a seed endpoint that changed since the previous seed is
  flagged; TLS is checked as for any account (OS store, the account's pinned certificates). The certificate pins come
  from the same server, so the dialog lists pins inherited from it.
- **Split brain.** The server may be running while this device cannot reach it. Both then talk to the mail servers.
  IMAP handles concurrent clients; rules are idempotent (§5); scheduled sends stay on the server (§6). Nothing else
  is owned by one side only.
- **Agents.** Entering and leaving standby, and typing its passwords, are `UserOnly` (ADR 0002): they move
  credentials onto the device.

## 10. Out of scope

- POP3: dail has no POP3 today (autoconfig skips it). Standby covers IMAP and SMTP. POP3 would be its own item.
- Automatic switching without the user.
- Changing accounts (add, remove, endpoints) in standby: they belong to the server.

## 11. Open questions for the user

1. Username: the seed leaves it out, as asked. `Account.email` is the login today; may the dialog show the address as a
   hint, or must the user type it with no hint?
2. Passwords after return: forget by default, with *Keep on this device for the next blackout* as a choice?
3. Rule edits in standby: read-only, or allowed when ADR 0015's settings folder is in use?
4. Warm standby (§8) in Wave 20, or later?
5. How long unreachable before the link chip suggests standby: 5 minutes?
