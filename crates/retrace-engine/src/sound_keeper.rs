//! Keeps the sound recorded, apart from the picture.

use std::time::{Duration, Instant};

use retrace_config::AudioConfig;
use retrace_core::{AudioCapturePipeline, AudioTrackMetadata, EncodedAudioPacket, RetraceError};

/// What changed about the sound.
#[derive(Debug)]
pub enum SoundNews {
    /// Sound is recorded with these tracks from now on.
    Tracks(Vec<AudioTrackMetadata>),
    /// The sound does not come back by itself; the user should hear why.
    Lost(RetraceError),
    /// The sound the user heard was lost is back.
    Back,
}

/// Opens an audio pipeline, and opens it again after a failure or a change of the settings, so
/// the picture never has to restart because of the sound.
pub struct SoundKeeper<P, F> {
    open: F,
    config: AudioConfig,
    mic_muted: bool,
    /// The open pipeline and when it was opened.
    running: Option<(P, Instant)>,
    /// Failures in a row, without [`STEADY`] sound in between.
    failures: u32,
    /// `None` when the next attempt may start at once.
    retry_at: Option<Instant>,
    /// Whether the user knows that there is no sound.
    told: bool,
}

/// Sound that lasts this long counts as working.
const STEADY: Duration = Duration::from_secs(5);
const MAX_RETRY_SECS: u64 = 60;

impl<P, F> SoundKeeper<P, F>
where
    P: AudioCapturePipeline,
    F: FnMut(&AudioConfig) -> Result<P, RetraceError>,
{
    /// Creates a keeper that opens its pipeline on the first [`Self::poll`].
    pub fn new(config: AudioConfig, open: F) -> Self {
        Self {
            open,
            config,
            mic_muted: false,
            running: None,
            failures: 0,
            retry_at: None,
            told: false,
        }
    }

    /// Records with other settings from now on.
    pub fn set_config(&mut self, config: AudioConfig) {
        if self.config == config {
            return;
        }
        self.config = config;
        self.close();
        self.failures = 0;
        self.retry_at = None;
    }

    /// Mutes or unmutes the microphone, also in pipelines opened later.
    pub fn set_mic_muted(&mut self, muted: bool) {
        if self.mic_muted == muted {
            return;
        }
        self.mic_muted = muted;
        if let Some((pipeline, _)) = &mut self.running {
            let _ = pipeline.set_mic_muted(muted);
        }
    }

    /// Adds the sound recorded since the last call to `packets`, and opens the pipeline if there
    /// is none and it is time to try.
    pub fn poll(
        &mut self,
        now: Instant,
        packets: &mut Vec<EncodedAudioPacket>,
    ) -> Option<SoundNews> {
        let Some((pipeline, opened_at)) = &mut self.running else {
            if self.retry_at.is_some_and(|at| now < at) {
                return None;
            }
            return match self.open(now) {
                Ok(tracks) => Some(SoundNews::Tracks(tracks)),
                Err(err) => self.fail(now, err),
            };
        };
        match pipeline.drain_packets() {
            Ok(recorded) => {
                packets.extend(recorded);
                if now.duration_since(*opened_at) < STEADY {
                    return None;
                }
                self.failures = 0;
                std::mem::take(&mut self.told).then_some(SoundNews::Back)
            }
            Err(err) => {
                self.close();
                self.fail(now, err)
            }
        }
    }

    fn open(&mut self, now: Instant) -> Result<Vec<AudioTrackMetadata>, RetraceError> {
        let mut pipeline = (self.open)(&self.config)?;
        pipeline.start()?;
        if self.mic_muted {
            let _ = pipeline.set_mic_muted(true);
        }
        let tracks = pipeline.tracks();
        self.running = Some((pipeline, now));
        Ok(tracks)
    }

    fn close(&mut self) {
        if let Some((mut pipeline, _)) = self.running.take() {
            let _ = pipeline.stop();
        }
    }

    /// Plans the next attempt: at once, then after 1, 2, 4... seconds. A single failure stays
    /// between Retrace and the log.
    fn fail(&mut self, now: Instant, err: RetraceError) -> Option<SoundNews> {
        self.failures = self.failures.saturating_add(1);
        let wait_secs = match self.failures {
            1 => 0,
            n => (1 << (n - 2).min(16)).min(MAX_RETRY_SECS),
        };
        self.retry_at = Some(now + Duration::from_secs(wait_secs));
        tracing::warn!(error = %err, wait_secs, "sound recording failed; opening it again");
        (self.failures > 1 && !std::mem::replace(&mut self.told, true))
            .then_some(SoundNews::Lost(err))
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use retrace_core::ClockUs;

    use super::*;

    /// What happens to the pipelines the keeper opens.
    #[derive(Default)]
    struct Machine {
        opened: Vec<AudioConfig>,
        open_now: usize,
        muted: Vec<bool>,
        does_not_open: bool,
        breaks: bool,
    }

    struct FakePipeline(Arc<Mutex<Machine>>);

    impl AudioCapturePipeline for FakePipeline {
        fn tracks(&self) -> Vec<AudioTrackMetadata> {
            Vec::new()
        }

        fn start(&mut self) -> Result<(), RetraceError> {
            if self.0.lock().unwrap().does_not_open {
                return Err(RetraceError::Audio("no encoder".into()));
            }
            self.0.lock().unwrap().open_now += 1;
            Ok(())
        }

        fn stop(&mut self) -> Result<(), RetraceError> {
            self.0.lock().unwrap().open_now -= 1;
            Ok(())
        }

        fn drain_packets(&mut self) -> Result<Vec<EncodedAudioPacket>, RetraceError> {
            if self.0.lock().unwrap().breaks {
                return Err(RetraceError::Audio("the encoder failed".into()));
            }
            Ok(vec![EncodedAudioPacket::new(
                0,
                vec![1],
                ClockUs(0),
                21_333,
            )])
        }

        fn set_mic_muted(&mut self, muted: bool) -> Result<(), RetraceError> {
            self.0.lock().unwrap().muted.push(muted);
            Ok(())
        }
    }

    struct Bench<F> {
        machine: Arc<Mutex<Machine>>,
        keeper: SoundKeeper<FakePipeline, F>,
        now: Instant,
        packets: Vec<EncodedAudioPacket>,
    }

    fn bench() -> Bench<impl FnMut(&AudioConfig) -> Result<FakePipeline, RetraceError>> {
        let machine = Arc::new(Mutex::new(Machine::default()));
        let opener = Arc::clone(&machine);
        Bench {
            machine,
            keeper: SoundKeeper::new(AudioConfig::default(), move |config| {
                opener.lock().unwrap().opened.push(config.clone());
                Ok(FakePipeline(Arc::clone(&opener)))
            }),
            now: Instant::now(),
            packets: Vec::new(),
        }
    }

    impl<F: FnMut(&AudioConfig) -> Result<FakePipeline, RetraceError>> Bench<F> {
        /// Polls every 10 ms, as the recording does, and returns the news by name.
        fn run(&mut self, time: Duration) -> Vec<&'static str> {
            let end = self.now + time;
            let mut news = Vec::new();
            while self.now < end {
                news.extend(
                    self.keeper
                        .poll(self.now, &mut self.packets)
                        .map(|n| match n {
                            SoundNews::Tracks(_) => "tracks",
                            SoundNews::Lost(_) => "lost",
                            SoundNews::Back => "back",
                        }),
                );
                self.now += Duration::from_millis(10);
            }
            news
        }

        fn openings(&self) -> usize {
            self.machine.lock().unwrap().opened.len()
        }
    }

    const MINUTE: Duration = Duration::from_secs(60);

    #[test]
    fn sound_is_opened_once_and_passed_on() {
        let mut b = bench();
        assert_eq!(b.run(MINUTE), ["tracks"]);
        assert_eq!(b.openings(), 1);
        assert_eq!(b.packets.len(), 5_999);
    }

    #[test]
    fn sound_that_breaks_once_is_reopened_at_once_and_without_a_word() {
        let mut b = bench();
        b.run(MINUTE);
        b.machine.lock().unwrap().breaks = true;
        assert!(b.run(Duration::from_millis(10)).is_empty());
        b.machine.lock().unwrap().breaks = false;
        assert_eq!(b.run(MINUTE), ["tracks"]);
        assert_eq!((b.openings(), b.machine.lock().unwrap().open_now), (2, 1));
    }

    #[test]
    fn sound_that_does_not_open_is_reported_once_and_tried_less_and_less_often() {
        let mut b = bench();
        b.machine.lock().unwrap().does_not_open = true;
        assert_eq!(b.run(Duration::from_millis(50)), ["lost"]);
        assert!(b.run(60 * MINUTE).is_empty());
        let openings = b.openings();
        assert!(
            (60..75).contains(&openings),
            "tried {openings} times in an hour"
        );

        b.machine.lock().unwrap().does_not_open = false;
        assert_eq!(b.run(2 * MINUTE), ["tracks", "back"]);
    }

    #[test]
    fn sound_that_opens_but_breaks_again_and_again_is_reported_too() {
        let mut b = bench();
        b.machine.lock().unwrap().breaks = true;
        let news = b.run(60 * MINUTE);
        assert_eq!(news.iter().filter(|n| **n == "lost").count(), 1);
        assert!(!news.contains(&"back"));
        assert!(b.openings() < 75);
        assert!(b.machine.lock().unwrap().open_now <= 1);
    }

    #[test]
    fn new_settings_reopen_the_sound() {
        let mut b = bench();
        b.run(MINUTE);
        b.keeper.set_config(AudioConfig::default());
        assert!(b.run(MINUTE).is_empty(), "the same settings change nothing");

        let louder = AudioConfig {
            sources: Vec::new(),
            ..AudioConfig::default()
        };
        b.keeper.set_config(louder.clone());
        assert_eq!(b.run(MINUTE), ["tracks"]);
        assert_eq!(b.machine.lock().unwrap().opened[1..], [louder]);
        assert_eq!(b.machine.lock().unwrap().open_now, 1);
    }

    /// The user may have changed what kept the sound from opening.
    #[test]
    fn new_settings_are_tried_at_once() {
        let mut b = bench();
        b.machine.lock().unwrap().does_not_open = true;
        b.run(60 * MINUTE);
        b.machine.lock().unwrap().does_not_open = false;
        b.keeper.set_config(AudioConfig {
            sources: Vec::new(),
            ..AudioConfig::default()
        });
        assert_eq!(b.run(Duration::from_millis(20)), ["tracks"]);
    }

    #[test]
    fn a_muted_microphone_stays_muted_when_the_sound_is_reopened() {
        let mut b = bench();
        b.keeper.set_mic_muted(true);
        b.run(MINUTE);
        assert_eq!(b.machine.lock().unwrap().muted, [true]);
        b.machine.lock().unwrap().breaks = true;
        b.run(Duration::from_millis(10));
        b.machine.lock().unwrap().breaks = false;
        b.run(MINUTE);
        assert_eq!(b.machine.lock().unwrap().muted, [true, true]);
        b.keeper.set_mic_muted(true);
        b.keeper.set_mic_muted(false);
        assert_eq!(b.machine.lock().unwrap().muted, [true, true, false]);
    }
}
