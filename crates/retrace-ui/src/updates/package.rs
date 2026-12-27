//! Downloads the installer of a new version, and trusts it only with the right signature.
//!
//! Next to each installer, a release has a short description that names its version, size, and
//! checksum. `installer/sign-update.sh` writes and signs it with a key that only the release
//! workflow has, so an installer that somebody swapped or renamed is never run.

use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use ed25519_compact::Signature;
use retrace_core::update::{described_version, description_name};
use sha2::{Digest, Sha256};

pub use ed25519_compact::PublicKey;

use super::is_newer;

/// A description takes far less. A longer answer is something else.
const MAX_DESCRIPTION_BYTES: usize = 4096;

/// The key that signs the updates of this build. Without one, nothing is downloaded.
pub fn built_in_key() -> Option<&'static PublicKey> {
    static KEY: OnceLock<Option<PublicKey>> = OnceLock::new();
    KEY.get_or_init(|| parse_key(include_str!("../../../../installer/update-key.pub")))
        .as_ref()
}

/// Reads a key file: 64 hexadecimal digits, and comments that start with `#`.
pub fn parse_key(file: &str) -> Option<PublicKey> {
    let digits: String = file.lines().filter(|line| !line.starts_with('#')).collect();
    parse_hex(digits.trim()).map(PublicKey::new)
}

fn parse_hex<const N: usize>(digits: &str) -> Option<[u8; N]> {
    let (pairs, []) = digits.as_bytes().as_chunks::<2>() else {
        return None;
    };
    if pairs.len() != N {
        return None;
    }
    let mut bytes = [0; N];
    for (byte, pair) in bytes.iter_mut().zip(pairs) {
        let digit = |at: usize| char::from(pair[at]).to_digit(16);
        *byte = (digit(0)? * 16 + digit(1)?) as u8;
    }
    Some(bytes)
}

fn installer_name(version: &str) -> String {
    format!("Retrace-Setup-{version}-x64.exe")
}

fn asset_address(version: &str, name: &str) -> String {
    format!("https://github.com/crazydurhan/retrace/releases/download/v{version}/{name}")
}

pub fn installer_address(version: &str) -> String {
    asset_address(version, &installer_name(version))
}

pub fn description_address(version: &str) -> String {
    asset_address(version, &description_name(version))
}

/// Why there is no installer.
#[derive(Debug)]
pub enum DownloadError {
    /// The release has no signed description, like those before 0.3.0.
    NotOffered,
    /// The signature, version, size, or checksum is wrong.
    Untrusted,
    Cancelled,
    /// The connection failed.
    Failed(io::Error),
    /// The file could not be written.
    Disk(io::Error),
}

/// How far a download is, and the way to stop it.
#[derive(Debug, Default)]
pub struct Transfer {
    percent: AtomicU32,
    cancelled: AtomicBool,
}

impl Transfer {
    pub fn percent(&self) -> u32 {
        self.percent.load(Ordering::Relaxed)
    }

    /// Makes the download end with [`DownloadError::Cancelled`].
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::Relaxed);
    }

    fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Relaxed)
    }
}

/// An installer on the disk that had the right signature.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Package {
    pub path: PathBuf,
    pub version: String,
    size: u64,
    sha256: [u8; 32],
}

impl Package {
    /// Whether the file is still the signed one. Takes a moment, as it reads all of it.
    pub fn is_intact(&self) -> bool {
        self.matches_file().unwrap_or(false)
    }

    /// Makes sure that the installer is not started again without the user.
    pub fn forget(&self) {
        let _ = fs::remove_file(self.path.with_file_name(description_name(&self.version)));
    }

    fn matches_file(&self) -> io::Result<bool> {
        let mut file = File::open(&self.path)?;
        if file.metadata()?.len() != self.size {
            return Ok(false);
        }
        let mut hash = Sha256::new();
        let mut buffer = vec![0; 64 * 1024];
        loop {
            let read = file.read(&mut buffer)?;
            if read == 0 {
                return Ok(hash.finalize().as_slice() == self.sha256);
            }
            hash.update(&buffer[..read]);
        }
    }
}

/// Reads a description that `key` signed for `version`.
fn verify(description: &[u8], key: &PublicKey, version: &str, dir: &Path) -> Option<Package> {
    let text = std::str::from_utf8(description).ok()?;
    let (signed, signature) = text.split_once("signature ")?;
    let signature = Signature::new(parse_hex(signature.strip_suffix('\n')?)?);
    key.verify(signed, &signature).ok()?;

    let mut lines = signed.lines();
    let mut value = |name: &str| lines.next()?.strip_prefix(name)?.strip_prefix(' ');
    if value("retrace-update")? != "1" || value("version")? != version {
        return None;
    }
    Some(Package {
        path: dir.join(installer_name(version)),
        version: version.to_string(),
        size: value("size")?.parse().ok()?,
        sha256: parse_hex(value("sha256")?)?,
    })
}

/// Requests an address and passes on what arrives, piece by piece.
pub type Fetch<'a> = dyn Fn(&str, &mut dyn FnMut(&[u8]) -> io::Result<()>) -> io::Result<()> + 'a;

/// Downloads the installer of `version` into `dir`, unless it is there already. Blocks.
pub fn download(
    fetch: &Fetch,
    dir: &Path,
    version: &str,
    key: &PublicKey,
    transfer: &Transfer,
) -> Result<Package, DownloadError> {
    let mut description = Vec::new();
    let mut too_long = false;
    let answer = fetch(&description_address(version), &mut |bytes| {
        too_long = description.len() + bytes.len() > MAX_DESCRIPTION_BYTES;
        if too_long {
            return Err(io::ErrorKind::InvalidData.into());
        }
        description.extend_from_slice(bytes);
        Ok(())
    });
    match answer {
        _ if transfer.is_cancelled() => return Err(DownloadError::Cancelled),
        _ if too_long => return Err(DownloadError::Untrusted),
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Err(DownloadError::NotOffered),
        Err(err) => return Err(DownloadError::Failed(err)),
        Ok(()) => {}
    }
    let package = verify(&description, key, version, dir).ok_or(DownloadError::Untrusted)?;

    fs::create_dir_all(dir).map_err(DownloadError::Disk)?;
    let ready = package.is_intact();
    remove_others(dir, ready.then_some(&package.path));
    if !ready {
        let part = package.path.with_extension("exe.part");
        let fetched = fetch_installer(fetch, version, &package, &part, transfer);
        if let Err(err) = fetched {
            let _ = fs::remove_file(&part);
            return Err(err);
        }
        fs::rename(&part, &package.path).map_err(DownloadError::Disk)?;
    }
    fs::write(dir.join(description_name(version)), &description).map_err(DownloadError::Disk)?;
    transfer.percent.store(100, Ordering::Relaxed);
    Ok(package)
}

/// Finds an installer in `dir` that was downloaded and is for a newer version than `current`.
pub fn downloaded(dir: &Path, key: &PublicKey, current: &str) -> Option<Package> {
    fs::read_dir(dir).ok()?.flatten().find_map(|entry| {
        let name = entry.file_name();
        let version = described_version(name.to_str()?)?;
        let description = fs::read(entry.path()).ok()?;
        let package = verify(&description, key, version, dir)?;
        (is_newer(version, current) && package.is_intact()).then_some(package)
    })
}

fn fetch_installer(
    fetch: &Fetch,
    version: &str,
    package: &Package,
    part: &Path,
    transfer: &Transfer,
) -> Result<(), DownloadError> {
    let mut file = File::create(part).map_err(DownloadError::Disk)?;
    let mut hash = Sha256::new();
    let mut received = 0u64;
    let mut stopped = None;
    let answer = fetch(&installer_address(version), &mut |bytes| {
        received += bytes.len() as u64;
        let step = if transfer.is_cancelled() {
            Err(DownloadError::Cancelled)
        } else if received > package.size {
            Err(DownloadError::Untrusted)
        } else {
            file.write_all(bytes).map_err(DownloadError::Disk)
        };
        if let Err(err) = step {
            stopped = Some(err);
            return Err(io::ErrorKind::Interrupted.into());
        }
        hash.update(bytes);
        let percent = received * 100 / package.size.max(1);
        transfer.percent.store(percent as u32, Ordering::Relaxed);
        Ok(())
    });
    if let Some(err) = stopped {
        return Err(err);
    }
    answer.map_err(DownloadError::Failed)?;
    if received < package.size {
        return Err(DownloadError::Failed(io::ErrorKind::UnexpectedEof.into()));
    }
    if hash.finalize().as_slice() != package.sha256 {
        return Err(DownloadError::Untrusted);
    }
    file.sync_all().map_err(DownloadError::Disk)
}

/// Removes installers of other versions, all descriptions, and downloads that were cut off.
pub(super) fn remove_others(dir: &Path, keep: Option<&PathBuf>) {
    for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        let ours = name.starts_with("Retrace-Setup-") || described_version(&name).is_some();
        if ours && Some(&entry.path()) != keep {
            let _ = fs::remove_file(entry.path());
        }
    }
}
