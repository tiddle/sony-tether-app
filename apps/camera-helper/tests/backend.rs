//! The client backend, driving the real helper over its pipe.
//!
//! CI has no Sony SDK, so the useful half is that `HelperBackend` implements the trait the
//! app sees, survives the helper reporting a missing SDK, and turns every camera command
//! into a clean error rather than a hang.

use std::time::{Duration, Instant};

use backend_helper::HelperBackend;
use camera_core::{BackendEvent, CameraBackend};

const BUDGET: Duration = Duration::from_secs(20);

/// The helper, with the SDK search pointed at nothing so "no SDK" is the answer on every
/// machine.
fn backend() -> HelperBackend {
    HelperBackend::with_env(
        env!("CARGO_BIN_EXE_camera-helper"),
        &[
            ("TETHER_SDK_DIR", "/nonexistent/sdk-for-the-backend-test"),
            (
                "TETHER_CONFIG",
                "/nonexistent/tether-for-the-backend-test.toml",
            ),
        ],
    )
}

#[test]
fn the_backend_reports_a_missing_sdk_and_stays_answerable() {
    let mut backend = backend();
    let (events, from_backend) = std::sync::mpsc::channel();

    backend
        .connect(events)
        .expect("connect should start the helper and return");

    // The missing SDK arrives as an error event, exactly as it would in-process.
    let deadline = Instant::now() + BUDGET;
    let mut saw_error = false;
    while Instant::now() < deadline && !saw_error {
        let remaining = deadline.saturating_duration_since(Instant::now());
        match from_backend.recv_timeout(remaining) {
            Ok(BackendEvent::Error(_)) => saw_error = true,
            Ok(_) => {}
            Err(err) => panic!("no error within the budget: {err}"),
        }
    }
    assert!(saw_error, "the helper should report the missing SDK");

    // Camera commands now fail through the trait rather than blocking, and disconnect is
    // still safe to call.
    assert!(
        backend.list_contents().is_err(),
        "listing without a camera should be an error"
    );
    assert!(
        backend.properties_json().is_err(),
        "properties without a camera should be an error"
    );
    backend.disconnect().expect("disconnect is safe");
}
