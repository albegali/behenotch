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

/// How often the pasteboard's change count is checked (tests check faster).
const POLL: std::time::Duration = std::time::Duration::from_millis(if cfg!(test) { 5 } else { 500 });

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
            std::thread::sleep(POLL);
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mac::fake;

    fn dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("bn-clip-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn state(name: &str) -> ClipState {
        ClipState { dir: dir(name), ..Default::default() }
    }

    fn png(w: u32, h: u32, shade: u8) -> Vec<u8> {
        let img = image::RgbaImage::from_pixel(w, h, image::Rgba([shade, 0, 0, 255]));
        let mut buf = Vec::new();
        image::DynamicImage::ImageRgba8(img).write_to(&mut std::io::Cursor::new(&mut buf), image::ImageFormat::Png).unwrap();
        buf
    }

    #[test]
    fn text_is_deduplicated_and_moved_to_the_top() {
        let mut s = state("text");
        s.add_text("one".into(), "Notes".into());
        s.add_text("two".into(), "Mail".into());
        s.add_text("one".into(), "Safari".into());
        let texts: Vec<&str> = s.items.iter().map(|i| i.text.as_str()).collect();
        assert_eq!(texts, vec!["one", "two"]);
        assert_eq!(s.items[0].source, "Notes", "the first copy keeps its source");
        assert_eq!(s.next_id, 2);
    }

    #[test]
    fn history_keeps_50_plus_pins_and_deletes_old_pictures() {
        let mut s = state("trim");
        s.add_image(png(4, 3, 1), "Preview".into());
        let first = s.items[0].clone();
        assert_eq!((first.kind, first.width, first.height), (Kind::Image, 4, 3));
        assert!(s.image_path(&first).exists());
        s.add_image(png(4, 3, 1), "Preview".into());
        assert_eq!(s.items.len(), 1, "the same picture isn't added twice");
        s.add_text("pinned".into(), String::new());
        let pinned_id = s.items[0].id;
        assert!(s.toggle_pin(pinned_id));
        for i in 0..HISTORY {
            s.add_text(format!("t{i}"), String::new());
        }
        assert_eq!(s.items.iter().filter(|i| !i.pinned).count(), HISTORY);
        assert!(s.items.iter().any(|i| i.id == pinned_id), "pins survive");
        assert!(!s.items.iter().any(|i| i.id == first.id));
        assert!(!s.image_path(&first).exists(), "a picture pushed out is deleted");
        // A picture that can't be decoded still gets an entry, with no size.
        s.add_image(b"not a png".to_vec(), String::new());
        assert_eq!((s.items[0].width, s.items[0].height), (0, 0));
    }

    #[test]
    fn a_picture_that_cannot_be_written_is_skipped() {
        let mut s = ClipState { dir: std::env::temp_dir().join("bn-clip-missing-folder/nope"), ..Default::default() };
        s.add_image(png(2, 2, 9), String::new());
        assert!(s.items.is_empty());
    }

    #[test]
    fn pins_are_limited_to_five() {
        let mut s = state("pins");
        for i in 0..7 {
            s.add_text(format!("x{i}"), String::new());
        }
        let ids: Vec<u64> = s.items.iter().map(|i| i.id).collect();
        for id in &ids[..MAX_PINS] {
            assert!(s.toggle_pin(*id));
        }
        assert_eq!(s.pinned_count(), MAX_PINS);
        assert!(!s.toggle_pin(ids[5]), "a sixth pin is refused");
        assert!(s.toggle_pin(ids[0]), "unpinning is always allowed");
        assert_eq!(s.pinned_count(), MAX_PINS - 1);
        assert!(s.toggle_pin(9999), "an unknown id changes nothing");
        // The list was saved.
        let saved: ClipState = serde_json::from_str(&std::fs::read_to_string(s.dir.join("history.json")).unwrap()).unwrap();
        assert_eq!(saved.items.iter().filter(|i| i.pinned).count(), MAX_PINS - 1);
    }

    #[test]
    fn remove_clear_and_copy() {
        let _g = fake::serial();
        fake::reset();
        let mut s = state("remove");
        s.add_image(png(3, 3, 7), String::new());
        let img = s.items[0].clone();
        s.add_text("keep me".into(), String::new());
        let keep = s.items[0].id;
        s.toggle_pin(keep);
        s.add_text("drop me".into(), String::new());
        s.copy(&s.items[0].clone());
        assert_eq!(fake::state().clipboard_text.as_deref(), Some("drop me"));
        s.copy(&img);
        assert_eq!(fake::state().clipboard_png.as_ref().map(|b| b.len()), Some(std::fs::read(s.image_path(&img)).unwrap().len()));
        s.add_image(png(5, 5, 200), String::new());
        let img2 = s.items[0].clone();
        s.remove(img2.id);
        assert!(!s.image_path(&img2).exists());
        s.remove(424242);
        s.clear_unpinned();
        assert_eq!(s.items.len(), 1);
        assert_eq!(s.items[0].id, keep);
        assert!(!s.image_path(&img).exists());
        // Copying a picture whose file is gone does nothing.
        fake::state().clipboard_png = None;
        s.copy(&img);
        assert!(fake::state().clipboard_png.is_none());
    }

    #[test]
    fn sample_history_is_never_saved() {
        let d = dir("sample");
        let s = sample_state(d.clone());
        assert!(s.sample && s.pinned_count() == 2 && s.items.len() == 8);
        assert!(s.image_path(&s.items[3]).exists());
        s.save();
        assert!(!d.join("history.json").exists());
    }

    #[test]
    fn watches_the_pasteboard() {
        let _g = fake::serial();
        fake::reset();
        let base = dir("watch");
        // An earlier history is loaded.
        std::fs::create_dir_all(base.join("clipboard")).unwrap();
        std::fs::write(base.join("clipboard/history.json"), r#"{"items":[{"id":0,"kind":"Text","text":"old","time":1}],"next_id":1}"#).unwrap();
        let shot = start(egui::Context::default(), base.clone(), true);
        assert!(shot.lock().unwrap().sample);
        let st = start(egui::Context::default(), base.clone(), false);
        assert_eq!(st.lock().unwrap().items.len(), 1);
        // Let the watcher read the starting change count first.
        std::thread::sleep(std::time::Duration::from_millis(50));
        let wait = |f: &dyn Fn(&ClipState) -> bool| {
            let t = std::time::Instant::now();
            while t.elapsed() < std::time::Duration::from_secs(5) {
                if f(&st.lock().unwrap()) {
                    return true;
                }
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            false
        };
        {
            let mut f = fake::state();
            f.frontmost = Some("Notes".into());
            f.pastes.push_back(crate::mac::Paste::Text("hello".into()));
            f.pb_count = 1;
        }
        assert!(wait(&|s| s.items.first().map(|i| i.text == "hello" && i.source == "Notes").unwrap_or(false)));
        {
            let mut f = fake::state();
            f.pastes.push_back(crate::mac::Paste::Image(png(2, 2, 3)));
            f.pb_count = 2;
        }
        assert!(wait(&|s| s.items.first().map(|i| i.kind == Kind::Image).unwrap_or(false)));
        // Password managers, blank text and empty reads are skipped.
        {
            let mut f = fake::state();
            f.pastes.push_back(crate::mac::Paste::Concealed);
            f.pb_count = 3;
        }
        assert!(wait(&|_| fake::state().pastes.is_empty()));
        {
            let mut f = fake::state();
            f.pastes.push_back(crate::mac::Paste::Text("   ".into()));
            f.pb_count = 4;
        }
        assert!(wait(&|_| fake::state().pastes.is_empty()));
        // Off in Settings: new copies are ignored.
        ENABLED.store(false, std::sync::atomic::Ordering::Relaxed);
        {
            let mut f = fake::state();
            f.pastes.push_back(crate::mac::Paste::Text("secret".into()));
            f.pb_count = 5;
        }
        std::thread::sleep(std::time::Duration::from_millis(60));
        ENABLED.store(true, std::sync::atomic::Ordering::Relaxed);
        let s = st.lock().unwrap();
        assert_eq!(s.items.len(), 3, "hello, the picture and the old item");
        assert!(!s.items.iter().any(|i| i.kind == Kind::Text && (i.text == "secret" || i.text.trim().is_empty())));
        assert!(base.join("clipboard/history.json").exists());
        drop(s);
        fake::reset();
    }
}
