//! Spawning the helper, talking to it, and noticing when it dies.

use std::io::{self, BufReader};
use std::path::Path;
use std::process::{Child, ChildStdin, ChildStdout, Command as ProcessCommand, ExitStatus, Stdio};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use camera_ipc::{Command, Event, Kind, PROTOCOL_VERSION, read_frame, write_frame};

/// Something the helper said, or the news that it stopped.
#[derive(Debug)]
pub enum FromHelper {
    Event(Event),
    /// The helper's pipe closed or broke. It is gone, whatever the reason.
    Stopped(String),
}

/// Why a call to the helper failed.
#[derive(Debug, thiserror::Error)]
pub enum HelperError {
    #[error("the camera helper could not be started: {0}")]
    Spawn(#[source] io::Error),
    #[error("the camera helper could not be spoken to: {0}")]
    Io(#[from] io::Error),
    #[error("a message could not be encoded: {0}")]
    Encode(#[from] serde_json::Error),
    #[error("the camera helper stopped: {0}")]
    Stopped(String),
    #[error("the camera helper did not answer in time")]
    Timeout,
    #[error("the camera helper speaks protocol {found}, this build speaks {wanted}")]
    Protocol { found: u32, wanted: u32 },
}

/// A running camera helper, and the pipe to it.
///
/// The helper's death is never an error the caller has to catch: the reader thread turns the
/// closed pipe into [`FromHelper::Stopped`], so the caller finds out the same way it finds
/// out about anything else the helper says.
pub struct HelperProcess {
    child: Child,
    stdin: ChildStdin,
    from_helper: Option<Receiver<FromHelper>>,
    _reader: JoinHandle<()>,
}

impl HelperProcess {
    /// Spawn the helper. `program` is its binary; `args` are what to start it with.
    pub fn spawn(program: impl AsRef<Path>, args: &[&str]) -> Result<Self, HelperError> {
        Self::spawn_with_env(program, args, &[])
    }

    /// The same, with environment variables set on the child.
    ///
    /// The tests use it to point the helper at an SDK directory that cannot exist, so the
    /// "no SDK" path is deterministic whatever is installed on the machine.
    pub fn spawn_with_env(
        program: impl AsRef<Path>,
        args: &[&str],
        environment: &[(&str, &str)],
    ) -> Result<Self, HelperError> {
        let mut command = ProcessCommand::new(program.as_ref());
        command
            .args(args)
            .envs(environment.iter().copied())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            // The helper's stderr is the parent's, so a crash message is not swallowed.
            .stderr(Stdio::inherit());

        let mut child = command.spawn().map_err(HelperError::Spawn)?;

        let stdin = child.stdin.take().expect("stdin was piped");
        let stdout = child.stdout.take().expect("stdout was piped");

        let (sender, from_helper) = channel();
        let reader = std::thread::Builder::new()
            .name("helper-reader".to_owned())
            .spawn(move || read_events(stdout, sender))
            .map_err(HelperError::Spawn)?;

        Ok(Self {
            child,
            stdin,
            from_helper: Some(from_helper),
            _reader: reader,
        })
    }

    /// Send one command.
    pub fn send(&mut self, command: &Command) -> Result<(), HelperError> {
        let payload = command.to_payload()?;
        write_frame(&mut self.stdin, Kind::Command, &payload)?;
        Ok(())
    }

    /// Wait for the next thing the helper says, or for it to stop.
    pub fn recv_timeout(&self, timeout: Duration) -> Result<FromHelper, HelperError> {
        self.from_helper
            .as_ref()
            .ok_or(HelperError::Timeout)?
            .recv_timeout(timeout)
            .map_err(|_| HelperError::Timeout)
    }

    /// Hand the event stream to whoever will route it.
    ///
    /// After this, [`recv_timeout`](Self::recv_timeout) and [`ping`](Self::ping) have no
    /// stream to read and fail; the caller's router owns it instead.
    pub fn take_events(&mut self) -> Option<Receiver<FromHelper>> {
        self.from_helper.take()
    }

    /// The handshake: say hello, and wait for the helper to say it is ready.
    pub fn handshake(&mut self, timeout: Duration) -> Result<(), HelperError> {
        self.send(&Command::Hello {
            protocol: PROTOCOL_VERSION,
        })?;

        match self.recv_timeout(timeout)? {
            FromHelper::Event(Event::Ready { protocol, .. }) => {
                if protocol != PROTOCOL_VERSION {
                    return Err(HelperError::Protocol {
                        found: protocol,
                        wanted: PROTOCOL_VERSION,
                    });
                }
                Ok(())
            }
            FromHelper::Event(other) => Err(HelperError::Io(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("expected a ready message, got {other:?}"),
            ))),
            FromHelper::Stopped(reason) => Err(HelperError::Stopped(reason)),
        }
    }

    /// Ask for a pong.
    ///
    /// `false` means no answer in time, which is how a hung helper is found. The caller
    /// gives a slow-but-healthy call its own, longer budget, so this is for an idle helper.
    /// Events that are not the pong are ignored here; phase 2 gives them somewhere to go.
    pub fn ping(&mut self, request: u64, timeout: Duration) -> bool {
        if self.send(&Command::Ping { request }).is_err() {
            return false;
        }
        let Some(receiver) = self.from_helper.as_ref() else {
            return false;
        };

        let deadline = Instant::now() + timeout;
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return false;
            }
            match receiver.recv_timeout(remaining) {
                Ok(FromHelper::Event(Event::Pong { request: got })) if got == request => {
                    return true;
                }
                Ok(FromHelper::Stopped(_)) | Err(_) => return false,
                Ok(_) => continue,
            }
        }
    }

    /// Whether the child has exited, and how.
    pub fn try_wait(&mut self) -> io::Result<Option<ExitStatus>> {
        self.child.try_wait()
    }

    /// Kill the child. The reader notices and reports [`FromHelper::Stopped`].
    pub fn kill(&mut self) -> io::Result<()> {
        self.child.kill()
    }

    /// Wait for the child to exit.
    pub fn wait(&mut self) -> io::Result<ExitStatus> {
        self.child.wait()
    }
}

impl Drop for HelperProcess {
    fn drop(&mut self) {
        // Never leave an orphan: a helper left behind holds the camera until it is
        // replugged.
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Read frames until the helper stops. The pipe closing is the news, not an error.
fn read_events(stdout: ChildStdout, sender: Sender<FromHelper>) {
    let mut reader = BufReader::new(stdout);
    loop {
        let message = match read_frame(&mut reader) {
            Ok(Some((Kind::Event, payload))) => match Event::from_payload(&payload) {
                Ok(event) => FromHelper::Event(event),
                Err(err) => FromHelper::Stopped(format!("a frame would not parse: {err}")),
            },
            // A helper that sends commands is confused; ignore it rather than trust it.
            Ok(Some((Kind::Command, _))) => continue,
            Ok(None) => FromHelper::Stopped("the helper exited".to_owned()),
            Err(err) => FromHelper::Stopped(err.to_string()),
        };

        let stopped = matches!(message, FromHelper::Stopped(_));
        if sender.send(message).is_err() || stopped {
            return;
        }
    }
}
