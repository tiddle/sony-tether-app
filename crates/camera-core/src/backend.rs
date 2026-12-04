use std::path::Path;
use std::sync::mpsc::Sender;

use crate::error::Result;
use crate::types::{BackendEvent, ButtonState, CapturedImage};

/// One camera control API, seen from the app.
///
/// Every method is synchronous and every event goes back through the `Sender`
/// given to [`CameraBackend::connect`]. The implementations push work onto their
/// own threads; the app must never block its UI thread on this trait.
pub trait CameraBackend: Send {
    /// Stable name for logs, for example `sony-camera-remote-sdk`.
    fn name(&self) -> &'static str;

    /// Find a body and open a session. On success the backend must emit
    /// [`BackendEvent::Connected`] once, and [`BackendEvent::Disconnected`] when
    /// the session ends for any reason.
    fn connect(&mut self, events: Sender<BackendEvent>) -> Result<()>;

    /// Close the session. Safe to call when not connected.
    fn disconnect(&mut self) -> Result<()>;

    /// Move the shutter button. Backends must accept `Released` even when idle.
    fn shutter(&mut self, state: ButtonState) -> Result<()>;

    /// Everything currently on the camera's cards.
    ///
    /// The app calls this when the camera says its contents changed, then decides
    /// what is new. Ordering is the camera's business, so do not rely on it: work
    /// out what is new by comparing with what has already been fetched.
    fn list_contents(&self) -> Result<Vec<CapturedImage>>;

    /// Start copying a small preview of one capture to `dest`, a full file path chosen by
    /// the caller.
    ///
    /// Optional in spirit but not in signature: a backend that cannot produce previews
    /// returns an error, and the app carries on to the full file. The point is to show
    /// something within a second rather than waiting for tens of megabytes.
    fn download_preview(&mut self, image: &CapturedImage, dest: &Path) -> Result<()>;

    /// Start copying one item the camera has named itself, given its content handle.
    ///
    /// The route that needs no card listing: `OnNotifyContentsTransfer` hands over a handle
    /// and a file name, and that is all these calls need. `small` asks for the
    /// reduced-size copy — the same call, one argument different, which is how the preview
    /// is obtained here rather than through a second API this camera refuses.
    fn download_by_handle(
        &mut self,
        handle: u32,
        reported_name: &str,
        dest: &Path,
        small: bool,
    ) -> Result<()>;

    /// Start copying one capture to `dest`, a full file path chosen by the caller.
    ///
    /// Returns once the camera has been asked. The copy itself is asynchronous:
    /// progress and completion arrive as [`BackendEvent::DownloadProgress`] and
    /// [`BackendEvent::DownloadFinished`], because a 33 MP RAW is not something to
    /// block a thread on.
    fn download(&mut self, image: &CapturedImage, dest: &Path) -> Result<()>;

    /// Every device property the camera reports, as JSON.
    ///
    /// Diagnostics, not a feature: this is how a new body gets its capability
    /// row filled in, and how a support report carries something to work from.
    fn properties_json(&self) -> Result<String>;
}
