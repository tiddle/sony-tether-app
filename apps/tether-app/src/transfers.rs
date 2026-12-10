//! The copies waiting for the camera, and the one worker that runs them.
//!
//! This is the first piece of the `TetherApp` refactor (#9) to leave `ui.rs`. The ordering
//! rule — one transfer at a time, previews before originals — used to be spread through
//! the window code and could only be checked by hand on a camera. It is here now, with
//! tests that need no window and no hardware.
//!
//! What stays in `ui.rs` for now is the bookkeeping around it: which content ids are in
//! flight, how many times a transfer has been retried, and when to pause. Moving that here
//! is the next slice.

use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, Sender};
use std::time::{Duration, Instant};

use camera_core::{BackendEvent, CapturedImage};

/// One transfer waiting to be started.
///
/// Holds everything the worker needs, because starting a transfer happens on another
/// thread: what to fetch, where it goes, and whether it is the small copy.
pub(crate) struct Queued {
    pub(crate) image: CapturedImage,
    pub(crate) dest: PathBuf,
    pub(crate) preview: bool,
    /// Not before this moment. A first attempt has none, so a shot's preview starts at once;
    /// a retry waits, so a camera that is busy is not hammered.
    pub(crate) not_before: Option<Instant>,
}

impl Queued {
    fn ready(&self, now: Instant) -> bool {
        self.not_before.map(|at| at <= now).unwrap_or(true)
    }
}

/// What the worker did with a transfer it was asked to start.
pub(crate) enum PullOutcome {
    Started(Queued),
    Failed {
        queued: Queued,
        message: String,
        /// The SDK code, read in the worker while it is still the last one.
        code: i32,
    },
}

/// One piece of work for the transfer worker.
pub(crate) enum Job {
    /// Fetch one capture, the small copy or the original.
    Transfer(Queued),
    /// Fetch the camera's own preview of the shot just taken.
    PostView { size: u64 },
}

/// The transfers waiting to be started, in the order they will run.
///
/// Previews first, and an original may not jump ahead of a preview that is waiting. That is
/// the whole of "previews have priority": not a thread priority, which would do nothing on
/// a link that is already saturated, but an order.
#[derive(Default)]
pub(crate) struct TransferQueue {
    previews: VecDeque<Queued>,
    originals: VecDeque<Queued>,
}

impl TransferQueue {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    pub(crate) fn push_preview(&mut self, queued: Queued) {
        self.previews.push_back(queued);
    }

    pub(crate) fn push_original(&mut self, queued: Queued) {
        self.originals.push_back(queued);
    }

    /// For something somebody just pressed a button for: it goes before whatever is waiting
    /// in its own queue, but still behind a preview.
    pub(crate) fn push_original_front(&mut self, queued: Queued) {
        self.originals.push_front(queued);
    }

    /// The next transfer that may start now, if any.
    pub(crate) fn next_ready(&mut self, now: Instant) -> Option<Queued> {
        match self.previews.front() {
            Some(front) if front.ready(now) => self.previews.pop_front(),
            Some(_) => None,
            None => match self.originals.front() {
                Some(front) if front.ready(now) => self.originals.pop_front(),
                _ => None,
            },
        }
    }

    /// Drop everything waiting. Used when the session ends.
    pub(crate) fn clear(&mut self) {
        self.previews.clear();
        self.originals.clear();
    }

    /// Stop asking for small copies, keeping the originals that are already queued.
    pub(crate) fn clear_previews(&mut self) {
        self.previews.clear();
    }
}

/// The one thread that talks to the camera for copies.
///
/// There used to be a thread per transfer, which on a burst is a thread per shot. The
/// worker runs them in order, which is also the one-transfer-at-a-time rule, and it stops
/// when the queue is dropped.
pub(crate) fn spawn_transfer_worker(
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

/// How many times a transfer is retried before the app gives up on it.
#[derive(Default)]
pub(crate) struct RetryCounter {
    counts: HashMap<(u64, bool), u32>,
}

impl RetryCounter {
    /// After this many attempts, the photograph is left on the card and the app says so.
    pub(crate) const MAX_ATTEMPTS: u32 = 6;

    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// Record an attempt. `None` means it is time to give up.
    pub(crate) fn attempt(&mut self, handle: u64, preview: bool) -> Option<u32> {
        let count = self.counts.entry((handle, preview)).or_insert(0);
        *count += 1;
        (*count <= Self::MAX_ATTEMPTS).then_some(*count)
    }

    pub(crate) fn clear(&mut self) {
        self.counts.clear();
    }
}

/// The pause after the camera refuses several transfers in a row.
///
/// `GetContentsDataDisable` means "not now": the camera is in a menu, or still writing the
/// last file. Retrying at once produced a queue that grew faster than it drained and a log
/// that buried the reason under its own noise.
pub(crate) struct TransferPause {
    refusals: u32,
    until: Option<Instant>,
}

impl TransferPause {
    const REFUSALS_BEFORE_PAUSING: u32 = 3;
    const PAUSE: Duration = Duration::from_secs(10);

    pub(crate) fn new() -> Self {
        Self {
            refusals: 0,
            until: None,
        }
    }

    /// A "not now" refusal arrived. True when this one starts the pause.
    pub(crate) fn note_refusal(&mut self, now: Instant) -> bool {
        self.refusals += 1;
        if self.refusals < Self::REFUSALS_BEFORE_PAUSING || self.until.is_some() {
            return false;
        }
        self.until = Some(now + Self::PAUSE);
        true
    }

    /// A failure that is not "not now" breaks the streak.
    pub(crate) fn note_other(&mut self) {
        self.refusals = 0;
    }

    pub(crate) fn is_paused(&self, now: Instant) -> bool {
        self.until.is_some_and(|until| now < until)
    }

    /// Clear a finished pause. True when it just ended, so the app can say so once.
    pub(crate) fn take_finished(&mut self, now: Instant) -> bool {
        if self.until.is_some_and(|until| now >= until) {
            self.until = None;
            self.refusals = 0;
            true
        } else {
            false
        }
    }

    pub(crate) fn reset(&mut self) {
        self.refusals = 0;
        self.until = None;
    }
}

/// What a refused small copy did to the policy.
pub(crate) enum PreviewRefusal {
    /// Counted; the app keeps asking.
    Counted,
    /// This one reached the threshold, so stop asking for small copies.
    GiveUp,
    /// The app had already stopped; nothing new to say.
    AlreadyOff,
}

/// Stops the app asking for a small copy a camera will never produce.
///
/// One refusal means nothing: the camera is busy. Every photograph being refused means this
/// body, in this mode, will not produce one, and asking six times per shot for ever wastes
/// the transfer window and fills the log with a question that has been answered. Reset on
/// connecting, because another mode may answer differently.
pub(crate) struct PreviewPolicy {
    refusals: u32,
    available: bool,
}

impl PreviewPolicy {
    const REFUSALS_BEFORE_GIVING_UP: u32 = 3;

    pub(crate) fn new() -> Self {
        Self {
            refusals: 0,
            available: true,
        }
    }

    pub(crate) fn is_available(&self) -> bool {
        self.available
    }

    pub(crate) fn note_refusal(&mut self) -> PreviewRefusal {
        if !self.available {
            return PreviewRefusal::AlreadyOff;
        }
        self.refusals += 1;
        if self.refusals < Self::REFUSALS_BEFORE_GIVING_UP {
            return PreviewRefusal::Counted;
        }
        self.available = false;
        PreviewRefusal::GiveUp
    }

    pub(crate) fn reset(&mut self) {
        self.refusals = 0;
        self.available = true;
    }
}

/// How long a transfer may run before its slot is freed.
///
/// A transfer that never reports finishing must not stop the queue for ever; the camera is
/// not obliged to say, and a stale slot would stall everything behind it.
#[derive(Default)]
pub(crate) struct TransferWatchdog {
    started: Option<Instant>,
}

impl TransferWatchdog {
    const TIMEOUT: Duration = Duration::from_secs(30);

    pub(crate) fn new() -> Self {
        Self::default()
    }

    pub(crate) fn started(&mut self, now: Instant) {
        self.started = Some(now);
    }

    pub(crate) fn is_running(&self) -> bool {
        self.started.is_some()
    }

    pub(crate) fn clear(&mut self) {
        self.started = None;
    }

    /// True when the transfer has run too long, and the slot has been freed.
    pub(crate) fn expired(&mut self, now: Instant) -> bool {
        if self
            .started
            .is_some_and(|started| now.duration_since(started) >= Self::TIMEOUT)
        {
            self.started = None;
            true
        } else {
            false
        }
    }
}

/// Whether a path we chose and a name the camera reported are the same file.
///
/// The SDK answers with the full path it wrote, not the file name it was given, so
/// comparing the two directly never matches and the photograph sits in the folder while the
/// app reports failure. Both separators count, and the comparison ignores case because
/// Windows does.
pub(crate) fn same_file_name(path: &Path, reported: &str) -> bool {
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

/// The copies that have been asked for and not yet reported finished.
#[derive(Default)]
pub(crate) struct InFlight {
    previews: HashMap<u64, PathBuf>,
    originals: HashMap<u64, PathBuf>,
}

impl InFlight {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    pub(crate) fn start_preview(&mut self, handle: u64, dest: PathBuf) {
        self.previews.insert(handle, dest);
    }

    pub(crate) fn start_original(&mut self, handle: u64, dest: PathBuf) {
        self.originals.insert(handle, dest);
    }

    /// The preview whose name matches what the camera reported, taken out of the list.
    pub(crate) fn take_preview_matching(&mut self, reported: &str) -> Option<(u64, PathBuf)> {
        take_matching(&mut self.previews, reported)
    }

    /// The original whose name matches what the camera reported.
    ///
    /// When no name matches, the camera may have used a name of its own, so any original
    /// that is already a file on disk is taken instead. A download that worked but was not
    /// recognised is worse than one that failed: the photograph is there and the app says it
    /// is not.
    pub(crate) fn take_original_matching(&mut self, reported: &str) -> Option<(u64, PathBuf)> {
        take_matching(&mut self.originals, reported).or_else(|| {
            let handle = self
                .originals
                .iter()
                .find(|(_, path)| path.is_file())
                .map(|(handle, _)| *handle)?;
            self.originals.remove_entry(&handle)
        })
    }

    /// Forget the originals. Used when the session ends.
    pub(crate) fn clear_originals(&mut self) {
        self.originals.clear();
    }
}

fn take_matching(map: &mut HashMap<u64, PathBuf>, reported: &str) -> Option<(u64, PathBuf)> {
    let handle = map
        .iter()
        .find(|(_, path)| same_file_name(path, reported))
        .map(|(handle, _)| *handle)?;
    map.remove_entry(&handle)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ours() -> PathBuf {
        Path::new("photos").join("captures").join("DSC07401.JPG")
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

    #[test]
    fn a_finished_preview_is_found_by_the_name_the_camera_reports() {
        let mut flights = InFlight::new();
        flights.start_preview(1, PathBuf::from("photos").join("DSC07401-small.jpg"));

        let taken = flights.take_preview_matching("C:\\photos\\DSC07401-small.jpg");
        assert_eq!(taken.unwrap().0, 1);
        assert!(
            flights
                .take_preview_matching("DSC07401-small.jpg")
                .is_none(),
            "taking it removes it"
        );
    }

    #[test]
    fn an_original_named_by_the_camera_is_found_by_its_name() {
        let mut flights = InFlight::new();
        flights.start_original(2, PathBuf::from("photos").join("DSC07402.ARW"));

        assert_eq!(flights.take_original_matching("DSC07402.ARW").unwrap().0, 2);
        assert!(flights.take_original_matching("DSC07402.ARW").is_none());
    }

    #[test]
    fn an_original_the_camera_renamed_is_found_on_disk() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("whatever.jpg");
        std::fs::write(&path, b"x").unwrap();

        let mut flights = InFlight::new();
        flights.start_original(3, path);

        // The reported name matches nothing, but the file is there; that is the fallback.
        let taken = flights.take_original_matching("a-name-we-never-asked-for");
        assert_eq!(taken.unwrap().0, 3);
        assert!(
            flights
                .take_original_matching("a-name-we-never-asked-for")
                .is_none()
        );
    }

    #[test]
    fn an_original_that_is_not_on_disk_is_not_taken_by_the_fallback() {
        let mut flights = InFlight::new();
        flights.start_original(4, PathBuf::from("nowhere").join("DSC0004.ARW"));
        assert!(flights.take_original_matching("another-name").is_none());
    }

    #[test]
    fn a_transfer_is_retried_a_few_times_then_left_alone() {
        let mut retries = RetryCounter::new();
        for expected in 1..=RetryCounter::MAX_ATTEMPTS {
            assert_eq!(retries.attempt(7, true), Some(expected));
        }
        assert_eq!(retries.attempt(7, true), None, "the next attempt gives up");

        // Each capture has its own count, and a preview and an original count apart.
        assert_eq!(retries.attempt(8, true), Some(1));
        assert_eq!(retries.attempt(7, false), Some(1));
    }

    #[test]
    fn three_refusals_in_a_row_pause_the_transfers() {
        let mut pause = TransferPause::new();
        let now = Instant::now();
        assert!(!pause.note_refusal(now));
        assert!(!pause.note_refusal(now));
        assert!(pause.note_refusal(now), "the third refusal pauses");
        assert!(pause.is_paused(now));
        assert!(!pause.take_finished(now), "the pause is not over yet");

        let later = now + Duration::from_secs(11);
        assert!(pause.take_finished(later), "the pause ends");
        assert!(!pause.is_paused(later));
    }

    #[test]
    fn a_failure_that_is_not_not_now_breaks_the_streak() {
        let mut pause = TransferPause::new();
        let now = Instant::now();
        pause.note_refusal(now);
        pause.note_refusal(now);
        pause.note_other();
        assert!(!pause.note_refusal(now), "the count started again");
    }

    #[test]
    fn a_pause_does_not_extend_itself() {
        let mut pause = TransferPause::new();
        let now = Instant::now();
        pause.note_refusal(now);
        pause.note_refusal(now);
        assert!(pause.note_refusal(now));
        assert!(!pause.note_refusal(now), "already paused");
    }

    #[test]
    fn a_camera_that_never_makes_a_small_copy_is_left_alone() {
        let mut policy = PreviewPolicy::new();
        assert!(policy.is_available());
        assert!(matches!(policy.note_refusal(), PreviewRefusal::Counted));
        assert!(matches!(policy.note_refusal(), PreviewRefusal::Counted));
        assert!(matches!(policy.note_refusal(), PreviewRefusal::GiveUp));
        assert!(!policy.is_available());
        assert!(matches!(policy.note_refusal(), PreviewRefusal::AlreadyOff));

        policy.reset();
        assert!(policy.is_available(), "a new connection asks again");
    }

    #[test]
    fn the_watchdog_frees_a_slot_that_never_reports_back() {
        let mut watchdog = TransferWatchdog::new();
        assert!(!watchdog.is_running());
        let now = Instant::now();
        watchdog.started(now);
        assert!(watchdog.is_running());
        assert!(!watchdog.expired(now));
        assert!(watchdog.expired(now + Duration::from_secs(31)));
        assert!(!watchdog.is_running(), "the slot was freed");
    }

    fn queued(name: &str, preview: bool, not_before: Option<Instant>) -> Queued {
        Queued {
            image: CapturedImage {
                handle: 1,
                filename_hint: name.to_owned(),
                size_bytes: 0,
                captured: String::new(),
            },
            dest: PathBuf::from(name),
            preview,
            not_before,
        }
    }

    #[test]
    fn previews_go_before_originals() {
        let mut queue = TransferQueue::new();
        queue.push_original(queued("a.ARW", false, None));
        queue.push_preview(queued("a-small.jpg", true, None));

        let now = Instant::now();
        assert!(queue.next_ready(now).unwrap().preview);
        assert!(!queue.next_ready(now).unwrap().preview);
    }

    #[test]
    fn an_original_never_jumps_a_waiting_preview() {
        let mut queue = TransferQueue::new();
        // The preview is not ready yet; an original that is ready must still wait.
        let later = Instant::now() + std::time::Duration::from_secs(5);
        queue.push_preview(queued("a-small.jpg", true, Some(later)));
        queue.push_original(queued("a.ARW", false, None));

        assert!(queue.next_ready(Instant::now()).is_none());
        // Once the preview is due, it goes first, as it should.
        assert!(queue.next_ready(later).unwrap().preview);
    }

    #[test]
    fn a_retry_waits_until_its_time() {
        let mut queue = TransferQueue::new();
        let later = Instant::now() + std::time::Duration::from_secs(2);
        queue.push_original(queued("a.ARW", false, Some(later)));

        assert!(queue.next_ready(Instant::now()).is_none());
        assert!(queue.next_ready(later).is_some());
    }

    #[test]
    fn a_pressed_button_goes_to_the_front_of_its_queue() {
        let mut queue = TransferQueue::new();
        queue.push_original(queued("first.ARW", false, None));
        queue.push_original_front(queued("pressed.ARW", false, None));

        let now = Instant::now();
        assert_eq!(
            queue.next_ready(now).unwrap().image.filename_hint,
            "pressed.ARW"
        );
        assert_eq!(
            queue.next_ready(now).unwrap().image.filename_hint,
            "first.ARW"
        );
    }

    #[test]
    fn clearing_previews_keeps_the_originals() {
        let mut queue = TransferQueue::new();
        queue.push_preview(queued("a-small.jpg", true, None));
        queue.push_original(queued("a.ARW", false, None));
        queue.clear_previews();

        let now = Instant::now();
        assert!(!queue.next_ready(now).unwrap().preview);
        assert!(queue.next_ready(now).is_none());
    }
}
