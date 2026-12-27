//! Plays sound faster or slower without making voices higher or lower.

use super::AudioSampleQueue;

/// 48 kHz, which is what the decoder delivers.
const FRAMES_PER_MS: usize = 48;
const CHANNELS: usize = 2;
/// Length of the pieces that the sound is made of.
const PIECE: usize = 60 * FRAMES_PER_MS;
/// How much of a piece fades into the next one.
const FADE: usize = 10 * FRAMES_PER_MS;
/// How far a piece may move to continue the sound wave of the one before it.
const SEARCH: usize = 20 * FRAMES_PER_MS;

/// Cuts the sound into pieces that overlap less or more than they did before (WSOLA).
#[derive(Debug, Default)]
pub struct TimeStretch {
    /// How the last piece would have gone on. Empty after [`Self::reset`] and at normal speed.
    tail: Vec<f32>,
    /// What rounding left over of the distance between two pieces.
    remainder: f64,
    scratch: Vec<f32>,
}

impl TimeStretch {
    /// Forgets the sound so far.
    pub fn reset(&mut self) {
        self.tail.clear();
        self.remainder = 0.0;
    }

    /// Moves sound from `input` to `output` until that has `frames`, or `input` has too little.
    pub fn fill(
        &mut self,
        input: &mut AudioSampleQueue,
        speed: f32,
        frames: usize,
        output: &mut AudioSampleQueue,
    ) {
        while output.len() < frames * CHANNELS {
            let moved = if speed == 1.0 {
                self.copy(input, frames * CHANNELS - output.len(), output)
            } else {
                self.stretch_piece(input, f64::from(speed), output)
            };
            if !moved {
                break;
            }
        }
    }

    fn copy(
        &mut self,
        input: &mut AudioSampleQueue,
        samples: usize,
        output: &mut AudioSampleQueue,
    ) -> bool {
        let samples = samples.max(self.tail.len());
        if input.is_empty() || input.len() < self.tail.len() {
            return false;
        }
        let count = input.peek_into(samples, &mut self.scratch);
        fade(&self.tail, &mut self.scratch);
        self.reset();
        output.push_samples(&self.scratch);
        input.consume(count);
        true
    }

    fn stretch_piece(
        &mut self,
        input: &mut AudioSampleQueue,
        speed: f64,
        output: &mut AudioSampleQueue,
    ) -> bool {
        let distance = (PIECE - FADE) as f64 * speed + self.remainder;
        let step = distance as usize;
        let needed = (SEARCH + PIECE).max(step) * CHANNELS;
        if input.len() < needed {
            return false;
        }
        input.peek_into(needed, &mut self.scratch);
        let start = self.best_start() * CHANNELS;
        let piece = &mut self.scratch[start..][..PIECE * CHANNELS];
        fade(&self.tail, piece);
        let (now, later) = piece.split_at((PIECE - FADE) * CHANNELS);
        output.push_samples(now);
        self.tail.clear();
        self.tail.extend_from_slice(later);
        self.remainder = distance - step as f64;
        input.consume(step * CHANNELS);
        true
    }

    /// The frame in the scratch from which on the sound is most like the tail.
    fn best_start(&self) -> usize {
        if self.tail.is_empty() {
            return 0;
        }
        let mono = |samples: &[f32]| -> Vec<f32> {
            let frames = samples.as_chunks::<CHANNELS>().0.iter();
            frames.map(|[left, right]| left + right).collect()
        };
        let tail = mono(&self.tail);
        let sound = mono(&self.scratch[..(SEARCH + FADE) * CHANNELS]);
        let mut energy: f32 = sound[..FADE].iter().map(|s| s * s).sum();
        let mut best = (0, f32::MIN);
        for start in 0..SEARCH {
            let likeness: f32 = tail.iter().zip(&sound[start..]).map(|(a, b)| a * b).sum();
            let score = likeness / energy.max(1e-6).sqrt();
            if score > best.1 {
                best = (start, score);
            }
            energy += sound[start + FADE].powi(2) - sound[start].powi(2);
        }
        best.0
    }
}

/// Fades from `tail` to the beginning of `samples`.
fn fade(tail: &[f32], samples: &mut [f32]) {
    let frames = (tail.len() / CHANNELS).max(1) as f32;
    for (index, (sample, old)) in samples.iter_mut().zip(tail).enumerate() {
        let part = (index / CHANNELS) as f32 / frames;
        *sample = old * (1.0 - part) + *sample * part;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: usize = 1_000 * FRAMES_PER_MS;

    fn tone(frames: usize) -> AudioSampleQueue {
        let mut queue = AudioSampleQueue::new();
        for frame in 0..frames {
            let at = frame as f32 / RATE as f32;
            let sample = (at * 440.0 * std::f32::consts::TAU).sin() * 0.5;
            queue.push_samples(&[sample, sample]);
        }
        queue
    }

    /// The left channel of everything that comes out.
    fn play(stretch: &mut TimeStretch, input: &mut AudioSampleQueue, speed: f32) -> Vec<f32> {
        let mut output = AudioSampleQueue::new();
        stretch.fill(input, speed, usize::MAX / CHANNELS, &mut output);
        let mut samples = Vec::new();
        output.peek_into(output.len(), &mut samples);
        samples.iter().step_by(CHANNELS).copied().collect()
    }

    #[test]
    fn speed_changes_the_length_but_not_the_pitch() {
        for speed in [0.25, 0.5, 1.5, 2.0] {
            let sound = play(&mut TimeStretch::default(), &mut tone(4 * RATE), speed);
            let secs = sound.len() as f32 / RATE as f32;
            assert!((secs - 4.0 / speed).abs() < 0.4, "{secs} s at {speed}");
            let waves = sound.windows(2).filter(|s| s[0] < 0.0 && s[1] >= 0.0);
            let pitch = waves.count() as f32 / secs;
            assert!((pitch - 440.0).abs() < 5.0, "{pitch} Hz at {speed}");
            // A wave of this pitch moves by at most 0.03 from one sample to the next.
            let jump = sound.windows(2).map(|s| (s[1] - s[0]).abs());
            assert!(jump.fold(0.0, f32::max) < 0.04, "a click at {speed}");
            let loudest = sound.iter().fold(0.0, |a: f32, b| a.max(b.abs()));
            assert!((0.49..0.51).contains(&loudest), "{loudest} at {speed}");
        }
    }

    #[test]
    fn normal_speed_changes_nothing() {
        let expected = play(&mut TimeStretch::default(), &mut tone(RATE), 1.0);
        let mut whole = Vec::new();
        tone(RATE).peek_into(usize::MAX, &mut whole);
        assert!(whole.iter().step_by(CHANNELS).eq(&expected));
    }

    #[test]
    fn the_speed_can_change_at_any_time() {
        let mut stretch = TimeStretch::default();
        let mut input = tone(3 * RATE);
        let mut output = AudioSampleQueue::new();
        for speed in [1.0, 0.5, 2.0, 1.0] {
            let more = output.len() / CHANNELS + RATE / 4;
            stretch.fill(&mut input, speed, more, &mut output);
            assert!(output.len() >= more * CHANNELS);
        }
        let mut samples = Vec::new();
        output.peek_into(usize::MAX, &mut samples);
        let left: Vec<f32> = samples.iter().step_by(CHANNELS).copied().collect();
        let steps = left.windows(2).map(|s| (s[1] - s[0]).abs());
        // Only the return to normal speed does not wait for a matching wave, but it fades.
        assert!(steps.fold(0.0, f32::max) < 0.06);
    }

    #[test]
    fn too_little_sound_waits_for_more() {
        let mut input = tone(PIECE);
        assert!(play(&mut TimeStretch::default(), &mut input, 0.5).is_empty());
        assert_eq!(input.len(), PIECE * CHANNELS);
    }
}
