//! Test double for the native layer (compiled only for `cargo test`).
//!
//! Every function of `mac::sys` exists here with the same signature. Answers come from
//! `state()`, which tests can change, and every call with an outside effect (open a URL,
//! write the clipboard, store a secret, post an alert…) is recorded in `calls`, so a test
//! can check it happened without anything leaving the process.
//!
//! The state is global (background threads read it too). Tests that change it hold
//! `serial()` for their whole duration and start with `reset()`.

use super::{AudioCb, Capture, Geometry, InputDevice, MenuAction, Paste};
use std::collections::{HashMap, VecDeque};
use std::ffi::c_void;
use std::sync::{Mutex, MutexGuard, OnceLock};

pub struct Fake {
    /// Outside effects, in order: "open_url <url>", "pb_write_text <text>", "notify <id>"…
    pub calls: Vec<String>,
    pub geometry: [f64; 7],
    pub mouse: (f64, f64),
    pub app_names: HashMap<String, String>,
    pub app_icon: Option<Vec<u8>>,
    pub frontmost: Option<String>,
    pub pb_count: i64,
    pub pastes: VecDeque<Paste>,
    pub clipboard_text: Option<String>,
    pub clipboard_png: Option<Vec<u8>>,
    pub cal_status: i32,
    /// cal_status values returned one by one before falling back to `cal_status`.
    pub cal_status_queue: VecDeque<i32>,
    pub cal_json: Option<String>,
    pub mic_auth: i32,
    pub audio_start_ok: bool,
    pub audio_cb: Option<AudioCb>,
    pub audio_errors: i32,
    pub audio_age: [Option<f64>; 2],
    pub aec_active: bool,
    pub inputs_json: Option<String>,
    pub mic_users: Vec<(i32, String)>,
    pub power: i32,
    pub hotkey: i32,
    pub hotkey_choice: i32,
    pub option_down: bool,
    pub menu_action: i32,
    pub login_item: Option<bool>,
    pub login_item_set_ok: bool,
    pub keychain: HashMap<String, String>,
    pub keychain_ok: bool,
    pub notify_allowed: Option<bool>,
    pub ocr: Option<String>,
    pub capture: VecDeque<(i32, String)>,
    pub media: Option<(String, Option<Vec<u8>>)>,
    pub attach_ok: bool,
}

impl Default for Fake {
    fn default() -> Self {
        Fake {
            calls: Vec::new(),
            // A 1512 × 982 MacBook screen with a 185 × 32 notch.
            geometry: [0.0, 0.0, 1512.0, 982.0, 185.0, 32.0, 1.0],
            mouse: (0.0, 0.0),
            app_names: HashMap::new(),
            app_icon: None,
            frontmost: None,
            pb_count: 0,
            pastes: VecDeque::new(),
            clipboard_text: None,
            clipboard_png: None,
            cal_status: 3,
            cal_status_queue: VecDeque::new(),
            cal_json: None,
            mic_auth: 3,
            audio_start_ok: true,
            audio_cb: None,
            audio_errors: 0,
            audio_age: [None, None],
            aec_active: false,
            inputs_json: None,
            mic_users: Vec::new(),
            power: 0,
            hotkey: 0,
            hotkey_choice: 0,
            option_down: false,
            menu_action: 0,
            login_item: Some(false),
            login_item_set_ok: true,
            keychain: HashMap::new(),
            keychain_ok: true,
            notify_allowed: Some(true),
            ocr: None,
            capture: VecDeque::new(),
            media: None,
            attach_ok: true,
        }
    }
}

fn cell() -> &'static Mutex<Fake> {
    static F: OnceLock<Mutex<Fake>> = OnceLock::new();
    F.get_or_init(|| Mutex::new(Fake::default()))
}

/// The fake's state (a panic in another test never poisons it for the rest).
pub fn state() -> MutexGuard<'static, Fake> {
    cell().lock().unwrap_or_else(|e| e.into_inner())
}

/// Back to the defaults.
pub fn reset() {
    *state() = Fake::default();
}

/// Tests that change the fake's state run one at a time.
pub fn serial() -> MutexGuard<'static, ()> {
    static L: OnceLock<Mutex<()>> = OnceLock::new();
    L.get_or_init(|| Mutex::new(())).lock().unwrap_or_else(|e| e.into_inner())
}

/// Recorded outside effects since the last call.
pub fn take_calls() -> Vec<String> {
    std::mem::take(&mut state().calls)
}

/// Has a call starting with `prefix` been recorded (without consuming it)?
pub fn called(prefix: &str) -> bool {
    state().calls.iter().any(|c| c.starts_with(prefix))
}

fn record(c: String) {
    state().calls.push(c);
}

/// Deliver samples through the callback given to `audio_start`, as Core Audio would.
pub fn push_audio(source: i32, samples: &[f32]) {
    let cb = state().audio_cb;
    if let Some(cb) = cb {
        cb(source, samples.as_ptr(), samples.len() as c_int);
    }
}

use std::ffi::c_int;

pub fn notch_geometry() -> Geometry {
    let o = state().geometry;
    Geometry { screen_x: o[0], screen_y: o[1], screen_w: o[2], screen_h: o[3], notch_w: o[4] as f32, notch_h: o[5] as f32, has_notch: o[6] > 0.5 }
}

pub fn attach_window(_view: *mut c_void, _w: f32, _h: f32, _screenshot: bool) -> bool {
    state().attach_ok
}

pub fn set_ignores_mouse(_view: *mut c_void, ignore: bool) {
    record(format!("set_ignores_mouse {ignore}"));
}

pub fn mouse_location() -> (f64, f64) {
    state().mouse
}

pub fn activate_self() {
    record("activate_self".into());
}

pub fn set_accessory() {
    record("set_accessory".into());
}

pub fn app_name(bundle: &str) -> Option<String> {
    state().app_names.get(bundle).cloned()
}

pub fn app_icon_png(_bundle: &str, _size: i32) -> Option<Vec<u8>> {
    state().app_icon.clone()
}

pub fn frontmost_app() -> Option<String> {
    state().frontmost.clone()
}

pub fn pb_change_count() -> i64 {
    state().pb_count
}

pub fn pb_read() -> Paste {
    state().pastes.pop_front().unwrap_or(Paste::Nothing)
}

pub fn pb_write_text(s: &str) {
    let mut f = state();
    f.clipboard_text = Some(s.to_string());
    f.calls.push(format!("pb_write_text {s}"));
}

pub fn pb_write_png(b: &[u8]) {
    let mut f = state();
    f.clipboard_png = Some(b.to_vec());
    f.calls.push(format!("pb_write_png {}", b.len()));
}

pub fn cal_status() -> i32 {
    let mut f = state();
    f.cal_status_queue.pop_front().unwrap_or(f.cal_status)
}

pub fn cal_request() {
    record("cal_request".into());
}

pub fn cal_fetch_json(_start: i64, _end: i64) -> Option<String> {
    state().cal_json.clone()
}

pub fn mic_auth() -> i32 {
    state().mic_auth
}

pub fn mic_request() {
    record("mic_request".into());
}

pub fn audio_start(mode: i32, cb: AudioCb, mic_uid: &str, aec: bool) -> bool {
    let mut f = state();
    f.audio_cb = Some(cb);
    f.calls.push(format!("audio_start {mode} {mic_uid} {aec}"));
    f.audio_start_ok
}

pub fn audio_age_ms(source: i32) -> Option<f64> {
    state().audio_age.get(source as usize).copied().flatten()
}

pub fn audio_aec_active() -> bool {
    state().aec_active
}

pub fn audio_restart(source: i32, mic_uid: &str, aec: bool) {
    record(format!("audio_restart {source} {mic_uid} {aec}"));
}

pub fn audio_inputs() -> Vec<InputDevice> {
    let json = state().inputs_json.clone();
    json.map(|j| super::parse_inputs(&j)).unwrap_or_default()
}

pub fn audio_stop() {
    record("audio_stop".into());
}

pub fn audio_errors() -> i32 {
    state().audio_errors
}

pub fn mic_users() -> Vec<(i32, String)> {
    state().mic_users.clone()
}

pub fn power_watch() {
    record("power_watch".into());
}

pub fn power_take() -> i32 {
    std::mem::take(&mut state().power)
}

pub fn hotkey_set(choice: i32) {
    let mut f = state();
    f.hotkey_choice = choice;
    f.calls.push(format!("hotkey_set {choice}"));
}

pub fn hotkey_take() -> i32 {
    std::mem::take(&mut state().hotkey)
}

pub fn open(args: Vec<String>) {
    record(format!("open {}", args.join(" ")));
}

pub fn open_url(url: &str) {
    record(format!("open_url {url}"));
}

pub fn open_bundle(bundle: &str) {
    record(format!("open_bundle {bundle}"));
}

pub fn status_item_install(_png: &[u8], name: &str, dev: bool) {
    record(format!("status_item_install {name} {dev}"));
}

pub fn option_down() -> bool {
    state().option_down
}

pub fn menu_take_action() -> MenuAction {
    match std::mem::take(&mut state().menu_action) {
        1 => MenuAction::Open,
        2 => MenuAction::Settings,
        3 => MenuAction::Promote,
        _ => MenuAction::None,
    }
}

pub fn login_item() -> Option<bool> {
    state().login_item
}

pub fn set_login_item(on: bool) -> bool {
    let mut f = state();
    f.calls.push(format!("set_login_item {on}"));
    if f.login_item_set_ok {
        f.login_item = Some(on);
    }
    f.login_item_set_ok
}

pub fn keychain_set(account: &str, value: &str) -> bool {
    let mut f = state();
    f.calls.push(format!("keychain_set {account}"));
    if !f.keychain_ok {
        return false;
    }
    let k = super::kc_account(account);
    if value.is_empty() {
        f.keychain.remove(&k);
    } else {
        f.keychain.insert(k, value.to_string());
    }
    true
}

pub fn keychain_get(account: &str) -> Option<String> {
    state().keychain.get(&super::kc_account(account)).cloned().filter(|s| !s.is_empty())
}

pub fn notify_setup() {
    record("notify_setup".into());
}

pub fn notify_allowed() -> Option<bool> {
    state().notify_allowed
}

pub fn notify(id: &str, title: &str, _body: &str, url: &str) {
    record(format!("notify {id} {title} {url}"));
}

pub fn ocr_file(_path: &std::path::Path) -> Option<String> {
    state().ocr.clone()
}

pub fn capture_screen(path: &std::path::Path) {
    record(format!("capture_screen {}", path.display()));
}

pub fn capture_poll() -> Capture {
    match state().capture.pop_front() {
        Some((1, _)) => Capture::Working,
        Some((2, _)) => Capture::Done,
        Some((3, m)) => Capture::Failed(m),
        _ => Capture::Idle,
    }
}

pub fn media_info() -> Option<(String, Option<Vec<u8>>)> {
    state().media.clone()
}

pub fn media_command(cmd: i32) -> bool {
    record(format!("media_command {cmd}"));
    true
}

pub fn run_loop_for(_secs: f64) {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn json_from_the_native_layer() {
        let d = crate::mac::parse_inputs(r#"[{"uid":"a","name":"MacBook Mic","transport":"builtin","default":1},{"uid":"b","name":"AirPods","transport":"bluetooth","default":false},{"name":"x"}]"#);
        assert_eq!(d.len(), 3);
        assert!(d[0].is_default && !d[1].is_default && !d[2].is_default);
        assert_eq!((d[1].transport.as_str(), d[2].transport.as_str(), d[2].uid.as_str()), ("bluetooth", "other", ""));
        assert!(crate::mac::parse_inputs("not json").is_empty());
        let u = crate::mac::parse_mic_users(r#"[{"pid":12,"bundle":"us.zoom.xos"},{"bundle":""}]"#);
        assert_eq!(u, vec![(12, "us.zoom.xos".to_string()), (0, String::new())]);
        assert!(crate::mac::parse_mic_users("{}").is_empty());
    }

    #[test]
    fn fake_records_effects_and_answers() {
        let _g = serial();
        reset();
        open_url("https://example.com");
        open_bundle("com.apple.iCal");
        pb_write_text("hi");
        assert!(called("open_url https://example.com"));
        assert_eq!(take_calls().len(), 3);
        assert!(keychain_set("k", "v"));
        assert_eq!(keychain_get("k").as_deref(), Some("v"));
        assert!(keychain_set("k", ""));
        assert_eq!(keychain_get("k"), None);
        assert!(state().keychain.is_empty());
        state().menu_action = 2;
        assert!(matches!(menu_take_action(), MenuAction::Settings));
        assert!(matches!(menu_take_action(), MenuAction::None));
        state().capture.push_back((3, "no".into()));
        assert!(matches!(capture_poll(), Capture::Failed(m) if m == "no"));
        reset();
    }
}
