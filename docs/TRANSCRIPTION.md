# Live meeting transcription — reference

## Me and the others, kept apart

Like Granola, BeheNotch never mixes the two sides of a call:

| Side | Captured with | AssemblyAI session | Shown as |
|---|---|---|---|
| Your microphone | AVAudioEngine, the microphone you pick (or the system default), with Apple's echo cancellation and noise suppression | its own session, no speaker labels ($0.30/h) | **Me** |
| The call (Teams, Zoom, Meet…) | Core Audio process tap of everything the Mac plays, clocked by the device you actually hear (AirPods, speakers…) | its own session with speaker labels ($0.42/h) | Speaker A, B… |

Turns from both sessions are merged by time. If your microphone still repeats something the
call just said (sound from the speakers, no headphones), that microphone turn is dropped
(same words within 8 s). **Mute mic** stops sending your microphone while you talk to
someone in the room. The setting *Keep me and the others apart* (on by default) can be
turned off to go back to one mixed session ($0.42/h).

System-audio capture is rebuilt when the output or input device changes (AirPods switching
to headset mode when Teams takes their microphone), when the audio format changes, and when
either side delivers nothing for 3 seconds. The **Me** and **Call** meters in the Transcribe
tab show both sides live.


Click **● Start transcription** in the Transcribe tab (or accept the "Meeting detected"
prompt). Both sides of the call are transcribed live: your microphone as **Me**, the call
with speaker labels (Speaker A, B…), and the language of each turn.

## Setup

1. **API key** — create one at assemblyai.com, then paste it in
   *Settings › Transcription › API key* and press *Save key*. It is stored only in the
   macOS Keychain (account `assemblyai-api-key`; the DEV copy uses `dev.assemblyai-api-key`),
   never in files, settings or logs. *Test connection* opens a half-second EU session and
   terminates it.
2. **Zero data retention** — email **data-opt-out@assemblyai.com** from your account address
   asking to opt the account out of model training. Then tick *"I confirm my AssemblyAI
   account is opted out of model training"*. Start is blocked until this is ticked.
3. **Permissions** (asked by macOS the first time; manage them in System Settings › Privacy & Security):
   - *Microphone* — your voice, and to see which app uses the mic (meeting detection).
   - *Screen & System Audio Recording → System Audio Recording Only* — the other
     participants' voices (Core Audio process tap, macOS 14.2+). Screen recording itself is not used.
   - *Automation* (optional) — only to read browser tab addresses for web meetings.
   Transcription runs only in the installed app (DEV or Applications copy), because
   macOS ties these permissions to an app bundle.
4. **Use headphones.** On speakers the microphone also picks up the other people, so their
   words may be transcribed twice. A tip is shown on the first run.

## Costs

AssemblyAI bills streaming by **session time** (the WebSocket is open), not by speech.

| Item | Price (pricing page, Nov 2026) |
|---|---|
| `assemblyai-stt-3-7-realtime` | $0.30 / h |
| Speaker labels | + $0.12 / h |
| **Total, one mixed session** | **≈ $0.42 / h** → 56 h ≈ **$23.50 / month** |
| **Total, me + call apart (default)** | $0.30 + $0.42 ≈ **$0.72 / h** → 56 h ≈ **$40 / month** |

The spec's estimate ($0.27/h, ~$15 for 56 h) was for `universal-streaming-multilingual`,
which the current docs no longer list. With the default $15 monthly budget the app blocks
Start after about 20 h in a month with me + call apart ($0.72/h), or about 36 h with one
mixed session ($0.42/h); raise the budget or the rates in Settings if needed. Each session
is counted at its own rate (microphone $0.30/h, call or mixed $0.42/h).

Guardrails:
- The socket opens only on Start and closes on Stop; no idle connections.
- Silence auto-stop: after N minutes (default 5) without speech, a 30 s countdown appears
  ("Keep transcribing" cancels it), then the session stops.
- Sleep or screen lock stops the session.
- Usage per month is kept locally (`transcription-usage.json`) from the server's
  `session_duration_seconds` (or a local timer if the connection dropped).
- Warning at 80 % of the budget; at 100 % Start is blocked unless overridden for one session.
- Sessions are rolled over to a new connection 10 minutes before the 3-hour provider limit;
  no audio or text is lost and the same transcript file continues.

## Data flow

```
 Mac microphone ───► 16 kHz mono PCM16 ─► session 1 (no speaker labels) ──┐   "Me"
                     (50 ms chunks,                                          ├─► turns merged by time
 Mac system audio ─► in memory)       ─► session 2 (speaker labels)    ──┘   Speaker A, B…
                                          both: wss://streaming.eu.assemblyai.com/v3/ws
                                                    │
                                                    ├─► notch panel (live text)
                                                    └─► local files only:
                                                        ~/Library/Application Support/BeheNotch/Transcripts/
```

With *Keep me and the others apart* off, both sides are mixed into one session with speaker
labels.

- EU endpoint only (`config::HOST`), hard-coded; there is no fallback to the US or edge
  endpoints. If the EU host can't be reached the app shows an error and retries the EU host.
- The API key is sent in the `Authorization` header of the WebSocket handshake.
- Logs contain only metadata (session ids, durations, error codes) — never text or audio.
- Audio is written to disk only with *Keep local audio* (a `.wav` beside the transcript).

## Transcript files (stable format, `behenotch-transcript/1`)

One session writes `YYYY-MM-DD_HHmm_<shortid>.md` and `.json` in the Transcripts folder
(the DEV copy uses `~/Library/Application Support/BeheNotch DEV/Transcripts/`).
Each finished turn is appended as it arrives; the header is finalized on Stop.

Markdown:
```
# Meeting transcript
- Date: 2026-11-30 10:00
- Duration: 00:42:10
- Languages detected: IT, EN
- Calendar event: Weekly sync
---
**Me** (IT, 00:00:04): Buongiorno a tutti…
**Speaker B** (EN, 00:00:11): Morning! …
```

JSON:
```json
{
  "format": "behenotch-transcript/1",
  "session": { "started_at": "…", "ended_at": "…", "duration_seconds": 2530.0,
               "provider": "AssemblyAI", "endpoint": "streaming.eu.assemblyai.com",
               "model": "assemblyai-stt-3-7-realtime", "provider_session_ids": ["…"],
               "languages": ["it", "en"], "calendar_event": "Weekly sync",
               "speakers": { "B": "Giulia" } },
  "turns": [ { "turn_order": 0, "connection": 0, "source": "microphone",
               "speaker": "ME", "speaker_name": "Me",
               "language_code": "it", "language_confidence": 0.96,
               "start_ms": 4000, "end_ms": 8000, "text": "…" },
             { "turn_order": 0, "connection": 1, "source": "system",
               "speaker": "B", "speaker_name": "Giulia", "language_code": "en", "…": "…" } ],
  "gaps": [ { "at_ms": 912000, "lost_seconds": 12.5 } ]
}
```
`start_ms`/`end_ms` count from the start of the session. `source` is `microphone` (always
speaker `ME`), `system` (the call, speakers `A`, `B`… or `UNKNOWN`) or `mixed`. `speakers`
lists only the renamed labels. `gaps` mark audio that could not be sent (network down longer
than the 60 s buffer). Speaker renames apply to both files. If audio can't be started, no
file is left behind.

## Meeting detection

- Every 2 s BeheNotch asks Core Audio which processes are using a microphone
  (`kAudioHardwarePropertyProcessObjectList` + `kAudioProcessPropertyIsRunningInput`).
  Allow-list (editable): `us.zoom.xos`, `com.microsoft.teams2`, `com.microsoft.teams`,
  `com.cisco.webexmeetingsapp` — matched by prefix so helper processes count.
- Browsers (Chrome, Arc, Edge, Brave, Safari) count only while they use the microphone and
  a tab is on `meet.google.com/<code>`, `teams.microsoft.com`, `teams.live.com`,
  `teams.cloud.microsoft` or `*.zoom.us/wc/…`. Any Teams web page counts (a chat tab too),
  so a browser using the mic for something else with Teams open is taken for a meeting.
- Per app: *Ask* (default: "Meeting detected in Zoom — Transcribe?" with Start / Not now /
  Always for Zoom), *Auto*, or *Ignore*.
- When the meeting app releases the mic, a session that was started for that meeting keeps
  going for the grace period (default 45 s); if the mic comes back it continues in the same
  file, otherwise it stops. Manually started sessions are only stopped manually (or by
  silence, sleep or budget). A manual Stop suppresses auto-start until the mic is released.
- The calendar is used only to name the meeting in the transcript header.
- No log files are parsed and Full Disk Access is not needed.

## Differences between the spec and the AssemblyAI docs (checked Nov 2026)

| Spec | Docs now | What the app does |
|---|---|---|
| `speech_model=universal-streaming-multilingual` ($0.15/h) | Not listed. Models: `assemblyai-stt-3-7-realtime` (notetakers, realtime speaker labels), `assemblyai-stt-3-7-realtime-agent`, `universal-3-6-pro` | Uses `assemblyai-stt-3-7-realtime` (`config::MODEL`, one line to change) |
| ≈ $0.27/h total | $0.30/h + $0.12/h speaker labels ≈ $0.42/h | Default rate $0.42/h (editable) |
| `format_turns=true` | Parameter gone; `turn_is_formatted` always equals `end_of_turn` | Not sent |
| 6 languages (EN, IT, ES, FR, DE, PT) | 32 languages with native code switching | `language_detection=true`; any reported language is shown |
| Speaker label field "check name" | `speaker_label` (`A`, `B`…; `UNKNOWN` for turns under ~1 s) | Shown as "Speaker ?" for `UNKNOWN` |
| Min chunk size | 20–1000 ms per message, sent at real-time pace | 50 ms chunks; backlog after reconnecting drains at 1.5× |
| Max session | 3 hours (close code 3008) | Rollover at 2 h 50 min |
| `Begin` | Also echoes `configuration.model`; unknown parameters are ignored, not refused | Warns if the model differs |

## Known limitations

- Speaker labels are anonymous (A/B/C…) and not consistent across sessions; renames last
  for the session only.
- Live speaker separation on one mixed channel is less accurate than offline processing,
  especially with crosstalk.
- macOS gives no way to ask whether System Audio Recording is allowed; when it's denied the
  tap delivers silence, so only your voice appears. Check the permission if remote voices
  are missing.
- System audio needs macOS 14.2+; on 14.0–14.1 only the microphone is transcribed and
  meeting detection only knows "some app is using the mic" (no prompt is shown).
- Echo cancellation (Apple's voice processing) is on by default for the microphone; if it
  gives only silence with a device, it is turned off for that session. Headphones are still
  recommended: a microphone turn that repeats the call is dropped, but not every echo is
  caught.
- Keyterms prompting (a paid extra) is not enabled.
- Cost depends on session time; forgetting to stop is the main risk (mitigated by silence
  stop, sleep/lock stop, meeting-end stop and the budget cap).
- Muting yourself in Zoom/Teams normally keeps the mic device open, so it doesn't end the
  session; this depends on the app version.

## Code map

`src/transcribe/` — `config` (host, model, rates), `protocol` (Begin/Turn/Termination/Error
models, URL, error texts), `client` (WebSocket, `StreamClient` trait), `audio` (mixing,
PCM16, 50 ms chunks, `AudioInput` trait), `model` (partial→final turns, speakers, renames),
`store` (incremental .md/.json/.wav), `usage` (monthly hours and budget), `service`
(state machine, reconnection with 1-2-4…30 s backoff and a 60 s buffer, rollover, silence
stop), `detect` (meeting detection). `native/audio.m` — microphone, system-audio tap,
mic users, sleep/lock and shortcut. UI: `src/ui/live.rs`.

Tests: `cargo test` covers the whole module (message decoding, partial→final, speakers and
renames, echo dropping, usage and budget, PCM16 chunks, files, meeting detection, and the
service state machine with fake audio and fake AssemblyAI connections: reconnection,
rollover, silence stop, errors).
