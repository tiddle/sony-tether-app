use std::path::{Path, PathBuf};
use std::time::SystemTime;

use crate::error::{Result, TetherError};

/// One shoot on disk: a folder plus the rule for naming files inside it.
///
/// Kept free of camera knowledge so it can be tested without hardware.
#[derive(Clone, Debug)]
pub struct Session {
    root: PathBuf,
    prefix: String,
    counter: u32,
}

impl Session {
    pub fn new(root: impl Into<PathBuf>, prefix: impl Into<String>) -> Self {
        Self {
            root: root.into(),
            prefix: prefix.into(),
            counter: 1,
        }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Create the folder if it is missing. Safe to call more than once.
    pub fn ensure_root(&self) -> Result<()> {
        std::fs::create_dir_all(&self.root)?;
        Ok(())
    }

    /// Next filename in the sequence, for example `capture_0001.ARW`.
    ///
    /// The caller supplies the extension because only the backend knows the
    /// format it received.
    pub fn next_filename(&mut self, extension: &str) -> Result<String> {
        validate_extension(extension)?;
        let name = format!("{}_{:04}.{}", self.prefix, self.counter, extension);
        self.counter += 1;
        Ok(name)
    }

    /// Full path for the next capture. Does not advance the counter.
    pub fn peek_path(&self, extension: &str) -> Result<PathBuf> {
        validate_extension(extension)?;
        Ok(self
            .root
            .join(format!("{}_{:04}.{}", self.prefix, self.counter, extension)))
    }

    /// Advance the counter past a number already used, so a restart in the same
    /// folder does not overwrite yesterday's shots.
    pub fn reserve_through(&mut self, used: u32) {
        self.counter = self.counter.max(used + 1);
    }

    /// Point the session at a different folder, as when the user edits the
    /// settings. The counter keeps counting: files already written elsewhere are
    /// not this session's business.
    pub fn set_root(&mut self, root: impl Into<PathBuf>) {
        self.root = root.into();
    }

    /// Change the file name prefix. Rejected when it is empty or contains
    /// something a file name should not, rather than silently ignored.
    pub fn set_prefix(&mut self, prefix: &str) -> Result<()> {
        let trimmed = prefix.trim();
        let ok = !trimmed.is_empty()
            && trimmed.len() <= 64
            && trimmed
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
        if !ok {
            return Err(TetherError::Config(format!(
                "invalid file name prefix: {prefix:?} (letters, digits, - and _ only)"
            )));
        }
        self.prefix = trimmed.to_owned();
        Ok(())
    }

    pub fn prefix(&self) -> &str {
        &self.prefix
    }
}

fn validate_extension(extension: &str) -> Result<()> {
    let ok = !extension.is_empty()
        && extension.len() <= 8
        && extension
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '.');
    if ok {
        Ok(())
    } else {
        Err(TetherError::Config(format!(
            "invalid file extension: {extension:?}"
        )))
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
    fn names_are_zero_padded_and_sequential() {
        let mut session = Session::new("/tmp/shoot", "capture");
        assert_eq!(session.next_filename("ARW").unwrap(), "capture_0001.ARW");
        assert_eq!(session.next_filename("ARW").unwrap(), "capture_0002.ARW");
        assert_eq!(session.next_filename("JPG").unwrap(), "capture_0003.JPG");
    }

    #[test]
    fn peek_does_not_advance() {
        let session = Session::new("/tmp/shoot", "capture");
        assert_eq!(
            session.peek_path("ARW").unwrap(),
            PathBuf::from("/tmp/shoot/capture_0001.ARW")
        );
        assert_eq!(
            session.peek_path("ARW").unwrap(),
            session.peek_path("ARW").unwrap()
        );
    }

    #[test]
    fn reserve_through_skips_used_numbers() {
        let mut session = Session::new("/tmp/shoot", "capture");
        session.reserve_through(41);
        assert_eq!(session.next_filename("ARW").unwrap(), "capture_0042.ARW");
    }

    #[test]
    fn settings_can_repoint_a_session() {
        let mut session = Session::new("/tmp/one", "capture");
        session.set_root("/tmp/two");
        assert_eq!(session.root(), Path::new("/tmp/two"));

        session.set_prefix("wedding").unwrap();
        assert_eq!(session.next_filename("ARW").unwrap(), "wedding_0001.ARW");
    }

    #[test]
    fn a_bad_prefix_is_refused_rather_than_written_to_disk() {
        let mut session = Session::new("/tmp/shoot", "capture");
        assert!(session.set_prefix("").is_err());
        assert!(session.set_prefix("a/b").is_err());
        assert!(session.set_prefix("../escape").is_err());
        assert_eq!(session.prefix(), "capture");
    }

    #[test]
    fn path_separators_are_rejected() {
        let mut session = Session::new("/tmp/shoot", "capture");
        assert!(session.next_filename("../x").is_err());
        assert!(session.next_filename("a/b").is_err());
        assert!(session.next_filename("").is_err());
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
