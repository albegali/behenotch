//! Today's and tomorrow's events from the Mac's calendars (EventKit), refreshed every 60 s.

use crate::mac;
use chrono::{Duration, Local, NaiveTime, TimeZone};
use serde::Deserialize;
use std::sync::{Arc, Mutex};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Access {
    Waiting,
    Granted,
    Denied,
    Sample,
}

#[derive(Clone, Debug)]
pub struct Meeting {
    pub service: &'static str,
    pub url: String,
}

#[derive(Clone, Debug)]
pub struct CalEvent {
    pub id: String,
    pub title: String,
    pub start: i64,
    pub end: i64,
    pub all_day: bool,
    pub calendar: String,
    pub color: [u8; 3],
    pub location: String,
    pub meeting: Option<Meeting>,
}

pub struct CalendarState {
    pub access: Access,
    pub events: Vec<CalEvent>,
}

#[derive(Deserialize)]
struct RawEvent {
    id: String,
    title: String,
    start: f64,
    end: f64,
    all_day: bool,
    calendar: String,
    color: String,
    location: String,
    url: String,
    notes: String,
}

pub fn parse_hex(s: &str) -> [u8; 3] {
    let s = s.trim_start_matches('#');
    let v = u32::from_str_radix(s, 16).unwrap_or(0x0A84FF);
    [(v >> 16) as u8, (v >> 8) as u8, v as u8]
}

/// Find a video-call link in the event's URL, location or notes.
pub fn detect_meeting(url: &str, location: &str, notes: &str) -> Option<Meeting> {
    const PATTERNS: [(&str, &str); 7] = [
        ("teams.microsoft.com/l/meetup-join", "Microsoft Teams"),
        ("teams.live.com/meet", "Microsoft Teams"),
        ("zoom.us/j/", "Zoom"),
        ("zoom.us/my/", "Zoom"),
        ("meet.google.com/", "Google Meet"),
        ("webex.com/", "Webex"),
        ("facetime.apple.com/", "FaceTime"),
    ];
    for text in [url, location, notes] {
        for (pat, service) in PATTERNS {
            if let Some(i) = text.find(pat) {
                let start = text[..i].rfind("https://").or_else(|| text[..i].rfind("http://")).unwrap_or(i);
                let rest = &text[start..];
                let end = rest
                    .find(|c: char| c.is_whitespace() || matches!(c, '<' | '>' | '"' | ')' | '|'))
                    .unwrap_or(rest.len());
                let mut u = rest[..end].to_string();
                if !u.starts_with("http") {
                    u = format!("https://{u}");
                }
                return Some(Meeting { service, url: u });
            }
        }
    }
    None
}

pub fn service_color(service: &str) -> [u8; 3] {
    match service {
        "Microsoft Teams" => [0x62, 0x64, 0xA7],
        "Webex" => [0x00, 0x7A, 0xA3],
        "FaceTime" => [0x34, 0xC7, 0x59],
        "Zoom" => [0x2D, 0x8C, 0xFF],
        "Google Meet" => [0x00, 0x89, 0x7B],
        _ => [0x0A, 0x84, 0xFF],
    }
}

fn day_start(offset_days: i64) -> i64 {
    let today = Local::now().date_naive() + Duration::days(offset_days);
    Local
        .from_local_datetime(&today.and_time(NaiveTime::MIN))
        .earliest()
        .map(|d| d.timestamp())
        .unwrap_or(0)
}

fn fetch() -> Vec<CalEvent> {
    let a = day_start(0);
    let b = day_start(2);
    let Some(json) = mac::cal_fetch_json(a, b) else { return Vec::new() };
    let raw: Vec<RawEvent> = serde_json::from_str(&json).unwrap_or_default();
    let mut out: Vec<CalEvent> = raw
        .into_iter()
        .map(|r| CalEvent {
            meeting: detect_meeting(&r.url, &r.location, &r.notes),
            id: r.id,
            title: r.title,
            start: r.start as i64,
            end: r.end as i64,
            all_day: r.all_day,
            calendar: r.calendar,
            color: parse_hex(&r.color),
            location: r.location,
        })
        .collect();
    out.sort_by_key(|e| (e.start, !e.all_day));
    out
}

pub fn sample_events() -> Vec<CalEvent> {
    let t0 = day_start(0);
    let t1 = day_start(1);
    let ev = |id: &str, title: &str, day: i64, h: i64, m: i64, mins: i64, color: [u8; 3], loc: &str, meet: Option<(&'static str, &str)>| CalEvent {
        id: id.into(),
        title: title.into(),
        start: day + h * 3600 + m * 60,
        end: day + h * 3600 + m * 60 + mins * 60,
        all_day: false,
        calendar: "Work".into(),
        color,
        location: loc.into(),
        meeting: meet.map(|(s, u)| Meeting { service: s, url: u.into() }),
    };
    vec![
        ev("s1", "Weekly team sync", t0, 9, 30, 30, [0x0A, 0x84, 0xFF], "", Some(("Microsoft Teams", "https://teams.microsoft.com/l/meetup-join/sample1"))),
        ev("s2", "Product review", t0, 11, 0, 60, [0xFF, 0x9F, 0x0A], "Room 4.2", Some(("Zoom", "https://zoom.us/j/000000"))),
        ev("s3", "Focus block", t0, 14, 0, 90, [0x30, 0xD1, 0x58], "", None),
        ev("s4", "1:1 with manager", t0, 16, 30, 30, [0x0A, 0x84, 0xFF], "", Some(("Google Meet", "https://meet.google.com/abc-defg-hij"))),
        ev("s5", "Design standup", t1, 9, 0, 15, [0xBF, 0x5A, 0xF2], "", Some(("Microsoft Teams", "https://teams.microsoft.com/l/meetup-join/sample2"))),
        ev("s6", "Lunch with Sam", t1, 12, 30, 60, [0xFF, 0x37, 0x5F], "Bistro", None),
        ev("s7", "Quarterly planning", t1, 15, 0, 120, [0x0A, 0x84, 0xFF], "", Some(("Microsoft Teams", "https://teams.microsoft.com/l/meetup-join/sample3"))),
    ]
}

/// How often events are read again, how often permission is checked (while asking, and
/// after a refusal). Tests run the same loop faster.
#[cfg(not(test))]
const TIMING: (std::time::Duration, std::time::Duration, std::time::Duration) =
    (std::time::Duration::from_secs(60), std::time::Duration::from_millis(500), std::time::Duration::from_secs(5));
#[cfg(test)]
const TIMING: (std::time::Duration, std::time::Duration, std::time::Duration) =
    (std::time::Duration::from_millis(40), std::time::Duration::from_millis(10), std::time::Duration::from_millis(10));

pub fn start(ctx: egui::Context, screenshot: bool) -> Arc<Mutex<CalendarState>> {
    let state = Arc::new(Mutex::new(CalendarState {
        access: if screenshot { Access::Sample } else { Access::Waiting },
        events: if screenshot { sample_events() } else { Vec::new() },
    }));
    if screenshot {
        return state;
    }
    let st = state.clone();
    std::thread::spawn(move || {
        let mut status = mac::cal_status();
        if status == 0 {
            mac::cal_request();
            while status == 0 {
                std::thread::sleep(TIMING.1);
                status = mac::cal_status();
            }
        }
        if status != 3 {
            {
                // Released before waiting: the panel reads this state every frame.
                let mut s = st.lock().unwrap();
                s.access = Access::Denied;
                s.events = sample_events();
            }
            ctx.request_repaint();
            // Keep checking in case permission is given later in Settings.
            loop {
                std::thread::sleep(TIMING.2);
                if mac::cal_status() == 3 {
                    break;
                }
            }
        }
        loop {
            let events = fetch();
            {
                let mut s = st.lock().unwrap();
                s.access = Access::Granted;
                s.events = events;
            }
            ctx.request_repaint();
            std::thread::sleep(TIMING.0);
        }
    });
    state
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mac::fake;

    fn wait_for(st: &Arc<Mutex<CalendarState>>, f: impl Fn(&CalendarState) -> bool) -> bool {
        let t = std::time::Instant::now();
        while t.elapsed() < std::time::Duration::from_secs(5) {
            // try_lock: a state that stays locked fails the test instead of hanging it.
            if let Ok(s) = st.try_lock() {
                if f(&s) {
                    return true;
                }
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        false
    }

    #[test]
    fn meeting_links_in_url_location_or_notes() {
        let m = detect_meeting("https://teams.microsoft.com/l/meetup-join/19%3a abc", "", "").unwrap();
        assert_eq!((m.service, m.url.as_str()), ("Microsoft Teams", "https://teams.microsoft.com/l/meetup-join/19%3a"));
        let m = detect_meeting("", "Room 2 | https://us02web.zoom.us/j/123?pwd=x)", "").unwrap();
        assert_eq!((m.service, m.url.as_str()), ("Zoom", "https://us02web.zoom.us/j/123?pwd=x"));
        let m = detect_meeting("", "", "Join: <http://meet.google.com/abc-defg-hij>").unwrap();
        assert_eq!((m.service, m.url.as_str()), ("Google Meet", "http://meet.google.com/abc-defg-hij"));
        // No scheme in front: https is added.
        let m = detect_meeting("", "zoom.us/my/someone", "").unwrap();
        assert_eq!(m.url, "https://zoom.us/my/someone");
        assert_eq!(detect_meeting("", "", "\"https://teams.live.com/meet/9\"").unwrap().url, "https://teams.live.com/meet/9");
        assert_eq!(detect_meeting("", "", "x https://acme.webex.com/meet/bob y").unwrap().service, "Webex");
        assert_eq!(detect_meeting("https://facetime.apple.com/join#v=1", "", "").unwrap().service, "FaceTime");
        assert!(detect_meeting("https://example.com", "Room 4.2", "bring snacks").is_none());
        // The URL field wins over the notes.
        assert_eq!(detect_meeting("https://zoom.us/j/1", "", "https://meet.google.com/xyz").unwrap().service, "Zoom");
    }

    #[test]
    fn colours() {
        assert_eq!(parse_hex("#FF9F0A"), [0xFF, 0x9F, 0x0A]);
        assert_eq!(parse_hex("30d158"), [0x30, 0xD1, 0x58]);
        assert_eq!(parse_hex("not a colour"), [0x0A, 0x84, 0xFF]);
        for s in ["Microsoft Teams", "Webex", "FaceTime", "Zoom", "Google Meet", "Other"] {
            assert_ne!(service_color(s), [0, 0, 0]);
        }
        assert_eq!(service_color("Microsoft Teams"), [0x62, 0x64, 0xA7]);
        assert_eq!(service_color("Other"), [0x0A, 0x84, 0xFF]);
    }

    #[test]
    fn days_and_samples() {
        let (a, b, c) = (day_start(0), day_start(1), day_start(2));
        assert!(a <= Local::now().timestamp() && Local::now().timestamp() < b);
        // 23–25 h per day (daylight saving changes).
        assert!((82_800..=90_000).contains(&(b - a)) && (82_800..=90_000).contains(&(c - b)));
        let ev = sample_events();
        assert_eq!(ev.len(), 7);
        assert!(ev.iter().all(|e| e.end > e.start && !e.all_day));
        assert!(ev.iter().filter(|e| e.start < b).count() == 4, "four today, three tomorrow");
        assert!(ev.iter().any(|e| e.meeting.is_none()));
    }

    #[test]
    fn screenshot_mode_uses_samples_without_asking() {
        let _g = fake::serial();
        fake::reset();
        let st = start(egui::Context::default(), true);
        let s = st.lock().unwrap();
        assert_eq!(s.access, Access::Sample);
        assert_eq!(s.events.len(), 7);
        drop(s);
        assert!(!fake::called("cal_request"));
    }

    #[test]
    fn reads_events_once_allowed() {
        let _g = fake::serial();
        fake::reset();
        {
            let mut f = fake::state();
            f.cal_status_queue = [0, 0].into_iter().collect();
            f.cal_json = Some(
                r##"[{"id":"b","title":"Later","start":2000,"end":3000,"all_day":false,"calendar":"Work","color":"#FF0000","location":"","url":"","notes":"https://zoom.us/j/42"},
                    {"id":"a","title":"Holiday","start":1000,"end":90000,"all_day":true,"calendar":"Home","color":"#00FF00","location":"Beach","url":"","notes":""},
                    {"id":"c","title":"Same start","start":1000,"end":1500,"all_day":false,"calendar":"Work","color":"x","location":"","url":"","notes":""}]"##
                    .into(),
            );
        }
        let st = start(egui::Context::default(), false);
        assert!(wait_for(&st, |s| s.access == Access::Granted && s.events.len() == 3));
        assert!(fake::called("cal_request"), "permission asked when not yet decided");
        let s = st.lock().unwrap();
        let ids: Vec<&str> = s.events.iter().map(|e| e.id.as_str()).collect();
        assert_eq!(ids, vec!["a", "c", "b"], "by start; all-day first on a tie");
        assert_eq!(s.events[2].meeting.as_ref().unwrap().service, "Zoom");
        assert_eq!(s.events[0].color, [0, 0xFF, 0]);
        assert_eq!((s.events[0].calendar.as_str(), s.events[0].location.as_str()), ("Home", "Beach"));
        drop(s);
        // Broken JSON or no answer: an empty list, not a crash.
        fake::state().cal_json = Some("nonsense".into());
        assert!(wait_for(&st, |s| s.events.is_empty()));
        fake::state().cal_json = None;
        assert!(fetch().is_empty());
    }

    /// With Calendar access off, the samples are shown and the state stays readable while
    /// the thread waits for permission (the panel locks it every frame).
    #[test]
    fn refused_access_shows_samples_without_holding_the_state() {
        let _g = fake::serial();
        fake::reset();
        fake::state().cal_status = 2;
        fake::state().cal_json = Some("[]".into());
        let st = start(egui::Context::default(), false);
        assert!(wait_for(&st, |s| s.access == Access::Denied && !s.events.is_empty()));
        // Still waiting for permission: the state can be read at any moment.
        for _ in 0..20 {
            assert!(st.try_lock().is_ok(), "the state is never held while waiting");
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(!fake::called("cal_request"), "a refusal isn't asked again");
        // Permission given: the wait ends, the lock is released and events are read.
        fake::state().cal_status = 3;
        assert!(wait_for(&st, |s| s.access == Access::Granted && s.events.is_empty()));
        fake::reset();
    }
}
