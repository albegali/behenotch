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
    #[cfg(test)]
    if TEST_PROD.load(std::sync::atomic::Ordering::Relaxed) {
        return false;
    }
    variant() == Variant::Dev
}

/// Tests: behave as the Applications copy (`is_dev()` false).
#[cfg(test)]
pub static TEST_PROD: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// Tests: behave as if running from an app bundle (`is_bundled()` true).
#[cfg(test)]
pub static TEST_BUNDLED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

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
#[cfg(test)]
pub fn prod_running() -> bool {
    tests::PROD_RUNNING.load(std::sync::atomic::Ordering::Relaxed)
}
#[cfg(not(test))]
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
    #[cfg(test)]
    if TEST_BUNDLED.load(std::sync::atomic::Ordering::Relaxed) {
        return true;
    }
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

/// The signing certificate made once on this Mac (Keychain Access › Certificate Assistant ›
/// Create a Certificate, type "Code Signing"). macOS ties permissions (microphone, system
/// audio, Full Disk Access…) to the signature: with a certificate they survive rebuilds,
/// while an ad-hoc signature changes with every build and macOS asks again.
pub const SIGN_IDENTITY: &str = "BeheNotch Local";

/// Which identity signs: `BEHENOTCH_SIGN_IDENTITY` when set ("-" forces ad-hoc), else
/// "BeheNotch Local".
fn sign_identity(env: Option<String>) -> String {
    env.map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).unwrap_or_else(|| SIGN_IDENTITY.into())
}

/// Sign `app` with `identity`; when that certificate isn't in the Keychain, sign ad-hoc.
/// Returns the identity used ("-" for ad-hoc).
fn sign(app: &Path, bundle_id: &str, identity: &str) -> Result<String, String> {
    let path = app.to_str().unwrap_or("");
    if identity != "-" {
        // Quiet: without the certificate codesign only says it found no identity.
        let ok = std::process::Command::new("/usr/bin/codesign")
            .args(["--force", "--sign", identity, "--identifier", bundle_id, path])
            .stderr(std::process::Stdio::null())
            .status()
            .map(|s| s.success())
            .unwrap_or(false);
        if ok {
            return Ok(identity.to_string());
        }
    }
    run("/usr/bin/codesign", &["--force", "--sign", "-", "--identifier", bundle_id, path])?;
    Ok("-".into())
}

/// Start a program that keeps running on its own (open an app, stop a copy). Tests record
/// the call instead.
#[cfg(not(test))]
fn launch(cmd: &str, args: &[&str]) -> Result<(), String> {
    run(cmd, args)
}
#[cfg(test)]
fn launch(cmd: &str, args: &[&str]) -> Result<(), String> {
    tests::LAUNCHED.lock().unwrap().push(format!("{cmd} {}", args.join(" ")));
    Ok(())
}

/// Build the app bundle at `dest` from the running program, as the DEV or the Applications copy.
pub fn make_bundle(dest: &Path, v: Variant) -> Result<(), String> {
    make_bundle_from(&newest_build(), dest, v)
}

/// Build the app bundle at `dest` around the program `exe`.
fn make_bundle_from(exe: &Path, dest: &Path, v: Variant) -> Result<(), String> {
    let dev = v == Variant::Dev;
    let tmp = std::env::temp_dir().join(format!("behenotch-bundle-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    let app = tmp.join(format!("{}.app", if dev { DEV_NAME } else { APP_NAME }));
    let contents = app.join("Contents");
    std::fs::create_dir_all(contents.join("MacOS")).map_err(|e| e.to_string())?;
    std::fs::create_dir_all(contents.join("Resources")).map_err(|e| e.to_string())?;
    std::fs::copy(exe, contents.join("MacOS/behenotch")).map_err(|e| e.to_string())?;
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
    let big = big_icon(dev);
    for s in [16u32, 32, 128, 256, 512] {
        for (scale, suffix) in [(1u32, ""), (2, "@2x")] {
            let px = s * scale;
            // (Tests build many bundles in a debug build: a cheaper filter keeps them fast.)
            let img = image::imageops::resize(&big, px, px, if cfg!(test) { FilterType::Nearest } else { FilterType::Lanczos3 });
            img.save(set.join(format!("icon_{s}x{s}{suffix}.png"))).map_err(|e| e.to_string())?;
        }
    }
    let icns = contents.join("Resources/AppIcon.icns");
    run("/usr/bin/iconutil", &["-c", "icns", set.to_str().unwrap_or(""), "-o", icns.to_str().unwrap_or("")])?;
    sign(&app, if dev { DEV_ID } else { PROD_ID }, &sign_identity(std::env::var("BEHENOTCH_SIGN_IDENTITY").ok()))?;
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

/// The 1024-pixel icon the icon set is made from (tests compute it once).
fn big_icon(dev: bool) -> RgbaImage {
    #[cfg(test)]
    {
        static C: std::sync::OnceLock<(RgbaImage, RgbaImage)> = std::sync::OnceLock::new();
        let c = C.get_or_init(|| (app_icon_for(1024, false), app_icon_for(1024, true)));
        if dev {
            c.1.clone()
        } else {
            c.0.clone()
        }
    }
    #[cfg(not(test))]
    app_icon_for(1024, dev)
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
    let me = std::env::current_exe().unwrap_or_default();
    refresh_dev_app_with(&app, &dev_bundle_path(), &me, &newest_build())
}

/// `refresh_dev_app` for the bundle `app` (running `me`), given the DEV bundle's place and
/// the newest build.
fn refresh_dev_app_with(app: &Path, dev_path: &Path, me: &Path, newest: &Path) -> bool {
    if !is_dev() || app != dev_path {
        return false;
    }
    if newest == me {
        return false;
    }
    // Older than this program by more than a few seconds means it really is newer code.
    match (modified(newest), modified(me)) {
        (Some(a), Some(b)) if a > b + std::time::Duration::from_secs(2) => {}
        _ => return false,
    }
    if make_bundle_from(newest, app, Variant::Dev).is_err() {
        return false;
    }
    let _ = launch("/usr/bin/open", &["-n", app.to_str().unwrap_or("")]);
    true
}

/// Replace BeheNotch in Applications with the newest build and restart it there, taking
/// this copy's settings along. This copy keeps running.
pub fn update_applications(settings_dir: &Path) -> Result<(), String> {
    update_applications_at(settings_dir, Path::new(INSTALL_PATH), &newest_build())
}

/// `update_applications` installing the program `exe` at `install`.
fn update_applications_at(settings_dir: &Path, install: &Path, exe: &Path) -> Result<(), String> {
    let _ = launch("/usr/bin/pkill", &["-f", &format!("{}/Contents/MacOS/behenotch", install.display())]);
    std::thread::sleep(std::time::Duration::from_millis(if cfg!(test) { 1 } else { 400 }));
    make_bundle_from(exe, install, Variant::Prod)?;
    // Same settings in both copies (sign-ins and keys stay per copy, in the Keychain).
    if let Some(base) = settings_dir.parent() {
        let prod = base.join("BeheNotch");
        if settings_dir != prod {
            let _ = std::fs::create_dir_all(&prod);
            let _ = std::fs::copy(settings_dir.join("settings.json"), prod.join("settings.json"));
        }
    }
    launch("/usr/bin/open", &["-n", install.to_str().unwrap_or("")])
}

/// Build the DEV app (with its own permissions), open it, and quit this bare copy.
pub fn open_dev_app() -> Result<(), String> {
    start_dev_app(&dev_bundle_path(), &newest_build())?;
    std::process::exit(0);
}

/// Build the DEV app at `dest` around `exe` and open it.
fn start_dev_app(dest: &Path, exe: &Path) -> Result<(), String> {
    make_bundle_from(exe, dest, Variant::Dev)?;
    launch("/usr/bin/open", &["-n", dest.to_str().unwrap_or("")])
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::sync::atomic::Ordering;
    use std::sync::Mutex;

    /// Tests: is "the Applications copy" running (instead of asking pgrep)?
    pub(crate) static PROD_RUNNING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    /// Programs `launch` would have started.
    pub(crate) static LAUNCHED: Mutex<Vec<String>> = Mutex::new(Vec::new());
    /// make_bundle uses one scratch folder per process: one build at a time.
    static BUILD: Mutex<()> = Mutex::new(());

    fn dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("bn-bundle-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    /// A small real program to put in the bundle (codesign needs a Mach-O file).
    fn small_exe(d: &Path, name: &str, age_secs: u64) -> PathBuf {
        let p = d.join(name);
        std::fs::copy("/usr/bin/true", &p).unwrap();
        let t = std::time::SystemTime::now() - std::time::Duration::from_secs(age_secs);
        std::fs::File::options().write(true).open(&p).unwrap().set_modified(t).unwrap();
        p
    }

    #[test]
    fn icon_is_a_rounded_square_with_a_dev_band() {
        let i = app_icon(64);
        assert_eq!(i.dimensions(), (64, 64));
        assert_eq!(i.get_pixel(0, 0)[3], 0, "transparent margin");
        assert_eq!(i.get_pixel(32, 32)[3], 255, "opaque centre");
        let dev = app_icon_for(64, true);
        let prod = app_icon_for(64, false);
        assert_eq!(prod, i);
        assert_ne!(dev, prod);
        assert!(dev.pixels().any(|p| p.0 == [214, 170, 96, p[3]] && p[3] > 0), "gold band on the DEV icon");
        assert_eq!(lum(&Rgba([10, 20, 30, 255])), (30 + 120 + 30) / 10);
    }

    #[test]
    fn which_copy_is_running() {
        let _g = crate::mac::fake::serial();
        // Tests don't run from a bundle: the DEV copy, not bundled.
        assert_eq!(variant(), Variant::Dev);
        assert!(running_bundle().is_none());
        assert!(is_dev() && !is_bundled());
        assert_eq!(name(), DEV_NAME);
        TEST_PROD.store(true, Ordering::Relaxed);
        TEST_BUNDLED.store(true, Ordering::Relaxed);
        assert!(!is_dev() && is_bundled());
        assert_eq!(name(), APP_NAME);
        TEST_PROD.store(false, Ordering::Relaxed);
        TEST_BUNDLED.store(false, Ordering::Relaxed);
        assert!(!prod_running());
        PROD_RUNNING.store(true, Ordering::Relaxed);
        assert!(prod_running());
        PROD_RUNNING.store(false, Ordering::Relaxed);
        assert!(dev_bundle_path().ends_with("dist/BeheNotch DEV.app"));
        assert!(!BUILT.is_empty());
        let _ = installed();
        assert!(newest_build().exists());
    }

    #[test]
    fn helper_programs() {
        assert!(run("/usr/bin/true", &[]).is_ok());
        assert_eq!(run("/usr/bin/false", &[]), Err("/usr/bin/false failed".into()));
        assert!(run("/no/such/program", &[]).unwrap_err().starts_with("/no/such/program: "));
        assert!(modified(Path::new("/no/such/file")).is_none());
    }

    #[test]
    fn builds_both_copies() {
        let _b = BUILD.lock().unwrap_or_else(|e| e.into_inner());
        let d = dir("make");
        let exe = small_exe(&d, "prog", 0);
        let prod = d.join("out/BeheNotch.app");
        make_bundle_from(&exe, &prod, Variant::Prod).unwrap();
        assert_eq!(bundle_id(&prod).as_deref(), Some(PROD_ID));
        assert_eq!(std::fs::read_to_string(prod.join("Contents/PkgInfo")).unwrap(), "APPL????");
        assert!(prod.join("Contents/Resources/AppIcon.icns").exists());
        assert!(prod.join("Contents/MacOS/behenotch").exists());
        // Building again replaces the old copy.
        std::fs::write(prod.join("Contents/stale"), b"x").unwrap();
        let dev = d.join("BeheNotch DEV.app");
        make_bundle_from(&exe, &dev, Variant::Dev).unwrap();
        make_bundle_from(&exe, &prod, Variant::Prod).unwrap();
        assert!(!prod.join("Contents/stale").exists());
        assert_eq!(bundle_id(&dev).as_deref(), Some(DEV_ID));
        assert!(std::fs::read_to_string(dev.join("Contents/Info.plist")).unwrap().contains(DEV_NAME));
        // A program that isn't there.
        assert!(make_bundle_from(&d.join("missing"), &d.join("x.app"), Variant::Prod).is_err());
        assert!(bundle_id(&d.join("x.app")).is_none());
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn dev_copy_rebuilds_itself_from_newer_code() {
        let _g = crate::mac::fake::serial();
        let _b = BUILD.lock().unwrap_or_else(|e| e.into_inner());
        LAUNCHED.lock().unwrap().clear();
        let d = dir("refresh");
        let app = d.join("BeheNotch DEV.app");
        let me = small_exe(&d, "me", 600);
        let newer = small_exe(&d, "newer", 0);
        let older = small_exe(&d, "older", 1200);
        assert!(!refresh_dev_app_with(&app, &d.join("other.app"), &me, &newer), "not the DEV bundle");
        assert!(!refresh_dev_app_with(&app, &app, &me, &me), "already the newest");
        assert!(!refresh_dev_app_with(&app, &app, &me, &older), "the other build is older");
        assert!(!refresh_dev_app_with(&app, &app, &me, &d.join("gone")));
        TEST_PROD.store(true, Ordering::Relaxed);
        assert!(!refresh_dev_app_with(&app, &app, &me, &newer), "the Applications copy never does this");
        TEST_PROD.store(false, Ordering::Relaxed);
        assert!(refresh_dev_app_with(&app, &app, &me, &newer));
        assert_eq!(bundle_id(&app).as_deref(), Some(DEV_ID));
        assert_eq!(LAUNCHED.lock().unwrap().last().unwrap(), &format!("/usr/bin/open -n {}", app.display()));
        // The bundle can't be written (its folder is a file): nothing is started.
        std::fs::write(d.join("file"), b"x").unwrap();
        let bad = d.join("file/t.app");
        LAUNCHED.lock().unwrap().clear();
        assert!(!refresh_dev_app_with(&bad, &bad, &me, &newer));
        assert!(LAUNCHED.lock().unwrap().is_empty());
        assert!(!refresh_dev_app(), "tests don't run from a bundle");
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn updates_the_installed_copy_and_carries_settings() {
        let _b = BUILD.lock().unwrap_or_else(|e| e.into_inner());
        let d = dir("update");
        let exe = small_exe(&d, "prog", 0);
        let dev_settings = d.join("support/BeheNotch DEV");
        std::fs::create_dir_all(&dev_settings).unwrap();
        std::fs::write(dev_settings.join("settings.json"), r#"{"accent":4}"#).unwrap();
        let install = d.join("Applications/BeheNotch.app");
        LAUNCHED.lock().unwrap().clear();
        update_applications_at(&dev_settings, &install, &exe).unwrap();
        assert_eq!(bundle_id(&install).as_deref(), Some(PROD_ID));
        assert_eq!(std::fs::read_to_string(d.join("support/BeheNotch/settings.json")).unwrap(), r#"{"accent":4}"#);
        let l = LAUNCHED.lock().unwrap().clone();
        assert_eq!(l[0], format!("/usr/bin/pkill -f {}/Contents/MacOS/behenotch", install.display()));
        assert_eq!(l[1], format!("/usr/bin/open -n {}", install.display()));
        // From the Applications copy's own folder: no copy onto itself.
        let prod_settings = d.join("support/BeheNotch");
        update_applications_at(&prod_settings, &install, &exe).unwrap();
        assert!(update_applications_at(&prod_settings, &install, &d.join("missing")).is_err());
        // Opening the DEV app.
        let dev = d.join("dist/BeheNotch DEV.app");
        start_dev_app(&dev, &exe).unwrap();
        assert_eq!(bundle_id(&dev).as_deref(), Some(DEV_ID));
        assert!(start_dev_app(&dev, &d.join("missing")).is_err());
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn signs_with_the_certificate_else_ad_hoc() {
        assert_eq!(sign_identity(None), "BeheNotch Local");
        assert_eq!(sign_identity(Some("  ".into())), "BeheNotch Local");
        assert_eq!(sign_identity(Some(" -".into())), "-");
        assert_eq!(sign_identity(Some("Other cert".into())), "Other cert");
        let dir = std::env::temp_dir().join(format!("bn-sign-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let exe = dir.join("prog");
        std::fs::copy("/usr/bin/true", &exe).unwrap();
        let requirement = |p: &Path| {
            let o = std::process::Command::new("/usr/bin/codesign").args(["-dr", "-"]).arg(p).output().unwrap();
            String::from_utf8_lossy(&o.stdout).to_string() + &String::from_utf8_lossy(&o.stderr)
        };
        // Ad-hoc on request.
        assert_eq!(sign(&exe, "com.behenotch.test", "-").unwrap(), "-");
        assert!(requirement(&exe).contains("cdhash"), "ad-hoc: tied to this exact build");
        // A certificate that isn't in the Keychain: ad-hoc instead of failing.
        assert_eq!(sign(&exe, "com.behenotch.test", "No Such Certificate 7f3a").unwrap(), "-");
        // With the certificate (on Macs where it was made): a requirement that stays the
        // same from one build to the next.
        let have = std::process::Command::new("/usr/bin/security").args(["find-identity", "-p", "codesigning"]).output().map(|o| String::from_utf8_lossy(&o.stdout).contains(SIGN_IDENTITY)).unwrap_or(false);
        if have {
            assert_eq!(sign(&exe, "com.behenotch.test", SIGN_IDENTITY).unwrap(), SIGN_IDENTITY);
            let r = requirement(&exe);
            assert!(r.contains("certificate leaf") && !r.contains("cdhash"), "{r}");
        }
        // Nothing to sign.
        assert!(sign(&dir.join("missing"), "com.behenotch.test", "-").is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
