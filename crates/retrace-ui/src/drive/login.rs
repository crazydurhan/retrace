//! Signing in to Google with the browser.
//!
//! The browser brings the answer to an address on this computer. Only an answer with the random
//! `state` of this sign-in counts, and its code is of no use without the `verifier`.

use std::io::{self, Read, Write};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::thread;
use std::time::{Duration, Instant};

use retrace_core::tr;
use sha2::{Digest, Sha256};

use super::http::Web;
use super::{
    CLIENT_ID, DriveError, Progress, SCOPE, TOKEN_URL, base64url, client_secret, form, post_form,
    secret,
};

const PATIENCE: Duration = Duration::from_secs(5 * 60);

/// A sign-in that waits for the browser.
pub struct Login {
    listener: TcpListener,
    redirect: String,
    state: String,
    verifier: String,
}

/// What a request from the browser says.
#[derive(Debug, PartialEq, Eq)]
enum Visit {
    Code(String),
    Declined,
    /// Something else, such as the icon of the page.
    Other,
}

impl Login {
    pub fn start() -> io::Result<Self> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
        listener.set_nonblocking(true)?;
        Ok(Self {
            redirect: format!("http://127.0.0.1:{}", listener.local_addr()?.port()),
            listener,
            state: base64url(&secret::random()?),
            verifier: base64url(&secret::random()?),
        })
    }

    /// The page to open in the browser.
    pub fn address(&self) -> String {
        let challenge = base64url(&Sha256::digest(self.verifier.as_bytes()));
        let query = form(&[
            ("client_id", CLIENT_ID),
            ("redirect_uri", &self.redirect),
            ("response_type", "code"),
            ("scope", SCOPE),
            ("code_challenge", &challenge),
            ("code_challenge_method", "S256"),
            ("state", &self.state),
            ("access_type", "offline"),
            // Without it, Google leaves out the lasting token when the user signs in again.
            ("prompt", "consent"),
        ]);
        format!("https://accounts.google.com/o/oauth2/v2/auth?{query}")
    }

    /// Waits for the browser and returns the token that keeps the connection.
    pub fn finish(self, web: &dyn Web, progress: &Progress) -> Result<String, DriveError> {
        let code = self.wait_for_code(progress)?;
        let answer = post_form(
            web,
            TOKEN_URL,
            &[
                ("client_id", CLIENT_ID),
                ("client_secret", client_secret().unwrap_or_default()),
                ("code", &code),
                ("code_verifier", &self.verifier),
                ("grant_type", "authorization_code"),
                ("redirect_uri", &self.redirect),
            ],
        )?;
        // The user can sign in and still leave out the permission.
        let scopes = answer["scope"].as_str().unwrap_or_default();
        if !scopes.split(' ').any(|scope| scope == SCOPE) {
            return Err(DriveError::Declined);
        }
        answer["refresh_token"]
            .as_str()
            .map(str::to_string)
            .ok_or_else(|| DriveError::Refused(200, "no refresh token".to_string()))
    }

    fn wait_for_code(&self, progress: &Progress) -> Result<String, DriveError> {
        let until = Instant::now() + PATIENCE;
        while Instant::now() < until {
            progress.check()?;
            let Ok((mut browser, _)) = self.listener.accept() else {
                thread::sleep(Duration::from_millis(100));
                continue;
            };
            let visit = match read_target(&mut browser) {
                Ok(target) => read_visit(&target, &self.state),
                Err(_) => continue,
            };
            let _ = match &visit {
                Visit::Code(_) => say(
                    &mut browser,
                    "200 OK",
                    tr(
                        "Almost done. You can close this page and go back to Retrace.",
                        "Neredeyse bitti. Bu sayfayı kapatıp Retrace'e dönebilirsin.",
                    ),
                ),
                Visit::Declined => say(
                    &mut browser,
                    "200 OK",
                    tr(
                        "Google Drive was not connected. You can close this page.",
                        "Google Drive bağlanmadı. Bu sayfayı kapatabilirsin.",
                    ),
                ),
                Visit::Other => say(&mut browser, "404 Not Found", ""),
            };
            match visit {
                Visit::Code(code) => return Ok(code),
                Visit::Declined => return Err(DriveError::Declined),
                Visit::Other => {}
            }
        }
        Err(DriveError::TimedOut)
    }
}

/// Reads the request and returns its target, such as `/?code=4%2F0A&state=x`.
fn read_target(browser: &mut TcpStream) -> io::Result<String> {
    browser.set_nonblocking(false)?;
    browser.set_read_timeout(Some(Duration::from_secs(2)))?;
    browser.set_write_timeout(Some(Duration::from_secs(2)))?;
    let mut head = Vec::new();
    let mut buffer = [0; 2048];
    // Closing a connection with unread data could take the answer away from the browser.
    while !head.windows(4).any(|end| end == b"\r\n\r\n") {
        let read = browser.read(&mut buffer)?;
        if read == 0 || head.len() > 32 * 1024 {
            return Err(io::ErrorKind::InvalidData.into());
        }
        head.extend_from_slice(&buffer[..read]);
    }
    let head = String::from_utf8_lossy(&head);
    let mut words = head.split(' ');
    match (words.next(), words.next()) {
        (Some("GET"), Some(target)) => Ok(target.to_string()),
        _ => Err(io::ErrorKind::InvalidData.into()),
    }
}

fn read_visit(target: &str, state: &str) -> Visit {
    let query = target.strip_prefix("/?").unwrap_or_default();
    let value = |wanted: &str| {
        let pairs = query.split('&').filter_map(|pair| pair.split_once('='));
        pairs
            .into_iter()
            .find(|(name, _)| *name == wanted)
            .map(|(_, value)| decode(value))
    };
    if value("state").as_deref() != Some(state) {
        return Visit::Other;
    }
    match (value("code"), value("error")) {
        (Some(code), _) => Visit::Code(code),
        (None, Some(_)) => Visit::Declined,
        (None, None) => Visit::Other,
    }
}

fn say(browser: &mut TcpStream, status: &str, text: &str) -> io::Result<()> {
    let page = format!(
        "<!DOCTYPE html><meta charset=\"utf-8\"><title>Retrace</title>\
         <body style=\"margin:20vh auto;max-width:30em;padding:0 1em;text-align:center;\
         font:18px sans-serif;background:#1f2625;color:#e6e9e1\"><p>{text}"
    );
    write!(
        browser,
        "HTTP/1.1 {status}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\n\
         Cache-Control: no-store\r\nConnection: close\r\n\r\n{page}",
        page.len()
    )
}

fn decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while at < bytes.len() {
        let hex = bytes
            .get(at + 1..at + 3)
            .filter(|_| bytes[at] == b'%')
            .and_then(|hex| std::str::from_utf8(hex).ok())
            .and_then(|hex| u8::from_str_radix(hex, 16).ok());
        out.push(hex.unwrap_or(bytes[at]));
        at += if hex.is_some() { 3 } else { 1 };
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_challenge_is_the_one_from_the_standard() {
        // RFC 7636, appendix B.
        let verifier = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
        let challenge = base64url(&Sha256::digest(verifier));
        assert_eq!(challenge, "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM");
    }

    #[test]
    fn only_the_answer_to_this_sign_in_counts() {
        let visit = |target| read_visit(target, "right");
        let code = Visit::Code("4/0A".to_string());
        assert_eq!(visit("/?state=right&code=4%2F0A&scope=x"), code);
        assert_eq!(visit("/?state=wrong&code=4%2F0A"), Visit::Other);
        assert_eq!(visit("/?code=4%2F0A"), Visit::Other);
        assert_eq!(visit("/?error=access_denied&state=right"), Visit::Declined);
        assert_eq!(visit("/favicon.ico"), Visit::Other);
        assert_eq!(decode("a%2"), "a%2");
    }

    #[cfg(windows)]
    #[test]
    fn the_browser_brings_the_code() {
        let login = Login::start().unwrap();
        assert!(
            login
                .address()
                .contains("redirect_uri=http%3A%2F%2F127.0.0.1%3A")
        );
        let address = login.redirect.strip_prefix("http://").unwrap().to_string();
        let state = login.state.clone();
        let browser = thread::spawn(move || {
            let ask = |target: String| {
                let mut stream = TcpStream::connect(&address).unwrap();
                write!(stream, "GET {target} HTTP/1.1\r\nHost: x\r\n\r\n").unwrap();
                let mut answer = String::new();
                stream.read_to_string(&mut answer).unwrap();
                answer
            };
            assert!(ask("/favicon.ico".to_string()).starts_with("HTTP/1.1 404"));
            ask(format!("/?state={state}&code=abc"))
        });
        let code = login.wait_for_code(&Progress::default()).unwrap();
        assert_eq!(code, "abc");
        assert!(browser.join().unwrap().starts_with("HTTP/1.1 200"));
    }

    #[cfg(windows)]
    #[test]
    fn waiting_can_be_cancelled() {
        let progress = Progress::default();
        progress.cancel();
        let ended = Login::start().unwrap().wait_for_code(&progress);
        assert!(matches!(ended, Err(DriveError::Cancelled)));
    }
}
