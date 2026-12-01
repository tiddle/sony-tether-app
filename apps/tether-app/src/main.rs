//! Pre-alpha tether app for the Sony A7 IV.
//!
//! Milestone M2 is where this becomes useful: live view, shutter release and
//! automatic download. Today it shows the window, the wiring between the UI and
//! the backend, and an honest status line when the Sony SDK is not configured.

mod live;
mod review;
mod ui;

fn main() -> eframe::Result {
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
            .with_title("Sony tether (pre-alpha)"),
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
