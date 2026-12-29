//! `notele-io`: the I/O trait layer (SPEC §12) and its backends.
//!
//! The traits were fixed by card P0-D. Backends: files through GStreamer
//! (module `file`, feature `file`, card M2-06). NDI is card M4-07, SDI
//! M4-09, ST 2110 a later phase (`docs/PLAN.md`, D-017). Vendor SDKs are
//! never committed (AGENTS.md).
//!
//! One frame = picture + the audio samples and ancillary packets that arrived
//! with it. They travel together through the frame ring, so every one of them
//! gets the same fixed delay (SPEC §6.4).

use std::fmt;
use std::time::Duration;

use notele_core::time::{MonoNs, Timecode};
use notele_core::video::{AncPacket, AudioFormat, PixelLayout, VideoFormat};

#[cfg(feature = "file")]
pub mod file;

#[cfg(feature = "ndi")]
pub mod ndi;

pub mod mov;
pub mod sim;
pub mod trace;
pub mod v210;

/// Most data bytes in one ancillary packet (SMPTE ST 291-1: the `len`
/// byte). Every [`AncBuf`] packet holds this much payload capacity.
pub const ANC_MAX_DATA: usize = 255;
/// Most ancillary packets one frame carries through the video core
/// (SPEC §6.4, D-041 a). The capture buffer holds exactly this many; a
/// source with more refuses the excess, and the refusals are counted and
/// alarmed, never grown into on a real-time thread.
pub const ANC_MAX_PACKETS: usize = 64;

/// A fixed pool of ancillary packets for one frame (SPEC §3.4, §6.4,
/// D-041 a). Every packet and its 255-byte payload are allocated in
/// [`AncBuf::with_capacity`]; after that nothing grows or shrinks:
/// [`AncBuf::clear`] only resets the count, so payload buffers survive
/// frames without packets (no signal, wrong format, a timeout), and
/// [`AncBuf::push`] past the capacity, or with more than [`ANC_MAX_DATA`]
/// bytes, is refused and counted ([`AncBuf::refused`]).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AncBuf {
    packets: Vec<AncPacket>,
    len: usize,
    refused: u32,
}

impl AncBuf {
    /// `capacity` packets with [`ANC_MAX_DATA`] bytes of payload each.
    /// The only allocation an `AncBuf` ever makes.
    pub fn with_capacity(capacity: usize) -> AncBuf {
        AncBuf {
            packets: (0..capacity)
                .map(|_| AncPacket {
                    did: 0,
                    sdid: 0,
                    line: 0,
                    luma_stream: false,
                    user_data: Vec::with_capacity(ANC_MAX_DATA),
                })
                .collect(),
            len: 0,
            refused: 0,
        }
    }

    /// Packets this buffer can hold.
    pub fn capacity(&self) -> usize {
        self.packets.len()
    }

    /// Packets in this frame.
    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// This frame's packets, in arrival order.
    pub fn packets(&self) -> &[AncPacket] {
        &self.packets[..self.len]
    }

    /// Packets refused since the last [`AncBuf::clear`]: no room left, or
    /// a payload longer than [`ANC_MAX_DATA`].
    pub fn refused(&self) -> u32 {
        self.refused
    }

    /// Starts a new frame: no packets, no refusals. Keeps every packet and
    /// payload buffer (nothing is freed).
    pub fn clear(&mut self) {
        self.len = 0;
        self.refused = 0;
    }

    /// Appends one packet into the next pooled slot. `false` (and one more
    /// [`AncBuf::refused`]) when the pool is full or `data` is longer than
    /// [`ANC_MAX_DATA`]; nothing allocates either way.
    pub fn push(&mut self, did: u8, sdid: u8, line: u16, luma_stream: bool, data: &[u8]) -> bool {
        let Some(p) = self.packets.get_mut(self.len) else {
            self.refused = self.refused.saturating_add(1);
            return false;
        };
        if data.len() > ANC_MAX_DATA || p.user_data.capacity() < data.len() {
            self.refused = self.refused.saturating_add(1);
            return false;
        }
        p.did = did;
        p.sdid = sdid;
        p.line = line;
        p.luma_stream = luma_stream;
        p.user_data.clear();
        p.user_data.extend_from_slice(data);
        self.len += 1;
        true
    }

    /// [`AncBuf::push`] of a whole packet.
    pub fn push_packet(&mut self, p: &AncPacket) -> bool {
        self.push(p.did, p.sdid, p.line, p.luma_stream, &p.user_data)
    }
}

/// A writable frame buffer, normally a frame-ring slot (SPEC §13.1). Plane
/// offsets and strides for each [`PixelLayout`] are defined in SPEC §6.3.
pub struct FrameBufMut<'a> {
    pub layout: PixelLayout,
    pub video: &'a mut [u8],
    /// Interleaved audio, 24-bit samples left-justified in `i32`.
    pub audio: &'a mut [i32],
    /// Ancillary packets of this frame, into a fixed pool (D-041 a). An
    /// input calls [`AncBuf::clear`] and then [`AncBuf::push`]es this
    /// frame's packets; packets past the pool's capacity are refused and
    /// counted by the buffer, never grown into (SPEC §3.4). An input with
    /// no ancillary data only clears it.
    pub anc: &'a mut AncBuf,
}

/// A read-only view of one complete frame (SPEC §13.1).
pub struct FrameBuf<'a> {
    pub layout: PixelLayout,
    pub video: &'a [u8],
    /// Interleaved audio, 24-bit samples left-justified in `i32`; length is
    /// `samples * channels` for this frame (800 or 801 samples at 59.94 Hz).
    pub audio: &'a [i32],
    pub anc: &'a [AncPacket],
}

/// State of the input signal for one capture (SPEC §15).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SignalStatus {
    Valid,
    /// The device reports no input signal; the buffer holds no picture.
    NoSignal,
    /// A signal is present in another format; the buffer holds no picture.
    WrongFormat(VideoFormat),
}

/// What the input reports about one captured frame.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CaptureInfo {
    /// The device's own frame counter, used to detect dropped input frames.
    pub device_sequence: u64,
    /// When the last line of the frame was received.
    pub received_at: MonoNs,
    pub timecode: Option<Timecode>,
    /// Audio samples per channel written for this frame.
    pub audio_samples: u32,
    pub signal: SignalStatus,
    /// Bits per sample the device delivered before any widening: 10 for
    /// the house format, 8 for an 8-bit NDI sender (SPEC §6.1, D-017), so
    /// reports can label the source. 10 when no picture came.
    pub source_bit_depth: u8,
}

/// One tick of the output clock (SPEC §5.1).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Tick {
    /// Ticks since the output started, counted by the device.
    pub index: u64,
    pub at: MonoNs,
}

/// Fixed timing properties of an output device (SPEC §5.2).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DeviceTiming {
    /// Frames the device must hold before a frame starts to leave the
    /// connector. Measured, not assumed, for each device model (card M4-09
    /// for SDI, card M4-07 for NDI).
    pub lead_frames: u32,
    /// `Some(true)` when the output is locked to an external reference,
    /// `None` when the device cannot tell (files, NDI).
    pub reference_locked: Option<bool>,
    /// `true` for devices whose ticks follow a real clock; `false` for the
    /// virtual clock of offline file output.
    pub real_time: bool,
}

/// What the output reports after a frame was handed over.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PresentReport {
    pub tick: Tick,
    /// Frames queued in the device after this one.
    pub device_queued: u32,
    /// The device repeated or dropped a frame since the previous report
    /// (counted as a fault, SPEC §15).
    pub device_slipped: bool,
}

/// I/O errors. Every error is reported; none is swallowed (SPEC §15).
#[derive(Clone, Debug, PartialEq)]
pub enum IoError {
    Timeout,
    EndOfStream,
    Disconnected,
    UnsupportedFormat(VideoFormat),
    Device(String),
}

impl fmt::Display for IoError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            IoError::Timeout => f.write_str("I/O timeout"),
            IoError::EndOfStream => f.write_str("end of stream"),
            IoError::Disconnected => f.write_str("device disconnected"),
            IoError::UnsupportedFormat(v) => write!(f, "unsupported format {v:?}"),
            IoError::Device(s) => write!(f, "device error: {s}"),
        }
    }
}

impl std::error::Error for IoError {}

/// A source of frames: file, image sequence, SDI, NDI, later ST 2110
/// (SPEC §12.1).
pub trait VideoInput: Send {
    /// The one format this input delivers. Anything else is reported as
    /// [`SignalStatus::WrongFormat`], never converted.
    fn format(&self) -> VideoFormat;

    /// Embedded audio format, `None` if the source carries none.
    fn audio_format(&self) -> Option<AudioFormat>;

    /// Blocks until the next frame is complete or `timeout` passes, writing
    /// it into `into`.
    fn capture(&mut self, into: FrameBufMut<'_>, timeout: Duration)
    -> Result<CaptureInfo, IoError>;
}

/// A sink for frames whose clock is the engine's output clock (SPEC §5.1,
/// §12.1).
pub trait VideoOutput: Send {
    fn format(&self) -> VideoFormat;

    fn timing(&self) -> DeviceTiming;

    /// Blocks until the device's next output tick or `timeout`. For offline
    /// file output the tick is virtual and returns at once.
    fn wait_tick(&mut self, timeout: Duration) -> Result<Tick, IoError>;

    /// Hands one complete frame to the device for the next free tick. Never
    /// blocks longer than `timeout`.
    fn present(&mut self, frame: FrameBuf<'_>, timeout: Duration)
    -> Result<PresentReport, IoError>;
}

#[cfg(test)]
mod tests {
    #[test]
    fn crate_identity() {
        assert_eq!(env!("CARGO_PKG_NAME"), "notele-io");
    }

    #[test]
    fn errors_display() {
        assert_eq!(super::IoError::Timeout.to_string(), "I/O timeout");
    }
}
