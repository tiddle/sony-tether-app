//! Finding the Sony SDK at runtime.
//!
//! Sony's licence decides whether we may ship their libraries or whether the
//! user installs them. Loading at runtime, instead of linking at build time,
//! keeps both answers open: the same binary works either way and tells the user
//! exactly what is missing and where it looked.
//!
//! Nothing here names a Sony file. The directory carries a `manifest.json`
//! listing the files that must be present. Vendor filenames are recorded there
//! in milestone M1, from the real SDK, and never hard-coded here.

use std::path::{Path, PathBuf};

use camera_core::AppConfig;
use serde::Deserialize;

/// Environment variable that points straight at the SDK directory.
pub const SDK_DIR_ENV: &str = "TETHER_SDK_DIR";

/// Manifest file that must sit in the SDK directory.
pub const MANIFEST_NAME: &str = "manifest.json";

/// The shim we build ourselves. Sony's libraries sit beside it.
pub const SHIM_FILE: &str = if cfg!(windows) {
    "tether_sdk_shim.dll"
} else if cfg!(target_os = "macos") {
    "libtether_sdk_shim.dylib"
} else {
    "libtether_sdk_shim.so"
};

/// The schema version this build understands.
pub const EXPECTED_SCHEMA: u32 = 1;

/// Contents of `manifest.json`.
#[derive(Debug, Clone, Deserialize)]
pub struct Manifest {
    pub schema_version: u32,
    /// Files that must exist in the same directory as this manifest.
    pub files: Vec<String>,
    /// Free text for whoever maintains the deployment.
    #[serde(default)]
    pub notes: Option<String>,
}

/// A validated SDK directory: manifest parsed, every listed file present.
#[derive(Debug, Clone)]
pub struct SdkLocation {
    dir: PathBuf,
    manifest: Manifest,
}

/// Why an SDK directory was rejected. Every variant says what to fix.
#[derive(Debug, thiserror::Error)]
pub enum SdkLoadError {
    #[error("Sony SDK not found; looked in: {}", join_paths(.tried))]
    NotFound { tried: Vec<PathBuf> },

    #[error("SDK directory {} does not exist", .0.display())]
    NotADirectory(PathBuf),

    #[error("cannot read {}: {source}", .path.display())]
    ManifestUnreadable {
        path: PathBuf,
        source: std::io::Error,
    },

    #[error("invalid manifest {}: {message}", .path.display())]
    ManifestInvalid { path: PathBuf, message: String },

    #[error(
        "manifest schema is version {}, this build understands {EXPECTED_SCHEMA}",
        .found
    )]
    SchemaMismatch { found: u32 },

    #[error(
        "{} is missing required files: {}",
        .dir.display(),
        .missing.join(", ")
    )]
    MissingFiles { dir: PathBuf, missing: Vec<String> },
}

impl SdkLocation {
    /// Look for a usable SDK directory.
    ///
    /// Order, as built by [`search_paths`]:
    /// 1. `TETHER_SDK_DIR`, if set.
    /// 2. `sdk_dir` from `tether.toml`, if set.
    /// 3. The executable's own folder, which is how a package ships.
    /// 4. `sdk/` beside the executable.
    /// 5. `sdk/` in the current working directory, for development.
    ///
    /// The first candidate that holds a `manifest.json` wins. If it is present but
    /// wrong, its error is returned rather than hidden behind a later candidate: a bad
    /// directory near the executable is the common real failure, and silence makes it
    /// hard to diagnose.
    pub fn discover() -> Result<Self, SdkLoadError> {
        let env_dir = std::env::var_os(SDK_DIR_ENV)
            .filter(|value| !value.is_empty())
            .map(PathBuf::from);

        /*
         * A malformed settings file is reported by the app itself, which loads it
         * for its own reasons. Here it just means "no hint from settings".
         */
        let config_dir = AppConfig::load(&AppConfig::discover_path())
            .ok()
            .and_then(|config| config.sdk_dir)
            .filter(|dir| !dir.as_os_str().is_empty());

        let exe_dir = std::env::current_exe()
            .ok()
            .and_then(|exe| exe.parent().map(Path::to_path_buf));

        Self::locate(search_paths(env_dir, config_dir, exe_dir.as_deref()))
    }

    /// The first candidate that is an SDK directory.
    ///
    /// A candidate counts only if it holds a `manifest.json`. Being merely a
    /// directory is not enough: the executable's own folder is a candidate, and in a
    /// development build it is a directory full of build output. Treating that as an
    /// SDK directory ended the search at the first candidate every time.
    ///
    /// A candidate that *does* hold a manifest is taken seriously: if it fails
    /// validation its error is reported rather than swallowed, because a broken
    /// `sdk/` folder next to the program is a real problem worth naming.
    fn locate(candidates: Vec<PathBuf>) -> Result<Self, SdkLoadError> {
        let mut tried = Vec::new();

        for candidate in candidates {
            if candidate.is_dir() && candidate.join(MANIFEST_NAME).is_file() {
                return Self::from_dir(candidate);
            }
            tried.push(candidate);
        }

        Err(SdkLoadError::NotFound { tried })
    }

    /// Validate one directory: read its manifest and check every listed file.
    pub fn from_dir(dir: impl AsRef<Path>) -> Result<Self, SdkLoadError> {
        let dir = dir.as_ref().to_path_buf();

        if !dir.is_dir() {
            return Err(SdkLoadError::NotADirectory(dir));
        }

        let manifest_path = dir.join(MANIFEST_NAME);
        let text = std::fs::read_to_string(&manifest_path).map_err(|source| {
            SdkLoadError::ManifestUnreadable {
                path: manifest_path.clone(),
                source,
            }
        })?;

        let manifest: Manifest =
            serde_json::from_str(&text).map_err(|err| SdkLoadError::ManifestInvalid {
                path: manifest_path.clone(),
                message: err.to_string(),
            })?;

        if manifest.schema_version != EXPECTED_SCHEMA {
            return Err(SdkLoadError::SchemaMismatch {
                found: manifest.schema_version,
            });
        }

        for name in &manifest.files {
            if !is_safe_relative_path(name) {
                return Err(SdkLoadError::ManifestInvalid {
                    path: manifest_path,
                    message: format!(
                        "file entry {name:?} must be a relative path inside the SDK directory"
                    ),
                });
            }
        }

        let missing: Vec<String> = manifest
            .files
            .iter()
            .filter(|name| !resolve(&dir, name).is_file())
            .cloned()
            .collect();

        if !missing.is_empty() {
            return Err(SdkLoadError::MissingFiles { dir, missing });
        }

        Ok(Self { dir, manifest })
    }

    /// The validated directory. Paths to load come from here, never from the UI.
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    pub fn manifest(&self) -> &Manifest {
        &self.manifest
    }

    /// Full path of one file listed in the manifest.
    pub fn file(&self, name: &str) -> PathBuf {
        resolve(&self.dir, name)
    }
}

/// The directories to try, in order: the environment, the settings file, then
/// `sdk/` beside the executable, then `sdk/` in the working directory.
///
/// A free function taking its inputs, so the order can be tested without touching
/// the environment or the user's real settings file.
pub fn search_paths(
    env_dir: Option<PathBuf>,
    config_dir: Option<PathBuf>,
    exe_dir: Option<&Path>,
) -> Vec<PathBuf> {
    let mut candidates = Vec::new();

    if let Some(dir) = env_dir {
        candidates.push(dir);
    }
    if let Some(dir) = config_dir {
        /*
         * A relative path here is relative to the executable, matching `download_dir` and
         * the portable-install story: a folder copied to another machine, or started from
         * a shortcut with a different working directory, should still find its own files.
         *
         * `TETHER_SDK_DIR` deliberately does not do this. It is set by scripts and by CI,
         * where a relative path meaning "relative to where I am" is what is expected.
         */
        candidates.push(match exe_dir {
            Some(base) if dir.is_relative() => base.join(dir),
            _ => dir,
        });
    }
    if let Some(dir) = exe_dir {
        /*
         * The executable's own folder comes first, because that is the arrangement
         * Sony's SDK expects: their samples always have Cr_Core.dll and CrAdapter/
         * beside the program. Anything that works for their samples works here.
         */
        candidates.push(dir.to_path_buf());
        candidates.push(dir.join("sdk"));
    }
    candidates.push(PathBuf::from("sdk"));

    candidates
}

/// Sony ships part of the runtime in a subdirectory (Windows and Linux both use
/// `CrAdapter/`), so manifest entries may be relative paths. They may not escape
/// the SDK directory: no absolute paths, no drive letters, no `..`. A manifest is
/// data from outside the program and is treated as hostile.
fn is_safe_relative_path(name: &str) -> bool {
    if name.is_empty() || name.starts_with('/') || name.starts_with('\\') || name.contains(':') {
        return false;
    }

    name.replace('\\', "/")
        .split('/')
        .all(|part| !part.is_empty() && part != "." && part != "..")
}

/// Manifest entries use forward slashes, as they appear in Sony's packages. Turn
/// one into a path this platform understands.
fn resolve(dir: &Path, name: &str) -> PathBuf {
    let mut path = dir.to_path_buf();
    for part in name.replace('\\', "/").split('/') {
        path.push(part);
    }
    path
}

fn join_paths(paths: &[PathBuf]) -> String {
    if paths.is_empty() {
        return "(no candidates)".to_owned();
    }
    paths
        .iter()
        .map(|p| p.display().to_string())
        .collect::<Vec<_>>()
        .join("; ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn write_manifest(dir: &Path, body: &str) {
        fs::write(dir.join(MANIFEST_NAME), body).unwrap();
    }

    #[test]
    fn accepts_a_complete_layout() {
        let tmp = tempfile::tempdir().unwrap();
        fs::write(tmp.path().join(SHIM_FILE), b"not really a library").unwrap();
        write_manifest(
            tmp.path(),
            &format!(r#"{{"schema_version":1,"files":["{SHIM_FILE}"],"notes":"test"}}"#),
        );

        let location = SdkLocation::from_dir(tmp.path()).unwrap();
        assert_eq!(location.dir(), tmp.path());
        assert_eq!(location.manifest().files, vec![SHIM_FILE.to_owned()]);
        assert!(location.file(SHIM_FILE).is_file());
    }

    #[test]
    fn reports_every_missing_file() {
        let tmp = tempfile::tempdir().unwrap();
        write_manifest(
            tmp.path(),
            r#"{"schema_version":1,"files":["a.dll","b.dll"]}"#,
        );

        match SdkLocation::from_dir(tmp.path()) {
            Err(SdkLoadError::MissingFiles { missing, .. }) => {
                assert_eq!(missing, vec!["a.dll".to_owned(), "b.dll".to_owned()]);
            }
            other => panic!("expected MissingFiles, got {other:?}"),
        }
    }

    #[test]
    fn the_search_order_is_environment_then_settings_then_beside_the_app() {
        let paths = search_paths(
            Some(PathBuf::from("/from-env")),
            Some(PathBuf::from("/from-config")),
            Some(Path::new("/app")),
        );
        assert_eq!(
            paths,
            vec![
                PathBuf::from("/from-env"),
                PathBuf::from("/from-config"),
                // The app's own folder first: Sony's arrangement, which their own
                // samples rely on, and what a packaged build ships.
                PathBuf::from("/app"),
                PathBuf::from("/app/sdk"),
                PathBuf::from("sdk"),
            ]
        );
    }

    #[test]
    fn a_relative_sdk_directory_in_the_settings_follows_the_app() {
        // The settings file says "sdk" and the app lives in /app, so the SDK is looked for
        // in /app/sdk. Somebody who copies the folder elsewhere gets the same behaviour.
        let paths = search_paths(None, Some(PathBuf::from("mine")), Some(Path::new("/app")));
        assert_eq!(
            paths,
            vec![
                PathBuf::from("/app/mine"),
                PathBuf::from("/app"),
                PathBuf::from("/app/sdk"),
                PathBuf::from("sdk"),
            ]
        );

        // An absolute path is used as written: the SDK can live on another drive.
        let paths = search_paths(
            None,
            Some(PathBuf::from("/elsewhere/crsdk")),
            Some(Path::new("/app")),
        );
        assert_eq!(paths[0], PathBuf::from("/elsewhere/crsdk"));

        // The environment variable keeps its own meaning, relative to where the command
        // was run, because that is what a script expects.
        let paths = search_paths(
            Some(PathBuf::from("from-here")),
            None,
            Some(Path::new("/app")),
        );
        assert_eq!(paths[0], PathBuf::from("from-here"));
    }

    #[test]
    fn missing_hints_just_drop_out_of_the_list() {
        let paths = search_paths(None, None, Some(Path::new("/app")));
        assert_eq!(
            paths,
            vec![
                PathBuf::from("/app"),
                PathBuf::from("/app/sdk"),
                PathBuf::from("sdk")
            ]
        );

        assert_eq!(search_paths(None, None, None), vec![PathBuf::from("sdk")]);
    }

    #[test]
    fn a_folder_without_a_manifest_is_skipped_rather_than_ending_the_search() {
        let tmp = tempfile::tempdir().unwrap();
        let plain = tmp.path().join("app-folder");
        let sdk = tmp.path().join("app-folder").join("sdk");
        std::fs::create_dir_all(&sdk).unwrap();
        std::fs::write(sdk.join("Cr_Core.dll"), b"x").unwrap();
        write_manifest(&sdk, r#"{"schema_version":1,"files":["Cr_Core.dll"]}"#);

        // The first candidate is a directory but not an SDK directory. The search
        // has to continue past it, which is exactly what it failed to do when the
        // executable's own folder became a candidate.
        let found = SdkLocation::locate(vec![plain, sdk.clone()]).unwrap();
        assert_eq!(found.dir(), sdk);
    }

    #[test]
    fn a_broken_manifest_is_reported_rather_than_skipped() {
        let tmp = tempfile::tempdir().unwrap();
        let broken = tmp.path().join("broken");
        let good = tmp.path().join("good");
        std::fs::create_dir_all(&broken).unwrap();
        std::fs::create_dir_all(&good).unwrap();
        write_manifest(&broken, r#"{"schema_version":1,"files":["missing.dll"]}"#);
        write_manifest(&good, r#"{"schema_version":1,"files":[]}"#);

        // It says "SDK here", so its complaint is the useful answer even though a
        // later candidate would have worked.
        assert!(matches!(
            SdkLocation::locate(vec![broken, good]),
            Err(SdkLoadError::MissingFiles { .. })
        ));
    }

    #[test]
    fn rejects_a_missing_directory() {
        let tmp = tempfile::tempdir().unwrap();
        let absent = tmp.path().join("not-here");
        assert!(matches!(
            SdkLocation::from_dir(&absent),
            Err(SdkLoadError::NotADirectory(_))
        ));
    }

    #[test]
    fn rejects_a_missing_manifest() {
        let tmp = tempfile::tempdir().unwrap();
        assert!(matches!(
            SdkLocation::from_dir(tmp.path()),
            Err(SdkLoadError::ManifestUnreadable { .. })
        ));
    }

    #[test]
    fn rejects_broken_json() {
        let tmp = tempfile::tempdir().unwrap();
        write_manifest(tmp.path(), "{ not json");
        assert!(matches!(
            SdkLocation::from_dir(tmp.path()),
            Err(SdkLoadError::ManifestInvalid { .. })
        ));
    }

    #[test]
    fn rejects_a_future_schema() {
        let tmp = tempfile::tempdir().unwrap();
        write_manifest(tmp.path(), r#"{"schema_version":99,"files":[]}"#);
        assert!(matches!(
            SdkLocation::from_dir(tmp.path()),
            Err(SdkLoadError::SchemaMismatch { found: 99 })
        ));
    }

    #[test]
    fn rejects_paths_that_escape_the_directory() {
        let tmp = tempfile::tempdir().unwrap();
        write_manifest(
            tmp.path(),
            r#"{"schema_version":1,"files":["../../../etc/passwd"]}"#,
        );
        assert!(matches!(
            SdkLocation::from_dir(tmp.path()),
            Err(SdkLoadError::ManifestInvalid { .. })
        ));
    }

    #[test]
    fn accepts_the_subdirectory_sony_actually_ships() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::create_dir(tmp.path().join("CrAdapter")).unwrap();
        std::fs::write(tmp.path().join("Cr_Core.dll"), b"x").unwrap();
        std::fs::write(tmp.path().join("CrAdapter/Cr_PTP_USB.dll"), b"x").unwrap();
        write_manifest(
            tmp.path(),
            r#"{"schema_version":1,"files":["Cr_Core.dll","CrAdapter/Cr_PTP_USB.dll"]}"#,
        );

        let location = SdkLocation::from_dir(tmp.path()).unwrap();
        assert!(location.file("CrAdapter/Cr_PTP_USB.dll").is_file());
    }

    #[test]
    fn reports_a_file_missing_from_a_subdirectory() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::create_dir(tmp.path().join("CrAdapter")).unwrap();
        write_manifest(
            tmp.path(),
            r#"{"schema_version":1,"files":["CrAdapter/libusb-1.0.dll"]}"#,
        );

        match SdkLocation::from_dir(tmp.path()) {
            Err(SdkLoadError::MissingFiles { missing, .. }) => {
                assert_eq!(missing, vec!["CrAdapter/libusb-1.0.dll".to_owned()]);
            }
            other => panic!("expected MissingFiles, got {other:?}"),
        }
    }

    #[test]
    fn manifest_paths_must_stay_inside_the_directory() {
        assert!(is_safe_relative_path("tether_sdk_shim.dll"));
        assert!(is_safe_relative_path("CrAdapter/Cr_PTP_USB.dll"));
        assert!(is_safe_relative_path(r"CrAdapter\Cr_PTP_USB.dll"));
        assert!(!is_safe_relative_path(""));
        assert!(!is_safe_relative_path("../x.dll"));
        assert!(!is_safe_relative_path("CrAdapter/../../x.dll"));
        assert!(!is_safe_relative_path("/etc/passwd"));
        assert!(!is_safe_relative_path(r"C:\x.dll"));
        assert!(!is_safe_relative_path("a//b"));
        assert!(!is_safe_relative_path("./x.dll"));
    }

    #[test]
    fn forward_slashes_become_platform_separators() {
        let path = resolve(Path::new("/sdk"), r"CrAdapter\libusb-1.0.dll");
        assert_eq!(
            path,
            Path::new("/sdk").join("CrAdapter").join("libusb-1.0.dll")
        );
    }
}
