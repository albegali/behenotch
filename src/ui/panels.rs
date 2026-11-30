//! The newer tabs: Overview, Now playing, Microsoft To Do, Weather, Screenshots, Settings,
//! and BeheNotch's own reminders.

use super::*;
use crate::media::Cmd as MediaCmd;
use crate::todo::{Status as TodoStatus, Task};
use crate::weather::Sky;

const SUN: Color32 = Color32::from_rgb(244, 196, 92);
const CLOUD: Color32 = Color32::from_rgb(214, 210, 206);
const RAIN: Color32 = Color32::from_rgb(120, 170, 230);
const WARN: Color32 = Color32::from_rgb(235, 170, 90);

fn mmss(s: f32) -> String {
    let s = s.max(0.0) as i64;
    format!("{}:{:02}", s / 60, s % 60)
}

fn sky_label(s: Sky) -> &'static str {
    match s {
        Sky::Clear => "Clear",
        Sky::PartlyCloudy => "Partly cloudy",
        Sky::Cloudy => "Cloudy",
        Sky::Fog => "Fog",
        Sky::Rain => "Rain",
        Sky::Snow => "Snow",
        Sky::Storm => "Thunderstorm",
    }
}

#[cfg(test)]
pub(super) fn sky_label_for_tests(s: Sky) -> &'static str {
    sky_label(s)
}

fn draw_sun(p: &Painter, c: Pos2, k: f32) {
    p.circle_filled(c, 5.0 * k, SUN);
    for i in 0..8 {
        let a = i as f32 * std::f32::consts::PI / 4.0;
        let d = vec2(a.cos(), a.sin());
        p.line_segment([c + d * 7.5 * k, c + d * 10.0 * k], Stroke::new(1.6 * k, SUN));
    }
}

fn draw_cloud(p: &Painter, c: Pos2, k: f32, col: Color32) {
    for (o, r) in [(vec2(-4.5, 1.0), 4.2), (vec2(0.5, -2.5), 5.2), (vec2(5.5, 1.0), 4.0)] {
        p.circle_filled(c + o * k, r * k, col);
    }
    p.rect_filled(Rect::from_min_max(c + vec2(-4.5, 1.0) * k, c + vec2(5.5, 5.0) * k), CornerRadius::ZERO, col);
}

/// Weather symbol about 24·k px wide.
fn draw_sky(p: &Painter, s: Sky, c: Pos2, k: f32) {
    match s {
        Sky::Clear => draw_sun(p, c, k),
        Sky::PartlyCloudy => {
            draw_sun(p, c + vec2(-3.5, -3.0) * k, k * 0.85);
            draw_cloud(p, c + vec2(2.5, 3.0) * k, k * 0.9, CLOUD);
        }
        Sky::Cloudy => draw_cloud(p, c, k, CLOUD),
        Sky::Fog => {
            for (i, w) in [14.0, 18.0, 12.0].iter().enumerate() {
                let y = c.y + (i as f32 - 1.0) * 5.0 * k;
                p.line_segment([pos2(c.x - w / 2.0 * k, y), pos2(c.x + w / 2.0 * k, y)], Stroke::new(2.0 * k, CLOUD));
            }
        }
        Sky::Rain => {
            draw_cloud(p, c + vec2(0.0, -3.0) * k, k, CLOUD);
            for dx in [-4.0, 0.0, 4.0] {
                p.line_segment([c + vec2(dx, 5.0) * k, c + vec2(dx - 1.5, 9.5) * k], Stroke::new(1.6 * k, RAIN));
            }
        }
        Sky::Snow => {
            draw_cloud(p, c + vec2(0.0, -3.0) * k, k, CLOUD);
            for dx in [-4.0, 0.0, 4.0] {
                p.circle_filled(c + vec2(dx, 7.5) * k, 1.4 * k, Color32::WHITE);
            }
        }
        Sky::Storm => {
            draw_cloud(p, c + vec2(0.0, -3.0) * k, k, Color32::from_rgb(160, 156, 152));
            p.add(Shape::line(vec![c + vec2(1.0, 3.0) * k, c + vec2(-2.0, 7.5) * k, c + vec2(1.5, 7.5) * k, c + vec2(-1.5, 11.5) * k], Stroke::new(1.8 * k, SUN)));
        }
    }
}

/// Round play/pause button with the skip arrows either side.
fn transport(ui: &egui::Ui, center: Pos2, playing: bool, big: f32, id: &str) -> Option<MediaCmd> {
    let p = ui.painter().clone();
    let mut out = None;
    let main = Rect::from_center_size(center, vec2(big, big));
    let r = ui.interact(main, ui.id().with((id, "pp")), Sense::click()).on_hover_text(if playing { "Pause" } else { "Play" });
    p.circle_filled(center, big / 2.0, Color32::from_rgba_unmultiplied(20, 16, 13, 170));
    p.circle_stroke(center, big / 2.0 - 1.0, Stroke::new(1.6, if r.hovered() { CREAM } else { gold() }));
    if playing {
        for dx in [-0.11, 0.11] {
            p.rect_filled(Rect::from_center_size(center + vec2(big * dx, 0.0), vec2(big * 0.1, big * 0.34)), CornerRadius::same(2), gold());
        }
    } else {
        let h = big * 0.18;
        p.add(Shape::convex_polygon(vec![center + vec2(-h * 0.7, -h), center + vec2(h * 1.1, 0.0), center + vec2(-h * 0.7, h)], gold(), Stroke::NONE));
    }
    if r.clicked() {
        out = Some(MediaCmd::PlayPause);
    }
    for (dir, next, label) in [(-1.0f32, false, "Previous"), (1.0, true, "Next")] {
        let c = center + vec2(dir * (big / 2.0 + 30.0), 0.0);
        let rr = Rect::from_center_size(c, vec2(32.0, 28.0));
        let resp = ui.interact(rr, ui.id().with((id, label)), Sense::click()).on_hover_text(label);
        let col = if resp.hovered() { CREAM } else { gold() };
        for k in [-5.0f32, 3.0] {
            let o = c + vec2(k * dir, 0.0);
            let pts = if dir > 0.0 {
                vec![o + vec2(-3.0, -6.0), o + vec2(5.0, 0.0), o + vec2(-3.0, 6.0)]
            } else {
                vec![o + vec2(3.0, -6.0), o + vec2(3.0, 6.0), o + vec2(-5.0, 0.0)]
            };
            p.add(Shape::convex_polygon(pts, col, Stroke::NONE));
        }
        if resp.clicked() {
            out = Some(if next { MediaCmd::Next } else { MediaCmd::Previous });
        }
    }
    out
}

fn progress(p: &Painter, rect: Rect, f: f32) {
    let y = rect.center().y;
    p.line_segment([pos2(rect.left(), y), pos2(rect.right(), y)], Stroke::new(3.0, Color32::from_rgba_unmultiplied(255, 236, 214, 30)));
    let x = rect.left() + rect.width() * f.clamp(0.0, 1.0);
    p.line_segment([pos2(rect.left(), y), pos2(x, y)], Stroke::new(3.0, gold()));
    p.circle_filled(pos2(x, y), 5.0, gold());
}

pub(super) fn field(ui: &mut egui::Ui, label: &str, value: &mut String, hint: &str, width: f32) -> egui::Response {
    ui.label(RichText::new(label).size(12.0).color(DIM));
    ui.add(egui::TextEdit::singleline(value).hint_text(hint).desired_width(width))
}

pub(super) fn swatch(ui: &mut egui::Ui, color: Color32, selected: bool, tip: &str) -> bool {
    let (r, resp) = ui.allocate_exact_size(vec2(30.0, 30.0), Sense::click());
    ui.painter().circle_filled(r.center(), 11.0, color);
    if selected {
        ui.painter().circle_stroke(r.center(), 14.0, Stroke::new(2.0, CREAM));
    } else if resp.hovered() {
        ui.painter().circle_stroke(r.center(), 14.0, Stroke::new(1.0, DIM));
    }
    resp.on_hover_text(tip).clicked()
}

pub(super) fn section(ui: &mut egui::Ui, title: &str) {
    ui.label(RichText::new(title).size(11.0).color(gold()));
    ui.add_space(4.0);
}

pub(super) fn nav_row(ui: &mut egui::Ui, label: &str) -> bool {
    let w = ui.available_width();
    let (row, resp) = ui.allocate_exact_size(vec2(w, 25.0), Sense::click());
    if resp.hovered() {
        ui.painter().rect_filled(row, CornerRadius::same(8), hover_fill());
    }
    ui.painter().text(pos2(row.left() + 6.0, row.center().y), Align2::LEFT_CENTER, label, FontId::proportional(13.0), CREAM);
    chevron(ui.painter(), pos2(row.right() - 10.0, row.center().y), false, DIM);
    resp.clicked()
}

fn today_str() -> String {
    Local::now().format("%Y-%m-%d").to_string()
}

fn due_label(t: &Task) -> String {
    match &t.due {
        None => String::new(),
        Some(d) if *d == today_str() => "Today".into(),
        Some(d) => chrono::NaiveDate::parse_from_str(d, "%Y-%m-%d").map(|x| x.format("%a %-d %b").to_string()).unwrap_or_default(),
    }
}

impl NotchApp {
    fn art_texture(&mut self, ctx: &egui::Context) -> Option<TextureHandle> {
        let art = self.media.state.lock().unwrap().art.clone()?;
        if let Some((k, t)) = &self.art_tex {
            if *k == art.0 {
                return Some(t.clone());
            }
        }
        let img = image::load_from_memory(&art.1).ok()?.thumbnail(300, 300).to_rgba8();
        let ci = egui::ColorImage::from_rgba_unmultiplied([img.width() as usize, img.height() as usize], img.as_raw());
        let tex = ctx.load_texture("album-art", ci, egui::TextureOptions::LINEAR);
        self.art_tex = Some((art.0, tex.clone()));
        Some(tex)
    }

    fn paint_art(&mut self, ui: &egui::Ui, rect: Rect) {
        let ctx = ui.ctx().clone();
        if let Some(tex) = self.art_texture(&ctx) {
            egui::Image::new(&tex).corner_radius(12).paint_at(ui, rect);
        } else {
            // A warm sunset placeholder when the player gives no artwork.
            let p = ui.painter();
            p.rect_filled(rect, CornerRadius::same(12), Color32::from_rgb(120, 34, 30));
            p.circle_filled(rect.center() + vec2(rect.width() * 0.12, -rect.height() * 0.08), rect.width() * 0.3, Color32::from_rgb(214, 120, 88));
            p.rect_filled(
                Rect::from_min_max(pos2(rect.left(), rect.bottom() - rect.height() * 0.3), rect.max),
                CornerRadius { nw: 0, ne: 0, sw: 12, se: 12 },
                Color32::from_rgb(40, 14, 14),
            );
            draw_icon(p, Icon::Music, rect.center() + vec2(0.0, rect.height() * 0.05), Color32::from_rgba_unmultiplied(255, 236, 214, 200));
            p.rect_stroke(rect, CornerRadius::same(12), Stroke::new(1.0, card_line()), StrokeKind::Inside);
        }
    }

    fn send_media(&self, c: MediaCmd) {
        if self.screenshot.is_none() {
            self.media.send(c);
        }
    }

    // ------------------------------------------------------------------ overview

    pub(super) fn overview_tab(&mut self, ui: &mut egui::Ui) {
        let body = ui.available_rect_before_wrap();
        let gap = 12.0;
        let col_w = (body.width() - gap) / 2.0;
        let left = Rect::from_min_size(body.min, vec2(col_w, body.height()));
        let right = Rect::from_min_size(pos2(body.left() + col_w + gap, body.top()), vec2(col_w, body.height()));
        let hidden = self.settings.hidden_tabs.clone();

        let mut l = ui.new_child(UiBuilder::new().max_rect(left).layout(Layout::top_down(Align::Min)));
        if !hidden.contains(&Tab::Media) {
            self.overview_media(&mut l);
            l.add_space(10.0);
        }
        if !hidden.contains(&Tab::Todo) {
            self.overview_todo(&mut l);
        }

        let mut r = ui.new_child(UiBuilder::new().max_rect(right).layout(Layout::top_down(Align::Min)));
        if !hidden.contains(&Tab::Weather) {
            self.overview_weather(&mut r);
            r.add_space(10.0);
        }
        self.overview_next_and_apps(&mut r);
        ui.advance_cursor_after_rect(body);
    }

    fn overview_media(&mut self, ui: &mut egui::Ui) {
        let track = self.media.state.lock().unwrap().track.clone();
        card(ui, 10.0, |ui| {
            let w = ui.available_width();
            let (row, _) = ui.allocate_exact_size(vec2(w, 84.0), Sense::hover());
            let art = Rect::from_min_size(row.min, vec2(84.0, 84.0));
            self.paint_art(ui, art);
            let x = art.right() + 12.0;
            match &track {
                Some(t) => {
                    let pos = if t.playing { t.position + t.at.elapsed().as_secs_f32() } else { t.position };
                    let tr = Rect::from_min_max(pos2(x, row.top()), pos2(row.right() - 46.0, row.top() + 40.0));
                    let mut c = ui.new_child(UiBuilder::new().max_rect(tr).layout(Layout::top_down(Align::Min)));
                    c.spacing_mut().item_spacing.y = 0.0;
                    c.add(egui::Label::new(RichText::new(&t.title).size(15.0).color(CREAM)).truncate().selectable(false));
                    c.add(egui::Label::new(RichText::new(&t.artist).size(12.5).color(DIM)).truncate().selectable(false));
                    let bar = Rect::from_min_max(pos2(x, row.top() + 52.0), pos2(row.right() - 4.0, row.top() + 60.0));
                    progress(ui.painter(), bar, if t.duration > 0.0 { pos / t.duration } else { 0.0 });
                    ui.painter().text(pos2(x, row.bottom() - 4.0), Align2::LEFT_BOTTOM, mmss(pos), FontId::proportional(11.0), DIM);
                    ui.painter().text(pos2(row.right() - 4.0, row.bottom() - 4.0), Align2::RIGHT_BOTTOM, mmss(t.duration), FontId::proportional(11.0), DIM);
                    let pp = Rect::from_center_size(pos2(row.right() - 20.0, row.top() + 20.0), vec2(34.0, 34.0));
                    let resp = ui.interact(pp, ui.id().with("ov-pp"), Sense::click());
                    ui.painter().circle_stroke(pp.center(), 16.0, Stroke::new(1.5, if resp.hovered() { CREAM } else { gold() }));
                    if t.playing {
                        for dx in [-3.5, 3.5] {
                            ui.painter().rect_filled(Rect::from_center_size(pp.center() + vec2(dx, 0.0), vec2(3.5, 11.0)), CornerRadius::same(1), gold());
                        }
                    } else {
                        let c = pp.center();
                        ui.painter().add(Shape::convex_polygon(vec![c + vec2(-4.0, -6.0), c + vec2(6.0, 0.0), c + vec2(-4.0, 6.0)], gold(), Stroke::NONE));
                    }
                    if resp.clicked() {
                        self.send_media(MediaCmd::PlayPause);
                    }
                    if t.playing {
                        ui.ctx().request_repaint_after(Duration::from_millis(500));
                    }
                }
                None => {
                    ui.painter().text(pos2(x, row.top() + 26.0), Align2::LEFT_CENTER, "Nothing playing", FontId::proportional(15.0), CREAM);
                    ui.painter().text(pos2(x, row.top() + 48.0), Align2::LEFT_CENTER, "Music, Spotify and more", FontId::proportional(12.0), DIM);
                }
            }
        });
    }

    fn overview_todo(&mut self, ui: &mut egui::Ui) {
        let (status, tasks) = {
            let t = self.todo.lock().unwrap();
            (t.status.clone(), t.tasks.clone())
        };
        let today = today_str();
        let due: Vec<Task> = tasks.iter().filter(|t| t.done || t.due.as_deref().map(|d| d <= today.as_str()).unwrap_or(false)).cloned().collect();
        let list: Vec<Task> = if due.is_empty() { tasks.iter().filter(|t| !t.done).take(3).cloned().collect() } else { due.into_iter().take(3).collect() };
        let done = list.iter().filter(|t| t.done).count();
        card(ui, 10.0, |ui| {
            let w = ui.available_width();
            let (head, hresp) = ui.allocate_exact_size(vec2(w, 30.0), Sense::click());
            draw_icon(ui.painter(), Icon::Check, pos2(head.left() + 12.0, head.center().y), gold());
            ui.painter().text(pos2(head.left() + 32.0, head.center().y), Align2::LEFT_CENTER, "Microsoft To Do", FontId::proportional(14.5), CREAM);
            chevron(ui.painter(), pos2(head.right() - 8.0, head.center().y), false, DIM);
            if status == TodoStatus::SignedIn && !list.is_empty() {
                ui.painter().text(pos2(head.right() - 22.0, head.center().y), Align2::RIGHT_CENTER, format!("{done} / {}", list.len()), FontId::proportional(13.0), DIM);
            }
            if hresp.clicked() {
                self.settings.tab = Tab::Todo;
                self.mark_dirty();
            }
            match status {
                TodoStatus::SignedIn => {
                    if list.is_empty() {
                        ui.label(RichText::new("   Nothing due today").size(12.5).color(DIM));
                    }
                    for t in &list {
                        self.task_row(ui, t, 30.0, false);
                    }
                }
                TodoStatus::NotSetUp => {
                    ui.label(RichText::new("   Connect your Microsoft account in Settings").size(12.5).color(DIM));
                }
                _ => {
                    ui.label(RichText::new("   Sign in to see your tasks").size(12.5).color(DIM));
                }
            }
        });
    }

    fn overview_weather(&mut self, ui: &mut egui::Ui) {
        let (city, temp, sky, days, err) = {
            let w = self.weather.state.lock().unwrap();
            (w.city.clone(), w.temp, w.sky, w.days.clone(), w.error.clone())
        };
        let unit = if self.settings.weather_fahrenheit { "°F" } else { "°" };
        card(ui, 10.0, |ui| {
            let w = ui.available_width();
            let (row, resp) = ui.allocate_exact_size(vec2(w, 84.0), Sense::click());
            if resp.clicked() {
                self.settings.tab = Tab::Weather;
                self.mark_dirty();
            }
            let p = ui.painter();
            if let (Some(t), Some(s)) = (temp, sky) {
                draw_sky(p, s, pos2(row.left() + 12.0, row.top() + 14.0), 0.85);
                p.text(pos2(row.left() + 32.0, row.top() + 14.0), Align2::LEFT_CENTER, &city, FontId::proportional(14.5), CREAM);
                p.text(pos2(row.left() + 2.0, row.bottom() + 4.0), Align2::LEFT_BOTTOM, format!("{:.0}{unit}", t), FontId::proportional(44.0), CREAM);
                let x0 = row.left() + 116.0;
                p.line_segment([pos2(x0 - 10.0, row.top() + 6.0), pos2(x0 - 10.0, row.bottom() - 6.0)], Stroke::new(1.0, sep_line()));
                let n = 4usize;
                let slot = (row.right() - x0) / n as f32;
                for (i, d) in days.iter().skip(1).take(n).enumerate() {
                    let cx = x0 + slot * (i as f32 + 0.5);
                    p.text(pos2(cx, row.top() + 12.0), Align2::CENTER_CENTER, d.date.format("%a").to_string(), FontId::proportional(12.0), CREAM);
                    draw_sky(p, d.sky, pos2(cx, row.top() + 42.0), 0.8);
                    p.text(pos2(cx, row.bottom() - 8.0), Align2::CENTER_CENTER, format!("{:.0}°", d.max), FontId::proportional(12.5), CREAM);
                }
            } else {
                draw_icon(p, Icon::Cloud, pos2(row.left() + 14.0, row.top() + 16.0), DIM);
                let name = if city.is_empty() { self.settings.weather_city.clone() } else { city.clone() };
                p.text(pos2(row.left() + 34.0, row.top() + 16.0), Align2::LEFT_CENTER, name, FontId::proportional(14.5), CREAM);
                p.text(pos2(row.left() + 2.0, row.top() + 50.0), Align2::LEFT_CENTER, err.unwrap_or_else(|| "Loading the forecast…".into()), FontId::proportional(12.0), DIM);
            }
        });
    }

    fn overview_next_and_apps(&mut self, ui: &mut egui::Ui) {
        let (access, events) = {
            let c = self.cal.lock().unwrap();
            (c.access, c.events.clone())
        };
        let now = Local::now().timestamp();
        let today = Local::now().date_naive();
        let next = events
            .iter()
            .filter(|e| !e.all_day && e.end > now && Local.timestamp_opt(e.start, 0).single().map(|s| s.date_naive() == today).unwrap_or(false))
            .min_by_key(|e| e.start)
            .cloned();
        let unread = self.unread();
        let apps: Vec<(String, usize)> = self.app_order(&unread).into_iter().take(2).collect();
        card(ui, 8.0, |ui| {
            let w = ui.available_width();
            let (row, resp) = ui.allocate_exact_size(vec2(w, 38.0), Sense::click());
            if resp.hovered() {
                ui.painter().rect_filled(row, CornerRadius::same(10), hover_fill());
            }
            draw_icon(ui.painter(), Icon::Calendar, pos2(row.left() + 16.0, row.center().y), gold());
            let tr = Rect::from_min_max(pos2(row.left() + 36.0, row.top()), pos2(row.right() - 64.0, row.bottom()));
            let mut c = ui.new_child(UiBuilder::new().max_rect(tr).layout(Layout::left_to_right(Align::Center)));
            match &next {
                Some(e) => {
                    c.add(egui::Label::new(RichText::new(&e.title).size(13.5).color(CREAM)).truncate().selectable(false));
                    let when = if e.start <= now { "Now".to_string() } else { hm(e.start) };
                    ui.painter().text(pos2(row.right() - 10.0, row.center().y), Align2::RIGHT_CENTER, when, FontId::proportional(12.5), gold());
                }
                None => {
                    c.add(egui::Label::new(RichText::new("No more events today").size(13.0).color(DIM)).selectable(false));
                }
            }
            if resp.clicked() {
                match &next {
                    Some(e) => match &e.meeting {
                        Some(m) => mac::open_url(&m.url),
                        None => open_event(e, access != Access::Granted),
                    },
                    None => {
                        self.settings.tab = Tab::Calendar;
                        self.mark_dirty();
                    }
                }
            }
            for (b, count) in &apps {
                let sep = Rect::from_min_size(ui.cursor().min - vec2(0.0, 1.0), vec2(w, 1.0));
                row_sep(ui, sep, 36.0);
                let name = self.app_name(b);
                let (row, resp) = ui.allocate_exact_size(vec2(w, 38.0), Sense::click());
                if resp.hovered() {
                    ui.painter().rect_filled(row, CornerRadius::same(10), hover_fill());
                }
                self.paint_app_icon(ui, b, &name, Rect::from_center_size(pos2(row.left() + 16.0, row.center().y), vec2(24.0, 24.0)));
                ui.painter().text(pos2(row.left() + 36.0, row.center().y), Align2::LEFT_CENTER, &name, FontId::proportional(13.5), CREAM);
                chevron(ui.painter(), pos2(row.right() - 10.0, row.center().y), false, DIM);
                if *count > 0 {
                    badge(ui.painter(), pos2(row.right() - 34.0, row.center().y), *count);
                }
                if resp.clicked() {
                    self.settings.tab = Tab::Notifications;
                    if !self.settings.open_apps.contains(b) {
                        self.settings.open_apps.push(b.clone());
                    }
                    self.mark_dirty();
                }
            }
        });
    }

    // ------------------------------------------------------------------ now playing

    pub(super) fn media_tab(&mut self, ui: &mut egui::Ui) {
        if !self.settings.media_enabled {
            ui.add_space(30.0);
            ui.vertical_centered(|ui| {
                ui.label(RichText::new("Now playing is switched off").size(15.0).color(CREAM));
                if link(ui, "Turn it on in Settings ›", gold()).clicked() {
                    self.settings.tab = Tab::Settings;
                    self.settings_page = 2;
                }
            });
            return;
        }
        let track = self.media.state.lock().unwrap().track.clone();
        card(ui, 18.0, |ui| {
            let w = ui.available_width();
            let (row, _) = ui.allocate_exact_size(vec2(w, 200.0), Sense::hover());
            let art = Rect::from_min_size(row.min, vec2(200.0, 200.0));
            self.paint_art(ui, art);
            let x = art.right() + 24.0;
            match &track {
                Some(t) => {
                    let pos = if t.playing { t.position + t.at.elapsed().as_secs_f32() } else { t.position };
                    let p = ui.painter().clone();
                    p.text(pos2(x, row.top() + 8.0), Align2::LEFT_TOP, format!("via {}", t.source.label()).to_uppercase(), FontId::proportional(11.0), gold());
                    let tr = Rect::from_min_max(pos2(x, row.top() + 28.0), pos2(row.right(), row.top() + 100.0));
                    let mut c = ui.new_child(UiBuilder::new().max_rect(tr).layout(Layout::top_down(Align::Min)));
                    c.spacing_mut().item_spacing.y = 2.0;
                    c.add(egui::Label::new(RichText::new(&t.title).size(22.0).color(CREAM)).truncate().selectable(false));
                    c.add(egui::Label::new(RichText::new(&t.artist).size(14.5).color(DIM)).truncate().selectable(false));
                    if !t.album.is_empty() {
                        c.add(egui::Label::new(RichText::new(&t.album).size(12.5).color(FAINT)).truncate().selectable(false));
                    }
                    let bar = Rect::from_min_max(pos2(x, row.top() + 112.0), pos2(row.right() - 4.0, row.top() + 120.0));
                    progress(&p, bar, if t.duration > 0.0 { pos / t.duration } else { 0.0 });
                    p.text(pos2(x, row.top() + 134.0), Align2::LEFT_CENTER, mmss(pos), FontId::proportional(12.0), DIM);
                    p.text(pos2(row.right() - 4.0, row.top() + 134.0), Align2::RIGHT_CENTER, mmss(t.duration), FontId::proportional(12.0), DIM);
                    let center = pos2(x + (row.right() - x) / 2.0, row.top() + 174.0);
                    if let Some(cmd) = transport(ui, center, t.playing, 46.0, "media") {
                        self.send_media(cmd);
                    }
                    if t.playing {
                        ui.ctx().request_repaint_after(Duration::from_millis(500));
                    }
                }
                None => {
                    let p = ui.painter();
                    p.text(pos2(x, row.top() + 60.0), Align2::LEFT_CENTER, "Nothing playing", FontId::proportional(20.0), CREAM);
                    p.text(pos2(x, row.top() + 88.0), Align2::LEFT_CENTER, "Start something in Music, Spotify or your browser.", FontId::proportional(12.5), DIM);
                    p.text(pos2(x, row.top() + 108.0), Align2::LEFT_CENTER, "Spotify and Music are read directly; other players when macOS shares them.", FontId::proportional(11.5), FAINT);
                }
            }
        });
    }

    // ------------------------------------------------------------------ to do

    fn task_row(&mut self, ui: &mut egui::Ui, t: &Task, h: f32, full: bool) {
        let w = ui.available_width();
        let (row, resp) = ui.allocate_exact_size(vec2(w, h), Sense::click());
        if resp.hovered() {
            ui.painter().rect_filled(row, CornerRadius::same(10), hover_fill());
        }
        let cx = pos2(row.left() + 16.0, row.center().y);
        let cr = Rect::from_center_size(cx, vec2(22.0, 22.0));
        let cresp = ui.interact(cr, ui.id().with(("task", &t.id)), Sense::click()).on_hover_text(if t.done { "Mark as not done" } else { "Mark as done" });
        if t.done {
            ui.painter().circle_filled(cx, 9.5, gold());
            ui.painter().add(Shape::line(vec![cx + vec2(-4.0, 0.0), cx + vec2(-1.0, 3.0), cx + vec2(4.5, -3.0)], Stroke::new(1.8, ink())));
        } else {
            ui.painter().circle_stroke(cx, 9.5, Stroke::new(1.5, if cresp.hovered() { gold() } else { DIM }));
        }
        let right_w = if full { 130.0 } else { 6.0 };
        let tr = Rect::from_min_max(pos2(row.left() + 36.0, row.top()), pos2(row.right() - right_w, row.bottom()));
        let mut c = ui.new_child(UiBuilder::new().max_rect(tr).layout(Layout::left_to_right(Align::Center)));
        let mut txt = RichText::new(&t.title).size(if full { 14.5 } else { 13.5 }).color(if t.done { DIM } else { CREAM });
        if t.done {
            txt = txt.strikethrough();
        }
        c.add(egui::Label::new(txt).truncate().selectable(false));
        if full {
            if t.important {
                ui.painter().text(pos2(row.right() - 118.0, row.center().y), Align2::CENTER_CENTER, "!", FontId::proportional(15.0), gold());
            }
            let due = due_label(t);
            ui.painter().text(pos2(row.right() - 34.0, row.center().y), Align2::RIGHT_CENTER, if due.is_empty() { t.list_name.clone() } else { due }, FontId::proportional(12.5), DIM);
            let chev = pos2(row.right() - 14.0, row.center().y);
            ui.painter().circle_stroke(chev, 10.0, Stroke::new(1.0, card_line()));
            chevron(ui.painter(), chev + vec2(0.5, 0.0), false, DIM);
        }
        if cresp.clicked() {
            if self.screenshot.is_none() {
                let _ = self.todo_tx.send(todo::Cmd::SetDone { list_id: t.list_id.clone(), task_id: t.id.clone(), done: !t.done });
            }
            if let Some(x) = self.todo.lock().unwrap().tasks.iter_mut().find(|x| x.id == t.id) {
                x.done = !x.done;
            }
        } else if resp.clicked() && self.screenshot.is_none() {
            // Open To Do: the Mac app when it's installed, else the web app.
            if mac::app_name("com.microsoft.to-do-mac").is_some() {
                mac::open_bundle("com.microsoft.to-do-mac");
            } else {
                mac::open_url("https://to-do.office.com/tasks/");
            }
        }
    }

    pub(super) fn todo_tab(&mut self, ui: &mut egui::Ui) {
        let (status, tasks, account, loading, notice) = {
            let t = self.todo.lock().unwrap();
            (t.status.clone(), t.tasks.clone(), t.account.clone(), t.loading, t.notice.clone())
        };
        let shot = self.screenshot.is_some();
        match status.clone() {
            TodoStatus::NotSetUp => {
                card(ui, 16.0, |ui| {
                    section(ui, "MICROSOFT TO DO");
                    ui.label(RichText::new("Connect your Microsoft account to see and tick off your tasks here.").size(14.0).color(CREAM));
                    ui.label(RichText::new("Microsoft asks every app to be registered once: add its Client ID in Settings › Integrations.").size(12.5).color(DIM));
                    ui.add_space(6.0);
                    if gold_button(ui, "Open Integrations settings", 200.0).clicked() {
                        self.settings.tab = Tab::Settings;
                        self.settings_page = 2;
                    }
                });
                return;
            }
            TodoStatus::SignedOut | TodoStatus::Error(_) => {
                card(ui, 16.0, |ui| {
                    section(ui, "MICROSOFT TO DO");
                    if let TodoStatus::Error(e) = &status {
                        ui.label(RichText::new(e).size(12.5).color(WARN));
                        ui.add_space(4.0);
                    }
                    ui.label(RichText::new("Sign in with your Microsoft account to load your tasks.").size(14.0).color(CREAM));
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        if gold_button(ui, "Sign in with Microsoft", 180.0).clicked() && !shot {
                            let _ = self.todo_tx.send(todo::Cmd::SignIn);
                        }
                        if matches!(status, TodoStatus::Error(_)) && quiet_button(ui, "Try again").clicked() && !shot {
                            let _ = self.todo_tx.send(todo::Cmd::Refresh);
                        }
                    });
                });
                return;
            }
            TodoStatus::SigningIn { code, url } => {
                card(ui, 16.0, |ui| {
                    section(ui, "SIGN IN WITH MICROSOFT");
                    ui.label(RichText::new("Enter this code on the Microsoft page that just opened:").size(13.5).color(CREAM));
                    ui.add_space(4.0);
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(&code).size(30.0).color(gold()).monospace());
                        ui.add_space(10.0);
                        if quiet_button(ui, "Copy code").clicked() {
                            mac::pb_write_text(&code);
                            self.toast("Code copied");
                        }
                        if quiet_button(ui, "Open page again").clicked() {
                            mac::open_url(&url);
                        }
                    });
                    ui.label(RichText::new("BeheNotch keeps your sign-in in the macOS Keychain.").size(11.5).color(FAINT));
                });
                ui.ctx().request_repaint_after(Duration::from_secs(1));
                return;
            }
            TodoStatus::SignedIn => {}
        }
        let today = today_str();
        ui.horizontal(|ui| {
            let opts = vec!["Today".to_string(), "Important".to_string(), "Planned".to_string(), "All".to_string()];
            if let Some(i) = segmented(ui, "todo-view", 380.0, &opts, self.todo_view) {
                self.todo_view = i;
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if link(ui, "Refresh", gold()).clicked() && !shot {
                    let _ = self.todo_tx.send(todo::Cmd::Refresh);
                }
                if loading {
                    ui.add(egui::Spinner::new().size(12.0).color(gold()));
                }
                ui.label(RichText::new(account.clone()).size(11.5).color(FAINT));
            });
        });
        if let Some(n) = &notice {
            ui.label(RichText::new(n).size(12.0).color(WARN));
        }
        ui.add_space(10.0);
        let view = self.todo_view;
        let mut list: Vec<Task> = tasks
            .into_iter()
            .filter(|t| match view {
                0 => t.done || t.due.as_deref().map(|d| d <= today.as_str()).unwrap_or(false),
                1 => t.important,
                2 => t.due.is_some(),
                _ => true,
            })
            .collect();
        list.sort_by(|a, b| a.done.cmp(&b.done).then(a.due.cmp(&b.due)));
        let avail = ui.available_height();
        egui::ScrollArea::vertical().id_salt("todo").max_height((avail - 44.0).max(60.0)).auto_shrink([false, false]).show(ui, |ui| {
            card(ui, 6.0, |ui| {
                if list.is_empty() {
                    ui.add_space(12.0);
                    ui.vertical_centered(|ui| ui.label(RichText::new(if view == 0 { "Nothing due today" } else { "No tasks here" }).size(13.5).color(DIM)));
                    ui.add_space(12.0);
                }
                let n = list.len();
                for (i, t) in list.iter().enumerate() {
                    self.task_row(ui, t, 48.0, true);
                    if i + 1 < n {
                        let sep = Rect::from_min_size(ui.cursor().min - vec2(0.0, 1.0), vec2(ui.available_width(), 1.0));
                        row_sep(ui, sep, 36.0);
                    }
                }
            });
        });
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            let r = ui.add(egui::TextEdit::singleline(&mut self.todo_new).hint_text("Add a task").desired_width(ui.available_width() - 70.0));
            let enter = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            if (gold_button(ui, "Add", 56.0).clicked() || enter) && !self.todo_new.trim().is_empty() {
                if !shot {
                    let _ = self.todo_tx.send(todo::Cmd::Add { title: self.todo_new.trim().to_string() });
                }
                self.todo_new.clear();
            }
        });
    }

    // ------------------------------------------------------------------ weather

    pub(super) fn weather_tab(&mut self, ui: &mut egui::Ui) {
        let (city, temp, sky, days, err, source, loading) = {
            let w = self.weather.state.lock().unwrap();
            (w.city.clone(), w.temp, w.sky, w.days.clone(), w.error.clone(), w.source.clone(), w.loading)
        };
        let unit = if self.settings.weather_fahrenheit { "°F" } else { "°" };
        let fallback_city = self.settings.weather_city.clone();
        card(ui, 18.0, |ui| {
            let w = ui.available_width();
            let (row, _) = ui.allocate_exact_size(vec2(w, 200.0), Sense::hover());
            let p = ui.painter().clone();
            if let (Some(t), Some(s)) = (temp, sky) {
                draw_sky(&p, s, pos2(row.left() + 14.0, row.top() + 16.0), 1.0);
                p.text(pos2(row.left() + 40.0, row.top() + 16.0), Align2::LEFT_CENTER, &city, FontId::proportional(19.0), CREAM);
                p.text(pos2(row.left(), row.top() + 92.0), Align2::LEFT_CENTER, format!("{:.0}{unit}", t), FontId::proportional(78.0), CREAM);
                p.text(pos2(row.left() + 4.0, row.top() + 150.0), Align2::LEFT_CENTER, sky_label(s), FontId::proportional(14.0), DIM);
                if let Some(d0) = days.first() {
                    p.text(pos2(row.left() + 4.0, row.top() + 172.0), Align2::LEFT_CENTER, format!("H {:.0}°  L {:.0}°", d0.max, d0.min), FontId::proportional(13.0), DIM);
                }
                let x0 = row.left() + 210.0;
                p.line_segment([pos2(x0 - 16.0, row.top() + 10.0), pos2(x0 - 16.0, row.bottom() - 10.0)], Stroke::new(1.0, sep_line()));
                let n = 5usize;
                let slot = (row.right() - x0) / n as f32;
                for (i, d) in days.iter().skip(1).take(n).enumerate() {
                    let cx = x0 + slot * (i as f32 + 0.5);
                    p.text(pos2(cx, row.top() + 34.0), Align2::CENTER_CENTER, d.date.format("%a").to_string(), FontId::proportional(14.0), CREAM);
                    draw_sky(&p, d.sky, pos2(cx, row.top() + 86.0), 1.25);
                    p.text(pos2(cx, row.top() + 136.0), Align2::CENTER_CENTER, format!("{:.0}°", d.max), FontId::proportional(15.0), CREAM);
                    p.text(pos2(cx, row.top() + 158.0), Align2::CENTER_CENTER, format!("{:.0}°", d.min), FontId::proportional(13.0), FAINT);
                }
            } else {
                p.text(pos2(row.left(), row.top() + 40.0), Align2::LEFT_CENTER, if city.is_empty() { fallback_city.clone() } else { city.clone() }, FontId::proportional(19.0), CREAM);
                p.text(pos2(row.left(), row.top() + 70.0), Align2::LEFT_CENTER, err.clone().unwrap_or_else(|| "Loading the forecast…".into()), FontId::proportional(13.0), DIM);
            }
        });
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            ui.label(RichText::new(format!("Source: {}", if source.is_empty() { "—".to_string() } else { source.clone() })).size(11.5).color(FAINT));
            if let (Some(e), true) = (&err, temp.is_some()) {
                ui.label(RichText::new(format!("· {e}")).size(11.5).color(WARN));
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if link(ui, "Change city ›", gold()).clicked() {
                    self.settings.tab = Tab::Settings;
                    self.settings_page = 2;
                }
                if link(ui, "Refresh", gold()).clicked() {
                    self.weather.refresh();
                }
                if loading {
                    ui.add(egui::Spinner::new().size(12.0).color(gold()));
                }
            });
        });
    }

    // ------------------------------------------------------------------ screenshots

    pub(super) fn screenshots_tab(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        let shot_mode = self.screenshot.is_some();
        let (folder, shots, busy, msg, ocr) = {
            let mut s = self.shots.state.lock().unwrap();
            let msg = s.message.take();
            (s.folder.clone(), s.shots.clone(), s.busy.clone(), msg, s.ocr.clone())
        };
        if let Some(m) = msg {
            self.toast(m);
        }
        ui.horizontal(|ui| {
            for (label, kind) in [("Capture area", 0u8), ("Capture window", 1), ("Whole screen", 2)] {
                let b = if kind == 0 { gold_button(ui, label, 110.0) } else { quiet_button(ui, label) };
                if b.clicked() && !shot_mode {
                    self.expanded = false;
                    self.menu_hold = false;
                    self.shots.capture(kind, ctx.clone());
                }
            }
            if let Some(b) = &busy {
                ui.add(egui::Spinner::new().size(12.0).color(gold()));
                ui.label(RichText::new(b).size(12.0).color(DIM));
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let name = folder.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
                if link(ui, &format!("{name} ›"), gold()).on_hover_text("Show the folder in Finder").clicked() && !shot_mode {
                    mac::open(vec![folder.to_string_lossy().to_string()]);
                }
                ui.label(RichText::new("Saved in").size(11.5).color(FAINT));
            });
        });
        ui.add_space(10.0);
        // Textures of pictures no longer listed are released.
        self.shot_tex.retain(|p, _| shots.iter().any(|x| &x.path == p));
        let thumbs: Vec<(PathBuf, (u32, u32, Vec<u8>))> = {
            let s = self.shots.state.lock().unwrap();
            shots.iter().filter(|x| !self.shot_tex.contains_key(&x.path)).filter_map(|x| s.thumbs.get(&x.path).map(|t| (x.path.clone(), t.clone()))).collect()
        };
        for (p, (w, h, px)) in thumbs {
            let ci = egui::ColorImage::from_rgba_unmultiplied([w as usize, h as usize], &px);
            let tex = ctx.load_texture(format!("shot-{}", p.display()), ci, egui::TextureOptions::LINEAR);
            self.shot_tex.insert(p, tex);
        }
        egui::ScrollArea::vertical().id_salt("shots").auto_shrink([false, false]).show(ui, |ui| {
            if let Some((path, text)) = &ocr {
                if !text.trim().is_empty() {
                    let mut close = false;
                    card(ui, 12.0, |ui| {
                        ui.horizontal(|ui| {
                            ui.label(RichText::new("TEXT IN THE PICTURE").size(11.0).color(gold()));
                            ui.label(RichText::new(path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default()).size(11.0).color(FAINT));
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                if quiet_button(ui, "Close").clicked() {
                                    close = true;
                                }
                                if quiet_button(ui, "Copy").clicked() {
                                    mac::pb_write_text(text);
                                    self.toast("Text copied");
                                }
                            });
                        });
                        egui::ScrollArea::vertical().id_salt("ocr").max_height(90.0).show(ui, |ui| {
                            ui.add(egui::Label::new(RichText::new(text).size(12.5).color(CREAM)).wrap());
                        });
                    });
                    if close {
                        self.shots.state.lock().unwrap().ocr = None;
                    }
                    ui.add_space(10.0);
                }
            }
            if shots.is_empty() {
                card(ui, 16.0, |ui| {
                    ui.vertical_centered(|ui| {
                        ui.label(RichText::new("No screenshots yet").size(14.0).color(CREAM));
                        ui.label(RichText::new("Take one with the buttons above, or with Shift-Command-4.").size(12.5).color(DIM));
                    });
                });
                return;
            }
            let cols = 4usize;
            let gap = 10.0;
            let tw = (ui.available_width() - gap * (cols as f32 - 1.0)) / cols as f32;
            let th = tw * 0.62 + 22.0;
            for chunk in shots.chunks(cols) {
                let (row, _) = ui.allocate_exact_size(vec2(ui.available_width(), th), Sense::hover());
                for (i, s) in chunk.iter().enumerate() {
                    let r = Rect::from_min_size(pos2(row.left() + i as f32 * (tw + gap), row.top()), vec2(tw, th - 22.0));
                    let resp = ui.interact(r, ui.id().with(("shot", &s.path)), Sense::hover());
                    ui.painter().rect_filled(r, CornerRadius::same(10), card_fill());
                    if let Some(tex) = self.shot_tex.get(&s.path) {
                        let sz = tex.size_vec2();
                        let k = (r.width() / sz.x).min(r.height() / sz.y);
                        egui::Image::new(tex).corner_radius(8).paint_at(ui, Rect::from_center_size(r.center(), sz * k));
                    } else {
                        draw_icon(ui.painter(), Icon::Picture, r.center(), FAINT);
                    }
                    ui.painter().rect_stroke(r, CornerRadius::same(10), Stroke::new(1.0, card_line()), StrokeKind::Inside);
                    ui.painter().text(pos2(r.left() + 2.0, r.bottom() + 11.0), Align2::LEFT_CENTER, ago(s.modified), FontId::proportional(11.5), FAINT);
                    let pointer_in = ui.input(|inp| inp.pointer.hover_pos()).map(|p| r.contains(p)).unwrap_or(false);
                    if resp.hovered() || pointer_in {
                        ui.painter().rect_filled(r, CornerRadius::same(10), Color32::from_rgba_unmultiplied(10, 8, 6, 150));
                        let bw = (r.width() - 16.0) / 3.0;
                        for (j, (label, act)) in [("Open", 0), ("Copy", 1), ("Text", 2)].iter().enumerate() {
                            let br = Rect::from_min_size(pos2(r.left() + 4.0 + j as f32 * (bw + 4.0), r.center().y - 13.0), vec2(bw, 26.0));
                            let tip = match act {
                                0 => "Open in Preview",
                                1 => "Copy the picture",
                                _ => "Read the text and copy it",
                            };
                            let bresp = ui.interact(br, ui.id().with(("shot-act", &s.path, *act)), Sense::click()).on_hover_text(tip);
                            ui.painter().rect_filled(br, CornerRadius::same(8), if bresp.hovered() { gold() } else { Color32::from_rgba_unmultiplied(255, 236, 214, 40) });
                            ui.painter().text(br.center(), Align2::CENTER_CENTER, *label, FontId::proportional(12.0), if bresp.hovered() { ink() } else { CREAM });
                            if bresp.clicked() && !shot_mode {
                                match act {
                                    0 => mac::open(vec![s.path.to_string_lossy().to_string()]),
                                    1 => {
                                        if let Ok(img) = image::open(&s.path) {
                                            let mut png = Vec::new();
                                            if img.write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png).is_ok() {
                                                mac::pb_write_png(&png);
                                                self.toast("Picture copied");
                                            }
                                        }
                                    }
                                    _ => self.shots.ocr(s.path.clone(), ctx.clone()),
                                }
                            }
                        }
                    }
                }
                ui.add_space(6.0);
            }
        });
    }

    // ------------------------------------------------------------------ reminders (own notifications)

    pub(super) fn check_reminders(&mut self) {
        if !bundle::is_bundled() {
            return;
        }
        if self.last_reminder_check.map(|t| t.elapsed() < Duration::from_secs(20)).unwrap_or(false) {
            return;
        }
        self.last_reminder_check = Some(Instant::now());
        let now = Local::now().timestamp();
        if self.settings.meeting_reminders {
            let lead = self.settings.reminder_minutes.clamp(1, 60) as i64 * 60;
            let (access, events) = {
                let c = self.cal.lock().unwrap();
                (c.access, c.events.clone())
            };
            if access == Access::Granted {
                for e in events.iter().filter(|e| !e.all_day && e.start > now && e.start - now <= lead) {
                    let key = format!("ev-{}-{}", e.id, e.start);
                    if self.reminded.insert(key.clone()) {
                        let mins = ((e.start - now) as f32 / 60.0).ceil() as i64;
                        let body = match &e.meeting {
                            Some(m) => format!("Starts in {mins} min · click to join on {}", m.service),
                            None => format!("Starts in {mins} min, at {}", hm(e.start)),
                        };
                        let url = e.meeting.as_ref().map(|m| m.url.clone()).unwrap_or_else(|| format!("ical://ekevent/{}?method=show&options=more", e.id));
                        mac::notify(&key, &e.title, &body, &url);
                    }
                }
            }
        }
        if self.settings.todo_reminders && Local::now().format("%H").to_string().as_str() >= "09" {
            let today = today_str();
            let key = format!("todo-{today}");
            let due: Vec<String> = {
                let t = self.todo.lock().unwrap();
                if t.status != TodoStatus::SignedIn {
                    Vec::new()
                } else {
                    t.tasks.iter().filter(|x| !x.done && x.due.as_deref().map(|d| d <= today.as_str()).unwrap_or(false)).map(|x| x.title.clone()).collect()
                }
            };
            if !due.is_empty() && self.reminded.insert(key.clone()) {
                let title = if due.len() == 1 { "1 task due today".to_string() } else { format!("{} tasks due today", due.len()) };
                mac::notify(&key, &title, &due.iter().take(3).cloned().collect::<Vec<_>>().join(" · "), "");
            }
        }
    }

    // ------------------------------------------------------------------ settings

    fn apply_integrations(&mut self) {
        if self.screenshot.is_some() {
            return;
        }
        self.weather.configure(weather_config(&self.settings));
        let _ = self.todo_tx.send(todo::Cmd::Configure { client_id: self.todo_saved.0.clone(), tenant: self.todo_saved.1.clone() });
        *self.media.enabled.lock().unwrap() = self.settings.media_enabled;
        self.shots.set_folder(&self.settings.shots_folder);
        clipboard::ENABLED.store(self.settings.clipboard_enabled, Ordering::Relaxed);
    }

    pub(super) fn settings_tab(&mut self, ui: &mut egui::Ui) {
        let opts: Vec<String> = ["General", "Appearance", "Integrations", "Alerts", "Transcription"].iter().map(|s| s.to_string()).collect();
        let w = ui.available_width();
        if let Some(i) = segmented(ui, "settings-page", w, &opts, self.settings_page) {
            self.settings_page = i;
        }
        ui.add_space(10.0);
        let page = self.settings_page;
        egui::ScrollArea::vertical().id_salt(("settings", page)).auto_shrink([false, false]).show(ui, |ui| match page {
            0 => self.settings_general(ui),
            1 => self.settings_appearance(ui),
            2 => self.settings_integrations(ui),
            3 => self.settings_alerts(ui),
            _ => self.settings_transcription(ui),
        });
    }

    /// Two side-by-side columns; each closure gets the app and its column.
    pub(super) fn two_columns<A, B>(&mut self, ui: &mut egui::Ui, left: impl FnOnce(&mut Self, &mut egui::Ui) -> A, right: impl FnOnce(&mut Self, &mut egui::Ui) -> B) -> (A, B) {
        let body = ui.available_width();
        let gap = 12.0;
        let col_w = (body - gap) / 2.0;
        let top = ui.cursor().min;
        let mut l = ui.new_child(UiBuilder::new().max_rect(Rect::from_min_size(top, vec2(col_w, 4000.0))).layout(Layout::top_down(Align::Min)));
        let a = left(self, &mut l);
        let mut r = ui.new_child(UiBuilder::new().max_rect(Rect::from_min_size(pos2(top.x + col_w + gap, top.y), vec2(col_w, 4000.0))).layout(Layout::top_down(Align::Min)));
        let b = right(self, &mut r);
        let bottom = l.min_rect().bottom().max(r.min_rect().bottom());
        ui.advance_cursor_after_rect(Rect::from_min_max(top, pos2(top.x + body, bottom)));
        (a, b)
    }

    fn settings_general(&mut self, ui: &mut egui::Ui) {
        let shot = self.screenshot.is_some();
        let col_w = (ui.available_width() - 12.0) / 2.0;
        let (changed, _) = self.two_columns(
            ui,
            |me, ui| {
                let mut changed = false;
                card(ui, 14.0, |ui| {
                    section(ui, "STARTUP");
                    match me.login_item {
                        Some(on) => {
                            let mut v = on;
                            if ui.checkbox(&mut v, RichText::new("Open BeheNotch at login").size(13.0).color(CREAM)).changed() && !shot {
                                mac::set_login_item(v);
                                me.login_item = mac::login_item();
                            }
                        }
                        None => {
                            ui.label(RichText::new("Open at login works once BeheNotch is installed in Applications.").size(12.0).color(DIM));
                        }
                    }
                });
                ui.add_space(10.0);
                card(ui, 14.0, |ui| {
                    section(ui, "VERSIONS");
                    if bundle::is_dev() {
                        ui.label(RichText::new("This is BeheNotch DEV — the version being built in the project.").size(13.0).color(CREAM));
                        ui.label(RichText::new(format!("Built {}", bundle::BUILT)).size(11.5).color(FAINT));
                        ui.add_space(4.0);
                        let confirming = me.promote_confirm.map(|t| t.elapsed() < Duration::from_secs(5)).unwrap_or(false);
                        let label = if confirming { "Click again to replace BeheNotch in Applications" } else { "Update BeheNotch in Applications" };
                        if gold_button(ui, label, 220.0).clicked() && !shot {
                            if confirming {
                                me.promote_confirm = None;
                                me.promote();
                            } else {
                                me.promote_confirm = Some(Instant::now());
                            }
                        }
                        if !bundle::is_bundled() && !shot {
                            if quiet_button(ui, "Open the BeheNotch DEV app (full permissions)").clicked() {
                                if let Err(e) = bundle::open_dev_app() {
                                    me.install_error = Some(e);
                                }
                            }
                        }
                        ui.label(
                            RichText::new("Both copies can run together: BeheNotch opens on a normal hover, DEV opens when you hover holding ⌥ (Option). Each keeps its own settings and sign-ins.")
                                .size(11.0)
                                .color(FAINT),
                        );
                        if let Some(e) = &me.install_error {
                            ui.label(RichText::new(e).size(12.0).color(RED));
                        }
                        if confirming {
                            ui.ctx().request_repaint_after(Duration::from_millis(500));
                        }
                    } else {
                        ui.label(RichText::new("This is BeheNotch in Applications.").size(13.0).color(CREAM));
                        ui.label(RichText::new(format!("Built {} · updated from BeheNotch DEV", bundle::BUILT)).size(11.5).color(FAINT));
                    }
                });
                ui.add_space(10.0);
                card(ui, 14.0, |ui| {
                    section(ui, "LIVE TRANSCRIPTION");
                    ui.label(RichText::new("Meetings are transcribed with AssemblyAI in the EU, with speaker labels and the language of each turn.").size(12.0).color(CREAM));
                    if link(ui, "Transcription settings ›", gold()).clicked() {
                        me.settings_page = 4;
                    }
                });
                ui.add_space(10.0);
                card(ui, 14.0, |ui| {
                    section(ui, "CLIPBOARD HISTORY");
                    if ui.checkbox(&mut me.settings.clipboard_enabled, RichText::new("Keep a history of what I copy").size(13.0).color(CREAM)).changed() {
                        changed = true;
                    }
                    ui.label(RichText::new("50 latest items, 5 pins. Passwords from password managers are skipped.").size(11.5).color(FAINT));
                    if quiet_button(ui, "Clear history (keeps pins)").clicked() && !shot {
                        me.clip.lock().unwrap().clear_unpinned();
                        me.toast("Clipboard history cleared");
                    }
                });
                changed
            },
            |me, ui| {
                card(ui, 14.0, |ui| {
                    section(ui, "PERMISSIONS");
                    for (label, url) in [
                        ("Calendars", "x-apple.systempreferences:com.apple.preference.security?Privacy_Calendars"),
                        ("Full Disk Access (notifications)", "x-apple.systempreferences:com.apple.preference.security?Privacy_AllFiles"),
                        ("Microphone", "x-apple.systempreferences:com.apple.preference.security?Privacy_Microphone"),
                        ("Speech Recognition", "x-apple.systempreferences:com.apple.preference.security?Privacy_SpeechRecognition"),
                        ("Screen Recording (screenshots)", "x-apple.systempreferences:com.apple.preference.security?Privacy_ScreenCapture"),
                        ("Automation (Music, Spotify, Mail)", "x-apple.systempreferences:com.apple.preference.security?Privacy_Automation"),
                        ("Notifications", "x-apple.systempreferences:com.apple.Notifications-Settings.extension"),
                    ] {
                        if nav_row(ui, label) && !shot {
                            mac::open_url(url);
                        }
                    }
                });
                ui.add_space(10.0);
                card(ui, 12.0, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(format!("{} {}", bundle::name(), env!("CARGO_PKG_VERSION"))).size(12.5).color(DIM));
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if quiet_button(ui, &format!("Quit {}", bundle::name())).clicked() && !shot {
                                store::save_settings(&me.dir, &me.settings);
                                me.tr.send(transcribe::service::Cmd::Stop);
                                std::thread::sleep(Duration::from_millis(1500));
                                std::process::exit(0);
                            }
                        });
                    });
                });
            },
        );
        if changed {
            self.mark_dirty();
            self.apply_integrations();
        }
    }

    fn settings_appearance(&mut self, ui: &mut egui::Ui) {
        let col_w = (ui.available_width() - 12.0) / 2.0;
        let (a, b) = self.two_columns(
            ui,
            |me, ui| {
                let mut changed = false;
                card(ui, 14.0, |ui| {
                    ui.spacing_mut().slider_width = col_w - 120.0;
                    section(ui, "PANEL");
                    ui.label(RichText::new("Transparency").size(13.0).color(CREAM));
                    let mut see = ((1.0 - me.settings.opacity) * 100.0).round();
                    if ui.add(egui::Slider::new(&mut see, 0.0..=50.0).suffix(" %").fixed_decimals(0)).changed() {
                        me.settings.opacity = 1.0 - see / 100.0;
                        changed = true;
                    }
                    ui.add_space(4.0);
                    ui.label(RichText::new("Open after hovering for").size(13.0).color(CREAM));
                    if ui.add(egui::Slider::new(&mut me.settings.hover_delay, 0.2..=2.0).step_by(0.1).fixed_decimals(1).suffix(" s")).changed() {
                        changed = true;
                    }
                });
                ui.add_space(10.0);
                card(ui, 14.0, |ui| {
                    section(ui, "ACCENT COLOUR");
                    ui.horizontal_wrapped(|ui| {
                        for (i, a) in ACCENTS.iter().enumerate() {
                            if swatch(ui, rgb(a.1), me.settings.accent == i, a.0) {
                                me.settings.accent = i;
                                ACCENT.store(i, Ordering::Relaxed);
                                changed = true;
                            }
                        }
                    });
                    ui.add_space(6.0);
                    section(ui, "PANEL TINT");
                    ui.horizontal_wrapped(|ui| {
                        for (i, t) in TINTS.iter().enumerate() {
                            if swatch(ui, rgb(t.2), me.settings.tint == i, t.0) {
                                me.settings.tint = i;
                                TINT.store(i, Ordering::Relaxed);
                                changed = true;
                            }
                        }
                    });
                });
                changed
            },
            |me, ui| {
                let mut changed = false;
                card(ui, 14.0, |ui| {
                    section(ui, "TABS TO SHOW");
                    for t in Tab::ALL.iter().filter(|t| t.optional()) {
                        let mut on = !me.settings.hidden_tabs.contains(t);
                        if ui.checkbox(&mut on, RichText::new(t.label()).size(13.0).color(CREAM)).changed() {
                            if on {
                                me.settings.hidden_tabs.retain(|x| x != t);
                            } else {
                                me.settings.hidden_tabs.push(*t);
                            }
                            changed = true;
                        }
                    }
                });
                changed
            },
        );
        if a || b {
            self.mark_dirty();
        }
    }

    fn settings_integrations(&mut self, ui: &mut egui::Ui) {
        let shot = self.screenshot.is_some();
        let col_w = (ui.available_width() - 12.0) / 2.0;
        let fw = col_w - 30.0;
        if self.wk_key_saved.is_none() {
            self.wk_key_saved = Some(!shot && mac::keychain_get(weather::KC_WEATHERKIT_KEY).is_some());
        }
        let (a, b) = self.two_columns(
            ui,
            |me, ui| {
                let mut apply = false;
                let status = me.todo.lock().unwrap().status.clone();
                card(ui, 14.0, |ui| {
                    section(ui, "MICROSOFT TO DO · MICROSOFT GRAPH");
                    let saved = !me.todo_saved.0.is_empty();
                    ui.label(RichText::new("Application (client) ID").size(12.0).color(DIM));
                    let hint = if saved { "Saved in the Keychain — paste to replace" } else { "00000000-0000-0000-0000-000000000000" };
                    ui.add(egui::TextEdit::singleline(&mut me.todo_id_input).hint_text(hint).desired_width(fw).password(true));
                    field(ui, "Tenant (common, organizations or your tenant ID)", &mut me.todo_tenant_input, "common", fw);
                    ui.add_space(4.0);
                    ui.horizontal(|ui| {
                        let typed = !me.todo_id_input.trim().is_empty();
                        let tenant_changed = me.todo_tenant_input.trim() != me.todo_saved.1;
                        if quiet_button(ui, "Save").clicked() && !shot && (typed || (saved && tenant_changed)) {
                            let id = if typed { me.todo_id_input.trim().to_string() } else { me.todo_saved.0.clone() };
                            let tenant = if me.todo_tenant_input.trim().is_empty() { "common".to_string() } else { me.todo_tenant_input.trim().to_string() };
                            if todo::save_config(&id, &tenant) {
                                me.todo_saved = (id, tenant);
                                me.todo_id_input.clear();
                                me.toast("Saved in the Keychain");
                                apply = true;
                            }
                        }
                        if saved && quiet_button(ui, "Remove").clicked() && !shot {
                            todo::save_config("", "");
                            me.todo_saved = (String::new(), "common".into());
                            me.todo_tenant_input = "common".into();
                            let _ = me.todo_tx.send(todo::Cmd::SignOut);
                            apply = true;
                        }
                        match &status {
                            TodoStatus::SignedIn => {
                                ui.label(RichText::new("Signed in").size(12.0).color(gold()));
                                if quiet_button(ui, "Sign out").clicked() && !shot {
                                    let _ = me.todo_tx.send(todo::Cmd::SignOut);
                                }
                            }
                            _ => {
                                if saved && gold_button(ui, "Sign in", 70.0).clicked() && !shot {
                                    let _ = me.todo_tx.send(todo::Cmd::Configure { client_id: me.todo_saved.0.clone(), tenant: me.todo_saved.1.clone() });
                                    let _ = me.todo_tx.send(todo::Cmd::SignIn);
                                    me.settings.tab = Tab::Todo;
                                }
                            }
                        }
                    });
                    ui.label(
                        RichText::new(if saved {
                            "Application ID and tenant are saved in the macOS Keychain, like your sign-in."
                        } else {
                            "Register an app in Azure Portal › App registrations, allow public client flows and add the delegated permission Tasks.ReadWrite. The ID, tenant and sign-in are kept in the macOS Keychain."
                        })
                            .size(11.0)
                            .color(FAINT),
                    );
                    if link(ui, "Open Azure app registrations ›", gold()).clicked() && !shot {
                        mac::open_url("https://portal.azure.com/#view/Microsoft_AAD_RegisteredApps/ApplicationsListBlade");
                    }
                });
                ui.add_space(10.0);
                card(ui, 14.0, |ui| {
                    section(ui, "NOW PLAYING · MEDIAREMOTE / MUSIC / SPOTIFY");
                    if ui.checkbox(&mut me.settings.media_enabled, RichText::new("Show what's playing and the controls").size(13.0).color(CREAM)).changed() {
                        apply = true;
                    }
                    ui.label(RichText::new("Reads macOS's media service, plus Spotify and Music directly when they're open (macOS asks once).").size(11.0).color(FAINT));
                });
                ui.add_space(10.0);
                card(ui, 14.0, |ui| {
                    section(ui, "SCREENSHOTS · SCREENCAPTUREKIT + VISION");
                    field(ui, "Folder (empty = where macOS saves screenshots)", &mut me.settings.shots_folder, "~/Desktop", fw);
                    ui.horizontal(|ui| {
                        if quiet_button(ui, "Save").clicked() {
                            if let Some(rest) = me.settings.shots_folder.strip_prefix("~/").map(|s| s.to_string()) {
                                let home = std::env::var("HOME").unwrap_or_default();
                                me.settings.shots_folder = format!("{home}/{rest}");
                            }
                            apply = true;
                        }
                        if quiet_button(ui, "Use macOS's folder").clicked() {
                            me.settings.shots_folder.clear();
                            apply = true;
                        }
                    });
                    ui.label(RichText::new("Text in pictures is read in Italian and English, on this Mac.").size(11.0).color(FAINT));
                });
                apply
            },
            |me, ui| {
                let mut apply = false;
                card(ui, 14.0, |ui| {
                    section(ui, "WEATHER");
                    let sel = me.settings.weather_provider.min(1);
                    if let Some(i) = segmented(ui, "wx-provider", fw, &["Open-Meteo (free)".to_string(), "Apple WeatherKit".to_string()], sel) {
                        me.settings.weather_provider = i;
                        apply = true;
                    }
                    ui.add_space(4.0);
                    field(ui, "City", &mut me.settings.weather_city, "e.g. Milano", fw);
                    ui.horizontal(|ui| {
                        if ui.checkbox(&mut me.settings.weather_fahrenheit, RichText::new("Fahrenheit").size(13.0).color(CREAM)).changed() {
                            apply = true;
                        }
                        if quiet_button(ui, "Save").clicked() {
                            apply = true;
                        }
                    });
                    if me.settings.weather_provider == 1 {
                        ui.add_space(4.0);
                        ui.label(RichText::new("WeatherKit needs an Apple Developer key (developer.apple.com › Keys, with WeatherKit enabled).").size(11.0).color(FAINT));
                        field(ui, "Team ID", &mut me.settings.wk_team_id, "ABCDE12345", fw);
                        field(ui, "Key ID", &mut me.settings.wk_key_id, "XYZ987ABCD", fw);
                        field(ui, "Service ID", &mut me.settings.wk_service_id, "com.example.weather", fw);
                        ui.label(RichText::new("Private key (contents of the .p8 file)").size(12.0).color(DIM));
                        let hint = if me.wk_key_saved == Some(true) { "Saved in the Keychain — paste to replace" } else { "-----BEGIN PRIVATE KEY-----" };
                        ui.add(egui::TextEdit::multiline(&mut me.wk_key_input).hint_text(hint).desired_rows(2).desired_width(fw).password(true));
                        ui.horizontal(|ui| {
                            if quiet_button(ui, "Save key").clicked() && !shot && !me.wk_key_input.trim().is_empty() {
                                if mac::keychain_set(weather::KC_WEATHERKIT_KEY, me.wk_key_input.trim()) {
                                    me.wk_key_saved = Some(true);
                                    me.toast("Key saved in the Keychain");
                                }
                                me.wk_key_input.clear();
                                apply = true;
                            }
                            if me.wk_key_saved == Some(true) && quiet_button(ui, "Remove key").clicked() && !shot {
                                mac::keychain_set(weather::KC_WEATHERKIT_KEY, "");
                                me.wk_key_saved = Some(false);
                            }
                            let saved = me.wk_key_saved == Some(true);
                            ui.label(RichText::new(if saved { "Key saved" } else { "No key yet" }).size(11.5).color(if saved { gold() } else { FAINT }));
                        });
                    }
                    if let Some(e) = me.weather.state.lock().unwrap().error.clone() {
                        ui.label(RichText::new(e).size(11.5).color(WARN));
                    }
                });
                ui.add_space(10.0);
                card(ui, 14.0, |ui| {
                    section(ui, "NOTIFICATIONS FROM OTHER APPS");
                    ui.label(RichText::new("Outlook, Teams and other apps' notifications are read from Notification Center, which needs Full Disk Access.").size(11.5).color(DIM));
                    if link(ui, "Open Full Disk Access ›", gold()).clicked() && !shot {
                        mac::open_url("x-apple.systempreferences:com.apple.preference.security?Privacy_AllFiles");
                    }
                });
                apply
            },
        );
        if a || b {
            self.mark_dirty();
            self.apply_integrations();
        }
    }

    fn settings_alerts(&mut self, ui: &mut egui::Ui) {
        let shot = self.screenshot.is_some();
        let col_w = (ui.available_width() - 12.0) / 2.0;
        let (changed, _) = self.two_columns(
            ui,
            |me, ui| {
                let mut changed = false;
                card(ui, 14.0, |ui| {
                    ui.spacing_mut().slider_width = col_w - 120.0;
                    section(ui, "MEETING REMINDERS");
                    if ui.checkbox(&mut me.settings.meeting_reminders, RichText::new("Remind me before meetings").size(13.0).color(CREAM)).changed() {
                        changed = true;
                    }
                    ui.label(RichText::new("Minutes before").size(12.5).color(DIM));
                    if ui.add(egui::Slider::new(&mut me.settings.reminder_minutes, 1..=30).suffix(" min")).changed() {
                        changed = true;
                    }
                    ui.label(RichText::new("Clicking the alert joins the call (Teams, Zoom, Meet, Webex) or opens the event.").size(11.0).color(FAINT));
                });
                ui.add_space(10.0);
                card(ui, 14.0, |ui| {
                    section(ui, "MICROSOFT TO DO");
                    if ui.checkbox(&mut me.settings.todo_reminders, RichText::new("Tell me each morning what's due today").size(13.0).color(CREAM)).changed() {
                        changed = true;
                    }
                });
                changed
            },
            |_me, ui| {
                card(ui, 14.0, |ui| {
                    section(ui, "BEHENOTCH ALERTS · USERNOTIFICATIONS");
                    let state = if shot {
                        "Allowed"
                    } else if !bundle::is_bundled() {
                        "Available in the installed app"
                    } else {
                        match mac::notify_allowed() {
                            Some(true) => "Allowed",
                            Some(false) => "Turned off in System Settings",
                            None => "Waiting for macOS",
                        }
                    };
                    ui.label(RichText::new(state).size(13.0).color(CREAM));
                    ui.horizontal(|ui| {
                        if quiet_button(ui, "Send a test alert").clicked() && !shot && bundle::is_bundled() {
                            mac::notify("test", "BeheNotch", "Alerts are working.", "");
                        }
                        if quiet_button(ui, "Notification settings").clicked() && !shot {
                            mac::open_url("x-apple.systempreferences:com.apple.Notifications-Settings.extension");
                        }
                    });
                });
            },
        );
        if changed {
            self.mark_dirty();
        }
    }
}
