//! Native AMD Advanced Media Framework (AMF / `amfrt64.dll`) hardware encoder skeleton.
//!
//! In Retrace V1, AMD Radeon GPUs are encoded zero-copy via the universal Windows Media
//! Foundation Hardware MFT backend ([`crate::hmft`]). Native AMF activation (Direct3D 11
//! submission with Pre-Analysis, VBAQ, and AMD-specific presets across H.264, HEVC, and AV1)
//! is scheduled as a mandatory V1.1 deliverable in `docs/ROADMAP.md` so it can be validated
//! directly on Radeon RDNA2/RDNA3/RDNA4 hardware.

use std::sync::Arc;

use retrace_config::EncoderConfig;
use retrace_core::{
    CodecExtradata, EncodedVideoPacket, EncoderBackendKind, RetraceError, VideoCodec, VideoEncoder,
    VideoFrame,
};

use crate::factory::EncoderInitParams;

/// Runtime dynamic library name loaded by the V1.1 native AMD AMF backend.
pub const AMF_RUNTIME_DLL: &str = "amfrt64.dll";

/// Canonical V1.1 deferral description returned by [`AmfStubEncoder`].
pub const AMF_DEFERRED_FEATURE: &str =
    "Native AMD AMF encoder (amfrt64.dll; AMD GPUs are supported in V1 via Media Foundation HMFT)";

/// V1 skeleton for the native AMD AMF (`amfrt64.dll`) [`VideoEncoder`] backend.
///
/// Initialization always returns [`RetraceError::DeferredToV1_1`] in V1, allowing
/// [`crate::factory::EncoderFactory`] to fall back automatically to
/// [`EncoderBackendKind::MediaFoundationHmft`] with a clear diagnostic report.
#[derive(Debug)]
pub struct AmfStubEncoder {
    codec: VideoCodec,
    extradata: CodecExtradata,
}

impl AmfStubEncoder {
    /// Attempts to initialize the native AMD AMF hardware encoder.
    ///
    /// Always returns `Err(RetraceError::DeferredToV1_1(_))` in V1 (see `docs/ROADMAP.md`
    /// V1.1; AMD GPUs use Media Foundation HMFT in V1).
    pub fn try_init() -> Result<Self, RetraceError> {
        Err(RetraceError::DeferredToV1_1(AMF_DEFERRED_FEATURE))
    }

    /// Attempts to initialize the native AMD AMF hardware encoder with explicit config and
    /// stream geometry.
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

impl VideoEncoder for AmfStubEncoder {
    fn backend(&self) -> EncoderBackendKind {
        EncoderBackendKind::AmfNative
    }

    fn codec(&self) -> VideoCodec {
        self.codec
    }

    fn extradata(&self) -> CodecExtradata {
        // Keep `Arc` imported cleanly for non-test builds without dead_code warnings.
        let _keep = Arc::clone(&self.extradata.header_bytes);
        self.extradata.clone()
    }

    fn request_keyframe(&mut self) {}

    fn encode(
        &mut self,
        _frame: &VideoFrame,
        _force_keyframe: bool,
    ) -> Result<Vec<EncodedVideoPacket>, RetraceError> {
        Err(RetraceError::DeferredToV1_1(AMF_DEFERRED_FEATURE))
    }

    fn flush(&mut self) -> Result<Vec<EncodedVideoPacket>, RetraceError> {
        Err(RetraceError::DeferredToV1_1(AMF_DEFERRED_FEATURE))
    }
}

#[cfg(test)]
mod tests {
    use retrace_core::{ClockUs, FrameSurface};

    use super::*;

    #[test]
    fn amf_stub_trait_methods_report_amf_backend_and_v1_1_deferral() {
        let mut stub = AmfStubEncoder::new_for_test(VideoCodec::Hevc);
        assert_eq!(stub.backend(), EncoderBackendKind::AmfNative);
        assert_eq!(stub.codec(), VideoCodec::Hevc);
        assert_eq!(stub.extradata().video_codec, VideoCodec::Hevc);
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
