//! The supervisor's tests: spawn the fake helper, kill it, and spawn a replacement.
//!
//! This is the part of M3 that CI can run, because it needs no camera and no SDK. What it
//! proves is the claim the whole milestone rests on: a helper that dies is noticed, and the
//! app can carry on with a new one.

use std::time::Duration;

use backend_helper::{FromHelper, HelperProcess};
use camera_ipc::{Command, Event};

const BUDGET: Duration = Duration::from_secs(10);

fn fake(mode: &str) -> HelperProcess {
    let args: Vec<&str> = if mode.is_empty() {
        Vec::new()
    } else {
        vec![mode]
    };
    HelperProcess::spawn(env!("CARGO_BIN_EXE_fake-camera-helper"), &args)
        .expect("the fake helper should start")
}

fn handshake(process: &mut HelperProcess) {
    process
        .handshake(BUDGET)
        .expect("the fake helper should say ready");
}

#[test]
fn a_healthy_helper_says_ready_and_answers_a_ping() {
    let mut process = fake("");
    handshake(&mut process);
    assert!(process.ping(1, BUDGET), "a healthy helper answers a ping");
}

#[test]
fn a_helper_that_dies_is_reported_stopped() {
    let mut process = fake("");
    handshake(&mut process);

    process.kill().expect("kill the fake helper");
    match process.recv_timeout(BUDGET) {
        Ok(FromHelper::Stopped(_)) => {}
        other => panic!("expected the helper to be reported stopped, got {other:?}"),
    }
}

#[test]
fn a_replacement_can_be_spawned_after_the_first_dies() {
    let mut first = fake("");
    handshake(&mut first);
    first.kill().expect("kill the first helper");
    let _ = first.recv_timeout(BUDGET);

    // The app's answer to a dead helper: start another one.
    let mut second = fake("");
    handshake(&mut second);
    assert!(second.ping(2, BUDGET), "the replacement should work");
}

#[test]
fn a_helper_that_crashes_on_connect_is_not_reported_connected() {
    let mut process = fake("die-on-connect");
    handshake(&mut process);

    process
        .send(&Command::Connect { request: 1 })
        .expect("ask the fake helper to connect");

    let mut connected = false;
    loop {
        match process.recv_timeout(BUDGET) {
            Ok(FromHelper::Event(Event::Connected(_))) => connected = true,
            Ok(FromHelper::Stopped(_)) => break,
            Ok(_) => continue,
            Err(err) => panic!("no word from the helper within the budget: {err}"),
        }
    }
    assert!(
        !connected,
        "a helper that crashed must never look connected"
    );
}

#[test]
fn a_helper_that_ignores_a_ping_is_found_unresponsive() {
    let mut process = fake("ignore-ping");
    handshake(&mut process);
    assert!(
        !process.ping(1, Duration::from_millis(400)),
        "a ping with no pong is a failure, not a wait"
    );
}

#[test]
fn a_helper_speaking_another_protocol_is_refused() {
    let mut process = fake("");
    process
        .send(&Command::Hello { protocol: 999 })
        .expect("send a version the helper does not speak");
    match process.recv_timeout(BUDGET) {
        Ok(FromHelper::Stopped(_)) => {}
        other => panic!("expected the helper to close, got {other:?}"),
    }
}
