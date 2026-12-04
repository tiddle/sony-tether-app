//! Where the app keeps its settings.
//!
//! A file rather than environment variables, because the people using this are
//! photographers. It also settles a licence question: a build that ships without
//! Sony's libraries can simply be pointed at them, instead of asking the user to
//! set an environment variable before launching.
//!
//! Precedence, highest first:
//!
//! 1. `TETHER_SDK_DIR` / `TETHER_CONFIG` environment variables, for tests and for
//!    portable installs.
//! 2. `tether.toml` beside the executable, if there is one.
//! 3. The per-user settings file (`%APPDATA%\tether-app\tether.toml`, or
//!    `~/.config/tether-app/tether.toml` elsewhere).
//!
//! A missing file is not an error: it means "use the defaults". A file that exists
//! and is malformed *is* an error, because silently ignoring it would look like the
//! app forgot the settings.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::error::{Result, TetherError};

/// Points at a specific settings file. Used by tests and portable installs.
pub const CONFIG_ENV: &str = "TETHER_CONFIG";

/// File name, wherever it lives.
pub const CONFIG_FILE: &str = "tether.toml";

/// Names the folder holding the settings file, for scripts. The command-line equivalent
/// is `--config-dir`.
pub const CONFIG_DIR_ENV: &str = "TETHER_CONFIG_DIR";

/// Which version of the first-run notices the user has seen.
///
/// Sony's SDK agreement requires telling end users two things before they use an
/// application built on it: that the camera leaves its manufacturer warranty when it
/// is controlled from a computer, and what the prohibited uses are. Raising this
/// number re-prompts everyone. See `docs/licence.md`.
pub const NOTICES_VERSION: u32 = 1;

/// Everything the user can change between runs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AppConfig {
    /// Where Sony's runtime libraries are: the directory holding the shim,
    /// `manifest.json` and Sony's own files. `None` means search the usual places.
    pub sdk_dir: Option<PathBuf>,

    /// Where captures are written. `None` means a `captures` folder beside the app.
    pub download_dir: Option<PathBuf>,

    /// Prefix for capture file names, as in `capture_0001.ARW`.
    pub filename_prefix: String,

    /// Show each new photograph filling the screen.
    ///
    /// The point of it is the person standing next to the camera: a tethered shoot usually
    /// has somebody watching, and a picture that arrives at the size of a postage stamp is
    /// not what they are waiting for. Escape or F comes back to the panels.
    #[serde(default = "default_true")]
    pub full_screen_on_shutter: bool,

    /// Fetch the full-size file as well as the small copy.
    ///
    /// Off by default, because a small copy arrives in about a second over Wi-Fi and a
    /// 33 MP original takes twenty — and a tethering session is usually about seeing the
    /// shot, not about the file. On when the whole file is wanted, which is the point at
    /// which it is worth waiting for.
    #[serde(default)]
    pub fetch_originals: bool,

    /// Wireless credentials, from the camera's
    /// `Network > Network Option > Access Authen. Settings`. Empty for a USB connection.
    ///
    /// Stored in plain text, because the camera protocol has no other way to carry them
    /// and the SDK needs them at the moment of connecting. Worth knowing: this file is
    /// readable by anything running as you.
    #[serde(default)]
    pub wireless_user: String,
    #[serde(default)]
    pub wireless_password: String,

    /// Whether the log panel is shown. Remembered, because a photographer who hides it
    /// does not want it back on every launch.
    pub show_log: bool,

    /// The notices version the user has accepted; 0 means none. Stored so the
    /// screen appears once rather than every launch.
    pub notices_accepted: u32,
}

/// For settings that are on unless somebody says otherwise.
///
/// Spelled out rather than relying on `Default for bool`, so that a setting added later
/// defaults the way it is meant to and not the way the type happens to.
fn default_true() -> bool {
    true
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            sdk_dir: None,
            download_dir: None,
            filename_prefix: "capture".to_owned(),
            full_screen_on_shutter: true,
            fetch_originals: false,
            wireless_user: String::new(),
            wireless_password: String::new(),
            show_log: true,
            notices_accepted: 0,
        }
    }
}

/// A settings path named on the command line, set once at startup.
///
/// A static rather than a parameter because the config path is read in several places,
/// including the diagnostic commands, and threading it through all of them would put a
/// startup detail in every function signature that touches settings.
static CONFIG_OVERRIDE: std::sync::Mutex<Option<PathBuf>> = std::sync::Mutex::new(None);

/// Point every later [`AppConfig::discover_path`] call at `path`.
///
/// Call this before anything reads the settings, which means at the top of `main`.
pub fn set_config_override(path: Option<PathBuf>) {
    if let Ok(mut slot) = CONFIG_OVERRIDE.lock() {
        *slot = path;
    }
}

fn config_override() -> Option<PathBuf> {
    CONFIG_OVERRIDE
        .lock()
        .ok()
        .and_then(|slot| slot.clone())
        .filter(|path| !path.as_os_str().is_empty())
}

/// The settings path an environment names, if either variable is set.
///
/// Takes the values rather than reading them so the rule can be tested: setting an
/// environment variable is process-wide, and a test that does it races every other test in
/// the binary.
fn path_from_environment(
    config: Option<std::ffi::OsString>,
    dir: Option<std::ffi::OsString>,
) -> Option<PathBuf> {
    if let Some(path) = config.filter(|value| !value.is_empty()) {
        return Some(PathBuf::from(path));
    }

    let dir = dir.filter(|value| !value.is_empty())?;
    Some(PathBuf::from(dir).join(CONFIG_FILE))
}

/// The settings directory this run was given on the command line, if any.
///
/// Used to create the file on first run, so somebody who points the app at a folder can
/// see what it wrote rather than having to guess.
pub fn config_override_dir() -> Option<PathBuf> {
    config_override().and_then(|path| path.parent().map(Path::to_path_buf))
}

/// Read `--config <file>`, `--config-dir <dir>` and their `=` forms out of an argument
/// list, returning the settings file they name.
///
/// Both spellings are accepted because both are expected: `--config-dir` for "keep my
/// settings here", `--config` for "use exactly this file".
pub fn path_from_args<I, S>(args: I) -> Option<PathBuf>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let args: Vec<String> = args
        .into_iter()
        .map(|arg| arg.as_ref().to_owned())
        .collect();

    let mut found: Option<PathBuf> = None;
    let mut index = 0;

    while index < args.len() {
        let arg = args[index].as_str();
        let (name, inline) = match arg.split_once('=') {
            Some((name, value)) => (name, Some(value.to_owned())),
            None => (arg, None),
        };

        let is_dir = name == "--config-dir";
        if name != "--config" && !is_dir {
            index += 1;
            continue;
        }

        let value = match inline {
            Some(value) => Some(value),
            None => {
                index += 1;
                args.get(index).cloned()
            }
        };

        // A value that starts with `--` is the next flag, not this flag's argument:
        // `tether-app --config --diagnose` is a mistake, and silently creating a settings
        // file called `--diagnose` would hide it.
        if let Some(value) = value.filter(|value| !value.is_empty() && !value.starts_with("--")) {
            let path = PathBuf::from(value);
            found = Some(if is_dir { path.join(CONFIG_FILE) } else { path });
        }
        index += 1;
    }

    found
}

impl AppConfig {
    /// The per-user settings file for this platform.
    ///
    /// Deliberately not the executable's directory: on Windows that is usually
    /// `C:\Program Files`, which is not writable, and on Linux it may be read-only.
    pub fn user_path() -> PathBuf {
        let base = if cfg!(windows) {
            std::env::var_os("APPDATA").map(PathBuf::from)
        } else {
            std::env::var_os("XDG_CONFIG_HOME")
                .map(PathBuf::from)
                .or_else(|| {
                    std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".config"))
                })
        };

        base.unwrap_or_else(|| PathBuf::from("."))
            .join("tether-app")
            .join(CONFIG_FILE)
    }

    /// The file this run should use.
    ///
    /// A path named on the command line wins, then `TETHER_CONFIG`, then a `tether.toml`
    /// beside the executable — which is what a portable install looks like — then the
    /// per-user file.
    pub fn discover_path() -> PathBuf {
        if let Some(path) = config_override() {
            return path;
        }

        if let Some(path) = path_from_environment(
            std::env::var_os(CONFIG_ENV),
            std::env::var_os(CONFIG_DIR_ENV),
        ) {
            return path;
        }

        if let Ok(exe) = std::env::current_exe() {
            if let Some(dir) = exe.parent() {
                let beside = dir.join(CONFIG_FILE);
                if beside.is_file() {
                    return beside;
                }
            }
        }

        Self::user_path()
    }

    /// Read the file. A missing file gives the defaults.
    pub fn load(path: &Path) -> Result<Self> {
        match std::fs::read_to_string(path) {
            Ok(text) => toml::from_str(&text).map_err(|err| {
                TetherError::Config(format!("cannot read settings at {}: {err}", path.display()))
            }),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(err) => Err(TetherError::Config(format!(
                "cannot open settings at {}: {err}",
                path.display()
            ))),
        }
    }

    /// Read the file, falling back to the defaults when it cannot be read or parsed.
    ///
    /// For the app, which should still start and say so rather than refuse. The
    /// error is returned alongside so it can be shown.
    pub fn load_or_default(path: &Path) -> (Self, Option<String>) {
        match Self::load(path) {
            Ok(config) => (config, None),
            Err(err) => (Self::default(), Some(err.to_string())),
        }
    }

    /// Write the file, creating its directory. Comments survive nothing: this
    /// rewrites the file, so a hand-written comment is lost on the next save.
    pub fn save(&self, path: &Path) -> Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }

        let body = toml::to_string_pretty(self)
            .map_err(|err| TetherError::Config(format!("cannot write settings: {err}")))?;

        let text = format!(
            "# tether-app settings\n\
             #\n\
             # This file is written by the app. Press Save settings to update it, or edit\n\
             # it by hand and restart; hand-written comments are lost on the next save.\n\
             #\n\
             # Where it lives, in order of who wins:\n\
             #   1. --config <file> on the command line\n\
             #   2. --config-dir <folder>, which means <folder>/tether.toml\n\
             #   3. TETHER_CONFIG, then TETHER_CONFIG_DIR\n\
             #   4. tether.toml beside the executable, if there is one\n\
             #   5. your own config folder: %APPDATA%\\tether-app on Windows,\n\
             #      ~/.config/tether-app elsewhere\n\
             #\n\
             # sdk_dir         where Sony's Camera Remote SDK files live. Point this at\n\
             #                 the folder holding manifest.json and Sony's libraries.\n\
             #                 A relative path is relative to the executable, so an\n\
             #                 install can be copied to another machine whole.\n\
             # download_dir    where captures are saved, as in D:\\Photos\\Tether.\n\
             #                 Leave it out for a captures folder beside the app. A\n\
             #                 relative path is relative to the executable.\n\
             # filename_prefix first part of each file name, as in capture_0001.ARW.\n\
             # full_screen_on_shutter  show each new photograph filling the screen. Escape\n\
             #                 or F comes back.\n\
             # fetch_originals whether to download the full-size file as well as the small\n\
             #                 copy the camera makes. Off: the small copy only, which is\n\
             #                 what a tethering session usually wants.\n\
             # show_log        whether the log panel starts visible.\n\
             \n{body}"
        );

        std::fs::write(path, text)?;
        Ok(())
    }

    /// Has the user seen the notices this build requires?
    pub fn has_accepted_notices(&self) -> bool {
        self.notices_accepted >= NOTICES_VERSION
    }

    /// Record acceptance of the current notices.
    pub fn accept_notices(&mut self) {
        self.notices_accepted = NOTICES_VERSION;
    }

    /// Where captures should go, given the executable's directory.
    ///
    /// A relative `download_dir` is taken as relative to the executable, not to wherever
    /// the app was launched from. A portable install should behave the same whether it is
    /// started from Explorer, from a shortcut, or from a terminal in another folder —
    /// and `captures` meaning something different in each case is how files get lost.
    pub fn resolve_download_dir(&self, exe_dir: &Path) -> PathBuf {
        match &self.download_dir {
            Some(dir) if !dir.as_os_str().is_empty() => {
                if dir.is_absolute() {
                    dir.clone()
                } else {
                    exe_dir.join(dir)
                }
            }
            _ => exe_dir.join("captures"),
        }
    }

    /// The prefix, or the default when the file left it empty.
    pub fn resolve_prefix(&self) -> String {
        if self.filename_prefix.trim().is_empty() {
            "capture".to_owned()
        } else {
            self.filename_prefix.clone()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_settings_file_can_be_named_on_the_command_line() {
        // Compared as paths, not as text: joining a folder and a file name uses the
        // platform's separator, and a test that demands a backslash would fail on Linux
        // for a reason that has nothing to do with the behaviour under test.
        let named = |args: &[&str]| path_from_args(args.iter().copied());

        let file = PathBuf::from("mine.toml");
        assert_eq!(named(&["--config", "mine.toml"]), Some(file.clone()));
        assert_eq!(named(&["--config=mine.toml"]), Some(file));

        // A folder means tether.toml inside it, because that is the name the app looks for
        // and the one somebody will expect to find.
        let folder = PathBuf::from("tether-settings");
        assert_eq!(
            named(&["--config-dir", "tether-settings"]),
            Some(folder.join(CONFIG_FILE))
        );
        assert_eq!(
            named(&["--config-dir=tether-settings"]),
            Some(folder.join(CONFIG_FILE))
        );

        // Nothing named, and near-misses that must not be mistaken for a path.
        assert_eq!(named(&[]), None);
        assert_eq!(named(&["--diagnose"]), None);
        assert_eq!(named(&["--config"]), None);
        assert_eq!(named(&["--config", ""]), None);

        // A forgotten argument must not turn the next option into a file name.
        assert_eq!(named(&["--config", "--diagnose"]), None);
        assert_eq!(named(&["--config-dir", "--diagnose"]), None);
    }

    #[test]
    fn the_environment_can_name_the_settings_file_or_its_folder() {
        let os = |text: &str| Some(std::ffi::OsString::from(text));

        // A file wins over a folder, matching the command line.
        assert_eq!(
            path_from_environment(os("exact.toml"), os("folder")),
            Some(PathBuf::from("exact.toml"))
        );

        // A folder on its own means tether.toml inside it.
        assert_eq!(
            path_from_environment(None, os("folder")),
            Some(PathBuf::from("folder").join(CONFIG_FILE))
        );

        // Empty counts as unset. `set VAR=` is easy to do by accident in a script, and it
        // must not leave the app looking for a settings file called nothing.
        assert_eq!(path_from_environment(os(""), os("")), None);
        assert_eq!(path_from_environment(None, None), None);
        assert_eq!(
            path_from_environment(os(""), os("folder")),
            Some(PathBuf::from("folder").join(CONFIG_FILE))
        );
    }

    #[test]
    fn a_named_path_wins_over_everything_else() {
        let path = PathBuf::from("tether-test-config").join(CONFIG_FILE);
        set_config_override(Some(path.clone()));
        assert_eq!(AppConfig::discover_path(), path);

        // And clearing it puts discovery back, which the tests after this one rely on.
        set_config_override(None);
        assert_ne!(AppConfig::discover_path(), path);
    }

    #[test]
    fn a_settings_file_written_before_a_setting_existed_still_loads() {
        /*
         * The setting added most recently is the one this catches. A file written by an
         * older build has no `full_screen_on_shutter` line, and the app must not refuse to
         * start — nor silently turn the feature off, which is what `#[serde(default)]` on a
         * bool would have done.
         */
        let older = "download_dir = \"D:\\\\Photos\"\nfilename_prefix = \"capture\"\n";
        let config: AppConfig = toml::from_str(older).expect("an older file should load");

        assert_eq!(
            config.download_dir,
            Some(PathBuf::from("D:\\Photos")),
            "and its settings are still read"
        );
        assert!(
            config.full_screen_on_shutter,
            "a setting added later keeps the default it was given, which is on"
        );
        assert!(
            !config.fetch_originals,
            "and this one is off unless asked for"
        );
    }

    #[test]
    fn a_capture_folder_inside_the_install_stays_there() {
        let exe = PathBuf::from("install");

        // Relative to the executable, so a portable install saves beside itself whatever
        // folder it was launched from.
        let config = AppConfig {
            download_dir: Some(PathBuf::from("shots")),
            ..AppConfig::default()
        };
        assert_eq!(config.resolve_download_dir(&exe), exe.join("shots"));

        // An absolute path is left alone, which is how a photographer points it at a drive
        // that is not the one holding the app. Built from the platform's temp folder so
        // the test means the same thing on Windows and on Linux.
        let elsewhere = std::env::temp_dir().join("tether-elsewhere");
        let config = AppConfig {
            download_dir: Some(elsewhere.clone()),
            ..AppConfig::default()
        };
        assert_eq!(config.resolve_download_dir(&exe), elsewhere);

        // Unset means the usual folder.
        let config = AppConfig::default();
        assert_eq!(config.resolve_download_dir(&exe), exe.join("captures"));
    }

    #[test]
    fn defaults_are_sane() {
        let config = AppConfig::default();
        assert_eq!(config.sdk_dir, None);
        assert_eq!(config.download_dir, None);
        assert_eq!(config.resolve_prefix(), "capture");
        assert_eq!(
            config.resolve_download_dir(Path::new("/app")),
            PathBuf::from("/app/captures")
        );
    }

    #[test]
    fn a_missing_file_is_not_an_error() {
        let tmp = tempfile::tempdir().unwrap();
        let config = AppConfig::load(&tmp.path().join("nothing.toml")).unwrap();
        assert_eq!(config, AppConfig::default());
    }

    #[test]
    fn settings_survive_a_round_trip() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("nested").join(CONFIG_FILE);

        let config = AppConfig {
            sdk_dir: Some(PathBuf::from("/opt/sony-sdk")),
            download_dir: Some(PathBuf::from("/photos/shoot")),
            filename_prefix: "wedding".to_owned(),
            ..AppConfig::default()
        };
        config.save(&path).unwrap();

        assert_eq!(AppConfig::load(&path).unwrap(), config);
    }

    #[test]
    fn unknown_keys_are_ignored_so_an_older_build_still_starts() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join(CONFIG_FILE);
        std::fs::write(
            &path,
            "filename_prefix = \"x\"\nsomething_from_the_future = true\n",
        )
        .unwrap();

        let config = AppConfig::load(&path).unwrap();
        assert_eq!(config.filename_prefix, "x");
    }

    #[test]
    fn a_malformed_file_says_where_it_is() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join(CONFIG_FILE);
        std::fs::write(&path, "sdk_dir = [unclosed\n").unwrap();

        let message = AppConfig::load(&path).unwrap_err().to_string();
        assert!(message.contains("cannot read settings"), "{message}");
        assert!(message.contains(CONFIG_FILE), "{message}");
    }

    #[test]
    fn load_or_default_hands_back_the_problem_instead_of_failing() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join(CONFIG_FILE);
        std::fs::write(&path, "= not toml\n").unwrap();

        let (config, problem) = AppConfig::load_or_default(&path);
        assert_eq!(config, AppConfig::default());
        assert!(problem.is_some());
    }

    #[test]
    fn an_empty_prefix_falls_back_rather_than_making_odd_file_names() {
        let config = AppConfig {
            filename_prefix: "   ".to_owned(),
            ..AppConfig::default()
        };
        assert_eq!(config.resolve_prefix(), "capture");
    }

    #[test]
    fn wireless_credentials_survive_a_restart() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join(CONFIG_FILE);

        let config = AppConfig {
            wireless_user: "sony".to_owned(),
            wireless_password: "secret".to_owned(),
            ..AppConfig::default()
        };
        config.save(&path).unwrap();

        let loaded = AppConfig::load(&path).unwrap();
        assert_eq!(loaded.wireless_user, "sony");
        assert_eq!(loaded.wireless_password, "secret");
    }

    #[test]
    fn an_older_settings_file_still_loads() {
        // Written before wireless existed: no keys for it, and it must not fail.
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join(CONFIG_FILE);
        std::fs::write(&path, "filename_prefix = \"shoot\"\n").unwrap();

        let config = AppConfig::load(&path).unwrap();
        assert_eq!(config.filename_prefix, "shoot");
        assert!(config.wireless_user.is_empty());
    }

    #[test]
    fn the_log_is_shown_unless_it_is_hidden() {
        let mut config = AppConfig::default();
        assert!(config.show_log, "a first run should show the log");

        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join(CONFIG_FILE);
        config.show_log = false;
        config.save(&path).unwrap();

        assert!(!AppConfig::load(&path).unwrap().show_log);
    }

    #[test]
    fn the_notices_are_not_accepted_until_they_are() {
        let mut config = AppConfig::default();
        assert!(!config.has_accepted_notices());

        config.accept_notices();
        assert!(config.has_accepted_notices());
    }

    #[test]
    fn acceptance_survives_a_restart() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join(CONFIG_FILE);

        let mut config = AppConfig::default();
        config.accept_notices();
        config.save(&path).unwrap();

        assert!(AppConfig::load(&path).unwrap().has_accepted_notices());
    }

    #[test]
    fn an_older_notices_version_prompts_again() {
        // What happens when the notices change: an existing user sees them once more.
        let config = AppConfig {
            notices_accepted: NOTICES_VERSION - 1,
            ..AppConfig::default()
        };
        assert!(!config.has_accepted_notices());
    }

    #[test]
    fn the_user_path_is_per_user_and_named_after_the_app() {
        let path = AppConfig::user_path();
        assert!(path.ends_with(Path::new("tether-app").join(CONFIG_FILE)));
    }
}
