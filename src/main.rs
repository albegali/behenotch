mod bundle;
mod calendar;
mod clipboard;
mod feed;
mod mac;
mod media;
mod shots;
mod store;
mod todo;
mod transcribe;
mod ui;
mod weather;

/// What the command line asks for.
#[derive(Debug, PartialEq)]
enum Command {
    /// Run the notch (optionally rendering one frame to a PNG with sample data).
    Run { screenshot: Option<std::path::PathBuf>, tab: Option<store::Tab> },
    /// Build BeheNotch.app (icon included) at the given path and exit.
    MakeBundle(std::path::PathBuf, bundle::Variant),
    /// Save the app icon as a PNG (used for the README) and exit.
    ExportLogo(String),
    DiagnoseAudio,
}

/// Options are read left to right; the first one that does a job and exits wins.
fn parse_args(args: &[String]) -> Command {
    let mut screenshot: Option<std::path::PathBuf> = None;
    let mut tab: Option<store::Tab> = None;
    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "--screenshot" if i + 1 < args.len() => {
                screenshot = Some(args[i + 1].clone().into());
                i += 1;
            }
            "--make-bundle" | "--make-dev-bundle" if i + 1 < args.len() => {
                let v = if args[i] == "--make-dev-bundle" { bundle::Variant::Dev } else { bundle::Variant::Prod };
                return Command::MakeBundle(args[i + 1].clone().into(), v);
            }
            "--export-logo" if i + 1 < args.len() => return Command::ExportLogo(args[i + 1].clone()),
            "--diagnose-audio" => return Command::DiagnoseAudio,
            "--tab" if i + 1 < args.len() => {
                tab = store::Tab::parse(&args[i + 1]);
                i += 1;
            }
            _ => {}
        }
        i += 1;
    }
    Command::Run { screenshot, tab }
}

fn main() -> eframe::Result<()> {
    let args: Vec<String> = std::env::args().collect();
    let (screenshot, tab) = match parse_args(&args) {
        Command::Run { screenshot, tab } => (screenshot, tab),
        Command::MakeBundle(path, v) => match bundle::make_bundle(&path, v) {
            Ok(()) => std::process::exit(0),
            Err(e) => {
                eprintln!("{e}");
                std::process::exit(1);
            }
        },
        Command::ExportLogo(path) => {
            let ok = bundle::app_icon(512).save(&path).is_ok();
            std::process::exit(if ok { 0 } else { 1 });
        }
        Command::DiagnoseAudio => {
            transcribe::audio::diagnose();
            std::process::exit(0);
        }
    };

    let shot = screenshot.is_some();
    if !shot {
        // A DEV app made before the latest project build replaces itself with the newer one.
        if bundle::refresh_dev_app() {
            return Ok(());
        }
        close_older_copies();
    }
    let size = if shot { [ui::SHOT_W, ui::SHOT_H] } else { [ui::WIN_W, ui::WIN_H] };
    let mut viewport = egui::ViewportBuilder::default()
        .with_title(bundle::name())
        .with_inner_size(size)
        .with_decorations(false)
        .with_transparent(true)
        .with_resizable(false)
        .with_has_shadow(false)
        .with_taskbar(false);
    if shot {
        viewport = viewport.with_active(false);
    } else {
        viewport = viewport.with_window_level(egui::WindowLevel::AlwaysOnTop).with_active(false);
    }
    let mut options = eframe::NativeOptions { viewport, ..Default::default() };
    options.event_loop_builder = Some(Box::new(|builder| {
        use winit::platform::macos::EventLoopBuilderExtMacOS;
        builder.with_activate_ignoring_other_apps(false);
    }));

    eframe::run_native(
        "BeheNotch",
        options,
        Box::new(move |cc| Ok(Box::new(ui::NotchApp::new(cc, screenshot, tab)))),
    )
}

/// One copy of each kind at a time: a DEV copy closes other DEV copies (and the old
/// Notch Desk); the Applications copy closes other Applications copies. Test runs that
/// only take a picture or build the app are left alone.
fn close_older_copies() {
    const PROD: &str = "/Applications/BeheNotch.app/";
    let me = std::process::id();
    let i_am_prod = !bundle::is_dev();
    let Ok(out) = std::process::Command::new("/bin/ps").args(["-axo", "pid=,command="]).output() else { return };
    for line in String::from_utf8_lossy(&out.stdout).lines() {
        let line = line.trim();
        let Some((pid, cmd)) = line.split_once(' ') else { continue };
        let Ok(pid) = pid.trim().parse::<u32>() else { continue };
        if pid == me {
            continue;
        }
        let program = cmd.split(" --").next().unwrap_or(cmd).trim();
        let ours = program.ends_with("/behenotch") || program.ends_with("/notchdesk");
        if !ours || cmd.contains("--screenshot") || cmd.contains("--make-") {
            continue;
        }
        let old_notch_desk = program.contains("Notch Desk.app") || program.ends_with("/notchdesk");
        let is_prod = program.starts_with(PROD);
        if old_notch_desk || is_prod == i_am_prod {
            let _ = std::process::Command::new("/bin/kill").arg(pid.to_string()).status();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(a: &[&str]) -> Vec<String> {
        std::iter::once("behenotch").chain(a.iter().copied()).map(String::from).collect()
    }

    #[test]
    fn command_line() {
        assert_eq!(parse_args(&args(&[])), Command::Run { screenshot: None, tab: None });
        assert_eq!(
            parse_args(&args(&["--screenshot", "shot.png", "--tab", "Transcribe"])),
            Command::Run { screenshot: Some("shot.png".into()), tab: Some(store::Tab::Transcribe) }
        );
        assert_eq!(parse_args(&args(&["--tab", "nope"])), Command::Run { screenshot: None, tab: None });
        assert_eq!(parse_args(&args(&["--make-bundle", "/tmp/B.app"])), Command::MakeBundle("/tmp/B.app".into(), bundle::Variant::Prod));
        assert_eq!(parse_args(&args(&["--tab", "todo", "--make-dev-bundle", "D.app"])), Command::MakeBundle("D.app".into(), bundle::Variant::Dev));
        assert_eq!(parse_args(&args(&["--export-logo", "logo.png", "--diagnose-audio"])), Command::ExportLogo("logo.png".into()));
        assert_eq!(parse_args(&args(&["--diagnose-audio"])), Command::DiagnoseAudio);
        // A flag without its value is ignored.
        assert_eq!(parse_args(&args(&["--screenshot"])), Command::Run { screenshot: None, tab: None });
        assert_eq!(parse_args(&args(&["--unknown", "--make-bundle"])), Command::Run { screenshot: None, tab: None });
    }
}
