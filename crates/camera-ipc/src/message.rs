//! The messages inside the frames.
//!
//! The app sends [`Command`]s; the helper sends [`Event`]s. A command that expects an answer
//! carries a `request` id, which the reply repeats, so several can be in flight at once.
//!
//! The payload is JSON for now — a broken frame is readable by eye. See
//! `docs/m3-isolation.md`, decision 4.

use camera_core::{ButtonState, CameraInfo, CapturedImage};
use serde::{Deserialize, Serialize};

/// The protocol this build speaks. Bumped when a message changes shape.
pub const PROTOCOL_VERSION: u32 = 1;

/// The app asks the helper to do something.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Command {
    /// The first frame. The helper answers [`Event::Ready`] or closes.
    Hello { protocol: u32 },
    /// Where captures are written, before connecting.
    SetSaveInfo { request: u64, dir: String },
    /// Wireless credentials, before connecting.
    SetCredentials {
        request: u64,
        user: String,
        password: String,
    },
    /// Open a session. Streams `Log`, then `Connected` or `Failed`.
    Connect { request: u64 },
    /// Close the session.
    Disconnect { request: u64 },
    /// Move the shutter button.
    Shutter { request: u64, state: ButtonState },
    /// What is on the camera's cards.
    ListContents { request: u64 },
    /// Start a small copy of one capture.
    PullPreview {
        request: u64,
        image: CapturedImage,
        dest: String,
    },
    /// Start the file itself.
    PullContent {
        request: u64,
        image: CapturedImage,
        dest: String,
    },
    /// The camera's own preview of the shot just taken.
    FetchPostView { request: u64, size: u64 },
    /// Ask the camera for its own previews of each shot, or stop asking.
    SetPostView { request: u64, enable: bool },
    /// Every property the camera reports, as JSON.
    Properties { request: u64 },
    /// Liveness. The helper answers [`Event::Pong`].
    Ping { request: u64 },
    /// Stop, and let go of the camera.
    Shutdown,
}

/// The helper tells the app something.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Event {
    /// The answer to [`Command::Hello`].
    Ready {
        protocol: u32,
        shim_abi: u32,
        version: String,
    },
    /// The answer to [`Command::Ping`].
    Pong { request: u64 },
    /// A request finished and has nothing else to say.
    Ok { request: u64 },
    /// A request failed. `code` is the SDK error, or 0 when there is none.
    Failed {
        request: u64,
        message: String,
        code: i32,
    },
    /// The camera is ready.
    Connected(CameraInfo),
    /// The camera has gone, and why.
    Disconnected { reason: String },
    /// The answer to [`Command::ListContents`].
    Contents {
        request: u64,
        items: Vec<CapturedImage>,
    },
    /// The answer to [`Command::Properties`].
    Properties { request: u64, json: String },
    /// A copy has been asked for.
    PullStarted { request: u64 },
    /// The camera says its card changed: something new to fetch.
    ContentsChanged { slot: u32, added: u32 },
    /// A copy is under way.
    DownloadProgress { filename: String, percent: u32 },
    /// A copy finished.
    DownloadFinished { filename: String },
    /// The camera has a picture ready of the shot just taken.
    PostView { filename: String, size: u64 },
    /// That picture, fetched.
    PostViewImage { request: u64, bytes: Vec<u8> },
    /// A camera setting changed: a dial turned, a menu opened.
    PropertyChanged,
    /// Something to put in the log.
    Log(String),
    /// A serious error: the session is over.
    Error(String),
}

impl Command {
    /// The bytes for a [`crate::write_frame`] with [`crate::Kind::Command`].
    pub fn to_payload(&self) -> serde_json::Result<Vec<u8>> {
        serde_json::to_vec(self)
    }

    /// Read a command out of a frame's payload.
    pub fn from_payload(payload: &[u8]) -> serde_json::Result<Self> {
        serde_json::from_slice(payload)
    }
}

impl Event {
    /// The bytes for a [`crate::write_frame`] with [`crate::Kind::Event`].
    pub fn to_payload(&self) -> serde_json::Result<Vec<u8>> {
        serde_json::to_vec(self)
    }

    /// Read an event out of a frame's payload.
    pub fn from_payload(payload: &[u8]) -> serde_json::Result<Self> {
        serde_json::from_slice(payload)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use camera_core::{CameraId, Transport};

    fn info() -> CameraInfo {
        CameraInfo {
            id: CameraId::new("ILCE-7M4"),
            model: "ILCE-7M4".to_owned(),
            firmware: Some("6.02".to_owned()),
            transport: Transport::Usb,
            supports_transfer: true,
        }
    }

    fn image() -> CapturedImage {
        CapturedImage {
            handle: 42,
            filename_hint: "DSC07401.ARW".to_owned(),
            size_bytes: 33_554_432,
            captured: "20261203134512".to_owned(),
        }
    }

    fn command_round_trip(command: Command) -> Command {
        Command::from_payload(&command.to_payload().unwrap()).unwrap()
    }

    fn event_round_trip(event: Event) -> Event {
        Event::from_payload(&event.to_payload().unwrap()).unwrap()
    }

    #[test]
    fn the_wire_shape_is_what_it_says() {
        // Locked down on purpose: both sides and the tests read this, so a rename should be
        // a deliberate protocol change, not a surprise.
        assert_eq!(
            serde_json::to_string(&Command::Connect { request: 7 }).unwrap(),
            "{\"connect\":{\"request\":7}}"
        );
        assert_eq!(
            serde_json::to_string(&Command::Shutter {
                request: 1,
                state: ButtonState::FullPress
            })
            .unwrap(),
            "{\"shutter\":{\"request\":1,\"state\":\"FullPress\"}}"
        );
    }

    #[test]
    fn commands_survive_the_wire() {
        for command in [
            Command::Hello { protocol: 1 },
            Command::SetSaveInfo {
                request: 6,
                dir: "D:\\Photos".to_owned(),
            },
            Command::SetCredentials {
                request: 7,
                user: "sony".to_owned(),
                password: "secret".to_owned(),
            },
            Command::Connect { request: 7 },
            Command::Disconnect { request: 8 },
            Command::Shutter {
                request: 8,
                state: ButtonState::HalfPress,
            },
            Command::ListContents { request: 9 },
            Command::PullPreview {
                request: 10,
                image: image(),
                dest: "D:\\Photos\\DSC07401-small.jpg".to_owned(),
            },
            Command::PullContent {
                request: 11,
                image: image(),
                dest: "D:\\Photos\\DSC07401.ARW".to_owned(),
            },
            Command::FetchPostView {
                request: 12,
                size: 4096,
            },
            Command::SetPostView {
                request: 15,
                enable: false,
            },
            Command::Properties { request: 13 },
            Command::Ping { request: 14 },
            Command::Shutdown,
        ] {
            assert_eq!(command_round_trip(command.clone()), command);
        }
    }

    #[test]
    fn events_survive_the_wire() {
        for event in [
            Event::Ready {
                protocol: 1,
                shim_abi: 9,
                version: "0.2.0-beta.13".to_owned(),
            },
            Event::Pong { request: 1 },
            Event::Ok { request: 2 },
            Event::Failed {
                request: 3,
                message: "no camera".to_owned(),
                code: 0x8703,
            },
            Event::Connected(info()),
            Event::Disconnected {
                reason: "the helper stopped".to_owned(),
            },
            Event::Contents {
                request: 4,
                items: vec![image()],
            },
            Event::Properties {
                request: 5,
                json: "[]".to_owned(),
            },
            Event::PullStarted { request: 6 },
            Event::ContentsChanged { slot: 1, added: 2 },
            Event::DownloadProgress {
                filename: "DSC07401.ARW".to_owned(),
                percent: 40,
            },
            Event::DownloadFinished {
                filename: "DSC07401.ARW".to_owned(),
            },
            Event::PostView {
                filename: "DSC07401.JPG".to_owned(),
                size: 1_048_576,
            },
            Event::PostViewImage {
                request: 7,
                bytes: vec![0xFF, 0xD8, 0xFF, 0xD9],
            },
            Event::PropertyChanged,
            Event::Log("connected".to_owned()),
            Event::Error("no camera found".to_owned()),
        ] {
            assert_eq!(event_round_trip(event.clone()), event);
        }
    }
}
