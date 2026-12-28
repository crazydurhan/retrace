use std::collections::{BTreeMap, VecDeque};

use retrace_core::{
    AudioTrackMetadata, ClockUs, CodecExtradata, EncodedAudioPacket, EncodedVideoPacket,
    RetraceError,
};
use serde::{Deserialize, Serialize};

use crate::snapshot::ReplaySnapshot;

/// Point-in-time resource and duration statistics for a [`ReplayRingBuffer`].
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct BufferStats {
    /// Total presentation duration currently retained in the video buffer, in microseconds.
    pub buffered_duration_us: u64,
    /// Total compressed payload bytes currently retained across video and audio packets.
    pub memory_bytes: usize,
    /// Number of compressed video packets currently buffered.
    pub video_packets: usize,
    /// Number of compressed audio packets currently buffered across all tracks.
    pub audio_packets: usize,
    /// Number of complete or in-progress GOPs (IDR keyframes) currently buffered.
    pub gop_count: usize,
    /// Whether the RAM ceiling, not the target duration, currently decides how much is retained.
    pub memory_limited: bool,
}

/// A longer pause in the video is cut out, because the picture would stand still for all of it.
/// Encoders hold frames back too, but never for this long.
const MAX_STILL_US: ClockUs = ClockUs(5 * ClockUs::MICROS_PER_SEC);

/// A pause that was cut out, on the clock of arriving packets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Pause {
    length_us: ClockUs,
    resumed_at_us: ClockUs,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct GopMeta {
    /// Logical monotonic packet sequence number of this GOP's leading IDR keyframe.
    /// Its current index in `video_packets` is `(start_seq - evicted_video_count) as usize`.
    start_seq: u64,
    /// Presentation timestamp (`pts_us`) of this GOP's leading IDR keyframe.
    keyframe_pts_us: ClockUs,
    /// Maximum presentation timestamp (`pts_us`) observed among packets in this GOP.
    max_pts_us: ClockUs,
    /// Maximum presentation end timestamp (`pts_us + duration_us`) observed in this GOP.
    max_end_pts_us: ClockUs,
}

/// GOP-aligned, dual-limit (duration + RAM ceiling) in-memory ring buffer for compressed
/// video and multi-track audio packets.
///
/// # Invariants
/// - Whenever video packets are buffered, the head video packet is **always** an IDR keyframe
///   (`is_keyframe == true`). Leading non-keyframe packets arriving before the first IDR are
///   dropped so snapshots can never start on an undecodable orphan frame.
/// - Eviction triggered by either `max_duration_secs` or `max_memory_bytes` always removes
///   whole GOPs up to the next IDR keyframe, while always retaining at least the newest GOP.
/// - Audio packets strictly older than the oldest retained video keyframe PTS are trimmed
///   immediately upon GOP eviction so total RAM usage drops promptly.
/// - A pause in the video (lock screen, sleep, a lost display) never stays in the replay: one as
///   long as the replay drops what came before it, and a shorter one is cut out by moving later
///   packets back. Meanwhile only the newest few seconds of sound are retained.
/// - [`Self::snapshot`] clones only `Arc` handles (zero payload copy) and never mutates the
///   ring buffer, allowing rapid back-to-back concurrent saves without blocking capture.
#[derive(Debug)]
pub struct ReplayRingBuffer {
    max_duration_secs: u32,
    max_memory_bytes: usize,
    video_extradata: CodecExtradata,
    audio_tracks: Vec<AudioTrackMetadata>,
    video_packets: VecDeque<EncodedVideoPacket>,
    gops: VecDeque<GopMeta>,
    evicted_video_count: u64,
    latest_video_pts_us: ClockUs,
    latest_video_end_pts_us: ClockUs,
    audio_queues: BTreeMap<u8, VecDeque<EncodedAudioPacket>>,
    audio_packet_count: usize,
    audio_memory_bytes: usize,
    memory_bytes: usize,
    memory_limited: bool,
    /// Total length of the pauses cut out so far. Arriving timestamps move back by this much.
    cut_us: ClockUs,
    latest_pause: Option<Pause>,
}

impl ReplayRingBuffer {
    /// Creates an empty GOP-aligned replay ring buffer bounded by `max_duration_secs` and
    /// `max_memory_bytes`.
    pub fn new(
        max_duration_secs: u32,
        max_memory_bytes: usize,
        video_extradata: CodecExtradata,
        audio_tracks: Vec<AudioTrackMetadata>,
    ) -> Self {
        Self {
            max_duration_secs,
            max_memory_bytes,
            video_extradata,
            audio_tracks,
            video_packets: VecDeque::new(),
            gops: VecDeque::new(),
            evicted_video_count: 0,
            latest_video_pts_us: ClockUs::ZERO,
            latest_video_end_pts_us: ClockUs::ZERO,
            audio_queues: BTreeMap::new(),
            audio_packet_count: 0,
            audio_memory_bytes: 0,
            memory_bytes: 0,
            memory_limited: false,
            cut_us: ClockUs::ZERO,
            latest_pause: None,
        }
    }

    /// Pushes a compressed video packet in stream decode order.
    ///
    /// Leading non-keyframe packets arriving before the first IDR keyframe are discarded.
    /// Once buffered, whole oldest GOPs (and their associated audio packets) are evicted
    /// whenever retaining them exceeds `max_duration_secs` past the next keyframe boundary
    /// or causes total payload bytes to exceed `max_memory_bytes`, while always keeping at
    /// least the newest GOP.
    pub fn push_video(&mut self, mut pkt: EncodedVideoPacket) {
        if self.gops.is_empty() && !pkt.is_keyframe {
            tracing::trace!(
                pts_us = pkt.pts_us.0,
                bytes = pkt.byte_len(),
                "dropping leading non-keyframe packet before first IDR"
            );
            return;
        }

        self.remove_pause_before(&pkt);
        pkt.pts_us = self.replay_time(pkt.pts_us);
        pkt.dts_us = self.replay_time(pkt.dts_us);

        let was_empty = self.gops.is_empty();
        let pkt_seq = self.evicted_video_count + self.video_packets.len() as u64;
        let pkt_bytes = pkt.byte_len();
        let pkt_pts = pkt.pts_us;
        let pkt_end_pts = pkt_pts.saturating_add(ClockUs(i64::from(pkt.duration_us)));

        if pkt.is_keyframe {
            self.gops.push_back(GopMeta {
                start_seq: pkt_seq,
                keyframe_pts_us: pkt_pts,
                max_pts_us: pkt_pts,
                max_end_pts_us: pkt_end_pts,
            });
        } else {
            let last_gop = self
                .gops
                .back_mut()
                .expect("non-keyframe packet cannot enter an empty video buffer");
            last_gop.max_pts_us = last_gop.max_pts_us.max(pkt_pts);
            last_gop.max_end_pts_us = last_gop.max_end_pts_us.max(pkt_end_pts);
        }

        if was_empty {
            self.latest_video_pts_us = pkt_pts;
            self.latest_video_end_pts_us = pkt_end_pts;
        } else {
            self.latest_video_pts_us = self.latest_video_pts_us.max(pkt_pts);
            self.latest_video_end_pts_us = self.latest_video_end_pts_us.max(pkt_end_pts);
        }

        self.video_packets.push_back(pkt);
        self.memory_bytes = self.memory_bytes.saturating_add(pkt_bytes);

        if was_empty {
            // Trim any pre-keyframe audio packets strictly older than the first IDR keyframe.
            self.trim_audio_before(pkt_pts);
        }

        self.enforce_limits();
    }

    /// Pushes a compressed audio packet for its tagged `track_index`.
    ///
    /// Packets strictly older than the oldest retained video keyframe PTS are discarded
    /// immediately. Before the first video keyframe arrives, pre-keyframe audio is retained
    /// up to `max_duration_secs` and `max_memory_bytes` so audio arriving ahead of encoder
    /// lookahead latency is preserved once the first IDR arrives.
    pub fn push_audio(&mut self, mut pkt: EncodedAudioPacket) {
        if self
            .latest_pause
            .is_some_and(|pause| pkt.pts_us < pause.resumed_at_us)
        {
            return;
        }
        pkt.pts_us = self.replay_time(pkt.pts_us);

        if let Some(oldest_kf_pts) = self.oldest_keyframe_pts_us()
            && pkt.pts_us < oldest_kf_pts
        {
            tracing::trace!(
                track = pkt.track_index,
                pts_us = pkt.pts_us.0,
                oldest_kf_pts_us = oldest_kf_pts.0,
                "dropping audio packet older than oldest retained video keyframe"
            );
            return;
        }

        if !self.gops.is_empty() {
            // Without video nothing is evicted, so the sound of a long pause would pile up.
            let still_needed = pkt.pts_us.saturating_sub(MAX_STILL_US);
            self.remove_audio_between(self.latest_video_end_pts_us, still_needed);
        }

        let pkt_bytes = pkt.byte_len();
        let queue = self.audio_queues.entry(pkt.track_index).or_default();
        if queue.back().is_none_or(|last| last.pts_us <= pkt.pts_us) {
            queue.push_back(pkt);
        } else {
            // Maintain per-track chronological PTS order even under minor delivery jitter.
            let mut idx = queue.len();
            while idx > 0 && queue[idx - 1].pts_us > pkt.pts_us {
                idx -= 1;
            }
            queue.insert(idx, pkt);
        }

        self.audio_packet_count += 1;
        self.audio_memory_bytes = self.audio_memory_bytes.saturating_add(pkt_bytes);
        self.memory_bytes = self.memory_bytes.saturating_add(pkt_bytes);

        self.enforce_limits();
    }

    /// Updates cached video codec parameters and out-of-band header bytes.
    ///
    /// If the codec, dimensions, frame rate, or already-populated codec headers change
    /// mid-session (e.g. display resolution change or encoder fallback), all incompatible
    /// buffered GOPs and audio packets are cleared so a snapshot never mixes two incompatible
    /// video parameter sets. Initial lazy header population (when previous `header_bytes` was
    /// empty and stream parameters match) preserves buffered packets, and so does an encoder
    /// restart that has no headers to report yet.
    pub fn update_extradata(&mut self, video_extradata: CodecExtradata) {
        if self.video_extradata == video_extradata {
            return;
        }

        let same_stream_params = self.video_extradata.video_codec == video_extradata.video_codec
            && self.video_extradata.width == video_extradata.width
            && self.video_extradata.height == video_extradata.height
            && self.video_extradata.fps_num == video_extradata.fps_num
            && self.video_extradata.fps_den == video_extradata.fps_den;
        // A restarted encoder may only learn its headers from its first keyframe. Until then keep
        // the known ones: the caller reports the real headers before pushing that keyframe, and
        // they clear the buffer below if they turn out to be incompatible.
        if same_stream_params && video_extradata.header_bytes.is_empty() {
            return;
        }
        let lazy_header_fill = same_stream_params && self.video_extradata.header_bytes.is_empty();

        if !lazy_header_fill {
            tracing::info!(
                old_codec = %self.video_extradata.video_codec,
                new_codec = %video_extradata.video_codec,
                old_width = self.video_extradata.width,
                old_height = self.video_extradata.height,
                new_width = video_extradata.width,
                new_height = video_extradata.height,
                "video extradata changed; clearing incompatible buffered GOPs"
            );
            self.clear();
        }

        self.video_extradata = video_extradata;
    }

    /// Updates configured audio track metadata, clearing stale buffered audio packets if the
    /// track layout or codec metadata changed while retaining compatible video GOPs.
    pub fn update_audio_tracks(&mut self, audio_tracks: Vec<AudioTrackMetadata>) {
        if self.audio_tracks == audio_tracks {
            return;
        }
        self.memory_bytes = self.memory_bytes.saturating_sub(self.audio_memory_bytes);
        self.audio_queues.clear();
        self.audio_packet_count = 0;
        self.audio_memory_bytes = 0;
        self.audio_tracks = audio_tracks;
    }

    /// Updates the dual duration/RAM limits and immediately enforces GOP-aligned eviction.
    pub fn set_limits(&mut self, max_duration_secs: u32, max_memory_bytes: usize) {
        self.max_duration_secs = max_duration_secs;
        self.max_memory_bytes = max_memory_bytes;
        self.memory_limited = false;
        self.enforce_limits();
    }

    /// Drops all buffered video and audio packets while keeping limits and stream metadata.
    pub fn clear(&mut self) {
        self.video_packets.clear();
        self.gops.clear();
        self.evicted_video_count = 0;
        self.latest_video_pts_us = ClockUs::ZERO;
        self.latest_video_end_pts_us = ClockUs::ZERO;
        self.audio_queues.clear();
        self.audio_packet_count = 0;
        self.audio_memory_bytes = 0;
        self.memory_bytes = 0;
        self.memory_limited = false;
        self.cut_us = ClockUs::ZERO;
        self.latest_pause = None;
    }

    /// Takes an immutable, zero-payload-copy [`ReplaySnapshot`] covering `requested_duration_secs`
    /// back from the newest buffered video packet's presentation timestamp.
    ///
    /// Anchors strictly on the tightest IDR keyframe at or before
    /// `latest_video_pts_us - requested_duration_secs` (falling back to the oldest buffered
    /// keyframe when less than `requested_duration_secs` is currently available). Includes only
    /// audio packets with `pts_us >= anchor_pts_us`, merged deterministically by
    /// `(pts_us, track_index)`, and leaves out sound from long after the video stopped.
    ///
    /// # Errors
    /// Returns [`RetraceError::NoKeyframeAvailable`] when no IDR keyframe has been buffered yet.
    pub fn snapshot(&self, requested_duration_secs: u32) -> Result<ReplaySnapshot, RetraceError> {
        self.snapshot_part(requested_duration_secs, ClockUs(0))
    }

    /// Like [`Self::snapshot`], but ends `skipped_us` before the newest frame and counts the
    /// duration back from there.
    ///
    /// # Errors
    /// Returns [`RetraceError::NoKeyframeAvailable`] when nothing that old is buffered.
    pub fn snapshot_part(
        &self,
        requested_duration_secs: u32,
        skipped_us: ClockUs,
    ) -> Result<ReplaySnapshot, RetraceError> {
        if self.gops.is_empty() {
            return Err(RetraceError::NoKeyframeAvailable);
        }

        let requested_us =
            i64::from(requested_duration_secs).saturating_mul(ClockUs::MICROS_PER_SEC);
        let end_pts = self.latest_video_pts_us.saturating_sub(skipped_us);
        let target_start_pts = end_pts.saturating_sub(ClockUs(requested_us));

        let anchor_gop_idx = self
            .gops
            .iter()
            .rposition(|gop| gop.keyframe_pts_us <= target_start_pts)
            .unwrap_or(0);
        let anchor_gop = self.gops[anchor_gop_idx];
        let anchor_pts_us = anchor_gop.keyframe_pts_us;
        let is_cut = skipped_us > ClockUs(0);
        if is_cut && anchor_pts_us > end_pts {
            return Err(RetraceError::NoKeyframeAvailable);
        }
        let start_video_idx = (anchor_gop.start_seq - self.evicted_video_count) as usize;

        let video_count = self.video_packets.len().saturating_sub(start_video_idx);
        let mut video_packets = Vec::with_capacity(video_count);
        video_packets.extend(
            self.video_packets
                .range(start_video_idx..)
                .take_while(|pkt| !is_cut || pkt.dts_us <= end_pts)
                .cloned(),
        );
        debug_assert!(video_packets.first().is_some_and(|p| p.is_keyframe));

        let audio_end = if is_cut {
            end_pts
        } else {
            self.latest_video_end_pts_us.saturating_add(MAX_STILL_US)
        };
        let audio_ranges: Vec<_> = self
            .audio_queues
            .values()
            .map(|queue| {
                let start = queue.partition_point(|pkt| pkt.pts_us < anchor_pts_us);
                let end = queue.partition_point(|pkt| pkt.pts_us <= audio_end);
                queue.range(start..end.max(start))
            })
            .collect();
        let mut audio_packets = Vec::with_capacity(audio_ranges.iter().map(|r| r.len()).sum());
        for range in audio_ranges {
            audio_packets.extend(range.cloned());
        }
        if self.audio_queues.len() > 1 {
            audio_packets.sort_by_key(|pkt| (pkt.pts_us, pkt.track_index));
        }

        Ok(ReplaySnapshot {
            anchor_pts_us,
            video_extradata: self.video_extradata.clone(),
            audio_tracks: self.audio_tracks.clone(),
            video_packets,
            audio_packets,
        })
    }

    /// Returns current duration, byte usage, packet count, and GOP count telemetry.
    pub fn stats(&self) -> BufferStats {
        let buffered_duration_us = match self.gops.front() {
            Some(oldest) => {
                let span = i128::from(self.latest_video_end_pts_us.0)
                    - i128::from(oldest.keyframe_pts_us.0);
                span.clamp(0, i128::from(u64::MAX)) as u64
            }
            None => 0,
        };

        BufferStats {
            buffered_duration_us,
            memory_bytes: self.memory_bytes,
            video_packets: self.video_packets.len(),
            audio_packets: self.audio_packet_count,
            gop_count: self.gops.len(),
            memory_limited: self.memory_limited,
        }
    }

    /// Returns the configured maximum target duration in seconds.
    #[inline]
    pub const fn max_duration_secs(&self) -> u32 {
        self.max_duration_secs
    }

    /// Returns the configured maximum compressed payload RAM ceiling in bytes.
    #[inline]
    pub const fn max_memory_bytes(&self) -> usize {
        self.max_memory_bytes
    }

    /// Returns the currently cached video codec extradata.
    #[inline]
    pub fn video_extradata(&self) -> &CodecExtradata {
        &self.video_extradata
    }

    /// Returns the currently configured audio track metadata slice.
    #[inline]
    pub fn audio_tracks(&self) -> &[AudioTrackMetadata] {
        &self.audio_tracks
    }

    /// Returns the presentation timestamp of the oldest retained IDR keyframe, if any.
    #[inline]
    pub fn oldest_keyframe_pts_us(&self) -> Option<ClockUs> {
        self.gops.front().map(|gop| gop.keyframe_pts_us)
    }

    #[inline]
    fn max_duration_us(&self) -> i128 {
        i128::from(self.max_duration_secs) * i128::from(ClockUs::MICROS_PER_SEC)
    }

    /// Where `at`, a timestamp of an arriving packet, lies in the replay.
    fn replay_time(&self, at: ClockUs) -> ClockUs {
        let moved = at.saturating_sub(self.cut_us);
        match self.latest_pause {
            // The first packets after a pause can still carry decoding times from before it.
            Some(pause) if at.0 < pause.resumed_at_us.0 - pause.length_us.0 / 2 => {
                moved.saturating_add(pause.length_us)
            }
            _ => moved,
        }
    }

    /// Closes the pause between the newest video and `next`, if there is one.
    fn remove_pause_before(&mut self, next: &EncodedVideoPacket) {
        if self.gops.is_empty() {
            return;
        }
        let next_pts = self.replay_time(next.pts_us);
        let length_us = next_pts.saturating_sub(self.latest_video_end_pts_us);
        if length_us <= MAX_STILL_US {
            return;
        }

        self.remove_audio_between(self.latest_video_end_pts_us, next_pts);
        for queue in self.audio_queues.values_mut() {
            let returned = queue.partition_point(|pkt| pkt.pts_us < next_pts);
            for pkt in queue.range_mut(returned..) {
                pkt.pts_us = pkt.pts_us.saturating_sub(length_us);
            }
        }
        self.cut_us = self.cut_us.saturating_add(length_us);
        self.latest_pause = Some(Pause {
            length_us,
            resumed_at_us: next.pts_us,
        });

        let starts_over = next.is_keyframe && i128::from(length_us.0) >= self.max_duration_us();
        if starts_over {
            self.evicted_video_count += self.video_packets.len() as u64;
            self.video_packets.clear();
            self.gops.clear();
            self.memory_bytes = self.audio_memory_bytes;
        }
        tracing::info!(
            pause_secs = length_us.0 / ClockUs::MICROS_PER_SEC,
            starts_over,
            "pause left out of the replay"
        );
    }

    /// Drops the sound that starts at `from` or later but before `to`.
    fn remove_audio_between(&mut self, from: ClockUs, to: ClockUs) {
        if to <= from {
            return;
        }
        for queue in self.audio_queues.values_mut() {
            let start = queue.partition_point(|pkt| pkt.pts_us < from);
            let end = queue.partition_point(|pkt| pkt.pts_us < to);
            for pkt in queue.drain(start..end) {
                let bytes = pkt.byte_len();
                self.audio_memory_bytes = self.audio_memory_bytes.saturating_sub(bytes);
                self.memory_bytes = self.memory_bytes.saturating_sub(bytes);
                self.audio_packet_count -= 1;
            }
        }
        self.audio_queues.retain(|_, queue| !queue.is_empty());
    }

    fn enforce_limits(&mut self) {
        let max_dur_us = self.max_duration_us();

        if self.gops.is_empty() {
            // Bound pre-keyframe audio so memory never grows unchecked before the first IDR.
            for queue in self.audio_queues.values_mut() {
                while queue.len() > 1 {
                    let oldest = queue.front().expect("queue len > 1").pts_us;
                    let newest = queue.back().expect("queue len > 1").pts_us;
                    if i128::from(newest.0) - i128::from(oldest.0) > max_dur_us {
                        if let Some(popped) = queue.pop_front() {
                            let bytes = popped.byte_len();
                            self.audio_memory_bytes = self.audio_memory_bytes.saturating_sub(bytes);
                            self.memory_bytes = self.memory_bytes.saturating_sub(bytes);
                            self.audio_packet_count -= 1;
                        }
                    } else {
                        break;
                    }
                }
            }
            self.trim_audio_to_memory_cap();
            return;
        }

        while self.gops.len() > 1 {
            let over_memory = self.memory_bytes > self.max_memory_bytes;
            let next_kf_pts = self.gops[1].keyframe_pts_us;
            let span_after_evict =
                i128::from(self.latest_video_pts_us.0) - i128::from(next_kf_pts.0);
            let over_duration = span_after_evict >= max_dur_us;

            if !over_memory && !over_duration {
                break;
            }
            self.memory_limited = !over_duration;
            self.evict_oldest_gop();
        }

        // If only one GOP remains (e.g. video stalled during recovery), still prevent audio
        // alone from growing unbounded past max_memory_bytes while preserving sole-GOP audio
        // whenever video itself is what exceeded a tiny cap.
        if self.audio_memory_bytes > self.max_memory_bytes {
            self.trim_audio_to_memory_cap();
        }
    }

    fn trim_audio_to_memory_cap(&mut self) {
        while self.audio_memory_bytes > self.max_memory_bytes && self.audio_packet_count > 0 {
            let oldest_track = self
                .audio_queues
                .iter()
                .filter_map(|(&track, queue)| queue.front().map(|pkt| (pkt.pts_us, track)))
                .min()
                .map(|(_, track)| track);
            let Some(track) = oldest_track else {
                break;
            };
            if let Some(queue) = self.audio_queues.get_mut(&track)
                && let Some(popped) = queue.pop_front()
            {
                let bytes = popped.byte_len();
                self.audio_memory_bytes = self.audio_memory_bytes.saturating_sub(bytes);
                self.memory_bytes = self.memory_bytes.saturating_sub(bytes);
                self.audio_packet_count -= 1;
            }
        }
        self.audio_queues.retain(|_, queue| !queue.is_empty());
    }

    fn evict_oldest_gop(&mut self) {
        debug_assert!(self.gops.len() > 1);
        let evicted_gop = self
            .gops
            .pop_front()
            .expect("evict_oldest_gop requires at least two GOPs");
        let new_oldest = *self
            .gops
            .front()
            .expect("at least one GOP remains after evicting oldest GOP");
        let packets_to_pop = (new_oldest.start_seq - evicted_gop.start_seq) as usize;

        for _ in 0..packets_to_pop {
            if let Some(popped) = self.video_packets.pop_front() {
                self.memory_bytes = self.memory_bytes.saturating_sub(popped.byte_len());
                self.evicted_video_count += 1;
            }
        }

        debug_assert!(self.video_packets.front().is_some_and(|p| p.is_keyframe));

        if evicted_gop.max_pts_us == self.latest_video_pts_us
            || evicted_gop.max_end_pts_us == self.latest_video_end_pts_us
        {
            self.recompute_latest_video_timestamps();
        }

        self.trim_audio_before(new_oldest.keyframe_pts_us);
    }

    fn recompute_latest_video_timestamps(&mut self) {
        if let Some(first) = self.gops.front() {
            let mut max_pts = first.max_pts_us;
            let mut max_end_pts = first.max_end_pts_us;
            for gop in self.gops.iter().skip(1) {
                max_pts = max_pts.max(gop.max_pts_us);
                max_end_pts = max_end_pts.max(gop.max_end_pts_us);
            }
            self.latest_video_pts_us = max_pts;
            self.latest_video_end_pts_us = max_end_pts;
        } else {
            self.latest_video_pts_us = ClockUs::ZERO;
            self.latest_video_end_pts_us = ClockUs::ZERO;
        }
    }

    fn trim_audio_before(&mut self, cutoff_pts: ClockUs) {
        for queue in self.audio_queues.values_mut() {
            while let Some(front) = queue.front() {
                if front.pts_us < cutoff_pts {
                    let popped = queue.pop_front().expect("front packet exists");
                    let bytes = popped.byte_len();
                    self.audio_memory_bytes = self.audio_memory_bytes.saturating_sub(bytes);
                    self.memory_bytes = self.memory_bytes.saturating_sub(bytes);
                    self.audio_packet_count -= 1;
                } else {
                    break;
                }
            }
        }
        self.audio_queues.retain(|_, queue| !queue.is_empty());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use retrace_core::VideoCodec;

    impl ReplayRingBuffer {
        fn assert_internal_invariants(&self) {
            let actual_video_bytes: usize = self
                .video_packets
                .iter()
                .map(EncodedVideoPacket::byte_len)
                .sum();
            let actual_audio_bytes: usize = self
                .audio_queues
                .values()
                .flat_map(|q| q.iter())
                .map(EncodedAudioPacket::byte_len)
                .sum();
            assert_eq!(self.audio_memory_bytes, actual_audio_bytes);
            assert_eq!(
                self.memory_bytes,
                actual_video_bytes + actual_audio_bytes,
                "memory_bytes drifted from actual queued payloads"
            );

            let actual_audio_count: usize = self.audio_queues.values().map(VecDeque::len).sum();
            assert_eq!(self.audio_packet_count, actual_audio_count);

            assert_eq!(self.video_packets.is_empty(), self.gops.is_empty());
            if let Some(first_pkt) = self.video_packets.front() {
                assert!(first_pkt.is_keyframe);
            }

            let keyframe_indices: Vec<usize> = self
                .video_packets
                .iter()
                .enumerate()
                .filter_map(|(i, p)| p.is_keyframe.then_some(i))
                .collect();
            let gop_indices: Vec<usize> = self
                .gops
                .iter()
                .map(|g| (g.start_seq - self.evicted_video_count) as usize)
                .collect();
            assert_eq!(gop_indices, keyframe_indices);

            if let Some(oldest_kf_pts) = self.oldest_keyframe_pts_us() {
                for queue in self.audio_queues.values() {
                    for pkt in queue {
                        assert!(pkt.pts_us >= oldest_kf_pts);
                    }
                    for pair in queue.iter().collect::<Vec<_>>().windows(2) {
                        assert!(pair[0].pts_us <= pair[1].pts_us);
                    }
                }
            }
        }
    }

    #[test]
    fn internal_invariants_hold_across_mixed_evictions_and_jitter() {
        let ext = CodecExtradata::new(VideoCodec::H264, 1920, 1080, 60, 1, vec![1, 2, 3]);
        let mut rb = ReplayRingBuffer::new(6, 128 * 1024, ext, Vec::new());

        for gop in 0..12 {
            let base = gop * 2_000_000;
            rb.push_video(EncodedVideoPacket::new(
                vec![0u8; 24 * 1024],
                ClockUs(base),
                ClockUs(base - 33_334),
                16_667,
                true,
            ));
            rb.assert_internal_invariants();

            rb.push_video(EncodedVideoPacket::new(
                vec![0u8; 12 * 1024],
                ClockUs(base + 500_000),
                ClockUs(base),
                16_667,
                false,
            ));
            rb.assert_internal_invariants();

            // Push slightly jittered audio across 3 tracks.
            rb.push_audio(EncodedAudioPacket::new(
                2,
                vec![0u8; 512],
                ClockUs(base + 400_000),
                21_333,
            ));
            rb.push_audio(EncodedAudioPacket::new(
                0,
                vec![0u8; 512],
                ClockUs(base + 100_000),
                21_333,
            ));
            rb.push_audio(EncodedAudioPacket::new(
                2,
                vec![0u8; 512],
                ClockUs(base + 50_000),
                21_333,
            ));
            rb.push_audio(EncodedAudioPacket::new(
                1,
                vec![0u8; 512],
                ClockUs(base + 200_000),
                21_333,
            ));
            rb.assert_internal_invariants();
        }

        // One pause that is cut out, and one that starts the replay over.
        for base in [30_000_000, 60_000_000] {
            for (track, at) in [(0, 0), (1, 0), (0, 500_000)] {
                rb.push_audio(EncodedAudioPacket::new(
                    track,
                    vec![0u8; 512],
                    ClockUs(base + at),
                    21_333,
                ));
                rb.assert_internal_invariants();
            }
            for (at, is_keyframe) in [(0, true), (500_000, false)] {
                rb.push_video(EncodedVideoPacket::new(
                    vec![0u8; 1024],
                    ClockUs(base + at),
                    ClockUs(base + at),
                    16_667,
                    is_keyframe,
                ));
                rb.assert_internal_invariants();
            }
        }
    }
}
