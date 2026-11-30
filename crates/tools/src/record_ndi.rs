//! `record-ndi` (card M2-01, docs/PLAN.md; SPEC §12.3; D-009, D-017,
//! D-019, D-029): records a clean clip from an NDI® sender for the
//! real-footage set (`REAL-ANN`).
//!
//! `--list` lists the senders discovery finds. `--source <name|host:port>`
//! records one: 1080p59.94 only, 8-bit NDI codes widened to 10 bits
//! (`c10 = c8 * 4`), written by the file backend as ProRes 422 HQ 10-bit
//! 4:2:2 (`FileOutput`, `avenc_prores_ks`). Any other source format is
//! refused, and so is a lost or repeated frame: the clip must be clean. What
//! was written then gets the T-FILEIO checks (ffprobe frame count, rate,
//! colour tags and ProRes profile; FFmpeg's decode against the backend's
//! own, frame for frame). The clip is written under a temporary name and
//! renamed only when every check passes; the tool prints the `SHA256SUMS`
//! line and a `MANIFEST.md` row to fill in (testdata/real/MANIFEST.md).
//!
//! Without the NDI plugin or runtime the command exits 2 with "NDI
//! unavailable" and the reason. Without the `ndi` feature it explains how
//! to build it. NDI® is a registered trademark of Vizrt NDI AB.

#[cfg(feature = "ndi")]
mod imp;

#[cfg(feature = "ndi")]
pub use imp::main;

#[cfg(feature = "ndi")]
pub const USAGE: &str = "\
usage: notele-tools record-ndi --list [--wait <seconds>]
       notele-tools record-ndi --source <name|host:port> --out <file.mov>
                   (--seconds <s> | --frames <n>) [--connect-timeout <seconds>]
                   [--clock timecode|timestamp] [--overwrite] [--keep-failed]
       notele-tools record-ndi --test-source '<gst-launch description>' --out <file.mov> ...
  --list            list the NDI senders discovery finds (default wait 3 s)
  --source          a sender by its full NDI name ('MACHINE (SOURCE)') or by
                    host:port when discovery does not reach it
  --out             the clip to write (ProRes 422 HQ, .mov); never overwritten
                    without --overwrite; written as <file>.recording until
                    every check passes
  --seconds/--frames  length of the clip (1080p59.94: 60 s = 3596 frames)
  --clock           the sender time frames are counted on to detect a lost
                    frame: its NDI timecode (default) or its send timestamp,
                    for a sender whose timecode does not step frame by frame
  --test-source     a GStreamer pipeline standing in for a sender (developer
                    checks only; the clip is marked 'not NDI, not footage')
exit status: 0 recorded and checked, 1 refused (source format, lost frame,
failed check), 2 usage error or NDI unavailable
";

#[cfg(not(feature = "ndi"))]
pub fn main(_args: &[String]) -> Result<bool, String> {
    Err("record-ndi needs the NDI input: cargo run -p notele-tools --release --features ndi -- record-ndi ... (GStreamer, the FFmpeg CLI, GStreamer's NDI plugin and the NDI runtime; docs/RUNBOOK.md, \"Recording a clip from an NDI source\")".into())
}
