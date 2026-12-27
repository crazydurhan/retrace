use std::f32::consts::PI;

use retrace_audio_win::{
    AAC_BLOCK_LEN, AAC_FRAME_SAMPLES, AudioTrackMixer, BlockClock, BlockTick, DRIFT_RATIO_MAX,
    DRIFT_RATIO_MIN, DriftCompensator, MIXER_CHANNELS, MIXER_SAMPLE_RATE,
    PROCESS_LOOPBACK_MIN_BUILD, PcmSampleFormat, SourceJitterBuffer, SourcePcmBlock,
    aac_frame_duration_us, build_aac_lc_audio_specific_config, clock_us_to_hns,
    convert_pcm_bytes_to_stereo_f32, db_to_linear, extract_aac_audio_specific_config,
    f32_stereo_to_pcm16_le, hns_to_clock_us, is_process_loopback_build,
    nearest_mf_aac_avg_bytes_per_sec, normalize_process_name, process_name_matches, reconnect_wait,
    select_root_process_id, soft_clip, supports_process_loopback, validate_audio_capture_config,
};
use retrace_config::{AudioConfig, AudioMode, AudioSourceConfig};
use retrace_core::{AudioCodec, ClockUs};

fn pcm_block(source_index: usize, value: f32) -> SourcePcmBlock {
    SourcePcmBlock {
        source_index,
        samples: vec![value; AAC_BLOCK_LEN],
        disconnected: false,
    }
}

fn disconnected_block(source_index: usize) -> SourcePcmBlock {
    SourcePcmBlock {
        source_index,
        samples: Vec::new(),
        disconnected: true,
    }
}

fn two_track_isolated_audio_config() -> AudioConfig {
    let mut cfg = AudioConfig {
        mode: AudioMode::MultiTrack,
        ..AudioConfig::default()
    };
    cfg.track_names[0] = "Desktop".to_string();
    cfg.track_names[1] = "Microphone".to_string();
    cfg.sources = vec![
        AudioSourceConfig::DesktopLoopback {
            device_id: None,
            exclude_process_name: None,
            gain_db: 0.0,
            muted: false,
            tracks: [true, false, false, false, false, false],
        },
        AudioSourceConfig::Microphone {
            device_id: None,
            noise_gate_db: None,
            gain_db: 0.0,
            muted: false,
            tracks: [false, true, false, false, false, false],
        },
    ];
    cfg
}

#[test]
fn single_mix_combines_system_and_mic_while_multi_track_isolates_routing() {
    let mut single = AudioTrackMixer::new(&AudioConfig::default()); // SingleMix
    let out = single.mix_block(&[pcm_block(0, 0.25), pcm_block(1, 0.25)], ClockUs(0));
    assert_eq!(out.len(), 1);
    assert_eq!(out[0].track_index, 0);
    assert_eq!(out[0].pts_us, ClockUs(0));
    assert_eq!(out[0].samples.len(), AAC_BLOCK_LEN);
    assert!((out[0].samples[0] - 0.5).abs() < 1e-4);

    let mut multi = AudioTrackMixer::new(&two_track_isolated_audio_config());
    let out_m = multi.mix_block(&[pcm_block(0, 0.3), pcm_block(1, -0.2)], ClockUs(0));
    assert_eq!(out_m.len(), 2);
    assert_eq!(out_m[0].track_index, 0);
    assert_eq!(out_m[1].track_index, 1);
    assert!((out_m[0].samples[0] - 0.3).abs() < 1e-4);
    assert!((out_m[1].samples[0] + 0.2).abs() < 1e-4);
}

#[test]
fn disconnected_source_fills_silence_without_halting_track() {
    let mut mixer = AudioTrackMixer::new(&AudioConfig::default());
    let out = mixer.mix_block(&[pcm_block(0, 0.4), disconnected_block(1)], ClockUs(21_333));
    assert_eq!(out.len(), 1);
    assert_eq!(out[0].pts_us, ClockUs(21_333));
    assert_eq!(out[0].samples.len(), AAC_BLOCK_LEN);
    assert!((out[0].samples[0] - 0.4).abs() < 1e-4);

    // Even when ALL sources are disconnected or omitted, active tracks still emit full silence blocks.
    let silent = mixer.mix_block(&[disconnected_block(0)], ClockUs(42_666));
    assert_eq!(silent.len(), 1);
    assert_eq!(silent[0].pts_us, ClockUs(42_666));
    assert_eq!(silent[0].samples.len(), AAC_BLOCK_LEN);
    assert!(silent[0].samples.iter().all(|&s| s == 0.0));
}

#[test]
fn process_loopback_os_gate_requires_build_20348() {
    assert_eq!(PROCESS_LOOPBACK_MIN_BUILD, 20348);
    assert!(!is_process_loopback_build(6, 20348));
    assert!(!is_process_loopback_build(10, 19041));
    assert!(!is_process_loopback_build(10, 19045));
    assert!(!is_process_loopback_build(10, 20347));
    assert!(is_process_loopback_build(10, 20348));
    assert!(is_process_loopback_build(10, 22000));
    assert!(is_process_loopback_build(10, 22631));
    assert!(is_process_loopback_build(11, 0));

    #[cfg(not(windows))]
    assert!(!supports_process_loopback());
}

#[test]
fn multi_track_six_track_matrix_emits_only_routed_tracks_and_metadata() {
    let mut cfg = AudioConfig {
        mode: AudioMode::MultiTrack,
        sample_rate: 48_000,
        bitrate_kbps: 192,
        ..AudioConfig::default()
    };
    cfg.track_names = [
        "Master".into(),
        "Game".into(),
        "Unused3".into(),
        "VoiceApp".into(),
        "Unused5".into(),
        "MicOnly".into(),
    ];
    cfg.sources = vec![
        AudioSourceConfig::DesktopLoopback {
            device_id: None,
            exclude_process_name: Some("MusicApp.exe".into()),
            gain_db: 0.0,
            muted: false,
            tracks: [true, true, false, false, false, false],
        },
        AudioSourceConfig::AppProcessInclude {
            process_name: "VoiceApp.exe".into(),
            gain_db: 0.0,
            muted: false,
            tracks: [true, false, false, true, false, false],
        },
        AudioSourceConfig::Microphone {
            device_id: None,
            noise_gate_db: None,
            gain_db: 0.0,
            muted: false,
            tracks: [true, false, false, false, false, true],
        },
    ];

    let mut mixer = AudioTrackMixer::new(&cfg);
    assert_eq!(mixer.active_track_indices(), &[0, 1, 3, 5]);

    let meta = mixer.active_track_metadata();
    assert_eq!(meta.len(), 4);
    assert_eq!(meta[0].track_index, 0);
    assert_eq!(meta[0].name, "Master");
    assert_eq!(meta[0].codec, AudioCodec::Aac);
    assert_eq!(meta[0].sample_rate, MIXER_SAMPLE_RATE);
    assert_eq!(meta[0].channels, MIXER_CHANNELS);
    assert_eq!(meta[0].bitrate_kbps, 192);
    assert_eq!(meta[0].extradata.as_ref(), &[0x11, 0x90]);
    assert_eq!(meta[1].track_index, 1);
    assert_eq!(meta[1].name, "Game");
    assert_eq!(meta[2].track_index, 3);
    assert_eq!(meta[2].name, "VoiceApp");
    assert_eq!(meta[3].track_index, 5);
    assert_eq!(meta[3].name, "MicOnly");

    let out = mixer.mix_block(
        &[pcm_block(0, 0.2), pcm_block(1, 0.15), pcm_block(2, 0.1)],
        ClockUs(100_000),
    );
    assert_eq!(out.len(), 4);
    assert_eq!(out[0].track_index, 0);
    assert!((out[0].samples[0] - 0.45).abs() < 1e-4);
    assert_eq!(out[1].track_index, 1);
    assert!((out[1].samples[0] - 0.2).abs() < 1e-4);
    assert_eq!(out[2].track_index, 3);
    assert!((out[2].samples[0] - 0.15).abs() < 1e-4);
    assert_eq!(out[3].track_index, 5);
    assert!((out[3].samples[0] - 0.1).abs() < 1e-4);
}

#[test]
fn gain_db_mute_and_runtime_mic_mute_control_output_cleanly() {
    let mut cfg = two_track_isolated_audio_config();
    if let AudioSourceConfig::DesktopLoopback { gain_db, .. } = &mut cfg.sources[0] {
        *gain_db = -6.0206; // ~0.5x
    }
    if let AudioSourceConfig::Microphone { gain_db, .. } = &mut cfg.sources[1] {
        *gain_db = 6.0206; // ~2.0x
    }

    let mut mixer = AudioTrackMixer::new(&cfg);
    let out = mixer.mix_block(&[pcm_block(0, 0.4), pcm_block(1, 0.2)], ClockUs(0));
    assert!((out[0].samples[0] - 0.2).abs() < 2e-3);
    assert!((out[1].samples[0] - 0.4).abs() < 2e-3);

    // Muting mic via runtime toggle silences Track 1 without dropping it from emitted tracks.
    mixer.set_mic_muted(true);
    let muted_out = mixer.mix_block(&[pcm_block(0, 0.4), pcm_block(1, 0.2)], ClockUs(21_333));
    assert_eq!(muted_out.len(), 2);
    assert!((muted_out[0].samples[0] - 0.2).abs() < 2e-3);
    assert!(muted_out[1].samples.iter().all(|&s| s == 0.0));

    // Unmuting mic restores signal immediately.
    mixer.set_mic_muted(false);
    let unmuted_out = mixer.mix_block(&[pcm_block(0, 0.4), pcm_block(1, 0.2)], ClockUs(42_666));
    assert!((unmuted_out[1].samples[0] - 0.4).abs() < 2e-3);
}

#[test]
fn microphone_noise_gate_suppresses_floor_opens_on_speech_and_holds_smoothly() {
    let mut cfg = AudioConfig {
        mode: AudioMode::SingleMix,
        sources: vec![AudioSourceConfig::Microphone {
            device_id: None,
            noise_gate_db: Some(-40.0), // threshold ~ 0.01
            gain_db: 0.0,
            muted: false,
            tracks: [true, false, false, false, false, false],
        }],
        ..AudioConfig::default()
    };
    let mut mixer = AudioTrackMixer::new(&cfg);

    // 1. Quiet background hum (-60 dBFS = 0.001) stays gated to 0.0.
    let quiet = mixer.mix_block(&[pcm_block(0, 0.001)], ClockUs(0));
    assert!(quiet[0].samples.iter().all(|&s| s.abs() < 1e-6));

    // 2. Loud voice (-12 dBFS = 0.25) opens gate cleanly within the block.
    let loud = mixer.mix_block(&[pcm_block(0, 0.25)], ClockUs(21_333));
    let tail_val = *loud[0].samples.last().unwrap();
    assert!(
        (tail_val - 0.25).abs() < 1e-3,
        "gate should fully open on speech, got tail {tail_val}"
    );

    // 3. Immediately dropping to low level (0.002) remains held open during hold period.
    let held = mixer.mix_block(&[pcm_block(0, 0.002)], ClockUs(42_666));
    assert!(
        held[0].samples[0] > 0.0015,
        "gate hold frames should keep tail open smoothly, got {}",
        held[0].samples[0]
    );

    // 4. After sustained silence (~300 ms = 15 blocks), gate smoothly closes back to 0.0.
    let mut last_block = held;
    for step in 3..18 {
        last_block = mixer.mix_block(&[pcm_block(0, 0.001)], ClockUs(step * 21_333));
    }
    let closed_tail = *last_block[0].samples.last().unwrap();
    assert!(
        closed_tail.abs() < 1e-5,
        "gate should close cleanly after hold + release, got {closed_tail}"
    );

    // Sanity check disabling gate passes quiet floor untouched.
    if let AudioSourceConfig::Microphone { noise_gate_db, .. } = &mut cfg.sources[0] {
        *noise_gate_db = None;
    }
    let mut ungated = AudioTrackMixer::new(&cfg);
    let pass = ungated.mix_block(&[pcm_block(0, 0.001)], ClockUs(0));
    assert!((pass[0].samples[0] - 0.001).abs() < 1e-6);
}

#[test]
fn soft_clip_keeps_all_outputs_within_unit_bounds_and_sanitizes_non_finite() {
    // Transparent in linear region.
    assert!((soft_clip(0.5) - 0.5).abs() < 1e-6);
    assert!((soft_clip(-0.75) + 0.75).abs() < 1e-6);
    // Smoothly bounded for loud overloads.
    assert!(soft_clip(5.0) <= 1.0 && soft_clip(5.0) > 0.95);
    assert!(soft_clip(-5.0) >= -1.0 && soft_clip(-5.0) < -0.95);
    // Non-finite samples sanitize to 0.0.
    assert_eq!(soft_clip(f32::NAN), 0.0);
    assert_eq!(soft_clip(f32::INFINITY), 0.0);
    assert_eq!(soft_clip(f32::NEG_INFINITY), 0.0);

    let mut mixer = AudioTrackMixer::new(&AudioConfig::default());
    let mut bad_samples = vec![0.9; AAC_BLOCK_LEN];
    bad_samples[0] = f32::NAN;
    bad_samples[1] = f32::INFINITY;
    let out = mixer.mix_block(
        &[
            SourcePcmBlock {
                source_index: 0,
                samples: bad_samples,
                disconnected: false,
            },
            pcm_block(1, 0.9),
        ],
        ClockUs(0),
    );
    assert!(
        out[0]
            .samples
            .iter()
            .all(|s| s.is_finite() && (-1.0..=1.0).contains(s))
    );
    // NaN/Inf from source 0 treated as 0.0, so source 1's 0.9 passes cleanly.
    assert!((out[0].samples[0] - 0.9).abs() < 1e-4);
    // Sum 0.9 + 0.9 = 1.8 is soft-clipped strictly <= 1.0.
    assert!(out[0].samples[2] > 0.95 && out[0].samples[2] <= 1.0);
}

#[test]
fn short_source_block_pads_tail_with_silence_without_stalling() {
    let mut mixer = AudioTrackMixer::new(&AudioConfig::default());
    let short_block = SourcePcmBlock {
        source_index: 0,
        samples: vec![0.3; 20], // Only 10 stereo frames out of 1024.
        disconnected: false,
    };
    let out = mixer.mix_block(&[short_block, pcm_block(1, 0.1)], ClockUs(0));
    assert_eq!(out[0].samples.len(), AAC_BLOCK_LEN);
    assert!((out[0].samples[0] - 0.4).abs() < 1e-4);
    assert!((out[0].samples[19] - 0.4).abs() < 1e-4);
    // Past the short block's 20 samples, source 0 contributes 0.0 silence while source 1 continues.
    assert!((out[0].samples[20] - 0.1).abs() < 1e-4);
    assert!((out[0].samples[AAC_BLOCK_LEN - 1] - 0.1).abs() < 1e-4);
}

#[test]
fn drift_compensator_bounds_ratio_within_half_percent_and_resamples_seamlessly() {
    let mut comp = DriftCompensator::new(MIXER_SAMPLE_RATE);
    assert!((comp.drift_ratio() - 1.0).abs() < 1e-12);

    // Exact nominal clock stays at 1.0.
    let r0 = comp.update_clock(1_000_000, 48_000);
    assert!((r0 - 1.0).abs() < 1e-6);

    // Slightly fast input clock (+0.25%) nudges ratio upward within (1.0, 1.005].
    for sec in 1..=10u64 {
        comp.update_clock((sec * 1_000_000) as i64, sec * 48_120);
    }
    let r_fast = comp.drift_ratio();
    assert!(
        r_fast > 1.0005 && r_fast <= DRIFT_RATIO_MAX,
        "expected fast ratio in (1.0005, 1.005], got {r_fast}"
    );

    // Extreme fast drift (+25%) clamps strictly at DRIFT_RATIO_MAX (1.005).
    for _ in 0..40 {
        comp.update_clock(10_000_000, 600_000);
    }
    assert!(
        (comp.drift_ratio() - DRIFT_RATIO_MAX).abs() < 1e-6,
        "expected clamped max {DRIFT_RATIO_MAX}, got {}",
        comp.drift_ratio()
    );

    // Extreme slow drift (-25%) clamps strictly at DRIFT_RATIO_MIN (0.995).
    for _ in 0..60 {
        comp.update_clock(10_000_000, 360_000);
    }
    assert!(
        (comp.drift_ratio() - DRIFT_RATIO_MIN).abs() < 1e-6,
        "expected clamped min {DRIFT_RATIO_MIN}, got {}",
        comp.drift_ratio()
    );

    // Glitch-free continuity check across consecutive resampled blocks of a 440 Hz sine wave.
    let mut sine_comp = DriftCompensator::new(MIXER_SAMPLE_RATE);
    for _ in 0..30 {
        sine_comp.update_clock(10_000_000, 481_440); // +0.3% fast
    }
    let mut continuous_out = Vec::new();
    let total_frames = AAC_FRAME_SAMPLES * 4;
    let freq = 440.0_f32;
    let mut full_input = Vec::with_capacity(total_frames * 2);
    for n in 0..total_frames {
        let phase = 2.0 * PI * freq * (n as f32) / (MIXER_SAMPLE_RATE as f32);
        full_input.push(phase.sin());
        full_input.push(phase.cos());
    }
    for chunk in full_input.chunks(AAC_BLOCK_LEN) {
        continuous_out.extend(sine_comp.resample_stereo(chunk));
    }
    // Check adjacent left-channel sample step is smooth across the entire stitched stream (no boundary clicks).
    let max_step = continuous_out
        .as_chunks::<2>()
        .0
        .iter()
        .map(|lr| lr[0])
        .collect::<Vec<_>>()
        .windows(2)
        .map(|w| (w[1] - w[0]).abs())
        .fold(0.0_f32, f32::max);
    // Max derivative of 440 Hz sine at 48 kHz is 2*pi*440/48000 ~= 0.0576 per sample.
    assert!(
        max_step < 0.08,
        "detected resampling boundary click/discontinuity: max_step={max_step}"
    );

    // Sample-rate conversion check: 44.1 kHz -> 48 kHz produces ~48000/44100 ratio frames.
    let mut src_44k = DriftCompensator::with_sample_rates(44_100, 48_000);
    let in_44k = vec![0.25_f32; 4410 * 2]; // 100 ms at 44.1 kHz
    let out_48k = src_44k.resample_stereo(&in_44k);
    let out_frames = out_48k.len() / 2;
    assert!(
        (4795..=4805).contains(&out_frames),
        "expected ~4800 frames for 100ms 44.1k->48k conversion, got {out_frames}"
    );
}

#[test]
fn process_name_matching_and_root_tree_pid_selection() {
    assert_eq!(
        normalize_process_name("  C:\\Apps\\VoiceApp.EXE "),
        "voiceapp.exe"
    );
    assert_eq!(normalize_process_name("MusicApp"), "musicapp.exe");
    assert!(process_name_matches("VoiceApp.exe", "voiceapp"));
    assert!(process_name_matches(
        "VALORANT-Win64-Shipping.exe",
        "valorant-win64-shipping.exe"
    ));
    assert!(!process_name_matches("chrome.exe", "firefox.exe"));

    // Multi-process app tree: root VoiceApp.exe (PID 2000, parent explorer 500)
    // spawns audio/renderer children (PID 2100 & 2200, parent 2000).
    let entries = vec![
        (500, 4, "explorer.exe".to_string()),
        (2200, 2000, "VoiceApp.exe".to_string()),
        (2100, 2000, "VoiceApp.exe".to_string()),
        (2000, 500, "VoiceApp.exe".to_string()),
        (3000, 500, "MusicApp.exe".to_string()),
    ];
    assert_eq!(select_root_process_id(&entries, "voiceapp.exe"), Some(2000));
    assert_eq!(select_root_process_id(&entries, "MUSICAPP"), Some(3000));
    assert_eq!(select_root_process_id(&entries, "obs64.exe"), None);
}

#[test]
fn pcm_format_conversion_handles_mono_stereo_multichannel_i16_i24_i32_and_f32() {
    // 1. Mono PCM16 -> Stereo F32 duplicates channel cleanly.
    let mono_i16: Vec<u8> = [16384_i16, -16384_i16]
        .iter()
        .flat_map(|s| s.to_le_bytes())
        .collect();
    let stereo = convert_pcm_bytes_to_stereo_f32(&mono_i16, PcmSampleFormat::I16, 1);
    assert_eq!(stereo.len(), 4);
    assert!((stereo[0] - 0.5).abs() < 1e-3);
    assert!((stereo[1] - 0.5).abs() < 1e-3);
    assert!((stereo[2] + 0.5).abs() < 1e-3);
    assert!((stereo[3] + 0.5).abs() < 1e-3);

    // 2. 5.1 (6-channel) F32 -> Stereo F32 folds Center/Surrounds cleanly into L/R.
    // Order: FL, FR, FC, LFE, BL, BR
    let surround_f32: Vec<u8> = [0.2_f32, -0.2, 0.2, 0.0, 0.0, 0.0]
        .iter()
        .flat_map(|s| s.to_le_bytes())
        .collect();
    let downmixed = convert_pcm_bytes_to_stereo_f32(&surround_f32, PcmSampleFormat::F32, 6);
    assert_eq!(downmixed.len(), 2);
    let expected_l = 0.2 + 0.2 * std::f32::consts::FRAC_1_SQRT_2;
    let expected_r = -0.2 + 0.2 * std::f32::consts::FRAC_1_SQRT_2;
    assert!((downmixed[0] - expected_l).abs() < 1e-4);
    assert!((downmixed[1] - expected_r).abs() < 1e-4);

    // 3. 24-bit packed stereo PCM -> Stereo F32.
    let half_pos_24: i32 = 0x40_0000; // +0.5 of 2^23
    let bytes_24 = [
        (half_pos_24 & 0xFF) as u8,
        ((half_pos_24 >> 8) & 0xFF) as u8,
        ((half_pos_24 >> 16) & 0xFF) as u8,
        0x00,
        0x00,
        0xC0, // -0.5 of 2^23 (0xC00000 sign-extended = -0x400000)
    ];
    let stereo_24 = convert_pcm_bytes_to_stereo_f32(&bytes_24, PcmSampleFormat::I24Packed, 2);
    assert_eq!(stereo_24.len(), 2);
    assert!((stereo_24[0] - 0.5).abs() < 1e-4);
    assert!((stereo_24[1] + 0.5).abs() < 1e-4);
}

#[test]
fn aac_helpers_build_and_extract_extradata_and_convert_pcm16() {
    // 48 kHz stereo AAC-LC AudioSpecificConfig is ISO 14496-3 [0x11, 0x90].
    assert_eq!(build_aac_lc_audio_specific_config(48_000, 2), [0x11, 0x90]);
    assert_eq!(build_aac_lc_audio_specific_config(44_100, 2), [0x12, 0x10]);

    // Extract ASC from MF_MT_USER_DATA (12-byte HEAACWAVEINFO prefix + ASC bytes).
    let mut mf_blob = vec![0u8; 12];
    mf_blob.extend_from_slice(&[0x11, 0x90]);
    assert_eq!(
        extract_aac_audio_specific_config(&mf_blob, 48_000, 2),
        vec![0x11, 0x90]
    );
    // Fallback synthesis when MF user data is absent.
    assert_eq!(
        extract_aac_audio_specific_config(&[], 48_000, 2),
        vec![0x11, 0x90]
    );

    assert_eq!(nearest_mf_aac_avg_bytes_per_sec(192), 24_000);
    assert_eq!(nearest_mf_aac_avg_bytes_per_sec(128), 16_000);
    assert_eq!(nearest_mf_aac_avg_bytes_per_sec(320), 24_000);
    assert_eq!(aac_frame_duration_us(48_000), 21_333);
    assert_eq!(clock_us_to_hns(ClockUs(21_333)), 213_330);
    assert_eq!(hns_to_clock_us(213_330), ClockUs(21_333));

    let mut pcm16 = Vec::new();
    f32_stereo_to_pcm16_le(&[0.0, 1.0, -1.0, f32::NAN], &mut pcm16);
    assert_eq!(pcm16.len(), 8);
    assert_eq!(i16::from_le_bytes([pcm16[0], pcm16[1]]), 0);
    assert_eq!(i16::from_le_bytes([pcm16[2], pcm16[3]]), i16::MAX);
    assert_eq!(i16::from_le_bytes([pcm16[4], pcm16[5]]), i16::MIN);
    assert_eq!(i16::from_le_bytes([pcm16[6], pcm16[7]]), 0);
}

#[test]
fn validate_audio_capture_config_enforces_single_excluded_desktop_loopback() {
    assert!(validate_audio_capture_config(&AudioConfig::default()).is_ok());

    let bad = AudioConfig {
        sources: vec![
            AudioSourceConfig::DesktopLoopback {
                device_id: None,
                exclude_process_name: Some("MusicApp.exe".into()),
                gain_db: 0.0,
                muted: false,
                tracks: [true, false, false, false, false, false],
            },
            AudioSourceConfig::DesktopLoopback {
                device_id: None,
                exclude_process_name: Some("VoiceApp.exe".into()),
                gain_db: 0.0,
                muted: false,
                tracks: [false, true, false, false, false, false],
            },
        ],
        ..AudioConfig::default()
    };
    assert!(validate_audio_capture_config(&bad).is_err());

    let opus = AudioConfig {
        codec: AudioCodec::Opus,
        ..AudioConfig::default()
    };
    assert!(validate_audio_capture_config(&opus).is_err());

    assert!((db_to_linear(0.0) - 1.0).abs() < 1e-6);
}

#[test]
fn jitter_buffer_preroll_eliminates_startup_and_reconnect_dropout_clicks() {
    let mut jitter = SourceJitterBuffer::new(MIXER_SAMPLE_RATE, AAC_FRAME_SAMPLES);
    assert_eq!(jitter.target_frames(), 1440); // 30 ms @ 48 kHz
    assert_eq!(jitter.high_water_frames(), 3120); // 65 ms @ 48 kHz
    assert!(jitter.is_buffering());

    // Disconnected state emits disconnected silence blocks cleanly.
    let disc = jitter.pop_block(0);
    assert!(disc.disconnected);
    assert!(disc.samples.is_empty());

    // Connect and simulate real-time 10 ms (480-frame) WASAPI pushes vs 21.333 ms (1024-frame) mixer pulls.
    jitter.set_connected(true);
    let wasapi_pkt_frames = 480usize;
    let wasapi_pkt = vec![0.35_f32; wasapi_pkt_frames * 2];

    let mut next_push_us: i64 = 10_000;
    let mut next_pull_us: i64 = 21_333;
    let mut pull_index: u64 = 0;
    let mut seen_active = false;
    let mut active_blocks = 0usize;
    let mut preroll_silence_blocks = 0usize;

    while pull_index < 105 {
        if next_push_us <= next_pull_us {
            jitter.push_stereo(&wasapi_pkt);
            next_push_us += 10_000;
        } else {
            let block = jitter.pop_block(0);
            assert!(!block.disconnected);
            if !seen_active {
                if block.samples.is_empty() {
                    preroll_silence_blocks += 1;
                } else {
                    // Once pre-roll completes, the very first drained block must be full (no partial dropout!).
                    assert_eq!(block.samples.len(), AAC_BLOCK_LEN);
                    assert!(block.samples.iter().all(|&s| (s - 0.35).abs() < 1e-6));
                    seen_active = true;
                    active_blocks += 1;
                }
            } else {
                // Zero partial-block dropouts across 100+ consecutive mixer pulls.
                assert_eq!(
                    block.samples.len(),
                    AAC_BLOCK_LEN,
                    "partial-block dropout at pull {pull_index}"
                );
                assert!(
                    block.samples.iter().all(|&s| (s - 0.35).abs() < 1e-6),
                    "unexpected zero-dropout sample at pull {pull_index}"
                );
                active_blocks += 1;
            }
            pull_index += 1;
            next_pull_us = (((pull_index + 1) * AAC_FRAME_SAMPLES as u64) * 1_000_000
                / u64::from(MIXER_SAMPLE_RATE)) as i64;
        }
    }
    assert!(
        preroll_silence_blocks >= 1,
        "expected initial pre-roll silence"
    );
    assert!(active_blocks >= 100, "expected >= 100 full active blocks");

    // Simulate device invalidation -> disconnect -> reconnect: must cleanly re-enter pre-roll
    // without draining partial blocks.
    jitter.set_connected(false);
    assert!(jitter.is_buffering());
    assert!(jitter.pop_block(0).disconnected);

    jitter.set_connected(true);
    jitter.push_stereo(&wasapi_pkt); // 10 ms < 30 ms target
    jitter.push_stereo(&wasapi_pkt); // 20 ms < 30 ms target
    let during_preroll = jitter.pop_block(0);
    assert!(!during_preroll.disconnected);
    assert!(
        during_preroll.samples.is_empty(),
        "reconnect pre-roll must emit silence instead of draining partial 20ms tail"
    );
    jitter.push_stereo(&wasapi_pkt); // 30 ms == 1440 frames -> ready!
    assert!(!jitter.is_buffering());
    let resumed = jitter.pop_block(0);
    assert_eq!(resumed.samples.len(), AAC_BLOCK_LEN);
    assert!(resumed.samples.iter().all(|&s| (s - 0.35).abs() < 1e-6));
}

#[test]
fn jitter_buffer_and_drift_compensator_prevent_latency_ratchet_after_spikes() {
    let mut jitter = SourceJitterBuffer::new(MIXER_SAMPLE_RATE, AAC_FRAME_SAMPLES);
    let mut drift = DriftCompensator::new(MIXER_SAMPLE_RATE);
    jitter.set_connected(true);

    // Stereo test pattern (+0.25 L, -0.25 R) so any L/R misalignment on trim is immediately caught.
    let wasapi_pkt_frames = 480u32;
    let mut pkt = Vec::with_capacity(wasapi_pkt_frames as usize * 2);
    for _ in 0..wasapi_pkt_frames {
        pkt.push(0.25_f32);
        pkt.push(-0.25_f32);
    }

    // Pre-roll cleanly to steady state.
    let mut now_us: i64 = 0;
    for _ in 0..4 {
        now_us += 10_000;
        drift.observe_packet(
            ClockUs(now_us),
            wasapi_pkt_frames,
            false,
            jitter.queue_depth_error_frames(),
        );
        let resampled = drift.resample_stereo(&pkt);
        jitter.push_stereo(&resampled);
    }
    assert!(!jitter.is_buffering());

    // Inject a moderate +22 ms backlog spike (1056 extra frames, still below 65 ms high-water)
    // such as a delayed mixer tick / post-underrun burst.
    let spike_pkt = vec![0.25_f32; 1056 * 2];
    jitter.push_stereo(&spike_pkt);
    let post_spike_frames = jitter.queued_frames();
    assert!(
        post_spike_frames > jitter.target_frames() + 800,
        "expected noticeable backlog after spike, got {post_spike_frames}"
    );

    // Run 8 seconds of normal 10 ms pushes vs 21.333 ms pulls with queue-depth drift steering.
    // Backlog must smoothly drain back near the 30 ms target without exceeding ±0.5% drift.
    let mut next_push_us = now_us + 10_000;
    let mut pull_index: u64 = 0;
    let origin_pull_us = now_us;
    let mut next_pull_us = origin_pull_us + 21_333;
    let mut max_seen_ratio = 1.0_f64;

    while pull_index < 380 {
        if next_push_us <= next_pull_us {
            let err = jitter.queue_depth_error_frames();
            let ratio = drift.observe_packet(ClockUs(next_push_us), wasapi_pkt_frames, false, err);
            assert!((DRIFT_RATIO_MIN..=DRIFT_RATIO_MAX).contains(&ratio));
            max_seen_ratio = max_seen_ratio.max(ratio);
            let resampled = drift.resample_stereo(&pkt);
            jitter.push_stereo(&resampled);
            assert!(
                jitter.queued_frames() <= jitter.high_water_frames(),
                "queue must never exceed high-water ceiling"
            );
            next_push_us += 10_000;
        } else {
            let block = jitter.pop_block(0);
            assert_eq!(block.samples.len(), AAC_BLOCK_LEN);
            pull_index += 1;
            next_pull_us = origin_pull_us
                + (((pull_index + 1) * AAC_FRAME_SAMPLES as u64) * 1_000_000
                    / u64::from(MIXER_SAMPLE_RATE)) as i64;
        }
    }

    assert!(
        max_seen_ratio > 1.001 && max_seen_ratio <= DRIFT_RATIO_MAX,
        "expected drift compensator to speed up within (1.001, 1.005] to drain backlog, got {max_seen_ratio}"
    );
    let settled_frames = jitter.queued_frames();
    assert!(
        settled_frames <= jitter.target_frames() + AAC_FRAME_SAMPLES / 2 + 256,
        "expected backlog to converge near 30 ms target (~1440 frames), got {settled_frames}"
    );

    // Inject a severe 90 ms burst (> 65 ms high-water ceiling) and verify immediate trim + L/R alignment.
    let mut huge_burst = Vec::with_capacity(4320 * 2);
    for _ in 0..4320 {
        huge_burst.push(0.25_f32);
        huge_burst.push(-0.25_f32);
    }
    let trimmed = jitter.push_stereo(&huge_burst);
    assert!(
        trimmed > 0,
        "expected high-water trim to shed stale excess backlog"
    );
    assert!(
        jitter.queued_frames() <= jitter.high_water_frames(),
        "queue depth {} exceeded high-water {}",
        jitter.queued_frames(),
        jitter.high_water_frames()
    );
    let popped = jitter.pop_block(0);
    assert_eq!(popped.samples.len(), AAC_BLOCK_LEN);
    // Stereo L/R polarity must remain strictly intact after high-water trim.
    assert!((popped.samples[0] - 0.25).abs() < 1e-4);
    assert!((popped.samples[1] + 0.25).abs() < 1e-4);
}

#[test]
fn short_wasapi_loopback_silence_gaps_never_bias_drift_compensator() {
    assert_eq!(
        DriftCompensator::gap_reanchor_threshold_us(480, 48_000),
        50_000
    );
    assert_eq!(
        DriftCompensator::gap_reanchor_threshold_us(960, 48_000),
        60_000
    );

    let mut drift = DriftCompensator::new(MIXER_SAMPLE_RATE);
    let mut now_us: i64 = 1_000_000;

    // Simulate intermittent voice chat / game audio: short 100 ms bursts separated by 80..240 ms
    // WASAPI loopback silence gaps (where WASAPI delivers zero packets).
    let silence_gaps_us = [80_000_i64, 120_000, 180_000, 240_000, 95_000, 210_000];
    for &gap_us in &silence_gaps_us {
        for _ in 0..10 {
            now_us += 10_000;
            let r = drift.observe_packet(ClockUs(now_us), 480, false, 0.0);
            assert!(
                (r - 1.0).abs() < 1e-3,
                "silence gap {gap_us}us biased drift_ratio to {r}"
            );
        }
        now_us += gap_us;
    }

    // Now verify genuine continuous +0.3% fast clock (480 frames arriving every 9_970 us)
    // still converges cleanly upward within (1.001, 1.005].
    let mut fast_drift = DriftCompensator::new(MIXER_SAMPLE_RATE);
    let mut t_us: i64 = 0;
    for _ in 0..250 {
        t_us += 9_970; // ~+0.301% fast relative to 10_000 us nominal
        fast_drift.observe_packet(ClockUs(t_us), 480, false, 0.0);
    }
    let fast_ratio = fast_drift.drift_ratio();
    assert!(
        fast_ratio > 1.001 && fast_ratio <= DRIFT_RATIO_MAX,
        "expected continuous fast clock to steer drift_ratio into (1.001, 1.005], got {fast_ratio}"
    );
}

/// Runs the clock the way the mixing thread does. Returns when each block mixed until `until`
/// starts, and how many of them came after a gap.
fn blocks_until(clock: &mut BlockClock, now: &mut i64, until: i64) -> (Vec<i64>, usize) {
    let mut blocks = Vec::new();
    let mut gaps = 0;
    while *now < until {
        match clock.next_tick(ClockUs(*now)) {
            BlockTick::Wait(wait) => *now += wait.as_micros() as i64,
            BlockTick::Mix { start, after_gap } => {
                blocks.push(start.0);
                gaps += usize::from(after_gap);
            }
        }
    }
    (blocks, gaps)
}

#[test]
fn sound_blocks_follow_the_clock_without_drift() {
    let mut now = 5_000_000;
    let mut clock = BlockClock::new(ClockUs(now), 1024, 48_000);
    let (blocks, gaps) = blocks_until(&mut clock, &mut now, 5_000_000 + 3600 * 1_000_000);
    assert_eq!(gaps, 0);
    assert_eq!(blocks[0], 5_000_000);
    assert_eq!(blocks[375], 5_000_000 + 8_000_000);
    assert_eq!(*blocks.last().unwrap(), 5_000_000 + 3_599_957_333);
}

#[test]
fn sound_catches_up_after_a_short_stall() {
    let mut now = 0;
    let mut clock = BlockClock::new(ClockUs(now), 1024, 48_000);
    let (mut blocks, _) = blocks_until(&mut clock, &mut now, 1_000_000);
    now += 2_000_000;
    let (caught_up, gaps) = blocks_until(&mut clock, &mut now, 4_000_000);
    blocks.extend(caught_up);
    assert_eq!(gaps, 0);
    for pair in blocks.windows(2) {
        assert!((21_333..=21_334).contains(&(pair[1] - pair[0])), "{pair:?}");
    }
}

#[test]
fn sound_goes_on_from_now_after_sleep() {
    let mut now = 0;
    let mut clock = BlockClock::new(ClockUs(now), 1024, 48_000);
    let (before, _) = blocks_until(&mut clock, &mut now, 10_000_000);
    let awake = now + 8 * 3600 * 1_000_000;
    now = awake;
    let (after, gaps) = blocks_until(&mut clock, &mut now, awake + 1_000_000);
    assert_eq!(gaps, 1);
    assert!(after.len() <= 48, "{} blocks in one second", after.len());
    assert!(after[0] > *before.last().unwrap());
    assert!((awake - 21_334..=awake).contains(&after[0]));
    for pair in after.windows(2) {
        assert!((21_333..=21_334).contains(&(pair[1] - pair[0])), "{pair:?}");
    }
}

#[test]
fn a_missing_device_is_looked_for_less_and_less_often() {
    let waits: Vec<_> = (1..=7).map(|n| reconnect_wait(n).as_millis()).collect();
    assert_eq!(waits, [250, 500, 1_000, 2_000, 4_000, 4_000, 4_000]);
    assert_eq!(reconnect_wait(u32::MAX).as_millis(), 4_000);
}
