//! Integration test against a real SDK directory.
//!
//! Skipped unless `TETHER_TEST_SDK_DIR` points at a directory holding the shim
//! and Sony's runtime libraries, because CI has neither. On a development machine
//! it is the cheapest proof that the ABI works:
//!
//! ```text
//! TETHER_TEST_SDK_DIR=~/sony-crsdk/linux-sdk cargo test -p backend-sdk -- --nocapture
//! ```
//!
//! Enumeration is expected to find nothing unless a camera is attached and in
//! Remote Shooting mode. Finding nothing is a pass: the point is that the shim loads,
//! initialises, and returns.

use std::path::Path;

use backend_sdk::{ffi, loader};

fn sdk_dir() -> Option<std::path::PathBuf> {
    let dir = std::env::var_os("TETHER_TEST_SDK_DIR")?;
    let dir = std::path::PathBuf::from(dir);
    if dir.is_dir() { Some(dir) } else { None }
}

#[test]
fn shim_loads_and_answers() {
    let Some(dir) = sdk_dir() else {
        eprintln!("skipping: set TETHER_TEST_SDK_DIR to a directory holding the shim");
        return;
    };

    let shim = ffi::load(&dir).expect("the shim should load");
    shim.init().expect("SCRSDK::Init should succeed");

    let cameras = shim.cameras(2).expect("enumeration should not fail");
    println!("cameras found: {}", cameras.len());
    for camera in &cameras {
        println!(
            "  [{}] {} / {} on {}",
            camera.index, camera.model, camera.name, camera.connection
        );
        assert!(!camera.model.is_empty(), "a camera must report a model");
    }

    shim.release();
}

#[test]
fn a_directory_without_the_shim_is_reported_clearly() {
    let empty = std::env::temp_dir().join("tether-shim-missing-test");
    let _ = std::fs::create_dir_all(&empty);

    // The process-wide shim may already be loaded by another test, in which case
    // loading is a no-op by design.
    if ffi::loaded().is_some() {
        return;
    }

    let message = match ffi::load(&empty) {
        Ok(_) => panic!("an empty directory must not produce a shim"),
        Err(error) => error.to_string(),
    };
    assert!(
        message.contains("cannot load the SDK shim"),
        "unhelpful message: {message}"
    );
    assert!(
        message.contains(ffi::shim_file_name()),
        "the message should name the file it wanted: {message}"
    );
}

#[test]
fn the_manifest_check_rejects_a_directory_with_no_manifest() {
    let empty = std::env::temp_dir().join("tether-manifest-missing-test");
    let _ = std::fs::create_dir_all(&empty);

    let error = loader::SdkLocation::from_dir(&empty).expect_err("no manifest, no SDK");
    assert!(error.to_string().contains("manifest"), "{error}");
}

#[test]
fn shim_directory_from_env_wins() {
    let Some(dir) = sdk_dir() else {
        return;
    };

    // The loader's own search order is tested in the library; here we only prove
    // the directory the test was pointed at is one the loader would accept when
    // it carries a manifest.
    if dir.join(loader::MANIFEST_NAME).is_file() {
        let location = loader::SdkLocation::from_dir(Path::new(&dir)).expect("manifest is valid");
        assert_eq!(location.dir(), dir);
    }
}
