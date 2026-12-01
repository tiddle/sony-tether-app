//! Tether app for the Sony A7 IV.
//!
//! No console window follows the app around: it is a desktop application. The console
//! is detached at startup instead of the binary being built without one, because
//! `--diagnose` has to be able to print to the terminal it was run from — and a
//! GUI-subsystem binary cannot.
//!
//! Panics are also written to `crash.txt` beside the executable, because after the
//! console is gone there is nowhere else for them to go.

mod live;
mod review;
mod ui;

use std::fmt::Write as _;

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
/// Unless the caller asked for diagnostics, in which case the terminal *is* the point
/// and the output has to reach it.
fn detach_console_unless_diagnosing() {
    #[cfg(windows)]
    {
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn FreeConsole() -> i32;
        }

        // Diagnostics are the exception: the terminal is the point of them, so the
        // console stays for those.
        if !std::env::args().any(|arg| arg == "--diagnose") {
            // Failure is fine: there may be nothing to detach from, which is the
            // normal case when the app is launched from Explorer.
            unsafe {
                FreeConsole();
            }
        }
    }
}

fn main() -> eframe::Result {
    log_panics_to_a_file();
    detach_console_unless_diagnosing();

    /*
     * Diagnostics before anything graphical. This is the command to ask someone to run
     * when the app does not work on their machine, and it has to work even when the
     * window will not open or the camera will never be found.
     */
    if std::env::args().any(|arg| arg == "--diagnose") {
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
         * Exit rather than return. The SDK starts threads of its own, and a
         * diagnostic that leaves the process alive would hang a build pipeline —
         * which is exactly what happened the first time this ran in CI.
         */
        std::process::exit(0);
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

    /*
     * Let go of the camera before the process disappears.
     *
     * The SDK claims the USB device, and exiting without releasing it leaves the camera
     * unusable to anything else — including a second run of this app — until the
     * machine is restarted. Closing the window is how the app normally stops, so this
     * is the line that has to run.
     */
    backend_sdk::shutdown();

    outcome
}
