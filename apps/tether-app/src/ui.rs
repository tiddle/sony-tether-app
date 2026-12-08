use std::collections::HashMap;
use std::collections::HashSet;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::Duration;

use backend_sdk::{SdkBackend, sdk_status};
use camera_core::{
    AppConfig, BackendEvent, ButtonState, CameraBackend, CameraCapabilities, CameraInfo,
    CapturedImage, FeatureSupport, Session,
};
use eframe::egui;

use crate::review::PhotoView;

/*
 * Shown once, before the app can be used. This is a condition of Sony's SDK
 * licence, not a courtesy: distributors must explain the warranty position and the
 * prohibited uses to end users and obtain their consent. See docs/licence.md.
 */
const NOTICES: &[(&str, &str)] = &[
    (
        "Your camera's warranty",
        "Controlling a camera from a computer puts it outside the manufacturer's warranty \
         that Sony specifies for it. If your camera is under warranty and that matters to \
         you, stop here and use the camera on its own.",
    ),
    (
        "Prohibited uses",
        "Do not use this app or the camera to design, develop, manufacture, customise, use, \
         install, inspect or store arms; to transport explosives or chemical or biological \
         weapons; or for military intelligence, surveillance or reconnaissance.",
    ),
    (
        "This app is not made by Sony",
        "It uses Sony's Camera Remote SDK under Sony's licence. Sony does not make, support \
         or warrant this app. Support comes from this project, not from Sony.",
    ),
];

/// How many lines the window keeps. Generous: a log is cheap, and the interesting part
/// is usually the part that has just scrolled past.
const LOG_LINES_KEPT: usize = 2000;

/// Shorten a long path for a label, keeping both ends.
///
/// The end identifies the folder and the start identifies the drive; the middle is what can
/// go. Plain truncation keeps the start and throws away the end — `C:\Users\windo\Downloads\
/// tether-app-0.2.0-window…` — which is precisely the part that tells one folder from another.
///
/// The full path goes in a hover tooltip wherever this is used, so nothing is hidden, only
/// moved.
fn elide(text: &str, max_chars: usize) -> String {
    let characters: Vec<char> = text.chars().collect();
    if characters.len() <= max_chars {
        return text.to_owned();
    }

    // One ellipsis character takes a place of its own.
    let room = max_chars.saturating_sub(1);

    // A little more of the end than the start, because the folder name is the part that
    // distinguishes two paths that share a prefix.
    let tail = (room * 3) / 5;
    let head = room - tail;

    let mut shortened: String = characters[..head].iter().collect();
    shortened.push('…');
    shortened.extend(&characters[characters.len() - tail..]);
    shortened
}

/// Where the camera's small copy of a photograph is saved.
///
/// In the capture folder, under a name that says what it is — this is the app's output when
/// the full-size file is not being fetched, so it belongs beside the photographs rather than
/// in a scratch folder.
fn small_copy_path(root: &std::path::Path, filename_hint: &str) -> PathBuf {
    let stem = std::path::Path::new(filename_hint)
        .file_stem()
        .map(|stem| stem.to_string_lossy().to_string())
        .unwrap_or_else(|| filename_hint.to_owned());
    camera_core::session::unique_path(root, &format!("{stem}-small.jpg"))
}

/// Should this photograph be fetched?
///
/// The rule the app is meant to follow: **what was taken after connecting**, and nothing
/// else. Kept as a free function because it is the rule that was wrong, and the only way to
/// be sure about a rule like this is to test it against the cases that broke it.
///
/// `newest` is the capture time of the newest photograph seen before this listing, as
/// `20261203134512`, or `None` if there is nothing to compare against yet.
fn fetch_decision(newest: &Option<String>, captured: &str, baseline_done: bool) -> bool {
    match (newest, captured.is_empty()) {
        // The camera did not say when this was taken, so it cannot be compared with
        // anything. Fall back to the older rule, which is only a guess, but only after a
        // listing with content has been seen — never on the first one.
        (_, true) => baseline_done,

        // Nothing to compare against: this listing is the starting point, so nothing in it
        // is new. This is the case that used to fetch the entire card.
        (None, false) => false,

        // The rule: taken after the newest photograph we had seen.
        (Some(mark), false) => captured > mark.as_str(),
    }
}

/// One transfer waiting to be started.
///
/// Holds everything a worker needs, because starting a transfer happens on another thread:
/// what to fetch, where it goes, and whether it is the small copy.
struct Queued {
    image: CapturedImage,
    dest: PathBuf,
    preview: bool,
    /// Not before this moment. A first attempt has none, so a shot's preview starts at once;
    /// a retry waits, so a camera that is busy is not hammered.
    not_before: Option<std::time::Instant>,
}

impl Queued {
    fn ready(&self, now: std::time::Instant) -> bool {
        self.not_before.map(|at| at <= now).unwrap_or(true)
    }
}

/// What a worker thread did with a transfer it was asked to start.
enum PullOutcome {
    Started(Queued),
    Failed {
        queued: Queued,
        message: String,
        /// The SDK code, read in the worker while it is still the last one.
        code: i32,
    },
}

/// One piece of work for the transfer worker.
enum Job {
    /// Fetch one capture, the small copy or the original.
    Transfer(Queued),
    /// Fetch the camera's own preview of the shot just taken.
    PostView { size: u64 },
}

/// The one thread that talks to the camera for copies.
///
/// There used to be a thread per transfer, which on a burst is a thread per shot. The
/// worker runs them in order, which is also the one-transfer-at-a-time rule, and it stops
/// when the queue is dropped.
fn spawn_transfer_worker(
    jobs: Receiver<Job>,
    outcomes: Sender<PullOutcome>,
    events: Sender<BackendEvent>,
) {
    std::thread::Builder::new()
        .name("transfer".to_owned())
        .spawn(move || {
            while let Ok(job) = jobs.recv() {
                match job {
                    Job::Transfer(queued) => {
                        let result = if queued.preview {
                            backend_sdk::pull_preview(&queued.image, &queued.dest)
                        } else {
                            backend_sdk::pull_content(&queued.image, &queued.dest)
                        };

                        let outcome = match result {
                            Ok(()) => PullOutcome::Started(queued),
                            Err(err) => PullOutcome::Failed {
                                message: format!(
                                    "cannot fetch {}{}: {err}",
                                    queued.image.filename_hint,
                                    if queued.preview { " (small copy)" } else { "" }
                                ),
                                // Read here, while it is still the last one, rather than
                                // from the app's thread after something else may have failed.
                                code: backend_sdk::last_sdk_error(),
                                queued,
                            },
                        };
                        let _ = outcomes.send(outcome);
                    }
                    Job::PostView { size } => match backend_sdk::fetch_post_view(size) {
                        Ok(jpeg) => {
                            let _ = events.send(BackendEvent::PostViewImage(jpeg));
                        }
                        Err(err) => {
                            let _ = events.send(BackendEvent::Log(format!(
                                "could not fetch the camera's preview: {err}"
                            )));
                        }
                    },
                }
            }
        })
        .expect("the transfer worker thread should start");
}

/// Where the app thinks the connection stands.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Status {
    Disconnected,
    Connecting,
    /// Connecting is over, the camera has not let go yet. Its own state rather than a
    /// lie in either direction: the teardown runs on a thread and takes seconds.
    Disconnecting,
    Live,
    Failed(String),
}

/// One capture the camera reported, plus the file it reached on disk once saved.
struct CaptureRow {
    image: CapturedImage,
    saved: Option<PathBuf>,
    /// What actually landed, in bytes, when it is not the file the camera described.
    ///
    /// The list showed the camera's file size, so a one-megabyte small copy was listed as
    /// "12.4 MB" — the size of the original nobody had asked for. Wrong, and wrong in the
    /// direction that makes somebody think the small copy did not work.
    saved_size: Option<u64>,
}

pub struct TetherApp {
    backend: Box<dyn CameraBackend>,
    events_tx: Sender<BackendEvent>,
    events_rx: Receiver<BackendEvent>,

    status: Status,
    info: Option<CameraInfo>,
    capabilities: CameraCapabilities,
    /// Why the SDK is unusable, if it is. Shown as a banner so the reason is
    /// never a mystery.
    sdk_problem: Option<String>,

    session: Session,
    folder_text: String,

    /// Wireless credentials as edited on screen.
    wireless_user_text: String,
    wireless_password_text: String,
    /// The shot, filling the window, with everything else out of the way.
    full_screen: bool,

    /// Where log lines are also written, so a crash does not take the evidence with it.
    log_path: Option<PathBuf>,

    /// Whether the log panel is on screen. Persisted, because somebody who hides it
    /// does not want it back on every launch.
    show_log: bool,
    /// Settings, where they came from, and whether they have been changed since.
    config: AppConfig,
    config_path: PathBuf,
    settings_dirty: bool,

    /// Fetch every new photograph as soon as the camera reports it.
    auto_download: bool,
    /// Fetch the full-size file as well as the small copy. Facebook's "small copy mode",
    /// which is what a tethering session usually wants and what this defaults to.
    fetch_originals: bool,
    /// Fill the screen with each new photograph.
    full_screen_on_shutter: bool,
    /// Whether the "the screen fills with each shot" note has been given.
    said_full_screen_note: bool,
    /// Set when a new photograph reaches the screen, acted on in `ui` where the context is.
    ///
    /// The event handlers have no `egui::Context`, and asking for a viewport command without
    /// one is not possible, so the wish is recorded here and carried out a moment later.
    wants_full_screen: bool,
    /// Content ids we have seen, so the same item is not fetched twice. The camera
    /// does not promise an order, so "new" is decided by comparison, not position.
    seen_contents: HashSet<u64>,
    /// When the card was last listed, so the same answer is not fetched twice.
    last_listing: Option<std::time::Instant>,

    /// Photographs the camera would not hand over yet, and how often each has been tried.
    ///
    /// `GetContentsDataDisable` means "not now": the camera is still writing the file, or
    /// is busy with its own display after a shutter press. The listing marks an item seen
    /// as soon as it appears, so a failed fetch used to be the end of it — the photograph
    /// was silently never fetched. This queue gives it another go, a few times, without
    /// holding up the window.
    /// Work waiting to be started. Previews in one queue and originals in the other, because
    /// a preview is the difference between seeing the shot and waiting twenty seconds for it
    /// — and both used to be started the moment a photograph appeared, so a two-shot burst
    /// put four transfers on the wire at once and the camera started refusing.
    pending_previews: std::collections::VecDeque<Queued>,
    pending_originals: std::collections::VecDeque<Queued>,
    retry_counts: HashMap<(u64, bool), u32>,

    /// The one transfer allowed to be running, and when it started.
    ///
    /// One at a time: the link is the limit, and the failures in the log cluster exactly
    /// where several transfers overlap.
    active_transfer: Option<std::time::Instant>,

    /// The queue the transfer worker reads. Dropping it lets the worker finish.
    job_tx: Sender<Job>,
    /// What the transfer worker reports back.
    pull_rx: Receiver<PullOutcome>,

    /// The capture time of the newest photograph seen so far.
    ///
    /// "New" means taken after this. The old rule was "not seen before", which is a guess:
    /// list the card a moment too early after connecting — which is easy, the camera is
    /// still waking up — and the next listing looks like a card full of new photographs, so
    /// the app fetches the lot. A timestamp compares against the clock instead.
    newest_capture: Option<String>,

    /// How many photographs this session have been refused a small copy.
    ///
    /// One refusal means nothing — the camera is busy. Every photograph being refused means
    /// this body, in this mode, will not produce one, and asking six times per shot for ever
    /// wastes a transfer window and fills the log with a question that has been answered.
    /// Reset on connecting, because a different mode may behave differently.
    preview_refusals: u32,
    /// Once known, stop asking for small copies at all.
    previews_available: bool,
    /// Set once the camera has offered a post-view image that turned out to be the file.
    post_view_off: bool,
    /// Whether the "this camera will not produce a small copy" paragraph has been said.
    ///
    /// It was printed once per refusal, so a burst produced it five times — which is how a
    /// log becomes unreadable.
    said_previews_are_off: bool,

    /// How many setting changes have arrived since the last one was mentioned.
    property_changes: u32,
    /// When the last one was mentioned.
    last_property_note: Option<std::time::Instant>,

    /// Consecutive "the camera is not accepting transfers" failures.
    transfer_refusals: u32,
    /// Transfers are paused until this moment.
    ///
    /// The camera refuses transfers while it is in a menu or changing mode, and it says so:
    /// `CrError_RemoteTransfer_GetContentsDataDisable`. Retrying at once, six times per
    /// photograph, produced a log full of failures and previews arriving two minutes late
    /// behind a queue of attempts the camera was never going to accept. Waiting is what the
    /// message asks for.
    transfers_paused_until: Option<std::time::Instant>,

    /// Copies started but not finished: content id to where it is going.
    in_flight: HashMap<u64, PathBuf>,
    /// Small previews in flight, which arrive long before the originals.
    previews: HashMap<u64, PathBuf>,

    /// When the shutter was released, kept for timing the transfer. Not cleared, unlike
    /// `shot_at`, because the number is worth having in the log.
    shot_clock: Option<std::time::Instant>,
    /// When the current connection attempt started, for the status line.
    connecting_since: Option<std::time::Instant>,
    /// Whether a first, complete listing of the card has been taken. Everything in it
    /// is recorded as already seen and never fetched: "fetch each photograph as it is
    /// taken" means taken, not existing.
    ///
    /// It is set by whichever listing succeeds first, not by a particular caller. The
    /// camera announces its whole contents list as "added" — 1669 items in one go on
    /// this card — so a listing that fails and then a callback that arrives would
    /// otherwise treat every photograph on the card as new.
    baseline_done: bool,
    listing_started: Option<std::time::Instant>,
    listing_attempts: u32,
    /// When the shutter was last released. Used to check the card a moment later.
    shot_at: Option<std::time::Instant>,
    /// The copy being reported on, for the progress line.
    transfer: Option<(String, u32)>,

    captures: Vec<CaptureRow>,
    photo: PhotoView,
    log: Vec<String>,
}

impl TetherApp {
    pub fn new() -> Self {
        // The transfer worker reports back here.
        let (pull_tx, pull_rx) = std::sync::mpsc::channel();
        let (job_tx, job_rx) = channel();
        let (events_tx, events_rx) = channel();
        spawn_transfer_worker(job_rx, pull_tx, events_tx.clone());

        let capabilities = match CameraCapabilities::embedded() {
            Ok(caps) => caps,
            Err(err) => {
                eprintln!("capability matrix failed to load: {err}");
                CameraCapabilities::empty()
            }
        };

        let config_path = AppConfig::discover_path();
        let (config, config_problem) = AppConfig::load_or_default(&config_path);
        // Read out before the whole config is moved into the struct below.
        let fetch_originals = config.fetch_originals;
        let full_screen_on_shutter = config.full_screen_on_shutter;

        /*
         * Default the download folder to a `captures` directory beside the app,
         * which for a packaged build is inside the unzipped folder. Predictable,
         * and writable, unlike the working directory of a shortcut.
         */
        let exe_dir = std::env::current_exe()
            .ok()
            .and_then(|exe| exe.parent().map(PathBuf::from))
            .unwrap_or_else(|| PathBuf::from("."));
        let show_log_setting = config.show_log;
        let wireless_user = config.wireless_user.clone();
        let wireless_password = config.wireless_password.clone();
        let root = config.resolve_download_dir(&exe_dir);

        /*
         * Every line also goes to a file beside the executable.
         *
         * The log is the only evidence a crash leaves behind, and a crash inside the
         * camera's DLL takes the window and the in-memory log with it. Written here so
         * that the last line before the end survives.
         */
        let log_path = std::env::current_exe()
            .ok()
            .and_then(|exe| exe.parent().map(|folder| folder.join("log.txt")));
        if let Some(path) = &log_path {
            let _ = std::fs::write(
                path,
                format!(
                    "tether-app {} — log\n\
                     the last line before a crash is the useful one\n\n",
                    backend_sdk::version()
                ),
            );
        }

        let mut app = Self {
            backend: Box::new(SdkBackend::new()),
            events_tx,
            events_rx,
            status: Status::Disconnected,
            info: None,
            capabilities,
            sdk_problem: None,
            session: Session::new(&root),
            folder_text: root.display().to_string(),
            config,
            config_path,
            settings_dirty: false,
            auto_download: true,
            fetch_originals,
            full_screen_on_shutter,
            said_full_screen_note: false,
            wants_full_screen: false,
            log_path: log_path.clone(),
            wireless_user_text: wireless_user,
            wireless_password_text: wireless_password,
            full_screen: false,
            show_log: show_log_setting,
            connecting_since: None,
            baseline_done: false,
            listing_started: None,
            listing_attempts: 0,
            shot_at: None,
            seen_contents: HashSet::new(),
            last_listing: None,
            pending_previews: std::collections::VecDeque::new(),
            pending_originals: std::collections::VecDeque::new(),
            retry_counts: HashMap::new(),
            active_transfer: None,
            job_tx,
            pull_rx,
            newest_capture: None,
            preview_refusals: 0,
            previews_available: true,
            post_view_off: false,
            said_previews_are_off: false,
            property_changes: 0,
            last_property_note: None,
            transfer_refusals: 0,
            transfers_paused_until: None,
            in_flight: HashMap::new(),
            previews: HashMap::new(),
            shot_clock: None,
            transfer: None,
            captures: Vec::new(),
            photo: PhotoView::new(),
            log: Vec::new(),
        };

        app.push_log(format!("backend: {}", app.backend.name()));
        match sdk_status() {
            Ok(location) => app.push_log(format!("Sony SDK found at {}", location.dir().display())),
            Err(err) => {
                let problem = err.to_string();
                app.push_log(format!("Sony SDK not usable: {problem}"));
                app.sdk_problem = Some(problem);
            }
        }
        // Told to the backend before connecting, because the camera is told during the
        // connection, before it will show anything.
        backend_sdk::remember_download_dir(app.session.root());
        backend_sdk::remember_credentials(&app.config.wireless_user, &app.config.wireless_password);
        /*
         * The path Windows is asking about, first thing in the log.
         *
         * Windows allows a program by its full path, so a release unzipped into a new
         * folder is a new program to the firewall and needs allowing again. When discovery
         * fails, this line is the answer to "allow which file, exactly?" — and the answer
         * is not always obvious, since the folder name carries the version.
         */
        app.push_log(format!(
            "program: {}",
            std::env::current_exe()
                .map(|path| path.display().to_string())
                .unwrap_or_else(|_| "unknown".to_owned())
        ));
        app.push_log(format!(
            "working directory: {}",
            std::env::current_dir()
                .map(|path| path.display().to_string())
                .unwrap_or_else(|_| "unknown".to_owned())
        ));
        app.push_log(format!("settings: {}", app.config_path.display()));
        app.push_log(format!("captures: {}", app.session.root().display()));
        if let Some(problem) = config_problem {
            app.push_log(format!("settings ignored: {problem}"));
        }

        /*
         * Made now rather than at the first photograph, so a folder set in the config is
         * either plainly there or plainly refused. Finding out at the moment of a shot
         * that the path does not work is finding out too late.
         */
        if let Err(err) = app.session.ensure_root() {
            app.push_log(format!(
                "cannot use the capture folder {}: {err}",
                app.session.root().display()
            ));
        }

        app
    }

    /// The first-run notices. Until they are accepted the rest of the window is
    /// behind a modal, so nothing can be used before the conditions are met.
    fn show_notices(&mut self, ctx: &egui::Context) {
        let mut accepted = false;

        egui::Modal::new(egui::Id::unique("first-run-notices")).show(ctx, |ui| {
            ui.set_max_width(580.0);
            ui.heading("Before you start");
            ui.add_space(6.0);
            ui.label(
                egui::RichText::new(
                    "Three things to know. They come from Sony's licence for the camera \
                     support this app uses.",
                )
                .weak(),
            );
            ui.add_space(12.0);

            for (title, body) in NOTICES {
                ui.label(egui::RichText::new(*title).strong());
                ui.label(*body);
                ui.add_space(10.0);
            }

            ui.add_space(4.0);
            ui.label(
                egui::RichText::new(
                    "Full terms: Camera_Remote_SDK_Readme_v2.02.00.pdf, in Sony's Camera \
                     Remote SDK download.",
                )
                .weak(),
            );
            ui.add_space(12.0);

            if ui.button("I understand").clicked() {
                accepted = true;
            }
        });

        if accepted {
            self.config.accept_notices();
            self.save_settings();
            self.push_log("first-run notices accepted".to_owned());
        }
    }

    /// Ask the camera what is on its cards and fetch anything new.
    ///
    /// Called when the camera reports a change rather than on a timer: the SDK
    /// maintains the list and is told by the camera when it grows.
    fn refresh_contents(&mut self) {
        /*
         * Ask twice in quick succession and the second answer is the same.
         *
         * Two things call this after a shot — a timer, and the camera's own "contents
         * changed" report — and on this camera both fire. The listing is the slowest thing
         * the app does over Wi-Fi and it runs on the drawing thread, so paying for it twice
         * per photograph is worth not doing.
         */
        if let Some(at) = self.last_listing {
            if at.elapsed().as_millis() < 600 {
                return;
            }
        }
        self.last_listing = Some(std::time::Instant::now());

        let started = std::time::Instant::now();
        let contents = match self.backend.list_contents() {
            Ok(contents) => {
                /*
                 * Always reported, not only when slow.
                 *
                 * "Would not listing be faster?" is a fair question and this is the number
                 * that answers it: how long the list takes, and how many items came back.
                 * It used to be printed only above a second, which hid the ordinary case
                 * and left the question to guesswork.
                 *
                 * The number matters more than it looks, because this call happens on the
                 * drawing thread: every millisecond here is a millisecond the window is not
                 * repainting.
                 */
                self.push_log(format!(
                    "listed {} item(s) in {} ms",
                    contents.len(),
                    started.elapsed().as_millis()
                ));
                contents
            }
            Err(err) => {
                self.push_log(format!("cannot list what is on the card: {err}"));
                return;
            }
        };

        /*
         * A listing with content is the baseline; an empty one is not.
         *
         * It used to be "the first listing, whatever it said", and that was the bug behind
         * the app fetching the whole card: connect, list before the camera is ready, get
         * nothing, and every photograph on the card is new by comparison.
         */
        let had_content = !contents.is_empty();

        // The newest time in this listing, known before deciding what to do with any of it.
        let listing_newest = contents
            .iter()
            .map(|image| image.captured.as_str())
            .filter(|captured| !captured.is_empty())
            .max()
            .map(str::to_owned);

        let mut new_items = 0;
        let mut catalogued = 0;
        for image in contents {
            if !self.seen_contents.insert(image.handle) {
                continue;
            }
            new_items += 1;

            if self.auto_download
                && fetch_decision(&self.newest_capture, &image.captured, self.baseline_done)
            {
                self.start_download(image);
            } else {
                catalogued += 1;
                self.captures.push(CaptureRow {
                    image,
                    saved: None,
                    saved_size: None,
                });
            }
        }

        if catalogued > 0 {
            self.push_log(format!(
                "catalogued {catalogued} photograph(s) already on the card; not fetching them"
            ));
        }

        // Advanced after the loop, so everything above was judged against the older mark.
        if let Some(newest) = listing_newest {
            self.newest_capture = Some(match &self.newest_capture {
                Some(seen) if *seen >= newest => seen.clone(),
                _ => newest,
            });
        }
        if had_content {
            self.baseline_done = true;
        }

        if new_items > 0 {
            self.push_log(format!("the card has {new_items} new item(s)"));
        }
    }

    /// Start fetching one item into the session folder, under the camera's name.
    fn start_download(&mut self, image: CapturedImage) {
        if let Err(err) = self.session.ensure_root() {
            self.push_log(format!(
                "cannot create {}: {err}",
                self.session.root().display()
            ));
            return;
        }

        /*
         * The small copy, always — and the file itself only if asked for.
         *
         * The small copy is what the camera renders for a screen: a second or so over Wi-Fi
         * against twenty for a 33 MP original. Downloading the original is now a choice
         * rather than a fact of the session.
         */
        if !self
            .captures
            .iter()
            .any(|row| row.image.handle == image.handle)
        {
            self.captures.push(CaptureRow {
                image: image.clone(),
                saved: None,
                saved_size: None,
            });
        }

        if self.previews_available {
            self.pending_previews.push_back(Queued {
                dest: small_copy_path(self.session.root(), &image.filename_hint),
                image: image.clone(),
                preview: true,
                not_before: None,
            });
        }

        if self.fetch_originals {
            let dest = camera_core::session::unique_path(self.session.root(), &image.filename_hint);
            self.pending_originals.push_back(Queued {
                image,
                dest,
                preview: false,
                not_before: None,
            });
        }

        self.pump_transfers();
    }

    /// Ask for this again later, a few times, then give up out loud.
    fn requeue(&mut self, mut queued: Queued) {
        const MAX_ATTEMPTS: u32 = 6;

        let preview = queued.preview;
        let what = if preview { "preview" } else { "file" };
        let attempts = {
            let counter = self
                .retry_counts
                .entry((queued.image.handle, preview))
                .or_insert(0);
            *counter += 1;
            *counter
        };

        if attempts > MAX_ATTEMPTS {
            self.push_log(format!(
                "giving up on the {what} of {} after {MAX_ATTEMPTS} attempts; the photograph \
                 is on the card and can be copied by hand",
                queued.image.filename_hint
            ));
            return;
        }

        self.push_log(format!(
            "will ask for the {what} of {} again (attempt {} of {MAX_ATTEMPTS})",
            queued.image.filename_hint, attempts
        ));

        // Spaced out, unlike a first attempt: a camera saying "not now" is not helped by
        // being asked again immediately.
        queued.not_before = Some(std::time::Instant::now() + std::time::Duration::from_secs(2));

        if preview {
            self.pending_previews.push_back(queued);
        } else {
            self.pending_originals.push_back(queued);
        }
    }

    /// Notice whether the camera is refusing transfers, and wait if it is.
    fn note_transfer_state(&mut self, code: i32) {
        /// `CrError_RemoteTransfer_GetContentsDataDisable`: "not now".
        const TRANSFER_DISABLED: i32 = 0x0000_8D03;
        const REFUSALS_BEFORE_PAUSING: u32 = 3;

        if code != TRANSFER_DISABLED {
            self.transfer_refusals = 0;
            return;
        }

        self.transfer_refusals += 1;
        if self.transfer_refusals < REFUSALS_BEFORE_PAUSING || self.transfers_paused_until.is_some()
        {
            return;
        }

        self.transfers_paused_until =
            Some(std::time::Instant::now() + std::time::Duration::from_secs(10));
        self.push_log(
            "the camera is not accepting transfers: it is in a menu, or changing mode".to_owned(),
        );
        self.push_log(
            "  this is the camera saying 'not now' rather than a fault, so the app is waiting \
             10 seconds instead of asking again at once"
                .to_owned(),
        );
    }

    /// Count a refused small copy, and give up asking if this camera never produces one.
    ///
    /// Three different photographs refused is a body that will not do it, not a camera that
    /// is busy: a busy camera misses one, then manages. Saying so once beats six attempts
    /// per shot and a log full of the same failure.
    fn note_preview_refusal(&mut self, reason: &str) {
        const REFUSALS_BEFORE_GIVING_UP: u32 = 3;

        self.preview_refusals += 1;
        if self.preview_refusals < REFUSALS_BEFORE_GIVING_UP {
            return;
        }

        self.previews_available = false;
        self.pending_previews.clear();

        // Deliberately said once. It used to be printed on every later refusal, so a burst
        // produced the same paragraph five times and buried everything around it.
        if !self.said_previews_are_off {
            self.said_previews_are_off = true;
            self.push_log(format!(
                "this camera will not produce a small copy of a photograph ({reason})"
            ));
            self.push_log(
                "  it has refused several now, so the app will stop asking and show the file \
                 itself. The camera's own preview still arrives when it offers one. Asking \
                 again next time the app connects."
                    .to_owned(),
            );
        }
    }

    /// Start the next transfer, if nothing is running.
    ///
    /// Called every frame. **One transfer at a time, previews before originals**: the link is
    /// the limit, and the failures in the log cluster exactly where several transfers overlap.
    /// The call itself goes to a worker thread, because starting a transfer can block for up
    /// to a second while it retries a camera that is busy — which is not something to do on
    /// the thread that draws the window.
    fn pump_transfers(&mut self) {
        // Whatever the workers have said since the last frame.
        while let Ok(outcome) = self.pull_rx.try_recv() {
            match outcome {
                PullOutcome::Started(queued) => {
                    // The row already exists, put there when the shot was queued.
                    if queued.preview {
                        self.previews.insert(queued.image.handle, queued.dest);
                    } else {
                        self.in_flight
                            .insert(queued.image.handle, queued.dest.clone());
                    }
                }
                PullOutcome::Failed {
                    queued,
                    message,
                    code,
                } => {
                    self.active_transfer = None;
                    self.push_log(message);

                    let preview = queued.preview;
                    if preview {
                        self.note_preview_refusal("the camera refused the small copy");
                    }
                    self.note_transfer_state(code);

                    // Only if there is still a point: a camera that has refused small copies
                    // three times is not going to make one, and a queue entry for it is pure
                    // delay.
                    if !(preview && !self.previews_available) {
                        self.requeue(queued);
                    }
                }
            }
        }

        // A transfer that never reports finishing must not stop the queue for ever. The
        // camera is not obliged to say, and a stale slot would stall everything behind it.
        if let Some(started) = self.active_transfer {
            if started.elapsed() < std::time::Duration::from_secs(30) {
                return;
            }
            self.push_log(
                "a transfer has not reported finishing after 30 seconds; carrying on".to_owned(),
            );
            self.active_transfer = None;
        }

        if let Some(until) = self.transfers_paused_until {
            if std::time::Instant::now() < until {
                return;
            }
            self.transfers_paused_until = None;
            self.transfer_refusals = 0;
            self.push_log("asking the camera for transfers again".to_owned());
        }

        if !self.is_connected() {
            self.pending_previews.clear();
            self.pending_originals.clear();
            return;
        }

        let now = std::time::Instant::now();

        /*
         * Previews first, and an original may not jump ahead of a preview that is waiting.
         *
         * That is the whole of "previews have priority": not a thread priority, which would
         * do nothing on a link that is already saturated, but an order.
         */
        let next = match self.pending_previews.front() {
            Some(front) if front.ready(now) => self.pending_previews.pop_front(),
            Some(_) => None,
            None => match self.pending_originals.front() {
                Some(front) if front.ready(now) => self.pending_originals.pop_front(),
                _ => None,
            },
        };

        let Some(queued) = next else {
            return;
        };

        let for_worker = Queued {
            image: queued.image.clone(),
            dest: queued.dest.clone(),
            preview: queued.preview,
            not_before: None,
        };

        let _ = self.job_tx.send(Job::Transfer(for_worker));

        self.active_transfer = Some(std::time::Instant::now());
    }

    /// A copy the camera says is finished. Believe it, but check.
    ///
    /// The SDK takes a directory and a file name, and it is not documented whether it
    /// honours both. So rather than trusting our own record of where the file went,
    /// look, and say what was actually found.
    fn finish_transfer(&mut self, reported_name: &str) {
        /*
         * A preview, most likely: they are started first and arrive long before the
         * original, so this is the branch that puts a picture on screen within a second.
         */
        let preview = self
            .previews
            .iter()
            .find(|(_, path)| same_file_name(path, reported_name))
            .map(|(handle, path)| (*handle, path.clone()));

        if let Some((handle, path)) = preview {
            self.previews.remove(&handle);

            /*
             * The time only means something if the shutter was fired from here. When the
             * camera's own button took the photograph, there is no moment to measure from,
             * and printing "0.0s" reads as an impossible transfer rather than as a missing
             * measurement.
             */
            /*
             * Consumed, not merely read.
             *
             * It used to be left set, so the next photograph — taken on the camera, with no
             * press here to measure from — was timed from the last press in the app and
             * reported as "after 114.5s", which is a number that means nothing and looks
             * like a fault.
             */
            match self.shot_clock.take() {
                Some(at) => self.push_log(format!(
                    "preview on screen after {:.1}s",
                    at.elapsed().as_secs_f32()
                )),
                None => self.push_log(
                    "preview on screen (the shutter was fired on the camera, so there is \
                     nothing to time from)"
                        .to_owned(),
                ),
            }

            let note = if self.fetch_originals {
                "the camera's preview — a small copy; the file itself is still coming"
            } else {
                "the small copy — saved. Tick \"also download the full-size file\" for \
                 the original"
            };
            self.photo.show_with_note(Some(path.clone()), note);
            self.wants_full_screen = true;

            // Saved under its own name in the capture folder, so the list and the buttons
            // point at something real whichever mode the session is in — and at its own
            // size, which is what the camera's file size is not.
            let on_disk = std::fs::metadata(&path).map(|meta| meta.len()).ok();
            if let Some(row) = self
                .captures
                .iter_mut()
                .find(|row| row.image.handle == handle)
            {
                row.saved = Some(path);
                row.saved_size = on_disk;
            }

            // The transfer is over, so the next one may start. Without this the queue waits
            // out the watchdog and every transfer behind it is thirty seconds late.
            self.active_transfer = None;
            self.pump_transfers();
            return;
        }

        let expected = self
            .in_flight
            .iter()
            .find(|(_, path)| same_file_name(path, reported_name))
            .map(|(handle, path)| (*handle, path.clone()));

        /*
         * Second chance. The camera is free to name the file itself, and if it did, no
         * amount of name comparison will help — so look at what is actually on disk.
         * A download that worked but was not recognised is worse than one that failed:
         * the photograph is there and the app says it is not.
         */
        let expected = expected.or_else(|| {
            self.in_flight
                .iter()
                .find(|(_, path)| path.is_file())
                .map(|(handle, path)| (*handle, path.clone()))
        });

        let Some((handle, path)) = expected else {
            self.push_log(format!(
                "{reported_name} finished, but we have no record of asking for it"
            ));
            return;
        };
        self.in_flight.remove(&handle);

        let reported = self
            .captures
            .iter()
            .find(|row| row.image.handle == handle)
            .map(|row| row.image.size_bytes)
            .unwrap_or(0);

        let landed = if path.is_file() {
            Some(path.clone())
        } else {
            /*
             * The file is not where we asked for it, which means the SDK used a name or
             * a folder of its own choosing. Rather than report a failure we cannot
             * explain, find the newest thing in the folder and say where it went.
             */
            camera_core::session::newest_file(self.session.root()).inspect(|found| {
                self.push_log(format!(
                    "the camera put it at {} rather than {}, so it uses its own naming",
                    found.display(),
                    path.display()
                ));
            })
        };

        let Some(landed) = landed else {
            self.push_log(format!(
                "the camera reported {reported_name} as finished, but no file appeared in {}",
                self.session.root().display()
            ));
            return;
        };

        // A file that is the wrong size is worse than a missing one: it looks right.
        let on_disk = std::fs::metadata(&landed)
            .map(|meta| meta.len())
            .unwrap_or(0);
        if reported > 0 && on_disk != reported {
            self.push_log(format!(
                "{} is {on_disk} bytes but the camera said {reported}. It may be incomplete",
                landed.display()
            ));
        } else {
            self.push_log(format!("saved {} ({on_disk} bytes)", landed.display()));
        }

        if let Some(row) = self
            .captures
            .iter_mut()
            .find(|row| row.image.handle == handle)
        {
            row.saved = Some(landed.clone());
            row.saved_size = Some(on_disk);
        }
        self.photo.show_with_note(
            Some(landed),
            "the full file from the card — saved, and what the camera sends",
        );
        self.wants_full_screen = true;

        // Nothing left to measure against, so the next photograph starts its own clock.
        self.shot_clock = None;

        // As above: the slot is free again, and the next queued transfer can go.
        self.active_transfer = None;
        self.pump_transfers();
    }

    /// Catalogue the card shortly after connecting, without fetching any of it.
    ///
    /// Frame-driven rather than blocking: the contents list is not ready the instant
    /// the connection opens, and the UI thread has better things to do than wait for
    /// it.
    fn pump_card_listing(&mut self) {
        // The baseline is the whole job. Once it exists, there is nothing to pump.
        if !self.is_connected() || self.baseline_done {
            return;
        }

        if self.listing_attempts >= 5 {
            // Say it once, then stop: this runs every frame, and a log line per frame
            // drowns everything else.
            if self.listing_attempts == 5 {
                self.listing_attempts += 1;
                self.push_log(
                    "could not read the card yet; photographs will still be fetched when \
                     the camera reports them"
                        .to_owned(),
                );
            }
            return;
        }

        let started = *self
            .listing_started
            .get_or_insert_with(std::time::Instant::now);
        if started.elapsed().as_millis() < u128::from(self.listing_attempts) * 700 {
            return;
        }

        self.listing_attempts += 1;
        // Sets the baseline itself, if it succeeds.
        self.refresh_contents();
    }

    /// Look at the card a moment after the shutter, as a second way of noticing a new
    /// photograph.
    ///
    /// The camera is supposed to tell us through its callback, and the callback is the
    /// better path — it is instant and it does not poll. But a download that never
    /// starts is indistinguishable from a download that failed, and two independent
    /// ways of noticing cost almost nothing.
    fn pump_after_shutter(&mut self) {
        let Some(at) = self.shot_at else {
            return;
        };

        if at.elapsed().as_millis() < 1500 {
            return;
        }
        self.shot_at = None;

        if self.is_connected() {
            self.refresh_contents();
        }
    }

    /// Copy what the panels say into the settings file.
    fn save_settings(&mut self) {
        self.config.download_dir = Some(self.session.root().to_path_buf());
        self.config.fetch_originals = self.fetch_originals;
        self.config.full_screen_on_shutter = self.full_screen_on_shutter;

        match self.config.save(&self.config_path) {
            Ok(()) => {
                self.settings_dirty = false;
                self.push_log(format!("settings saved to {}", self.config_path.display()));
            }
            Err(err) => self.push_log(format!("cannot save settings: {err}")),
        }
    }

    /// Open the folder captures go to, saying so if it cannot be done.
    fn open_capture_folder(&mut self) {
        let folder = self.session.root().to_path_buf();

        // Made first: opening a folder that has never been written to is the common case
        // right after setting a new one, and an empty folder is a fine answer.
        if let Err(err) = std::fs::create_dir_all(&folder) {
            self.push_log(format!("cannot create {}: {err}", folder.display()));
            return;
        }

        if let Err(err) = camera_core::reveal::open_folder(&folder) {
            self.push_log(format!(
                "could not open {}: {err}. The folder is there; open it by hand.",
                folder.display()
            ));
        }
    }

    /// Open the folder with this file selected, where the platform can.
    fn reveal(path: &std::path::Path) {
        let folder = path
            .parent()
            .map(std::path::Path::to_path_buf)
            .unwrap_or_else(|| path.to_path_buf());
        let _ = camera_core::reveal::reveal_file(path, &folder);
    }

    fn push_log(&mut self, line: String) {
        if let Some(path) = &self.log_path {
            if let Ok(mut file) = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(path)
            {
                let _ = writeln!(file, "{line}");
            }
        }

        self.log.push(line);
        if self.log.len() > LOG_LINES_KEPT {
            self.log.remove(0);
        }
    }

    fn is_connected(&self) -> bool {
        matches!(self.status, Status::Live)
    }

    fn connect(&mut self) {
        self.status = Status::Connecting;
        self.connecting_since = Some(std::time::Instant::now());

        /*
         * Returns as soon as the attempt has started. The outcome arrives as an event,
         * because the work talks to hardware and must not happen on this thread.
         */
        match self.backend.connect(self.events_tx.clone()) {
            Ok(()) => self.push_log("connect: attempt started".into()),
            Err(err) => {
                self.push_log(format!("connect could not start: {err}"));
                self.status = Status::Failed(err.to_string());
                self.connecting_since = None;
            }
        }
    }

    fn disconnect(&mut self) {
        // Returns as soon as the work is handed to a thread. The status becomes
        // Disconnected when the camera has actually let go, which is reported by event.
        if let Err(err) = self.backend.disconnect() {
            self.push_log(format!("disconnect failed: {err}"));
            self.status = Status::Disconnected;
            self.info = None;
            return;
        }
        self.status = Status::Disconnecting;
    }

    fn shutter(&mut self, state: ButtonState) {
        if state == ButtonState::FullPress {
            // Remember when, so the card can be checked shortly afterwards, and so the
            // transfer can be timed.
            let now = std::time::Instant::now();
            self.shot_at = Some(now);
            self.shot_clock = Some(now);
        }
        if let Err(err) = self.backend.shutter(state) {
            self.push_log(format!("shutter {state:?} failed: {err}"));
        }
    }

    /// Fetch the full-size file for the most recent capture.
    ///
    /// The per-shot version of "also download the full-size file", and always available: the
    /// small copy is already saved, and this is how the original is fetched for the one frame
    /// that is worth it.
    ///
    /// Through the same queue as everything else. It used to call the SDK straight from the
    /// button, which blocked the window until the camera answered — the note here said a
    /// worker thread would arrive later, and it has.
    fn save_last_capture(&mut self) {
        let Some(row) = self.captures.last() else {
            self.push_log("nothing to save: no capture received yet".into());
            return;
        };
        let image = row.image.clone();

        if let Err(err) = self.session.ensure_root() {
            self.push_log(format!(
                "cannot create {}: {err}",
                self.session.root().display()
            ));
            return;
        }

        self.push_log(format!(
            "asked for the full-size file of {}",
            image.filename_hint
        ));

        // At the front of its queue: somebody pressed a button, so it goes before whatever
        // else is waiting — but still behind any preview, which is the other rule.
        self.pending_originals.push_front(Queued {
            dest: camera_core::session::unique_path(self.session.root(), &image.filename_hint),
            image,
            preview: false,
            not_before: None,
        });
        self.pump_transfers();
    }

    fn drain_events(&mut self) {
        while let Ok(event) = self.events_rx.try_recv() {
            match event {
                BackendEvent::Connected(info) => {
                    self.push_log(format!(
                        "connected: {} ({}) firmware {} over {:?}",
                        info.model,
                        info.id,
                        info.firmware.as_deref().unwrap_or("unknown"),
                        info.transport
                    ));
                    self.info = Some(info);
                    self.status = Status::Live;
                    self.connecting_since = None;

                    // The backend tells the camera during the connection, using the folder
                    // it was given before connecting; this is only a reminder in the log.
                    self.push_log(format!(
                        "photographs will be saved to {}",
                        self.session.root().display()
                    ));

                    /*
                     * A new session, so everything learned about the last one goes.
                     *
                     * The log promises that a refused small copy is asked for again next
                     * time the app connects; without this it never was, and the message was
                     * simply untrue. A camera that has been power-cycled, or reconnected in
                     * another mode, may answer differently — which is the whole reason to
                     * ask again.
                     */
                    self.baseline_done = false;
                    self.listing_started = None;
                    self.listing_attempts = 0;
                    self.newest_capture = None;
                    self.previews_available = true;
                    self.preview_refusals = 0;
                    self.transfer_refusals = 0;
                    self.transfers_paused_until = None;
                    self.pending_previews.clear();
                    self.pending_originals.clear();
                    self.retry_counts.clear();
                    self.active_transfer = None;
                    self.said_previews_are_off = false;
                    // A new session may be in another mode, where the camera's own preview
                    // is a preview. The log promises it is asked for again; this is where.
                    self.post_view_off = false;
                }
                BackendEvent::Disconnected => {
                    self.push_log(
                        "the camera is no longer connected. Plug it back in, then press \
                         Connect"
                            .to_owned(),
                    );
                    self.push_log(
                        "If it went to sleep, raise the auto power-off time in the \
                         camera's Setup menu"
                            .to_owned(),
                    );
                    self.info = None;
                    self.in_flight.clear();
                    self.transfer = None;
                    self.status = Status::Disconnected;
                    self.connecting_since = None;
                }
                BackendEvent::Frame(frame) => {
                    // Nothing starts the poll any more, so this should not arrive. If a
                    // future attempt restores live view, this is where to draw it.
                    self.push_log(format!(
                        "a live-view frame arrived ({} bytes) while live view is shelved",
                        frame.jpeg.len()
                    ));
                }
                BackendEvent::PostView { filename, size } => {
                    if self.post_view_off {
                        continue;
                    }

                    /*
                     * Check what the camera is offering before fetching it.
                     *
                     * The notification carries the size, and the listing already told us the
                     * size of the file — so this costs nothing and happens before a byte
                     * moves. On this body, in JPEG mode, the "post-view image" *is* the
                     * JPEG: 14,402,601 bytes for a 14,402,601-byte file. Fetching that as a
                     * preview is a twenty-second transfer competing with the second-long one
                     * it was supposed to replace.
                     */
                    let file_size = self
                        .captures
                        .iter()
                        .find(|row| {
                            same_file_name(
                                std::path::Path::new(&row.image.filename_hint),
                                &filename,
                            )
                        })
                        .map(|row| row.image.size_bytes);

                    if let Some(file) = file_size.filter(|size| *size > 0) {
                        if size.saturating_mul(4) >= file.saturating_mul(3) {
                            self.push_log(format!(
                                "the camera's preview of {filename} is {size} bytes and the file \
                                 is {file}: that is the file, not a preview"
                            ));
                            self.push_log(
                                "  post-view is off for this session, so the camera stops \
                                 preparing them; the small copy comes the other way"
                                    .to_owned(),
                            );
                            self.post_view_off = true;
                            /*
                             * Turning post-view off is an SDK call, so it goes on its own
                             * thread like every other call into the camera. It used to run
                             * here, on the drawing thread — the one place this file is
                             * otherwise careful to keep clear.
                             */
                            std::thread::spawn(|| {
                                let _ = backend_sdk::set_post_view(false);
                            });
                            continue;
                        }
                    }

                    /*
                     * Small enough to be worth having — but not while a transfer is already
                     * running.
                     *
                     * One transfer at a time is the rule everywhere else, and this one used
                     * to be spawned straight from here, so the camera was asked for two
                     * things at once. A preview of a shot we already have a small copy of is
                     * a bonus, not a reason to break that.
                     */
                    if self.active_transfer.is_some() {
                        self.push_log(format!(
                            "the camera's preview of {filename} can wait; a transfer is running"
                        ));
                        continue;
                    }

                    /*
                     * Fetching it takes a moment and is an SDK call, so the transfer worker
                     * does it and it comes back as PostViewImage — never on this one.
                     */
                    self.push_log(format!(
                        "the camera has a preview of {filename} ({size} bytes); fetching it"
                    ));
                    let _ = self.job_tx.send(Job::PostView { size });
                }
                BackendEvent::PostViewImage(jpeg) => {
                    self.push_log(format!(
                        "showing the camera's preview, {} bytes",
                        jpeg.len()
                    ));
                    let label = self
                        .info
                        .as_ref()
                        .map(|info| format!("{} — just taken", info.model))
                        .unwrap_or_else(|| "just taken".to_owned());
                    self.photo.show_bytes(label, jpeg);
                    self.wants_full_screen = true;
                }
                BackendEvent::Captured(image) => {
                    self.push_log(format!(
                        "captured {} ({} bytes)",
                        image.filename_hint, image.size_bytes
                    ));
                    self.captures.push(CaptureRow {
                        image,
                        saved: None,
                        saved_size: None,
                    });
                }
                BackendEvent::PropertyChanged => {
                    /*
                     * Several a second while a dial is turned or a menu walked, and each one
                     * used to produce two lines. Thousands of them buried the lines that
                     * mattered, so they are counted and mentioned at most every couple of
                     * seconds.
                     */
                    self.property_changes += 1;
                    let due = self
                        .last_property_note
                        .map(|at| at.elapsed().as_secs_f32() >= 2.0)
                        .unwrap_or(true);
                    if due {
                        self.last_property_note = Some(std::time::Instant::now());
                        let count = std::mem::take(&mut self.property_changes);
                        if count <= 1 {
                            self.push_log("camera settings changed".to_owned());
                        } else {
                            self.push_log(format!("camera settings changed ({count} times)"));
                        }
                    }
                }
                BackendEvent::ContentsChanged { slot, added } => {
                    self.push_log(format!("camera reports {added} new item(s) in slot {slot}"));
                    self.refresh_contents();
                }
                BackendEvent::DownloadProgress { filename, percent } => {
                    // Only worth a line every tenth of the way, or the log becomes
                    // a progress bar and nothing else.
                    let report = percent % 10 == 0
                        && self
                            .transfer
                            .as_ref()
                            .is_none_or(|(_, last)| *last != percent);
                    self.transfer = Some((filename, percent));
                    if report {
                        self.push_log(format!(
                            "fetching {} at {percent}%",
                            self.transfer
                                .as_ref()
                                .map(|(name, _)| name.as_str())
                                .unwrap_or("")
                        ));
                    }
                }
                BackendEvent::DownloadFinished { filename } => {
                    self.transfer = None;
                    self.finish_transfer(&filename);
                }
                BackendEvent::Log(line) => self.push_log(line),
                BackendEvent::Error(message) => {
                    self.push_log(format!("error: {message}"));
                    self.status = Status::Failed(message);
                    self.connecting_since = None;
                }
            }
        }
    }

    fn status_line(&self) -> (String, egui::Color32) {
        match &self.status {
            Status::Disconnected => ("disconnected".to_owned(), egui::Color32::GRAY),
            Status::Disconnecting => (
                "disconnecting, the window keeps working".to_owned(),
                egui::Color32::YELLOW,
            ),
            Status::Connecting => {
                /*
                 * Say how long it has been. Connecting talks to hardware, which can take
                 * seconds, and a status line that never changes reads as a hang.
                 */
                let waited = self
                    .connecting_since
                    .map(|start| start.elapsed().as_secs())
                    .unwrap_or(0);
                (format!("connecting... ({waited}s)"), egui::Color32::YELLOW)
            }
            Status::Live => match &self.info {
                // The transport, not an assumption. It said "over USB" on a Wi-Fi
                // connection for several releases, because the label was written by hand.
                Some(info) => (
                    format!("{} connected over {}", info.model, info.transport),
                    egui::Color32::LIGHT_GREEN,
                ),
                None => ("connected".to_owned(), egui::Color32::LIGHT_GREEN),
            },
            Status::Failed(message) => (format!("failed: {message}"), egui::Color32::LIGHT_RED),
        }
    }

    fn top_bar(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.heading("Sony tether");
            ui.label(egui::RichText::new(backend_sdk::version()).weak());
            ui.separator();

            let connected = self.is_connected();
            // While either of these is running the camera belongs to another thread, and a
            // second instruction would race the first.
            let busy = matches!(self.status, Status::Connecting | Status::Disconnecting);
            if ui
                .add_enabled(!connected && !busy, egui::Button::new("Connect"))
                .clicked()
            {
                self.connect();
            }
            if ui
                .add_enabled(connected, egui::Button::new("Disconnect"))
                .clicked()
            {
                self.disconnect();
            }

            ui.separator();
            let (text, colour) = self.status_line();
            ui.colored_label(colour, text);

            ui.separator();
            let label = if self.show_log {
                "Hide log"
            } else {
                "Show log"
            };
            if ui.button(label).clicked() {
                self.show_log = !self.show_log;
                self.config.show_log = self.show_log;
                self.settings_dirty = true;
                self.save_settings();
            }
        });

        if let Some(problem) = self.sdk_problem.clone() {
            ui.horizontal_wrapped(|ui| {
                ui.colored_label(
                    egui::Color32::LIGHT_RED,
                    format!("No usable Sony SDK: {problem}"),
                );
            });
            ui.horizontal_wrapped(|ui| {
                ui.label(
                    egui::RichText::new(format!(
                        "Put the shim and Sony's libraries beside the app (or in an sdk \
                         folder beside it), or set sdk_dir in {} instead. \
                         See docs/sdk-layout.md.",
                        self.config_path.display()
                    ))
                    .weak(),
                );
            });
        }
    }

    fn side_panel(&mut self, ui: &mut egui::Ui) {
        ui.heading("Session");

        ui.label("Download folder");
        if ui.text_edit_singleline(&mut self.folder_text).changed() {
            self.session.set_root(self.folder_text.trim());
            backend_sdk::remember_download_dir(self.session.root());
            self.settings_dirty = true;
        }

        /*
         * The folder on its own line, shortened; the button below it.
         *
         * Side by side, a long path pushed the button off the edge of the panel, and the
         * label ran under it. Truncation alone would have cut the end of the path, which is
         * the part that says which folder it is, so it is the middle that goes.
         */
        let folder = self.session.root().display().to_string();
        ui.add(
            egui::Label::new(
                egui::RichText::new(format!("files land in {}", elide(&folder, 29))).weak(),
            )
            // Truncation as well as elision, because a character count is a guess about
            // width: this panel is narrow, and a path that wraps to two lines shifts
            // everything below it.
            .truncate(),
        )
        .on_hover_text(&folder);
        if ui
            .small_button("Open folder")
            .on_hover_text("Show this folder in a file manager")
            .clicked()
        {
            self.open_capture_folder();
        }

        let can_transfer = self
            .info
            .as_ref()
            .map(|info| info.supports_transfer)
            .unwrap_or(true);
        ui.add_enabled_ui(can_transfer, |ui| {
            ui.checkbox(
                &mut self.auto_download,
                "Fetch each photograph as it is taken",
            );
            if ui
                .checkbox(
                    &mut self.full_screen_on_shutter,
                    "Show each shot full screen",
                )
                .on_hover_text(
                    "For whoever is watching: the photograph fills the screen as it arrives. \
                     Escape or F comes back, and the next shot fills it again — untick this \
                     to browse without that happening",
                )
                .changed()
            {
                self.settings_dirty = true;
            }

            if ui
                .checkbox(
                    &mut self.fetch_originals,
                    "Also download the full-size file",
                )
                .on_hover_text(
                    "The small copy arrives in about a second; a 33 MP original takes about \
                     twenty over Wi-Fi. Off, the small copy is what is saved",
                )
                .changed()
            {
                self.settings_dirty = true;
            }
        });
        if !can_transfer {
            ui.colored_label(
                egui::Color32::YELLOW,
                "this camera refused the mode that reads the card, so photographs\
                 \nwill not be fetched. Shooting still works.",
            );
        }
        if let Some((name, percent)) = &self.transfer {
            ui.label(format!("fetching {name}: {percent}%"));
        }

        ui.horizontal(|ui| {
            if ui
                .add_enabled(self.settings_dirty, egui::Button::new("Save settings"))
                .clicked()
            {
                self.save_settings();
            }
            ui.label(
                egui::RichText::new(if self.settings_dirty {
                    "unsaved"
                } else {
                    "saved"
                })
                .weak(),
            );
        });
        let settings = self.config_path.display().to_string();
        ui.add(
            egui::Label::new(
                egui::RichText::new(format!("settings file: {}", elide(&settings, 28))).weak(),
            )
            .truncate(),
        )
        .on_hover_text(&settings);
        ui.add_space(8.0);

        ui.separator();
        ui.heading("Captures");
        let mut open: Option<PathBuf> = None;
        if self.captures.is_empty() {
            ui.label(egui::RichText::new("none yet").weak());
        } else {
            egui::ScrollArea::vertical()
                .max_height(160.0)
                .show(ui, |ui| {
                    for row in self.captures.iter().rev() {
                        let label = format!(
                            "{}  {:.1} MB",
                            row.image.filename_hint,
                            row.saved_size.unwrap_or(row.image.size_bytes) as f64 / 1_048_576.0
                        );
                        let saved = row.saved.clone();
                        let clicked = ui
                            .add_enabled_ui(saved.is_some(), |ui| ui.selectable_label(false, label))
                            .inner
                            .clicked();
                        if clicked {
                            open = saved;
                        }
                    }
                });
        }
        if let Some(path) = open {
            self.photo.show(Some(path));
        }
        let saved_last = self.captures.iter().rev().find_map(|row| row.saved.clone());

        ui.horizontal(|ui| {
            ui.add_enabled_ui(!self.captures.is_empty(), |ui| {
                if ui
                    .button("Get full-size file")
                    .on_hover_text(
                        "Fetch the original for the most recent shot. The small copy is \
                         already saved",
                    )
                    .clicked()
                {
                    self.save_last_capture();
                }
            });

            /*
             * Two buttons because they answer different questions: "where are my
             * photographs?" and "where is that one?". Windows and macOS can point at a
             * particular file; the caller is spared knowing which platform it is on.
             */
            ui.add_enabled_ui(saved_last.is_some(), |ui| {
                if ui
                    .button("Show last file")
                    .on_hover_text("Open the folder with the last file selected")
                    .clicked()
                {
                    if let Some(path) = &saved_last {
                        Self::reveal(&path.clone());
                    }
                }
            });
        });

        ui.add_space(8.0);
        ui.separator();
        ui.heading("Wireless");
        ui.label("Camera access user name");
        let user_changed = ui
            .text_edit_singleline(&mut self.wireless_user_text)
            .changed();
        ui.label("Camera access password");
        let password_changed = ui
            .text_edit_singleline(&mut self.wireless_password_text)
            .changed();
        if user_changed || password_changed {
            self.config.wireless_user = self.wireless_user_text.trim().to_owned();
            self.config.wireless_password = self.wireless_password_text.clone();
            backend_sdk::remember_credentials(
                &self.config.wireless_user,
                &self.config.wireless_password,
            );
            self.settings_dirty = true;
        }
        ui.label(
            egui::RichText::new(
                "From the camera: Network > Network Option > Access Authen. Settings.\n\
                 Leave both empty for a USB cable.",
            )
            .weak(),
        );
        ui.label(
            egui::RichText::new(
                "Kept in tether.toml as plain text, so treat that file as a secret.",
            )
            .weak(),
        );

        ui.add_space(8.0);
        ui.separator();
        ui.heading("Live view");
        ui.label(egui::RichText::new("shelved in this build; see PLAN.md").weak());

        ui.add_space(8.0);
        ui.separator();
        ui.heading("Capabilities");
        match &self.info {
            None => {
                ui.label(egui::RichText::new("connect a camera to see its row").weak());
            }
            Some(info) => {
                if let Some(entry) = self.capabilities.find(info.id.as_str()) {
                    ui.label(format!("{} ({})", entry.name, entry.id));
                    ui.label(
                        egui::RichText::new(format!(
                            "tested firmware: {}",
                            if entry.tested_firmware.is_empty() {
                                "none recorded".to_owned()
                            } else {
                                entry.tested_firmware.join(", ")
                            }
                        ))
                        .weak(),
                    );
                    for feature in [
                        "live_view",
                        "capture",
                        "download_jpeg",
                        "download_raw",
                        "exposure_control",
                    ] {
                        let support = self.capabilities.support(info.id.as_str(), feature);
                        ui.label(format!("{feature}: {}", support.as_str()));
                    }
                } else {
                    ui.colored_label(
                        egui::Color32::YELLOW,
                        "unknown body: every feature is unverified",
                    );
                }
            }
        }
    }

    /// The central area: the latest photograph, and nothing else.
    ///
    /// It held a live-view tab until live view was shelved; see PLAN.md. One view means
    /// one thing to look at, which is what a tethering session is for: check the shot you
    /// just took.
    fn central(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.heading("Latest shot");
            if ui
                .add_enabled(
                    self.photo.path().is_some(),
                    egui::Button::new("Full screen"),
                )
                .on_hover_text("Or press F. Escape leaves.")
                .clicked()
            {
                let ctx = ui.ctx().clone();
                self.toggle_full_screen(&ctx, true);
            }
            ui.separator();
            let hint = self
                .photo
                .path()
                .and_then(|path| {
                    path.file_name()
                        .map(|name| name.to_string_lossy().to_string())
                })
                .unwrap_or_else(|| "nothing yet".to_owned());
            ui.label(egui::RichText::new(hint).weak());
        });
        ui.separator();

        self.photo.ui(ui);
    }

    fn shutter_bar(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            let can_shoot = self.is_connected()
                && self.info.as_ref().is_some_and(|info| {
                    self.capabilities
                        .support(info.id.as_str(), "capture")
                        .allows_ui()
                });

            if ui
                .add_enabled(can_shoot, egui::Button::new("Focus (half press)"))
                .clicked()
            {
                self.shutter(ButtonState::HalfPress);
            }
            if ui
                .add_enabled(can_shoot, egui::Button::new("Shoot"))
                .clicked()
            {
                self.shutter(ButtonState::FullPress);
                self.shutter(ButtonState::Released);
            }

            ui.separator();
            if ui
                .add_enabled(
                    self.is_connected(),
                    egui::Button::new("Write properties file"),
                )
                .on_hover_text(
                    "Writes every setting the camera reports to camera-properties.json \
                     in the download folder. This is the M1 evidence.",
                )
                .clicked()
            {
                self.write_properties_file();
            }

            ui.separator();
            ui.label(egui::RichText::new(self.capture_gate_text()).weak());
        });
    }

    /// Write what the camera reports to a file, for filling in its capability row.
    ///
    /// A file rather than the log: a connected A7 IV reports a few hundred
    /// properties, which is not something to read in a status bar.
    fn write_properties_file(&mut self) {
        let json = match self.backend.properties_json() {
            Ok(json) => json,
            Err(err) => {
                self.push_log(format!("cannot read camera properties: {err}"));
                return;
            }
        };

        if let Err(err) = self.session.ensure_root() {
            self.push_log(format!(
                "cannot create {}: {err}",
                self.session.root().display()
            ));
            return;
        }

        let path = self.session.root().join("camera-properties.json");
        match std::fs::write(&path, &json) {
            Ok(()) => self.push_log(format!(
                "wrote {} ({} bytes) - send this file to fill in the capability matrix",
                path.display(),
                json.len()
            )),
            Err(err) => self.push_log(format!("cannot write {}: {err}", path.display())),
        }
    }

    /// Says out loud why the shutter is greyed out. Silent disabled buttons are a
    /// support ticket waiting to happen.
    fn capture_gate_text(&self) -> String {
        match &self.info {
            None => "no camera connected".to_owned(),
            Some(info) => {
                let support = self.capabilities.support(info.id.as_str(), "capture");
                match support {
                    FeatureSupport::Verified => "capture verified on this body".to_owned(),
                    FeatureSupport::Unverified => {
                        "capture not tried on this body yet - if it works, say so".to_owned()
                    }
                    other => format!("shutter disabled: capture is {}", other.as_str()),
                }
            }
        }
    }

    /// The log, scrollable and copyable.
    ///
    /// It used to show the last eight lines and nothing else, which is no use when
    /// something has gone wrong: the cause has usually scrolled off, and the whole
    /// point of the log is to be sent to somebody who cannot see the machine.
    fn log_bar(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.label(egui::RichText::new("Log").strong());

            if ui
                .add_enabled(!self.log.is_empty(), egui::Button::new("Copy all"))
                .on_hover_text("Copies every line, for sending in a bug report")
                .clicked()
            {
                ui.ctx().copy_text(self.log.join("\n"));
            }

            if ui
                .add_enabled(!self.log.is_empty(), egui::Button::new("Clear"))
                .clicked()
            {
                self.log.clear();
            }

            ui.label(
                egui::RichText::new(format!("{} line(s), newest at the bottom", self.log.len()))
                    .weak(),
            );
        });

        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .stick_to_bottom(true)
            .show(ui, |ui| {
                for line in &self.log {
                    ui.label(egui::RichText::new(line).monospace().weak());
                }
            });
    }
}

impl TetherApp {
    /// Show the shot and nothing else, or come back.
    ///
    /// Both halves matter: hiding the panels is what makes it useful, and asking the
    /// window manager for real full screen is what makes it fill the screen rather than
    /// merely a large window.
    fn toggle_full_screen(&mut self, ctx: &egui::Context, on: bool) {
        self.full_screen = on;
        ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(on));
        self.push_log(if on {
            "full screen: press Escape or F to leave".to_owned()
        } else {
            "left full screen".to_owned()
        });
    }
}

impl eframe::App for TetherApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.drain_events();

        // Leaving full screen has to work from the keyboard: the buttons are hidden.
        let ctx = ui.ctx().clone();

        /*
         * A new photograph reached the screen: fill it, if that is what was asked for.
         *
         * Done here rather than where the picture was set, because the event handlers have no
         * `egui::Context` and asking for a viewport command needs one. It waits for the
         * picture rather than reacting to the shutter itself, so the screen never fills with
         * the previous shot while the new one is still crossing the wire.
         */
        if std::mem::take(&mut self.wants_full_screen)
            && self.full_screen_on_shutter
            && !self.full_screen
        {
            self.full_screen = true;
            ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(true));

            /*
             * Once, not once per photograph.
             *
             * Going through `toggle_full_screen` put "press Escape or F to leave" in the log
             * for every shot, which on a burst is dozens of identical lines — the noise this
             * project has spent three releases removing. Said once, it is an explanation; said
             * every time, it is a wall.
             */
            if !self.said_full_screen_note {
                self.said_full_screen_note = true;
                self.push_log(
                    "full screen: the screen fills with each shot; Escape or F comes back, \
                     and untick \"Show each shot full screen\" to stop it"
                        .to_owned(),
                );
            }
        }
        if self.full_screen && ctx.input(|input| input.key_pressed(egui::Key::Escape)) {
            self.toggle_full_screen(&ctx, false);
        }
        if !self.full_screen
            && self.photo.path().is_some()
            && ctx.input(|input| input.key_pressed(egui::Key::F))
        {
            self.toggle_full_screen(&ctx, true);
        }

        if self.full_screen {
            egui::CentralPanel::default().show(ui, |ui| {
                ui.horizontal(|ui| {
                    if ui.button("Leave full screen").clicked() {
                        let ctx = ui.ctx().clone();
                        self.toggle_full_screen(&ctx, false);
                    }
                    let name = self
                        .photo
                        .path()
                        .and_then(|path| {
                            path.file_name()
                                .map(|name| name.to_string_lossy().to_string())
                        })
                        .unwrap_or_else(|| "nothing".to_owned());
                    ui.label(egui::RichText::new(name).weak());
                });
                ui.separator();
                self.photo.ui(ui);
            });

            return;
        }

        egui::Panel::top("top").show(ui, |ui| self.top_bar(ui));
        if self.show_log {
            egui::Panel::bottom("log")
                .resizable(true)
                .default_size(220.0)
                .show(ui, |ui| self.log_bar(ui));
        }
        egui::Panel::right("side")
            .default_size(300.0)
            .show(ui, |ui| self.side_panel(ui));
        egui::Panel::bottom("shutter").show(ui, |ui| self.shutter_bar(ui));
        egui::CentralPanel::default().show(ui, |ui| self.central(ui));

        if !self.config.has_accepted_notices() {
            let ctx = ui.ctx().clone();
            self.show_notices(&ctx);
        }

        self.pump_card_listing();
        self.pump_after_shutter();
        self.pump_transfers();

        if self.is_connected() {
            // Live view arrives on a backend thread; keep the UI polling.
            ui.ctx().request_repaint_after(Duration::from_millis(16));
        }
    }
}

/// Whether a path we chose and a name the camera reported are the same file.
///
/// The SDK answers with the full path it wrote, not the file name it was given:
///
/// ```text
/// C:\Users\windo\...\captures\DSC07401.JPG finished, but we have no record of
/// asking for it
/// ```
///
/// Comparing the two directly therefore never matches, and the photograph sits in the
/// folder while the app reports failure. Both separators count as separators, and the
/// comparison ignores case, because Windows does.
fn same_file_name(path: &Path, reported: &str) -> bool {
    let ours = path
        .file_name()
        .map(|name| name.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    let theirs = reported
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or_default()
        .to_lowercase();

    !ours.is_empty() && ours == theirs
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A path as the app would hold it: built with this platform's separator, because
    /// `Path::file_name` only splits the separator the platform actually uses.
    ///
    /// The first version of these tests wrote `C:\\photos\\captures\\DSC07401.JPG` by hand.
    /// That passes on Windows and fails on Linux, where the whole string is one file name —
    /// and since CI ran only the camera crates, nothing noticed.
    fn ours() -> PathBuf {
        Path::new("photos").join("captures").join("DSC07401.JPG")
    }

    #[test]
    fn the_small_copy_is_named_after_the_photograph() {
        let root = std::path::Path::new("/captures");

        // A JPEG keeps its number and says what it is. The extension becomes .jpg because a
        // small copy is always a JPEG, whatever the original was.
        assert_eq!(
            small_copy_path(root, "DSC07463.JPG"),
            std::path::Path::new("/captures/DSC07463-small.jpg")
        );
        assert_eq!(
            small_copy_path(root, "DSC07463.ARW"),
            std::path::Path::new("/captures/DSC07463-small.jpg")
        );

        // A name with no extension still gets one.
        assert_eq!(
            small_copy_path(root, "DSC07463"),
            std::path::Path::new("/captures/DSC07463-small.jpg")
        );
    }

    #[test]
    fn a_long_path_keeps_the_part_that_identifies_it() {
        // Short enough: left exactly as it is.
        assert_eq!(elide("C:\\photos", 46), "C:\\photos");

        // Long: the drive at one end and the folder at the other are both still there, and
        // the whole thing fits.
        let long = "C:\\Users\\windo\\Downloads\\tether-app-0.2.0-windows-x86_64\\captures";
        let short = elide(long, 46);
        assert!(short.chars().count() <= 46, "still too long: {short}");
        assert!(short.starts_with("C:\\Users"), "got: {short}");
        assert!(
            short.ends_with("captures"),
            "the folder is the point: {short}"
        );
        assert!(short.contains('…'), "got: {short}");

        // Exactly the limit, and one over, to catch an off-by-one at the boundary.
        assert_eq!(elide("abcd", 4), "abcd");
        assert_eq!(elide("abcde", 4).chars().count(), 4);
    }

    #[test]
    fn eliding_a_path_does_not_break_a_character() {
        // Paths are not always ASCII, and slicing a String by bytes would panic here.
        let unicode = "/home/utilisateur/Тетради/写真/captures";
        let short = elide(unicode, 20);
        assert!(short.chars().count() <= 20, "got: {short}");
        assert!(short.ends_with("captures"), "got: {short}");
    }

    #[test]
    fn only_photographs_taken_after_connecting_are_fetched() {
        // The card as it was when the app connected. Nothing here is new, however the
        // listing is timed.
        let mark = Some("20261203120000".to_owned());
        assert!(!fetch_decision(&mark, "20261203115959", true));
        assert!(!fetch_decision(&mark, "20261203120000", true));

        // And a photograph taken afterwards is.
        assert!(fetch_decision(&mark, "20261203120001", true));
        assert!(fetch_decision(&mark, "20261203134512", true));
    }

    #[test]
    fn an_empty_first_listing_does_not_make_the_card_new() {
        /*
         * The bug this rule exists for.
         *
         * The app connects and lists before the camera has its contents ready, so the first
         * listing is empty. It then marked itself "baselined", and the next listing — the
         * whole card — looked like nothing but new photographs, so it fetched every one of
         * them. With no mark yet, nothing is new, whatever the timing.
         */
        assert!(!fetch_decision(&None, "20260101090000", false));
        assert!(!fetch_decision(&None, "20261203134512", true));
    }

    #[test]
    fn a_camera_that_reports_no_times_still_works() {
        // Nothing to compare, so the older rule applies — but only once a listing with
        // content has been seen, so the first one is still a baseline rather than a
        // shopping list.
        assert!(!fetch_decision(&None, "", false));
        assert!(fetch_decision(&None, "", true));
    }

    #[test]
    fn a_reported_full_path_matches_the_file_we_asked_for() {
        // The camera reports the path it wrote, in its own shape, in either direction of
        // slash. All three mean the file we asked for.
        assert!(same_file_name(&ours(), "DSC07401.JPG"));
        assert!(same_file_name(
            &ours(),
            "C:\\photos\\captures\\DSC07401.JPG"
        ));
        assert!(same_file_name(&ours(), "/photos/captures/DSC07401.JPG"));
    }

    #[test]
    fn the_comparison_ignores_case_because_windows_does() {
        assert!(same_file_name(&ours(), "dsc07401.jpg"));
    }

    #[test]
    fn a_different_photograph_does_not_match() {
        assert!(!same_file_name(&ours(), "DSC07402.JPG"));
        assert!(!same_file_name(&ours(), ""));
        // A name that is only a folder must not match by accident.
        assert!(!same_file_name(&ours(), "captures\\"));
    }
}
