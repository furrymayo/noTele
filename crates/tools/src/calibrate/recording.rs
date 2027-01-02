//! `calibrate venue --recording` (card MB-04; docs/SPEC.md §21.4,
//! "Calibration per venue without a survey"): reference framings chosen from
//! a calibration recording of an operated camera, the annotated frames of
//! each reference's holds registered directly to it and their observations
//! accumulated onto it, every reference solved jointly with the planes and
//! the optional priors, and the venue file (schema 3) written with each
//! reference's maps, patches and lens certificate.
//!
//! **Static side of US 8,599,317 (SPEC §18):** everything here runs offline,
//! inside `calibrate venue`, on the calibration recording only; the result is
//! the static venue file. Nothing on the live path accumulates, refines,
//! re-weights or replaces a reference or a patch.

use super::cli::Options;
use super::metadata::{self, Metadata, PlaneKind, Use};
use crate::annotate::{
    self,
    check::{CentreLine, FieldIndex},
    curves::{self, Kind},
    format::{self, Annotations, Split},
};
use crate::eval::camera_motion::analyse::{LEVELS, coarse_pass, downsample, link};
use crate::eval::camera_motion::decode::{self, VideoInfo};
use crate::eval::camera_motion::register::{Pyramid, Reference, SearchPlan, register};
use crate::eval::camera_motion::segment::{self, Hold};
use crate::synth::motion::similarity::Similarity;
use notele_core::camera::{CameraModel, Projection};
use notele_core::confidence::{self, HeightRule};
use notele_core::field::{PlaneId, SurfacePlane};
use notele_core::geometry::{ImagePoint, SurfacePoint};
use notele_core::venue::file::{
    self as vfile, CalibrationSummary, CameraEntry, FloorE95Map, PATCH_MEAN_NOTE, PatchExclude,
    PatchMean, PlanRole, PlaneE95Entry, PriorEntry, Provenance, ReferenceEntry, SourceEntry,
    SportEntry, StillnessPatch, VenueFile, VenuePlane,
};
use notele_core::venue::reference::{
    self as refsolve, MapSurface, NuisanceGroup, Prior, RefInput, RefSettings, RefSolution,
    ReferenceInput, ReferenceWorld, SolvedPlaneKind, SolvedPlaneSpec, SpaceObservation,
    SpaceTarget, StandingSegment,
};
use notele_core::venue::{CentreCurve, CrownFit, Target};
use notele_render::stillness::PatchPick;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

/// The marker of a plane map whose coverage the T-CONFCAL matrix judged
/// (the plate's front plane).
pub const VERIFIED_NOTE: &str =
    "sport plane attached to the plate as set; coverage judged by the T-CONFCAL matrix (D-082)";
/// The marker of a plane map solved from the image (the pad, the back
/// slope): every lookup on it is infinite until a later card flips it.
pub const UNVERIFIED_NOTE: &str =
    "D-082 finding 4: coverage not established (a plane solved from the image; fail-closed)";

/// Two holds are one framing when their focal ratio is within this of 1 ...
pub const SAME_FOCAL_RATIO: f64 = 0.05;
/// ... and the aim moved less than this share of the frame width.
pub const SAME_AIM_WIDTH: f64 = 0.10;
/// An accumulated frame's registration residual must be at most this
/// (SPEC §21.4's refusal RMS), 1080p px.
pub const MAX_ACCUMULATION_RESIDUAL_PX: f64 = 0.5;
/// The validated focal-ratio range of a reference (SPEC §21.4 default).
pub const FOCAL_RATIO_RANGE: [f64; 2] = [0.85, 1.15];
/// Mapping iterations after the first solve (card MB-04 decision 3).
pub const MAX_MAPPING_ITERATIONS: usize = 3;
/// Registration patches per reference (SPEC §21.4, D-054 f) and their size.
pub const PATCHES: usize = 64;
pub const PATCH_SIZE: u32 = 32;

/// How the references are chosen.
#[derive(Clone, Debug, PartialEq)]
pub enum Choice {
    Auto,
    Frames(Vec<u32>),
}

/// An optional prior from the command line.
#[derive(Clone, Debug, PartialEq)]
pub struct PriorArg {
    pub name: String,
    pub value: f64,
    pub sigma: f64,
    /// `pole`: the annotation label of its two clicks.
    pub label: Option<String>,
}

/// Parses `--prior <name>=<value>±<sigma>[:<label>]` (`+-` also accepted).
pub fn parse_prior(v: &str) -> Result<PriorArg, String> {
    let bad = || {
        format!(
            "--prior `{v}`: expected pad-distance=<len>±<len>, back-slope=<deg>±<deg> or pole=<len>±<len>:<annotation label>"
        )
    };
    let (name, rest) = v.split_once('=').ok_or_else(bad)?;
    let (rest, label) = match rest.split_once(':') {
        Some((r, l)) => (r, Some(l.to_owned())),
        None => (rest, None),
    };
    let (a, b) = rest
        .split_once('±')
        .or_else(|| rest.split_once("+-"))
        .ok_or_else(bad)?;
    let (value, sigma) = match name {
        "pad-distance" | "pole" => (
            metadata::length(a).ok_or_else(bad)?,
            metadata::length(b).ok_or_else(bad)?,
        ),
        "back-slope" => {
            let deg = |s: &str| s.trim().trim_end_matches("deg").trim().parse::<f64>().ok();
            (
                deg(a).ok_or_else(bad)?.to_radians(),
                deg(b).ok_or_else(bad)?.to_radians(),
            )
        }
        _ => return Err(bad()),
    };
    if !(value.is_finite() && sigma.is_finite() && sigma > 0.0)
        || (name == "pole") != label.is_some()
    {
        return Err(bad());
    }
    Ok(PriorArg {
        name: name.to_owned(),
        value,
        sigma,
        label,
    })
}

/// Parses `--references auto|<frame>,<frame>,...`.
pub fn parse_choice(v: &str) -> Result<Choice, String> {
    if v == "auto" {
        return Ok(Choice::Auto);
    }
    let frames: Result<Vec<u32>, _> = v.split(',').map(|s| s.trim().parse::<u32>()).collect();
    match frames {
        Ok(f) if !f.is_empty() => Ok(Choice::Frames(f)),
        _ => Err(format!(
            "--references `{v}`: expected auto or frame numbers like 60,130"
        )),
    }
}

/// The recording and its segmentation.
struct Recording {
    video: PathBuf,
    info: VideoInfo,
    /// What the annotations and the venue name it by.
    rel: String,
    sha256: String,
    holds: Vec<Hold>,
    chain: Vec<(usize, Similarity, bool)>,
    /// Raster px per coarse px.
    coarse_scale: f64,
}

impl Recording {
    /// `b` against `a` from the coarse chain when both are in one run.
    fn relation(&self, a: usize, b: usize) -> Option<Similarity> {
        let (ca, sa, _) = *self.chain.get(a)?;
        let (cb, sb, _) = *self.chain.get(b)?;
        (ca == cb)
            .then(|| sa.inverse().map(|inv| sb.after(&inv)))
            .flatten()
    }

    fn hold_of(&self, n: u32) -> Option<usize> {
        self.holds
            .iter()
            .position(|h| (h.start..=h.end).contains(&(n as usize)))
    }
}

fn open_recording(path: &Path, threads: usize) -> Result<Recording, String> {
    let clip = annotate::clip::open(path)?;
    let info = decode::probe(&clip.video)?;
    let mut coarse = Vec::new();
    decode::decode(&clip.video, &info, None, |_, img| {
        coarse.push(downsample(img, 480));
        Ok(())
    })?;
    if coarse.len() < 2 {
        return Err(format!("{}: fewer than two frames", path.display()));
    }
    let coarse_scale = info.width as f64 / coarse[0].w as f64;
    let chain = coarse_pass(&coarse, threads);
    let seg = segment::label(
        &chain.iter().map(|(c, s, _)| Some((*c, *s))).collect(),
        1.0 / info.fps,
    );
    Ok(Recording {
        video: clip.video.clone(),
        rel: clip.rel.clone(),
        sha256: clip.sha256.clone(),
        info,
        holds: seg.holds,
        chain,
        coarse_scale,
    })
}

/// One framing cluster and its reference.
struct Cluster {
    frame: u32,
    holds: Vec<usize>,
    reference: Reference,
}

fn decode_frames(rec: &Recording, frames: &[u32]) -> Result<BTreeMap<u32, Pyramid>, String> {
    let mut sorted: Vec<u32> = frames.to_vec();
    sorted.sort_unstable();
    sorted.dedup();
    let mut out = BTreeMap::new();
    decode::decode(&rec.video, &rec.info, Some(&sorted), |i, img| {
        out.insert(i, Pyramid::new(img, LEVELS));
        Ok(())
    })?;
    Ok(out)
}

/// The measured 4-parameter motion between two frames, directly, from the
/// coarse chain's seed when they share a run, else a wide search.
fn relate(
    rec: &Recording,
    reference: &Reference,
    frame: u32,
    pyr: &Pyramid,
    threads: usize,
) -> Option<Similarity> {
    let (seed, unc) = match rec.relation(reference.frame as usize, frame as usize) {
        Some(s) => (s, 3.0 * rec.coarse_scale),
        None => (Similarity::IDENTITY, rec.info.width as f64 / 8.0),
    };
    link(reference, pyr, &seed, unc, threads).map(|r| r.sim)
}

/// Whether a measured motion keeps the framing (module constants).
pub fn same_framing(s: &Similarity) -> bool {
    let aim = s.aim_offset().map_or(f64::INFINITY, |(x, y)| x.hypot(y));
    (s.scale() - 1.0).abs() <= SAME_FOCAL_RATIO && aim <= SAME_AIM_WIDTH * 1920.0
}

fn clusters(
    rec: &Recording,
    choice: &Choice,
    threads: usize,
    log: &mut Vec<String>,
) -> Result<Vec<Cluster>, String> {
    let middles: Vec<u32> = rec
        .holds
        .iter()
        .map(|h| ((h.start + h.end) / 2) as u32)
        .collect();
    let mut wanted = middles.clone();
    if let Choice::Frames(f) = choice {
        wanted.extend(f);
    }
    let pyrs = decode_frames(rec, &wanted)?;
    let pyr = |n: u32| {
        pyrs.get(&n)
            .ok_or_else(|| format!("frame {n} did not decode"))
    };
    let mut out: Vec<Cluster> = Vec::new();
    match choice {
        Choice::Frames(frames) => {
            for &f in frames {
                out.push(Cluster {
                    frame: f,
                    holds: Vec::new(),
                    reference: Reference::new(f, pyr(f)?.clone()),
                });
            }
            for (h, &m) in middles.iter().enumerate() {
                let p = pyr(m)?;
                let best = out
                    .iter()
                    .enumerate()
                    .filter_map(|(c, cl)| {
                        let s = relate(rec, &cl.reference, m, p, threads)?;
                        same_framing(&s).then(|| (c, (s.scale() - 1.0).abs()))
                    })
                    .min_by(|a, b| a.1.total_cmp(&b.1));
                match best {
                    Some((c, _)) => out[c].holds.push(h),
                    None => log.push(format!(
                        "hold {h} (frames {}..{}) matches no listed reference",
                        rec.holds[h].start, rec.holds[h].end
                    )),
                }
            }
        }
        Choice::Auto => {
            // Each hold against each cluster's first hold middle, directly.
            let mut firsts: Vec<Reference> = Vec::new();
            let mut members: Vec<Vec<usize>> = Vec::new();
            for (h, &m) in middles.iter().enumerate() {
                let p = pyr(m)?;
                let found = firsts
                    .iter()
                    .position(|r| relate(rec, r, m, p, threads).is_some_and(|s| same_framing(&s)));
                match found {
                    Some(c) => members[c].push(h),
                    None => {
                        firsts.push(Reference::new(m, p.clone()));
                        members.push(vec![h]);
                    }
                }
            }
            for holds in members {
                let longest = holds
                    .iter()
                    .copied()
                    .max_by_key(|&h| (rec.holds[h].end - rec.holds[h].start, std::cmp::Reverse(h)))
                    .ok_or("empty cluster")?;
                let frame = middles[longest];
                out.push(Cluster {
                    frame,
                    holds,
                    reference: Reference::new(frame, pyr(frame)?.clone()),
                });
            }
        }
    }
    Ok(out)
}

/// A registration's motion, residual, inliers and 8-parameter RMS.
type Registered = (Similarity, f64, usize, Option<f64>);

/// One annotated frame accumulated onto a reference.
#[derive(Clone, Debug)]
struct Accumulated {
    file: String,
    frame: u32,
    cluster: usize,
    /// Reference pixels -> frame pixels (1080p px; identity on the
    /// reference's own frame).
    sim: Similarity,
    residual_px: f64,
    inliers: usize,
    rms8_px: Option<f64>,
    items: Vec<Item>,
}

/// An observation in its frame's pixels.
#[derive(Clone, Debug)]
struct Item {
    px: ImagePoint,
    target: SpaceTarget,
    label: String,
    nuisance: Option<usize>,
    /// `plane_top`: only the plane's extent.
    top_of: Option<usize>,
}

/// The sport's geometry a calibration needs.
struct Geometry<'a> {
    idx: &'a FieldIndex,
    meta: &'a Metadata,
    known: Vec<SurfacePlane>,
    solved: Vec<SolvedPlaneSpec>,
    nuisances: Vec<NuisanceGroup>,
    segments: Vec<StandingSegment>,
    pole_label: Option<String>,
    uprights: BTreeMap<String, (usize, usize)>,
    /// `(known plane, nuisance group)` of each attached plane.
    attached: Vec<(usize, usize)>,
}

fn marking_nuisance(g: &Geometry<'_>, marking: &str) -> Option<usize> {
    match g.meta.use_of(marking) {
        Some(Use::Calibrate {
            nuisance: Some((name, _, _)),
            ..
        }) => g.nuisances.iter().position(|n| &n.name == name),
        _ => None,
    }
}

/// The observations of one annotated frame (ground spots and traces, then
/// feature curves), with excluded markings and unusable crossings reported.
fn items(
    g: &mut Geometry<'_>,
    fa: &format::FrameAnn,
    skipped: &mut BTreeMap<String, usize>,
) -> Result<Vec<Item>, String> {
    let mut out = Vec::new();
    let mut skip = |why: String| *skipped.entry(why).or_insert(0) += 1;
    for spot in &fa.spots {
        let markings: Vec<&str> = match &spot.feature {
            format::Feature::Crossing { a, b, .. } => vec![a.as_str(), b.as_str()],
            format::Feature::Centre { marking } => vec![marking.as_str()],
        };
        if let Some(m) = markings.iter().find(|m| g.meta.excluded(m)) {
            skip(format!("{m}: excluded by the calibration metadata"));
            continue;
        }
        let groups: BTreeSet<Option<usize>> =
            markings.iter().map(|m| marking_nuisance(g, m)).collect();
        if groups.len() > 1 {
            skip(
                "crossing of markings with different nuisance offsets (not a rigid translation)"
                    .into(),
            );
            continue;
        }
        let (x, y) = g.idx.feature_xy(&spot.feature)?;
        out.push(Item {
            px: ImagePoint::new(spot.at.u, spot.at.v),
            target: SpaceTarget::Ground(Target::Point([x, y])),
            label: spot.feature.describe(),
            nuisance: groups.into_iter().next().flatten(),
            top_of: None,
        });
    }
    for t in &fa.traces {
        if g.meta.excluded(&t.marking) {
            skip(format!(
                "{}: excluded by the calibration metadata",
                t.marking
            ));
            continue;
        }
        let curve = match g.idx.get(&t.marking).and_then(|m| m.centre_line()) {
            Some(CentreLine::Stripe(s)) => CentreCurve::Segment {
                a: [s.a.0, s.a.1],
                b: [s.b.0, s.b.1],
            },
            Some(CentreLine::Arc(a)) => CentreCurve::Arc {
                centre: [a.centre.x, a.centre.y],
                radius_m: a.radius_m,
                start_rad: a.start_rad,
                sweep_rad: a.sweep_rad,
            },
            None => {
                return Err(format!(
                    "trace {}: unknown marking or no centre line",
                    t.marking
                ));
            }
        };
        for s in &t.samples {
            out.push(Item {
                px: ImagePoint::new(s.u, s.v),
                target: SpaceTarget::Ground(Target::Curve(curve)),
                label: t.marking.clone(),
                nuisance: marking_nuisance(g, &t.marking),
                top_of: None,
            });
        }
    }
    for c in &fa.curves {
        let l = curves::parse(&c.label)?;
        let solved = |name: &str| g.solved.iter().position(|p| p.id.as_str() == name);
        // A ground polygon marking's curves carry its nuisance offset (the
        // plate as set); nothing else does.
        let curve_nuisance = match l.kind {
            Kind::Vertex | Kind::Edge
                if curves::polygon_feature(&l, g.idx).is_some_and(|f| f.0.is_none()) =>
            {
                marking_nuisance(g, &l.name)
            }
            _ => None,
        };
        let mut push =
            |px: &format::Placed, target: SpaceTarget, top_of: Option<usize>, label: String| {
                out.push(Item {
                    px: ImagePoint::new(px.u, px.v),
                    target,
                    label,
                    nuisance: curve_nuisance,
                    top_of,
                });
            };
        match l.kind {
            Kind::Vertex | Kind::Edge => {
                if g.meta.excluded(&l.name) {
                    skip(format!("{}: excluded by the calibration metadata", l.name));
                    continue;
                }
                let Some((surface, a, b)) = curves::polygon_feature(&l, g.idx) else {
                    return Err(format!("{}: not a polygon marking", c.label));
                };
                let plane = match surface {
                    None => None,
                    Some(pid) => Some(
                        g.known
                            .iter()
                            .position(|p| p.id == pid)
                            .ok_or_else(|| format!("{}: plane {pid} unknown", c.label))?,
                    ),
                };
                for s in &c.samples {
                    let target = match (l.kind, plane) {
                        (Kind::Vertex, None) => SpaceTarget::Ground(Target::Point(a)),
                        (Kind::Vertex, Some(k)) => SpaceTarget::PlanePoint { plane: k, uv: a },
                        (_, None) => {
                            SpaceTarget::Ground(Target::Curve(CentreCurve::Segment { a, b }))
                        }
                        (_, Some(k)) => SpaceTarget::PlaneLine { plane: k, a, b },
                    };
                    push(s, target, None, c.label.clone());
                }
            }
            Kind::PlaneFoot => match solved(&l.name) {
                Some(k) => c
                    .samples
                    .iter()
                    .for_each(|s| push(s, SpaceTarget::Foot { plane: k }, None, c.label.clone())),
                None => skip(format!(
                    "{}: no such solved plane in the calibration metadata",
                    c.label
                )),
            },
            Kind::PlaneEdge => match solved(&l.name) {
                Some(k) if matches!(g.solved[k].kind, SolvedPlaneKind::Vertical { .. }) => {
                    let next = g.uprights.values().filter(|(p, _)| *p == k).count();
                    let line = g.uprights.entry(c.label.clone()).or_insert((k, next)).1;
                    c.samples.iter().for_each(|s| {
                        push(
                            s,
                            SpaceTarget::Upright { plane: k, line },
                            None,
                            c.label.clone(),
                        )
                    });
                }
                _ => skip(format!("{}: no such solved vertical plane", c.label)),
            },
            Kind::PlaneTop => match solved(&l.name) {
                Some(k) => c.samples.iter().for_each(|s| {
                    push(s, SpaceTarget::Foot { plane: k }, Some(k), c.label.clone())
                }),
                None => skip(format!("{}: no such solved plane", c.label)),
            },
            Kind::PlaneHinge => match (
                solved(&l.name),
                &g.solved.get(solved(&l.name).unwrap_or(usize::MAX)),
            ) {
                (
                    Some(_),
                    Some(SolvedPlaneSpec {
                        kind:
                            SolvedPlaneKind::Hinged {
                                hinge_a, hinge_b, ..
                            },
                        ..
                    }),
                ) => {
                    let (a, b) = (*hinge_a, *hinge_b);
                    c.samples.iter().for_each(|s| {
                        push(s, SpaceTarget::FixedLine { a, b }, None, c.label.clone())
                    });
                }
                _ => skip(format!("{}: no such hinged plane", c.label)),
            },
            Kind::Pole => {
                if g.pole_label.as_deref() != Some(l.name.as_str()) || g.segments.is_empty() {
                    skip(format!(
                        "{}: no --prior pole for it (optional; not used)",
                        c.label
                    ));
                    continue;
                }
                let foot = g.segments[0].foot;
                if let [bottom, top] = c.samples.as_slice() {
                    push(
                        bottom,
                        SpaceTarget::Ground(Target::Point(foot)),
                        None,
                        format!("{} foot", c.label),
                    );
                    push(
                        top,
                        SpaceTarget::SegmentTop { segment: 0 },
                        None,
                        format!("{} top", c.label),
                    );
                }
            }
        }
    }
    Ok(out)
}

/// A 3 x 3 polar factor by Newton iteration (the rotation of a Wahba
/// problem); `None` when singular.
fn polar(mut a: [[f64; 3]; 3]) -> Option<[[f64; 3]; 3]> {
    for _ in 0..40 {
        let c = |m: &[[f64; 3]; 3], i: usize, j: usize| {
            let (i1, i2, j1, j2) = ((i + 1) % 3, (i + 2) % 3, (j + 1) % 3, (j + 2) % 3);
            m[i1][j1] * m[i2][j2] - m[i1][j2] * m[i2][j1]
        };
        let det: f64 = (0..3).map(|j| a[0][j] * c(&a, 0, j)).sum();
        if !(det.is_finite() && det.abs() > 1e-300) {
            return None;
        }
        // inverse transpose = cofactor / det
        let next: [[f64; 3]; 3] =
            std::array::from_fn(|i| std::array::from_fn(|j| 0.5 * (a[i][j] + c(&a, i, j) / det)));
        let change: f64 = (0..9)
            .map(|k| (next[k / 3][k % 3] - a[k / 3][k % 3]).abs())
            .sum();
        a = next;
        if change < 1e-15 {
            break;
        }
    }
    Some(a)
}

/// Maps frame pixels into the reference image through the rotation-and-zoom
/// model in undistorted coordinates: the similarity's zoom gives the frame's
/// focal, grid points of the reference and their similarity images give the
/// rotation (Wahba), and each pixel goes undistort -> rotate -> distort.
fn rotation_mapper(
    cam: &CameraModel,
    sim: &Similarity,
) -> Option<impl Fn(ImagePoint) -> Option<ImagePoint>> {
    let mut frame_cam = cam.clone();
    frame_cam.pose.ptz.focal_px *= sim.scale();
    let ray = |c: &CameraModel, p: ImagePoint| -> Option<[f64; 3]> {
        let n = c.undistort(p)?;
        let l = (n.x * n.x + n.y * n.y + 1.0).sqrt();
        Some([n.x / l, n.y / l, 1.0 / l])
    };
    let mut b = [[0.0; 3]; 3];
    let mut count = 0;
    for j in 0..5 {
        for i in 0..9 {
            let q = ImagePoint::new(160.0 + 200.0 * f64::from(i), 140.0 + 200.0 * f64::from(j));
            let (u, v) = sim.apply(q.u, q.v);
            let (Some(rr), Some(ri)) = (ray(cam, q), ray(&frame_cam, ImagePoint::new(u, v))) else {
                continue;
            };
            for (r, x) in rr.iter().enumerate() {
                for (c, y) in ri.iter().enumerate() {
                    b[r][c] += x * y;
                }
            }
            count += 1;
        }
    }
    if count < 6 {
        return None;
    }
    let rot = polar(b)?;
    let cam = cam.clone();
    Some(move |p: ImagePoint| {
        let ri = ray(&frame_cam, p)?;
        let rr: [f64; 3] =
            std::array::from_fn(|k| rot[k][0] * ri[0] + rot[k][1] * ri[1] + rot[k][2] * ri[2]);
        if rr[2] <= 0.0 {
            return None;
        }
        cam.normalised_to_image(notele_core::geometry::NormalisedPoint::new(
            rr[0] / rr[2],
            rr[1] / rr[2],
        ))
    })
}

fn median(mut v: Vec<f64>) -> f64 {
    v.sort_by(f64::total_cmp);
    if v.is_empty() {
        f64::NAN
    } else if v.len() % 2 == 1 {
        v[v.len() / 2]
    } else {
        0.5 * (v[v.len() / 2 - 1] + v[v.len() / 2])
    }
}

/// The in-frame observations of every accumulated frame mapped into its
/// reference, as the solver's input.
fn build_input(
    g: &Geometry<'_>,
    clusters: &[Cluster],
    acc: &[Accumulated],
    cams: Option<&[CameraModel]>,
    raster: notele_core::geometry::ImageSize,
    settings: RefSettings,
    ids: &[String],
) -> (RefInput, Vec<Vec<ImagePoint>>) {
    let mut references: Vec<ReferenceInput> = ids
        .iter()
        .map(|id| ReferenceInput {
            id: id.clone(),
            obs: Vec::new(),
        })
        .collect();
    let mut mapped_all = Vec::new();
    for a in acc {
        let mut mapped = Vec::new();
        let by_rotation = cams.and_then(|c| rotation_mapper(&c[a.cluster], &a.sim));
        let inverse = a.sim.inverse();
        for it in &a.items {
            let q = if a.frame == clusters[a.cluster].frame {
                Some(it.px)
            } else if let Some(f) = &by_rotation {
                f(it.px)
            } else {
                let k = 1920.0 / f64::from(raster.width);
                inverse.map(|s| {
                    let (u, v) = s.apply(it.px.u * k, it.px.v * k);
                    ImagePoint::new(u / k, v / k)
                })
            };
            let Some(q) = q else { continue };
            mapped.push(q);
            if it.top_of.is_none() {
                references[a.cluster].obs.push(SpaceObservation {
                    px: q,
                    target: it.target,
                    label: it.label.clone(),
                    nuisance: it.nuisance,
                });
            }
        }
        mapped_all.push(mapped);
    }
    // Upright indices were assigned per plane in order of first appearance.
    let mut solved = g.solved.clone();
    for (k, spec) in solved.iter_mut().enumerate() {
        if let SolvedPlaneKind::Vertical { .. } = spec.kind {
            spec.uprights = g.uprights.values().filter(|(p, _)| *p == k).count();
        }
    }
    (
        RefInput {
            camera: notele_core::CameraId("cf".into()),
            raster,
            references,
            planes: g.known.clone(),
            solved_planes: solved,
            nuisances: g.nuisances.clone(),
            segments: g.segments.clone(),
            attached: g.attached.clone(),
            settings,
        },
        mapped_all,
    )
}

/// A known plane's map surface: attached to its nuisance when it is.
fn known_surface(s: &RefSolution, plane: &SurfacePlane) -> MapSurface {
    s.input
        .attached
        .iter()
        .find(|(k, _)| s.input.planes.get(*k).is_some_and(|p| p.id == plane.id))
        .map_or_else(
            || MapSurface::Known(plane.clone()),
            |&(_, g)| MapSurface::Attached {
                plane: plane.clone(),
                nuisance: g,
            },
        )
}

/// A reference's lens verdict (D-077): the render's certificates at the
/// focal and both ends of the range, or the failing bounds.
#[derive(Clone, Debug, PartialEq)]
pub struct CertificateVerdict {
    pub certified: bool,
    pub note: String,
}

/// The render's own ground and plane lens certificates at focal ratios
/// [`FOCAL_RATIO_RANGE`]`[0]`, 1 and [`FOCAL_RATIO_RANGE`]`[1]` of a
/// reference's camera. An uncertified reference keeps its maps as
/// diagnostics; every gating read of them is infinite (D-082 (j)).
pub fn certify_reference_lens(cam: &CameraModel) -> CertificateVerdict {
    let mut failures = Vec::new();
    for ratio in [FOCAL_RATIO_RANGE[0], 1.0, FOCAL_RATIO_RANGE[1]] {
        let mut c = cam.clone();
        c.pose.ptz.focal_px *= ratio;
        let cert = notele_render::draw::lens_certificate(&c);
        if !cert.ground {
            failures.push(format!(
                "ground image certificate fails at focal ratio {ratio}"
            ));
        }
        if !cert.plane {
            failures.push(format!("plane certificate fails at focal ratio {ratio}"));
        }
    }
    let certified = failures.is_empty();
    let note = if certified {
        format!(
            "ground and plane lens certificates hold at focal ratios {}, 1 and {}",
            FOCAL_RATIO_RANGE[0], FOCAL_RATIO_RANGE[1]
        )
    } else {
        format!("LENS UNCERTIFIED: {}", failures.join("; "))
    };
    CertificateVerdict { certified, note }
}

fn polygon_contains(poly: &[[f64; 2]], u: f64, v: f64) -> bool {
    let verts: Vec<(f64, f64)> = poly.iter().map(|p| (p[0], p[1])).collect();
    super::observe::in_polygon(u, v, &verts)
}

fn e95_grid_note(m: &FloorE95Map) -> (usize, f64) {
    let finite: Vec<f64> = m.e95_m.iter().copied().filter(|v| v.is_finite()).collect();
    (
        finite.len(),
        finite.iter().copied().fold(f64::INFINITY, f64::min),
    )
}

/// The zone's plane, its outline in the plane's `(u, v)` and its own limit.
pub type ZoneOutline = (PlaneId, Vec<[f64; 2]>, Option<f64>);

/// The zone graphic's outline in its plane at a batter height (trims 0),
/// the plane id and the graphic's own limit (metres).
pub fn zone_outline(
    sport: &notele_core::sport::SportDefinition,
    height_in: f64,
) -> Option<(PlaneId, Vec<[f64; 2]>, Option<f64>)> {
    use notele_core::scene::{Anchor, Shape};
    use notele_core::sport::Value as SV;
    let s0 = sport.initial_state();
    let s = sport
        .apply(
            &s0,
            "set_batter",
            &[("height", SV::Length(height_in * 0.0254))],
        )
        .ok()?;
    let built = sport.graphics(&s, &BTreeSet::new());
    for g in &built.graphics {
        if let (
            Anchor::Field {
                origin,
                heading_rad,
                surface,
            },
            Shape::Outline { vertices, .. },
        ) = (&g.anchor, &g.shape)
        {
            let pid = *surface.plane()?;
            let (sh, ch) = heading_rad.sin_cos();
            let uv = vertices
                .iter()
                .map(|v| {
                    [
                        origin.x + ch * v.x - sh * v.y,
                        origin.y + sh * v.x + ch * v.y,
                    ]
                })
                .collect();
            return Some((pid, uv, g.wrong_limit_m));
        }
    }
    None
}

/// `calibrate venue --recording` (module docs).
pub fn run(o: &Options) -> Result<bool, String> {
    let recording = o.recording.clone().ok_or("missing --recording")?;
    let threads = std::thread::available_parallelism()
        .map_or(4, usize::from)
        .min(16);
    let sport_file = o.sport.clone().ok_or("missing --sport")?;
    let mut binding = SportEntry {
        file: sport_file.clone(),
        id: String::new(),
        preset: o.preset.clone().ok_or("missing --preset")?,
        params: o.params.iter().cloned().collect(),
        field_digest: String::new(),
    };
    let (sport, identity) = super::input::sport(&binding)?;
    binding.id = identity.id.clone();
    binding.field_digest = identity.field_digest.clone();
    let meta = metadata::load(o.calibration.as_deref(), Path::new(&sport_file), sport.id())?;
    let idx = annotate::field_index(&sport);
    for id in meta.markings.keys() {
        if idx.get(id).is_none()
            && !idx.polygons.contains_key(id)
            && !sport.markings().iter().any(|m| &m.id == id)
        {
            // A marking the preset does not draw (the catcher's box on NCAA)
            // is fine to list; only a misspelt id would be silent.
            if !id.contains('#') {
                return Err(format!(
                    "calibration metadata names `{id}`, which the sport does not define"
                ));
            }
        }
    }
    let choice = parse_choice(o.references.as_deref().unwrap_or("auto"))?;
    let priors: Vec<PriorArg> = o
        .priors
        .iter()
        .map(|p| parse_prior(p))
        .collect::<Result<_, _>>()?;
    println!(
        "calibrate venue --recording {}: sport {} preset {}, metadata {}",
        recording.display(),
        sport.id(),
        binding.preset,
        meta.path.as_ref().map_or(
            "none (every ground marking as the sport file)".into(),
            |p| p.display().to_string()
        )
    );
    // Annotations bound to the recording (D-043).
    let rec = open_recording(&recording, threads)?;
    let mut files: Vec<(String, Annotations)> = Vec::new();
    let mut names: Vec<PathBuf> = std::fs::read_dir(&o.annotations)
        .map_err(|e| format!("{}: {e}", o.annotations.display()))?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| {
            p.extension().is_some_and(|x| x == "json")
                && !p
                    .file_name()
                    .is_some_and(|n| n.to_string_lossy().ends_with(".injection.json"))
        })
        .collect();
    names.sort();
    for p in names {
        let ann = format::read(&p)?;
        let name = p
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        super::input::check_annotation(&name, &ann, &identity)?;
        if ann.clip.sha256 != rec.sha256 {
            return Err(format!(
                "{name}: clip.sha256 is not the recording's bytes (D-043); refused"
            ));
        }
        if ann.split == Some(Split::Tuning) {
            files.push((name, ann));
        }
    }
    if files.is_empty() {
        return Err(format!(
            "{}: no tuning annotation file of this recording",
            o.annotations.display()
        ));
    }
    println!(
        "  recording {} ({} frames {}x{}), {} holds; {} annotation file(s)",
        rec.rel,
        rec.chain.len(),
        rec.info.width,
        rec.info.height,
        rec.holds.len(),
        files.len()
    );
    let mut log = Vec::new();
    let clusters = clusters(&rec, &choice, threads, &mut log)?;
    for l in &log {
        println!("  {l}");
    }
    // The geometry: known planes, solved planes, nuisances, priors.
    let mut solved = Vec::new();
    let mut prior_entries = Vec::new();
    let mut attached_names: Vec<(String, String)> = Vec::new();
    for p in &meta.planes {
        let id = PlaneId::new(&p.id).ok_or("bad plane id")?;
        let prior = p
            .prior
            .as_ref()
            .and_then(|name| priors.iter().find(|a| &a.name == name));
        if let PlaneKind::Attached { nuisance } = &p.kind {
            attached_names.push((p.id.clone(), nuisance.clone()));
            continue;
        }
        let kind = match &p.kind {
            PlaneKind::Attached { .. } => continue,
            PlaneKind::Vertical {
                origin,
                facing,
                half_width_m,
                height_without_top_m,
                distance_start_m,
            } => SolvedPlaneKind::Vertical {
                origin: *origin,
                facing: *facing,
                half_width_m: *half_width_m,
                height_m: *height_without_top_m,
                distance_prior: prior.map(|a| Prior {
                    mean: a.value,
                    sigma: a.sigma,
                    provenance: "entered".into(),
                }),
                distance_start_m: *distance_start_m,
            },
            PlaneKind::Hinged { hinge } => {
                let hp = PlaneId::new(hinge)
                    .and_then(|h| sport.plane(&h))
                    .ok_or_else(|| {
                        format!(
                            "metadata plane {}: hinge plane {hinge} is not the sport's",
                            p.id
                        )
                    })?;
                let a = hp.point(SurfacePoint::new(0.0, hp.v_max_m));
                let b = hp.point(SurfacePoint::new(hp.length_m(), hp.v_max_m));
                let ev = hp.e_v();
                let start = sport
                    .plane(&id)
                    .map_or(9.0_f64.to_radians(), |s| s.tilt_rad);
                SolvedPlaneKind::Hinged {
                    hinge_a: [a.x, a.y, a.z],
                    hinge_b: [b.x, b.y, b.z],
                    falls_toward: [ev.x, ev.y],
                    tilt_start_rad: start,
                    tilt_prior: prior.map(|a| Prior {
                        mean: a.value,
                        sigma: a.sigma,
                        provenance: "measured".into(),
                    }),
                }
            }
        };
        if let Some(a) = prior {
            prior_entries.push(PriorEntry {
                name: a.name.clone(),
                target: p.id.clone(),
                value: a.value,
                sigma: a.sigma,
                unit: if a.name == "back-slope" {
                    "rad".into()
                } else {
                    "m".into()
                },
                provenance: if a.name == "back-slope" {
                    Provenance::Measured
                } else {
                    Provenance::Entered
                },
            });
        }
        solved.push(SolvedPlaneSpec {
            id,
            kind,
            uprights: 0,
            dependent: p.dependent,
        });
    }
    let mut nuisances: Vec<NuisanceGroup> = Vec::new();
    for (id, u) in &meta.markings {
        if let Use::Calibrate {
            nuisance: Some((name, sx, sy)),
            turn_m,
            ..
        } = u
            && !nuisances.iter().any(|n| &n.name == name)
        {
            // A turn about the polygon's first vertex, its sigma the angle
            // that moves the farthest vertex by `turn_m`.
            let turn = match turn_m {
                Some(t) => {
                    let (_, v) = idx.polygons.get(id).ok_or_else(|| {
                        format!("metadata {id}: sigma_turn needs a polygon marking")
                    })?;
                    let o = v.first().copied().ok_or("empty polygon")?;
                    let r = v
                        .iter()
                        .map(|p| (p.0 - o.0).hypot(p.1 - o.1))
                        .fold(0.0, f64::max);
                    (r > 0.0).then_some(([o.0, o.1], t / r))
                }
                None => None,
            };
            nuisances.push(NuisanceGroup {
                name: name.clone(),
                sigma_x_m: *sx,
                sigma_y_m: *sy,
                turn,
            });
        }
    }
    let mut segments = Vec::new();
    let mut pole_label = None;
    if let Some(a) = priors.iter().find(|a| a.name == "pole") {
        let foot_id = meta
            .pole_foot
            .as_ref()
            .ok_or("--prior pole needs [pole] foot in the calibration metadata")?;
        let (_, v) = idx
            .polygons
            .get(foot_id)
            .ok_or_else(|| format!("pole foot {foot_id}: not a polygon marking"))?;
        let n = v.len() as f64;
        let foot = [
            v.iter().map(|p| p.0).sum::<f64>() / n,
            v.iter().map(|p| p.1).sum::<f64>() / n,
        ];
        segments.push(StandingSegment {
            name: "pole".into(),
            foot,
            length: Prior {
                mean: a.value,
                sigma: a.sigma,
                provenance: "entered".into(),
            },
        });
        pole_label = a
            .label
            .as_ref()
            .map(|l| l.trim_start_matches("pole:").to_owned());
        prior_entries.push(PriorEntry {
            name: "pole".into(),
            target: foot_id.clone(),
            value: a.value,
            sigma: a.sigma,
            unit: "m".into(),
            provenance: Provenance::Entered,
        });
    }
    let known: Vec<SurfacePlane> = sport.planes().to_vec();
    let mut geo = Geometry {
        idx: &idx,
        meta: &meta,
        known,
        solved,
        nuisances,
        segments,
        pole_label,
        uprights: BTreeMap::new(),
        attached: Vec::new(),
    };
    for (pid, group) in &attached_names {
        let k = geo
            .known
            .iter()
            .position(|p| p.id.as_str() == pid)
            .ok_or_else(|| {
                format!("metadata plane {pid}: attached, but not a plane of the sport")
            })?;
        let gi = geo
            .nuisances
            .iter()
            .position(|n| &n.name == group)
            .ok_or_else(|| format!("metadata plane {pid}: no nuisance group {group}"))?;
        geo.attached.push((k, gi));
    }
    // Accumulation: every annotated frame of a reference's holds,
    // registered directly to the reference frame.
    let mut skipped_obs = BTreeMap::new();
    let mut wanted: Vec<(String, u32, usize, Vec<Item>)> = Vec::new();
    let mut dropped: Vec<(String, String)> = Vec::new();
    for (name, ann) in &files {
        for (&n, fa) in &ann.frames {
            let id = format!("{name}#{n}");
            let Some(h) = rec.hold_of(n) else {
                dropped.push((id, "not inside a hold".into()));
                continue;
            };
            let Some(c) = clusters.iter().position(|c| c.holds.contains(&h)) else {
                dropped.push((id, format!("hold {h} belongs to no reference")));
                continue;
            };
            let it = items(&mut geo, fa, &mut skipped_obs)?;
            wanted.push((name.clone(), n, c, it));
        }
    }
    let frames: Vec<u32> = wanted.iter().map(|w| w.1).collect();
    let mut acc: Vec<Accumulated> = Vec::new();
    {
        let mut by_frame: BTreeMap<u32, Vec<usize>> = BTreeMap::new();
        for (i, w) in wanted.iter().enumerate() {
            by_frame.entry(w.1).or_default().push(i);
        }
        let mut sorted = frames.clone();
        sorted.sort_unstable();
        sorted.dedup();
        let mut results: BTreeMap<usize, Result<Registered, String>> = BTreeMap::new();
        decode::decode(&rec.video, &rec.info, Some(&sorted), |n, img| {
            let pyr = Pyramid::new(img, LEVELS);
            for &i in by_frame.get(&n).into_iter().flatten() {
                let c = &clusters[wanted[i].2];
                let r = if n == c.frame {
                    Ok((Similarity::IDENTITY, 0.0, c.reference.patches.len(), None))
                } else {
                    let (seed, unc) = match rec.relation(c.frame as usize, n as usize) {
                        Some(s) => (s, 3.0 * rec.coarse_scale + 2.0),
                        None => (Similarity::IDENTITY, rec.info.width as f64 / 8.0),
                    };
                    register(
                        &c.reference,
                        &pyr,
                        &seed,
                        SearchPlan::for_uncertainty(unc, LEVELS),
                        threads,
                    )
                    .map(|reg| (reg.sim, reg.residual_px, reg.inliers, reg.rms8_px))
                    .map_err(|e| e.reason())
                };
                results.insert(i, r);
            }
            Ok(())
        })?;
        for (i, (name, n, c, it)) in wanted.into_iter().enumerate() {
            let id = format!("{name}#{n}");
            match results.remove(&i) {
                Some(Ok((sim, res, inl, r8))) if res <= MAX_ACCUMULATION_RESIDUAL_PX => {
                    acc.push(Accumulated {
                        file: name,
                        frame: n,
                        cluster: c,
                        sim,
                        residual_px: res,
                        inliers: inl,
                        rms8_px: r8,
                        items: it,
                    })
                }
                Some(Ok((_, res, _, _))) => dropped.push((
                    id,
                    format!(
                        "registration residual {res:.3} px > {MAX_ACCUMULATION_RESIDUAL_PX} px"
                    ),
                )),
                Some(Err(e)) => dropped.push((id, format!("registration refused: {e}"))),
                None => dropped.push((id, "frame did not decode".into())),
            }
        }
    }
    // Clusters with no usable annotated frame are reported and dropped.
    let mut used: Vec<usize> = acc
        .iter()
        .map(|a| a.cluster)
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    used.sort_unstable();
    for (c, cl) in clusters.iter().enumerate() {
        if !used.contains(&c) {
            println!(
                "  framing at frame {} (holds {:?}): no usable annotated frame; dropped",
                cl.frame, cl.holds
            );
        }
    }
    let keep: Vec<Cluster> = clusters
        .into_iter()
        .enumerate()
        .filter(|(c, _)| used.contains(c))
        .map(|(_, c)| c)
        .collect();
    for a in &mut acc {
        a.cluster = used.iter().position(|c| *c == a.cluster).unwrap_or(0);
    }
    let ids: Vec<String> = keep.iter().map(|c| format!("ref-{}", c.frame)).collect();
    let mut settings = RefSettings::DEFAULT;
    if let Some(f) = o.bias_floor_px {
        println!(
            "snap-bias floor overridden for this run: {f} px (default {} px, D-049); diagnostic only",
            settings.bias_floor_px
        );
        settings.bias_floor_px = f;
    }
    let raster = notele_core::geometry::ImageSize {
        width: rec.info.width as u32,
        height: rec.info.height as u32,
    };
    // First solve on the pixel similarity; then up to three re-mappings
    // through the rotation model with the solved intrinsics.
    let (input, mut mapped) = build_input(&geo, &keep, &acc, None, raster, settings, &ids);
    let mut solution =
        refsolve::calibrate(&input).map_err(|e| format!("calibration refused: {e}"))?;
    let mut iterations = 0;
    let mut converged = false;
    for _ in 0..MAX_MAPPING_ITERATIONS {
        let cams: Vec<CameraModel> = (0..keep.len()).map(|r| solution.camera(r)).collect();
        let (input, next) = build_input(&geo, &keep, &acc, Some(&cams), raster, settings, &ids);
        let change = mapped
            .iter()
            .flatten()
            .zip(next.iter().flatten())
            .map(|(a, b)| a.distance(*b))
            .fold(0.0, f64::max);
        iterations += 1;
        mapped = next;
        solution = refsolve::calibrate(&input).map_err(|e| format!("calibration refused: {e}"))?;
        if change < 0.01 {
            converged = true;
            break;
        }
    }
    let mapping_note = format!(
        "observations mapped into each reference through the rotation-and-zoom model in its undistorted coordinates: {iterations} re-mapping(s), {}",
        if converged {
            "converged (largest change below 0.01 px)"
        } else {
            "not converged within 3 (the last solve is used)"
        }
    );
    println!("  {mapping_note}");
    finish(
        o,
        &sport,
        binding,
        &rec,
        &keep,
        &acc,
        &mapped,
        &dropped,
        &skipped_obs,
        solution,
        prior_entries,
        mapping_note,
    )
}

/// What the hold mean gave one reference (D-083 review round 2).
struct HoldMeanResult {
    /// The venue record; `None` keeps the reference frame's own patches
    /// (and so an infinite registered e95).
    record: Option<PatchMean>,
    /// Per patch, the stored luma (the hold mean, or the reference frame's).
    luma: Vec<Vec<u16>>,
    /// Why there is no record.
    why_not: Option<String>,
    /// Hold frames registered (the reference frame excluded), averaged (the
    /// reference frame included) and dropped, with why.
    registered: usize,
    used: Vec<u32>,
    dropped: Vec<(u32, String)>,
    /// The accepted frames' registration residuals against the reference
    /// frame (`register`'s, 1080p px).
    residuals_px: Vec<f64>,
    /// Per accepted frame, the RMS over the patches of their displacement
    /// (across an edge for an edge patch) after the frame's registration,
    /// its mean shift removed, against the raw reference patch and against
    /// the mean (1080p px).
    rms_raw_px: Vec<f64>,
    rms_mean_px: Vec<f64>,
    /// The motion covariance's diagonal as image displacement at the
    /// raster's corner (1080p px).
    corner_sigmas_px: [f64; 4],
    /// Patches with samples beyond the raster read at its edge
    /// (`hold_mean::EDGE_CLAMP_PX`), and how many samples over the hold.
    clamped: BTreeSet<usize>,
    clamped_samples: usize,
}

/// The hold mean of one reference's patches (module docs of
/// [`super::hold_mean`]): every decoded frame of the reference's holds
/// registered to the reference frame with the accumulation's call and seed;
/// frames with a registration (at least 16 inliers) and a residual within
/// the hold's robust outlier test are averaged with the reference frame;
/// then what the mean leaves is measured. Offline, from the calibration
/// recording only (SPEC §18's static side).
fn hold_mean(
    rec: &Recording,
    clip: &annotate::clip::ClipSource,
    cl: &Cluster,
    picks: &[PatchPick],
    cam: &CameraModel,
    threads: usize,
) -> Result<HoldMeanResult, String> {
    use super::hold_mean as hm;
    use crate::eval::camera_motion::register::MIN_INLIERS;
    let raw: Vec<Vec<u16>> = picks.iter().map(|p| p.luma.clone()).collect();
    let mut frames: Vec<u32> = cl
        .holds
        .iter()
        .filter_map(|&h| rec.holds.get(h))
        .flat_map(|h| (h.start..=h.end).map(|n| n as u32))
        .collect();
    frames.push(cl.frame);
    frames.sort_unstable();
    frames.dedup();
    // Pass 1: each frame registered to the reference frame.
    let mut regs: BTreeMap<u32, Result<(Similarity, f64, usize), String>> = BTreeMap::new();
    decode::decode(&rec.video, &rec.info, Some(&frames), |n, img| {
        let r = if n == cl.frame {
            Ok((Similarity::IDENTITY, 0.0, cl.reference.patches.len()))
        } else {
            let pyr = Pyramid::new(img, LEVELS);
            let (seed, unc) = match rec.relation(cl.frame as usize, n as usize) {
                Some(s) => (s, 3.0 * rec.coarse_scale + 2.0),
                None => (Similarity::IDENTITY, rec.info.width as f64 / 8.0),
            };
            register(
                &cl.reference,
                &pyr,
                &seed,
                SearchPlan::for_uncertainty(unc, LEVELS),
                threads,
            )
            .map(|reg| (reg.sim, reg.residual_px, reg.inliers))
            .map_err(|e| e.reason())
        };
        regs.insert(n, r);
        Ok(())
    })?;
    let mut dropped: Vec<(u32, String)> = Vec::new();
    let mut candidates: Vec<(u32, Similarity, f64)> = Vec::new();
    for &n in &frames {
        if n == cl.frame {
            continue;
        }
        match regs.remove(&n) {
            Some(Ok((sim, res, inl))) if inl >= MIN_INLIERS => candidates.push((n, sim, res)),
            Some(Ok((_, _, inl))) => dropped.push((n, format!("{inl} inliers < {MIN_INLIERS}"))),
            Some(Err(e)) => dropped.push((n, format!("registration refused: {e}"))),
            None => dropped.push((n, "frame did not decode".into())),
        }
    }
    let registered = candidates.len();
    let keep = hm::keep_by_residual(&candidates.iter().map(|c| c.2).collect::<Vec<_>>());
    let mut used: Vec<(u32, Similarity)> = vec![(cl.frame, Similarity::IDENTITY)];
    let mut residuals_px = Vec::new();
    for (c, k) in candidates.iter().zip(keep) {
        if k {
            used.push((c.0, c.1));
            residuals_px.push(c.2);
        } else {
            dropped.push((
                c.0,
                format!(
                    "registration residual {:.3} px above the hold's median + 3 x 1.4826 x MAD",
                    c.2
                ),
            ));
        }
    }
    used.sort_by_key(|u| u.0);
    dropped.sort_by_key(|d| d.0);
    let mut out = HoldMeanResult {
        record: None,
        luma: raw.clone(),
        why_not: None,
        registered,
        used: used.iter().map(|u| u.0).collect(),
        dropped,
        residuals_px,
        rms_raw_px: Vec::new(),
        rms_mean_px: Vec::new(),
        corner_sigmas_px: [f64::NAN; 4],
        clamped: BTreeSet::new(),
        clamped_samples: 0,
    };
    if used.len() < hm::HOLD_MEAN_MIN_FRAMES {
        out.why_not = Some(format!(
            "{} frames averaged < {}",
            used.len(),
            hm::HOLD_MEAN_MIN_FRAMES
        ));
        return Ok(out);
    }
    // Pass 2: every used frame's 10-bit luma resampled at each footprint.
    let fps: Vec<hm::Footprint> = picks
        .iter()
        .map(|p| hm::Footprint::centred(p.u, p.v, p.size as usize))
        .collect();
    let mut samples: Vec<Vec<Option<Vec<f64>>>> = vec![Vec::new(); picks.len()];
    let numbers: Vec<u32> = used.iter().map(|u| u.0).collect();
    let sims: BTreeMap<u32, Similarity> = used.iter().copied().collect();
    // One frame at a time, each contiguous hold one decode term.
    annotate::clip::decode_each(clip, &numbers, |n, img| {
        let sim = sims.get(&n).ok_or("hold mean: an unexpected frame")?;
        for (k, f) in fps.iter().enumerate() {
            let r = hm::resample(&img.y, img.width, img.height, sim, *f);
            if let Some((_, c)) = &r
                && *c > 0
            {
                out.clamped_samples += c;
                out.clamped.insert(k);
            }
            samples[k].push(r.map(|x| x.0));
        }
        Ok(())
    })?;
    let means = match hm::stored_patches(&samples, hm::HOLD_MEAN_MIN_FRAMES) {
        Ok(m) => m,
        Err((k, n)) => {
            out.why_not = Some(format!(
                "patch {k} at ({:.0}, {:.0}): its footprint stays inside the raster on {n} frames < {}",
                picks[k].u,
                picks[k].v,
                hm::HOLD_MEAN_MIN_FRAMES
            ));
            return Ok(out);
        }
    };
    // What the mean leaves: each frame's patch against the mean (and, for
    // the report, against the raw reference frame's patch).
    let k = 1920.0 / rec.info.width as f64;
    let mut series: Vec<Vec<(f64, f64)>> = Vec::new();
    let mut across: Vec<Option<(f64, f64)>> = Vec::new();
    let mut by_frame_mean: Vec<Vec<f64>> = vec![Vec::new(); used.len()];
    let mut by_frame_raw: Vec<Vec<f64>> = vec![Vec::new(); used.len()];
    for (p, s) in samples.iter().enumerate() {
        let size = picks[p].size as usize;
        let tm: Vec<f64> = means[p].iter().map(|v| f64::from(*v)).collect();
        let tr: Vec<f64> = raw[p].iter().map(|v| f64::from(*v)).collect();
        let a = hm::template_shape(&tm, size).and_then(|x| x.1);
        let project = |d: (f64, f64)| match a {
            Some(e) => d.0 * e.0 + d.1 * e.1,
            None => d.0.hypot(d.1),
        };
        let mut ser = Vec::new();
        for (f, fr) in s.iter().enumerate() {
            let Some(fr) = fr else { continue };
            if let Some(d) = hm::displacement(&tm, fr, size) {
                ser.push(d);
                by_frame_mean[f].push(project(d));
            }
            if let Some(d) = hm::displacement(&tr, fr, size) {
                by_frame_raw[f].push(project(d));
            }
        }
        series.push(ser);
        across.push(a);
    }
    let rms_centred = |v: &[f64]| -> Option<f64> {
        (v.len() >= 2).then(|| {
            let m = v.iter().sum::<f64>() / v.len() as f64;
            (v.iter().map(|x| (x - m).powi(2)).sum::<f64>() / v.len() as f64).sqrt() * k
        })
    };
    out.rms_mean_px = by_frame_mean
        .iter()
        .filter_map(|v| rms_centred(v))
        .collect();
    out.rms_raw_px = by_frame_raw.iter().filter_map(|v| rms_centred(v)).collect();
    let Some(sigma) = hm::patch_sigma_px(&series, &across, k) else {
        out.why_not = Some("no patch displacement measured against the mean".into());
        return Ok(out);
    };
    let motions: Vec<[f64; 4]> = used
        .iter()
        .filter(|u| u.0 != cl.frame)
        .filter_map(|u| hm::motion_of(cam, &u.1).map(|m| m.params()))
        .collect();
    let Some(cov) = hm::sample_covariance(&motions) else {
        out.why_not = Some("fewer than two registrations to take a covariance over".into());
        return Ok(out);
    };
    out.corner_sigmas_px = hm::corner_sigmas_px(cam, &cov);
    out.record = Some(PatchMean {
        frames: u32::try_from(used.len()).map_err(|_| "too many frames")?,
        dropped: u32::try_from(out.dropped.len()).map_err(|_| "too many frames")?,
        patch_sigma_px: sigma,
        motion_covariance: cov,
        note: PATCH_MEAN_NOTE.into(),
    });
    out.luma = means;
    Ok(out)
}

#[allow(clippy::too_many_arguments, reason = "one calibration's results")]
fn finish(
    o: &Options,
    sport: &notele_core::sport::SportDefinition,
    binding: SportEntry,
    rec: &Recording,
    keep: &[Cluster],
    acc: &[Accumulated],
    mapped: &[Vec<ImagePoint>],
    dropped: &[(String, String)],
    skipped_obs: &BTreeMap<String, usize>,
    mut solution: RefSolution,
    prior_entries: Vec<PriorEntry>,
    mapping_note: String,
) -> Result<bool, String> {
    let out = o.out.clone().ok_or("missing --out")?;
    let mut notes = vec![
        "calibrated from a recording by calibrate venue --recording (card MB-04): offline, from the calibration recording only; the live path reads references and patches read-only and accumulates nothing (SPEC 18, US 8,599,317)".to_owned(),
        mapping_note,
    ];
    for n in &solution.notes {
        notes.push(n.clone());
    }
    // Plane tops: the pad's extent from its observed top edge.
    for (k, spec) in solution.input.solved_planes.clone().iter().enumerate() {
        let SolvedPlaneKind::Vertical { .. } = spec.kind else {
            continue;
        };
        let Some(plane) = solution.plane_at(&solution.x, k) else {
            continue;
        };
        let mut vs = Vec::new();
        for (a, m) in acc.iter().zip(mapped) {
            let cam = solution.camera(a.cluster);
            for (it, q) in a.items.iter().zip(m) {
                if it.top_of == Some(k)
                    && let Some(ray) = cam.pixel_ray(*q)
                    && let Some((uv, _)) = plane.intersect(&ray)
                {
                    vs.push(uv.y);
                }
            }
        }
        if !vs.is_empty() {
            let top = median(vs.clone());
            if let SolvedPlaneKind::Vertical { height_m, .. } =
                &mut solution.input.solved_planes[k].kind
            {
                *height_m = top;
            }
            notes.push(format!("plane {}: top edge from {} observation(s) at {:.3} m (its extent only; the height gates nothing)", spec.id, vs.len(), top));
        } else {
            notes.push(format!(
                "plane {}: no top edge observed; extent {:.3} m from the metadata",
                spec.id,
                match spec.kind {
                    SolvedPlaneKind::Vertical { height_m, .. } => height_m,
                    _ => 0.0,
                }
            ));
        }
    }
    let zone = zone_outline(sport, 80.0);
    let zone_plane = zone
        .as_ref()
        .and_then(|(pid, _, _)| sport.plane(pid).cloned());
    let clip = annotate::clip::open(&o.recording.clone().unwrap_or_default())?;
    let decoded = annotate::clip::decode(&clip, &keep.iter().map(|c| c.frame).collect::<Vec<_>>())?;
    let threads = std::thread::available_parallelism()
        .map_or(4, usize::from)
        .min(16);
    let exclusions = read_patch_exclude(o.patch_exclude.as_deref())?;
    let mut references = Vec::new();
    let mut report_refs = Vec::new();
    for (r, cl) in keep.iter().enumerate() {
        let cam = solution.camera(r);
        let fit = &solution.references[r];
        let CertificateVerdict {
            certified,
            note: lens_note,
        } = certify_reference_lens(&cam);
        if !certified {
            println!(
                "  reference ref-{}: {lens_note} (unavailable for every graphic; no uncertified inverse is used)",
                cl.frame
            );
            notes.push(format!("reference ref-{}: {lens_note}", cl.frame));
        }
        // Maps.
        let joint = solution.joint();
        let floor = confidence::floor_map(
            &joint,
            &ReferenceWorld {
                solution: &solution,
                reference: r,
                surface: MapSurface::Ground,
            },
            &fit.footprints,
        );
        let mut plane_e95 = Vec::new();
        if let Some(zp) = &zone_plane
            && let Some(m) = confidence::plane_map(
                &joint,
                &ReferenceWorld {
                    solution: &solution,
                    reference: r,
                    surface: known_surface(&solution, zp),
                },
                &fit.footprints,
                HeightRule::Footprint,
            )
            && e95_grid_note(&m).0 > 0
        {
            // The plate's front plane is a sport plane (attached to the
            // plate as set): its coverage is what the matrix judged.
            plane_e95.push(PlaneE95Entry {
                plane: zp.id,
                map: m,
                verified: true,
                note: VERIFIED_NOTE.into(),
            });
        }
        for (k, spec) in solution.input.solved_planes.iter().enumerate() {
            if solution.planes[k].is_none() {
                continue;
            }
            if let Some(m) = confidence::plane_map(
                &joint,
                &ReferenceWorld {
                    solution: &solution,
                    reference: r,
                    surface: MapSurface::Solved(k),
                },
                &fit.footprints,
                HeightRule::Footprint,
            ) && e95_grid_note(&m).0 > 0
            {
                // A plane solved from the image: fail-closed until a later
                // card's DECISIONS entry establishes its coverage (D-082).
                plane_e95.push(PlaneE95Entry {
                    plane: spec.id,
                    map: m,
                    verified: false,
                    note: UNVERIFIED_NOTE.into(),
                });
            }
        }
        // Registration patches: up to 64 of 32 px, 16 per quadrant where
        // texture allows, on the ground or a solved plane, outside the
        // excluded polygons.
        let img = &decoded[r];
        let excl: Vec<Vec<[f64; 2]>> = exclusions.get(&cl.frame).cloned().unwrap_or_default();
        let planes_now: Vec<SurfacePlane> = (0..solution.input.solved_planes.len())
            .filter_map(|k| solution.plane_at(&solution.x, k))
            .collect();
        let on_surface = |u: f64, v: f64| {
            let Some(ray) = cam.pixel_ray(ImagePoint::new(u, v)) else {
                return false;
            };
            let ground = ray.direction.z < -1e-9 && {
                let p = ray.at(-ray.origin.z / ray.direction.z);
                p.x.hypot(p.y) <= 60.0
            };
            ground
                || planes_now.iter().any(|pl| {
                    pl.intersect(&ray).is_some_and(|(uv, _)| {
                        uv.x >= 0.0
                            && uv.x <= pl.length_m()
                            && uv.y >= pl.v_min_m
                            && uv.y <= pl.v_max_m
                    })
                })
        };
        let (w, h) = (f64::from(img.width), f64::from(img.height));
        let mut picks: Vec<PatchPick> = Vec::new();
        for q in 0..4 {
            let (qx, qy) = (q % 2, q / 2);
            let allowed = |u: f64, v: f64| {
                (u >= w / 2.0) == (qx == 1)
                    && (v >= h / 2.0) == (qy == 1)
                    && !excl.iter().any(|p| polygon_contains(p, u, v))
                    && on_surface(u, v)
            };
            for p in super::patches::choose_patches(
                &img.y,
                img.width,
                img.height,
                &allowed,
                PATCHES / 4,
                PATCH_SIZE,
            ) {
                picks.push(p);
            }
        }
        // The stored luma: each patch's mean over the reference's hold,
        // registered to the reference frame (D-083 round 2; the locations
        // are the reference frame's choice above).
        let mean = hold_mean(rec, &clip, cl, &picks, &cam, threads)?;
        let patches: Vec<StillnessPatch> = picks
            .iter()
            .zip(&mean.luma)
            .map(|(p, luma)| StillnessPatch {
                u: p.u,
                v: p.v,
                size_px: p.size,
                texture: p.texture,
                luma: luma.iter().map(|x| format!("{x:03x}")).collect(),
            })
            .collect();
        let summary = |v: &[f64]| -> String {
            if v.is_empty() {
                return "none".into();
            }
            let mut s = v.to_vec();
            s.sort_by(f64::total_cmp);
            format!(
                "median {:.3} max {:.3} px",
                median(s.clone()),
                s[s.len() - 1]
            )
        };
        let mean_line = match &mean.record {
            Some(m) => format!(
                "hold mean over {} frames ({} registered, {} dropped; {} patch(es) with {} samples read at the raster edge): patch sigma {:.3} px, motion sigma at the corner {:.3} / {:.3} / {:.3} / {:.3} px (right, down, axis, ln focal); hold frames' patch displacement RMS against the raw reference frame {}, against the mean {}",
                m.frames,
                mean.registered,
                m.dropped,
                mean.clamped.len(),
                mean.clamped_samples,
                m.patch_sigma_px,
                mean.corner_sigmas_px[0],
                mean.corner_sigmas_px[1],
                mean.corner_sigmas_px[2],
                mean.corner_sigmas_px[3],
                summary(&mean.rms_raw_px),
                summary(&mean.rms_mean_px)
            ),
            None => format!(
                "NO HOLD MEAN ({}): the reference frame's own patches are stored and its registered e95 is infinite (fail-closed)",
                mean.why_not.as_deref().unwrap_or("?")
            ),
        };
        println!("  reference ref-{}: {mean_line}", cl.frame);
        notes.push(format!("reference ref-{}: {mean_line}", cl.frame));
        let quadrants = (0..4)
            .filter(|q| {
                patches
                    .iter()
                    .any(|p| (p.u >= w / 2.0) == (q % 2 == 1) && (p.v >= h / 2.0) == (q / 2 == 1))
            })
            .count();
        let b = solution.layout.references[r];
        let cov = |i: usize, j: usize| solution.covariance[b + i][b + j];
        let frames_acc: Vec<&Accumulated> = acc.iter().filter(|a| a.cluster == r).collect();
        let residuals: Vec<f64> = frames_acc
            .iter()
            .filter(|a| a.frame != cl.frame)
            .map(|a| a.residual_px)
            .collect();
        let res_summary = if residuals.is_empty() {
            "none registered (the reference frame only)".to_owned()
        } else {
            let mut s = residuals.clone();
            s.sort_by(f64::total_cmp);
            format!(
                "min {:.3} median {:.3} max {:.3} px over {}",
                s[0],
                median(s.clone()),
                s[s.len() - 1],
                s.len()
            )
        };
        let dropped_here: Vec<&(String, String)> = dropped
            .iter()
            .filter(|(id, _)| {
                id.rsplit_once('#')
                    .and_then(|(_, n)| n.parse::<u32>().ok())
                    .and_then(|n| rec.hold_of(n))
                    .is_some_and(|h| cl.holds.contains(&h))
            })
            .collect();
        let line = format!(
            "reference ref-{} (frame {}, holds {:?}): focal {:.1} px, residual {:.3} px over {} rows; {} frames accumulated, {} dropped; registration residual {}; {} patches in {} quadrants; floor map {}; plane maps {}",
            cl.frame,
            cl.frame,
            cl.holds,
            fit.ptz.focal_px,
            fit.residual_px_rms,
            fit.rows,
            frames_acc.len(),
            dropped_here.len(),
            res_summary,
            patches.len(),
            quadrants,
            floor.as_ref().map_or("none".into(), |m| format!(
                "{} evidenced nodes",
                e95_grid_note(m).0
            )),
            plane_e95
                .iter()
                .map(|e| format!(
                    "{} {} nodes{}",
                    e.plane,
                    e95_grid_note(&e.map).0,
                    if e.verified { "" } else { " (unverified)" }
                ))
                .collect::<Vec<_>>()
                .join(", ")
        );
        println!("  {line}");
        notes.push(line);
        report_refs.push(json!({
            "id": format!("ref-{}", cl.frame),
            "frame": cl.frame,
            "holds": cl.holds,
            "focal_px": fit.ptz.focal_px,
            "frame_width_at_plate_ft": null,
            "residual_px_rms": fit.residual_px_rms,
            "rows": fit.rows,
            "lens_certified": certified,
            "lens_note": lens_note,
            "frames": frames_acc.iter().map(|a| json!({
                "frame": format!("{}#{}", a.file, a.frame),
                "registration_residual_px": a.residual_px,
                "inliers": a.inliers,
                "rms8_px": a.rms8_px,
                "markings": a.items.iter().map(|i| i.label.clone()).collect::<BTreeSet<_>>(),
            })).collect::<Vec<_>>(),
            "dropped": dropped_here.iter().map(|(id, why)| json!({"frame": id, "reason": why})).collect::<Vec<_>>(),
            "patches": patches.len(),
            "patch_quadrants": quadrants,
            "hold_mean": {
                "record": mean.record.as_ref().map(|m| json!({
                    "frames": m.frames,
                    "dropped": m.dropped,
                    "patch_sigma_px": m.patch_sigma_px,
                    "motion_covariance": m.motion_covariance,
                })),
                "why_not": mean.why_not,
                "patches_read_at_the_raster_edge": mean.clamped,
                "samples_read_at_the_raster_edge": mean.clamped_samples,
                "registered": mean.registered,
                "used": mean.used,
                "dropped": mean.dropped.iter().map(|(n, why)| json!({"frame": n, "reason": why})).collect::<Vec<_>>(),
                "registration_residual_px": mean.residuals_px,
                "motion_sigma_at_corner_px": mean.corner_sigmas_px.iter().map(|v| v.is_finite().then_some(*v)).collect::<Vec<_>>(),
                "patch_displacement_rms_vs_raw_reference_px": mean.rms_raw_px,
                "patch_displacement_rms_vs_mean_px": mean.rms_mean_px,
                "definition": "per hold frame, the RMS over the patches of the displacement (across the edge for an edge patch, else its length) of the frame's patch after its registration to the reference frame, the frame's mean removed, against the raw reference frame's patch and against the stored mean; 1080p px",
            },
            // Full precision, for ACCEPTANCE §11.2a's pad independence check.
            "plane_maps": plane_e95.iter().map(|e| (e.plane, &e.map, e.verified)).map(|(id, m, verified)| json!({
                "plane": id.to_string(),
                "verified": verified,
                "x0_m": m.x0_m,
                "y0_m": m.y0_m,
                "step_m": m.step_m,
                "nx": m.nx,
                "ny": m.ny,
                "e95_m": m.e95_m.iter().map(|v| v.is_finite().then_some(*v)).collect::<Vec<_>>(),
            })).collect::<Vec<_>>(),
        }));
        references.push(ReferenceEntry {
            id: format!("ref-{}", cl.frame),
            camera: "cf".into(),
            recording: rec.rel.clone(),
            recording_sha256: rec.sha256.clone(),
            frame: u64::from(cl.frame),
            pan_rad: fit.ptz.pan_rad,
            tilt_rad: fit.ptz.tilt_rad,
            focal_px: fit.ptz.focal_px,
            k1: fit.distortion.k1,
            k2: fit.distortion.k2,
            principal_point: [solution.x[6], solution.x[7]],
            focal_ratio_range: FOCAL_RATIO_RANGE,
            covariance: [
                [cov(0, 0), cov(0, 1), cov(0, 2)],
                [cov(1, 0), cov(1, 1), cov(1, 2)],
                [cov(2, 0), cov(2, 1), cov(2, 2)],
            ],
            residual_px_rms: fit.residual_px_rms,
            frames: frames_acc
                .iter()
                .map(|a| format!("{}#{}", a.file, a.frame))
                .collect(),
            lens_certified: certified,
            lens_note,
            patches,
            patch_exclude: excl
                .into_iter()
                .map(|vertices| PatchExclude { vertices })
                .collect(),
            floor_e95: floor,
            plane_e95,
            patch_mean: mean.record,
        });
    }
    for (id, why) in dropped {
        notes.push(format!("dropped frame {id}: {why}"));
    }
    for (why, n) in skipped_obs {
        notes.push(format!("{n} observation(s) not used: {why}"));
    }
    // Error budget at the zone's top corners (6 ft 8 in batter) and at each
    // solved plane's evidenced centre.
    let budget = error_budget(&solution, zone.as_ref(), zone_plane.as_ref(), keep);
    for b in &budget {
        if let Some(flag) = b["flag"].as_str() {
            println!("  ERROR BUDGET FLAG: {flag}");
            notes.push(format!("error budget: {flag}"));
        }
    }
    let planes: Vec<VenuePlane> = solution
        .planes
        .iter()
        .enumerate()
        .filter_map(|(k, p)| {
            let p = p.as_ref()?;
            let mut plane = solution.plane_at(&solution.x, k)?;
            plane.v_max_m = match solution.input.solved_planes[k].kind {
                SolvedPlaneKind::Vertical { height_m, .. } => height_m,
                _ => plane.v_max_m,
            };
            let params = p.parameters.iter().map(|(n, v, s)| format!("{n} {v:.6} (se {s:.6})")).collect::<Vec<_>>().join(", ");
            Some(VenuePlane {
                plane,
                provenance: Provenance::Image,
                evidence: format!(
                    "solved from {} image observation(s) of the calibration recording {} jointly with the references ({}); {}",
                    p.observations,
                    rec.rel,
                    params,
                    if solution.input.solved_planes[k].dependent { "dependent: solved on the calibrated cameras, its observations move no camera" } else { "solved with the cameras" }
                ),
                covariance: p.covariance6,
                nets: Vec::new(),
            })
        })
        .collect();
    let mut planes = planes;
    for ((plane, covariance), &(_, g)) in solution
        .attached_planes()
        .into_iter()
        .zip(&solution.input.attached)
    {
        let (est, se) = solution.nuisances[g];
        planes.push(VenuePlane {
            evidence: format!(
                "the sport's plane moved with the {} offset solved from the image jointly with the references: ({:.5}, {:.5}) m, se ({:.5}, {:.5}) m",
                solution.input.nuisances[g].name, est[0], est[1], se[0], se[1]
            ),
            plane,
            provenance: Provenance::Image,
            covariance,
            nets: Vec::new(),
        });
    }
    let mount = solution.camera(0).mount;
    let venue = VenueFile {
        revision: o.revision.unwrap_or(1),
        written_by: "notele-tools calibrate venue --recording (card MB-04)".into(),
        sport: binding,
        reference_sideline: vfile::SPORT_FRAME.into(),
        surface: notele_core::field::SurfaceModel::Flat,
        crown_fit: CrownFit {
            height_m: 0.0,
            se_m: 0.0,
            adopted: false,
            surface: notele_core::field::SurfaceModel::Flat,
        },
        survey_corrections: Vec::new(),
        not_verifiable: Vec::new(),
        lenses: Vec::new(),
        cameras: vec![CameraEntry {
            id: "cf".into(),
            rotation_centre: mount.rotation_centre,
            roll_rad: mount.attitude.roll_rad,
            pitch_rad: mount.attitude.pitch_rad,
            nodal_offset_m: mount.nodal_offset_m,
            se: solution.mount_se,
        }],
        fixed_poses: Vec::new(),
        calibration: CalibrationSummary {
            residual_px_rms: solution.residual_px_rms,
            iterations: solution.iterations,
            dropped_outside_extent: 0,
            dropped_outliers: solution.dropped.len() as u64,
            skipped_frames: dropped.len() as u64,
            reflection_points_used: 0,
            notes,
            sources: geo_sources(acc, rec),
        },
        planes,
        venue_markings: Vec::new(),
        references,
        priors: prior_entries,
    };
    // The venue's sport must accept the planes (D-074 m).
    venue
        .sport(sport)
        .map_err(|e| format!("calibrated planes refused by the sport: {e}"))?;
    let text = venue.to_toml().map_err(|e| e.to_string())?;
    if let Some(parent) = out.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
    }
    std::fs::write(&out, &text).map_err(|e| format!("{}: {e}", out.display()))?;
    let report = json!({
        "format": "notele-calibration-report",
        "label": "synthetic unless the recording is real footage",
        "venue": out.display().to_string(),
        "error_model": {
            "within_px": solution.error_model.within_px,
            "between_px": solution.error_model.between_px,
            "between_estimated_px": solution.error_model.between_estimated_px,
            "clusters": solution.error_model.clusters,
        },
        "mount": {"centre_m": [mount.rotation_centre.x, mount.rotation_centre.y, mount.rotation_centre.z], "se": solution.mount_se, "principal_point": [solution.x[6], solution.x[7]], "principal_point_se_px": solution.principal_point_se_px},
        "nuisances": solution.input.nuisances.iter().zip(&solution.nuisances).map(|(g, (e, s))| json!({"name": g.name, "estimate_m": e, "se_m": s, "sigma_m": [g.sigma_x_m, g.sigma_y_m]})).collect::<Vec<_>>(),
        "planes": solution.planes.iter().zip(&solution.input.solved_planes).map(|(p, s)| json!({"id": s.id.to_string(), "solved": p.is_some(), "parameters": p.as_ref().map(|p| p.parameters.iter().map(|(n, v, se)| json!({"name": n, "value": v, "se": se})).collect::<Vec<_>>())})).collect::<Vec<_>>(),
        "references": report_refs,
        "error_budget": budget,
        "dropped_outliers": solution.dropped.len(),
    });
    let report_path = out.with_extension("calibration.json");
    std::fs::write(
        &report_path,
        serde_json::to_string_pretty(&report).unwrap_or_default() + "\n",
    )
    .map_err(|e| format!("{}: {e}", report_path.display()))?;
    println!(
        "  error model: within {:.3} px, between {:.3} px used (estimated {:.3} px), {} clusters",
        solution.error_model.within_px,
        solution.error_model.between_px,
        solution.error_model.between_estimated_px,
        solution.error_model.clusters
    );
    println!(
        "  wrote {} (schema {}) and {}",
        out.display(),
        venue.schema_version(),
        report_path.display()
    );
    Ok(true)
}

fn geo_sources(acc: &[Accumulated], rec: &Recording) -> Vec<SourceEntry> {
    let files: BTreeSet<&str> = acc.iter().map(|a| a.file.as_str()).collect();
    files
        .into_iter()
        .map(|f| SourceEntry {
            annotations: f.to_owned(),
            clip_sha256: rec.sha256.clone(),
            split: "tuning".into(),
            role: PlanRole::Moving,
            lens: "cf".into(),
            shot: None,
        })
        .collect()
}

/// Reads `--patch-exclude`: JSON `{"format": "notele-patch-exclude",
/// "references": {"<frame>": [[[u, v], ...], ...]}}`.
/// Per reference frame, its excluded image polygons.
type Exclusions = BTreeMap<u32, Vec<Vec<[f64; 2]>>>;

fn read_patch_exclude(path: Option<&Path>) -> Result<Exclusions, String> {
    let Some(p) = path else {
        return Ok(BTreeMap::new());
    };
    let text = std::fs::read_to_string(p).map_err(|e| format!("{}: {e}", p.display()))?;
    let v: Value = serde_json::from_str(&text).map_err(|e| format!("{}: {e}", p.display()))?;
    if v["format"].as_str() != Some("notele-patch-exclude") {
        return Err(format!(
            "{}: format must be notele-patch-exclude",
            p.display()
        ));
    }
    let mut out = BTreeMap::new();
    for (k, polys) in v["references"].as_object().into_iter().flatten() {
        let frame: u32 = k
            .parse()
            .map_err(|_| format!("{}: `{k}` is not a frame number", p.display()))?;
        let mut list = Vec::new();
        for poly in polys.as_array().into_iter().flatten() {
            let verts: Option<Vec<[f64; 2]>> = poly.as_array().and_then(|a| {
                a.iter()
                    .map(|q| Some([q.get(0)?.as_f64()?, q.get(1)?.as_f64()?]))
                    .collect::<Option<Vec<_>>>()
            });
            match verts {
                Some(v) if (3..=64).contains(&v.len()) => list.push(v),
                _ => {
                    return Err(format!(
                        "{}: reference {k}: a polygon needs 3 to 64 [u, v] vertices",
                        p.display()
                    ));
                }
            }
        }
        out.insert(frame, list);
    }
    Ok(out)
}

/// Variance shares at the zone's top corners and at each solved plane's
/// evidenced centre, per reference; a low-confidence sigma (a nuisance
/// group) with more than half the variance is flagged.
fn error_budget(
    s: &RefSolution,
    zone: Option<&ZoneOutline>,
    zone_plane: Option<&SurfacePlane>,
    keep: &[Cluster],
) -> Vec<Value> {
    let mut out = Vec::new();
    let parts = s.budget_parts();
    let joint = s.joint();
    for (r, cl) in keep.iter().enumerate() {
        let mut spots: Vec<(String, MapSurface, [f64; 2])> = Vec::new();
        if let (Some((_, uv, _)), Some(zp)) = (zone, zone_plane) {
            let top = uv.iter().map(|p| p[1]).fold(f64::MIN, f64::max);
            for (i, p) in uv.iter().filter(|p| (p[1] - top).abs() < 1e-9).enumerate() {
                spots.push((
                    format!("zone top corner {i} (6 ft 8 in batter)"),
                    known_surface(s, zp),
                    *p,
                ));
            }
        }
        for (k, spec) in s.input.solved_planes.iter().enumerate() {
            let Some(pl) = s.plane_at(&s.x, k) else {
                continue;
            };
            spots.push((
                format!("{} centre", spec.id),
                MapSurface::Solved(k),
                [
                    pl.length_m() / 2.0,
                    0.5 * (pl.v_min_m + pl.v_max_m.min(1.0)),
                ],
            ));
        }
        for (name, surface, at) in spots {
            let world = ReferenceWorld {
                solution: s,
                reference: r,
                surface,
            };
            let Some(a) = confidence::sensitivity(&joint, &world, at) else {
                continue;
            };
            let shares = confidence::variance_shares(&a, &parts);
            let flag = shares
                .iter()
                .filter(|(n, v)| n.starts_with("nuisance") && *v > 0.5)
                .map(|(n, v)| {
                    format!(
                        "{n} dominates the error budget at ref-{} {name}: {:.0} % of the variance",
                        cl.frame,
                        100.0 * v
                    )
                })
                .next();
            out.push(json!({
                "reference": format!("ref-{}", cl.frame),
                "where": name,
                "shares": shares.iter().map(|(n, v)| json!({"source": n, "share": v})).collect::<Vec<_>>(),
                "flag": flag,
            }));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn priors_and_reference_choices_parse() {
        let p = parse_prior("pad-distance=52ft±6in").unwrap();
        assert_eq!(p.name, "pad-distance");
        assert!((p.value - 52.0 * 0.3048).abs() < 1e-12 && (p.sigma - 0.1524).abs() < 1e-12);
        let s = parse_prior("back-slope=9.5+-0.5").unwrap();
        assert!((s.value - 9.5_f64.to_radians()).abs() < 1e-12);
        let pole = parse_prior("pole=2m±1cm:pole:one");
        assert!(pole.is_err(), "cm is not a unit here");
        let pole = parse_prior("pole=2m±0.01m:pole:one").unwrap();
        assert_eq!(pole.label.as_deref(), Some("pole:one"));
        assert!(parse_prior("pole=2m±0.01m").is_err());
        assert!(parse_prior("pad-distance=52ft").is_err());
        assert_eq!(parse_choice("auto").unwrap(), Choice::Auto);
        assert_eq!(
            parse_choice("60, 130").unwrap(),
            Choice::Frames(vec![60, 130])
        );
        assert!(parse_choice("x").is_err());
    }

    #[test]
    fn framing_thresholds_are_geometric() {
        assert!(same_framing(&Similarity::from_parts(
            1.04, 0.0, 100.0, 50.0
        )));
        assert!(!same_framing(&Similarity::from_parts(1.06, 0.0, 0.0, 0.0)));
        assert!(!same_framing(&Similarity::from_parts(1.0, 0.0, 200.0, 0.0)));
        assert!(same_framing(&Similarity::from_parts(
            0.96, 0.001, -150.0, 80.0
        )));
    }

    #[test]
    fn the_rotation_mapper_is_the_identity_for_no_motion_and_follows_a_zoom() {
        let cam = CameraModel {
            mount: notele_core::camera::CameraMount {
                camera: notele_core::CameraId("t".into()),
                rotation_centre: notele_core::geometry::FieldPoint::new(130.0, 3.0, 7.6),
                attitude: Default::default(),
                nodal_offset_m: 0.0,
            },
            raster: notele_core::geometry::ImageSize::HD_1080,
            principal_point: ImagePoint::new(962.0, 538.0),
            max_valid_radius: 0.9,
            pose: notele_core::camera::CameraPose {
                ptz: notele_core::camera::Ptz {
                    pan_rad: -1.6,
                    tilt_rad: 0.06,
                    focal_px: 28000.0,
                },
                distortion: notele_core::camera::RadialDistortion { k1: -0.05, k2: 0.0 },
            },
        };
        let id = rotation_mapper(&cam, &Similarity::IDENTITY).unwrap();
        let p = ImagePoint::new(300.0, 900.0);
        assert!(id(p).unwrap().distance(p) < 1e-6);
        // A pure zoom about the centre: a frame pixel maps back by 1/s.
        let z = Similarity::from_parts(1.1, 0.0, 0.0, 0.0);
        let m = rotation_mapper(&cam, &z).unwrap();
        let q = m(ImagePoint::new(960.0 + 110.0, 540.0)).unwrap();
        assert!((q.u - (960.0 + 100.0)).abs() < 0.3, "{q:?}");
    }
}
