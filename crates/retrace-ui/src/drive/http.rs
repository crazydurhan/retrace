//! Encrypted requests through the HTTP client of Windows.

use std::io;
use std::time::Duration;

pub struct Request<'a> {
    pub method: &'static str,
    /// Starts with `https://`.
    pub url: &'a str,
    pub headers: Vec<(&'static str, String)>,
    pub body: &'a [u8],
}

#[derive(Debug, Default, Clone)]
pub struct Answer {
    pub status: u32,
    /// The `Location` header.
    pub location: Option<String>,
    /// The `Range` header.
    pub range: Option<String>,
    pub body: Vec<u8>,
}

/// What [`super`] needs from the internet, so that tests can do without.
pub trait Web {
    /// Sends a request and does not follow redirects. `sent` hears how much of the body is on its
    /// way, and ends the request with an error.
    fn send(
        &self,
        request: &Request,
        sent: &mut dyn FnMut(u64) -> io::Result<()>,
    ) -> io::Result<Answer>;

    fn pause(&self, time: Duration) {
        std::thread::sleep(time);
    }
}

/// The real internet.
pub struct Internet;

#[cfg(not(windows))]
impl Web for Internet {
    fn send(&self, _: &Request, _: &mut dyn FnMut(u64) -> io::Result<()>) -> io::Result<Answer> {
        Err(io::ErrorKind::Unsupported.into())
    }
}

#[cfg(windows)]
mod win_impl {
    use std::ffi::c_void;
    use std::io;

    use windows::Win32::Networking::WinHttp::{
        WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, WINHTTP_FLAG_SECURE, WINHTTP_OPTION_REDIRECT_POLICY,
        WINHTTP_OPTION_REDIRECT_POLICY_NEVER, WINHTTP_QUERY_FLAG_NUMBER, WINHTTP_QUERY_LOCATION,
        WINHTTP_QUERY_RANGE, WINHTTP_QUERY_STATUS_CODE, WinHttpCloseHandle, WinHttpConnect,
        WinHttpOpen, WinHttpOpenRequest, WinHttpQueryHeaders, WinHttpReadData,
        WinHttpReceiveResponse, WinHttpSendRequest, WinHttpSetOption, WinHttpSetTimeouts,
        WinHttpWriteData,
    };
    use windows::core::{HSTRING, PCWSTR, w};

    use super::{Answer, Internet, Request, Web};

    const CONNECT_TIMEOUT_MS: i32 = 15_000;
    const TRANSFER_TIMEOUT_MS: i32 = 60_000;
    const PIECE: usize = 64 * 1024;
    /// Answers are short. A longer one is not from Google's API.
    const MAX_ANSWER: usize = 1024 * 1024;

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

    fn header(request: &Handle, which: u32) -> Option<String> {
        let mut text = [0u16; 4096];
        let mut bytes = size_of_val(&text) as u32;
        unsafe {
            WinHttpQueryHeaders(
                request.0,
                which,
                PCWSTR::null(),
                Some(text.as_mut_ptr().cast()),
                &mut bytes,
                std::ptr::null_mut(),
            )
            .ok()?;
        }
        Some(String::from_utf16_lossy(&text[..bytes as usize / 2]))
    }

    impl Web for Internet {
        fn send(
            &self,
            request: &Request,
            sent: &mut dyn FnMut(u64) -> io::Result<()>,
        ) -> io::Result<Answer> {
            let address = request.url.strip_prefix("https://");
            let (host, path) = address
                .and_then(|rest| rest.split_once('/'))
                .ok_or(io::ErrorKind::InvalidInput)?;
            let headers: String = request
                .headers
                .iter()
                .map(|(name, value)| format!("{name}: {value}\r\n"))
                .collect();
            let headers: Vec<u16> = headers.encode_utf16().collect();

            unsafe {
                // Dropped in the opposite order.
                let session = Handle::new(WinHttpOpen(
                    w!("Retrace"),
                    WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
                    PCWSTR::null(),
                    PCWSTR::null(),
                    0,
                ))?;
                WinHttpSetTimeouts(
                    session.0,
                    CONNECT_TIMEOUT_MS,
                    CONNECT_TIMEOUT_MS,
                    TRANSFER_TIMEOUT_MS,
                    TRANSFER_TIMEOUT_MS,
                )?;
                let server = Handle::new(WinHttpConnect(session.0, &HSTRING::from(host), 443, 0))?;
                let handle = Handle::new(WinHttpOpenRequest(
                    server.0,
                    &HSTRING::from(request.method),
                    &HSTRING::from(format!("/{path}")),
                    PCWSTR::null(),
                    PCWSTR::null(),
                    std::ptr::null(),
                    WINHTTP_FLAG_SECURE,
                ))?;
                WinHttpSetOption(
                    Some(handle.0),
                    WINHTTP_OPTION_REDIRECT_POLICY,
                    Some(&WINHTTP_OPTION_REDIRECT_POLICY_NEVER.to_ne_bytes()),
                )?;
                let headers = (!headers.is_empty()).then_some(headers.as_slice());
                let length = request.body.len() as u32;
                WinHttpSendRequest(handle.0, headers, None, 0, length, 0)?;
                let mut done = 0;
                while done < request.body.len() {
                    let piece = &request.body[done..request.body.len().min(done + PIECE)];
                    let mut written = 0;
                    WinHttpWriteData(
                        handle.0,
                        Some(piece.as_ptr().cast()),
                        piece.len() as u32,
                        &mut written,
                    )?;
                    done += written as usize;
                    sent(done as u64)?;
                }
                WinHttpReceiveResponse(handle.0, std::ptr::null_mut())?;

                let mut status = 0u32;
                let mut bytes = size_of_val(&status) as u32;
                WinHttpQueryHeaders(
                    handle.0,
                    WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
                    PCWSTR::null(),
                    Some((&raw mut status).cast()),
                    &mut bytes,
                    std::ptr::null_mut(),
                )?;
                let mut body = Vec::new();
                let mut buffer = vec![0u8; PIECE];
                loop {
                    let mut read = 0;
                    WinHttpReadData(
                        handle.0,
                        buffer.as_mut_ptr().cast(),
                        buffer.len() as u32,
                        &mut read,
                    )?;
                    if read == 0 {
                        break;
                    }
                    body.extend_from_slice(&buffer[..read as usize]);
                    if body.len() > MAX_ANSWER {
                        return Err(io::ErrorKind::InvalidData.into());
                    }
                }
                Ok(Answer {
                    status,
                    location: header(&handle, WINHTTP_QUERY_LOCATION),
                    range: header(&handle, WINHTTP_QUERY_RANGE),
                    body,
                })
            }
        }
    }
}
