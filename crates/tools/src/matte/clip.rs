//! Frame sources for the matte tools (D-027 item 8).
//!
//! - A **synthetic clip directory** (`clip.json` with `format =
//!   "notele-synth"`, D-022) is read natively: the QuickTime box structure
//!   the synth writer produces (`moov/trak/mdia/minf/stbl` with `stsz` and
//!   `co64` or `stco`, one sample per chunk, codec `v210`) gives each
//!   frame's offset; the v210 bytes are unpacked to `Planar16`, and every
//!   decoded frame's FNV-1a 64 is checked against `truth.jsonl`
//!   (`planar16_fnv1a64`): a mismatch is an integrity failure, never
//!   ignored. The directory also gives the truth camera per frame, the
//!   exact matte and the occluder specification.
//! - **Any other clip or file** is decoded with the FFmpeg CLI as a child
//!   process to raw `yuv422p10le` (D-009: never linked). A missing
//!   `ffmpeg` or `ffprobe` is an error with the bootstrap pointer, never a
//!   skip.

use crate::synth::colour::{self, Planar};
use crate::synth::fileio;
use crate::synth::truth;
use notele_core::camera::{CameraModel, CameraPose, LensProfile};
use notele_core::field::{FieldExtent, SurfaceModel};
use notele_core::geometry::SurfacePoint;
use serde_json::Value;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// Frame-sample table of a QuickTime file: one sample per chunk.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MovTable {
    pub width: u32,
    pub height: u32,
    pub sample_size: u32,
    pub offsets: Vec<u64>,
}

fn be32(b: &[u8], o: usize) -> Option<u32> {
    b.get(o..o + 4)
        .map(|s| u32::from_be_bytes([s[0], s[1], s[2], s[3]]))
}

fn be64(b: &[u8], o: usize) -> Option<u64> {
    b.get(o..o + 8)
        .map(|s| u64::from_be_bytes([s[0], s[1], s[2], s[3], s[4], s[5], s[6], s[7]]))
}

fn be16(b: &[u8], o: usize) -> Option<u16> {
    b.get(o..o + 2).map(|s| u16::from_be_bytes([s[0], s[1]]))
}

/// Child boxes of a container's payload: `(type, payload)`.
fn children(payload: &[u8]) -> Vec<([u8; 4], &[u8])> {
    let mut out = Vec::new();
    let mut pos = 0usize;
    while pos + 8 <= payload.len() {
        let Some(size32) = be32(payload, pos) else {
            break;
        };
        let kind = [
            payload[pos + 4],
            payload[pos + 5],
            payload[pos + 6],
            payload[pos + 7],
        ];
        let (size, header) = if size32 == 1 {
            match be64(payload, pos + 8) {
                Some(s) => (s, 16usize),
                None => break,
            }
        } else if size32 == 0 {
            ((payload.len() - pos) as u64, 8)
        } else {
            (u64::from(size32), 8)
        };
        let Ok(size) = usize::try_from(size) else {
            break;
        };
        if size < header || pos + size > payload.len() {
            break;
        }
        out.push((kind, &payload[pos + header..pos + size]));
        pos += size;
    }
    out
}

fn child<'a>(payload: &'a [u8], kind: &[u8; 4]) -> Option<&'a [u8]> {
    children(payload)
        .into_iter()
        .find(|(k, _)| k == kind)
        .map(|(_, p)| p)
}

/// Parses the sample table of a one-track v210 QuickTime file.
pub fn mov_table(path: &Path) -> Result<MovTable, String> {
    let err = |e: &dyn std::fmt::Display| format!("{}: {e}", path.display());
    let mut f = std::fs::File::open(path).map_err(|e| err(&e))?;
    let len = f.metadata().map_err(|e| err(&e))?.len();
    let mut pos = 0u64;
    let mut moov: Option<Vec<u8>> = None;
    let mut mdat_seen = false;
    while pos + 8 <= len {
        f.seek(SeekFrom::Start(pos)).map_err(|e| err(&e))?;
        let mut hdr = [0u8; 16];
        f.read_exact(&mut hdr[..8]).map_err(|e| err(&e))?;
        let size32 = u32::from_be_bytes([hdr[0], hdr[1], hdr[2], hdr[3]]);
        let kind = [hdr[4], hdr[5], hdr[6], hdr[7]];
        let (size, header) = if size32 == 1 {
            f.read_exact(&mut hdr[8..16]).map_err(|e| err(&e))?;
            (
                u64::from_be_bytes([
                    hdr[8], hdr[9], hdr[10], hdr[11], hdr[12], hdr[13], hdr[14], hdr[15],
                ]),
                16u64,
            )
        } else if size32 == 0 {
            (len - pos, 8)
        } else {
            (u64::from(size32), 8)
        };
        if size < header || pos + size > len {
            return Err(format!(
                "{}: box {:?} at {pos} has size {size}, beyond the file",
                path.display(),
                String::from_utf8_lossy(&kind)
            ));
        }
        if &kind == b"mdat" {
            mdat_seen = true;
        }
        if &kind == b"moov" {
            let n = usize::try_from(size - header).map_err(|e| err(&e))?;
            if n > 64 << 20 {
                return Err(format!(
                    "{}: moov of {n} bytes is too large",
                    path.display()
                ));
            }
            let mut buf = vec![0u8; n];
            f.read_exact(&mut buf).map_err(|e| err(&e))?;
            moov = Some(buf);
        }
        pos += size;
    }
    let moov = moov.ok_or_else(|| format!("{}: no moov box", path.display()))?;
    if !mdat_seen {
        return Err(format!("{}: no mdat box", path.display()));
    }
    let trak = child(&moov, b"trak").ok_or_else(|| format!("{}: no trak", path.display()))?;
    let stbl = child(trak, b"mdia")
        .and_then(|m| child(m, b"minf"))
        .and_then(|m| child(m, b"stbl"))
        .ok_or_else(|| format!("{}: no stbl", path.display()))?;
    // stsd: full box, entry count, then the sample entry (v210).
    let stsd = child(stbl, b"stsd").ok_or_else(|| format!("{}: no stsd", path.display()))?;
    let entries = children(stsd.get(8..).unwrap_or(&[]));
    let (codec, sample_entry) = entries
        .first()
        .ok_or_else(|| format!("{}: empty stsd", path.display()))?;
    if codec != b"v210" {
        return Err(format!(
            "{}: codec {:?}, only v210 is read natively (other files go through ffmpeg)",
            path.display(),
            String::from_utf8_lossy(codec)
        ));
    }
    let width = u32::from(be16(sample_entry, 24).unwrap_or(0));
    let height = u32::from(be16(sample_entry, 26).unwrap_or(0));
    if width == 0 || height == 0 {
        return Err(format!("{}: stsd has no picture size", path.display()));
    }
    let stsc = child(stbl, b"stsc").ok_or_else(|| format!("{}: no stsc", path.display()))?;
    let stsc_count = be32(stsc, 4).unwrap_or(0);
    if stsc_count != 1 || be32(stsc, 12) != Some(1) {
        return Err(format!(
            "{}: stsc is not one sample per chunk; unsupported layout",
            path.display()
        ));
    }
    let stsz = child(stbl, b"stsz").ok_or_else(|| format!("{}: no stsz", path.display()))?;
    let sample_size = be32(stsz, 4).unwrap_or(0);
    let count = be32(stsz, 8).unwrap_or(0) as usize;
    if sample_size == 0 {
        return Err(format!(
            "{}: variable sample sizes; unsupported layout",
            path.display()
        ));
    }
    let want = colour::v210_row_bytes(width) * height as usize;
    if sample_size as usize != want {
        return Err(format!(
            "{}: sample size {sample_size} is not {want} ({width}x{height} v210)",
            path.display()
        ));
    }
    let mut offsets = Vec::with_capacity(count);
    if let Some(co64) = child(stbl, b"co64") {
        let n = be32(co64, 4).unwrap_or(0) as usize;
        for i in 0..n {
            offsets.push(
                be64(co64, 8 + 8 * i).ok_or_else(|| format!("{}: short co64", path.display()))?,
            );
        }
    } else if let Some(stco) = child(stbl, b"stco") {
        let n = be32(stco, 4).unwrap_or(0) as usize;
        for i in 0..n {
            offsets.push(u64::from(
                be32(stco, 8 + 4 * i).ok_or_else(|| format!("{}: short stco", path.display()))?,
            ));
        }
    } else {
        return Err(format!("{}: no co64 or stco", path.display()));
    }
    if offsets.len() != count {
        return Err(format!(
            "{}: {} chunk offsets for {count} samples",
            path.display(),
            offsets.len()
        ));
    }
    if offsets.iter().any(|o| {
        o.checked_add(u64::from(sample_size))
            .is_none_or(|e| e > len)
    }) {
        return Err(format!("{}: a sample lies beyond the file", path.display()));
    }
    Ok(MovTable {
        width,
        height,
        sample_size,
        offsets,
    })
}

/// A camera of one truth frame, built from the recorded mount, pose and
/// distortion plus the clip's optics.
fn camera_from_truth(line: &Value, optics: &LensProfile) -> Option<CameraModel> {
    let mount = truth::mount_from_json(line.get("mount")?)?;
    let ptz = truth::ptz_from_json(line.get("ptz")?)?;
    let distortion = truth::distortion_from_json(line.get("distortion")?)?;
    Some(CameraModel {
        mount,
        raster: optics.raster,
        principal_point: optics.principal_point,
        max_valid_radius: optics.max_valid_radius,
        pose: CameraPose { ptz, distortion },
    })
}

/// One generic upright occluder as `clip.json` describes it (D-022): a
/// capsule body of `body_radius_m` up to `shoulder_height_m`, a sphere head
/// of `head_radius_m` above it, solid colours.
#[derive(Clone, Debug, PartialEq)]
pub struct OccluderShape {
    pub id: u64,
    pub body_radius_m: f64,
    pub shoulder_height_m: f64,
    pub head_radius_m: f64,
    pub body_rgb: [f64; 3],
    pub head_rgb: [f64; 3],
}

fn rgb_of(v: &Value) -> Option<[f64; 3]> {
    let a = v.as_array()?;
    Some([
        a.first()?.as_f64()?,
        a.get(1)?.as_f64()?,
        a.get(2)?.as_f64()?,
    ])
}

/// A synthetic clip directory opened for reading.
pub struct SynthClip {
    pub dir: PathBuf,
    pub clip: Value,
    pub table: MovTable,
    pub frames: u32,
    pub optics: LensProfile,
    pub surface: SurfaceModel,
    pub extent: FieldExtent,
    pub occluders: Vec<OccluderShape>,
    truth_lines: Vec<String>,
    mov: std::fs::File,
}

/// Whether `dir` is a synthetic clip directory.
pub fn is_synth_clip(dir: &Path) -> bool {
    let p = dir.join("clip.json");
    p.is_file()
        && std::fs::read_to_string(&p)
            .ok()
            .and_then(|t| serde_json::from_str::<Value>(&t).ok())
            .is_some_and(|v| v["format"] == truth::FORMAT)
}

impl SynthClip {
    pub fn open(dir: &Path) -> Result<SynthClip, String> {
        let cj = dir.join("clip.json");
        let text = std::fs::read_to_string(&cj).map_err(|e| format!("{}: {e}", cj.display()))?;
        let clip: Value =
            serde_json::from_str(&text).map_err(|e| format!("{}: {e}", cj.display()))?;
        if clip["format"] != truth::FORMAT {
            return Err(format!(
                "{}: not a {} clip (format {})",
                cj.display(),
                truth::FORMAT,
                clip["format"]
            ));
        }
        if clip["format_version"] != truth::FORMAT_VERSION {
            return Err(format!(
                "{}: format_version {} (this build reads {})",
                cj.display(),
                clip["format_version"],
                truth::FORMAT_VERSION
            ));
        }
        let frames = u32::try_from(clip["frames"].as_u64().unwrap_or(0))
            .map_err(|_| format!("{}: bad frame count", cj.display()))?;
        let mov_path = dir.join("clip.mov");
        let table = mov_table(&mov_path)?;
        if table.offsets.len() != frames as usize {
            return Err(format!(
                "{}: {} samples in clip.mov, clip.json says {frames} frames",
                dir.display(),
                table.offsets.len()
            ));
        }
        let optics = truth::optics_from_json(&clip["optics"])
            .ok_or_else(|| format!("{}: unreadable optics", cj.display()))?;
        if optics.raster.width != table.width || optics.raster.height != table.height {
            return Err(format!(
                "{}: optics raster {}x{} differs from the movie's {}x{}",
                cj.display(),
                optics.raster.width,
                optics.raster.height,
                table.width,
                table.height
            ));
        }
        let surface = surface_from_json(&clip["surface"])
            .ok_or_else(|| format!("{}: unreadable surface", cj.display()))?;
        let e = &clip["field"]["extent"];
        let extent = FieldExtent {
            x_min_m: e["x_min_m"].as_f64().unwrap_or(f64::NAN),
            x_max_m: e["x_max_m"].as_f64().unwrap_or(f64::NAN),
            y_min_m: e["y_min_m"].as_f64().unwrap_or(f64::NAN),
            y_max_m: e["y_max_m"].as_f64().unwrap_or(f64::NAN),
        };
        extent
            .check()
            .map_err(|e| format!("{}: field extent: {e}", cj.display()))?;
        let occluders = clip["occluders"]
            .as_array()
            .map(|a| {
                a.iter()
                    .filter_map(|o| {
                        Some(OccluderShape {
                            id: o["id"].as_u64()?,
                            body_radius_m: o["body_radius_m"].as_f64()?,
                            shoulder_height_m: o["shoulder_height_m"].as_f64()?,
                            head_radius_m: o["head_radius_m"].as_f64()?,
                            body_rgb: rgb_of(&o["body_rgb"])?,
                            head_rgb: rgb_of(&o["head_rgb"])?,
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
        let tp = dir.join("truth.jsonl");
        let truth_text =
            std::fs::read_to_string(&tp).map_err(|e| format!("{}: {e}", tp.display()))?;
        let truth_lines: Vec<String> = truth_text.lines().map(str::to_owned).collect();
        let mov =
            std::fs::File::open(&mov_path).map_err(|e| format!("{}: {e}", mov_path.display()))?;
        Ok(SynthClip {
            dir: dir.to_path_buf(),
            clip,
            table,
            frames,
            optics,
            surface,
            extent,
            occluders,
            truth_lines,
            mov,
        })
    }

    pub fn width(&self) -> u32 {
        self.table.width
    }

    pub fn height(&self) -> u32 {
        self.table.height
    }

    /// The `truth.jsonl` line of frame `n`.
    pub fn truth(&self, n: u32) -> Result<Value, String> {
        let line = self.truth_lines.get(n as usize).ok_or_else(|| {
            format!(
                "{}: truth.jsonl has no line for frame {n}",
                self.dir.display()
            )
        })?;
        let v: Value = serde_json::from_str(line)
            .map_err(|e| format!("{}: truth.jsonl frame {n}: {e}", self.dir.display()))?;
        if v["frame"].as_u64() != Some(u64::from(n)) {
            return Err(format!(
                "{}: truth.jsonl line {n} is frame {}",
                self.dir.display(),
                v["frame"]
            ));
        }
        Ok(v)
    }

    /// The optics in use at `t_s` (the extender, when the shot has one,
    /// scales the focal lengths once it is in).
    pub fn optics_at(&self, t_s: f64) -> LensProfile {
        let ext = &self.clip["shot"]["extender"];
        match (ext["t_s"].as_f64(), ext["factor"].as_f64()) {
            (Some(t0), Some(factor)) if t_s >= t0 => {
                let mut o = self.optics.clone();
                for s in &mut o.samples {
                    s.focal_px *= factor;
                }
                o.focal_range_px = (o.focal_range_px.0 * factor, o.focal_range_px.1 * factor);
                o
            }
            _ => self.optics.clone(),
        }
    }

    /// The truth camera of frame `n` from its truth line.
    pub fn camera(&self, line: &Value) -> Option<CameraModel> {
        let t_s = line["t_s"].as_f64()?;
        camera_from_truth(line, &self.optics_at(t_s))
    }

    /// Reads frame `n` natively and checks its hash against the truth
    /// line. `Err` on a read failure; `Ok((planar, hash_ok))`.
    pub fn read_frame(&mut self, n: u32, line: &Value) -> Result<(Planar, bool), String> {
        let off = *self
            .table
            .offsets
            .get(n as usize)
            .ok_or_else(|| format!("{}: no sample {n}", self.dir.display()))?;
        let mut bytes = vec![0u8; self.table.sample_size as usize];
        self.mov
            .seek(SeekFrom::Start(off))
            .and_then(|_| self.mov.read_exact(&mut bytes))
            .map_err(|e| format!("{}: clip.mov frame {n}: {e}", self.dir.display()))?;
        let planar = colour::unpack_v210(&bytes, self.table.width, self.table.height)
            .ok_or_else(|| format!("{}: frame {n}: short v210 sample", self.dir.display()))?;
        let want = line["planar16_fnv1a64"].as_str().unwrap_or_default();
        let got = format!("{:016x}", planar.fnv1a64());
        Ok((planar, got == want))
    }

    /// The exact matte of frame `n` (`matte/NNNNNN.pgm`, P5, maxval 65535,
    /// big-endian), checked to be the picture size.
    pub fn matte(&self, n: u32) -> Result<Vec<u16>, String> {
        let p = self.dir.join(format!("matte/{n:06}.pgm"));
        read_pgm16(&p, self.table.width, self.table.height)
    }

    /// Whether the clip has a reflection mask (`clip.json` `reflection`,
    /// court clips; D-038 d).
    pub fn has_reflection(&self) -> bool {
        self.dir.join("reflection").is_dir()
    }

    /// The reflection mask of frame `n` (`reflection/NNNNNN.pgm`, same
    /// format as the matte), checked to be the picture size.
    pub fn reflection(&self, n: u32) -> Result<Vec<u16>, String> {
        let p = self.dir.join(format!("reflection/{n:06}.pgm"));
        read_pgm16(&p, self.table.width, self.table.height)
    }
}

/// The surface model of a `clip.json`.
pub fn surface_from_json(v: &Value) -> Option<SurfaceModel> {
    match v["model"].as_str()? {
        "flat" => Some(SurfaceModel::Flat),
        "crown" => Some(SurfaceModel::Crown(notele_core::field::CrownProfile {
            crown_height_m: v["crown_height_m"].as_f64()?,
            half_width_m: v["half_width_m"].as_f64()?,
        })),
        "grid" => Some(SurfaceModel::Grid(notele_core::field::SurveyGrid {
            origin: SurfacePoint::new(v["origin"]["x_m"].as_f64()?, v["origin"]["y_m"].as_f64()?),
            spacing_x_m: v["spacing_x_m"].as_f64()?,
            spacing_y_m: v["spacing_y_m"].as_f64()?,
            nodes_x: u32::try_from(v["nodes_x"].as_u64()?).ok()?,
            nodes_y: u32::try_from(v["nodes_y"].as_u64()?).ok()?,
            heights_m: v["heights_m"]
                .as_array()?
                .iter()
                .map(Value::as_f64)
                .collect::<Option<Vec<_>>>()?,
        })),
        _ => None,
    }
}

/// Reads a binary 16-bit PGM of exactly `width` x `height`.
pub fn read_pgm16(path: &Path, width: u32, height: u32) -> Result<Vec<u16>, String> {
    let bytes = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
    // Header: "P5\n<w> <h>\n<maxval>\n" (the synth writer's form; whitespace
    // is read generally).
    let mut fields = Vec::new();
    let mut pos = 0usize;
    while fields.len() < 4 && pos < bytes.len() {
        while pos < bytes.len() && bytes[pos].is_ascii_whitespace() {
            pos += 1;
        }
        let start = pos;
        while pos < bytes.len() && !bytes[pos].is_ascii_whitespace() {
            pos += 1;
        }
        fields.push(String::from_utf8_lossy(&bytes[start..pos]).into_owned());
    }
    // One whitespace byte separates the header from the data.
    pos += 1;
    let bad = |what: &str| format!("{}: {what}", path.display());
    if fields.len() != 4 || fields[0] != "P5" {
        return Err(bad("not a binary PGM"));
    }
    let w: u32 = fields[1].parse().map_err(|_| bad("bad width"))?;
    let h: u32 = fields[2].parse().map_err(|_| bad("bad height"))?;
    if fields[3] != "65535" {
        return Err(bad("maxval is not 65535"));
    }
    if w != width || h != height {
        return Err(format!(
            "{}: matte is {w}x{h}, the picture is {width}x{height}",
            path.display()
        ));
    }
    let n = w as usize * h as usize;
    let data = bytes
        .get(pos..pos + 2 * n)
        .ok_or_else(|| bad("short matte data"))?;
    Ok(data
        .as_chunks::<2>()
        .0
        .iter()
        .map(|b| u16::from_be_bytes(*b))
        .collect())
}

// ---- FFmpeg-decoded files ---------------------------------------------------

/// Any other clip file, decoded frame by frame by the FFmpeg CLI.
pub struct FfmpegClip {
    pub path: PathBuf,
    pub width: u32,
    pub height: u32,
    pub frames: u32,
}

impl FfmpegClip {
    /// Probes the file (`ffprobe`, counting frames). Any format FFmpeg can
    /// decode; the picture is converted to `yuv422p10le` on the way out.
    pub fn open(path: &Path) -> Result<FfmpegClip, String> {
        let p = fileio::ffprobe(path)?;
        if p.width == 0 || p.height == 0 || p.nb_read_frames == 0 {
            return Err(format!(
                "{}: ffprobe found no decodable video ({}x{}, {} frames)",
                path.display(),
                p.width,
                p.height,
                p.nb_read_frames
            ));
        }
        Ok(FfmpegClip {
            path: path.to_path_buf(),
            width: u32::try_from(p.width).map_err(|e| e.to_string())?,
            height: u32::try_from(p.height).map_err(|e| e.to_string())?,
            frames: u32::try_from(p.nb_read_frames).map_err(|e| e.to_string())?,
        })
    }

    /// Decodes frame `n` to `Planar16`.
    pub fn read_frame(&self, n: u32) -> Result<Planar, String> {
        if n >= self.frames {
            return Err(format!(
                "{}: frame {n} is beyond the {} frames",
                self.path.display(),
                self.frames
            ));
        }
        let out = Command::new("ffmpeg")
            .args(["-v", "error", "-nostdin", "-i"])
            .arg(&self.path)
            .args([
                "-vf",
                &format!("select=eq(n\\,{n})"),
                "-frames:v",
                "1",
                "-f",
                "rawvideo",
                "-pix_fmt",
                "yuv422p10le",
                "-",
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .output()
            .map_err(|e| {
                if e.kind() == std::io::ErrorKind::NotFound {
                    fileio::FFMPEG_MISSING.to_owned()
                } else {
                    format!("running ffmpeg: {e}")
                }
            })?;
        if !out.status.success() {
            return Err(format!(
                "ffmpeg failed ({}): {}",
                out.status,
                String::from_utf8_lossy(&out.stderr).trim()
            ));
        }
        let want = Planar::byte_len(self.width, self.height);
        if out.stdout.len() != want {
            return Err(format!(
                "{}: frame {n}: ffmpeg gave {} bytes, expected {want}",
                self.path.display(),
                out.stdout.len()
            ));
        }
        planar_from_bytes(&out.stdout, self.width, self.height)
            .ok_or_else(|| format!("{}: frame {n}: short decode", self.path.display()))
    }
}

/// `yuv422p10le` bytes to a `Planar` frame.
pub fn planar_from_bytes(bytes: &[u8], width: u32, height: u32) -> Option<Planar> {
    let (w, h) = (width as usize, height as usize);
    let n_y = w * h;
    let n_c = w / 2 * h;
    if bytes.len() < 2 * (n_y + 2 * n_c) {
        return None;
    }
    let read = |off: usize, n: usize| -> Vec<u16> {
        bytes[2 * off..2 * (off + n)]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|b| u16::from_le_bytes(*b))
            .collect()
    };
    Some(Planar {
        width,
        height,
        y: read(0, n_y),
        cb: read(n_y, n_c),
        cr: read(n_y + n_c, n_c),
    })
}

/// A frame source of either kind.
pub enum ClipSource {
    Synth(Box<SynthClip>),
    Ffmpeg(FfmpegClip),
}

impl ClipSource {
    /// A synthetic clip directory, the `clip.mov` inside one (read as its
    /// directory), or any other file through FFmpeg.
    pub fn open(path: &Path) -> Result<ClipSource, String> {
        if path.is_dir() {
            if is_synth_clip(path) {
                return Ok(ClipSource::Synth(Box::new(SynthClip::open(path)?)));
            }
            return Err(format!(
                "{}: a directory without a notele-synth clip.json",
                path.display()
            ));
        }
        if !path.is_file() {
            return Err(format!("{}: no such file or directory", path.display()));
        }
        if let Some(dir) = path.parent()
            && path.file_name().is_some_and(|n| n == "clip.mov")
            && is_synth_clip(dir)
        {
            return Ok(ClipSource::Synth(Box::new(SynthClip::open(dir)?)));
        }
        Ok(ClipSource::Ffmpeg(FfmpegClip::open(path)?))
    }

    pub fn frames(&self) -> u32 {
        match self {
            ClipSource::Synth(s) => s.frames,
            ClipSource::Ffmpeg(f) => f.frames,
        }
    }

    pub fn size(&self) -> (u32, u32) {
        match self {
            ClipSource::Synth(s) => (s.width(), s.height()),
            ClipSource::Ffmpeg(f) => (f.width, f.height),
        }
    }

    pub fn describe(&self) -> String {
        match self {
            ClipSource::Synth(s) => format!("{} (synthetic clip, read natively)", s.dir.display()),
            ClipSource::Ffmpeg(f) => format!("{} (decoded by the ffmpeg CLI)", f.path.display()),
        }
    }

    /// Frame `n`. For a synthetic clip the decoded frame's hash is checked
    /// against `truth.jsonl`; a mismatch is an error.
    pub fn read_frame(&mut self, n: u32) -> Result<Planar, String> {
        match self {
            ClipSource::Synth(s) => {
                let line = s.truth(n)?;
                let (p, ok) = s.read_frame(n, &line)?;
                if !ok {
                    return Err(format!(
                        "{}: frame {n}: hash mismatch (decoded frame differs from truth.jsonl)",
                        s.dir.display()
                    ));
                }
                Ok(p)
            }
            ClipSource::Ffmpeg(f) => f.read_frame(n),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::synth::mov::MovWriter;

    #[test]
    fn mov_table_reads_the_writers_structure() {
        let dir = std::env::temp_dir().join(format!("notele-matte-clip-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("t.mov");
        let (w, h) = (48u32, 2u32);
        let mut m = MovWriter::create(&path, w, h).unwrap();
        let frame_a = vec![0x11u8; 256];
        let frame_b = vec![0x22u8; 256];
        m.write_frame(&frame_a).unwrap();
        m.write_frame(&frame_b).unwrap();
        m.finish().unwrap();
        let t = mov_table(&path).unwrap();
        assert_eq!((t.width, t.height, t.sample_size), (48, 2, 256));
        assert_eq!(t.offsets, vec![36, 292]);
        let bytes = std::fs::read(&path).unwrap();
        assert_eq!(&bytes[36..40], &[0x11; 4]);
        assert_eq!(&bytes[292..296], &[0x22; 4]);
        // A truncated file is refused.
        std::fs::write(dir.join("short.mov"), &bytes[..300]).unwrap();
        assert!(mov_table(&dir.join("short.mov")).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn pgm16_reader() {
        let dir = std::env::temp_dir().join(format!("notele-matte-pgm-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("m.pgm");
        let m = [0.0, 0.5, 1.0, 0.25];
        crate::synth::write_matte_pgm(&p, &m, 2, 2).unwrap();
        let v = read_pgm16(&p, 2, 2).unwrap();
        assert_eq!(v, vec![0, 32768, 65535, 16384]);
        assert!(read_pgm16(&p, 2, 3).is_err());
        std::fs::write(&p, b"P6\n2 2\n255\n").unwrap();
        assert!(read_pgm16(&p, 2, 2).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn planar_bytes_round_trip() {
        let p = Planar {
            width: 4,
            height: 2,
            y: (0..8).map(|i| i * 100).collect(),
            cb: vec![1, 2, 3, 4],
            cr: vec![5, 6, 7, 8],
        };
        let b = p.to_bytes();
        assert_eq!(planar_from_bytes(&b, 4, 2).unwrap(), p);
        assert!(planar_from_bytes(&b[..10], 4, 2).is_none());
        assert!(ClipSource::open(Path::new("/nonexistent/notele")).is_err());
    }

    #[test]
    fn surface_json() {
        let flat = serde_json::json!({ "model": "flat" });
        assert_eq!(surface_from_json(&flat), Some(SurfaceModel::Flat));
        let crown =
            serde_json::json!({ "model": "crown", "crown_height_m": 0.3, "half_width_m": 24.0 });
        assert!(matches!(
            surface_from_json(&crown),
            Some(SurfaceModel::Crown(_))
        ));
        assert_eq!(
            surface_from_json(&serde_json::json!({ "model": "x" })),
            None
        );
    }
}
