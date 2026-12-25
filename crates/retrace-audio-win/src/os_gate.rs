//! Windows OS build gate for WASAPI Process Loopback (`VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK`).
//!
//! Per-application loopback capture (`AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK`) requires
//! **Windows 10 Build 20348+** (Windows 10 21H2 / Server 2022 / Windows 11). On older Windows 10
//! builds (e.g. 2004 / Build 19041 or 22H2 builds below 20348), only per-app process loopback is
//! disabled while standard Desktop Loopback and Microphone capture continue to operate normally.

use retrace_core::RetraceError;

/// Minimum Windows 10 build number required for WASAPI Process Loopback
/// (`VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK`).
pub const PROCESS_LOOPBACK_MIN_BUILD: u32 = 20348;

/// Returns `true` if a Windows OS version `(major, build)` supports WASAPI Process Loopback.
///
/// Requires Windows 10 Build 20348 or newer (`major > 10 || (major == 10 && build >= 20348)`).
#[inline]
pub const fn is_process_loopback_build(major: u32, build: u32) -> bool {
    major > 10 || (major == 10 && build >= PROCESS_LOOPBACK_MIN_BUILD)
}

/// Runtime check indicating whether the host OS supports WASAPI Process Loopback.
///
/// On Windows, queries the true kernel version via `windows_version::OsVersion::current()`
/// (`RtlGetVersion`, unaffected by application manifest shims) and applies
/// [`is_process_loopback_build`]. On non-Windows platforms, always returns `false`.
#[inline]
pub fn supports_process_loopback() -> bool {
    #[cfg(windows)]
    {
        let version = windows_version::OsVersion::current();
        is_process_loopback_build(version.major, version.build)
    }

    #[cfg(not(windows))]
    {
        false
    }
}

/// Validates that the current host OS supports WASAPI Process Loopback, returning
/// [`RetraceError::Unsupported`] with a diagnostic message otherwise.
pub fn require_process_loopback_support() -> Result<(), RetraceError> {
    if supports_process_loopback() {
        return Ok(());
    }

    #[cfg(windows)]
    {
        let version = windows_version::OsVersion::current();
        Err(RetraceError::Unsupported(format!(
            "WASAPI Process Loopback requires Windows 10 Build {PROCESS_LOOPBACK_MIN_BUILD}+ \
             or Windows 11 (detected Windows {}.{} Build {})",
            version.major, version.minor, version.build
        )))
    }

    #[cfg(not(windows))]
    {
        Err(RetraceError::Unsupported(format!(
            "WASAPI Process Loopback requires Windows 10 Build {PROCESS_LOOPBACK_MIN_BUILD}+ or Windows 11"
        )))
    }
}
