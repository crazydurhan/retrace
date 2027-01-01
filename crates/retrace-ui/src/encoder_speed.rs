//! Tells whether an NVIDIA card can encode the chosen frame rate.

use retrace_config::{NvencPreset, NvencTuning, RetraceConfig};
use retrace_core::{EncoderBackendKind, GpuVendor, VideoCodec};

use crate::settings::HardwareInventory;

/// Frames per second at 1080p on one encoder of the RTX 20, 30, 40, and 50 series, for the presets
/// P1, P3, P5, and P7. From the NVENC Application Note of Video Codec SDK 13.1. `0` is a card
/// without the codec. Presets in between count as the next slower one.
type Speeds = [[u32; 4]; 4];

const H264_QUALITY: Speeds = [
    [833, 602, 264, 207],
    [846, 617, 266, 213],
    [885, 647, 283, 211],
    [948, 708, 317, 227],
];
const H264_LATENCY: Speeds = [
    [855, 600, 271, 229],
    [868, 613, 273, 231],
    [910, 652, 291, 247],
    [977, 718, 323, 264],
];
const HEVC_QUALITY: Speeds = [
    [920, 552, 334, 171],
    [939, 557, 335, 171],
    [1037, 706, 411, 181],
    [1119, 947, 521, 181],
];
const HEVC_LATENCY: Speeds = [
    [932, 463, 305, 306],
    [943, 467, 307, 308],
    [1055, 494, 343, 343],
    [1134, 529, 506, 464],
];
const AV1_QUALITY: Speeds = [[0; 4], [0; 4], [741, 549, 440, 323], [957, 678, 552, 401]];
const AV1_LATENCY: Speeds = [[0; 4], [0; 4], [1090, 774, 512, 356], [1076, 798, 624, 395]];
const MEASURED_PRESETS: [NvencPreset; 4] = [
    NvencPreset::P1,
    NvencPreset::P3,
    NvencPreset::P5,
    NvencPreset::P7,
];
const MEASURED_PIXELS: u64 = 1920 * 1080;

/// The card is too slow for the chosen settings.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TooSlow {
    /// About how many frames per second it encodes.
    pub fps: u32,
    /// The best preset that is fast enough, if there is one.
    pub preset: Option<NvencPreset>,
}

/// Compares the chosen frame rate with what the card encodes. `None` if it is fast enough or its
/// speed is not known, as for AMD, Intel, and older NVIDIA cards.
pub fn too_slow(hw: &HardwareInventory, config: &RetraceConfig) -> Option<TooSlow> {
    let encoder = &config.encoder;
    // The engine chooses the card in the same way.
    let card = hw
        .adapters
        .iter()
        .find(|card| Some(card.luid) == encoder.preferred_adapter_luid)
        .or_else(|| hw.adapters.iter().find(|c| c.vendor == GpuVendor::Nvidia))?;
    let native = hw.encoders.iter().any(|cap| {
        cap.adapter_luid == card.luid
            && cap.backend == EncoderBackendKind::NvencNative
            && cap.codec == encoder.codec
    });
    if !native
        || !matches!(
            encoder.backend,
            None | Some(EncoderBackendKind::NvencNative)
        )
    {
        return None;
    }
    let series = rtx_series(&card.name)?;

    let video = &config.video;
    let (width, height) = match video.output_width.zip(video.output_height) {
        Some(size) => size,
        None => {
            let monitor = hw.recorded_monitor(&video.capture_target)?;
            (monitor.width, monitor.height)
        }
    };
    let pixels = u64::from(width) * u64::from(height);
    if pixels == 0 {
        return None;
    }

    let best_quality = encoder.nvenc.tuning == NvencTuning::HighQuality;
    let speeds = match (encoder.codec, best_quality) {
        (VideoCodec::H264, true) => H264_QUALITY,
        (VideoCodec::H264, false) => H264_LATENCY,
        (VideoCodec::Hevc, true) => HEVC_QUALITY,
        (VideoCodec::Hevc, false) => HEVC_LATENCY,
        (VideoCodec::Av1, true) => AV1_QUALITY,
        (VideoCodec::Av1, false) => AV1_LATENCY,
    }[series];
    let fps_of = |measured: u32| (u64::from(measured) * MEASURED_PIXELS / pixels) as u32;

    let row = match encoder.nvenc.preset {
        NvencPreset::P1 => 0,
        NvencPreset::P2 | NvencPreset::P3 => 1,
        NvencPreset::P4 | NvencPreset::P5 => 2,
        NvencPreset::P6 | NvencPreset::P7 => 3,
    };
    let fps = fps_of(speeds[row]);
    if fps == 0 || fps >= video.fps {
        return None;
    }

    // Some RTX 40 and 50 cards split a tall picture between several encoders with fast presets,
    // and the name of the card does not tell how many it has.
    let split_from = match encoder.codec {
        VideoCodec::H264 => u32::MAX,
        VideoCodec::Hevc => 2112,
        VideoCodec::Av1 => 2048,
    };
    let splits = match encoder.nvenc.preset {
        NvencPreset::P1 | NvencPreset::P2 => true,
        NvencPreset::P3 | NvencPreset::P4 => !best_quality,
        _ => false,
    };
    if series >= 2 && height >= split_from && splits {
        return None;
    }

    let preset = (0..row)
        .rev()
        .find(|&faster| fps_of(speeds[faster]) >= video.fps)
        .map(|faster| MEASURED_PRESETS[faster]);
    Some(TooSlow { fps, preset })
}

/// Row of the card in [`Speeds`], from a name such as "NVIDIA GeForce RTX 3060 Ti".
fn rtx_series(name: &str) -> Option<usize> {
    let (_, model) = name.split_once("RTX ")?;
    let digits = model.bytes().take_while(u8::is_ascii_digit).count();
    // Workstation cards such as "RTX 4000" and "RTX 5000" count differently.
    if digits != 4 || &model[2..4] == "00" {
        return None;
    }
    match &model[..2] {
        "20" => Some(0),
        "30" => Some(1),
        "40" => Some(2),
        "50" => Some(3),
        _ => None,
    }
}
