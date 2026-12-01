//! A report a person can send us when the app will not work.
//!
//! Written for the case that has cost this project the most time: the app fails on
//! somebody else's machine, the message is friendly but uninformative, and neither
//! side can see why. `tether-app --diagnose` produces this.
//!
//! Two rules it exists to enforce:
//!
//! 1. **Never hide a raw reason behind a friendly message.** Every step reports what
//!    the SDK actually said, including the unavailable-looking ones.
//! 2. **Report as it goes, not at the end.** The SDK talks to hardware and can block
//!    or die; a report that only arrives on success says nothing when it is needed
//!    most. Each step publishes what it has so far, so a hang names the call it hung
//!    in.
//!
//! It also does as little as possible by default. `--probe-modes` asks for the
//! thorough version, which connects and disconnects once per mode; that is exactly
//! the sort of churn that leaves a USB driver unhappy, so it is opt-in.

use std::path::{Path, PathBuf};
use std::sync::mpsc::{RecvTimeoutError, Sender, channel};
use std::time::{Duration, Instant};

use camera_core::AppConfig;

use crate::{ffi, loader};

/// How long any single SDK step is given before the report gives up on it.
///
/// The SDK talks to hardware, and hardware can block: on a machine with no camera and
/// no driver, `EnumCameraObjects` may sit there. A diagnostic that hangs tells nobody
/// anything.
const STEP_BUDGET: Duration = Duration::from_secs(20);

/// Everything worth knowing about this installation, as lines of text.
pub fn report() -> Vec<String> {
    let mut lines = Vec::new();

    lines.push(format!(
        "tether-app {} — diagnostics",
        env!("CARGO_PKG_VERSION")
    ));
    lines.push(format!(
        "platform: {} {}",
        std::env::consts::OS,
        std::env::consts::ARCH
    ));
    lines.push(format!(
        "executable: {}",
        std::env::current_exe()
            .map(|path| path.display().to_string())
            .unwrap_or_else(|err| format!("unknown ({err})"))
    ));
    lines.push(format!(
        "working directory: {}",
        std::env::current_dir()
            .map(|path| path.display().to_string())
            .unwrap_or_else(|err| format!("unknown ({err})"))
    ));
    lines.push(String::new());

    let config_path = AppConfig::discover_path();
    let (config, config_problem) = AppConfig::load_or_default(&config_path);
    lines.push(format!("settings file: {}", config_path.display()));
    if let Some(problem) = config_problem {
        lines.push(format!("  could not be used: {problem}"));
    }
    lines.push(format!(
        "  sdk_dir: {}",
        config
            .sdk_dir
            .as_ref()
            .map(|dir| dir.display().to_string())
            .unwrap_or_else(|| "(not set)".to_owned())
    ));
    lines.push(format!(
        "  download_dir: {}",
        config
            .download_dir
            .as_ref()
            .map(|dir| dir.display().to_string())
            .unwrap_or_else(|| "(not set)".to_owned())
    ));
    lines.push(String::new());

    lines.extend(search_report());
    lines.push(String::new());
    lines.extend(load_report());
    lines.push(String::new());
    lines.extend(session_report(probe_modes_wanted()));
    lines.push(String::new());
    lines.push(
        "Note: the same information is written to diagnose.txt beside the executable.".to_owned(),
    );

    lines
}

/// Whether the caller asked for the thorough, disruptive version.
fn probe_modes_wanted() -> bool {
    std::env::args().any(|arg| arg == "--probe-modes")
}

/// Which directories were considered, and what was found in each.
fn search_report() -> Vec<String> {
    let mut lines = vec!["looking for the camera files:".to_owned()];

    let env_dir = std::env::var_os(loader::SDK_DIR_ENV)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from);
    let config_dir = AppConfig::load(&AppConfig::discover_path())
        .ok()
        .and_then(|config| config.sdk_dir)
        .filter(|dir| !dir.as_os_str().is_empty());
    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(Path::to_path_buf));

    for candidate in loader::search_paths(env_dir, config_dir, exe_dir.as_deref()) {
        let verdict = if !candidate.is_dir() {
            "no such folder".to_owned()
        } else if !candidate.join(loader::MANIFEST_NAME).is_file() {
            "folder exists, but has no manifest.json, so it is not an SDK folder".to_owned()
        } else {
            "considered below".to_owned()
        };
        lines.push(format!("  {} — {verdict}", candidate.display()));
    }

    match loader::SdkLocation::discover() {
        Ok(location) => {
            lines.push(format!("using: {}", location.dir().display()));
            lines.push(format!(
                "  manifest lists {} file(s), all of which must be present:",
                location.manifest().files.len()
            ));
            for name in &location.manifest().files {
                let path = location.file(name);
                if path.is_file() {
                    lines.push(format!(
                        "    [ok] {name} — present, {} bytes",
                        file_size(&path)
                    ));
                } else {
                    lines.push(format!("    [!!] {name} — MISSING"));
                }
            }
        }
        Err(err) => lines.push(format!("using: none — {err}")),
    }

    lines
}

/// Whether the shim and Sony's libraries can actually be loaded, rather than merely
/// being present.
fn load_report() -> Vec<String> {
    let mut lines = vec!["loading:".to_owned()];

    let Ok(location) = loader::SdkLocation::discover() else {
        lines.push("  skipped: no SDK folder to load from".to_owned());
        return lines;
    };

    let shim = location.file(ffi::shim_file_name());
    lines.push(format!("shim: {}", shim.display()));

    #[cfg(windows)]
    {
        /*
         * Present is not loadable, and the difference cost a release: a dependency that
         * cannot be found is reported by Windows as a bare failure, so each library is
         * loaded here by itself and the error code named.
         */
        let mut libraries = vec![shim.clone()];
        libraries.push(location.dir().join("Cr_Core.dll"));
        let adaptor_dir = location.dir().join("CrAdapter");
        if let Ok(entries) = std::fs::read_dir(&adaptor_dir) {
            for entry in entries.flatten() {
                if entry.path().extension().is_some_and(|ext| ext == "dll") {
                    libraries.push(entry.path());
                }
            }
        }

        for library in libraries {
            if !library.is_file() {
                lines.push(format!("  [missing] {}", library.display()));
                continue;
            }
            match ffi::probe_dll(&library) {
                None => lines.push(format!("  [loads]   {}", file_name(&library))),
                Some(code) => lines.push(format!(
                    "  [FAILS]   {} — Windows error {code}{}",
                    file_name(&library),
                    ffi::describe_dll_error(code)
                )),
            }
        }
    }

    #[cfg(not(windows))]
    lines.push("  (per-library probing is a Windows concern; skipped here)".to_owned());

    match ffi::load(location.dir()) {
        Ok(shim) => lines.push(format!(
            "  shim loaded, and reports ABI version {} (this build expects {})",
            shim.abi_version(),
            ffi::ABI_VERSION
        )),
        Err(err) => lines.push(format!("  shim could NOT be loaded: {err}")),
    }

    lines
}

/// What the SDK says, published as it goes so a hang names the step.
fn session_report(probe_modes: bool) -> Vec<String> {
    let shim = ffi::loaded().or_else(|| {
        loader::SdkLocation::discover()
            .ok()
            .and_then(|location| ffi::load(location.dir()).ok())
    });

    let Some(shim) = shim else {
        return vec![
            "talking to the SDK:".to_owned(),
            "  skipped: the shim is not loaded".to_owned(),
        ];
    };

    let (sender, receiver) = channel();
    std::thread::spawn(move || {
        let mut progress = Progress {
            lines: vec!["talking to the SDK:".to_owned()],
            sender,
        };
        talk_to_sdk(shim, &mut progress, probe_modes);
        // Dropping `progress` closes the channel, which tells the reader we finished.
    });

    let mut latest = Vec::new();
    let deadline = Instant::now() + STEP_BUDGET;

    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return hung(latest);
        }

        match receiver.recv_timeout(remaining) {
            Ok(lines) => latest = lines,
            Err(RecvTimeoutError::Timeout) => return hung(latest),
            Err(RecvTimeoutError::Disconnected) => return latest,
        }
    }
}

/// What to print when the SDK stopped answering.
///
/// The lines received so far say which step it was in, which is the whole point of
/// publishing as we go.
fn hung(mut latest: Vec<String>) -> Vec<String> {
    if latest.is_empty() {
        latest.push("talking to the SDK:".to_owned());
    }
    latest.push(format!(
        "  STOPPED HERE: no answer to that step within {} seconds",
        STEP_BUDGET.as_secs()
    ));
    latest.push(String::new());
    latest.push("  The step above is where the SDK is stuck. In order of likelihood:".to_owned());
    latest.push(
        "   1. The camera needs a power cycle. A driver left in a bad state by an earlier"
            .to_owned(),
    );
    latest.push(
        "      crash or by repeated connect/disconnect cycles hangs exactly like this.".to_owned(),
    );
    latest.push(
        "      Switch the camera off and on, unplug and replug the cable, and run this".to_owned(),
    );
    latest.push("      again. A reboot clears it too.".to_owned());
    latest.push(
        "   2. Another program holding the camera. Only one can, at a time: Sony's own".to_owned(),
    );
    latest.push("      sample keeps it until you quit it.".to_owned());
    latest.push(
        "   3. Security software blocking the USB scan, or a port or hub the camera".to_owned(),
    );
    latest.push("      dislikes. Try a port on the machine itself.".to_owned());
    latest
}

/// Collects the report and publishes it after every step.
struct Progress {
    lines: Vec<String>,
    sender: Sender<Vec<String>>,
}

impl Progress {
    fn say(&mut self, line: impl Into<String>) {
        self.lines.push(line.into());
        // A send failure only means the reader gave up.
        let _ = self.sender.send(self.lines.clone());
    }

    fn blank(&mut self) {
        self.say(String::new());
    }
}

/// The SDK work itself, on a thread so it can be abandoned.
fn talk_to_sdk(shim: &'static ffi::Shim, out: &mut Progress, probe_modes: bool) {
    out.say("  Init: calling");
    match shim.init() {
        Ok(()) => out.say("  Init: ok"),
        Err(err) => {
            out.say(format!("  Init: failed — {err}"));
            return;
        }
    }

    out.say("  EnumCameraObjects: calling");
    let cameras = match shim.cameras(3) {
        Ok(cameras) => cameras,
        Err(err) => {
            out.say(format!("  EnumCameraObjects: failed — {err}"));
            return;
        }
    };

    out.say(format!(
        "  EnumCameraObjects: {} camera(s) found",
        cameras.len()
    ));
    for camera in &cameras {
        out.say(format!(
            "    [{}] {} / {} on {} (usb pid {})",
            camera.index, camera.model, camera.name, camera.connection, camera.usb_pid
        ));
    }

    let Some(camera) = cameras.first() else {
        let reason = shim.last_error_text();
        if reason.trim().is_empty() {
            out.say("  reason: the SDK reported success with no devices, so it is not an error it");
            out.say("  can name. The camera is absent, asleep, or held by another program.");
        } else {
            out.say(format!("  reason: {reason}"));
        }
        shim.release();
        return;
    };

    if probe_modes {
        /*
         * Thorough, and disruptive on purpose. Connecting and disconnecting once per
         * mode is the sort of churn that leaves a USB driver unhappy, so it is asked
         * for explicitly and never part of a routine report.
         */
        out.blank();
        out.say("testing every connection mode (--probe-modes):");
        for (mode, label) in [
            (ffi::mode::REMOTE_TRANSFER, "RemoteTransfer"),
            (ffi::mode::REMOTE, "Remote"),
            (ffi::mode::CONTENTS_TRANSFER, "ContentsTransfer"),
        ] {
            out.say(format!("  {label}:"));
            // Generous: this is the mode worth having, and it prepares a contents list
            // before it reports ready.
            if let Err(err) = shim.connect(camera.index, mode, 20) {
                out.say(format!("    connect: refused — {err}"));
                continue;
            }
            out.say("    connect: ok");

            match shim.live_view_info() {
                Ok((width, height, buffer)) => {
                    out.say(format!(
                        "    live view: reports {width}x{height}, {buffer} bytes"
                    ));
                    if buffer > 0 {
                        let mut frame = vec![0u8; buffer as usize];
                        match shim.live_view(&mut frame) {
                            Ok((size, number)) => out.say(format!(
                                "    live view: one frame of {size} bytes, number {number}"
                            )),
                            Err(err) => out.say(format!("    live view frame: failed — {err}")),
                        }
                    }
                }
                Err(err) => out.say(format!("    live view: failed — {err}")),
            }

            match shim.contents() {
                Ok(items) => {
                    out.say(format!("    card: {} item(s)", items.len()));
                    for item in items.iter().take(5) {
                        out.say(format!(
                            "      [{}] {} — {} bytes",
                            item.slot,
                            item.file_name(),
                            item.size
                        ));
                    }
                }
                Err(err) => out.say(format!("    card: failed — {err}")),
            }

            let _ = shim.disconnect();
        }
    }

    // Put the SDK back where we found it, so a diagnostic does not leave a session
    // half open for whatever runs next.
    out.say("  releasing");
    shim.release();
    out.say("  released");
}

fn file_size(path: &Path) -> u64 {
    std::fs::metadata(path).map(|meta| meta.len()).unwrap_or(0)
}

/// Only used by the Windows probing, which compiles elsewhere too.
#[cfg_attr(not(windows), allow(dead_code))]
fn file_name(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().to_string())
        .unwrap_or_else(|| path.display().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_report_never_fails_to_report() {
        // It has to work on a machine where nothing is installed, because that is
        // exactly when somebody will run it.
        let lines = report();
        let text = lines.join("\n");

        assert!(lines.len() > 5, "the report should describe several things");
        assert!(text.contains("executable:"), "{text}");
        assert!(text.contains("looking for the camera files:"), "{text}");
        assert!(text.contains("talking to the SDK:"), "{text}");
    }

    #[test]
    fn a_hang_says_where_it_stopped() {
        // The whole reason for publishing as we go: a report that only arrives on
        // success is useless exactly when it is needed.
        let lines = hung(vec![
            "talking to the SDK:".to_owned(),
            "  Init: ok".to_owned(),
            "  EnumCameraObjects: calling".to_owned(),
        ]);
        let text = lines.join("\n");

        assert!(text.contains("STOPPED HERE"), "{text}");
        assert!(text.contains("EnumCameraObjects: calling"), "{text}");
        assert!(text.contains("power cycle"), "{text}");
    }

    #[test]
    fn a_hang_before_any_line_still_produces_a_report() {
        let text = hung(Vec::new()).join("\n");
        assert!(text.contains("talking to the SDK:"), "{text}");
        assert!(text.contains("STOPPED HERE"), "{text}");
    }
}
