//! A fake camera helper, for the supervisor's tests.
//!
//! It speaks the protocol with no SDK behind it, so spawning, the handshake, ping/pong and
//! crash survival can be tested in CI, where Sony's library is not present. The real helper
//! replaces it in phase 1 of M3; see `docs/m3-isolation.md`.
//!
//! The one argument is a mode, used to make it misbehave:
//!
//! - nothing: a well-behaved helper.
//! - `die-on-connect`: aborts when asked to connect, like a crash inside the SDK.
//! - `ignore-ping`: never answers a ping, like a helper stuck in a call.

use std::io::{self, BufReader, Write};

use camera_core::{CameraId, CameraInfo, Transport};
use camera_ipc::{Command, Event, Kind, PROTOCOL_VERSION, read_frame, write_frame};

fn main() {
    let mode = std::env::args().nth(1).unwrap_or_default();

    let stdin = io::stdin();
    let mut reader = BufReader::new(stdin.lock());
    let stdout = io::stdout();
    let mut out = stdout.lock();

    loop {
        let frame = match read_frame(&mut reader) {
            Ok(Some(frame)) => frame,
            // The parent closed the pipe. Leave.
            Ok(None) => return,
            Err(_) => std::process::exit(1),
        };

        let (kind, payload) = frame;
        if kind != Kind::Command {
            continue;
        }
        let Ok(command) = Command::from_payload(&payload) else {
            continue;
        };

        match command {
            Command::Hello { protocol } => {
                if protocol != PROTOCOL_VERSION {
                    // A version this build does not speak: close rather than guess.
                    return;
                }
                send(
                    &mut out,
                    &Event::Ready {
                        protocol: PROTOCOL_VERSION,
                        shim_abi: 9,
                        version: "fake".to_owned(),
                    },
                );
            }
            Command::Ping { request } => {
                if mode == "ignore-ping" {
                    continue;
                }
                send(&mut out, &Event::Pong { request });
            }
            Command::Connect { request } => {
                if mode == "die-on-connect" {
                    // An abrupt death, the way a crash inside Sony's code would look.
                    std::process::abort();
                }
                send(&mut out, &Event::Log("connecting (fake)".to_owned()));
                send(&mut out, &Event::Connected(fake_camera()));
                send(&mut out, &Event::Ok { request });
            }
            Command::Disconnect { request } => {
                send(
                    &mut out,
                    &Event::Disconnected {
                        reason: "asked".to_owned(),
                    },
                );
                send(&mut out, &Event::Ok { request });
            }
            Command::Shutdown => return,
            other => {
                // Say so rather than leaving the caller waiting.
                send(
                    &mut out,
                    &Event::Failed {
                        request: request_of(&other),
                        message: "the fake helper does not do that".to_owned(),
                        code: 0,
                    },
                );
            }
        }
    }
}

fn send(out: &mut impl Write, event: &Event) {
    if let Ok(payload) = event.to_payload() {
        let _ = write_frame(out, Kind::Event, &payload);
    }
}

fn fake_camera() -> CameraInfo {
    CameraInfo {
        id: CameraId::new("ILCE-7M4"),
        model: "ILCE-7M4 (fake)".to_owned(),
        firmware: Some("6.02".to_owned()),
        transport: Transport::Usb,
        supports_transfer: true,
    }
}

/// The request id a command carries, so a refusal can be matched to it.
fn request_of(command: &Command) -> u64 {
    match command {
        Command::SetSaveInfo { request, .. }
        | Command::SetCredentials { request, .. }
        | Command::Shutter { request, .. }
        | Command::ListContents { request }
        | Command::PullPreview { request, .. }
        | Command::PullContent { request, .. }
        | Command::FetchPostView { request, .. }
        | Command::SetPostView { request, .. }
        | Command::Properties { request } => *request,
        Command::Hello { .. }
        | Command::Connect { .. }
        | Command::Disconnect { .. }
        | Command::Ping { .. }
        | Command::Shutdown => 0,
    }
}
