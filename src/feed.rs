//! Notifications still waiting in Notification Center, grouped per app, refreshed every 5 s.
//! Reading them needs Full Disk Access (the database lives in a protected folder).

use crate::mac;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

const MAC_EPOCH: i64 = 978_307_200;

/// What clicking a notification does.
#[derive(Clone, Debug)]
pub enum Action {
    /// Open this link (it lands on the exact chat, message or page).
    Url(String),
    /// Ask Mail to open the message with this subject.
    MailSubject(String),
    /// Ask Outlook to open the message with this subject (classic Outlook), else bring Outlook up.
    OutlookSubject(String),
    /// Bring the app to the front.
    App,
}

#[derive(Clone, Debug)]
pub struct Notif {
    pub key: String,
    pub bundle: String,
    pub title: String,
    pub subtitle: String,
    pub body: String,
    pub time: i64,
    pub action: Action,
}

#[derive(Default)]
pub struct FeedState {
    /// None until the first read; Some(false) when the database can't be read.
    pub readable: Option<bool>,
    pub sample: bool,
    pub notifs: Vec<Notif>,
    pub badges: HashMap<String, u32>,
    pub names: HashMap<String, String>,
    pub icons: HashMap<String, Vec<u8>>,
}

fn db_paths() -> Vec<PathBuf> {
    let mut v = Vec::new();
    if let Ok(home) = std::env::var("HOME") {
        v.push(PathBuf::from(home).join("Library/Group Containers/group.com.apple.usernoted/db2/db"));
    }
    if let Ok(out) = std::process::Command::new("/usr/bin/getconf").arg("DARWIN_USER_DIR").output() {
        let d = String::from_utf8_lossy(&out.stdout).trim().to_string();
        if !d.is_empty() {
            v.push(PathBuf::from(d).join("com.apple.notificationcenter/db2/db"));
        }
    }
    v
}

fn copy_db() -> Option<PathBuf> {
    let tmp = std::env::temp_dir().join(format!("behenotch-db-{}", std::process::id()));
    let _ = std::fs::create_dir_all(&tmp);
    for p in db_paths() {
        let dst = tmp.join("db");
        if std::fs::copy(&p, &dst).is_ok() {
            for ext in ["-wal", "-shm"] {
                let src = PathBuf::from(format!("{}{}", p.display(), ext));
                let d = PathBuf::from(format!("{}{}", dst.display(), ext));
                if std::fs::copy(&src, &d).is_err() {
                    let _ = std::fs::remove_file(&d);
                }
            }
            return Some(dst);
        }
    }
    None
}

fn get_str(d: &plist::Dictionary, k: &str) -> String {
    d.get(k).and_then(|v| v.as_string()).unwrap_or("").trim().to_string()
}

/// Every piece of text inside the payload, including nested property lists.
fn collect_strings(v: &plist::Value, out: &mut Vec<String>, depth: u32) {
    if depth > 6 || out.len() > 400 {
        return;
    }
    match v {
        plist::Value::String(s) => out.push(s.clone()),
        plist::Value::Array(a) => a.iter().for_each(|x| collect_strings(x, out, depth + 1)),
        plist::Value::Dictionary(d) => d.iter().for_each(|(k, x)| {
            out.push(k.clone());
            collect_strings(x, out, depth + 1)
        }),
        plist::Value::Data(bytes) => {
            if let Ok(inner) = plist::Value::from_reader(std::io::Cursor::new(bytes)) {
                collect_strings(&inner, out, depth + 1);
            } else if let Ok(s) = std::str::from_utf8(bytes) {
                if s.len() < 4000 {
                    // JSON payloads (Teams, Slack) hold their ids as plain text.
                    out.push(s.to_string());
                }
            }
        }
        _ => {}
    }
}

/// Teams conversation ids look like `19:abc...@thread.v2` or `19:..@unq.gbl.spaces`.
fn find_teams_thread(strings: &[String]) -> Option<(String, Option<String>)> {
    for s in strings {
        let mut from = 0;
        while let Some(i) = s[from..].find("19:") {
            let start = from + i;
            let rest = &s[start..];
            let end = rest
                .find(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | '/' | '?' | '&' | ',' | '}' | ']' | '\\'))
                .unwrap_or(rest.len());
            let token = &rest[..end];
            if token.contains('@') && (token.contains("thread") || token.contains("spaces") || token.contains("unq")) {
                let (thread, msg) = match token.split_once(";messageid=") {
                    Some((t, m)) => (t.to_string(), Some(m.trim_matches(|c: char| !c.is_ascii_digit()).to_string())),
                    None => (token.to_string(), None),
                };
                return Some((thread, msg.filter(|m| !m.is_empty())));
            }
            from = start + 3;
        }
    }
    None
}

fn find_message_id(strings: &[String]) -> Option<String> {
    strings
        .iter()
        .find(|s| s.len() == 13 && s.bytes().all(|b| b.is_ascii_digit()) && s.starts_with('1'))
        .cloned()
}

fn find_app_url(strings: &[String], schemes: &[&str]) -> Option<String> {
    strings.iter().find_map(|s| {
        let s = s.trim();
        schemes
            .iter()
            .any(|p| s.starts_with(p))
            .then(|| s.split_whitespace().next().unwrap_or(s).to_string())
    })
}

fn pct(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' | b':' | b'@' => (b as char).to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}

pub fn resolve_action(bundle: &str, title: &str, subtitle: &str, body: &str, strings: &[String]) -> Action {
    let b = bundle.to_ascii_lowercase();
    if b.contains("teams") {
        if let Some(u) = find_app_url(strings, &["msteams:", "https://teams.microsoft.com/l/", "https://teams.cloud.microsoft/l/"]) {
            return Action::Url(u);
        }
        if let Some((thread, msg)) = find_teams_thread(strings) {
            let msg = msg.or_else(|| find_message_id(strings));
            let t = pct(&thread);
            return Action::Url(match msg {
                Some(m) => format!("msteams:/l/message/{t}/{m}?context=%7B%22contextType%22%3A%22chat%22%7D"),
                None => format!("msteams:/l/chat/{t}/conversations"),
            });
        }
        return Action::App;
    }
    if b.contains("outlook") {
        if let Some(u) = find_app_url(strings, &["ms-outlook:", "https://outlook.office.com/", "https://outlook.office365.com/"]) {
            return Action::Url(u);
        }
        let subject = if !subtitle.is_empty() { subtitle } else { body.lines().next().unwrap_or(title) };
        return Action::OutlookSubject(subject.to_string());
    }
    if b == "com.apple.mail" {
        if let Some(u) = find_app_url(strings, &["message:"]) {
            return Action::Url(u);
        }
        let subject = if !subtitle.is_empty() { subtitle } else { title };
        return Action::MailSubject(subject.to_string());
    }
    if b.contains("slack") {
        if let Some(u) = find_app_url(strings, &["slack:", "https://app.slack.com/"]) {
            return Action::Url(u);
        }
    }
    // Any other app: a link in its own scheme, if it left one.
    if let Some(scheme) = b.rsplit('.').next() {
        if let Some(u) = find_app_url(strings, &[&format!("{scheme}:")]) {
            return Action::Url(u);
        }
    }
    Action::App
}

fn applescript_text(s: &str) -> String {
    s.replace('\\', "\\\\").replace('"', "\\\"")
}

/// Open the app on the exact item behind a notification.
pub fn perform(n: &Notif) {
    let bundle = n.bundle.clone();
    match n.action.clone() {
        Action::Url(u) => mac::open_url(&u),
        Action::App => mac::open_bundle(&bundle),
        Action::MailSubject(subj) => {
            let script = format!(
                "tell application \"Mail\"\nactivate\ntry\nset m to (first message of inbox whose subject is \"{}\")\nopen m\nend try\nend tell",
                applescript_text(&subj)
            );
            std::thread::spawn(move || {
                let ok = std::process::Command::new("/usr/bin/osascript").args(["-e", &script]).status();
                if ok.map(|s| !s.success()).unwrap_or(true) {
                    let _ = std::process::Command::new("/usr/bin/open").args(["-b", &bundle]).status();
                }
            });
        }
        Action::OutlookSubject(subj) => {
            let script = format!(
                "tell application id \"{}\"\ntry\nset m to (first message whose subject is \"{}\")\nopen m\nend try\nend tell",
                applescript_text(&bundle),
                applescript_text(&subj)
            );
            std::thread::spawn(move || {
                let _ = std::process::Command::new("/usr/bin/open").args(["-b", &bundle]).status();
                let _ = std::process::Command::new("/usr/bin/osascript").args(["-e", &script]).status();
            });
        }
    }
}

fn read_notification_db() -> Option<Vec<Notif>> {
    let path = copy_db()?;
    let conn = rusqlite::Connection::open(&path).ok()?;
    let mut stmt = conn
        .prepare(
            "SELECT record.rowid, app.identifier, record.data, \
             COALESCE(record.delivered_date, record.request_date, 0) AS d \
             FROM record JOIN app ON app.app_id = record.app_id ORDER BY d DESC LIMIT 400",
        )
        .ok()?;
    let rows = stmt
        .query_map([], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, Option<Vec<u8>>>(2)?,
                r.get::<_, f64>(3).unwrap_or(0.0),
            ))
        })
        .ok()?;
    let mut out = Vec::new();
    for row in rows.flatten() {
        let (rowid, bundle, data, d) = row;
        if bundle.starts_with('_') || bundle == "com.craftanything.notchdesk" || bundle == "com.behenotch.app" {
            continue;
        }
        let Some(data) = data else { continue };
        let Ok(v) = plist::Value::from_reader(std::io::Cursor::new(&data)) else { continue };
        let Some(top) = v.as_dictionary() else { continue };
        let Some(req) = top.get("req").and_then(|r| r.as_dictionary()) else { continue };
        let title = get_str(req, "titl");
        let subtitle = get_str(req, "subt");
        let body = get_str(req, "body");
        if title.is_empty() && body.is_empty() && subtitle.is_empty() {
            continue;
        }
        let mut strings = Vec::new();
        collect_strings(&v, &mut strings, 0);
        let action = resolve_action(&bundle, &title, &subtitle, &body, &strings);
        let time = d as i64 + MAC_EPOCH;
        out.push(Notif {
            key: format!("{rowid}-{}", d as i64),
            bundle,
            title,
            subtitle,
            body,
            time,
            action,
        });
    }
    Some(out)
}

/// Dock badge number of a running app.
pub fn badge(bundle: &str) -> u32 {
    let Ok(out) = std::process::Command::new("/usr/bin/lsappinfo")
        .args(["info", "-only", "StatusLabel", "-app", bundle])
        .output()
    else {
        return 0;
    };
    let s = String::from_utf8_lossy(&out.stdout);
    s.split("\"label\"=\"")
        .nth(1)
        .and_then(|r| r.split('"').next())
        .and_then(|n| n.trim().parse().ok())
        .unwrap_or(0)
}

pub const KNOWN: [(&str, &str); 6] = [
    ("com.microsoft.Outlook", "Outlook"),
    ("com.microsoft.teams2", "Microsoft Teams"),
    ("com.apple.mail", "Mail"),
    ("com.tinyspeck.slackmacgap", "Slack"),
    ("com.granola.app", "Granola"),
    ("com.anthropic.claudefordesktop", "Claude"),
];

pub fn sample() -> Vec<Notif> {
    let now = chrono::Local::now().timestamp();
    let n = |k: &str, b: &str, t: &str, s: &str, body: &str, ago: i64| Notif {
        key: k.into(),
        bundle: b.into(),
        title: t.into(),
        subtitle: s.into(),
        body: body.into(),
        time: now - ago,
        action: Action::App,
    };
    vec![
        n("x1", "com.microsoft.Outlook", "Priya (Design)", "Deck for the sync", "Can you share the deck before the sync?", 240),
        n("x2", "com.microsoft.teams2", "Finance team", "", "Budget approval for next quarter is ready to review", 600),
        n("x3", "com.microsoft.Outlook", "Marco Rossi", "Contract draft v3", "Here's the updated draft with your comments.", 1800),
        n("x4", "com.microsoft.teams2", "Alex Kim", "", "Are we still on for 3pm?", 2400),
        n("x5", "com.microsoft.teams2", "Project Orion", "Giulia", "Uploaded the new timeline to the channel", 5400),
        n("x6", "com.apple.mail", "Newsletter", "This week in product", "Five things we shipped this week", 7200),
        n("x7", "com.granola.app", "Granola", "", "Notes from Product review are ready", 9000),
    ]
}

pub fn start(ctx: egui::Context, screenshot: bool) -> Arc<Mutex<FeedState>> {
    let state = Arc::new(Mutex::new(FeedState::default()));
    if screenshot {
        let mut s = state.lock().unwrap();
        s.readable = Some(true);
        s.sample = true;
        s.notifs = sample();
        s.badges.insert("com.microsoft.teams2".into(), 3);
        s.badges.insert("com.microsoft.Outlook".into(), 2);
        drop(s);
        return state;
    }
    let st = state.clone();
    std::thread::spawn(move || loop {
        let read = read_notification_db();
        let (readable, notifs, sample) = match read {
            Some(n) => (true, n, false),
            None => (false, sample(), true),
        };
        // Names, icons and badges for every app we show.
        let mut bundles: Vec<String> = notifs.iter().map(|n| n.bundle.clone()).collect();
        bundles.extend(KNOWN.iter().map(|k| k.0.to_string()));
        bundles.sort();
        bundles.dedup();
        let (known_names, known_icons): (Vec<String>, Vec<String>) = {
            let s = st.lock().unwrap();
            (s.names.keys().cloned().collect(), s.icons.keys().cloned().collect())
        };
        let mut new_names = Vec::new();
        let mut new_icons = Vec::new();
        let mut badges = HashMap::new();
        for b in &bundles {
            if !known_names.contains(b) {
                let name = mac::app_name(b).unwrap_or_else(|| {
                    KNOWN.iter().find(|k| k.0.eq_ignore_ascii_case(b)).map(|k| k.1.to_string()).unwrap_or_else(|| {
                        b.rsplit('.').next().unwrap_or(b).to_string()
                    })
                });
                new_names.push((b.clone(), name));
            }
            if !known_icons.contains(b) {
                new_icons.push((b.clone(), mac::app_icon_png(b, 64).unwrap_or_default()));
            }
            let n = badge(b);
            if n > 0 {
                badges.insert(b.clone(), n);
            }
        }
        {
            let mut s = st.lock().unwrap();
            s.readable = Some(readable);
            s.sample = sample;
            s.notifs = notifs;
            s.badges = badges;
            s.names.extend(new_names);
            s.icons.extend(new_icons);
        }
        ctx.request_repaint();
        std::thread::sleep(std::time::Duration::from_secs(5));
    });
    state
}
