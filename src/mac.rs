//! Safe wrappers around the Objective-C layer in native/bridge.m.

//!
//! The real bindings live in `sys` (normal builds). Unit tests get `fake` instead
//! (src/mac_fake.rs): the same functions, answering from a recorder, so tests never touch
//! the Keychain, the clipboard, AppKit or other apps.

use std::ffi::c_int;

pub type AudioCb = extern "C" fn(source: c_int, samples: *const f32, count: c_int);

#[derive(Clone, Copy, Debug)]
pub struct Geometry {
    pub screen_x: f64,
    pub screen_y: f64,
    pub screen_w: f64,
    pub screen_h: f64,
    pub notch_w: f32,
    pub notch_h: f32,
    pub has_notch: bool,
}

pub enum Paste {
    Nothing,
    Text(String),
    Image(Vec<u8>),
    Concealed,
}

#[derive(Clone, Debug, PartialEq)]
pub struct InputDevice {
    pub uid: String,
    pub name: String,
    /// builtin, bluetooth, usb, virtual, iphone, other
    pub transport: String,
    pub is_default: bool,
}

/// What was picked in the menu-bar menu since the last call.
pub enum MenuAction {
    None,
    Open,
    Settings,
    Promote,
}

pub enum Capture {
    Idle,
    Working,
    Done,
    Failed(String),
}

/// Secrets of the DEV copy are kept apart from the Applications copy's.
pub fn kc_account(account: &str) -> String {
    if crate::bundle::is_dev() {
        format!("dev.{account}")
    } else {
        account.to_string()
    }
}

/// Recording devices from the native layer's JSON (aggregate devices already left out).
pub fn parse_inputs(json: &str) -> Vec<InputDevice> {
    let v: serde_json::Value = serde_json::from_str(json).unwrap_or_default();
    v.as_array()
        .map(|a| {
            a.iter()
                .map(|x| InputDevice {
                    uid: x["uid"].as_str().unwrap_or("").into(),
                    name: x["name"].as_str().unwrap_or("").into(),
                    transport: x["transport"].as_str().unwrap_or("other").into(),
                    is_default: x["default"].as_bool().or_else(|| x["default"].as_i64().map(|n| n != 0)).unwrap_or(false),
                })
                .collect()
        })
        .unwrap_or_default()
}

/// (pid, bundle id) pairs from the native layer's JSON.
pub fn parse_mic_users(json: &str) -> Vec<(i32, String)> {
    let v: serde_json::Value = serde_json::from_str(json).unwrap_or_default();
    v.as_array()
        .map(|a| a.iter().map(|x| (x["pid"].as_i64().unwrap_or(0) as i32, x["bundle"].as_str().unwrap_or("").to_string())).collect())
        .unwrap_or_default()
}

#[cfg(not(test))]
pub use sys::*;
#[cfg(test)]
pub use fake::*;

#[cfg(test)]
#[path = "mac_fake.rs"]
pub mod fake;

#[cfg(not(test))]
mod sys {
    use super::*;
    use std::ffi::{c_char, c_long, c_void, CStr, CString};

    extern "C" {
        fn nd_free(p: *mut c_void);
        fn nd_notch_geometry(out: *mut f64);
        fn nd_attach_window(view: *mut c_void, w: f64, h: f64, shot: c_int) -> c_int;
        fn nd_set_ignores_mouse(view: *mut c_void, ignore: c_int);
        fn nd_mouse_location(x: *mut f64, y: *mut f64);
        fn nd_activate_self();
        fn nd_set_accessory();
        fn nd_app_name(b: *const c_char) -> *mut c_char;
        fn nd_app_icon_png(b: *const c_char, size: c_int, out: *mut *mut u8) -> usize;
        fn nd_frontmost_app() -> *mut c_char;
        fn nd_pb_change_count() -> c_long;
        fn nd_pb_read(text: *mut *mut c_char, png: *mut *mut u8, len: *mut usize) -> c_int;
        fn nd_pb_write_text(t: *const c_char);
        fn nd_pb_write_png(b: *const u8, len: usize);
        fn nd_cal_status() -> c_int;
        fn nd_cal_request();
        fn nd_cal_fetch_json(a: f64, b: f64) -> *mut c_char;
        fn nd_mic_auth() -> c_int;
        fn nd_mic_request();
        fn nd_audio_start(mode: c_int, cb: AudioCb, mic_uid: *const c_char, aec: c_int) -> c_int;
        fn nd_audio_age_ms(source: c_int) -> f64;
        fn nd_audio_aec_active() -> c_int;
        fn nd_audio_restart(source: c_int, mic_uid: *const c_char, aec: c_int);
        fn nd_audio_inputs() -> *mut c_char;
        fn nd_run_loop_for(secs: f64);
        fn nd_audio_stop();
        fn nd_audio_errors() -> c_int;
        fn nd_mic_users() -> *mut c_char;
        fn nd_power_watch();
        fn nd_power_take() -> c_int;
        fn nd_hotkey_set(choice: c_int);
        fn nd_hotkey_take() -> c_int;
        fn nd_status_item_install(png: *const u8, len: usize, name: *const c_char, dev: c_int);
        fn nd_option_down() -> c_int;
        fn nd_menu_take_action() -> c_int;
        fn nd_login_item_status() -> c_int;
        fn nd_login_item_set(on: c_int) -> c_int;
        fn nd_keychain_set(account: *const c_char, value: *const c_char) -> c_int;
        fn nd_keychain_get(account: *const c_char) -> *mut c_char;
        fn nd_notify_setup();
        fn nd_notify_allowed() -> c_int;
        fn nd_notify_post(id: *const c_char, title: *const c_char, body: *const c_char, url: *const c_char);
        fn nd_ocr_file(path: *const c_char) -> *mut c_char;
        fn nd_capture_screen(path: *const c_char);
        fn nd_capture_poll(msg: *mut *mut c_char) -> c_int;
        fn nd_media_info(art: *mut *mut u8, len: *mut usize) -> *mut c_char;
        fn nd_media_command(cmd: c_int) -> c_int;
    }

    fn take_string(p: *mut c_char) -> Option<String> {
        if p.is_null() {
            return None;
        }
        let s = unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned();
        unsafe { nd_free(p as *mut c_void) };
        Some(s)
    }

    fn take_bytes(p: *mut u8, len: usize) -> Option<Vec<u8>> {
        if p.is_null() || len == 0 {
            return None;
        }
        let v = unsafe { std::slice::from_raw_parts(p, len) }.to_vec();
        unsafe { nd_free(p as *mut c_void) };
        Some(v)
    }

    fn cstr(s: &str) -> CString {
        CString::new(s.replace('\0', "")).unwrap_or_default()
    }


    /// Must be called on the main thread.
    pub fn notch_geometry() -> Geometry {
        let mut o = [0f64; 7];
        unsafe { nd_notch_geometry(o.as_mut_ptr()) };
        Geometry {
            screen_x: o[0],
            screen_y: o[1],
            screen_w: o[2],
            screen_h: o[3],
            notch_w: o[4] as f32,
            notch_h: o[5] as f32,
            has_notch: o[6] > 0.5,
        }
    }

    pub fn attach_window(view: *mut c_void, w: f32, h: f32, screenshot: bool) -> bool {
        unsafe { nd_attach_window(view, w as f64, h as f64, screenshot as c_int) != 0 }
    }

    pub fn set_ignores_mouse(view: *mut c_void, ignore: bool) {
        unsafe { nd_set_ignores_mouse(view, ignore as c_int) }
    }

    pub fn mouse_location() -> (f64, f64) {
        let (mut x, mut y) = (0.0, 0.0);
        unsafe { nd_mouse_location(&mut x, &mut y) };
        (x, y)
    }

    pub fn activate_self() {
        unsafe { nd_activate_self() }
    }

    pub fn set_accessory() {
        unsafe { nd_set_accessory() }
    }

    pub fn app_name(bundle: &str) -> Option<String> {
        let c = cstr(bundle);
        take_string(unsafe { nd_app_name(c.as_ptr()) })
    }

    pub fn app_icon_png(bundle: &str, size: i32) -> Option<Vec<u8>> {
        let c = cstr(bundle);
        let mut p: *mut u8 = std::ptr::null_mut();
        let n = unsafe { nd_app_icon_png(c.as_ptr(), size, &mut p) };
        take_bytes(p, n)
    }

    pub fn frontmost_app() -> Option<String> {
        take_string(unsafe { nd_frontmost_app() })
    }


    pub fn pb_change_count() -> i64 {
        unsafe { nd_pb_change_count() as i64 }
    }

    pub fn pb_read() -> Paste {
        let mut t: *mut c_char = std::ptr::null_mut();
        let mut p: *mut u8 = std::ptr::null_mut();
        let mut n: usize = 0;
        let kind = unsafe { nd_pb_read(&mut t, &mut p, &mut n) };
        let text = take_string(t);
        let png = take_bytes(p, n);
        match kind {
            1 => text.map(Paste::Text).unwrap_or(Paste::Nothing),
            2 => png.map(Paste::Image).unwrap_or(Paste::Nothing),
            3 => Paste::Concealed,
            _ => Paste::Nothing,
        }
    }

    pub fn pb_write_text(s: &str) {
        let c = cstr(s);
        unsafe { nd_pb_write_text(c.as_ptr()) }
    }

    pub fn pb_write_png(b: &[u8]) {
        unsafe { nd_pb_write_png(b.as_ptr(), b.len()) }
    }

    /// 0 not determined, 1 restricted, 2 denied, 3 full access, 4 write only
    pub fn cal_status() -> i32 {
        unsafe { nd_cal_status() }
    }
    pub fn cal_request() {
        unsafe { nd_cal_request() }
    }
    pub fn cal_fetch_json(start: i64, end: i64) -> Option<String> {
        take_string(unsafe { nd_cal_fetch_json(start as f64, end as f64) })
    }

    /// 0 not determined, 1 restricted, 2 denied, 3 authorized
    pub fn mic_auth() -> i32 {
        unsafe { nd_mic_auth() }
    }
    pub fn mic_request() {
        unsafe { nd_mic_request() }
    }

    /// Start capturing: 0 microphone + system audio, 1 microphone only, 2 system audio only.
    /// Samples arrive at 16 kHz mono through `cb` (source 0 = microphone, 1 = system).
    pub fn audio_start(mode: i32, cb: AudioCb, mic_uid: &str, aec: bool) -> bool {
        let u = cstr(mic_uid);
        unsafe { nd_audio_start(mode, cb, u.as_ptr(), aec as c_int) == 0 }
    }

    /// Milliseconds since a source (0 microphone, 1 system audio) last delivered audio; None when off.
    pub fn audio_age_ms(source: i32) -> Option<f64> {
        let v = unsafe { nd_audio_age_ms(source) };
        (v >= 0.0).then_some(v)
    }

    pub fn audio_aec_active() -> bool {
        unsafe { nd_audio_aec_active() != 0 }
    }

    /// Restart one source: 0 microphone (with a new device / echo setting), 1 system audio.
    pub fn audio_restart(source: i32, mic_uid: &str, aec: bool) {
        let u = cstr(mic_uid);
        unsafe { nd_audio_restart(source, u.as_ptr(), aec as c_int) }
    }


    /// Microphones and other recording devices (aggregate devices left out).
    pub fn audio_inputs() -> Vec<InputDevice> {
        let Some(json) = take_string(unsafe { nd_audio_inputs() }) else { return Vec::new() };
        super::parse_inputs(&json)
    }
    pub fn audio_stop() {
        unsafe { nd_audio_stop() }
    }
    /// bit 1: microphone failed, bit 2: system audio failed, bit 4: macOS too old for system audio
    pub fn audio_errors() -> i32 {
        unsafe { nd_audio_errors() }
    }

    /// Bundle ids of the processes using a microphone right now (empty id = unknown app).
    pub fn mic_users() -> Vec<(i32, String)> {
        let Some(json) = take_string(unsafe { nd_mic_users() }) else { return Vec::new() };
        super::parse_mic_users(&json)
    }

    pub fn power_watch() {
        unsafe { nd_power_watch() }
    }
    /// Sleep or screen-lock events since the last call.
    pub fn power_take() -> i32 {
        unsafe { nd_power_take() }
    }
    /// 0 none, 1 ⌃⌥T, 2 ⌃⌥⌘T
    pub fn hotkey_set(choice: i32) {
        unsafe { nd_hotkey_set(choice) }
    }
    pub fn hotkey_take() -> i32 {
        unsafe { nd_hotkey_take() }
    }

    /// Open a URL or app with the system `open` command (off the UI thread).
    pub fn open(args: Vec<String>) {
        std::thread::spawn(move || {
            let _ = std::process::Command::new("/usr/bin/open").args(&args).status();
        });
    }

    pub fn open_url(url: &str) {
        open(vec![url.to_string()]);
    }

    pub fn open_bundle(bundle: &str) {
        open(vec!["-b".into(), bundle.to_string()]);
    }

    /// Put the BeheNotch icon in the menu bar (Open, Settings…, Quit). Main thread only.
    pub fn status_item_install(png: &[u8], name: &str, dev: bool) {
        let n = cstr(name);
        unsafe { nd_status_item_install(png.as_ptr(), png.len(), n.as_ptr(), dev as c_int) }
    }

    /// Is the Option (⌥) key held right now?
    pub fn option_down() -> bool {
        unsafe { nd_option_down() != 0 }
    }


    pub fn menu_take_action() -> MenuAction {
        match unsafe { nd_menu_take_action() } {
            1 => MenuAction::Open,
            2 => MenuAction::Settings,
            3 => MenuAction::Promote,
            _ => MenuAction::None,
        }
    }

    /// Some(true/false) when "open at login" can be used, None when it can't (not installed as an app).
    pub fn login_item() -> Option<bool> {
        match unsafe { nd_login_item_status() } {
            1 => Some(true),
            0 => Some(false),
            _ => None,
        }
    }

    pub fn set_login_item(on: bool) -> bool {
        unsafe { nd_login_item_set(on as c_int) == 1 }
    }


    pub fn keychain_set(account: &str, value: &str) -> bool {
        let a = cstr(&kc_account(account));
        let v = cstr(value);
        unsafe { nd_keychain_set(a.as_ptr(), v.as_ptr()) == 1 }
    }

    pub fn keychain_get(account: &str) -> Option<String> {
        let a = cstr(&kc_account(account));
        take_string(unsafe { nd_keychain_get(a.as_ptr()) }).filter(|s| !s.is_empty())
    }

    /// BeheNotch's own alerts (UNUserNotificationCenter). Only inside the app bundle.
    pub fn notify_setup() {
        unsafe { nd_notify_setup() }
    }

    /// Some(true/false) once macOS answered, None while unknown.
    pub fn notify_allowed() -> Option<bool> {
        match unsafe { nd_notify_allowed() } {
            1 => Some(true),
            0 => Some(false),
            _ => None,
        }
    }

    pub fn notify(id: &str, title: &str, body: &str, url: &str) {
        let (i, t, b, u) = (cstr(id), cstr(title), cstr(body), cstr(url));
        unsafe { nd_notify_post(i.as_ptr(), t.as_ptr(), b.as_ptr(), u.as_ptr()) }
    }

    /// Text found in a picture (Italian and English), or None.
    pub fn ocr_file(path: &std::path::Path) -> Option<String> {
        let p = cstr(&path.to_string_lossy());
        take_string(unsafe { nd_ocr_file(p.as_ptr()) })
    }

    pub fn capture_screen(path: &std::path::Path) {
        let p = cstr(&path.to_string_lossy());
        unsafe { nd_capture_screen(p.as_ptr()) }
    }


    pub fn capture_poll() -> Capture {
        let mut m: *mut c_char = std::ptr::null_mut();
        let s = unsafe { nd_capture_poll(&mut m) };
        let msg = take_string(m).unwrap_or_default();
        match s {
            1 => Capture::Working,
            2 => Capture::Done,
            3 => Capture::Failed(msg),
            _ => Capture::Idle,
        }
    }

    /// Now playing from macOS's media service (JSON and artwork), when macOS shares it.
    pub fn media_info() -> Option<(String, Option<Vec<u8>>)> {
        let mut p: *mut u8 = std::ptr::null_mut();
        let mut n: usize = 0;
        let json = take_string(unsafe { nd_media_info(&mut p, &mut n) });
        let art = take_bytes(p, n);
        json.map(|j| (j, art))
    }

    /// 2 play/pause, 4 next, 5 previous
    pub fn media_command(cmd: i32) -> bool {
        unsafe { nd_media_command(cmd) == 1 }
    }

    /// Run the main run loop for a moment (command-line tools that use Core Audio callbacks).
    pub fn run_loop_for(secs: f64) {
        unsafe { nd_run_loop_for(secs) }
    }
}
