//! Uploads clips to the user's own Google Drive and shares them by link.
//!
//! The user signs in with their browser. Retrace may only see and change files that it created
//! (`drive.file`). The link opens our player page (`web/player`), which fetches the clip from Drive
//! and keeps nothing.

pub mod copy;
pub mod http;
pub mod login;
mod secret;

use std::fs::{self, File};
use std::io::{self, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use retrace_core::{RetraceError, tr};
use serde_json::{Value, json};

use self::http::{Answer, Request, Web};

const CLIENT_ID: &str = "122495767099-k4kpp09e5qpfokb8k7e6ofcl7hmefpkq.apps.googleusercontent.com";
const SCOPE: &str = "https://www.googleapis.com/auth/drive.file";
const TOKEN_URL: &str = "https://oauth2.googleapis.com/token";
const FILES_URL: &str = "https://www.googleapis.com/drive/v3/files";
/// The page that plays a clip, also inside Discord. Links that users have sent depend on it.
const PLAYER_URL: &str = "https://klip.retrace-app.workers.dev";
const FOLDER: &str = "Retrace";
const FOLDER_TYPE: &str = "application/vnd.google-apps.folder";
/// Google wants a multiple of 256 KiB.
const CHUNK: u64 = 8 * 1024 * 1024;
/// Failures in a row before an upload is given up.
const MAX_FAILURES: u32 = 6;

/// Google calls this a secret, but every installed copy of a desktop app contains it. It is given
/// to the build so that it is not in the source.
fn client_secret() -> Option<&'static str> {
    option_env!("RETRACE_GOOGLE_CLIENT_SECRET").filter(|secret| !secret.is_empty())
}

/// Whether this build can use Google Drive.
pub fn is_available() -> bool {
    cfg!(windows) && client_secret().is_some()
}

/// Why something with Google Drive did not work.
#[derive(Debug)]
pub enum DriveError {
    Cancelled,
    /// The copy to upload could not be made.
    Copy(RetraceError),
    /// The user has to sign in, for the first time or again.
    SignedOut,
    /// The user did not allow it in the browser.
    Declined,
    /// The user did not finish in the browser.
    TimedOut,
    Offline(io::Error),
    Full,
    /// The clip is uploaded, but the account may not share it.
    SharingForbidden,
    File(io::Error),
    Refused(u32, String),
}

impl DriveError {
    /// What happened and what to do about it.
    pub fn explain(&self) -> String {
        match self {
            Self::Cancelled => tr("Cancelled.", "İptal edildi.").to_string(),
            Self::Copy(err) => err.explain(),
            Self::SignedOut => tr(
                "Google Drive is no longer connected. Connect it again in the settings under Clips.",
                "Google Drive bağlantısı kesilmiş. Ayarlarda Klipler altından yeniden bağla.",
            )
            .to_string(),
            Self::Declined => tr(
                "Google Drive was not connected, because the permission was not given in the browser.",
                "Tarayıcıda izin verilmediği için Google Drive bağlanmadı.",
            )
            .to_string(),
            Self::TimedOut => tr(
                "Google Drive was not connected, because the sign-in was not finished in the browser. Try again.",
                "Tarayıcıda giriş tamamlanmadığı için Google Drive bağlanmadı. Yeniden dene.",
            )
            .to_string(),
            Self::Offline(_) => tr(
                "Google Drive could not be reached. Check your connection and try again.",
                "Google Drive'a ulaşılamadı. Bağlantını denetleyip yeniden dene.",
            )
            .to_string(),
            Self::Full => tr(
                "Your Google Drive is full. Free some space there and try again.",
                "Google Drive'ın dolu. Orada biraz yer açıp yeniden dene.",
            )
            .to_string(),
            Self::SharingForbidden => tr(
                "The clip is in your Google Drive, but this account does not allow sharing by link.",
                "Klip Google Drive'ında, ama bu hesap linkle paylaşıma izin vermiyor.",
            )
            .to_string(),
            Self::File(_) => tr(
                "The file of this clip could not be read.",
                "Bu klibin dosyası okunamadı.",
            )
            .to_string(),
            Self::Refused(status, _) => tr!(
                "Google Drive refused the request ({status}). Try again later.",
                "Google Drive isteği kabul etmedi ({status}). Daha sonra yeniden dene.",
            ),
        }
    }
}

/// How far an upload is, and the way to stop it.
#[derive(Debug, Default)]
pub struct Progress {
    sent: AtomicU64,
    total: AtomicU64,
    cancelled: AtomicBool,
}

impl Progress {
    pub fn percent(&self) -> u32 {
        let total = self.total.load(Ordering::Relaxed).max(1);
        (self.sent.load(Ordering::Relaxed).min(total) * 100 / total) as u32
    }

    /// Whether the upload has begun.
    pub fn has_begun(&self) -> bool {
        self.total.load(Ordering::Relaxed) > 0
    }

    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::Relaxed);
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Relaxed)
    }

    fn check(&self) -> Result<(), DriveError> {
        if self.is_cancelled() {
            return Err(DriveError::Cancelled);
        }
        Ok(())
    }
}

fn token_path(data_dir: &Path) -> PathBuf {
    data_dir.join("google-drive.bin")
}

/// Whether the user has connected their Google Drive.
pub fn is_connected(data_dir: &Path) -> bool {
    token_path(data_dir).is_file()
}

/// Keeps the connection, encrypted for this Windows user.
pub fn remember(data_dir: &Path, refresh_token: &str) -> io::Result<()> {
    fs::create_dir_all(data_dir)?;
    fs::write(
        token_path(data_dir),
        secret::protect(refresh_token.as_bytes())?,
    )
}

fn recall(data_dir: &Path) -> Option<String> {
    let hidden = fs::read(token_path(data_dir)).ok()?;
    String::from_utf8(secret::unprotect(&hidden).ok()?).ok()
}

/// Forgets the connection on this computer.
pub fn forget(data_dir: &Path) -> io::Result<()> {
    match fs::remove_file(token_path(data_dir)) {
        Err(err) if err.kind() != io::ErrorKind::NotFound => Err(err),
        _ => Ok(()),
    }
}

/// Forgets the connection here and, if Google can be reached, there too.
pub fn disconnect(web: &dyn Web, data_dir: &Path) -> io::Result<()> {
    let token = recall(data_dir);
    forget(data_dir)?;
    if let Some(token) = token {
        let answer = post_form(
            web,
            "https://oauth2.googleapis.com/revoke",
            &[("token", &token)],
        );
        if let Err(err) = answer {
            tracing::info!(error = ?err, "Google was not told that Drive is disconnected");
        }
    }
    Ok(())
}

/// Uploads a clip and returns its link. `picture` is a JPEG of it. Forgets the connection if Google no longer accepts it.
pub fn share(
    web: &dyn Web,
    data_dir: &Path,
    clip: &Path,
    picture: Option<&Path>,
    progress: &Progress,
) -> Result<String, DriveError> {
    let result = match recall(data_dir) {
        Some(token) => Account::new(web, token).share(clip, picture, progress),
        None => Err(DriveError::SignedOut),
    };
    if matches!(result, Err(DriveError::SignedOut)) {
        let _ = forget(data_dir);
    }
    result
}

/// Percent-encodes everything but letters, digits, and `-._~`.
fn encode(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for byte in text.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                out.push(byte.into());
            }
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

fn form(fields: &[(&str, &str)]) -> String {
    let fields = fields
        .iter()
        .map(|(name, value)| format!("{name}={}", encode(value)));
    fields.collect::<Vec<_>>().join("&")
}

fn post_form(web: &dyn Web, url: &str, fields: &[(&str, &str)]) -> Result<Value, DriveError> {
    let body = form(fields);
    let request = Request {
        method: "POST",
        url,
        headers: vec![(
            "Content-Type",
            "application/x-www-form-urlencoded".to_string(),
        )],
        body: body.as_bytes(),
    };
    let answer = web
        .send(&request, &mut |_| Ok(()))
        .map_err(DriveError::Offline)?;
    let value = serde_json::from_slice(&answer.body).unwrap_or(Value::Null);
    if answer.status == 200 {
        return Ok(value);
    }
    let reason = value["error"].as_str().unwrap_or_default().to_string();
    Err(match reason.as_str() {
        // The user took the permission back, or it has expired.
        "invalid_grant" => DriveError::SignedOut,
        _ => DriveError::Refused(answer.status, reason),
    })
}

/// Without padding.
fn base64url(data: &[u8]) -> String {
    const LETTERS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for part in data.chunks(3) {
        let byte = |at: usize| u32::from(part.get(at).copied().unwrap_or(0));
        let bits = byte(0) << 16 | byte(1) << 8 | byte(2);
        for letter in 0..=part.len() {
            out.push(LETTERS[(bits >> (18 - 6 * letter)) as usize & 63].into());
        }
    }
    out
}

/// What a refusal by the Drive API means.
fn refusal(answer: &Answer) -> DriveError {
    let value: Value = serde_json::from_slice(&answer.body).unwrap_or(Value::Null);
    let error = &value["error"];
    let reason = error["errors"][0]["reason"]
        .as_str()
        .or(error["message"].as_str())
        .unwrap_or_default();
    match (answer.status, reason) {
        (401, _) => DriveError::SignedOut,
        (_, "storageQuotaExceeded") => DriveError::Full,
        (status, reason) => DriveError::Refused(status, reason.to_string()),
    }
}

/// The user's account during one upload.
struct Account<'a> {
    web: &'a dyn Web,
    refresh_token: String,
    /// Lets Retrace in for about an hour.
    access: Option<(String, Instant)>,
}

impl<'a> Account<'a> {
    fn new(web: &'a dyn Web, refresh_token: String) -> Self {
        Self {
            web,
            refresh_token,
            access: None,
        }
    }

    fn access_token(&mut self) -> Result<String, DriveError> {
        if let Some((token, until)) = &self.access
            && Instant::now() < *until
        {
            return Ok(token.clone());
        }
        let answer = post_form(
            self.web,
            TOKEN_URL,
            &[
                ("client_id", CLIENT_ID),
                ("client_secret", client_secret().unwrap_or_default()),
                ("refresh_token", &self.refresh_token),
                ("grant_type", "refresh_token"),
            ],
        )?;
        let token = answer["access_token"]
            .as_str()
            .ok_or_else(|| DriveError::Refused(200, "no access token".to_string()))?;
        let secs = answer["expires_in"].as_u64().unwrap_or(0);
        let until = Instant::now() + Duration::from_secs(secs.saturating_sub(60));
        self.access = Some((token.to_string(), until));
        Ok(token.to_string())
    }

    /// Calls the Drive API.
    fn call(
        &mut self,
        method: &'static str,
        url: &str,
        mut headers: Vec<(&'static str, String)>,
        body: Option<&Value>,
    ) -> Result<Answer, DriveError> {
        let token = self.access_token()?;
        headers.push(("Authorization", format!("Bearer {token}")));
        if body.is_some() {
            headers.push((
                "Content-Type",
                "application/json; charset=UTF-8".to_string(),
            ));
        }
        let body = body.map(Value::to_string).unwrap_or_default();
        let request = Request {
            method,
            url,
            headers,
            body: body.as_bytes(),
        };
        let answer = self
            .web
            .send(&request, &mut |_| Ok(()))
            .map_err(DriveError::Offline)?;
        match answer.status {
            200..=299 => Ok(answer),
            _ => Err(refusal(&answer)),
        }
    }

    /// The folder for clips in the user's Drive, which is made for the first one.
    fn folder(&mut self) -> Result<String, DriveError> {
        let id_in = |answer: &Answer, path: &str| {
            let value: Value = serde_json::from_slice(&answer.body).ok()?;
            Some(value.pointer(path)?.as_str()?.to_string())
        };
        let query = format!("name='{FOLDER}' and mimeType='{FOLDER_TYPE}' and trashed=false");
        let url = format!("{FILES_URL}?fields=files(id)&q={}", encode(&query));
        let found = self.call("GET", &url, Vec::new(), None)?;
        if let Some(id) = id_in(&found, "/files/0/id") {
            return Ok(id);
        }
        let folder = json!({ "name": FOLDER, "mimeType": FOLDER_TYPE });
        let url = format!("{FILES_URL}?fields=id");
        let made = self.call("POST", &url, Vec::new(), Some(&folder))?;
        id_in(&made, "/id").ok_or_else(|| DriveError::Refused(200, "no folder".to_string()))
    }

    fn share(
        &mut self,
        clip: &Path,
        picture: Option<&Path>,
        progress: &Progress,
    ) -> Result<String, DriveError> {
        let mut file = File::open(clip).map_err(DriveError::File)?;
        let total = file.metadata().map_err(DriveError::File)?.len();
        progress.total.store(total, Ordering::Relaxed);
        let name = clip.file_name().unwrap_or_default().to_string_lossy();
        let mime = if name.to_ascii_lowercase().ends_with(".mkv") {
            "video/x-matroska"
        } else {
            "video/mp4"
        };

        let folder = self.folder()?;
        progress.check()?;
        let url = "https://www.googleapis.com/upload/drive/v3/files?uploadType=resumable&fields=id";
        let headers = vec![
            ("X-Upload-Content-Type", mime.to_string()),
            ("X-Upload-Content-Length", total.to_string()),
        ];
        let mut about = json!({
            "name": name,
            "mimeType": mime,
            "parents": [folder],
            // The player page shows nothing without it.
            "properties": { "retrace": "1" },
        });
        // Drive makes its own only after a while.
        if let Some(picture) = picture.and_then(|path| fs::read(path).ok()) {
            about["contentHints"]["thumbnail"] =
                json!({ "image": base64url(&picture), "mimeType": "image/jpeg" });
        }
        let session = self.call("POST", url, headers, Some(&about))?.location;
        // Clips only go to Google.
        let session = session
            .filter(|url| url.starts_with("https://www.googleapis.com/"))
            .ok_or_else(|| DriveError::Refused(200, "no upload address".to_string()))?;

        let id = send_file(self.web, &session, &mut file, total, progress)?;
        let anyone = json!({ "role": "reader", "type": "anyone" });
        let url = format!("{FILES_URL}/{}/permissions", encode(&id));
        match self.call("POST", &url, Vec::new(), Some(&anyone)) {
            Ok(_) => Ok(format!("{PLAYER_URL}/{id}")),
            Err(DriveError::Refused(403, reason)) => {
                tracing::warn!(reason, "Google Drive did not share the clip");
                Err(DriveError::SharingForbidden)
            }
            Err(err) => Err(err),
        }
    }
}

/// Where the next piece begins, from a header such as `bytes=0-524287`.
fn received(range: Option<&str>) -> u64 {
    range
        .and_then(|range| range.rsplit_once('-'))
        .and_then(|(_, last)| last.trim().parse::<u64>().ok())
        .map_or(0, |last| last + 1)
}

/// Sends the file in pieces, goes on after a lost connection, and returns the ID of the file.
fn send_file(
    web: &dyn Web,
    session: &str,
    file: &mut File,
    total: u64,
    progress: &Progress,
) -> Result<String, DriveError> {
    let mut offset = 0;
    let mut failures = 0;
    // After a failure, Google is asked first how much has arrived.
    let mut ask = false;
    let mut piece = Vec::new();
    loop {
        progress.check()?;
        piece.clear();
        let range = if ask {
            format!("bytes */{total}")
        } else {
            let end = total.min(offset + CHUNK);
            piece.resize((end - offset) as usize, 0);
            file.seek(SeekFrom::Start(offset))
                .and_then(|_| file.read_exact(&mut piece))
                .map_err(DriveError::File)?;
            match end.checked_sub(1).filter(|_| end > offset) {
                Some(last) => format!("bytes {offset}-{last}/{total}"),
                None => format!("bytes */{total}"),
            }
        };
        let request = Request {
            method: "PUT",
            url: session,
            headers: vec![("Content-Range", range)],
            body: &piece,
        };
        let result = web.send(&request, &mut |sent| {
            progress.sent.store(offset + sent, Ordering::Relaxed);
            if progress.is_cancelled() {
                return Err(io::ErrorKind::Interrupted.into());
            }
            Ok(())
        });
        progress.check()?;
        let failed = match result {
            Ok(answer) => match answer.status {
                200 | 201 => {
                    let value: Value = serde_json::from_slice(&answer.body).unwrap_or(Value::Null);
                    return value["id"]
                        .as_str()
                        .map(str::to_string)
                        .ok_or_else(|| DriveError::Refused(answer.status, "no id".to_string()));
                }
                308 => {
                    let arrived = received(answer.range.as_deref()).min(total);
                    // Without an end, a server that takes nothing would keep this going forever.
                    let moved = arrived > offset;
                    offset = arrived;
                    progress.sent.store(offset, Ordering::Relaxed);
                    if moved || ask {
                        ask = false;
                        if moved {
                            failures = 0;
                        }
                        continue;
                    }
                    DriveError::Refused(308, "nothing arrived".to_string())
                }
                429 | 500..=599 => DriveError::Refused(answer.status, String::new()),
                _ => return Err(refusal(&answer)),
            },
            Err(err) => DriveError::Offline(err),
        };
        failures += 1;
        if failures >= MAX_FAILURES {
            return Err(failed);
        }
        tracing::info!(error = ?failed, failures, "the upload to Google Drive stopped for a moment");
        ask = true;
        // 1, 2, 4, 8, and 16 seconds.
        for _ in 0..(5u32 << failures) {
            web.pause(Duration::from_millis(100));
            progress.check()?;
        }
    }
}

#[cfg(test)]
mod tests;
