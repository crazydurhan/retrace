use std::io::ErrorKind;

use thiserror::Error;

use crate::i18n::tr;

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

    /// A clip was asked for while nothing is recorded.
    #[error("recording is off")]
    NotRecording,

    /// The user stopped the operation.
    #[error("cancelled")]
    Cancelled,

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

impl RetraceError {
    /// Machine-readable name of what went wrong. It travels with the text over IPC.
    pub fn code(&self) -> &'static str {
        match self {
            Self::NoKeyframeAvailable => "NO_KEYFRAME",
            Self::NotRecording => "NOT_RECORDING",
            Self::Cancelled => "CANCELLED",
            Self::InvalidArgument(_) => "INVALID_ARGUMENT",
            Self::Config(_) => "INVALID_CONFIG",
            Self::HotkeyConflict(_) => "HOTKEY_CONFLICT",
            Self::Media(_) => "MEDIA_ERROR",
            Self::Gallery(_) => "GALLERY_ERROR",
            Self::Capture(_) => "CAPTURE_ERROR",
            Self::Encoder(_) => "ENCODER_ERROR",
            Self::Audio(_) => "AUDIO_ERROR",
            Self::Unsupported(_) => "UNSUPPORTED",
            Self::DeferredToV1_1(_) => "DEFERRED_TO_V1_1",
            Self::DeviceLost => "DEVICE_LOST",
            Self::Ipc(_) => "IPC_ERROR",
            Self::Io(err) => match err.kind() {
                ErrorKind::StorageFull | ErrorKind::QuotaExceeded => "DISK_FULL",
                ErrorKind::NotFound => "NOT_FOUND",
                _ if in_use(err) => "FILE_IN_USE",
                ErrorKind::PermissionDenied | ErrorKind::ReadOnlyFilesystem => "NO_ACCESS",
                _ => "IO_ERROR",
            },
        }
    }

    /// What went wrong and what to do about it, for people. [`ToString`] is for logs.
    pub fn explain(&self) -> String {
        match self {
            Self::NoKeyframeAvailable => tr(
                "Nothing is recorded yet. Wait a few seconds and try again.",
                "Henüz kayıt yok. Birkaç saniye bekleyip yeniden dene.",
            )
            .to_string(),
            Self::NotRecording => tr(
                "Recording is off, so there is nothing to save. Start recording first.",
                "Kayıt kapalı, kaydedilecek bir şey yok. Önce kaydı başlat.",
            )
            .to_string(),
            Self::Cancelled => tr("Cancelled.", "İptal edildi.").to_string(),
            Self::HotkeyConflict(key) => crate::tr!(
                "Another program uses {key}. Choose another shortcut in Settings.",
                "{key} tuşunu başka bir program kullanıyor. Ayarlar'dan başka bir kısayol seç.",
            ),
            Self::DeviceLost => tr(
                "The graphics card was reset. Recording continues by itself.",
                "Ekran kartı sıfırlandı. Kayıt kendiliğinden devam eder.",
            )
            .to_string(),
            Self::Capture(detail) => crate::tr!(
                "The screen cannot be recorded: {detail}",
                "Ekran kaydedilemiyor: {detail}",
            ),
            Self::Encoder(detail) => crate::tr!(
                "The video cannot be encoded: {detail}",
                "Video kodlanamıyor: {detail}",
            ),
            Self::Audio(detail) => crate::tr!(
                "The sound cannot be recorded: {detail}",
                "Ses kaydedilemiyor: {detail}",
            ),
            Self::Media(detail) => crate::tr!(
                "The video file cannot be read or written: {detail}",
                "Video dosyası okunamıyor ya da yazılamıyor: {detail}",
            ),
            Self::Gallery(detail) => crate::tr!(
                "The list of clips cannot be opened: {detail}",
                "Klip listesi açılamıyor: {detail}",
            ),
            Self::Ipc(detail) => crate::tr!(
                "The engine does not answer: {detail}",
                "Kayıt motoru yanıt vermiyor: {detail}",
            ),
            Self::InvalidArgument(detail) | Self::Config(detail) | Self::Unsupported(detail) => {
                detail.clone()
            }
            Self::DeferredToV1_1(_) => self.to_string(),
            Self::Io(err) => match self.code() {
                "DISK_FULL" => tr(
                    "The disk is full. Free some space, or choose a folder on another drive.",
                    "Disk dolu. Biraz yer aç ya da başka bir sürücüde klasör seç.",
                )
                .to_string(),
                "NOT_FOUND" => tr(
                    "The file or folder is gone. It was moved or deleted, or its drive is not connected.",
                    "Dosya ya da klasör yerinde yok. Taşınmış, silinmiş ya da sürücüsü takılı değil.",
                )
                .to_string(),
                "FILE_IN_USE" => tr(
                    "Another program is using the file. Close it there and try again.",
                    "Dosyayı başka bir program kullanıyor. Orada kapatıp yeniden dene.",
                )
                .to_string(),
                "NO_ACCESS" => tr(
                    "Windows does not allow Retrace to write here. Choose another folder, or allow Retrace in Windows Security.",
                    "Windows, Retrace'in buraya yazmasına izin vermiyor. Başka bir klasör seç ya da Windows Güvenliği'nde Retrace'e izin ver.",
                )
                .to_string(),
                _ => crate::tr!(
                    "The file cannot be read or written: {err}",
                    "Dosya okunamıyor ya da yazılamıyor: {err}",
                ),
            },
        }
    }
}

/// Whether another program has the file open.
fn in_use(err: &std::io::Error) -> bool {
    // ERROR_SHARING_VIOLATION and ERROR_LOCK_VIOLATION have no kind of their own.
    err.kind() == ErrorKind::ResourceBusy
        || cfg!(windows) && matches!(err.raw_os_error(), Some(32 | 33))
}

/// Convenience result alias using [`RetraceError`].
pub type RetraceResult<T> = Result<T, RetraceError>;
