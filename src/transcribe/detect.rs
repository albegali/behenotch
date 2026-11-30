//! Meeting detection: which app is using a microphone (Core Audio process list, polled
//! every 2 s off the main thread). Browsers count only when one of their tabs is a
//! Google Meet, Teams or Zoom web meeting (read with AppleScript, Automation permission).
//! No log files are parsed and Full Disk Access is not needed.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub const POLL: Duration = Duration::from_secs(2);

/// Default allow-list: bundle id prefixes of meeting apps (helpers included by prefix).
pub const DEFAULT_APPS: &str = "us.zoom.xos, com.microsoft.teams2, com.microsoft.teams, com.cisco.webexmeetingsapp";

#[derive(Debug, Clone, PartialEq)]
pub struct Meeting {
    /// Stable key for per-app settings ("zoom", "teams", "meet", "teams-web", "zoom-web", or a bundle id).
    pub key: String,
    pub name: String,
}

#[derive(Default)]
pub struct DetectState {
    pub current: Option<Meeting>,
    pub since: Option<Instant>,
}

pub struct Detector {
    pub state: Arc<Mutex<DetectState>>,
    pub enabled: Arc<AtomicBool>,
    pub apps: Arc<Mutex<Vec<String>>>,
}

const BROWSERS: [(&str, &str, &str); 6] = [
    // (bundle prefix of the process holding the mic, app name for AppleScript, family)
    ("com.google.Chrome", "Google Chrome", "chrome"),
    ("company.thebrowser", "Arc", "chrome"),
    ("com.microsoft.edgemac", "Microsoft Edge", "chrome"),
    ("com.brave.Browser", "Brave Browser", "chrome"),
    ("com.apple.Safari", "Safari", "safari"),
    ("com.apple.WebKit", "Safari", "safari"),
];

/// A web address that is a meeting (Meet, Teams or Zoom in the browser).
pub fn meeting_url(url: &str) -> Option<Meeting> {
    let u = url.to_lowercase();
    let host = u.split("://").nth(1).unwrap_or(&u);
    let m = |k: &str, n: &str| Some(Meeting { key: k.into(), name: n.into() });
    if host.starts_with("meet.google.com/") && host.len() > "meet.google.com/".len() + 3 {
        m("meet", "Google Meet")
    } else if host.starts_with("teams.microsoft.com/") || host.starts_with("teams.live.com/") || host.starts_with("teams.cloud.microsoft/") {
        m("teams-web", "Teams (web)")
    } else if (host.contains(".zoom.us/wc/") || host.starts_with("zoom.us/wc/") || host.starts_with("app.zoom.us/wc/")) {
        m("zoom-web", "Zoom (web)")
    } else {
        None
    }
}

/// A native meeting app from its bundle id.
pub fn native_app(bundle: &str, allow: &[String]) -> Option<Meeting> {
    let b = bundle.to_lowercase();
    let hit = allow.iter().any(|a| !a.is_empty() && b.starts_with(&a.to_lowercase()));
    if !hit {
        return None;
    }
    let (key, name) = if b.starts_with("us.zoom") {
        ("zoom", "Zoom")
    } else if b.starts_with("com.microsoft.teams") {
        ("teams", "Microsoft Teams")
    } else if b.contains("webex") {
        ("webex", "Webex")
    } else {
        (bundle, bundle)
    };
    Some(Meeting { key: key.into(), name: name.into() })
}

fn browser_tabs(app: &str, family: &str) -> Vec<String> {
    let script = if family == "safari" {
        format!("if application \"{app}\" is running then\ntell application \"{app}\" to get URL of every tab of every window\nend if")
    } else {
        format!("if application \"{app}\" is running then\ntell application \"{app}\" to get URL of every tab of every window\nend if")
    };
    let Ok(out) = std::process::Command::new("/usr/bin/osascript").args(["-e", &script]).output() else { return Vec::new() };
    String::from_utf8_lossy(&out.stdout).split(", ").map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect()
}

pub fn start(enabled: bool, apps: &str) -> Detector {
    let state = Arc::new(Mutex::new(DetectState::default()));
    let en = Arc::new(AtomicBool::new(enabled));
    let list = Arc::new(Mutex::new(parse_apps(apps)));
    let (st, en2, list2) = (state.clone(), en.clone(), list.clone());
    std::thread::Builder::new()
        .name("meeting-detection".into())
        .spawn(move || {
            let me = std::process::id() as i32;
            let mut browser_cache: Option<(String, Instant, Option<Meeting>)> = None;
            loop {
                std::thread::sleep(POLL);
                if !en2.load(Ordering::Relaxed) {
                    let mut s = st.lock().unwrap();
                    s.current = None;
                    s.since = None;
                    continue;
                }
                let allow = list2.lock().unwrap().clone();
                let users = crate::mac::mic_users();
                let mut found: Option<Meeting> = None;
                let mut browser: Option<(&str, &str)> = None;
                for (pid, bundle) in &users {
                    if *pid == me || bundle.starts_with("com.behenotch") {
                        continue;
                    }
                    if let Some(m) = native_app(bundle, &allow) {
                        found = Some(m);
                        break;
                    }
                    if let Some((_, app, fam)) = BROWSERS.iter().find(|(p, _, _)| bundle.starts_with(p)) {
                        browser = Some((app, fam));
                    }
                }
                if found.is_none() {
                    if let Some((app, fam)) = browser {
                        // Look at the tabs at most every 6 s while the browser holds the mic.
                        let stale = browser_cache.as_ref().map(|(a, t, _)| a != app || t.elapsed() > Duration::from_secs(6)).unwrap_or(true);
                        if stale {
                            let m = browser_tabs(app, fam).iter().find_map(|u| meeting_url(u));
                            browser_cache = Some((app.to_string(), Instant::now(), m));
                        }
                        found = browser_cache.as_ref().and_then(|c| c.2.clone());
                    } else {
                        browser_cache = None;
                    }
                }
                let mut s = st.lock().unwrap();
                if s.current != found {
                    s.since = found.as_ref().map(|_| Instant::now());
                    s.current = found;
                }
            }
        })
        .ok();
    Detector { state, enabled: en, apps: list }
}

pub fn parse_apps(s: &str) -> Vec<String> {
    s.split(|c: char| c == ',' || c.is_whitespace()).map(|x| x.trim().to_string()).filter(|x| !x.is_empty()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_meeting_urls_count() {
        assert_eq!(meeting_url("https://meet.google.com/abc-defg-hij").unwrap().key, "meet");
        assert_eq!(meeting_url("https://teams.microsoft.com/v2/").unwrap().key, "teams-web");
        assert_eq!(meeting_url("https://us02web.zoom.us/wc/123456/join").unwrap().key, "zoom-web");
        assert!(meeting_url("https://meet.google.com/").is_none(), "the Meet home page isn't a call");
        assert!(meeting_url("https://online-voice-recorder.com/").is_none());
        assert!(meeting_url("https://zoom.us/pricing").is_none());
    }

    #[test]
    fn native_apps_by_prefix() {
        let allow = parse_apps(DEFAULT_APPS);
        assert_eq!(native_app("us.zoom.xos", &allow).unwrap().name, "Zoom");
        assert_eq!(native_app("com.microsoft.teams2.helper", &allow).unwrap().key, "teams");
        assert!(native_app("com.apple.VoiceMemos", &allow).is_none());
    }
}
