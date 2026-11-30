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

#[derive(Clone, Debug)]
pub struct Shot {
    pub path: PathBuf,
    pub name: String,
    pub modified: i64,
}

#[derive(Default)]
pub struct ShotsState {
    pub folder: PathBuf,
    pub shots: Vec<Shot>,
    /// Small pictures ready for the panel: path → (width, height, RGBA).
    pub thumbs: std::collections::HashMap<PathBuf, (u32, u32, Vec<u8>)>,
    pub ocr: Option<(PathBuf, String)>,
    pub busy: Option<String>,
    pub message: Option<String>,
}

/// Where macOS saves screenshots (the person's choice in Screenshot › Options), else the Desktop.
pub fn system_folder() -> PathBuf {
    let home = PathBuf::from(std::env::var("HOME").unwrap_or_else(|_| "/tmp".into()));
    let out = std::process::Command::new("/usr/bin/defaults").args(["read", "com.apple.screencapture", "location"]).output();
    if let Ok(o) = out {
        let s = String::from_utf8_lossy(&o.stdout).trim().to_string();
        if o.status.success() && !s.is_empty() {
            let p = if let Some(rest) = s.strip_prefix("~/") { home.join(rest) } else { PathBuf::from(s) };
            if p.is_dir() {
                return p;
            }
        }
    }
    home.join("Desktop")
}

fn is_screenshot(name: &str) -> bool {
    let l = name.to_lowercase();
    let pic = [".png", ".jpg", ".jpeg", ".heic", ".tiff"].iter().any(|e| l.ends_with(e));
    let named = ["screenshot", "screen shot", "schermata", "istantanea", "capture d", "bildschirmfoto", "captura de pantalla", "behenotch"]
        .iter()
        .any(|p| l.starts_with(p));
    pic && named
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
                    Some(Shot { path: e.path(), name, modified: secs })
                })
                .collect()
        })
        .unwrap_or_default();
    v.sort_by(|a, b| b.modified.cmp(&a.modified));
    v.truncate(SHOW);
    v
}

fn thumb(path: &Path) -> Option<(u32, u32, Vec<u8>)> {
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

    pub fn rescan(&self) {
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
        folder.join(format!("BeheNotch {}.png", chrono::Local::now().format("%Y-%m-%d at %H.%M.%S")))
    }

    /// kind: 0 area, 1 window, 2 whole screen. The panel should be closed first.
    pub fn capture(&self, kind: u8, ctx: egui::Context) {
        let path = self.new_path();
        let st = self.state.clone();
        let rescan = self.rescan.clone();
        st.lock().unwrap().busy = Some("Taking the picture…".into());
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(450)); // let the panel close
            let ok = match kind {
                0 | 1 => {
                    let flag = if kind == 0 { "-i" } else { "-iW" };
                    std::process::Command::new("/usr/sbin/screencapture").args([flag, &path.to_string_lossy()]).status().map(|s| s.success()).unwrap_or(false)
                        && path.exists()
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
                        if t.elapsed() > Duration::from_secs(15) {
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
        s.shots.push(Shot { path: p, name: format!("Screenshot {i}"), modified: now - 600 * i as i64 - 60 });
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
                std::thread::sleep(Duration::from_millis(400));
            }
        });
    }
    Shots { state, folder_override: fo, rescan }
}
