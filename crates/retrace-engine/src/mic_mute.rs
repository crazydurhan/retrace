//! Whether the user has muted the microphone.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

/// Name of the file that is there while the microphone is muted.
const MARKER: &str = "microphone-muted";

/// The mute switch of the microphone. An engine that takes over after a crash or an update keeps
/// it, because nobody expects to be heard again then. A normal start does not.
#[derive(Debug)]
pub struct MicMute {
    muted: Arc<AtomicBool>,
    marker: PathBuf,
}

impl MicMute {
    /// `takes_over` says whether this engine continues the work of another one.
    pub fn new(data_dir: &std::path::Path, takes_over: bool) -> Self {
        let marker = data_dir.join(MARKER);
        let muted = takes_over && marker.exists();
        let mute = Self {
            muted: Arc::new(AtomicBool::new(muted)),
            marker,
        };
        mute.remember(muted);
        mute
    }

    /// For the thread that records the sound.
    pub fn flag(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.muted)
    }

    pub fn is_muted(&self) -> bool {
        self.muted.load(Ordering::Acquire)
    }

    /// Returns whether the microphone is muted now.
    pub fn toggle(&self) -> bool {
        let muted = !self.muted.fetch_xor(true, Ordering::AcqRel);
        self.remember(muted);
        muted
    }

    fn remember(&self, muted: bool) {
        let result = if muted {
            std::fs::write(&self.marker, "")
        } else {
            match std::fs::remove_file(&self.marker) {
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
                result => result,
            }
        };
        if let Err(err) = result {
            tracing::warn!(muted, error = %err, "the next engine will not know about the microphone");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_an_engine_that_takes_over_keeps_the_microphone_muted() {
        let dir = tempfile::tempdir().unwrap();
        let first = MicMute::new(dir.path(), false);
        assert!(!first.is_muted());
        assert!(first.toggle());
        assert!(first.flag().load(Ordering::Acquire));

        let after_crash = MicMute::new(dir.path(), true);
        assert!(after_crash.is_muted());
        assert!(!after_crash.toggle());
        assert!(!MicMute::new(dir.path(), true).is_muted());

        after_crash.toggle();
        assert!(!MicMute::new(dir.path(), false).is_muted());
        assert!(!MicMute::new(dir.path(), true).is_muted());
    }
}
