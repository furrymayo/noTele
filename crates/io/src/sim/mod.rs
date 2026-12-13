//! The test-signal input and the fault script (card M4-02, SPEC §12, §15).
//!
//! [`SimInput`] is the in-process stand-in for a capture device: a
//! deterministic picture with the frame number coded into row 0, an audio
//! click train on the 59.94 Hz 800/801 cadence and two ancillary packets per
//! frame. Cheap and allocation-free after construction, so the video core's
//! real-time threads can drive it (SPEC §3.4). The free functions
//! (`expected_*`, [`frame_code`]) let a checker compute what every frame
//! must look like without the input.
//!
//! [`Scripted`] wraps any input and injects the input faults of T-INPUT
//! (no signal, wrong format, timeout, end of stream) on frame ranges of its
//! own count: the "file simulation" of input loss.

use std::time::Duration;

use notele_core::geometry::ImageSize;
use notele_core::time::{MonoNs, Timecode};
use notele_core::video::{AncPacket, AudioFormat, PixelLayout, VideoFormat};

use crate::v210;
use crate::{CaptureInfo, FrameBufMut, IoError, SignalStatus, VideoInput};

#[cfg(test)]
mod tests;

/// Audio sample rate of the test signal.
pub const SAMPLE_RATE_HZ: u64 = 48_000;
/// Most audio channels the test signal carries (SDI embedded audio).
pub const MAX_CHANNELS: u16 = 16;
/// The audio click value (SPEC §6.4: 24-bit left-justified in `i32`).
pub const CLICK: i32 = 0x7FFF_FF00;
/// Luma samples of row 0 that carry the frame code (bit x at x).
pub const CODE_BITS: usize = 64;
/// Luma of a set code bit.
pub const CODE_ONE: u16 = 940;
/// Luma of a clear code bit.
pub const CODE_ZERO: u16 = 64;
/// Number of precomputed base pictures.
const BASES: u64 = 4;

/// What the test signal looks like.
#[derive(Clone, Copy, Debug)]
pub struct SimSpec {
    /// Picture size; `width % 6 == 0` (v210 groups), `width >= 64` (frame
    /// code). The house raster is 1920 x 1080.
    pub raster: ImageSize,
    /// Frame-ring layout of the delivered picture (SPEC §6.3).
    pub layout: PixelLayout,
    /// 0 = no audio, else at most [`MAX_CHANNELS`].
    pub audio_channels: u16,
    /// Deliver two ancillary packets per frame.
    pub anc: bool,
    /// Stamps `received_at` (the engine passes `notele_ipc::now`).
    pub clock: fn() -> MonoNs,
}

/// Bytes of one picture in `layout` at `raster`; the same values as
/// `notele_ipc::frame_ring::picture_bytes`.
pub fn picture_bytes(layout: PixelLayout, raster: ImageSize) -> usize {
    let w = raster.width as usize;
    let h = raster.height as usize;
    match layout {
        PixelLayout::Planar16 => w * h * 4,
        PixelLayout::V210 => v210::row_bytes(raster.width) * h,
    }
}

fn base_of(n: u64) -> usize {
    (n % BASES) as usize
}

/// Base picture `b` luma at `(x, y)`.
#[inline]
fn base_luma(x: usize, y: usize, b: usize) -> u16 {
    (64 + ((x * 7 + y * 3 + b * 101) % 877)) as u16
}

/// Base picture `b` Cb at chroma-plane index `x` (0..width/2), row `y`.
#[inline]
fn base_cb(x: usize, y: usize, b: usize) -> u16 {
    (64 + ((x * 5 + y * 11 + b * 37) % 897)) as u16
}

/// Base picture `b` Cr at chroma-plane index `x`, row `y`.
#[inline]
fn base_cr(x: usize, y: usize, b: usize) -> u16 {
    (64 + ((x * 13 + y * 2 + b * 59) % 897)) as u16
}

fn fill_base_row(y: usize, b: usize, ys: &mut [u16], cbs: &mut [u16], crs: &mut [u16]) {
    for (x, s) in ys.iter_mut().enumerate() {
        *s = base_luma(x, y, b);
    }
    for (x, s) in cbs.iter_mut().enumerate() {
        *s = base_cb(x, y, b);
    }
    for (x, s) in crs.iter_mut().enumerate() {
        *s = base_cr(x, y, b);
    }
}

/// Writes frame `n`'s code into the first [`CODE_BITS`] luma samples of a
/// row (planar `u16`).
fn write_code_planar(row: &mut [u16], n: u64) {
    for (x, s) in row.iter_mut().take(CODE_BITS).enumerate() {
        *s = if (n >> x) & 1 == 1 {
            CODE_ONE
        } else {
            CODE_ZERO
        };
    }
}

fn write_planar_row(out: &mut [u8], src: &[u16]) {
    for (d, s) in out.as_chunks_mut::<2>().0.iter_mut().zip(src) {
        *d = s.to_le_bytes();
    }
}

/// One planar row 0 kept per base so v210 pictures can re-pack it with the
/// frame code without unpacking.
#[derive(Clone, Debug)]
struct Row0 {
    y: Vec<u16>,
    cb: Vec<u16>,
    cr: Vec<u16>,
}

/// Fills `out` with what frame `n` of `spec` looks like (checker use; may
/// allocate).
pub fn expected_picture(spec: &SimSpec, n: u64, out: &mut [u8]) {
    let w = spec.raster.width as usize;
    let h = spec.raster.height as usize;
    let b = base_of(n);
    let mut ys = vec![0u16; w];
    let mut cbs = vec![0u16; w / 2];
    let mut crs = vec![0u16; w / 2];
    match spec.layout {
        PixelLayout::Planar16 => {
            let y_plane = w * h * 2;
            let c_plane = (w / 2) * h * 2;
            for y in 0..h {
                fill_base_row(y, b, &mut ys, &mut cbs, &mut crs);
                if y == 0 {
                    write_code_planar(&mut ys, n);
                }
                write_planar_row(&mut out[y * w * 2..(y + 1) * w * 2], &ys);
                let c = y * w;
                write_planar_row(&mut out[y_plane + c..y_plane + c + w], &cbs);
                write_planar_row(
                    &mut out[y_plane + c_plane + c..y_plane + c_plane + c + w],
                    &crs,
                );
            }
        }
        PixelLayout::V210 => {
            let rb = v210::row_bytes(spec.raster.width);
            for y in 0..h {
                fill_base_row(y, b, &mut ys, &mut cbs, &mut crs);
                if y == 0 {
                    write_code_planar(&mut ys, n);
                }
                v210::pack_row(&ys, &cbs, &crs, &mut out[y * rb..(y + 1) * rb]);
            }
        }
    }
}

/// Reads the frame number back from row 0 of a picture. `None` if any of the
/// 64 code samples is neither [`CODE_ZERO`] nor [`CODE_ONE`] (a mixed, black
/// or foreign frame) or the picture is too small.
pub fn frame_code(picture: &[u8], layout: PixelLayout, raster: ImageSize) -> Option<u64> {
    let w = raster.width as usize;
    if w < CODE_BITS {
        return None;
    }
    let mut code = 0u64;
    for x in 0..CODE_BITS {
        let s = match layout {
            PixelLayout::Planar16 => {
                let b = picture.get(x * 2..x * 2 + 2)?;
                u16::from_le_bytes([b[0], b[1]])
            }
            PixelLayout::V210 => v210::luma_at(picture, x)?,
        };
        match s {
            CODE_ZERO => {}
            CODE_ONE => code |= 1u64 << x,
            _ => return None,
        }
    }
    Some(code)
}

fn samples_before(n: u64) -> u64 {
    // floor(48000 * 1001 * n / 60000), in u128 so no frame count overflows.
    let v = (SAMPLE_RATE_HZ as u128 * 1001 * n as u128) / 60_000;
    v as u64
}

/// Audio samples per channel in frame `n` at 59.94 Hz: 800 or 801, 4004 per
/// five frames.
pub fn audio_samples_in_frame(n: u64) -> u32 {
    (samples_before(n + 1) - samples_before(n)) as u32
}

/// Sample `i` of channel `channel` in frame `n`: the click at one position
/// per channel per frame, a deterministic ramp elsewhere.
pub fn expected_audio_sample(n: u64, channel: u16, i: u32) -> i32 {
    if i == click_index(n, channel) {
        CLICK
    } else {
        ramp_sample(n, u64::from(channel), u64::from(i))
    }
}

/// The non-click sample value: a 23-bit ramp left-justified in 24 bits.
#[inline]
fn ramp_sample(n: u64, c: u64, i: u64) -> i32 {
    let v = n.wrapping_mul(1000).wrapping_add(c * 16).wrapping_add(i) & 0x7F_FFFF;
    (v as i32) << 8
}

/// Position of the click in frame `n`, channel `channel`.
pub fn click_index(n: u64, channel: u16) -> u32 {
    let samples = u64::from(audio_samples_in_frame(n));
    ((n * 37 + u64::from(channel) * 5) % samples) as u32
}

/// DID/SDID of the ATC-like carrier packet (user data = frame number LE).
pub const ANC_ATC_DID: (u8, u8) = (0x60, 0x60);
/// DID/SDID of the second, variable-length packet.
pub const ANC_AUX_DID: (u8, u8) = (0x50, 0x01);
/// Capacity of every pooled ancillary payload (SMPTE ST 291-1 maximum).
pub const ANC_PAYLOAD_CAPACITY: usize = 255;

fn set_packet(
    out: &mut Vec<AncPacket>,
    i: usize,
    did: u8,
    sdid: u8,
    line: u16,
    luma_stream: bool,
    data: &[u8],
) {
    if let Some(p) = out.get_mut(i) {
        p.did = did;
        p.sdid = sdid;
        p.line = line;
        p.luma_stream = luma_stream;
        p.user_data.clear();
        p.user_data.extend_from_slice(data);
    } else {
        let mut user_data = Vec::with_capacity(ANC_PAYLOAD_CAPACITY);
        user_data.extend_from_slice(data);
        out.push(AncPacket {
            did,
            sdid,
            line,
            luma_stream,
            user_data,
        });
    }
}

/// The two ancillary packets of frame `n`. Reuses the elements and payload
/// capacity already in `out` (overwrite in place, push only when short,
/// truncate only when longer), so after the first frame nothing allocates.
pub fn expected_anc(n: u64, out: &mut Vec<AncPacket>) {
    set_packet(
        out,
        0,
        ANC_ATC_DID.0,
        ANC_ATC_DID.1,
        9,
        true,
        &n.to_le_bytes(),
    );
    let len = (n % 7 + 1) as usize;
    let fill = (n % 251) as u8;
    let data = [fill; 7];
    set_packet(
        out,
        1,
        ANC_AUX_DID.0,
        ANC_AUX_DID.1,
        12,
        false,
        &data[..len],
    );
    if out.len() > 2 {
        out.truncate(2);
    }
}

/// Timecode of frame `n`, counted at 60 frames per second, non-drop.
pub fn expected_timecode(n: u64) -> Timecode {
    Timecode {
        hours: ((n / 216_000) % 24) as u8,
        minutes: ((n / 3600) % 60) as u8,
        seconds: ((n / 60) % 60) as u8,
        frames: (n % 60) as u8,
        drop_frame: false,
    }
}

/// The house format with `raster` replaced (tests use small rasters).
pub fn format_for(raster: ImageSize) -> VideoFormat {
    VideoFormat {
        raster,
        ..VideoFormat::HD_1080P59_94_10BIT_422
    }
}

/// The test-signal input (see the module docs).
pub struct SimInput {
    spec: SimSpec,
    pic_bytes: usize,
    bases: Vec<Vec<u8>>,
    row0: Vec<Row0>,
    scratch_y: Vec<u16>,
    n: u64,
}

impl SimInput {
    /// Precomputes the four base pictures. Allocation happens only here.
    pub fn new(spec: SimSpec) -> Result<SimInput, IoError> {
        let w = spec.raster.width as usize;
        let h = spec.raster.height as usize;
        if !w.is_multiple_of(6) || w < CODE_BITS || h == 0 {
            return Err(IoError::UnsupportedFormat(format_for(spec.raster)));
        }
        if spec.audio_channels > MAX_CHANNELS {
            return Err(IoError::Device(format!(
                "sim input: {} audio channels requested, at most {MAX_CHANNELS} supported",
                spec.audio_channels
            )));
        }
        let pic_bytes = picture_bytes(spec.layout, spec.raster);
        let mut bases = Vec::with_capacity(BASES as usize);
        let mut row0 = Vec::with_capacity(BASES as usize);
        for b in 0..BASES {
            let mut pic = vec![0u8; pic_bytes];
            // Frame `b` of the stream has base `b`; strip its code afterwards.
            expected_picture(&spec, b, &mut pic);
            let mut r = Row0 {
                y: vec![0u16; w],
                cb: vec![0u16; w / 2],
                cr: vec![0u16; w / 2],
            };
            fill_base_row(0, b as usize, &mut r.y, &mut r.cb, &mut r.cr);
            // Restore the plain base row 0 (no code) in the stored picture.
            match spec.layout {
                PixelLayout::Planar16 => write_planar_row(&mut pic[..w * 2], &r.y),
                PixelLayout::V210 => {
                    let rb = v210::row_bytes(spec.raster.width);
                    v210::pack_row(&r.y, &r.cb, &r.cr, &mut pic[..rb]);
                }
            }
            bases.push(pic);
            row0.push(r);
        }
        Ok(SimInput {
            spec,
            pic_bytes,
            bases,
            row0,
            scratch_y: vec![0u16; w],
            n: 0,
        })
    }

    /// Frames delivered so far (the next frame's number).
    pub fn frames_delivered(&self) -> u64 {
        self.n
    }

    pub fn spec(&self) -> &SimSpec {
        &self.spec
    }

    fn write_picture(&mut self, n: u64, video: &mut [u8]) {
        let b = base_of(n);
        video[..self.pic_bytes].copy_from_slice(&self.bases[b]);
        let w = self.spec.raster.width as usize;
        match self.spec.layout {
            PixelLayout::Planar16 => {
                let mut code = [0u16; CODE_BITS];
                write_code_planar(&mut code, n);
                write_planar_row(&mut video[..CODE_BITS * 2], &code);
            }
            PixelLayout::V210 => {
                let r = &self.row0[b];
                self.scratch_y.copy_from_slice(&r.y[..w]);
                write_code_planar(&mut self.scratch_y, n);
                let rb = v210::row_bytes(self.spec.raster.width);
                v210::pack_row(&self.scratch_y, &r.cb, &r.cr, &mut video[..rb]);
            }
        }
    }
}

impl VideoInput for SimInput {
    fn format(&self) -> VideoFormat {
        format_for(self.spec.raster)
    }

    fn audio_format(&self) -> Option<AudioFormat> {
        if self.spec.audio_channels == 0 {
            None
        } else {
            Some(AudioFormat {
                sample_rate_hz: SAMPLE_RATE_HZ as u32,
                channels: self.spec.audio_channels,
                bits_per_sample: 24,
            })
        }
    }

    /// Never sleeps (pacing is the engine's job); `timeout` is ignored.
    fn capture(
        &mut self,
        into: FrameBufMut<'_>,
        _timeout: Duration,
    ) -> Result<CaptureInfo, IoError> {
        let n = self.n;
        if into.layout != self.spec.layout {
            return Err(IoError::Device(format!(
                "sim input: buffer layout {:?} differs from the input's {:?}",
                into.layout, self.spec.layout
            )));
        }
        if into.video.len() < self.pic_bytes {
            return Err(IoError::Device(format!(
                "sim input: picture buffer of {} bytes, {} needed",
                into.video.len(),
                self.pic_bytes
            )));
        }
        let channels = self.spec.audio_channels;
        let samples = if channels > 0 {
            audio_samples_in_frame(n)
        } else {
            0
        };
        let needed = samples as usize * channels as usize;
        if into.audio.len() < needed {
            return Err(IoError::Device(format!(
                "sim input: audio buffer of {} samples, {needed} needed",
                into.audio.len()
            )));
        }
        self.write_picture(n, into.video);
        if channels > 0 {
            let cn = channels as usize;
            for c in 0..channels {
                let click = click_index(n, c) as usize;
                for i in 0..samples as usize {
                    into.audio[i * cn + c as usize] = if i == click {
                        CLICK
                    } else {
                        ramp_sample(n, u64::from(c), i as u64)
                    };
                }
            }
        }
        if self.spec.anc {
            expected_anc(n, into.anc);
        } else if !into.anc.is_empty() {
            into.anc.clear();
        }
        self.n = n + 1;
        Ok(CaptureInfo {
            device_sequence: n,
            received_at: (self.spec.clock)(),
            timecode: Some(expected_timecode(n)),
            audio_samples: samples,
            signal: SignalStatus::Valid,
            source_bit_depth: 10,
        })
    }
}

/// Input faults on half-open frame ranges `[a, b)` of the wrapped input's
/// own frame count (T-INPUT, SPEC §15).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FaultScript {
    pub no_signal: Vec<(u64, u64)>,
    pub wrong_format: Vec<(u64, u64)>,
    pub timeout: Vec<(u64, u64)>,
    /// Frames from this index on return [`IoError::EndOfStream`].
    pub end_at: Option<u64>,
}

fn in_ranges(ranges: &[(u64, u64)], n: u64) -> bool {
    ranges.iter().any(|&(a, b)| a <= n && n < b)
}

impl FaultScript {
    /// `true` when frame `n` is in any fault range (black is the only right
    /// output for it).
    pub fn is_faulted(&self, n: u64) -> bool {
        in_ranges(&self.no_signal, n)
            || in_ranges(&self.wrong_format, n)
            || in_ranges(&self.timeout, n)
    }

    /// How many frames below `n` are faulted (each counted once even if
    /// ranges overlap). The wrapped input is not called on a faulted frame,
    /// so its own frame number behind wrapper frame `n` is
    /// `n - faulted_before(n)`.
    pub fn faulted_before(&self, n: u64) -> u64 {
        let mut ranges: Vec<(u64, u64)> = self
            .no_signal
            .iter()
            .chain(&self.wrong_format)
            .chain(&self.timeout)
            .map(|&(a, b)| (a, b.min(n)))
            .filter(|&(a, b)| a < b)
            .collect();
        ranges.sort_unstable();
        let mut total = 0u64;
        let mut end = 0u64;
        for (a, b) in ranges {
            let a = a.max(end);
            if b > a {
                total += b - a;
                end = b;
            }
        }
        total
    }
}

/// The format reported during a `wrong_format` range: 720p in the house
/// format's other properties.
pub fn wrong_format() -> VideoFormat {
    format_for(ImageSize {
        width: 1280,
        height: 720,
    })
}

/// Any input with a [`FaultScript`] applied: the file simulation of input
/// loss. `n` counts this wrapper's capture calls; the inner input is not
/// called on a faulted frame, so its own count does not advance.
pub struct Scripted<I: VideoInput> {
    inner: I,
    script: FaultScript,
    n: u64,
}

impl<I: VideoInput> Scripted<I> {
    pub fn new(inner: I, script: FaultScript) -> Scripted<I> {
        Scripted {
            inner,
            script,
            n: 0,
        }
    }

    pub fn inner(&self) -> &I {
        &self.inner
    }

    pub fn script(&self) -> &FaultScript {
        &self.script
    }

    /// Capture calls answered so far (the next frame's number).
    pub fn frames_seen(&self) -> u64 {
        self.n
    }

    fn blank_info(n: u64, signal: SignalStatus) -> CaptureInfo {
        CaptureInfo {
            device_sequence: n,
            // No clock here; the video core stamps `captured_at` itself
            // with `notele_ipc::now()` (D-035).
            received_at: MonoNs(0),
            timecode: None,
            audio_samples: 0,
            signal,
            source_bit_depth: 10,
        }
    }
}

impl<I: VideoInput> VideoInput for Scripted<I> {
    fn format(&self) -> VideoFormat {
        self.inner.format()
    }

    fn audio_format(&self) -> Option<AudioFormat> {
        self.inner.audio_format()
    }

    fn capture(
        &mut self,
        into: FrameBufMut<'_>,
        timeout: Duration,
    ) -> Result<CaptureInfo, IoError> {
        let n = self.n;
        if let Some(e) = self.script.end_at
            && n >= e
        {
            return Err(IoError::EndOfStream);
        }
        if in_ranges(&self.script.timeout, n) {
            self.n = n + 1;
            return Err(IoError::Timeout);
        }
        if in_ranges(&self.script.no_signal, n) {
            self.n = n + 1;
            // Deallocates (packets dropped); see the module docs.
            into.anc.clear();
            return Ok(Self::blank_info(n, SignalStatus::NoSignal));
        }
        if in_ranges(&self.script.wrong_format, n) {
            self.n = n + 1;
            into.anc.clear();
            return Ok(Self::blank_info(
                n,
                SignalStatus::WrongFormat(wrong_format()),
            ));
        }
        self.n = n + 1;
        let info = self.inner.capture(into, timeout)?;
        Ok(CaptureInfo {
            device_sequence: n,
            ..info
        })
    }
}
