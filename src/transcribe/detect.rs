//! Meeting detection: which app is using a microphone (Core Audio process list, polled
//! every 2 s off the main thread). Browsers count only when one of their tabs is a
//! Google Meet, Teams or Zoom web meeting (read with AppleScript, Automation permission).
//! No log files are parsed and Full Disk Access is not needed.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[cfg(not(test))]
pub const POLL: Duration = Duration::from_secs(2);
#[cfg(test)]
pub const POLL: Duration = Duration::from_millis(20);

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
    } else if host.contains(".zoom.us/wc/") || host.starts_with("zoom.us/wc/") || host.starts_with("app.zoom.us/wc/") {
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

/// Addresses of the browser's open tabs (the same AppleScript works for Chrome-family
/// browsers and Safari).
#[cfg(not(test))]
fn browser_tabs(app: &str, _family: &str) -> Vec<String> {
    let script = format!("if application \"{app}\" is running then\ntell application \"{app}\" to get URL of every tab of every window\nend if");
    let Ok(out) = std::process::Command::new("/usr/bin/osascript").args(["-e", &script]).output() else { return Vec::new() };
    split_tabs(&String::from_utf8_lossy(&out.stdout))
}

/// Tests: the tabs come from `TEST_TABS` instead of AppleScript.
#[cfg(test)]
fn browser_tabs(app: &str, _family: &str) -> Vec<String> {
    let t = TEST_TABS.lock().unwrap_or_else(|e| e.into_inner());
    t.iter().filter(|(a, _)| a == app).map(|(_, u)| u.clone()).collect()
}
#[cfg(test)]
static TEST_TABS: Mutex<Vec<(String, String)>> = Mutex::new(Vec::new());

/// osascript prints a list as "a, b, c".
fn split_tabs(out: &str) -> Vec<String> {
    out.split(", ").map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect()
}

/// Browser tab check cache: (browser, when, meeting found).
type TabCache = Option<(String, Instant, Option<Meeting>)>;

/// One look at the apps using a microphone: a meeting app, or a browser showing a meeting.
fn detect_once(me: i32, allow: &[String], users: &[(i32, String)], browser_cache: &mut TabCache) -> Option<Meeting> {
    let mut found: Option<Meeting> = None;
    let mut browser: Option<(&str, &str)> = None;
    for (pid, bundle) in users {
        if *pid == me || bundle.starts_with("com.behenotch") {
            continue;
        }
        if let Some(m) = native_app(bundle, allow) {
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
                *browser_cache = Some((app.to_string(), Instant::now(), m));
            }
            found = browser_cache.as_ref().and_then(|c| c.2.clone());
        } else {
            *browser_cache = None;
        }
    }
    found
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
            let mut browser_cache: TabCache = None;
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
                let found = detect_once(me, &allow, &users, &mut browser_cache);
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
    fn microphone_users_become_meetings() {
        let allow = parse_apps(DEFAULT_APPS);
        let u = |v: &[(i32, &str)]| v.iter().map(|(p, b)| (*p, b.to_string())).collect::<Vec<_>>();
        let mut cache: TabCache = None;
        // BeheNotch itself and unknown apps don't count.
        assert_eq!(detect_once(7, &allow, &u(&[(7, "us.zoom.xos"), (8, "com.behenotch.app.dev"), (9, "com.apple.VoiceMemos")]), &mut cache), None);
        assert_eq!(detect_once(7, &allow, &u(&[(9, "us.zoom.xos")]), &mut cache).unwrap().key, "zoom");
        // A native app wins over a browser.
        assert_eq!(detect_once(7, &allow, &u(&[(1, "com.google.Chrome.helper"), (2, "com.cisco.webexmeetingsapp")]), &mut cache).unwrap().key, "webex");
        // A browser counts only with a meeting tab; the answer is cached per browser.
        TEST_TABS.lock().unwrap().push(("Arc".into(), "https://www.example.com".into()));
        assert_eq!(detect_once(7, &allow, &u(&[(1, "company.thebrowser.Browser")]), &mut cache), None);
        assert!(cache.is_some());
        TEST_TABS.lock().unwrap().push(("Brave Browser".into(), "https://meet.google.com/abc-defg-hij".into()));
        assert_eq!(detect_once(7, &allow, &u(&[(1, "com.brave.Browser.helper")]), &mut cache).unwrap().key, "meet");
        // Still cached a moment later, even if the tab closed.
        TEST_TABS.lock().unwrap().retain(|(a, _)| a != "Brave Browser");
        assert_eq!(detect_once(7, &allow, &u(&[(1, "com.brave.Browser.helper")]), &mut cache).unwrap().key, "meet");
        // No browser using the mic: the cache is dropped.
        assert_eq!(detect_once(7, &allow, &u(&[]), &mut cache), None);
        assert!(cache.is_none());
        assert_eq!(split_tabs("https://a, https://b , \n"), vec!["https://a".to_string(), "https://b".into()]);
        let custom = native_app("com.example.Meet", &parse_apps("com.example"));
        assert_eq!(custom.unwrap().key, "com.example.Meet");
        assert!(native_app("us.zoom.xos", &[String::new()]).is_none());
    }

    #[test]
    fn the_detector_thread_follows_the_microphone() {
        use crate::mac::fake::{reset, serial, state};
        let _g = serial();
        reset();
        let d = start(true, "us.zoom.xos");
        state().mic_users = vec![(1, "us.zoom.xos".into())];
        let wait = |want: Option<&str>| {
            for _ in 0..200 {
                if d.state.lock().unwrap().current.as_ref().map(|m| m.key.as_str()) == want {
                    return;
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            panic!("detector never reached {want:?}");
        };
        wait(Some("zoom"));
        assert!(d.state.lock().unwrap().since.is_some());
        // Switched off: nothing is reported.
        d.enabled.store(false, Ordering::Relaxed);
        wait(None);
        d.enabled.store(true, Ordering::Relaxed);
        wait(Some("zoom"));
        state().mic_users.clear();
        wait(None);
        assert!(d.state.lock().unwrap().since.is_none());
        reset();
    }

    #[test]
    fn native_apps_by_prefix() {
        let allow = parse_apps(DEFAULT_APPS);
        assert_eq!(native_app("us.zoom.xos", &allow).unwrap().name, "Zoom");
        assert_eq!(native_app("com.microsoft.teams2.helper", &allow).unwrap().key, "teams");
        assert!(native_app("com.apple.VoiceMemos", &allow).is_none());
    }
}
