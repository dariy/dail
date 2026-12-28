# dail — Design notes: working through a server blackout (direct access)

Recorded 2026-12-26 from a talk with the user. Scheduled as `ROADMAP.md` Wave 20 (RES-0 to RES-7). These notes are the
input for ADR 0017 *Amendment 3* (RES-0), which the user accepted on 2026-12-28. Where the two differ, the amendment
decides; these notes were brought in line with it on that day.

A first draft planned a separate standby profile. The user rejected it: two profiles for one mailbox give no benefit
and multiply things.

## 1. The rule

ADR 0017 says "passwords exist only on the server". The intent is narrower: **the server never hands credentials to a
device.** A password the user types on a device is no leak: it is the same as setting up the account there. So:

- Nothing the server sends carries a secret or a username (SRV-14's one-way rule, extended to usernames).
- A device may keep, per account, a username and a password the user typed on it. It keeps them in its own keyring
  (`SecretStore`: desktop keyring, Android Keystore, iOS Keychain). They never travel to the server.
- Each device stores, per account, only the e-mail address, the display name (`display_name`) and the dail account
  ID, plus the endpoints, preset, identities, trusted certificates, mailbox roles, rules and sync cursors it mirrors
  today. The **username** is not the e-mail address in general, so it gets a field of its own (`Account.login`,
  missing means the e-mail address), kept on the server and left out of every device's state.

## 2. One profile, two ways to reach the mail

A linked device keeps its one profile and its mirror. Per account:

- **Linked** (as today): the server talks to the mail servers; the device mirrors.
- **Direct**: the device talks to the mail servers itself, with the credentials it holds. It starts from the mirror:
  the same message IDs, the bodies it holds, and the mirrored sync cursors (`uid_validity`, `uid_next`,
  `highest_modseq`), so its first sync is incremental.

An account is direct when, and only when, the device holds credentials for it **and** the server has been unreachable
for a grace period: 60 s and two failed dials, counted across restarts of the app, so a short drop does not switch. A
server that answers but refuses the device (another protocol version) is reachable, so the device stays offline. No question is
asked: holding credentials is the user's consent. The device goes back to linked on its own once the server answers
again (§5).

Per account, the user chooses *On the server only* (no credentials on this device, never direct) or *Also on this
device* (credentials kept, direct while the server is away). *Remove from this device* deletes the credentials at
once; an account that is direct goes back to offline-linked (cached mail, queued triage).

## 3. What runs where in direct mode

| Work | In direct mode |
|---|---|
| Fetch, read, triage, drafts, search on the server | the device, directly |
| The offline queue (triage made before the switch) | entries of direct accounts run directly and leave the queue, so the server never replays them |
| Rules | the device runs the mirrored rules on mail it fetches. ADR 0015 rules cannot forward or reply, so a rule that also runs on the server does no harm; a move of a message already moved counts as done |
| Rule edits, account and device commands | queued for the server or refused, as offline today (`OfflinePolicy`) |
| Sends within the undo window | the device, through SMTP |
| *Send later* (a `send_at` beyond the undo window; no command does this yet) | refused with a reason ("scheduling needs the server"), so a scheduled send has one owner |
| The server's scheduled sends | stay on the server and are never sent by the device |
| MCP sends and approvals | refused: a `user` device takes no agent, as its server would refuse it. An approval that waits on the server is decided there (first planned: approved on the device itself) |

## 4. Situations

| # | Situation | What happens |
|---|---|---|
| 1 | Server reachable, no credentials on the device | Linked, as today. |
| 2 | Server reachable, credentials on the device | Linked. The credentials stay unused: the device never talks to the mail servers while the server answers, so there is one syncing client per account and nothing to reconcile. (Typing them runs one test login from the device.) |
| 3 | Server down, no credentials | Offline-linked, as today: cached mail, queued triage. |
| 4 | Server down, credentials | Direct after the grace period, without asking, unless an endpoint or a certificate pin changed since the password was typed: then it waits for a confirmation on this device (§6). |
| 5 | Server running but out of reach of this device only (split brain) | Direct, while the server also syncs. Both are ordinary IMAP clients of one mailbox. Flags and moves meet on the server through CONDSTORE. Rules are idempotent (§3). Sends have one owner each (§3). A draft edited on both sides keeps the last save, as with any two clients. |
| 6 | Flapping link | The grace period delays the switch to direct; the return waits for a full `hello` and resync (§5), so a link that drops again in between keeps the device direct. |
| 7 | Server back | Return without asking (§5). |
| 8 | Credentials removed while direct | That account stops at once and goes back to offline-linked. |
| 9 | Wrong or changed password | The direct account shows *Password needed on this device* and stays offline-linked. No retry loop locks the account. When the user changes the password from this device (`set_password` to the server), the device offers to keep the new one too. |
| 10 | Endpoints changed on the server while the device is out of reach | The device uses the last mirrored endpoints. |
| 11 | Account removed on the server, or out of the device's scope (Wave 18.5) | On the next sync the device drops the account's mirror and deletes its credentials. |
| 12 | Device revoked | On learning it, the device deletes the mirror and every credential it holds. A revoked device that never reconnects still holds the passwords the user typed on it: for a lost device, change the password at the provider. The amendment says this plainly. |
| 13 | Two devices direct at once | Two IMAP clients of one mailbox, as in situation 5. |
| 14 | Connection limits | Direct connections count against the provider's limit together with the server's (Gmail about 15). FLOW-18's preset data bounds the device's own. |

## 5. Going back

When the server answers, the device stays direct until the server's `hello` and a full resync of the direct accounts
have succeeded. Then it switches at once:

1. It finishes what direct mode has in flight: the running step, its pending ops (they hold IDs the device minted for
   mail it fetched itself, so they must reach IMAP directly) and its outbox within the undo window.
2. The server syncs those accounts (`sync_now`), because a server that has just started still has its old state. Then
   the device hands over the drafts it changed.
3. It takes the server's state for those accounts again (a full resync, as SRV-16 does on a scope change). IDs that the
   device minted are translated once, by the IMAP key, for the drafts and the view; what has no match resets.
4. New commands go to the server again.

Making message IDs a function of the IMAP key `(account, mailbox path, uidvalidity, uid)`, so that the device and the
server mint the same IDs, would make step 3 nearly free. It touches identity everywhere (threads, stored rows), so the
amendment decided against it.

## 6. Security

- **A server that lies.** A compromised server could put a hostile host in the mirrored endpoints and harvest the
  password the user types. The credentials dialog shows each host, port and security, flags an endpoint changed since
  the device last had credentials for it, and lists the certificate pins inherited from the server (ADR 0016). TLS is
  checked as for any account. The credentials are bound to the endpoints and pins the user confirmed: when the mirror
  names others later, the account is not direct until the user confirms them on this device.
- **Agents.** Setting and removing device credentials are `UserOnly` (ADR 0002) and placed on the device
  (`Placement::Client`): they must never reach the server's wire.

## 7. Out of scope

- POP3: dail has no POP3 today. Direct access covers IMAP and SMTP.
- Adding accounts on a device without a server: that is a local profile.
