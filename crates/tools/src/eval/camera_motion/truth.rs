//! The ground truth of a `synth motion` clip for `eval camera-motion`
//! (card MB-06a): the shot is rebuilt from `clip.json` (the model with
//! every value used, the seed, the raster) exactly as the generator built
//! it, and every frame's recorded pose in `truth.jsonl` must equal the
//! rebuilt one bit for bit, or the report stops (exit 2). The rebuilt shot
//! then gives the true image motion between any two frames on any points:
//! the shutter-mean positions of each point's scene ray in both frames,
//! each moved by its frame's shimmer (content at `q` shows scene `q + d(q)`,
//! so content imaged at `p` sits at about `p - d(p)`).

use super::segment;
use crate::synth::motion::clip::{build_spec, sim_from_json, subframe_cameras};
use crate::synth::motion::model::OpcamModel;
use crate::synth::motion::similarity::Similarity;
use crate::synth::motion::track::{Phase, Track};
use crate::synth::shot::{ShotSpec, frame_time_s};
use notele_core::camera::{CameraModel, Projection};
use notele_core::geometry::{ImagePoint, ImageSize};
use serde_json::Value;
use std::io::BufRead;
use std::path::{Path, PathBuf};

/// A truth frame is "not registrable" for the labelling when its image
/// moves more than this during the shutter (1080p px): the measured frame
/// is a smear.
pub const BLUR_UNREGISTERED_PX: f64 = 40.0;

/// One `truth.jsonl` frame, as the report uses it.
#[derive(Clone, Debug, PartialEq)]
pub struct FrameTruth {
    pub t: f64,
    pub label: String,
    pub phase: String,
    pub hand: Option<String>,
    pub in_cut: bool,
    pub shake_px: [f64; 2],
    pub shimmer_rms: Option<f64>,
    /// The shimmer's global translation (its similarity's pan and tilt on
    /// the truth grid), px: global image motion the report sees too.
    pub shimmer_shift: [f64; 2],
    pub vs0: Option<Similarity>,
    pub ft_per_px: f64,
    /// A ballpark clip's compressed game time since the references, s
    /// (card MB-03a: `light.time_since_references_s`); `None` elsewhere.
    pub since_refs_s: Option<f64>,
}

/// A synth clip's truth.
pub struct ClipTruth {
    pub dir: PathBuf,
    pub spec: ShotSpec,
    pub model: OpcamModel,
    pub seed: u64,
    pub frames: Vec<FrameTruth>,
}

fn read_json(p: &Path) -> Result<Value, String> {
    let t = std::fs::read_to_string(p).map_err(|e| format!("{}: {e}", p.display()))?;
    serde_json::from_str(&t).map_err(|e| format!("{}: {e}", p.display()))
}

impl ClipTruth {
    /// Whether `dir` holds a `synth motion` clip.
    pub fn is_clip(dir: &Path) -> bool {
        read_json(&dir.join("clip.json")).is_ok_and(|v| v.get("opcam").is_some())
    }

    pub fn load(dir: &Path) -> Result<ClipTruth, String> {
        let clip = read_json(&dir.join("clip.json"))?;
        let op = clip
            .get("opcam")
            .ok_or_else(|| format!("{}: clip.json has no opcam block", dir.display()))?;
        if clip["label"] != "synthetic" {
            return Err(format!(
                "{}: clip.json is not labelled synthetic",
                dir.display()
            ));
        }
        let model = OpcamModel::from_json(&op["model"])?;
        let seed = op["seed"]
            .as_u64()
            .ok_or_else(|| format!("{}: clip.json opcam.seed", dir.display()))?;
        let raster = ImageSize {
            width: clip["video"]["width"].as_u64().unwrap_or(0) as u32,
            height: clip["video"]["height"].as_u64().unwrap_or(0) as u32,
        };
        let occluders = op["occluders"].as_u64().unwrap_or(0) as u32;
        let spec = if let Some(bp) = clip.get("ballpark") {
            // A ballpark clip (card MB-03a): rebuilt from its recipe.
            let r = crate::synth::ballpark::clip::Recipe::from_json(&bp["recipe"])
                .map_err(|e| format!("{}: {e}", dir.display()))?;
            crate::synth::ballpark::clip::build(&r)?.spec
        } else {
            let preset = model
                .choice("geometry.preset")
                .and_then(Value::as_str)
                .unwrap_or("ncaa")
                .to_owned();
            let (_, sref) = crate::synth::resolve_preset_with(&preset, &[])?;
            let sport = crate::synth::load_sport(&sref)?;
            build_spec(&model, seed, raster, occluders, &sport)?.0
        };
        let file = dir.join("truth.jsonl");
        let f = std::fs::File::open(&file).map_err(|e| format!("{}: {e}", file.display()))?;
        let mut frames = Vec::new();
        for (n, line) in std::io::BufReader::new(f).lines().enumerate() {
            let line = line.map_err(|e| format!("{}: {e}", file.display()))?;
            let v: Value =
                serde_json::from_str(&line).map_err(|e| format!("{}: {e}", file.display()))?;
            let t = frame_time_s(n as u32);
            let p = spec.ptz_at(t);
            let rec = &v["ptz"];
            let same = [
                (rec["pan_rad"].as_f64(), p.pan_rad),
                (rec["tilt_rad"].as_f64(), p.tilt_rad),
                (rec["focal_px"].as_f64(), p.focal_px),
            ]
            .iter()
            .all(|(a, b)| a.is_some_and(|a| a.to_bits() == b.to_bits()));
            if !same {
                return Err(format!(
                    "{}: frame {n}: the rebuilt shot's pose differs from truth.jsonl (the clip does not rebuild from clip.json)",
                    dir.display()
                ));
            }
            let o = &v["opcam"];
            frames.push(FrameTruth {
                t,
                label: o["label"].as_str().unwrap_or("").to_owned(),
                phase: o["phase"].as_str().unwrap_or("").to_owned(),
                hand: o["hand"].as_str().map(str::to_owned),
                in_cut: o["in_cut"].as_bool().unwrap_or(false),
                shake_px: [
                    o["shake_px"][0].as_f64().unwrap_or(0.0),
                    o["shake_px"][1].as_f64().unwrap_or(0.0),
                ],
                shimmer_rms: o["shimmer"]["rms_px"].as_f64(),
                shimmer_shift: [
                    o["shimmer"]["similarity"]["pan_px"].as_f64().unwrap_or(0.0),
                    o["shimmer"]["similarity"]["tilt_px"]
                        .as_f64()
                        .unwrap_or(0.0),
                ],
                vs0: sim_from_json(&o["motion_vs_frame0"]),
                ft_per_px: o["plate_ft_per_px"].as_f64().unwrap_or(f64::NAN),
                since_refs_s: v["light"]["time_since_references_s"].as_f64(),
            });
        }
        if frames.len() as u32 != spec.frames {
            return Err(format!(
                "{}: truth.jsonl has {} frames, the shot {}",
                dir.display(),
                frames.len(),
                spec.frames
            ));
        }
        Ok(ClipTruth {
            dir: dir.to_path_buf(),
            spec,
            model,
            seed,
            frames,
        })
    }

    pub fn track(&self) -> Option<&Track> {
        self.spec.opcam.as_deref()
    }

    /// The true image motion of frame `n` against frame `r` on `points`
    /// (1080p px in frame `r`), shutter and shimmer included, fitted with
    /// `weights` per point (the measurement's own, so the shimmer's part is
    /// projected as the measurement projects it) or unweighted. The shimmer
    /// at a point is its mean over a `window` px square about it on 5 x 5
    /// sub-cells, each axis weighted by `cells[point][cell]` (the patch's
    /// gradient energy along that axis: a patch measures the field where
    /// its texture is), or its value at the point for a window of 0.
    pub fn motion(
        &self,
        n: u32,
        r: u32,
        points: &[(f64, f64)],
        weights: Option<&[[f64; 3]]>,
        window: f64,
        cells: Option<&[[[f64; 2]; 25]]>,
    ) -> Option<Similarity> {
        let track = self.track()?;
        let k = f64::from(self.spec.raster.width) / 1920.0;
        let cam_r = self.spec.camera_at(frame_time_s(r))?;
        let subs_r = subframe_cameras(&self.spec, r);
        let subs_n = subframe_cameras(&self.spec, n);
        let (tr, tn) = (frame_time_s(r), frame_time_s(n));
        let mean = |subs: &[CameraModel], x: notele_core::geometry::FieldPoint| {
            let (mut su, mut sv) = (0.0, 0.0);
            for c in subs {
                let q = c.project(x)?;
                su += q.u;
                sv += q.v;
            }
            let m = subs.len().max(1) as f64;
            Some((su / m / k, sv / m / k))
        };
        let mut src = Vec::new();
        let mut dst = Vec::new();
        let mut w = Vec::new();
        for (j, &(x, y)) in points.iter().enumerate() {
            let Some(ray) = cam_r.pixel_ray(ImagePoint::new(x * k, y * k)) else {
                continue;
            };
            let p = ray.at(100.0);
            let (Some(a), Some(b)) = (mean(&subs_r, p), mean(&subs_n, p)) else {
                continue;
            };
            let cw = cells.and_then(|c| c.get(j));
            let avg = |s: &crate::synth::motion::shimmer::Shimmer, p: (f64, f64), t: f64| {
                if window <= 0.0 {
                    return s.at(p.0, p.1, t);
                }
                let (mut acc, mut wsum) = ([0.0; 2], [0.0; 2]);
                for cj in 0..5u32 {
                    for ci in 0..5u32 {
                        let d = s.at(
                            p.0 + (f64::from(ci) - 2.0) * window / 5.0,
                            p.1 + (f64::from(cj) - 2.0) * window / 5.0,
                            t,
                        );
                        let w = cw.map_or([1.0, 1.0], |c| c[(cj * 5 + ci) as usize]);
                        for a in 0..2 {
                            acc[a] += w[a] * d[a];
                            wsum[a] += w[a];
                        }
                    }
                }
                [
                    if wsum[0] > 0.0 { acc[0] / wsum[0] } else { 0.0 },
                    if wsum[1] > 0.0 { acc[1] / wsum[1] } else { 0.0 },
                ]
            };
            let (da, db) = match &track.shimmer {
                Some(s) => (avg(s, a, tr), avg(s, b, tn)),
                None => ([0.0; 2], [0.0; 2]),
            };
            src.push((a.0 - da[0], a.1 - da[1]));
            dst.push((b.0 - db[0], b.1 - db[1]));
            w.push(
                weights
                    .and_then(|ws| ws.get(j).copied())
                    .unwrap_or([1.0, 0.0, 1.0]),
            );
        }
        if src.len() < 4 {
            return None;
        }
        Similarity::fit(&src, &dst, &w)
    }

    /// The truth trajectory for the labelling: every frame against frame 0
    /// (camera only, shutter mean), not registrable in a cut or when the
    /// image smears more than [`BLUR_UNREGISTERED_PX`] in the shutter.
    pub fn trajectory(&self, shutter_s: f64, dt: f64) -> segment::Track {
        let n = self.frames.len();
        (0..n)
            .map(|i| {
                let f = &self.frames[i];
                let s = f.vs0?;
                if f.in_cut {
                    return None;
                }
                let lo = i.saturating_sub(1);
                let hi = (i + 1).min(n - 1);
                let (a, b) = (self.frames[lo].vs0?, self.frames[hi].vs0?);
                let speed = segment::relative(&a, &b).map_or(0.0, |r| {
                    segment::motion_size(&r) / ((hi - lo).max(1) as f64 * dt)
                });
                (speed * shutter_s <= BLUR_UNREGISTERED_PX).then_some((0, s))
            })
            .collect()
    }

    /// The delivery holds: `(t0, t1, drift px, peak px/s, creep)`.
    pub fn deliveries(&self) -> Vec<(f64, f64, f64, f64, f64)> {
        self.track().map_or_else(Vec::new, |t| {
            t.segs
                .iter()
                .filter(|s| s.phase == Phase::Delivery)
                .filter_map(|s| {
                    s.correction
                        .map(|c| (s.t0, s.t1, c.drift_px, c.peak_px_s, c.creep))
                })
                .collect()
        })
    }
}
