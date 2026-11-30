//! Latest screenshots (from the folder macOS saves them to), new captures, and the text in them.
//!
//! New pictures: "Area" and "Window" use macOS's own selection tool; "Whole screen" uses
//! ScreenCaptureKit and leaves BeheNotch's panel out. Text is read with the Vision framework
//! (Italian and English).

use crate::mac;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

pub const SHOW: usize = 12;
pub const RESCAN: Duration = Duration::from_secs(4);
/// Pause between checks of the rescan flag (shorter in tests).
const TICK: Duration = Duration::from_millis(if cfg!(test) { 5 } else { 400 });

/// A small picture for the panel: (width, height, RGBA).
pub type Thumb = (u32, u32, Vec<u8>);

#[derive(Clone, Debug)]
pub struct Shot {
    pub path: PathBuf,
    pub modified: i64,
}

#[derive(Default)]
pub struct ShotsState {
    pub folder: PathBuf,
    pub shots: Vec<Shot>,
    /// Small pictures ready for the panel: path → (width, height, RGBA).
    pub thumbs: std::collections::HashMap<PathBuf, Thumb>,
    pub ocr: Option<(PathBuf, String)>,
    pub busy: Option<String>,
    pub message: Option<String>,
}

/// Where macOS saves screenshots (the person's choice in Screenshot › Options), else the Desktop.
pub fn system_folder() -> PathBuf {
    let home = PathBuf::from(std::env::var("HOME").unwrap_or_else(|_| "/tmp".into()));
    folder_from(&home, saved_location())
}

/// The folder set in Screenshot › Options (`defaults read com.apple.screencapture location`).
#[cfg(not(test))]
fn saved_location() -> Option<String> {
    let o = std::process::Command::new("/usr/bin/defaults").args(["read", "com.apple.screencapture", "location"]).output().ok()?;
    o.status.success().then(|| String::from_utf8_lossy(&o.stdout).trim().to_string())
}
#[cfg(test)]
fn saved_location() -> Option<String> {
    tests::HOOKS.lock().unwrap().location.clone()
}

/// The saved location if it is an existing folder (`~/` expanded), else the Desktop.
fn folder_from(home: &Path, location: Option<String>) -> PathBuf {
    if let Some(s) = location.filter(|s| !s.is_empty()) {
        let p = if let Some(rest) = s.strip_prefix("~/") { home.join(rest) } else { PathBuf::from(s) };
        if p.is_dir() {
            return p;
        }
    }
    home.join("Desktop")
}

/// macOS's own selection tool: "-i" an area, "-iW" a window. True when a picture was saved.
#[cfg(not(test))]
fn screencapture(flag: &str, path: &Path) -> bool {
    std::process::Command::new("/usr/sbin/screencapture").args([flag, &path.to_string_lossy()]).status().map(|s| s.success()).unwrap_or(false)
}
#[cfg(test)]
fn screencapture(flag: &str, path: &Path) -> bool {
    let h = tests::HOOKS.lock().unwrap();
    if h.capture_saves {
        let _ = std::fs::write(path, b"png");
    }
    h.flags_seen.lock().unwrap().push(flag.to_string());
    h.capture_ok
}

/// (wait for the panel to close, give up on a whole-screen capture after) — shorter in tests.
const CAPTURE_TIMING: (Duration, Duration) =
    if cfg!(test) { (Duration::from_millis(1), Duration::from_millis(300)) } else { (Duration::from_millis(450), Duration::from_secs(15)) };

fn is_screenshot(name: &str) -> bool {
    let l = name.to_lowercase();
    let pic = [".png", ".jpg", ".jpeg", ".heic", ".tiff"].iter().any(|e| l.ends_with(e));
    let named = ["screenshot", "screen shot", "schermata", "istantanea", "capture d", "bildschirmfoto", "captura de pantalla", "behenotch"]
        .iter()
        .any(|p| l.starts_with(p));
    pic && named
}

/// `<base>.png` in `folder`, or `<base> 2.png`, `<base> 3.png`… when that name is taken
/// (two captures within the same second never overwrite each other).
fn unique_png(folder: &Path, base: &str) -> PathBuf {
    let first = folder.join(format!("{base}.png"));
    if !first.exists() {
        return first;
    }
    (2..).map(|n| folder.join(format!("{base} {n}.png"))).find(|p| !p.exists()).unwrap_or(first)
}

fn scan(folder: &Path) -> Vec<Shot> {
    let mut v: Vec<Shot> = std::fs::read_dir(folder)
        .map(|rd| {
            rd.flatten()
                .filter_map(|e| {
                    let name = e.file_name().to_string_lossy().to_string();
                    if !is_screenshot(&name) {
                        return None;
                    }
                    let m = e.metadata().ok()?.modified().ok()?;
                    let secs = m.duration_since(SystemTime::UNIX_EPOCH).ok()?.as_secs() as i64;
                    Some(Shot { path: e.path(), modified: secs })
                })
                .collect()
        })
        .unwrap_or_default();
    v.sort_by_key(|s| std::cmp::Reverse(s.modified));
    v.truncate(SHOW);
    v
}

fn thumb(path: &Path) -> Option<Thumb> {
    let img = image::open(path).ok()?.thumbnail(320, 200).to_rgba8();
    Some((img.width(), img.height(), img.into_raw()))
}

pub struct Shots {
    pub state: Arc<Mutex<ShotsState>>,
    folder_override: Arc<Mutex<String>>,
    rescan: Arc<Mutex<bool>>,
}

impl Shots {
    pub fn set_folder(&self, f: &str) {
        *self.folder_override.lock().unwrap() = f.to_string();
        *self.rescan.lock().unwrap() = true;
    }

    /// Read the text in a picture and copy it to the clipboard.
    pub fn ocr(&self, path: PathBuf, ctx: egui::Context) {
        let st = self.state.clone();
        st.lock().unwrap().busy = Some("Reading the text…".into());
        std::thread::spawn(move || {
            let text = mac::ocr_file(&path).unwrap_or_default();
            let mut s = st.lock().unwrap();
            s.busy = None;
            if text.trim().is_empty() {
                s.message = Some("No text found in this picture".into());
            } else {
                mac::pb_write_text(&text);
                s.message = Some("Text copied to the clipboard".into());
            }
            s.ocr = Some((path, text));
            drop(s);
            ctx.request_repaint();
        });
    }

    fn new_path(&self) -> PathBuf {
        let folder = self.state.lock().unwrap().folder.clone();
        unique_png(&folder, &format!("BeheNotch {}", chrono::Local::now().format("%Y-%m-%d at %H.%M.%S")))
    }

    /// kind: 0 area, 1 window, 2 whole screen. The panel should be closed first.
    pub fn capture(&self, kind: u8, ctx: egui::Context) {
        let path = self.new_path();
        let st = self.state.clone();
        let rescan = self.rescan.clone();
        st.lock().unwrap().busy = Some("Taking the picture…".into());
        std::thread::spawn(move || {
            std::thread::sleep(CAPTURE_TIMING.0); // let the panel close
            let ok = match kind {
                0 | 1 => {
                    let flag = if kind == 0 { "-i" } else { "-iW" };
                    screencapture(flag, &path) && path.exists()
                }
                _ => {
                    mac::capture_screen(&path);
                    let t = Instant::now();
                    loop {
                        match mac::capture_poll() {
                            mac::Capture::Done => break true,
                            mac::Capture::Failed(m) => {
                                st.lock().unwrap().message = Some(if m.is_empty() { "Screen Recording permission is needed".into() } else { m });
                                break false;
                            }
                            _ => {}
                        }
                        if t.elapsed() > CAPTURE_TIMING.1 {
                            break false;
                        }
                        std::thread::sleep(Duration::from_millis(100));
                    }
                }
            };
            let mut s = st.lock().unwrap();
            s.busy = None;
            if ok {
                s.message = Some("Screenshot saved".into());
            }
            drop(s);
            *rescan.lock().unwrap() = true;
            ctx.request_repaint();
        });
    }
}

fn sample(dir: &Path) -> ShotsState {
    let mut s = ShotsState { folder: dir.to_path_buf(), ..Default::default() };
    let now = chrono::Local::now().timestamp();
    let colors = [[160u8, 60, 50], [70, 90, 140], [190, 150, 100], [60, 110, 90], [120, 70, 130], [200, 120, 80]];
    for (i, c) in colors.iter().enumerate() {
        let p = dir.join(format!("Screenshot sample {i}.png"));
        let (w, h) = (320u32, 200u32);
        let mut px = Vec::with_capacity((w * h * 4) as usize);
        for y in 0..h {
            for x in 0..w {
                let bar = y < 18;
                let f = 0.6 + 0.4 * (x as f32 / w as f32);
                let (r, g, b) = if bar { (230, 225, 220) } else { ((c[0] as f32 * f) as u8, (c[1] as f32 * f) as u8, (c[2] as f32 * f) as u8) };
                px.extend_from_slice(&[r, g, b, 255]);
            }
        }
        s.thumbs.insert(p.clone(), (w, h, px));
        s.shots.push(Shot { path: p, modified: now - 600 * i as i64 - 60 });
    }
    s
}

pub fn start(ctx: egui::Context, screenshot: bool, dir: &Path, folder: String) -> Shots {
    let state = Arc::new(Mutex::new(if screenshot { sample(dir) } else { ShotsState::default() }));
    let fo = Arc::new(Mutex::new(folder));
    let rescan = Arc::new(Mutex::new(true));
    if !screenshot {
        let st = state.clone();
        let fo2 = fo.clone();
        let rs = rescan.clone();
        std::thread::spawn(move || {
            let mut last = Instant::now() - RESCAN;
            loop {
                let force = std::mem::replace(&mut *rs.lock().unwrap(), false);
                if force || last.elapsed() >= RESCAN {
                    last = Instant::now();
                    let o = fo2.lock().unwrap().clone();
                    let folder = if o.trim().is_empty() { system_folder() } else { PathBuf::from(o.trim()) };
                    let shots = scan(&folder);
                    let missing: Vec<PathBuf> = {
                        let s = st.lock().unwrap();
                        shots.iter().map(|x| x.path.clone()).filter(|p| !s.thumbs.contains_key(p)).collect()
                    };
                    let changed = {
                        let mut s = st.lock().unwrap();
                        let changed = s.folder != folder || s.shots.len() != shots.len() || s.shots.iter().zip(&shots).any(|(a, b)| a.path != b.path);
                        s.folder = folder;
                        s.shots = shots;
                        // Pictures no longer listed don't keep their thumbnails in memory.
                        let ShotsState { shots, thumbs, .. } = &mut *s;
                        thumbs.retain(|p, _| shots.iter().any(|x| &x.path == p));
                        changed
                    };
                    if changed {
                        ctx.request_repaint();
                    }
                    for p in missing {
                        if let Some(t) = thumb(&p) {
                            st.lock().unwrap().thumbs.insert(p, t);
                            ctx.request_repaint();
                        }
                    }
                }
                std::thread::sleep(TICK);
            }
        });
    }
    Shots { state, folder_override: fo, rescan }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::mac::fake;

    #[derive(Default)]
    pub(crate) struct Hooks {
        pub location: Option<String>,
        pub capture_ok: bool,
        pub capture_saves: bool,
        pub flags_seen: Mutex<Vec<String>>,
    }
    pub(crate) static HOOKS: Mutex<Hooks> = Mutex::new(Hooks { location: None, capture_ok: false, capture_saves: false, flags_seen: Mutex::new(Vec::new()) });

    fn dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("bn-shots-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn write_png(p: &Path) {
        image::RgbaImage::from_pixel(640, 400, image::Rgba([10, 20, 30, 255])).save(p).unwrap();
    }

    fn wait(f: impl Fn() -> bool) -> bool {
        let t = Instant::now();
        while t.elapsed() < Duration::from_secs(5) {
            if f() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        false
    }

    #[test]
    fn which_files_are_screenshots() {
        for n in ["Screenshot 2026-11-30 at 10.00.00.png", "Schermata 2026-11-30 alle 10.png", "Bildschirmfoto.JPG", "BeheNotch 2026.png", "Istantanea.heic", "Screen Shot x.tiff", "Captura de pantalla.jpeg", "Capture d’écran.png"] {
            assert!(is_screenshot(n), "{n}");
        }
        for n in ["holiday.png", "Screenshot notes.txt", "my screenshot.png"] {
            assert!(!is_screenshot(n), "{n}");
        }
    }

    #[test]
    fn newest_twelve_first() {
        let d = dir("scan");
        for i in 0..14 {
            let p = d.join(format!("Screenshot {i:02}.png"));
            std::fs::write(&p, b"x").unwrap();
            let t = SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000 + i * 60);
            std::fs::File::options().write(true).open(&p).unwrap().set_modified(t).unwrap();
        }
        std::fs::write(d.join("notes.txt"), b"x").unwrap();
        let v = scan(&d);
        assert_eq!(v.len(), SHOW);
        assert_eq!(v[0].path.file_name().unwrap(), "Screenshot 13.png");
        assert!(v.windows(2).all(|w| w[0].modified >= w[1].modified));
        assert!(scan(&d.join("missing")).is_empty());
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn thumbnails_and_samples() {
        let d = dir("thumb");
        let p = d.join("Screenshot a.png");
        write_png(&p);
        let (w, h, px) = thumb(&p).unwrap();
        assert_eq!((w, h), (320, 200));
        assert_eq!(px.len(), (w * h * 4) as usize);
        assert!(thumb(&d.join("nope.png")).is_none());
        let s = sample(&d);
        assert_eq!((s.shots.len(), s.thumbs.len()), (6, 6));
        assert!(s.shots.windows(2).all(|w| w[0].modified > w[1].modified));
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn screenshot_folder_setting() {
        let _g = fake::serial();
        let home = dir("home");
        std::fs::create_dir_all(home.join("Pictures/Shots")).unwrap();
        assert_eq!(folder_from(&home, Some("~/Pictures/Shots".into())), home.join("Pictures/Shots"));
        let abs = home.join("Pictures").to_string_lossy().to_string();
        assert_eq!(folder_from(&home, Some(abs.clone())), PathBuf::from(&abs));
        assert_eq!(folder_from(&home, Some("/no/such/folder".into())), home.join("Desktop"));
        assert_eq!(folder_from(&home, Some(String::new())), home.join("Desktop"));
        assert_eq!(folder_from(&home, None), home.join("Desktop"));
        HOOKS.lock().unwrap().location = Some(abs.clone());
        assert_eq!(system_folder(), PathBuf::from(abs));
        HOOKS.lock().unwrap().location = None;
        assert!(system_folder().ends_with("Desktop"));
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn watches_the_folder_reads_text_and_captures() {
        let _g = fake::serial();
        fake::reset();
        let d = dir("watch");
        let ctx = egui::Context::default();
        let shots = start(ctx.clone(), false, &d, d.to_string_lossy().to_string());
        assert!(wait(|| shots.state.lock().unwrap().folder == d));
        write_png(&d.join("Screenshot one.png"));
        *shots.rescan.lock().unwrap() = true;
        assert!(wait(|| {
            let s = shots.state.lock().unwrap();
            s.shots.len() == 1 && s.thumbs.contains_key(&d.join("Screenshot one.png"))
        }));
        // Another folder.
        let other = dir("watch-other");
        shots.set_folder(&other.to_string_lossy());
        assert!(wait(|| shots.state.lock().unwrap().folder == other && shots.state.lock().unwrap().shots.is_empty()));
        assert!(wait(|| shots.state.lock().unwrap().thumbs.is_empty()), "thumbnails of pictures no longer listed are dropped");

        // Text in a picture: copied when found.
        fake::state().ocr = Some("Hello there".into());
        shots.ocr(d.join("Screenshot one.png"), ctx.clone());
        assert!(wait(|| shots.state.lock().unwrap().busy.is_none() && shots.state.lock().unwrap().ocr.is_some()));
        assert_eq!(shots.state.lock().unwrap().message.as_deref(), Some("Text copied to the clipboard"));
        assert_eq!(fake::state().clipboard_text.as_deref(), Some("Hello there"));
        fake::state().ocr = None;
        shots.ocr(d.join("Screenshot one.png"), ctx.clone());
        assert!(wait(|| shots.state.lock().unwrap().message.as_deref() == Some("No text found in this picture")));

        // Area / window with macOS's tool.
        {
            let mut h = HOOKS.lock().unwrap();
            h.capture_ok = true;
            h.capture_saves = true;
        }
        shots.capture(0, ctx.clone());
        assert!(wait(|| shots.state.lock().unwrap().message.as_deref() == Some("Screenshot saved")));
        assert!(wait(|| shots.state.lock().unwrap().shots.iter().any(|s| s.path.file_name().unwrap().to_string_lossy().starts_with("BeheNotch "))));
        shots.state.lock().unwrap().message = None;
        HOOKS.lock().unwrap().capture_saves = false;
        // A second capture within the same second gets its own name, so a cancelled one
        // isn't mistaken for the picture just saved.
        shots.capture(1, ctx.clone());
        assert!(wait(|| shots.state.lock().unwrap().busy.is_none()));
        assert_eq!(shots.state.lock().unwrap().message, None, "cancelled: nothing saved");
        assert!(HOOKS.lock().unwrap().flags_seen.lock().unwrap().ends_with(&["-i".to_string(), "-iW".to_string()]));

        // Whole screen with ScreenCaptureKit: done, failed (with and without a reason), timed out.
        fake::state().capture = [(1, String::new()), (2, String::new())].into_iter().collect();
        shots.capture(2, ctx.clone());
        assert!(wait(|| shots.state.lock().unwrap().message.as_deref() == Some("Screenshot saved")));
        assert!(fake::called("capture_screen"));
        shots.state.lock().unwrap().message = None;
        fake::state().capture = [(3, String::new())].into_iter().collect();
        shots.capture(2, ctx.clone());
        assert!(wait(|| shots.state.lock().unwrap().message.as_deref() == Some("Screen Recording permission is needed")));
        fake::state().capture = [(3, "Display not found".into())].into_iter().collect();
        shots.capture(2, ctx.clone());
        assert!(wait(|| shots.state.lock().unwrap().message.as_deref() == Some("Display not found")));
        shots.state.lock().unwrap().message = None;
        shots.capture(2, ctx.clone()); // never finishes
        std::thread::sleep(Duration::from_millis(50));
        assert!(shots.state.lock().unwrap().busy.is_some());
        assert!(wait(|| shots.state.lock().unwrap().busy.is_none()));
        assert_eq!(shots.state.lock().unwrap().message, None);
        *HOOKS.lock().unwrap() = Hooks::default();
        fake::reset();
    }

    #[test]
    fn screenshot_mode_and_system_folder_default() {
        let _g = fake::serial();
        let d = dir("shotmode");
        let s = start(egui::Context::default(), true, &d, String::new());
        assert_eq!(s.state.lock().unwrap().shots.len(), 6);
        // No override: the system's folder (here: the Desktop fallback).
        HOOKS.lock().unwrap().location = None;
        let live = start(egui::Context::default(), false, &d, "  ".into());
        assert!(wait(|| live.state.lock().unwrap().folder.ends_with("Desktop")));
    }

    #[test]
    fn capture_names_never_collide() {
        let dir = std::env::temp_dir().join(format!("bn-shots-unique-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        assert_eq!(unique_png(&dir, "BeheNotch x"), dir.join("BeheNotch x.png"));
        std::fs::write(dir.join("BeheNotch x.png"), b"1").unwrap();
        assert_eq!(unique_png(&dir, "BeheNotch x"), dir.join("BeheNotch x 2.png"));
        std::fs::write(dir.join("BeheNotch x 2.png"), b"2").unwrap();
        assert_eq!(unique_png(&dir, "BeheNotch x"), dir.join("BeheNotch x 3.png"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
