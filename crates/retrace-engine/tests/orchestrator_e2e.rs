use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use chrono::NaiveDate;
use retrace_config::{NotificationCorner, RetraceConfig};
use retrace_core::{
    AudioCodec, AudioDeviceInfo, AudioTrackMetadata, ClockUs, CodecExtradata, ContainerFormat,
    EncodedAudioPacket, EncodedVideoPacket, EncoderBackendKind, EncoderCapability, GpuAdapterInfo,
    GpuVendor, MonitorInfo, Notifier, ReplayState, SaveNotification, VideoCodec,
};
use retrace_engine::chime::{
    EMBEDDED_ALERT_WAV, EMBEDDED_CHIME_WAV, parse_pcm16_wav, scale_pcm16_volume,
};
use retrace_engine::filename::{render_clip_filename, unique_clip_path};
use retrace_engine::hotkey::{HotkeyKey, HotkeyModifiers, parse_hotkey_chord};
use retrace_engine::orchestrator::{
    EngineHandle, EngineHardwareProvider, EngineOrchestrator, EngineOrchestratorOptions,
    HardwareInventory, NullHardwareProvider,
};
use retrace_engine::toast_pill::compute_pill_origin;
use retrace_engine::tray::{TrayStatus, generate_status_icon_rgba};
use retrace_gallery::GalleryStore;
use retrace_ipc::{
    EngineEvent, EngineTelemetry, IpcClient, IpcEndpoint, IpcMessage, IpcRequest, IpcResponse,
};
use tempfile::TempDir;
use tokio::task::JoinHandle;

#[derive(Default)]
struct SpyNotifier {
    infos: Mutex<Vec<(String, String)>>,
    marked: std::sync::atomic::AtomicUsize,
    saved: Mutex<Vec<SaveNotification>>,
    errors: Mutex<Vec<(String, String)>>,
    hotkey_conflicts: Mutex<Vec<(String, String)>>,
    encoder_fallbacks: Mutex<Vec<(EncoderBackendKind, EncoderBackendKind, String)>>,
}

impl SpyNotifier {
    fn saved_notifications(&self) -> Vec<SaveNotification> {
        self.saved.lock().unwrap().clone()
    }

    fn error_notifications(&self) -> Vec<(String, String)> {
        self.errors.lock().unwrap().clone()
    }

    fn hotkey_conflicts(&self) -> Vec<(String, String)> {
        self.hotkey_conflicts.lock().unwrap().clone()
    }

    fn encoder_fallbacks(&self) -> Vec<(EncoderBackendKind, EncoderBackendKind, String)> {
        self.encoder_fallbacks.lock().unwrap().clone()
    }
}

impl Notifier for SpyNotifier {
    fn notify_clip_saved(&self, notification: &SaveNotification) {
        self.saved.lock().unwrap().push(notification.clone());
    }

    fn notify_error(&self, title: &str, message: &str) {
        self.errors
            .lock()
            .unwrap()
            .push((title.to_string(), message.to_string()));
    }

    fn notify_info(&self, title: &str, message: &str) {
        let text = (title.to_string(), message.to_string());
        self.infos.lock().unwrap().push(text);
    }

    fn notify_marked(&self) {
        self.marked
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    }

    fn notify_hotkey_conflict(&self, hotkey: &str, reason: &str) {
        self.hotkey_conflicts
            .lock()
            .unwrap()
            .push((hotkey.to_string(), reason.to_string()));
    }

    fn notify_encoder_fallback(
        &self,
        requested: EncoderBackendKind,
        active: EncoderBackendKind,
        reason: &str,
    ) {
        self.encoder_fallbacks
            .lock()
            .unwrap()
            .push((requested, active, reason.to_string()));
    }
}

#[cfg(feature = "ffmpeg")]
struct SampleStreamFixture {
    video_extradata: CodecExtradata,
    audio_tracks: Vec<AudioTrackMetadata>,
    video_frames: Vec<(Vec<u8>, bool)>,
    audio_frames: Vec<Vec<u8>>,
}

#[cfg(feature = "ffmpeg")]
fn detect_h264_encoder() -> &'static str {
    static ENCODER: OnceLock<&'static str> = OnceLock::new();
    ENCODER.get_or_init(|| {
        let output = Command::new("ffmpeg")
            .args(["-hide_banner", "-encoders"])
            .output()
            .expect("ffmpeg CLI must be available for orchestrator_e2e tests");
        assert!(
            output.status.success(),
            "ffmpeg -encoders failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let listing = String::from_utf8_lossy(&output.stdout);
        for candidate in ["libx264", "libopenh264", "h264_mf"] {
            if listing
                .lines()
                .any(|line| line.split_whitespace().nth(1) == Some(candidate))
            {
                return candidate;
            }
        }
        panic!(
            "no supported H.264 encoder (libx264, libopenh264, h264_mf) found in ffmpeg -encoders"
        );
    })
}

#[cfg(feature = "ffmpeg")]
fn build_h264_aac_fixture() -> &'static SampleStreamFixture {
    static FIXTURE: OnceLock<SampleStreamFixture> = OnceLock::new();
    FIXTURE.get_or_init(|| {
        let tmp = tempfile::tempdir().expect("create tempdir for ffmpeg elementary streams");
        let h264_path = tmp.path().join("stream.h264");
        let aac_path = tmp.path().join("stream.aac");

        let encoder = detect_h264_encoder();
        let mut video_cmd = Command::new("ffmpeg");
        video_cmd.args([
            "-hide_banner",
            "-loglevel",
            "error",
            "-y",
            "-f",
            "lavfi",
            "-i",
            "testsrc2=size=320x180:rate=30:duration=4",
            "-c:v",
            encoder,
            "-pix_fmt",
            "yuv420p",
            "-g",
            "30",
        ]);
        if encoder == "libx264" {
            video_cmd.args([
                "-preset",
                "ultrafast",
                "-keyint_min",
                "30",
                "-sc_threshold",
                "0",
                "-bf",
                "0",
                "-x264-params",
                "repeat-headers=1",
            ]);
        } else {
            video_cmd.args(["-b:v", "500k"]);
        }
        let video_out = video_cmd
            .args(["-f", "h264"])
            .arg(&h264_path)
            .output()
            .expect("ffmpeg CLI must be available for orchestrator_e2e tests");
        assert!(
            video_out.status.success(),
            "ffmpeg h264 generation failed: {}",
            String::from_utf8_lossy(&video_out.stderr)
        );

        let audio_out = Command::new("ffmpeg")
            .args([
                "-hide_banner",
                "-loglevel",
                "error",
                "-y",
                "-f",
                "lavfi",
                "-i",
                "sine=frequency=440:sample_rate=48000:duration=4",
                "-c:a",
                "aac",
                "-ac",
                "2",
                "-ar",
                "48000",
                "-b:a",
                "128k",
                "-f",
                "adts",
            ])
            .arg(&aac_path)
            .output()
            .expect("ffmpeg CLI must be available for orchestrator_e2e tests");
        assert!(
            audio_out.status.success(),
            "ffmpeg aac generation failed: {}",
            String::from_utf8_lossy(&audio_out.stderr)
        );

        let h264_bytes = std::fs::read(&h264_path).expect("read h264 stream");
        let (extradata_bytes, video_frames) = split_annexb_h264_access_units(&h264_bytes);
        assert!(
            !extradata_bytes.is_empty(),
            "must extract SPS/PPS extradata"
        );
        assert!(
            video_frames.len() >= 90,
            "expected >= 90 video frames, got {}",
            video_frames.len()
        );

        let aac_bytes = std::fs::read(&aac_path).expect("read adts aac stream");
        let audio_frames = split_adts_aac_frames(&aac_bytes);
        assert!(
            audio_frames.len() >= 140,
            "expected >= 140 AAC frames, got {}",
            audio_frames.len()
        );

        // ISO 14496-3 AudioSpecificConfig for AAC-LC, 48 kHz (idx 3), stereo (2 ch): 0x11 0x90.
        let audio_tracks = vec![AudioTrackMetadata {
            track_index: 0,
            name: "Oyun".to_string(),
            codec: AudioCodec::Aac,
            sample_rate: 48_000,
            channels: 2,
            bitrate_kbps: 128,
            extradata: vec![0x11, 0x90].into(),
        }];

        SampleStreamFixture {
            video_extradata: CodecExtradata::new(
                VideoCodec::H264,
                320,
                180,
                30,
                1,
                extradata_bytes,
            ),
            audio_tracks,
            video_frames,
            audio_frames,
        }
    })
}

#[cfg(feature = "ffmpeg")]
fn split_annexb_h264_access_units(data: &[u8]) -> (Vec<u8>, Vec<(Vec<u8>, bool)>) {
    let mut nal_starts = Vec::new();
    let mut i = 0usize;
    while i + 3 < data.len() {
        if data[i] == 0 && data[i + 1] == 0 && data[i + 2] == 0 && data[i + 3] == 1 {
            nal_starts.push((i, 4usize));
            i += 4;
        } else if data[i] == 0 && data[i + 1] == 0 && data[i + 2] == 1 {
            nal_starts.push((i, 3usize));
            i += 3;
        } else {
            i += 1;
        }
    }

    let mut sps: Option<Vec<u8>> = None;
    let mut pps: Option<Vec<u8>> = None;
    let mut pending_prefix = Vec::new();
    let mut frames = Vec::new();

    for idx in 0..nal_starts.len() {
        let (start, sc_len) = nal_starts[idx];
        let end = nal_starts
            .get(idx + 1)
            .map_or(data.len(), |&(next_start, _)| next_start);
        let nal = &data[start..end];
        if nal.len() <= sc_len {
            continue;
        }
        let nal_type = nal[sc_len] & 0x1F;
        match nal_type {
            7 => {
                if sps.is_none() {
                    sps = Some(nal.to_vec());
                }
                pending_prefix.extend_from_slice(nal);
            }
            8 => {
                if pps.is_none() {
                    pps = Some(nal.to_vec());
                }
                pending_prefix.extend_from_slice(nal);
            }
            6 | 9 => {
                pending_prefix.extend_from_slice(nal);
            }
            5 => {
                let mut pkt = std::mem::take(&mut pending_prefix);
                pkt.extend_from_slice(nal);
                frames.push((pkt, true));
            }
            1 => {
                let mut pkt = std::mem::take(&mut pending_prefix);
                pkt.extend_from_slice(nal);
                frames.push((pkt, false));
            }
            _ => {}
        }
    }

    let mut extradata = Vec::new();
    if let Some(s) = sps {
        extradata.extend_from_slice(&s);
    }
    if let Some(p) = pps {
        extradata.extend_from_slice(&p);
    }
    (extradata, frames)
}

#[cfg(feature = "ffmpeg")]
fn split_adts_aac_frames(data: &[u8]) -> Vec<Vec<u8>> {
    let mut frames = Vec::new();
    let mut pos = 0usize;
    while pos + 7 <= data.len() {
        if data[pos] != 0xFF || (data[pos + 1] & 0xF0) != 0xF0 {
            pos += 1;
            continue;
        }
        let protection_absent = (data[pos + 1] & 0x01) != 0;
        let header_len = if protection_absent { 7 } else { 9 };
        let frame_len = (((data[pos + 3] & 0x03) as usize) << 11)
            | ((data[pos + 4] as usize) << 3)
            | (((data[pos + 5] & 0xE0) as usize) >> 5);
        if frame_len <= header_len || pos + frame_len > data.len() {
            break;
        }
        frames.push(data[pos + header_len..pos + frame_len].to_vec());
        pos += frame_len;
    }
    frames
}

struct TestEngineHarness {
    _temp: TempDir,
    config_path: PathBuf,
    gallery_db_path: PathBuf,
    thumb_cache_dir: PathBuf,
    endpoint: IpcEndpoint,
    handle: EngineHandle,
    client: IpcClient,
    notifier: Arc<SpyNotifier>,
    server_task: JoinHandle<()>,
}

impl TestEngineHarness {
    async fn start_with_options(
        container: ContainerFormat,
        app_name: &str,
        hardware_override: Option<Arc<dyn EngineHardwareProvider>>,
        hotkey_conflict: Option<&str>,
    ) -> Self {
        let temp = tempfile::tempdir().expect("create tempdir");
        let output_dir = temp.path().join("clips");
        let config_path = temp.path().join("config.toml");
        let gallery_db_path = temp.path().join("gallery.db");
        let thumb_cache_dir = temp.path().join("thumbs");
        let endpoint = IpcEndpoint::unique_temp("retrace-engine-e2e");

        let mut config = RetraceConfig::default();
        // Not that of the computer, as the tests compare texts.
        config.general.language = "en".into();
        config.replay.output_dir = output_dir;
        config.replay.container = container;
        config.replay.duration_secs = 60;
        config.replay.max_memory_mb = 256;

        let notifier = Arc::new(SpyNotifier::default());
        let hardware: Arc<dyn EngineHardwareProvider> = hardware_override
            .unwrap_or_else(|| Arc::new(NullHardwareProvider::with_app_name(app_name)));

        #[cfg(feature = "ffmpeg")]
        let (video_extradata, audio_tracks) = {
            let f = build_h264_aac_fixture();
            (f.video_extradata.clone(), f.audio_tracks.clone())
        };
        #[cfg(not(feature = "ffmpeg"))]
        let (video_extradata, audio_tracks) = (
            CodecExtradata::new(VideoCodec::H264, 320, 180, 30, 1, vec![0, 0, 0, 1, 0x67]),
            vec![],
        );

        let orchestrator = EngineOrchestrator::bind(EngineOrchestratorOptions {
            config,
            config_path: config_path.clone(),
            ipc_endpoint: endpoint.clone(),
            gallery_db_path: gallery_db_path.clone(),
            thumb_cache_dir: thumb_cache_dir.clone(),
            fallback_dirs: vec![temp.path().join("fallback")],
            initial_video_extradata: video_extradata,
            initial_audio_tracks: audio_tracks,
            notifier: notifier.clone(),
            hardware,
            telemetry_tick_interval: Duration::from_secs(30),
        })
        .await
        .expect("bind orchestrator");

        let handle = orchestrator.handle();
        handle.set_replay_state(ReplayState::Buffering, None);

        if let Some(hotkey) = hotkey_conflict {
            handle.report_hotkey_conflict(
                hotkey,
                "ERROR_HOTKEY_ALREADY_REGISTERED (already owned by another application)",
            );
        }

        let server_task = tokio::spawn(async move {
            let _ = orchestrator.run().await;
        });

        let mut client = IpcClient::connect(&endpoint)
            .await
            .expect("connect IPC client");
        // Complete one roundtrip so server accept() + broadcast subscription is guaranteed active.
        let _ = client
            .request(IpcRequest::GetStatus)
            .await
            .expect("initial GetStatus handshake");

        Self {
            _temp: temp,
            config_path,
            gallery_db_path,
            thumb_cache_dir,
            endpoint,
            handle,
            client,
            notifier,
            server_task,
        }
    }

    async fn start_with_mock_h264_aac_stream() -> Self {
        Self::start_with_options(ContainerFormat::Fmp4, "Valorant", None, None).await
    }

    async fn start_with_hotkey_conflict(hotkey: &str) -> Self {
        Self::start_with_options(ContainerFormat::Fmp4, "Valorant", None, Some(hotkey)).await
    }

    #[cfg(feature = "ffmpeg")]
    async fn feed_seconds(&self, secs: u32) {
        self.feed_seconds_at(10_000_000, secs);
    }

    #[cfg(feature = "ffmpeg")]
    fn feed_seconds_at(&self, base_pts_us: i64, secs: u32) {
        let fixture = build_h264_aac_fixture();
        let fps = 30u32;
        let frame_dur_us = 33_333u32;
        let video_count = (secs as usize * fps as usize).min(fixture.video_frames.len());

        for (idx, (data, is_keyframe)) in fixture.video_frames.iter().enumerate().take(video_count)
        {
            let pts = ClockUs(base_pts_us + (idx as i64) * i64::from(frame_dur_us));
            self.handle.push_video_packet(EncodedVideoPacket::new(
                data.clone(),
                pts,
                pts,
                frame_dur_us,
                *is_keyframe,
            ));
        }

        let audio_dur_us = 21_333u32;
        let target_audio_us = i64::from(secs) * 1_000_000;
        for (idx, frame) in fixture.audio_frames.iter().enumerate() {
            let offset_us = ((idx as i64) * 1024 * 1_000_000) / 48_000;
            if offset_us >= target_audio_us {
                break;
            }
            self.handle.push_audio_packet(EncodedAudioPacket::new(
                0,
                frame.clone(),
                ClockUs(base_pts_us + offset_us),
                audio_dur_us,
            ));
        }
    }

    fn gallery_count(&self) -> usize {
        self.handle.gallery_count().expect("query gallery count")
    }

    async fn shutdown(self) {
        self.handle.request_shutdown();
        let _ = tokio::time::timeout(Duration::from_secs(5), self.server_task).await;
    }
}

#[cfg(feature = "ffmpeg")]
#[tokio::test]
async fn save_replay_over_ipc_flushes_valid_mp4_registers_gallery_and_notifies() {
    let mut env = TestEngineHarness::start_with_mock_h264_aac_stream().await;
    let mut subscriber = IpcClient::connect(&env.endpoint)
        .await
        .expect("connect event subscriber client");
    let _ = subscriber
        .request(IpcRequest::GetStatus)
        .await
        .expect("subscriber handshake");

    env.feed_seconds(3).await;

    let resp = env
        .client
        .request(IpcRequest::SaveReplay {
            duration_override_secs: Some(2),
        })
        .await
        .unwrap();

    let IpcResponse::ReplaySaved {
        path,
        duration_ms,
        size_bytes,
    } = resp
    else {
        panic!("expected ReplaySaved, got {resp:?}")
    };

    assert!(path.exists(), "saved clip must exist at {}", path.display());
    assert!(size_bytes > 0, "saved clip must be non-empty");
    assert!(
        duration_ms >= 1500,
        "saved clip duration_ms should be >= 1500, got {duration_ms}"
    );
    assert_eq!(env.gallery_count(), 1);
    assert_eq!(env.notifier.saved_notifications().len(), 1);

    let saved_notif = &env.notifier.saved_notifications()[0];
    assert_eq!(saved_notif.path, path);
    assert_eq!(saved_notif.app_name, "Valorant");
    assert_eq!(saved_notif.size_bytes, size_bytes);

    // Verify gallery row has a real probed duration and cached JPEG thumbnail.
    let store = GalleryStore::open(&env.gallery_db_path, &env.thumb_cache_dir).unwrap();
    let rec = store
        .get_clip_by_path(&path)
        .unwrap()
        .expect("clip must be registered in SQLite gallery");
    assert_eq!(rec.app_name, "Valorant");
    assert_eq!(rec.width, 320);
    assert_eq!(rec.height, 180);
    let thumb = rec
        .thumbnail_path
        .expect("gallery must extract JPEG thumbnail");
    assert!(thumb.exists(), "thumbnail file must exist on disk");

    // Verify EngineEvent::ClipSaved was broadcast over IPC.
    let event_msg = tokio::time::timeout(Duration::from_secs(3), subscriber.recv())
        .await
        .expect("timed out waiting for ClipSaved event")
        .expect("recv ClipSaved event");
    match event_msg {
        IpcMessage::Event(EngineEvent::ClipSaved {
            path: ev_path,
            app_name,
            duration_ms: ev_dur,
            size_bytes: ev_size,
        }) => {
            assert_eq!(ev_path, path);
            assert_eq!(app_name, "Valorant");
            assert_eq!(ev_dur, duration_ms);
            assert_eq!(ev_size, size_bytes);
        }
        other => panic!("expected EngineEvent::ClipSaved, got {other:?}"),
    }

    env.shutdown().await;
}

#[cfg(feature = "ffmpeg")]
#[tokio::test]
async fn gallery_failure_does_not_report_a_saved_clip_as_failed() {
    let mut env = TestEngineHarness::start_with_mock_h264_aac_stream().await;
    env.feed_seconds(3).await;
    rusqlite::Connection::open(&env.gallery_db_path)
        .and_then(|db| db.execute_batch("DROP TABLE clips"))
        .expect("break the gallery index");

    let resp = env
        .client
        .request(IpcRequest::SaveReplay {
            duration_override_secs: Some(2),
        })
        .await
        .unwrap();

    let IpcResponse::ReplaySaved { path, .. } = resp else {
        panic!("expected ReplaySaved, got {resp:?}")
    };
    assert!(path.exists());
    assert!(env.notifier.error_notifications().is_empty());
    assert_eq!(env.notifier.saved_notifications().len(), 1);

    env.shutdown().await;
}

#[tokio::test]
async fn hotkey_conflict_sets_telemetry_and_broadcasts_event() {
    let mut env = TestEngineHarness::start_with_hotkey_conflict("Alt+F10").await;
    let IpcResponse::Status(tel) = env.client.request(IpcRequest::GetStatus).await.unwrap() else {
        panic!("expected Status")
    };
    assert!(
        tel.hotkey_conflict.as_deref().unwrap().contains("Alt+F10"),
        "expected telemetry hotkey_conflict to mention Alt+F10, got {:?}",
        tel.hotkey_conflict
    );

    // Also verify a live conflict reported while connected broadcasts EngineEvent::HotkeyConflict.
    env.handle
        .report_hotkey_conflict("Ctrl+Shift+F9", "already owned by overlay");
    let event = tokio::time::timeout(Duration::from_secs(3), env.client.recv())
        .await
        .expect("timed out waiting for HotkeyConflict event")
        .expect("recv HotkeyConflict");
    match event {
        IpcMessage::Event(EngineEvent::HotkeyConflict { hotkey, reason }) => {
            assert_eq!(hotkey, "Ctrl+Shift+F9");
            assert!(reason.contains("overlay"));
        }
        other => panic!("expected EngineEvent::HotkeyConflict, got {other:?}"),
    }
    assert!(
        env.notifier
            .hotkey_conflicts()
            .iter()
            .any(|(hk, _)| hk == "Alt+F10")
    );

    env.shutdown().await;
}

#[tokio::test]
async fn encoder_fallback_updates_telemetry_notifies_and_broadcasts_event() {
    let mut env = TestEngineHarness::start_with_mock_h264_aac_stream().await;
    env.handle.report_encoder_fallback(
        EncoderBackendKind::NvencNative,
        EncoderBackendKind::MediaFoundationHmft,
        "NV_ENC_ERR_OUT_OF_MEMORY",
    );

    let event = tokio::time::timeout(Duration::from_secs(3), env.client.recv())
        .await
        .expect("timed out waiting for EncoderFallback event")
        .expect("recv EncoderFallback");
    match event {
        IpcMessage::Event(EngineEvent::EncoderFallback {
            requested,
            active,
            reason,
        }) => {
            assert_eq!(requested, EncoderBackendKind::NvencNative);
            assert_eq!(active, EncoderBackendKind::MediaFoundationHmft);
            assert!(reason.contains("OUT_OF_MEMORY"));
        }
        other => panic!("expected EngineEvent::EncoderFallback, got {other:?}"),
    }

    let IpcResponse::Status(tel) = env.client.request(IpcRequest::GetStatus).await.unwrap() else {
        panic!("expected Status");
    };
    assert_eq!(
        tel.active_backend,
        Some(EncoderBackendKind::MediaFoundationHmft)
    );
    assert_eq!(env.notifier.encoder_fallbacks().len(), 1);

    env.shutdown().await;
}

#[tokio::test]
async fn update_config_validates_rejects_invalid_and_persists_valid_atomically() {
    let mut env = TestEngineHarness::start_with_mock_h264_aac_stream().await;

    let IpcResponse::Config(mut cfg) = env.client.request(IpcRequest::GetConfig).await.unwrap()
    else {
        panic!("expected Config");
    };

    // Invalid config (duration_secs = 0) must be rejected without modifying active config.
    let mut invalid = cfg.clone();
    invalid.replay.duration_secs = 0;
    let resp = env
        .client
        .request(IpcRequest::UpdateConfig(invalid))
        .await
        .unwrap();
    assert!(
        matches!(resp, IpcResponse::Error { ref code, .. } if code == "INVALID_CONFIG"),
        "expected INVALID_CONFIG error, got {resp:?}"
    );
    assert!(
        !env.config_path.exists(),
        "invalid config must not be written to disk"
    );

    // Invalid hotkey syntax must also be rejected before writing config.toml.
    let mut bad_hk = cfg.clone();
    bad_hk.hotkeys.save_replay = "Alt+NotARealKey".to_string();
    let resp = env
        .client
        .request(IpcRequest::UpdateConfig(bad_hk))
        .await
        .unwrap();
    assert!(
        matches!(resp, IpcResponse::Error { ref code, .. } if code == "INVALID_CONFIG"),
        "expected INVALID_CONFIG for bad hotkey syntax, got {resp:?}"
    );
    assert!(
        !env.config_path.exists(),
        "invalid hotkey config must not be written to disk"
    );

    // Valid update must persist atomically to disk and update live config + telemetry.
    cfg.replay.duration_secs = 120;
    cfg.replay.max_memory_mb = 512;
    let resp = env
        .client
        .request(IpcRequest::UpdateConfig(cfg.clone()))
        .await
        .unwrap();
    assert_eq!(resp, IpcResponse::Ok);
    assert!(env.config_path.exists(), "valid config must be persisted");

    let IpcResponse::Config(reloaded) = env.client.request(IpcRequest::GetConfig).await.unwrap()
    else {
        panic!("expected Config");
    };
    assert_eq!(reloaded.replay.duration_secs, 120);
    assert_eq!(reloaded.replay.max_memory_mb, 512);

    let IpcResponse::Status(tel) = env.client.request(IpcRequest::GetStatus).await.unwrap() else {
        panic!("expected Status");
    };
    assert_eq!(tel.target_secs, 120);

    env.shutdown().await;
}

struct MockHardwareProvider {
    inventory: HardwareInventory,
    opened_folders: Mutex<Vec<PathBuf>>,
}

impl EngineHardwareProvider for MockHardwareProvider {
    fn list_hardware(&self) -> HardwareInventory {
        self.inventory.clone()
    }

    fn active_app_name(&self) -> String {
        "CounterStrike2".to_string()
    }

    fn open_clips_folder(&self, dir: &Path) -> Result<(), retrace_core::RetraceError> {
        std::fs::create_dir_all(dir)?;
        self.opened_folders.lock().unwrap().push(dir.to_path_buf());
        Ok(())
    }
}

#[tokio::test]
async fn start_stop_buffer_list_hardware_open_folder_and_shutdown_over_ipc() {
    let mock_hw = Arc::new(MockHardwareProvider {
        inventory: HardwareInventory {
            adapters: vec![GpuAdapterInfo {
                luid: 0x10DE_0001,
                name: "NVIDIA GeForce RTX 5060".to_string(),
                vendor: GpuVendor::Nvidia,
                dedicated_vram_mb: 8192,
            }],
            encoders: vec![EncoderCapability {
                adapter_luid: 0x10DE_0001,
                backend: EncoderBackendKind::NvencNative,
                codec: VideoCodec::Hevc,
                max_width: 8192,
                max_height: 8192,
                supports_b_frames: true,
                supports_lookahead: true,
            }],
            monitors: vec![MonitorInfo {
                id: "DISPLAY1".to_string(),
                name: "Primary Monitor".to_string(),
                adapter_luid: 0x10DE_0001,
                width: 2560,
                height: 1440,
                refresh_hz: 165,
                is_primary: true,
                is_hdr: false,
            }],
            audio_devices: vec![AudioDeviceInfo {
                id: "dev-out-1".to_string(),
                name: "Headphones".to_string(),
                is_input: false,
                is_default: true,
            }],
            process_loopback_supported: true,
        },
        opened_folders: Mutex::new(Vec::new()),
    });

    let mut env = TestEngineHarness::start_with_options(
        ContainerFormat::Fmp4,
        "CounterStrike2",
        Some(mock_hw.clone()),
        None,
    )
    .await;

    let resp = env.client.request(IpcRequest::StopBuffer).await.unwrap();
    assert_eq!(resp, IpcResponse::Ok);
    let IpcResponse::Status(tel) = env.client.request(IpcRequest::GetStatus).await.unwrap() else {
        panic!("expected Status");
    };
    assert_eq!(tel.state, ReplayState::Stopped);

    let resp = env.client.request(IpcRequest::StartBuffer).await.unwrap();
    assert_eq!(resp, IpcResponse::Ok);
    let IpcResponse::Status(tel) = env.client.request(IpcRequest::GetStatus).await.unwrap() else {
        panic!("expected Status");
    };
    assert_eq!(tel.state, ReplayState::Buffering);

    let resp = env.client.request(IpcRequest::ListHardware).await.unwrap();
    match resp {
        IpcResponse::Hardware {
            adapters,
            encoders,
            monitors,
            audio_devices,
            process_loopback_supported,
        } => {
            assert_eq!(adapters.len(), 1);
            assert_eq!(encoders.len(), 1);
            assert_eq!(monitors.len(), 1);
            assert_eq!(audio_devices.len(), 1);
            assert!(process_loopback_supported);
        }
        other => panic!("expected Hardware response, got {other:?}"),
    }

    let resp = env
        .client
        .request(IpcRequest::OpenClipsFolder)
        .await
        .unwrap();
    assert_eq!(resp, IpcResponse::Ok);
    assert_eq!(mock_hw.opened_folders.lock().unwrap().len(), 1);

    let resp = env
        .client
        .request(IpcRequest::ShutdownEngine)
        .await
        .unwrap();
    assert_eq!(resp, IpcResponse::Ok);

    tokio::time::timeout(Duration::from_secs(5), env.server_task)
        .await
        .expect("server task should exit promptly after ShutdownEngine")
        .expect("server task should join cleanly");
}

#[tokio::test]
async fn save_replay_with_nothing_recorded_says_why_and_notifies() {
    let mut env = TestEngineHarness::start_with_mock_h264_aac_stream().await;
    let save = IpcRequest::SaveReplay {
        duration_override_secs: None,
    };
    let resp = env.client.request(save.clone()).await.unwrap();
    assert!(
        matches!(resp, IpcResponse::Error { ref code, .. } if code == "NO_KEYFRAME"),
        "expected NO_KEYFRAME error, got {resp:?}"
    );
    env.client.request(IpcRequest::StopBuffer).await.unwrap();
    let resp = env.client.request(save).await.unwrap();
    assert!(
        matches!(resp, IpcResponse::Error { ref code, .. } if code == "NOT_RECORDING"),
        "expected NOT_RECORDING error, got {resp:?}"
    );
    let errors = env.notifier.error_notifications();
    assert_eq!(
        errors.len(),
        2,
        "failed IPC SaveReplay must invoke Notifier::notify_error"
    );
    assert!(
        errors[0].1.starts_with("Nothing is recorded yet"),
        "{errors:?}"
    );
    assert!(errors[1].1.starts_with("Recording is off"), "{errors:?}");

    // Direct handle trigger (used by global hotkey & system tray) must also notify on failure.
    let direct_err = env.handle.trigger_save_replay(None).await;
    assert!(direct_err.is_err());
    assert_eq!(
        env.notifier.error_notifications().len(),
        3,
        "failed hotkey/tray trigger_save_replay must invoke Notifier::notify_error"
    );
    env.shutdown().await;
}

struct StateRaceHardwareProvider {
    handle: Mutex<Option<EngineHandle>>,
    fail_start: std::sync::atomic::AtomicBool,
}

impl EngineHardwareProvider for StateRaceHardwareProvider {
    fn start_buffer(&self) -> Result<(), retrace_core::RetraceError> {
        if self.fail_start.load(std::sync::atomic::Ordering::Acquire) {
            return Err(retrace_core::RetraceError::Capture(
                "simulated adapter init failure".to_string(),
            ));
        }
        if let Some(handle) = self.handle.lock().unwrap().as_ref() {
            handle.set_replay_state(
                ReplayState::Recovering,
                Some("simulated immediate access lost".to_string()),
            );
        }
        Ok(())
    }
}

#[tokio::test]
async fn start_buffer_preserves_immediate_recovering_state_and_reverts_on_error() {
    let hw = Arc::new(StateRaceHardwareProvider {
        handle: Mutex::new(None),
        fail_start: std::sync::atomic::AtomicBool::new(false),
    });

    let mut env = TestEngineHarness::start_with_options(
        ContainerFormat::Fmp4,
        "Game",
        Some(hw.clone()),
        None,
    )
    .await;
    *hw.handle.lock().unwrap() = Some(env.handle.clone());

    assert_eq!(
        env.client.request(IpcRequest::StopBuffer).await.unwrap(),
        IpcResponse::Ok
    );
    assert_eq!(
        env.client.request(IpcRequest::StartBuffer).await.unwrap(),
        IpcResponse::Ok
    );
    let IpcResponse::Status(tel) = env.client.request(IpcRequest::GetStatus).await.unwrap() else {
        panic!("expected Status");
    };
    assert_eq!(
        tel.state,
        ReplayState::Recovering,
        "start_buffer must not clobber an immediate worker transition to Recovering"
    );

    // When hardware.start_buffer() returns Err from Stopped, state must revert to Stopped.
    assert_eq!(
        env.client.request(IpcRequest::StopBuffer).await.unwrap(),
        IpcResponse::Ok
    );
    hw.fail_start
        .store(true, std::sync::atomic::Ordering::Release);
    let err_resp = env.client.request(IpcRequest::StartBuffer).await.unwrap();
    assert!(
        matches!(err_resp, IpcResponse::Error { ref code, .. } if code == "CAPTURE_ERROR"),
        "expected CAPTURE_ERROR, got {err_resp:?}"
    );
    let IpcResponse::Status(tel) = env.client.request(IpcRequest::GetStatus).await.unwrap() else {
        panic!("expected Status");
    };
    assert_eq!(
        tel.state,
        ReplayState::Stopped,
        "failed start_buffer must revert telemetry state back to Stopped"
    );

    // Break mock cycle cleanly before shutdown.
    let _ = hw.handle.lock().unwrap().take();
    env.shutdown().await;
}

#[cfg(feature = "ffmpeg")]
#[tokio::test]
async fn back_to_back_saves_deduplicate_filenames_and_mkv_works() {
    let mut env =
        TestEngineHarness::start_with_options(ContainerFormat::Mkv, "Apex: Legends?", None, None)
            .await;
    env.feed_seconds(3).await;

    let r1 = env
        .client
        .request(IpcRequest::SaveReplay {
            duration_override_secs: Some(2),
        })
        .await
        .unwrap();
    let r2 = env
        .client
        .request(IpcRequest::SaveReplay {
            duration_override_secs: Some(2),
        })
        .await
        .unwrap();

    let (IpcResponse::ReplaySaved { path: p1, .. }, IpcResponse::ReplaySaved { path: p2, .. }) =
        (r1, r2)
    else {
        panic!("expected both saves to succeed");
    };

    assert_ne!(p1, p2, "back-to-back saves must produce distinct filenames");
    assert_eq!(p1.extension().and_then(|e| e.to_str()), Some("mkv"));
    assert_eq!(p2.extension().and_then(|e| e.to_str()), Some("mkv"));
    let name1 = p1.file_name().unwrap().to_string_lossy();
    assert!(!name1.contains(':'));
    assert!(!name1.contains('?'));
    assert_eq!(env.gallery_count(), 2);

    env.shutdown().await;
}

#[test]
fn filename_sanitization_and_deduplication_handles_windows_edge_cases() {
    let dt = NaiveDate::from_ymd_opt(2026, 12, 25)
        .unwrap()
        .and_hms_opt(20, 30, 45)
        .unwrap();

    assert_eq!(
        render_clip_filename("{date}_{time}_{app}", "Valorant", ContainerFormat::Fmp4, dt),
        "2026-12-25_20-30-45_Valorant.mp4"
    );
    assert_eq!(
        render_clip_filename("{date}_{time}_{app}", "Valorant", ContainerFormat::Mkv, dt),
        "2026-12-25_20-30-45_Valorant.mkv"
    );

    // Strips Windows forbidden chars <>:"/\|?* and ASCII control chars 0x00..=0x1F.
    let dirty = "Game<>:\"/\\|?*\x00\x07\x1FName...  ";
    let clean = retrace_core::sanitize_filename_component(dirty);
    assert!(!clean.chars().any(|c| "<>:\"/\\|?*".contains(c)));
    assert!(!clean.chars().any(|c| (c as u32) <= 0x1F));
    assert!(!clean.ends_with('.'));
    assert!(!clean.ends_with(' '));

    // Neutralizes Windows reserved device names (case-insensitive, even with dot suffix).
    for reserved in [
        "CON", "con", "PRN", "AUX", "NUL", "COM1", "COM9", "LPT1", "LPT9", "nul.txt",
    ] {
        let sanitized = retrace_core::sanitize_filename_component(reserved);
        let first_part = sanitized.split('.').next().unwrap_or("");
        assert_ne!(
            first_part.to_ascii_uppercase(),
            reserved.split('.').next().unwrap().to_ascii_uppercase(),
            "reserved Windows device name '{reserved}' must be neutralized, got '{sanitized}'"
        );
    }

    // Deduplication appends _2, _3 when files already exist.
    let tmp = tempfile::tempdir().unwrap();
    let p1 = unique_clip_path(
        tmp.path(),
        "{date}_{time}_{app}",
        "Valorant",
        ContainerFormat::Fmp4,
        dt,
    );
    assert_eq!(
        p1.file_name().unwrap().to_string_lossy(),
        "2026-12-25_20-30-45_Valorant.mp4"
    );
    std::fs::write(&p1, b"x").unwrap();

    let p2 = unique_clip_path(
        tmp.path(),
        "{date}_{time}_{app}",
        "Valorant",
        ContainerFormat::Fmp4,
        dt,
    );
    assert_eq!(
        p2.file_name().unwrap().to_string_lossy(),
        "2026-12-25_20-30-45_Valorant_2.mp4"
    );
    std::fs::write(&p2, b"x").unwrap();

    let p3 = unique_clip_path(
        tmp.path(),
        "{date}_{time}_{app}",
        "Valorant",
        ContainerFormat::Fmp4,
        dt,
    );
    assert_eq!(
        p3.file_name().unwrap().to_string_lossy(),
        "2026-12-25_20-30-45_Valorant_3.mp4"
    );
}

#[test]
fn hotkey_chord_parser_validates_chords_and_rejects_invalid_inputs() {
    let c1 = parse_hotkey_chord("Alt+F10").expect("Alt+F10 must parse");
    assert_eq!(
        c1.modifiers,
        HotkeyModifiers {
            alt: true,
            ctrl: false,
            shift: false,
            win: false,
        }
    );
    assert_eq!(c1.key, HotkeyKey::Function(10));
    assert_eq!(c1.vk_code, 0x79);

    let c2 = parse_hotkey_chord("  ctrl + SHIFT + f9 ").expect("Ctrl+Shift+F9 must parse");
    assert!(c2.modifiers.ctrl && c2.modifiers.shift && !c2.modifiers.alt && !c2.modifiers.win);
    assert_eq!(c2.key, HotkeyKey::Function(9));
    assert_eq!(c2.vk_code, 0x78);

    let c3 = parse_hotkey_chord("Win+Alt+S").expect("Win+Alt+S must parse");
    assert!(c3.modifiers.win && c3.modifiers.alt);
    assert_eq!(c3.vk_code, b'S' as u32);

    for invalid in [
        "",
        "   ",
        "Alt+",
        "+F10",
        "Alt++F10",
        "Alt+Ctrl",
        "Alt+A+B",
        "Alt+NotARealKey",
        "Alt+F25",
    ] {
        assert!(
            parse_hotkey_chord(invalid).is_err(),
            "hotkey '{invalid}' should be rejected"
        );
    }
}

#[test]
fn embedded_chime_wav_parses_cleanly_and_scales_volume() {
    let wav = parse_pcm16_wav(EMBEDDED_CHIME_WAV).expect("embedded chime.wav must parse");
    assert_eq!(wav.sample_rate, 48_000);
    assert_eq!(wav.channels, 2);
    assert_eq!(wav.bits_per_sample, 16);
    assert!(
        wav.samples_i16.len() >= 48_000 * 2 / 10,
        "chime should be at least 100ms"
    );
    assert!(
        wav.samples_i16.iter().any(|&s| s.abs() > 500),
        "chime must contain audible non-silent waveform"
    );

    let alert = parse_pcm16_wav(EMBEDDED_ALERT_WAV).expect("embedded alert.wav must parse");
    assert_eq!((alert.sample_rate, alert.channels), (48_000, 2));
    assert!(alert.samples_i16.iter().any(|&s| s.abs() > 500));

    let muted = scale_pcm16_volume(&wav.samples_i16, 0.0);
    assert!(muted.iter().all(|&s| s == 0));

    let half = scale_pcm16_volume(&wav.samples_i16, 0.5);
    let max_orig = wav
        .samples_i16
        .iter()
        .map(|s| s.unsigned_abs())
        .max()
        .unwrap();
    let max_half = half.iter().map(|s| s.unsigned_abs()).max().unwrap();
    assert!(max_half <= max_orig / 2 + 1 && max_half >= max_orig / 2 - 2);
}

#[test]
fn toast_pill_positioning_and_tray_status_icons() {
    let work = (0, 0, 1920, 1080);
    assert_eq!(
        compute_pill_origin(work, 360, 48, 24, NotificationCorner::TopLeft),
        (24, 24)
    );
    assert_eq!(
        compute_pill_origin(work, 360, 48, 24, NotificationCorner::TopRight),
        (1920 - 360 - 24, 24)
    );
    assert_eq!(
        compute_pill_origin(work, 360, 48, 24, NotificationCorner::BottomLeft),
        (24, 1080 - 48 - 24)
    );
    assert_eq!(
        compute_pill_origin(work, 360, 48, 24, NotificationCorner::BottomRight),
        (1920 - 360 - 24, 1080 - 48 - 24)
    );

    let mut tel = EngineTelemetry::default();
    assert_eq!(TrayStatus::from_telemetry(&tel), TrayStatus::Stopped);

    tel.state = ReplayState::Buffering;
    assert_eq!(TrayStatus::from_telemetry(&tel), TrayStatus::Buffering);

    tel.hotkey_conflict = Some("Alt+F10 conflict".into());
    assert_eq!(TrayStatus::from_telemetry(&tel), TrayStatus::HotkeyConflict);

    tel.hotkey_conflict = None;
    tel.state = ReplayState::Recovering;
    assert_eq!(TrayStatus::from_telemetry(&tel), TrayStatus::Recovering);

    let recording = generate_status_icon_rgba(TrayStatus::Buffering, 32);
    let recovering = generate_status_icon_rgba(TrayStatus::Recovering, 32);
    let stopped = generate_status_icon_rgba(TrayStatus::Stopped, 32);
    assert_eq!(recording.len(), 32 * 32 * 4);
    assert_ne!(recording, recovering);
    assert_ne!(recovering, stopped);
    assert_ne!(recording, stopped);
}

struct CountingStartHardwareProvider {
    starts: std::sync::atomic::AtomicUsize,
}

impl EngineHardwareProvider for CountingStartHardwareProvider {
    fn start_buffer(&self) -> Result<(), retrace_core::RetraceError> {
        self.starts
            .fetch_add(1, std::sync::atomic::Ordering::AcqRel);
        Ok(())
    }
}

#[tokio::test]
async fn shutdown_prevents_start_and_toggle_buffer_from_restarting_hardware() {
    let hw = Arc::new(CountingStartHardwareProvider {
        starts: std::sync::atomic::AtomicUsize::new(0),
    });
    let mut env = TestEngineHarness::start_with_options(
        ContainerFormat::Fmp4,
        "Game",
        Some(hw.clone()),
        None,
    )
    .await;

    assert_eq!(
        env.client.request(IpcRequest::StopBuffer).await.unwrap(),
        IpcResponse::Ok
    );
    assert_eq!(hw.starts.load(std::sync::atomic::Ordering::Acquire), 0);

    env.handle.request_shutdown();
    assert!(env.handle.start_buffer().is_ok());
    assert_eq!(env.handle.toggle_buffer().unwrap(), ReplayState::Stopped);
    assert_eq!(
        env.handle.toggle_buffer_async().await.unwrap(),
        ReplayState::Stopped
    );
    assert_eq!(
        hw.starts.load(std::sync::atomic::Ordering::Acquire),
        0,
        "shutdown must prevent start_buffer/toggle_buffer from invoking hardware.start_buffer"
    );
    assert_eq!(env.handle.get_status().state, ReplayState::Stopped);

    env.shutdown().await;
}

/// Recording hardware that takes long enough to start for another call to get in between.
#[derive(Default)]
struct SlowHardwareProvider {
    recording: std::sync::atomic::AtomicBool,
}

impl SlowHardwareProvider {
    fn is_recording(&self) -> bool {
        self.recording.load(std::sync::atomic::Ordering::Acquire)
    }
}

impl EngineHardwareProvider for SlowHardwareProvider {
    fn start_buffer(&self) -> Result<(), retrace_core::RetraceError> {
        std::thread::sleep(Duration::from_millis(200));
        self.recording
            .store(true, std::sync::atomic::Ordering::Release);
        Ok(())
    }

    fn stop_buffer(&self) -> Result<(), retrace_core::RetraceError> {
        self.recording
            .store(false, std::sync::atomic::Ordering::Release);
        Ok(())
    }
}

async fn start_with_slow_hardware() -> (TestEngineHarness, Arc<SlowHardwareProvider>) {
    let hw = Arc::new(SlowHardwareProvider::default());
    let env = TestEngineHarness::start_with_options(
        ContainerFormat::Fmp4,
        "Game",
        Some(hw.clone()),
        None,
    )
    .await;
    env.handle.set_replay_state(ReplayState::Stopped, None);
    (env, hw)
}

#[tokio::test]
async fn a_stop_during_a_start_never_leaves_a_hidden_recording() {
    let (env, hw) = start_with_slow_hardware().await;
    let stop_soon = async {
        tokio::time::sleep(Duration::from_millis(50)).await;
        env.handle.stop_buffer_async().await
    };
    let (started, stopped) = tokio::join!(env.handle.start_buffer_async(), stop_soon);
    started.unwrap();
    stopped.unwrap();

    assert_eq!(env.handle.get_status().state, ReplayState::Stopped);
    assert!(!hw.is_recording(), "still recording while it says stopped");
    env.shutdown().await;
}

#[tokio::test]
async fn two_quick_presses_of_the_toggle_key_end_where_they_began() {
    let (env, hw) = start_with_slow_hardware().await;
    let (first, second) = tokio::join!(
        env.handle.toggle_buffer_async(),
        env.handle.toggle_buffer_async()
    );
    let mut reported = [first.unwrap(), second.unwrap()];
    reported.sort_by_key(|state| *state == ReplayState::Stopped);

    assert_eq!(reported, [ReplayState::Buffering, ReplayState::Stopped]);
    assert_eq!(env.handle.get_status().state, ReplayState::Stopped);
    assert!(!hw.is_recording());
    env.shutdown().await;
}

/// The screen was locked in between, for less than the length of the replay and for much longer.
#[cfg(feature = "ffmpeg")]
#[tokio::test]
async fn a_clip_does_not_contain_the_time_the_screen_was_locked() {
    for (locked_secs, expected_ms) in [(30, 6_000), (8 * 3600, 3_000)] {
        let env = TestEngineHarness::start_with_mock_h264_aac_stream().await;
        env.feed_seconds_at(10_000_000, 3);
        env.feed_seconds_at((13 + locked_secs) * 1_000_000, 3);

        let saved = env.handle.trigger_save_replay(None).await.unwrap();
        assert!(
            saved.duration_ms.abs_diff(expected_ms) < 200,
            "locked for {locked_secs} s: the clip is {} ms long",
            saved.duration_ms
        );
        env.shutdown().await;
    }
}

/// The sound was restarted while the picture went on, as after a failure of the sound.
#[cfg(feature = "ffmpeg")]
#[tokio::test]
async fn sound_stays_in_step_with_the_picture_after_a_hole() {
    let env = TestEngineHarness::start_with_mock_h264_aac_stream().await;
    let fixture = build_h264_aac_fixture();
    for (idx, (data, is_keyframe)) in fixture.video_frames.iter().enumerate().take(120) {
        let pts = ClockUs(10_000_000 + idx as i64 * 33_333);
        let packet = EncodedVideoPacket::new(data.clone(), pts, pts, 33_333, *is_keyframe);
        env.handle.push_video_packet(packet);
    }
    let sound_at = |from_us: i64| {
        for (idx, frame) in fixture.audio_frames.iter().enumerate().take(47) {
            let pts = ClockUs(from_us + idx as i64 * 1024 * 1_000_000 / 48_000);
            let packet = EncodedAudioPacket::new(0, frame.clone(), pts, 21_333);
            env.handle.push_audio_packet(packet);
        }
    };
    sound_at(10_000_000);
    sound_at(12_500_000);

    let saved = env.handle.trigger_save_replay(None).await.unwrap();
    let probe = Command::new("ffprobe")
        .args(["-v", "error", "-select_streams", "a:0"])
        .args(["-show_entries", "packet=pts_time", "-of", "csv=p=0"])
        .arg(&saved.path)
        .output()
        .unwrap();
    let times: Vec<f64> = String::from_utf8_lossy(&probe.stdout)
        .lines()
        .filter_map(|line| line.trim_end_matches(',').parse().ok())
        .collect();
    assert_eq!(times.len(), 94);
    assert!((times[47] - times[0] - 2.5).abs() < 0.03, "{times:?}");
    env.shutdown().await;
}

/// Players show an empty track as a clip whose sound is broken.
#[cfg(feature = "ffmpeg")]
#[tokio::test]
async fn a_clip_without_any_sound_has_no_sound_track() {
    let env = TestEngineHarness::start_with_mock_h264_aac_stream().await;
    let fixture = build_h264_aac_fixture();
    for (idx, (data, is_keyframe)) in fixture.video_frames.iter().enumerate().take(60) {
        let pts = ClockUs(10_000_000 + idx as i64 * 33_333);
        let packet = EncodedVideoPacket::new(data.clone(), pts, pts, 33_333, *is_keyframe);
        env.handle.push_video_packet(packet);
    }

    let saved = env.handle.trigger_save_replay(None).await.unwrap();
    let probe = Command::new("ffprobe")
        .args(["-v", "error", "-show_entries", "stream=codec_type"])
        .args(["-of", "csv=p=0"])
        .arg(&saved.path)
        .output()
        .unwrap();
    let streams = String::from_utf8_lossy(&probe.stdout);
    assert_eq!(streams.split_whitespace().collect::<Vec<_>>(), ["video"]);
    env.shutdown().await;
}

#[cfg(feature = "ffmpeg")]
#[tokio::test(flavor = "multi_thread")]
async fn clips_are_written_one_at_a_time() {
    let env = TestEngineHarness::start_with_mock_h264_aac_stream().await;
    env.feed_seconds(3).await;
    let dir = env.handle.get_config().replay.output_dir;

    let done = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let watcher = std::thread::spawn({
        let done = Arc::clone(&done);
        move || {
            let mut most = 0;
            while !done.load(std::sync::atomic::Ordering::Acquire) {
                let unfinished = std::fs::read_dir(&dir)
                    .into_iter()
                    .flatten()
                    .flatten()
                    .filter(|entry| entry.path().extension().is_some_and(|ext| ext == "tmp"))
                    .count();
                most = most.max(unfinished);
            }
            most
        }
    });
    let saves: Vec<_> = (0..12)
        .map(|_| {
            let handle = env.handle.clone();
            tokio::spawn(async move { handle.trigger_save_replay(Some(2)).await })
        })
        .collect();
    let mut paths = std::collections::HashSet::new();
    for save in saves {
        paths.insert(save.await.unwrap().unwrap().path);
    }
    done.store(true, std::sync::atomic::Ordering::Release);

    assert_eq!(paths.len(), 12, "every press makes a clip of its own");
    assert_eq!(watcher.join().unwrap(), 1);
    env.shutdown().await;
}

#[cfg(feature = "ffmpeg")]
#[tokio::test]
async fn a_clip_goes_to_another_folder_if_the_chosen_one_cannot_be_used() {
    let env = TestEngineHarness::start_with_mock_h264_aac_stream().await;
    env.feed_seconds(3).await;
    let chosen = env.handle.get_config().replay.output_dir;
    std::fs::write(&chosen, "a file where the folder should be").unwrap();

    let saved = env.handle.trigger_save_replay(Some(2)).await.unwrap();

    let other = env._temp.path().join("fallback");
    assert_eq!(saved.path.parent(), Some(other.as_path()));
    assert!(saved.path.is_file());
    assert_eq!(env.gallery_count(), 1);
    assert_eq!(env.notifier.saved_notifications().len(), 1);
    let warnings = env.notifier.error_notifications();
    assert_eq!(warnings.len(), 1);
    assert!(
        warnings[0].1.contains(&other.display().to_string()),
        "{warnings:?}"
    );

    // Without any folder that works, the user learns about the chosen one.
    std::fs::remove_dir_all(&other).unwrap();
    std::fs::write(&other, "").unwrap();
    assert!(env.handle.trigger_save_replay(Some(2)).await.is_err());
    assert_eq!(env.notifier.saved_notifications().len(), 1);
    assert_eq!(env.notifier.error_notifications().len(), 2);
    env.shutdown().await;
}

/// Hardware on a computer with this much free space.
struct Disk(std::sync::atomic::AtomicU64);

impl EngineHardwareProvider for Disk {
    fn free_bytes(&self, _dir: &Path) -> Option<u64> {
        Some(self.0.load(std::sync::atomic::Ordering::Relaxed))
    }
}

#[cfg(feature = "ffmpeg")]
#[tokio::test]
async fn the_user_is_told_once_that_the_disk_is_almost_full() {
    let disk = Arc::new(Disk((600 << 20).into()));
    let env =
        TestEngineHarness::start_with_options(ContainerFormat::Fmp4, "", Some(disk.clone()), None)
            .await;
    env.feed_seconds(3).await;
    let warnings_after = async |free_mb: u64| {
        disk.0
            .store(free_mb << 20, std::sync::atomic::Ordering::Relaxed);
        env.handle.trigger_save_replay(Some(2)).await.unwrap();
        env.notifier.error_notifications().len()
    };

    // The replay may take 256 MB here, and two of them have to fit.
    assert_eq!(warnings_after(600).await, 0);
    assert_eq!(warnings_after(500).await, 1);
    assert_eq!(warnings_after(400).await, 1);
    assert_eq!(warnings_after(600).await, 1);
    assert_eq!(warnings_after(400).await, 2);
    env.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_almost_full_disk_is_reported_when_recording_starts() {
    let disk = Arc::new(Disk((100 << 20).into()));
    let env =
        TestEngineHarness::start_with_options(ContainerFormat::Fmp4, "", Some(disk), None).await;
    env.handle.start_buffer_async().await.unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
        while env.notifier.error_notifications().is_empty() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("a warning");
    env.shutdown().await;
}

#[cfg(feature = "ffmpeg")]
#[tokio::test(flavor = "multi_thread")]
async fn saving_does_not_wait_for_a_long_scan_of_the_folder() {
    let env = TestEngineHarness::start_with_mock_h264_aac_stream().await;
    env.feed_seconds(3).await;
    let first = env.handle.trigger_save_replay(Some(2)).await.unwrap().path;
    for i in 0..300 {
        std::fs::copy(&first, first.with_file_name(format!("old{i}.mp4"))).unwrap();
    }
    let handle = env.handle.clone();
    let scan = std::thread::spawn(move || handle.sync_gallery().unwrap());
    tokio::time::sleep(Duration::from_millis(50)).await;

    let saved = env.handle.trigger_save_replay(Some(2)).await.unwrap();

    assert!(!scan.is_finished(), "the clip waited for the scan");
    scan.join().unwrap();
    assert_eq!(env.gallery_count(), 302);
    let store = GalleryStore::open(&env.gallery_db_path, &env.thumb_cache_dir).unwrap();
    let clip = store.get_clip_by_path(&saved.path).unwrap().unwrap();
    assert!(clip.recorded);
    env.shutdown().await;
}

/// Hardware with a mute switch.
#[derive(Default)]
struct Microphone(std::sync::atomic::AtomicBool);

impl EngineHardwareProvider for Microphone {
    fn mic_muted(&self) -> bool {
        self.0.load(std::sync::atomic::Ordering::Relaxed)
    }

    fn toggle_mic_mute(&self) -> Result<bool, retrace_core::RetraceError> {
        let was = self.0.fetch_xor(true, std::sync::atomic::Ordering::Relaxed);
        Ok(!was)
    }
}

#[tokio::test]
async fn muting_the_microphone_is_shown_everywhere() {
    let microphone = Arc::new(Microphone::default());
    let mut env =
        TestEngineHarness::start_with_options(ContainerFormat::Fmp4, "", Some(microphone), None)
            .await;
    let titles = |env: &TestEngineHarness| {
        let infos = env.notifier.infos.lock().unwrap();
        infos
            .iter()
            .map(|(title, _)| title.clone())
            .collect::<Vec<_>>()
    };

    env.handle.toggle_mic_mute().unwrap();
    assert_eq!(titles(&env), ["Microphone muted"]);
    let IpcMessage::Event(EngineEvent::TelemetryTick(telemetry)) = env.client.recv().await.unwrap()
    else {
        panic!("the window learns about it at once");
    };
    assert!(telemetry.mic_muted);
    let tooltip = retrace_engine::format_tray_tooltip(&telemetry);
    assert!(tooltip.ends_with(", microphone muted"), "{tooltip}");

    let response = env.client.request(IpcRequest::ToggleMicMute).await.unwrap();
    assert_eq!(response, IpcResponse::Ok);
    assert!(!env.handle.get_status().mic_muted);
    assert_eq!(titles(&env), ["Microphone muted", "Microphone on"]);
    env.shutdown().await;
}

#[test]
fn own_windows_are_not_mistaken_for_the_recorded_app() {
    use retrace_engine::filename::is_retrace_process;
    assert!(is_retrace_process("retrace-ui"));
    assert!(is_retrace_process("Retrace-Engine"));
    assert!(!is_retrace_process("RetraceRacing"));
}

#[tokio::test]
async fn a_damaged_gallery_does_not_stop_the_engine() {
    let temp = tempfile::tempdir().unwrap();
    let clips = temp.path().join("clips");
    std::fs::create_dir(&clips).unwrap();
    std::fs::write(temp.path().join("gallery.db"), vec![0x5a; 8192]).unwrap();
    let leftover = clips.join("a.mp4.retrace.tmp");
    std::fs::File::create(&leftover)
        .unwrap()
        .set_modified(std::time::SystemTime::now() - Duration::from_secs(86_400))
        .unwrap();

    let mut config = RetraceConfig::default();
    config.replay.output_dir = clips;
    let notifier = Arc::new(SpyNotifier::default());
    let engine = EngineOrchestrator::bind(EngineOrchestratorOptions {
        config,
        config_path: temp.path().join("config.toml"),
        ipc_endpoint: IpcEndpoint::unique_temp("retrace-damaged-gallery"),
        gallery_db_path: temp.path().join("gallery.db"),
        thumb_cache_dir: temp.path().join("thumbs"),
        fallback_dirs: vec![],
        initial_video_extradata: CodecExtradata::new(VideoCodec::H264, 320, 180, 30, 1, vec![]),
        initial_audio_tracks: vec![],
        notifier: notifier.clone(),
        hardware: Arc::new(NullHardwareProvider::new()),
        telemetry_tick_interval: Duration::from_secs(30),
    })
    .await
    .unwrap();

    assert_eq!(notifier.infos.lock().unwrap().len(), 1);
    engine.handle().sync_gallery().unwrap();
    assert!(!leftover.exists());
}

/// Sends a message as CS2 does, to the address in the file that Retrace gave it.
#[cfg(feature = "ffmpeg")]
async fn game_says(file: &Path, state: &str, token: Option<&str>) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let text = std::fs::read_to_string(file).unwrap();
    let after = |start: &str| {
        let rest = &text[text.find(start).unwrap() + start.len()..];
        rest[..rest.find(['"', '/']).unwrap()].to_string()
    };
    let address = after("http://");
    let token = token.map_or_else(|| after("\"token\" \""), str::to_string);
    let body = format!(r#"{{"auth":{{"token":"{token}"}},{state}}}"#);
    let mut stream = tokio::net::TcpStream::connect(address).await.unwrap();
    let head = format!("POST / HTTP/1.1\r\nContent-Length: {}\r\n\r\n", body.len());
    stream.write_all((head + &body).as_bytes()).await.unwrap();
    let mut answer = [0; 64];
    assert!(stream.read(&mut answer).await.unwrap() > 0);
}

#[cfg(feature = "ffmpeg")]
async fn cs2_says(file: &Path, phase: &str, kills: u32, token: Option<&str>) {
    let state = format!(
        r#""provider":{{"steamid":"1"}},"map":{{"mode":"competitive","phase":"live"}},
            "round":{{"phase":"{phase}"}},
            "player":{{"steamid":"1","state":{{"health":90,"round_kills":{kills}}}}}"#
    );
    game_says(file, &state, token).await;
}

#[cfg(feature = "ffmpeg")]
async fn wait_until(what: &str, condition: impl Fn() -> bool) {
    for _ in 0..200 {
        if condition() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!("never happened: {what}");
}

#[cfg(feature = "ffmpeg")]
#[tokio::test]
async fn cs2_kills_save_a_clip_only_while_that_is_wanted() {
    use retrace_engine::auto_clip::{self, Timing};

    let mut env = TestEngineHarness::start_with_mock_h264_aac_stream().await;
    let steam = env._temp.path().join("Steam");
    let cfg = steam.join("steamapps/common/Counter-Strike Global Offensive/game/csgo/cfg");
    std::fs::create_dir_all(&cfg).unwrap();
    let file = cfg.join("gamestate_integration_retrace.cfg");
    let timing = Timing {
        lead: Duration::from_secs(1),
        tail: Duration::from_millis(100),
    };
    let service = tokio::spawn(auto_clip::run(env.handle.clone(), Some(steam), timing));

    let mut config = env.handle.get_config();
    config.auto_clips.cs2 = true;
    config.auto_clips.cs2_min_kills = 2;
    let update = IpcRequest::UpdateConfig(config.clone());
    env.client.request(update).await.unwrap();
    wait_until("the file for the game", || file.exists()).await;

    env.feed_seconds(4).await;
    cs2_says(&file, "freezetime", 0, None).await;
    cs2_says(&file, "live", 5, Some("a web page")).await;
    cs2_says(&file, "live", 2, None).await;
    cs2_says(&file, "over", 2, None).await;
    let notifier = env.notifier.clone();
    wait_until("the clip", || !notifier.saved_notifications().is_empty()).await;
    let saved = notifier.saved_notifications();
    assert_eq!(saved.len(), 1);
    assert_eq!(saved[0].app_name, "cs2", "not whatever is in front");
    assert_eq!(saved[0].auto_kills, Some(2));
    assert!((900..3_000).contains(&saved[0].duration_ms), "{saved:?}");

    // Nobody pressed a key, so there is nothing to complain about.
    env.client.request(IpcRequest::StopBuffer).await.unwrap();
    cs2_says(&file, "freezetime", 0, None).await;
    cs2_says(&file, "live", 3, None).await;
    cs2_says(&file, "over", 3, None).await;
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert_eq!(env.notifier.saved_notifications().len(), 1);
    assert_eq!(env.notifier.error_notifications(), []);

    config.auto_clips.cs2 = false;
    let update = IpcRequest::UpdateConfig(config);
    env.client.request(update).await.unwrap();
    wait_until("the file is gone", || !file.exists()).await;

    env.handle.request_shutdown();
    tokio::time::timeout(Duration::from_secs(5), service)
        .await
        .expect("ends with the engine")
        .unwrap();
    env.shutdown().await;
}

#[cfg(feature = "ffmpeg")]
#[tokio::test]
async fn dota_2_kills_save_a_clip_next_to_cs2() {
    use retrace_engine::auto_clip::{self, Timing};

    let mut env = TestEngineHarness::start_with_mock_h264_aac_stream().await;
    let steam = env._temp.path().join("Steam");
    let cs2 = steam.join("steamapps/common/Counter-Strike Global Offensive/game/csgo/cfg");
    let dota2 = steam.join("steamapps/common/dota 2 beta/game/dota/cfg");
    std::fs::create_dir_all(&cs2).unwrap();
    std::fs::create_dir_all(&dota2).unwrap();
    let name = "gamestate_integration_retrace.cfg";
    let (cs2, dota2) = (
        cs2.join(name),
        dota2.join("gamestate_integration").join(name),
    );
    // Fills almost the whole replay, so that the moment cannot wait long for more kills.
    let timing = Timing {
        lead: Duration::from_secs(12),
        tail: Duration::from_millis(100),
    };
    let service = tokio::spawn(auto_clip::run(env.handle.clone(), Some(steam), timing));

    let mut config = env.handle.get_config();
    config.replay.duration_secs = 15;
    config.auto_clips.cs2 = true;
    config.auto_clips.dota2 = true;
    let update = IpcRequest::UpdateConfig(config.clone());
    env.client.request(update).await.unwrap();
    wait_until("the files", || cs2.exists() && dota2.exists()).await;

    env.feed_seconds(15).await;
    let kills = |kills| format!(r#""player":{{"activity":"playing","kills":{kills}}}"#);
    game_says(&dota2, &kills(7), None).await;
    game_says(&dota2, &kills(10), None).await;
    let notifier = env.notifier.clone();
    for _ in 0..60 {
        if !notifier.saved_notifications().is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    let saved = notifier.saved_notifications();
    assert_eq!(saved.len(), 1);
    assert_eq!(saved[0].app_name, "dota2");
    assert_eq!(saved[0].auto_kills, Some(3));

    config.auto_clips.dota2 = false;
    let update = IpcRequest::UpdateConfig(config);
    env.client.request(update).await.unwrap();
    wait_until("its file is gone", || !dota2.exists()).await;
    assert!(cs2.exists(), "each game has its own switch");

    env.handle.request_shutdown();
    tokio::time::timeout(Duration::from_secs(5), service)
        .await
        .expect("ends with the engine")
        .unwrap();
    env.shutdown().await;
}

#[cfg(feature = "ffmpeg")]
impl TestEngineHarness {
    /// Matches in the gallery, oldest first.
    fn matches(&self) -> Vec<retrace_gallery::ClipRecord> {
        let store = GalleryStore::open(&self.gallery_db_path, &self.thumb_cache_dir).unwrap();
        let filter = retrace_gallery::GalleryFilter {
            matches: true,
            ..Default::default()
        };
        let mut matches = store.query(&filter).unwrap();
        matches.sort_by_key(|clip| clip.id);
        matches
    }

    fn infos(&self) -> Vec<(String, String)> {
        self.notifier.infos.lock().unwrap().clone()
    }

    /// Feeds two seconds of video for each of these starts, which are in seconds.
    fn feed_pairs(&self, starts: &[i64]) {
        for start in starts {
            self.feed_seconds_at(start * 1_000_000, 2);
        }
    }
}

#[cfg(feature = "ffmpeg")]
#[tokio::test]
async fn a_whole_game_is_recorded_next_to_the_replay() {
    let env = TestEngineHarness::start_with_mock_h264_aac_stream().await;
    env.feed_pairs(&[10]);
    env.handle.set_running_game(Some("Shooter"));
    env.feed_pairs(&[12, 14, 16, 18, 20]);
    let clip = env.handle.trigger_save_replay(Some(2)).await.unwrap();
    env.handle.set_running_game(None);
    env.feed_pairs(&[22]);
    wait_until("the end of the match", || !env.infos().is_empty()).await;

    let matches = env.matches();
    assert_eq!(matches.len(), 1);
    let game = &matches[0];
    assert_eq!((game.app_name.as_str(), game.recorded), ("Shooter", true));
    assert!(
        (9_500..10_500).contains(&game.duration_ms),
        "{} ms",
        game.duration_ms
    );
    assert_eq!(game.audio_track_names, ["Oyun"]);
    let folder = game.file_path.parent().unwrap();
    let in_clips = clip.path.parent().unwrap().join("Matches");
    assert_eq!(
        std::fs::canonicalize(folder).unwrap(),
        std::fs::canonicalize(in_clips).unwrap()
    );
    assert_eq!(env.gallery_count(), 1, "only the clip");
    let (title, text) = &env.infos()[0];
    assert_eq!(title, "Match recorded");
    assert!(text.starts_with("Shooter, 10 s, "), "{text}");
    assert_eq!(env.notifier.error_notifications(), []);
    env.shutdown().await;
}

#[cfg(feature = "ffmpeg")]
#[tokio::test]
async fn a_match_goes_on_in_a_new_file_when_the_picture_changes_or_pauses() {
    let env = TestEngineHarness::start_with_mock_h264_aac_stream().await;
    env.handle.set_running_game(Some("Shooter"));
    env.feed_pairs(&[10, 12]);
    // The screen was locked for half a minute.
    env.feed_pairs(&[44, 46, 48]);
    let mut other = build_h264_aac_fixture().video_extradata.clone();
    other.fps_num = 60;
    env.handle.update_video_extradata(other);
    env.feed_pairs(&[50, 52]);
    // Too short to be worth a file.
    env.feed_pairs(&[90]);
    env.handle.stop_buffer().unwrap();
    wait_until("the end of the match", || !env.infos().is_empty()).await;

    let lengths: Vec<_> = env
        .matches()
        .iter()
        .map(|part| (part.duration_ms + 500) / 1_000)
        .collect();
    assert_eq!(lengths, [4, 6, 4]);
    assert_eq!(env.infos().len(), 1, "told once for all parts");

    // The game still runs, so recording again means a match again.
    env.feed_pairs(&[100, 102]);
    env.handle.set_running_game(None);
    wait_until("the second end", || env.infos().len() == 2).await;
    assert_eq!(env.matches().len(), 4);
    env.shutdown().await;
}

#[cfg(feature = "ffmpeg")]
#[tokio::test]
async fn a_disk_that_is_too_slow_ends_the_match_but_not_the_replay() {
    let env = TestEngineHarness::start_with_mock_h264_aac_stream().await;
    env.handle.set_running_game(Some("Shooter"));
    env.feed_pairs(&[10, 12]);
    // More at once than any disk has to keep up with.
    env.handle.push_video_packet(EncodedVideoPacket::new(
        vec![0; 200 << 20],
        ClockUs(14_000_000),
        ClockUs(14_000_000),
        33_333,
        false,
    ));
    let errors = || env.notifier.error_notifications();
    wait_until("the message", || !errors().is_empty()).await;
    assert_eq!(errors()[0].0, "Match recording stopped");
    assert_eq!(env.matches().len(), 1, "what came before is kept");

    env.feed_pairs(&[15, 17]);
    env.handle.trigger_save_replay(Some(2)).await.unwrap();
    env.handle.set_running_game(None);
    env.handle.set_running_game(Some("Shooter"));
    env.feed_pairs(&[19, 21]);
    env.handle.set_running_game(None);
    wait_until("the next game", || !env.infos().is_empty()).await;
    assert_eq!(env.matches().len(), 2, "nothing more of the first game");
    assert_eq!(errors().len(), 1);
    env.shutdown().await;
}

#[cfg(feature = "ffmpeg")]
#[tokio::test]
async fn an_almost_full_disk_is_left_to_the_clips() {
    let disk = Arc::new(Disk((100 << 30).into()));
    let env =
        TestEngineHarness::start_with_options(ContainerFormat::Fmp4, "", Some(disk.clone()), None)
            .await;
    let errors = || env.notifier.error_notifications();
    env.handle.set_running_game(Some("Shooter"));
    env.feed_pairs(&[10, 12, 14]);
    wait_until("the file", || {
        std::fs::read_dir(env._temp.path().join("clips/Matches")).is_ok()
    })
    .await;
    // The replay may take 256 MB here. Two of them fit twice, but not much longer.
    disk.0
        .store(1000 << 20, std::sync::atomic::Ordering::Relaxed);
    env.feed_pairs(&[16, 18, 20, 22, 24, 26]);
    wait_until("the message", || !errors().is_empty()).await;
    assert_eq!(errors()[0].0, "Match recording stopped");
    assert!(errors()[0].1.contains("1000.0 MB"), "{:?}", errors());
    assert_eq!(env.matches().len(), 1);

    // Nothing is even started now.
    env.handle.set_running_game(Some("Racer"));
    env.feed_pairs(&[28, 30]);
    wait_until("the second message", || errors().len() == 2).await;
    assert_eq!(env.matches().len(), 1);
    env.shutdown().await;
}

#[cfg(feature = "ffmpeg")]
#[tokio::test]
async fn a_match_is_complete_when_the_engine_ends() {
    let env = TestEngineHarness::start_with_mock_h264_aac_stream().await;
    env.handle.set_running_game(Some("Shooter"));
    env.feed_pairs(&[10, 12, 14]);
    env.handle.request_shutdown();
    let mut env = env;
    tokio::time::timeout(Duration::from_secs(10), &mut env.server_task)
        .await
        .expect("ends")
        .unwrap();
    env.feed_pairs(&[16, 18]);

    let matches = env.matches();
    assert_eq!(matches.len(), 1);
    assert!(matches[0].duration_ms > 5_500);
}

#[cfg(feature = "ffmpeg")]
#[tokio::test]
async fn a_match_that_a_crash_interrupted_is_added_later() {
    let env = TestEngineHarness::start_with_mock_h264_aac_stream().await;
    env.feed_pairs(&[10]);
    let clip = env.handle.trigger_save_replay(Some(2)).await.unwrap();
    let left = clip.path.parent().unwrap().join("Matches/left.mp4");
    std::fs::create_dir_all(left.parent().unwrap()).unwrap();
    std::fs::copy(&clip.path, &left).unwrap();
    env.handle.sync_gallery().unwrap();
    assert_eq!(env.matches().len(), 1);
    assert_eq!(env.gallery_count(), 1);
    env.shutdown().await;
}

/// What CS2 says on `map`, or in its menu.
#[cfg(feature = "ffmpeg")]
async fn cs2_is_on(file: &Path, map: Option<&str>, round: &str, kills: u32) {
    let map = map.map_or_else(String::new, |map| {
        format!(
            r#""map":{{"mode":"competitive","name":"{map}","phase":"live"}},
                "round":{{"phase":"{round}"}},"#
        )
    });
    let state = format!(
        r#"{map}"provider":{{"steamid":"1"}},
            "player":{{"steamid":"1","state":{{"health":90,"round_kills":{kills}}}}}"#
    );
    game_says(file, &state, None).await;
    // It is answered before it is read.
    tokio::time::sleep(Duration::from_millis(150)).await;
}

#[cfg(feature = "ffmpeg")]
#[tokio::test]
async fn matches_of_cs2_are_split_and_their_kills_marked() {
    use retrace_engine::auto_clip::{self, Timing};

    let mut env = TestEngineHarness::start_with_mock_h264_aac_stream().await;
    let steam = env._temp.path().join("Steam");
    let cfg = steam.join("steamapps/common/Counter-Strike Global Offensive/game/csgo/cfg");
    std::fs::create_dir_all(&cfg).unwrap();
    let file = cfg.join("gamestate_integration_retrace.cfg");
    let timing = Timing {
        lead: Duration::from_secs(1),
        tail: Duration::from_millis(50),
    };
    let service = tokio::spawn(auto_clip::run(env.handle.clone(), Some(steam), timing));
    let mut config = env.handle.get_config();
    config.match_recording.enabled = true;
    config.auto_clips.cs2_min_kills = 1;
    let update = IpcRequest::UpdateConfig(config.clone());
    env.client.request(update).await.unwrap();
    wait_until("the file for the game", || file.exists()).await;

    // Starting the game and its menu are no match.
    env.handle.set_running_game(Some("cs2"));
    env.feed_pairs(&[10, 12]);
    cs2_is_on(&file, None, "", 0).await;
    env.feed_pairs(&[14, 16, 18]);

    cs2_is_on(&file, Some("de_mirage"), "freezetime", 0).await;
    env.feed_pairs(&[20, 22]);
    cs2_is_on(&file, Some("de_mirage"), "live", 1).await;
    env.feed_pairs(&[24, 26]);
    cs2_is_on(&file, Some("de_mirage"), "live", 3).await;
    env.feed_pairs(&[28]);
    cs2_is_on(&file, Some("de_nuke"), "freezetime", 0).await;
    env.feed_pairs(&[30, 32]);
    cs2_is_on(&file, None, "", 0).await;
    env.feed_pairs(&[34, 36]);
    wait_until("the end of both", || env.infos().len() == 2).await;
    env.handle.set_running_game(None);

    let matches = env.matches();
    let rounded = |ms: &u64| (ms + 500) / 1_000;
    let lengths: Vec<_> = matches
        .iter()
        .map(|clip| rounded(&clip.duration_ms))
        .collect();
    assert_eq!(lengths, [10, 4]);
    let kills: Vec<_> = matches[0].kill_marks.iter().map(rounded).collect();
    assert_eq!(kills, [4, 8, 8]);
    assert!(matches[1].kill_marks.is_empty());
    let folder = matches[0].file_path.parent().unwrap();
    assert_eq!(std::fs::read_dir(folder).unwrap().count(), 2);
    assert_eq!(env.notifier.saved_notifications().len(), 0, "no clips");
    assert_eq!(env.notifier.error_notifications(), []);

    config.match_recording.kill_marks = false;
    let update = IpcRequest::UpdateConfig(config);
    env.client.request(update).await.unwrap();
    wait_until("the file is gone", || !file.exists()).await;
    env.handle.request_shutdown();
    tokio::time::timeout(Duration::from_secs(5), service)
        .await
        .expect("ends with the engine")
        .unwrap();
    env.shutdown().await;
}

#[cfg(feature = "ffmpeg")]
#[tokio::test]
async fn the_user_marks_moments_of_any_game() {
    let env = TestEngineHarness::start_with_mock_h264_aac_stream().await;
    env.feed_pairs(&[10]);
    env.handle.mark_moment();
    let infos = env.infos();
    assert_eq!(infos.len(), 1, "it says why nothing happens");
    assert_eq!(infos[0].0, "Nothing to mark");

    env.handle.set_running_game(Some("Shooter"));
    env.feed_pairs(&[12]);
    env.handle.mark_moment();
    env.feed_pairs(&[14, 16, 18]);
    env.handle.mark_moment();
    env.feed_pairs(&[20]);
    env.handle.set_running_game(None);
    wait_until("the end of the match", || env.infos().len() == 2).await;

    let matches = env.matches();
    let marks: Vec<_> = matches[0]
        .user_marks
        .iter()
        .map(|ms| (ms + 500) / 1_000)
        .collect();
    assert_eq!(marks, [2, 8]);
    assert!(matches[0].kill_marks.is_empty());
    let marked = env
        .notifier
        .marked
        .load(std::sync::atomic::Ordering::Relaxed);
    assert_eq!(marked, 2);
    assert_eq!(env.notifier.error_notifications(), []);
    env.shutdown().await;
}
