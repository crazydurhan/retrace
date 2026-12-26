//! Looks for a newer release on GitHub.
//!
//! The release page redirects to the newest version, so a single request that sends nothing about
//! the user is enough. Nothing is downloaded or installed.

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

/// Returns the newest version if it is newer than this one. Blocks until GitHub answers.
pub fn newer_version() -> Option<String> {
    match newest_release_address() {
        Ok(address) => version_in(&address)
            .filter(|version| is_newer(version, env!("CARGO_PKG_VERSION")))
            .map(str::to_string),
        Err(err) => {
            tracing::debug!(error = %err, "could not look for a new version");
            None
        }
    }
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
