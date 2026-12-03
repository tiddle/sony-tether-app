use thiserror::Error;

/// Everything that can go wrong at the boundary between the app and a camera.
#[derive(Debug, Error)]
pub enum TetherError {
    /// The build did not find Sony's SDK. The stub backend returns this.
    #[error("the Sony Camera Remote SDK is not configured: set SONY_SDK_ROOT and rebuild")]
    SdkNotConfigured,

    /// A code path that exists but is not written yet. Carries where it stopped.
    #[error("not implemented yet: {0}")]
    Unimplemented(&'static str),

    /// A command arrived while no camera was connected.
    #[error("no camera is connected")]
    NotConnected,

    /// No body was found on any transport.
    #[error("no camera found")]
    NotFound,

    /// The camera rejected a command or reported a failure.
    #[error("camera reported: {0}")]
    Camera(String),

    /// The camera itself refused the connection while it was being made, and said so
    /// through a callback rather than through the call's return value.
    ///
    /// Its own variant because the right response is different: trying another connection
    /// mode cannot fix it, and the code is enough to explain what to check. A rejected
    /// wireless password arrives this way, and it is worth saying so in a sentence rather
    /// than printing `0x00008216`.
    #[error("the camera refused the connection (0x{code:08X})")]
    CameraRefused { code: i32 },

    /// The connection itself failed: USB, network, or the session layer.
    #[error("transport error: {0}")]
    Transport(String),

    /// A local configuration or data file is wrong.
    #[error("configuration error: {0}")]
    Config(String),

    /// Setup the user has to fix: missing SDK, missing driver, camera not in the
    /// right mode. The message is written to be shown as-is, so it should say
    /// what to do rather than what failed.
    #[error("{0}")]
    Setup(String),

    /// Writing to the local disk failed.
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
}

pub type Result<T> = std::result::Result<T, TetherError>;
