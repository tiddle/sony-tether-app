//! The Sony Camera Remote SDK backend.
//!
//! Sony's SDK is C++ and licensed in a way that keeps its files out of this
//! repository. So the shape is:
//!
//! ```text
//! camera-core  ←  this crate  ←  ffi.rs  ←  tether_sdk_shim.{dll,so}  ←  Cr_Core
//! ```
//!
//! `loader` finds a directory at runtime, `ffi` loads the shim from it, and the
//! `CameraBackend` implementation below turns shim calls and callbacks into the
//! events the app already understands.
//!
//! Three rules hold this together:
//!
//! 1. No Sony header, library or sample is ever committed. See `docs/sdk-layout.md`.
//! 2. `ffi.rs` is the only module with `unsafe`. This file has none.
//! 3. Every SDK call is serialised. The shim holds one mutex over the SDK, so
//!    the live-view thread and the UI thread cannot overlap inside Sony's code.

pub mod diagnose;
pub mod ffi;
pub mod loader;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use camera_core::{
    BackendEvent, ButtonState, CameraBackend, CameraInfo, CapturedImage, FrameRef, LiveViewFrame,
    Result, TetherError,
};

/// Live-view pacing. Thirty frames a second is smooth and leaves the machine
/// alone; the camera cannot usefully go faster over USB anyway.
const FRAME_INTERVAL: Duration = Duration::from_millis(33);

/// How long the SDK may spend looking for cameras.
const ENUM_TIMEOUT_SEC: i32 = 3;

/// The control modes to try, best first.
///
/// `RemoteTransfer` does remote control and file transfer at once, which is what a
/// tethering app wants. Not every body accepts it, and a camera that refuses it is
/// still perfectly able to shoot, so a refusal falls back to plain remote control
/// rather than failing the connection. Sony's own sample connects in `Remote`, which
/// is why "their sample works" never proved this mode does.
/// The control modes to try, best first, with how long to wait for each.
///
/// `RemoteTransfer` does remote control and file transfer at once, which is what a
/// tethering app wants, and it is worth waiting for: the camera prepares a contents
/// list before it reports ready, and on a card with photographs on it that is not
/// instant. The fallback gets less rope, because by then we want a working session
/// rather than the ideal one.
const CONNECT_MODES: [(i32, &str, bool, i32); 2] = [
    (ffi::mode::REMOTE_TRANSFER, "RemoteTransfer", true, 25),
    (ffi::mode::REMOTE, "Remote", false, 10),
];

/// Which mode to try, in what order.
///
/// `TETHER_CONNECTION_MODE` overrides it, so the choice can be tried on the camera
/// without waiting for a build: `remote` for the mode Sony's own sample uses, which is
/// reported to connect quickly, or `remote_transfer` for the one that can also fetch
/// files. Anything else, or nothing, means try both.
fn connect_modes() -> Vec<(i32, &'static str, bool, i32)> {
    let mut modes = chosen_modes();

    /*
     * How long to wait for the camera to report itself ready. The default is generous
     * because a camera that is waking up can take a while, but a test loop that spends
     * 25 seconds per attempt is its own problem: `TETHER_CONNECT_TIMEOUT=5` makes it
     * short enough to try things.
     */
    if let Some(seconds) = std::env::var("TETHER_CONNECT_TIMEOUT")
        .ok()
        .and_then(|value| value.trim().parse::<i32>().ok())
        .filter(|seconds| *seconds > 0)
    {
        for mode in modes.iter_mut() {
            mode.3 = seconds;
        }
    }

    modes
}

/// The modes to try, before any timeout is applied.
fn chosen_modes() -> Vec<(i32, &'static str, bool, i32)> {
    match std::env::var("TETHER_CONNECTION_MODE")
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase()
        .as_str()
    {
        "remote" => vec![(ffi::mode::REMOTE, "Remote", false, 25)],
        "remote_transfer" | "remotetransfer" => {
            vec![(ffi::mode::REMOTE_TRANSFER, "RemoteTransfer", true, 25)]
        }
        "contents_transfer" | "contentstransfer" => {
            vec![(ffi::mode::CONTENTS_TRANSFER, "ContentsTransfer", true, 25)]
        }
        _ => CONNECT_MODES.to_vec(),
    }
}

/// A live-view buffer larger than this is a shim or camera fault, not a preview.
/// Refusing it beats allocating until the machine swaps.
const MAX_FRAME_BYTES: usize = 32 * 1024 * 1024;

/// Where photographs should be saved, remembered from before the connection.
///
/// Sony's samples call `SetSaveInfo` immediately after connecting and *before* anything
/// else. The app only learns its session folder when it is built, so it tells the backend
/// early and the connection uses it at the right moment.
static SAVE_DIR: Mutex<Option<std::path::PathBuf>> = Mutex::new(None);

/// Wireless credentials, remembered from before the connection.
///
/// Wi-Fi Access Point mode has SSH access authentication on by default, and the camera
/// will not finish a connection without it.
static CREDENTIALS: Mutex<Option<(String, String)>> = Mutex::new(None);

/// Remember the wireless credentials. Safe to call at any time.
pub fn remember_credentials(user_id: &str, password: &str) {
    if let Ok(mut slot) = CREDENTIALS.lock() {
        *slot = Some((user_id.to_owned(), password.to_owned()));
    }
}

/// Remember where photographs should go. Safe to call at any time.
pub fn remember_download_dir(dir: &std::path::Path) {
    if let Ok(mut slot) = SAVE_DIR.lock() {
        *slot = Some(dir.to_path_buf());
    }
}

/// Where shim events are delivered. One session per process, because Sony's
/// `Init` and `Release` are process-global.
static EVENTS: Mutex<Option<Sender<BackendEvent>>> = Mutex::new(None);

/// The live-view thread's stop switch, if one is running.
///
/// The handle is deliberately dropped rather than kept: joining a thread that is
/// blocked inside a closed-source call would freeze the window, and a leaked thread
/// that is about to exit is the smaller problem. It checks [`SESSION_ALIVE`] as well,
/// so it stops on its own when the session ends.
static LIVE_VIEW_STOP: Mutex<Option<Arc<AtomicBool>>> = Mutex::new(None);

/// Whether the session is still usable.
///
/// Cleared the moment the SDK says the camera has gone, and checked before every call
/// into it. A camera that has just been unplugged is the worst possible moment to poke
/// the SDK: it is closed source, so the only defence against a crash inside it is not
/// to call it. Learned the hard way — the live-view thread used to keep polling sixty
/// times a second after an unplug, and the application died with it.
static SESSION_ALIVE: AtomicBool = AtomicBool::new(false);

/// Is the session still worth talking to?
fn session_alive() -> bool {
    SESSION_ALIVE.load(Ordering::Relaxed)
}

/// End the session, from whichever thread noticed.
fn end_session() {
    SESSION_ALIVE.store(false, Ordering::Relaxed);
}

/// Can we see an SDK directory right now? Used by the UI to explain itself.
pub fn sdk_status() -> std::result::Result<loader::SdkLocation, loader::SdkLoadError> {
    loader::SdkLocation::discover()
}

/// Which release this is.
///
/// The artifact tag, set by the release workflow, so a build can be identified by
/// looking at it rather than by guessing from a commit hash. Falls back to the crate
/// version when built by hand.
pub fn version() -> &'static str {
    option_env!("TETHER_BUILD_TAG").unwrap_or(env!("CARGO_PKG_VERSION"))
}

/// Ask the camera to offer its own preview of each shot, or stop asking.
///
/// Turning it off matters: a camera that prepares a full-size image for every shot is doing
/// work nobody asked for, and on this body that is exactly what it offers.
pub fn set_post_view(enable: bool) -> Result<()> {
    let shim = ffi::loaded().ok_or(TetherError::NotConnected)?;
    shim.enable_post_view(enable)
}

/// Start a copy of the small version of a photograph, from a thread that is not the app's.
///
/// Free functions rather than methods, like [`fetch_post_view`], because starting a transfer
/// calls into the SDK and can block for up to a second while it retries a busy camera — which
/// is not something to do on the thread that draws the window.
pub fn pull_preview(image: &CapturedImage, dest: &std::path::Path) -> Result<()> {
    let shim = ffi::loaded().ok_or(TetherError::NotConnected)?;
    if !session_alive() {
        return Err(TetherError::NotConnected);
    }
    let dir = dest
        .parent()
        .ok_or_else(|| TetherError::Config(format!("{} has no folder", dest.display())))?;
    let name = dest
        .file_name()
        .map(|name| name.to_string_lossy().to_string())
        .ok_or_else(|| TetherError::Config(format!("{} has no file name", dest.display())))?;

    let (slot, content_id, file_id) = ffi::unpack_content(image.handle);
    let entry = ffi::ContentEntry {
        captured: image.captured.clone(),
        slot,
        content_id,
        file_id,
        name: name.clone(),
        size: image.size_bytes,
    };

    // 2 is the screennail: screen-sized, not a postage stamp.
    shim.pull_preview(&entry, 2, dir, &name)
}

/// Start a copy of the file itself, from a thread that is not the app's.
pub fn pull_content(image: &CapturedImage, dest: &std::path::Path) -> Result<()> {
    let shim = ffi::loaded().ok_or(TetherError::NotConnected)?;
    if !session_alive() {
        return Err(TetherError::NotConnected);
    }
    let dir = dest
        .parent()
        .ok_or_else(|| TetherError::Config(format!("{} has no folder", dest.display())))?;
    let name = dest
        .file_name()
        .map(|name| name.to_string_lossy().to_string())
        .ok_or_else(|| TetherError::Config(format!("{} has no file name", dest.display())))?;

    let (slot, content_id, file_id) = ffi::unpack_content(image.handle);
    let entry = ffi::ContentEntry {
        captured: image.captured.clone(),
        slot,
        content_id,
        file_id,
        name: name.clone(),
        size: image.size_bytes,
    };

    shim.pull_content(&entry, dir, &name)
}

/// The SDK error code behind the last failure, or 0.
///
/// For the app to act on a specific code without matching on the text of a message, which is
/// how that goes wrong later.
pub fn last_sdk_error() -> i32 {
    match ffi::loaded() {
        Some(shim) => shim.last_sdk_error(),
        None => 0,
    }
}

/// Let go of the camera, for good.
///
/// Calling this is not politeness: the SDK claims the USB device, and a process that
/// exits without releasing it leaves the camera unusable to everything else until the
/// machine is restarted. Closing the window is the normal way to stop the app, so the
/// window closing has to be the thing that releases it.
pub fn shutdown() {
    end_session();
    stop_live_view();

    if let Some(shim) = ffi::loaded() {
        let _ = shim.disconnect();
        shim.release();
    }

    if let Ok(mut slot) = EVENTS.lock() {
        *slot = None;
    }
}

/// Run the live-view sequence once, from nothing to a reported picture, and describe
/// every value it produced.
///
/// This connects, sets the save folder, and asks for a live-view frame with a buffer of
/// its own choosing rather than the size the camera reports. It exists because the
/// sequence now matches Sony's sample call for call and still returns nothing, and the
/// next question needs evidence rather than another theory.
pub fn live_view_probe_report(offer_bytes: usize) -> Result<String> {
    /*
     * Everything here talks to hardware and can block, and the first run of this command
     * hung: `GetLiveViewImage` is the call most likely to wait when the camera has
     * nothing to send. A test that hangs tells nobody anything, so the work runs on a
     * thread with a deadline, and a hang is reported as a result.
     */
    let (sender, receiver) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = sender.send(probe_live_view_once(offer_bytes));
    });

    match receiver.recv_timeout(std::time::Duration::from_secs(PROBE_BUDGET_SECS)) {
        Ok(report) => report,
        Err(_) => Ok(format!(
            "{{\"timed_out\": true, \"after_seconds\": {PROBE_BUDGET_SECS},              \"note\": \"the camera accepted the connection and then stopped answering;              the frame request is the usual place to wait\"}}"
        )),
    }
}

/// How long the live-view test is allowed to take before it is reported as stuck.
const PROBE_BUDGET_SECS: u64 = 25;

/// The probe itself, on its own thread so it can be abandoned.
fn probe_live_view_once(offer_bytes: usize) -> Result<String> {
    let location =
        loader::SdkLocation::discover().map_err(|err| TetherError::Setup(err.to_string()))?;
    let shim = ffi::load(location.dir())?;
    shim.init()?;

    let cameras = shim.cameras(ENUM_TIMEOUT_SEC)?;
    let camera = cameras
        .first()
        .ok_or_else(|| TetherError::Setup("no camera found".to_owned()))?;

    shim.connect(camera.index, ffi::mode::REMOTE_TRANSFER, 20)?;
    SESSION_ALIVE.store(true, Ordering::Relaxed);

    // Sony's samples set this before reading anything, so the probe does too. Falls back
    // to the working directory when the app has not said.
    /*
     * Credentials too. This path connects to whatever camera answers, and over Wi-Fi that
     * means Access Point mode, which refuses the handshake without them — a diagnostic
     * that cannot connect is worse than no diagnostic.
     */
    let credentials = CREDENTIALS
        .lock()
        .ok()
        .and_then(|slot| slot.clone())
        .or_else(|| {
            camera_core::AppConfig::load(&camera_core::AppConfig::discover_path())
                .ok()
                .filter(|config| !config.wireless_user.is_empty())
                .map(|config| (config.wireless_user, config.wireless_password))
        });
    if let Some((user, password)) = credentials {
        let _ = shim.set_credentials(&user, &password);
    }

    let save_dir = SAVE_DIR
        .lock()
        .ok()
        .and_then(|slot| slot.clone())
        .or_else(|| std::env::current_dir().ok());
    if let Some(dir) = save_dir {
        let _ = shim.set_save_info(&dir);
    }

    let report = shim.live_view_probe(offer_bytes);

    let _ = shim.disconnect();
    shim.release();
    end_session();

    report
}

/// Tell the camera where to save photographs.
///
/// Called by the app once it knows its session folder, which the backend does not. Sony's
/// samples do this immediately after connecting, and it is the one step of their sequence
/// this app was missing.
pub fn set_save_info(dir: &std::path::Path) -> Result<()> {
    if !session_alive() {
        return Err(TetherError::NotConnected);
    }
    ffi::loaded()
        .ok_or(TetherError::NotConnected)?
        .set_save_info(dir)
}

/// Fetch the picture of the shot just taken.
///
/// A free function rather than a method, because the app calls it from a short-lived
/// thread: it is an SDK call, and SDK calls can block. The shim is process-wide, so
/// nothing needs the backend object to reach it.
pub fn fetch_post_view(size_hint: u64) -> Result<Vec<u8>> {
    if !session_alive() {
        return Err(TetherError::NotConnected);
    }
    ffi::loaded()
        .ok_or(TetherError::NotConnected)?
        .post_view(size_hint)
}

/// The shim file this build expects, for messages and tests.
pub fn shim_file_name() -> &'static str {
    ffi::shim_file_name()
}

/// The Sony backend. One instance owns at most one camera session.
pub struct SdkBackend {
    events: Option<Sender<BackendEvent>>,
}

impl Default for SdkBackend {
    fn default() -> Self {
        Self::new()
    }
}

impl SdkBackend {
    pub fn new() -> Self {
        Self { events: None }
    }

    fn emit(&self, event: BackendEvent) {
        if let Some(sender) = &self.events {
            let _ = sender.send(event);
        }
    }

    /// The shim, unless the session is over.
    ///
    /// Every call into the SDK goes through here. See [`SESSION_ALIVE`].
    fn live_shim() -> Result<&'static ffi::Shim> {
        if !session_alive() {
            return Err(TetherError::NotConnected);
        }
        ffi::loaded().ok_or(TetherError::NotConnected)
    }
}

/// Start polling live view on its own thread, and return once it is running.
///
/// **Shelved.** Not called by `connect` any more; kept because the work is worth keeping
/// and because a future attempt should not have to write it again.
#[allow(dead_code)]
///
///
/// The first `live_view_info` call happens here, on the caller's thread, so a camera
/// that is not ready yet can be retried; the polling afterwards never touches the
/// caller.
fn spawn_live_view(
    shim: &'static ffi::Shim,
    info: &CameraInfo,
    events: Sender<BackendEvent>,
) -> Result<()> {
    /*
     * Ask for the geometry, but do not give up if the camera is not ready to answer.
     *
     * This used to fail the whole attempt, which meant a camera that became ready a
     * moment later never produced a picture at all: the thread that would have polled
     * it was never started. The thread now sorts the size out for itself, so live view
     * recovers on its own.
     */
    let first = shim.live_view_info().ok().filter(|(_, _, size)| *size > 0);

    let stop = Arc::new(AtomicBool::new(false));
    if let Ok(mut slot) = LIVE_VIEW_STOP.lock() {
        *slot = Some(Arc::clone(&stop));
    }

    let flag = Arc::clone(&stop);
    let label = info.model.clone();

    thread::Builder::new()
        .name("live-view".to_owned())
        .spawn(move || {
            let (mut width, mut height) = first
                .map(|(width, height, _)| (width, height))
                .unwrap_or((0, 0));
            let mut buffer = vec![0u8; first.map(|(_, _, size)| size as usize).unwrap_or(0)];

            let mut last_frame = u32::MAX;
            let mut failures = 0u32;
            let mut said_why = false;

            while !flag.load(Ordering::Relaxed) && session_alive() {
                if buffer.is_empty() || width == 0 {
                    match shim.live_view_info() {
                        Ok((w, h, size)) if size > 0 && size as usize <= MAX_FRAME_BYTES => {
                            width = w;
                            height = h;
                            buffer = vec![0u8; size as usize];
                            failures = 0;
                        }
                        Ok((_, _, size)) => {
                            /*
                             * The camera answered, and said it has no picture ready. That
                             * is not an error, and calling `live_view` with a zero-length
                             * buffer to prove it produced "bad live-view buffer" sixty
                             * times a minute — a message about our own mistake dressed
                             * up as a camera fault.
                             */
                            if !said_why {
                                said_why = true;
                                let _ = events.send(BackendEvent::Log(format!(
                                    "the camera has no live-view picture ready (a {size} byte \
                                     buffer), and says live view is {}; still asking",
                                    shim.live_view_status()
                                )));
                            }
                            thread::sleep(Duration::from_millis(500));
                            continue;
                        }
                        Err(err) => {
                            if !said_why {
                                said_why = true;
                                let _ = events.send(BackendEvent::Log(format!(
                                    "live view is not available yet: {err}"
                                )));
                            }
                            thread::sleep(Duration::from_millis(500));
                            continue;
                        }
                    }
                }

                match shim.live_view(&mut buffer) {
                    Ok((0, _)) => {}
                    Ok((_size, frame_no)) if frame_no == last_frame => {}
                    Ok((size, frame_no)) => {
                        last_frame = frame_no;
                        failures = 0;
                        let pixels = buffer[..size].to_vec();
                        let frame: FrameRef = Arc::new(LiveViewFrame {
                            width: width as u32,
                            height: height as u32,
                            jpeg: pixels,
                        });
                        let _ = events.send(BackendEvent::Frame(frame));
                    }
                    Err(err) => {
                        failures += 1;
                        if failures == 1 || failures % 60 == 0 {
                            let _ = events
                                .send(BackendEvent::Log(format!("live view for {label}: {err}")));
                        }
                        thread::sleep(Duration::from_millis(200));
                    }
                }
                thread::sleep(FRAME_INTERVAL);
            }
        })
        .map_err(|err| TetherError::Camera(format!("cannot start the live-view thread: {err}")))?;

    Ok(())
}

/// Ask the live-view thread to stop. Never waits for it.
fn stop_live_view() {
    if let Ok(mut slot) = LIVE_VIEW_STOP.lock() {
        if let Some(stop) = slot.take() {
            stop.store(true, Ordering::Relaxed);
        }
    }
}

impl CameraBackend for SdkBackend {
    fn name(&self) -> &'static str {
        "sony-camera-remote-sdk"
    }

    fn connect(&mut self, events: Sender<BackendEvent>) -> Result<()> {
        if session_alive() {
            return Ok(());
        }
        self.events = Some(events.clone());
        ffi::install_event_sink(forward_event);
        if let Ok(mut slot) = EVENTS.lock() {
            *slot = Some(events.clone());
        }

        /*
         * Everything below talks to hardware and can block. The SDK hung for more than
         * fifteen seconds on one machine, and doing this on the UI thread froze the
         * window, which looks exactly like a crash — which is what it used to do.
         *
         * So the connection is made on its own thread, and the outcome arrives as an
         * event: `Connected`, or `Error`. The caller is told only that it started.
         */
        thread::Builder::new()
            .name("connect".to_owned())
            .spawn(move || {
                if let Err(err) = connect_blocking(&events) {
                    end_session();
                    let _ = events.send(BackendEvent::Error(err.to_string()));
                }
            })
            .map_err(|err| {
                TetherError::Camera(format!("cannot start the connect thread: {err}"))
            })?;

        Ok(())
    }

    fn disconnect(&mut self) -> Result<()> {
        // Stop talking to the camera first, then dismantle the session. Each step is
        // logged, because a crash in here has to have a location.
        self.emit(BackendEvent::Log(
            "disconnecting: stopping the poll thread".to_owned(),
        ));
        end_session();
        stop_live_view();

        /*
         * The teardown happens on its own thread, and the window stays live while it runs.
         *
         * unknown to the UI thread until now: Disconnect and ReleaseDevice block for
         * seconds over Wi-Fi while the network side winds down, and they were being
         * called straight from the button handler — so the window stopped repainting
         * until the camera had finished letting go. It looked like a hang, and it was
         * one, on the thread that draws.
         *
         * BackendEvent::Disconnected is sent when it is really over, so the status line
         * says "disconnecting" until then rather than claiming success.
         */
        if let Some(shim) = ffi::loaded() {
            self.emit(BackendEvent::Log(
                "disconnecting: closing the session".to_owned(),
            ));

            std::thread::spawn(move || {
                let _ = shim.disconnect();
                notify_host(BackendEvent::Log(
                    "disconnecting: releasing the SDK".to_owned(),
                ));
                shim.release();

                notify_host(BackendEvent::Disconnected);
            });
        } else {
            self.emit(BackendEvent::Disconnected);
        }

        Ok(())
    }

    fn shutter(&mut self, state: ButtonState) -> Result<()> {
        let shim = Self::live_shim()?;

        match state {
            // Half press locks focus and exposure, exactly like the button.
            ButtonState::HalfPress => shim.focus_lock(true),
            ButtonState::Released => shim.focus_lock(false),
            ButtonState::FullPress => shim.shutter(),
        }
    }

    fn list_contents(&self) -> Result<Vec<CapturedImage>> {
        let shim = Self::live_shim()?;

        let captures = shim
            .contents()?
            .into_iter()
            .map(|entry| CapturedImage {
                captured: entry.captured.clone(),
                handle: ffi::pack_content(&entry),
                filename_hint: entry.file_name(),
                size_bytes: entry.size,
            })
            .collect();

        Ok(captures)
    }

    fn download_preview(&mut self, image: &CapturedImage, dest: &std::path::Path) -> Result<()> {
        let shim = Self::live_shim()?;

        let (slot, content_id, file_id) = ffi::unpack_content(image.handle);
        let dir = dest
            .parent()
            .ok_or_else(|| TetherError::Config(format!("{} has no folder", dest.display())))?;
        let name = dest
            .file_name()
            .map(|name| name.to_string_lossy().to_string())
            .ok_or_else(|| TetherError::Config(format!("{} has no file name", dest.display())))?;

        let entry = ffi::ContentEntry {
            captured: image.captured.clone(),
            slot,
            content_id,
            file_id,
            name: name.clone(),
            size: image.size_bytes,
        };

        // 2 is the screennail: screen-sized, not a postage stamp.
        shim.pull_preview(&entry, 2, dir, &name)
    }

    fn download(&mut self, image: &CapturedImage, dest: &std::path::Path) -> Result<()> {
        let shim = Self::live_shim()?;

        let (slot, content_id, file_id) = ffi::unpack_content(image.handle);
        let dir = dest
            .parent()
            .ok_or_else(|| TetherError::Config(format!("{} has no folder", dest.display())))?;
        let name = dest
            .file_name()
            .map(|name| name.to_string_lossy().to_string())
            .ok_or_else(|| TetherError::Config(format!("{} has no file name", dest.display())))?;

        let entry = ffi::ContentEntry {
            captured: image.captured.clone(),
            slot,
            content_id,
            file_id,
            name: name.clone(),
            size: image.size_bytes,
        };

        self.emit(BackendEvent::Log(format!(
            "fetching {} ({:.1} MB)",
            name,
            image.size_bytes as f64 / 1_048_576.0
        )));

        shim.pull_content(&entry, dir, &name)
    }

    fn properties_json(&self) -> Result<String> {
        let shim = Self::live_shim()?;
        shim.properties_json()
    }
}

/// The connection itself, on its own thread.
///
/// Everything here can block, so the outcome reaches the app as events rather than as
/// a return value: `Connected` on success, `Error` on failure, and `Log` lines in
/// between so the window can say what it is doing while it does it.
fn connect_blocking(events: &Sender<BackendEvent>) -> Result<()> {
    let say = |line: String| {
        let _ = events.send(BackendEvent::Log(line));
    };

    let location =
        loader::SdkLocation::discover().map_err(|err| TetherError::Setup(err.to_string()))?;
    let shim = ffi::load(location.dir())?;

    // Handed over before connecting: a wireless camera wants them during the handshake,
    // and there is no second chance once it has refused.
    let mut wireless_intended = false;
    if let Ok(slot) = CREDENTIALS.lock() {
        if let Some((user, password)) = slot.as_ref() {
            wireless_intended = !user.is_empty() || !password.is_empty();
            /*
             * Say what was sent, never the password itself, and say it even when there is
             * nothing to send.
             *
             * An empty settings file and a mistyped password produce the same message from
             * the camera, and only one of the two is worth retyping. Saying which it is
             * costs a line and saves a support round trip. This is the check that would
             * have named 0x8216 before anybody had to decode it.
             */
            say(format!(
                "wireless credentials: user name {}, password {}",
                if user.is_empty() {
                    "empty".to_owned()
                } else {
                    format!("\"{user}\" ({} characters)", user.chars().count())
                },
                if password.is_empty() {
                    "empty".to_owned()
                } else {
                    format!("{} characters", password.chars().count())
                }
            ));

            if user.is_empty() || password.is_empty() {
                say(
                    "  Wi-Fi Access Point mode has SSH access authentication on by default \
                     and will refuse this connection. Wi-Fi Direct mode needs no \
                     credentials. Fill both in from the camera's Network > Network Option \
                     > Access Authen. Settings."
                        .to_owned(),
                );
            }

            match shim.set_credentials(user, password) {
                Ok(()) => {}
                Err(err) => say(format!("could not pass the credentials: {err}")),
            }
        }
    }

    say("opening the camera support".to_owned());
    shim.init()?;

    /*
     * Look more than once.
     *
     * Sony's sample asks once for three seconds and gives up, which is right for a cable.
     * A camera on a network answers when it answers: a single three-second window is a
     * coin flip, and losing it produced "No camera found" with nothing to go on.
     */
    let mut cameras = Vec::new();
    for attempt in 1..=ENUM_ATTEMPTS {
        say(format!(
            "looking for cameras, attempt {attempt} of {ENUM_ATTEMPTS}, \
             {ENUM_TIMEOUT_SEC} seconds each"
        ));
        cameras = shim.cameras(ENUM_TIMEOUT_SEC)?;

        if !cameras.is_empty() {
            break;
        }

        /*
         * The SDK's own reason, which used to be thrown away.
         *
         * "An empty list" and "the transport adaptor would not start" both arrived as "No
         * camera found", and they have nothing to do with each other. The reason was
         * sitting in the shim's last_error the whole time, unread: exactly the mistake
         * docs/verification.md warns about.
         */
        let reason = shim.last_error_text();
        if reason.is_empty() {
            say(format!("nothing answered on attempt {attempt}"));
        } else {
            say(format!("nothing answered on attempt {attempt}: {reason}"));
        }
    }

    let Some(camera) = cameras.first() else {
        shim.release();
        return Err(TetherError::Setup(no_camera_advice(wireless_intended)));
    };

    say(format!(
        "found {} ({}) on {}",
        camera.model, camera.name, camera.connection
    ));

    /*
     * Try the modes in turn. The first that works wins, and we remember which, because
     * it decides whether the card can be read. Sony's own sample connects in `Remote`;
     * `RemoteTransfer` is the one that can also fetch files.
     */
    let mut connected = None;
    let mut refusals = Vec::new();
    for (mode, label, transfers, timeout_seconds) in connect_modes() {
        say(format!(
            "connecting in {label} mode, allowing {timeout_seconds} seconds"
        ));
        let attempt = std::time::Instant::now();
        match shim.connect(camera.index, mode, timeout_seconds) {
            Ok(()) => {
                say(format!(
                    "{label} ready after {:.1}s",
                    attempt.elapsed().as_secs_f32()
                ));
                SESSION_ALIVE.store(true, Ordering::Relaxed);
                connected = Some((label, transfers));
                break;
            }
            Err(err) => {
                say(format!("{label} mode refused: {err}"));
                refusals.push(format!("{label}: {err}"));

                /*
                 * A refusal from the camera itself ends the loop.
                 *
                 * Retrying in another connection mode cannot fix a rejected password, and
                 * it does real harm: the first attempt took 25 seconds, the second
                 * produced `CrError_Generic_InvalidHandle` from a transport that had just
                 * been released, and the window was left with a hex code and no
                 * explanation. One attempt, one clear reason.
                 */
                if let TetherError::CameraRefused { code } = err {
                    let (summary, advice) = describe_sdk_error(code);
                    say(advice.to_owned());
                    shim.release();
                    return Err(TetherError::Setup(format!(
                        "{summary}.\n\nThe log says what to check."
                    )));
                }
            }
        }
    }

    let Some((label, transfers)) = connected else {
        shim.release();
        return Err(TetherError::Setup(format!(
            "The camera was found but refused every connection mode.\n\n{}\n\n\
             Close any other tethering program and try again; if it keeps happening, \
             the error above names what the camera objected to.",
            refusals.join("\n")
        )));
    };

    say(format!("connected in {label} mode"));
    if !transfers {
        say("this mode cannot read the card, so photographs will not be fetched".to_owned());
    }

    let mut info = shim.connected_camera()?;
    info.supports_transfer = transfers;
    let _ = events.send(BackendEvent::Connected(info.clone()));

    /*
     * Live view is only ready a moment after connecting, so try a few times rather
     * than failing the connection over a slow camera. This is on the connect thread,
     * which is why the waits are allowed to be sleeps.
     */
    /*
     * Tell the camera where to save, before anything reads from it.
     *
     * Sony's samples do this between connecting and the first live-view call. We used to
     * do it later, from the app, once it had processed the Connected event — which is
     * after live view has already started.
     */
    let save_dir = SAVE_DIR.lock().ok().and_then(|slot| slot.clone());
    match save_dir {
        Some(dir) => match shim.set_save_info(&dir) {
            Ok(()) => say(format!("told the camera to save to {}", dir.display())),
            Err(err) => {
                say(format!("could not set the save folder: {err}"));
            }
        },
        None => say("no download folder was set before connecting".to_owned()),
    }

    /*
     * Ask for the camera's own preview of each shot.
     *
     * This is the one preview route that does not depend on the camera being willing: with
     * post-view transfer on, the camera calls back with its rendering of the photograph as
     * soon as the shutter closes. The other route — asking for compressed data — is refused
     * with `GetContentsDataDisable` every time this body is busy, which is exactly when
     * somebody is shooting quickly.
     *
     * Sony's RemoteTransfer sample sets both of these after connecting, and failure is not
     * fatal: without it the previews fall back to the route that works less often.
     */
    match shim.enable_post_view(true) {
        Ok(()) => say("the camera will offer its own preview of each shot".to_owned()),
        Err(err) => say(format!(
            "could not ask for the camera's own previews: {err}. \\
             Previews will be asked for the other way, which this body refuses more often."
        )),
    }

    /*
     * Live view is shelved.
     *
     * Sony's per-model table says this body supports it in both modes, their own sample
     * streams happily on this camera, and our call sequence now matches theirs call for
     * call — and the camera still reports a zero-byte buffer. Five releases and four
     * theories later, that is a rabbit hole, and the plan says two attempts and then
     * move on. See PLAN.md.
     *
     * The implementation is kept, not deleted: `spawn_live_view` is still here, and the
     * two experiments that would settle it are written down. Nothing polls the camera
     * while it is shelved, because a poll that never succeeds only costs time and fills
     * the log.
     */
    let _ = &info;
    say("live view is shelved in this build; see PLAN.md".to_owned());

    Ok(())
}

/// Turn a shim event into something the app understands.
///
/// Called from SDK-owned threads. It must not block and must not panic: the
/// channel send is the only fallible thing here, and its error is dropped.
/// Send an event to the app from anywhere, including a thread the session does not own.
///
/// The teardown thread needs this: it outlives the call that started it, so it cannot
/// borrow the backend that owns the session.
fn notify_host(event: BackendEvent) {
    if let Some(sender) = EVENTS.lock().ok().and_then(|slot| slot.clone()) {
        let _ = sender.send(event);
    }
}

/// Does this error mean the session is over, or only that one operation failed?
///
/// `OnError` carries two quite different things and we were treating them as one: "the
/// camera has gone" and "that card listing did not parse". A parse failure ended the session
/// — so a perfectly good connection was declared dead, every later call was refused, and the
/// app looked as though it had hung. The camera was still there the whole time.
fn error_ends_the_session(code: i32) -> bool {
    match code as u32 {
        /*
         * The contents and remote-transfer families are about the card and about one
         * operation: a listing that would not parse, a transfer the camera was not ready
         * for, a file that could not be written. None of them say the camera has gone.
         */
        0x8100..=0x81FF | 0x8C00..=0x8CFF | 0x8D00..=0x8DFF | 0x9100..=0x91FF | 0x9200..=0x92FF => {
            false
        }

        /*
         * Everything else is taken at its word: the connection, memory, initialisation, the
         * transport adaptor, the device, and our own misuse of the API. If one of those is
         * wrong, the session is not worth continuing with, and stopping is what keeps a
         * crash inside code we cannot see from becoming our problem.
         */
        _ => true,
    }
}

/// How many times to look for a camera, and how long each look lasts.
///
/// Network discovery is lossy: a camera answers a probe only if it happens to be listening
/// at that moment, and the network can drop the answer. Sony's own samples ask once, for
/// three seconds, and give up — which is fine on a cable and a coin flip over Wi-Fi. So we
/// ask a few times and say what happened on each attempt.
const ENUM_ATTEMPTS: u32 = 3;

/// What to suggest when no camera answered.
///
/// Two different situations, and they were being given the same paragraph: a cable that is
/// not plugged in, and a network that is not reachable. The wireless list leads with the
/// firewall because that is the first thing Sony's own troubleshooting list names, and
/// because a new folder means Windows needs a new permission — which is exactly the trap a
/// zip-per-release walks into.
pub fn no_camera_advice(wireless: bool) -> String {
    if wireless {
        "No camera found over Wi-Fi.\n\
         1. Windows firewall, first, because it is the usual answer. Windows allows a \
         program by its full path, so a new folder is a new program and needs allowing \
         again. If a prompt appeared behind the window, or was dismissed, this is it.\n\
         2. Is this computer on the same network as the camera? In Wi-Fi Direct mode the \
         camera is the access point and you must join its network.\n\
         3. On the camera: Network > Cnct./Remote Sht. > Remote Shoot Function > Remote \
         Shooting = On.\n\
         4. Network > Wi-Fi > Display Wi-Fi Info. must show an IP address. No address \
         means the camera is not on any network, and nothing else matters.\n\
         5. Sony's order after that: airplane mode off, VPN off, within 5 m, and 5 GHz if \
         the camera offers it.\n\
         6. If the camera has been through a failed wireless attempt, switch it off and on: \
         a wedged Wi-Fi module stops answering discovery and looks exactly like this.\n\
         See docs/wireless.md."
            .to_owned()
    } else {
        "No camera found.\n\
         1. Is any other tethering program running? Sony's sample, Imaging Edge, Capture \
         One, Lightroom: only one program can control a camera at a time, and the others \
         hold on to it until they close.\n\
         2. Is the USB cable connected, and is it a data cable?\n\
         3. On the camera: Setup > USB > USB Connection Mode > Remote Shooting.\n\
         4. If the camera has been through a crash, switch it off and on: a wedged driver \
         hangs exactly like this.\n\
         If you meant to connect over Wi-Fi, fill in the credentials in the side panel: \
         with neither set, the app looks for a cable and nothing else.\n\
         See docs/windows-setup.md."
            .to_owned()
    }
}

/// What Sony calls an error code, and what to do about it.
///
/// A bare hex number in the window is a puzzle rather than a message. The names come from
/// `CrError.h`; the advice comes from the times each code has been seen on a real camera,
/// which is a short list and worth writing down each time it grows.
///
/// Returns a short phrase for the status line and a longer explanation for the log, in that
/// order, because the status line is one line and the log is not.
fn describe_sdk_error(code: i32) -> (&'static str, &'static str) {
    match code as u32 {
        0x8201 => (
            "the camera refused the connection",
            "Connect failed outright. Check the cable or the network, and that no other \
             program is holding the camera.",
        ),
        0x8207..=0x8209 => (
            "the camera stopped answering",
            "The connection timed out or was lost: the cable, the battery, or the camera \
             going to sleep. Reconnect and try again.",
        ),
        0x820A | 0x820B => (
            "the camera was busy",
            "Something else already holds the camera, or it had not finished letting go of \
             the last session. Wait a few seconds, then connect again.",
        ),
        0x8210 => (
            "another program is already using the camera",
            "The camera allows one connection at a time. Close other camera software, or \
             unplug and replug the cable, then try again.",
        ),
        0x8211 => (
            "this camera cannot read its card in this mode",
            "Shooting still works, but photographs cannot be fetched. Sony's per-model API \
             table says which modes support transfer; see docs/m1-binding.md.",
        ),
        0x8212 => (
            "the camera does not offer SSH",
            "Wireless credentials were sent to a camera that does not use them. Wi-Fi Direct \
             needs no credentials, so clear them if that is the mode in use.",
        ),
        0x8213 => (
            "the camera rejected the credentials as malformed",
            "The user name or password is empty, or holds a character the camera will not \
             take. Retype it; the camera's own menu does not accept every keyboard.",
        ),
        0x8214 => (
            "could not reach the camera over the network",
            "The camera answered discovery but its SSH service did not. Check that Remote \
             Shooting is on, that the IP address is current, and that no firewall is \
             blocking the connection — Windows firewall first, per Sony's own list.",
        ),
        0x8215 | 0x8216 => (
            "the camera rejected the wireless user name or password",
            "The credentials do not match the camera. Check them against the camera's \
             Network > Network Option > Access Authen. Settings, and set the same values in \
             the app's Wireless panel — they are stored as wireless_user and \
             wireless_password in the settings file, whose path is printed in the log at \
             startup. A settings file created by --config-dir starts with neither. Wi-Fi \
             Direct mode needs no credentials at all.",
        ),
        0x8217 => (
            "the camera could not set up the wireless connection",
            "Port forwarding failed on the camera side. Turn Remote Shooting off and on \
             again, then reconnect.",
        ),
        0x8218 => (
            "could not read the camera's fingerprint",
            "Wireless Access Point mode needs a fingerprint for its SSH handshake and the \
             camera did not provide one. Check that SSH support is reported, and see \
             docs/wireless.md.",
        ),
        0x8219 => (
            "this camera cannot transfer files in this mode",
            "The connection works but the card cannot be read. Shooting still works.",
        ),
        0x8D03 => (
            "the camera is not ready to send files yet",
            "CrError_RemoteTransfer_GetContentsDataDisable: the camera is still busy with \
             the last operation. The app waits and retries this one; seeing it means the \
             wait was needed.",
        ),
        0x8D04 => (
            "the camera refused the transfer in its current state",
            "CrError_RemoteTransfer_StatusError: usually the camera is still writing the \
             photograph it just took, or a menu on the camera is open. Retried.",
        ),
        0x8D05 => (
            "the camera is still building its file list",
            "CrError_RemoteTransfer_GetContentsInfoListProcessing: asking again shortly is \
             the right answer, and the app does.",
        ),
        0x8D06 | 0x8D07 => (
            "the camera's file list could not be read",
            "CrError_RemoteTransfer_ContentsInfoParseFailed: the camera sent a list the SDK \
             could not parse. The connection is fine and photographs can still be taken — \
             this affects listing the card, not shooting. Report it with the log, since it \
             may be the camera and the SDK disagreeing about a folder.",
        ),
        0x8402 => (
            "a camera command was called before the camera was ready",
            "This is a fault in the app, not in the camera: a call was made before \
             OnConnected arrived. Please report it with log.txt.",
        ),
        0x8703 => (
            "the camera driver would not start",
            "CrError_Adaptor_Create: Sony's USB driver is not installed, or the camera is in \
             the wrong mode. See docs/windows-setup.md.",
        ),
        _ => (
            "the camera reported an error",
            "No meaning is recorded for this code yet. The log and Run diagnostics have the \
             details worth reporting.",
        ),
    }
}

fn forward_event(event: i32, code: i32, detail: String) {
    let mapped = match event {
        ffi::event::CONNECTED => BackendEvent::Log("camera reports connected".to_owned()),
        ffi::event::DISCONNECTED => {
            /*
             * The camera has gone. Everything from here is teardown: stop the live-view
             * thread, refuse further calls, and tell the app, so it asks for the camera
             * to be plugged back in rather than carrying on as though nothing happened.
             */
            end_session();
            if let Some(sender) = EVENTS.lock().ok().and_then(|slot| slot.clone()) {
                let _ = sender.send(BackendEvent::Log(format!(
                    "the camera disconnected (code 0x{code:08X}): unplugged, asleep, or out of power"
                )));
                let _ = sender.send(BackendEvent::Disconnected);
            }
            return;
        }
        ffi::event::PROPERTY_CHANGED => BackendEvent::PropertyChanged,
        /*
         * A contents-transfer notification, not news of a new photograph. In the mode this
         * app connects in, a new photograph is reported as a changed contents list — a slot
         * and a count — and this one belongs to the ContentsTransfer family, which reports
         * the progress of a file being pulled.
         */
        ffi::event::CONTENTS_TRANSFER => BackendEvent::Log(format!("content transfer: {detail}")),
        ffi::event::POST_VIEW => {
            // "file name|size", as the shim formats it.
            let (filename, size) = detail
                .rsplit_once('|')
                .map(|(name, size)| (name.to_owned(), size.parse::<u64>().unwrap_or(0)))
                .unwrap_or((detail, 0));
            BackendEvent::PostView { filename, size }
        }
        ffi::event::OPERATION_COMPLETE => {
            BackendEvent::Log(format!("operation 0x{code:08X} finished"))
        }
        ffi::event::CONTENTS_CHANGED => {
            // "slot:added", as the shim formats it.
            let (slot, added) = detail
                .split_once(':')
                .map(|(slot, added)| {
                    (
                        slot.parse::<u32>().unwrap_or(0),
                        added.parse::<u32>().unwrap_or(0),
                    )
                })
                .unwrap_or((0, 0));
            BackendEvent::ContentsChanged { slot, added }
        }
        ffi::event::TRANSFER_PROGRESS => BackendEvent::DownloadProgress {
            filename: detail,
            percent: code.max(0) as u32,
        },
        ffi::event::DOWNLOAD_COMPLETE => {
            // `code` is the camera's notify value. Zero is success; anything else is
            // worth saying out loud, because a failed transfer also finishes.
            if code != 0 {
                BackendEvent::Log(format!(
                    "the camera reported notify {code} for {detail}; the file may be incomplete"
                ));
            }
            BackendEvent::DownloadFinished { filename: detail }
        }
        ffi::event::WARNING => BackendEvent::Log(format!("camera warning 0x{code:08X}")),
        ffi::event::LOG => BackendEvent::Log(detail),
        ffi::event::ERROR => {
            let (summary, advice) = describe_sdk_error(code);

            if !error_ends_the_session(code) {
                /*
                 * The camera is still connected; one operation failed. Say so, keep the
                 * session, and carry on — the next shot should still arrive.
                 */
                notify_host(BackendEvent::Log(format!(
                    "camera error 0x{code:08X} ({summary}), keeping the connection. {advice}"
                )));
                notify_host(BackendEvent::Log(
                    "  this is about one operation, not the connection: the camera is \
                     still usable"
                        .to_owned(),
                ));
                return;
            }

            /*
             * A serious error, not a warning. The camera is in an unknown state, and
             * the SDK is least predictable from here, so the session ends rather than
             * risking a crash inside code we cannot see.
             */
            end_session();
            notify_host(BackendEvent::Log(format!(
                "camera error 0x{code:08X}: {summary}. {advice}"
            )));
            // The short form, because this becomes the status line and it is one line.
            BackendEvent::Error(format!("{summary} (0x{code:08X})"))
        }
        other => BackendEvent::Log(format!("unknown shim event {other}")),
    };

    if let Some(sender) = EVENTS.lock().ok().and_then(|slot| slot.clone()) {
        let _ = sender.send(mapped);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_shim_never_locks_around_a_callback() {
        /*
         * A deadlock, caught by reading the source instead of by waiting for it.
         *
         * Every entry point into the shim holds `g_mutex` while it calls the SDK, and some
         * of those calls hold it for seconds because they retry while the camera is busy.
         * The SDK delivers its notifications from inside those calls. While the callback
         * also took `g_mutex`, that was a lock inversion: the callback thread waited for a
         * lock held by the thread that was waiting for the SDK to return. The window
         * stopped repainting, Windows offered to close it, and it was reported as the app
         * crashing when a photograph was taken on the camera.
         *
         * The callback path must therefore stay lock-free. This test reads the C++ and says
         * so, because the next person to add a lock there will not have the deadlock in
         * mind, and nothing else in the build would notice.
         */
        let source = include_str!("../native/tether_shim.cpp");

        // The helper the callbacks go through, and the callback class's own emit.
        for (name, body) in [
            ("notify_app", between(source, "void notify_app(", "\n}")),
            (
                "ShimCallback::emit",
                between(source, "static void emit(", "\n    }"),
            ),
        ] {
            assert!(!body.is_empty(), "{name} not found in the shim");
            assert!(
                !body.contains("g_mutex") && !body.contains("lock_guard"),
                "{name} takes the shim lock. That is the deadlock described above:\n{body}"
            );
        }

        // And nothing may reach the callback pointers directly any more, bypassing the
        // helper: that is how the locking version crept back in the first time.
        assert!(
            !source.contains("g_state.notify") && !source.contains("g_state.user "),
            "the callback pointers are read directly again; go through notify_app"
        );
    }

    /// The text between `start` and `end`, for reading C++ from a test.
    fn between(source: &str, start: &str, end: &str) -> String {
        match source.find(start) {
            Some(at) => match source[at..].find(end) {
                Some(len) => source[at..at + len].to_owned(),
                None => String::new(),
            },
            None => String::new(),
        }
    }

    #[test]
    fn a_card_error_does_not_end_a_working_connection() {
        // The one that was reported: the SDK could not parse a file listing. The camera was
        // connected and working; ending the session there left the app looking hung.
        assert!(!error_ends_the_session(0x8D06));
        assert!(!error_ends_the_session(0x8D07));

        // The other card and transfer codes, which are about one operation.
        for code in [
            0x8100, 0x8C00, 0x8D00, 0x8D03, 0x8D04, 0x8D05, 0x9100, 0x9200,
        ] {
            assert!(
                !error_ends_the_session(code),
                "0x{code:08X} is about an operation, not the connection"
            );
        }

        // And the ones that really are the end: the connection, the transport adaptor, the
        // device, initialisation, memory, and our own misuse of the API.
        for code in [0x8200, 0x8207, 0x8300, 0x8402, 0x8500, 0x8703, 0x8800] {
            assert!(
                error_ends_the_session(code),
                "0x{code:08X} means the session is not worth continuing"
            );
        }
    }

    #[test]
    fn the_advice_matches_how_the_photographer_was_connecting() {
        // Wi-Fi: the firewall leads, because a new folder is a new program to Windows and
        // that is the trap a zip-per-release walks into. The cable is not mentioned, since
        // it is not the thing that failed.
        let wireless = no_camera_advice(true);
        assert!(wireless.contains("firewall"), "got: {wireless}");
        assert!(wireless.contains("same network"), "got: {wireless}");
        assert!(wireless.contains("Remote Shooting"), "got: {wireless}");
        assert!(
            !wireless.contains("data cable"),
            "cable advice has no business in a wireless failure"
        );

        // Cable: the cable, and the settings that matter for it.
        let wired = no_camera_advice(false);
        assert!(wired.contains("data cable"), "got: {wired}");
        assert!(wired.contains("USB Connection Mode"), "got: {wired}");

        // And a nudge, because "no camera found" on a cable often means somebody meant
        // Wi-Fi and never filled the credentials in.
        assert!(wired.contains("credentials"), "got: {wired}");
    }

    #[test]
    fn a_wireless_credential_failure_is_explained_rather_than_numbered() {
        // 0x8216, the code a real camera returned. The whole point is that somebody
        // reading the window learns what to do, not that the number is formatted tidily.
        let (summary, advice) = describe_sdk_error(0x8216);
        assert!(summary.contains("user name or password"), "got: {summary}");
        assert!(advice.contains("Access Authen"), "got: {advice}");
        assert!(advice.contains("Wi-Fi Direct"), "got: {advice}");

        // The sibling code, 0x8215, is the same problem seen from the other end.
        assert_eq!(describe_sdk_error(0x8215).0, summary);

        // Empty credentials are a different fault with different advice: retyping is the
        // fix, and saying "rejected" would send somebody to the wrong place.
        let (summary, _) = describe_sdk_error(0x8213);
        assert!(summary.contains("malformed"), "got: {summary}");
    }

    #[test]
    fn every_described_code_says_more_than_the_number() {
        // Codes seen on a real camera, plus one nobody has written down. None of them may
        // come back empty: a blank status line is worse than a hex number.
        for code in [
            0x8201, 0x8207, 0x8208, 0x820A, 0x820B, 0x8210, 0x8211, 0x8212, 0x8213, 0x8214, 0x8215,
            0x8216, 0x8217, 0x8218, 0x8219, 0x8402, 0x8703, 0x8D03, 0x8D04, 0x8D05, 0x8D06, 0x8D07,
            0x9999,
        ] {
            let (summary, advice) = describe_sdk_error(code);
            assert!(!summary.is_empty(), "code 0x{code:04X} has no summary");
            assert!(
                advice.len() > summary.len(),
                "code 0x{code:04X}: the log should say more than the status line"
            );
        }

        // An unknown code says so, and still points somewhere useful.
        let (_, advice) = describe_sdk_error(0x9999);
        assert!(advice.contains("No meaning is recorded"), "got: {advice}");
    }

    #[test]
    fn commands_without_a_session_are_refused() {
        // The shim is loaded when a session starts, so with none loaded every
        // camera command has nowhere to go. Only runs while no other test in this
        // binary has loaded a shim.
        if ffi::loaded().is_some() {
            return;
        }

        let mut backend = SdkBackend::new();
        assert!(matches!(
            backend.shutter(ButtonState::FullPress),
            Err(TetherError::NotConnected)
        ));
        assert!(matches!(
            backend.list_contents(),
            Err(TetherError::NotConnected)
        ));
        assert!(matches!(
            backend.download(
                &CapturedImage {
                    captured: String::new(),
                    handle: 1,
                    filename_hint: "x.ARW".into(),
                    size_bytes: 0
                },
                std::path::Path::new("x.ARW")
            ),
            Err(TetherError::NotConnected)
        ));
    }

    #[test]
    fn connecting_without_an_sdk_reports_where_it_looked() {
        // Only meaningful on a machine with no SDK directory, which is every build
        // machine and the Windows CI runner.
        if sdk_status().is_ok() {
            return;
        }

        let (sender, receiver) = std::sync::mpsc::channel();
        let mut backend = SdkBackend::new();
        backend
            .connect(sender)
            .expect("connect should only start an attempt, not fail the caller");

        // The outcome arrives as an event now, because the work is done elsewhere.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        loop {
            let remaining = deadline.saturating_duration_since(std::time::Instant::now());
            match receiver.recv_timeout(remaining) {
                Ok(BackendEvent::Error(message)) => {
                    assert!(
                        message.contains("Sony SDK") || message.contains("looked in"),
                        "the message should name the search paths, got: {message}"
                    );
                    break;
                }
                Ok(_) => continue,
                Err(_) => panic!("no outcome arrived within ten seconds"),
            }
        }
    }

    #[test]
    fn connecting_does_not_block_the_caller() {
        // The freeze this guards against: connecting used to run the whole SDK
        // conversation, including an eleven second retry loop, on whatever thread
        // called it — which is the UI thread, so the window stopped drawing and
        // looked like it had crashed.
        let (sender, _receiver) = std::sync::mpsc::channel();
        let mut backend = SdkBackend::new();

        let started = std::time::Instant::now();
        let _ = backend.connect(sender);
        let took = started.elapsed();

        assert!(
            took < std::time::Duration::from_millis(500),
            "connect took {took:?}, which means it is doing the work itself"
        );
    }

    #[test]
    fn listing_without_a_session_is_refused() {
        let backend = SdkBackend::new();
        // Nothing is connected, so there is no shim to ask. On a machine with a
        // loaded shim this would instead return whatever the camera reports.
        if ffi::loaded().is_none() {
            assert!(matches!(
                backend.list_contents(),
                Err(TetherError::NotConnected)
            ));
        }
    }

    #[test]
    fn the_modes_are_tried_best_first() {
        assert_eq!(CONNECT_MODES[0].0, ffi::mode::REMOTE_TRANSFER);
        assert!(CONNECT_MODES[0].2, "the first mode should allow transfers");
        assert!(
            !CONNECT_MODES[1].2,
            "the fallback cannot read the card, so it must not claim it can"
        );
        assert_eq!(
            CONNECT_MODES.len(),
            2,
            "two modes is a fallback, not a hunt"
        );
    }

    #[test]
    fn the_preferred_mode_gets_longer_than_the_fallback() {
        // RemoteTransfer prepares a contents list before reporting ready; the fallback
        // is there to give a working session, not to be waited on.
        assert!(
            CONNECT_MODES[0].3 > CONNECT_MODES[1].3,
            "the mode worth having should be given more time"
        );
        assert!(
            CONNECT_MODES.iter().all(|(_, _, _, seconds)| *seconds > 0),
            "a zero timeout would fail every connection"
        );
    }

    #[test]
    fn the_shim_name_matches_the_platform() {
        let name = shim_file_name();
        if cfg!(windows) {
            assert!(name.ends_with(".dll"));
        }
    }
}
