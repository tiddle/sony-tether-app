//! The camera helper: the process that owns Sony's SDK.
//!
//! M3 moves Sony's closed-source SDK out of the app so that a crash inside it cannot take
//! the window with it; see `docs/m3-isolation.md`. This is the helper side. It reads
//! commands on stdin, drives `backend-sdk`, and writes events on stdout.
//!
//! Phase 1: it speaks the whole protocol, but the app does not use it yet.
//!
//! Two rules keep it alive under load:
//!
//! - Calls that can block (a card listing, a transfer, a property dump) run on their own
//!   threads, so the command loop keeps answering `Ping` and `Disconnect`.
//! - Every frame goes through one writer lock, because events also arrive from SDK callback
//!   threads and several can fire at once.

use std::io::{self, BufReader};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex, MutexGuard};

use backend_sdk::SdkBackend;
use camera_core::{BackendEvent, CameraBackend};
use camera_ipc::{Command, Event, Kind, PROTOCOL_VERSION, read_frame, write_frame};

/// The one writer for frames: the command loop and the event pump both use it.
type Writer = Arc<Mutex<io::Stdout>>;

fn main() {
    let writer: Writer = Arc::new(Mutex::new(io::stdout()));

    let (events_tx, events_rx) = channel::<BackendEvent>();
    {
        let writer = Arc::clone(&writer);
        std::thread::Builder::new()
            .name("event-pump".to_owned())
            .spawn(move || pump_events(events_rx, writer))
            .expect("the event pump should start");
    }

    let backend = Arc::new(Mutex::new(SdkBackend::new()));

    let stdin = io::stdin();
    let mut reader = BufReader::new(stdin.lock());

    // A clean end means the app closed the pipe; a broken one means it is gone.
    while let Ok(Some(frame)) = read_frame(&mut reader) {
        let (kind, payload) = frame;
        if kind != Kind::Command {
            continue;
        }
        let Ok(command) = Command::from_payload(&payload) else {
            continue;
        };

        if !dispatch(command, &backend, &writer, &events_tx) {
            break;
        }
    }

    // Never leave the camera claimed by a process that is about to exit.
    backend_sdk::shutdown();
}

/// Handle one command. `false` means stop.
fn dispatch(
    command: Command,
    backend: &Arc<Mutex<SdkBackend>>,
    writer: &Writer,
    events: &Sender<BackendEvent>,
) -> bool {
    match command {
        Command::Hello { protocol } => {
            write_event(
                writer,
                &Event::Ready {
                    protocol: PROTOCOL_VERSION,
                    shim_abi: backend_sdk::ffi::ABI_VERSION as u32,
                    version: backend_sdk::version().to_owned(),
                },
            );
            // A client speaking another version is told ours and then closed, not guessed
            // at.
            protocol == PROTOCOL_VERSION
        }
        Command::Ping { request } => {
            write_event(writer, &Event::Pong { request });
            true
        }
        Command::SetSaveInfo { request, dir } => {
            backend_sdk::remember_download_dir(std::path::Path::new(&dir));
            write_event(writer, &ok_or_failed(request, Ok(())));
            true
        }
        Command::SetCredentials {
            request,
            user,
            password,
        } => {
            backend_sdk::remember_credentials(&user, &password);
            write_event(writer, &ok_or_failed(request, Ok(())));
            true
        }
        Command::Connect { request } => {
            // Returns as soon as the attempt starts; the outcome arrives as an event.
            let result = lock(backend).connect(events.clone());
            write_event(writer, &ok_or_failed(request, result));
            true
        }
        Command::Disconnect { request } => {
            let result = lock(backend).disconnect();
            write_event(writer, &ok_or_failed(request, result));
            true
        }
        Command::Shutter { request, state } => {
            let result = lock(backend).shutter(state);
            write_event(writer, &ok_or_failed(request, result));
            true
        }
        Command::ListContents { request } => {
            let backend = Arc::clone(backend);
            let writer = Arc::clone(writer);
            spawn(move || {
                let event = match lock(&backend).list_contents() {
                    Ok(items) => Event::Contents { request, items },
                    Err(err) => failed(request, err),
                };
                write_event(&writer, &event);
            });
            true
        }
        Command::Properties { request } => {
            let backend = Arc::clone(backend);
            let writer = Arc::clone(writer);
            spawn(move || {
                let event = match lock(&backend).properties_json() {
                    Ok(json) => Event::Properties { request, json },
                    Err(err) => failed(request, err),
                };
                write_event(&writer, &event);
            });
            true
        }
        Command::PullPreview {
            request,
            image,
            dest,
        } => {
            let writer = Arc::clone(writer);
            spawn(move || {
                let event = match backend_sdk::pull_preview(&image, std::path::Path::new(&dest)) {
                    Ok(()) => Event::PullStarted { request },
                    Err(err) => failed(request, err),
                };
                write_event(&writer, &event);
            });
            true
        }
        Command::PullContent {
            request,
            image,
            dest,
        } => {
            let writer = Arc::clone(writer);
            spawn(move || {
                let event = match backend_sdk::pull_content(&image, std::path::Path::new(&dest)) {
                    Ok(()) => Event::PullStarted { request },
                    Err(err) => failed(request, err),
                };
                write_event(&writer, &event);
            });
            true
        }
        Command::FetchPostView { request, size } => {
            let writer = Arc::clone(writer);
            spawn(move || {
                let event = match backend_sdk::fetch_post_view(size) {
                    Ok(bytes) => Event::PostViewImage { request, bytes },
                    Err(err) => failed(request, err),
                };
                write_event(&writer, &event);
            });
            true
        }
        Command::SetPostView { request, enable } => {
            let event = match backend_sdk::set_post_view(enable) {
                Ok(()) => Event::Ok { request },
                Err(err) => failed(request, err),
            };
            write_event(writer, &event);
            true
        }
        Command::Shutdown => false,
    }
}

/// The events the SDK produces, mapped onto the protocol and written out.
fn pump_events(events: Receiver<BackendEvent>, writer: Writer) {
    for event in events {
        let event = match event {
            BackendEvent::Connected(info) => Event::Connected(info),
            BackendEvent::Disconnected => Event::Disconnected {
                reason: "the camera is no longer connected".to_owned(),
            },
            // Live view is shelved, so a frame should not arrive. Drop it rather than add a
            // protocol message nothing reads.
            BackendEvent::Frame(_) => continue,
            BackendEvent::ContentsChanged { slot, added } => Event::ContentsChanged { slot, added },
            BackendEvent::DownloadProgress { filename, percent } => {
                Event::DownloadProgress { filename, percent }
            }
            BackendEvent::DownloadFinished { filename } => Event::DownloadFinished { filename },
            BackendEvent::PostView { filename, size } => Event::PostView { filename, size },
            // The app asks for this directly with `FetchPostView`, which carries the request
            // id; this path has none.
            BackendEvent::PostViewImage(bytes) => Event::PostViewImage { request: 0, bytes },
            BackendEvent::PropertyChanged => Event::PropertyChanged,
            BackendEvent::Log(line) => Event::Log(line),
            BackendEvent::Error(message) => Event::Error(message),
        };
        write_event(&writer, &event);
    }
}

fn write_event(writer: &Mutex<io::Stdout>, event: &Event) {
    let Ok(payload) = event.to_payload() else {
        return;
    };
    if let Ok(mut out) = writer.lock() {
        let _ = write_frame(&mut *out, Kind::Event, &payload);
    }
}

fn lock(backend: &Mutex<SdkBackend>) -> MutexGuard<'_, SdkBackend> {
    // A panic elsewhere should not make every later command fail; take the value back.
    backend
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn ok_or_failed(request: u64, result: camera_core::Result<()>) -> Event {
    match result {
        Ok(()) => Event::Ok { request },
        Err(err) => failed(request, err),
    }
}

fn failed(request: u64, err: camera_core::TetherError) -> Event {
    Event::Failed {
        request,
        message: err.to_string(),
        code: backend_sdk::last_sdk_error(),
    }
}

fn spawn(job: impl FnOnce() + Send + 'static) {
    let _ = std::thread::Builder::new()
        .name("helper-call".to_owned())
        .spawn(job);
}
