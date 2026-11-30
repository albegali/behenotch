//! Live meeting transcription in the notch: controls, live transcript, meeting prompts,
//! the one-line view under the collapsed notch, and its settings page.

use super::panels::{field, section};
use super::*;
use crate::transcribe::config as tcfg;
use crate::transcribe::detect;
use crate::transcribe::model::{hms, Entry};
use crate::transcribe::service::{Cmd as TrCmd, StartConfig, Status as TrStatus, Trigger};
use crate::transcribe::usage::{month_key, Budget};

const SPEAKER_COLORS: [[u8; 3]; 8] = [
    [120, 170, 230],
    [236, 160, 110],
    [150, 200, 140],
    [214, 140, 200],
    [235, 205, 110],
    [130, 210, 210],
    [200, 150, 120],
    [170, 160, 230],
];

const PRIVACY_MIC: &str = "x-apple.systempreferences:com.apple.preference.security?Privacy_Microphone";
const PRIVACY_AUDIO: &str = "x-apple.systempreferences:com.apple.preference.security?Privacy_ScreenCapture";

fn speaker_color(i: usize) -> Color32 {
    let c = SPEAKER_COLORS[i % SPEAKER_COLORS.len()];
    Color32::from_rgb(c[0], c[1], c[2])
}

pub(super) fn sample_transcript() -> crate::transcribe::model::Transcript {
    use crate::transcribe::model::{Entry, FinalTurn, Partial, Transcript};
    let mut t = Transcript::default();
    let turns = [
        ("A", "it", 0.96, 4_000, "Buongiorno a tutti, iniziamo con gli aggiornamenti della settimana."),
        ("B", "en", 0.94, 11_500, "Morning! Quick update from the London team: the pilot went live on Monday."),
        ("A", "it", 0.91, 19_800, "Ottimo. Avete già i primi numeri sull'adozione?"),
        ("B", "en", 0.42, 26_300, "Yes, around forty active users so far — I'll share the dashboard."),
    ];
    for (i, (sp, lang, conf, at, text)) in turns.iter().enumerate() {
        let source = if *sp == "A" { crate::transcribe::model::Source::Mic } else { crate::transcribe::model::Source::System };
        let sp = &if *sp == "A" { crate::transcribe::model::ME } else { *sp };
        if !t.speakers.iter().any(|(l, _)| l == sp) {
            let name = if *sp == crate::transcribe::model::ME { "Me".to_string() } else { format!("Speaker {sp}") };
            t.speakers.push((sp.to_string(), name));
        }
        t.entries.push_back(Entry::Turn(FinalTurn {
            key: (0, i as i64),
            turn_order: i as i64,
            source,
            speaker: sp.to_string(),
            language: Some(lang.to_string()),
            language_confidence: Some(*conf),
            start_ms: *at,
            end_ms: at + 4_000,
            text: text.to_string(),
        }));
    }
    t.speakers[1].1 = "Giulia".into();
    t.languages = vec!["it".into(), "en".into()];
    t.partials = vec![Partial {
        key: (0, 4),
        source: crate::transcribe::model::Source::Mic,
        speaker: Some(crate::transcribe::model::ME.into()),
        text: "Perfetto, allora passiamo al budget del".into(),
        start_ms: 33_000,
    }];
    t
}

impl NotchApp {
    fn budget_state(&self) -> (Budget, f64, f64) {
        let month = month_key(Local::now());
        let u = self.tr.usage.lock().unwrap();
        (u.budget(&month, self.settings.tr_rate, self.settings.tr_budget), u.hours(&month), u.cost(&month, self.settings.tr_rate))
    }

    pub(super) fn current_event_title(&self) -> Option<String> {
        let now = Local::now().timestamp();
        let c = self.cal.lock().unwrap();
        if c.access != Access::Granted {
            return None;
        }
        c.events.iter().filter(|e| !e.all_day && e.start <= now + 300 && e.end > now).min_by_key(|e| (e.start - now).abs()).map(|e| e.title.clone())
    }

    /// All the checks before opening a connection; the reason when it can't start.
    pub(super) fn start_transcription(&mut self, trigger: Trigger) {
        if self.screenshot.is_some() {
            return;
        }
        self.tr_error = None;
        if !bundle::is_bundled() {
            self.tr_error = Some("Live transcription works in the installed BeheNotch app, so macOS can ask for microphone and system-audio permission.".into());
            return;
        }
        let Some(key) = mac::keychain_get(tcfg::KEYCHAIN_ACCOUNT) else {
            self.tr_error = Some("Add your AssemblyAI API key in Settings › Transcription.".into());
            return;
        };
        if !self.settings.tr_optout_confirmed {
            self.tr_error = Some("Confirm in Settings › Transcription that your AssemblyAI account is opted out of model training (needed for zero retention).".into());
            return;
        }
        let (budget, _, cost) = self.budget_state();
        if budget == Budget::Reached && !self.tr_budget_override {
            self.tr_error = Some(format!("This month's transcription budget (${:.2}) is used up (${cost:.2} so far).", self.settings.tr_budget));
            return;
        }
        if self.settings.tr_mode != 2 {
            match mac::mic_auth() {
                0 => {
                    mac::mic_request();
                    self.tr_error = Some("Allow microphone access in the macOS prompt, then start again.".into());
                    return;
                }
                1 | 2 => {
                    self.tr_error = Some("Microphone access is off for BeheNotch. Turn it on in Privacy & Security › Microphone.".into());
                    return;
                }
                _ => {}
            }
        }
        if !self.settings.tr_tip_seen {
            self.tr_show_tip = true;
            self.settings.tr_tip_seen = true;
            self.mark_dirty();
        }
        self.tr_budget_override = false;
        self.tr.send(TrCmd::Start(StartConfig {
            api_key: key,
            mode: self.settings.tr_mode,
            silence_minutes: self.settings.tr_silence_minutes,
            keep_audio: self.settings.tr_keep_audio,
            data_dir: self.dir.clone(),
            event: self.current_event_title(),
            trigger,
            separate: self.settings.tr_separate,
            mic_uid: self.settings.tr_mic_uid.clone(),
            aec: self.settings.tr_aec,
            rate_labels: self.settings.tr_rate,
            rate_plain: self.settings.tr_rate_mic,
            export_dir: {
                let d = self.settings.tr_export_dir.trim();
                (!d.is_empty()).then(|| PathBuf::from(d))
            },
        }));
    }

    pub(super) fn stop_transcription(&mut self, manual: bool) {
        if manual {
            // A manual stop keeps this meeting from starting again until the mic is released.
            self.tr_suppressed = self.tr_last_meeting.as_ref().map(|m| m.key.clone());
        }
        self.tr_grace_until = None;
        self.tr.send(TrCmd::Stop);
    }

    fn app_mode(&self, key: &str) -> u8 {
        self.settings.tr_app_modes.get(key).copied().unwrap_or(0)
    }

    /// Every frame: sleep/lock, the shortcut, meeting detection and the grace period.
    pub(super) fn transcription_tick(&mut self) {
        let active = self.tr.shared.lock().unwrap().active();
        if mac::power_take() > 0 && active {
            transcribe_log("stopping: Mac going to sleep or screen locked");
            self.stop_transcription(false);
        }
        if mac::hotkey_take() > 0 {
            if active {
                self.stop_transcription(true);
            } else {
                self.start_transcription(Trigger::Manual);
            }
        }
        // Silence countdown: open the notch so it can be cancelled.
        let countdown = self.tr.shared.lock().unwrap().countdown.is_some();
        if countdown && !self.tr_countdown_shown {
            self.tr_countdown_shown = true;
            self.expanded = true;
            self.menu_hold = true;
            self.settings.tab = Tab::Transcribe;
        } else if !countdown {
            self.tr_countdown_shown = false;
        }

        self.tr_detector.enabled.store(self.settings.tr_detect, Ordering::Relaxed);
        let current = self.tr_detector.state.lock().unwrap().current.clone();
        if current != self.tr_last_meeting {
            let trigger_meeting = matches!(self.tr.shared.lock().unwrap().trigger, Some(Trigger::Meeting(_, _)));
            match (&self.tr_last_meeting, &current) {
                (_, Some(m)) => {
                    // Meeting (re)started: cancel a pending grace stop for the same meeting.
                    if self.tr_grace_until.is_some() && active {
                        self.tr_grace_until = None;
                    } else if !active && self.settings.tr_detect && self.tr_suppressed.as_deref() != Some(m.key.as_str()) {
                        match self.app_mode(&m.key) {
                            1 => self.start_transcription(Trigger::Meeting(m.key.clone(), m.name.clone())),
                            2 => {}
                            _ => {
                                // Open the notch on the Transcribe tab and ask.
                                self.tr_prompt = Some(m.clone());
                                self.expanded = true;
                                self.menu_hold = true;
                                self.left_since = None;
                                self.settings.tab = Tab::Transcribe;
                            }
                        }
                    }
                }
                (Some(_), None) => {
                    self.tr_prompt = None;
                    self.tr_suppressed = None;
                    if active && trigger_meeting {
                        self.tr_grace_until = Some(Instant::now() + Duration::from_secs(self.settings.tr_grace_secs.max(5) as u64));
                    }
                }
                _ => {}
            }
            self.tr_last_meeting = current;
        }
        if let Some(t) = self.tr_grace_until {
            if Instant::now() >= t {
                transcribe_log("meeting ended, grace period over: stopping");
                self.tr_grace_until = None;
                self.tr.send(TrCmd::Stop);
            }
        }
        if self.tr_hotkey_applied != Some(self.settings.tr_hotkey) {
            mac::hotkey_set(self.settings.tr_hotkey as i32);
            self.tr_hotkey_applied = Some(self.settings.tr_hotkey);
        }
        *self.tr_detector.apps.lock().unwrap() = detect::parse_apps(&self.settings.tr_apps);
    }

    /// "Meeting detected" card, shown at the top of any tab.
    pub(super) fn meeting_prompt(&mut self, ui: &mut egui::Ui) {
        let Some(m) = self.tr_prompt.clone() else { return };
        if self.tr.shared.lock().unwrap().active() {
            self.tr_prompt = None;
            return;
        }
        card(ui, 10.0, |ui| {
            ui.horizontal(|ui| {
                draw_icon(ui.painter(), Icon::Wave, ui.cursor().min + vec2(10.0, 12.0), gold());
                ui.add_space(26.0);
                ui.label(RichText::new(format!("Meeting detected in {} — Transcribe?", m.name)).size(13.5).color(CREAM));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if quiet_button(ui, &format!("Always for {}", m.name)).clicked() {
                        self.settings.tr_app_modes.insert(m.key.clone(), 1);
                        self.mark_dirty();
                        self.tr_prompt = None;
                        self.start_transcription(Trigger::Meeting(m.key.clone(), m.name.clone()));
                    }
                    if quiet_button(ui, "Not now").clicked() {
                        self.tr_prompt = None;
                        self.tr_suppressed = Some(m.key.clone());
                    }
                    if gold_button(ui, "Start", 60.0).clicked() {
                        self.tr_prompt = None;
                        self.start_transcription(Trigger::Meeting(m.key.clone(), m.name.clone()));
                        self.settings.tab = Tab::Transcribe;
                    }
                });
            });
        });
        ui.add_space(8.0);
    }

    /// One line of live text under the collapsed notch.
    pub(super) fn compact_line(&self, ui: &egui::Ui, center_x: f32, nh: f32, alpha: u8) {
        let sh = self.tr.shared.lock().unwrap();
        if !sh.active() {
            return;
        }
        let text = if let Some(t) = sh.countdown {
            format!("Stopping in {}s — open the notch to continue", t.saturating_duration_since(Instant::now()).as_secs())
        } else {
            match &sh.status {
                TrStatus::Connecting => "Connecting…".to_string(),
                TrStatus::Reconnecting => "Reconnecting…".to_string(),
                _ => sh.transcript.last_line().unwrap_or_else(|| "Listening…".into()),
            }
        };
        drop(sh);
        let w = 440.0;
        let r = Rect::from_min_size(pos2(center_x - w / 2.0, nh + 4.0), vec2(w, 24.0));
        let base = panel_rgb();
        ui.painter().rect_filled(r, CornerRadius::same(12), Color32::from_rgba_unmultiplied(base[0], base[1], base[2], alpha));
        ui.painter().circle_filled(pos2(r.left() + 13.0, r.center().y), 4.0, RED);
        let galley = ui.painter().layout(text, FontId::proportional(12.5), CREAM, f32::INFINITY);
        // Keep the end of the sentence visible.
        let clip = Rect::from_min_max(pos2(r.left() + 24.0, r.top()), pos2(r.right() - 10.0, r.bottom()));
        let x = (clip.right() - galley.size().x).min(clip.left());
        ui.painter().with_clip_rect(clip).galley(pos2(x, r.center().y - galley.size().y / 2.0), galley, CREAM);
    }

    /// Microphones, refreshed every few seconds.
    pub(super) fn inputs(&mut self) -> Vec<crate::mac::InputDevice> {
        if self.screenshot.is_some() {
            let d = |uid: &str, name: &str, t: &str, def: bool| crate::mac::InputDevice { uid: uid.into(), name: name.into(), transport: t.into(), is_default: def };
            return vec![
                d("BuiltInMicrophoneDevice", "MacBook Pro Microphone", "builtin", true),
                d("airpods", "AirPods Pro", "bluetooth", false),
                d("teams", "Microsoft Teams Audio", "virtual", false),
            ];
        }
        if self.tr_inputs_at.map(|t| t.elapsed() > Duration::from_secs(3)).unwrap_or(true) {
            self.tr_inputs = mac::audio_inputs();
            self.tr_inputs_at = Some(Instant::now());
        }
        self.tr_inputs.clone()
    }

    fn mic_label(&mut self) -> String {
        let inputs = self.inputs();
        let uid = self.settings.tr_mic_uid.clone();
        if uid.is_empty() {
            let def = inputs.iter().find(|d| d.is_default).map(|d| d.name.clone()).unwrap_or_else(|| "none".into());
            format!("System default ({def})")
        } else {
            inputs.iter().find(|d| d.uid == uid).map(|d| d.name.clone()).unwrap_or_else(|| "Unavailable microphone".into())
        }
    }

    /// The microphone list (like Granola's): follow the system default or pin one device.
    pub(super) fn mic_picker(&mut self, ui: &mut egui::Ui, width: f32) {
        let inputs = self.inputs();
        let current = self.mic_label();
        let mut chosen: Option<String> = None;
        egui::ComboBox::from_id_salt("mic-picker").width(width).selected_text(RichText::new(current).size(12.5).color(CREAM)).show_ui(ui, |ui| {
            if ui.selectable_label(self.settings.tr_mic_uid.is_empty(), "System default").clicked() {
                chosen = Some(String::new());
            }
            for d in &inputs {
                let kind = match d.transport.as_str() {
                    "builtin" => "built-in",
                    "bluetooth" => "Bluetooth",
                    "usb" => "USB",
                    "virtual" => "virtual",
                    "iphone" => "iPhone",
                    _ => "",
                };
                let label = if kind.is_empty() { d.name.clone() } else { format!("{}  ·  {kind}", d.name) };
                if ui.selectable_label(self.settings.tr_mic_uid == d.uid, label).clicked() {
                    chosen = Some(d.uid.clone());
                }
            }
        });
        if let Some(uid) = chosen {
            if uid != self.settings.tr_mic_uid {
                self.settings.tr_mic_uid = uid.clone();
                self.mark_dirty();
                if self.tr.shared.lock().unwrap().active() && self.screenshot.is_none() {
                    self.tr.send(TrCmd::SwitchMic { uid, aec: self.settings.tr_aec });
                }
            }
        }
    }

    fn meter(ui: &mut egui::Ui, level: f32, on: bool) {
        let (r, _) = ui.allocate_exact_size(vec2(64.0, 12.0), Sense::hover());
        let n = 10;
        let w = r.width() / n as f32;
        let lit = (level.clamp(0.0, 1.0) * n as f32).round() as usize;
        for i in 0..n {
            let b = Rect::from_min_size(pos2(r.left() + i as f32 * w + 1.0, r.top()), vec2(w - 2.0, r.height()));
            let c = if !on {
                Color32::from_rgba_unmultiplied(255, 236, 214, 14)
            } else if i < lit {
                if i >= 8 { Color32::from_rgb(235, 150, 90) } else { gold() }
            } else {
                Color32::from_rgba_unmultiplied(255, 236, 214, 26)
            };
            ui.painter().rect_filled(b, CornerRadius::same(2), c);
        }
    }

    /// Microphone choice, live levels for "Me" and "Call", and the mute button.
    fn audio_row(&mut self, ui: &mut egui::Ui) {
        let (active, mic_level, sys_level, muted, aec, separate, capturing) = {
            let sh = self.tr.shared.lock().unwrap();
            (sh.active(), sh.mic_level, sh.sys_level, sh.mic_muted, sh.echo_cancelling, sh.separate, sh.capturing)
        };
        let shot = self.screenshot.is_some();
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            if self.settings.tr_mode != 2 {
                ui.label(RichText::new("Me").size(12.0).color(DIM));
                self.mic_picker(ui, 190.0);
                Self::meter(ui, if muted { 0.0 } else { mic_level }, active && capturing.0 && !muted);
                if active {
                    let label = if muted { "Unmute mic" } else { "Mute mic" };
                    if quiet_button(ui, label).on_hover_text("Stop transcribing your microphone, e.g. while you talk to someone in the room").clicked() && !shot {
                        self.tr.send(TrCmd::MuteMic(!muted));
                    }
                }
            }
            if self.settings.tr_mode != 1 {
                ui.add_space(8.0);
                ui.label(RichText::new("Call").size(12.0).color(DIM));
                Self::meter(ui, sys_level, active && capturing.1);
            }
        });
        let _ = (separate, aec);
        if active {
            ui.ctx().request_repaint_after(Duration::from_millis(100));
        }
    }

    // ------------------------------------------------------------------ the tab

    pub(super) fn transcribe_tab(&mut self, ui: &mut egui::Ui) {
        let shot = self.screenshot.is_some();
        let (status, notice, started, transcript, countdown, files) = {
            let sh = self.tr.shared.lock().unwrap();
            (sh.status.clone(), sh.notice.clone(), sh.started, sh.transcript.clone(), sh.countdown, sh.files.clone())
        };
        let active = matches!(status, TrStatus::Connecting | TrStatus::Live | TrStatus::Reconnecting | TrStatus::Stopping);

        // Controls row
        ui.horizontal(|ui| {
            if active {
                let b = egui::Button::new(RichText::new("■  Stop").size(13.0).color(Color32::WHITE)).fill(RED).corner_radius(CornerRadius::same(9)).min_size(vec2(96.0, 30.0));
                if ui.add(b).clicked() && !shot && status != TrStatus::Stopping {
                    self.stop_transcription(true);
                }
            } else if gold_button(ui, "●  Start transcription", 170.0).clicked() {
                self.start_transcription(Trigger::Manual);
            }
            ui.add_space(8.0);
            let (dot, label, color) = match &status {
                TrStatus::Idle => (false, "Ready".to_string(), DIM),
                TrStatus::Connecting => (false, "Connecting…".to_string(), gold()),
                TrStatus::Live => (true, format!("Live  {}", hms(started.map(|s| s.elapsed().as_millis() as i64).unwrap_or(0))), CREAM),
                TrStatus::Reconnecting => (true, "Reconnecting…".to_string(), Color32::from_rgb(235, 170, 90)),
                TrStatus::Stopping => (false, "Stopping…".to_string(), DIM),
                TrStatus::Error(_) => (false, "Stopped".to_string(), Color32::from_rgb(235, 170, 90)),
            };
            if dot {
                let (r, _) = ui.allocate_exact_size(vec2(10.0, 10.0), Sense::hover());
                let t = ui.input(|i| i.time) as f32;
                ui.painter().circle_filled(r.center(), 4.0, Color32::from_rgba_unmultiplied(214, 68, 58, (150.0 + 105.0 * (t * 3.0).sin()) as u8));
                ui.ctx().request_repaint_after(Duration::from_millis(100));
            }
            ui.label(RichText::new(label).size(13.5).color(color));
            let (sep, aec) = {
                let sh = self.tr.shared.lock().unwrap();
                if sh.active() { (sh.separate, sh.echo_cancelling) } else { (self.settings.tr_separate, self.settings.tr_aec) }
            };
            let mut src = ["Me + call", "Mic only", "Call audio only"][self.settings.tr_mode.min(2) as usize].to_string();
            if sep && self.settings.tr_mode == 0 {
                src.push_str(" apart");
            }
            if aec && self.settings.tr_mode != 2 {
                src.push_str(" · echo cancelling");
            }
            ui.label(RichText::new(format!("· {src} · EU")).size(11.0).color(FAINT));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if quiet_button(ui, "Clear").on_hover_text("Clears the view; the saved file stays").clicked() {
                    self.tr.send(TrCmd::ClearView);
                }
                if let Some((md, _)) = &files {
                    if quiet_button(ui, "File").on_hover_text("Show the transcript file in Finder").clicked() && !shot {
                        mac::open(vec!["-R".into(), md.to_string_lossy().to_string()]);
                    }
                }
                if quiet_button(ui, "Markdown").on_hover_text("Copy as Markdown").clicked() {
                    mac::pb_write_text(&transcript.markdown());
                    self.toast("Transcript copied as Markdown");
                }
                if quiet_button(ui, "Copy").on_hover_text("Copy as plain text").clicked() {
                    mac::pb_write_text(&transcript.plain_text());
                    self.toast("Transcript copied");
                }
            });
        });
        ui.add_space(4.0);
        self.audio_row(ui);
        ui.add_space(4.0);

        // Messages
        let warn = Color32::from_rgb(235, 170, 90);
        let msg_row = |ui: &mut egui::Ui, text: &str, color: Color32, actions: &mut dyn FnMut(&mut egui::Ui)| {
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new(text).size(12.0).color(color));
                actions(ui);
            });
        };
        if !bundle::is_bundled() && !shot {
            self.install_card(ui, "Live transcription needs BeheNotch installed as an app, so macOS can ask for microphone and system-audio permission.");
            ui.add_space(6.0);
        }
        let mut open_settings = false;
        if let Some(e) = self.tr_error.clone().or(match &status {
            TrStatus::Error(e) => Some(e.clone()),
            _ => None,
        }) {
            let budget = e.contains("budget");
            let needs_settings = e.contains("Settings › Transcription") || e.contains("API key");
            let mic = e.contains("Microphone");
            let audio = e.contains("System Audio") || e.contains("system audio");
            let mut override_clicked = false;
            msg_row(ui, &e, warn, &mut |ui| {
                if needs_settings && link(ui, "Open settings ›", gold()).clicked() {
                    open_settings = true;
                }
                if mic && link(ui, "Privacy settings ›", gold()).clicked() && !shot {
                    mac::open_url(PRIVACY_MIC);
                }
                if audio && link(ui, "Privacy settings ›", gold()).clicked() && !shot {
                    mac::open_url(PRIVACY_AUDIO);
                }
                if budget && link(ui, "Start anyway for this session ›", gold()).clicked() {
                    override_clicked = true;
                }
            });
            if override_clicked {
                self.tr_budget_override = true;
                self.start_transcription(Trigger::Manual);
            }
        }
        if open_settings {
            self.settings.tab = Tab::Settings;
            self.settings_page = 4;
        }
        if let Some(n) = notice {
            msg_row(ui, &n, DIM, &mut |_| {});
        }
        let (budget, hours, cost) = self.budget_state();
        if budget == Budget::Warning {
            msg_row(ui, &format!("This month: {hours:.1} h ≈ ${cost:.2} — over 80% of your ${:.0} budget.", self.settings.tr_budget), warn, &mut |_| {});
        }
        if let Some(t) = countdown {
            let secs = t.saturating_duration_since(Instant::now()).as_secs();
            let mut keep = false;
            msg_row(ui, &format!("No speech for {} min — stopping in {secs}s.", self.settings.tr_silence_minutes), warn, &mut |ui| {
                if gold_button(ui, "Keep transcribing", 130.0).clicked() {
                    keep = true;
                }
            });
            if keep {
                self.tr.send(TrCmd::KeepGoing);
            }
            ui.ctx().request_repaint_after(Duration::from_millis(500));
        }
        if self.tr_show_tip {
            let mut close = false;
            msg_row(ui, "Tip: use headphones in calls — on speakers the microphone also picks up the other people, and their words may appear twice.", DIM, &mut |ui| {
                if link(ui, "Got it", gold()).clicked() {
                    close = true;
                }
            });
            if close {
                self.tr_show_tip = false;
            }
        }
        ui.add_space(4.0);

        // Transcript
        let avail = ui.available_rect_before_wrap();
        let box_rect = Rect::from_min_max(avail.min, pos2(avail.right(), avail.bottom() - 2.0));
        ui.painter().rect_filled(box_rect, CornerRadius::same(16), card_fill());
        ui.painter().rect_stroke(box_rect, CornerRadius::same(16), Stroke::new(1.0, card_line()), StrokeKind::Inside);
        let mut child = ui.new_child(UiBuilder::new().max_rect(box_rect.shrink(12.0)).layout(Layout::top_down(Align::Min)));
        if transcript.entries.is_empty() && transcript.partials.is_empty() {
            child.add_space(26.0);
            child.vertical_centered(|ui| {
                let (a, b) = if active {
                    ("Listening…", "Text appears here as people speak.")
                } else {
                    ("Both sides of the meeting, transcribed live", "Speaker labels and the language of each turn · processed in the EU · saved only on this Mac")
                };
                ui.label(RichText::new(a).color(CREAM).size(14.0));
                ui.label(RichText::new(b).color(DIM).size(12.0));
            });
        } else {
            let jump = std::mem::replace(&mut self.tr_jump_live, false);
            let out = egui::ScrollArea::vertical().id_salt("live-transcript").stick_to_bottom(true).auto_shrink([false, false]).show(&mut child, |ui| {
                ui.spacing_mut().item_spacing.y = 6.0;
                for e in &transcript.entries {
                    match e {
                        Entry::Turn(t) => self.turn_row(ui, &transcript, &t.speaker, t.language.as_deref(), t.language_confidence, t.start_ms, &t.text, false),
                        Entry::Gap { at_ms, lost_secs } => {
                            ui.label(RichText::new(format!("— {}  audio gap, {:.0} s not transcribed —", hms(*at_ms), lost_secs)).size(11.5).color(FAINT).italics());
                        }
                    }
                }
                for p in &transcript.partials {
                    let sp = p.speaker.clone().unwrap_or_else(|| "UNKNOWN".into());
                    self.turn_row(ui, &transcript, &sp, None, None, p.start_ms, &p.text, true);
                }
                if jump {
                    ui.scroll_to_cursor(Some(Align::BOTTOM));
                }
            });
            let at_bottom = out.state.clamped_offset().y + out.inner_rect.height() >= out.content_size.y - 8.0;
            if !at_bottom {
                let pill = Rect::from_center_size(pos2(box_rect.center().x, box_rect.bottom() - 22.0), vec2(120.0, 26.0));
                let r = ui.interact(pill, ui.scope_id().with("jump-live"), Sense::click());
                ui.painter().rect_filled(pill, CornerRadius::same(13), gold());
                ui.painter().text(pill.center(), Align2::CENTER_CENTER, "Jump to live ↓", FontId::proportional(12.0), ink());
                if r.clicked() {
                    self.tr_jump_live = true;
                }
            }
        }
        ui.advance_cursor_after_rect(box_rect);
    }

    #[allow(clippy::too_many_arguments)]
    fn turn_row(&mut self, ui: &mut egui::Ui, tr: &crate::transcribe::model::Transcript, speaker: &str, lang: Option<&str>, conf: Option<f64>, at_ms: i64, text: &str, partial: bool) {
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            let color = if speaker == crate::transcribe::model::ME { gold() } else { speaker_color(tr.speaker_index(speaker)) };
            let name = tr.speaker_name(speaker);
            // Only on the turn that was clicked: one field, so it keeps the focus.
            let editing = self.tr_renaming.as_ref().map(|(l, _, at)| l == speaker && *at == at_ms).unwrap_or(false) && !partial;
            if editing {
                let mut done = false;
                let mut cancel = false;
                if let Some((_, buf, _)) = &mut self.tr_renaming {
                    let r = ui.add(egui::TextEdit::singleline(buf).desired_width(90.0).font(FontId::proportional(12.0)));
                    if !r.has_focus() && !r.lost_focus() {
                        r.request_focus();
                    }
                    if r.lost_focus() {
                        if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                            cancel = true;
                        } else {
                            done = true;
                        }
                    }
                }
                if done {
                    if let Some((label, n, _)) = self.tr_renaming.take() {
                        self.tr.send(TrCmd::Rename { label, name: n });
                    }
                }
                if cancel {
                    self.tr_renaming = None;
                }
            } else {
                let chip = egui::Button::new(RichText::new(&name).size(12.0).color(Color32::from_rgb(24, 20, 18)))
                    .fill(color)
                    .stroke(Stroke::NONE)
                    .corner_radius(CornerRadius::same(7))
                    .min_size(vec2(0.0, 20.0));
                // A turn still being spoken is replaced when it ends: rename from a finished one.
                let r = ui.add_enabled(!partial, chip).on_hover_text("Click to rename this speaker (this session only)");
                if r.clicked() {
                    self.tr_renaming = Some((speaker.to_string(), name.clone(), at_ms));
                }
            }
            if let Some(l) = lang {
                let low = conf.map(|c| c < 0.5).unwrap_or(false);
                let txt = l.to_uppercase();
                let galley = ui.painter().layout_no_wrap(txt.clone(), FontId::proportional(10.5), if low { FAINT } else { CREAM });
                let (r, resp) = ui.allocate_exact_size(galley.size() + vec2(10.0, 6.0), Sense::hover());
                ui.painter().rect_stroke(r, CornerRadius::same(5), Stroke::new(1.0, if low { FAINT } else { gold() }), StrokeKind::Inside);
                ui.painter().galley(r.center() - galley.size() / 2.0, galley, CREAM);
                if let Some(c) = conf {
                    resp.on_hover_text(format!("Language confidence {:.0}%", c * 100.0));
                }
            }
            ui.label(RichText::new(hms(at_ms)).size(11.0).color(FAINT).monospace());
            let t = RichText::new(text).size(13.5);
            ui.add(egui::Label::new(if partial { t.color(DIM).italics() } else { t.color(CREAM) }).wrap());
        });
    }

    // ------------------------------------------------------------------ settings page

    pub(super) fn settings_transcription(&mut self, ui: &mut egui::Ui) {
        let shot = self.screenshot.is_some();
        let col_w = (ui.available_width() - 12.0) / 2.0;
        let fw = col_w - 30.0;
        if self.tr_key_saved.is_none() {
            self.tr_key_saved = Some(!shot && mac::keychain_get(tcfg::KEYCHAIN_ACCOUNT).is_some());
        }
        let (a, b) = self.two_columns(
            ui,
            |me, ui| {
                let mut changed = false;
                card(ui, 14.0, |ui| {
                    section(ui, "ASSEMBLYAI · EU ONLY");
                    ui.label(RichText::new(format!("Model {} · {}", tcfg::MODEL, tcfg::HOST)).size(11.0).color(FAINT));
                    ui.add_space(2.0);
                    let saved = me.tr_key_saved == Some(true);
                    let hint = if saved { "Saved in the Keychain — paste to replace" } else { "Paste your API key" };
                    ui.label(RichText::new("API key").size(12.0).color(DIM));
                    ui.add(egui::TextEdit::singleline(&mut me.tr_key_input).hint_text(hint).desired_width(fw).password(true));
                    ui.horizontal(|ui| {
                        if quiet_button(ui, "Save key").clicked() && !shot && !me.tr_key_input.trim().is_empty() {
                            if mac::keychain_set(tcfg::KEYCHAIN_ACCOUNT, me.tr_key_input.trim()) {
                                me.tr_key_saved = Some(true);
                                me.toast("API key saved in the Keychain");
                            }
                            me.tr_key_input.clear();
                        }
                        if saved && quiet_button(ui, "Remove").clicked() && !shot {
                            mac::keychain_set(tcfg::KEYCHAIN_ACCOUNT, "");
                            me.tr_key_saved = Some(false);
                        }
                        let (testing, result) = {
                            let sh = me.tr.shared.lock().unwrap();
                            (sh.testing, sh.test_result.clone())
                        };
                        if testing {
                            ui.add(egui::Spinner::new().size(12.0).color(gold()));
                        } else if saved && quiet_button(ui, "Test connection").clicked() && !shot {
                            if let Some(k) = mac::keychain_get(tcfg::KEYCHAIN_ACCOUNT) {
                                me.tr.send(TrCmd::Test { api_key: k });
                            }
                        }
                        if let Some(r) = result {
                            match r {
                                Ok(m) => ui.label(RichText::new(m).size(11.5).color(gold())),
                                Err(m) => ui.label(RichText::new(m).size(11.5).color(Color32::from_rgb(235, 170, 90))),
                            };
                        }
                    });
                    ui.label(RichText::new(if saved { "Key saved in the macOS Keychain." } else { "No key yet. It's kept in the macOS Keychain, never in files." }).size(11.0).color(FAINT));
                    ui.add_space(6.0);
                    if ui
                        .checkbox(&mut me.settings.tr_optout_confirmed, RichText::new("I confirm my AssemblyAI account is opted out of model training (required for zero retention)").size(12.5).color(CREAM))
                        .changed()
                    {
                        changed = true;
                    }
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("Ask by email:").size(11.0).color(FAINT));
                        if link(ui, "data-opt-out@assemblyai.com (copy)", gold()).clicked() {
                            mac::pb_write_text("data-opt-out@assemblyai.com");
                            me.toast("Email address copied");
                        }
                    });
                });
                ui.add_space(10.0);
                card(ui, 14.0, |ui| {
                    section(ui, "AUDIO");
                    let opts = vec!["Mic + System".to_string(), "Mic only".to_string(), "System only".to_string()];
                    if let Some(i) = segmented(ui, "tr-source", fw, &opts, me.settings.tr_mode.min(2) as usize) {
                        me.settings.tr_mode = i as u8;
                        changed = true;
                    }
                    ui.label(RichText::new("System audio (the other participants) needs macOS 14.2+ and the System Audio Recording permission.").size(11.0).color(FAINT));
                    ui.add_space(4.0);
                    ui.label(RichText::new("Microphone").size(12.0).color(DIM));
                    me.mic_picker(ui, fw);
                    if ui.checkbox(&mut me.settings.tr_separate, RichText::new("Keep me and the others apart (two sessions, like Granola)").size(12.5).color(CREAM)).changed() {
                        changed = true;
                    }
                    ui.label(RichText::new("Your microphone is labelled \"Me\" and transcribed on its own; the call audio gets Speaker A, B… Costs about $0.72/h instead of $0.42/h.").size(11.0).color(FAINT));
                    if ui.checkbox(&mut me.settings.tr_aec, RichText::new("Echo cancellation and noise suppression on the microphone").size(12.5).color(CREAM)).changed() {
                        changed = true;
                    }
                    if ui.checkbox(&mut me.settings.tr_keep_audio, RichText::new("Keep local audio (.wav next to the transcript)").size(12.5).color(CREAM)).changed() {
                        changed = true;
                    }
                    ui.add_space(4.0);
                    let folder = crate::transcribe::store::folder(&me.dir);
                    ui.label(RichText::new("Transcripts are saved only here:").size(11.5).color(DIM));
                    ui.horizontal(|ui| {
                        let shown = folder.to_string_lossy().replace(&std::env::var("HOME").unwrap_or_default(), "~");
                        ui.add(egui::Label::new(RichText::new(shown).size(11.0).color(CREAM).monospace()).truncate());
                    });
                    if quiet_button(ui, "Open folder").clicked() && !shot {
                        let _ = std::fs::create_dir_all(&folder);
                        mac::open(vec![folder.to_string_lossy().to_string()]);
                    }
                    ui.add_space(6.0);
                    if field(ui, "Also save a copy to (every 10 s while live, and at the end)", &mut me.settings.tr_export_dir, "Empty = off", fw).changed() {
                        changed = true;
                    }
                    ui.horizontal(|ui| {
                        let d = me.settings.tr_export_dir.trim().to_string();
                        if !d.is_empty() && quiet_button(ui, "Open").clicked() && !shot {
                            let _ = std::fs::create_dir_all(&d);
                            mac::open(vec![d.clone()]);
                        }
                        if !d.is_empty() && quiet_button(ui, "Turn off").clicked() {
                            me.settings.tr_export_dir.clear();
                            changed = true;
                        }
                    });
                });
                changed
            },
            |me, ui| {
                let mut changed = false;
                card(ui, 14.0, |ui| {
                    ui.spacing_mut().slider_width = col_w - 130.0;
                    section(ui, "COSTS");
                    let (budget, hours, cost) = me.budget_state();
                    let color = match budget {
                        Budget::Ok => CREAM,
                        _ => Color32::from_rgb(235, 170, 90),
                    };
                    ui.label(RichText::new(format!("This month: {hours:.1} h ≈ ${cost:.2}")).size(14.0).color(color));
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("Monthly budget $").size(12.0).color(DIM));
                        if ui.add(egui::DragValue::new(&mut me.settings.tr_budget).range(0.0..=500.0).speed(0.5).fixed_decimals(2)).changed() {
                            changed = true;
                        }
                    });
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("Rate $/h: call").size(12.0).color(DIM));
                        if ui.add(egui::DragValue::new(&mut me.settings.tr_rate).range(0.0..=5.0).speed(0.01).fixed_decimals(2)).changed() {
                            changed = true;
                        }
                        ui.label(RichText::new("  my mic").size(12.0).color(DIM));
                        if ui.add(egui::DragValue::new(&mut me.settings.tr_rate_mic).range(0.0..=5.0).speed(0.01).fixed_decimals(2)).changed() {
                            changed = true;
                        }
                    });
                    ui.label(RichText::new("Warning at 80%; at 100% Start is blocked unless you override it for one session.").size(11.0).color(FAINT));
                    ui.add_space(4.0);
                    ui.label(RichText::new("Stop after this long without speech").size(12.0).color(DIM));
                    if ui.add(egui::Slider::new(&mut me.settings.tr_silence_minutes, 1..=30).suffix(" min")).changed() {
                        changed = true;
                    }
                });
                ui.add_space(10.0);
                card(ui, 14.0, |ui| {
                    ui.spacing_mut().slider_width = col_w - 130.0;
                    section(ui, "MEETING DETECTION");
                    if ui.checkbox(&mut me.settings.tr_detect, RichText::new("Notice when a meeting starts").size(12.5).color(CREAM)).changed() {
                        changed = true;
                    }
                    ui.label(RichText::new("Keep transcribing after a meeting app releases the mic for").size(11.5).color(DIM));
                    if ui.add(egui::Slider::new(&mut me.settings.tr_grace_secs, 10..=180).suffix(" s")).changed() {
                        changed = true;
                    }
                    for (key, name) in [("zoom", "Zoom"), ("teams", "Microsoft Teams"), ("meet", "Google Meet"), ("teams-web", "Teams (web)"), ("zoom-web", "Zoom (web)"), ("webex", "Webex")] {
                        ui.horizontal(|ui| {
                            ui.add_sized(vec2(120.0, 22.0), egui::Label::new(RichText::new(name).size(12.5).color(CREAM)));
                            let sel = me.app_mode(key) as usize;
                            let opts = vec!["Ask".to_string(), "Auto".to_string(), "Ignore".to_string()];
                            if let Some(i) = segmented(ui, &format!("mode-{key}"), (fw - 130.0).max(150.0), &opts, sel.min(2)) {
                                me.settings.tr_app_modes.insert(key.to_string(), i as u8);
                                changed = true;
                            }
                        });
                    }
                    if field(ui, "Meeting apps (bundle ids)", &mut me.settings.tr_apps, detect::DEFAULT_APPS, fw).changed() {
                        changed = true;
                    }
                    ui.add_space(4.0);
                    ui.label(RichText::new("Start/stop shortcut").size(12.0).color(DIM));
                    let opts = vec!["None".to_string(), "⌃⌥T".to_string(), "⌃⌥⌘T".to_string()];
                    if let Some(i) = segmented(ui, "tr-hotkey", fw, &opts, me.settings.tr_hotkey.min(2) as usize) {
                        me.settings.tr_hotkey = i as u8;
                        changed = true;
                    }
                });
                changed
            },
        );
        if a || b {
            self.mark_dirty();
        }
    }
}

fn transcribe_log(m: &str) {
    crate::transcribe::log(m);
}
