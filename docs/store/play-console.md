# Play Console: drafted answers (STORE-19)

Drafts for the declarations STORE-22 submits. They follow the code as of 2026-12-28; check each against the app before
submitting, and update this file when the app changes what it does.

## Graphics

One set per store language in `fastlane/metadata/android/<language>/images/`, drawn by `cargo xtask store`:

| Field | File |
|---|---|
| App icon | `icon.png` |
| Feature graphic | `featureGraphic.png` |
| Phone screenshots | `phoneScreenshots/1.png` to `5.png`, in this order |
| 7-inch and 10-inch tablet screenshots | `sevenInchScreenshots/`, `tenInchScreenshots/`: `1.png` to `5.png`, in this order, the same in both |

Play recommends against device frames, and against added text on tablets. Neither is a reason to refuse a listing; both
can keep it out of Play's own promotions.

The words on the slides (`packaging/store/listing.json`) and on the banner are claims, and Play's metadata policy forbids
what the app does not do. What each rests on:

| Words | In the app | True today |
|---|---|---|
| Email at native speed. Powered by Rust. Instant startup, zero lag. | The engine is native code (`libdail.so`). STORE-23 measures the first frame on a phone | Yes; check the start with STORE-23 |
| Built-in encryption. End-to-end privacy without extra plugins. *Encrypted* on the banner | OpenPGP, Wave 21 | **No.** Upload slide 2 and the banner only with the release that has PGP-7. Slide 2 shows an ordinary message until then: shoot it again with the reader's badge |
| Zero clutter. A minimal interface made for reading and writing. | The reader | Yes |
| Open source. Local-first. Direct IMAP/SMTP. No trackers, no middlemen. *Open Source*, *No tracking* on the banner | MIT or Apache-2.0 on GitHub; mail is stored on the device; dail has no server of its own (`PRIVACY.md`), and the reader loads nothing remote by itself | Yes |
| Everywhere you work. Android, Linux, Windows, and iPadOS. | The releases | **Not iPadOS**: CI builds unsigned IPAs, no store has the app (Wave 17) |
| *No HTML* on the banner | The reader shows a message's HTML version by default, drawn as dail's own text | **No** |

## Data safety

- **Does your app collect or share any of the required user data types?** No.
  - Mail, contacts and account details are processed on the device and sent only to the mail servers the user adds.
    Google's definition excludes data sent to a server the user chose as the app's function, and data processed only
    on the device: dail has no server of its own. A user who links the app to a dail server (`dail serve`) runs that
    server themselves; the same rule applies.
  - The camera image of the QR code scanner is decoded on the device and never stored or sent.
- **Is all of the user data collected by your app encrypted in transit?** Not applicable (nothing collected); every
  connection to mail servers and to a dail server uses TLS, and plaintext is refused.
- **Do you provide a way for users to request that their data is deleted?** Not applicable: dail holds no data off the
  device. Uninstalling deletes everything on it.
- **Privacy policy URL:** <https://github.com/dariy/dail/blob/main/PRIVACY.md>.

## Foreground services

The manifest declares two types (STORE-14 removed `dataSync`):

| Service | Type | Declaration text |
|---|---|---|
| `SendService` | `shortService` | No declaration needed. Keeps a send alive from the undo window to the server's answer, at most 3 minutes. |
| `PushService` | `specialUse` (subtype "Keeps IMAP IDLE connections open so that new mail arrives as it comes") | The user turns on *Push* in Settings. The service holds IMAP IDLE connections to the user's own mail servers, which have no push API to replace them (FCM needs a server dail doesn't have). It shows a persistent notification with *Stop*; the periodic JobScheduler check stays as the fallback. Video: Settings → Background sync → Push, the notification, a new message arriving. |

If Play refuses `specialUse`, push leaves the Play build and stays on F-Droid (STORE-22).

## Content rating (IARC questionnaire)

- Category: Utility, Productivity, Communication or Other → **Communication**.
- Violence, sexuality, language, controlled substances, gambling: **No** for all.
- **Does the app allow users to interact or exchange content?** Yes: email between users. dail shows content from the
  user's own mail accounts; it has no social features, no public content and no user discovery.
- **Does the app share the user's location?** No. **Digital purchases?** No.

## Target audience and content

- Target age groups: **18 and over** (a general-purpose mail client; not designed for children).
- **Appeals to children?** No.
- Ads: **No ads.**

## App access

dail needs a mail account to show anything. Reviewer access: the dedicated reviewer mailbox of STORE-22 (never the
developer's own address), with its IMAP and SMTP servers and an app password, entered in *Add an account → Other
IMAP / SMTP*. The demo build is not uploaded to Play.

## Other declarations

- **Government app, financial features, health:** No.
- **News app:** No.
- **COVID-19 contact tracing:** No.
- **Permissions:** `INTERNET`, `ACCESS_NETWORK_STATE`, `FOREGROUND_SERVICE`, `FOREGROUND_SERVICE_SPECIAL_USE`,
  `RECEIVE_BOOT_COMPLETED` (re-arms the check and push after a reboot), `POST_NOTIFICATIONS` (new mail, failed sends;
  asked for at run time), `CAMERA` (only the QR code scanner that links the app to the user's own dail server; asked
  for when it opens, and the camera is optional hardware). xtask's `APK_PERMISSIONS` pins the list.
