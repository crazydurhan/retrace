//! GOP-aligned dual-limit RAM ring buffer and zero-copy `Arc` snapshot engine for Retrace.

pub mod ring;
pub mod snapshot;

pub use ring::{BufferStats, ReplayRingBuffer};
pub use snapshot::ReplaySnapshot;
