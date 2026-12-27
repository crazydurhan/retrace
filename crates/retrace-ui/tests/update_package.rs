//! Downloads updates that `installer/sign-update.sh` signed, as the release workflow does.
#![cfg(target_os = "linux")]

use std::cell::RefCell;
use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;

use retrace_core::update::has_update;
use retrace_ui::updates::package::{
    DownloadError, Package, PublicKey, Transfer, description_address, download, downloaded,
    installer_address, parse_key,
};

const VERSION: &str = "0.3.0";

/// A signing key, and a folder for downloads.
struct Fixture {
    dir: tempfile::TempDir,
    private: String,
    key: PublicKey,
}

/// Answers requests with fixed content, in small pieces.
#[derive(Default)]
struct Site {
    files: HashMap<String, Vec<u8>>,
    asked: RefCell<Vec<String>>,
}

impl Site {
    fn fetch(
        &self,
        address: &str,
        sink: &mut dyn FnMut(&[u8]) -> io::Result<()>,
    ) -> io::Result<()> {
        self.asked.borrow_mut().push(address.to_string());
        let file = self.files.get(address).ok_or(io::ErrorKind::NotFound)?;
        file.chunks(1000).try_for_each(sink)
    }

    fn get(&self, fixture: &Fixture, transfer: &Transfer) -> Result<Package, DownloadError> {
        let fetch = |address: &str, sink: &mut dyn FnMut(&[u8]) -> io::Result<()>| {
            self.fetch(address, sink)
        };
        download(
            &fetch,
            &fixture.downloads(),
            VERSION,
            &fixture.key,
            transfer,
        )
    }
}

fn openssl(args: &[&str]) -> Vec<u8> {
    let out = Command::new("openssl").args(args).output().unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    out.stdout
}

impl Fixture {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let pem = dir.path().join("key.pem");
        let pem = pem.to_str().unwrap();
        openssl(&["genpkey", "-algorithm", "ed25519", "-out", pem]);
        let der = openssl(&["pkey", "-in", pem, "-pubout", "-outform", "DER"]);
        let hex: String = der[der.len() - 32..]
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        let public = format!("# A comment.\n{hex}\n");
        std::fs::write(dir.path().join("key.pub"), &public).unwrap();
        Self {
            private: std::fs::read_to_string(pem).unwrap(),
            key: parse_key(&public).unwrap(),
            dir,
        }
    }

    fn downloads(&self) -> PathBuf {
        self.dir.path().join("updates")
    }

    fn sign(&self, private: &str, version: &str, installer: &[u8]) -> Result<Vec<u8>, String> {
        let exe = self.dir.path().join("setup.exe");
        let out = self.dir.path().join("signed.txt");
        std::fs::write(&exe, installer).unwrap();
        let run = Command::new("bash")
            .arg(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../installer/sign-update.sh"))
            .arg(version)
            .args([&exe, &out])
            .arg(self.dir.path().join("key.pub"))
            .env("UPDATE_SIGNING_KEY", private)
            .output()
            .unwrap();
        if !run.status.success() {
            return Err(String::from_utf8_lossy(&run.stderr).into_owned());
        }
        Ok(std::fs::read(out).unwrap())
    }

    /// Checks a description like the release workflow and returns what it publishes.
    fn check(&self, version: &str, installer: &[u8], text: &[u8]) -> Result<Vec<u8>, String> {
        let exe = self.dir.path().join("setup.exe");
        let out = self.dir.path().join("checked.txt");
        std::fs::write(&exe, installer).unwrap();
        let _ = std::fs::remove_file(&out);
        let run = Command::new("bash")
            .arg(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../installer/check-update.sh"))
            .arg(version)
            .args([&exe, &out])
            .arg(self.dir.path().join("key.pub"))
            .env("UPDATE_DESCRIPTION", std::str::from_utf8(text).unwrap())
            .output()
            .unwrap();
        if !run.status.success() {
            assert!(!out.exists());
            return Err(String::from_utf8_lossy(&run.stderr).into_owned());
        }
        Ok(std::fs::read(out).unwrap())
    }

    /// A release whose description fits `signed`, but which serves `served`.
    fn site(&self, version: &str, signed: &[u8], served: &[u8]) -> Site {
        let description = self.sign(&self.private, version, signed).unwrap();
        let files = [
            (description_address(VERSION), description),
            (installer_address(VERSION), served.to_vec()),
        ];
        Site {
            files: files.into(),
            ..Site::default()
        }
    }

    fn files(&self) -> Vec<String> {
        let mut names: Vec<_> = std::fs::read_dir(self.downloads())
            .into_iter()
            .flatten()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }
}

fn installer() -> Vec<u8> {
    (0..50_000u32).flat_map(u32::to_le_bytes).collect()
}

#[test]
fn a_signed_installer_is_downloaded_once() {
    let fixture = Fixture::new();
    let site = fixture.site(VERSION, &installer(), &installer());
    // Left over from the version before, and from a download that was cut off.
    std::fs::create_dir(fixture.downloads()).unwrap();
    for old in [
        "Retrace-Setup-0.2.9-x64.exe",
        "Retrace-Setup-0.3.0-x64.exe.part",
    ] {
        std::fs::write(fixture.downloads().join(old), "old").unwrap();
    }

    let transfer = Transfer::default();
    let package = site.get(&fixture, &transfer).unwrap();
    assert_eq!(std::fs::read(&package.path).unwrap(), installer());
    let kept = ["Retrace-0.3.0-update.txt", "Retrace-Setup-0.3.0-x64.exe"];
    assert_eq!(fixture.files(), kept);
    assert_eq!(transfer.percent(), 100);
    assert_eq!(site.asked.borrow().len(), 2);

    // The next window finds it there and only asks for the description.
    assert_eq!(site.get(&fixture, &Transfer::default()).unwrap(), package);
    assert_eq!(site.asked.borrow().len(), 3);
}

#[test]
fn a_downloaded_update_is_found_without_a_connection() {
    let fixture = Fixture::new();
    let find = |current| downloaded(&fixture.downloads(), &fixture.key, current);
    assert_eq!(find("0.2.0"), None);
    assert!(!has_update(&fixture.downloads()));

    let site = fixture.site(VERSION, &installer(), &installer());
    let package = site.get(&fixture, &Transfer::default()).unwrap();
    assert!(has_update(&fixture.downloads()));
    assert_eq!(find("0.2.0"), Some(package.clone()));
    assert_eq!(find("0.3.0"), None, "it is installed already");
    assert_eq!(find("0.4.0"), None);
    let other = Fixture::new();
    assert_eq!(downloaded(&fixture.downloads(), &other.key, "0.2.0"), None);

    // Only one attempt is made without the user.
    package.forget();
    assert!(!has_update(&fixture.downloads()));
    assert_eq!(find("0.2.0"), None);
    assert!(package.is_intact());

    site.get(&fixture, &Transfer::default()).unwrap();
    std::fs::write(&package.path, "changed").unwrap();
    assert_eq!(find("0.2.0"), None);
}

#[test]
fn an_installer_changed_on_the_disk_does_not_run() {
    let fixture = Fixture::new();
    let site = fixture.site(VERSION, &installer(), &installer());
    let package = site.get(&fixture, &Transfer::default()).unwrap();
    assert!(package.is_intact());

    let mut changed = installer();
    changed[7] ^= 1;
    std::fs::write(&package.path, changed).unwrap();
    assert!(!package.is_intact());
    // It is downloaded again.
    site.get(&fixture, &Transfer::default()).unwrap();
    assert!(package.is_intact());
}

#[test]
fn nothing_stays_of_an_installer_that_is_not_the_signed_one() {
    let fixture = Fixture::new();
    let mut changed = installer();
    changed[7] ^= 1;
    let mut longer = installer();
    longer.push(0);
    for served in [&changed, &longer] {
        let site = fixture.site(VERSION, &installer(), served);
        let err = site.get(&fixture, &Transfer::default()).unwrap_err();
        assert!(matches!(err, DownloadError::Untrusted), "{err:?}");
        assert!(fixture.files().is_empty());
    }
}

#[test]
fn a_description_must_be_signed_and_for_the_offered_version() {
    let fixture = Fixture::new();
    let refused = |site: &Site| {
        let err = site.get(&fixture, &Transfer::default()).unwrap_err();
        assert!(matches!(err, DownloadError::Untrusted), "{err:?}");
        assert_eq!(site.asked.borrow().len(), 1, "it asked for the installer");
    };

    // An older release under the name of a new one would undo a fix.
    refused(&fixture.site("0.2.0", &installer(), &installer()));

    let address = description_address(VERSION);
    let good = fixture.site(VERSION, &installer(), &installer()).files[&address].clone();
    let text = String::from_utf8(good).unwrap();
    let unsigned = text.split("signature").next().unwrap();
    let other = Fixture::new().sign_with_own_key(VERSION);
    for bad in [
        text.replace("size 200000", "size 200001"),
        format!("{text}size 1\n"),
        unsigned.to_string(),
        format!("{unsigned}signature 00\n"),
        format!("{unsigned}signature {}\n", "é".repeat(64)),
        "x".repeat(100_000),
        String::new(),
        other,
    ] {
        let mut site = fixture.site(VERSION, &installer(), &installer());
        site.files.insert(address.clone(), bad.into_bytes());
        refused(&site);
    }
}

impl Fixture {
    fn sign_with_own_key(&self, version: &str) -> String {
        String::from_utf8(self.sign(&self.private, version, &installer()).unwrap()).unwrap()
    }
}

#[test]
fn an_installer_that_ends_early_is_a_lost_connection() {
    let fixture = Fixture::new();
    let site = fixture.site(VERSION, &installer(), &installer()[..1234]);
    let err = site.get(&fixture, &Transfer::default()).unwrap_err();
    assert!(matches!(err, DownloadError::Failed(_)), "{err:?}");
    assert!(fixture.files().is_empty());
}

#[test]
fn a_download_can_be_cancelled() {
    let fixture = Fixture::new();
    let site = fixture.site(VERSION, &installer(), &installer());
    let transfer = Transfer::default();
    let fetch = |address: &str, sink: &mut dyn FnMut(&[u8]) -> io::Result<()>| {
        site.fetch(address, &mut |bytes| {
            sink(bytes)?;
            if transfer.percent() >= 50 {
                transfer.cancel();
            }
            Ok(())
        })
    };
    let dir = fixture.downloads();
    let err = download(&fetch, &dir, VERSION, &fixture.key, &transfer).unwrap_err();
    assert!(matches!(err, DownloadError::Cancelled), "{err:?}");
    assert!(fixture.files().is_empty());
}

#[test]
fn a_release_without_a_description_is_told_from_a_lost_connection() {
    let fixture = Fixture::new();
    let err = Site::default()
        .get(&fixture, &Transfer::default())
        .unwrap_err();
    assert!(matches!(err, DownloadError::NotOffered), "{err:?}");

    let offline = |_: &str, _: &mut dyn FnMut(&[u8]) -> io::Result<()>| {
        Err(io::ErrorKind::NotConnected.into())
    };
    let dir = fixture.downloads();
    let err = download(&offline, &dir, VERSION, &fixture.key, &Transfer::default()).unwrap_err();
    assert!(matches!(err, DownloadError::Failed(_)), "{err:?}");
}

#[test]
fn only_the_key_of_the_app_can_sign() {
    let fixture = Fixture::new();
    let other = Fixture::new();
    let err = fixture.sign(&other.private, VERSION, b"setup").unwrap_err();
    assert!(err.contains("does not belong"), "{err}");
    assert!(fixture.sign("nonsense", VERSION, b"setup").is_err());
    assert!(fixture.sign(&fixture.private, "v0.3", b"setup").is_err());
    // Pasted from Windows.
    let pasted = fixture.private.replace('\n', "\r\n");
    assert!(fixture.sign(&pasted, VERSION, b"setup").is_ok());
}

#[test]
fn a_release_is_not_published_with_a_wrong_description() {
    let fixture = Fixture::new();
    let good = fixture.sign(&fixture.private, VERSION, b"setup").unwrap();
    // As the workflow receives it: pasted text may lose the end of its last line.
    let pasted = good.strip_suffix(b"\n").unwrap();
    assert_eq!(fixture.check(VERSION, b"setup", pasted).unwrap(), good);

    let refused = |version, installer: &[u8], description: &[u8]| {
        let checked = fixture.check(version, installer, description);
        assert!(checked.is_err(), "{checked:?}");
    };
    refused(VERSION, b"other", &good);
    refused("0.4.0", b"setup", &good);
    refused(VERSION, b"setup", b"");
    let text = String::from_utf8(good.clone()).unwrap();
    refused(VERSION, b"setup", format!("{text}{text}").as_bytes());
    let other = Fixture::new();
    let foreign = other.sign(&other.private, VERSION, b"setup").unwrap();
    refused(VERSION, b"setup", &foreign);
}

#[test]
fn a_key_file_without_a_key_has_none() {
    assert!(parse_key("# None yet.\n").is_none());
    assert!(parse_key("abcd\n").is_none());
}
