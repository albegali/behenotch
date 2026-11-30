//! Notifications still waiting in Notification Center, grouped per app, refreshed every 5 s.
//! Reading them needs Full Disk Access (the database lives in a protected folder).

use crate::mac;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

const MAC_EPOCH: i64 = 978_307_200;
/// How often Notification Center is read again (faster in tests).
const POLL: std::time::Duration = std::time::Duration::from_millis(if cfg!(test) { 20 } else { 5000 });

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
    pub names: HashMap<String, String>,
    pub icons: HashMap<String, Vec<u8>>,
}

#[cfg(test)]
fn db_paths() -> Vec<PathBuf> {
    tests::HOOKS.lock().unwrap().db_paths.clone()
}

#[cfg(not(test))]
fn db_paths() -> Vec<PathBuf> {
    // Found once: asking `getconf` every 5 s would start a process each time.
    static P: std::sync::OnceLock<Vec<PathBuf>> = std::sync::OnceLock::new();
    P.get_or_init(find_db_paths).clone()
}

#[cfg(not(test))]
fn find_db_paths() -> Vec<PathBuf> {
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

/// Where this process copies the database (holds notification text: removed after each read).
fn copy_dir() -> PathBuf {
    std::env::temp_dir().join(format!("{COPY_PREFIX}{}", std::process::id()))
}

const COPY_PREFIX: &str = "behenotch-db-";

fn remove_old_copies_once() {
    static DONE: std::sync::Once = std::sync::Once::new();
    DONE.call_once(|| {
        // Tests share the temp folder with other runs: only this process's copy is touched.
        if cfg!(not(test)) {
            remove_old_copies(&std::env::temp_dir());
        }
    });
}

/// Remove copies left by earlier runs (a crash, or versions that kept them).
fn remove_old_copies(temp: &std::path::Path) {
    let Ok(rd) = std::fs::read_dir(temp) else { return };
    for e in rd.flatten() {
        if e.file_name().to_string_lossy().starts_with(COPY_PREFIX) {
            let _ = std::fs::remove_dir_all(e.path());
        }
    }
}

/// Copy the first readable database (with its -wal and -shm files) into `tmp`.
fn copy_db_into(paths: &[PathBuf], tmp: &std::path::Path) -> Option<PathBuf> {
    let _ = std::fs::create_dir_all(tmp);
    for p in paths {
        let dst = tmp.join("db");
        if std::fs::copy(p, &dst).is_ok() {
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
            let text = std::str::from_utf8(bytes).ok().filter(|s| s.len() < 4000);
            // JSON payloads (Teams, Slack) hold their ids as plain text. They are read as JSON
            // first: the plist reader would take them for old-style property lists and mangle them.
            let json = text.filter(|t| matches!(t.trim_start().chars().next(), Some('{' | '['))).and_then(|t| serde_json::from_str::<serde_json::Value>(t).ok());
            if let (Some(t), Some(j)) = (text, &json) {
                out.push(t.to_string());
                collect_json(j, out, depth + 1);
            } else if let Ok(inner) = plist::Value::from_reader(std::io::Cursor::new(bytes)) {
                collect_strings(&inner, out, depth + 1);
            } else if let Some(t) = text {
                out.push(t.to_string());
            }
        }
        _ => {}
    }
}

/// Keys, texts and numbers inside a JSON payload.
fn collect_json(v: &serde_json::Value, out: &mut Vec<String>, depth: u32) {
    if depth > 6 || out.len() > 400 {
        return;
    }
    match v {
        serde_json::Value::String(s) => out.push(s.clone()),
        serde_json::Value::Number(n) => out.push(n.to_string()),
        serde_json::Value::Array(a) => a.iter().for_each(|x| collect_json(x, out, depth + 1)),
        serde_json::Value::Object(o) => o.iter().for_each(|(k, x)| {
            out.push(k.clone());
            collect_json(x, out, depth + 1)
        }),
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

/// Run a helper program; true when it succeeded. Tests record the call instead.
#[cfg(not(test))]
fn run(cmd: &str, args: &[&str]) -> bool {
    std::process::Command::new(cmd).args(args).status().map(|s| s.success()).unwrap_or(false)
}
#[cfg(test)]
fn run(cmd: &str, args: &[&str]) -> bool {
    let mut h = tests::HOOKS.lock().unwrap();
    h.commands.push(format!("{cmd} {}", args.join(" ")));
    h.commands_succeed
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
                if !run("/usr/bin/osascript", &["-e", &script]) {
                    run("/usr/bin/open", &["-b", &bundle]);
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
                run("/usr/bin/open", &["-b", &bundle]);
                run("/usr/bin/osascript", &["-e", &script]);
            });
        }
    }
}

fn read_notification_db() -> Option<Vec<Notif>> {
    read_from(&db_paths(), &copy_dir())
}

/// Copy the database into `tmp`, read it, and remove the copy.
fn read_from(paths: &[PathBuf], tmp: &std::path::Path) -> Option<Vec<Notif>> {
    let read = copy_db_into(paths, tmp).and_then(|db| read_db(&db));
    let _ = std::fs::remove_dir_all(tmp);
    read
}

/// Unread notifications from a copy of Notification Center's database.
fn read_db(path: &std::path::Path) -> Option<Vec<Notif>> {
    let conn = rusqlite::Connection::open(path).ok()?;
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
        drop(s);
        return state;
    }
    let st = state.clone();
    std::thread::spawn(move || loop {
        remove_old_copies_once();
        let read = read_notification_db();
        let (readable, notifs, sample) = match read {
            Some(n) => (true, n, false),
            None => (false, sample(), true),
        };
        // Names and icons for every app we show (asked once per app).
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
        }
        {
            let mut s = st.lock().unwrap();
            s.readable = Some(readable);
            s.sample = sample;
            s.notifs = notifs;
            s.names.extend(new_names);
            s.icons.extend(new_icons);
        }
        ctx.request_repaint();
        std::thread::sleep(POLL);
    });
    state
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::mac::fake;
    use plist::{Dictionary, Value};

    #[derive(Default)]
    pub(crate) struct Hooks {
        pub db_paths: Vec<PathBuf>,
        pub commands: Vec<String>,
        pub commands_succeed: bool,
    }
    pub(crate) static HOOKS: std::sync::LazyLock<Mutex<Hooks>> = std::sync::LazyLock::new(|| Mutex::new(Hooks::default()));

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|x| x.to_string()).collect()
    }

    fn dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("bn-feed-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn teams_links_threads_and_messages() {
        let a = resolve_action("com.microsoft.teams2", "Alex", "", "hi", &s(&["x", "msteams:/l/chat/19:abc@thread.v2 rest"]));
        assert!(matches!(a, Action::Url(u) if u == "msteams:/l/chat/19:abc@thread.v2"));
        let a = resolve_action("com.microsoft.teams2", "Alex", "", "hi", &s(&[r#"{"threadId":"19:abc_def@thread.v2;messageid=1712345678901"}"#]));
        assert!(matches!(&a, Action::Url(u) if u == "msteams:/l/message/19:abc_def@thread.v2/1712345678901?context=%7B%22contextType%22%3A%22chat%22%7D"), "{a:?}");
        // Thread without a message id: one found elsewhere in the payload is used.
        let a = resolve_action("com.microsoft.teams", "", "", "", &s(&["19:meeting_x@thread.skype", "1712345678901"]));
        assert!(matches!(&a, Action::Url(u) if u.starts_with("msteams:/l/message/19:meeting_x@thread.skype/1712345678901")), "{a:?}");
        let a = resolve_action("com.microsoft.teams2", "", "", "", &s(&["19:a b 19:u1_u2@unq.gbl.spaces\"}"]));
        assert!(matches!(&a, Action::Url(u) if u == "msteams:/l/chat/19:u1_u2@unq.gbl.spaces/conversations"), "{a:?}");
        // Non-ASCII in a thread id is percent-encoded.
        let a = resolve_action("com.microsoft.teams2", "", "", "", &s(&["19:è@thread.v2"]));
        assert!(matches!(&a, Action::Url(u) if u.contains("19:%C3%A8@thread.v2")), "{a:?}");
        assert!(matches!(resolve_action("com.microsoft.teams2", "", "", "", &s(&["19:nope", "nothing"])), Action::App));
    }

    #[test]
    fn mail_outlook_slack_and_others() {
        assert!(matches!(resolve_action("com.microsoft.Outlook", "", "", "", &s(&["ms-outlook://emails/1"])), Action::Url(_)));
        assert!(matches!(resolve_action("com.microsoft.Outlook", "Priya", "Deck", "body", &[]), Action::OutlookSubject(x) if x == "Deck"));
        assert!(matches!(resolve_action("com.microsoft.Outlook", "Priya", "", "First line\nsecond", &[]), Action::OutlookSubject(x) if x == "First line"));
        assert!(matches!(resolve_action("com.microsoft.Outlook", "Priya", "", "", &[]), Action::OutlookSubject(x) if x == "Priya"));
        assert!(matches!(resolve_action("com.apple.mail", "", "", "", &s(&["message:%3Cid%40x%3E"])), Action::Url(u) if u.starts_with("message:")));
        assert!(matches!(resolve_action("com.apple.mail", "Newsletter", "This week", "", &[]), Action::MailSubject(x) if x == "This week"));
        assert!(matches!(resolve_action("com.apple.mail", "Newsletter", "", "", &[]), Action::MailSubject(x) if x == "Newsletter"));
        assert!(matches!(resolve_action("com.tinyspeck.slackmacgap", "", "", "", &s(&["https://app.slack.com/client/T1/C2"])), Action::Url(_)));
        assert!(matches!(resolve_action("com.tinyspeck.slackmacgap", "", "", "", &[]), Action::App));
        assert!(matches!(resolve_action("com.granola.app", "", "", "", &s(&["app://notes/42"])), Action::Url(u) if u == "app://notes/42"));
        assert!(matches!(resolve_action("com.granola.app", "", "", "", &s(&["https://granola.ai"])), Action::App));
        assert_eq!(applescript_text(r#"say "hi" \ there"#), r#"say \"hi\" \\ there"#);
        assert_eq!(pct("a b/é~"), "a%20b%2F%C3%A9~");
    }

    #[test]
    fn strings_inside_nested_payloads() {
        let mut inner = Dictionary::new();
        inner.insert("tid".into(), Value::String("19:x@thread.v2".into()));
        let mut inner_bin = Vec::new();
        plist::to_writer_binary(&mut inner_bin, &Value::Dictionary(inner)).unwrap();
        let mut d = Dictionary::new();
        d.insert("a".into(), Value::Array(vec![Value::String("one".into()), Value::Integer(5.into())]));
        d.insert("p".into(), Value::Data(inner_bin));
        d.insert("j".into(), Value::Data(br#"{"id":"1712345678901"}"#.to_vec()));
        d.insert("bin".into(), Value::Data(vec![0xff, 0xfe, 0x00]));
        let mut out = Vec::new();
        collect_strings(&Value::Dictionary(d), &mut out, 0);
        for want in ["a", "one", "p", "tid", "19:x@thread.v2", "j", "bin"] {
            assert!(out.iter().any(|x| x == want), "{want} in {out:?}");
        }
        // A JSON blob is kept as text and its values are read too: the 13-digit message id
        // of a Teams notification is found.
        assert!(out.iter().any(|x| x == r#"{"id":"1712345678901"}"#), "{out:?}");
        assert!(!out.iter().any(|x| x.starts_with(':')), "nothing mangled: {out:?}");
        assert_eq!(find_message_id(&out).as_deref(), Some("1712345678901"));
        // Numbers, nested arrays, and something that only looks like JSON.
        let mut out = Vec::new();
        collect_strings(&Value::Data(br#"[{"msg":1712345678902,"ok":true},["19:y@thread.v2"]]"#.to_vec()), &mut out, 0);
        assert!(out.iter().any(|x| x == "1712345678902") && out.iter().any(|x| x == "19:y@thread.v2") && out.iter().any(|x| x == "msg"), "{out:?}");
        let mut out = Vec::new();
        collect_strings(&Value::Data(b"{not json".to_vec()), &mut out, 0);
        assert!(!out.is_empty(), "not JSON: read as before");
        let mut deep = serde_json::json!("deep");
        for _ in 0..10 {
            deep = serde_json::json!([deep]);
        }
        let mut out = Vec::new();
        collect_json(&deep, &mut out, 0);
        assert!(out.is_empty(), "very deep JSON stops");
        // Non-UTF-8, non-plist bytes are skipped.
        let mut out = Vec::new();
        collect_strings(&Value::Data(vec![0xff, 0xfe]), &mut out, 0);
        assert!(out.is_empty());
        // Very deep nesting stops.
        let mut v = Value::String("deep".into());
        for _ in 0..10 {
            v = Value::Array(vec![v]);
        }
        let mut out = Vec::new();
        collect_strings(&v, &mut out, 0);
        assert!(out.is_empty());
        assert_eq!(find_message_id(&s(&["123", "2712345678901", "1712345678901"])).as_deref(), Some("1712345678901"));
        assert_eq!(get_str(&Dictionary::new(), "titl"), "");
    }


    fn payload(title: &str, subtitle: &str, body: &str, extra: Option<&str>) -> Vec<u8> {
        let mut req = Dictionary::new();
        req.insert("titl".into(), Value::String(format!(" {title} ")));
        req.insert("subt".into(), Value::String(subtitle.into()));
        req.insert("body".into(), Value::String(body.into()));
        let mut top = Dictionary::new();
        top.insert("req".into(), Value::Dictionary(req));
        if let Some(x) = extra {
            top.insert("ext".into(), Value::String(x.into()));
        }
        let mut b = Vec::new();
        plist::to_writer_binary(&mut b, &Value::Dictionary(top)).unwrap();
        b
    }

    /// A small database shaped like Notification Center's.
    pub(crate) fn make_db(path: &std::path::Path) {
        let _ = std::fs::remove_file(path);
        let c = rusqlite::Connection::open(path).unwrap();
        c.execute_batch(
            "CREATE TABLE app (app_id INTEGER PRIMARY KEY, identifier TEXT);
             CREATE TABLE record (app_id INTEGER, data BLOB, delivered_date REAL, request_date REAL);",
        )
        .unwrap();
        for (id, b) in [(1, "com.microsoft.teams2"), (2, "com.apple.mail"), (3, "_SYSTEM_CENTER_"), (4, "com.behenotch.app"), (5, "com.example.app")] {
            c.execute("INSERT INTO app VALUES (?1, ?2)", rusqlite::params![id, b]).unwrap();
        }
        let mut not_dict = Vec::new();
        plist::to_writer_binary(&mut not_dict, &Value::Array(vec![])).unwrap();
        let mut no_req = Vec::new();
        plist::to_writer_binary(&mut no_req, &Value::Dictionary(Dictionary::new())).unwrap();
        type Row = (i64, Option<Vec<u8>>, Option<f64>, Option<f64>);
        let rows: Vec<Row> = vec![
            (1, Some(payload("Alex", "", "Are we on?", Some("msteams:/l/chat/19:x@thread.v2"))), Some(800_000_000.0), None),
            (2, Some(payload("Newsletter", "This week", "", None)), None, Some(700_000_000.0)),
            (3, Some(payload("System", "", "x", None)), Some(1.0), None),
            (4, Some(payload("Me", "", "x", None)), Some(1.0), None),
            (5, None, Some(1.0), None),
            (5, Some(b"garbage".to_vec()), Some(1.0), None),
            (5, Some(not_dict), Some(1.0), None),
            (5, Some(no_req), Some(1.0), None),
            (5, Some(payload("", "", "", None)), Some(1.0), None),
            (5, Some(payload("", "", "Only a body", None)), None, None),
        ];
        for (app, data, d, r) in rows {
            c.execute("INSERT INTO record (app_id, data, delivered_date, request_date) VALUES (?1, ?2, ?3, ?4)", rusqlite::params![app, data, d, r]).unwrap();
        }
    }

    #[test]
    fn reads_the_database() {
        let d = dir("db");
        let db = d.join("db");
        make_db(&db);
        let n = read_db(&db).unwrap();
        let titles: Vec<&str> = n.iter().map(|x| x.title.as_str()).collect();
        assert_eq!(titles, vec!["Alex", "Newsletter", ""], "newest first; system, own, empty and broken records left out");
        assert!(matches!(&n[0].action, Action::Url(u) if u.starts_with("msteams:")));
        assert!(matches!(&n[1].action, Action::MailSubject(x) if x == "This week"));
        assert_eq!(n[0].time, 800_000_000 + MAC_EPOCH);
        assert_eq!(n[1].time, 700_000_000 + MAC_EPOCH, "request date when not delivered");
        assert_eq!(n[2].time, MAC_EPOCH);
        assert!(n[0].key.ends_with("-800000000"));
        assert!(read_db(&d.join("not-there/db")).is_none());
        std::fs::write(d.join("empty"), b"").unwrap();
        assert!(read_db(&d.join("empty")).is_none(), "no tables");
        // Copy: the first readable path wins, with its -wal; a stale -shm copy is removed.
        std::fs::write(d.join("db-wal"), b"").unwrap();
        let tmp = d.join("copy");
        std::fs::create_dir_all(&tmp).unwrap();
        std::fs::write(tmp.join("db-shm"), b"stale").unwrap();
        let c = copy_db_into(&[d.join("missing"), db.clone()], &tmp).unwrap();
        assert_eq!(c, tmp.join("db"));
        assert!(tmp.join("db-wal").exists() && !tmp.join("db-shm").exists());
        assert!(copy_db_into(&[d.join("missing")], &tmp.join("x")).is_none());
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn opening_an_item() {
        let _g = fake::serial();
        fake::reset();
        let n = |action: Action| Notif { key: "k".into(), bundle: "com.apple.mail".into(), title: "t".into(), subtitle: String::new(), body: String::new(), time: 0, action };
        perform(&n(Action::Url("msteams:/l/chat/x".into())));
        perform(&n(Action::App));
        assert!(fake::called("open_url msteams:/l/chat/x") && fake::called("open_bundle com.apple.mail"));
        let wait_cmds = |k: usize| {
            let t = std::time::Instant::now();
            while HOOKS.lock().unwrap().commands.len() < k && t.elapsed() < std::time::Duration::from_secs(5) {
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            std::mem::take(&mut HOOKS.lock().unwrap().commands)
        };
        HOOKS.lock().unwrap().commands.clear();
        HOOKS.lock().unwrap().commands_succeed = true;
        perform(&n(Action::MailSubject("Say \"hi\"".into())));
        let c = wait_cmds(1);
        assert!(c[0].starts_with("/usr/bin/osascript -e tell application \"Mail\"") && c[0].contains("Say \\\"hi\\\""), "{c:?}");
        // AppleScript failed: Mail is just brought up.
        HOOKS.lock().unwrap().commands_succeed = false;
        perform(&n(Action::MailSubject("x".into())));
        let c = wait_cmds(2);
        assert_eq!(c[1], "/usr/bin/open -b com.apple.mail");
        let mut o = n(Action::OutlookSubject("Deck".into()));
        o.bundle = "com.microsoft.Outlook".into();
        perform(&o);
        let c = wait_cmds(2);
        assert_eq!(c[0], "/usr/bin/open -b com.microsoft.Outlook");
        assert!(c[1].contains("tell application id \"com.microsoft.Outlook\"") && c[1].contains("subject is \"Deck\""));
        fake::reset();
    }

    #[test]
    fn samples_and_known_apps() {
        let v = sample();
        assert_eq!(v.len(), 7);
        assert!(v.windows(2).all(|w| w[0].time >= w[1].time));
        assert!(KNOWN.iter().any(|k| k.0 == "com.microsoft.Outlook"));
        let st = start(egui::Context::default(), true);
        let s = st.lock().unwrap();
        assert!(s.sample && s.readable == Some(true) && s.notifs.len() == 7);
    }

    #[test]
    fn background_reader() {
        let _g = fake::serial();
        fake::reset();
        let d = dir("bg");
        make_db(&d.join("db"));
        {
            let mut h = HOOKS.lock().unwrap();
            h.db_paths = vec![d.join("db")];
        }
        {
            let mut f = fake::state();
            f.app_names.insert("com.microsoft.teams2".into(), "Microsoft Teams".into());
            f.app_icon = Some(vec![1, 2, 3]);
        }
        let st = start(egui::Context::default(), false);
        let wait = |f: &dyn Fn(&FeedState) -> bool| {
            let t = std::time::Instant::now();
            while t.elapsed() < std::time::Duration::from_secs(5) {
                if f(&st.lock().unwrap()) {
                    return true;
                }
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            false
        };
        assert!(wait(&|s| s.readable == Some(true) && s.notifs.len() == 3));
        {
            let s = st.lock().unwrap();
            assert!(!s.sample);
            assert_eq!(s.names["com.microsoft.teams2"], "Microsoft Teams");
            assert_eq!(s.names["com.apple.mail"], "Mail", "known name when the app can't be asked");
            assert_eq!(s.names["com.example.app"], "app", "else the last part of the bundle id");
            assert_eq!(s.icons["com.apple.mail"], vec![1, 2, 3]);
        }
        // The database becomes unreadable (Full Disk Access taken away): samples.
        HOOKS.lock().unwrap().db_paths.clear();
        assert!(wait(&|s| s.readable == Some(false) && s.sample));
        *HOOKS.lock().unwrap() = Hooks::default();
        fake::reset();
    }

    #[test]
    fn old_copies_are_removed() {
        let temp = dir("old-copies");
        for n in ["behenotch-db-1", "behenotch-db-22"] {
            std::fs::create_dir_all(temp.join(n)).unwrap();
            std::fs::write(temp.join(n).join("db"), b"x").unwrap();
        }
        std::fs::create_dir_all(temp.join("keep-me")).unwrap();
        remove_old_copies(&temp);
        let left: Vec<String> = std::fs::read_dir(&temp).unwrap().flatten().map(|e| e.file_name().to_string_lossy().to_string()).collect();
        assert_eq!(left, vec!["keep-me".to_string()]);
        remove_old_copies(&temp.join("missing"));
        // A read leaves no copy behind (it holds notification text).
        let src = dir("old-copies-src");
        make_db(&src.join("db"));
        let tmp = temp.join("behenotch-db-test");
        assert_eq!(read_from(&[src.join("db")], &tmp).map(|n| n.len()), Some(3));
        assert!(!tmp.exists());
        assert_eq!(read_from(&[], &tmp).map(|n| n.len()), None);
        assert!(!tmp.exists());
        remove_old_copies_once();
        assert!(copy_dir().ends_with(format!("behenotch-db-{}", std::process::id())));
    }
}
