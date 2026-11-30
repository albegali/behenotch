fn main() {
    let built = std::process::Command::new("/bin/date")
        .arg("+%-d %b %H:%M")
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .unwrap_or_default();
    println!("cargo:rustc-env=BEHENOTCH_BUILT={built}");
    println!("cargo:rerun-if-changed=native/bridge.m");
    println!("cargo:rerun-if-changed=native/audio.m");
    println!("cargo:rerun-if-changed=src");
    println!("cargo:rerun-if-changed=assets");
    println!("cargo:rerun-if-changed=native/Info.plist");
    cc::Build::new()
        .file("native/bridge.m")
        .file("native/audio.m")
        .flag("-fobjc-arc")
        .flag("-fmodules")
        .flag("-Wno-deprecated-declarations")
        .compile("ndbridge");
    for fw in ["Cocoa", "AppKit", "Foundation", "EventKit", "AVFoundation", "AVFAudio", "ServiceManagement", "Security", "UserNotifications", "Vision", "ScreenCaptureKit", "ImageIO", "UniformTypeIdentifiers", "CoreGraphics", "CoreAudio", "Carbon"] {
        println!("cargo:rustc-link-lib=framework={fw}");
    }
    // Embed Info.plist so permission prompts (speech, microphone, calendar) work
    // even when the bare program is started outside an app bundle.
    let plist = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("native/Info.plist");
    println!("cargo:rustc-link-arg=-Wl,-sectcreate,__TEXT,__info_plist,{}", plist.display());
}
