//! Audio output interface of the machine (S11-42, [AUDIO_DEVICE.md](../../../docs/specs/AUDIO_DEVICE.md)
//! section 5).
//!
//! This is the whole boundary between the audio device model and the host output: fixed-size
//! blocks of 48 kHz, 16-bit, interleaved stereo samples and a flush. The module holds no host
//! threads, clocks or `od-host` types; the implementation (a lock-free ring drained by CoreAudio or
//! by the offline WAV writer) lives in `od-host`.

/// Sample rate of the only supported format, in Hz.
pub const AUDIO_SAMPLE_RATE_HZ: u32 = 48_000;
/// Interleaved channels of the only supported format (stereo).
pub const AUDIO_CHANNELS: usize = 2;
/// Frames in one block: 10 ms at 48 kHz.
pub const AUDIO_BLOCK_FRAMES: usize = 480;
/// `i16` samples in one block (960).
pub const AUDIO_BLOCK_SAMPLES: usize = AUDIO_BLOCK_FRAMES * AUDIO_CHANNELS;
/// Bytes of one block as the guest stores it (1 920: 4 bytes a frame, little-endian).
pub const AUDIO_BLOCK_BYTES: usize = AUDIO_BLOCK_SAMPLES * 2;

/// One block: [`AUDIO_BLOCK_FRAMES`] frames, interleaved L/R, signed 16-bit.
pub type AudioBlock = [i16; AUDIO_BLOCK_SAMPLES];

/// Outcome of [`AudioSink::write_block`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AudioWriteResult {
    Accepted,
    /// The sink was full (overrun): the block was discarded. The guest position keeps running,
    /// so the guest sees no difference.
    Dropped,
}

/// The consumer side of the audio device. The device model is its only producer and calls it
/// from the vCPU thread between guest quanta (and `flush` on a controller reset), so neither call
/// may block, allocate or make a system call.
pub trait AudioSink: Send {
    /// Hands over one block, at most one per 10 ms of the stream's virtual time.
    fn write_block(&mut self, block: &AudioBlock) -> AudioWriteResult;

    /// Drops every block queued and not yet played (controller reset).
    fn flush(&mut self);
}
