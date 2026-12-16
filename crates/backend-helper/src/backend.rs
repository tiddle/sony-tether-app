//! A [`CameraBackend`] that lives on the other side of the helper's pipe.
//!
//! The app sees the same trait it saw in-process; underneath, each call is a command and
//! each reply comes back on the same pipe as the events. A helper that dies is reported as
//! [`BackendEvent::Disconnected`], which is the whole point of M3: the window survives.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use camera_core::{BackendEvent, ButtonState, CameraBackend, CapturedImage, Result, TetherError};
use camera_ipc::{Command, Event};

use crate::process::{FromHelper, HelperError, HelperProcess};

/// How long the helper gets to load and say hello.
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(15);
/// How long a command that expects an answer gets.
const REPLY_TIMEOUT: Duration = Duration::from_secs(20);

/// The SDK, in a child process, seen through [`CameraBackend`].
///
/// `program` is the helper binary; `environment` is passed to it, which is how a test can
/// point the SDK search at nothing.
pub struct HelperBackend {
    program: PathBuf,
    environment: Vec<(String, String)>,
    process: Mutex<Option<HelperProcess>>,
    /// Requests waiting for an answer, keyed by request id. Shared with the router.
    replies: Arc<Mutex<HashMap<u64, Sender<Event>>>>,
    next_request: AtomicU64,
    save_dir: Mutex<Option<PathBuf>>,
    credentials: Mutex<Option<(String, String)>>,
}

impl HelperBackend {
    pub fn new(program: impl Into<PathBuf>) -> Self {
        Self::with_env(program, &[])
    }

    pub fn with_env(program: impl Into<PathBuf>, environment: &[(&str, &str)]) -> Self {
        Self {
            program: program.into(),
            environment: environment
                .iter()
                .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
                .collect(),
            process: Mutex::new(None),
            replies: Arc::new(Mutex::new(HashMap::new())),
            next_request: AtomicU64::new(1),
            save_dir: Mutex::new(None),
            credentials: Mutex::new(None),
        }
    }

    /// Where captures go, remembered for the next connection.
    pub fn set_save_dir(&self, dir: &Path) {
        *lock(&self.save_dir) = Some(dir.to_path_buf());
    }

    /// Wireless credentials, remembered for the next connection.
    pub fn set_credentials(&self, user: &str, password: &str) {
        *lock(&self.credentials) = Some((user.to_owned(), password.to_owned()));
    }

    fn next_request(&self) -> u64 {
        self.next_request.fetch_add(1, Ordering::Relaxed)
    }

    fn send(&self, make: impl FnOnce(u64) -> Command) -> Result<()> {
        let request = self.next_request();
        let command = make(request);
        let mut process = lock(&self.process);
        process
            .as_mut()
            .ok_or(TetherError::NotConnected)?
            .send(&command)
            .map_err(to_tether_error)
    }

    /// Send a command and wait for the answer that carries its request id.
    fn request(&self, make: impl FnOnce(u64) -> Command) -> Result<Event> {
        let request = self.next_request();
        let (sender, receiver) = channel();
        lock(&self.replies).insert(request, sender);

        let command = make(request);
        {
            let mut process = lock(&self.process);
            process
                .as_mut()
                .ok_or(TetherError::NotConnected)?
                .send(&command)
                .map_err(to_tether_error)?;
        }

        receiver.recv_timeout(REPLY_TIMEOUT).map_err(|_| {
            // Nobody is coming; stop waiting on this id.
            lock(&self.replies).remove(&request);
            TetherError::Transport("the camera helper did not answer".to_owned())
        })
    }
}

impl CameraBackend for HelperBackend {
    fn name(&self) -> &'static str {
        "camera-helper"
    }

    fn connect(&mut self, events: Sender<BackendEvent>) -> Result<()> {
        let environment: Vec<(&str, &str)> = self
            .environment
            .iter()
            .map(|(name, value)| (name.as_str(), value.as_str()))
            .collect();

        let mut process = HelperProcess::spawn_with_env(&self.program, &[], &environment)
            .map_err(to_tether_error)?;
        process
            .handshake(HANDSHAKE_TIMEOUT)
            .map_err(to_tether_error)?;

        // The router owns the event stream from here; the process is kept for sending.
        let from_helper = process
            .take_events()
            .ok_or_else(|| TetherError::Transport("the helper gave no event stream".to_owned()))?;
        let replies = Arc::clone(&self.replies);
        std::thread::Builder::new()
            .name("helper-events".to_owned())
            .spawn(move || route(from_helper, events, replies))
            .map_err(|err| {
                TetherError::Transport(format!("cannot start the event router: {err}"))
            })?;

        *lock(&self.process) = Some(process);

        if let Some(dir) = lock(&self.save_dir).clone() {
            expect_ok(self.request(|request| Command::SetSaveInfo {
                request,
                dir: dir.display().to_string(),
            })?)?;
        }
        if let Some((user, password)) = lock(&self.credentials).clone() {
            expect_ok(self.request(|request| Command::SetCredentials {
                request,
                user,
                password,
            })?)?;
        }

        // Returns once the attempt starts; `Connected` or the error follows as an event.
        self.send(|request| Command::Connect { request })
    }

    fn disconnect(&mut self) -> Result<()> {
        if lock(&self.process).is_none() {
            return Ok(());
        }
        self.send(|request| Command::Disconnect { request })
    }

    fn shutter(&mut self, state: ButtonState) -> Result<()> {
        expect_ok(self.request(|request| Command::Shutter { request, state })?)
    }

    fn list_contents(&self) -> Result<Vec<CapturedImage>> {
        match self.request(|request| Command::ListContents { request })? {
            Event::Contents { items, .. } => Ok(items),
            Event::Failed { message, .. } => Err(TetherError::Camera(message)),
            other => Err(unexpected(other)),
        }
    }

    fn properties_json(&self) -> Result<String> {
        match self.request(|request| Command::Properties { request })? {
            Event::Properties { json, .. } => Ok(json),
            Event::Failed { message, .. } => Err(TetherError::Camera(message)),
            other => Err(unexpected(other)),
        }
    }
}

/// Send helper events to the app, and answers to whoever is waiting for them.
fn route(
    from_helper: Receiver<FromHelper>,
    app_events: Sender<BackendEvent>,
    replies: Arc<Mutex<HashMap<u64, Sender<Event>>>>,
) {
    for message in from_helper {
        match message {
            FromHelper::Stopped(reason) => {
                let _ = app_events.send(BackendEvent::Log(format!(
                    "the camera helper stopped: {reason}"
                )));
                let _ = app_events.send(BackendEvent::Disconnected);
                return;
            }
            FromHelper::Event(event) => {
                if let Some(request) = reply_request(&event) {
                    let waiting = lock(&replies).remove(&request);
                    if let Some(sender) = waiting {
                        let _ = sender.send(event);
                        continue;
                    }
                }
                for app_event in to_backend_events(event) {
                    let _ = app_events.send(app_event);
                }
            }
        }
    }
}

/// The request id an event answers, if it is a reply at all.
fn reply_request(event: &Event) -> Option<u64> {
    match event {
        Event::Pong { request }
        | Event::Ok { request }
        | Event::Failed { request, .. }
        | Event::Contents { request, .. }
        | Event::Properties { request, .. }
        | Event::PullStarted { request }
        | Event::PostViewImage { request, .. } => Some(*request),
        Event::Ready { .. }
        | Event::Connected(_)
        | Event::Disconnected { .. }
        | Event::ContentsChanged { .. }
        | Event::DownloadProgress { .. }
        | Event::DownloadFinished { .. }
        | Event::PostView { .. }
        | Event::PropertyChanged
        | Event::Log(_)
        | Event::Error(_) => None,
    }
}

/// An unsolicited helper event, as the app understands it.
fn to_backend_events(event: Event) -> Vec<BackendEvent> {
    match event {
        Event::Connected(info) => vec![BackendEvent::Connected(info)],
        Event::Disconnected { reason } => {
            vec![BackendEvent::Log(reason), BackendEvent::Disconnected]
        }
        Event::ContentsChanged { slot, added } => {
            vec![BackendEvent::ContentsChanged { slot, added }]
        }
        Event::DownloadProgress { filename, percent } => {
            vec![BackendEvent::DownloadProgress { filename, percent }]
        }
        Event::DownloadFinished { filename } => vec![BackendEvent::DownloadFinished { filename }],
        Event::PostView { filename, size } => vec![BackendEvent::PostView { filename, size }],
        Event::PostViewImage { bytes, .. } => vec![BackendEvent::PostViewImage(bytes)],
        Event::PropertyChanged => vec![BackendEvent::PropertyChanged],
        Event::Log(line) => vec![BackendEvent::Log(line)],
        Event::Error(message) => vec![
            BackendEvent::Log(format!("error: {message}")),
            BackendEvent::Error(message),
        ],
        // Replies were routed above; a stray one is not an app event.
        Event::Ready { .. }
        | Event::Pong { .. }
        | Event::Ok { .. }
        | Event::Failed { .. }
        | Event::Contents { .. }
        | Event::Properties { .. }
        | Event::PullStarted { .. } => Vec::new(),
    }
}

fn expect_ok(event: Event) -> Result<()> {
    match event {
        Event::Ok { .. } => Ok(()),
        Event::Failed { message, .. } => Err(TetherError::Camera(message)),
        other => Err(unexpected(other)),
    }
}

fn unexpected(event: Event) -> TetherError {
    TetherError::Transport(format!(
        "unexpected answer from the camera helper: {event:?}"
    ))
}

fn to_tether_error(err: HelperError) -> TetherError {
    TetherError::Transport(err.to_string())
}

/// A mutex that a panic elsewhere should not disable.
fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}
