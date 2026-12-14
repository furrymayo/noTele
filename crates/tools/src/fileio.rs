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

/// The lowercase hex SHA-256 of a file's bytes, streamed through
/// `notele_core::hash::Sha256` in 1 MiB reads (the clips are gigabytes).
/// Shared by `record-ndi` and `ingest` (the `SHA256SUMS` line of a clip)
/// and by `annotate` (the file's `clip.sha256`, D-043). One hasher for the
/// workspace: no shell-out, no dependency.
pub(crate) fn sha256(path: &std::path::Path) -> Result<String, String> {
    use std::io::Read;
    let mut f = std::fs::File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut s = notele_core::hash::Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    loop {
        let n = f
            .read(&mut buf)
            .map_err(|e| format!("{}: {e}", path.display()))?;
        if n == 0 {
            break;
        }
        s.update(&buf[..n]);
    }
    Ok(notele_core::hash::hex(&s.finish()))
}

/// The ProRes profile ffprobe reads (`HQ` for 422 HQ).
pub(crate) fn prores_profile(path: &std::path::Path) -> Result<String, String> {
    use std::process::{Command, Stdio};
    let o = Command::new("ffprobe")
        .args([
            "-v",
            "error",
            "-select_streams",
            "v:0",
            "-show_entries",
            "stream=profile",
            "-of",
            "default=nw=1:nk=1",
        ])
        .arg(path)
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("ffprobe: {e}"))?;
    // The first line only: ffprobe 9 repeats a stream under stream_groups.
    Ok(String::from_utf8_lossy(&o.stdout)
        .lines()
        .next()
        .unwrap_or("")
        .trim()
        .to_owned())
}

#[cfg(not(feature = "fileio"))]
pub fn main(_args: &[String]) -> Result<bool, String> {
    Err("eval fileio needs the GStreamer file backend: cargo run -p notele-tools --features fileio -- eval fileio (scripts/bootstrap.sh tier 2)".into())
}

/// Throughput of the file hasher on a 1 GiB file, printed as MB/s. Run by
/// hand in release: `cargo test --release -p notele-tools -- --ignored
/// sha256_throughput --nocapture` (card M2-13a round 2).
#[cfg(test)]
mod throughput {
    #[test]
    #[ignore = "writes and hashes a 1 GiB temporary file; run by hand in release"]
    fn sha256_throughput_on_a_1_gib_file() {
        use std::io::Write;
        let dir = std::env::temp_dir().join(format!("notele-sha-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("one-gib.bin");
        let mut f = std::fs::File::create(&p).unwrap();
        let chunk: Vec<u8> = (0..(1usize << 20))
            .map(|i| ((i * 2654435761usize) >> 13) as u8)
            .collect();
        for _ in 0..1024 {
            f.write_all(&chunk).unwrap();
        }
        drop(f);
        let t = std::time::Instant::now();
        let d = super::sha256(&p).unwrap();
        let s = t.elapsed().as_secs_f64();
        println!(
            "sha256 of 1 GiB: {d} in {s:.2} s = {:.0} MB/s",
            (1u64 << 30) as f64 / 1e6 / s
        );
        let _ = std::fs::remove_dir_all(dir);
    }
}
