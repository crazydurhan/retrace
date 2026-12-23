use retrace_core::{
    AudioTrackMetadata, ClockUs, CodecExtradata, EncodedAudioPacket, EncodedVideoPacket,
};
use serde::{Deserialize, Serialize};

/// Immutable, `Arc`-backed point-in-time replay snapshot ready for asynchronous muxing.
///
/// Created in `O(N_packets)` with zero payload byte copying via [`std::sync::Arc::clone`] so
/// saving a clip never stalls video or audio capture threads.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReplaySnapshot {
    /// Presentation timestamp (`pts_us`) of the leading IDR keyframe (`video_packets[0]`).
    pub anchor_pts_us: ClockUs,
    /// Video stream parameters and out-of-band codec headers (SPS/PPS/VPS or AV1 sequence header).
    pub video_extradata: CodecExtradata,
    /// Metadata describing each configured audio track in this replay session.
    pub audio_tracks: Vec<AudioTrackMetadata>,
    /// Compressed video packets starting with an IDR keyframe in decode/push order.
    pub video_packets: Vec<EncodedVideoPacket>,
    /// Compressed audio packets across all tracks with `pts_us >= anchor_pts_us`,
    /// ordered deterministically by `(pts_us, track_index)`.
    pub audio_packets: Vec<EncodedAudioPacket>,
}

impl ReplaySnapshot {
    /// Returns the presentation end timestamp (`max(pts_us + duration_us)`) across all video
    /// packets in this snapshot, or [`Self::anchor_pts_us`] if `video_packets` is empty.
    pub fn end_pts_us(&self) -> ClockUs {
        self.video_packets
            .iter()
            .map(|pkt| {
                pkt.pts_us
                    .saturating_add(ClockUs(i64::from(pkt.duration_us)))
            })
            .max()
            .unwrap_or(self.anchor_pts_us)
    }

    /// Returns the total video presentation duration covered by this snapshot, in microseconds.
    pub fn duration_us(&self) -> u64 {
        if self.video_packets.is_empty() {
            return 0;
        }
        let span = i128::from(self.end_pts_us().0) - i128::from(self.anchor_pts_us.0);
        span.clamp(0, i128::from(u64::MAX)) as u64
    }

    /// Returns the combined compressed payload size (in bytes) of all video and audio packets.
    pub fn total_payload_bytes(&self) -> usize {
        let video_bytes: usize = self
            .video_packets
            .iter()
            .map(EncodedVideoPacket::byte_len)
            .sum();
        let audio_bytes: usize = self
            .audio_packets
            .iter()
            .map(EncodedAudioPacket::byte_len)
            .sum();
        video_bytes.saturating_add(audio_bytes)
    }

    /// Returns an iterator over all audio packets belonging to `track_index`.
    pub fn audio_packets_for_track(
        &self,
        track_index: u8,
    ) -> impl Iterator<Item = &EncodedAudioPacket> {
        self.audio_packets
            .iter()
            .filter(move |pkt| pkt.track_index == track_index)
    }
}
