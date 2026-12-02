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

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            sdk_dir: None,
            download_dir: None,
            filename_prefix: "capture".to_owned(),
            wireless_user: String::new(),
            wireless_password: String::new(),
            show_log: true,
            notices_accepted: 0,
        }
    }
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
    /// `TETHER_CONFIG` wins, then a `tether.toml` beside the executable — which is
    /// what a portable install looks like — then the per-user file.
    pub fn discover_path() -> PathBuf {
        if let Some(path) = std::env::var_os(CONFIG_ENV) {
            if !path.is_empty() {
                return PathBuf::from(path);
            }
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
             # sdk_dir         where Sony's Camera Remote SDK files live. Point this at\n\
             #                 the folder holding manifest.json and Sony's libraries.\n\
             # download_dir    where captures are saved.\n\
             # filename_prefix first part of each file name.\n\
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
    pub fn resolve_download_dir(&self, exe_dir: &Path) -> PathBuf {
        match &self.download_dir {
            Some(dir) if !dir.as_os_str().is_empty() => dir.clone(),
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
