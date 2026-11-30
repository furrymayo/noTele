//! `eval fileio` (docs/ACCEPTANCE.md T-FILEIO; card M2-06; D-012).
//!
//! Exercises the file backend of `notele-io` (feature `file`) at its
//! boundaries and writes the T-FILEIO report. Four cases, each a fresh file:
//!
//! - `gst_v210`: [`FileOutput`] writes test frames as v210 (lossless);
//! - `gst_prores`: [`FileOutput`] writes test frames as ProRes 422 HQ;
//! - `ffmpeg_prores`: the FFmpeg CLI writes ProRes 422 HQ (`prores_ks`, the
//!   spike's encoder), 600 frames: the input on which gst-libav 1.24's
//!   ProRes decoder drops the last frame with frame threading (D-012);
//! - `gst_transcode`: that file decoded by [`FileInput`] and re-encoded by
//!   [`FileOutput`] as ProRes 422 HQ, the Phase 0 spike's run E (599 of
//!   600 frames on GStreamer 1.24.2).
//!
//! Each file is checked three ways: `ffprobe` (codec, `yuv422p10le`, 1920 x
//! 1080, 60000/1001 both rates, frame count, `tv`, BT.709 x3, progressive;
//! the colour tags of the FFmpeg-written input are recorded, not judged:
//! they vary with the FFmpeg version, and T-FILEIO judges output files);
//! FFmpeg's decode, frame by frame; and [`FileInput`]'s decode, frame by
//! frame. The reference for v210 is the frames written; for ProRes it is
//! FFmpeg's decode (the "framemd5 against the reference path" of
//! ACCEPTANCE), compared byte for byte in lockstep. Every count must be
//! exact and no frame may differ.
//!
//! FFmpeg runs only as a child process, never linked (D-009). Without the
//! `fileio` feature the command explains how to build it.

#[cfg(feature = "fileio")]
pub(crate) mod imp;

#[cfg(feature = "fileio")]
pub use imp::main;

#[cfg(not(feature = "fileio"))]
pub fn main(_args: &[String]) -> Result<bool, String> {
    Err("eval fileio needs the GStreamer file backend: cargo run -p notele-tools --features fileio -- eval fileio (scripts/bootstrap.sh tier 2)".into())
}
