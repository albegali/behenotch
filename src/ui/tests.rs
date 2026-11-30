//! UI tests: the whole notch app driven headless with egui_kittest.
//!
//! Apps are built in screenshot mode (sample data, no background threads that read the
//! Mac), then `live()` switches them to the normal code paths. Native calls go to the fake
//! in src/mac_fake.rs, so nothing leaves the process: every test holds `env()` (the fake's
//! lock) and checks the recorded calls instead.
//!
//! Never clicked here because they leave the process: Quit, "Open the BeheNotch DEV app",
//! "Use BeheNotch in Applications", the second click of "Update BeheNotch in Applications",
//! "Test connection" (opens a real connection), "Capture area/window" (runs screencapture).

use super::*;
use crate::calendar::{CalEvent, Meeting as CalMeeting};
use crate::feed::{Action, Notif};
use crate::mac::fake;
use crate::transcribe::detect::Meeting as DetMeeting;
use crate::transcribe::model::{Entry, FinalTurn, Partial, Source, Transcript};
use crate::transcribe::service::{Status as TrStatus, Trigger};
use egui_kittest::kittest::Queryable;
use egui_kittest::Harness;

type H = Harness<'static, NotchApp>;

fn tmp(name: &str) -> PathBuf {
    use std::sync::atomic::AtomicUsize;
    static N: AtomicUsize = AtomicUsize::new(0);
    let d = std::env::temp_dir().join(format!("behenotch-ui-test-{}-{}", std::process::id(), N.fetch_add(1, Ordering::Relaxed)));
    let _ = std::fs::create_dir_all(&d);
    d.join(name)
}

/// The fake's lock for the whole test; puts the shared switches back afterwards.
struct Env {
    _g: std::sync::MutexGuard<'static, ()>,
    t: Instant,
}

fn env() -> Env {
    let g = fake::serial();
    fake::reset();
    bundle::TEST_BUNDLED.store(false, Ordering::Relaxed);
    bundle::TEST_PROD.store(false, Ordering::Relaxed);
    Env { _g: g, t: Instant::now() }
}

impl Drop for Env {
    fn drop(&mut self) {
        if std::env::var("UI_TEST_TIMING").is_ok() {
            eprintln!("TIMING {:?} {:?}", std::thread::current().name(), self.t.elapsed());
        }
        bundle::TEST_BUNDLED.store(false, Ordering::Relaxed);
        bundle::TEST_PROD.store(false, Ordering::Relaxed);
        ACCENT.store(0, Ordering::Relaxed);
        TINT.store(0, Ordering::Relaxed);
        clipboard::ENABLED.store(true, Ordering::Relaxed);
        fake::reset();
    }
}

/// A notch app on `tab`, open, with sample data (screenshot mode).
fn app(tab: Tab) -> H {
    let path = tmp("shot.png");
    let mut h = Harness::builder()
        .with_size(vec2(SHOT_W, SHOT_H))
        .with_accessibility_check(false)
        .build_eframe(move |cc| NotchApp::new(cc, Some(path), Some(tab)));
    VIEW_TOP.with(|v| v.set(38.0));
    // Never take the real screenshot (its callback exits the process).
    h.state_mut().shot_requested = true;
    h.run_steps(3);
    h
}

/// The same app driven through `frame_ui` with a (fake) native window, so the window
/// calls (attach, click-through) run too.
fn framed(h: H) -> H {
    let app = h.into_state();
    let view = std::ptr::NonNull::<u8>::dangling().as_ptr() as *mut std::ffi::c_void;
    let mut h = Harness::builder()
        .with_size(vec2(SHOT_W, SHOT_H))
        .with_accessibility_check(false)
        .build_ui_state(move |ui, a: &mut NotchApp| a.frame_ui(ui, Some(view)), app);
    h.run_steps(2);
    h
}

/// Leave screenshot mode: the normal code paths (still with sample data), kept open.
fn live(h: &mut H) {
    let a = h.state_mut();
    a.screenshot = None;
    a.expanded = true;
    a.menu_hold = true;
    a.settings.tr_detect = false;
}

/// A folder no transcript can be created in, so a Start sent to the service fails at once
/// (before any audio or network).
fn unusable_dir() -> PathBuf {
    let f = tmp("not-a-folder");
    std::fs::write(&f, "x").unwrap();
    f.join("data")
}

fn steps(h: &mut H, n: usize) {
    h.run_steps(n);
}

fn has_text(h: &H, s: &str) -> bool {
    h.query_all_by(|n| n.label().map(|l| l.contains(s)).unwrap_or(false) || n.value().map(|v| v.contains(s)).unwrap_or(false)).next().is_some()
}

fn matches_text(n: &egui_kittest::kittest::AccessKitNode<'_>, s: &str) -> bool {
    n.value().map(|v| v.contains(s)).unwrap_or(false) || n.label().map(|l| l.contains(s)).unwrap_or(false)
}

thread_local! {
    /// Where the visible part of the current page starts.
    static VIEW_TOP: std::cell::Cell<f32> = const { std::cell::Cell::new(38.0) };
}

fn wheel(h: &mut H, dy: f32) {
    let p = pos2(SHOT_W / 2.0, PANEL_H - 80.0);
    h.event(egui::Event::PointerMoved(p));
    h.event(egui::Event::MouseWheel {
        unit: egui::MouseWheelUnit::Point,
        delta: vec2(0.0, dy),
        phase: egui::TouchPhase::Move,
        source: egui::MouseWheelSource::Unknown,
        modifiers: Default::default(),
    });
    h.run_steps(3);
}

/// The rect of the first node `pred` matches, scrolled into view: pages that scroll leave
/// widgets out of the accessibility tree once they're out of sight.
fn find_visible(h: &mut H, pred: impl Fn(&egui_kittest::kittest::AccessKitNode<'_>) -> bool + Copy, nth: usize) -> Rect {
    // Under the tab bar (38) or, on settings pages, under the page control (144); the
    // panel body ends 14 above the panel's bottom.
    let top = VIEW_TOP.with(|v| v.get());
    let mut last = None;
    for attempt in 0..30 {
        let r = h.query_all_by(pred).nth(nth).map(|n| n.rect());
        last = r;
        let in_view = |r: Rect| r.top() >= top && r.bottom() <= PANEL_H - 10.0;
        match r {
            Some(r) if in_view(r) => return r,
            Some(r) => wheel(h, if r.top() < top { 120.0 } else { -120.0 }),
            None => wheel(h, if attempt < 15 { -120.0 } else { 120.0 }),
        }
    }
    panic!("nothing visible matches (last seen at {last:?})");
}

fn click(h: &mut H, label: &str) {
    click_nth(h, label, 0);
}

fn click_nth(h: &mut H, label: &str, nth: usize) {
    let r = find_visible(h, |n| n.label().as_deref() == Some(label) || (n.label().is_none() && n.value().as_deref() == Some(label)), nth);
    click_at(h, r.center());
}

fn click_contains(h: &mut H, label: &str) {
    let r = find_visible(h, |n| matches_text(n, label) && n.role() != egui::accesskit::Role::TextRun, 0);
    click_at(h, r.center());
}

/// A link (a clickable label): its last line takes the click.
fn click_link(h: &mut H, s: &str) {
    let r = text_rect(h, s);
    click_at(h, pos2(r.left() + 6.0, r.bottom() - 6.0));
}

fn rect_of(h: &H, label: &str) -> Rect {
    h.get_by_label(label).rect()
}

/// The rect of some text, scrolled into view first.
fn text_rect(h: &mut H, s: &str) -> Rect {
    find_visible(h, |n| matches_text(n, s), 0)
}

/// Click at an offset from some text (a painted control near a label), scrolling first so
/// the point is inside the visible body.
fn click_near(h: &mut H, text: &str, dx: f32, dy: f32) {
    for _ in 0..10 {
        let r = text_rect(h, text);
        let p = pos2(r.left() + dx, r.bottom() + dy);
        if p.y <= PANEL_H - 20.0 {
            click_at(h, p);
            return;
        }
        wheel(h, -120.0);
    }
    panic!("{text:?} + ({dx}, {dy}) never came into view");
}

fn click_at(h: &mut H, pos: Pos2) {
    h.event(egui::Event::PointerMoved(pos));
    for pressed in [true, false] {
        h.event(egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() });
    }
    h.run_steps(2);
}

fn hover_at(h: &mut H, pos: Pos2) {
    h.event(egui::Event::PointerMoved(pos));
    h.run_steps(2);
}

fn set_tab(h: &mut H, t: Tab) {
    h.state_mut().settings.tab = t;
    steps(h, 2);
}

fn shared(h: &H) -> std::sync::MutexGuard<'_, transcribe::service::Shared> {
    h.state().tr.shared.lock().unwrap()
}

fn wait_for(mut f: impl FnMut() -> bool) -> bool {
    let t = Instant::now();
    while t.elapsed() < Duration::from_secs(3) {
        if f() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    false
}

fn now() -> i64 {
    Local::now().timestamp()
}

fn event(id: &str, title: &str, start: i64, mins: i64, all_day: bool, meeting: Option<(&'static str, &str)>) -> CalEvent {
    CalEvent {
        id: id.into(),
        title: title.into(),
        start,
        end: start + mins * 60,
        all_day,
        calendar: "Work".into(),
        color: [10, 132, 255],
        location: if meeting.is_none() { "Room 1".into() } else { String::new() },
        meeting: meeting.map(|(s, u)| CalMeeting { service: s, url: u.into() }),
    }
}

fn notif(key: &str, bundle: &str, title: &str, subtitle: &str, body: &str, action: Action) -> Notif {
    Notif { key: key.into(), bundle: bundle.into(), title: title.into(), subtitle: subtitle.into(), body: body.into(), time: now() - 90, action }
}

fn png(w: u32, h: u32) -> Vec<u8> {
    let img = image::RgbaImage::from_pixel(w, h, image::Rgba([200, 100, 50, 255]));
    let mut b = Vec::new();
    image::DynamicImage::ImageRgba8(img).write_to(&mut std::io::Cursor::new(&mut b), image::ImageFormat::Png).unwrap();
    b
}

fn task(id: &str, title: &str, done: bool, important: bool, due: Option<String>) -> todo::Task {
    todo::Task { id: id.into(), list_id: "L".into(), list_name: "Tasks".into(), title: title.into(), done, important, due }
}

fn turn(order: i64, source: Source, speaker: &str, at: i64, text: &str, lang: Option<&str>, conf: Option<f64>) -> Entry {
    Entry::Turn(FinalTurn {
        key: (0, order),
        turn_order: order,
        source,
        speaker: speaker.into(),
        language: lang.map(|l| l.to_string()),
        language_confidence: conf,
        start_ms: at,
        end_ms: at + 1000,
        text: text.into(),
    })
}

// ---------------------------------------------------------------------- helpers

#[test]
fn small_helpers() {
    let _e = env();
    let t = now();
    assert_eq!(ago(t), "now");
    assert_eq!(ago(t - 120), "2m");
    assert_eq!(ago(t - 7300), "2h");
    assert_eq!(ago(t - 3 * 86400), "3d");
    assert_eq!(hm(Local.with_ymd_and_hms(2026, 11, 30, 9, 5, 0).unwrap().timestamp()), "09:05");
    assert_eq!(short_service("Microsoft Teams"), "Teams");
    assert_eq!(short_service("Google Meet"), "Meet");
    assert_eq!(short_service("Zoom"), "Zoom");
    let pts = cloud_outline(pos2(0.0, 0.0), 1.0);
    assert_eq!(pts.len(), 49 + 3);
    assert_eq!(pts.first(), pts.last());
    assert!(pts.iter().all(|p| p.y <= 5.0 + 1e-3));
    let s = Settings { weather_city: "Milano".into(), weather_provider: 1, wk_team_id: "T".into(), ..Settings::default() };
    let c = weather_config(&s);
    assert_eq!((c.provider, c.city.as_str(), c.team_id.as_str()), (1, "Milano", "T"));
    let e = event("abc", "Sync", t, 30, false, None);
    open_event(&e, true);
    open_event(&e, false);
    assert_eq!(fake::take_calls(), vec!["open_bundle com.apple.iCal".to_string(), "open_url ical://ekevent/abc?method=show&options=more".to_string()]);
    for i in 0..ACCENTS.len() + 2 {
        ACCENT.store(i, Ordering::Relaxed);
        let _ = (gold(), gold_deep(), ink());
    }
    for i in 0..TINTS.len() + 2 {
        TINT.store(i, Ordering::Relaxed);
        let _ = (panel_rgb(), card_fill());
    }
    assert_eq!(rgb([1, 2, 3]), Color32::from_rgb(1, 2, 3));
}

#[test]
fn every_tab_renders_with_sample_data() {
    let _e = env();
    let mut h = app(Tab::Overview);
    for t in Tab::ALL {
        set_tab(&mut h, t);
        assert_eq!(h.state().settings.tab, t);
    }
    for page in 0..5 {
        h.state_mut().settings_page = page;
        set_tab(&mut h, Tab::Settings);
    }
    set_tab(&mut h, Tab::Transcribe);
    assert!(has_text(&h, "Stop"));
    set_tab(&mut h, Tab::Calendar);
    set_tab(&mut h, Tab::Clipboard);
    assert!(has_text(&h, "Thanks for the update"));
}

#[test]
fn tab_bar_switches_tabs_and_hidden_tabs_fall_back() {
    let _e = env();
    let mut h = app(Tab::Overview);
    click(&mut h, "Weather");
    assert_eq!(h.state().settings.tab, Tab::Weather);
    assert!(h.state().settings_dirty.is_some());
    click(&mut h, "Clipboard");
    assert_eq!(h.state().settings.tab, Tab::Clipboard);
    // Hovering a tab that isn't selected.
    let r = rect_of(&h, "Calendar");
    hover_at(&mut h, r.center());
    // A hidden tab can't stay selected.
    h.state_mut().settings.hidden_tabs = vec![Tab::Clipboard, Tab::Media, Tab::Todo, Tab::Weather];
    steps(&mut h, 2);
    assert_eq!(h.state().settings.tab, Tab::Overview);
    assert!(h.query_by_label("Clipboard").is_none());
    // Unread dot and recording dot on the tab bar.
    shared(&h).status = TrStatus::Live;
    steps(&mut h, 1);
}

// ---------------------------------------------------------------------- the frame

#[test]
fn hover_opens_and_leaving_closes() {
    let _e = env();
    let mut h = app(Tab::Overview);
    live(&mut h);
    {
        let a = h.state_mut();
        a.expanded = false;
        a.menu_hold = false;
        a.settings.hover_delay = 0.1;
        // As if the Applications copy weren't running (checked again in 3 s).
        a.prod_check = Some(Instant::now());
        a.other_copy = false;
    }
    let mut h = framed(h);
    steps(&mut h, 4);
    assert!(h.state().attached);
    assert!(fake::called("set_ignores_mouse true"));
    // Pointer on the notch: (1512 − 720) / 2 = 396 is the window's left edge.
    let g = h.state().geometry.unwrap();
    let win_x = g.screen_x + (g.screen_w - WIN_W as f64) * 0.5;
    let center = SHOT_W as f64 / 2.0;
    fake::state().mouse = (win_x + center, g.screen_y + g.screen_h - 10.0);
    steps(&mut h, 1);
    assert!(h.state().hover_since.is_some(), "the hover bar starts filling");
    std::thread::sleep(Duration::from_millis(120));
    steps(&mut h, 2);
    assert!(h.state().expanded, "opens after the hover delay");
    // Inside the panel: stays open.
    fake::state().mouse = (win_x + center, g.screen_y + g.screen_h - 200.0);
    steps(&mut h, 3);
    assert!(h.state().expanded);
    // Away from the panel: closes after the grace period.
    fake::state().mouse = (0.0, 0.0);
    steps(&mut h, 1);
    std::thread::sleep(LEAVE_GRACE + Duration::from_millis(30));
    steps(&mut h, 2);
    assert!(!h.state().expanded);
    // Opened from the menu bar: stays open while the pointer is elsewhere.
    h.state_mut().expanded = true;
    h.state_mut().menu_hold = true;
    steps(&mut h, 2);
    assert!(h.state().expanded && h.state().left_since.is_none());
    // Moving off the notch resets the hover.
    h.state_mut().expanded = false;
    h.state_mut().menu_hold = false;
    fake::state().mouse = (win_x + center, g.screen_y + g.screen_h - 10.0);
    steps(&mut h, 1);
    fake::state().mouse = (0.0, 0.0);
    steps(&mut h, 1);
    assert!(h.state().hover_since.is_none());
}

#[test]
fn dev_copy_opens_only_with_option_when_the_other_copy_runs() {
    let _e = env();
    let mut h = app(Tab::Overview);
    live(&mut h);
    let g = h.state().geometry.unwrap();
    let win_x = g.screen_x + (g.screen_w - WIN_W as f64) * 0.5;
    {
        let a = h.state_mut();
        a.expanded = false;
        a.menu_hold = false;
        a.prod_check = Some(Instant::now());
        a.other_copy = true;
    }
    fake::state().mouse = (win_x + SHOT_W as f64 / 2.0, g.screen_y + g.screen_h - 10.0);
    steps(&mut h, 2);
    assert!(h.state().hover_since.is_none(), "DEV needs ⌥ while the Applications copy runs");
    fake::state().option_down = true;
    steps(&mut h, 1);
    assert!(h.state().hover_since.is_some());
    // The Applications copy opens on a plain hover, not with ⌥.
    bundle::TEST_PROD.store(true, Ordering::Relaxed);
    h.state_mut().hover_since = None;
    steps(&mut h, 1);
    assert!(h.state().hover_since.is_none());
    fake::state().option_down = false;
    steps(&mut h, 1);
    assert!(h.state().hover_since.is_some());
    // The DEV badge only shows for DEV.
    bundle::TEST_PROD.store(false, Ordering::Relaxed);
    h.state_mut().expanded = true;
    h.state_mut().menu_hold = true;
    steps(&mut h, 3);
}

#[test]
fn menu_bar_actions_escape_and_click_focus() {
    let _e = env();
    let mut h = app(Tab::Overview);
    live(&mut h);
    h.state_mut().expanded = false;
    h.state_mut().menu_hold = false;
    fake::state().menu_action = 1;
    steps(&mut h, 1);
    assert!(h.state().expanded && h.state().menu_hold);
    fake::state().menu_action = 2;
    fake::state().login_item = Some(true);
    steps(&mut h, 1);
    assert_eq!(h.state().settings.tab, Tab::Settings);
    assert_eq!(h.state().login_item, Some(true));
    // Promote from the Applications copy does nothing (only DEV can replace it).
    bundle::TEST_PROD.store(true, Ordering::Relaxed);
    fake::state().menu_action = 3;
    steps(&mut h, 1);
    bundle::TEST_PROD.store(false, Ordering::Relaxed);
    // A click while the panel is open brings BeheNotch to the front.
    steps(&mut h, 3);
    h.input_mut().focused = false;
    click_at(&mut h, pos2(450.0, 300.0));
    assert!(fake::called("activate_self"));
    h.key_press(egui::Key::Escape);
    steps(&mut h, 1);
    assert!(!h.state().expanded);
}

#[test]
fn settings_are_saved_after_a_pause_and_old_read_marks_pruned() {
    let _e = env();
    let mut h = app(Tab::Overview);
    live(&mut h);
    let dir = h.state().dir.clone();
    let _ = std::fs::remove_file(dir.join("settings.json"));
    {
        let a = h.state_mut();
        a.settings.read = (0..3001).map(|i| format!("old-{i}")).collect();
        a.settings.read.push("x1".into());
        a.settings.accent = 3;
        a.settings_dirty = Some(Instant::now());
    }
    steps(&mut h, 1);
    assert!(h.state().settings_dirty.is_some(), "not yet");
    h.state_mut().settings_dirty = Some(Instant::now() - Duration::from_secs(2));
    steps(&mut h, 1);
    assert!(h.state().settings_dirty.is_none());
    let saved = store::load_settings(&dir);
    assert_eq!(saved.accent, 3);
    assert_eq!(saved.read, vec!["x1".to_string()], "only marks of notifications still shown are kept");
}

#[test]
fn toast_shows_then_goes() {
    let _e = env();
    let mut h = app(Tab::Overview);
    h.state_mut().toast("Hello toast");
    steps(&mut h, 1);
    assert!(h.state().toast.is_some());
    h.state_mut().toast.as_mut().unwrap().until = Instant::now() - Duration::from_millis(1);
    steps(&mut h, 1);
    assert!(h.state().toast.is_none());
}

#[test]
fn collapsed_notch_while_recording_shows_the_live_line() {
    let _e = env();
    let mut h = app(Tab::Overview);
    live(&mut h);
    h.state_mut().expanded = false;
    h.state_mut().menu_hold = false;
    h.state_mut().hover_since = Some(Instant::now());
    for st in [TrStatus::Connecting, TrStatus::Reconnecting, TrStatus::Live] {
        shared(&h).status = st;
        steps(&mut h, 4);
    }
    shared(&h).transcript = Transcript::default();
    steps(&mut h, 1);
    shared(&h).countdown = Some(Instant::now() + Duration::from_secs(20));
    steps(&mut h, 1);
    // Not recording: nothing under the notch.
    shared(&h).status = TrStatus::Idle;
    shared(&h).countdown = None;
    steps(&mut h, 1);
    let a = h.state();
    let ui_ctx = egui::Context::default();
    let mut out = ui_ctx.run_ui(Default::default(), |ui| a.compact_line(ui, 300.0, 32.0, 200));
    out.textures_delta.clear();
}


// ---------------------------------------------------------------------- calendar

#[test]
fn calendar_states_join_and_open() {
    let _e = env();
    let mut h = app(Tab::Calendar);
    h.state_mut().cal.lock().unwrap().access = calendar::Access::Waiting;
    steps(&mut h, 2);
    assert!(has_text(&h, "Reading your calendar"));
    live(&mut h);
    let t = now();
    let today0 = Local::now().date_naive().and_hms_opt(0, 0, 0).unwrap().and_local_timezone(Local).unwrap().timestamp();
    {
        let mut c = h.state_mut().cal.lock().unwrap();
        c.access = calendar::Access::Granted;
        c.events = vec![
            event("live", "Live meeting", t - 600, 30, false, Some(("Zoom", "https://zoom.us/j/1"))),
            event("later", "Later today", t + 600, 30, false, None),
            event("allday", "Holiday", today0, 24 * 60, true, None),
            event("tmr", "Tomorrow sync", today0 + 86400 + 10 * 3600, 30, false, Some(("Microsoft Teams", "https://teams.microsoft.com/l/meetup-join/x"))),
        ];
    }
    steps(&mut h, 2);
    assert!(has_text(&h, "Live meeting") && has_text(&h, "Now ·") && has_text(&h, "All day"));
    click(&mut h, "Join");
    assert!(fake::called("open_url https://zoom.us/j/1"));
    fake::take_calls();
    click_contains(&mut h, "Later today");
    // The row itself (labelled by its hover text) opens the event.
    let rows: Vec<Rect> = h.get_all_by_label("Open in Calendar").map(|n| n.rect()).collect();
    assert_eq!(rows.len(), 3);
    click_at(&mut h, pos2(rows[1].left() + 60.0, rows[1].center().y));
    assert!(fake::called("open_url ical://ekevent/later"));
    click_contains(&mut h, "Open Calendar");
    assert!(fake::called("open_bundle com.apple.iCal"));
    // Tomorrow, through the segmented control.
    let seg = text_rect(&mut h, "Open Calendar");
    let _ = seg;
    h.state_mut().cal_day = 1;
    steps(&mut h, 2);
    assert!(has_text(&h, "Tomorrow sync"));
    // Clicking the "Tomorrow" half of the control (300 px wide at the left of the body).
    h.state_mut().cal_day = 0;
    steps(&mut h, 1);
    let body_left = rect_of(&h, "Overview").left() - 4.0;
    let y = text_rect(&mut h, "Open Calendar").center().y;
    click_at(&mut h, pos2(body_left + 225.0, y));
    assert_eq!(h.state().cal_day, 1);
    // No events left.
    h.state_mut().cal.lock().unwrap().events.clear();
    steps(&mut h, 2);
    assert!(has_text(&h, "No events"));
    h.state_mut().cal_day = 0;
    steps(&mut h, 2);
    assert!(has_text(&h, "No more events today"));
    // Access off: sample data and a link to the privacy settings.
    h.state_mut().cal.lock().unwrap().access = calendar::Access::Denied;
    steps(&mut h, 2);
    click_contains(&mut h, "Calendar access is off");
    assert!(fake::called("open_url x-apple.systempreferences:com.apple.preference.security?Privacy_Calendars"));
}

// ---------------------------------------------------------------------- notifications

#[test]
fn notifications_group_open_and_mark_read() {
    let _e = env();
    let mut h = app(Tab::Notifications);
    h.state_mut().feed.lock().unwrap().readable = None;
    steps(&mut h, 2);
    assert!(has_text(&h, "Reading notifications"));
    live(&mut h);
    {
        let mut f = h.state_mut().feed.lock().unwrap();
        f.readable = Some(true);
        f.sample = true;
        f.notifs = vec![
            notif("a1", "com.microsoft.teams2", "Alex", "", "Hi\nthere", Action::Url("msteams:/l/chat/x".into())),
            notif("a2", "com.microsoft.teams2", "", "Sub only", "", Action::App),
            notif("b1", "com.example.app", "Other app", "", "", Action::App),
            notif("m1", "com.apple.mail", "Newsletter", "Weekly", "Body", Action::MailSubject("Weekly".into())),
        ];
        f.names.insert("com.example.app".into(), "Example".into());
        f.icons.insert("com.example.app".into(), png(16, 16));
        f.icons.insert("com.microsoft.Outlook".into(), b"not a png".to_vec());
    }
    h.state_mut().settings.open_apps = vec!["com.microsoft.teams2".into(), "com.microsoft.Outlook".into(), "com.apple.mail".into()];
    steps(&mut h, 2);
    assert!(has_text(&h, "4 unread") && has_text(&h, "sample"));
    // Opening an item opens the app on it and marks it read.
    click(&mut h, "Open this item in Microsoft Teams");
    assert!(fake::called("open_url msteams:/l/chat/x"));
    assert!(h.state().settings.read.contains(&"a1".to_string()));
    click(&mut h, "Open Microsoft Teams");
    assert!(fake::called("open_bundle com.microsoft.teams2"));
    // ✓ only marks it read.
    click(&mut h, "Mark as read");
    assert!(h.state().settings.read.contains(&"m1".to_string()));
    // Outlook has nothing new: a link to the app instead.
    click_contains(&mut h, "Open Outlook");
    assert!(fake::called("open_bundle com.microsoft.Outlook"));
    // Close a group, open another.
    let n_open = h.state().settings.open_apps.len();
    let rows: Vec<Rect> = h.get_all_by_label("Show or hide its notifications").map(|n| n.rect()).collect();
    click_at(&mut h, rows[0].center());
    let after = h.state().settings.open_apps.len();
    assert_ne!(after, n_open);
    let rows: Vec<Rect> = h.get_all_by_label("Show or hide its notifications").map(|n| n.rect()).collect();
    click_at(&mut h, rows[0].center());
    assert_eq!(h.state().settings.open_apps.len(), n_open);
    click(&mut h, "Mark all read");
    assert!(has_text(&h, "0 unread"));
    // One unread only.
    h.state_mut().settings.read.retain(|k| k != "b1");
    steps(&mut h, 2);
    assert!(has_text(&h, "1 unread"));
    // The database can't be read: installed app → Full Disk Access link; bare program → install card.
    h.state_mut().feed.lock().unwrap().readable = Some(false);
    bundle::TEST_BUNDLED.store(true, Ordering::Relaxed);
    steps(&mut h, 2);
    click_contains(&mut h, "Allow Full Disk Access");
    assert!(fake::called("open_url x-apple.systempreferences:com.apple.preference.security?Privacy_AllFiles"));
    bundle::TEST_BUNDLED.store(false, Ordering::Relaxed);
    h.state_mut().install_error = Some("Couldn't build".into());
    steps(&mut h, 2);
    assert!(has_text(&h, "macOS needs BeheNotch installed") && has_text(&h, "Couldn't build"));
}

// ---------------------------------------------------------------------- clipboard

#[test]
fn clipboard_views_search_pin_remove_copy() {
    let _e = env();
    let mut h = app(Tab::Clipboard);
    live(&mut h);
    let dir = tmp("clip");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("img-1.png"), png(120, 80)).unwrap();
    {
        let mut c = h.state_mut().clip.lock().unwrap();
        c.dir = dir.clone();
        c.sample = false;
        let item = |id: u64, kind, text: &str, file: &str, pinned| clipboard::ClipItem {
            id,
            kind,
            text: text.into(),
            image_file: file.into(),
            width: 120,
            height: 80,
            hash: id,
            source: if id == 2 { String::new() } else { "Notes".into() },
            time: now() - 30,
            pinned,
        };
        c.items = vec![
            item(1, Kind::Image, "", "img-1.png", false),
            item(2, Kind::Text, "hello   world\nsecond line", "", false),
            item(3, Kind::Text, "pinned one", "", true),
            item(4, Kind::Image, "", "missing.png", false),
        ];
        c.next_id = 5;
    }
    steps(&mut h, 2);
    assert!(has_text(&h, "Picture · 120×80") && has_text(&h, "hello world second line"));
    // Copy a text item: click its row.
    click_contains(&mut h, "hello world");
    assert_eq!(fake::state().clipboard_text.as_deref(), Some("hello   world\nsecond line"));
    // Copy a picture.
    let r = h.get_all_by_label("Click to copy").next().unwrap().rect();
    click_at(&mut h, r.center());
    assert!(fake::called("pb_write_png"));
    // Pin the text item, then a sixth pin is refused.
    let pins: Vec<Rect> = h.get_all_by_label("Pin (up to 5)").map(|n| n.rect()).collect();
    click_at(&mut h, pins[1].center());
    assert_eq!(h.state().clip.lock().unwrap().pinned_count(), 2);
    for it in h.state_mut().clip.lock().unwrap().items.iter_mut() {
        it.pinned = it.kind == Kind::Text || it.id == 4;
    }
    h.state_mut().clip.lock().unwrap().items.extend((10..12).map(|id| clipboard::ClipItem { id, kind: Kind::Text, text: format!("p{id}"), image_file: String::new(), width: 0, height: 0, hash: 0, source: String::new(), time: now(), pinned: true }));
    steps(&mut h, 2);
    click(&mut h, "Pin (up to 5)");
    assert_eq!(h.state().toast.as_ref().map(|t| t.text.clone()), Some(format!("You can pin up to {} items", clipboard::MAX_PINS)));
    // Remove the picture.
    click(&mut h, "Remove");
    assert!(h.state().clip.lock().unwrap().items.iter().all(|i| i.id != 1));
    // Search.
    h.state_mut().search = "nothing-like-this".into();
    steps(&mut h, 2);
    assert!(has_text(&h, "Nothing matches."));
    h.state_mut().search = "notes".into();
    steps(&mut h, 2);
    // Pinned view through the segmented control, then unpin.
    h.state_mut().search.clear();
    steps(&mut h, 1);
    let y = h.get_by_role(egui::accesskit::Role::TextInput).rect().center().y;
    let left = rect_of(&h, "Overview").left() - 4.0;
    click_at(&mut h, pos2(left + 225.0, y));
    assert_eq!(h.state().clip_view, 1);
    assert!(has_text(&h, "pinned one"));
    let n = h.state().clip.lock().unwrap().pinned_count();
    let r = h.get_all_by_label("Unpin").next().unwrap().rect();
    click_at(&mut h, r.center());
    assert_eq!(h.state().clip.lock().unwrap().pinned_count(), n - 1);
    // Empty views.
    h.state_mut().clip.lock().unwrap().items.clear();
    steps(&mut h, 2);
    assert!(has_text(&h, "Pin up to 5 items"));
    h.state_mut().clip_view = 0;
    steps(&mut h, 2);
    assert!(has_text(&h, "Copy some text or a picture"));
    // Clear keeps pins.
    h.state_mut().clip.lock().unwrap().items.push(clipboard::ClipItem { id: 20, kind: Kind::Text, text: "temp".into(), image_file: String::new(), width: 0, height: 0, hash: 0, source: String::new(), time: now(), pinned: false });
    steps(&mut h, 2);
    click(&mut h, "Clear");
    assert!(h.state().clip.lock().unwrap().items.is_empty());
}

// ---------------------------------------------------------------------- overview

#[test]
fn overview_cards_and_their_shortcuts() {
    let _e = env();
    let mut h = app(Tab::Overview);
    live(&mut h);
    // Cards are laid out in two columns under the tab bar.
    let body_left = rect_of(&h, "Overview").left() - 4.0;
    let body_top = rect_of(&h, "Overview").bottom() + 17.0;
    let col_w = (PANEL_W - 28.0 - 12.0) / 2.0;
    let right = body_left + col_w + 12.0;
    // Weather card → Weather tab.
    click_at(&mut h, pos2(right + 150.0, body_top + 52.0));
    assert_eq!(h.state().settings.tab, Tab::Weather);
    set_tab(&mut h, Tab::Overview);
    // Play/pause on the media card (top right of the left card).
    let title = text_rect(&mut h, "Midnight Tango");
    click_at(&mut h, pos2(body_left + col_w - 30.0, title.top() + 20.0));
    // To Do header → To Do tab.
    let first_task = h.get_all_by_label_contains("Mark as").next().unwrap().rect();
    click_at(&mut h, pos2(first_task.center().x + 100.0, first_task.center().y - 33.0));
    assert_eq!(h.state().settings.tab, Tab::Todo);
    set_tab(&mut h, Tab::Overview);
    // Next event with a meeting link → joins; without → opens the event; none → Calendar tab.
    let t = now();
    h.state_mut().cal.lock().unwrap().events = vec![event("n1", "Next one", t + 900, 30, false, Some(("Zoom", "https://zoom.us/j/9")))];
    steps(&mut h, 2);
    let r = text_rect(&mut h, "Next one");
    click_at(&mut h, r.center());
    assert!(fake::called("open_url https://zoom.us/j/9"));
    h.state_mut().cal.lock().unwrap().events = vec![event("n2", "Happening now", t - 60, 30, false, None)];
    steps(&mut h, 2);
    let r = text_rect(&mut h, "Happening now");
    click_at(&mut h, r.center());
    assert!(fake::called("open_bundle com.apple.iCal"), "sample calendar opens the Calendar app");
    h.state_mut().cal.lock().unwrap().events.clear();
    steps(&mut h, 2);
    // The whole row opens the Calendar tab, the text as well as the space beside it.
    let r = text_rect(&mut h, "No more events today");
    click_at(&mut h, r.center());
    assert_eq!(h.state().settings.tab, Tab::Calendar);
    set_tab(&mut h, Tab::Overview);
    click_at(&mut h, pos2(r.right() + 40.0, r.center().y));
    assert_eq!(h.state().settings.tab, Tab::Calendar);
    set_tab(&mut h, Tab::Overview);
    // App rows → Notifications with that app open.
    h.state_mut().settings.open_apps.clear();
    steps(&mut h, 1);
    let r = text_rect(&mut h, "No more events today");
    click_at(&mut h, pos2(r.center().x, r.center().y + 40.0));
    assert_eq!(h.state().settings.tab, Tab::Notifications);
    assert_eq!(h.state().settings.open_apps.len(), 1);
    set_tab(&mut h, Tab::Overview);
    // Other states: nothing playing, To Do not set up / signed out / nothing due, weather loading.
    h.state_mut().media.state.lock().unwrap().track = None;
    h.state_mut().todo.lock().unwrap().status = todo::Status::NotSetUp;
    {
        let mut w = h.state_mut().weather.state.lock().unwrap();
        w.temp = None;
        w.city.clear();
        w.error = Some("Set your city".into());
    }
    steps(&mut h, 2);
    assert!(has_text(&h, "Connect your Microsoft account"));
    h.state_mut().todo.lock().unwrap().status = todo::Status::SignedOut;
    steps(&mut h, 2);
    assert!(has_text(&h, "Sign in to see your tasks"));
    {
        let mut t = h.state_mut().todo.lock().unwrap();
        t.status = todo::Status::SignedIn;
        t.tasks = vec![task("f", "Future", false, false, Some("2999-01-01".into()))];
    }
    steps(&mut h, 2);
    assert!(has_text(&h, "Future"), "nothing due: the next open tasks are shown");
    h.state_mut().todo.lock().unwrap().tasks.clear();
    steps(&mut h, 2);
    assert!(has_text(&h, "Nothing due today"));
    // Hidden tabs leave their cards out.
    h.state_mut().settings.hidden_tabs = vec![Tab::Media, Tab::Todo, Tab::Weather];
    steps(&mut h, 2);
}

// ---------------------------------------------------------------------- now playing

#[test]
fn now_playing_states_and_controls() {
    let _e = env();
    let mut h = app(Tab::Media);
    assert!(has_text(&h, "Midnight Tango"));
    click(&mut h, "Pause");
    live(&mut h);
    {
        let mut m = h.state_mut().media.state.lock().unwrap();
        m.art = Some(("k1".into(), png(64, 64)));
        if let Some(t) = &mut m.track {
            t.playing = false;
            t.album.clear();
            t.duration = 0.0;
        }
    }
    steps(&mut h, 2);
    assert!(h.state().art_tex.is_some(), "artwork becomes a texture once");
    steps(&mut h, 1);
    click(&mut h, "Play");
    click(&mut h, "Next");
    click(&mut h, "Previous");
    h.state_mut().media.state.lock().unwrap().art = Some(("k2".into(), b"broken".to_vec()));
    h.state_mut().media.state.lock().unwrap().track = None;
    steps(&mut h, 2);
    assert!(has_text(&h, "Nothing playing") || h.state().settings.tab == Tab::Media);
    h.state_mut().settings.media_enabled = false;
    steps(&mut h, 2);
    click_contains(&mut h, "Turn it on in Settings");
    assert_eq!((h.state().settings.tab, h.state().settings_page), (Tab::Settings, 2));
    for s in [crate::weather::Sky::Clear, crate::weather::Sky::Snow] {
        let _ = panels_sky_label(s);
    }
}

fn panels_sky_label(s: crate::weather::Sky) -> &'static str {
    panels::sky_label_for_tests(s)
}

// ---------------------------------------------------------------------- to do

#[test]
fn todo_states_views_tick_and_add() {
    let _e = env();
    let mut h = app(Tab::Todo);
    live(&mut h);
    let set = |h: &mut H, s: todo::Status| {
        h.state_mut().todo.lock().unwrap().status = s;
        steps(h, 2);
    };
    set(&mut h, todo::Status::NotSetUp);
    click(&mut h, "Open Integrations settings");
    assert_eq!((h.state().settings.tab, h.state().settings_page), (Tab::Settings, 2));
    set_tab(&mut h, Tab::Todo);
    set(&mut h, todo::Status::Error("Token expired".into()));
    assert!(has_text(&h, "Token expired"));
    click(&mut h, "Try again");
    click(&mut h, "Sign in with Microsoft");
    set(&mut h, todo::Status::SigningIn { code: "ABCD-1234".into(), url: "https://microsoft.com/devicelogin".into() });
    click(&mut h, "Copy code");
    assert_eq!(fake::state().clipboard_text.as_deref(), Some("ABCD-1234"));
    click(&mut h, "Open page again");
    assert!(fake::called("open_url https://microsoft.com/devicelogin"));
    // Signed in: the four views.
    let today = Local::now().format("%Y-%m-%d").to_string();
    {
        let mut t = h.state_mut().todo.lock().unwrap();
        t.status = todo::Status::SignedIn;
        t.loading = true;
        t.account = "me@example.com".into();
        t.tasks = vec![
            task("1", "Due today", false, true, Some(today.clone())),
            task("2", "Done today", true, false, None),
            task("3", "Later", false, false, Some("2999-12-31".into())),
            task("4", "Someday", false, false, None),
            task("5", "Bad date", false, false, Some("not-a-date".into())),
        ];
    }
    steps(&mut h, 2);
    assert!(has_text(&h, "Due today") && has_text(&h, "Done today") && !has_text(&h, "Someday"));
    // A change that didn't reach Microsoft: a notice above the list, which stays.
    h.state_mut().todo.lock().unwrap().notice = Some("The task couldn't be updated (404).".into());
    steps(&mut h, 2);
    assert!(has_text(&h, "The task couldn't be updated (404).") && has_text(&h, "Due today"));
    h.state_mut().todo.lock().unwrap().notice = None;
    for v in 1..4 {
        h.state_mut().todo_view = v;
        steps(&mut h, 2);
    }
    assert!(has_text(&h, "Someday"));
    // Segmented control: "Today" is the first quarter of 380 px.
    let y = text_rect(&mut h, "Refresh").center().y;
    let left = rect_of(&h, "Overview").left() - 4.0;
    click_at(&mut h, pos2(left + 40.0, y));
    assert_eq!(h.state().todo_view, 0);
    click(&mut h, "Refresh");
    // Tick a task (optimistic) and open To Do from a row.
    let r = h.get_all_by_label("Mark as done").next().unwrap().rect();
    click_at(&mut h, r.center());
    assert!(h.state().todo.lock().unwrap().tasks.iter().find(|t| t.id == "1").unwrap().done);
    click_contains(&mut h, "Done today");
    assert!(fake::called("open_url https://to-do.office.com/tasks/"));
    fake::state().app_names.insert("com.microsoft.to-do-mac".into(), "Microsoft To Do".into());
    click_contains(&mut h, "Done today");
    assert!(fake::called("open_bundle com.microsoft.to-do-mac"));
    // Add with the button and with Enter.
    h.get_by_role(egui::accesskit::Role::TextInput).focus();
    steps(&mut h, 1);
    h.get_by_role(egui::accesskit::Role::TextInput).type_text("Buy milk");
    steps(&mut h, 2);
    assert_eq!(h.state().todo_new, "Buy milk");
    click(&mut h, "Add");
    assert!(h.state().todo_new.is_empty());
    h.get_by_role(egui::accesskit::Role::TextInput).focus();
    steps(&mut h, 1);
    h.get_by_role(egui::accesskit::Role::TextInput).type_text("Call Sam");
    steps(&mut h, 1);
    h.key_press(egui::Key::Enter);
    steps(&mut h, 2);
    assert!(h.state().todo_new.is_empty());
    // Nothing in a view.
    h.state_mut().todo.lock().unwrap().tasks.clear();
    steps(&mut h, 2);
    assert!(has_text(&h, "Nothing due today"));
    h.state_mut().todo_view = 1;
    steps(&mut h, 2);
    assert!(has_text(&h, "No tasks here"));
}

// ---------------------------------------------------------------------- weather

#[test]
fn weather_states_and_links() {
    let _e = env();
    let mut h = app(Tab::Weather);
    assert!(has_text(&h, "Source: Open-Meteo"));
    h.state_mut().settings.weather_fahrenheit = true;
    h.state_mut().weather.state.lock().unwrap().error = Some("Offline".into());
    h.state_mut().weather.state.lock().unwrap().loading = true;
    steps(&mut h, 2);
    assert!(has_text(&h, "· Offline"));
    click(&mut h, "Refresh");
    click_contains(&mut h, "Change city");
    assert_eq!((h.state().settings.tab, h.state().settings_page), (Tab::Settings, 2));
    set_tab(&mut h, Tab::Overview);
    set_tab(&mut h, Tab::Weather);
    {
        let mut w = h.state_mut().weather.state.lock().unwrap();
        w.temp = None;
        w.city.clear();
        w.source.clear();
        w.error = None;
    }
    h.state_mut().settings.weather_city = "Torino".into();
    steps(&mut h, 2);
    assert!(has_text(&h, "Source: —"));
    // Every sky is drawn on the overview and the weather tab.
    use crate::weather::Sky::*;
    let skies = [Clear, PartlyCloudy, Cloudy, Fog, Rain, Snow, Storm];
    {
        let mut w = h.state_mut().weather.state.lock().unwrap();
        *w = crate::weather::sample();
        for (i, d) in w.days.iter_mut().enumerate() {
            d.sky = skies[(i + 1) % skies.len()];
        }
        w.sky = Some(Fog);
    }
    steps(&mut h, 2);
    for s in skies {
        h.state_mut().weather.state.lock().unwrap().sky = Some(s);
        steps(&mut h, 1);
    }
    set_tab(&mut h, Tab::Overview);
}

// ---------------------------------------------------------------------- screenshots

#[test]
fn screenshots_grid_text_copy_and_capture() {
    let _e = env();
    let mut h = app(Tab::Screenshots);
    // Sample mode: buttons do nothing.
    click(&mut h, "Capture area");
    assert!(h.state().expanded);
    live(&mut h);
    let file = tmp("Screenshot 1.png");
    std::fs::write(&file, png(40, 30)).unwrap();
    {
        let mut s = h.state_mut().shots.state.lock().unwrap();
        s.folder = file.parent().unwrap().to_path_buf();
        s.shots[0].path = file.clone();
        s.thumbs.insert(file.clone(), (2, 2, vec![255; 16]));
        s.busy = Some("Reading the text…".into());
        s.message = Some("Screenshot saved".into());
        s.ocr = Some((file.clone(), "Recognised words".into()));
    }
    steps(&mut h, 2);
    assert!(h.state().shot_tex.contains_key(&file));
    assert_eq!(h.state().shot_tex.len(), 6, "the replaced sample picture's texture is released");
    assert_eq!(h.state().toast.as_ref().map(|t| t.text.as_str()), Some("Screenshot saved"));
    assert!(has_text(&h, "TEXT IN THE PICTURE") && has_text(&h, "Reading the text"));
    click(&mut h, "Copy");
    assert_eq!(fake::state().clipboard_text.as_deref(), Some("Recognised words"));
    click(&mut h, "Close");
    assert!(h.state().shots.state.lock().unwrap().ocr.is_none());
    // Folder link.
    let folder_name = file.parent().unwrap().file_name().unwrap().to_string_lossy().to_string();
    click_contains(&mut h, &folder_name);
    assert!(fake::called("open "));
    // Hover the first picture: Open, Copy, Text.
    let top = text_rect(&mut h, "Saved in").bottom() + 14.0;
    let left = rect_of(&h, "Overview").left() - 4.0;
    hover_at(&mut h, pos2(left + 60.0, top + 40.0));
    fake::take_calls();
    click(&mut h, "Open in Preview");
    assert!(fake::called(&format!("open {}", file.display())));
    hover_at(&mut h, pos2(left + 60.0, top + 40.0));
    click(&mut h, "Copy the picture");
    assert!(fake::called("pb_write_png"));
    hover_at(&mut h, pos2(left + 60.0, top + 40.0));
    fake::state().ocr = Some("Words".into());
    click(&mut h, "Read the text and copy it");
    let st = h.state().shots.state.clone();
    assert!(wait_for(|| st.lock().unwrap().ocr.is_some()));
    // Whole screen (ScreenCaptureKit, faked): closes the panel and reports back.
    fake::state().capture = [(1, String::new()), (2, String::new())].into_iter().collect();
    click(&mut h, "Whole screen");
    assert!(!h.state().expanded);
    assert!(wait_for(|| st.lock().unwrap().message.is_some()));
    // No pictures.
    h.state_mut().expanded = true;
    h.state_mut().shots.state.lock().unwrap().shots.clear();
    steps(&mut h, 2);
    assert!(has_text(&h, "No screenshots yet"));
}

// ---------------------------------------------------------------------- reminders

#[test]
fn reminders_for_meetings_and_tasks() {
    let _e = env();
    let mut h = app(Tab::Overview);
    live(&mut h);
    let t = now();
    {
        let mut c = h.state_mut().cal.lock().unwrap();
        c.access = calendar::Access::Granted;
        c.events = vec![
            event("m", "Standup", t + 120, 15, false, Some(("Zoom", "https://zoom.us/j/5"))),
            event("p", "Lunch", t + 240, 60, false, None),
            event("far", "Far away", t + 7200, 30, false, None),
        ];
    }
    let today = Local::now().format("%Y-%m-%d").to_string();
    {
        let mut td = h.state_mut().todo.lock().unwrap();
        td.status = todo::Status::SignedIn;
        td.tasks = vec![task("1", "Pay rent", false, false, Some(today.clone())), task("2", "Taxes", false, false, Some(today))];
    }
    // Only inside the installed app.
    h.state_mut().check_reminders();
    assert!(!fake::called("notify"));
    bundle::TEST_BUNDLED.store(true, Ordering::Relaxed);
    h.state_mut().check_reminders();
    let calls = fake::take_calls();
    assert!(calls.iter().any(|c| c.starts_with("notify ev-m-") && c.ends_with("https://zoom.us/j/5")));
    assert!(calls.iter().any(|c| c.starts_with("notify ev-p-") && c.contains("ical://ekevent/p")));
    assert!(!calls.iter().any(|c| c.contains("Far away")));
    let after_nine = Local::now().format("%H").to_string().as_str() >= "09";
    assert_eq!(calls.iter().any(|c| c.contains("2 tasks due today")), after_nine);
    // Checked at most every 20 s, and each reminder only once.
    h.state_mut().check_reminders();
    assert!(fake::take_calls().is_empty());
    h.state_mut().last_reminder_check = None;
    h.state_mut().check_reminders();
    assert!(fake::take_calls().is_empty());
    // One task.
    h.state_mut().reminded.clear();
    h.state_mut().last_reminder_check = None;
    h.state_mut().settings.meeting_reminders = false;
    h.state_mut().todo.lock().unwrap().tasks.truncate(1);
    h.state_mut().check_reminders();
    assert_eq!(fake::take_calls().iter().any(|c| c.contains("1 task due today")), after_nine);
}

// ---------------------------------------------------------------------- transcription

/// Everything Start needs: the installed app, a key, the opt-out confirmed, the microphone
/// allowed, and a data folder where the service fails at once (no audio, no network).
fn ready_to_start(h: &mut H) {
    bundle::TEST_BUNDLED.store(true, Ordering::Relaxed);
    fake::state().keychain.insert(crate::mac::kc_account(crate::transcribe::config::KEYCHAIN_ACCOUNT), "test-key".into());
    let a = h.state_mut();
    a.settings.tr_optout_confirmed = true;
    a.dir = unusable_dir();
}

fn wait_status(h: &H, f: impl Fn(&TrStatus) -> bool) -> bool {
    let sh = h.state().tr.shared.clone();
    wait_for(|| f(&sh.lock().unwrap().status))
}

#[test]
fn start_checks_explain_why_it_cannot_start() {
    let _e = env();
    let mut h = app(Tab::Transcribe);
    // Screenshot mode never starts.
    h.state_mut().start_transcription(Trigger::Manual);
    assert!(h.state().tr_error.is_none());
    live(&mut h);
    shared(&h).status = TrStatus::Idle;
    shared(&h).transcript = Transcript::default();
    steps(&mut h, 2);
    assert!(has_text(&h, "Both sides of the meeting"));
    // Not installed as an app.
    click(&mut h, "●  Start transcription");
    assert!(h.state().tr_error.as_deref().unwrap().contains("installed BeheNotch app"));
    assert!(has_text(&h, "Live transcription needs BeheNotch installed"));
    // No key → link to the settings.
    bundle::TEST_BUNDLED.store(true, Ordering::Relaxed);
    click(&mut h, "●  Start transcription");
    assert!(h.state().tr_error.as_deref().unwrap().contains("API key"));
    click_contains(&mut h, "Open settings");
    assert_eq!((h.state().settings.tab, h.state().settings_page), (Tab::Settings, 4));
    set_tab(&mut h, Tab::Transcribe);
    // Key, no opt-out.
    ready_to_start(&mut h);
    h.state_mut().settings.tr_optout_confirmed = false;
    click(&mut h, "●  Start transcription");
    assert!(h.state().tr_error.as_deref().unwrap().contains("opted out"));
    h.state_mut().settings.tr_optout_confirmed = true;
    // Microphone not decided yet → asks; denied → privacy link.
    fake::state().mic_auth = 0;
    click(&mut h, "●  Start transcription");
    assert!(fake::called("mic_request"));
    fake::state().mic_auth = 2;
    click(&mut h, "●  Start transcription");
    assert!(h.state().tr_error.as_deref().unwrap().contains("Microphone access is off"));
    click_contains(&mut h, "Privacy settings");
    assert!(fake::called("open_url x-apple.systempreferences:com.apple.preference.security?Privacy_Microphone"));
    // System audio only doesn't need the microphone; budget used up → override for one session.
    h.state_mut().settings.tr_mode = 2;
    h.state_mut().settings.tr_budget = 0.0;
    click(&mut h, "●  Start transcription");
    assert!(h.state().tr_error.as_deref().unwrap().contains("budget"));
    click_contains(&mut h, "Start anyway for this session");
    assert!(h.state().tr_error.is_none());
    assert!(h.state().tr_show_tip && h.state().settings.tr_tip_seen, "the headphones tip comes with the first start");
    // The service got the Start (and stopped at once: the folder can't be used).
    assert!(wait_status(&h, |s| matches!(s, TrStatus::Error(e) if e.contains("Couldn't create the transcript file"))));
    steps(&mut h, 2);
    assert!(has_text(&h, "Couldn't create the transcript file") && has_text(&h, "Stopped"));
    click_link(&mut h, "Got it");
    assert!(!h.state().tr_show_tip);
    // A system-audio problem links to its privacy page.
    shared(&h).status = TrStatus::Error("BeheNotch couldn't record system audio. Allow it in Privacy & Security › Screen & System Audio Recording.".into());
    steps(&mut h, 2);
    click_contains(&mut h, "Privacy settings");
    assert!(fake::called("open_url x-apple.systempreferences:com.apple.preference.security?Privacy_ScreenCapture"));
    // With the calendar granted, the current meeting names the transcript.
    let t = now();
    {
        let mut c = h.state_mut().cal.lock().unwrap();
        c.access = calendar::Access::Granted;
        c.events = vec![event("e", "Weekly sync", t - 60, 30, false, None), event("d", "All day", t - 3600, 24 * 60, true, None)];
    }
    assert_eq!(h.state().current_event_title().as_deref(), Some("Weekly sync"));
    h.state_mut().cal.lock().unwrap().access = calendar::Access::Denied;
    assert_eq!(h.state().current_event_title(), None);
    h.state_mut().settings.tr_export_dir = tmp("export").to_string_lossy().to_string();
    h.state_mut().start_transcription(Trigger::Manual);
}

#[test]
fn live_view_controls_messages_and_rename() {
    let _e = env();
    let mut h = app(Tab::Transcribe);
    assert!(has_text(&h, "Giulia") && has_text(&h, "Perfetto"));
    // Screenshot mode: Stop does nothing.
    click(&mut h, "■  Stop");
    live(&mut h);
    let md = tmp("t.md");
    {
        let mut sh = shared(&h);
        sh.files = Some((md.clone(), md.with_extension("json")));
        sh.notice = Some("System audio needs macOS 14.2".into());
        sh.countdown = Some(Instant::now() + Duration::from_secs(25));
        sh.transcript.entries.push_back(Entry::Gap { at_ms: 40_000, lost_secs: 12.0 });
        sh.transcript.partials.push(Partial { key: (1, 9), source: Source::System, speaker: None, text: "who is this".into(), start_ms: 41_000 });
        sh.status = TrStatus::Live;
    }
    // Over 80 % of the budget.
    {
        let month = crate::transcribe::usage::month_key(Local::now());
        h.state().tr.usage.lock().unwrap().costs.insert(month, 13.0);
    }
    steps(&mut h, 3);
    assert!(has_text(&h, "audio gap") && has_text(&h, "Speaker ?") && has_text(&h, "System audio needs macOS 14.2"));
    assert!(has_text(&h, "over 80%") && has_text(&h, "No speech for"));
    assert!(h.state().settings.tab == Tab::Transcribe && h.state().expanded, "the countdown opens the notch");
    click(&mut h, "Keep transcribing");
    let sh = h.state().tr.shared.clone();
    assert!(wait_for(|| sh.lock().unwrap().countdown.is_none()));
    // Copy, Markdown, File, Clear.
    click(&mut h, "Copy");
    assert!(fake::state().clipboard_text.as_deref().unwrap().contains("[Giulia]"));
    click(&mut h, "Markdown");
    assert!(fake::state().clipboard_text.as_deref().unwrap().contains("**Giulia**"));
    click(&mut h, "File");
    assert!(fake::called(&format!("open -R {}", md.display())));
    // Mute the microphone.
    click(&mut h, "Mute mic");
    assert!(wait_for(|| sh.lock().unwrap().mic_muted));
    steps(&mut h, 2);
    click(&mut h, "Unmute mic");
    assert!(wait_for(|| !sh.lock().unwrap().mic_muted));
    // Rename a speaker: click the chip, type, Enter. Only one turn of "B" is kept: with two
    // or more, every turn of that speaker opens its own field and they steal each other's
    // focus (see `renaming_a_speaker_with_several_turns`).
    bundle::TEST_BUNDLED.store(true, Ordering::Relaxed);
    {
        let mut s = shared(&h);
        s.notice = None;
        let mut seen = false;
        s.transcript.entries.retain(|e| match e {
            Entry::Turn(t) if t.speaker == "B" => !std::mem::replace(&mut seen, true),
            _ => true,
        });
    }
    h.state().tr.usage.lock().unwrap().costs.clear();
    steps(&mut h, 2);
    let chip = h.get_by_label("Giulia").rect();
    click_at(&mut h, chip.center());
    assert_eq!(h.state().tr_renaming.as_ref().map(|r| r.0.as_str()), Some("B"));
    steps(&mut h, 2);
    h.get_by_role(egui::accesskit::Role::TextInput).type_text(" R");
    steps(&mut h, 1);
    h.key_press(egui::Key::Enter);
    steps(&mut h, 2);
    assert!(wait_for(|| sh.lock().unwrap().transcript.speaker_name("B") == "Giulia R"));
    // Rename again, then Escape cancels.
    steps(&mut h, 2);
    let chip = h.get_by_label("Giulia R").rect();
    click_at(&mut h, chip.center());
    steps(&mut h, 2);
    assert!(h.state().tr_renaming.is_some());
    h.key_press(egui::Key::Escape);
    steps(&mut h, 2);
    assert!(h.state().tr_renaming.is_none());
    assert_eq!(sh.lock().unwrap().transcript.speaker_name("B"), "Giulia R");
    h.state_mut().expanded = true;
    // Other states of the status line, and how the audio is set up.
    for (st, mode, sep, aec) in [(TrStatus::Connecting, 0, true, true), (TrStatus::Reconnecting, 1, false, true), (TrStatus::Stopping, 2, false, false), (TrStatus::Idle, 0, false, false)] {
        h.state_mut().settings.tr_mode = mode;
        h.state_mut().settings.tr_separate = sep;
        h.state_mut().settings.tr_aec = aec;
        {
            let mut s = shared(&h);
            s.status = st;
            s.separate = sep;
            s.echo_cancelling = aec;
            s.capturing = (mode != 2, mode != 1);
        }
        steps(&mut h, 2);
    }
    // Stop while live (manual: this meeting won't be offered again until it ends).
    let zoom = DetMeeting { key: "zoom".into(), name: "Zoom".into() };
    h.state_mut().settings.tr_detect = true;
    fake::state().mic_users = vec![(4242, "us.zoom.xos".into())];
    h.state().tr_detector.state.lock().unwrap().current = Some(zoom.clone());
    h.state_mut().tr_last_meeting = Some(zoom);
    h.state_mut().settings.tr_mode = 0;
    shared(&h).status = TrStatus::Live;
    steps(&mut h, 2);
    click(&mut h, "■  Stop");
    assert_eq!(h.state().tr_suppressed.as_deref(), Some("zoom"));
    // Clear empties the view.
    click(&mut h, "Clear");
    assert!(wait_for(|| sh.lock().unwrap().transcript.entries.is_empty()));
    steps(&mut h, 2);
    assert!(has_text(&h, "Listening…"));
}

#[test]
fn long_transcript_offers_jump_to_live() {
    let _e = env();
    let mut h = app(Tab::Transcribe);
    {
        let mut sh = shared(&h);
        for i in 0..60 {
            sh.transcript.entries.push_back(turn(100 + i, Source::System, "A", 60_000 + i * 1000, "A line long enough to fill the transcript box quickly", Some("en"), None));
        }
    }
    steps(&mut h, 3);
    // Scroll up inside the transcript.
    let p = pos2(SHOT_W / 2.0, 300.0);
    h.event(egui::Event::PointerMoved(p));
    h.event(egui::Event::MouseWheel {
        unit: egui::MouseWheelUnit::Point,
        delta: vec2(0.0, 3000.0),
        phase: egui::TouchPhase::Move,
        source: egui::MouseWheelSource::Unknown,
        modifiers: Default::default(),
    });
    steps(&mut h, 4);
    // The pill sits at the bottom centre of the transcript box.
    let pill = pos2(SHOT_W / 2.0, PANEL_H - 16.0 - 22.0);
    h.event(egui::Event::PointerMoved(pill));
    for pressed in [true, false] {
        h.event(egui::Event::PointerButton { pos: pill, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() });
    }
    h.run_steps(1);
    assert!(h.state().tr_jump_live, "Jump to live was offered and clicked");
    steps(&mut h, 2);
    assert!(!h.state().tr_jump_live);
}

#[test]
fn microphone_picker() {
    let _e = env();
    let mut h = app(Tab::Transcribe);
    live(&mut h);
    fake::state().inputs_json = Some(
        r#"[{"uid":"mac","name":"MacBook Mic","transport":"builtin","default":true},{"uid":"bt","name":"AirPods","transport":"bluetooth"},{"uid":"u","name":"USB Mic","transport":"usb"},{"uid":"v","name":"Loopback","transport":"virtual"},{"uid":"i","name":"iPhone","transport":"iphone"},{"uid":"o","name":"Other","transport":"weird"}]"#.into(),
    );
    shared(&h).status = TrStatus::Live;
    steps(&mut h, 2);
    assert!(has_text(&h, "System default (MacBook Mic)"));
    let r = text_rect(&mut h, "System default (MacBook Mic)");
    click_at(&mut h, r.center());
    let r = text_rect(&mut h, "AirPods");
    click_at(&mut h, r.center());
    assert_eq!(h.state().settings.tr_mic_uid, "bt");
    // The list is read again after 3 s; a chosen microphone that's gone.
    h.state_mut().settings.tr_mic_uid = "gone".into();
    h.state_mut().tr_inputs_at = Some(Instant::now() - Duration::from_secs(5));
    fake::state().inputs_json = Some("[]".into());
    steps(&mut h, 2);
    assert!(has_text(&h, "Unavailable microphone"));
    h.state_mut().settings.tr_mic_uid.clear();
    steps(&mut h, 2);
    assert!(has_text(&h, "System default (none)"));
    // In screenshot mode the list is made up.
    h.state_mut().screenshot = Some(tmp("x.png"));
    assert_eq!(h.state_mut().inputs().len(), 3);
}

#[test]
fn shortcut_sleep_countdown_and_meeting_detection() {
    let _e = env();
    let mut h = app(Tab::Overview);
    live(&mut h);
    shared(&h).status = TrStatus::Idle;
    // The shortcut choice is handed to macOS once.
    h.state_mut().settings.tr_hotkey = 2;
    steps(&mut h, 1);
    assert!(fake::called("hotkey_set 2"));
    // Shortcut while idle → Start (refused here: not installed).
    fake::state().hotkey = 1;
    steps(&mut h, 1);
    assert!(h.state().tr_error.is_some());
    // Shortcut while live → Stop; sleep/lock while live → Stop.
    h.state_mut().tr_last_meeting = None;
    shared(&h).status = TrStatus::Live;
    fake::state().hotkey = 1;
    steps(&mut h, 1);
    fake::state().power = 1;
    steps(&mut h, 1);
    assert_eq!(fake::state().power, 0);
    // A meeting starts: ask (notch opens on Transcribe with a prompt).
    shared(&h).status = TrStatus::Idle;
    h.state_mut().settings.tr_detect = true;
    h.state_mut().expanded = false;
    let zoom = DetMeeting { key: "zoom".into(), name: "Zoom".into() };
    // The detection thread sees the same thing as the test.
    fake::state().mic_users = vec![(4242, "us.zoom.xos".into())];
    let set_meeting = |h: &mut H, m: Option<DetMeeting>| {
        h.state().tr_detector.state.lock().unwrap().current = m;
        steps(h, 2);
    };
    set_meeting(&mut h, Some(zoom.clone()));
    assert_eq!(h.state().tr_prompt.as_ref(), Some(&zoom));
    assert!(h.state().expanded && h.state().settings.tab == Tab::Transcribe);
    assert!(has_text(&h, "Meeting detected in Zoom"));
    click(&mut h, "Not now");
    assert_eq!(h.state().tr_suppressed.as_deref(), Some("zoom"));
    // It ends: the suppression goes.
    fake::state().mic_users.clear();
    set_meeting(&mut h, None);
    assert!(h.state().tr_suppressed.is_none());
    // Again, and Start from the prompt.
    fake::state().mic_users = vec![(4242, "us.zoom.xos".into())];
    set_meeting(&mut h, Some(zoom.clone()));
    ready_to_start(&mut h);
    click(&mut h, "Start");
    assert!(h.state().tr_prompt.is_none());
    assert!(wait_status(&h, |s| matches!(s, TrStatus::Error(_))));
    // "Always for Zoom" remembers the choice and starts.
    fake::state().mic_users.clear();
    set_meeting(&mut h, None);
    shared(&h).status = TrStatus::Idle;
    fake::state().mic_users = vec![(4242, "us.zoom.xos".into())];
    set_meeting(&mut h, Some(zoom.clone()));
    click(&mut h, "Always for Zoom");
    assert_eq!(h.state().settings.tr_app_modes.get("zoom"), Some(&1));
    // Auto mode starts without asking; ignore mode does nothing.
    fake::state().mic_users.clear();
    set_meeting(&mut h, None);
    shared(&h).status = TrStatus::Idle;
    fake::state().mic_users = vec![(4242, "us.zoom.xos".into())];
    set_meeting(&mut h, Some(zoom.clone()));
    assert!(h.state().tr_prompt.is_none());
    fake::state().mic_users.clear();
    set_meeting(&mut h, None);
    h.state_mut().settings.tr_app_modes.insert("zoom".into(), 2);
    fake::state().mic_users = vec![(4242, "us.zoom.xos".into())];
    set_meeting(&mut h, Some(zoom.clone()));
    assert!(h.state().tr_prompt.is_none());
    // A prompt goes away once transcription runs.
    h.state_mut().tr_prompt = Some(zoom.clone());
    shared(&h).status = TrStatus::Live;
    steps(&mut h, 2);
    assert!(h.state().tr_prompt.is_none());
    // Live for a detected meeting: when it ends, a grace period, then Stop.
    shared(&h).trigger = Some(Trigger::Meeting("zoom".into(), "Zoom".into()));
    fake::state().mic_users.clear();
    set_meeting(&mut h, None);
    assert!(h.state().tr_grace_until.is_some());
    // The meeting comes back within the grace period: keep going.
    fake::state().mic_users = vec![(4242, "us.zoom.xos".into())];
    set_meeting(&mut h, Some(zoom.clone()));
    assert!(h.state().tr_grace_until.is_none());
    fake::state().mic_users.clear();
    set_meeting(&mut h, None);
    h.state_mut().tr_grace_until = Some(Instant::now() - Duration::from_millis(1));
    steps(&mut h, 1);
    assert!(h.state().tr_grace_until.is_none());
    // Silence countdown opens the notch on Transcribe once.
    h.state_mut().expanded = false;
    h.state_mut().settings.tab = Tab::Overview;
    shared(&h).countdown = Some(Instant::now() + Duration::from_secs(30));
    steps(&mut h, 1);
    assert!(h.state().expanded && h.state().settings.tab == Tab::Transcribe);
    shared(&h).countdown = None;
    steps(&mut h, 1);
    assert!(!h.state().tr_countdown_shown);
    shared(&h).status = TrStatus::Idle;
}

/// With several turns of the same speaker on screen, the field opens only on the turn whose
/// chip was clicked, keeps the focus and renames every turn of that speaker.
#[test]
fn renaming_a_speaker_with_several_turns() {
    let _e = env();
    let mut h = app(Tab::Transcribe);
    let chip = h.get_all_by_label("Giulia").last().unwrap().rect();
    click_at(&mut h, chip.center());
    steps(&mut h, 3);
    assert!(h.state().tr_renaming.is_some(), "the rename field stays open");
    assert_eq!(h.get_all_by_role(egui::accesskit::Role::TextInput).count(), 1, "one field, on the clicked turn");
    h.get_by_role(egui::accesskit::Role::TextInput).type_text(" B.");
    steps(&mut h, 1);
    h.key_press(egui::Key::Enter);
    steps(&mut h, 2);
    let sh = h.state().tr.shared.clone();
    assert!(wait_for(|| sh.lock().unwrap().transcript.speaker_name("B") == "Giulia B."));
    steps(&mut h, 2);
    assert!(h.state().tr_renaming.is_none());
    assert!(h.get_all_by_label("Giulia B.").count() >= 2, "every turn of the speaker shows the new name");
}

// ---------------------------------------------------------------------- settings

fn settings_page(h: &mut H, page: usize) {
    VIEW_TOP.with(|v| v.set(144.0));
    h.state_mut().settings_page = page;
    set_tab(h, Tab::Settings);
}

fn checkbox(h: &mut H, label: &str) {
    let r = find_visible(h, |n| n.role() == egui::accesskit::Role::CheckBox && n.label().as_deref() == Some(label), 0);
    click_at(h, r.center());
}

#[test]
fn settings_general() {
    let _e = env();
    let mut h = app(Tab::Settings);
    // The page control: "Appearance" is the second of five.
    let y = rect_of(&h, "Overview").bottom() + 17.0 + 17.0;
    let left = rect_of(&h, "Overview").left() - 4.0;
    click_at(&mut h, pos2(left + (PANEL_W - 28.0) * 1.5 / 5.0, y));
    assert_eq!(h.state().settings_page, 1);
    settings_page(&mut h, 0);
    live(&mut h);
    steps(&mut h, 2);
    checkbox(&mut h, "Open BeheNotch at login");
    assert!(fake::called("set_login_item true"));
    assert_eq!(h.state().login_item, Some(true));
    h.state_mut().login_item = None;
    steps(&mut h, 2);
    assert!(has_text(&h, "Open at login works once BeheNotch is installed"));
    // DEV: first click on "Update" asks for confirmation (the second would replace the app).
    click(&mut h, "Update BeheNotch in Applications");
    assert!(h.state().promote_confirm.is_some());
    assert!(h.query_by_label("Click again to replace BeheNotch in Applications").is_some());
    h.state_mut().install_error = Some("Couldn't build the DEV app".into());
    steps(&mut h, 2);
    assert!(has_text(&h, "Couldn't build the DEV app"));
    click_link(&mut h, "Transcription settings");
    assert_eq!(h.state().settings_page, 4);
    settings_page(&mut h, 0);
    // Clipboard history off → applied at once.
    checkbox(&mut h, "Keep a history of what I copy");
    assert!(!h.state().settings.clipboard_enabled);
    assert!(!clipboard::ENABLED.load(Ordering::Relaxed));
    h.state_mut().clip.lock().unwrap().sample = true;
    click(&mut h, "Clear history (keeps pins)");
    assert!(h.state().clip.lock().unwrap().items.iter().all(|i| i.pinned));
    // Permission rows open System Settings.
    click_near(&mut h, "PERMISSIONS", 40.0, 4.0 + 3.0 + 12.0);
    assert!(fake::called("open_url x-apple.systempreferences:"));
    // The Applications copy.
    bundle::TEST_PROD.store(true, Ordering::Relaxed);
    steps(&mut h, 2);
    assert!(has_text(&h, "This is BeheNotch in Applications."));
}

#[test]
fn settings_appearance() {
    let _e = env();
    let mut h = app(Tab::Settings);
    settings_page(&mut h, 1);
    click(&mut h, "Ocean");
    assert_eq!(h.state().settings.accent, 4);
    assert_eq!(ACCENT.load(Ordering::Relaxed), 4);
    click(&mut h, "Midnight");
    assert_eq!(h.state().settings.tint, 3);
    let gold_r = rect_of(&h, "Gold");
    hover_at(&mut h, gold_r.center());
    checkbox(&mut h, "Weather");
    assert!(h.state().settings.hidden_tabs.contains(&Tab::Weather));
    checkbox(&mut h, "Weather");
    assert!(!h.state().settings.hidden_tabs.contains(&Tab::Weather));
    let sliders: Vec<Rect> = h.get_all_by_role(egui::accesskit::Role::Slider).map(|n| n.rect()).collect();
    assert_eq!(sliders.len(), 2);
    for r in sliders {
        click_at(&mut h, pos2(r.left() + 5.0, r.center().y));
    }
    assert!(h.state().settings.opacity > 0.95, "transparency 0 %");
    assert!((h.state().settings.hover_delay - 0.2).abs() < 1e-3);
    assert!(h.state().settings_dirty.is_some());
}

#[test]
fn settings_integrations() {
    let _e = env();
    let mut h = app(Tab::Settings);
    settings_page(&mut h, 2);
    live(&mut h);
    steps(&mut h, 2);
    // Save a client ID (Keychain), then sign in, sign out, remove.
    h.state_mut().todo_id_input = "client-123".into();
    h.state_mut().todo_tenant_input = "organizations".into();
    steps(&mut h, 1);
    let save = h.get_all_by_label("Save").next().unwrap().rect();
    click_at(&mut h, save.center());
    assert_eq!(h.state().todo_saved, ("client-123".to_string(), "organizations".to_string()));
    assert_eq!(todo::saved_config(), ("client-123".to_string(), "organizations".to_string()));
    h.state_mut().todo.lock().unwrap().status = todo::Status::SignedOut;
    steps(&mut h, 2);
    click(&mut h, "Sign in");
    assert_eq!(h.state().settings.tab, Tab::Todo);
    settings_page(&mut h, 2);
    h.state_mut().todo.lock().unwrap().status = todo::Status::SignedIn;
    steps(&mut h, 2);
    click(&mut h, "Sign out");
    click(&mut h, "Remove");
    assert!(h.state().todo_saved.0.is_empty());
    assert_eq!(todo::saved_config().0, "");
    click_contains(&mut h, "Open Azure app registrations");
    assert!(fake::called("open_url https://portal.azure.com/"));
    // Now playing off.
    checkbox(&mut h, "Show what's playing and the controls");
    assert!(!h.state().settings.media_enabled);
    assert!(!*h.state().media.enabled.lock().unwrap());
    // Screenshot folder: "~/" is expanded on Save; or back to macOS's folder.
    h.state_mut().settings.shots_folder = "~/Pictures/Shots".into();
    steps(&mut h, 1);
    click_nth(&mut h, "Save", 1);
    assert!(h.state().settings.shots_folder.ends_with("/Pictures/Shots") && !h.state().settings.shots_folder.starts_with('~'));
    click(&mut h, "Use macOS's folder");
    assert!(h.state().settings.shots_folder.is_empty());
    // Weather: Fahrenheit, Save, WeatherKit with its key.
    checkbox(&mut h, "Fahrenheit");
    assert!(h.state().settings.weather_fahrenheit);
    click_nth(&mut h, "Save", 2);
    click_near(&mut h, "WEATHER", 200.0, 4.0 + 3.0 + 17.0);
    assert_eq!(h.state().settings.weather_provider, 1);
    h.state_mut().wk_key_input = "-----BEGIN PRIVATE KEY-----".into();
    h.state_mut().weather.state.lock().unwrap().error = Some("WeatherKit: 401".into());
    steps(&mut h, 2);
    assert!(has_text(&h, "WeatherKit: 401") && has_text(&h, "No key yet"));
    click(&mut h, "Save key");
    assert_eq!(h.state().wk_key_saved, Some(true));
    assert!(fake::state().keychain.contains_key(&crate::mac::kc_account(weather::KC_WEATHERKIT_KEY)));
    click(&mut h, "Remove key");
    assert_eq!(h.state().wk_key_saved, Some(false));
    click_contains(&mut h, "Open Full Disk Access");
    assert!(fake::called("open_url x-apple.systempreferences:com.apple.preference.security?Privacy_AllFiles"));
    // Changing only the tenant of a saved registration also saves.
    h.state_mut().todo_saved = ("id".into(), "common".into());
    h.state_mut().todo_tenant_input = "  ".into();
    steps(&mut h, 1);
    let save = h.get_all_by_label("Save").next().unwrap().rect();
    click_at(&mut h, save.center());
    assert_eq!(h.state().todo_saved.1, "common");
}

#[test]
fn settings_alerts() {
    let _e = env();
    let mut h = app(Tab::Settings);
    settings_page(&mut h, 3);
    assert!(has_text(&h, "Allowed"));
    live(&mut h);
    steps(&mut h, 2);
    assert!(has_text(&h, "Available in the installed app"));
    click(&mut h, "Send a test alert");
    assert!(!fake::called("notify"));
    bundle::TEST_BUNDLED.store(true, Ordering::Relaxed);
    for (v, text) in [(Some(false), "Turned off in System Settings"), (None, "Waiting for macOS"), (Some(true), "Allowed")] {
        fake::state().notify_allowed = v;
        steps(&mut h, 2);
        assert!(has_text(&h, text));
    }
    click(&mut h, "Send a test alert");
    assert!(fake::called("notify test"));
    click(&mut h, "Notification settings");
    assert!(fake::called("open_url x-apple.systempreferences:com.apple.Notifications-Settings.extension"));
    checkbox(&mut h, "Remind me before meetings");
    checkbox(&mut h, "Tell me each morning what's due today");
    assert!(!h.state().settings.meeting_reminders && !h.state().settings.todo_reminders);
    let r = h.get_by_role(egui::accesskit::Role::Slider).rect();
    click_at(&mut h, pos2(r.right() - 3.0, r.center().y));
    assert_eq!(h.state().settings.reminder_minutes, 30);
}

#[test]
fn settings_transcription() {
    let _e = env();
    let mut h = app(Tab::Settings);
    settings_page(&mut h, 4);
    assert!(has_text(&h, "ASSEMBLYAI · EU ONLY"));
    live(&mut h);
    h.state_mut().tr_key_saved = None;
    h.state_mut().dir = tmp("data");
    steps(&mut h, 2);
    assert_eq!(h.state().tr_key_saved, Some(false));
    // Save the key in the Keychain, then remove it.
    h.state_mut().tr_key_input = "  my-key  ".into();
    click(&mut h, "Save key");
    assert_eq!(h.state().tr_key_saved, Some(true));
    assert_eq!(crate::mac::keychain_get(crate::transcribe::config::KEYCHAIN_ACCOUNT).as_deref(), Some("my-key"));
    assert!(h.state().tr_key_input.is_empty());
    {
        let mut s = shared(&h);
        s.testing = true;
    }
    steps(&mut h, 2);
    {
        let mut s = shared(&h);
        s.testing = false;
        s.test_result = Some(Ok("Connected — the key works.".into()));
    }
    steps(&mut h, 2);
    assert!(has_text(&h, "the key works"));
    shared(&h).test_result = Some(Err("AssemblyAI didn't accept the API key.".into()));
    steps(&mut h, 2);
    click(&mut h, "Remove");
    assert_eq!(h.state().tr_key_saved, Some(false));
    assert!(crate::mac::keychain_get(crate::transcribe::config::KEYCHAIN_ACCOUNT).is_none());
    // Opt-out confirmation and the address to write to.
    checkbox(&mut h, "I confirm my AssemblyAI account is opted out of model training (required for zero retention)");
    assert!(h.state().settings.tr_optout_confirmed);
    click_link(&mut h, "data-opt-out@assemblyai.com (copy)");
    assert_eq!(fake::state().clipboard_text.as_deref(), Some("data-opt-out@assemblyai.com"));
    // Audio source (three-way control under "AUDIO").
    click_near(&mut h, "AUDIO", 230.0, 4.0 + 3.0 + 17.0);
    assert_eq!(h.state().settings.tr_mode, 2);
    for label in ["Keep me and the others apart (two sessions, like Granola)", "Echo cancellation and noise suppression on the microphone", "Keep local audio (.wav next to the transcript)", "Notice when a meeting starts"] {
        checkbox(&mut h, label);
    }
    assert!(!h.state().settings.tr_separate && !h.state().settings.tr_aec && h.state().settings.tr_keep_audio && h.state().settings.tr_detect);
    click(&mut h, "Open folder");
    assert!(fake::called("open ") && crate::transcribe::store::folder(&h.state().dir).is_dir());
    // Copy folder: Open, Turn off.
    let export = tmp("vault");
    h.state_mut().settings.tr_export_dir = export.to_string_lossy().to_string();
    steps(&mut h, 2);
    click(&mut h, "Open");
    assert!(export.is_dir());
    click(&mut h, "Turn off");
    assert!(h.state().settings.tr_export_dir.is_empty());
    // Budget and rates (drag values), silence and grace (sliders).
    // Budget, call rate, mic rate (the sliders' value boxes come after them).
    let money = find_visible(&mut h, |n| matches_text(n, "Monthly budget"), 0);
    let _ = money;
    let spins: Vec<Rect> = h.get_all_by_role(egui::accesskit::Role::SpinButton).map(|n| n.rect()).take(3).collect();
    assert_eq!(spins.len(), 3);
    for r in &spins {
        h.event(egui::Event::PointerMoved(r.center()));
        h.event(egui::Event::PointerButton { pos: r.center(), button: egui::PointerButton::Primary, pressed: true, modifiers: Default::default() });
        h.event(egui::Event::PointerMoved(r.center() + vec2(40.0, 0.0)));
        h.event(egui::Event::PointerButton { pos: r.center() + vec2(40.0, 0.0), button: egui::PointerButton::Primary, pressed: false, modifiers: Default::default() });
        steps(&mut h, 2);
    }
    assert!(h.state().settings.tr_budget > crate::transcribe::config::DEFAULT_MONTHLY_BUDGET);
    for r in h.get_all_by_role(egui::accesskit::Role::Slider).map(|n| n.rect()).collect::<Vec<_>>() {
        click_at(&mut h, pos2(r.left() + 3.0, r.center().y));
    }
    assert_eq!((h.state().settings.tr_silence_minutes, h.state().settings.tr_grace_secs), (1, 10));
    // Per-app mode: Zoom → Ignore; shortcut → ⌃⌥⌘T.
    let r = text_rect(&mut h, "Zoom (web)");
    let zoom = h.query_all_by(|n| n.value().as_deref() == Some("Zoom")).next().unwrap().rect();
    let _ = r;
    click_at(&mut h, pos2(zoom.left() + 120.0 + 6.0 + 125.0, zoom.center().y));
    assert_eq!(h.state().settings.tr_app_modes.get("zoom"), Some(&2));
    click_near(&mut h, "Start/stop shortcut", 230.0, 3.0 + 17.0);
    assert_eq!(h.state().settings.tr_hotkey, 2);
    // Budget colour when it's nearly used.
    let month = crate::transcribe::usage::month_key(Local::now());
    h.state().tr.usage.lock().unwrap().costs.insert(month, 100.0);
    steps(&mut h, 2);
    assert!(h.state().settings_dirty.is_some());
}
