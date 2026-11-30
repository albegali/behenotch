//! Now playing and playback controls.
//!
//! First choice is macOS's own media service (MediaRemote), which knows about any player;
//! recent macOS versions keep it to Apple's apps, so Spotify and Music are also asked
//! directly (AppleScript, only when they're already open — they're never launched).

use crate::mac;
use serde_json::Value;
use std::sync::mpsc::{channel, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub const POLL: Duration = Duration::from_millis(1500);

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Source {
    System,
    Spotify,
    Music,
}

impl Source {
    pub fn label(self) -> &'static str {
        match self {
            Source::System => "Now playing",
            Source::Spotify => "Spotify",
            Source::Music => "Music",
        }
    }
}

#[derive(Clone, Debug)]
pub struct Track {
    pub title: String,
    pub artist: String,
    pub album: String,
    pub duration: f32,
    pub position: f32,
    pub playing: bool,
    pub source: Source,
    /// When `position` was read, to move the progress bar between reads.
    pub at: Instant,
    pub art_key: String,
}

#[derive(Default)]
pub struct MediaState {
    pub track: Option<Track>,
    pub art: Option<(String, Vec<u8>)>,
}

pub enum Cmd {
    PlayPause,
    Next,
    Previous,
}

fn osa(script: &str) -> Option<String> {
    let out = std::process::Command::new("/usr/bin/osascript").args(["-e", script]).output().ok()?;
    if !out.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

fn num(s: &str) -> f32 {
    s.trim().replace(',', ".").parse().unwrap_or(0.0)
}

fn running(bundle: &str) -> bool {
    std::process::Command::new("/usr/bin/pgrep")
        .args(["-f", match bundle {
            "spotify" => "Spotify.app/Contents/MacOS/Spotify",
            _ => "Music.app/Contents/MacOS/Music",
        }])
        .output()
        .map(|o| !o.stdout.is_empty())
        .unwrap_or(false)
}

fn spotify() -> Option<(Track, Option<String>)> {
    if !running("spotify") {
        return None;
    }
    let s = osa(r#"tell application "Spotify"
set st to player state as string
if st is "stopped" then return "stopped"
set t to current track
return st & linefeed & (name of t) & linefeed & (artist of t) & linefeed & (album of t) & linefeed & ((duration of t) / 1000) & linefeed & (player position) & linefeed & (artwork url of t)
end tell"#)?;
    let l: Vec<&str> = s.lines().collect();
    if l.len() < 6 {
        return None;
    }
    let art = l.get(6).map(|u| u.trim().to_string()).filter(|u| u.starts_with("http"));
    Some((
        Track {
            title: l[1].into(),
            artist: l[2].into(),
            album: l[3].into(),
            duration: num(l[4]),
            position: num(l[5]),
            playing: l[0] == "playing",
            source: Source::Spotify,
            at: Instant::now(),
            art_key: art.clone().unwrap_or_else(|| format!("{}-{}", l[1], l[3])),
        },
        art,
    ))
}

fn music() -> Option<Track> {
    if !running("music") {
        return None;
    }
    let s = osa(r#"tell application "Music"
set st to player state as string
if st is "stopped" then return "stopped"
set t to current track
return st & linefeed & (name of t) & linefeed & (artist of t) & linefeed & (album of t) & linefeed & (duration of t) & linefeed & (player position)
end tell"#)?;
    let l: Vec<&str> = s.lines().collect();
    if l.len() < 6 {
        return None;
    }
    Some(Track {
        title: l[1].into(),
        artist: l[2].into(),
        album: l[3].into(),
        duration: num(l[4]),
        position: num(l[5]),
        playing: l[0] == "playing",
        source: Source::Music,
        at: Instant::now(),
        art_key: format!("music-{}-{}", l[1], l[3]),
    })
}

fn system() -> Option<(Track, Option<Vec<u8>>)> {
    let (json, art) = mac::media_info()?;
    let v: Value = serde_json::from_str(&json).ok()?;
    let title = v["title"].as_str()?.to_string();
    let album = v["album"].as_str().unwrap_or("").to_string();
    Some((
        Track {
            art_key: format!("sys-{title}-{album}"),
            title,
            artist: v["artist"].as_str().unwrap_or("").into(),
            album,
            duration: v["duration"].as_f64().unwrap_or(0.0) as f32,
            position: v["elapsed"].as_f64().unwrap_or(0.0) as f32,
            playing: v["playing"].as_bool().unwrap_or(false),
            source: Source::System,
            at: Instant::now(),
        },
        art,
    ))
}

pub fn sample() -> MediaState {
    MediaState {
        track: Some(Track {
            title: "Midnight Tango".into(),
            artist: "The Velvet Quartet".into(),
            album: "Night Train".into(),
            duration: 222.0,
            position: 84.0,
            playing: true,
            source: Source::Spotify,
            at: Instant::now(),
            art_key: "sample".into(),
        }),
        art: None,
    }
}

pub struct Media {
    pub state: Arc<Mutex<MediaState>>,
    pub enabled: Arc<Mutex<bool>>,
    tx: Sender<Cmd>,
}

impl Media {
    pub fn send(&self, c: Cmd) {
        let _ = self.tx.send(c);
    }
}

pub fn start(ctx: egui::Context, screenshot: bool, enabled: bool) -> Media {
    let (tx, rx) = channel::<Cmd>();
    let state = Arc::new(Mutex::new(if screenshot { sample() } else { MediaState::default() }));
    let en = Arc::new(Mutex::new(enabled));
    if !screenshot {
        let st = state.clone();
        let en2 = en.clone();
        std::thread::spawn(move || loop {
            // Controls first, then read the state.
            while let Ok(cmd) = rx.try_recv() {
                let src = st.lock().unwrap().track.as_ref().map(|t| t.source);
                let (code, verb) = match cmd {
                    Cmd::PlayPause => (2, "playpause"),
                    Cmd::Next => (4, "next track"),
                    Cmd::Previous => (5, "previous track"),
                };
                match src {
                    Some(Source::Spotify) => {
                        osa(&format!("tell application \"Spotify\" to {verb}"));
                    }
                    Some(Source::Music) => {
                        osa(&format!("tell application \"Music\" to {verb}"));
                    }
                    _ => {
                        mac::media_command(code);
                    }
                }
            }
            if *en2.lock().unwrap() {
                let mut art_bytes: Option<Vec<u8>> = None;
                let mut art_url: Option<String> = None;
                let track = if let Some((t, a)) = system() {
                    art_bytes = a;
                    Some(t)
                } else {
                    let sp = spotify();
                    let mu = music();
                    match (sp, mu) {
                        (Some((s, u)), Some(m)) => {
                            if m.playing && !s.playing {
                                Some(m)
                            } else {
                                art_url = u;
                                Some(s)
                            }
                        }
                        (Some((s, u)), None) => {
                            art_url = u;
                            Some(s)
                        }
                        (None, Some(m)) => Some(m),
                        (None, None) => None,
                    }
                };
                let need_art = {
                    let s = st.lock().unwrap();
                    track.as_ref().map(|t| s.art.as_ref().map(|a| a.0 != t.art_key).unwrap_or(true)).unwrap_or(false)
                };
                if need_art && art_bytes.is_none() {
                    if let Some(u) = &art_url {
                        if let Ok(r) = ureq::get(u).timeout(Duration::from_secs(10)).call() {
                            let mut b = Vec::new();
                            if std::io::Read::read_to_end(&mut r.into_reader(), &mut b).is_ok() {
                                art_bytes = Some(b);
                            }
                        }
                    }
                }
                let mut s = st.lock().unwrap();
                if let (Some(t), Some(b)) = (&track, art_bytes) {
                    if need_art {
                        s.art = Some((t.art_key.clone(), b));
                    }
                }
                s.track = track;
                drop(s);
                ctx.request_repaint();
            }
            std::thread::sleep(POLL);
        });
    }
    Media { state, enabled: en, tx }
}
