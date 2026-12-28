use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use retrace_core::{
    AudioCapturePipeline, AudioCodec, AudioDeviceInfo, AudioTrackMetadata, CaptureTarget, ClockUs,
    CodecExtradata, ContainerFormat, EncodedAudioPacket, EncodedVideoPacket, EncoderBackendKind,
    EncoderCapability, FrameSource, FrameSurface, GpuAdapterInfo, GpuVendor, MonitorInfo,
    NativeSurfaceHandle, NativeSurfaceKind, Notifier, RateControl, ReplayState, RetraceError,
    SaveNotification, TracingNotifier, VideoCodec, VideoEncoder, VideoFrame,
};

#[test]
fn clock_us_conversions_and_ordering() {
    let a = ClockUs::from_secs_f64(1.5);
    assert_eq!(a.0, 1_500_000);
    assert!((a.as_secs_f64() - 1.5).abs() < 1e-6);
    assert_eq!(a.checked_sub(ClockUs(500_000)), Some(ClockUs(1_000_000)));
    assert!(ClockUs(500_000) < a);
    assert_eq!(ClockUs(i64::MIN).checked_sub(ClockUs(1)), None);
}

#[test]
fn encoded_video_packet_clone_shares_arc_without_copy() {
    let pkt = EncodedVideoPacket::new(
        vec![0u8; 4096],
        ClockUs(33_333),
        ClockUs(16_666),
        16_667,
        true,
    );
    let cloned = pkt.clone();
    assert!(Arc::ptr_eq(&pkt.data, &cloned.data));
    assert!(cloned.is_keyframe);
    assert_eq!(cloned.byte_len(), 4096);
}

#[test]
fn encoded_audio_packet_clone_shares_arc_without_copy() {
    let pkt = EncodedAudioPacket::new(1, vec![7u8; 512], ClockUs(21_333), 21_333);
    let cloned = pkt.clone();
    assert!(Arc::ptr_eq(&pkt.data, &cloned.data));
    assert_eq!(cloned.track_index, 1);
    assert_eq!(cloned.byte_len(), 512);
}

#[test]
fn deferred_v1_1_error_displays_roadmap_hint() {
    let err = RetraceError::DeferredToV1_1("AMD AMF Native");
    assert!(err.to_string().contains("V1.1"));

    let conflict = RetraceError::HotkeyConflict("Alt+F10".to_string());
    assert!(conflict.to_string().contains("Alt+F10"));

    assert!(!RetraceError::DeviceLost.to_string().is_empty());
    assert!(!RetraceError::NoKeyframeAvailable.to_string().is_empty());
}

fn assert_json_roundtrip<T>(value: &T)
where
    T: serde::Serialize + for<'de> serde::Deserialize<'de> + PartialEq + std::fmt::Debug,
{
    let json = serde_json::to_string(value).expect("serialize core type to json");
    let decoded: T = serde_json::from_str(&json).expect("deserialize core type from json");
    assert_eq!(&decoded, value);
}

#[test]
fn core_data_types_serialize_and_deserialize_roundtrip() {
    assert_json_roundtrip(&ClockUs(1_234_567));
    for codec in [VideoCodec::H264, VideoCodec::Hevc, VideoCodec::Av1] {
        assert_json_roundtrip(&codec);
    }
    for codec in [AudioCodec::Aac, AudioCodec::Opus] {
        assert_json_roundtrip(&codec);
    }
    for fmt in [ContainerFormat::Fmp4, ContainerFormat::Mkv] {
        assert_json_roundtrip(&fmt);
    }
    assert_eq!(ContainerFormat::Fmp4.extension(), "mp4");
    assert_eq!(ContainerFormat::Mkv.extension(), "mkv");

    for rc in [RateControl::Cbr, RateControl::Vbr, RateControl::Cqp] {
        assert_json_roundtrip(&rc);
    }
    for vendor in [
        GpuVendor::Nvidia,
        GpuVendor::Amd,
        GpuVendor::Intel,
        GpuVendor::Unknown,
    ] {
        assert_json_roundtrip(&vendor);
    }
    for backend in [
        EncoderBackendKind::NvencNative,
        EncoderBackendKind::AmfNative,
        EncoderBackendKind::OneVplNative,
        EncoderBackendKind::MediaFoundationHmft,
    ] {
        assert_json_roundtrip(&backend);
    }
    for state in [
        ReplayState::Stopped,
        ReplayState::Buffering,
        ReplayState::Recovering,
        ReplayState::Error,
    ] {
        assert_json_roundtrip(&state);
    }

    let adapter = GpuAdapterInfo {
        luid: 0x0000_0000_0001_2345,
        name: "NVIDIA GeForce RTX 5060 Laptop GPU".to_string(),
        vendor: GpuVendor::Nvidia,
        dedicated_vram_mb: 8192,
    };
    assert_json_roundtrip(&adapter);

    let cap = EncoderCapability {
        adapter_luid: adapter.luid,
        backend: EncoderBackendKind::NvencNative,
        codec: VideoCodec::Av1,
        max_width: 7680,
        max_height: 4320,
        supports_b_frames: true,
        supports_lookahead: true,
    };
    assert_json_roundtrip(&cap);

    let track = AudioTrackMetadata {
        track_index: 0,
        name: "Mixed Output".to_string(),
        codec: AudioCodec::Aac,
        sample_rate: 48_000,
        channels: 2,
        bitrate_kbps: 192,
        extradata: Arc::from([0x11u8, 0x90u8]),
    };
    assert_json_roundtrip(&track);

    let monitor = MonitorInfo {
        id: r"\\.\DISPLAY1".to_string(),
        name: "Built-in Display".to_string(),
        adapter_luid: 0x0000_0000_0001_0001,
        width: 2560,
        height: 1600,
        refresh_hz: 165,
        is_primary: true,
        is_hdr: true,
    };
    assert_json_roundtrip(&monitor);

    let audio_dev = AudioDeviceInfo {
        id: "{0.0.0.00000000}.{11111111-2222-3333-4444-555555555555}".to_string(),
        name: "Headphones (USB DAC)".to_string(),
        is_input: false,
        is_default: true,
    };
    assert_json_roundtrip(&audio_dev);

    assert_json_roundtrip(&CaptureTarget::PrimaryMonitor);
    assert_json_roundtrip(&CaptureTarget::MonitorId(monitor.id.clone()));

    let extradata = CodecExtradata::new(
        VideoCodec::Hevc,
        1920,
        1080,
        60,
        1,
        vec![0x00, 0x00, 0x00, 0x01, 0x40],
    );
    assert_json_roundtrip(&extradata);

    let video_pkt = EncodedVideoPacket::new(
        vec![0x00, 0x00, 0x01, 0x65, 0x88],
        ClockUs(33_333),
        ClockUs(16_666),
        16_667,
        true,
    );
    assert_json_roundtrip(&video_pkt);

    let audio_pkt =
        EncodedAudioPacket::new(2, vec![0xDE, 0xAD, 0xBE, 0xEF], ClockUs(21_333), 21_333);
    assert_json_roundtrip(&audio_pkt);

    let notification = SaveNotification {
        path: PathBuf::from("/clips/2026-12-22_22-14-00_Valorant.mp4"),
        app_name: "Valorant".to_string(),
        duration_ms: 60_000,
        size_bytes: 38_400_000,
        auto_kills: None,
    };
    assert_json_roundtrip(&notification);

    for kind in [
        NativeSurfaceKind::D3d11Texture2D,
        NativeSurfaceKind::DmaBufFd,
    ] {
        assert_json_roundtrip(&kind);
    }
}

#[test]
fn gpu_vendor_maps_pci_vendor_ids() {
    assert_eq!(GpuVendor::from_pci_vendor_id(0x10DE), GpuVendor::Nvidia);
    assert_eq!(GpuVendor::from_pci_vendor_id(0x1002), GpuVendor::Amd);
    assert_eq!(GpuVendor::from_pci_vendor_id(0x1022), GpuVendor::Amd);
    assert_eq!(GpuVendor::from_pci_vendor_id(0x8086), GpuVendor::Intel);
    assert_eq!(GpuVendor::from_pci_vendor_id(0x1414), GpuVendor::Unknown);
}

struct MockSource {
    target: CaptureTarget,
    monitor: MonitorInfo,
}

impl FrameSource for MockSource {
    fn target(&self) -> &CaptureTarget {
        &self.target
    }

    fn monitor_info(&self) -> Option<MonitorInfo> {
        Some(self.monitor.clone())
    }

    fn acquire_frame(&mut self, _timeout: Duration) -> Result<Option<VideoFrame>, RetraceError> {
        Ok(Some(VideoFrame {
            surface: FrameSurface::Synthetic,
            width: self.monitor.width,
            height: self.monitor.height,
            pts_us: ClockUs(16_667),
            duration_us: 16_667,
            is_hdr_tonemapped: self.monitor.is_hdr,
        }))
    }

    fn reconfigure(&mut self) -> Result<(), RetraceError> {
        Ok(())
    }

    fn is_hdr_active(&self) -> bool {
        self.monitor.is_hdr
    }
}

struct MockEncoder {
    pending_idr: bool,
    extradata: CodecExtradata,
}

impl VideoEncoder for MockEncoder {
    fn backend(&self) -> EncoderBackendKind {
        EncoderBackendKind::NvencNative
    }

    fn codec(&self) -> VideoCodec {
        self.extradata.video_codec
    }

    fn extradata(&self) -> CodecExtradata {
        self.extradata.clone()
    }

    fn request_keyframe(&mut self) {
        self.pending_idr = true;
    }

    fn encode(
        &mut self,
        frame: &VideoFrame,
        force_keyframe: bool,
    ) -> Result<Vec<EncodedVideoPacket>, RetraceError> {
        let is_keyframe = force_keyframe || std::mem::take(&mut self.pending_idr);
        Ok(vec![EncodedVideoPacket::new(
            vec![0xAA; 64],
            frame.pts_us,
            frame.pts_us,
            frame.duration_us,
            is_keyframe,
        )])
    }

    fn flush(&mut self) -> Result<Vec<EncodedVideoPacket>, RetraceError> {
        Ok(Vec::new())
    }
}

struct MockAudio {
    muted: bool,
}

impl AudioCapturePipeline for MockAudio {
    fn tracks(&self) -> Vec<AudioTrackMetadata> {
        vec![AudioTrackMetadata {
            track_index: 0,
            name: "Mixed".to_string(),
            codec: AudioCodec::Aac,
            sample_rate: 48_000,
            channels: 2,
            bitrate_kbps: 192,
            extradata: Arc::from([0x11u8, 0x90u8]),
        }]
    }

    fn start(&mut self) -> Result<(), RetraceError> {
        Ok(())
    }

    fn stop(&mut self) -> Result<(), RetraceError> {
        Ok(())
    }

    fn drain_packets(&mut self) -> Result<Vec<EncodedAudioPacket>, RetraceError> {
        Ok(vec![EncodedAudioPacket::new(
            0,
            vec![0u8; 32],
            ClockUs(0),
            21_333,
        )])
    }

    fn set_mic_muted(&mut self, muted: bool) -> Result<(), RetraceError> {
        self.muted = muted;
        Ok(())
    }
}

#[derive(Default)]
struct SpyNotifier {
    saved: Mutex<Vec<SaveNotification>>,
    errors: Mutex<Vec<(String, String)>>,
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
}

#[test]
fn core_traits_are_object_safe_and_usable_as_trait_objects() {
    let mut source: Box<dyn FrameSource> = Box::new(MockSource {
        target: CaptureTarget::PrimaryMonitor,
        monitor: MonitorInfo {
            id: "DISPLAY1".to_string(),
            name: "Primary".to_string(),
            adapter_luid: 1,
            width: 1920,
            height: 1080,
            refresh_hz: 60,
            is_primary: true,
            is_hdr: false,
        },
    });
    let mut encoder: Box<dyn VideoEncoder> = Box::new(MockEncoder {
        pending_idr: false,
        extradata: CodecExtradata::new(VideoCodec::H264, 1920, 1080, 60, 1, vec![1, 2, 3]),
    });
    let mut audio: Box<dyn AudioCapturePipeline> = Box::new(MockAudio { muted: false });
    let spy = Arc::new(SpyNotifier::default());
    let notifier: Arc<dyn Notifier> = spy.clone();

    assert_eq!(source.target(), &CaptureTarget::PrimaryMonitor);
    let frame = source
        .acquire_frame(Duration::from_millis(16))
        .unwrap()
        .expect("frame produced");
    encoder.request_keyframe();
    let packets = encoder.encode(&frame, false).unwrap();
    assert_eq!(packets.len(), 1);
    assert!(packets[0].is_keyframe);
    assert!(encoder.flush().unwrap().is_empty());

    audio.start().unwrap();
    audio.set_mic_muted(true).unwrap();
    assert_eq!(audio.drain_packets().unwrap().len(), 1);
    audio.stop().unwrap();

    notifier.notify_clip_saved(&SaveNotification {
        path: PathBuf::from("clip.mp4"),
        app_name: "Valorant".to_string(),
        duration_ms: 60_000,
        size_bytes: 38_400_000,
        auto_kills: None,
    });
    notifier.notify_hotkey_conflict("Alt+F10", "in use");
    assert_eq!(spy.saved.lock().unwrap().len(), 1);
    assert_eq!(spy.errors.lock().unwrap().len(), 1);

    let tracing_notifier: Arc<dyn Notifier> = Arc::new(TracingNotifier);
    tracing_notifier.notify_clip_saved(&SaveNotification {
        path: PathBuf::from("clip2.mp4"),
        app_name: "Desktop".to_string(),
        duration_ms: 30_000,
        size_bytes: 12_000_000,
        auto_kills: None,
    });
    tracing_notifier.notify_hotkey_conflict("Alt+F10", "in use");
    tracing_notifier.notify_encoder_fallback(
        EncoderBackendKind::NvencNative,
        EncoderBackendKind::MediaFoundationHmft,
        "session limit",
    );
}

#[test]
fn native_surface_handle_keeps_owner_alive_until_last_clone_drops() {
    struct DropFlag(Arc<AtomicBool>);
    impl Drop for DropFlag {
        fn drop(&mut self) {
            self.0.store(true, Ordering::SeqCst);
        }
    }

    let dropped = Arc::new(AtomicBool::new(false));
    let owner: Arc<dyn std::any::Any + Send + Sync> = Arc::new(DropFlag(Arc::clone(&dropped)));

    // SAFETY: test exercises handle tagging and RAII lifetime ownership without dereferencing raw.
    let handle = unsafe {
        NativeSurfaceHandle::from_raw(NativeSurfaceKind::D3d11Texture2D, 0xDEAD_BEEF, owner)
    };
    assert_eq!(handle.kind(), NativeSurfaceKind::D3d11Texture2D);
    assert_eq!(handle.as_raw(), 0xDEAD_BEEF);
    assert!(!dropped.load(Ordering::SeqCst));

    let surface_clone = FrameSurface::NativeHandle(handle.clone());
    let frame = VideoFrame {
        surface: surface_clone,
        width: 1920,
        height: 1080,
        pts_us: ClockUs(0),
        duration_us: 16_667,
        is_hdr_tonemapped: false,
    };

    drop(handle);
    assert!(
        !dropped.load(Ordering::SeqCst),
        "owner must stay alive while VideoFrame clone still holds NativeSurfaceHandle"
    );

    let frame_clone = frame.clone();
    drop(frame);
    assert!(
        !dropped.load(Ordering::SeqCst),
        "owner must stay alive while second VideoFrame clone exists"
    );

    drop(frame_clone);
    assert!(
        dropped.load(Ordering::SeqCst),
        "owner must be dropped once the last NativeSurfaceHandle clone is dropped"
    );
}
