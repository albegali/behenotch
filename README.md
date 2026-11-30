<p align="center">
  <img src="docs/logo.png" alt="BeheNotch logo" width="128" height="128">
</p>

<h1 align="center">BeheNotch</h1>

<p align="center">
  A warm, dark panel that grows out of your MacBook's notch — calendar, notifications,
  live meeting transcription, To Do, music, weather, screenshots and clipboard history,
  half a second away.
</p>

<p align="center">
  <img alt="macOS 14+" src="https://img.shields.io/badge/macOS-14%2B-black">
  <img alt="Apple silicon" src="https://img.shields.io/badge/Apple%20silicon-arm64-555">
  <img alt="Rust" src="https://img.shields.io/badge/Rust-egui%200.37-b7410e">
</p>

<p align="center">
  <img src="docs/screenshots/overview.png" alt="BeheNotch overview: now playing, weather, Microsoft To Do, next meeting and unread notifications" width="820">
</p>

---

## Contents

- [Features](#features)
- [Requirements](#requirements)
- [Installation](#installation)
- [First run and permissions](#first-run-and-permissions)
- [Using BeheNotch](#using-behenotch)
- [Settings](#settings)
- [Privacy](#privacy)
- [Troubleshooting](#troubleshooting)
- [Development](#development)
- [Known limitations](#known-limitations)
- [License](#license)

## Features

| | |
|---|---|
| **Opens on hover** | Rest the pointer on the notch for 0.5 s (adjustable) and the panel slides open; move away and it closes. |
| **Live meeting transcription** | Both sides of a call (your mic + the Mac's audio), with speaker labels and the language of each turn, processed by AssemblyAI in the EU. Saved as Markdown + JSON on your Mac, optionally copied to a synced folder every 10 s. |
| **Meeting detection** | Notices when Zoom, Teams, Webex or a Meet/Teams/Zoom browser tab starts using the mic, opens the notch and asks *"Transcribe?"*. |
| **Notifications** | Unread notifications grouped per app (Outlook, Teams, Mail…), each in its own dropdown. Click one to open the app on that item. |
| **Calendar** | Today and tomorrow from your Mac calendars, with one-click **Join** for Teams, Zoom, Meet, Webex and FaceTime links, and optional reminders. |
| **Microsoft To Do** | Today / Important / Planned / All, tick tasks off, add new ones (Microsoft Graph). |
| **Now playing** | Track, artwork, progress and play/pause/skip for Spotify, Music and other players. |
| **Weather** | Current conditions and a 5-day forecast for your city (Open-Meteo, or Apple WeatherKit with your own key). |
| **Screenshots** | Your latest screenshots, new captures (area, window, whole screen), and the text in any picture copied with one click (Italian and English). |
| **Clipboard history** | The last 50 things you copied (text and pictures) plus 5 pins. Password-manager items are skipped. |
| **Yours to style** | Six accent colours, four panel tints, adjustable transparency, and you choose which tabs appear. |
| **Menu-bar icon** | Open, Settings and Quit from the menu bar. |

<details>
<summary><b>More screenshots</b></summary>

| Live transcription | Notifications |
|---|---|
| ![Live transcription with speaker labels and language badges](docs/screenshots/transcribe.png) | ![Unread notifications grouped by app](docs/screenshots/notifications.png) |

| Microsoft To Do | Now playing |
|---|---|
| ![Microsoft To Do tasks](docs/screenshots/todo.png) | ![Now playing with controls](docs/screenshots/media.png) |

| Weather | Screenshots |
|---|---|
| ![Weather and forecast](docs/screenshots/weather.png) | ![Latest screenshots](docs/screenshots/screenshots.png) |

| Clipboard history | Transcription settings |
|---|---|
| ![Clipboard history with pins](docs/screenshots/clipboard.png) | ![Transcription settings](docs/screenshots/settings-transcription.png) |

*Screenshots use sample data.*
</details>

## Requirements

- A Mac with Apple silicon running **macOS 14 (Sonoma) or later**. It works best on a MacBook with a notch; on other screens it draws its own small pill at the top centre.
- **macOS 14.2+** to transcribe the other people in a call (system audio).
- Optional accounts: [AssemblyAI](https://www.assemblyai.com) (live transcription), a Microsoft 365 / Outlook.com account with an Azure app registration (To Do), an Apple Developer key (WeatherKit).
- To build from source: [Rust](https://rustup.rs) (stable) and the Xcode Command Line Tools (`xcode-select --install`).

## Installation

### Build from source

```bash
git clone <this repository> behenotch
cd behenotch
cargo build --release
```

### Install the app

BeheNotch has to run as a real app so macOS can give it its own permissions
(microphone, system audio, Full Disk Access). Create the app bundle and put it in
Applications:

```bash
./target/release/behenotch --make-bundle /Applications/BeheNotch.app
open /Applications/BeheNotch.app
```

You can also start `./target/release/behenotch` once and press **Open the BeheNotch DEV
app** in *Settings › General*; from the DEV copy, **Update BeheNotch in Applications**
installs it in Applications.

> [!TIP]
> To start it automatically, turn on **Open BeheNotch at login** in *Settings › General*.

### Updating

Build the new version and run the same `--make-bundle` command, or use the DEV copy's
**Update BeheNotch in Applications** button (see [Two copies: DEV and Applications](#two-copies-dev-and-applications)).
Your settings, history and sign-ins are kept.

### Signing (keep permissions across updates)

macOS ties permissions (microphone, system audio, Full Disk Access, Automation) to the app's
signature. BeheNotch signs itself with a certificate named **BeheNotch Local** when your
Keychain has one; then macOS remembers the permissions from one build to the next. Without
it the app is signed ad-hoc, a signature that changes with every build, and macOS asks again
after each update.

Create the certificate once (free, valid only on your Mac):

1. Open *Keychain Access › Certificate Assistant › Create a Certificate…*
2. Name: `BeheNotch Local`, Identity type: *Self-Signed Root*, Certificate type: *Code Signing*.
3. Build the app again (`--make-bundle`, or **Update BeheNotch in Applications**) and give
   the permissions one last time.

Check it with `codesign -dr - /Applications/BeheNotch.app`: the requirement should say
`certificate leaf`, not `cdhash`. To use another certificate set `BEHENOTCH_SIGN_IDENTITY`
to its name (`-` forces ad-hoc).

## First run and permissions

macOS asks for each permission the first time a feature needs it. You can review them in
*System Settings › Privacy & Security* or from *Settings › General › Permissions* in BeheNotch.

| Permission | Needed for |
|---|---|
| Calendars | Calendar tab, meeting reminders, naming transcripts |
| Microphone | Live transcription (your voice) and meeting detection |
| Screen & System Audio Recording → *System Audio Recording Only* | Transcribing the other people in a call |
| Screen Recording | "Whole screen" captures in the Screenshots tab |
| Full Disk Access | Reading other apps' notifications (Notification Center keeps them in a protected folder) |
| Automation | Spotify/Music controls, opening a Mail/Outlook message, detecting web meetings in the browser |
| Notifications | BeheNotch's own reminders |

## Using BeheNotch

**Open the panel:** rest the pointer on the notch for half a second (a small bar fills
while you wait), or choose **Open BeheNotch** from the menu-bar icon. Move the pointer
away or press <kbd>Esc</kbd> to close it.

**Switch tabs** with the icon bar at the top: Overview · Now playing · To Do · Weather ·
Screenshots · Calendar · Transcribe · Notifications · Clipboard · Settings.

### Live meeting transcription

1. Paste your **AssemblyAI API key** in *Settings › Transcription* and press **Save key**
   (it goes to the macOS Keychain). Press **Test connection** to check it.
2. Email **data-opt-out@assemblyai.com** to opt your account out of model training (needed
   for zero data retention), then tick the confirmation box.
3. Wear **headphones** in calls, so the other people's voices aren't picked up twice.
4. Press **● Start transcription** in the Transcribe tab, or press **Start** when BeheNotch
   asks *"Meeting detected in Zoom — Transcribe?"*.

While it runs you see each finished turn as
`Speaker A · IT · 00:12:34 — text`, the turn being spoken in grey italics, and a
**Jump to live** button if you scroll up. Click a speaker label on a finished turn to rename
that speaker (for example "Giulia"). **Copy** (plain text), **Markdown**, **File** (shows the
transcript in Finder) and **Clear** (clears the view, the file stays) are on the right.
With the panel closed, the latest line shows under the notch.

It stops when you press **■ Stop**, after 5 minutes without speech (with a 30-second
countdown you can cancel), when the Mac sleeps or locks, or 45 s after a detected meeting
ends. Transcripts are saved in `~/Library/Application Support/BeheNotch/Transcripts/` and,
if set, copied to your notes folder every 10 seconds.

**Me and the others are kept apart** (like Granola): your microphone is transcribed on its
own as **Me**, with echo cancellation, and the call audio gets Speaker A, B… Pick your
microphone from the list in the Transcribe tab, watch the **Me** / **Call** level meters, and
use **Mute mic** while you talk to someone in the room.

**Cost:** AssemblyAI charges about **$0.72 per hour** with both sides apart
($0.30 for your microphone + $0.42 for the call with speaker labels), or $0.42/h with one
mixed session. The default **$15 monthly budget** covers roughly 20 hours;
BeheNotch warns at 80 % and blocks Start at 100 % (you can override it for one session).

The full reference — data flow, file format, meeting detection rules, differences from
the AssemblyAI docs — is in **[docs/TRANSCRIPTION.md](docs/TRANSCRIPTION.md)**.

### Notifications

Each app with unread notifications has a row with its icon and a red count; click it to
open the list. Click a notification to open the app on that item (a Teams chat, a Mail
message…), or ✓ to mark it read. Reading notifications needs **Full Disk Access** for BeheNotch.

### Microsoft To Do

Microsoft asks every app to be registered once:

1. In the [Azure portal › App registrations](https://portal.azure.com/#view/Microsoft_AAD_RegisteredApps/ApplicationsListBlade),
   create a registration, allow **public client flows**, and add the delegated permission **Tasks.ReadWrite**.
2. Paste its **Application (client) ID** in *Settings › Integrations* (tenant: `common`,
   `organizations` or your tenant ID) and press **Sign in**.
3. Enter the code BeheNotch shows on the Microsoft page that opens.

### Other tabs

- **Calendar:** *Today / Tomorrow*; click an event to open it in Calendar, **Join** to enter the call.
- **Now playing:** play/pause and skip; Spotify and Music are read directly, other players when macOS shares them.
- **Weather:** set your city in *Settings › Integrations*.
- **Screenshots:** **Capture area / window / Whole screen**; hover a picture for **Open**, **Copy** and **Text** (copies the words in it).
- **Clipboard:** click an item to copy it again, the pin to keep it (up to 5), × to remove it.

## Settings

| Page | What you can change |
|---|---|
| General | Open at login, versions and updates, clipboard history on/off, permissions, Quit |
| Appearance | Transparency, hover delay, accent colour, panel tint, which tabs to show |
| Integrations | Microsoft To Do (client ID, tenant, sign-in), weather provider and city, WeatherKit keys, now playing on/off, screenshot folder |
| Alerts | Meeting reminders (minutes before), daily To Do reminder, test alert |
| Transcription | AssemblyAI key and test, opt-out confirmation, audio source (Mic + System / Mic / System), keep local audio, transcript and copy folders, budget and rate, silence stop, meeting detection per app, start/stop shortcut (⌃⌥T or ⌃⌥⌘T) |

API keys, the Microsoft To Do application ID and tenant, and sign-in tokens are stored in
the **macOS Keychain**, never in files. Nothing specific to one Mac is built into the code:
your city, folders and accounts live in your own settings
(`~/Library/Application Support/BeheNotch/settings.json`) and the Keychain.

Optional environment variable: `BEHENOTCH_EXPORT_DIR` sets the default folder that live
transcripts are copied to (for example a synced notes vault); you can also set it in
*Settings › Transcription*.

## Privacy

- Transcription audio goes only to AssemblyAI's **EU endpoint** (`streaming.eu.assemblyai.com`); there is no fallback to other regions.
- Transcripts are written **only on your Mac** (and to the folder you choose). Audio is kept only if you turn on *Keep local audio*.
- Logs contain metadata only (durations, error codes, session ids) — never transcript text.
- Notifications, calendar, clipboard and screenshots are read locally and never sent anywhere.
- Network requests: AssemblyAI (transcription), Microsoft Graph (To Do), Open-Meteo or Apple WeatherKit (weather), Spotify's artwork server (album art).

## Troubleshooting

<details>
<summary><b>The panel doesn't open</b></summary>

Hover right on the notch and wait for the small bar to fill. If the DEV copy is also
running, the Applications copy opens on a plain hover and DEV only while you hold <kbd>⌥</kbd>.
</details>

<details>
<summary><b>"Message previews need Full Disk Access"</b></summary>

Open *System Settings › Privacy & Security › Full Disk Access*, add **BeheNotch** from
Applications (with **+**) and switch it on, then restart BeheNotch.
</details>

<details>
<summary><b>Only my voice is transcribed</b></summary>

Allow *System Audio Recording* for BeheNotch in *Privacy & Security › Screen & System Audio
Recording*, check that the audio source is **Mic + System**, and that you're on macOS 14.2+.
</details>

<details>
<summary><b>Transcription won't start</b></summary>

The message under the Start button says why: missing API key, opt-out not confirmed,
microphone permission, or the monthly budget. **Test connection** in *Settings › Transcription*
checks the key and the network.
</details>

<details>
<summary><b>Paste doesn't work in a field</b></summary>

Click the field first: BeheNotch takes keyboard focus on click. Then press <kbd>⌘</kbd><kbd>V</kbd>.
</details>

## Development

```bash
cargo build              # debug build
cargo test               # ~135 tests, ~30 s: every module and every tab, headless (egui_kittest)
cargo llvm-cov --summary-only   # coverage (cargo install cargo-llvm-cov; rustup component add llvm-tools-preview)
cargo build --release    # optimised build
./target/debug/behenotch --screenshot shot.png --tab transcribe   # render one tab with sample data to a PNG
```

Tests never touch the real Mac: under `cargo test`, `crate::mac` is the fake in
`src/mac_fake.rs` (it records calls such as "open URL" or "write Keychain" instead of doing
them), network code talks to a local test server, and settings go to a temporary folder.

### Two copies: DEV and Applications

- `./target/release/behenotch --make-dev-bundle "dist/BeheNotch DEV.app"` builds **BeheNotch DEV**,
  with its own settings (`~/Library/Application Support/BeheNotch DEV`), Keychain entries and a
  "DEV" label. It rebuilds itself when the project has a newer build.
- When you're happy, use **Update BeheNotch in Applications** (DEV's menu-bar menu or
  *Settings › General*) to replace the installed copy and carry your DEV settings over.

### Project layout

```
src/
  main.rs          start-up and command-line options
  ui.rs, ui/       the notch panel (live.rs = transcription, panels.rs = other tabs, settings)
  transcribe/      AssemblyAI streaming: config, protocol, client, audio, model, store, usage, service, detect
  calendar.rs  feed.rs  todo.rs  media.rs  weather.rs  shots.rs  clipboard.rs
  bundle.rs        app bundle, icon, DEV/Applications copies
  mac.rs           Rust wrappers for the native layer
  mac_fake.rs      test double of mac.rs used by `cargo test` (no Keychain, clipboard, AppKit or other apps)
native/
  bridge.m         window, EventKit, pasteboard, Keychain, notifications, Vision, ScreenCaptureKit
  audio.m          microphone, system-audio tap, mic users, sleep/lock, shortcut
  Info.plist       embedded in the program and the app bundle
docs/              logo, screenshots, transcription reference
```

Command-line options: `--screenshot <file.png>`, `--tab <name>`, `--make-bundle <path>`,
`--make-dev-bundle <path>`, `--export-logo <file.png>`, and `--diagnose-audio` (lists the
recording devices and the microphone permission, records 4 s from both sides and prints
sample counts and levels; add `--no-aec` to try without echo cancellation).

## Known limitations

- Speaker labels are anonymous (A, B, C…) and not kept between sessions.
- Opening the *exact* Outlook or Teams item from a notification depends on what those apps
  store in the notification; otherwise BeheNotch opens the app.
- Recent macOS versions only share "now playing" from Apple's apps; Spotify and Music are read directly.
- Apple WeatherKit needs a paid Apple Developer key; Open-Meteo is used by default.
- Without the *BeheNotch Local* certificate (see [Signing](#signing-keep-permissions-across-updates))
  the app is ad-hoc signed, and macOS asks for permissions again after each update. The
  certificate is self-signed: it is meant for your own Mac, not for giving the app to others
  (that needs an Apple Developer ID and notarization).

## License

No license has been chosen yet; all rights reserved by the author. The BeheNotch logo is
the author's artwork.
