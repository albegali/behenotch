//! Where Notch Desk keeps its own small files, and the settings it remembers.

use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Debug, Default)]
pub enum Tab {
    #[default]
    Overview,
    Media,
    Todo,
    Weather,
    Screenshots,
    Calendar,
    Notifications,
    Transcribe,
    Clipboard,
    Settings,
}

impl Tab {
    pub const ALL: [Tab; 10] = [
        Tab::Overview,
        Tab::Media,
        Tab::Todo,
        Tab::Weather,
        Tab::Screenshots,
        Tab::Calendar,
        Tab::Transcribe,
        Tab::Notifications,
        Tab::Clipboard,
        Tab::Settings,
    ];
    /// Tabs the person may hide in Settings.
    pub fn optional(self) -> bool {
        !matches!(self, Tab::Overview | Tab::Settings)
    }
    pub fn label(self) -> &'static str {
        match self {
            Tab::Overview => "Overview",
            Tab::Media => "Now playing",
            Tab::Todo => "Microsoft To Do",
            Tab::Weather => "Weather",
            Tab::Screenshots => "Screenshots",
            Tab::Calendar => "Calendar",
            Tab::Notifications => "Notifications",
            Tab::Transcribe => "Transcribe",
            Tab::Clipboard => "Clipboard",
            Tab::Settings => "Settings",
        }
    }
    pub fn parse(s: &str) -> Option<Tab> {
        match s.to_ascii_lowercase().as_str() {
            "overview" | "home" => Some(Tab::Overview),
            "media" | "music" => Some(Tab::Media),
            "todo" | "tasks" => Some(Tab::Todo),
            "weather" | "meteo" => Some(Tab::Weather),
            "screenshots" | "shots" => Some(Tab::Screenshots),
            "calendar" => Some(Tab::Calendar),
            "notifications" | "alerts" => Some(Tab::Notifications),
            "transcribe" | "transcription" => Some(Tab::Transcribe),
            "clipboard" => Some(Tab::Clipboard),
            "settings" => Some(Tab::Settings),
            _ => None,
        }
    }
}

#[derive(Serialize, Deserialize, Debug, Clone)]
#[serde(default)]
pub struct Settings {
    pub tab: Tab,
    /// "it-IT" or "en-US"
    pub language: String,
    /// Notifications opened from Notch Desk (treated as read).
    pub read: Vec<String>,
    /// Apps whose notification list is open.
    pub open_apps: Vec<String>,
    /// How opaque the notch panel is (0.5 = half see-through, 1 = solid).
    pub opacity: f32,
    /// Seconds the pointer rests on the notch before it opens.
    pub hover_delay: f32,
    /// Accent colour (0 gold, 1 crimson, 2 rose, 3 sage, 4 ocean, 5 silver).
    pub accent: usize,
    /// Panel tint (0 warm, 1 neutral, 2 deep red, 3 midnight).
    pub tint: usize,
    pub hidden_tabs: Vec<Tab>,
    // Microsoft To Do (Microsoft Graph)
    /// Only read to move old values into the Keychain; never written to the file.
    #[serde(skip_serializing)]
    pub todo_client_id: String,
    #[serde(skip_serializing)]
    pub todo_tenant: String,
    // Weather
    pub weather_provider: usize,
    pub weather_city: String,
    pub weather_fahrenheit: bool,
    pub wk_team_id: String,
    pub wk_key_id: String,
    pub wk_service_id: String,
    // Media
    pub media_enabled: bool,
    // Screenshots
    pub shots_folder: String,
    // BeheNotch's own alerts
    pub meeting_reminders: bool,
    pub reminder_minutes: u32,
    pub todo_reminders: bool,
    // Clipboard
    pub clipboard_enabled: bool,
    // Live transcription (AssemblyAI, EU)
    /// 0 microphone + system audio, 1 microphone only, 2 system audio only.
    pub tr_mode: u8,
    pub tr_silence_minutes: u32,
    pub tr_budget: f64,
    pub tr_rate: f64,
    pub tr_keep_audio: bool,
    pub tr_optout_confirmed: bool,
    pub tr_tip_seen: bool,
    pub tr_detect: bool,
    pub tr_grace_secs: u32,
    /// Per meeting app: 0 ask, 1 start automatically, 2 ignore.
    pub tr_app_modes: std::collections::BTreeMap<String, u8>,
    pub tr_apps: String,
    /// Global shortcut: 0 none, 1 ⌃⌥T, 2 ⌃⌥⌘T.
    pub tr_hotkey: u8,
    /// Also copy the transcript here every 10 s while live and at the end (empty = off).
    pub tr_export_dir: String,
    /// Transcribe my microphone and the call audio separately (two sessions, "Me" vs others).
    pub tr_separate: bool,
    /// Echo cancellation and noise suppression on the microphone.
    pub tr_aec: bool,
    /// Microphone to use (device UID; empty = follow the system default).
    pub tr_mic_uid: String,
    /// $/h for the microphone session (no speaker labels).
    pub tr_rate_mic: f64,
}

/// Default folder for copies of live transcripts: none, unless the environment variable
/// `BEHENOTCH_EXPORT_DIR` names one (`~/` is expanded). Each person sets their own in
/// Settings › Transcription; nothing machine-specific is built in.
fn default_export_dir() -> String {
    let Ok(v) = std::env::var("BEHENOTCH_EXPORT_DIR") else { return String::new() };
    let v = v.trim();
    match v.strip_prefix("~/") {
        Some(rest) => PathBuf::from(std::env::var("HOME").unwrap_or_default()).join(rest).to_string_lossy().to_string(),
        None => v.to_string(),
    }
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            tab: Tab::Overview,
            language: "it-IT".into(),
            read: Vec::new(),
            open_apps: Vec::new(),
            opacity: 0.84,
            hover_delay: 0.5,
            accent: 0,
            tint: 0,
            hidden_tabs: Vec::new(),
            todo_client_id: String::new(),
            todo_tenant: "common".into(),
            weather_provider: 0,
            weather_city: String::new(),
            weather_fahrenheit: false,
            wk_team_id: String::new(),
            wk_key_id: String::new(),
            wk_service_id: String::new(),
            media_enabled: true,
            shots_folder: String::new(),
            meeting_reminders: true,
            reminder_minutes: 5,
            todo_reminders: true,
            clipboard_enabled: true,
            tr_mode: 0,
            tr_silence_minutes: 5,
            tr_budget: crate::transcribe::config::DEFAULT_MONTHLY_BUDGET,
            tr_rate: crate::transcribe::config::DEFAULT_RATE_PER_HOUR,
            tr_keep_audio: false,
            tr_optout_confirmed: false,
            tr_tip_seen: false,
            tr_detect: true,
            tr_grace_secs: 45,
            tr_app_modes: Default::default(),
            tr_apps: crate::transcribe::detect::DEFAULT_APPS.into(),
            tr_hotkey: 0,
            tr_export_dir: default_export_dir(),
            tr_separate: true,
            tr_aec: true,
            tr_mic_uid: String::new(),
            tr_rate_mic: crate::transcribe::config::RATE_PLAIN_PER_HOUR,
        }
    }
}

pub fn data_dir(screenshot: bool) -> PathBuf {
    let dir = if screenshot {
        std::env::temp_dir().join(format!("behenotch-shot-{}", std::process::id()))
    } else {
        data_dir_in(&app_support(), crate::bundle::is_dev())
    };
    let _ = std::fs::create_dir_all(&dir);
    dir
}

/// `~/Library/Application Support` (tests: a fresh temporary folder, never the real one).
fn app_support() -> PathBuf {
    #[cfg(test)]
    {
        use std::sync::atomic::{AtomicUsize, Ordering};
        static N: AtomicUsize = AtomicUsize::new(0);
        std::env::temp_dir().join(format!("behenotch-test-support-{}-{}", std::process::id(), N.fetch_add(1, Ordering::Relaxed)))
    }
    #[cfg(not(test))]
    {
        let home = std::env::var("HOME").unwrap_or_else(|_| "/tmp".into());
        PathBuf::from(home).join("Library/Application Support")
    }
}

/// The settings folder inside `base`: moves an old "Notch Desk" folder over, and gives the
/// DEV copy its own folder that starts from the Applications copy's settings.
pub fn data_dir_in(base: &std::path::Path, dev: bool) -> PathBuf {
    let prod = base.join("BeheNotch");
    let old = base.join("Notch Desk");
    if !prod.exists() && old.join("settings.json").exists() {
        let _ = std::fs::rename(&old, &prod);
    }
    if dev {
        // DEV keeps its own settings and history; it starts from the Applications copy's settings.
        let dev = base.join("BeheNotch DEV");
        if !dev.join("settings.json").exists() {
            let _ = std::fs::create_dir_all(&dev);
            let _ = std::fs::copy(prod.join("settings.json"), dev.join("settings.json"));
        }
        dev
    } else {
        prod
    }
}

pub fn load_settings(dir: &std::path::Path) -> Settings {
    std::fs::read_to_string(dir.join("settings.json"))
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

pub fn save_settings(dir: &std::path::Path, s: &Settings) {
    if let Ok(t) = serde_json::to_string_pretty(s) {
        let tmp = dir.join("settings.json.tmp");
        if std::fs::write(&tmp, t).is_ok() {
            let _ = std::fs::rename(tmp, dir.join("settings.json"));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("bn-store-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn tabs_parse_label_and_optional() {
        for t in Tab::ALL {
            assert!(!t.label().is_empty());
            let name = format!("{t:?}");
            assert_eq!(Tab::parse(&name), Some(t), "{name}");
        }
        for (alias, t) in [("home", Tab::Overview), ("MUSIC", Tab::Media), ("tasks", Tab::Todo), ("meteo", Tab::Weather), ("shots", Tab::Screenshots), ("alerts", Tab::Notifications), ("transcription", Tab::Transcribe)] {
            assert_eq!(Tab::parse(alias), Some(t));
        }
        assert_eq!(Tab::parse("nope"), None);
        assert!(!Tab::Overview.optional() && !Tab::Settings.optional());
        assert!(Tab::Clipboard.optional() && Tab::Transcribe.optional());
        assert_eq!(Tab::default(), Tab::Overview);
    }

    #[test]
    fn defaults_and_keychain_only_fields() {
        let _g = crate::mac::fake::serial();
        let s = Settings::default();
        assert_eq!((s.tab, s.language.as_str(), s.hover_delay, s.todo_tenant.as_str()), (Tab::Overview, "it-IT", 0.5, "common"));
        assert!(s.tr_separate && s.tr_aec && s.tr_detect && s.media_enabled && s.clipboard_enabled);
        assert_eq!(s.tr_rate_mic, crate::transcribe::config::RATE_PLAIN_PER_HOUR);
        // The To Do registration is read (to migrate it) but never written to the file.
        let mut s = s;
        s.todo_client_id = "secret-id".into();
        let text = serde_json::to_string(&s).unwrap();
        assert!(!text.contains("secret-id") && !text.contains("todo_client_id") && !text.contains("todo_tenant"));
        let old: Settings = serde_json::from_str(r#"{"todo_client_id":"abc","accent":3}"#).unwrap();
        assert_eq!((old.todo_client_id.as_str(), old.accent, old.opacity), ("abc", 3, 0.84), "missing fields take defaults");
    }

    #[test]
    fn export_dir_from_the_environment() {
        let _g = crate::mac::fake::serial();
        let saved = std::env::var("BEHENOTCH_EXPORT_DIR").ok();
        std::env::remove_var("BEHENOTCH_EXPORT_DIR");
        assert_eq!(default_export_dir(), "");
        std::env::set_var("BEHENOTCH_EXPORT_DIR", "  /data/notes  ");
        assert_eq!(default_export_dir(), "/data/notes");
        std::env::set_var("BEHENOTCH_EXPORT_DIR", "~/Vault/Transcripts");
        let home = std::env::var("HOME").unwrap_or_default();
        assert_eq!(default_export_dir(), PathBuf::from(home).join("Vault/Transcripts").to_string_lossy());
        assert_eq!(Settings::default().tr_export_dir, default_export_dir());
        match saved {
            Some(v) => std::env::set_var("BEHENOTCH_EXPORT_DIR", v),
            None => std::env::remove_var("BEHENOTCH_EXPORT_DIR"),
        }
    }

    #[test]
    fn settings_roundtrip_and_bad_files() {
        let d = tmp("roundtrip");
        assert_eq!(load_settings(&d).accent, 0, "no file: defaults");
        let mut s = Settings { accent: 4, hidden_tabs: vec![Tab::Media], ..Default::default() };
        s.tr_app_modes.insert("zoom".into(), 1);
        save_settings(&d, &s);
        assert!(!d.join("settings.json.tmp").exists());
        let back = load_settings(&d);
        assert_eq!((back.accent, back.hidden_tabs.clone(), back.tr_app_modes.get("zoom").copied()), (4, vec![Tab::Media], Some(1)));
        std::fs::write(d.join("settings.json"), "{ not json").unwrap();
        assert_eq!(load_settings(&d).accent, 0, "broken file: defaults");
        // A folder that can't be written: nothing happens, no panic.
        save_settings(&d.join("missing/deeper"), &s);
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn data_folders() {
        let base = tmp("support");
        // Old "Notch Desk" folder moves to BeheNotch.
        std::fs::create_dir_all(base.join("Notch Desk")).unwrap();
        std::fs::write(base.join("Notch Desk/settings.json"), r#"{"accent":2}"#).unwrap();
        let prod = data_dir_in(&base, false);
        assert_eq!(prod, base.join("BeheNotch"));
        assert!(prod.join("settings.json").exists() && !base.join("Notch Desk").exists());
        // DEV starts from the Applications copy's settings, then keeps its own.
        let dev = data_dir_in(&base, true);
        assert_eq!(dev, base.join("BeheNotch DEV"));
        assert_eq!(load_settings(&dev).accent, 2);
        std::fs::write(dev.join("settings.json"), r#"{"accent":5}"#).unwrap();
        assert_eq!(load_settings(&data_dir_in(&base, true)).accent, 5, "an existing DEV file is kept");
        // The public entry points never use the real Application Support in tests.
        let d = data_dir(false);
        assert!(d.starts_with(std::env::temp_dir()) && d.is_dir());
        let s = data_dir(true);
        assert!(s.ends_with(format!("behenotch-shot-{}", std::process::id())) && s.is_dir());
        let _ = std::fs::remove_dir_all(base);
    }
}
