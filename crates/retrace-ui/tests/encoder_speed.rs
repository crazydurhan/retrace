use retrace_config::{NvencPreset, NvencTuning, RetraceConfig};
use retrace_core::{
    EncoderBackendKind, EncoderCapability, GpuAdapterInfo, GpuVendor, MonitorInfo, VideoCodec,
};
use retrace_ui::encoder_speed::{TooSlow, too_slow};
use retrace_ui::settings::HardwareInventory;

fn hardware(card: &str, width: u32, height: u32) -> HardwareInventory {
    let codecs = [VideoCodec::H264, VideoCodec::Hevc, VideoCodec::Av1];
    HardwareInventory::from_ipc(
        vec![
            GpuAdapterInfo {
                luid: 1,
                name: "Intel(R) UHD Graphics".to_string(),
                vendor: GpuVendor::Intel,
                dedicated_vram_mb: 128,
            },
            GpuAdapterInfo {
                luid: 2,
                name: card.to_string(),
                vendor: GpuVendor::Nvidia,
                dedicated_vram_mb: 8192,
            },
        ],
        codecs
            .map(|codec| EncoderCapability {
                adapter_luid: 2,
                backend: EncoderBackendKind::NvencNative,
                codec,
                max_width: 8192,
                max_height: 8192,
                supports_b_frames: true,
                supports_lookahead: true,
            })
            .to_vec(),
        vec![MonitorInfo {
            id: "mon-1".to_string(),
            name: "Screen".to_string(),
            adapter_luid: 1,
            width,
            height,
            refresh_hz: 240,
            is_primary: true,
            is_hdr: false,
        }],
        Vec::new(),
        true,
    )
}

fn config(codec: VideoCodec, fps: u32, preset: NvencPreset) -> RetraceConfig {
    let mut config = RetraceConfig::default();
    config.encoder.codec = codec;
    config.video.fps = fps;
    config.encoder.nvenc.preset = preset;
    config
}

#[test]
fn an_older_card_records_240_fps_at_1080p_but_not_at_1440p() {
    let hevc = config(VideoCodec::Hevc, 240, NvencPreset::P5);
    for card in ["NVIDIA GeForce RTX 2060", "NVIDIA GeForce RTX 3060 Ti"] {
        assert_eq!(too_slow(&hardware(card, 1920, 1080), &hevc), None);
        let at_1440p = too_slow(&hardware(card, 2560, 1440), &hevc).unwrap();
        assert!((185..=190).contains(&at_1440p.fps), "{at_1440p:?}");
        assert_eq!(at_1440p.preset, Some(NvencPreset::P3));
    }
}

#[test]
fn the_advice_fits_the_settings() {
    let old = hardware("NVIDIA GeForce RTX 2080", 3840, 2160);
    // Not even the fastest preset is enough.
    let uhd = config(VideoCodec::Hevc, 240, NvencPreset::P5);
    assert_eq!(
        too_slow(&old, &uhd),
        Some(TooSlow {
            fps: 83,
            preset: None
        })
    );
    // The size of the recording counts, not that of the monitor.
    let mut scaled = uhd.clone();
    (scaled.video.output_width, scaled.video.output_height) = (Some(1920), Some(1080));
    assert_eq!(too_slow(&old, &scaled), None);
    let normal = config(VideoCodec::Hevc, 60, NvencPreset::P5);
    assert_eq!(too_slow(&old, &normal), None);
}

#[test]
fn nothing_is_said_when_the_speed_is_not_known() {
    let uhd = config(VideoCodec::Hevc, 240, NvencPreset::P5);
    for card in [
        "NVIDIA GeForce GTX 1060",
        "NVIDIA RTX 4000",
        "Quadro P2000",
        "RTX ",
    ] {
        assert_eq!(too_slow(&hardware(card, 3840, 2160), &uhd), None, "{card}");
    }
    assert_eq!(too_slow(&HardwareInventory::default(), &uhd), None);

    let card = hardware("NVIDIA GeForce RTX 3080", 3840, 2160);
    let mut other = uhd.clone();
    other.encoder.backend = Some(EncoderBackendKind::MediaFoundationHmft);
    assert_eq!(too_slow(&card, &other), None);
    let mut other = uhd;
    other.encoder.preferred_adapter_luid = Some(1);
    assert_eq!(too_slow(&card, &other), None);
}

#[test]
fn several_encoders_may_share_a_tall_picture() {
    let new = hardware("NVIDIA GeForce RTX 4090", 3840, 2160);
    let slow = too_slow(&new, &config(VideoCodec::Hevc, 240, NvencPreset::P5)).unwrap();
    assert_eq!(slow.preset, Some(NvencPreset::P1));
    let mut shared = config(VideoCodec::Hevc, 240, NvencPreset::P3);
    assert!(too_slow(&new, &shared).is_some());
    shared.encoder.nvenc.tuning = NvencTuning::LowLatency;
    assert_eq!(too_slow(&new, &shared), None);
}
