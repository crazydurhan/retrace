use std::cell::RefCell;

use super::*;

/// Google Drive as far as an upload needs it.
#[derive(Default)]
struct FakeDrive {
    log: RefCell<Vec<String>>,
    stored: RefCell<Vec<u8>>,
    /// Requests with a part of the file that get lost after half of it arrived.
    lose: RefCell<u32>,
    has_folder: bool,
    /// Status and reason with which a request to an address with this text is refused.
    refuse: Option<(&'static str, u32, &'static str)>,
}

fn answer(status: u32, body: &str) -> Answer {
    Answer {
        status,
        body: body.as_bytes().to_vec(),
        ..Answer::default()
    }
}

impl Web for FakeDrive {
    fn send(
        &self,
        request: &Request,
        sent: &mut dyn FnMut(u64) -> io::Result<()>,
    ) -> io::Result<Answer> {
        let url = request.url;
        self.log
            .borrow_mut()
            .push(format!("{} {url}", request.method));
        if let Some((part, status, reason)) = self.refuse
            && url.contains(part)
        {
            let body = if url == TOKEN_URL {
                json!({ "error": reason })
            } else {
                json!({ "error": { "errors": [{ "reason": reason }] } })
            };
            return Ok(answer(status, &body.to_string()));
        }
        if url == TOKEN_URL {
            return Ok(answer(200, r#"{"access_token":"a","expires_in":3600}"#));
        }
        if url.ends_with("/session") {
            let header = &request.headers[0].1;
            let total: usize = header.rsplit_once('/').unwrap().1.parse().unwrap();
            let mut stored = self.stored.borrow_mut();
            if !request.body.is_empty() {
                let start = header["bytes ".len()..].split_once('-').unwrap().0;
                assert_eq!(start.parse::<usize>().unwrap(), stored.len());
                if *self.lose.borrow() > 0 {
                    *self.lose.borrow_mut() -= 1;
                    stored.extend_from_slice(&request.body[..request.body.len() / 2]);
                    return Err(io::ErrorKind::ConnectionReset.into());
                }
                stored.extend_from_slice(request.body);
                sent(request.body.len() as u64)?;
            }
            if stored.len() == total {
                return Ok(answer(200, r#"{"id":"clip1"}"#));
            }
            let mut more = answer(308, "");
            more.range = stored
                .len()
                .checked_sub(1)
                .map(|last| format!("bytes=0-{last}"));
            return Ok(more);
        }
        assert!(
            request
                .headers
                .contains(&("Authorization", "Bearer a".to_string()))
        );
        if url.contains("uploadType=resumable") {
            let about: Value = serde_json::from_slice(request.body).unwrap();
            assert_eq!(about["parents"][0], "folder1");
            assert_eq!(about["properties"]["retrace"], "1");
            let mut started = answer(200, "");
            started.location = Some("https://www.googleapis.com/session".to_string());
            return Ok(started);
        }
        Ok(match request.method {
            "GET" if self.has_folder => answer(200, r#"{"files":[{"id":"folder1"}]}"#),
            "GET" => answer(200, r#"{"files":[]}"#),
            _ if url.ends_with("/clip1/permissions") => answer(200, "{}"),
            _ => answer(200, r#"{"id":"folder1"}"#),
        })
    }

    fn pause(&self, _: Duration) {}
}

fn clip(size: usize) -> (tempfile::TempDir, PathBuf, Vec<u8>) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("Şampiyon.mp4");
    let data: Vec<u8> = (0..size).map(|at| (at / 7) as u8).collect();
    fs::write(&path, &data).unwrap();
    (dir, path, data)
}

fn upload(drive: &FakeDrive, clip: &Path) -> Result<String, DriveError> {
    Account::new(drive, "r".to_string()).share(clip, None, &Progress::default())
}

#[test]
fn a_clip_arrives_whole_and_gets_a_link() {
    let (_dir, path, data) = clip(CHUNK as usize * 2 + 123);
    let drive = FakeDrive::default();
    let progress = Progress::default();
    let link = Account::new(&drive, "r".to_string()).share(&path, None, &progress);
    assert_eq!(link.unwrap(), "https://klip.retrace-app.workers.dev/clip1");
    assert!(*drive.stored.borrow() == data);
    assert_eq!(progress.percent(), 100);
    // One token is enough for all requests, and the folder was made.
    let log = drive.log.borrow();
    assert_eq!(
        log.iter().filter(|line| line.contains(TOKEN_URL)).count(),
        1
    );
    assert!(log.contains(&format!("POST {FILES_URL}?fields=id")));
}

#[test]
fn the_folder_is_made_only_once() {
    let (_dir, path, _) = clip(10);
    let drive = FakeDrive {
        has_folder: true,
        ..FakeDrive::default()
    };
    upload(&drive, &path).unwrap();
    let made = format!("POST {FILES_URL}?fields=id");
    assert!(!drive.log.borrow().contains(&made));
}

#[test]
fn an_upload_goes_on_where_the_connection_was_lost() {
    let (_dir, path, data) = clip(CHUNK as usize + 5_000);
    let drive = FakeDrive {
        lose: RefCell::new(3),
        ..FakeDrive::default()
    };
    upload(&drive, &path).unwrap();
    assert!(*drive.stored.borrow() == data);
}

#[test]
fn an_upload_is_given_up_without_a_server() {
    let (_dir, path, _) = clip(10);
    let drive = FakeDrive {
        refuse: Some(("/session", 503, "")),
        ..FakeDrive::default()
    };
    let err = upload(&drive, &path).unwrap_err();
    assert!(matches!(err, DriveError::Refused(503, _)), "{err:?}");
    let log = drive.log.borrow();
    let tries = log.iter().filter(|line| line.ends_with("/session")).count();
    assert_eq!(tries, MAX_FAILURES as usize);
}

#[test]
fn refusals_are_told_apart() {
    let (_dir, path, _) = clip(10);
    let refused = |part, status, reason| {
        let drive = FakeDrive {
            refuse: Some((part, status, reason)),
            ..FakeDrive::default()
        };
        upload(&drive, &path).unwrap_err()
    };
    let full = refused("uploadType", 403, "storageQuotaExceeded");
    assert!(matches!(full, DriveError::Full), "{full:?}");
    let sharing = refused("/permissions", 403, "publishOutNotPermitted");
    assert!(
        matches!(sharing, DriveError::SharingForbidden),
        "{sharing:?}"
    );
    let signed_out = refused("/token", 400, "invalid_grant");
    assert!(
        matches!(signed_out, DriveError::SignedOut),
        "{signed_out:?}"
    );
}

#[test]
fn a_cancelled_upload_sends_nothing_more() {
    let (_dir, path, _) = clip(10);
    let drive = FakeDrive::default();
    let progress = Progress::default();
    progress.cancel();
    let ended = Account::new(&drive, "r".to_string()).share(&path, None, &progress);
    assert!(matches!(ended, Err(DriveError::Cancelled)));
    assert!(drive.stored.borrow().is_empty());
}

#[cfg(windows)]
#[test]
fn a_connection_is_kept_until_google_refuses_it() {
    let (dir, path, _) = clip(10);
    assert!(!is_connected(dir.path()));
    remember(dir.path(), "r").unwrap();
    assert!(is_connected(dir.path()));
    assert_eq!(recall(dir.path()).as_deref(), Some("r"));

    let progress = Progress::default();
    share(&FakeDrive::default(), dir.path(), &path, None, &progress).unwrap();
    assert!(is_connected(dir.path()));
    let drive = FakeDrive {
        refuse: Some(("/token", 400, "invalid_grant")),
        ..FakeDrive::default()
    };
    let ended = share(&drive, dir.path(), &path, None, &progress);
    assert!(matches!(ended, Err(DriveError::SignedOut)));
    assert!(!is_connected(dir.path()));
}

/// Only CI is sure to be online.
#[cfg(windows)]
#[test]
fn google_answers_through_windows() {
    let fields = [("client_id", CLIENT_ID), ("grant_type", "refresh_token")];
    match post_form(&http::Internet, TOKEN_URL, &fields) {
        Err(DriveError::Refused(status, _)) => assert!((400..500).contains(&status), "{status}"),
        Err(DriveError::Offline(err)) => {
            assert!(std::env::var_os("CI").is_none(), "{err}");
        }
        other => panic!("{other:?}"),
    }
}
