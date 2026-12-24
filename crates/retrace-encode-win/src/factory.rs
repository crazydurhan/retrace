//! Hardware encoder backend selector and automatic fallback factory.
//!
//! In Retrace V1, two hardware encoder tiers are active:
//! 1. **Tier 1 (Native NVIDIA NVENC)** — preferred automatically on NVIDIA GPUs when
//!    available for the requested codec.
//! 2. **Tier 2 (Universal Windows Media Foundation HMFT)** — primary V1 backend for AMD
//!    and Intel GPUs and automatic fallback if native NVENC initialization fails (for
//!    example due to driver mismatch, session limits, or `NV_ENC_ERR_OUT_OF_MEMORY`) or if a
//!    V1.1 native backend (`AmfNative` / `OneVplNative`) is explicitly requested.

use retrace_config::EncoderConfig;
use retrace_core::{EncoderBackendKind, EncoderCapability, RetraceError, VideoCodec, VideoEncoder};

/// Runtime stream geometry, frame rate, and optional target adapter LUID supplied when
/// constructing a hardware [`VideoEncoder`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EncoderInitParams {
    /// Encoded video width in pixels (must be even and `>= 2` for NV12 hardware encoders).
    pub width: u32,
    /// Encoded video height in pixels (must be even and `>= 2` for NV12 hardware encoders).
    pub height: u32,
    /// Frame rate numerator (for example `60` for 60 FPS).
    pub fps_num: u32,
    /// Frame rate denominator (for example `1` for 60 FPS).
    pub fps_den: u32,
    /// Optional explicit DXGI adapter LUID overriding [`EncoderConfig::preferred_adapter_luid`].
    pub adapter_luid: Option<u64>,
}

impl Default for EncoderInitParams {
    fn default() -> Self {
        Self {
            width: 1920,
            height: 1080,
            fps_num: 60,
            fps_den: 1,
            adapter_luid: None,
        }
    }
}

impl EncoderInitParams {
    /// Validates that dimensions and frame rate are legal for NV12 hardware video encoding.
    pub fn validate(&self) -> Result<(), RetraceError> {
        if self.width < 2 || self.height < 2 {
            return Err(RetraceError::InvalidArgument(format!(
                "encoder dimensions must be at least 2x2, got {}x{}",
                self.width, self.height
            )));
        }
        if !self.width.is_multiple_of(2) || !self.height.is_multiple_of(2) {
            return Err(RetraceError::InvalidArgument(format!(
                "NV12 hardware encoder requires even dimensions, got {}x{}",
                self.width, self.height
            )));
        }
        if self.fps_num == 0 || self.fps_den == 0 {
            return Err(RetraceError::InvalidArgument(format!(
                "encoder frame rate must be non-zero, got {}/{}",
                self.fps_num, self.fps_den
            )));
        }
        Ok(())
    }

    /// Returns the rounded nominal frame rate in frames per second (`>= 1`).
    #[inline]
    pub const fn nominal_fps(&self) -> u32 {
        if self.fps_den == 0 {
            return 60;
        }
        let fps = (self.fps_num as u64 + (self.fps_den as u64 / 2)) / self.fps_den as u64;
        if fps == 0 { 1 } else { fps as u32 }
    }

    /// Returns the nominal single-frame duration in microseconds (`>= 1`).
    #[inline]
    pub const fn nominal_frame_duration_us(&self) -> u32 {
        if self.fps_num == 0 {
            return 16_666;
        }
        let dur = (1_000_000u64 * self.fps_den as u64) / self.fps_num as u64;
        if dur == 0 { 1 } else { dur as u32 }
    }
}

/// Diagnostic report describing which hardware encoder backend was requested, which backend
/// became active, and why a fallback occurred (if any).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EncoderSelectionReport {
    /// Explicitly configured backend from [`EncoderConfig::backend`], or `None` for auto mode.
    pub requested_backend: Option<EncoderBackendKind>,
    /// Backend that was successfully instantiated and is now actively encoding.
    pub active_backend: EncoderBackendKind,
    /// Human-readable reason explaining why fallback to [`Self::active_backend`] occurred,
    /// or `None` when the primary/auto-selected backend initialized directly.
    pub fallback_reason: Option<String>,
}

/// Returns `true` for encoder backends that are implemented and active in Retrace V1.
#[inline]
pub const fn is_v1_implemented_backend(kind: EncoderBackendKind) -> bool {
    matches!(
        kind,
        EncoderBackendKind::NvencNative | EncoderBackendKind::MediaFoundationHmft
    )
}

/// Selects the best V1 hardware encoder backend for `codec` given discovered `caps`.
///
/// Selection rules:
/// - If `requested` is `Some(kind)`:
///   - When `kind` is implemented in V1 (`NvencNative` or `MediaFoundationHmft`) and `caps`
///     contains an entry for `(kind, codec)`, returns `Some(kind)`.
///   - Otherwise (for example, `AmfNative` / `OneVplNative` V1.1 stubs or `NvencNative` on a
///     non-NVIDIA system), falls back to `Some(EncoderBackendKind::MediaFoundationHmft)` if
///     available in `caps` for `codec`, or `None` if no hardware backend supports `codec`.
/// - If `requested` is `None`:
///   - Prefers `EncoderBackendKind::NvencNative` when present in `caps` for `codec`.
///   - Otherwise selects `EncoderBackendKind::MediaFoundationHmft` when present for `codec`.
///   - Returns `None` if no V1 backend in `caps` supports `codec`.
pub fn select_best_backend(
    requested: Option<EncoderBackendKind>,
    caps: &[EncoderCapability],
    codec: VideoCodec,
) -> Option<EncoderBackendKind> {
    let has_cap = |kind: EncoderBackendKind| {
        caps.iter()
            .any(|cap| cap.backend == kind && cap.codec == codec)
    };

    match requested {
        Some(kind) => {
            if is_v1_implemented_backend(kind) && has_cap(kind) {
                Some(kind)
            } else if has_cap(EncoderBackendKind::MediaFoundationHmft) {
                Some(EncoderBackendKind::MediaFoundationHmft)
            } else {
                None
            }
        }
        None => {
            if has_cap(EncoderBackendKind::NvencNative) {
                Some(EncoderBackendKind::NvencNative)
            } else if has_cap(EncoderBackendKind::MediaFoundationHmft) {
                Some(EncoderBackendKind::MediaFoundationHmft)
            } else {
                None
            }
        }
    }
}

/// Variant of [`select_best_backend`] that prioritizes capabilities belonging to
/// `preferred_adapter_luid` when specified, falling back to the full `caps` slice if the
/// preferred adapter is absent or lacks `codec`.
pub fn select_best_backend_for_adapter(
    requested: Option<EncoderBackendKind>,
    caps: &[EncoderCapability],
    codec: VideoCodec,
    preferred_adapter_luid: Option<u64>,
) -> Option<EncoderBackendKind> {
    if let Some(luid) = preferred_adapter_luid {
        let filtered: Vec<EncoderCapability> = caps
            .iter()
            .filter(|c| c.adapter_luid == luid)
            .cloned()
            .collect();
        if let Some(selected) = select_best_backend(requested, &filtered, codec) {
            return Some(selected);
        }
    }
    select_best_backend(requested, caps, codec)
}

/// Abstraction over hardware or mock encoder constructors consumed by [`EncoderFactory`].
pub trait EncoderProvider {
    /// Returns discovered hardware encoder capabilities available to this provider.
    ///
    /// An empty slice indicates capability metadata was not pre-probed; in that case,
    /// [`EncoderFactory`] attempts the configured backend (or `NvencNative` in auto mode)
    /// directly and falls back to `MediaFoundationHmft` on failure.
    fn capabilities(&self) -> &[EncoderCapability] {
        &[]
    }

    /// Attempts to construct a [`VideoEncoder`] for `backend` using `cfg` and `params`.
    fn create_encoder(
        &mut self,
        backend: EncoderBackendKind,
        cfg: &EncoderConfig,
        params: &EncoderInitParams,
    ) -> Result<Box<dyn VideoEncoder>, RetraceError>;
}

/// Constructs a hardware [`VideoEncoder`] with automatic fallback to Media Foundation HMFT.
#[derive(Debug, Clone, Copy)]
pub struct EncoderFactory;

impl EncoderFactory {
    /// Builds an encoder with automatic fallback using default stream geometry
    /// (`1920x1080` @ `60 FPS`).
    ///
    /// For production capture pipelines with dynamic monitor resolution or refresh rate,
    /// prefer [`Self::build_with_fallback_and_params`].
    pub fn build_with_fallback<P: EncoderProvider>(
        providers: &mut P,
        cfg: &EncoderConfig,
    ) -> Result<(Box<dyn VideoEncoder>, EncoderSelectionReport), RetraceError> {
        Self::build_with_fallback_and_params(providers, cfg, &EncoderInitParams::default())
    }

    /// Builds an encoder for `cfg` and `params`, automatically falling back to
    /// [`EncoderBackendKind::MediaFoundationHmft`] if native backend initialization fails.
    ///
    /// [`RetraceError::DeviceLost`] is propagated immediately without attempting fallback so
    /// the capture/encode supervisor can recreate the underlying Direct3D 11 device.
    pub fn build_with_fallback_and_params<P: EncoderProvider>(
        providers: &mut P,
        cfg: &EncoderConfig,
        params: &EncoderInitParams,
    ) -> Result<(Box<dyn VideoEncoder>, EncoderSelectionReport), RetraceError> {
        params.validate()?;

        let preferred_luid = params.adapter_luid.or(cfg.preferred_adapter_luid);
        let caps = providers.capabilities().to_vec();

        if let Some(requested) = cfg.backend {
            return Self::build_explicit_backend(
                providers,
                cfg,
                params,
                &caps,
                preferred_luid,
                requested,
            );
        }

        // Auto-selection mode (`cfg.backend == None`).
        let primary = if caps.is_empty() {
            EncoderBackendKind::NvencNative
        } else {
            select_best_backend_for_adapter(None, &caps, cfg.codec, preferred_luid).ok_or_else(
                || {
                    RetraceError::Unsupported(format!(
                        "no available V1 hardware encoder supports {}",
                        cfg.codec
                    ))
                },
            )?
        };

        Self::try_primary_then_hmft(providers, cfg, params, None, primary)
    }

    fn build_explicit_backend<P: EncoderProvider>(
        providers: &mut P,
        cfg: &EncoderConfig,
        params: &EncoderInitParams,
        caps: &[EncoderCapability],
        preferred_luid: Option<u64>,
        requested: EncoderBackendKind,
    ) -> Result<(Box<dyn VideoEncoder>, EncoderSelectionReport), RetraceError> {
        // When capabilities are known and an implemented V1 backend was requested:
        // - If MediaFoundationHmft itself is unsupported for this codec, report Unsupported.
        // - If NvencNative is absent from capabilities, skip probing DLL init and fall back
        //   directly to HMFT with an informative fallback_reason.
        if !caps.is_empty() && is_v1_implemented_backend(requested) {
            let has_requested = caps_support_backend(caps, requested, cfg.codec, preferred_luid);
            if !has_requested {
                if requested == EncoderBackendKind::MediaFoundationHmft {
                    return Err(RetraceError::Unsupported(format!(
                        "{requested} does not support {} on discovered GPU adapters",
                        cfg.codec
                    )));
                }
                if caps_support_backend(
                    caps,
                    EncoderBackendKind::MediaFoundationHmft,
                    cfg.codec,
                    preferred_luid,
                ) {
                    let reason = format!(
                        "{requested} is not supported for {} on available hardware; falling back to {}",
                        cfg.codec,
                        EncoderBackendKind::MediaFoundationHmft
                    );
                    tracing::warn!(%requested, codec = %cfg.codec, %reason, "encoder capability fallback");
                    let enc = providers.create_encoder(
                        EncoderBackendKind::MediaFoundationHmft,
                        cfg,
                        params,
                    )?;
                    return Ok((
                        enc,
                        EncoderSelectionReport {
                            requested_backend: Some(requested),
                            active_backend: EncoderBackendKind::MediaFoundationHmft,
                            fallback_reason: Some(reason),
                        },
                    ));
                }
                return Err(RetraceError::Unsupported(format!(
                    "neither {requested} nor {} supports {} on discovered GPU adapters",
                    EncoderBackendKind::MediaFoundationHmft,
                    cfg.codec
                )));
            }
        }

        Self::try_primary_then_hmft(providers, cfg, params, Some(requested), requested)
    }

    fn try_primary_then_hmft<P: EncoderProvider>(
        providers: &mut P,
        cfg: &EncoderConfig,
        params: &EncoderInitParams,
        requested_backend: Option<EncoderBackendKind>,
        primary: EncoderBackendKind,
    ) -> Result<(Box<dyn VideoEncoder>, EncoderSelectionReport), RetraceError> {
        match providers.create_encoder(primary, cfg, params) {
            Ok(encoder) => Ok((
                encoder,
                EncoderSelectionReport {
                    requested_backend,
                    active_backend: primary,
                    fallback_reason: None,
                },
            )),
            Err(RetraceError::DeviceLost) => Err(RetraceError::DeviceLost),
            Err(primary_err) if primary == EncoderBackendKind::MediaFoundationHmft => {
                Err(primary_err)
            }
            Err(primary_err) => {
                let reason = format!("{primary} initialization failed: {primary_err}");
                tracing::warn!(
                    %primary,
                    fallback = %EncoderBackendKind::MediaFoundationHmft,
                    codec = %cfg.codec,
                    %reason,
                    "primary hardware encoder failed; falling back to Media Foundation HMFT"
                );
                match providers.create_encoder(EncoderBackendKind::MediaFoundationHmft, cfg, params)
                {
                    Ok(encoder) => Ok((
                        encoder,
                        EncoderSelectionReport {
                            requested_backend,
                            active_backend: EncoderBackendKind::MediaFoundationHmft,
                            fallback_reason: Some(reason),
                        },
                    )),
                    Err(RetraceError::DeviceLost) => Err(RetraceError::DeviceLost),
                    Err(hmft_err) => Err(RetraceError::Encoder(format!(
                        "{primary} failed ({primary_err}); {} fallback also failed ({hmft_err})",
                        EncoderBackendKind::MediaFoundationHmft
                    ))),
                }
            }
        }
    }
}

fn caps_support_backend(
    caps: &[EncoderCapability],
    backend: EncoderBackendKind,
    codec: VideoCodec,
    preferred_luid: Option<u64>,
) -> bool {
    if let Some(luid) = preferred_luid
        && caps
            .iter()
            .any(|c| c.adapter_luid == luid && c.backend == backend && c.codec == codec)
    {
        return true;
    }
    caps.iter()
        .any(|c| c.backend == backend && c.codec == codec)
}

/// Filters probed [`EncoderCapability`] entries strictly to those belonging to
/// `adapter_luid`, preventing multi-GPU / Optimus hybrid setups (e.g., Intel iGPU +
/// NVIDIA dGPU) from attempting a backend exposed only on another adapter.
pub fn filter_capabilities_for_adapter(
    caps: &[EncoderCapability],
    adapter_luid: u64,
) -> Vec<EncoderCapability> {
    caps.iter()
        .filter(|cap| cap.adapter_luid == adapter_luid)
        .cloned()
        .collect()
}

#[cfg(windows)]
mod win_provider {
    use retrace_config::EncoderConfig;
    use retrace_core::{EncoderBackendKind, EncoderCapability, RetraceError, VideoEncoder};
    use windows::Win32::Graphics::Direct3D11::ID3D11Device;

    use crate::amf::AmfStubEncoder;
    use crate::factory::{EncoderInitParams, EncoderProvider, filter_capabilities_for_adapter};
    use crate::hmft::MfHmftEncoder;
    use crate::nvenc::NvencNativeEncoder;
    use crate::onevpl::OneVplStubEncoder;
    use crate::probe::{probe_gpu_encoders, query_d3d11_device_luid};

    /// Concrete Windows [`EncoderProvider`] binding [`super::EncoderFactory`] to real hardware
    /// NVENC, Media Foundation HMFT, and V1.1 AMF/oneVPL stubs on an `ID3D11Device`.
    pub struct WindowsEncoderProvider {
        device: ID3D11Device,
        capabilities: Vec<EncoderCapability>,
    }

    impl WindowsEncoderProvider {
        /// Creates a provider bound to `device` with previously probed `capabilities`.
        pub fn new(device: ID3D11Device, capabilities: Vec<EncoderCapability>) -> Self {
            Self {
                device,
                capabilities,
            }
        }

        /// Probes hardware encoder capabilities on the system and scopes them strictly to the
        /// DXGI adapter LUID backing `device` so hybrid-GPU / Optimus iGPU devices never
        /// trigger spurious `NvencNative` attempts.
        pub fn with_probed_capabilities(device: ID3D11Device) -> Result<Self, RetraceError> {
            let all_caps = probe_gpu_encoders()?;
            let capabilities = match query_d3d11_device_luid(&device) {
                Some(luid) => filter_capabilities_for_adapter(&all_caps, luid),
                None => all_caps,
            };
            Ok(Self {
                device,
                capabilities,
            })
        }
    }

    impl EncoderProvider for WindowsEncoderProvider {
        fn capabilities(&self) -> &[EncoderCapability] {
            &self.capabilities
        }

        fn create_encoder(
            &mut self,
            backend: EncoderBackendKind,
            cfg: &EncoderConfig,
            params: &EncoderInitParams,
        ) -> Result<Box<dyn VideoEncoder>, RetraceError> {
            match backend {
                EncoderBackendKind::NvencNative => {
                    let enc = NvencNativeEncoder::new(self.device.clone(), cfg, params)?;
                    Ok(Box::new(enc))
                }
                EncoderBackendKind::MediaFoundationHmft => {
                    let enc = MfHmftEncoder::new(self.device.clone(), cfg, params)?;
                    Ok(Box::new(enc))
                }
                EncoderBackendKind::AmfNative => {
                    let enc = AmfStubEncoder::try_init_with_config(cfg, params)?;
                    Ok(Box::new(enc))
                }
                EncoderBackendKind::OneVplNative => {
                    let enc = OneVplStubEncoder::try_init_with_config(cfg, params)?;
                    Ok(Box::new(enc))
                }
            }
        }
    }
}

#[cfg(windows)]
pub use win_provider::WindowsEncoderProvider;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encoder_init_params_rejects_odd_or_zero_geometry_and_fps() {
        assert!(EncoderInitParams::default().validate().is_ok());

        let odd_width = EncoderInitParams {
            width: 1921,
            ..EncoderInitParams::default()
        };
        assert!(matches!(
            odd_width.validate(),
            Err(RetraceError::InvalidArgument(_))
        ));

        let zero_fps = EncoderInitParams {
            fps_num: 0,
            ..EncoderInitParams::default()
        };
        assert!(matches!(
            zero_fps.validate(),
            Err(RetraceError::InvalidArgument(_))
        ));
    }

    #[test]
    fn select_best_backend_for_adapter_prefers_matching_luid() {
        let caps = vec![
            EncoderCapability {
                adapter_luid: 1,
                backend: EncoderBackendKind::MediaFoundationHmft,
                codec: VideoCodec::Hevc,
                max_width: 4096,
                max_height: 2160,
                supports_b_frames: true,
                supports_lookahead: false,
            },
            EncoderCapability {
                adapter_luid: 2,
                backend: EncoderBackendKind::NvencNative,
                codec: VideoCodec::Hevc,
                max_width: 8192,
                max_height: 8192,
                supports_b_frames: true,
                supports_lookahead: true,
            },
        ];
        // Explicitly preferring adapter 1 (iGPU) routes to HMFT rather than dGPU NVENC.
        assert_eq!(
            select_best_backend_for_adapter(None, &caps, VideoCodec::Hevc, Some(1)),
            Some(EncoderBackendKind::MediaFoundationHmft)
        );
        // Preferring adapter 2 (NVIDIA dGPU) selects NVENC.
        assert_eq!(
            select_best_backend_for_adapter(None, &caps, VideoCodec::Hevc, Some(2)),
            Some(EncoderBackendKind::NvencNative)
        );

        // Filtering strictly to adapter 1 (Intel iGPU) strips dGPU NVENC so an iGPU device
        // never triggers a spurious NvencNative attempt or fallback.
        let igpu_caps = filter_capabilities_for_adapter(&caps, 1);
        assert_eq!(igpu_caps.len(), 1);
        assert_eq!(
            igpu_caps[0].backend,
            EncoderBackendKind::MediaFoundationHmft
        );
        assert_eq!(
            select_best_backend(None, &igpu_caps, VideoCodec::Hevc),
            Some(EncoderBackendKind::MediaFoundationHmft)
        );
    }
}
