use std::path::{Path, PathBuf};
use std::time::SystemTime;

use crate::error::Result;

/// One shoot on disk: the folder captures are written to.
///
/// Kept free of camera knowledge so it can be tested without hardware. File names come
/// from the camera, so the session holds only the folder.
#[derive(Clone, Debug)]
pub struct Session {
    root: PathBuf,
}

impl Session {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Create the folder if it is missing. Safe to call more than once.
    pub fn ensure_root(&self) -> Result<()> {
        std::fs::create_dir_all(&self.root)?;
        Ok(())
    }

    /// Point the session at a different folder, as when the user edits the settings.
    pub fn set_root(&mut self, root: impl Into<PathBuf>) {
        self.root = root.into();
    }
}

/// Reduce whatever a camera calls a file to something safe to write to disk.
///
/// Cameras report names like `DSC01234.ARW`, and sometimes full paths like
/// `DCIM/100MSDCF/DSC01234.ARW`. Only the last component is kept, directory
/// separators and `..` are removed, and an empty or unusable result falls back to
/// a generated name rather than writing somewhere unexpected.
pub fn safe_file_name(name: &str) -> String {
    let last = name
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or("")
        .trim()
        .trim_matches('.');

    let cleaned: String = last
        .chars()
        .filter(|c| !matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|'))
        .collect();

    let cleaned = cleaned.trim();
    if cleaned.is_empty() || cleaned == "." || cleaned == ".." {
        "capture.dat".to_owned()
    } else {
        cleaned.to_owned()
    }
}

/// A path in `dir` for `name` that nothing occupies yet.
///
/// Cameras reuse file names: format a card, or roll over 9999, and `DSC00001.ARW`
/// appears again. Silently overwriting yesterday's photograph is not acceptable, so
/// a collision becomes `DSC00001-1.ARW` and so on.
pub fn unique_path(dir: &Path, name: &str) -> PathBuf {
    let candidate = dir.join(name);
    if !candidate.exists() {
        return candidate;
    }

    let path = Path::new(name);
    let stem = path
        .file_stem()
        .map(|stem| stem.to_string_lossy().to_string())
        .unwrap_or_else(|| "capture".to_owned());
    let extension = path
        .extension()
        .map(|extension| extension.to_string_lossy().to_string());

    for counter in 1..10_000u32 {
        let numbered = match &extension {
            Some(extension) => format!("{stem}-{counter}.{extension}"),
            None => format!("{stem}-{counter}"),
        };
        let candidate = dir.join(numbered);
        if !candidate.exists() {
            return candidate;
        }
    }

    // Ten thousand collisions is not a real situation; overwrite rather than fail.
    dir.join(name)
}

/// Extensions the review view can decode and show directly.
pub const VIEWABLE_EXTENSIONS: &[&str] = &["jpg", "jpeg", "png"];

/// Extensions that are camera RAW. Listed apart because showing them needs the
/// JPEG preview embedded inside the file, which we do not extract yet.
pub const RAW_EXTENSIONS: &[&str] = &["arw", "tif", "tiff"];

/// Lowercase extension of `path`, if it has one.
pub fn extension_of(path: &Path) -> Option<String> {
    path.extension()
        .and_then(|ext| ext.to_str())
        .map(|ext| ext.to_ascii_lowercase())
        .filter(|ext| !ext.is_empty())
}

pub fn is_viewable_extension(extension: &str) -> bool {
    VIEWABLE_EXTENSIONS
        .iter()
        .any(|known| known.eq_ignore_ascii_case(extension))
}

pub fn is_raw_extension(extension: &str) -> bool {
    RAW_EXTENSIONS
        .iter()
        .any(|known| known.eq_ignore_ascii_case(extension))
}

/// Newest file in `dir`, whatever kind it is.
///
/// Used to answer "did the file arrive, and if so where?" when the camera's idea of
/// the destination differs from ours. Every extension counts, because a RAW is a file
/// like any other.
pub fn newest_file(dir: &Path) -> Option<PathBuf> {
    let entries = std::fs::read_dir(dir).ok()?;
    let mut newest: Option<(SystemTime, PathBuf)> = None;

    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let Ok(modified) = entry.metadata().and_then(|meta| meta.modified()) else {
            continue;
        };
        if newest.as_ref().is_none_or(|(best, _)| modified > *best) {
            newest = Some((modified, path));
        }
    }

    newest.map(|(_, path)| path)
}

/// Newest file in `dir` that the review view can show.
///
/// A missing or unreadable directory means "nothing to show", not an error: on a
/// first run there is no folder yet, and that is normal.
pub fn newest_viewable(dir: &Path) -> Option<PathBuf> {
    let entries = std::fs::read_dir(dir).ok()?;
    let mut newest: Option<(SystemTime, PathBuf)> = None;

    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        match extension_of(&path) {
            Some(extension) if is_viewable_extension(&extension) => {}
            _ => continue,
        }
        let Ok(modified) = entry.metadata().and_then(|meta| meta.modified()) else {
            continue;
        };
        if newest.as_ref().is_none_or(|(best, _)| modified > *best) {
            newest = Some((modified, path));
        }
    }

    newest.map(|(_, path)| path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::File;
    use std::time::Duration;

    #[test]
    fn settings_can_repoint_a_session() {
        let mut session = Session::new("/tmp/one");
        session.set_root("/tmp/two");
        assert_eq!(session.root(), Path::new("/tmp/two"));
    }

    fn write_at(dir: &Path, name: &str, offset_secs: u64) -> PathBuf {
        let path = dir.join(name);
        std::fs::write(&path, b"x").unwrap();
        let stamp = SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000 + offset_secs);
        File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(stamp)
            .unwrap();
        path
    }

    #[test]
    fn newest_viewable_picks_the_most_recent_image() {
        let tmp = tempfile::tempdir().unwrap();
        write_at(tmp.path(), "capture_0001.jpg", 10);
        let newer = write_at(tmp.path(), "capture_0002.png", 20);
        write_at(tmp.path(), "notes.txt", 30);

        assert_eq!(
            newest_viewable(tmp.path()).as_deref(),
            Some(newer.as_path())
        );
    }

    #[test]
    fn newest_viewable_ignores_raw_for_now() {
        let tmp = tempfile::tempdir().unwrap();
        let jpeg = write_at(tmp.path(), "capture_0001.jpg", 10);
        write_at(tmp.path(), "capture_0002.arw", 20);

        assert_eq!(newest_viewable(tmp.path()).as_deref(), Some(jpeg.as_path()));
    }

    #[test]
    fn newest_viewable_tolerates_an_absent_folder() {
        let tmp = tempfile::tempdir().unwrap();
        assert_eq!(newest_viewable(&tmp.path().join("missing")), None);
        assert_eq!(newest_viewable(tmp.path()), None);
    }

    #[test]
    fn camera_names_become_safe_file_names() {
        assert_eq!(safe_file_name("DSC01234.ARW"), "DSC01234.ARW");
        assert_eq!(safe_file_name("DCIM/100MSDCF/DSC01234.ARW"), "DSC01234.ARW");
        assert_eq!(
            safe_file_name(r"DCIM\100MSDCF\DSC01234.JPG"),
            "DSC01234.JPG"
        );
        assert_eq!(safe_file_name("../../etc/passwd"), "passwd");
        assert_eq!(safe_file_name(""), "capture.dat");
        assert_eq!(safe_file_name(".."), "capture.dat");
        assert_eq!(safe_file_name("a:b*c?.ARW"), "abc.ARW");
    }

    #[test]
    fn a_name_already_taken_gains_a_number() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();

        assert_eq!(
            unique_path(dir, "DSC00001.ARW"),
            dir.join("DSC00001.ARW"),
            "a free name is used as it is"
        );

        std::fs::write(dir.join("DSC00001.ARW"), b"first").unwrap();
        assert_eq!(unique_path(dir, "DSC00001.ARW"), dir.join("DSC00001-1.ARW"));

        std::fs::write(dir.join("DSC00001-1.ARW"), b"second").unwrap();
        assert_eq!(unique_path(dir, "DSC00001.ARW"), dir.join("DSC00001-2.ARW"));

        // And a name with no extension still works.
        std::fs::write(dir.join("raw"), b"x").unwrap();
        assert_eq!(unique_path(dir, "raw"), dir.join("raw-1"));
    }

    #[test]
    fn the_newest_file_can_be_a_raw() {
        let tmp = tempfile::tempdir().unwrap();
        write_at(tmp.path(), "DSC00001.ARW", 10);
        let newest = write_at(tmp.path(), "DSC00002.ARW", 20);

        // Deliberately unlike newest_viewable, which only sees files it can decode.
        assert_eq!(newest_file(tmp.path()).as_deref(), Some(newest.as_path()));
        assert_eq!(newest_viewable(tmp.path()), None);
    }

    #[test]
    fn extension_classification() {
        assert!(is_viewable_extension("jpg"));
        assert!(is_viewable_extension("JPEG"));
        assert!(is_raw_extension("arw"));
        assert!(!is_viewable_extension("arw"));
        assert!(!is_raw_extension("jpg"));
        assert_eq!(
            extension_of(Path::new("/a/photo.ARW")).as_deref(),
            Some("arw")
        );
        assert_eq!(extension_of(Path::new("/a/photo")), None);
    }
}
