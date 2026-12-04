//! The file name of the shim this project builds against Sony's SDK.
//!
//! One definition, used by `backend-sdk` (which loads the shim at runtime) and by
//! `xtask` (which puts it in the package and writes the manifest that lists it). They
//! used to spell the name out separately, so a rename could update one and miss the
//! other, and the result would be a package whose loader cannot find its own shim.
//!
//! The name still has to match what `crates/backend-sdk/native/CMakeLists.txt`
//! produces. That is the C++ build's own output name and cannot be read from here;
//! the comment there points back at this file.

/// The shim, as it is named on the platform this is compiled for.
pub const SHIM_FILE: &str = if cfg!(windows) {
    "tether_sdk_shim.dll"
} else if cfg!(target_os = "macos") {
    "libtether_sdk_shim.dylib"
} else {
    "libtether_sdk_shim.so"
};
