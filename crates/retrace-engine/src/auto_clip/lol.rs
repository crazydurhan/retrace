//! League of Legends: kills soon after each other, as its announcer counts them.
//!
//! During a match the game answers questions on this computer. Riot calls this the Live Client Data
//! API. It needs no key, and nothing is read from the game's memory.

use std::io;
use std::time::Duration;

use serde_json::{Value, json};
use tokio::sync::mpsc;

/// Name of the game's program, by which its clips are listed. The client has another one.
pub const APP_NAME: &str = "League of Legends";

/// How often to ask for the kills.
const ASK_EVERY: Duration = Duration::from_secs(1);

/// How often to look for a match.
const LOOK_EVERY: Duration = Duration::from_secs(5);

/// How long the next kill may take to belong to the ones before. The game allows 10 seconds, and 30
/// from the fourth kill to the fifth. Its answers can be a little late.
pub fn series_gap(kills: u32) -> Duration {
    Duration::from_secs(if kills == 4 { 32 } else { 12 })
}

/// Passes on the user's kills until the other end of `messages` is gone.
pub async fn ask(messages: mpsc::Sender<Vec<u8>>) {
    let mut player = Player::new(client::Client::default());
    loop {
        let asked = tokio::task::spawn_blocking(move || {
            let kills = player.kills();
            (player, kills)
        });
        let Ok((back, kills)) = asked.await else {
            return;
        };
        player = back;
        let pause = if let Some(kills) = kills {
            let state = json!({ "player": { "kills": kills } });
            if messages.send(state.to_string().into_bytes()).await.is_err() {
                return;
            }
            ASK_EVERY
        } else {
            LOOK_EVERY
        };
        tokio::time::sleep(pause).await;
    }
}

/// Answers a question to the game, such as `activeplayername`.
trait Answers {
    fn get(&mut self, question: &str) -> io::Result<Vec<u8>>;
}

/// The user in the match that runs.
struct Player<A> {
    game: A,
    /// As in `Name#TAG`. Empty for someone who only watches.
    name: Option<String>,
}

impl<A: Answers> Player<A> {
    fn new(game: A) -> Self {
        Self { game, name: None }
    }

    /// The user's kills in this match, if they play one.
    fn kills(&mut self) -> Option<u32> {
        let name = match self.name.take() {
            Some(name) => name,
            None => serde_json::from_slice(&self.game.get("activeplayername").ok()?).ok()?,
        };
        if name.is_empty() {
            return None;
        }
        let question = format!("playerscores?riotId={}", percent_encoded(&name));
        let scores = self.game.get(&question);
        let kills = scores.and_then(|body| {
            let scores: Value = serde_json::from_slice(&body)?;
            let kills = scores["kills"]
                .as_u64()
                .and_then(|kills| kills.try_into().ok());
            kills.ok_or_else(|| io::ErrorKind::InvalidData.into())
        });
        match kills {
            Ok(kills) => {
                self.name = Some(name);
                Some(kills)
            }
            Err(err) => {
                // Asked for the name again, as the next match may be one of another account.
                tracing::debug!(error = %err, "League of Legends does not tell the kills");
                None
            }
        }
    }
}

fn percent_encoded(text: &str) -> String {
    let mut out = String::new();
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() {
            out.push(byte.into());
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

#[cfg(not(windows))]
mod client {
    use std::io;

    #[derive(Default)]
    pub struct Client {}

    impl super::Answers for Client {
        fn get(&mut self, _: &str) -> io::Result<Vec<u8>> {
            Err(io::ErrorKind::Unsupported.into())
        }
    }
}

#[cfg(windows)]
mod client {
    use std::ffi::c_void;
    use std::io;

    use windows::Win32::Networking::WinHttp::{
        SECURITY_FLAG_IGNORE_CERT_CN_INVALID, SECURITY_FLAG_IGNORE_CERT_DATE_INVALID,
        SECURITY_FLAG_IGNORE_CERT_WRONG_USAGE, SECURITY_FLAG_IGNORE_UNKNOWN_CA,
        WINHTTP_ACCESS_TYPE_NO_PROXY, WINHTTP_FLAG_SECURE, WINHTTP_OPTION_SECURITY_FLAGS,
        WINHTTP_QUERY_FLAG_NUMBER, WINHTTP_QUERY_STATUS_CODE, WinHttpCloseHandle, WinHttpConnect,
        WinHttpOpen, WinHttpOpenRequest, WinHttpQueryHeaders, WinHttpReadData,
        WinHttpReceiveResponse, WinHttpSendRequest, WinHttpSetOption, WinHttpSetTimeouts,
    };
    use windows::core::{HSTRING, PCWSTR, w};

    const PORT: u16 = 2999;
    const TIMEOUT_MS: i32 = 2_000;
    /// Answers are short.
    const MAX_ANSWER: usize = 64 * 1024;

    struct Handle(*mut c_void);

    // WinHTTP handles may be used from any thread.
    unsafe impl Send for Handle {}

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

    /// Keeps the connection open from one question to the next.
    struct Server {
        // Dropped in this order.
        connection: Handle,
        _session: Handle,
    }

    impl Server {
        fn new() -> io::Result<Self> {
            unsafe {
                let session = Handle::new(WinHttpOpen(
                    w!("Retrace"),
                    WINHTTP_ACCESS_TYPE_NO_PROXY,
                    PCWSTR::null(),
                    PCWSTR::null(),
                    0,
                ))?;
                WinHttpSetTimeouts(session.0, TIMEOUT_MS, TIMEOUT_MS, TIMEOUT_MS, TIMEOUT_MS)?;
                let connection = Handle::new(WinHttpConnect(session.0, w!("127.0.0.1"), PORT, 0))?;
                Ok(Self {
                    connection,
                    _session: session,
                })
            }
        }
    }

    #[derive(Default)]
    pub struct Client {
        server: Option<Server>,
    }

    impl super::Answers for Client {
        fn get(&mut self, question: &str) -> io::Result<Vec<u8>> {
            let server = match &self.server {
                Some(server) => server,
                None => self.server.insert(Server::new()?),
            };
            unsafe {
                let request = Handle::new(WinHttpOpenRequest(
                    server.connection.0,
                    w!("GET"),
                    &HSTRING::from(format!("/liveclientdata/{question}")),
                    PCWSTR::null(),
                    PCWSTR::null(),
                    std::ptr::null(),
                    WINHTTP_FLAG_SECURE,
                ))?;
                // The game signs its certificate itself. Nothing secret is sent, and the question
                // does not leave this computer.
                let trust = SECURITY_FLAG_IGNORE_UNKNOWN_CA
                    | SECURITY_FLAG_IGNORE_CERT_CN_INVALID
                    | SECURITY_FLAG_IGNORE_CERT_DATE_INVALID
                    | SECURITY_FLAG_IGNORE_CERT_WRONG_USAGE;
                WinHttpSetOption(
                    Some(request.0),
                    WINHTTP_OPTION_SECURITY_FLAGS,
                    Some(&trust.to_ne_bytes()),
                )?;
                WinHttpSendRequest(request.0, None, None, 0, 0, 0)?;
                WinHttpReceiveResponse(request.0, std::ptr::null_mut())?;

                let mut status = 0u32;
                let mut bytes = size_of_val(&status) as u32;
                WinHttpQueryHeaders(
                    request.0,
                    WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
                    PCWSTR::null(),
                    Some((&raw mut status).cast()),
                    &mut bytes,
                    std::ptr::null_mut(),
                )?;
                if status != 200 {
                    return Err(io::Error::other(format!("status {status}")));
                }
                let mut body = Vec::new();
                let mut buffer = [0u8; 4096];
                loop {
                    let mut read = 0;
                    WinHttpReadData(
                        request.0,
                        buffer.as_mut_ptr().cast(),
                        buffer.len() as u32,
                        &mut read,
                    )?;
                    if read == 0 {
                        return Ok(body);
                    }
                    body.extend_from_slice(&buffer[..read as usize]);
                    if body.len() > MAX_ANSWER {
                        return Err(io::ErrorKind::InvalidData.into());
                    }
                }
            }
        }
    }
}

#[cfg(test)]
#[path = "lol_tests.rs"]
mod tests;
