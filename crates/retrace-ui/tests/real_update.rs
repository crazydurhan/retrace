//! Updates the installed Retrace the way the window does it, for `installer/smoke-test.ps1`.
#![cfg(windows)]

use std::io;
use std::path::PathBuf;

use ed25519_compact::{KeyPair, Seed};
use retrace_ui::updates::package::{Transfer, description_address, download};
use retrace_ui::updates::{After, install};
use sha2::{Digest, Sha256};

#[test]
#[ignore = "replaces the installed Retrace"]
fn a_downloaded_update_installs() {
    let setup = PathBuf::from(std::env::var_os("RETRACE_TEST_SETUP").unwrap());
    let version = env!("CARGO_PKG_VERSION");
    let installer = std::fs::read(setup).unwrap();
    let sum: String = Sha256::digest(&installer)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    let size = installer.len();
    let text = format!("retrace-update 1\nversion {version}\nsize {size}\nsha256 {sum}\n");
    let keys = KeyPair::from_seed(Seed::new([7; 32]));
    let signature: String = keys
        .sk
        .sign(&text, None)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    let description = format!("{text}signature {signature}\n").into_bytes();

    let fetch = |address: &str, sink: &mut dyn FnMut(&[u8]) -> io::Result<()>| {
        let file = if address == description_address(version) {
            &description
        } else {
            &installer
        };
        file.chunks(64 * 1024).try_for_each(sink)
    };
    // Where the app keeps its downloads, so the window finds out how the update went.
    let dir = PathBuf::from(std::env::var_os("LOCALAPPDATA").unwrap()).join(r"Retrace\updates");
    let package = download(&fetch, &dir, version, &keys.pk, &Transfer::default()).unwrap();
    let after = After::Reopen {
        recording: Some(true),
    };
    let mut setup = install(&package, after).unwrap().unwrap();
    assert!(setup.wait().unwrap().success());
}
