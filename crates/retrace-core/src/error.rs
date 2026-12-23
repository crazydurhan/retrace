use thiserror::Error;

/// Canonical error type shared across all Retrace workspace crates.
#[derive(Debug, Error)]
pub enum RetraceError {
    /// Feature is intentionally stubbed in V1 and scheduled on the mandatory V1.1 roadmap.
    #[error("{0} is deferred to Retrace V1.1 (see docs/ROADMAP.md)")]
    DeferredToV1_1(&'static str),

    /// Graphics device was removed, reset, or invalidated (`DXGI_ERROR_DEVICE_REMOVED` / `ACCESS_LOST`).
    #[error("graphics device lost or reset")]
    DeviceLost,

    /// Global hotkey could not be registered because another application already owns it.
    #[error("global hotkey '{0}' is already registered by another application")]
    HotkeyConflict(String),

    /// Replay ring buffer does not yet contain an IDR keyframe to anchor a playable clip.
    #[error("no IDR keyframe available in replay buffer")]
    NoKeyframeAvailable,

    /// Caller passed an invalid argument, range, or path.
    #[error("invalid argument: {0}")]
    InvalidArgument(String),

    /// Screen capture, HDR tone-mapping, or monitor enumeration failure.
    #[error("capture error: {0}")]
    Capture(String),

    /// Video encoder initialization, configuration, or frame submission failure.
    #[error("encoder error: {0}")]
    Encoder(String),

    /// Audio capture, routing, mixing, or audio encoding failure.
    #[error("audio error: {0}")]
    Audio(String),

    /// Media muxing, decoding, trimming, or thumbnailing failure.
    #[error("media error: {0}")]
    Media(String),

    /// Clip gallery database or indexing failure.
    #[error("gallery error: {0}")]
    Gallery(String),

    /// Inter-process communication framing or transport failure.
    #[error("ipc error: {0}")]
    Ipc(String),

    /// Configuration parsing, validation, or persistence failure.
    #[error("configuration error: {0}")]
    Config(String),

    /// Requested capability is unsupported on the current OS or hardware.
    #[error("unsupported platform capability: {0}")]
    Unsupported(String),

    /// Underlying filesystem or OS I/O error.
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
}

/// Convenience result alias using [`RetraceError`].
pub type RetraceResult<T> = Result<T, RetraceError>;
