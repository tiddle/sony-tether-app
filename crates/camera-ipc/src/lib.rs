//! The wire between the app and the camera helper.
//!
//! M3 moves Sony's SDK into a child process; see `docs/m3-isolation.md`. This crate is the
//! contract between the two sides: a frame on the pipe, and the messages inside it. It
//! knows nothing about Sony's SDK and nothing about the window, so both sides and the tests
//! can use it.

pub mod frame;
pub mod message;

pub use frame::{Kind, MAX_FRAME, read_frame, write_frame};
pub use message::{Command, Event, PROTOCOL_VERSION};
