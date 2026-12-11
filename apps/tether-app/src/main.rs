//! Tether app for the Sony A7 IV.
//!
//! No console window follows the app around: it is a desktop application. The console
//! is detached at startup instead of the binary being built without one, because
//! `--diagnose` has to be able to print to the terminal it was run from — and a
//! GUI-subsystem binary cannot.
//!
//! Panics are also written to `crash.txt` beside the executable, because after the
//! console is gone there is nowhere else for them to go.

mod connection;
mod review;
mod transfers;
mod ui;

use std::fmt::Write as _;
use std::path::PathBuf;

/// What the command line asked the app to do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Command {
    Run,
    Help,
    Version,
    Diagnose,
    LiveViewTest,
}

/// The command line, parsed once.
#[derive(Debug, PartialEq, Eq)]
struct Args {
    command: Command,
    config: Option<PathBuf>,
    /// Whether `--config-dir` was used, so a settings file may be created there.
    config_dir_named: bool,
}

impl Args {
    fn parse<I>(args: I) -> Self
    where
        I: IntoIterator<Item = String>,
    {
        let args: Vec<String> = args.into_iter().collect();
        let has = |flag: &str| args.iter().any(|arg| arg == flag);

        /*
         * The order matters. Somebody who typed `--help` wants the help whatever else is on
         * the line, and `--version` answers before anything that talks to a camera.
         */
        let command = if has("--help") || has("-h") {
            Command::Help
        } else if has("--version") {
            Command::Version
        } else if has("--diagnose") {
            Command::Diagnose
        } else if has("--live-view-test") {
            Command::LiveViewTest
        } else {
            Command::Run
        };

        let config = camera_core::config::path_from_args(&args);
        let config_dir_named = args
            .iter()
            .any(|arg| arg == "--config-dir" || arg.starts_with("--config-dir="));

        Self {
            command,
            config,
            config_dir_named,
        }
    }

    /// Whether the terminal must stay attached, because the command writes to it.
    fn is_diagnostics(&self) -> bool {
        matches!(self.command, Command::Diagnose | Command::LiveViewTest)
    }
}

/// Write panics somewhere they can be read afterwards.
fn log_panics_to_a_file() {
    let previous = std::panic::take_hook();

    std::panic::set_hook(Box::new(move |info| {
        let mut text = format!("tether-app {} panicked\n\n{info}\n", backend_sdk::version());
        if let Some(location) = info.location() {
            let _ = writeln!(text, "at {}:{}", location.file(), location.line());
        }

        if let Ok(exe) = std::env::current_exe() {
            if let Some(folder) = exe.parent() {
                let _ = std::fs::write(folder.join("crash.txt"), &text);
            }
        }

        // Also to stderr: a debug build has a console, and that is where it belongs.
        eprintln!("{text}");
        previous(info);
    }));
}

/// Detach from the console, so no terminal window follows a desktop application.
///
/// Unless the caller asked for diagnostics, in which case the terminal *is* the point and
/// the output has to reach it.
fn detach_console_unless_diagnosing(diagnostics: bool) {
    // Unused on platforms where there is no console to detach from.
    let _ = diagnostics;

    #[cfg(windows)]
    {
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn FreeConsole() -> i32;
        }

        /*
         * Diagnostics are the exception: the terminal is the point of them, so the
         * console stays.
         *
         * `--live-view-test` was missed here at first, which detached the app from the
         * terminal — and then Ctrl+C had nowhere to go, so a hung test could only be
         * stopped by closing the whole window.
         */
        if !diagnostics {
            // Failure is fine: there may be nothing to detach from, which is the
            // normal case when the app is launched from Explorer.
            unsafe {
                FreeConsole();
            }
        }
    }
}

/// Make the settings-location options apply to every command, including the diagnostics.
///
/// Done before anything reads the settings: `--diagnose` reports where the settings came
/// from, and it should report the file this run is really using.
fn apply_config_options(args: &Args) {
    let creating = args.config.clone();
    camera_core::config::set_config_override(args.config.clone());

    /*
     * When a folder is named on the command line and holds no settings yet, write a file
     * there. Somebody who says where their settings should live expects to find them
     * afterwards, rather than an empty folder and a file that only appears once they
     * change something.
     */
    if args.config_dir_named {
        if let Some(path) = creating {
            if !path.exists() {
                let config = camera_core::AppConfig::default();
                match config.save(&path) {
                    Ok(()) => println!("settings created at {}", path.display()),
                    Err(err) => eprintln!("cannot create {}: {err}", path.display()),
                }
            }
        }
    }
}

/// Print the option list.
fn print_help() {
    // Written as one string per line rather than a continued literal: a backslash at
    // the end of a Rust line eats the indentation of the next one, which is how this
    // first came out with the option list drifting across the screen.
    let help = [
        format!("tether-app {}", env!("CARGO_PKG_VERSION")),
        String::new(),
        "Usage: tether-app [options]".to_owned(),
        String::new(),
        "Options:".to_owned(),
        "  --config <file>       use this settings file".to_owned(),
        "  --config-dir <dir>    keep settings in this folder, as tether.toml".to_owned(),
        "  --diagnose            print a report of the machine and the SDK, then exit".to_owned(),
        "  --live-view-test      run the live-view experiment, then exit".to_owned(),
        "  --version             print the version, then exit".to_owned(),
        "  --help                print this".to_owned(),
        String::new(),
        "Settings are looked for in this order, and the first one found wins:".to_owned(),
        "  1. --config, then --config-dir".to_owned(),
        "  2. TETHER_CONFIG, then TETHER_CONFIG_DIR".to_owned(),
        "  3. tether.toml beside the executable".to_owned(),
        "  4. your own config folder: %APPDATA%\\tether-app on Windows,".to_owned(),
        "     ~/.config/tether-app elsewhere".to_owned(),
        String::new(),
        "Where the settings are and where captures are saved are both printed in".to_owned(),
        "the log panel at startup.".to_owned(),
    ];

    println!("{}", help.join("\n"));
}

/// The report to ask somebody for when the app will not work on their machine.
fn run_diagnose() {
    let lines = backend_sdk::diagnose::report();
    let text = lines.join("\n");

    println!("{text}");

    let written = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|dir| dir.join("diagnose.txt")))
        .map(|path| match std::fs::write(&path, &text) {
            Ok(()) => format!("written to {}", path.display()),
            Err(err) => format!("could not write {}: {err}", path.display()),
        });

    match written {
        Some(message) => println!("\n{message}"),
        None => println!("\ncould not work out where to write diagnose.txt"),
    }

    /*
     * Exit rather than return. The SDK starts threads of its own, and a diagnostic that
     * leaves the process alive would hang a build pipeline — which is exactly what
     * happened the first time this ran in CI.
     */
    std::process::exit(0);
}

/// The live-view experiment, in one command.
///
/// Connects, sets the save folder, and asks for a frame with a buffer of our own choosing
/// rather than the size the camera reports — which their sample never tries, because it
/// gives up when that size is zero.
fn run_live_view_test() {
    // Say so first. A command that prints nothing for twenty seconds looks broken,
    // and this one did exactly that.
    println!("connecting to the camera, then asking for one frame with a buffer of our own...");
    println!(
        "this is given {} seconds before it reports being stuck.\n",
        25
    );

    let report = match backend_sdk::live_view_probe_report(8 * 1024 * 1024) {
        Ok(report) => report,
        Err(err) => format!("{{\"failed\": \"{err}\"}}"),
    };

    println!("{report}");
    if let Ok(exe) = std::env::current_exe() {
        if let Some(folder) = exe.parent() {
            let _ = std::fs::write(folder.join("live-view-test.json"), format!("{report}\n"));
        }
    }
    std::process::exit(0);
}

fn main() -> eframe::Result {
    let args = Args::parse(std::env::args().skip(1));

    /*
     * Help and version answer before anything else happens: no settings are created, and
     * neither the panic hook nor the console work is needed.
     */
    match args.command {
        Command::Help => {
            print_help();
            std::process::exit(0);
        }
        Command::Version => {
            println!("{}", backend_sdk::version());
            std::process::exit(0);
        }
        _ => {}
    }

    apply_config_options(&args);
    log_panics_to_a_file();
    detach_console_unless_diagnosing(args.is_diagnostics());

    /*
     * Diagnostics before anything graphical. This is the command to ask someone to run
     * when the app does not work on their machine, and it has to work even when the
     * window will not open or the camera will never be found.
     */
    match args.command {
        Command::Diagnose => run_diagnose(),
        Command::LiveViewTest => run_live_view_test(),
        _ => {}
    }

    let options = eframe::NativeOptions {
        viewport: eframe::egui::ViewportBuilder::default()
            .with_inner_size([1120.0, 720.0])
            .with_min_inner_size([760.0, 520.0])
            .with_title(format!("Sony tether {}", backend_sdk::version())),
        ..Default::default()
    };

    let outcome = eframe::run_native(
        "sony-tether",
        options,
        Box::new(|_cc| Ok(Box::new(ui::TetherApp::new()))),
    );

    match &outcome {
        Ok(()) => {}
        Err(err) => write_exit_note(&format!("the window closed with an error: {err}")),
    }

    release_the_camera();
    std::process::exit(0);
}

/// Let go of the camera, without letting that keep the process alive.
///
/// The SDK claims the USB device, so exiting without releasing it leaves the camera
/// unusable to anything else — including a second run of this app — until the machine is
/// restarted. But the SDK is closed source and its teardown can block, and it did: the
/// window closed while the process stayed in Task Manager, still holding the camera.
///
/// So the release runs on its own thread, is given two seconds, and the process leaves
/// either way. If it had to be abandoned, that is written down, because the symptom —
/// "the camera is stuck until I replug it" — deserves an explanation somebody can find.
fn release_the_camera() {
    let finished = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let flag = std::sync::Arc::clone(&finished);

    std::thread::spawn(move || {
        backend_sdk::shutdown();
        flag.store(true, std::sync::atomic::Ordering::Relaxed);
    });

    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    while std::time::Instant::now() < deadline {
        if finished.load(std::sync::atomic::Ordering::Relaxed) {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }

    write_exit_note(
        "the camera did not let go within two seconds. If it cannot be used again, \
         unplug it and plug it back in.",
    );
}

/// A note beside the executable, for the things nobody can see once the window is gone.
fn write_exit_note(text: &str) {
    if let Ok(exe) = std::env::current_exe() {
        if let Some(folder) = exe.parent() {
            let _ = std::fs::write(folder.join("last-exit.txt"), format!("{text}\n"));
        }
    }
    eprintln!("{text}");
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(args: &[&str]) -> Args {
        Args::parse(args.iter().map(|arg| (*arg).to_owned()))
    }

    #[test]
    fn a_plain_launch_runs_the_window() {
        let args = parse(&[]);
        assert_eq!(args.command, Command::Run);
        assert!(args.config.is_none());
        assert!(!args.config_dir_named);
    }

    #[test]
    fn each_command_is_recognised() {
        assert_eq!(parse(&["--help"]).command, Command::Help);
        assert_eq!(parse(&["-h"]).command, Command::Help);
        assert_eq!(parse(&["--version"]).command, Command::Version);
        assert_eq!(parse(&["--diagnose"]).command, Command::Diagnose);
        assert_eq!(parse(&["--live-view-test"]).command, Command::LiveViewTest);
    }

    #[test]
    fn help_wins_over_everything_else() {
        // The one a confused person reaches for, so it answers whatever else is there.
        assert_eq!(parse(&["--diagnose", "--help"]).command, Command::Help);
        assert_eq!(parse(&["--version", "-h"]).command, Command::Help);
    }

    #[test]
    fn version_answers_before_a_diagnostic() {
        assert_eq!(
            parse(&["--diagnose", "--version"]).command,
            Command::Version
        );
    }

    #[test]
    fn the_config_options_are_read_from_either_spelling() {
        assert_eq!(
            parse(&["--config", "mine.toml"]).config,
            Some(PathBuf::from("mine.toml"))
        );
        assert_eq!(
            parse(&["--config=mine.toml"]).config,
            Some(PathBuf::from("mine.toml"))
        );

        let dir = parse(&["--config-dir", "settings"]);
        assert_eq!(
            dir.config,
            Some(PathBuf::from("settings").join(camera_core::config::CONFIG_FILE))
        );
        assert!(dir.config_dir_named);

        // A file is not a folder, so nothing is created for it.
        assert!(!parse(&["--config", "mine.toml"]).config_dir_named);
    }

    #[test]
    fn only_the_diagnostics_keep_the_terminal() {
        assert!(parse(&["--diagnose"]).is_diagnostics());
        assert!(parse(&["--live-view-test"]).is_diagnostics());
        assert!(!parse(&[]).is_diagnostics());
        assert!(!parse(&["--help"]).is_diagnostics());
        assert!(!parse(&["--version"]).is_diagnostics());
    }
}
