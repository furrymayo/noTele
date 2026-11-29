//! A native QuickTime (`.mov`) writer for uncompressed v210 video (card
//! M1-04, D3). Frames are streamed into a 64-bit `mdat`; the `moov` with
//! 64-bit chunk offsets (`co64`) is written at the end. Timescale 60000,
//! every sample 1001 ticks; `fiel` progressive; `pasp` 1:1; `colr` of type
//! `nclx` with BT.709 primaries, transfer and matrix and limited range.
//! Creation and modification times are zero so a rerun is bit-identical.
//! No FFmpeg in the write path (D-009: FFmpeg only as a verification
//! subprocess).

use std::fs::File;
use std::io::{self, BufWriter, Seek, SeekFrom, Write};
use std::path::Path;

/// Movie and media timescale (ticks per second).
pub const TIMESCALE: u32 = 60_000;
/// Duration of every sample in ticks.
pub const SAMPLE_DURATION: u32 = 1_001;

/// Streams v210 frames into a QuickTime file.
pub struct MovWriter {
    out: BufWriter<File>,
    width: u32,
    height: u32,
    sample_size: u32,
    offsets: Vec<u64>,
    /// File position of the `mdat` box header.
    mdat_pos: u64,
    finished: bool,
}

fn fourcc(s: &[u8; 4]) -> [u8; 4] {
    *s
}

/// A box with its 32-bit size.
fn atom(kind: &[u8; 4], payload: &[u8]) -> Vec<u8> {
    let mut v = Vec::with_capacity(8 + payload.len());
    let size = u32::try_from(8 + payload.len()).unwrap_or(u32::MAX);
    v.extend_from_slice(&size.to_be_bytes());
    v.extend_from_slice(&fourcc(kind));
    v.extend_from_slice(payload);
    v
}

/// A full box: version and 24-bit flags before the payload.
fn full_atom(kind: &[u8; 4], version: u8, flags: u32, payload: &[u8]) -> Vec<u8> {
    let mut p = Vec::with_capacity(4 + payload.len());
    p.push(version);
    p.extend_from_slice(&flags.to_be_bytes()[1..]);
    p.extend_from_slice(payload);
    atom(kind, &p)
}

fn be16(v: &mut Vec<u8>, x: u16) {
    v.extend_from_slice(&x.to_be_bytes());
}
fn be32(v: &mut Vec<u8>, x: u32) {
    v.extend_from_slice(&x.to_be_bytes());
}
fn be64(v: &mut Vec<u8>, x: u64) {
    v.extend_from_slice(&x.to_be_bytes());
}

/// The 3x3 fixed-point identity matrix of QuickTime headers.
fn matrix(v: &mut Vec<u8>) {
    for x in [0x0001_0000u32, 0, 0, 0, 0x0001_0000, 0, 0, 0, 0x4000_0000] {
        be32(v, x);
    }
}

impl MovWriter {
    /// Creates the file and writes the `ftyp` and the open `mdat` header.
    pub fn create(path: &Path, width: u32, height: u32) -> io::Result<MovWriter> {
        let sample_size = super::colour::v210_row_bytes(width) * height as usize;
        let sample_size = u32::try_from(sample_size)
            .map_err(|_| io::Error::other("v210 frame larger than 4 GiB"))?;
        let mut out = BufWriter::with_capacity(1 << 20, File::create(path)?);
        let mut ftyp = Vec::new();
        ftyp.extend_from_slice(b"qt  ");
        be32(&mut ftyp, 0x2005_0300);
        ftyp.extend_from_slice(b"qt  ");
        out.write_all(&atom(b"ftyp", &ftyp))?;
        let mdat_pos = out.stream_position()?;
        // 64-bit box: size field 1, type, then the large size (patched at
        // finish).
        let mut hdr = Vec::with_capacity(16);
        be32(&mut hdr, 1);
        hdr.extend_from_slice(b"mdat");
        be64(&mut hdr, 16);
        out.write_all(&hdr)?;
        Ok(MovWriter {
            out,
            width,
            height,
            sample_size,
            offsets: Vec::new(),
            mdat_pos,
            finished: false,
        })
    }

    /// Appends one v210 frame (exactly one sample's worth of bytes).
    pub fn write_frame(&mut self, v210: &[u8]) -> io::Result<()> {
        if v210.len() != self.sample_size as usize {
            return Err(io::Error::other(format!(
                "v210 frame is {} bytes, expected {}",
                v210.len(),
                self.sample_size
            )));
        }
        let pos = self.out.stream_position()?;
        self.out.write_all(v210)?;
        self.offsets.push(pos);
        Ok(())
    }

    #[allow(dead_code, reason = "for card M1-05's suite writer")]
    pub fn frames(&self) -> usize {
        self.offsets.len()
    }

    /// Patches the `mdat` size, writes the `moov` and flushes. Returns the
    /// final file size in bytes.
    pub fn finish(mut self) -> io::Result<u64> {
        let end = self.out.stream_position()?;
        let mdat_size = end - self.mdat_pos;
        self.out.seek(SeekFrom::Start(self.mdat_pos + 8))?;
        self.out.write_all(&mdat_size.to_be_bytes())?;
        self.out.seek(SeekFrom::Start(end))?;
        let moov = self.moov();
        self.out.write_all(&moov)?;
        self.out.flush()?;
        self.finished = true;
        Ok(end + moov.len() as u64)
    }

    fn moov(&self) -> Vec<u8> {
        let n = u32::try_from(self.offsets.len()).unwrap_or(u32::MAX);
        let duration = n.saturating_mul(SAMPLE_DURATION);

        let mut mvhd = Vec::new();
        be32(&mut mvhd, 0); // creation
        be32(&mut mvhd, 0); // modification
        be32(&mut mvhd, TIMESCALE);
        be32(&mut mvhd, duration);
        be32(&mut mvhd, 0x0001_0000); // rate 1.0
        be16(&mut mvhd, 0x0100); // volume 1.0
        mvhd.extend_from_slice(&[0u8; 10]);
        matrix(&mut mvhd);
        for _ in 0..6 {
            be32(&mut mvhd, 0);
        }
        be32(&mut mvhd, 2); // next track id
        let mvhd = full_atom(b"mvhd", 0, 0, &mvhd);

        let mut tkhd = Vec::new();
        be32(&mut tkhd, 0);
        be32(&mut tkhd, 0);
        be32(&mut tkhd, 1); // track id
        be32(&mut tkhd, 0);
        be32(&mut tkhd, duration);
        be64(&mut tkhd, 0);
        be16(&mut tkhd, 0); // layer
        be16(&mut tkhd, 0); // alternate group
        be16(&mut tkhd, 0); // volume (video)
        be16(&mut tkhd, 0);
        matrix(&mut tkhd);
        be32(&mut tkhd, self.width << 16);
        be32(&mut tkhd, self.height << 16);
        let tkhd = full_atom(b"tkhd", 0, 0x000F, &tkhd);

        let mut mdhd = Vec::new();
        be32(&mut mdhd, 0);
        be32(&mut mdhd, 0);
        be32(&mut mdhd, TIMESCALE);
        be32(&mut mdhd, duration);
        be16(&mut mdhd, 0x55C4); // language: und
        be16(&mut mdhd, 0);
        let mdhd = full_atom(b"mdhd", 0, 0, &mdhd);

        let hdlr = |component: &[u8; 4], subtype: &[u8; 4], name: &[u8]| {
            let mut h = Vec::new();
            h.extend_from_slice(component);
            h.extend_from_slice(subtype);
            be32(&mut h, 0); // manufacturer
            be32(&mut h, 0); // flags
            be32(&mut h, 0); // flags mask
            h.push(u8::try_from(name.len()).unwrap_or(0));
            h.extend_from_slice(name);
            full_atom(b"hdlr", 0, 0, &h)
        };

        let mut vmhd = Vec::new();
        be16(&mut vmhd, 0); // graphics mode: copy
        for _ in 0..3 {
            be16(&mut vmhd, 0);
        }
        let vmhd = full_atom(b"vmhd", 0, 1, &vmhd);

        let dref_entry = full_atom(b"alis", 0, 1, &[]);
        let mut dref = Vec::new();
        be32(&mut dref, 1);
        dref.extend_from_slice(&dref_entry);
        let dinf = atom(b"dinf", &full_atom(b"dref", 0, 0, &dref));

        let stsd = self.stsd();

        let mut stts = Vec::new();
        be32(&mut stts, 1);
        be32(&mut stts, n);
        be32(&mut stts, SAMPLE_DURATION);
        let stts = full_atom(b"stts", 0, 0, &stts);

        let mut stsc = Vec::new();
        be32(&mut stsc, 1);
        be32(&mut stsc, 1); // first chunk
        be32(&mut stsc, 1); // samples per chunk
        be32(&mut stsc, 1); // sample description index
        let stsc = full_atom(b"stsc", 0, 0, &stsc);

        let mut stsz = Vec::new();
        be32(&mut stsz, self.sample_size);
        be32(&mut stsz, n);
        let stsz = full_atom(b"stsz", 0, 0, &stsz);

        let mut co64 = Vec::new();
        be32(&mut co64, n);
        for o in &self.offsets {
            be64(&mut co64, *o);
        }
        let co64 = full_atom(b"co64", 0, 0, &co64);

        let stbl = atom(b"stbl", &[stsd, stts, stsc, stsz, co64].concat());
        let minf = atom(
            b"minf",
            &[vmhd, hdlr(b"dhlr", b"alis", b"DataHandler"), dinf, stbl].concat(),
        );
        let mdia = atom(
            b"mdia",
            &[mdhd, hdlr(b"mhlr", b"vide", b"VideoHandler"), minf].concat(),
        );
        let trak = atom(b"trak", &[tkhd, mdia].concat());
        atom(b"moov", &[mvhd, trak].concat())
    }

    fn stsd(&self) -> Vec<u8> {
        let mut e = Vec::new();
        e.extend_from_slice(&[0u8; 6]); // reserved
        be16(&mut e, 1); // data reference index
        be16(&mut e, 0); // version
        be16(&mut e, 0); // revision
        be32(&mut e, 0); // vendor
        be32(&mut e, 0); // temporal quality
        be32(&mut e, 0x0000_0200); // spatial quality (lossless)
        be16(&mut e, u16::try_from(self.width).unwrap_or(0));
        be16(&mut e, u16::try_from(self.height).unwrap_or(0));
        be32(&mut e, 0x0048_0000); // 72 dpi
        be32(&mut e, 0x0048_0000);
        be32(&mut e, 0); // data size
        be16(&mut e, 1); // frame count per sample
        let name = b"Uncompressed 10-bit 4:2:2";
        let mut cname = vec![u8::try_from(name.len()).unwrap_or(0)];
        cname.extend_from_slice(name);
        cname.resize(32, 0);
        e.extend_from_slice(&cname);
        be16(&mut e, 24); // depth
        be16(&mut e, 0xFFFF); // colour table id: none
        // Extensions.
        let mut colr = Vec::new();
        colr.extend_from_slice(b"nclx");
        be16(&mut colr, 1); // primaries BT.709
        be16(&mut colr, 1); // transfer BT.709
        be16(&mut colr, 1); // matrix BT.709
        colr.push(0); // full_range_flag = 0 (limited)
        e.extend_from_slice(&atom(b"colr", &colr));
        e.extend_from_slice(&atom(b"fiel", &[1, 0])); // progressive
        let mut pasp = Vec::new();
        be32(&mut pasp, 1);
        be32(&mut pasp, 1);
        e.extend_from_slice(&atom(b"pasp", &pasp));
        let entry = atom(b"v210", &e);
        let mut stsd = Vec::new();
        be32(&mut stsd, 1);
        stsd.extend_from_slice(&entry);
        full_atom(b"stsd", 0, 0, &stsd)
    }
}

/// Reads the top-level boxes of a file: `(type, size, offset)`.
#[allow(dead_code, reason = "used by tests and by card M1-05's verifier")]
pub fn top_level_boxes(bytes: &[u8]) -> Vec<([u8; 4], u64, u64)> {
    let mut out = Vec::new();
    let mut pos = 0usize;
    while pos + 8 <= bytes.len() {
        let size32 =
            u32::from_be_bytes([bytes[pos], bytes[pos + 1], bytes[pos + 2], bytes[pos + 3]]);
        let kind = [
            bytes[pos + 4],
            bytes[pos + 5],
            bytes[pos + 6],
            bytes[pos + 7],
        ];
        let size = if size32 == 1 && pos + 16 <= bytes.len() {
            u64::from_be_bytes([
                bytes[pos + 8],
                bytes[pos + 9],
                bytes[pos + 10],
                bytes[pos + 11],
                bytes[pos + 12],
                bytes[pos + 13],
                bytes[pos + 14],
                bytes[pos + 15],
            ])
        } else {
            u64::from(size32)
        };
        out.push((kind, size, pos as u64));
        if size < 8 {
            break;
        }
        pos = match usize::try_from(size).ok().and_then(|s| pos.checked_add(s)) {
            Some(p) => p,
            None => break,
        };
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_ftyp_mdat_moov_with_64_bit_sizes_and_offsets() {
        let dir = std::env::temp_dir().join(format!("notele-synth-mov-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("t.mov");
        let (w, h) = (48u32, 2u32);
        let mut m = MovWriter::create(&path, w, h).unwrap();
        let frame = vec![0xABu8; 128 * 2];
        m.write_frame(&frame).unwrap();
        m.write_frame(&frame).unwrap();
        assert!(m.write_frame(&frame[1..]).is_err());
        let size = m.finish().unwrap();
        let bytes = std::fs::read(&path).unwrap();
        assert_eq!(bytes.len() as u64, size);
        let boxes = top_level_boxes(&bytes);
        let kinds: Vec<&[u8; 4]> = boxes.iter().map(|(k, _, _)| k).collect();
        assert_eq!(kinds, vec![b"ftyp", b"mdat", b"moov"]);
        assert_eq!(boxes[1].1, 16 + 2 * 256);
        // The co64 offsets point at the frames.
        let moov_off = boxes[2].2 as usize;
        let moov = &bytes[moov_off..];
        let pos = moov.windows(4).position(|w| w == b"co64").unwrap();
        let count = u32::from_be_bytes(moov[pos + 8..pos + 12].try_into().unwrap());
        assert_eq!(count, 2);
        let off0 = u64::from_be_bytes(moov[pos + 12..pos + 20].try_into().unwrap());
        let off1 = u64::from_be_bytes(moov[pos + 20..pos + 28].try_into().unwrap());
        assert_eq!(off0, 20 + 16);
        assert_eq!(off1, off0 + 256);
        assert_eq!(&bytes[off0 as usize..off0 as usize + 4], &[0xAB; 4]);
        // stts: one entry of 2 samples x 1001 at timescale 60000.
        let pos = moov.windows(4).position(|w| w == b"stts").unwrap();
        assert_eq!(
            &moov[pos + 8..pos + 20],
            &[0, 0, 0, 1, 0, 0, 0, 2, 0, 0, 0x03, 0xE9]
        );
        let pos = moov.windows(4).position(|w| w == b"mdhd").unwrap();
        assert_eq!(&moov[pos + 16..pos + 20], &60000u32.to_be_bytes());
        // colr nclx 1/1/1 limited; fiel progressive; pasp 1:1; v210.
        assert!(moov.windows(4).any(|w| w == b"v210"));
        let pos = moov.windows(4).position(|w| w == b"colr").unwrap();
        assert_eq!(&moov[pos + 4..pos + 15], b"nclx\0\x01\0\x01\0\x01\0");
        let pos = moov.windows(4).position(|w| w == b"fiel").unwrap();
        assert_eq!(&moov[pos + 4..pos + 6], &[1, 0]);
        // Deterministic: a second file is byte-identical.
        let path2 = dir.join("t2.mov");
        let mut m2 = MovWriter::create(&path2, w, h).unwrap();
        m2.write_frame(&frame).unwrap();
        m2.write_frame(&frame).unwrap();
        m2.finish().unwrap();
        assert_eq!(bytes, std::fs::read(&path2).unwrap());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
