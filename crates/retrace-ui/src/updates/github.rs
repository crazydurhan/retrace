//! Requests to GitHub through the HTTP client of Windows.

#[cfg(not(windows))]
use std::io;

#[cfg(not(windows))]
pub fn newest_release_address() -> io::Result<String> {
    Err(io::ErrorKind::Unsupported.into())
}

#[cfg(not(windows))]
pub fn fetch(_: &str, _: &mut dyn FnMut(&[u8]) -> io::Result<()>) -> io::Result<()> {
    Err(io::ErrorKind::Unsupported.into())
}

#[cfg(windows)]
pub use win_impl::{fetch, newest_release_address};

#[cfg(windows)]
mod win_impl {
    use std::ffi::c_void;
    use std::io;

    use windows::Win32::Networking::WinHttp::{
        WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, WINHTTP_FLAG_SECURE, WINHTTP_OPTION_REDIRECT_POLICY,
        WINHTTP_OPTION_REDIRECT_POLICY_NEVER, WINHTTP_QUERY_FLAG_NUMBER, WINHTTP_QUERY_LOCATION,
        WINHTTP_QUERY_STATUS_CODE, WinHttpCloseHandle, WinHttpConnect, WinHttpOpen,
        WinHttpOpenRequest, WinHttpQueryHeaders, WinHttpReadData, WinHttpReceiveResponse,
        WinHttpSendRequest, WinHttpSetOption, WinHttpSetTimeouts,
    };
    use windows::core::{HSTRING, PCWSTR, w};

    const TIMEOUT_MS: i32 = 10_000;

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

    /// An answered request. The fields are closed in this order.
    struct Response {
        request: Handle,
        _server: Handle,
        _session: Handle,
    }

    impl Response {
        /// Asks github.com for `path`.
        fn of(method: PCWSTR, path: &str, redirects: bool) -> io::Result<Self> {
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
                    method,
                    &HSTRING::from(path),
                    PCWSTR::null(),
                    PCWSTR::null(),
                    std::ptr::null(),
                    WINHTTP_FLAG_SECURE,
                ))?;
                // By default, redirects are followed, but never to an address without encryption.
                if !redirects {
                    WinHttpSetOption(
                        Some(request.0),
                        WINHTTP_OPTION_REDIRECT_POLICY,
                        Some(&WINHTTP_OPTION_REDIRECT_POLICY_NEVER.to_ne_bytes()),
                    )?;
                }
                WinHttpSendRequest(request.0, None, None, 0, 0, 0)?;
                WinHttpReceiveResponse(request.0, std::ptr::null_mut())?;
                Ok(Self {
                    request,
                    _server: server,
                    _session: session,
                })
            }
        }

        fn status(&self) -> io::Result<u32> {
            let mut status = 0u32;
            let mut bytes = size_of_val(&status) as u32;
            unsafe {
                WinHttpQueryHeaders(
                    self.request.0,
                    WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
                    PCWSTR::null(),
                    Some((&raw mut status).cast()),
                    &mut bytes,
                    std::ptr::null_mut(),
                )?;
            }
            Ok(status)
        }

        fn location(&self) -> io::Result<String> {
            let mut address = [0u16; 1024];
            let mut bytes = size_of_val(&address) as u32;
            unsafe {
                WinHttpQueryHeaders(
                    self.request.0,
                    WINHTTP_QUERY_LOCATION,
                    PCWSTR::null(),
                    Some(address.as_mut_ptr().cast()),
                    &mut bytes,
                    std::ptr::null_mut(),
                )?;
            }
            Ok(String::from_utf16_lossy(&address[..bytes as usize / 2]))
        }
    }

    /// Where the page of the newest release redirects to.
    pub fn newest_release_address() -> io::Result<String> {
        Response::of(w!("HEAD"), "/crazydurhan/retrace/releases/latest", false)?.location()
    }

    /// Passes the content of an address on github.com to `sink`, piece by piece.
    pub fn fetch(address: &str, sink: &mut dyn FnMut(&[u8]) -> io::Result<()>) -> io::Result<()> {
        let path = address
            .strip_prefix("https://github.com")
            .ok_or(io::ErrorKind::InvalidInput)?;
        let response = Response::of(w!("GET"), path, true)?;
        match response.status()? {
            200 => {}
            404 => return Err(io::ErrorKind::NotFound.into()),
            status => return Err(io::Error::other(format!("GitHub answered {status}"))),
        }
        let mut buffer = vec![0u8; 64 * 1024];
        loop {
            let mut read = 0;
            unsafe {
                WinHttpReadData(
                    response.request.0,
                    buffer.as_mut_ptr().cast(),
                    buffer.len() as u32,
                    &mut read,
                )?;
            }
            if read == 0 {
                return Ok(());
            }
            sink(&buffer[..read as usize])?;
        }
    }

    #[cfg(test)]
    mod tests {
        use sha2::{Digest, Sha256};

        use super::*;
        use crate::updates::{UpdateCheck, package};

        /// Only CI is sure to be online.
        fn online<T>(answer: io::Result<T>) -> Option<T> {
            assert!(answer.is_ok() || std::env::var_os("CI").is_none());
            answer.ok()
        }

        #[test]
        fn github_names_the_newest_release() {
            if let Some(address) = online(newest_release_address()) {
                let found = UpdateCheck::from_answer(Ok(address), "0.0.1");
                assert!(matches!(found, UpdateCheck::Newer(_)), "{found:?}");
            }
        }

        #[test]
        fn an_installer_arrives_whole() {
            let mut hash = Sha256::new();
            let mut size = 0;
            let done = fetch(&package::installer_address("0.1.1"), &mut |bytes| {
                hash.update(bytes);
                size += bytes.len();
                Ok(())
            });
            if online(done).is_some() {
                assert_eq!(size, 50532908);
                let sum: String = hash.finalize().iter().map(|b| format!("{b:02x}")).collect();
                assert_eq!(
                    sum,
                    "89e110b249a0d771113a2794416b7cbaf4de6abff3445ea0d67363c898752405"
                );
            }
        }

        #[test]
        fn a_missing_file_is_told_from_a_lost_connection() {
            // This release came before signed updates.
            let answer = fetch(&package::description_address("0.1.1"), &mut |_| Ok(()));
            let err = answer.unwrap_err();
            let online = std::env::var_os("CI").is_some();
            assert!(err.kind() == io::ErrorKind::NotFound || !online, "{err}");
        }
    }
}
