//! Opening the folder a photograph went to.
//!
//! Small, but not trivial: each platform spells it differently, Windows can select a
//! particular file in the window it opens, and a tethering session is exactly when somebody
//! wants to look at the folder without hunting for it in a file manager.
//!
//! The command is built by a pure function so it can be tested anywhere. Spawning happens
//! separately, and a failure to spawn is reported rather than fatal: not being able to open
//! a window is not a reason to lose a photograph.

use std::ffi::OsString;
use std::path::Path;

/// A program and its arguments, as the platform wants them.
///
/// Returned rather than run, so the shape of the command can be checked in tests on any
/// platform.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RevealCommand {
    pub program: OsString,
    pub args: Vec<OsString>,
}

/// Open `path` in the platform's file manager.
pub fn open_command(path: &Path) -> RevealCommand {
    #[cfg(target_os = "windows")]
    {
        // Explorer is not a normal program: it takes the path as an argument and returns
        // immediately. Its exit code means nothing useful, which is why the caller ignores it.
        RevealCommand {
            program: OsString::from("explorer"),
            args: vec![path.as_os_str().to_os_string()],
        }
    }

    #[cfg(target_os = "macos")]
    {
        RevealCommand {
            program: OsString::from("open"),
            args: vec![path.as_os_str().to_os_string()],
        }
    }

    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        RevealCommand {
            program: OsString::from("xdg-open"),
            args: vec![path.as_os_str().to_os_string()],
        }
    }
}

/// Open the folder holding `path` with the file itself selected, where the platform can.
///
/// Windows and macOS both can. The freedesktop convention has no way to ask, so Linux opens
/// the containing folder and leaves it at that.
pub fn reveal_command(path: &Path, folder: &Path) -> RevealCommand {
    /*
     * `folder` is only needed where the platform cannot select a file. Saying so once here
     * is what keeps the Windows and macOS builds warning-free: an unused parameter is an
     * error under the lint settings CI uses, and it was CI that found this, because the
     * local lint ran on Linux where the parameter is used.
     */
    let _ = folder;

    #[cfg(target_os = "windows")]
    {
        /*
         * One argument, not two. Explorer expects `/select,<path>` as a single string, and
         * passing them separately makes it open Documents instead — which looks like the
         * app pointing at the wrong folder.
         */
        RevealCommand {
            program: OsString::from("explorer"),
            args: vec![OsString::from(format!(
                "/select,{}",
                path.as_os_str().to_string_lossy()
            ))],
        }
    }

    #[cfg(target_os = "macos")]
    {
        RevealCommand {
            program: OsString::from("open"),
            args: vec![OsString::from("-R"), path.as_os_str().to_os_string()],
        }
    }

    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        // No way to ask for the file, so the folder is opened instead and `path` is
        // deliberately unused. Same reason as above, in the other direction.
        let _ = path;
        open_command(folder)
    }
}

/// Run a command built above, without waiting for it.
///
/// The child is detached deliberately: Explorer and `xdg-open` stay alive as long as the
/// window does, and waiting for them would block the caller for the rest of the session.
pub fn spawn(command: &RevealCommand) -> std::io::Result<()> {
    std::process::Command::new(&command.program)
        .args(&command.args)
        .spawn()
        .map(|_child| ())
}

/// Open the folder captures go to.
pub fn open_folder(folder: &Path) -> std::io::Result<()> {
    spawn(&open_command(folder))
}

/// Open the folder with `file` selected where the platform allows it.
///
/// `folder` is used on platforms that cannot select, and is ignored elsewhere.
pub fn reveal_file(file: &Path, folder: &Path) -> std::io::Result<()> {
    spawn(&reveal_command(file, folder))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opening_a_folder_uses_the_platforms_own_program() {
        let command = open_command(Path::new("/photos/tether"));

        #[cfg(target_os = "windows")]
        assert_eq!(command.program, OsString::from("explorer"));
        #[cfg(target_os = "macos")]
        assert_eq!(command.program, OsString::from("open"));
        #[cfg(not(any(target_os = "windows", target_os = "macos")))]
        assert_eq!(command.program, OsString::from("xdg-open"));

        assert_eq!(command.args.len(), 1, "the folder is the only argument");
        assert_eq!(command.args[0], OsString::from("/photos/tether"));
    }

    #[test]
    fn revealing_a_file_asks_for_that_file_where_that_is_possible() {
        let file = Path::new("/photos/tether/DSC07401.ARW");
        let folder = Path::new("/photos/tether");
        let command = reveal_command(file, folder);

        #[cfg(target_os = "windows")]
        {
            // One argument, in explorer's own spelling. Two arguments, or a missing
            // comma, and explorer opens somewhere else entirely.
            assert_eq!(command.args.len(), 1);
            let arg = command.args[0].to_string_lossy().to_string();
            assert!(arg.starts_with("/select,"), "got: {arg}");
            assert!(arg.ends_with("DSC07401.ARW"), "got: {arg}");
        }

        #[cfg(target_os = "macos")]
        {
            assert_eq!(command.program, OsString::from("open"));
            assert_eq!(command.args[0], OsString::from("-R"));
            assert_eq!(command.args[1], file.as_os_str());
        }

        #[cfg(not(any(target_os = "windows", target_os = "macos")))]
        {
            // No way to ask for the file, so the folder is opened and nothing pretends
            // otherwise.
            assert_eq!(command, open_command(folder));
        }
    }

    #[test]
    fn a_path_with_a_space_survives_as_one_argument() {
        // The failure this guards against is silent: a split path opens the wrong folder,
        // which reads as the app having lost the photographs.
        let folder = Path::new("/photos/2026 11 30 wedding");
        let command = open_command(folder);
        assert_eq!(command.args.len(), 1);
        assert_eq!(
            command.args[0],
            OsString::from("/photos/2026 11 30 wedding"),
            "the space must not split the argument"
        );
    }
}
