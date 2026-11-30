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
                std::thread::sleep(std::time::Duration::from_millis(500));
                status = mac::cal_status();
            }
        }
        if status != 3 {
            let mut s = st.lock().unwrap();
            s.access = Access::Denied;
            s.events = sample_events();
            ctx.request_repaint();
            // Keep checking in case permission is given later in Settings.
            loop {
                std::thread::sleep(std::time::Duration::from_secs(5));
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
            std::thread::sleep(std::time::Duration::from_secs(60));
        }
    });
    state
}
