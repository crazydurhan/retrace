//! Records whole games to the disk, next to the replay in memory.
//!
//! It writes the packets of the replay, so nothing is encoded twice. All work happens on a thread
//! of its own: when the disk cannot keep up, the match ends, not the game or the replay.

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, RwLock, mpsc};
use std::thread::JoinHandle;

use chrono::{Local, TimeDelta};
use retrace_buffer::ReplayRingBuffer;
use retrace_config::RetraceConfig;
use retrace_core::{
    AudioTrackMetadata, ClockUs, CodecExtradata, ContainerFormat, EncodedAudioPacket,
    EncodedVideoPacket, Notifier, RetraceError, file_size, tr,
};
use retrace_gallery::{GalleryStore, MATCHES_FOLDER};
use retrace_media::RecordingFile;

use crate::auto_clip::Playing;
use crate::filename::unique_clip_path;
use crate::orchestrator::{EngineHardwareProvider, low_space_bytes};

/// Packets that may wait for the disk. Most of them are in the replay anyway, so they take little
/// memory of their own.
const MAX_WAITING_BYTES: usize = 128 << 20;

/// A file begins when this much is there. By then every track with sound has sent some, and a
/// shorter recording is not worth a file.
const MIN_LENGTH: ClockUs = ClockUs(3 * ClockUs::MICROS_PER_SEC);

/// After a longer pause in the video, for example while the screen is locked, a new file begins.
const MAX_PAUSE_US: i64 = 5 * ClockUs::MICROS_PER_SEC;

/// How much is recorded between two looks at the space on the disk. A power cut costs no more.
const CHECK_EVERY: ClockUs = ClockUs(10 * ClockUs::MICROS_PER_SEC);

/// A recording up to this long was only the start of the game if the game then says that it shows
/// its menu. A longer one is kept, in case the game was silent during a match.
const MAX_GAME_START_MS: u64 = 180_000;

/// What the recorder needs from the engine.
#[derive(Clone)]
pub(crate) struct Host {
    pub(crate) config: Arc<RwLock<RetraceConfig>>,
    pub(crate) gallery: Arc<Mutex<GalleryStore>>,
    pub(crate) notifier: Arc<dyn Notifier>,
    pub(crate) hardware: Arc<dyn EngineHardwareProvider>,
}

/// Takes the packets of the replay, and hands them to a [`Worker`] while a game runs.
pub(crate) struct MatchRecorder {
    host: Host,
    inner: Mutex<Inner>,
    /// Files that are not complete yet.
    being_written: Arc<Mutex<HashSet<PathBuf>>>,
}

#[derive(Default)]
struct Inner {
    /// Name of the running game, if it is to be recorded.
    game: Option<String>,
    /// What a game said last about being in a match, with the name of its program.
    told: Option<(&'static str, Playing)>,
    session: Option<Session>,
    /// Whether recording this game failed. Trying again would only fail again.
    gave_up: bool,
    /// Whether the engine is ending.
    closed: bool,
    workers: Vec<JoinHandle<()>>,
}

impl Inner {
    /// What the running game says about being in a match.
    fn playing(&self) -> Playing {
        match &self.told {
            Some((app, playing)) if self.is_running(app) => *playing,
            _ => Playing::Unknown,
        }
    }

    fn is_running(&self, app: &str) -> bool {
        let game = self.game.as_deref();
        game.is_some_and(|game| game.eq_ignore_ascii_case(app))
    }
}

/// The way to a worker. It completes the match once this is dropped.
struct Session {
    sender: mpsc::Sender<Message>,
    status: Arc<Status>,
}

#[derive(Default)]
struct Status {
    waiting_bytes: AtomicUsize,
    /// Set when the disk did not keep up.
    too_slow: AtomicBool,
    /// Set by the worker when it cannot go on.
    failed: AtomicBool,
}

enum Message {
    Video(EncodedVideoPacket),
    Audio(EncodedAudioPacket),
    Streams(CodecExtradata, Vec<AudioTrackMetadata>),
    /// This many kills of the user, just now.
    Kills(u32),
    /// The user marks this moment.
    Mark,
    /// What was recorded so far may only be the start of the game.
    NoMatchYet,
}

impl Message {
    fn byte_len(&self) -> usize {
        match self {
            Self::Video(pkt) => pkt.byte_len(),
            Self::Audio(pkt) => pkt.byte_len(),
            Self::Streams(..) | Self::Kills(_) | Self::Mark | Self::NoMatchYet => 0,
        }
    }
}

impl MatchRecorder {
    pub(crate) fn new(host: Host) -> Self {
        Self {
            host,
            inner: Mutex::default(),
            being_written: Arc::default(),
        }
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Says which game is to be recorded from now on. Another one ends the match of the last.
    pub(crate) fn set_game(&self, game: Option<&str>) {
        let mut inner = self.lock();
        if inner.game.as_deref() == game {
            return;
        }
        inner.session = None;
        inner.gave_up = false;
        inner.game = game.map(str::to_string);
        if game.is_none() {
            // What it said does not hold for the next time it runs.
            inner.told = None;
        }
    }

    /// Takes over whether the user is in a match of the game `app`.
    pub(crate) fn set_playing(&self, app: &'static str, playing: Playing) {
        let mut inner = self.lock();
        let before = inner.playing();
        match &mut inner.told {
            // The other game has nothing to say about this one.
            Some((told, _)) if *told != app && playing == Playing::Unknown => return,
            told => *told = Some((app, playing)),
        }
        if !inner.is_running(app) {
            return;
        }
        match (before, playing) {
            (Playing::Match(last), Playing::Match(now)) if last != now => {
                inner.session = None;
                inner.gave_up = false;
            }
            (Playing::Menu, Playing::Match(_)) => inner.gave_up = false,
            (_, Playing::Menu) => {
                let session = inner.session.take();
                if let Some(session) = session.filter(|_| before == Playing::Unknown) {
                    let _ = session.sender.send(Message::NoMatchYet);
                }
            }
            _ => {}
        }
    }

    /// Marks the present moment, if a match of `app` is being recorded.
    pub(crate) fn mark_kills(&self, app: &str, count: u32) {
        let inner = self.lock();
        if let Some(session) = inner.session.as_ref().filter(|_| inner.is_running(app)) {
            let _ = session.sender.send(Message::Kills(count));
        }
    }

    /// Completes the match because recording stops. It goes on in a new one if packets come again
    /// while the game still runs.
    pub(crate) fn end_match(&self) {
        self.lock().session = None;
    }

    /// Completes the match, and returns when its file is closed. Nothing is recorded afterwards.
    pub(crate) fn close(&self) {
        let workers = {
            let mut inner = self.lock();
            inner.session = None;
            inner.closed = true;
            std::mem::take(&mut inner.workers)
        };
        for worker in workers {
            let _ = worker.join();
        }
    }

    /// Files that are not complete yet.
    pub(crate) fn being_written(&self) -> HashSet<PathBuf> {
        let files = self.being_written.lock();
        files.unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// Marks the present moment for the user. Returns whether something is being recorded.
    pub(crate) fn mark_moment(&self) -> bool {
        let inner = self.lock();
        let session = inner.session.as_ref();
        session.is_some_and(|session| session.sender.send(Message::Mark).is_ok())
    }

    /// Takes a video packet as it was encoded. `replay` knows the streams.
    pub(crate) fn video(&self, pkt: &EncodedVideoPacket, replay: &ReplayRingBuffer) {
        self.send(replay, || Message::Video(pkt.clone()));
    }

    /// Takes an audio packet as it was encoded. `replay` knows the streams.
    pub(crate) fn audio(&self, pkt: &EncodedAudioPacket, replay: &ReplayRingBuffer) {
        self.send(replay, || Message::Audio(pkt.clone()));
    }

    /// Takes over the streams of `replay` after they may have changed.
    pub(crate) fn streams_changed(&self, replay: &ReplayRingBuffer) {
        if self.lock().session.is_some() {
            self.send(replay, || streams_of(replay));
        }
    }

    /// Never waits, because this runs where the game's frames are captured.
    fn send(&self, replay: &ReplayRingBuffer, message: impl FnOnce() -> Message) {
        let mut inner = self.lock();
        let Some(game) = &inner.game else {
            return;
        };
        if inner.gave_up || inner.closed || inner.playing() == Playing::Menu {
            return;
        }
        if inner.session.is_none() {
            let game = game.clone();
            inner.workers.retain(|worker| !worker.is_finished());
            match self.start(game) {
                Ok((session, worker)) => {
                    let _ = session.sender.send(streams_of(replay));
                    inner.session = Some(session);
                    inner.workers.push(worker);
                }
                Err(err) => {
                    tracing::warn!(error = %err, "match recording not started");
                    inner.gave_up = true;
                }
            }
        }
        let Some(session) = &inner.session else {
            return;
        };
        let message = message();
        let status = &session.status;
        let bytes = message.byte_len();
        let waiting = status.waiting_bytes.fetch_add(bytes, Ordering::Relaxed) + bytes;
        if waiting > MAX_WAITING_BYTES {
            status.too_slow.store(true, Ordering::Release);
        }
        let too_slow = status.too_slow.load(Ordering::Acquire);
        if too_slow
            || status.failed.load(Ordering::Acquire)
            || session.sender.send(message).is_err()
        {
            inner.session = None;
            inner.gave_up = true;
        }
    }

    fn start(&self, game: String) -> std::io::Result<(Session, JoinHandle<()>)> {
        let (sender, messages) = mpsc::channel();
        let status = Arc::new(Status::default());
        let (host, files) = (self.host.clone(), Arc::clone(&self.being_written));
        let worker_status = Arc::clone(&status);
        let worker = std::thread::Builder::new()
            .name("match-recorder".into())
            .spawn(move || Worker::new(host, game, files).run(messages, &worker_status))?;
        Ok((Session { sender, status }, worker))
    }
}

fn streams_of(replay: &ReplayRingBuffer) -> Message {
    Message::Streams(
        replay.video_extradata().clone(),
        replay.audio_tracks().to_vec(),
    )
}

/// Why a match ends before the game does.
#[derive(Debug)]
enum Trouble {
    TooSlow,
    /// This many bytes are left.
    DiskFull(u64),
    Failed(RetraceError),
}

impl From<RetraceError> for Trouble {
    fn from(err: RetraceError) -> Self {
        Self::Failed(err)
    }
}

impl Trouble {
    fn explain(&self) -> String {
        match self {
            Self::TooSlow => tr(
                "The disk cannot keep up. The replay goes on as usual.",
                "Disk yetişemiyor. Tuşla klip kaydetmek çalışmaya devam ediyor.",
            )
            .to_string(),
            Self::DiskFull(free) => {
                let left = file_size(*free);
                tr!(
                    "Only {left} left on the disk, which is needed for clips.",
                    "Diskte {left} kaldı. Bu yer klipler için ayrıldı."
                )
            }
            Self::Failed(err) => err.explain(),
        }
    }
}

struct SavedPart {
    id: i64,
    length_ms: u64,
    bytes: u64,
}

/// Writes one match into one file or, if the picture changes, several.
struct Worker {
    host: Host,
    game: String,
    being_written: Arc<Mutex<HashSet<PathBuf>>>,
    video: CodecExtradata,
    tracks: Vec<AudioTrackMetadata>,
    file: Option<RecordingFile>,
    /// Packets from before the file begins.
    held_video: Vec<EncodedVideoPacket>,
    held_audio: Vec<EncodedAudioPacket>,
    /// When the current file starts, and when its video ends so far.
    start: ClockUs,
    end: ClockUs,
    next_check: ClockUs,
    /// Whether another file begins at the next keyframe.
    split: bool,
    /// Places of the kills in the current file.
    kills: Vec<u64>,
    /// Places that the user marked in it.
    marks: Vec<u64>,
    /// Files that are complete.
    saved: Vec<SavedPart>,
}

impl Worker {
    fn new(host: Host, game: String, being_written: Arc<Mutex<HashSet<PathBuf>>>) -> Self {
        Self {
            host,
            game,
            being_written,
            video: CodecExtradata::new(retrace_core::VideoCodec::H264, 0, 0, 0, 1, Vec::new()),
            tracks: Vec::new(),
            file: None,
            held_video: Vec::new(),
            held_audio: Vec::new(),
            start: ClockUs::ZERO,
            end: ClockUs::ZERO,
            next_check: ClockUs::ZERO,
            split: false,
            kills: Vec::new(),
            marks: Vec::new(),
            saved: Vec::new(),
        }
    }

    fn run(mut self, messages: mpsc::Receiver<Message>, status: &Status) {
        tracing::info!(game = self.game, "recording the match");
        let mut result = Ok(());
        for message in &messages {
            let bytes = message.byte_len();
            result = self.take(message);
            status.waiting_bytes.fetch_sub(bytes, Ordering::Relaxed);
            if result.is_err() {
                status.failed.store(true, Ordering::Release);
                break;
            }
        }
        // Whatever still waits would only take memory.
        drop(messages);
        let closed = self.close_file();
        if status.too_slow.load(Ordering::Acquire) {
            result = Err(Trouble::TooSlow);
        }
        self.report(result.and(closed));
    }

    fn saved_ms(&self) -> u64 {
        self.saved.iter().map(|part| part.length_ms).sum()
    }

    fn report(&self, result: Result<(), Trouble>) {
        let saved_ms = self.saved_ms();
        let size = file_size(self.saved.iter().map(|part| part.bytes).sum());
        tracing::info!(length_ms = saved_ms, size, ?result, "match ended");
        match result {
            Err(trouble) => {
                let mut text = trouble.explain();
                if saved_ms > 0 {
                    text.push(' ');
                    text.push_str(tr(
                        "The match up to here is saved.",
                        "Maçın buraya kadarki kısmı kaydedildi.",
                    ));
                }
                let title = tr("Match recording stopped", "Maç kaydı durdu");
                self.host.notifier.notify_error(title, &text);
            }
            Ok(()) if saved_ms > 0 => self.host.notifier.notify_info(
                tr("Match recorded", "Maç kaydedildi"),
                &format!("{}, {}, {size}", self.game, length(saved_ms)),
            ),
            Ok(()) => {}
        }
    }

    fn take(&mut self, message: Message) -> Result<(), Trouble> {
        match message {
            Message::Video(pkt) => self.take_video(pkt),
            Message::Audio(pkt) => self.take_audio(pkt),
            Message::Streams(video, tracks) => {
                if video != self.video || tracks != self.tracks {
                    self.close_file()?;
                    self.video = video;
                    self.tracks = tracks;
                }
                Ok(())
            }
            Message::Kills(count) => {
                let at = self.position_ms();
                self.kills.extend((0..count).filter_map(|_| at));
                self.remember_marks();
                Ok(())
            }
            Message::Mark => {
                // Before the first picture, it belongs to the start of the file.
                self.marks.push(self.position_ms().unwrap_or(0));
                self.remember_marks();
                Ok(())
            }
            Message::NoMatchYet => self.drop_game_start(),
        }
    }

    /// The present moment in the current file, if it has begun.
    fn position_ms(&self) -> Option<u64> {
        let position = self.end.saturating_sub(self.start).0 / 1_000;
        self.has_begun()
            .then(|| u64::try_from(position).unwrap_or(0))
    }

    /// Writes the marks down now, so that they survive a crash.
    fn remember_marks(&self) {
        let Some(file) = &self.file else {
            return;
        };
        let (kills, marks) = (&self.kills, &self.marks);
        if let Err(err) = self.gallery().set_match_marks(file.path(), kills, marks) {
            tracing::warn!(error = %err, "moment of the match not marked");
        }
    }

    /// Deletes what was recorded before the game showed its menu.
    fn drop_game_start(&mut self) -> Result<(), Trouble> {
        self.close_file()?;
        if self.saved_ms() > MAX_GAME_START_MS {
            return Ok(());
        }
        for part in std::mem::take(&mut self.saved) {
            let deleted = self
                .own_gallery()
                .and_then(|mut store| store.delete_clip(part.id, true));
            match deleted {
                Ok(()) => tracing::info!("the start of the game is no match"),
                Err(err) => tracing::warn!(error = %err, "could not delete the game's start"),
            }
        }
        Ok(())
    }

    fn has_begun(&self) -> bool {
        self.file.is_some() || !self.held_video.is_empty()
    }

    fn take_video(&mut self, pkt: EncodedVideoPacket) -> Result<(), Trouble> {
        let jump = pkt.pts_us.0.saturating_sub(self.end.0);
        if self.has_begun()
            && (!(-MAX_PAUSE_US..=MAX_PAUSE_US).contains(&jump) || (self.split && pkt.is_keyframe))
        {
            self.close_file()?;
        }
        if !self.has_begun() {
            if !pkt.is_keyframe {
                return Ok(());
            }
            self.start = pkt.pts_us.min(pkt.dts_us);
            self.end = self.start;
            let start = self.start;
            self.held_audio.retain(|sound| sound.pts_us >= start);
        }
        let pkt_end = pkt.pts_us.saturating_add(ClockUs(pkt.duration_us.into()));
        self.end = self.end.max(pkt_end);

        if let Some(file) = &mut self.file {
            file.write(&[pkt], &[])?;
        } else {
            self.held_video.push(pkt);
            if self.end.saturating_sub(self.start) >= MIN_LENGTH {
                self.open_file()?;
            }
        }
        if self.file.is_some() && self.end >= self.next_check {
            self.next_check = self.end.saturating_add(CHECK_EVERY);
            self.check_file()?;
        }
        Ok(())
    }

    fn take_audio(&mut self, pkt: EncodedAudioPacket) -> Result<(), Trouble> {
        if self.has_begun() && pkt.pts_us < self.start {
            return Ok(());
        }
        if let Some(file) = &mut self.file {
            if file.has_track(pkt.track_index) {
                file.write(&[], &[pkt])?;
            } else if self.tracks.iter().any(|t| t.track_index == pkt.track_index) {
                // The file has no place for a track that was silent when it began.
                self.split = true;
            }
            return Ok(());
        }
        if !self.has_begun() {
            // The video of this sound may still be in the encoder, but not for long.
            let oldest = pkt.pts_us.saturating_sub(MIN_LENGTH);
            self.held_audio.retain(|sound| sound.pts_us >= oldest);
        }
        self.held_audio.push(pkt);
        Ok(())
    }

    fn open_file(&mut self) -> Result<(), Trouble> {
        self.make_room(0)?;
        let (folder, template) = {
            let config = self.host.config.read().unwrap_or_else(|e| e.into_inner());
            let replay = &config.replay;
            (
                replay.output_dir.join(MATCHES_FOLDER),
                replay.filename_template.clone(),
            )
        };
        std::fs::create_dir_all(&folder).map_err(RetraceError::from)?;
        let held = self.end.saturating_sub(self.start);
        let began = Local::now().naive_local() - TimeDelta::microseconds(held.0);
        let path = unique_clip_path(&folder, &template, &self.game, ContainerFormat::Fmp4, began);

        self.files().insert(path.clone());
        self.gallery().match_begun(&path, &self.game)?;
        let sounding: HashSet<u8> = self.held_audio.iter().map(|pkt| pkt.track_index).collect();
        let tracks: Vec<_> = self
            .tracks
            .iter()
            .filter(|track| sounding.contains(&track.track_index))
            .collect();
        let mut file = RecordingFile::create(&path, &self.video, &tracks, self.start)?;
        let written = file.write(&self.held_video, &self.held_audio);
        self.held_video.clear();
        self.held_audio.clear();
        self.next_check = self.end.saturating_add(CHECK_EVERY);
        self.file = Some(file);
        self.remember_marks();
        Ok(written?)
    }

    /// Completes the current file, if there is one, and adds it to the gallery.
    fn close_file(&mut self) -> Result<(), Trouble> {
        self.held_video.clear();
        self.held_audio.clear();
        self.split = false;
        self.kills.clear();
        self.marks.clear();
        let Some(file) = self.file.take() else {
            return Ok(());
        };
        let path = file.path().to_path_buf();
        // It plays without a proper end too, so it is added either way.
        let finished = file.finish();
        if let Err(err) = &finished {
            tracing::warn!(path = %path.display(), error = %err, "match file has no proper end");
        }
        // Reading it takes a moment, and clips must not wait for that.
        let added = self
            .own_gallery()
            .and_then(|mut store| store.register_match(&path, &self.game));
        match added {
            Ok(record) => self.saved.push(SavedPart {
                id: record.id,
                length_ms: record.duration_ms,
                bytes: record.size_bytes,
            }),
            Err(err) => {
                tracing::warn!(path = %path.display(), error = %err, "match not in the gallery");
            }
        }
        self.files().remove(&path);
        Ok(finished?)
    }

    fn check_file(&mut self) -> Result<(), Trouble> {
        let Some(file) = &self.file else {
            return Ok(());
        };
        file.flush_to_disk();
        let size = file.size_bytes();
        let limit = self.make_room(size)?;
        // Old files make room for new ones, so a file must not take all of it.
        self.split |= limit.is_some_and(|limit| size > limit / 2);
        Ok(())
    }

    /// Deletes old matches if they and the `current` bytes are over the limit, which it returns.
    /// Fails when the disk has only enough space for clips.
    fn make_room(&self, current: u64) -> Result<Option<u64>, Trouble> {
        let (folder, limit_gb, clip_mb) = {
            let config = self.host.config.read().unwrap_or_else(|e| e.into_inner());
            (
                config.replay.output_dir.clone(),
                config.match_recording.max_gb,
                config.replay.max_memory_mb,
            )
        };
        let limit = (limit_gb > 0).then(|| u64::from(limit_gb) << 30);
        if let Some(limit) = limit {
            let deleted = self
                .own_gallery()
                .and_then(|mut store| store.delete_oldest_matches(limit.saturating_sub(current)));
            if let Err(err) = deleted {
                tracing::warn!(error = %err, "could not delete old matches");
            }
        }
        match self.host.hardware.free_bytes(&folder) {
            Some(free) if free < 2 * low_space_bytes(clip_mb) => Err(Trouble::DiskFull(free)),
            _ => Ok(limit),
        }
    }

    fn files(&self) -> MutexGuard<'_, HashSet<PathBuf>> {
        self.being_written.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn gallery(&self) -> MutexGuard<'_, GalleryStore> {
        self.host.gallery.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// A connection of its own, for work that takes long.
    fn own_gallery(&self) -> Result<GalleryStore, RetraceError> {
        let (db_path, thumbs) = {
            let shared = self.gallery();
            (
                shared.db_path().to_path_buf(),
                shared.thumb_cache_dir().to_path_buf(),
            )
        };
        GalleryStore::open(&db_path, &thumbs)
    }
}

/// Writes how long a match is, without seconds from one minute on.
fn length(ms: u64) -> String {
    let secs = (ms + 500) / 1_000;
    let (hours, mins) = (secs / 3_600, secs / 60 % 60);
    match (hours, mins) {
        (0, 0) => tr!("{secs} s", "{secs} sn"),
        (0, _) => tr!("{mins} min", "{mins} dk"),
        _ => tr!("{hours} h {mins} min", "{hours} sa {mins} dk"),
    }
}

#[cfg(test)]
mod tests {
    use super::length;

    #[test]
    fn long_matches_are_given_in_hours_and_minutes() {
        assert_eq!(length(9_800), "10 s");
        assert_eq!(length(47 * 60_000 + 20_000), "47 min");
        assert_eq!(length(125 * 60_000), "2 h 5 min");
    }
}
