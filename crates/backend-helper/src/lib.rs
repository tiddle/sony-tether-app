//! The app's side of the camera helper.
//!
//! M3 moves Sony's SDK into a child process; see `docs/m3-isolation.md`. This is the client
//! half: spawn the helper, speak the protocol, and notice when it dies. The helper itself —
//! the process that owns the SDK — is a separate binary, so a crash inside Sony's code
//! cannot reach the window.

pub mod backend;
pub mod process;

pub use backend::HelperBackend;
pub use process::{FromHelper, HelperError, HelperProcess};
