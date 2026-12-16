//! The real helper, started and spoken to over its pipe.
//!
//! CI has no Sony SDK, so the interesting half is that the helper starts, handshakes,
//! answers a ping, accepts a connect, and reports the missing SDK as an event rather than
//! hanging. The point is that the helper is a real process speaking the real protocol;
//! hardware testing comes later.

use std::time::{Duration, Instant};

use backend_helper::{FromHelper, HelperProcess};
use camera_ipc::{Command, Event};

const BUDGET: Duration = Duration::from_secs(20);

/// Start the helper with the SDK search pointed at nothing, so "no SDK" is the answer on
/// every machine, whatever is installed.
fn helper() -> HelperProcess {
    HelperProcess::spawn_with_env(
        env!("CARGO_BIN_EXE_camera-helper"),
        &[],
        &[
            ("TETHER_SDK_DIR", "/nonexistent/sdk-for-the-helper-test"),
            (
                "TETHER_CONFIG",
                "/nonexistent/tether-for-the-helper-test.toml",
            ),
        ],
    )
    .expect("the helper should start")
}

#[test]
fn the_helper_handshakes_pings_and_explains_a_missing_sdk() {
    let mut helper = helper();

    helper
        .handshake(BUDGET)
        .expect("the helper should say ready");
    assert!(helper.ping(1, BUDGET), "a healthy helper answers a ping");

    helper
        .send(&Command::Connect { request: 2 })
        .expect("ask the helper to connect");

    /*
     * `Connect` returns as soon as the attempt starts, so `Ok` arrives at once and the
     * missing SDK follows as an error event. They may arrive in either order; both are
     * expected.
     */
    let deadline = Instant::now() + BUDGET;
    let (mut saw_ok, mut saw_error) = (false, false);
    while Instant::now() < deadline && !(saw_ok && saw_error) {
        let remaining = deadline.saturating_duration_since(Instant::now());
        match helper.recv_timeout(remaining) {
            Ok(FromHelper::Event(Event::Ok { request: 2 })) => saw_ok = true,
            Ok(FromHelper::Event(Event::Error(_))) => saw_error = true,
            Ok(_) => {}
            Err(err) => panic!("the helper did not answer in time: {err}"),
        }
    }

    assert!(saw_ok, "connect should be accepted, not blocked");
    assert!(
        saw_error,
        "the missing SDK should be reported as an event, not a hang"
    );
}
