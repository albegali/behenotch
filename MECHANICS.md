# Notch Desk — mechanics sheet

Values read from the original program (`/Applications/Notch Desk.app/Contents/MacOS/notchdesk`,
Rust + egui 0.37, sha256 d39b76a8…). Addresses are in that binary. "estimated" means I looked
for it in the code and did not find it, so the value is my own choice.

## Window and notch

| What | Value | Source |
|---|---|---|
| Window level | 27 (above the menu bar) | `notch::mac::attach` 0x10002de88 (`setLevel: 0x1b`) |
| Collection behaviour | 0x151 = all spaces + stationary + ignores cycle + full-screen auxiliary | 0x10002de88 |
| Window shadow | off | 0x10002de88 (`setHasShadow: 0`) |
| Window position | horizontally centred on the notch screen, top edge = screen top | 0x10002de88 (x = sx + (sw − w)·0.5, y = maxY − h) |
| Notch screen | first screen whose `safeAreaInsets.top > 0`, else main screen | `notch::mac::geometry` 0x10002fc7c |
| Notch size | width = screen width − (aux top-left width + aux top-right width), height = safeAreaInsets.top; used only if top > 10 and width > 50 | 0x10002fc7c |
| Fallback notch size | 185 × 32 pt | 0x10002fc7c (0x43390000, 0x42000000) |
| Expand/collapse animation | 0.28 s (egui `animate_value_with_time` on width and height) | `NotchApp::ui` 0x10000b180 (0x3e8f5c29) |
| Pointer polling while collapsed | every 80 ms via `NSEvent.mouseLocation`; window ignores mouse events while collapsed | 0x10000b180 (`request_repaint_after` 80 000 000 ns, `setIgnoresMouseEvents`) |
| Original hover delay | none (expands as soon as the pointer is on the notch) | 0x10000b180 |
| **New hover delay** | **0.5 s** of continuous hover before expanding (was 1.5 s) | person's request |
| Collapse grace after pointer leaves | 0.35 s | estimated |
| Screenshot window size | 900 × 420 with a mock menu bar ("●  File   Edit   View") | `main` 0x10002ee0c (0x44610000, 0x43d20000), ui string |
| Normal window size | 660 × 262 in the original; 700 × 400 here to make room for tabs | `main` 0x10002ee0c; new size estimated |

## Calendar (EventKit)

| What | Value | Source |
|---|---|---|
| Refresh period | 60 s | `calendar::platform::run` 0x10002ff30 (`sleep(60)`) |
| Permission poll | 0.5 s while waiting for permission | 0x10002ff30 (`sleep(500 000 000 ns)`) |
| Days shown | today and tomorrow ("TOMORROW" header) | 0x10000b180 strings |
| Meeting link detection | Teams (teams.microsoft.com/l/meetup-join), Zoom (zoom.us/j), Google Meet (meet.google.com), Webex, FaceTime | `calendar::detect_meeting` 0x100049bd0 strings |
| Service colours | Teams #6264A7, Webex #007AA3, FaceTime #34C759 | `ui::service_color` 0x10000a9f8 |
| Zoom / Meet colours | #2D8CFF / #00897B | estimated |
| Open event | Calendar app (com.apple.iCal) | strings "Open in Calendar", "com.apple.iCal" |
| Privacy link | x-apple.systempreferences:com.apple.preference.security?Privacy_Calendars | 0x10000b180 |

## Notifications

| What | Value | Source |
|---|---|---|
| Database | ~/Library/Group Containers/group.com.apple.usernoted/db2/db, else $DARWIN_USER_DIR/com.apple.notificationcenter/db2/db | `feed::read_notification_db` 0x100034764 strings |
| Copy before reading | db + -wal + -shm copied to a temp folder "notchdesk-db-…" | 0x100034764 strings |
| Query | app.identifier, record.data, COALESCE(delivered_date, request_date, 0) ORDER BY d DESC LIMIT 400 | 0x100034764 string |
| Record payload keys | req → titl, subt, body | 0x100034764 strings |
| Refresh period | 5 s | `feed::start` thread 0x10003345c (`sleep(5)`) |
| Badge count | `lsappinfo info -only StatusLabel -app <bundle id>` | `feed::badge` 0x100036604 strings |
| Installed check | `mdfind kMDItemCFBundleIdentifier == '<id>'` | `feed::app_installed` 0x100034614 |
| Apps | Outlook (com.microsoft.Outlook) / Mail, Teams (com.microsoft.teams2 / teams), Granola, Claude | `main` 0x10002ee0c |
| Full Disk Access link | x-apple.systempreferences:com.apple.preference.security?Privacy_AllFiles | 0x10000b180 |
| Dates | Mac absolute time + 978 307 200 = Unix time | standard |
| **New:** one dropdown per app with all unread notifications | person's request |
| **New:** "unread" = still in Notification Center and not opened from Notch Desk | estimated |
| **New:** opening the exact item | URL in the payload first; Teams → `msteams:/l/message/<thread>/<msg>` or `/l/chat/<thread>/conversations`; Mail and classic Outlook → AppleScript open by subject; else open the app | estimated (payload fields not readable without Full Disk Access) |

## Transcription (replaced in round 7)

Apple dictation was removed. Live meeting transcription with AssemblyAI (EU) is described,
with every constant and its source, in README.md › "Live meeting transcription", and the
values are in mechanics.json (group "transcription").

## Clipboard history (new)

| What | Value | Source |
|---|---|---|
| History size | 50 latest items (text and images) | person's request |
| Pins | 5 | person's request |
| Poll | 0.5 s on the pasteboard change count | estimated (Maccy-like) |
| Skipped | items marked org.nspasteboard.ConcealedType / TransientType (password managers) | estimated (Maccy behaviour) |

## Packaging (BeheNotch)

| What | Value | Source |
|---|---|---|
| App name / bundle id | BeheNotch / com.behenotch.app | person's request |
| Why a bundle | macOS checks microphone, speech and Full Disk Access permissions against the app bundle; a bare program started by another app is stopped when it asks for the microphone | Apple TCC behaviour |
| Dictation outside the bundle | refused with an "Install BeheNotch in Applications" button | design choice |
| Icon | person's picture, cut to its rounded square, 824/1024 of the canvas | person's picture |

## Round 4: integrations

| What | Value | Source |
|---|---|---|
| Microsoft To Do | Microsoft Graph `/me/todo/lists` and `/tasks`; sign-in with the device-code flow; refresh token in the Keychain; refresh every 120 s | Graph docs; refresh estimated |
| To Do views | Today (due today/overdue + done today), Important (importance high), Planned (has due date), All | estimated (Graph has no "My Day") |
| Now playing | MediaRemote (when macOS shares it), else Spotify / Music via AppleScript, every 1.5 s | estimated |
| Weather | Open-Meteo (free) by default; Apple WeatherKit REST with an ES256 developer token (Team ID, Key ID, Service ID, .p8 key in Keychain); refresh 15 min | WeatherKit REST docs; refresh estimated |
| Screenshots | macOS screenshot folder (`com.apple.screencapture location`, else Desktop), latest 12; area/window via `screencapture -i`, whole screen via ScreenCaptureKit without BeheNotch's own window; text via Vision (it, en) | estimated |
| Own alerts | UNUserNotificationCenter: meeting reminder 5 min before (click joins the call), To Do "due today" once after 09:00 | estimated |
| Two copies | DEV (project, id com.behenotch.app.dev, own settings and Keychain entries) and BeheNotch in Applications (com.behenotch.app); with both running, Applications opens on hover, DEV on hover + ⌥ | person's request |
