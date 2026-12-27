use std::collections::VecDeque;
use std::time::Duration;

use retrace_capture_win::{
    AdapterTopology, CaptureBackend, CaptureError, CaptureSessionConfig, CaptureSupervisor,
    FramePacer, FrameSourceBackend, HDR_TO_SDR_HLSL, RecoveryAction, TickAction, TransferMode,
    compute_sdr_white_scale, sdr_white_level_nits_from_raw, select_monitor, tonemap_scrgb_pixel,
};
use retrace_core::{
    CaptureTarget, ClockUs, FrameSource, FrameSurface, GpuAdapterInfo, GpuVendor, MonitorInfo,
    ReplayState, RetraceError, VideoFrame,
};

#[derive(Debug, Clone, PartialEq, Eq)]
struct FakeFrame {
    pts_us: ClockUs,
}

struct MockCaptureBackend {
    events: VecDeque<Result<FakeFrame, CaptureError>>,
    reinit_results: VecDeque<Result<(), CaptureError>>,
    reinit_hdr_states: VecDeque<bool>,
    reinit_calls: Vec<Option<bool>>,
    hdr_active: bool,
    screen_withheld: bool,
}

impl MockCaptureBackend {
    fn scripted(events: Vec<Result<FakeFrame, CaptureError>>) -> Self {
        Self {
            events: events.into(),
            reinit_results: VecDeque::new(),
            reinit_hdr_states: VecDeque::new(),
            reinit_calls: Vec::new(),
            hdr_active: false,
            screen_withheld: false,
        }
    }

    fn with_initial_hdr(mut self, hdr_active: bool) -> Self {
        self.hdr_active = hdr_active;
        self
    }

    fn with_reinit_results(mut self, results: Vec<Result<(), CaptureError>>) -> Self {
        self.reinit_results = results.into();
        self
    }

    fn with_reinit_hdr_states(mut self, states: Vec<bool>) -> Self {
        self.reinit_hdr_states = states.into();
        self
    }
}

impl CaptureBackend for MockCaptureBackend {
    type Frame = FakeFrame;

    fn acquire_next(&mut self) -> Result<Self::Frame, CaptureError> {
        self.events
            .pop_front()
            .unwrap_or(Err(CaptureError::Timeout))
    }

    fn reinitialize(&mut self, hdr_hint: Option<bool>) -> Result<(), CaptureError> {
        self.reinit_calls.push(hdr_hint);
        if let Some(res) = self.reinit_results.pop_front() {
            res?;
        }
        if let Some(now_hdr) = hdr_hint {
            self.hdr_active = now_hdr;
        } else if let Some(next_hdr) = self.reinit_hdr_states.pop_front() {
            self.hdr_active = next_hdr;
        }
        Ok(())
    }

    fn is_hdr_active(&self) -> bool {
        self.hdr_active
    }

    fn is_screen_withheld(&self) -> bool {
        self.screen_withheld
    }
}

#[test]
fn supervisor_recovers_from_access_lost_and_hdr_toggle_without_stopping() {
    let mut mock = MockCaptureBackend::scripted(vec![
        Err(CaptureError::AccessLost),
        Err(CaptureError::ModeOrHdrChanged { now_hdr: true }),
        Ok(FakeFrame {
            pts_us: ClockUs(16_666),
        }),
    ]);
    let mut sup = CaptureSupervisor::new(100, 500);

    let step1 = sup.poll_next(&mut mock);
    assert_eq!(step1.state, ReplayState::Recovering);
    assert_eq!(step1.backoff_ms, 100);
    assert!(!step1.reconfigured_hdr);
    assert!(!step1.request_idr_keyframe);
    assert_eq!(
        step1.action,
        RecoveryAction::BackoffAndRetry { backoff_ms: 100 }
    );
    assert!(step1.frame.is_none());

    let step2 = sup.poll_next(&mut mock);
    assert_eq!(step2.state, ReplayState::Recovering);
    assert_eq!(step2.backoff_ms, 200);
    assert!(step2.reconfigured_hdr);
    assert!(step2.is_hdr_active);
    assert!(!step2.request_idr_keyframe);
    assert_eq!(
        step2.action,
        RecoveryAction::BackoffAndRetry { backoff_ms: 200 }
    );

    let step3 = sup.poll_next(&mut mock);
    assert_eq!(step3.state, ReplayState::Buffering);
    assert_eq!(step3.backoff_ms, 0);
    assert!(step3.request_idr_keyframe);
    assert!(step3.is_hdr_active);
    assert_eq!(step3.action, RecoveryAction::RequestIdrKeyframe);
    assert_eq!(
        step3.frame,
        Some(FakeFrame {
            pts_us: ClockUs(16_666)
        })
    );
    assert_eq!(mock.reinit_calls, vec![None, Some(true)]);
}

#[test]
fn supervisor_bounded_exponential_backoff_never_stops_on_prolonged_loss() {
    let mut mock = MockCaptureBackend::scripted(vec![
        Err(CaptureError::AccessLost),
        Err(CaptureError::DeviceRemoved),
        Err(CaptureError::AccessLost),
        Err(CaptureError::DeviceRemoved),
        Err(CaptureError::AccessLost),
        Err(CaptureError::AccessLost),
        Ok(FakeFrame {
            pts_us: ClockUs(100_000),
        }),
        Ok(FakeFrame {
            pts_us: ClockUs(116_666),
        }),
        Err(CaptureError::DeviceRemoved),
    ]);
    let mut sup = CaptureSupervisor::new(100, 500);

    let expected_backoffs = [100, 200, 400, 500, 500, 500];
    for expected in expected_backoffs {
        let step = sup.poll_next(&mut mock);
        assert_eq!(step.state, ReplayState::Recovering);
        assert_ne!(step.state, ReplayState::Stopped);
        assert_eq!(step.backoff_ms, expected);
        assert_eq!(
            step.action,
            RecoveryAction::BackoffAndRetry {
                backoff_ms: expected
            }
        );
    }

    let recovered = sup.poll_next(&mut mock);
    assert_eq!(recovered.state, ReplayState::Buffering);
    assert!(recovered.request_idr_keyframe);
    assert_eq!(recovered.action, RecoveryAction::RequestIdrKeyframe);
    assert_eq!(recovered.backoff_ms, 0);

    let steady = sup.poll_next(&mut mock);
    assert_eq!(steady.state, ReplayState::Buffering);
    assert!(!steady.request_idr_keyframe);
    assert_eq!(steady.action, RecoveryAction::None);
    assert_eq!(steady.backoff_ms, 0);

    // After a clean recovery, backoff resets back to initial_backoff_ms.
    let next_loss = sup.poll_next(&mut mock);
    assert_eq!(next_loss.state, ReplayState::Recovering);
    assert_eq!(next_loss.backoff_ms, 100);
}

#[test]
fn supervisor_retries_failed_reinitialize_before_acquiring_again() {
    let mut mock = MockCaptureBackend::scripted(vec![
        Err(CaptureError::ModeOrHdrChanged { now_hdr: true }),
        Ok(FakeFrame {
            pts_us: ClockUs(50_000),
        }),
    ])
    .with_reinit_results(vec![Err(CaptureError::DeviceRemoved), Ok(())]);

    let mut sup = CaptureSupervisor::new(100, 500);

    // Step 1: acquire fails with ModeOrHdrChanged, reinitialize fails with DeviceRemoved.
    let s1 = sup.poll_next(&mut mock);
    assert_eq!(s1.state, ReplayState::Recovering);
    assert_eq!(s1.backoff_ms, 100);
    assert!(!s1.reconfigured_hdr);

    // Step 2: supervisor retries reinitialize(Some(true)) -> succeeds -> acquires frame -> Buffering + IDR.
    let s2 = sup.poll_next(&mut mock);
    assert_eq!(s2.state, ReplayState::Buffering);
    assert!(s2.reconfigured_hdr);
    assert!(s2.is_hdr_active);
    assert!(s2.request_idr_keyframe);
    assert_eq!(s2.action, RecoveryAction::RequestIdrKeyframe);
    assert_eq!(
        s2.frame,
        Some(FakeFrame {
            pts_us: ClockUs(50_000)
        })
    );
    assert_eq!(mock.reinit_calls, vec![Some(true), Some(true)]);
}

#[test]
fn a_locked_screen_is_waited_for_and_not_reopened() {
    let mut mock = MockCaptureBackend::scripted(vec![
        Err(CaptureError::AccessLost),
        Ok(FakeFrame { pts_us: ClockUs(1) }),
    ]);
    let mut sup = CaptureSupervisor::new(100, 500);
    mock.screen_withheld = true;

    for _ in 0..20 {
        let step = sup.poll_next(&mut mock);
        assert_eq!(step.state, ReplayState::Recovering);
        assert!(step.screen_withheld);
        assert_eq!(step.backoff_ms, 500);
    }
    assert_eq!(mock.reinit_calls, vec![], "opened behind the lock screen");

    mock.screen_withheld = false;
    let step = sup.poll_next(&mut mock);
    assert_eq!(step.state, ReplayState::Buffering);
    assert!(!step.screen_withheld);
    assert!(step.request_idr_keyframe);
    assert!(step.frame.is_some());
    assert_eq!(mock.reinit_calls, vec![None]);
}

/// Recording must not depend on Windows telling the truth about the lock.
#[test]
fn a_screen_that_always_looks_locked_is_still_tried_now_and_then() {
    let mut mock = MockCaptureBackend::scripted(vec![
        Err(CaptureError::AccessLost),
        Ok(FakeFrame { pts_us: ClockUs(1) }),
    ]);
    let mut sup = CaptureSupervisor::new(100, 500);
    mock.screen_withheld = true;

    let waited: u64 = std::iter::from_fn(|| {
        let step = sup.poll_next(&mut mock);
        step.frame.is_none().then_some(step.backoff_ms)
    })
    .take(1_000)
    .sum();
    assert_eq!(waited, 30_000);
    assert_eq!(sup.state(), ReplayState::Buffering);
}

#[test]
fn supervisor_static_desktop_timeout_preserves_buffering_without_backoff() {
    let mut mock = MockCaptureBackend::scripted(vec![
        Ok(FakeFrame { pts_us: ClockUs(0) }),
        Err(CaptureError::Timeout),
    ]);
    let mut sup = CaptureSupervisor::new(100, 500);

    let s1 = sup.poll_next(&mut mock);
    assert_eq!(s1.state, ReplayState::Buffering);
    assert!(!s1.request_idr_keyframe);

    let s2 = sup.poll_next(&mut mock);
    assert_eq!(s2.state, ReplayState::Buffering);
    assert_eq!(s2.backoff_ms, 0);
    assert_eq!(s2.action, RecoveryAction::None);
    assert!(s2.frame.is_none());
}

#[test]
fn optimus_topology_detects_cross_adapter_vs_zero_copy() {
    assert_eq!(
        AdapterTopology::resolve(0x1001, 0x1001),
        TransferMode::SameAdapterZeroCopy
    );
    assert_eq!(
        AdapterTopology::resolve(0x1001, 0x2002),
        TransferMode::CrossAdapterSharedTexture
    );

    let igpu = GpuAdapterInfo {
        luid: 0x0000_0001_0000_1234,
        name: "Intel(R) UHD Graphics".into(),
        vendor: GpuVendor::Intel,
        dedicated_vram_mb: 128,
    };
    let dgpu = GpuAdapterInfo {
        luid: 0x0000_0001_0000_5678,
        name: "NVIDIA GeForce RTX 5060 Laptop GPU".into(),
        vendor: GpuVendor::Nvidia,
        dedicated_vram_mb: 8192,
    };
    assert_eq!(
        AdapterTopology::resolve_adapters(&igpu, &dgpu),
        TransferMode::CrossAdapterSharedTexture
    );
    assert_eq!(
        AdapterTopology::resolve_adapters(&dgpu, &dgpu),
        TransferMode::SameAdapterZeroCopy
    );
}

#[test]
fn hdr_white_level_normalization_matches_windows_scrgb() {
    assert!((compute_sdr_white_scale(240.0) - (80.0 / 240.0)).abs() < 1e-5);
    assert!((compute_sdr_white_scale(80.0) - 1.0).abs() < 1e-6);
    assert!((compute_sdr_white_scale(400.0) - 0.2).abs() < 1e-6);

    // Raw DISPLAYCONFIG_SDR_WHITE_LEVEL units: 1000 == 80 nits, 3000 == 240 nits.
    assert!((sdr_white_level_nits_from_raw(1000) - 80.0).abs() < 1e-5);
    assert!((sdr_white_level_nits_from_raw(3000) - 240.0).abs() < 1e-5);
    assert!((sdr_white_level_nits_from_raw(0) - 80.0).abs() < 1e-5);

    // Non-finite or non-positive nits safely default to 1.0 instead of NaN/inf.
    assert_eq!(compute_sdr_white_scale(0.0), 1.0);
    assert_eq!(compute_sdr_white_scale(-50.0), 1.0);
    assert_eq!(compute_sdr_white_scale(f32::NAN), 1.0);
    assert_eq!(compute_sdr_white_scale(f32::INFINITY), 1.0);
}

#[test]
fn hdr_tonemap_shader_and_reference_math_preserve_sdr_and_compress_hdr() {
    // Embedded HLSL compute shader sanity checks.
    assert!(HDR_TO_SDR_HLSL.contains("[numthreads(8, 8, 1)]"));
    assert!(HDR_TO_SDR_HLSL.contains("Texture2D<float4>"));
    assert!(HDR_TO_SDR_HLSL.contains("RWTexture2D<unorm float4>"));
    assert!(HDR_TO_SDR_HLSL.contains("sdr_white_scale"));
    assert!(HDR_TO_SDR_HLSL.contains("aces_filmic"));
    assert!(HDR_TO_SDR_HLSL.contains("linear_to_srgb"));

    // At 240 nits SDR white level, a 1.5 scRGB pixel equals 0.5 linear SDR (below highlight knee).
    let mid_sdr = tonemap_scrgb_pixel([1.5, 1.5, 1.5], 240.0);
    let expected_srgb_half = 1.055 * 0.5_f32.powf(1.0 / 2.4) - 0.055;
    assert!((mid_sdr[0] - expected_srgb_half).abs() < 1e-4);

    // Bright HDR highlights (2x, 4x, 10x SDR white) remain strictly monotonic and bounded in (0.9, 1.0].
    let sdr_white = tonemap_scrgb_pixel([3.0, 3.0, 3.0], 240.0);
    let hdr_2x = tonemap_scrgb_pixel([6.0, 6.0, 6.0], 240.0);
    let hdr_4x = tonemap_scrgb_pixel([12.0, 12.0, 12.0], 240.0);
    let hdr_10x = tonemap_scrgb_pixel([30.0, 30.0, 30.0], 240.0);
    assert!(sdr_white[0] > 0.90 && sdr_white[0] < hdr_2x[0]);
    assert!(hdr_2x[0] < hdr_4x[0] && hdr_4x[0] <= hdr_10x[0]);
    assert!(hdr_10x[0] <= 1.0);

    // Negative wide-gamut scRGB values clamp cleanly to 0 without NaN.
    let neg = tonemap_scrgb_pixel([-0.5, 0.0, 1.0], 80.0);
    assert_eq!(neg[0], 0.0);
    assert!(neg.iter().all(|v| v.is_finite() && (0.0..=1.0).contains(v)));
}

#[test]
fn pacer_maintains_drift_free_constant_fps_on_static_desktop() {
    let mut pacer = FramePacer::new(60);
    assert_eq!(pacer.target_fps(), 60);

    // Frame 0 emits immediately at origin.
    assert_eq!(
        pacer.next_tick_due(ClockUs(0)),
        TickAction::EmitFrame(ClockUs(0))
    );

    // Mid-interval asks caller to wait for the remaining duration.
    match pacer.next_tick_due(ClockUs(10_000)) {
        TickAction::Wait(dur) => assert_eq!(dur, Duration::from_micros(6_666)),
        other => panic!("expected Wait, got {other:?}"),
    }

    // Advance 600 frames (10 seconds at 60 FPS) with zero cumulative drift.
    let mut now = ClockUs(0);
    let mut last_pts = ClockUs(0);
    for _ in 1..=600 {
        loop {
            match pacer.next_tick_due(now) {
                TickAction::Wait(d) => {
                    now = ClockUs(now.0 + d.as_micros() as i64);
                }
                TickAction::EmitFrame(pts) => {
                    assert!(pts > last_pts, "PTS must be strictly monotonic");
                    last_pts = pts;
                    break;
                }
            }
        }
    }
    assert_eq!(last_pts, ClockUs(10_000_000));
    assert_eq!(pacer.emitted_frames(), 601);
}

#[test]
fn pacer_resyncs_after_stall_without_emitting_burst() {
    let mut pacer = FramePacer::new(60);
    assert_eq!(
        pacer.next_tick_due(ClockUs(1_000)),
        TickAction::EmitFrame(ClockUs(1_000))
    );

    // Jump 5 seconds ahead (e.g. after UAC/sleep/recovery).
    let jumped = ClockUs(5_001_000);
    assert_eq!(pacer.next_tick_due(jumped), TickAction::EmitFrame(jumped));
    assert_eq!(pacer.resync_count(), 1);

    // Immediately polling again at the same timestamp must Wait, not emit a backlog burst.
    assert!(matches!(pacer.next_tick_due(jumped), TickAction::Wait(d) if d > Duration::ZERO));

    // Zero FPS is safely clamped to 1 FPS rather than panicking.
    let zero_pacer = FramePacer::new(0);
    assert_eq!(zero_pacer.target_fps(), 1);
}

#[test]
fn monitor_selection_resolves_primary_and_explicit_id() {
    let monitors = vec![
        MonitorInfo {
            id: r"\\.\DISPLAY1".into(),
            name: "Internal Laptop Panel".into(),
            adapter_luid: 0x1001,
            width: 2560,
            height: 1600,
            refresh_hz: 240,
            is_primary: true,
            is_hdr: true,
        },
        MonitorInfo {
            id: r"\\.\DISPLAY2".into(),
            name: "External Gaming Monitor".into(),
            adapter_luid: 0x2002,
            width: 1920,
            height: 1080,
            refresh_hz: 144,
            is_primary: false,
            is_hdr: false,
        },
    ];

    let primary = select_monitor(&monitors, &CaptureTarget::PrimaryMonitor).unwrap();
    assert_eq!(primary.id, r"\\.\DISPLAY1");

    let secondary =
        select_monitor(&monitors, &CaptureTarget::MonitorId(r"\\.\DISPLAY2".into())).unwrap();
    assert_eq!(secondary.adapter_luid, 0x2002);

    let unplugged = CaptureTarget::MonitorId(r"\\.\DISPLAY3".into());
    let stand_in = select_monitor(&monitors, &unplugged).unwrap();
    assert!(stand_in.is_primary, "the primary monitor stands in");
    assert!(select_monitor(&[], &unplugged).is_none());
}

#[test]
fn supervisor_handles_hdr_toggle_off_back_to_sdr() {
    let mut mock = MockCaptureBackend::scripted(vec![
        Err(CaptureError::ModeOrHdrChanged { now_hdr: true }),
        Ok(FakeFrame {
            pts_us: ClockUs(16_666),
        }),
        Err(CaptureError::ModeOrHdrChanged { now_hdr: false }),
        Ok(FakeFrame {
            pts_us: ClockUs(50_000),
        }),
    ]);
    let mut sup = CaptureSupervisor::new(100, 500);

    let on = sup.poll_next(&mut mock);
    assert!(on.reconfigured_hdr && on.is_hdr_active);
    let f1 = sup.poll_next(&mut mock);
    assert_eq!(f1.state, ReplayState::Buffering);
    assert!(f1.request_idr_keyframe && f1.is_hdr_active);

    let off = sup.poll_next(&mut mock);
    assert_eq!(off.state, ReplayState::Recovering);
    assert!(off.reconfigured_hdr);
    assert!(!off.is_hdr_active);

    let f2 = sup.poll_next(&mut mock);
    assert_eq!(f2.state, ReplayState::Buffering);
    assert!(f2.request_idr_keyframe);
    assert!(!f2.is_hdr_active);
    assert_eq!(sup.total_recoveries(), 2);
}

#[test]
fn frame_source_backend_adapter_integrates_with_supervisor() {
    struct MockFrameSource {
        target: CaptureTarget,
        results: VecDeque<Result<Option<VideoFrame>, RetraceError>>,
        reconfig_count: usize,
        hdr: bool,
    }

    impl FrameSource for MockFrameSource {
        fn target(&self) -> &CaptureTarget {
            &self.target
        }

        fn monitor_info(&self) -> Option<MonitorInfo> {
            None
        }

        fn acquire_frame(
            &mut self,
            _timeout: Duration,
        ) -> Result<Option<VideoFrame>, RetraceError> {
            self.results.pop_front().unwrap_or(Ok(None))
        }

        fn reconfigure(&mut self) -> Result<(), RetraceError> {
            self.reconfig_count += 1;
            self.hdr = true;
            Ok(())
        }

        fn is_hdr_active(&self) -> bool {
            self.hdr
        }
    }

    let source = MockFrameSource {
        target: CaptureTarget::PrimaryMonitor,
        results: VecDeque::from([
            Err(RetraceError::DeviceLost),
            Ok(Some(VideoFrame {
                surface: FrameSurface::Synthetic,
                width: 1920,
                height: 1080,
                pts_us: ClockUs(33_333),
                duration_us: 16_666,
                is_hdr_tonemapped: true,
            })),
        ]),
        reconfig_count: 0,
        hdr: false,
    };

    let mut adapter = FrameSourceBackend::new(source, Duration::from_millis(16));
    let mut sup = CaptureSupervisor::new(100, 500);

    let s1 = sup.poll_next(&mut adapter);
    assert_eq!(s1.state, ReplayState::Recovering);
    assert_eq!(s1.backoff_ms, 100);
    assert!(s1.reconfigured_hdr);
    assert!(s1.is_hdr_active);
    assert_eq!(adapter.source().reconfig_count, 1);

    let s2 = sup.poll_next(&mut adapter);
    assert_eq!(s2.state, ReplayState::Buffering);
    assert!(s2.request_idr_keyframe);
    assert!(s2.is_hdr_active);
    assert_eq!(s2.frame.as_ref().unwrap().width, 1920);
}

#[test]
fn supervisor_detects_hdr_flip_when_access_lost_triggers_reinitialize_without_hint() {
    // Immediate reinit path: AccessLost -> reinitialize(None) flips SDR -> HDR.
    // Deferred retry path: AccessLost -> first reinitialize(None) fails, retry flips HDR -> SDR.
    let mut mock = MockCaptureBackend::scripted(vec![
        Err(CaptureError::AccessLost),
        Ok(FakeFrame {
            pts_us: ClockUs(16_666),
        }),
        Err(CaptureError::AccessLost),
        Ok(FakeFrame {
            pts_us: ClockUs(33_333),
        }),
    ])
    .with_reinit_results(vec![Ok(()), Err(CaptureError::DeviceRemoved), Ok(())])
    .with_reinit_hdr_states(vec![true, false]);

    let mut sup = CaptureSupervisor::new(100, 500);

    // Step 1: AccessLost -> reinitialize(None) succeeds and backend flips is_hdr_active to true.
    let s1 = sup.poll_next(&mut mock);
    assert_eq!(s1.state, ReplayState::Recovering);
    assert_eq!(s1.backoff_ms, 100);
    assert!(s1.reconfigured_hdr);
    assert!(s1.is_hdr_active);

    // Step 2: Frame acquired -> Buffering + IDR.
    let s2 = sup.poll_next(&mut mock);
    assert_eq!(s2.state, ReplayState::Buffering);
    assert!(s2.request_idr_keyframe);
    assert!(!s2.reconfigured_hdr);
    assert!(s2.is_hdr_active);

    // Step 3: AccessLost -> initial reinitialize(None) fails; needs_reinit deferred.
    let s3 = sup.poll_next(&mut mock);
    assert_eq!(s3.state, ReplayState::Recovering);
    assert!(!s3.reconfigured_hdr);
    assert!(s3.is_hdr_active);

    // Step 4: needs_reinit retries reinitialize(None), succeeds, and flips HDR -> SDR.
    let s4 = sup.poll_next(&mut mock);
    assert_eq!(s4.state, ReplayState::Buffering);
    assert!(s4.reconfigured_hdr);
    assert!(!s4.is_hdr_active);
    assert!(s4.request_idr_keyframe);
    assert_eq!(mock.reinit_calls, vec![None, None, None]);

    // Also verify a backend starting in HDR detects an HDR -> SDR flip on the very first
    // poll (and does NOT emit false-positive reconfigured_hdr when HDR stays true).
    let mut initial_hdr_stays = MockCaptureBackend::scripted(vec![Err(CaptureError::AccessLost)])
        .with_initial_hdr(true)
        .with_reinit_hdr_states(vec![true]);
    let mut sup_stay = CaptureSupervisor::new(100, 500);
    let stay_step = sup_stay.poll_next(&mut initial_hdr_stays);
    assert!(!stay_step.reconfigured_hdr);
    assert!(stay_step.is_hdr_active);

    let mut initial_hdr_flips = MockCaptureBackend::scripted(vec![Err(CaptureError::AccessLost)])
        .with_initial_hdr(true)
        .with_reinit_hdr_states(vec![false]);
    let mut sup_flip = CaptureSupervisor::new(100, 500);
    let flip_step = sup_flip.poll_next(&mut initial_hdr_flips);
    assert!(flip_step.reconfigured_hdr);
    assert!(!flip_step.is_hdr_active);
}

#[test]
fn optimus_topology_requires_both_same_adapter_and_same_device_for_zero_copy() {
    assert_eq!(
        AdapterTopology::resolve_with_device_identity(0x1001, 0x1001, true),
        TransferMode::SameAdapterZeroCopy
    );
    assert_eq!(
        AdapterTopology::resolve_with_device_identity(0x1001, 0x1001, false),
        TransferMode::CrossAdapterSharedTexture
    );
    assert_eq!(
        AdapterTopology::resolve_with_device_identity(0x1001, 0x2002, true),
        TransferMode::CrossAdapterSharedTexture
    );
    assert_eq!(
        AdapterTopology::resolve_with_device_identity(0x1001, 0x2002, false),
        TransferMode::CrossAdapterSharedTexture
    );
}

#[test]
fn pacer_validates_fps_resets_and_is_drift_free_at_30_and_144_fps() {
    assert!(matches!(
        FramePacer::try_new(0),
        Err(RetraceError::InvalidArgument(_))
    ));

    for fps in [30u32, 120, 144] {
        let mut pacer = FramePacer::try_new(fps).unwrap();
        let mut now = ClockUs::ZERO;
        let mut last = ClockUs::ZERO;
        assert_eq!(
            pacer.next_tick_due(now),
            TickAction::EmitFrame(ClockUs::ZERO)
        );

        for _ in 1..=fps {
            loop {
                match pacer.next_tick_due(now) {
                    TickAction::Wait(d) => now = ClockUs(now.0 + d.as_micros() as i64),
                    TickAction::EmitFrame(pts) => {
                        assert!(pts > last);
                        last = pts;
                        break;
                    }
                }
            }
        }
        assert_eq!(
            last,
            ClockUs(ClockUs::MICROS_PER_SEC),
            "zero drift at {fps} FPS"
        );
        pacer.reset();
        assert_eq!(pacer.emitted_frames(), 0);
        assert_eq!(pacer.resync_count(), 0);
    }

    let cfg = CaptureSessionConfig::default();
    assert_eq!(cfg.target_fps, 60);
    assert_eq!(cfg.nominal_frame_duration_us(), 16_666);
}

#[test]
fn tonemap_scrgb_pixel_clamps_fp16_max_inf_and_sanitizes_nan() {
    let inf_and_max = tonemap_scrgb_pixel([f32::INFINITY, 65_504.0, f32::MAX], 80.0);
    for ch in inf_and_max {
        assert!(ch.is_finite(), "expected finite white output, got {ch}");
        assert!(
            (0.99..=1.0).contains(&ch),
            "expected near-white [0.99, 1.0] output, got {ch}"
        );
    }

    let nan_and_neg_inf = tonemap_scrgb_pixel([f32::NAN, f32::NEG_INFINITY, -65_504.0], 240.0);
    for ch in nan_and_neg_inf {
        assert!(ch.is_finite(), "expected finite zero output, got {ch}");
        assert_eq!(ch, 0.0, "expected NaN/-Inf to map cleanly to black (0.0)");
    }
}
