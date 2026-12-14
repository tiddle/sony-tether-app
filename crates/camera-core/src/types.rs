use std::sync::Arc;

use serde::{Deserialize, Serialize};

/// The body's own identifier, as the camera reports it. For the A7 IV this is
/// `ILCE-7M4`. The capability matrix is keyed on this, never on marketing names.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct CameraId(String);

impl CameraId {
    pub fn new(id: impl Into<String>) -> Self {
        Self(id.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Display for CameraId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// How we are talking to the camera.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Transport {
    Usb,
    Network,
}

impl Transport {
    /// For the status line. The distinction is not cosmetic: a network transfer is several
    /// times slower than a cable, and the label is how somebody knows which one they are
    /// waiting on.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Usb => "USB",
            Self::Network => "Wi-Fi",
        }
    }
}

impl std::fmt::Display for Transport {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// What a connected body told us about itself, and what this session can do with it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CameraInfo {
    pub id: CameraId,
    pub model: String,
    pub firmware: Option<String>,
    pub transport: Transport,
    /// Whether the session was opened in a mode that can read the card. Sony has
    /// separate modes for remote control and for media access, and while one mode
    /// does both, a camera that refuses it still shoots fine. When this is false the
    /// app says so rather than offering downloads that cannot work.
    pub supports_transfer: bool,
}

/// Shutter button position. A real camera distinguishes these, and so does the
/// SDK: half press locks focus and exposure, full press releases the shutter.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ButtonState {
    Released,
    HalfPress,
    FullPress,
}

/// One live-view frame, still compressed exactly as the SDK delivered it.
///
/// Decoding is the UI's job and happens off the UI thread. The frame is behind
/// an `Arc` because the same frame is read by the renderer while the next one
/// arrives from the camera.
#[derive(Debug)]
pub struct LiveViewFrame {
    pub width: u32,
    pub height: u32,
    pub jpeg: Vec<u8>,
}

pub type FrameRef = Arc<LiveViewFrame>;

/// A capture that exists on the camera's card and can be downloaded.
///
/// `handle` is opaque to the app. It is whatever the backend needs to find the
/// image again later; see the backend for how it is built.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CapturedImage {
    pub handle: u64,
    pub filename_hint: String,
    pub size_bytes: u64,
    /// When the camera says the photograph was taken, as `20261203134512`, or empty if it
    /// did not say.
    ///
    /// Comparing two of these as strings compares them in time order. That is what lets the
    /// app tell a new photograph from one that was already on the card, without relying on
    /// having listed the card at the right moment.
    pub captured: String,
}

/// Everything a backend reports back to the app.
///
/// All variants are plain data on purpose: if the SDK has to move into its own
/// process, this enum becomes a wire format and nothing else changes.
#[derive(Debug)]
pub enum BackendEvent {
    Connected(CameraInfo),
    Disconnected,
    Frame(FrameRef),
    /// The camera says its card changed: something new to fetch. `added` is how
    /// many items appeared, when the camera bothers to say.
    ContentsChanged {
        slot: u32,
        added: u32,
    },
    /// A copy is under way. `percent` is what the camera reports, 0 to 100.
    DownloadProgress {
        filename: String,
        percent: u32,
    },
    /// A copy finished. The file is on disk, not necessarily complete-but-broken.
    DownloadFinished {
        filename: String,
    },
    /// The camera has a picture ready of the shot just taken, and how big it is.
    ///
    /// This is the camera's own rendering, available immediately — the reason a
    /// photograph can appear on screen without waiting for a 33 MP file to cross USB.
    PostView {
        filename: String,
        size: u64,
    },
    /// That picture, fetched. A JPEG, ready to show.
    PostViewImage(Vec<u8>),
    /// A camera setting changed: a dial turned, a menu opened.
    ///
    /// Its own event rather than a log line because the camera produces these several times
    /// a second, and the app is the only place that can decide how often to mention them.
    PropertyChanged,
    Log(String),
    Error(String),
}
