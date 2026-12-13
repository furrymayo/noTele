//! The colour atom fix-up of written QuickTime files.
//!
//! `qtmux`, and FFmpeg's `mov` muxer, describe colour with a QuickTime
//! `colr` atom of type `nclc` (primaries, transfer, matrix), which has no
//! range field: `ffprobe` then reports the range of a v210 file, and of a
//! ProRes file on FFmpeg before 9, as unknown. The house format is limited
//! range (SPEC §6.1), so after the muxer has finished, [`tag_limited_range`]
//! rewrites the video sample entry's `nclc` as an `nclx` (the same three
//! codes plus `full_range_flag = 0`), the form the SYN-P1 generator writes
//! (`crates/tools/src/synth/mov.rs`). Used by the file backend's output and
//! by `notele-tools ingest`; std only, so it needs no feature. The atom grows by one byte; the
//! sizes of its ancestors grow with it. The `moov` atom must be the file's
//! last top-level atom (qtmux's default, `faststart` off), so no sample
//! offset moves; any other layout is refused, never guessed at.

use crate::IoError;
use std::fs::OpenOptions;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::Path;

/// Bytes of a QuickTime video sample description before its child atoms
/// (after the 8-byte atom header): 6 reserved, data reference index,
/// version, revision, vendor, temporal and spatial quality, width, height,
/// two resolutions, data size, frame count, 32-byte compressor name, depth,
/// colour table id.
const VIDEO_ENTRY_FIELDS: usize = 78;

fn err(path: &Path, what: impl std::fmt::Display) -> IoError {
    IoError::Device(format!("{}: colour atom: {what}", path.display()))
}

fn be32(b: &[u8], at: usize) -> Option<u32> {
    b.get(at..at + 4)
        .map(|s| u32::from_be_bytes([s[0], s[1], s[2], s[3]]))
}

/// Child atoms of `b[start..end]` as `(offset, size, type)`; 32-bit sizes
/// only (every atom inside `moov` here). A trailing 4-byte zero terminator
/// (QuickTime allows one after a sample description's atoms; qtmux writes
/// it) ends the list.
fn children(b: &[u8], start: usize, end: usize) -> Option<Vec<(usize, usize, [u8; 4])>> {
    let mut out = Vec::new();
    let mut at = start;
    while at + 8 <= end {
        let size = be32(b, at)? as usize;
        if size < 8 || at + size > end {
            return None;
        }
        let mut kind = [0u8; 4];
        kind.copy_from_slice(&b[at + 4..at + 8]);
        out.push((at, size, kind));
        at += size;
    }
    if at + 4 == end && b.get(at..end) == Some(&[0, 0, 0, 0][..]) {
        at = end;
    }
    (at == end).then_some(out)
}

/// The one child of type `kind`.
fn child(b: &[u8], start: usize, end: usize, kind: &[u8; 4]) -> Option<(usize, usize)> {
    let mut found = children(b, start, end)?
        .into_iter()
        .filter(|c| &c.2 == kind);
    let (at, size, _) = found.next()?;
    found.next().is_none().then_some((at, size))
}

fn add_one(b: &mut [u8], at: usize) {
    let v = u32::from_be_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]]) + 1;
    b[at..at + 4].copy_from_slice(&v.to_be_bytes());
}

/// Rewrites `moov` in memory: the video track's `colr nclc` becomes `colr
/// nclx` with `full_range_flag = 0`. Returns the new `moov`, or `None` if
/// it is already `nclx` and limited. The codes must be BT.709 (1, 1, 1).
pub(crate) fn retag_moov(moov: &[u8]) -> Result<Option<Vec<u8>>, String> {
    let bad = |what: &str| format!("unexpected moov layout: {what}");
    let mut path = vec![0usize];
    let mut video_trak = None;
    for (at, size, kind) in children(moov, 8, moov.len()).ok_or_else(|| bad("moov"))? {
        if &kind != b"trak" {
            continue;
        }
        let (mdia, mdia_size) =
            child(moov, at + 8, at + size, b"mdia").ok_or_else(|| bad("mdia"))?;
        let (hdlr, _) =
            child(moov, mdia + 8, mdia + mdia_size, b"hdlr").ok_or_else(|| bad("hdlr"))?;
        if moov.get(hdlr + 16..hdlr + 20) == Some(b"vide") {
            if video_trak.is_some() {
                return Err(bad("more than one video track"));
            }
            video_trak = Some((at, size, mdia, mdia_size));
        }
    }
    let (trak, _, mdia, mdia_size) = video_trak.ok_or_else(|| bad("no video track"))?;
    path.push(trak);
    path.push(mdia);
    let (minf, minf_size) =
        child(moov, mdia + 8, mdia + mdia_size, b"minf").ok_or_else(|| bad("minf"))?;
    path.push(minf);
    let (stbl, stbl_size) =
        child(moov, minf + 8, minf + minf_size, b"stbl").ok_or_else(|| bad("stbl"))?;
    path.push(stbl);
    let (stsd, stsd_size) =
        child(moov, stbl + 8, stbl + stbl_size, b"stsd").ok_or_else(|| bad("stsd"))?;
    path.push(stsd);
    if be32(moov, stsd + 12) != Some(1) {
        return Err(bad("stsd entry count is not 1"));
    }
    let entry = stsd + 16;
    let entry_size = be32(moov, entry).ok_or_else(|| bad("stsd entry"))? as usize;
    if entry + entry_size != stsd + stsd_size {
        return Err(bad("stsd entry size"));
    }
    path.push(entry);
    let (colr, colr_size) = child(
        moov,
        entry + 8 + VIDEO_ENTRY_FIELDS,
        entry + entry_size,
        b"colr",
    )
    .ok_or_else(|| bad("no single colr atom in the video sample entry"))?;
    let kind = &moov[colr + 8..colr + 12];
    let codes = (
        moov.get(colr + 12..colr + 14),
        moov.get(colr + 14..colr + 16),
        moov.get(colr + 16..colr + 18),
    );
    if codes != (Some(&[0, 1][..]), Some(&[0, 1][..]), Some(&[0, 1][..])) {
        return Err(format!(
            "colr codes are not BT.709 (1, 1, 1): {:02x?}",
            &moov[colr + 12..(colr + 18).min(colr + colr_size)]
        ));
    }
    match (kind, colr_size) {
        (b"nclx", 19) if moov[colr + 18] & 0x80 == 0 => return Ok(None),
        (b"nclx", _) => return Err("colr nclx is not limited range".into()),
        (b"nclc", 18) => {}
        _ => return Err(bad("colr is neither nclc (18 bytes) nor nclx (19 bytes)")),
    }
    let mut out = Vec::with_capacity(moov.len() + 1);
    out.extend_from_slice(&moov[..colr + 19 - 1]);
    out[colr + 8..colr + 12].copy_from_slice(b"nclx");
    out.push(0); // full_range_flag = 0: limited range
    out.extend_from_slice(&moov[colr + 18..]);
    path.push(colr);
    for at in path {
        add_one(&mut out, at);
    }
    Ok(Some(out))
}

/// Tags the finished file at `path` as limited range (see the module
/// documentation).
pub fn tag_limited_range(path: &Path) -> Result<(), IoError> {
    let mut f = OpenOptions::new()
        .read(true)
        .write(true)
        .open(path)
        .map_err(|e| err(path, e))?;
    let len = f.metadata().map_err(|e| err(path, e))?.len();
    // Walk the top-level atoms; `moov` must be the last.
    let mut at = 0u64;
    let mut moov = None;
    while at < len {
        let mut h = [0u8; 16];
        f.seek(SeekFrom::Start(at)).map_err(|e| err(path, e))?;
        f.read_exact(&mut h[..8]).map_err(|e| err(path, e))?;
        let mut size = u64::from(u32::from_be_bytes([h[0], h[1], h[2], h[3]]));
        if size == 1 {
            f.read_exact(&mut h[8..]).map_err(|e| err(path, e))?;
            size = u64::from_be_bytes([h[8], h[9], h[10], h[11], h[12], h[13], h[14], h[15]]);
        } else if size == 0 {
            size = len - at;
        }
        if size < 8 || at + size > len {
            return Err(err(path, format!("bad top-level atom at byte {at}")));
        }
        if &h[4..8] == b"moov" {
            moov = Some((at, size));
        }
        at += size;
    }
    let (moov_at, moov_size) = moov.ok_or_else(|| err(path, "no moov atom"))?;
    if moov_at + moov_size != len {
        return Err(err(
            path,
            "moov is not the last atom (faststart?); not rewritten",
        ));
    }
    let n = usize::try_from(moov_size).map_err(|e| err(path, e))?;
    let mut buf = vec![0u8; n];
    f.seek(SeekFrom::Start(moov_at)).map_err(|e| err(path, e))?;
    f.read_exact(&mut buf).map_err(|e| err(path, e))?;
    let Some(new) = retag_moov(&buf).map_err(|e| err(path, e))? else {
        return Ok(());
    };
    f.seek(SeekFrom::Start(moov_at)).map_err(|e| err(path, e))?;
    f.write_all(&new).map_err(|e| err(path, e))?;
    f.sync_all().map_err(|e| err(path, e))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn atom(kind: &[u8; 4], body: &[u8]) -> Vec<u8> {
        let mut v = u32::try_from(body.len() + 8)
            .unwrap()
            .to_be_bytes()
            .to_vec();
        v.extend_from_slice(kind);
        v.extend_from_slice(body);
        v
    }

    fn moov(colr: &[u8], handler: &[u8; 4]) -> Vec<u8> {
        let mut entry_body = vec![0u8; VIDEO_ENTRY_FIELDS];
        entry_body.extend_from_slice(&atom(b"fiel", &[1, 0]));
        entry_body.extend_from_slice(colr);
        entry_body.extend_from_slice(&[0, 0, 0, 0]); // terminator, as qtmux
        let entry = atom(b"v210", &entry_body);
        let mut stsd_body = vec![0, 0, 0, 0, 0, 0, 0, 1];
        stsd_body.extend_from_slice(&entry);
        let stbl = atom(b"stbl", &atom(b"stsd", &stsd_body));
        let minf = atom(b"minf", &stbl);
        let mut hdlr = vec![0u8; 8];
        hdlr.extend_from_slice(handler);
        hdlr.extend_from_slice(&[0u8; 12]);
        let mut mdia_body = atom(b"hdlr", &hdlr);
        mdia_body.extend_from_slice(&minf);
        let trak = atom(b"trak", &atom(b"mdia", &mdia_body));
        let mut body = atom(b"mvhd", &[0u8; 20]);
        body.extend_from_slice(&trak);
        atom(b"moov", &body)
    }

    #[test]
    fn nclc_becomes_limited_nclx_and_sizes_follow() {
        let nclc = atom(b"colr", b"nclc\0\x01\0\x01\0\x01");
        let nclx = atom(b"colr", b"nclx\0\x01\0\x01\0\x01\0");
        let before = moov(&nclc, b"vide");
        let after = retag_moov(&before).unwrap().unwrap();
        assert_eq!(after, moov(&nclx, b"vide"));
        // Already tagged: left alone.
        assert_eq!(retag_moov(&after).unwrap(), None);
    }

    #[test]
    fn anything_unexpected_is_refused() {
        let nclc = atom(b"colr", b"nclc\0\x01\0\x01\0\x01");
        // No video track.
        assert!(retag_moov(&moov(&nclc, b"soun")).is_err());
        // Not BT.709.
        let wrong = atom(b"colr", b"nclc\0\x09\0\x10\0\x09");
        assert!(retag_moov(&moov(&wrong, b"vide")).is_err());
        // Full range.
        let full = atom(b"colr", b"nclx\0\x01\0\x01\0\x01\x80");
        assert!(retag_moov(&moov(&full, b"vide")).is_err());
        // No colr at all.
        assert!(retag_moov(&moov(&[], b"vide")).is_err());
        // Truncated.
        let m = moov(&nclc, b"vide");
        assert!(retag_moov(&m[..m.len() - 3]).is_err());
    }
}
