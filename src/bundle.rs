//! BeheNotch as a real Mac app: icon, app bundle, and installing it into Applications.
//!
//! macOS only lets an app use the microphone, speech recognition and Full Disk Access when
//! it runs as its own app bundle. A bare program started by another app inherits that app's
//! permissions (and is stopped when it asks for the microphone), so dictation is only offered
//! from the bundle.

use image::{imageops::FilterType, Rgba, RgbaImage};
use std::path::{Path, PathBuf};

pub const ICON_PNG: &[u8] = include_bytes!("../assets/icon.png");
const INFO_PLIST: &str = include_str!("../native/Info.plist");
pub const APP_NAME: &str = "BeheNotch";
pub const DEV_NAME: &str = "BeheNotch DEV";
pub const INSTALL_PATH: &str = "/Applications/BeheNotch.app";
pub const PROD_ID: &str = "com.behenotch.app";
pub const DEV_ID: &str = "com.behenotch.app.dev";

/// Which copy is running: the one in Applications ("prod") or the project's DEV build.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Variant {
    Dev,
    Prod,
}

fn bundle_id(app: &Path) -> Option<String> {
    let v = plist::Value::from_file(app.join("Contents/Info.plist")).ok()?;
    v.as_dictionary()?.get("CFBundleIdentifier")?.as_string().map(|s| s.to_string())
}

pub fn variant() -> Variant {
    static V: std::sync::OnceLock<Variant> = std::sync::OnceLock::new();
    *V.get_or_init(|| match running_bundle().and_then(|b| bundle_id(&b)) {
        Some(id) if id == PROD_ID => Variant::Prod,
        _ => Variant::Dev,
    })
}

pub fn is_dev() -> bool {
    variant() == Variant::Dev
}

pub fn name() -> &'static str {
    if is_dev() {
        DEV_NAME
    } else {
        APP_NAME
    }
}

/// Where the DEV app bundle lives: the project's dist folder.
pub fn dev_bundle_path() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("dist").join(format!("{DEV_NAME}.app"))
}

/// When this build was made (shown in Settings to tell the copies apart).
pub const BUILT: &str = env!("BEHENOTCH_BUILT");

/// Is the Applications copy running right now?
pub fn prod_running() -> bool {
    std::process::Command::new("/usr/bin/pgrep")
        .args(["-f", "/Applications/BeheNotch.app/Contents/MacOS/behenotch"])
        .output()
        .map(|o| !o.stdout.is_empty())
        .unwrap_or(false)
}

/// The .app this program runs from, if any.
pub fn running_bundle() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    exe.ancestors().find(|p| p.extension().map(|e| e == "app").unwrap_or(false)).map(|p| p.to_path_buf())
}

pub fn is_bundled() -> bool {
    running_bundle().is_some()
}

pub fn installed() -> bool {
    Path::new(INSTALL_PATH).join("Contents/MacOS/behenotch").exists()
}

fn lum(p: &Rgba<u8>) -> u32 {
    (p[0] as u32 * 3 + p[1] as u32 * 6 + p[2] as u32) / 10
}

/// The picture cut to its rounded square (the black around it made transparent),
/// centred on a transparent canvas the way macOS icons are drawn.
pub fn app_icon_for(size: u32, dev: bool) -> RgbaImage {
    let mut img = app_icon(size);
    if dev {
        // A gold band across the lower-right corner marks the DEV copy.
        let s = size as f32;
        let m = s * 100.0 / 1024.0;
        for (x, y, p) in img.enumerate_pixels_mut() {
            let (fx, fy) = (x as f32, y as f32);
            let d = (fx - m) + (fy - m); // distance along the diagonal from the icon's top-left
            let n = s - 2.0 * m;
            if p[3] > 0 && d > n * 1.42 && d < n * 1.62 {
                *p = Rgba([214, 170, 96, p[3]]);
            }
        }
    }
    img
}

pub fn app_icon(size: u32) -> RgbaImage {
    let src = image::load_from_memory(ICON_PNG).map(|i| i.to_rgba8()).unwrap_or_else(|_| RgbaImage::new(64, 64));
    let (w, h) = src.dimensions();
    let (cy, cx) = (h / 2, w / 2);
    let left = (0..w).find(|&x| lum(src.get_pixel(x, cy)) > 60).unwrap_or(0);
    let right = (0..w).rev().find(|&x| lum(src.get_pixel(x, cy)) > 60).unwrap_or(w - 1);
    let top = (0..h).find(|&y| lum(src.get_pixel(cx, y)) > 60).unwrap_or(0);
    let bottom = (0..h).rev().find(|&y| lum(src.get_pixel(cx, y)) > 60).unwrap_or(h - 1);
    let side = (right - left).max(bottom - top).max(8);
    let cropped = image::imageops::crop_imm(&src, left, top, side.min(w - left), side.min(h - top)).to_image();
    let inner = ((size as f32) * 824.0 / 1024.0).round() as u32;
    let mut scaled = image::imageops::resize(&cropped, inner, inner, FilterType::Lanczos3);
    // Rounded-square mask with soft edges.
    let r = inner as f32 * 0.225;
    let n = inner as f32;
    for (x, y, p) in scaled.enumerate_pixels_mut() {
        let fx = x as f32 + 0.5;
        let fy = y as f32 + 0.5;
        let dx = (r - fx).max(fx - (n - r)).max(0.0);
        let dy = (r - fy).max(fy - (n - r)).max(0.0);
        let d = (dx * dx + dy * dy).sqrt();
        let a = (r - d + 0.5).clamp(0.0, 1.0);
        p[3] = (p[3] as f32 * a) as u8;
    }
    let mut out = RgbaImage::new(size, size);
    let off = (size - inner) / 2;
    image::imageops::overlay(&mut out, &scaled, off as i64, off as i64);
    out
}

fn run(cmd: &str, args: &[&str]) -> Result<(), String> {
    let st = std::process::Command::new(cmd).args(args).status().map_err(|e| format!("{cmd}: {e}"))?;
    if st.success() {
        Ok(())
    } else {
        Err(format!("{cmd} failed"))
    }
}

/// Build the app bundle at `dest` from the running program, as the DEV or the Applications copy.
pub fn make_bundle(dest: &Path, v: Variant) -> Result<(), String> {
    let dev = v == Variant::Dev;
    let exe = newest_build();
    let tmp = std::env::temp_dir().join(format!("behenotch-bundle-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    let app = tmp.join(format!("{}.app", if dev { DEV_NAME } else { APP_NAME }));
    let contents = app.join("Contents");
    std::fs::create_dir_all(contents.join("MacOS")).map_err(|e| e.to_string())?;
    std::fs::create_dir_all(contents.join("Resources")).map_err(|e| e.to_string())?;
    std::fs::copy(&exe, contents.join("MacOS/behenotch")).map_err(|e| e.to_string())?;
    let plist_text = if dev {
        INFO_PLIST
            .replace(&format!("<string>{PROD_ID}</string>"), &format!("<string>{DEV_ID}</string>"))
            .replace("<string>BeheNotch</string>", &format!("<string>{DEV_NAME}</string>"))
    } else {
        INFO_PLIST.to_string()
    };
    std::fs::write(contents.join("Info.plist"), plist_text).map_err(|e| e.to_string())?;
    std::fs::write(contents.join("PkgInfo"), "APPL????").map_err(|e| e.to_string())?;
    // Icon set → .icns
    let set = tmp.join("AppIcon.iconset");
    std::fs::create_dir_all(&set).map_err(|e| e.to_string())?;
    let big = app_icon_for(1024, dev);
    for s in [16u32, 32, 128, 256, 512] {
        for (scale, suffix) in [(1u32, ""), (2, "@2x")] {
            let px = s * scale;
            let img = image::imageops::resize(&big, px, px, FilterType::Lanczos3);
            img.save(set.join(format!("icon_{s}x{s}{suffix}.png"))).map_err(|e| e.to_string())?;
        }
    }
    let icns = contents.join("Resources/AppIcon.icns");
    run("/usr/bin/iconutil", &["-c", "icns", set.to_str().unwrap_or(""), "-o", icns.to_str().unwrap_or("")])?;
    run("/usr/bin/codesign", &["--force", "--sign", "-", "--identifier", if dev { DEV_ID } else { PROD_ID }, app.to_str().unwrap_or("")])?;
    if dest.exists() {
        std::fs::remove_dir_all(dest).map_err(|e| format!("Couldn't replace the old copy: {e}"))?;
    }
    if let Some(parent) = dest.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    run("/usr/bin/ditto", &[app.to_str().unwrap_or(""), dest.to_str().unwrap_or("")])?;
    let _ = std::fs::remove_dir_all(&tmp);
    // Mark the bundle's program as made now, so it never looks older than the build it came from.
    let _ = run("/usr/bin/touch", &[dest.join("Contents/MacOS/behenotch").to_str().unwrap_or("")]);
    Ok(())
}

fn modified(p: &Path) -> Option<std::time::SystemTime> {
    std::fs::metadata(p).and_then(|m| m.modified()).ok()
}

/// The newest BeheNotch program available: this one, or a newer build in the project
/// (Craft Anything rebuilds the project after each change, while an app bundle keeps the
/// program it was made with).
pub fn newest_build() -> PathBuf {
    let me = std::env::current_exe().unwrap_or_default();
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut best = (modified(&me), me.clone());
    for c in [root.join("target/release/behenotch"), root.join("target/debug/behenotch")] {
        if let Some(t) = modified(&c) {
            if best.0.map(|b| t > b).unwrap_or(true) {
                best = (Some(t), c);
            }
        }
    }
    best.1
}

/// The DEV app checks at start whether the project has a newer build; if so it rebuilds
/// itself from it, starts the new copy and returns true (the caller then exits).
pub fn refresh_dev_app() -> bool {
    let Some(app) = running_bundle() else { return false };
    if !is_dev() || app != dev_bundle_path() {
        return false;
    }
    let me = std::env::current_exe().unwrap_or_default();
    let newest = newest_build();
    if newest == me {
        return false;
    }
    // Older than this program by more than a few seconds means it really is newer code.
    match (modified(&newest), modified(&me)) {
        (Some(a), Some(b)) if a > b + std::time::Duration::from_secs(2) => {}
        _ => return false,
    }
    if make_bundle(&app, Variant::Dev).is_err() {
        return false;
    }
    let _ = std::process::Command::new("/usr/bin/open").args(["-n", app.to_str().unwrap_or("")]).status();
    true
}

/// Replace BeheNotch in Applications with the newest build and restart it there, taking
/// this copy's settings along. This copy keeps running.
pub fn update_applications(settings_dir: &Path) -> Result<(), String> {
    let _ = std::process::Command::new("/usr/bin/pkill").args(["-f", "/Applications/BeheNotch.app/Contents/MacOS/behenotch"]).status();
    std::thread::sleep(std::time::Duration::from_millis(400));
    make_bundle(Path::new(INSTALL_PATH), Variant::Prod)?;
    // Same settings in both copies (sign-ins and keys stay per copy, in the Keychain).
    if let Some(base) = settings_dir.parent() {
        let prod = base.join("BeheNotch");
        if settings_dir != prod {
            let _ = std::fs::create_dir_all(&prod);
            let _ = std::fs::copy(settings_dir.join("settings.json"), prod.join("settings.json"));
        }
    }
    run("/usr/bin/open", &["-n", INSTALL_PATH])
}

/// Build the DEV app (with its own permissions), open it, and quit this bare copy.
pub fn open_dev_app() -> Result<(), String> {
    let dest = dev_bundle_path();
    make_bundle(&dest, Variant::Dev)?;
    run("/usr/bin/open", &["-n", dest.to_str().unwrap_or("")])?;
    std::process::exit(0);
}
