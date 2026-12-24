use std::collections::HashMap;
use std::mem::{offset_of, size_of};
use std::sync::Arc;

use retrace_config::{EncoderConfig, NvencMultipass, NvencOptions, NvencPreset, NvencTuning};
use retrace_core::{
    ClockUs, CodecExtradata, EncodedVideoPacket, EncoderBackendKind, EncoderCapability, GpuVendor,
    RateControl, RetraceError, VideoCodec, VideoEncoder, VideoFrame,
};
use retrace_encode_win::amf::AmfStubEncoder;
use retrace_encode_win::factory::{
    EncoderFactory, EncoderInitParams, EncoderProvider, select_best_backend,
};
use retrace_encode_win::hmft::{
    MonotonicDtsTracker, clock_us_to_hns, compute_gop_frames, cqp_to_hmft_quality, hns_to_clock_us,
    pack_hmft_video_encode_qp,
};
use retrace_encode_win::nvenc::NvencConfigPlan;
use retrace_encode_win::nvenc_ffi::{
    NV_ENC_CAPS_PARAM, NV_ENC_CODEC_CONFIG, NV_ENC_CODEC_PIC_PARAMS, NV_ENC_CONFIG,
    NV_ENC_CONFIG_AV1, NV_ENC_CONFIG_H264, NV_ENC_CONFIG_H264_VUI_PARAMETERS, NV_ENC_CONFIG_HEVC,
    NV_ENC_CONFIG_VER, NV_ENC_CREATE_BITSTREAM_BUFFER, NV_ENC_INITIALIZE_PARAMS,
    NV_ENC_INITIALIZE_PARAMS_VER, NV_ENC_LOCK_BITSTREAM, NV_ENC_LOCK_BITSTREAM_VER,
    NV_ENC_MAP_INPUT_RESOURCE, NV_ENC_MULTI_PASS_DISABLED, NV_ENC_MULTI_PASS_FULL_RESOLUTION,
    NV_ENC_OPEN_ENCODE_SESSION_EX_PARAMS, NV_ENC_PARAMS_RC_CONSTQP, NV_ENC_PARAMS_RC_VBR,
    NV_ENC_PIC_PARAMS, NV_ENC_PIC_PARAMS_AV1, NV_ENC_PIC_PARAMS_H264, NV_ENC_PIC_PARAMS_HEVC,
    NV_ENC_PIC_PARAMS_VER, NV_ENC_PRESET_CONFIG, NV_ENC_PRESET_CONFIG_VER, NV_ENC_QP,
    NV_ENC_RC_PARAMS, NV_ENC_REGISTER_RESOURCE, NV_ENC_SEQUENCE_PARAM_PAYLOAD,
    NV_ENCODE_API_FUNCTION_LIST, NV_ENCODE_API_FUNCTION_LIST_VER, NVENCAPI_MAJOR_VERSION,
    NVENCAPI_MINOR_VERSION, NvEncGuid, nvencapi_struct_version, nvencapi_version,
};
use retrace_encode_win::onevpl::OneVplStubEncoder;
use retrace_encode_win::probe::{
    infer_vendor_from_mft_name, match_mft_to_adapters, parse_hmft_vendor_id,
};

struct StubSuccessEncoder {
    backend: EncoderBackendKind,
    codec: VideoCodec,
    extradata: CodecExtradata,
}

impl StubSuccessEncoder {
    fn new(backend: EncoderBackendKind, cfg: &EncoderConfig, params: &EncoderInitParams) -> Self {
        Self {
            backend,
            codec: cfg.codec,
            extradata: CodecExtradata::new(
                cfg.codec,
                params.width,
                params.height,
                params.fps_num,
                params.fps_den,
                Arc::<[u8]>::from(&[0x00, 0x00, 0x00, 0x01, 0x67][..]),
            ),
        }
    }
}

impl VideoEncoder for StubSuccessEncoder {
    fn backend(&self) -> EncoderBackendKind {
        self.backend
    }

    fn codec(&self) -> VideoCodec {
        self.codec
    }

    fn extradata(&self) -> CodecExtradata {
        self.extradata.clone()
    }

    fn request_keyframe(&mut self) {}

    fn encode(
        &mut self,
        _frame: &VideoFrame,
        _force_keyframe: bool,
    ) -> Result<Vec<EncodedVideoPacket>, RetraceError> {
        Ok(Vec::new())
    }

    fn flush(&mut self) -> Result<Vec<EncodedVideoPacket>, RetraceError> {
        Ok(Vec::new())
    }
}

enum MockOutcome {
    Succeed,
    FailEncoder(String),
    FailDeviceLost,
    FailDeferred(&'static str),
}

struct MockEncoderProviders {
    outcomes: HashMap<EncoderBackendKind, MockOutcome>,
    caps: Vec<EncoderCapability>,
    attempts: Vec<EncoderBackendKind>,
}

impl MockEncoderProviders {
    fn new() -> Self {
        Self {
            outcomes: HashMap::new(),
            caps: Vec::new(),
            attempts: Vec::new(),
        }
    }

    fn with_capabilities(mut self, caps: Vec<EncoderCapability>) -> Self {
        self.caps = caps;
        self
    }

    fn fail_backend(mut self, backend: EncoderBackendKind, reason: impl Into<String>) -> Self {
        self.outcomes
            .insert(backend, MockOutcome::FailEncoder(reason.into()));
        self
    }

    fn fail_device_lost(mut self, backend: EncoderBackendKind) -> Self {
        self.outcomes.insert(backend, MockOutcome::FailDeviceLost);
        self
    }

    fn fail_deferred(mut self, backend: EncoderBackendKind, name: &'static str) -> Self {
        self.outcomes
            .insert(backend, MockOutcome::FailDeferred(name));
        self
    }

    fn succeed_backend(mut self, backend: EncoderBackendKind) -> Self {
        self.outcomes.insert(backend, MockOutcome::Succeed);
        self
    }
}

impl EncoderProvider for MockEncoderProviders {
    fn capabilities(&self) -> &[EncoderCapability] {
        &self.caps
    }

    fn create_encoder(
        &mut self,
        backend: EncoderBackendKind,
        cfg: &EncoderConfig,
        params: &EncoderInitParams,
    ) -> Result<Box<dyn VideoEncoder>, RetraceError> {
        self.attempts.push(backend);
        match self.outcomes.get(&backend) {
            Some(MockOutcome::Succeed) => {
                Ok(Box::new(StubSuccessEncoder::new(backend, cfg, params)))
            }
            Some(MockOutcome::FailEncoder(msg)) => Err(RetraceError::Encoder(msg.clone())),
            Some(MockOutcome::FailDeviceLost) => Err(RetraceError::DeviceLost),
            Some(MockOutcome::FailDeferred(name)) => Err(RetraceError::DeferredToV1_1(name)),
            None => match backend {
                EncoderBackendKind::AmfNative => {
                    AmfStubEncoder::try_init().map(|e| Box::new(e) as Box<dyn VideoEncoder>)
                }
                EncoderBackendKind::OneVplNative => {
                    OneVplStubEncoder::try_init().map(|e| Box::new(e) as Box<dyn VideoEncoder>)
                }
                other => Err(RetraceError::Encoder(format!(
                    "mock provider has no configured outcome for {other}"
                ))),
            },
        }
    }
}

fn default_nvenc_cfg() -> EncoderConfig {
    EncoderConfig {
        backend: Some(EncoderBackendKind::NvencNative),
        codec: VideoCodec::Hevc,
        ..EncoderConfig::default()
    }
}

fn cap(vendor: GpuVendor, backend: EncoderBackendKind, codec: VideoCodec) -> EncoderCapability {
    let adapter_luid = match vendor {
        GpuVendor::Nvidia => 0x10DE_0001,
        GpuVendor::Amd => 0x1002_0001,
        GpuVendor::Intel => 0x8086_0001,
        GpuVendor::Unknown => 0x0000_0001,
    };
    EncoderCapability {
        adapter_luid,
        backend,
        codec,
        max_width: 7680,
        max_height: 4320,
        supports_b_frames: true,
        supports_lookahead: backend == EncoderBackendKind::NvencNative,
    }
}

#[test]
fn factory_falls_back_from_failed_nvenc_to_mf_hmft_with_report() {
    let mut providers = MockEncoderProviders::new()
        .fail_backend(EncoderBackendKind::NvencNative, "NV_ENC_ERR_OUT_OF_MEMORY")
        .succeed_backend(EncoderBackendKind::MediaFoundationHmft);
    let (enc, report) =
        EncoderFactory::build_with_fallback(&mut providers, &default_nvenc_cfg()).unwrap();
    assert_eq!(enc.backend(), EncoderBackendKind::MediaFoundationHmft);
    assert_eq!(
        report.requested_backend,
        Some(EncoderBackendKind::NvencNative)
    );
    assert_eq!(
        report.active_backend,
        EncoderBackendKind::MediaFoundationHmft
    );
    assert!(
        report
            .fallback_reason
            .as_deref()
            .unwrap()
            .contains("OUT_OF_MEMORY")
    );
}

#[test]
fn amf_and_onevpl_stubs_report_v1_1_deferred_and_selector_routes_to_hmft() {
    let amf_err = AmfStubEncoder::try_init().expect_err("AMF must return V1.1 deferred error");
    assert!(matches!(amf_err, RetraceError::DeferredToV1_1(_)));
    let amf_msg = amf_err.to_string();
    assert!(amf_msg.contains("ROADMAP.md"));
    assert!(amf_msg.contains("Media Foundation HMFT"));

    let vpl_err =
        OneVplStubEncoder::try_init().expect_err("oneVPL must return V1.1 deferred error");
    assert!(matches!(vpl_err, RetraceError::DeferredToV1_1(_)));
    let vpl_msg = vpl_err.to_string();
    assert!(vpl_msg.contains("ROADMAP.md"));
    assert!(vpl_msg.contains("Media Foundation HMFT"));

    let amd_caps = vec![cap(
        GpuVendor::Amd,
        EncoderBackendKind::MediaFoundationHmft,
        VideoCodec::Hevc,
    )];
    assert_eq!(
        select_best_backend(None, &amd_caps, VideoCodec::Hevc),
        Some(EncoderBackendKind::MediaFoundationHmft)
    );
}

#[test]
fn selector_prefers_nvenc_native_on_nvidia_and_honors_explicit_hmft() {
    let caps = vec![
        cap(
            GpuVendor::Nvidia,
            EncoderBackendKind::MediaFoundationHmft,
            VideoCodec::Av1,
        ),
        cap(
            GpuVendor::Nvidia,
            EncoderBackendKind::NvencNative,
            VideoCodec::Av1,
        ),
    ];
    assert_eq!(
        select_best_backend(None, &caps, VideoCodec::Av1),
        Some(EncoderBackendKind::NvencNative)
    );
    assert_eq!(
        select_best_backend(
            Some(EncoderBackendKind::MediaFoundationHmft),
            &caps,
            VideoCodec::Av1
        ),
        Some(EncoderBackendKind::MediaFoundationHmft)
    );
    assert_eq!(
        select_best_backend(Some(EncoderBackendKind::AmfNative), &caps, VideoCodec::Av1),
        Some(EncoderBackendKind::MediaFoundationHmft)
    );
    assert_eq!(
        select_best_backend(
            Some(EncoderBackendKind::OneVplNative),
            &caps,
            VideoCodec::Av1
        ),
        Some(EncoderBackendKind::MediaFoundationHmft)
    );
    assert_eq!(select_best_backend(None, &caps, VideoCodec::H264), None);
}

#[test]
fn factory_auto_selects_hmft_cleanly_on_amd_and_intel_without_fallback_reason() {
    let intel_caps = vec![cap(
        GpuVendor::Intel,
        EncoderBackendKind::MediaFoundationHmft,
        VideoCodec::H264,
    )];
    let mut providers = MockEncoderProviders::new()
        .with_capabilities(intel_caps)
        .succeed_backend(EncoderBackendKind::MediaFoundationHmft);
    let cfg = EncoderConfig {
        backend: None,
        codec: VideoCodec::H264,
        ..EncoderConfig::default()
    };

    let (enc, report) = EncoderFactory::build_with_fallback(&mut providers, &cfg).unwrap();
    assert_eq!(enc.backend(), EncoderBackendKind::MediaFoundationHmft);
    assert_eq!(report.requested_backend, None);
    assert_eq!(
        report.active_backend,
        EncoderBackendKind::MediaFoundationHmft
    );
    assert_eq!(report.fallback_reason, None);
    assert_eq!(
        providers.attempts,
        vec![EncoderBackendKind::MediaFoundationHmft]
    );
}

#[test]
fn factory_falls_back_from_deferred_amf_and_onevpl_to_hmft() {
    for deferred in [
        EncoderBackendKind::AmfNative,
        EncoderBackendKind::OneVplNative,
    ] {
        let mut providers =
            MockEncoderProviders::new().succeed_backend(EncoderBackendKind::MediaFoundationHmft);
        let cfg = EncoderConfig {
            backend: Some(deferred),
            codec: VideoCodec::Hevc,
            ..EncoderConfig::default()
        };
        let (enc, report) = EncoderFactory::build_with_fallback(&mut providers, &cfg).unwrap();
        assert_eq!(enc.backend(), EncoderBackendKind::MediaFoundationHmft);
        assert_eq!(report.requested_backend, Some(deferred));
        assert_eq!(
            report.active_backend,
            EncoderBackendKind::MediaFoundationHmft
        );
        assert!(report.fallback_reason.as_deref().unwrap().contains("V1.1"));
    }
}

#[test]
fn factory_uses_nvenc_directly_when_healthy_and_passes_init_params() {
    let mut providers = MockEncoderProviders::new()
        .succeed_backend(EncoderBackendKind::NvencNative)
        .succeed_backend(EncoderBackendKind::MediaFoundationHmft);
    let params = EncoderInitParams {
        width: 2560,
        height: 1440,
        fps_num: 120,
        fps_den: 1,
        adapter_luid: Some(0x10DE_0001),
    };
    let (enc, report) = EncoderFactory::build_with_fallback_and_params(
        &mut providers,
        &default_nvenc_cfg(),
        &params,
    )
    .unwrap();
    assert_eq!(enc.backend(), EncoderBackendKind::NvencNative);
    assert_eq!(report.active_backend, EncoderBackendKind::NvencNative);
    assert_eq!(report.fallback_reason, None);
    let extra = enc.extradata();
    assert_eq!((extra.width, extra.height), (2560, 1440));
    assert_eq!((extra.fps_num, extra.fps_den), (120, 1));
}

#[test]
fn factory_propagates_device_lost_and_reports_double_failure() {
    let mut lost_providers = MockEncoderProviders::new()
        .fail_device_lost(EncoderBackendKind::NvencNative)
        .succeed_backend(EncoderBackendKind::MediaFoundationHmft);
    let err = EncoderFactory::build_with_fallback(&mut lost_providers, &default_nvenc_cfg())
        .err()
        .expect("DeviceLost must propagate");
    assert!(matches!(err, RetraceError::DeviceLost));
    assert_eq!(
        lost_providers.attempts,
        vec![EncoderBackendKind::NvencNative]
    );

    let mut both_fail = MockEncoderProviders::new()
        .fail_backend(
            EncoderBackendKind::NvencNative,
            "NV_ENC_ERR_INCOMPATIBLE_CLIENT_KEY",
        )
        .fail_backend(
            EncoderBackendKind::MediaFoundationHmft,
            "MF_E_TOPO_CODEC_NOT_FOUND",
        );
    let err = EncoderFactory::build_with_fallback(&mut both_fail, &default_nvenc_cfg())
        .err()
        .expect("double failure must return Err");
    let msg = err.to_string();
    assert!(msg.contains("INCOMPATIBLE_CLIENT_KEY"));
    assert!(msg.contains("MF_E_TOPO_CODEC_NOT_FOUND"));

    let mut explicit_deferred = MockEncoderProviders::new()
        .fail_deferred(EncoderBackendKind::AmfNative, "AMD AMF")
        .succeed_backend(EncoderBackendKind::MediaFoundationHmft);
    let cfg = EncoderConfig {
        backend: Some(EncoderBackendKind::AmfNative),
        ..EncoderConfig::default()
    };
    let (_enc, report) = EncoderFactory::build_with_fallback(&mut explicit_deferred, &cfg).unwrap();
    assert!(
        report
            .fallback_reason
            .as_deref()
            .unwrap()
            .contains("AMD AMF")
    );
}

#[test]
fn nvenc_version_macros_and_struct_layouts_match_win64_abi() {
    assert_eq!(NVENCAPI_MAJOR_VERSION, 12);
    assert_eq!(NVENCAPI_MINOR_VERSION, 1);
    assert_eq!(nvencapi_version(12, 1), 0x0100_000C);
    assert_eq!(nvencapi_struct_version(12, 1, 1), 0x7101_000C);
    assert_eq!(nvencapi_struct_version(12, 1, 2), 0x7102_000C);
    assert_eq!(NV_ENCODE_API_FUNCTION_LIST_VER, 0x7102_000C);
    assert_eq!(NV_ENC_CONFIG_VER, 0x7108_000C | (1u32 << 31));
    assert_eq!(NV_ENC_INITIALIZE_PARAMS_VER, 0x7106_000C | (1u32 << 31));
    assert_eq!(NV_ENC_PRESET_CONFIG_VER, 0x7104_000C | (1u32 << 31));
    assert_eq!(NV_ENC_PIC_PARAMS_VER, 0x7106_000C | (1u32 << 31));
    assert_eq!(NV_ENC_LOCK_BITSTREAM_VER, 0x7101_000C | (1u32 << 31));

    // Exact Win64 (x86_64) C-ABI sizes verified against official nvEncodeAPI.h 12.1
    assert_eq!(size_of::<NvEncGuid>(), 16);
    assert_eq!(size_of::<NV_ENC_CAPS_PARAM>(), 256);
    assert_eq!(size_of::<NV_ENC_CREATE_BITSTREAM_BUFFER>(), 776);
    assert_eq!(size_of::<NV_ENC_QP>(), 12);
    assert_eq!(size_of::<NV_ENC_RC_PARAMS>(), 128);
    assert_eq!(size_of::<NV_ENC_CONFIG_H264_VUI_PARAMETERS>(), 112);
    assert_eq!(size_of::<NV_ENC_CONFIG_H264>(), 1792);
    assert_eq!(size_of::<NV_ENC_CONFIG_HEVC>(), 1560);
    assert_eq!(size_of::<NV_ENC_CONFIG_AV1>(), 1552);
    assert_eq!(size_of::<NV_ENC_CODEC_CONFIG>(), 1792);
    assert_eq!(size_of::<NV_ENC_CONFIG>(), 3584);
    assert_eq!(size_of::<NV_ENC_INITIALIZE_PARAMS>(), 1808);
    assert_eq!(size_of::<NV_ENC_PRESET_CONFIG>(), 5128);
    assert_eq!(size_of::<NV_ENC_PIC_PARAMS_H264>(), 1536);
    assert_eq!(size_of::<NV_ENC_PIC_PARAMS_HEVC>(), 1536);
    assert_eq!(size_of::<NV_ENC_PIC_PARAMS_AV1>(), 1552);
    assert_eq!(size_of::<NV_ENC_CODEC_PIC_PARAMS>(), 1552);
    assert_eq!(size_of::<NV_ENC_PIC_PARAMS>(), 3360);
    assert_eq!(size_of::<NV_ENC_LOCK_BITSTREAM>(), 1552);
    assert_eq!(size_of::<NV_ENC_MAP_INPUT_RESOURCE>(), 1544);
    assert_eq!(size_of::<NV_ENC_REGISTER_RESOURCE>(), 1536);
    assert_eq!(size_of::<NV_ENC_SEQUENCE_PARAM_PAYLOAD>(), 1544);
    assert_eq!(size_of::<NV_ENC_OPEN_ENCODE_SESSION_EX_PARAMS>(), 1552);
    assert_eq!(size_of::<NV_ENCODE_API_FUNCTION_LIST>(), 2552);

    // Key field offsets
    assert_eq!(offset_of!(NV_ENC_RC_PARAMS, lookahead_depth), 90);
    assert_eq!(offset_of!(NV_ENC_RC_PARAMS, multi_pass), 100);
    assert_eq!(offset_of!(NV_ENC_CONFIG, rc_params), 40);
    assert_eq!(offset_of!(NV_ENC_CONFIG, encode_codec_config), 168);
    assert_eq!(offset_of!(NV_ENC_INITIALIZE_PARAMS, encode_config), 88);
    assert_eq!(offset_of!(NV_ENC_INITIALIZE_PARAMS, tuning_info), 136);
    assert_eq!(offset_of!(NV_ENC_PIC_PARAMS, codec_pic_params), 80);
    assert_eq!(offset_of!(NV_ENC_LOCK_BITSTREAM, bitstream_buffer_ptr), 56);
    assert_eq!(offset_of!(NV_ENC_LOCK_BITSTREAM, frame_idx_display), 128);
    assert_eq!(
        offset_of!(
            NV_ENCODE_API_FUNCTION_LIST,
            nv_enc_get_encode_preset_config_ex
        ),
        320
    );
}

#[test]
fn nvenc_config_plan_respects_constqp_and_vbr_obs_knobs() {
    let params = EncoderInitParams::default();

    // CQP on AV1 scales QP to AV1 range and disables multipass/lookahead/AQ to avoid driver errors.
    let cqp_av1 = EncoderConfig {
        codec: VideoCodec::Av1,
        rate_control: RateControl::Cqp,
        cqp: 20,
        keyframe_interval_secs: 2,
        nvenc: NvencOptions {
            preset: NvencPreset::P6,
            tuning: NvencTuning::HighQuality,
            multipass: NvencMultipass::FullResolution,
            lookahead: true,
            psycho_visual_aq: true,
            b_frames: 2,
        },
        ..EncoderConfig::default()
    };
    let plan = NvencConfigPlan::build(&cqp_av1, &params, 2, true, true);
    assert_eq!(plan.rc_mode, NV_ENC_PARAMS_RC_CONSTQP);
    assert_eq!(plan.multi_pass, NV_ENC_MULTI_PASS_DISABLED);
    assert_eq!(plan.lookahead_depth, 0);
    assert!(!plan.enable_spatial_aq);
    assert_eq!(plan.gop_length, 120);
    assert_eq!(plan.frame_interval_p, 3);
    assert_eq!(plan.const_qp.qp_inter_p, 80);

    // VBR on HEVC enables multipass, lookahead, and spatial/temporal AQ.
    let vbr_hevc = EncoderConfig {
        codec: VideoCodec::Hevc,
        rate_control: RateControl::Vbr,
        bitrate_kbps: 20_000,
        max_bitrate_kbps: Some(30_000),
        nvenc: NvencOptions {
            preset: NvencPreset::P5,
            tuning: NvencTuning::HighQuality,
            multipass: NvencMultipass::FullResolution,
            lookahead: true,
            psycho_visual_aq: true,
            b_frames: 4,
        },
        ..EncoderConfig::default()
    };
    let plan = NvencConfigPlan::build(&vbr_hevc, &params, 2, true, true);
    assert_eq!(plan.rc_mode, NV_ENC_PARAMS_RC_VBR);
    assert_eq!(plan.multi_pass, NV_ENC_MULTI_PASS_FULL_RESOLUTION);
    assert_eq!(plan.effective_b_frames, 2); // clamped to hardware max
    assert!(plan.lookahead_depth > 0 && plan.lookahead_depth <= 29);
    assert!(plan.enable_spatial_aq);
    assert!(plan.enable_temporal_aq);
    assert_eq!(plan.average_bit_rate, 20_000_000);
    assert_eq!(plan.max_bit_rate, 30_000_000);
}

#[test]
fn monotonic_dts_tracker_and_hmft_and_probe_helpers_are_exact() {
    // B-frame DTS tracker with I0 P3 B1 B2 P6 B4 B5 decode order at 60 FPS (16_666 us)
    let dur = 16_666u32;
    let mut tracker = MonotonicDtsTracker::new(2, dur);
    for i in 0..7i64 {
        tracker.record_input_pts(ClockUs(i * i64::from(dur)));
    }
    let output_pts_order = [0i64, 3, 1, 2, 6, 4, 5];
    let mut prev_dts: Option<ClockUs> = None;
    for idx in output_pts_order {
        let pts = ClockUs(idx * i64::from(dur));
        let dts = tracker.next_dts(pts, None);
        assert!(
            dts <= pts,
            "DTS ({dts}) must never exceed PTS ({pts}) at display frame {idx}"
        );
        if let Some(prev) = prev_dts {
            assert!(
                dts > prev,
                "DTS must be strictly monotonic: prev={prev}, cur={dts}"
            );
        }
        prev_dts = Some(dts);
    }

    // HMFT timestamp & quality helpers
    assert_eq!(clock_us_to_hns(ClockUs(1_000_000)), 10_000_000);
    assert_eq!(hns_to_clock_us(10_000_000), ClockUs(1_000_000));
    assert_eq!(compute_gop_frames(60, 1, 2), 120);
    assert!(cqp_to_hmft_quality(14) > cqp_to_hmft_quality(28));
    assert_eq!(
        pack_hmft_video_encode_qp(20),
        (20u64 << 32) | (20u64 << 16) | 20u64
    );

    // Probe vendor ID & MFT name parsing
    assert_eq!(parse_hmft_vendor_id("VEN_10DE"), GpuVendor::Nvidia);
    assert_eq!(
        parse_hmft_vendor_id("PCI\\VEN_1002&DEV_744C"),
        GpuVendor::Amd
    );
    assert_eq!(parse_hmft_vendor_id("ven_8086"), GpuVendor::Intel);
    assert_eq!(
        infer_vendor_from_mft_name("AMD H.265 Hardware MFT Encoder"),
        GpuVendor::Amd
    );
    assert_eq!(
        infer_vendor_from_mft_name("Intel® Quick Sync Video H.264 Encoder MFT"),
        GpuVendor::Intel
    );
    assert_eq!(
        infer_vendor_from_mft_name("NVIDIA HEVC Encoder MFT"),
        GpuVendor::Nvidia
    );

    let adapters = vec![
        retrace_core::GpuAdapterInfo {
            luid: 100,
            name: "Intel UHD".into(),
            vendor: GpuVendor::Intel,
            dedicated_vram_mb: 128,
        },
        retrace_core::GpuAdapterInfo {
            luid: 200,
            name: "RTX 5060 Laptop".into(),
            vendor: GpuVendor::Nvidia,
            dedicated_vram_mb: 8192,
        },
    ];
    assert_eq!(
        match_mft_to_adapters(GpuVendor::Nvidia, &adapters),
        vec![200]
    );
    assert_eq!(
        match_mft_to_adapters(GpuVendor::Amd, &adapters),
        Vec::<u64>::new()
    );
}

#[test]
fn dts_tracker_handles_vfr_hitches_b_pyramid_and_duplicate_pts_with_bframes() {
    // Severe VFR hitches (500ms + 300ms) + 1ms micro-frames with B-pyramid (R = 3)
    let pts_stream = [
        10_000i64, 11_000, 12_000, 512_000, 513_000, 514_000, 814_000, 815_000, 816_000,
    ];
    let b_pyramid_decode = [0usize, 4, 2, 1, 3, 8, 6, 5, 7];

    let mut tracker = MonotonicDtsTracker::new(3, 16_666);
    for &p in &pts_stream {
        tracker.record_input_pts(ClockUs(p));
    }
    let mut prev: Option<ClockUs> = None;
    for idx in b_pyramid_decode {
        let pts = ClockUs(pts_stream[idx]);
        let dts = tracker.next_dts(pts, None);
        assert!(dts <= pts, "dts ({dts}) must be <= pts ({pts})");
        if let Some(p) = prev {
            assert!(dts > p, "dts must strictly increase: {p} -> {dts}");
        }
        prev = Some(dts);
    }

    // Duplicate PTS within a B-frame stream (R = 2) still produces strictly monotonic DTS
    // with dts <= pts on every non-degenerate frame.
    let mut dup_tracker = MonotonicDtsTracker::new(2, 16_666);
    let dup_pts = [0i64, 16_666, 16_666, 33_333, 50_000];
    for &p in &dup_pts {
        dup_tracker.record_input_pts(ClockUs(p));
    }
    let dup_decode = [0usize, 3, 1, 2, 4];
    let mut prev_dup: Option<ClockUs> = None;
    for idx in dup_decode {
        let pts = ClockUs(dup_pts[idx]);
        let dts = dup_tracker.next_dts(pts, None);
        assert!(dts <= pts, "dup stream: dts ({dts}) must be <= pts ({pts})");
        if let Some(p) = prev_dup {
            assert!(dts > p, "dup stream: dts must strictly increase");
        }
        prev_dup = Some(dts);
    }
}

#[test]
fn optimus_igpu_luid_filtering_avoids_spurious_nvenc_fallback() {
    use retrace_encode_win::filter_capabilities_for_adapter;

    let all_caps = vec![
        EncoderCapability {
            adapter_luid: 100, // Intel iGPU
            backend: EncoderBackendKind::MediaFoundationHmft,
            codec: VideoCodec::H264,
            max_width: 4096,
            max_height: 2160,
            supports_b_frames: true,
            supports_lookahead: false,
        },
        EncoderCapability {
            adapter_luid: 200, // NVIDIA dGPU
            backend: EncoderBackendKind::NvencNative,
            codec: VideoCodec::H264,
            max_width: 8192,
            max_height: 8192,
            supports_b_frames: true,
            supports_lookahead: true,
        },
    ];

    let igpu_caps = filter_capabilities_for_adapter(&all_caps, 100);
    let mut provider = MockEncoderProviders::new()
        .with_capabilities(igpu_caps)
        .succeed_backend(EncoderBackendKind::MediaFoundationHmft)
        .fail_backend(
            EncoderBackendKind::NvencNative,
            "NVENC must never be attempted on Intel iGPU LUID",
        );
    let cfg = EncoderConfig {
        codec: VideoCodec::H264,
        backend: None,
        ..EncoderConfig::default()
    };

    let (enc, report) =
        EncoderFactory::build_with_fallback(&mut provider, &cfg).expect("iGPU HMFT must init");
    assert_eq!(enc.backend(), EncoderBackendKind::MediaFoundationHmft);
    assert_eq!(
        report.active_backend,
        EncoderBackendKind::MediaFoundationHmft
    );
    assert!(report.fallback_reason.is_none());
    assert_eq!(
        provider.attempts,
        vec![EncoderBackendKind::MediaFoundationHmft]
    );
}
