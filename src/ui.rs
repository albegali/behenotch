//! BeheNotch: a warm, dark, slightly see-through panel that grows out of the MacBook notch
//! after the pointer rests on it for half a second. Icon tab bar, rounded cards, gold accents.

use crate::bundle;
use crate::calendar::{self, Access, CalEvent, CalendarState};
use crate::media::{self, Media};
use crate::shots::{self, Shots};
use crate::todo::{self, TodoState};
use crate::weather::{self, Weather};
use crate::clipboard::{self, ClipItem, ClipState, Kind};
use crate::feed::{self, FeedState, Notif};
use crate::mac;
use crate::transcribe;
use crate::store::{self, Settings, Tab};
use chrono::{Local, TimeZone};
use egui::{
    epaint::RectShape, pos2, vec2, Align, Align2, Color32, CornerRadius, FontId, Layout, Painter, Pos2, Rect, RichText,
    Sense, Shape, Stroke, StrokeKind, TextureHandle, UiBuilder,
};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub const WIN_W: f32 = 720.0;
pub const WIN_H: f32 = 460.0;
pub const SHOT_W: f32 = 900.0;
pub const SHOT_H: f32 = 470.0;
const PANEL_W: f32 = 660.0;
const PANEL_H: f32 = 410.0;
const LEAVE_GRACE: Duration = Duration::from_millis(350);
const ANIM: f32 = 0.28;
const POLL: Duration = Duration::from_millis(80);

// Palette: warm near-black glass, cream text, soft gold.
const CREAM: Color32 = Color32::from_rgb(238, 230, 219);
const DIM: Color32 = Color32::from_rgb(164, 152, 140);
const FAINT: Color32 = Color32::from_rgb(112, 103, 95);
const RED: Color32 = Color32::from_rgb(214, 68, 58);

mod live;
mod panels;
#[cfg(test)]
mod tests;

static ACCENT: AtomicUsize = AtomicUsize::new(0);
static TINT: AtomicUsize = AtomicUsize::new(0);

/// (name, accent, deep, text on accent)
pub type Accent = (&'static str, [u8; 3], [u8; 3], [u8; 3]);
/// Accent colours.
pub const ACCENTS: [Accent; 6] = [
    ("Gold", [205, 168, 122], [112, 88, 62], [42, 32, 22]),
    ("Crimson", [206, 86, 72], [116, 44, 38], [255, 240, 232]),
    ("Rose", [222, 150, 160], [114, 66, 74], [46, 22, 28]),
    ("Sage", [156, 188, 144], [70, 96, 66], [22, 36, 22]),
    ("Ocean", [124, 172, 222], [52, 84, 122], [14, 28, 44]),
    ("Silver", [204, 204, 210], [86, 86, 96], [28, 28, 32]),
];
/// Panel tints: (name, panel colour, card colour)
pub const TINTS: [(&str, [u8; 3], [u8; 3]); 4] = [
    ("Warm", [16, 13, 11], [58, 49, 42]),
    ("Neutral", [14, 14, 16], [52, 52, 58]),
    ("Deep red", [26, 10, 10], [70, 38, 36]),
    ("Midnight", [10, 12, 22], [40, 46, 66]),
];

fn accent() -> (Color32, Color32, Color32) {
    let a = ACCENTS[ACCENT.load(Ordering::Relaxed).min(ACCENTS.len() - 1)];
    (rgb(a.1), rgb(a.2), rgb(a.3))
}
fn gold() -> Color32 {
    accent().0
}
fn gold_deep() -> Color32 {
    accent().1
}
fn ink() -> Color32 {
    accent().2
}
fn panel_rgb() -> [u8; 3] {
    TINTS[TINT.load(Ordering::Relaxed).min(TINTS.len() - 1)].1
}
fn card_fill() -> Color32 {
    let c = TINTS[TINT.load(Ordering::Relaxed).min(TINTS.len() - 1)].2;
    Color32::from_rgba_unmultiplied(c[0], c[1], c[2], 120)
}
fn card_line() -> Color32 {
    Color32::from_rgba_unmultiplied(255, 236, 214, 22)
}
fn sep_line() -> Color32 {
    Color32::from_rgba_unmultiplied(255, 236, 214, 16)
}
fn hover_fill() -> Color32 {
    Color32::from_rgba_unmultiplied(255, 236, 214, 14)
}

fn rgb(c: [u8; 3]) -> Color32 {
    Color32::from_rgb(c[0], c[1], c[2])
}

fn ago(t: i64) -> String {
    let d = Local::now().timestamp() - t;
    if d < 60 {
        "now".into()
    } else if d < 3600 {
        format!("{}m", d / 60)
    } else if d < 86400 {
        format!("{}h", d / 3600)
    } else {
        format!("{}d", d / 86400)
    }
}

fn hm(t: i64) -> String {
    Local.timestamp_opt(t, 0).single().map(|d| d.format("%H:%M").to_string()).unwrap_or_default()
}

// ---------------------------------------------------------------------- drawn icons

#[derive(Clone, Copy, PartialEq)]
enum Icon {
    Grid,
    Calendar,
    Bell,
    Wave,
    Clipboard,
    Gear,
    Music,
    Check,
    Cloud,
    Picture,
}

fn draw_icon(p: &Painter, icon: Icon, c: Pos2, color: Color32) {
    let s = Stroke::new(1.6, color);
    match icon {
        Icon::Grid => {
            for (dx, dy) in [(-4.5, -4.5), (4.5, -4.5), (-4.5, 4.5), (4.5, 4.5)] {
                p.rect_stroke(Rect::from_center_size(c + vec2(dx, dy), vec2(6.5, 6.5)), CornerRadius::same(2), s, StrokeKind::Middle);
            }
        }
        Icon::Calendar => {
            let r = Rect::from_center_size(c + vec2(0.0, 1.0), vec2(17.0, 15.0));
            p.rect_stroke(r, CornerRadius::same(3), s, StrokeKind::Middle);
            p.line_segment([pos2(r.left(), r.top() + 4.5), pos2(r.right(), r.top() + 4.5)], s);
            for dx in [-4.0, 4.0] {
                p.line_segment([pos2(c.x + dx, r.top() - 2.5), pos2(c.x + dx, r.top() + 1.5)], s);
            }
            p.circle_filled(pos2(c.x - 3.5, c.y + 4.0), 1.2, color);
            p.circle_filled(pos2(c.x + 0.5, c.y + 4.0), 1.2, color);
        }
        Icon::Bell => {
            let mut pts = Vec::new();
            pts.push(c + vec2(-7.5, 5.0));
            pts.push(c + vec2(-5.5, 3.0));
            for i in 0..=12 {
                let a = std::f32::consts::PI * (1.0 + i as f32 / 12.0);
                pts.push(c + vec2(5.5 * a.cos(), -1.5 + 6.0 * a.sin()));
            }
            pts.push(c + vec2(5.5, 3.0));
            pts.push(c + vec2(7.5, 5.0));
            pts.push(c + vec2(-7.5, 5.0));
            p.add(Shape::line(pts, s));
            p.line_segment([c + vec2(-2.0, 7.5), c + vec2(2.0, 7.5)], s);
        }
        Icon::Wave => {
            for (i, h) in [4.0, 9.0, 15.0, 9.0, 12.0, 5.0].iter().enumerate() {
                let x = c.x - 8.0 + i as f32 * 3.2;
                p.line_segment([pos2(x, c.y - h / 2.0), pos2(x, c.y + h / 2.0)], s);
            }
        }
        Icon::Music => {
            p.circle_stroke(c + vec2(-4.5, 5.0), 2.6, s);
            p.circle_stroke(c + vec2(5.0, 3.5), 2.6, s);
            p.line_segment([c + vec2(-1.9, 5.0), c + vec2(-1.9, -6.5)], s);
            p.line_segment([c + vec2(7.6, 3.5), c + vec2(7.6, -8.0)], s);
            p.line_segment([c + vec2(-1.9, -6.5), c + vec2(7.6, -8.0)], Stroke::new(2.2, color));
        }
        Icon::Check => {
            let r = Rect::from_center_size(c, vec2(16.0, 16.0));
            p.rect_stroke(r, CornerRadius::same(3), s, StrokeKind::Middle);
            p.add(Shape::line(vec![c + vec2(-4.0, 0.0), c + vec2(-1.0, 3.5), c + vec2(4.5, -3.5)], s));
        }
        Icon::Cloud => {
            p.add(Shape::line(cloud_outline(c + vec2(0.0, 1.0), 1.0), s));
        }
        Icon::Picture => {
            let r = Rect::from_center_size(c, vec2(18.0, 15.0));
            p.rect_stroke(r, CornerRadius::same(3), s, StrokeKind::Middle);
            p.circle_stroke(c + vec2(3.5, -2.5), 1.8, s);
            p.add(Shape::line(vec![pos2(r.left() + 2.0, r.bottom() - 2.0), c + vec2(-3.0, -0.5), c + vec2(1.0, 3.5), c + vec2(3.5, 1.5), pos2(r.right() - 2.0, r.bottom() - 2.0)], s));
        }
        Icon::Gear => {
            for i in 0..8 {
                let a = i as f32 * std::f32::consts::PI / 4.0;
                let d = vec2(a.cos(), a.sin());
                p.line_segment([c + d * 6.5, c + d * 9.0], Stroke::new(2.4, color));
            }
            p.circle_stroke(c, 6.5, s);
            p.circle_stroke(c, 2.6, s);
        }
        Icon::Clipboard => {
            let r = Rect::from_center_size(c + vec2(0.0, 1.0), vec2(13.0, 16.0));
            p.rect_stroke(r, CornerRadius::same(3), s, StrokeKind::Middle);
            p.rect_stroke(Rect::from_center_size(pos2(c.x, r.top()), vec2(6.0, 3.5)), CornerRadius::same(1), s, StrokeKind::Middle);
            for dy in [2.0, 5.0] {
                p.line_segment([pos2(c.x - 3.5, c.y + dy - 1.0), pos2(c.x + 3.5, c.y + dy - 1.0)], Stroke::new(1.2, color));
            }
        }
    }
}

/// Outline of a small cloud (three bumps on a flat base), scale 1 ≈ 20 px wide.
fn cloud_outline(c: Pos2, k: f32) -> Vec<Pos2> {
    let circles = [(vec2(-4.5, 1.0), 4.2), (vec2(0.5, -2.5), 5.2), (vec2(5.5, 1.0), 4.0)];
    let base = 5.0 * k;
    let mut pts = Vec::new();
    for i in 0..=48 {
        let a = std::f32::consts::PI * (1.0 + i as f32 / 48.0);
        let d = vec2(a.cos(), a.sin());
        let mut t: f32 = 0.0;
        for (o, r) in circles {
            let o = o * k;
            let r = r * k;
            let b = d.dot(o);
            let disc = b * b - (o.length_sq() - r * r);
            if disc >= 0.0 {
                t = t.max(b + disc.sqrt());
            }
        }
        let q = c + d * t;
        pts.push(pos2(q.x, q.y.min(c.y + base)));
    }
    let first = pts[0];
    let last = *pts.last().unwrap();
    pts.push(pos2(last.x, c.y + base));
    pts.push(pos2(first.x, c.y + base));
    pts.push(first);
    pts
}

fn chevron(p: &Painter, c: Pos2, down: bool, color: Color32) {
    let s = Stroke::new(1.6, color);
    let pts = if down {
        vec![c + vec2(-4.0, -2.0), c + vec2(0.0, 2.0), c + vec2(4.0, -2.0)]
    } else {
        vec![c + vec2(-2.0, -4.0), c + vec2(2.0, 0.0), c + vec2(-2.0, 4.0)]
    };
    p.add(Shape::line(pts, s));
}

fn pin_icon(p: &Painter, c: Pos2, on: bool) {
    let color = if on { gold() } else { FAINT };
    let head = Rect::from_center_size(c + vec2(0.0, -2.5), vec2(8.0, 6.0));
    if on {
        p.rect_filled(head, CornerRadius::same(2), color);
    } else {
        p.rect_stroke(head, CornerRadius::same(2), Stroke::new(1.3, color), StrokeKind::Middle);
    }
    p.line_segment([c + vec2(-5.5, 1.0), c + vec2(5.5, 1.0)], Stroke::new(1.4, color));
    p.line_segment([c + vec2(0.0, 1.0), c + vec2(0.0, 7.0)], Stroke::new(1.4, color));
}

fn badge(p: &Painter, center: Pos2, n: usize) {
    let txt = if n > 99 { "99+".to_string() } else { n.to_string() };
    let w = (11.0 + 7.0 * txt.len() as f32).max(22.0);
    let r = Rect::from_center_size(center, vec2(w, 22.0));
    p.rect_filled(r, CornerRadius::same(11), RED);
    p.text(r.center(), Align2::CENTER_CENTER, txt, FontId::proportional(12.5), Color32::WHITE);
}

/// A rounded card behind whatever `add` draws; returns its rect.
fn card<R>(ui: &mut egui::Ui, pad: f32, add: impl FnOnce(&mut egui::Ui) -> R) -> (R, Rect) {
    let bg = ui.painter().add(Shape::Noop);
    let start = ui.cursor().min;
    let w = ui.available_width();
    let inner = Rect::from_min_size(start + vec2(pad, pad), vec2(w - 2.0 * pad, ui.available_height().max(40.0)));
    let mut child = ui.new_child(UiBuilder::new().max_rect(inner).layout(Layout::top_down(Align::Min)));
    let r = add(&mut child);
    let used = child.min_rect();
    let rect = Rect::from_min_max(start, pos2(start.x + w, used.bottom() + pad));
    ui.painter().set(bg, RectShape::new(rect, CornerRadius::same(16), card_fill(), Stroke::new(1.0, card_line()), StrokeKind::Inside));
    ui.advance_cursor_after_rect(rect);
    (r, rect)
}

/// Gold pill segmented control (like "My Day | Important | Planned").
fn segmented(ui: &mut egui::Ui, id: &str, width: f32, options: &[String], selected: usize) -> Option<usize> {
    let (rect, _) = ui.allocate_exact_size(vec2(width, 34.0), Sense::hover());
    ui.painter().rect_filled(rect, CornerRadius::same(12), Color32::from_rgba_unmultiplied(20, 16, 13, 150));
    let n = options.len().max(1) as f32;
    let w = rect.width() / n;
    let mut out = None;
    for (i, o) in options.iter().enumerate() {
        let r = Rect::from_min_size(pos2(rect.left() + w * i as f32, rect.top()), vec2(w, rect.height())).shrink(3.0);
        let resp = ui.interact(r, ui.scope_id().with((id, i)), Sense::click());
        let p = ui.painter();
        if i == selected {
            p.rect_filled(r, CornerRadius::same(10), gold());
            p.line_segment([pos2(r.left() + 8.0, r.top() + 1.0), pos2(r.right() - 8.0, r.top() + 1.0)], Stroke::new(1.0, Color32::from_rgba_unmultiplied(255, 240, 215, 120)));
            p.text(r.center(), Align2::CENTER_CENTER, o, FontId::proportional(13.5), ink());
        } else {
            if resp.hovered() {
                p.rect_filled(r, CornerRadius::same(10), hover_fill());
            }
            p.text(r.center(), Align2::CENTER_CENTER, o, FontId::proportional(13.5), CREAM);
            if i + 1 < options.len() && i + 1 != selected {
                p.line_segment([pos2(r.right() + 3.0, r.top() + 8.0), pos2(r.right() + 3.0, r.bottom() - 8.0)], Stroke::new(1.0, sep_line()));
            }
        }
        if resp.clicked() {
            out = Some(i);
        }
    }
    out
}

fn gold_button(ui: &mut egui::Ui, text: &str, min_w: f32) -> egui::Response {
    ui.add(
        egui::Button::new(RichText::new(text).size(12.5).color(ink()))
            .fill(gold())
            .stroke(Stroke::NONE)
            .corner_radius(CornerRadius::same(9))
            .min_size(vec2(min_w, 26.0)),
    )
}

fn quiet_button(ui: &mut egui::Ui, text: &str) -> egui::Response {
    ui.add(
        egui::Button::new(RichText::new(text).size(12.0).color(CREAM))
            .fill(Color32::from_rgba_unmultiplied(255, 236, 214, 18))
            .stroke(Stroke::new(1.0, card_line()))
            .corner_radius(CornerRadius::same(8))
            .min_size(vec2(0.0, 24.0)),
    )
}

fn link(ui: &mut egui::Ui, text: &str, color: Color32) -> egui::Response {
    ui.add(egui::Label::new(RichText::new(text).size(12.0).color(color)).sense(Sense::click()).selectable(false))
}

fn row_sep(ui: &egui::Ui, rect: Rect, indent: f32) {
    ui.painter().line_segment([pos2(rect.left() + indent, rect.bottom()), pos2(rect.right(), rect.bottom())], Stroke::new(1.0, sep_line()));
}

struct Toast {
    text: String,
    until: Instant,
}

pub struct NotchApp {
    screenshot: Option<PathBuf>,
    frames: u32,
    shot_requested: bool,
    dir: PathBuf,
    settings: Settings,
    settings_dirty: Option<Instant>,
    cal: Arc<Mutex<CalendarState>>,
    feed: Arc<Mutex<FeedState>>,
    clip: Arc<Mutex<ClipState>>,
    geometry: Option<mac::Geometry>,
    attached: bool,
    ignoring: Option<bool>,
    expanded: bool,
    hover_since: Option<Instant>,
    left_since: Option<Instant>,
    icons: HashMap<String, Option<TextureHandle>>,
    thumbs: HashMap<String, Option<TextureHandle>>,
    logo: Option<TextureHandle>,
    search: String,
    cal_day: usize,
    clip_view: usize,
    toast: Option<Toast>,
    install_error: Option<String>,
    /// Opened from the menu bar: stay open until the pointer has visited the panel.
    menu_hold: bool,
    login_item: Option<bool>,
    todo: Arc<Mutex<TodoState>>,
    todo_tx: std::sync::mpsc::Sender<todo::Cmd>,
    todo_view: usize,
    todo_new: String,
    weather: Weather,
    media: Media,
    shots: Shots,
    art_tex: Option<(String, TextureHandle)>,
    shot_tex: HashMap<PathBuf, TextureHandle>,
    settings_page: usize,
    wk_key_input: String,
    wk_key_saved: Option<bool>,
    reminded: std::collections::HashSet<String>,
    last_reminder_check: Option<Instant>,
    prod_check: Option<Instant>,
    other_copy: bool,
    promote_confirm: Option<Instant>,
    // Live transcription
    tr: transcribe::service::Service,
    tr_detector: transcribe::detect::Detector,
    tr_last_meeting: Option<transcribe::detect::Meeting>,
    tr_prompt: Option<transcribe::detect::Meeting>,
    tr_suppressed: Option<String>,
    tr_grace_until: Option<Instant>,
    tr_error: Option<String>,
    tr_budget_override: bool,
    tr_show_tip: bool,
    tr_countdown_shown: bool,
    /// (speaker label, name being typed, start of the turn whose chip was clicked).
    tr_renaming: Option<(String, String, i64)>,
    tr_jump_live: bool,
    tr_key_input: String,
    tr_key_saved: Option<bool>,
    tr_hotkey_applied: Option<u8>,
    tr_inputs: Vec<crate::mac::InputDevice>,
    tr_inputs_at: Option<Instant>,
    /// Microsoft To Do registration as saved in the Keychain, and what's being typed.
    todo_saved: (String, String),
    todo_id_input: String,
    todo_tenant_input: String,
}

impl NotchApp {
    pub fn new(cc: &eframe::CreationContext<'_>, screenshot: Option<PathBuf>, tab: Option<Tab>) -> Self {
        let ctx = cc.egui_ctx.clone();
        let shot = screenshot.is_some();
        setup_style(&ctx);
        let dir = store::data_dir(shot);
        let mut settings = if shot { Settings::default() } else { store::load_settings(&dir) };
        if let Some(t) = tab {
            settings.tab = t;
        }
        if shot {
            settings.open_apps = vec!["com.microsoft.teams2".into()];
        } else {
            mac::set_accessory();
            // Menu-bar icon (Open, Settings…, Quit) using the BeheNotch picture.
            let img = bundle::app_icon_for(64, bundle::is_dev());
            let mut png = Vec::new();
            if image::DynamicImage::ImageRgba8(img).write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png).is_ok() {
                mac::status_item_install(&png, bundle::name(), bundle::is_dev());
            }
        }
        ACCENT.store(settings.accent, Ordering::Relaxed);
        clipboard::ENABLED.store(settings.clipboard_enabled, Ordering::Relaxed);
        TINT.store(settings.tint, Ordering::Relaxed);
        if !shot && bundle::is_bundled() {
            mac::notify_setup();
        }
        // Microsoft To Do app registration: Keychain only (older settings files are migrated).
        let mut moved_todo = false;
        if !shot && !settings.todo_client_id.trim().is_empty() && todo::save_config(&settings.todo_client_id, &settings.todo_tenant) {
            settings.todo_client_id.clear();
            settings.todo_tenant.clear();
            moved_todo = true;
        }
        let (todo_id, todo_tenant) = if shot { (String::new(), "common".to_string()) } else { todo::saved_config() };
        let (todo_state, todo_tx) = todo::start(ctx.clone(), shot, todo_id.clone(), todo_tenant.clone());
        let settings_snapshot = settings.clone();
        let transcription = transcribe::service::start(ctx.clone(), dir.clone());
        if shot {
            let mut sh = transcription.shared.lock().unwrap();
            sh.transcript = live::sample_transcript();
            sh.status = transcribe::service::Status::Live;
            sh.capturing = (true, true);
            sh.mic_level = 0.55;
            sh.sys_level = 0.35;
            sh.echo_cancelling = true;
            sh.started = Some(Instant::now() - Duration::from_secs(37));
        } else {
            mac::power_watch();
        }
        let dir_snapshot = dir.clone();
        let logo = {
            let img = bundle::app_icon_for(96, bundle::is_dev() && !shot);
            let ci = egui::ColorImage::from_rgba_unmultiplied([img.width() as usize, img.height() as usize], img.as_raw());
            Some(ctx.load_texture("behenotch-logo", ci, egui::TextureOptions::LINEAR))
        };
        if moved_todo {
            store::save_settings(&dir, &settings);
        }
        NotchApp {
            cal: calendar::start(ctx.clone(), shot),
            feed: feed::start(ctx.clone(), shot),
            clip: clipboard::start(ctx.clone(), dir.clone(), shot),
            screenshot,
            frames: 0,
            shot_requested: false,
            dir,
            settings,
            settings_dirty: None,
            geometry: None,
            attached: false,
            ignoring: None,
            expanded: shot,
            hover_since: None,
            left_since: None,
            icons: HashMap::new(),
            thumbs: HashMap::new(),
            logo,
            search: String::new(),
            cal_day: 0,
            clip_view: 0,
            toast: None,
            install_error: None,
            menu_hold: false,
            login_item: if shot { Some(false) } else { mac::login_item() },
            todo: todo_state,
            todo_tx,
            todo_view: 0,
            todo_new: String::new(),
            weather: weather::start(ctx.clone(), shot, weather_config(&settings_snapshot)),
            media: media::start(ctx.clone(), shot, settings_snapshot.media_enabled),
            shots: shots::start(ctx.clone(), shot, &dir_snapshot, settings_snapshot.shots_folder.clone()),
            art_tex: None,
            shot_tex: HashMap::new(),
            settings_page: std::env::var("BEHENOTCH_SETTINGS_PAGE").ok().and_then(|v| v.parse().ok()).unwrap_or(0),
            wk_key_input: String::new(),
            wk_key_saved: None,
            reminded: std::collections::HashSet::new(),
            last_reminder_check: None,
            prod_check: None,
            other_copy: false,
            promote_confirm: None,
            tr: transcription,
            tr_detector: transcribe::detect::start(!shot && settings_snapshot.tr_detect, &settings_snapshot.tr_apps),
            tr_last_meeting: None,
            tr_prompt: None,
            tr_suppressed: None,
            tr_grace_until: None,
            tr_error: None,
            tr_budget_override: false,
            tr_show_tip: false,
            tr_countdown_shown: false,
            tr_renaming: None,
            tr_jump_live: false,
            tr_key_input: String::new(),
            tr_key_saved: None,
            tr_hotkey_applied: if shot { Some(settings_snapshot.tr_hotkey) } else { None },
            tr_inputs: Vec::new(),
            tr_inputs_at: None,
            todo_tenant_input: todo_tenant.clone(),
            todo_saved: (todo_id, todo_tenant),
            todo_id_input: String::new(),
        }
    }

    fn mark_dirty(&mut self) {
        if self.settings_dirty.is_none() {
            self.settings_dirty = Some(Instant::now());
        }
    }

    fn toast(&mut self, t: impl Into<String>) {
        self.toast = Some(Toast { text: t.into(), until: Instant::now() + Duration::from_millis(1800) });
    }

    fn ns_view(frame: &eframe::Frame) -> Option<*mut std::ffi::c_void> {
        use raw_window_handle::{HasWindowHandle, RawWindowHandle};
        let h = frame.window_handle().ok()?;
        match h.as_raw() {
            RawWindowHandle::AppKit(a) => Some(a.ns_view.as_ptr()),
            _ => None,
        }
    }

    fn notch_size(&self) -> (f32, f32) {
        match self.geometry {
            Some(g) if self.screenshot.is_none() => (g.notch_w, g.notch_h),
            _ => (185.0, 32.0),
        }
    }

    /// Follow the pointer (the window ignores clicks while collapsed, so it's polled).
    fn track_pointer(&mut self, ctx: &egui::Context, panel: Rect, notch: Rect) {
        let Some(g) = self.geometry else { return };
        let (mx, my) = mac::mouse_location();
        let win_x = g.screen_x + (g.screen_w - WIN_W as f64) * 0.5;
        let win_top = g.screen_y + g.screen_h;
        let p = pos2((mx - win_x) as f32, (win_top - my) as f32);
        if !self.expanded {
            let zone = Rect::from_min_max(pos2(notch.left() - 6.0, -10.0), pos2(notch.right() + 6.0, notch.bottom() + 4.0));
            // With both copies running, the Applications copy opens on a plain hover and
            // the DEV copy opens when ⌥ is held.
            if self.prod_check.map(|t| t.elapsed() > Duration::from_secs(3)).unwrap_or(true) {
                self.prod_check = Some(Instant::now());
                self.other_copy = if bundle::is_dev() { bundle::prod_running() } else { false };
            }
            let option = mac::option_down();
            let mine = if bundle::is_dev() { !self.other_copy || option } else { !option };
            if zone.contains(p) && mine {
                let since = *self.hover_since.get_or_insert_with(Instant::now);
                if since.elapsed().as_secs_f32() >= self.settings.hover_delay.clamp(0.1, 3.0) {
                    self.expanded = true;
                    self.hover_since = None;
                    self.left_since = None;
                }
                ctx.request_repaint_after(Duration::from_millis(16));
            } else {
                self.hover_since = None;
            }
        } else {
            let keep = panel.expand(10.0).contains(p) || (p.y < 0.0 && panel.x_range().contains(p.x));
            if keep {
                self.left_since = None;
                self.menu_hold = false;
            } else if self.menu_hold {
                self.left_since = None;
            } else {
                let since = *self.left_since.get_or_insert_with(Instant::now);
                if since.elapsed() >= LEAVE_GRACE {
                    self.expanded = false;
                    self.left_since = None;
                }
            }
        }
    }

    fn unread(&self) -> Vec<Notif> {
        let f = self.feed.lock().unwrap();
        f.notifs.iter().filter(|n| !self.settings.read.contains(&n.key)).cloned().collect()
    }

    fn app_name(&self, bundle: &str) -> String {
        let f = self.feed.lock().unwrap();
        f.names
            .get(bundle)
            .cloned()
            .or_else(|| feed::KNOWN.iter().find(|k| k.0.eq_ignore_ascii_case(bundle)).map(|k| k.1.to_string()))
            .unwrap_or_else(|| bundle.rsplit('.').next().unwrap_or(bundle).to_string())
    }

    /// Apps to list: those with unread notifications (newest first), then Outlook and Teams.
    fn app_order(&self, unread: &[Notif]) -> Vec<(String, usize)> {
        let mut order: Vec<(String, usize)> = Vec::new();
        for n in unread {
            if let Some(e) = order.iter_mut().find(|(b, _)| b == &n.bundle) {
                e.1 += 1;
            } else {
                order.push((n.bundle.clone(), 1));
            }
        }
        let f = self.feed.lock().unwrap();
        for (b, _) in feed::KNOWN.iter().take(2) {
            let installed = f.icons.get(*b).map(|i| !i.is_empty()).unwrap_or(self.screenshot.is_some());
            if installed && !order.iter().any(|(o, _)| o.eq_ignore_ascii_case(b)) {
                order.push((b.to_string(), 0));
            }
        }
        order
    }

    fn icon(&mut self, ctx: &egui::Context, bundle: &str) -> Option<TextureHandle> {
        if let Some(t) = self.icons.get(bundle) {
            return t.clone();
        }
        let png = self.feed.lock().unwrap().icons.get(bundle).cloned()?;
        let tex = image::load_from_memory(&png).ok().map(|img| {
            let rgba = img.to_rgba8();
            let ci = egui::ColorImage::from_rgba_unmultiplied([rgba.width() as usize, rgba.height() as usize], rgba.as_raw());
            ctx.load_texture(format!("icon-{bundle}"), ci, egui::TextureOptions::LINEAR)
        });
        self.icons.insert(bundle.to_string(), tex.clone());
        tex
    }

    fn paint_app_icon(&mut self, ui: &egui::Ui, bundle: &str, name: &str, rect: Rect) {
        let ctx = ui.ctx().clone();
        if let Some(tex) = self.icon(&ctx, bundle) {
            ui.painter().image(tex.id(), rect, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE);
        } else {
            let b = bundle.to_lowercase();
            let col = if b.contains("teams") {
                Color32::from_rgb(0x62, 0x64, 0xA7)
            } else if b.contains("outlook") {
                Color32::from_rgb(0x0F, 0x6C, 0xBD)
            } else {
                gold_deep()
            };
            ui.painter().rect_filled(rect, CornerRadius::same(7), col);
            ui.painter().text(rect.center(), Align2::CENTER_CENTER, name.chars().next().unwrap_or('?').to_string(), FontId::proportional(14.0), Color32::WHITE);
        }
    }

    // ------------------------------------------------------------------ tab bar

    fn tab_bar(&mut self, ui: &mut egui::Ui, rect: Rect) {
        let unread = self.unread().len();
        let recording = self.tr.shared.lock().unwrap().active();
        let p = ui.painter().clone();
        p.rect_filled(rect, CornerRadius::same(16), card_fill());
        p.rect_stroke(rect, CornerRadius::same(16), Stroke::new(1.0, card_line()), StrokeKind::Inside);
        let tabs: Vec<(Tab, Icon)> = Tab::ALL
            .iter()
            .filter(|t| !self.settings.hidden_tabs.contains(t))
            .map(|t| {
                let icon = match t {
                    Tab::Overview => Icon::Grid,
                    Tab::Media => Icon::Music,
                    Tab::Todo => Icon::Check,
                    Tab::Weather => Icon::Cloud,
                    Tab::Screenshots => Icon::Picture,
                    Tab::Calendar => Icon::Calendar,
                    Tab::Notifications => Icon::Bell,
                    Tab::Transcribe => Icon::Wave,
                    Tab::Clipboard => Icon::Clipboard,
                    Tab::Settings => Icon::Gear,
                };
                (*t, icon)
            })
            .collect();
        let slot = rect.width() / tabs.len() as f32;
        for (i, (t, icon)) in tabs.iter().enumerate() {
            let c = pos2(rect.left() + slot * (i as f32 + 0.5), rect.center().y);
            let r = Rect::from_center_size(c, vec2((slot - 8.0).min(60.0), rect.height() - 10.0));
            let resp = ui.interact(r, ui.scope_id().with(("tab", i)), Sense::click()).on_hover_text(t.label());
            let selected = self.settings.tab == *t;
            if selected {
                p.rect_filled(r, CornerRadius::same(12), gold_deep());
                p.rect_stroke(r, CornerRadius::same(12), Stroke::new(1.0, Color32::from_rgba_unmultiplied(225, 190, 140, 110)), StrokeKind::Inside);
                p.line_segment([pos2(r.left() + 10.0, r.top() + 1.5), pos2(r.right() - 10.0, r.top() + 1.5)], Stroke::new(1.0, Color32::from_rgba_unmultiplied(255, 230, 190, 90)));
            } else if resp.hovered() {
                p.rect_filled(r, CornerRadius::same(12), hover_fill());
            }
            draw_icon(&p, *icon, c, if selected { CREAM } else { DIM });
            if *t == Tab::Notifications && unread > 0 {
                p.circle_filled(c + vec2(9.0, -8.0), 4.0, RED);
            }
            if *t == Tab::Transcribe && recording {
                p.circle_filled(c + vec2(11.0, -8.0), 3.5, RED);
            }
            if i + 1 < tabs.len() {
                let x = rect.left() + slot * (i as f32 + 1.0);
                if !selected && self.settings.tab != tabs[i + 1].0 {
                    p.line_segment([pos2(x, rect.top() + 14.0), pos2(x, rect.bottom() - 14.0)], Stroke::new(1.0, sep_line()));
                }
            }
            if resp.clicked() {
                self.settings.tab = *t;
                self.mark_dirty();
            }
        }
    }

    // ------------------------------------------------------------------ calendar

    fn calendar_tab(&mut self, ui: &mut egui::Ui) {
        let (access, events) = {
            let c = self.cal.lock().unwrap();
            (c.access, c.events.clone())
        };
        if access == Access::Waiting {
            ui.add_space(40.0);
            ui.vertical_centered(|ui| ui.label(RichText::new("Reading your calendar…").color(DIM)));
            return;
        }
        let now = Local::now();
        let today = now.date_naive();
        let tomorrow = today.succ_opt().unwrap_or(today);
        ui.horizontal(|ui| {
            let opts = vec![format!("Today · {}", now.format("%a %-d")), "Tomorrow".to_string()];
            if let Some(i) = segmented(ui, "calday", 300.0, &opts, self.cal_day) {
                self.cal_day = i;
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if link(ui, "Open Calendar ›", gold()).clicked() {
                    mac::open_bundle("com.apple.iCal");
                }
                if access == Access::Denied && link(ui, "Calendar access is off · Settings", DIM).clicked() {
                    mac::open_url("x-apple.systempreferences:com.apple.preference.security?Privacy_Calendars");
                }
            });
        });
        ui.add_space(10.0);
        let day = if self.cal_day == 0 { today } else { tomorrow };
        let on_day = |e: &CalEvent| {
            let s = Local.timestamp_opt(e.start, 0).single().map(|s| s.date_naive());
            let en = Local.timestamp_opt(e.end - 1, 0).single().map(|s| s.date_naive());
            match (s, en) {
                (Some(s), Some(en)) => s == day || (e.all_day && s <= day && en >= day),
                _ => false,
            }
        };
        let ts = now.timestamp();
        let evs: Vec<CalEvent> = events.iter().filter(|e| on_day(e) && (self.cal_day == 1 || e.end > ts || e.all_day)).cloned().collect();
        let sample = access != Access::Granted;
        let cal_day = self.cal_day;
        egui::ScrollArea::vertical().id_salt("cal").auto_shrink([false, false]).show(ui, |ui| {
            card(ui, 6.0, |ui| {
                if evs.is_empty() {
                    ui.add_space(14.0);
                    let (a, b) = if cal_day == 0 { ("No more events today", "Your day is clear") } else { ("No events", "This day is clear") };
                    ui.vertical_centered(|ui| {
                        ui.label(RichText::new(a).size(15.0).color(CREAM));
                        ui.label(RichText::new(b).size(12.5).color(DIM));
                    });
                    ui.add_space(14.0);
                }
                let n = evs.len();
                for (i, e) in evs.iter().enumerate() {
                    event_row(ui, e, ts, sample, i + 1 < n);
                }
            });
        });
    }

    // ------------------------------------------------------------------ notifications

    fn install_card(&mut self, ui: &mut egui::Ui, why: &str) {
        let mut err = self.install_error.clone();
        card(ui, 12.0, |ui| {
            ui.label(RichText::new(why).size(13.0).color(CREAM));
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                if gold_button(ui, "Open the BeheNotch DEV app", 200.0).on_hover_text("Builds the DEV app from this version, with its own permissions").clicked() {
                    if let Err(e) = bundle::open_dev_app() {
                        err = Some(e);
                    }
                }
                if bundle::installed() && quiet_button(ui, "Use BeheNotch in Applications").clicked() {
                    let _ = std::process::Command::new("/usr/bin/open").args(["-n", bundle::INSTALL_PATH]).status();
                }
            });
            if let Some(e) = &err {
                ui.label(RichText::new(e).size(12.0).color(RED));
            }
        });
        self.install_error = err;
    }

    fn notifications_tab(&mut self, ui: &mut egui::Ui) {
        let (readable, sample, notifs) = {
            let f = self.feed.lock().unwrap();
            (f.readable, f.sample, f.notifs.clone())
        };
        if readable.is_none() {
            ui.add_space(40.0);
            ui.vertical_centered(|ui| ui.label(RichText::new("Reading notifications…").color(DIM)));
            return;
        }
        let unread = self.unread();
        let total = unread.len();
        let shot = self.screenshot.is_some();
        ui.horizontal(|ui| {
            ui.label(RichText::new(if total == 1 { "1 unread".to_string() } else { format!("{total} unread") }).size(13.0).color(CREAM));
            if sample && !shot {
                ui.label(RichText::new("· sample").size(12.0).color(FAINT));
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if total > 0 && quiet_button(ui, "Mark all read").clicked() {
                    for n in &notifs {
                        if !self.settings.read.contains(&n.key) {
                            self.settings.read.push(n.key.clone());
                        }
                    }
                    self.mark_dirty();
                }
                if readable == Some(false)
                    && bundle::is_bundled()
                    && link(ui, "Allow Full Disk Access ›", gold())
                        .on_hover_text("In Privacy & Security › Full Disk Access, switch on BeheNotch (or add it with +)")
                        .clicked()
                {
                    mac::open_url("x-apple.systempreferences:com.apple.preference.security?Privacy_AllFiles");
                }
            });
        });
        ui.add_space(8.0);
        egui::ScrollArea::vertical().id_salt("notifs").auto_shrink([false, false]).show(ui, |ui| {
            if readable == Some(false) && !bundle::is_bundled() && !shot {
                self.install_card(ui, "To read your notifications, macOS needs BeheNotch installed as an app, then switched on in Full Disk Access.");
                ui.add_space(10.0);
            }
            let apps = self.app_order(&unread);
            card(ui, 6.0, |ui| {
                let n = apps.len();
                for (i, (bundle_id, count)) in apps.iter().enumerate() {
                    let name = self.app_name(bundle_id);
                    let open = self.settings.open_apps.contains(bundle_id);
                    let w = ui.available_width();
                    let (row, resp) = ui.allocate_exact_size(vec2(w, 48.0), Sense::click());
                    if resp.hovered() {
                        ui.painter().rect_filled(row, CornerRadius::same(12), hover_fill());
                    }
                    self.paint_app_icon(ui, bundle_id, &name, Rect::from_center_size(pos2(row.left() + 24.0, row.center().y), vec2(30.0, 30.0)));
                    ui.painter().text(pos2(row.left() + 52.0, row.center().y), Align2::LEFT_CENTER, &name, FontId::proportional(15.5), CREAM);
                    chevron(ui.painter(), pos2(row.right() - 16.0, row.center().y), open, DIM);
                    if *count > 0 {
                        badge(ui.painter(), pos2(row.right() - 44.0, row.center().y), *count);
                    } else {
                        ui.painter().text(pos2(row.right() - 34.0, row.center().y), Align2::RIGHT_CENTER, "Nothing new", FontId::proportional(12.5), FAINT);
                    }
                    if resp.on_hover_text("Show or hide its notifications").clicked() {
                        if open {
                            self.settings.open_apps.retain(|b| b != bundle_id);
                        } else {
                            self.settings.open_apps.push(bundle_id.clone());
                        }
                        self.mark_dirty();
                    }
                    if open {
                        let items: Vec<Notif> = unread.iter().filter(|x| &x.bundle == bundle_id).cloned().collect();
                        if items.is_empty() {
                            ui.horizontal(|ui| {
                                ui.add_space(52.0);
                                if link(ui, &format!("Open {name} ›"), gold()).clicked() {
                                    mac::open_bundle(bundle_id);
                                }
                            });
                            ui.add_space(6.0);
                        }
                        for nt in &items {
                            self.notif_row(ui, nt, &name);
                        }
                    }
                    if i + 1 < n {
                        let (sep, _) = ui.allocate_exact_size(vec2(w, 1.0), Sense::hover());
                        row_sep(ui, sep.translate(vec2(0.0, -1.0)), 52.0);
                    }
                }
            });
        });
    }

    fn notif_row(&mut self, ui: &mut egui::Ui, n: &Notif, app: &str) {
        let w = ui.available_width();
        let has_sub = !n.subtitle.is_empty();
        let has_body = !n.body.is_empty();
        let lines = 1 + has_sub as i32 + has_body as i32;
        let h = 14.0 + 18.0 * lines as f32;
        let (rect, resp) = ui.allocate_exact_size(vec2(w, h), Sense::click());
        let inner_bg = Rect::from_min_max(pos2(rect.left() + 46.0, rect.top() + 2.0), pos2(rect.right() - 6.0, rect.bottom() - 2.0));
        ui.painter().rect_filled(
            inner_bg,
            CornerRadius::same(10),
            if resp.hovered() { Color32::from_rgba_unmultiplied(255, 236, 214, 22) } else { Color32::from_rgba_unmultiplied(255, 236, 214, 7) },
        );
        let text_rect = Rect::from_min_max(pos2(inner_bg.left() + 12.0, inner_bg.top() + 5.0), pos2(inner_bg.right() - 70.0, inner_bg.bottom() - 4.0));
        let mut c = ui.new_child(UiBuilder::new().max_rect(text_rect).layout(Layout::top_down(Align::Min)));
        c.spacing_mut().item_spacing.y = 1.0;
        let title = if n.title.is_empty() { app.to_string() } else { n.title.clone() };
        c.add(egui::Label::new(RichText::new(title).size(13.5).color(CREAM)).truncate().selectable(false));
        if has_sub {
            c.add(egui::Label::new(RichText::new(&n.subtitle).size(12.5).color(Color32::from_rgb(214, 204, 192))).truncate().selectable(false));
        }
        if has_body {
            c.add(egui::Label::new(RichText::new(n.body.replace('\n', " ")).size(12.5).color(DIM)).truncate().selectable(false));
        }
        ui.painter().text(pos2(inner_bg.right() - 40.0, inner_bg.top() + 14.0), Align2::RIGHT_CENTER, ago(n.time), FontId::proportional(11.5), FAINT);
        let check = Rect::from_center_size(pos2(inner_bg.right() - 20.0, inner_bg.top() + 14.0), vec2(20.0, 20.0));
        let cresp = ui.interact(check, ui.scope_id().with(("read", &n.key)), Sense::click()).on_hover_text("Mark as read");
        let cc = if cresp.hovered() { gold() } else { FAINT };
        ui.painter().circle_stroke(check.center(), 8.0, Stroke::new(1.3, cc));
        ui.painter().add(Shape::line(
            vec![check.center() + vec2(-3.5, 0.0), check.center() + vec2(-1.0, 2.5), check.center() + vec2(3.5, -2.5)],
            Stroke::new(1.3, cc),
        ));
        let mut done = cresp.clicked();
        let hint = match &n.action {
            feed::Action::Url(_) => format!("Open this item in {app}"),
            feed::Action::MailSubject(_) | feed::Action::OutlookSubject(_) => format!("Open this message in {app}"),
            feed::Action::App => format!("Open {app}"),
        };
        if !done && resp.on_hover_text(hint).clicked() {
            if self.screenshot.is_none() {
                feed::perform(n);
            }
            done = true;
        }
        if done {
            self.settings.read.push(n.key.clone());
            self.mark_dirty();
        }
    }

    // ------------------------------------------------------------------ clipboard

    fn thumb(&mut self, ctx: &egui::Context, path: &std::path::Path, key: &str) -> Option<TextureHandle> {
        if let Some(t) = self.thumbs.get(key) {
            return t.clone();
        }
        let tex = std::fs::read(path).ok().and_then(|b| image::load_from_memory(&b).ok()).map(|img| {
            let img = img.thumbnail(240, 140).to_rgba8();
            let ci = egui::ColorImage::from_rgba_unmultiplied([img.width() as usize, img.height() as usize], img.as_raw());
            ctx.load_texture(format!("thumb-{key}"), ci, egui::TextureOptions::LINEAR)
        });
        self.thumbs.insert(key.to_string(), tex.clone());
        tex
    }

    fn clipboard_tab(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        let (items, pins, dir) = {
            let c = self.clip.lock().unwrap();
            (c.items.clone(), c.pinned_count(), c.dir.clone())
        };
        let recent_total = items.iter().filter(|i| !i.pinned).count();
        ui.horizontal(|ui| {
            let opts = vec![format!("Recent  {recent_total}/{}", clipboard::HISTORY), format!("Pinned  {pins}/{}", clipboard::MAX_PINS)];
            if let Some(i) = segmented(ui, "clipview", 300.0, &opts, self.clip_view) {
                self.clip_view = i;
            }
            ui.add_space(10.0);
            ui.add(egui::TextEdit::singleline(&mut self.search).hint_text("Search").desired_width(170.0));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if self.clip_view == 0 && quiet_button(ui, "Clear").on_hover_text("Removes everything except pinned items").clicked() {
                    self.clip.lock().unwrap().clear_unpinned();
                }
            });
        });
        ui.add_space(10.0);
        let q = self.search.to_lowercase();
        let pinned_view = self.clip_view == 1;
        let list: Vec<ClipItem> = items
            .iter()
            .filter(|i| i.pinned == pinned_view)
            .filter(|i| q.is_empty() || i.text.to_lowercase().contains(&q) || i.source.to_lowercase().contains(&q))
            .cloned()
            .collect();
        egui::ScrollArea::vertical().id_salt("clips").auto_shrink([false, false]).show(ui, |ui| {
            card(ui, 6.0, |ui| {
                if list.is_empty() {
                    ui.add_space(14.0);
                    let msg = if !q.is_empty() {
                        "Nothing matches."
                    } else if pinned_view {
                        "Pin up to 5 items to keep them here."
                    } else {
                        "Copy some text or a picture and it shows up here."
                    };
                    ui.vertical_centered(|ui| ui.label(RichText::new(msg).size(13.0).color(DIM)));
                    ui.add_space(14.0);
                }
                let n = list.len();
                for (i, it) in list.iter().enumerate() {
                    self.clip_row(ui, &ctx, it, &dir, i + 1 < n);
                }
            });
        });
    }

    fn clip_row(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, it: &ClipItem, dir: &std::path::Path, sep: bool) {
        let w = ui.available_width();
        let h = if it.kind == Kind::Image { 64.0 } else { 46.0 };
        let (rect, resp) = ui.allocate_exact_size(vec2(w, h), Sense::click());
        if resp.hovered() {
            ui.painter().rect_filled(rect, CornerRadius::same(12), hover_fill());
        }
        let mut text_left = rect.left() + 46.0;
        match it.kind {
            Kind::Image => {
                if let Some(tex) = self.thumb(ctx, &dir.join(&it.image_file), &it.image_file) {
                    let s = tex.size_vec2();
                    let scale = (50.0 / s.y).min(84.0 / s.x);
                    let r = Rect::from_min_size(pos2(rect.left() + 10.0, rect.center().y - s.y * scale / 2.0), s * scale);
                    egui::Image::new(&tex).corner_radius(6).paint_at(ui, r);
                    text_left = r.right() + 12.0;
                }
            }
            Kind::Text => {
                let r = Rect::from_center_size(pos2(rect.left() + 22.0, rect.center().y), vec2(26.0, 26.0));
                ui.painter().rect_stroke(r, CornerRadius::same(7), Stroke::new(1.2, card_line()), StrokeKind::Inside);
                ui.painter().text(r.center(), Align2::CENTER_CENTER, "T", FontId::proportional(13.0), gold());
            }
        }
        let title = match it.kind {
            Kind::Text => it.text.split_whitespace().collect::<Vec<_>>().join(" "),
            Kind::Image => format!("Picture · {}×{}", it.width, it.height),
        };
        let tr = Rect::from_min_max(pos2(text_left, rect.top() + 4.0), pos2(rect.right() - 74.0, rect.bottom() - 4.0));
        let mut c = ui.new_child(UiBuilder::new().max_rect(tr).layout(Layout::top_down(Align::Min)));
        c.spacing_mut().item_spacing.y = 1.0;
        c.add_space((tr.height() - 34.0).max(0.0) / 2.0);
        c.add(egui::Label::new(RichText::new(title).size(13.5).color(CREAM)).truncate().selectable(false));
        let mut meta = ago(it.time);
        if !it.source.is_empty() {
            meta = format!("{} · {meta}", it.source);
        }
        c.add(egui::Label::new(RichText::new(meta).size(11.5).color(FAINT)).truncate().selectable(false));

        let pin_r = Rect::from_center_size(pos2(rect.right() - 50.0, rect.center().y), vec2(24.0, 24.0));
        let del_r = Rect::from_center_size(pos2(rect.right() - 20.0, rect.center().y), vec2(24.0, 24.0));
        let presp = ui.interact(pin_r, ui.scope_id().with(("pin", it.id)), Sense::click()).on_hover_text(if it.pinned { "Unpin" } else { "Pin (up to 5)" });
        let dresp = ui.interact(del_r, ui.scope_id().with(("del", it.id)), Sense::click()).on_hover_text("Remove");
        if presp.hovered() {
            ui.painter().circle_filled(pin_r.center(), 12.0, hover_fill());
        }
        if dresp.hovered() {
            ui.painter().circle_filled(del_r.center(), 12.0, hover_fill());
        }
        pin_icon(ui.painter(), pin_r.center(), it.pinned);
        let dc = if dresp.hovered() { CREAM } else { FAINT };
        let x = del_r.center();
        ui.painter().line_segment([x + vec2(-4.0, -4.0), x + vec2(4.0, 4.0)], Stroke::new(1.4, dc));
        ui.painter().line_segment([x + vec2(-4.0, 4.0), x + vec2(4.0, -4.0)], Stroke::new(1.4, dc));
        if sep {
            row_sep(ui, rect, 46.0);
        }
        if presp.clicked() {
            let ok = self.clip.lock().unwrap().toggle_pin(it.id);
            if !ok {
                self.toast(format!("You can pin up to {} items", clipboard::MAX_PINS));
            }
        } else if dresp.clicked() {
            self.clip.lock().unwrap().remove(it.id);
        } else if resp.on_hover_text("Click to copy").clicked() {
            if self.screenshot.is_none() {
                self.clip.lock().unwrap().copy(it);
            }
            self.toast("Copied to the clipboard");
        }
    }

    // ------------------------------------------------------------------ frame

    fn draw_mock_desktop(&self, ui: &egui::Ui, full: Rect, notch_h: f32) {
        let p = ui.painter();
        let mut mesh = egui::Mesh::default();
        let top = Color32::from_rgb(92, 40, 34);
        let bottom = Color32::from_rgb(196, 150, 104);
        mesh.colored_vertex(full.left_top(), top);
        mesh.colored_vertex(full.right_top(), top);
        mesh.colored_vertex(full.left_bottom(), bottom);
        mesh.colored_vertex(full.right_bottom(), bottom);
        mesh.add_triangle(0, 1, 2);
        mesh.add_triangle(1, 2, 3);
        p.add(Shape::mesh(mesh));
        let bar = Rect::from_min_size(full.min, vec2(full.width(), notch_h));
        p.rect_filled(bar, CornerRadius::ZERO, Color32::from_black_alpha(80));
        p.text(pos2(16.0, notch_h / 2.0), Align2::LEFT_CENTER, "●  File   Edit   View", FontId::proportional(13.0), Color32::WHITE);
        p.text(pos2(full.right() - 16.0, notch_h / 2.0), Align2::RIGHT_CENTER, Local::now().format("%a %-d %b  %H:%M").to_string(), FontId::proportional(13.0), Color32::WHITE);
    }
}

fn event_row(ui: &mut egui::Ui, e: &CalEvent, now: i64, sample: bool, sep: bool) {
    let w = ui.available_width();
    let (rect, resp) = ui.allocate_exact_size(vec2(w, 54.0), Sense::click());
    let live = e.start <= now && now < e.end && !e.all_day;
    if resp.hovered() {
        ui.painter().rect_filled(rect, CornerRadius::same(12), hover_fill());
    }
    let dot = pos2(rect.left() + 20.0, rect.center().y);
    ui.painter().circle_stroke(dot, 10.0, Stroke::new(1.6, rgb(e.color)));
    if live || e.end <= now {
        ui.painter().circle_filled(dot, 5.5, rgb(e.color));
    }
    let join_w = if e.meeting.is_some() { 84.0 } else { 0.0 };
    let text_rect = Rect::from_min_max(pos2(rect.left() + 42.0, rect.top() + 6.0), pos2(rect.right() - 80.0 - join_w, rect.bottom() - 6.0));
    let mut c = ui.new_child(UiBuilder::new().max_rect(text_rect).layout(Layout::top_down(Align::Min)));
    c.spacing_mut().item_spacing.y = 2.0;
    c.add(egui::Label::new(RichText::new(&e.title).size(14.5).color(CREAM)).truncate().selectable(false));
    let mut meta = if e.all_day { "All day".to_string() } else { format!("{} – {}", hm(e.start), hm(e.end)) };
    if !e.location.is_empty() {
        meta = format!("{meta} · {}", e.location);
    }
    if live {
        meta = format!("Now · {meta}");
    }
    c.add(egui::Label::new(RichText::new(meta).size(12.0).color(if live { gold() } else { DIM })).truncate().selectable(false));
    let label = if e.all_day { "All day".to_string() } else { hm(e.start) };
    ui.painter().text(pos2(rect.right() - 36.0, rect.center().y), Align2::RIGHT_CENTER, label, FontId::proportional(13.0), DIM);
    let chev = pos2(rect.right() - 16.0, rect.center().y);
    ui.painter().circle_stroke(chev, 10.0, Stroke::new(1.0, card_line()));
    chevron(ui.painter(), chev + vec2(0.5, 0.0), false, DIM);
    if let Some(m) = &e.meeting {
        let jr = Rect::from_min_size(pos2(rect.right() - 76.0 - join_w, rect.center().y - 13.0), vec2(join_w - 8.0, 26.0));
        let mut jc = ui.new_child(UiBuilder::new().max_rect(jr).layout(Layout::left_to_right(Align::Center)));
        if join_button(&mut jc, m.service, join_w - 8.0).on_hover_text(format!("Join on {}", m.service)).clicked() {
            mac::open_url(&m.url);
        }
    }
    if sep {
        row_sep(ui, rect, 42.0);
    }
    if resp.on_hover_text("Open in Calendar").clicked() {
        open_event(e, sample);
    }
}

impl NotchApp {
    /// Put this DEV version into Applications (replacing BeheNotch there) and restart it.
    fn promote(&mut self) {
        if self.screenshot.is_some() || !bundle::is_dev() {
            return;
        }
        store::save_settings(&self.dir, &self.settings);
        let ctx_toast = match bundle::update_applications(&self.dir) {
            Ok(()) => "BeheNotch in Applications now runs this version".to_string(),
            Err(e) => format!("Couldn't update Applications: {e}"),
        };
        self.expanded = true;
        self.menu_hold = true;
        self.toast(ctx_toast);
    }
}

pub fn weather_config(s: &Settings) -> weather::Config {
    weather::Config {
        provider: s.weather_provider,
        city: s.weather_city.clone(),
        fahrenheit: s.weather_fahrenheit,
        team_id: s.wk_team_id.clone(),
        key_id: s.wk_key_id.clone(),
        service_id: s.wk_service_id.clone(),
    }
}

/// "Join" in the meeting service's own colour (Teams purple, Zoom blue, Meet teal…).
fn join_button(ui: &mut egui::Ui, service: &str, min_w: f32) -> egui::Response {
    ui.add(
        egui::Button::new(RichText::new("Join").size(12.5).color(Color32::WHITE))
            .fill(rgb(calendar::service_color(service)))
            .stroke(Stroke::NONE)
            .corner_radius(CornerRadius::same(9))
            .min_size(vec2(min_w, 26.0)),
    )
}

fn open_event(e: &CalEvent, sample: bool) {
    if sample {
        mac::open_bundle("com.apple.iCal");
    } else {
        mac::open_url(&format!("ical://ekevent/{}?method=show&options=more", e.id));
    }
}

fn setup_style(ctx: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();
    for (name, path) in [("sf", "/System/Library/Fonts/SFNS.ttf"), ("helvetica", "/System/Library/Fonts/Helvetica.ttc")] {
        if let Ok(bytes) = std::fs::read(path) {
            fonts.font_data.insert(name.into(), Arc::new(egui::FontData::from_owned(bytes)));
            fonts.families.entry(egui::FontFamily::Proportional).or_default().insert(0, name.into());
            break;
        }
    }
    ctx.set_fonts(fonts);
    let mut v = egui::Visuals::dark();
    v.panel_fill = Color32::TRANSPARENT;
    v.window_fill = Color32::from_rgb(30, 25, 21);
    v.extreme_bg_color = Color32::from_rgb(34, 28, 24);
    v.text_edit_bg_color = Some(Color32::from_rgb(34, 28, 24));
    v.widgets.inactive.weak_bg_fill = Color32::from_rgb(52, 44, 38);
    v.widgets.inactive.bg_fill = Color32::from_rgb(52, 44, 38);
    v.widgets.inactive.bg_stroke = Stroke::new(1.0, Color32::from_rgb(70, 60, 52));
    v.widgets.inactive.fg_stroke = Stroke::new(1.0, CREAM);
    v.widgets.hovered.weak_bg_fill = Color32::from_rgb(70, 59, 50);
    v.widgets.hovered.bg_fill = Color32::from_rgb(70, 59, 50);
    v.widgets.hovered.bg_stroke = Stroke::new(1.0, gold_deep());
    v.widgets.active.weak_bg_fill = Color32::from_rgb(88, 72, 58);
    v.widgets.active.bg_fill = Color32::from_rgb(88, 72, 58);
    v.selection.bg_fill = gold_deep();
    v.selection.stroke = Stroke::new(1.0, gold());
    v.hyperlink_color = gold();
    ctx.set_theme(egui::ThemePreference::Dark);
    ctx.set_visuals_of(egui::Theme::Dark, v.clone());
    ctx.set_visuals_of(egui::Theme::Light, v);
}

impl eframe::App for NotchApp {
    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        [0.0, 0.0, 0.0, 0.0]
    }

    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        let view = Self::ns_view(frame);
        self.frame_ui(ui, view);
    }
}

impl NotchApp {
    /// One frame of the notch. `view` is the window's NSView (None when there is no
    /// native window, e.g. in tests).
    fn frame_ui(&mut self, ui: &mut egui::Ui, view: Option<*mut std::ffi::c_void>) {
        let ctx = ui.ctx().clone();
        self.frames += 1;
        let shot = self.screenshot.is_some();

        if self.geometry.is_none() {
            self.geometry = Some(mac::notch_geometry());
        }
        if !self.attached {
            if let Some(v) = view {
                self.attached = mac::attach_window(v, WIN_W, WIN_H, shot);
            }
        }
        if !shot {
            self.transcription_tick();
        }

        if !shot {
            self.check_reminders();
        }

        // Menu-bar menu: Open / Settings…
        if !shot {
            match mac::menu_take_action() {
                mac::MenuAction::Open => {
                    self.expanded = true;
                    self.menu_hold = true;
                    self.left_since = None;
                }
                mac::MenuAction::Settings => {
                    self.expanded = true;
                    self.menu_hold = true;
                    self.left_since = None;
                    self.settings.tab = Tab::Settings;
                    self.login_item = mac::login_item();
                    self.mark_dirty();
                }
                mac::MenuAction::Promote => {
                    self.promote();
                }
                mac::MenuAction::None => {}
            }
        }

        let full = ui.max_rect();
        let (nw, nh) = self.notch_size();
        let center_x = full.center().x;

        if shot {
            self.draw_mock_desktop(ui, full, nh);
        }

        let t_w = ctx.animate_value_with_time(egui::Id::unique("w"), if self.expanded { PANEL_W } else { nw }, ANIM);
        let t_h = ctx.animate_value_with_time(egui::Id::unique("h"), if self.expanded { PANEL_H } else { nh }, ANIM);
        let progress = ((t_h - nh) / (PANEL_H - nh)).clamp(0.0, 1.0);
        let panel = Rect::from_min_size(pos2(center_x - t_w / 2.0, 0.0), vec2(t_w, t_h));
        let notch = Rect::from_min_size(pos2(center_x - nw / 2.0, 0.0), vec2(nw, nh));

        if !shot {
            self.track_pointer(&ctx, panel, notch);
            if let Some(v) = view {
                let ignore = !self.expanded && progress < 0.05;
                if self.ignoring != Some(ignore) {
                    mac::set_ignores_mouse(v, ignore);
                    self.ignoring = Some(ignore);
                }
            }
            ctx.request_repaint_after(POLL);
        }

        // The panel: warm near-black glass, flush with the top edge.
        let alpha = (self.settings.opacity.clamp(0.4, 1.0) * 255.0) as u8;
        let radius = (8.0 + 18.0 * progress) as u8;
        let base = panel_rgb();
        let fill = Color32::from_rgba_unmultiplied(base[0], base[1], base[2], alpha);
        let cr = CornerRadius { nw: 0, ne: 0, sw: radius, se: radius };
        ui.painter().rect_filled(panel, cr, fill);
        if progress > 0.02 {
            ui.painter().rect_stroke(panel, cr, Stroke::new(1.0, Color32::from_rgba_unmultiplied(255, 228, 196, (26.0 * progress) as u8)), StrokeKind::Inside);
        }

        let recording = self.tr.shared.lock().unwrap().active();
        if progress < 0.05 {
            if let Some(since) = self.hover_since {
                let f = (since.elapsed().as_secs_f32() / self.settings.hover_delay.clamp(0.1, 3.0)).min(1.0);
                let bw = nw * 0.5;
                let bar = Rect::from_min_size(pos2(center_x - bw / 2.0, nh + 3.0), vec2(bw, 3.0));
                ui.painter().rect_filled(bar, CornerRadius::same(2), fill);
                ui.painter().rect_filled(Rect::from_min_size(bar.min, vec2(bw * f, 3.0)), CornerRadius::same(2), gold());
            }
            if recording {
                self.compact_line(ui, center_x, nh, alpha);
                ctx.request_repaint_after(Duration::from_millis(250));
            }
            if recording {
                let ear = Rect::from_min_size(pos2(notch.right() - 4.0, 0.0), vec2(26.0, nh));
                ui.painter().rect_filled(ear, CornerRadius { nw: 0, ne: 0, sw: 0, se: 10 }, fill);
                ui.painter().circle_filled(pos2(ear.right() - 11.0, nh / 2.0), 4.0, RED);
                ctx.request_repaint_after(Duration::from_millis(500));
            }
        }

        if progress > 0.55 {
            let content_alpha = ((progress - 0.55) / 0.45).clamp(0.0, 1.0);
            let mut content = ui.new_child(UiBuilder::new().max_rect(panel).layout(Layout::top_down(Align::Min)));
            content.set_opacity(0.94 * content_alpha);
            // Top strip, either side of the camera notch.
            let now = Local::now();
            let mut x = panel.left() + 18.0;
            if let Some(logo) = &self.logo {
                let r = Rect::from_center_size(pos2(x + 10.0, nh / 2.0 + 1.0), vec2(22.0, 22.0));
                content.painter().image(logo.id(), r, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE);
                x += 28.0;
            }
            let date_r = content.painter().text(pos2(x, nh / 2.0 + 1.0), Align2::LEFT_CENTER, now.format("%a %-d %b").to_string(), FontId::proportional(13.5), CREAM);
            if bundle::is_dev() && !shot {
                let br = Rect::from_min_size(pos2(date_r.right() + 8.0, nh / 2.0 - 8.0), vec2(36.0, 18.0));
                content.painter().rect_filled(br, CornerRadius::same(6), gold());
                content.painter().text(br.center(), Align2::CENTER_CENTER, "DEV", FontId::proportional(11.0), ink());
            }
            content.painter().text(pos2(panel.right() - 20.0, nh / 2.0 + 1.0), Align2::RIGHT_CENTER, now.format("%H:%M").to_string(), FontId::proportional(13.5), CREAM);
            if recording {
                content.painter().circle_filled(pos2(panel.right() - 68.0, nh / 2.0 + 1.0), 4.0, RED);
            }
            let tabs = Rect::from_min_size(pos2(panel.left() + 14.0, nh + 6.0), vec2(panel.width() - 28.0, 50.0));
            self.tab_bar(&mut content, tabs);
            let body = Rect::from_min_max(pos2(panel.left() + 14.0, tabs.bottom() + 12.0), pos2(panel.right() - 14.0, panel.bottom() - 14.0));
            let mut b = content.new_child(UiBuilder::new().max_rect(body).layout(Layout::top_down(Align::Min)));
            b.set_clip_rect(body.expand(2.0).intersect(panel));
            self.meeting_prompt(&mut b);
            if self.settings.hidden_tabs.contains(&self.settings.tab) {
                self.settings.tab = Tab::Overview;
            }
            match self.settings.tab {
                Tab::Overview => self.overview_tab(&mut b),
                Tab::Media => self.media_tab(&mut b),
                Tab::Todo => self.todo_tab(&mut b),
                Tab::Weather => self.weather_tab(&mut b),
                Tab::Screenshots => self.screenshots_tab(&mut b),
                Tab::Calendar => self.calendar_tab(&mut b),
                Tab::Notifications => self.notifications_tab(&mut b),
                Tab::Transcribe => self.transcribe_tab(&mut b),
                Tab::Clipboard => self.clipboard_tab(&mut b),
                Tab::Settings => self.settings_tab(&mut b),
            }
            if let Some(t) = &self.toast {
                if Instant::now() < t.until {
                    let galley = content.painter().layout_no_wrap(t.text.clone(), FontId::proportional(12.5), ink());
                    let r = Rect::from_center_size(pos2(panel.center().x, panel.bottom() - 26.0), galley.size() + vec2(26.0, 12.0));
                    content.painter().rect_filled(r, CornerRadius::same(11), gold());
                    content.painter().galley(r.center() - galley.size() / 2.0, galley, ink());
                    ctx.request_repaint_after(Duration::from_millis(200));
                } else {
                    self.toast = None;
                }
            }
        }

        if !shot && self.expanded && ctx.input(|i| i.pointer.any_pressed() && !i.focused) {
            mac::activate_self();
        }
        if self.expanded && ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            self.expanded = false;
            self.menu_hold = false;
        }

        if let Some(t) = self.settings_dirty {
            if t.elapsed() > Duration::from_millis(800) && !shot {
                if self.settings.read.len() > 3000 {
                    let keep: Vec<String> = self.feed.lock().unwrap().notifs.iter().map(|n| n.key.clone()).collect();
                    self.settings.read.retain(|k| keep.contains(k));
                }
                store::save_settings(&self.dir, &self.settings);
                self.settings_dirty = None;
            } else {
                ctx.request_repaint_after(Duration::from_millis(900));
            }
        }

        if let Some(path) = self.screenshot.clone() {
            ctx.request_repaint();
            if self.frames >= 120 && !self.shot_requested {
                self.shot_requested = true;
                ctx.request_screenshot(move |img| {
                    let [w, h] = img.size;
                    let mut buf = Vec::with_capacity(w * h * 4);
                    for c in &img.pixels {
                        let [r, g, b, _] = c.to_srgba_unmultiplied();
                        buf.extend_from_slice(&[r, g, b, 255]);
                    }
                    if let Some(parent) = path.parent() {
                        let _ = std::fs::create_dir_all(parent);
                    }
                    if let Some(im) = image::RgbaImage::from_raw(w as u32, h as u32, buf) {
                        let _ = im.save(&path);
                    }
                    std::process::exit(0);
                });
            }
        }
    }
}
