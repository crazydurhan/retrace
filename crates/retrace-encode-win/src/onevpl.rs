//! Native Intel oneVPL / Quick Sync Video (`libvpl`) hardware encoder skeleton.
//!
//! In Retrace V1, Intel Arc dGPUs and Intel Core / Core Ultra iGPUs are encoded zero-copy
//! via the universal Windows Media Foundation Hardware MFT backend ([`crate::hmft`]). Native
//! oneVPL activation (Direct3D 11 submission with TU1–TU7 target usage, ICQ/LA_ICQ rate
//! control, VDENC low-power mode, and lookahead across H.264, HEVC, and AV1) is scheduled as
//! a mandatory V1.1 deliverable in `docs/ROADMAP.md` so it can be validated directly on Intel
//! Arc / Core Ultra hardware.

use std::sync::Arc;

use retrace_config::EncoderConfig;
use retrace_core::{
    CodecExtradata, EncodedVideoPacket, EncoderBackendKind, RetraceError, VideoCodec, VideoEncoder,
    VideoFrame,
};

use crate::factory::EncoderInitParams;

/// Runtime dynamic dispatcher library name loaded by the V1.1 native Intel oneVPL backend.
pub const ONEVPL_RUNTIME_DLL: &str = "libvpl.dll";

/// Canonical V1.1 deferral description returned by [`OneVplStubEncoder`].
pub const ONEVPL_DEFERRED_FEATURE: &str = "Native Intel oneVPL / QSV encoder (libvpl; Intel GPUs are supported in V1 via Media Foundation HMFT)";

/// V1 skeleton for the native Intel oneVPL / Quick Sync (`libvpl`) [`VideoEncoder`] backend.
///
/// Initialization always returns [`RetraceError::DeferredToV1_1`] in V1, allowing
/// [`crate::factory::EncoderFactory`] to fall back automatically to
/// [`EncoderBackendKind::MediaFoundationHmft`] with a clear diagnostic report.
#[derive(Debug)]
pub struct OneVplStubEncoder {
    codec: VideoCodec,
    extradata: CodecExtradata,
}

impl OneVplStubEncoder {
    /// Attempts to initialize the native Intel oneVPL / QSV hardware encoder.
    ///
    /// Always returns `Err(RetraceError::DeferredToV1_1(_))` in V1 (see `docs/ROADMAP.md`
    /// V1.1; Intel GPUs use Media Foundation HMFT in V1).
    pub fn try_init() -> Result<Self, RetraceError> {
        Err(RetraceError::DeferredToV1_1(ONEVPL_DEFERRED_FEATURE))
    }

    /// Attempts to initialize the native Intel oneVPL / QSV hardware encoder with explicit
    /// config and stream geometry.
    ///
    /// Always returns `Err(RetraceError::DeferredToV1_1(_))` in V1 (see `docs/ROADMAP.md`).
    pub fn try_init_with_config(
        _cfg: &EncoderConfig,
        _params: &EncoderInitParams,
    ) -> Result<Self, RetraceError> {
        Self::try_init()
    }

    /// Internal constructor used only for trait-level tests verifying [`VideoEncoder`]
    /// behavior if a stub instance is exercised directly.
    #[cfg(test)]
    pub(crate) fn new_for_test(codec: VideoCodec) -> Self {
        Self {
            codec,
            extradata: CodecExtradata::new(codec, 1920, 1080, 60, 1, Arc::<[u8]>::from(&[][..])),
        }
    }
}

impl VideoEncoder for OneVplStubEncoder {
    fn backend(&self) -> EncoderBackendKind {
        EncoderBackendKind::OneVplNative
    }

    fn codec(&self) -> VideoCodec {
        self.codec
    }

    fn extradata(&self) -> CodecExtradata {
        let _keep = Arc::clone(&self.extradata.header_bytes);
        self.extradata.clone()
    }

    fn request_keyframe(&mut self) {}

    fn encode(
        &mut self,
        _frame: &VideoFrame,
        _force_keyframe: bool,
    ) -> Result<Vec<EncodedVideoPacket>, RetraceError> {
        Err(RetraceError::DeferredToV1_1(ONEVPL_DEFERRED_FEATURE))
    }

    fn flush(&mut self) -> Result<Vec<EncodedVideoPacket>, RetraceError> {
        Err(RetraceError::DeferredToV1_1(ONEVPL_DEFERRED_FEATURE))
    }
}

#[cfg(test)]
mod tests {
    use retrace_core::{ClockUs, FrameSurface};

    use super::*;

    #[test]
    fn onevpl_stub_trait_methods_report_onevpl_backend_and_v1_1_deferral() {
        let mut stub = OneVplStubEncoder::new_for_test(VideoCodec::Av1);
        assert_eq!(stub.backend(), EncoderBackendKind::OneVplNative);
        assert_eq!(stub.codec(), VideoCodec::Av1);
        assert_eq!(stub.extradata().video_codec, VideoCodec::Av1);
        stub.request_keyframe();
        let frame = VideoFrame {
            surface: FrameSurface::Synthetic,
            width: 1920,
            height: 1080,
            pts_us: ClockUs::ZERO,
            duration_us: 16_666,
            is_hdr_tonemapped: false,
        };
        assert!(matches!(
            stub.encode(&frame, false),
            Err(RetraceError::DeferredToV1_1(_))
        ));
        assert!(matches!(stub.flush(), Err(RetraceError::DeferredToV1_1(_))));
    }
}
