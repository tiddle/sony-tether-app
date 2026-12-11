//! Where the app thinks the connection stands, and when it moves.
//!
//! Extracted from `ui.rs` (part of #9). The transitions are plain state, so they can be
//! tested without a window: connecting records when the attempt began, a failure clears
//! that clock, a disconnect forgets the camera, and only `Live` counts as connected.

use std::time::Instant;

use camera_core::CameraInfo;

/// Where the app thinks the connection stands.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) enum Status {
    #[default]
    Disconnected,
    Connecting,
    /// Connecting is over, the camera has not let go yet. Its own state rather than a lie
    /// in either direction: the teardown runs on a thread and takes seconds.
    Disconnecting,
    Live,
    Failed(String),
}

/// The connection state and what the camera said about itself.
#[derive(Default)]
pub(crate) struct Connection {
    status: Status,
    info: Option<CameraInfo>,
    since: Option<Instant>,
}

impl Connection {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    pub(crate) fn status(&self) -> &Status {
        &self.status
    }

    pub(crate) fn info(&self) -> Option<&CameraInfo> {
        self.info.as_ref()
    }

    pub(crate) fn is_connected(&self) -> bool {
        matches!(self.status, Status::Live)
    }

    /// A connection attempt has started. The clock is kept so the window can say how long.
    pub(crate) fn connecting(&mut self, now: Instant) {
        self.status = Status::Connecting;
        self.since = Some(now);
    }

    /// The camera is ready.
    pub(crate) fn connected(&mut self, info: CameraInfo) {
        self.status = Status::Live;
        self.info = Some(info);
        self.since = None;
    }

    /// The camera has gone, or the app let go of it.
    pub(crate) fn disconnected(&mut self) {
        self.status = Status::Disconnected;
        self.info = None;
        self.since = None;
    }

    /// The teardown is running. The window keeps working while it does.
    pub(crate) fn disconnecting(&mut self) {
        self.status = Status::Disconnecting;
    }

    /// The attempt failed. The message is what the window shows.
    pub(crate) fn failed(&mut self, message: String) {
        self.status = Status::Failed(message);
        self.since = None;
    }

    /// Seconds the current attempt has been going, while connecting.
    pub(crate) fn waited_secs(&self, now: Instant) -> Option<u64> {
        match self.status {
            Status::Connecting => self.since.map(|since| now.duration_since(since).as_secs()),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use camera_core::{CameraId, Transport};
    use std::time::Duration;

    fn info() -> CameraInfo {
        CameraInfo {
            id: CameraId::new("ILCE-7M4"),
            model: "ILCE-7M4".to_owned(),
            firmware: None,
            transport: Transport::Usb,
            supports_transfer: true,
        }
    }

    #[test]
    fn only_a_live_session_counts_as_connected() {
        let mut connection = Connection::new();
        assert!(!connection.is_connected());

        connection.connecting(Instant::now());
        assert!(!connection.is_connected(), "connecting is not connected");

        connection.connected(info());
        assert!(connection.is_connected());

        connection.disconnecting();
        assert!(!connection.is_connected(), "teardown is not a session");

        connection.disconnected();
        assert!(!connection.is_connected());
    }

    #[test]
    fn the_clock_only_runs_while_connecting() {
        let mut connection = Connection::new();
        let now = Instant::now();
        assert_eq!(connection.waited_secs(now), None);

        connection.connecting(now);
        assert_eq!(
            connection.waited_secs(now + Duration::from_secs(2)),
            Some(2)
        );

        connection.connected(info());
        assert_eq!(connection.waited_secs(now), None);
    }

    #[test]
    fn a_failed_attempt_keeps_the_message_and_drops_the_clock() {
        let mut connection = Connection::new();
        let now = Instant::now();
        connection.connecting(now);
        connection.failed("camera said no".to_owned());

        assert_eq!(
            connection.status(),
            &Status::Failed("camera said no".to_owned())
        );
        assert_eq!(connection.waited_secs(now), None);
    }

    #[test]
    fn a_disconnect_forgets_the_camera() {
        let mut connection = Connection::new();
        connection.connecting(Instant::now());
        connection.connected(info());
        assert!(connection.info().is_some());

        connection.disconnected();
        assert!(connection.info().is_none());
        assert_eq!(connection.status(), &Status::Disconnected);
    }
}
