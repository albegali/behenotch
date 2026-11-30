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

pub const POLL: Duration = Duration::from_millis(if cfg!(test) { 10 } else { 1500 });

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

/// Run an AppleScript; its output, or None when it failed. Tests answer from a table.
#[cfg(test)]
fn osa(script: &str) -> Option<String> {
    tests::osa(script)
}
#[cfg(not(test))]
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

/// Is Spotify ("spotify") or Music (anything else) open? Tests answer from a table.
#[cfg(test)]
fn running(bundle: &str) -> bool {
    tests::running(bundle)
}
#[cfg(not(test))]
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

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::mac::fake;

    #[derive(Default)]
    pub(crate) struct Hooks {
        pub spotify_open: bool,
        pub music_open: bool,
        pub spotify: Option<String>,
        pub music: Option<String>,
        pub scripts: Vec<String>,
    }
    pub(crate) static HOOKS: Mutex<Hooks> = Mutex::new(Hooks { spotify_open: false, music_open: false, spotify: None, music: None, scripts: Vec::new() });

    pub(crate) fn osa(script: &str) -> Option<String> {
        let mut h = HOOKS.lock().unwrap();
        h.scripts.push(script.to_string());
        if script.contains("set st to player state") {
            if script.contains("\"Spotify\"") {
                h.spotify.clone()
            } else {
                h.music.clone()
            }
        } else {
            Some(String::new())
        }
    }

    pub(crate) fn running(bundle: &str) -> bool {
        let h = HOOKS.lock().unwrap();
        if bundle == "spotify" {
            h.spotify_open
        } else {
            h.music_open
        }
    }

    fn set(f: impl FnOnce(&mut Hooks)) {
        f(&mut HOOKS.lock().unwrap());
    }

    #[test]
    fn numbers_and_labels() {
        assert_eq!(num(" 12,5 "), 12.5);
        assert_eq!(num("84.25"), 84.25);
        assert_eq!(num("n/a"), 0.0);
        assert_eq!((Source::System.label(), Source::Spotify.label(), Source::Music.label()), ("Now playing", "Spotify", "Music"));
        let s = sample();
        assert!(s.track.as_ref().unwrap().playing && s.art.is_none());
    }

    #[test]
    fn reading_each_player() {
        let _g = fake::serial();
        fake::reset();
        *HOOKS.lock().unwrap() = Hooks::default();
        assert!(spotify().is_none() && music().is_none(), "players that aren't open are never asked");
        assert!(HOOKS.lock().unwrap().scripts.is_empty());
        set(|h| {
            h.spotify_open = true;
            h.music_open = true;
            h.spotify = Some("playing\nSong\nArtist\nAlbum\n222,5\n84\nhttps://i.scdn.co/image/abc".into());
            h.music = Some("paused\nTune\nBand\nRecord\n180.0\n12.5".into());
        });
        let (t, art) = spotify().unwrap();
        assert_eq!((t.title.as_str(), t.artist.as_str(), t.album.as_str(), t.duration, t.position, t.playing), ("Song", "Artist", "Album", 222.5, 84.0, true));
        assert_eq!((t.source, art.as_deref(), t.art_key.as_str()), (Source::Spotify, Some("https://i.scdn.co/image/abc"), "https://i.scdn.co/image/abc"));
        let m = music().unwrap();
        assert_eq!((m.title.as_str(), m.playing, m.source, m.art_key.as_str()), ("Tune", false, Source::Music, "music-Tune-Record"));
        // No artwork link: a key from the title and album; "stopped" and short answers: nothing.
        set(|h| h.spotify = Some("paused\nSong\nArtist\nAlbum\n1\n0\nmissing value".into()));
        let (t, art) = spotify().unwrap();
        assert_eq!((art, t.art_key.as_str()), (None, "Song-Album"));
        set(|h| {
            h.spotify = Some("stopped".into());
            h.music = None;
        });
        assert!(spotify().is_none() && music().is_none());
        // macOS's media service.
        assert!(system().is_none());
        fake::state().media = Some((r#"{"title":"Podcast","artist":"Host","duration":600,"elapsed":30.5,"playing":true}"#.into(), Some(vec![1, 2])));
        let (t, art) = system().unwrap();
        assert_eq!((t.title.as_str(), t.album.as_str(), t.duration, t.position, t.source, t.art_key.as_str()), ("Podcast", "", 600.0, 30.5, Source::System, "sys-Podcast-"));
        assert_eq!(art, Some(vec![1, 2]));
        fake::state().media = Some((r#"{"artist":"no title"}"#.into(), None));
        assert!(system().is_none());
        fake::state().media = Some(("not json".into(), None));
        assert!(system().is_none());
        *HOOKS.lock().unwrap() = Hooks::default();
        fake::reset();
    }

    fn wait(m: &Media, f: impl Fn(&MediaState) -> bool) -> bool {
        let t = Instant::now();
        while t.elapsed() < Duration::from_secs(5) {
            if f(&m.state.lock().unwrap()) {
                return true;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        false
    }

    #[test]
    fn background_reader_and_controls() {
        let _g = fake::serial();
        fake::reset();
        *HOOKS.lock().unwrap() = Hooks::default();
        let srv = crate::weather::tests::serve(|_, path, _| if path == "/art.jpg" { (200, "JPEGDATA".into()) } else { (404, String::new()) });
        let shot = start(egui::Context::default(), true, true);
        assert_eq!(shot.state.lock().unwrap().track.as_ref().unwrap().title, "Midnight Tango");
        let m = start(egui::Context::default(), false, true);
        // Nothing playing.
        std::thread::sleep(Duration::from_millis(40));
        assert!(m.state.lock().unwrap().track.is_none());
        // Spotify with artwork from the network.
        set(|h| {
            h.spotify_open = true;
            h.spotify = Some(format!("playing\nSong\nArtist\nAlbum\n200\n10\n{}/art.jpg", srv.base));
        });
        assert!(wait(&m, |s| s.art.as_ref().map(|a| a.1 == b"JPEGDATA").unwrap_or(false)));
        let downloads = || srv.paths().len();
        let before = downloads();
        std::thread::sleep(Duration::from_millis(40));
        assert_eq!(downloads(), before, "the same artwork isn't fetched again");
        m.send(Cmd::PlayPause);
        m.send(Cmd::Next);
        assert!(wait(&m, |_| HOOKS.lock().unwrap().scripts.iter().any(|x| x == "tell application \"Spotify\" to next track")));
        assert!(HOOKS.lock().unwrap().scripts.iter().any(|x| x == "tell application \"Spotify\" to playpause"));
        // Music playing while Spotify is paused: Music is shown.
        set(|h| {
            h.spotify = Some(format!("paused\nSong\nArtist\nAlbum\n200\n10\n{}/missing.jpg", srv.base));
            h.music_open = true;
            h.music = Some("playing\nTune\nBand\nRecord\n180\n1".into());
        });
        assert!(wait(&m, |s| s.track.as_ref().map(|t| t.source == Source::Music).unwrap_or(false)));
        m.send(Cmd::Previous);
        assert!(wait(&m, |_| HOOKS.lock().unwrap().scripts.iter().any(|x| x == "tell application \"Music\" to previous track")));
        // Both paused: Spotify wins; its artwork can't be downloaded, the old one stays.
        set(|h| h.music = Some("paused\nTune\nBand\nRecord\n180\n1".into()));
        assert!(wait(&m, |s| s.track.as_ref().map(|t| t.source == Source::Spotify && t.art_key.ends_with("missing.jpg")).unwrap_or(false)));
        assert_eq!(m.state.lock().unwrap().art.as_ref().unwrap().1, b"JPEGDATA");
        // Only Music.
        set(|h| h.spotify_open = false);
        assert!(wait(&m, |s| s.track.as_ref().map(|t| t.source == Source::Music).unwrap_or(false)));
        // macOS's media service first, with its own artwork; controls go through it.
        fake::state().media = Some((r#"{"title":"Podcast","playing":true}"#.into(), Some(vec![9])));
        assert!(wait(&m, |s| s.art.as_ref().map(|a| a.1 == vec![9]).unwrap_or(false)));
        m.send(Cmd::PlayPause);
        assert!(wait(&m, |_| fake::called("media_command 2")));
        // Turned off in Settings: no more reading.
        *m.enabled.lock().unwrap() = false;
        std::thread::sleep(Duration::from_millis(30));
        fake::state().media = Some((r#"{"title":"Other"}"#.into(), None));
        std::thread::sleep(Duration::from_millis(40));
        assert_eq!(m.state.lock().unwrap().track.as_ref().unwrap().title, "Podcast");
        *HOOKS.lock().unwrap() = Hooks::default();
        fake::reset();
    }
}
