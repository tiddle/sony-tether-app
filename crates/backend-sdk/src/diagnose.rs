//! A report a person can send us when the app will not work.
//!
//! Written for the case that has cost this project the most time: the app fails on
//! somebody else's machine, the message is friendly but uninformative, and neither
//! side can see why. `tether-app --diagnose` produces this, and it describes rather
//! than decides — every step is independent, and none of them can end the report.
//!
//! The rule it exists to enforce: never hide a raw reason behind a friendly message.

use std::path::{Path, PathBuf};
use std::time::Duration;

use camera_core::AppConfig;

use crate::{ffi, loader};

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
    lines.extend(session_report());
    lines.push(String::new());
    lines.push(
        "Note: the same information is written to diagnose.txt beside the executable.".to_owned(),
    );

    lines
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
                let state = if path.is_file() {
                    format!("present, {} bytes", file_size(&path))
                } else {
                    "MISSING".to_owned()
                };
                lines.push(format!(
                    "    [{}] {name}",
                    if path.is_file() { "ok" } else { "!!" }
                ));
                lines.push(format!("         {state}"));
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
         * Present is not loadable, and the difference cost a release: a dependency
         * that cannot be found is reported by Windows as a bare failure, so each
         * library is loaded here by itself and the error code named.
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
        Ok(shim) => {
            lines.push(format!(
                "  shim loaded, and reports ABI version {} (this build expects {})",
                shim.abi_version(),
                ffi::ABI_VERSION
            ));
        }
        Err(err) => lines.push(format!("  shim could NOT be loaded: {err}")),
    }

    lines
}

/// How long the SDK is given before the diagnostic gives up on it.
///
/// The SDK talks to hardware, and hardware can block: on a machine with no camera and
/// no driver, `EnumCameraObjects` may sit there. A diagnostic that hangs tells nobody
/// anything, so the work runs on its own thread with a deadline. If it does not come
/// back, that is reported — a hang is a finding, not a reason to stall.
const SDK_BUDGET: Duration = Duration::from_secs(15);

/// What the SDK says when asked to find a camera, with the deadline described above.
fn session_report() -> Vec<String> {
    let header = "talking to the SDK:".to_owned();

    let shim = ffi::loaded().or_else(|| {
        loader::SdkLocation::discover()
            .ok()
            .and_then(|location| ffi::load(location.dir()).ok())
    });

    let Some(shim) = shim else {
        return vec![header, "  skipped: the shim is not loaded".to_owned()];
    };

    let (sender, receiver) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let lines = talk_to_sdk(shim);
        // Nothing is waiting if we already gave up.
        let _ = sender.send(lines);
    });

    match receiver.recv_timeout(SDK_BUDGET) {
        Ok(mut lines) => {
            let mut all = vec![header];
            all.append(&mut lines);
            all
        }
        Err(_) => vec![
            header,
            format!(
                "  no answer within {} seconds, so this is where it stops",
                SDK_BUDGET.as_secs()
            ),
            "  the SDK is stuck talking to the hardware. Common causes: no driver".to_owned(),
            "  installed, a device in a strange state, or security software blocking".to_owned(),
            "  the USB scan. Sony's own sample is the quickest way to tell those apart.".to_owned(),
        ],
    }
}

/// The SDK work itself, run on a thread so it can be abandoned.
fn talk_to_sdk(shim: &'static ffi::Shim) -> Vec<String> {
    let mut lines = Vec::new();

    match shim.init() {
        Ok(()) => lines.push("  Init: ok".to_owned()),
        Err(err) => {
            lines.push(format!("  Init: failed — {err}"));
            return lines;
        }
    }

    match shim.cameras(3) {
        Ok(cameras) if cameras.is_empty() => {
            lines.push("  EnumCameraObjects: no cameras found".to_owned());
            let reason = shim.last_error_text();
            if reason.trim().is_empty() {
                lines.push(
                    "    reason: the SDK reported success with no devices, so it is not an"
                        .to_owned(),
                );
                lines.push(
                    "    error it can name. The camera is absent, asleep, or held by".to_owned(),
                );
                lines.push("    another program.".to_owned());
            } else {
                lines.push(format!("    reason: {reason}"));
            }
            lines.push(
                "    if a camera is connected and Sony's own sample can see it, the usual"
                    .to_owned(),
            );
            lines.push(
                "    cause is another program holding the device. Only one can at a time,"
                    .to_owned(),
            );
            lines.push("    and Sony's sample keeps it until you quit it.".to_owned());
        }
        Ok(cameras) => {
            lines.push(format!(
                "  EnumCameraObjects: {} camera(s) found",
                cameras.len()
            ));
            for camera in &cameras {
                lines.push(format!(
                    "    [{}] {} / {} on {} (usb pid {})",
                    camera.index, camera.model, camera.name, camera.connection, camera.usb_pid
                ));
            }
        }
        Err(err) => lines.push(format!("  EnumCameraObjects: failed — {err}")),
    }

    // Put the SDK back where we found it. Nothing depends on it after this, but
    // leaving it initialised on the way out is the sort of thing that turns a
    // diagnostic into a hang.
    shim.release();
    lines.push("  released".to_owned());

    lines
}

fn file_size(path: &Path) -> u64 {
    std::fs::metadata(path).map(|meta| meta.len()).unwrap_or(0)
}

/// Only used by the Windows probing below, which compiles elsewhere too.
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
    fn the_report_never_panics_and_says_something() {
        // It has to work on a machine where nothing is installed, because that is
        // exactly when somebody will run it.
        let lines = report();
        assert!(lines.len() > 5, "the report should describe several things");

        let text = lines.join("\n");
        assert!(text.contains("executable:"), "{text}");
        assert!(text.contains("looking for the camera files:"), "{text}");
        assert!(text.contains("talking to the SDK:"), "{text}");
    }
}
