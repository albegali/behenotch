//! Clipboard history: the 50 latest copies (text and pictures) plus up to 5 pinned ones.
//! The pasteboard is checked every half second; items copied from password managers
//! (marked "concealed" or "transient") are skipped.

use crate::mac;
use serde::{Deserialize, Serialize};
use std::hash::{Hash, Hasher};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

pub const HISTORY: usize = 50;

/// Off in Settings: stop recording new copies.
pub static ENABLED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);
pub const MAX_PINS: usize = 5;

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Debug)]
pub enum Kind {
    Text,
    Image,
}

#[derive(Clone, Serialize, Deserialize, Debug)]
pub struct ClipItem {
    pub id: u64,
    pub kind: Kind,
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub image_file: String,
    #[serde(default)]
    pub width: u32,
    #[serde(default)]
    pub height: u32,
    #[serde(default)]
    pub hash: u64,
    #[serde(default)]
    pub source: String,
    pub time: i64,
    #[serde(default)]
    pub pinned: bool,
}

#[derive(Default, Serialize, Deserialize)]
pub struct ClipState {
    pub items: Vec<ClipItem>,
    pub next_id: u64,
    #[serde(skip)]
    pub dir: PathBuf,
    #[serde(skip)]
    pub sample: bool,
}

impl ClipState {
    pub fn pinned_count(&self) -> usize {
        self.items.iter().filter(|i| i.pinned).count()
    }

    pub fn image_path(&self, it: &ClipItem) -> PathBuf {
        self.dir.join(&it.image_file)
    }

    fn trim(&mut self) {
        let mut unpinned = 0;
        let mut drop_files = Vec::new();
        self.items.retain(|i| {
            if i.pinned {
                return true;
            }
            unpinned += 1;
            if unpinned > HISTORY {
                if i.kind == Kind::Image {
                    drop_files.push(i.image_file.clone());
                }
                false
            } else {
                true
            }
        });
        for f in drop_files {
            let _ = std::fs::remove_file(self.dir.join(f));
        }
    }

    pub fn save(&self) {
        if self.sample {
            return;
        }
        if let Ok(t) = serde_json::to_string(self) {
            let tmp = self.dir.join("history.json.tmp");
            if std::fs::write(&tmp, t).is_ok() {
                let _ = std::fs::rename(tmp, self.dir.join("history.json"));
            }
        }
    }

    fn add_text(&mut self, text: String, source: String) {
        let now = chrono::Local::now().timestamp();
        if let Some(pos) = self.items.iter().position(|i| i.kind == Kind::Text && i.text == text) {
            let mut it = self.items.remove(pos);
            it.time = now;
            self.items.insert(0, it);
            return;
        }
        let id = self.next_id;
        self.next_id += 1;
        self.items.insert(0, ClipItem { id, kind: Kind::Text, text, image_file: String::new(), width: 0, height: 0, hash: 0, source, time: now, pinned: false });
        self.trim();
    }

    fn add_image(&mut self, png: Vec<u8>, source: String) {
        let now = chrono::Local::now().timestamp();
        let mut h = std::collections::hash_map::DefaultHasher::new();
        png.hash(&mut h);
        let hash = h.finish();
        if let Some(pos) = self.items.iter().position(|i| i.kind == Kind::Image && i.hash == hash) {
            let mut it = self.items.remove(pos);
            it.time = now;
            self.items.insert(0, it);
            return;
        }
        let (width, height) = image::load_from_memory(&png).map(|i| (i.width(), i.height())).unwrap_or((0, 0));
        let id = self.next_id;
        self.next_id += 1;
        let file = format!("img-{id}.png");
        if std::fs::write(self.dir.join(&file), &png).is_err() {
            return;
        }
        self.items.insert(0, ClipItem { id, kind: Kind::Image, text: String::new(), image_file: file, width, height, hash, source, time: now, pinned: false });
        self.trim();
    }

    /// Pin or unpin; refuses a sixth pin.
    pub fn toggle_pin(&mut self, id: u64) -> bool {
        let pins = self.pinned_count();
        if let Some(it) = self.items.iter_mut().find(|i| i.id == id) {
            if !it.pinned && pins >= MAX_PINS {
                return false;
            }
            it.pinned = !it.pinned;
        }
        self.trim();
        self.save();
        true
    }

    pub fn remove(&mut self, id: u64) {
        if let Some(pos) = self.items.iter().position(|i| i.id == id) {
            let it = self.items.remove(pos);
            if it.kind == Kind::Image {
                let _ = std::fs::remove_file(self.dir.join(it.image_file));
            }
        }
        self.save();
    }

    pub fn clear_unpinned(&mut self) {
        let dir = self.dir.clone();
        self.items.retain(|i| {
            if !i.pinned && i.kind == Kind::Image {
                let _ = std::fs::remove_file(dir.join(&i.image_file));
            }
            i.pinned
        });
        self.save();
    }

    /// Put an item back on the clipboard.
    pub fn copy(&self, it: &ClipItem) {
        match it.kind {
            Kind::Text => mac::pb_write_text(&it.text),
            Kind::Image => {
                if let Ok(b) = std::fs::read(self.image_path(it)) {
                    mac::pb_write_png(&b)
                }
            }
        }
    }
}

fn sample_state(dir: PathBuf) -> ClipState {
    let now = chrono::Local::now().timestamp();
    let t = |id: u64, s: &str, src: &str, ago: i64, pinned: bool| ClipItem {
        id,
        kind: Kind::Text,
        text: s.into(),
        image_file: String::new(),
        width: 0,
        height: 0,
        hash: 0,
        source: src.into(),
        time: now - ago,
        pinned,
    };
    let mut items = vec![
        t(1, "1 Example Street, Springfield", "Notes", 86000, true),
        t(2, "Order #48213 · tracking 1Z999AA10123456784", "Safari", 172000, true),
        t(3, "Thanks for the update — I'll review the deck tonight.", "Outlook", 30, false),
        t(4, "https://teams.microsoft.com/l/meetup-join/sample", "Microsoft Teams", 300, false),
        t(5, "SELECT name, total FROM orders WHERE total > 100;", "Terminal", 900, false),
        t(6, "Q3 budget: €48,200 (approved)", "Excel", 3600, false),
        t(7, "Riunione spostata a giovedì alle 15:00", "Mail", 7200, false),
    ];
    // A generated picture so the image row has something to show.
    let file = "img-sample.png".to_string();
    let img = image::RgbaImage::from_fn(160, 96, |x, y| {
        let r = (40 + x) as u8;
        let g = (80 + y) as u8;
        image::Rgba([r, g, 200, 255])
    });
    let mut buf = Vec::new();
    let _ = image::DynamicImage::ImageRgba8(img).write_to(&mut std::io::Cursor::new(&mut buf), image::ImageFormat::Png);
    let _ = std::fs::write(dir.join(&file), &buf);
    items.insert(3, ClipItem { id: 8, kind: Kind::Image, text: String::new(), image_file: file, width: 1280, height: 768, hash: 1, source: "Screenshot".into(), time: now - 120, pinned: false });
    ClipState { items, next_id: 9, dir, sample: true }
}

pub fn start(ctx: egui::Context, dir: PathBuf, screenshot: bool) -> Arc<Mutex<ClipState>> {
    let cdir = dir.join("clipboard");
    let _ = std::fs::create_dir_all(&cdir);
    if screenshot {
        return Arc::new(Mutex::new(sample_state(cdir)));
    }
    let mut st: ClipState = std::fs::read_to_string(cdir.join("history.json"))
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default();
    st.dir = cdir;
    let state = Arc::new(Mutex::new(st));
    let s2 = state.clone();
    std::thread::spawn(move || {
        let mut last = mac::pb_change_count();
        loop {
            std::thread::sleep(std::time::Duration::from_millis(500));
            let c = mac::pb_change_count();
            if c == last {
                continue;
            }
            last = c;
            if !ENABLED.load(std::sync::atomic::Ordering::Relaxed) {
                continue;
            }
            let source = mac::frontmost_app().unwrap_or_default();
            let paste = mac::pb_read();
            let mut s = s2.lock().unwrap();
            match paste {
                mac::Paste::Text(t) if !t.trim().is_empty() => s.add_text(t, source),
                mac::Paste::Image(png) => s.add_image(png, source),
                _ => continue,
            }
            s.save();
            drop(s);
            ctx.request_repaint();
        }
    });
    state
}
