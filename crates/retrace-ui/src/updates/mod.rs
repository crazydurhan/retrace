//! Looks for a newer release on GitHub.
//!
//! The release page redirects to the newest version, so a single request that sends nothing about
//! the user is enough. Nothing is downloaded or installed.

use retrace_core::tr;

/// Opens the newest release in a browser.
pub const RELEASE_PAGE: &str = "https://github.com/crazydurhan/retrace/releases/latest";

/// Version in the address of a release, such as `0.2.0` in `.../releases/tag/v0.2.0`.
fn version_in(address: &str) -> Option<&str> {
    let version = address.rsplit_once("/releases/tag/v")?.1;
    parse(version).map(|_| version)
}

fn parse(version: &str) -> Option<[u32; 3]> {
    let mut parts = version.split('.').map(|part| part.parse().ok());
    let parsed = [parts.next()??, parts.next()??, parts.next()??];
    parts.next().is_none().then_some(parsed)
}

/// Whether `version` is newer than `current`.
fn is_newer(version: &str, current: &str) -> bool {
    match (parse(version), parse(current)) {
        (Some(version), Some(current)) => version > current,
        _ => false,
    }
}

/// What is known about newer versions.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub enum UpdateCheck {
    /// GitHub has not been asked since the window opened.
    #[default]
    NotYet,
    Running,
    UpToDate,
    Newer(String),
    Failed,
}

impl UpdateCheck {
    fn from_answer(address: std::io::Result<String>, current: &str) -> Self {
        let address = match address {
            Ok(address) => address,
            Err(err) => {
                tracing::debug!(error = %err, "could not look for a new version");
                return Self::Failed;
            }
        };
        match version_in(&address) {
            Some(version) if is_newer(version, current) => Self::Newer(version.to_string()),
            Some(_) => Self::UpToDate,
            None => {
                tracing::debug!(address, "the newest release has no usable version");
                Self::Failed
            }
        }
    }

    /// Says in the settings what the check found.
    pub fn describe(&self) -> String {
        match self {
            Self::NotYet => tr("Not checked yet.", "Henüz denetlenmedi.").to_string(),
            Self::Running => tr("Asking GitHub…", "GitHub'a soruluyor…").to_string(),
            Self::UpToDate => tr(
                "You have the newest version.",
                "En yeni sürümü kullanıyorsun.",
            )
            .to_string(),
            Self::Newer(version) => {
                tr!(
                    "Retrace {version} is available.",
                    "Retrace {version} çıktı."
                )
            }
            Self::Failed => tr(
                "Could not ask GitHub. Check your connection and try again.",
                "GitHub'a sorulamadı. Bağlantını denetleyip yeniden dene.",
            )
            .to_string(),
        }
    }
}

/// Address of the release notes of this version.
pub fn notes_of_this_version() -> String {
    format!(
        "https://github.com/crazydurhan/retrace/releases/tag/v{}",
        env!("CARGO_PKG_VERSION")
    )
}

/// Asks for the newest version. Blocks until GitHub answers.
pub fn look() -> UpdateCheck {
    UpdateCheck::from_answer(newest_release_address(), env!("CARGO_PKG_VERSION"))
}

#[cfg(not(windows))]
fn newest_release_address() -> std::io::Result<String> {
    Err(std::io::ErrorKind::Unsupported.into())
}

#[cfg(windows)]
fn newest_release_address() -> std::io::Result<String> {
    use std::ffi::c_void;
    use std::io;

    use windows::Win32::Networking::WinHttp::{
        WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, WINHTTP_FLAG_SECURE, WINHTTP_OPTION_REDIRECT_POLICY,
        WINHTTP_OPTION_REDIRECT_POLICY_NEVER, WINHTTP_QUERY_LOCATION, WinHttpCloseHandle,
        WinHttpConnect, WinHttpOpen, WinHttpOpenRequest, WinHttpQueryHeaders,
        WinHttpReceiveResponse, WinHttpSendRequest, WinHttpSetOption, WinHttpSetTimeouts,
    };
    use windows::core::{PCWSTR, w};

    struct Handle(*mut c_void);

    impl Handle {
        fn new(raw: *mut c_void) -> io::Result<Self> {
            if raw.is_null() {
                return Err(io::Error::last_os_error());
            }
            Ok(Self(raw))
        }
    }

    impl Drop for Handle {
        fn drop(&mut self) {
            unsafe {
                let _ = WinHttpCloseHandle(self.0);
            }
        }
    }

    const TIMEOUT_MS: i32 = 10_000;

    unsafe {
        let session = Handle::new(WinHttpOpen(
            w!("Retrace"),
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            PCWSTR::null(),
            PCWSTR::null(),
            0,
        ))?;
        WinHttpSetTimeouts(session.0, TIMEOUT_MS, TIMEOUT_MS, TIMEOUT_MS, TIMEOUT_MS)?;
        let server = Handle::new(WinHttpConnect(session.0, w!("github.com"), 443, 0))?;
        let request = Handle::new(WinHttpOpenRequest(
            server.0,
            w!("HEAD"),
            w!("/crazydurhan/retrace/releases/latest"),
            PCWSTR::null(),
            PCWSTR::null(),
            std::ptr::null(),
            WINHTTP_FLAG_SECURE,
        ))?;
        WinHttpSetOption(
            Some(request.0),
            WINHTTP_OPTION_REDIRECT_POLICY,
            Some(&WINHTTP_OPTION_REDIRECT_POLICY_NEVER.to_ne_bytes()),
        )?;
        WinHttpSendRequest(request.0, None, None, 0, 0, 0)?;
        WinHttpReceiveResponse(request.0, std::ptr::null_mut())?;
        let mut address = [0u16; 1024];
        let mut bytes = size_of_val(&address) as u32;
        WinHttpQueryHeaders(
            request.0,
            WINHTTP_QUERY_LOCATION,
            PCWSTR::null(),
            Some(address.as_mut_ptr().cast()),
            &mut bytes,
            std::ptr::null_mut(),
        )?;
        Ok(String::from_utf16_lossy(&address[..bytes as usize / 2]))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_are_read_from_release_addresses() {
        let tag = "https://github.com/crazydurhan/retrace/releases/tag/";
        assert_eq!(version_in(&format!("{tag}v0.2.0")), Some("0.2.0"));
        assert_eq!(version_in(&format!("{tag}v0.2.0-beta")), None);
        assert_eq!(version_in(&format!("{tag}nightly")), None);
        // Where GitHub redirects when there are no releases.
        assert_eq!(
            version_in("https://github.com/crazydurhan/retrace/releases"),
            None
        );
    }

    #[test]
    fn a_check_tells_what_it_found() {
        let found = |version: &str| {
            let address = format!("https://github.com/crazydurhan/retrace/releases/tag/v{version}");
            UpdateCheck::from_answer(Ok(address), "0.2.0")
        };
        assert_eq!(found("0.3.0"), UpdateCheck::Newer("0.3.0".to_string()));
        assert_eq!(found("0.2.0"), UpdateCheck::UpToDate);
        assert_eq!(found("0.1.1"), UpdateCheck::UpToDate);
        // Neither an error nor an address without a version means that this one is the newest.
        assert_eq!(found("next"), UpdateCheck::Failed);
        let offline = Err(std::io::ErrorKind::NotConnected.into());
        assert_eq!(
            UpdateCheck::from_answer(offline, "0.2.0"),
            UpdateCheck::Failed
        );
    }

    #[test]
    fn versions_compare_by_number() {
        assert!(is_newer("0.10.0", "0.9.9"));
        assert!(is_newer("1.0.0", "0.10.0"));
        assert!(!is_newer("0.2.0", "0.2.0"));
        assert!(!is_newer("0.1.9", "0.2.0"));
        assert!(!is_newer("0.2", "0.1.0"));
        assert!(!is_newer("0.2.0.1", "0.1.0"));
    }

    #[cfg(windows)]
    #[test]
    fn github_names_the_newest_release() {
        match newest_release_address() {
            Ok(address) => assert!(version_in(&address).is_some(), "{address}"),
            // Only CI is sure to be online.
            Err(err) => assert!(std::env::var_os("CI").is_none(), "{err}"),
        }
    }
}
