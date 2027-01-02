//! `eval reg` (card MB-04r, D-083; ACCEPTANCE §11.4 T-REG, §11.3 T-WRONG):
//! the render's registered pose source and gate
//! (`notele_render::process::registered`, `notele_render::register` and the
//! core gate) run on synthetic ballpark clips and judged against their
//! truth. Truth is read only to judge, never by the registration.
//!
//! Per clip (and per media leg: the clip as rendered, or a camera-file
//! encode brought back through the intake path, [`media`]) and per
//! calibrated venue it reports the accepted share and the refusals by
//! reason, the per-frame registration error against the true camera, T-REG
//! accuracy (the true in-plane error of the zone's corners against their
//! published sample e95 and against the graphic's e95, coverage >= 95 % and
//! none above 2x), refusal before error and T-WRONG at the zone's 1.5 in
//! and 3 in, the zone's availability per framing width at both limits and
//! both verifier rules (the line rule, and the patch consensus where the
//! line verifier has no coverage) and both registered-e95 rules (as shipped,
//! `pose::registered::REGISTERED_E95_GATES`, and the labelled diagnostic
//! "registered e95 trusted"), T-REG with the reference term of the
//! covariance used and without it (round 1's covariance, D-083 round 2),
//! the accepted frames on a reference whose patches are not hold-averaged
//! (their registered e95 is infinite), the pad graphic's registration-only
//! ratio (its map is unverified, so its e95 is infinite: information
//! only), the expected gate-off windows of `SYN-BSB-GATEOFF`, the accepted
//! share against game time on `game/`, mount shifts, and with `--inject`
//! the verifier-change counts (decision 8). Every report is labelled
//! `synthetic`; the matte is the suite's matte truth (every pixel
//! paintable: MB-03a draws no players), labelled `matte truth`.

pub mod media;
pub mod summary;

use crate::annotate::simulate::venue_planes;
use crate::calibrate::confcal_registered::BATTER_HEIGHTS_IN;
use media::Leg;
use notele_core::camera::{CameraModel, CameraMount, CameraPose, MountAttitude, Projection, Ptz};
use notele_core::confidence::plane_area_samples;
use notele_core::field::{PlaneId, SurfacePlane};
use notele_core::gate::GateThresholds;
use notele_core::geometry::{FieldPoint, ImagePoint, ImageSize, SurfacePoint};
use notele_core::pose::registered::{self as reg, ReferenceMotion, RegistrationRefusal};
use notele_core::scene::{Anchor, Graphic, Shape};
use notele_core::sport::SportDefinition;
use notele_core::sport::graphics::GraphicsFile;
use notele_core::time::FrameId;
use notele_core::venue::file::VenueFile;
use notele_render::process::registered::{RegisteredGraphicGate, RegisteredShot};
use notele_render::stillness::{MatteView, StillnessCheck};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Instant;

const INCH: f64 = 0.0254;
/// The zone limits every availability figure is given at (D-078: the
/// zone's limit is 3 in, `zone_wrong_limit` in the sport file; 1.5 in is
/// reported beside it), inches.
pub const LIMITS_IN: [f64; 2] = [1.5, 3.0];
/// Framing widths at the plate the availability is split by, feet (bin
/// lower edges).
pub const WIDTH_BINS_FT: [f64; 5] = [0.0, 15.0, 20.0, 25.0, 30.0];
/// A gain above this is a graphic on air (T-WRONG).
pub const SHOWN_GAIN: f64 = 1.0 / 255.0;

const USAGE: &str = "eval reg --summary <out dir> | eval reg --venue <venue.toml> [--also-venue <venue.toml>] [--graphics <file>] [--compress none|h264:<Mb/s>[@<id part>,...]]... [--regenerate] [--full-raster] [--inject <every n>] [--time] [--threads N] [--max-frames N] [--diagnostic-max-residual-px X]... [--keep-media] --out <dir> <suite dir | clip dir>...";

/// A calibrated venue as the evaluation uses it.
struct Site {
    name: String,
    shot: RegisteredShot,
    sport: SportDefinition,
    zones: Vec<Zone>,
    pad: Option<(Graphic, PlaneId, Vec<[f64; 2]>)>,
    /// Per reference, the true camera of its calibration-recording frame at
    /// the clip's raster (judging only): the registration error is the
    /// fitted motion against the true motion from it.
    true_refs: Vec<Option<CameraModel>>,
}

/// The true cameras of a venue's reference frames (their calibration
/// recording's truth under the suite root), at `raster`.
fn true_references(
    venue: &VenueFile,
    root: Option<&Path>,
    raster: ImageSize,
) -> Vec<Option<CameraModel>> {
    venue
        .references
        .iter()
        .map(|r| {
            let dir = root?.join(&r.recording);
            let clip: Value =
                serde_json::from_str(&std::fs::read_to_string(dir.join("clip.json")).ok()?).ok()?;
            let lines = truth_lines(&dir, &clip).ok()?;
            let mut cam = lines.get(usize::try_from(r.frame).ok()?)?.camera.clone();
            let k = f64::from(raster.width) / f64::from(cam.raster.width);
            cam.raster = raster;
            cam.principal_point =
                ImagePoint::new(cam.principal_point.u * k, cam.principal_point.v * k);
            cam.pose.ptz.focal_px *= k;
            Some(cam)
        })
        .collect()
}

/// The zone at one batter height: its graphic, plane, corners and samples.
struct Zone {
    graphic: Graphic,
    plane: PlaneId,
    corners: Vec<[f64; 2]>,
    samples: Vec<[f64; 2]>,
}

/// The zone graphic of the sport at a batter height (zero trims).
fn zone_graphic(sport: &SportDefinition, height_in: f64) -> Option<Zone> {
    use notele_core::sport::Value as SV;
    let s = sport
        .apply(
            &sport.initial_state(),
            "set_batter",
            &[("height", SV::Length(height_in * INCH))],
        )
        .ok()?;
    let built = sport.graphics(&s, &Default::default());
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
            let corners: Vec<[f64; 2]> = vertices
                .iter()
                .map(|v| {
                    [
                        origin.x + ch * v.x - sh * v.y,
                        origin.y + sh * v.x + ch * v.y,
                    ]
                })
                .collect();
            let samples = plane_area_samples(&corners);
            return Some(Zone {
                graphic: g.clone(),
                plane: pid,
                corners,
                samples,
            });
        }
    }
    None
}

fn load_site(
    path: &Path,
    graphics: Option<&Path>,
    raster: ImageSize,
    root: Option<&Path>,
) -> Result<Site, String> {
    let venue = VenueFile::parse(&crate::calibrate::input::text(path)?)
        .map_err(|e| format!("{}: {e}", path.display()))?;
    let true_refs = true_references(&venue, root, raster);
    let (nominal, _) = crate::calibrate::input::sport(&venue.sport)?;
    let sport = venue.sport(&nominal).map_err(|e| e.to_string())?;
    let field = venue.field_model(&nominal).map_err(|e| e.to_string())?;
    let shot = RegisteredShot::from_parts(venue, sport.clone(), field, raster)?;
    let zones = BATTER_HEIGHTS_IN
        .iter()
        .filter_map(|h| zone_graphic(&sport, *h))
        .collect::<Vec<_>>();
    if zones.len() != BATTER_HEIGHTS_IN.len() {
        return Err(format!("{}: the sport has no zone graphic", path.display()));
    }
    let pad = match graphics {
        Some(g) => {
            let text = std::fs::read_to_string(g).map_err(|e| format!("{}: {e}", g.display()))?;
            let file = GraphicsFile::from_toml_str(&g.display().to_string(), &text, &sport)
                .map_err(|e| {
                    format!(
                        "{}: {}",
                        g.display(),
                        e.errors
                            .iter()
                            .map(|x| x.to_string())
                            .collect::<Vec<_>>()
                            .join("; ")
                    )
                })?;
            file.graphics()
                .iter()
                .zip(file.graphic_names())
                .find(|(_, n)| n.as_str() == "pad_logo")
                .and_then(|(g, _)| {
                    let (surface, samples) =
                        notele_render::process::registered::surface_samples(g)?;
                    Some((g.clone(), *surface.plane()?, samples))
                })
        }
        None => None,
    };
    Ok(Site {
        name: path.display().to_string(),
        shot,
        sport,
        zones,
        pad,
        true_refs,
    })
}

/// One line of the clip's truth, read for judging.
struct Truth {
    camera: CameraModel,
    width_ft: f64,
    expected_off: Option<String>,
    time_h: Option<f64>,
}

fn truth_lines(dir: &Path, clip: &Value) -> Result<Vec<Truth>, String> {
    let o = &clip["optics"];
    let pp = ImagePoint::new(
        o["principal_point"]["u"]
            .as_f64()
            .ok_or("clip.json: optics")?,
        o["principal_point"]["v"]
            .as_f64()
            .ok_or("clip.json: optics")?,
    );
    let raster = ImageSize {
        width: o["raster"]["width"].as_u64().ok_or("clip.json: raster")? as u32,
        height: o["raster"]["height"].as_u64().ok_or("clip.json: raster")? as u32,
    };
    let max_valid_radius = o["max_valid_radius"].as_f64().unwrap_or(0.9);
    let p = dir.join("truth.jsonl");
    let text = std::fs::read_to_string(&p).map_err(|e| format!("{}: {e}", p.display()))?;
    let mut out = Vec::new();
    for (n, line) in text.lines().enumerate() {
        let d: Value =
            serde_json::from_str(line).map_err(|e| format!("{}:{}: {e}", p.display(), n + 1))?;
        let f = |v: &Value| v.as_f64().unwrap_or(f64::NAN);
        let m = &d["mount"];
        let camera = CameraModel {
            mount: CameraMount {
                camera: notele_core::CameraId("truth".into()),
                rotation_centre: FieldPoint::new(
                    f(&m["rotation_centre"]["x_m"]),
                    f(&m["rotation_centre"]["y_m"]),
                    f(&m["rotation_centre"]["z_m"]),
                ),
                attitude: MountAttitude {
                    roll_rad: f(&m["attitude"]["roll_rad"]),
                    pitch_rad: f(&m["attitude"]["pitch_rad"]),
                },
                nodal_offset_m: f(&m["nodal_offset_m"]),
            },
            raster,
            principal_point: pp,
            max_valid_radius,
            pose: CameraPose {
                ptz: Ptz {
                    pan_rad: f(&d["ptz"]["pan_rad"]),
                    tilt_rad: f(&d["ptz"]["tilt_rad"]),
                    focal_px: f(&d["ptz"]["focal_px"]),
                },
                distortion: notele_core::camera::RadialDistortion {
                    k1: f(&d["distortion"]["k1"]),
                    k2: f(&d["distortion"]["k2"]),
                },
            },
        };
        // The truth's own rotation must be the camera's (a check on this
        // reader, not on the registration).
        if let Some(rows) = d["rotation_field_to_camera"].as_array() {
            let r = camera.rotation();
            for (i, row) in rows.iter().enumerate().take(3) {
                for j in 0..3 {
                    let want = row[j].as_f64().unwrap_or(f64::NAN);
                    if (r.m[i][j] - want).abs().partial_cmp(&1e-9) != Some(std::cmp::Ordering::Less)
                    {
                        return Err(format!(
                            "{}:{}: the truth camera does not reproduce rotation_field_to_camera",
                            p.display(),
                            n + 1
                        ));
                    }
                }
            }
        }
        let expected_off = match d["expected_gate"].as_str() {
            None | Some("on") => None,
            Some(_) => Some(
                d["expected_gate_reason"]
                    .as_str()
                    .unwrap_or("off")
                    .to_owned(),
            ),
        };
        out.push(Truth {
            camera,
            width_ft: f(&d["framing"]["frame_width_at_plate_ft"]),
            expected_off,
            time_h: d["light"]["time_since_references_s"]
                .as_f64()
                .map(|s| s / 3600.0),
        });
    }
    Ok(out)
}

/// The in-plane error of a node `uv` of the calibrated plane `cal`, drawn
/// through `drawn` and seen by the true camera on the true plane `truth`
/// (D-082 (k)'s method); `None` when it is not drawn or not seen.
fn plane_error(
    drawn: &CameraModel,
    true_cam: &CameraModel,
    cal: &SurfacePlane,
    truth: &SurfacePlane,
    uv: [f64; 2],
) -> Option<f64> {
    let q = drawn.project(cal.point(SurfacePoint::new(uv[0], uv[1])))?;
    let ray = true_cam.pixel_ray(q)?;
    let (hit, _) = truth.intersect(&ray)?;
    Some((hit.x - uv[0]).hypot(hit.y - uv[1]))
}

/// The true plane in the calibrated plane's coordinates (the same lateral
/// position and height from the foot), as `eval confcal` re-bases a
/// solved plane.
fn aligned(truth: &SurfacePlane, cal: &SurfacePlane) -> SurfacePlane {
    let (ta, tb) = (truth.base_a, truth.base_b);
    let len = truth.length_m();
    let e = [(tb.x - ta.x) / len, (tb.y - ta.y) / len];
    let s = (cal.base_a.x - ta.x) * e[0] + (cal.base_a.y - ta.y) * e[1];
    let a = SurfacePoint::new(ta.x + s * e[0], ta.y + s * e[1]);
    let l = cal.length_m();
    SurfacePlane {
        base_a: a,
        base_b: SurfacePoint::new(a.x + l * e[0], a.y + l * e[1]),
        v_max_m: truth.v_max_m.max(cal.v_max_m),
        ..truth.clone()
    }
}

/// RMS over a grid of the raster of the image distance between where the
/// published camera and the true camera see the same scene point (the
/// published ray's ground hit, or 130 m along it above the horizon),
/// 1080p-equivalent px.
fn image_error_rms(published: &CameraModel, true_cam: &CameraModel, px_scale: f64) -> f64 {
    let (w, h) = (
        f64::from(published.raster.width),
        f64::from(published.raster.height),
    );
    let (mut ss, mut n) = (0.0, 0.0);
    for j in 0..5 {
        for i in 0..9 {
            let q = ImagePoint::new(
                w * (0.05 + 0.1125 * f64::from(i)),
                h * (0.1 + 0.2 * f64::from(j)),
            );
            let Some(ray) = published.pixel_ray(q) else {
                continue;
            };
            let t = if ray.direction.z < -1e-9 {
                (-ray.origin.z / ray.direction.z).min(400.0)
            } else {
                130.0
            };
            if let Some(p) = true_cam.project(ray.at(t)) {
                ss += (p.distance(q) * px_scale).powi(2);
                n += 1.0;
            }
        }
    }
    if n > 0.0 { (ss / n).sqrt() } else { f64::NAN }
}

fn width_bin(w: f64) -> usize {
    WIDTH_BINS_FT.iter().rposition(|lo| w >= *lo).unwrap_or(0)
}

fn bin_name(i: usize) -> String {
    match WIDTH_BINS_FT.get(i + 1) {
        Some(hi) => format!("{:.0} to {:.0} ft", WIDTH_BINS_FT[i], hi),
        None => format!("{:.0} ft and over", WIDTH_BINS_FT[i]),
    }
}

/// T-REG's tally: true error against the published e95.
#[derive(Clone, Debug, Default)]
struct Ratio {
    n: u64,
    covered: u64,
    above_15: u64,
    above_2: u64,
    worst: f64,
}

impl Ratio {
    fn add(&mut self, err: f64, e95: f64) {
        if !(err.is_finite() && e95.is_finite() && e95 > 0.0) {
            return;
        }
        self.n += 1;
        self.covered += u64::from(err <= e95);
        self.above_15 += u64::from(err > 1.5 * e95);
        self.above_2 += u64::from(err > 2.0 * e95);
        self.worst = self.worst.max(err / e95);
    }

    fn json(&self) -> Value {
        json!({
            "n": self.n,
            "coverage_pct": if self.n > 0 { 100.0 * self.covered as f64 / self.n as f64 } else { f64::NAN },
            "above_1_5x": self.above_15,
            "above_2x": self.above_2,
            "worst_ratio": self.worst,
            "pass": (self.n > 0).then_some(self.covered as f64 >= 0.95 * self.n as f64 && self.above_2 == 0),
        })
    }
}

/// Per framing-width bin: (frames, zone-height-frames shown).
type WidthBins = [(u64, u64); 5];

/// Everything one (leg, venue) run of one clip counts.
#[derive(Default)]
struct Counts {
    frames: u64,
    accepted: u64,
    reacquire_frames: u64,
    refusals: BTreeMap<String, u64>,
    err_ss: f64,
    err_n: u64,
    err_max: f64,
    pan_ss: f64,
    centre_pan_ss: f64,
    centre_tilt_ss: f64,
    pose_ss: f64,
    pose_n: u64,
    corners_own: Ratio,
    corners_graphic: Ratio,
    corners_own_inflated: Ratio,
    corners_graphic_inflated: Ratio,
    corners_own_jack: Ratio,
    corners_graphic_jack: Ratio,
    corners_own_corr: Ratio,
    corners_graphic_corr: Ratio,
    /// With the reference term (`Fit::covariance_used`, D-083 round 2).
    corners_own_ref: Ratio,
    corners_graphic_ref: Ratio,
    /// Accepted frames on a reference without the hold-mean record (their
    /// registered e95 is infinite), by reference id.
    not_hold_averaged: BTreeMap<String, u64>,
    rbe: [u64; 2],
    rbe_max_in: f64,
    /// [e95 rule][limit][mode]: frames shown with true error above the
    /// limit.
    twrong: [[[u64; 2]; 2]; 2],
    /// [e95 rule][limit][mode][width bin]: (frames, zone-height-frames
    /// shown).
    avail: [[[WidthBins; 2]; 2]; 2],
    /// [e95 rule][limit][mode][width bin]: 6 ft 8 in frames shown.
    avail_tallest: [[[[u64; 5]; 2]; 2]; 2],
    off_frames: u64,
    /// [e95 rule][limit][mode]: zone-height-frames shown inside an expected
    /// window.
    off_shown: [[[u64; 2]; 2]; 2],
    off_reasons: BTreeMap<String, u64>,
    game_bins: BTreeMap<String, (u64, u64)>,
    e95_tallest_in: [Vec<f64>; 5],
    e95_tallest_r1_in: [Vec<f64>; 5],
    pad_reg_only: Ratio,
    line_covered: u64,
    inject: Inject,
    times_track_us: Vec<f64>,
    times_reacquire_us: Vec<f64>,
    times_still_us: Vec<f64>,
    camera_moved_frames: u64,
    /// The contrast rule (D-083 review round 3): frames refused
    /// `contrast_drop` without a recent frame of the track (the first frame
    /// of a track), the statistic on accepted frames and on the frames it
    /// refused by measurement.
    contrast_no_history: u64,
    contrast_accepted: Vec<f64>,
    contrast_refused: Vec<f64>,
    /// One line per frame (frames.jsonl).
    lines: Vec<String>,
}

#[derive(Default)]
struct Inject {
    injected: u64,
    line_covered: u64,
    line_cuts: u64,
    consensus_cuts: u64,
    line_cut_consensus_passed: u64,
    neither: u64,
    /// Neither cut, with the true zone error above the zone's cut
    /// threshold (inches): listed.
    neither_above_cut: Vec<Value>,
    neither_max_true_in: f64,
    by_magnitude: BTreeMap<String, [u64; 3]>,
}

fn quantiles(mut v: Vec<f64>) -> Value {
    v.retain(|x| x.is_finite());
    v.sort_by(f64::total_cmp);
    let q = |f: f64| {
        v.get(((v.len().max(1) - 1) as f64 * f).round() as usize)
            .copied()
    };
    json!({"n": v.len(), "median": q(0.5), "p95": q(0.95), "p99": q(0.99), "max": v.last()})
}

impl Counts {
    fn json(&self) -> Value {
        let modes = ["line_rule", "consensus_where_uncovered"];
        let mut avail = [serde_json::Map::new(), serde_json::Map::new()];
        let mut tw = [serde_json::Map::new(), serde_json::Map::new()];
        let mut off = [serde_json::Map::new(), serde_json::Map::new()];
        for ei in 0..2 {
            for (li, l) in LIMITS_IN.iter().enumerate() {
                for (mi, m) in modes.iter().enumerate() {
                    let mut bins = serde_json::Map::new();
                    for b in 0..5 {
                        let (f, s) = self.avail[ei][li][mi][b];
                        if f == 0 {
                            continue;
                        }
                        bins.insert(
                            bin_name(b),
                            json!({
                                "frames": f,
                                "shown_share_all_heights": s as f64 / (f as f64 * BATTER_HEIGHTS_IN.len() as f64),
                                "shown_share_6ft8": self.avail_tallest[ei][li][mi][b] as f64 / f as f64,
                            }),
                        );
                    }
                    avail[ei].insert(format!("{l} in, {m}"), Value::Object(bins));
                    tw[ei].insert(format!("{l} in, {m}"), json!(self.twrong[ei][li][mi]));
                    off[ei].insert(format!("{l} in, {m}"), json!(self.off_shown[ei][li][mi]));
                }
            }
        }
        let [avail, avail_trusted] = avail;
        let [tw, tw_trusted] = tw;
        let [off, off_trusted] = off;
        let e95q = |v: &[Vec<f64>; 5]| -> serde_json::Map<String, Value> {
            (0..5)
                .filter(|b| !v[*b].is_empty())
                .map(|b| (bin_name(b), quantiles(v[b].clone())))
                .collect()
        };
        let e95 = e95q(&self.e95_tallest_in);
        let e95_r1 = e95q(&self.e95_tallest_r1_in);
        json!({
            "frames": self.frames,
            "accepted": self.accepted,
            "accepted_share": if self.frames > 0 { self.accepted as f64 / self.frames as f64 } else { 0.0 },
            "reacquire_frames": self.reacquire_frames,
            "refusals": self.refusals,
            "camera_moved_frames": self.camera_moved_frames,
            "contrast_rule": {
                "rule": format!("refused contrast_drop when the median inlier LK gain over the same patches' gain on the track's last {} matched frames is below {} (D-083 review round 3, a refusal narrower than SPEC §21.4), or with no such frame (the first frame of a track)", reg::CONTRAST_HISTORY, reg::MIN_CONTRAST_RATIO),
                "min_contrast_ratio": reg::MIN_CONTRAST_RATIO,
                "refused_measured": self.contrast_refused.len(),
                "refused_without_history": self.contrast_no_history,
                "refused_measured_values": self.contrast_refused,
                "accepted_min": self.contrast_accepted.iter().copied().fold(f64::INFINITY, f64::min),
                "accepted": quantiles(self.contrast_accepted.clone()),
            },
            "registration_error_px": {
                "rms_over_accepted_frames": if self.err_n > 0 { (self.err_ss / self.err_n as f64).sqrt() } else { f64::NAN },
                "pan_rms": if self.err_n > 0 { (self.pan_ss / self.err_n as f64).sqrt() } else { f64::NAN },
                "centre_pan_rms": if self.err_n > 0 { (self.centre_pan_ss / self.err_n as f64).sqrt() } else { f64::NAN },
                "centre_tilt_rms": if self.err_n > 0 { (self.centre_tilt_ss / self.err_n as f64).sqrt() } else { f64::NAN },
                "centre_note": "centre_pan_rms and centre_tilt_rms: at the raster centre only, the statistic MB-06a and MB-06p report as per-frame pan and tilt error",
                "max_frame_rms": self.err_max,
                "frames": self.err_n,
                "definition": "per accepted frame, the RMS over a 9 x 5 grid of the raster of the image distance between where a reference pixel's content is in the frame by the registration (the calibrated reference camera and the fitted motion) and by the truth (the true camera of the reference's calibration-recording frame and the true motion to the frame); 1080p-equivalent px: the image motion's error, as MB-06a measures it, without the calibration's pose error",
            },
            "pose_error_px": {
                "rms_over_accepted_frames": if self.pose_n > 0 { (self.pose_ss / self.pose_n as f64).sqrt() } else { f64::NAN },
                "definition": "per accepted frame, the RMS over a 9 x 5 grid of the image distance between where the published and the true camera see the published ray's ground point (130 m along it above the horizon); the calibration's error and the registration's together; 1080p-equivalent px",
            },
            "t_reg_zone_corners": {
                "covariance_in_use": format!("{:?}", reg::COVARIANCE_IN_USE),
                "note": "vs_corner_sample_e95 and vs_graphic_e95 are the fit's covariance alone (round 1's); with_the_reference_term adds the reference term (Fit::covariance_used, D-083 round 2), the registered e95 the gate reads, infinite (not counted) on a reference whose patches are not hold-averaged",
                "vs_corner_sample_e95": self.corners_own.json(),
                "vs_graphic_e95": self.corners_graphic.json(),
                "with_the_reference_term": {
                    "vs_corner_sample_e95": self.corners_own_ref.json(),
                    "vs_graphic_e95": self.corners_graphic_ref.json(),
                },
                "with_the_cluster_inflated_covariance": {
                    "vs_corner_sample_e95": self.corners_own_inflated.json(),
                    "vs_graphic_e95": self.corners_graphic_inflated.json(),
                },
                "with_the_jackknife_inflated_covariance": {
                    "vs_corner_sample_e95": self.corners_own_jack.json(),
                    "vs_graphic_e95": self.corners_graphic_jack.json(),
                },
                "with_the_correlated_inflated_covariance": {
                    "vs_corner_sample_e95": self.corners_own_corr.json(),
                    "vs_graphic_e95": self.corners_graphic_corr.json(),
                },
                "heights_in": BATTER_HEIGHTS_IN,
            },
            "refusal_before_error": {
                "published_frames_above_1_in_at_any_zone_sample": self.rbe[0],
                "published_frames_above_2_in_at_any_zone_sample": self.rbe[1],
                "largest_true_zone_error_in": self.rbe_max_in,
                "rule": "the zone's cut thresholds at 1.5 in and 3 in (2/3 of the limit), regardless of e95; must be 0",
            },
            "accepted_frames_on_references_not_hold_averaged": {
                "note": "reference patches not hold-averaged: the reference has no [reference.patch_mean]; its registered e95 is infinite (fail-closed)",
                "by_reference": self.not_hold_averaged,
            },
            "registered_e95_gates": reg::REGISTERED_E95_GATES,
            "t_wrong_zone_frames_shown_above_limit": tw,
            "zone_availability": avail,
            "diagnostic_registered_e95_trusted": {
                "label": "DIAGNOSTIC: the registered e95 trusted (pose::registered::REGISTERED_E95_GATES as if true); not shipped",
                "t_wrong_zone_frames_shown_above_limit": tw_trusted,
                "zone_availability": avail_trusted,
                "gateoff_zone_height_frames_shown_inside": off_trusted,
            },
            "zone_published_e95_6ft8_in": e95,
            "zone_published_e95_6ft8_in_without_the_reference_term": e95_r1,
            "line_verifier_covered_frames": self.line_covered,
            "gateoff": {
                "expected_off_frames": self.off_frames,
                "zone_height_frames_shown_inside": off,
                "reasons": self.off_reasons,
            },
            "game_time_bins": self.game_bins.iter().map(|(k, (f, a))| (k.clone(), json!({"frames": f, "accepted": a, "accepted_share": *a as f64 / (*f).max(1) as f64}))).collect::<serde_json::Map<_, _>>(),
            "pad_registration_only": {
                "note": "the pad map is verified = false (D-082 q): its e95 is infinite and the gate never shows it; this is the true error against 1.5 x the registration-only part, information only",
                "ratio": self.pad_reg_only.json(),
            },
            "verifier_change": {
                "injected": self.inject.injected,
                "line_verifier_covered": self.inject.line_covered,
                "line_verifier_cuts": self.inject.line_cuts,
                "consensus_cuts": self.inject.consensus_cuts,
                "line_cut_but_consensus_passed": self.inject.line_cut_consensus_passed,
                "neither_cut": self.inject.neither,
                "neither_cut_largest_true_zone_error_in": self.inject.neither_max_true_in,
                "neither_cut_above_the_cut_threshold": self.inject.neither_above_cut,
                "by_magnitude": self.inject.by_magnitude.iter().map(|(k, v)| (k.clone(), json!({"injected": v[0], "consensus_cuts": v[1], "line_cuts": v[2]}))).collect::<serde_json::Map<_, _>>(),
            },
            "time_us": {
                "tracking_frames": quantiles(self.times_track_us.clone()),
                "reacquire_frames": quantiles(self.times_reacquire_us.clone()),
                "stillness_search": quantiles(self.times_still_us.clone()),
            },
        })
    }
}

struct Options {
    venues: Vec<PathBuf>,
    also: Vec<PathBuf>,
    graphics: Option<PathBuf>,
    legs: Vec<(Leg, Vec<String>)>,
    regenerate: bool,
    full_raster: bool,
    inject: Option<u32>,
    time: bool,
    threads: usize,
    max_frames: Option<u32>,
    /// Diagnostic residual bounds (1080p px) instead of SPEC's 0.5 px,
    /// each a run beside the shipped one: every report of one is labelled a
    /// diagnostic (D-083).
    diagnostic_residual_px: Vec<f64>,
    /// Keep the regenerated and transcoded media under `<out>/.media`.
    keep_media: bool,
    out: PathBuf,
    inputs: Vec<PathBuf>,
}

fn parse(args: &[String]) -> Result<Options, String> {
    let mut o = Options {
        venues: Vec::new(),
        also: Vec::new(),
        graphics: None,
        legs: Vec::new(),
        regenerate: false,
        full_raster: false,
        inject: None,
        time: false,
        threads: 16,
        max_frames: None,
        diagnostic_residual_px: Vec::new(),
        keep_media: false,
        out: PathBuf::new(),
        inputs: Vec::new(),
    };
    let mut out = None;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        let mut v = || {
            it.next()
                .cloned()
                .ok_or(format!("{a} needs a value\n{USAGE}"))
        };
        match a.as_str() {
            "--venue" => o.venues.push(PathBuf::from(v()?)),
            "--also-venue" => o.also.push(PathBuf::from(v()?)),
            "--graphics" => o.graphics = Some(PathBuf::from(v()?)),
            "--compress" => {
                let s = v()?;
                let (leg, only) = match s.split_once('@') {
                    Some((l, list)) => (l.to_owned(), list.split(',').map(str::to_owned).collect()),
                    None => (s.clone(), Vec::new()),
                };
                o.legs.push((Leg::parse(&leg)?, only));
            }
            "--regenerate" => o.regenerate = true,
            "--keep-media" => o.keep_media = true,
            "--full-raster" => o.full_raster = true,
            "--inject" => {
                o.inject = Some(v()?.parse().map_err(|_| "--inject needs a whole number")?)
            }
            "--time" => o.time = true,
            "--threads" => {
                o.threads = v()?.parse().map_err(|_| "--threads needs a whole number")?
            }
            "--max-frames" => {
                o.max_frames = Some(
                    v()?.parse()
                        .map_err(|_| "--max-frames needs a whole number")?,
                )
            }
            "--diagnostic-max-residual-px" => {
                let x: f64 = v()?
                    .parse()
                    .map_err(|_| "--diagnostic-max-residual-px needs a number")?;
                if !(x.is_finite() && x > 0.0) {
                    return Err("--diagnostic-max-residual-px must be positive".into());
                }
                if !o.diagnostic_residual_px.contains(&x) {
                    o.diagnostic_residual_px.push(x);
                }
            }
            "--out" => out = Some(PathBuf::from(v()?)),
            p if !p.starts_with("--") => o.inputs.push(PathBuf::from(p)),
            other => return Err(format!("eval reg: unknown option {other}\n{USAGE}")),
        }
    }
    o.out = out.ok_or_else(|| format!("eval reg needs --out\n{USAGE}"))?;
    if o.venues.len() != 1 {
        return Err(format!("eval reg needs one --venue\n{USAGE}"));
    }
    if o.inputs.is_empty() {
        return Err(format!("eval reg needs a suite or clip directory\n{USAGE}"));
    }
    if o.legs.is_empty() {
        o.legs.push((Leg::Clean, Vec::new()));
    }
    Ok(o)
}

/// Every clip directory (a `clip.json` of a ballpark clip) under `p`,
/// sorted.
fn clips_under(p: &Path, out: &mut Vec<PathBuf>) {
    if p.join("clip.json").is_file() && p.join("truth.jsonl").is_file() {
        out.push(p.to_path_buf());
        return;
    }
    let Ok(rd) = std::fs::read_dir(p) else { return };
    let mut dirs: Vec<PathBuf> = rd
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|d| d.is_dir())
        .collect();
    dirs.sort();
    for d in dirs {
        if d.file_name()
            .is_some_and(|n| n.to_string_lossy().starts_with('.'))
        {
            continue;
        }
        clips_under(&d, out);
    }
}

/// `eval reg` (module docs).
pub fn main(args: &[String]) -> Result<bool, String> {
    if let [flag, dir] = args
        && flag == "--summary"
    {
        return summary::main(Path::new(dir));
    }
    let o = parse(args)?;
    std::fs::create_dir_all(&o.out).map_err(|e| format!("{}: {e}", o.out.display()))?;
    let mut clips = Vec::new();
    for p in &o.inputs {
        clips_under(p, &mut clips);
    }
    if clips.is_empty() {
        return Err("eval reg: no clip found under the inputs".into());
    }
    let mut all_ok = true;
    for dir in &clips {
        match run_clip(&o, dir) {
            Ok(ok) => all_ok &= ok,
            Err(e) => {
                all_ok = false;
                eprintln!("eval reg {}: {e}", dir.display());
            }
        }
    }
    Ok(all_ok)
}

fn clip_id(dir: &Path) -> String {
    media::suite_of(dir).map_or_else(
        || {
            dir.file_name()
                .map_or_else(|| "clip".into(), |n| n.to_string_lossy().into_owned())
        },
        |(_, id)| id,
    )
}

fn run_clip(o: &Options, dir: &Path) -> Result<bool, String> {
    let id = clip_id(dir);
    let clip: Value = serde_json::from_str(
        &std::fs::read_to_string(dir.join("clip.json")).map_err(|e| format!("clip.json: {e}"))?,
    )
    .map_err(|e| format!("clip.json: {e}"))?;
    if clip["format"].as_str() != Some("notele-synth-ballpark") {
        return Ok(true);
    }
    let legs: Vec<Leg> = o
        .legs
        .iter()
        .filter(|(_, only)| only.is_empty() || only.iter().any(|s| id.contains(s.as_str())))
        .map(|(l, _)| l.clone())
        .collect();
    let leg_out = |leg: &Leg| o.out.join(&id).join(leg.name());
    let pending: Vec<Leg> = legs
        .iter()
        .filter(|l| !leg_out(l).join("reg.json").is_file())
        .cloned()
        .collect();
    if pending.is_empty() {
        eprintln!("eval reg {id}: every leg done, skipped");
        return Ok(true);
    }
    // Media: the clip's own, or re-rendered from its recipe into scratch.
    let media_dir = o.out.join(".media").join(&id);
    let mut judge_dir = dir.to_path_buf();
    let mut note = String::new();
    let mut mov = dir.join("clip.mov");
    let kept = media_dir.join("clip");
    if !o.full_raster && !mov.is_file() && kept.join("clip.mov").is_file() {
        // Media kept by an earlier `--keep-media` run.
        judge_dir = kept.clone();
        mov = kept.join("clip.mov");
        note = "restored in-process from the manifest recipe by an earlier run (kept)".into();
    } else if o.full_raster || !mov.is_file() {
        if !(o.regenerate || o.full_raster) {
            eprintln!("eval reg {id}: media pruned (pass --regenerate), skipped");
            return Ok(true);
        }
        let (root, sid) = media::suite_of(dir).ok_or("a pruned clip outside a suite")?;
        let t = Instant::now();
        let same = media::regenerate(
            &root,
            &sid,
            &media_dir.join("clip"),
            o.threads,
            o.full_raster,
        )?;
        if !o.full_raster && !same {
            return Err(format!(
                "{id}: the re-rendered files differ from the manifest's checksums"
            ));
        }
        note = format!(
            "{} in-process from the manifest recipe in {:.0} s ({})",
            if o.full_raster {
                "re-rendered at 1920 x 1080"
            } else {
                "restored"
            },
            t.elapsed().as_secs_f64(),
            if o.full_raster {
                "a cross-check render, not the suite's bytes"
            } else {
                "files equal the manifest's checksums"
            }
        );
        judge_dir = media_dir.join("clip");
        mov = judge_dir.join("clip.mov");
    }
    let judge_clip: Value = serde_json::from_str(
        &std::fs::read_to_string(judge_dir.join("clip.json"))
            .map_err(|e| format!("clip.json: {e}"))?,
    )
    .map_err(|e| format!("clip.json: {e}"))?;
    let truth = truth_lines(&judge_dir, &judge_clip)?;
    let raster = truth
        .first()
        .map(|t| t.camera.raster)
        .ok_or("empty truth")?;
    // The venue truth's planes (the zone's plane and the pad).
    let venue_id = clip["ballpark"]["recipe"]["venue"]
        .as_str()
        .unwrap_or("stand-in");
    let root = media::suite_of(dir).map(|(r, _)| r);
    let venue_json = root
        .as_ref()
        .map(|r| {
            if venue_id == "stand-in" {
                r.join("stand-in/venue.json")
            } else {
                r.join("SYN-BSB-VENUES").join(venue_id).join("venue.json")
            }
        })
        .ok_or("no suite root for the venue truth")?;
    let vj: Value = serde_json::from_str(
        &std::fs::read_to_string(&venue_json)
            .map_err(|e| format!("{}: {e}", venue_json.display()))?,
    )
    .map_err(|e| format!("{}: {e}", venue_json.display()))?;
    let true_planes = venue_planes(&vj);
    let mut sites = [load_site(
        &o.venues[0],
        o.graphics.as_deref(),
        raster,
        root.as_deref(),
    )?];
    let mut also = Vec::new();
    for v in &o.also {
        also.push(load_site(
            v,
            o.graphics.as_deref(),
            raster,
            root.as_deref(),
        )?);
    }
    // Each leg's file (encodes first, sequentially: their own threads).
    let mut files = Vec::new();
    for leg in &pending {
        match leg {
            Leg::Clean => files.push((
                leg.clone(),
                mov.clone(),
                "the clip as rendered (v210 10-bit 4:2:2)".to_owned(),
            )),
            Leg::H264 { mbps } => {
                let (f, n) = media::compressed(&mov, *mbps, &media_dir.join(leg.name()))?;
                files.push((leg.clone(), f, n));
            }
        }
    }
    let frames_total = truth.len();
    let meta = json!({
        "format": "notele-eval-reg",
        "label": "synthetic",
        "matte": "matte truth (MB-03a draws no occluders: every pixel paintable)",
        "clip": id,
        "axis": clip["ballpark"]["extra"]["axis"],
        "level": clip["ballpark"]["extra"]["level"],
        "sub_suite": clip["ballpark"]["extra"]["sub_suite"],
        "case": clip["ballpark"]["recipe"]["case"],
        "raster": [raster.width, raster.height],
        "frames": frames_total,
        "media": note,
        "gate_windows": clip["ballpark"]["gate"],
    });
    // Legs in parallel (each decodes its own file); `--time` runs them one
    // at a time so the timings are not shared.
    let results: Vec<Result<(), String>> = if o.time || files.len() == 1 {
        files
            .iter()
            .map(|(leg, f, n)| {
                let mut s: Vec<&mut Site> = sites.iter_mut().chain(also.iter_mut()).collect();
                run_leg(
                    o,
                    &id,
                    leg,
                    f,
                    n,
                    &truth,
                    &true_planes,
                    &mut s,
                    &meta,
                    &leg_out(leg),
                )
            })
            .collect()
    } else {
        std::thread::scope(|scope| {
            let handles: Vec<_> = files
                .iter()
                .map(|(leg, f, n)| {
                    let (truth, true_planes, meta, id) = (&truth, &true_planes, &meta, id.as_str());
                    let leg_dir = leg_out(leg);
                    let mut mine: Vec<Site> = Vec::new();
                    for p in std::iter::once(&o.venues[0]).chain(&o.also) {
                        match load_site(p, o.graphics.as_deref(), raster, root.as_deref()) {
                            Ok(s) => mine.push(s),
                            Err(e) => return scope.spawn(move || Err(e)),
                        }
                    }
                    scope.spawn(move || {
                        let mut s: Vec<&mut Site> = mine.iter_mut().collect();
                        run_leg(o, id, leg, f, n, truth, true_planes, &mut s, meta, &leg_dir)
                    })
                })
                .collect();
            handles
                .into_iter()
                .map(|h| h.join().unwrap_or_else(|_| Err("a leg panicked".into())))
                .collect()
        })
    };
    // The clip's regenerated and transcoded media go once its legs are done.
    if !o.keep_media {
        let _ = std::fs::remove_dir_all(&media_dir);
    }
    let mut ok = true;
    for r in results {
        if let Err(e) = r {
            eprintln!("eval reg {id}: {e}");
            ok = false;
        }
    }
    Ok(ok)
}

/// One gate per zone height, registered-e95 rule (as shipped,
/// `pose::registered::REGISTERED_E95_GATES`; then the labelled diagnostic
/// that trusts it), limit and verifier rule.
struct ZoneGates {
    gates: Vec<[[[RegisteredGraphicGate; 2]; 2]; 2]>,
}

#[allow(clippy::too_many_arguments)]
fn run_leg(
    o: &Options,
    id: &str,
    leg: &Leg,
    file: &Path,
    note: &str,
    truth: &[Truth],
    true_planes: &[SurfacePlane],
    sites: &mut [&mut Site],
    meta: &Value,
    out_dir: &Path,
) -> Result<(), String> {
    std::fs::create_dir_all(out_dir).map_err(|e| format!("{}: {e}", out_dir.display()))?;
    let raster = sites[0].shot.set.raster();
    let px_scale = sites[0].shot.set.px_scale();
    let matte_buf = vec![u16::MAX; (raster.width * raster.height) as usize];
    let matte = MatteView {
        data: &matte_buf,
        width: raster.width,
        height: raster.height,
    };
    struct Run<'a> {
        site: &'a Site,
        name: String,
        bound: Option<f64>,
        src: notele_render::register::Registrar,
        gates: ZoneGates,
        counts: Counts,
        still: Option<StillnessCheck>,
    }
    let bounds: Vec<Option<f64>> = std::iter::once(None)
        .chain(o.diagnostic_residual_px.iter().copied().map(Some))
        .collect();
    let pairs: Vec<(usize, &Site, Option<f64>)> = sites
        .iter()
        .enumerate()
        .flat_map(|(k, s)| bounds.iter().map(move |b| (k, &**s, *b)))
        .collect();
    let mut runs: Vec<Run<'_>> = pairs
        .into_iter()
        .map(|(k, s, bound)| {
            let base = if k == 0 {
                "reg".to_owned()
            } else {
                format!("reg-{}", short(&s.name))
            };
            let name = match bound {
                Some(x) => format!("{base}-diagnostic-residual-{x}px"),
                None => base,
            };
            let gates = ZoneGates {
                gates: s
                    .zones
                    .iter()
                    .map(|z| {
                        std::array::from_fn(|ei| {
                            std::array::from_fn(|li| {
                                std::array::from_fn(|_| {
                                    let t = GateThresholds::for_limit(LIMITS_IN[li] * INCH);
                                    if ei == 0 {
                                        s.shot.gate(&z.graphic, t)
                                    } else {
                                        s.shot.gate_trusting_e95(&z.graphic, t)
                                    }
                                })
                            })
                        })
                    })
                    .collect(),
            };
            let still = (o.time && raster == ImageSize::HD_1080)
                .then(|| {
                    s.shot
                        .set
                        .entry(0)
                        .and_then(|e| StillnessCheck::from_venue(&e.patches).ok())
                })
                .flatten();
            let src = match bound {
                Some(x) => notele_render::register::Registrar::diagnostic(
                    std::sync::Arc::clone(&s.shot.set),
                    notele_render::register::Bounds { max_residual_px: x },
                ),
                None => s.shot.source(),
            };
            Run {
                site: s,
                name,
                bound,
                src,
                gates,
                counts: Counts::default(),
                still,
            }
        })
        .collect();
    let mut rng = notele_core::conformance::SplitMix64::new(0x004d_4230_3472);
    let max = o.max_frames.unwrap_or(u32::MAX);
    let decoded = media::luma_frames(file, |n, luma, w, h| {
        if n >= max || (n as usize) >= truth.len() {
            return Ok(());
        }
        if (w, h) != (raster.width, raster.height) {
            return Err(format!(
                "{}: {w}x{h} is not the clip's raster",
                file.display()
            ));
        }
        let t = &truth[n as usize];
        for run in runs.iter_mut() {
            let start = Instant::now();
            let reading = run
                .site
                .shot
                .read(&mut run.src, FrameId(u64::from(n)), luma, &matte);
            let us = start.elapsed().as_secs_f64() * 1e6;
            if let Some(s) = &run.still {
                let t0 = Instant::now();
                let _ = s.measure(luma, w, h, &matte);
                run.counts
                    .times_still_us
                    .push(t0.elapsed().as_secs_f64() * 1e6);
            }
            judge_frame(
                o,
                run.site,
                &mut run.gates,
                &mut run.counts,
                &reading,
                &run.src,
                t,
                true_planes,
                px_scale,
                luma,
                &matte,
                us,
                &mut rng,
            );
        }
        Ok(())
    })?;
    for run in &runs {
        let c = &run.counts;
        let mut report = meta.clone();
        report["leg"] = json!(leg.name());
        report["leg_media"] = json!(note);
        report["venue"] = json!(run.site.name);
        report["decoded_frames"] = json!(decoded);
        report["residual_bound_px"] = json!(run.bound.unwrap_or(reg::MAX_RESIDUAL_PX));
        report["rule"] = json!(match run.bound {
            Some(x) => format!(
                "DIAGNOSTIC: residual bound {x} px instead of SPEC §21.4's 0.5 px (proposed, not applied; D-083); every other rule as shipped"
            ),
            None => "as shipped: SPEC §21.4's refusal rules".to_owned(),
        });
        report["registered_e95_rule"] = json!(if reg::REGISTERED_E95_GATES {
            "as shipped: the registered e95 gates (REGISTERED_E95_GATES true)"
        } else {
            "as shipped: no graphic gates on a registered e95 (REGISTERED_E95_GATES false, D-083); zone availability is also reported under the labelled diagnostic that trusts it"
        });
        report["results"] = c.json();
        let name = &run.name;
        let text = serde_json::to_string_pretty(&report).unwrap_or_default() + "\n";
        std::fs::write(out_dir.join(format!("{name}.json")), text).map_err(|e| e.to_string())?;
        let line = format!(
            "eval reg {id} [{}{}] (synthetic, matte truth) venue {}: {} frames, accepted {:.1} %, refusals {:?}; reg error RMS {:.3} px; T-REG corners {:?}; refusal-before-error {:?}; T-WRONG {:?}\n",
            leg.name(),
            run.bound.map_or(String::new(), |x| format!(
                ", DIAGNOSTIC residual bound {x} px"
            )),
            run.site.name,
            c.frames,
            100.0 * c.accepted as f64 / c.frames.max(1) as f64,
            c.refusals,
            if c.err_n > 0 {
                (c.err_ss / c.err_n as f64).sqrt()
            } else {
                f64::NAN
            },
            (
                c.corners_own.n,
                c.corners_own.covered,
                c.corners_own.above_2,
                c.corners_own.worst
            ),
            c.rbe,
            c.twrong,
        );
        print!("{line}");
        std::fs::write(out_dir.join(format!("{name}.txt")), line).map_err(|e| e.to_string())?;
        std::fs::write(
            out_dir.join(format!("{name}.frames.jsonl")),
            c.lines.join("\n") + "\n",
        )
        .map_err(|e| e.to_string())?;
    }
    Ok(())
}

fn short(p: &str) -> String {
    // <...>/<bias>/<injection>/venue.toml: "<bias>-<injection>", else the
    // directory name.
    let dir = Path::new(p).parent();
    if let (Some(a), Some(b)) = (
        dir.and_then(|d| d.parent()).and_then(|d| d.file_name()),
        dir.and_then(|d| d.file_name()),
    ) {
        return format!("{}-{}", a.to_string_lossy(), b.to_string_lossy()).replace(' ', "_");
    }
    dir.and_then(|d| d.file_name())
        .map_or_else(|| "also".into(), |n| n.to_string_lossy().replace(' ', "_"))
}

#[allow(clippy::too_many_arguments)]
fn judge_frame(
    o: &Options,
    site: &Site,
    gates: &mut ZoneGates,
    c: &mut Counts,
    reading: &notele_render::process::registered::Reading,
    src: &notele_render::register::Registrar,
    t: &Truth,
    true_planes: &[SurfacePlane],
    px_scale: f64,
    luma: &[u16],
    matte: &MatteView<'_>,
    us: f64,
    rng: &mut notele_core::conformance::SplitMix64,
) {
    let out = &reading.outcome;
    c.frames += 1;
    c.reacquire_frames += u64::from(out.reacquire);
    if out.reacquire {
        c.times_reacquire_us.push(us);
    } else {
        c.times_track_us.push(us);
    }
    let bin = width_bin(t.width_ft);
    let accepted = out.refusal.is_none() && out.camera.is_some();
    match out.refusal {
        Some(r) => {
            *c.refusals.entry(r.word().to_owned()).or_default() += 1;
            c.camera_moved_frames += u64::from(r == RegistrationRefusal::MountShift);
            if r == RegistrationRefusal::ContrastDrop {
                match out.contrast {
                    Some(x) => c.contrast_refused.push(x),
                    None => c.contrast_no_history += 1,
                }
            }
        }
        None => {
            c.accepted += 1;
            if let Some(x) = out.contrast {
                c.contrast_accepted.push(x);
            }
        }
    }
    if let Some(tb) = t.time_h {
        let key = format!("{:.1} h", (tb * 2.0).floor() / 2.0);
        let e = c.game_bins.entry(key).or_default();
        e.0 += 1;
        e.1 += u64::from(accepted);
    }
    if let Some(reason) = &t.expected_off {
        c.off_frames += 1;
        *c.off_reasons.entry(reason.clone()).or_default() += 1;
    }
    let mut frame_err = None;
    let published = out.camera.as_ref();
    if let Some(p) = published {
        let e = image_error_rms(p, &t.camera, px_scale);
        if e.is_finite() {
            c.pose_ss += e * e;
            c.pose_n += 1;
        }
    }
    if let (Some(fit), Some(i)) = (&out.fit, out.reference)
        && accepted
        && let (Some(Some(tr)), Some(framing)) = (
            site.true_refs.get(usize::from(i)),
            site.shot.set.framings().get(usize::from(i)),
        )
        && let Some(truth_motion) = ReferenceMotion::between(tr, &t.camera)
    {
        let cam = &framing.camera;
        let (w, h) = (f64::from(cam.raster.width), f64::from(cam.raster.height));
        let (mut ss, mut n, mut pan_ss) = (0.0, 0.0, 0.0);
        for j in 0..5 {
            for k in 0..9 {
                let q = ImagePoint::new(
                    w * (0.05 + 0.1125 * f64::from(k)),
                    h * (0.1 + 0.2 * f64::from(j)),
                );
                if let (Some(a), Some(b)) = (
                    reg::warp(cam, &fit.motion, q),
                    reg::warp(tr, &truth_motion, q),
                ) {
                    ss += (a.distance(b) * px_scale).powi(2);
                    pan_ss += ((a.u - b.u) * px_scale).powi(2);
                    n += 1.0;
                }
            }
        }
        if n > 0.0 {
            let e = (ss / n).sqrt();
            c.err_ss += e * e;
            c.err_n += 1;
            c.err_max = c.err_max.max(e);
            c.pan_ss += pan_ss / n;
            frame_err = Some(e);
        }
        let q = ImagePoint::new(w / 2.0, h / 2.0);
        if let (Some(a), Some(b)) = (
            reg::warp(cam, &fit.motion, q),
            reg::warp(tr, &truth_motion, q),
        ) {
            c.centre_pan_ss += ((a.u - b.u) * px_scale).powi(2);
            c.centre_tilt_ss += ((a.v - b.v) * px_scale).powi(2);
        }
    }
    c.line_covered += u64::from(accepted && reading.line_score.is_some());
    let mut worst_true_m: f64 = 0.0;
    let inflate = |other: Option<[[f64; 4]; 4]>, plain: &[[f64; 4]; 4]| -> [[f64; 4]; 4] {
        match other {
            Some(cl) => {
                let k = reg::inflation(plain, &cl).unwrap_or(1.0);
                std::array::from_fn(|i| std::array::from_fn(|j| plain[i][j] * k))
            }
            None => *plain,
        }
    };
    let inflated: Option<[[f64; 4]; 4]> = out
        .fit
        .as_ref()
        .map(|f| inflate(f.covariance_cluster, &f.covariance_plain));
    let jack: Option<[[f64; 4]; 4]> = out
        .fit
        .as_ref()
        .map(|f| inflate(f.covariance_jackknife, &f.covariance_plain));
    let corr: Option<[[f64; 4]; 4]> = out
        .fit
        .as_ref()
        .map(|f| inflate(f.covariance_correlated, &f.covariance_plain));
    let used = out.fit.as_ref().and_then(|f| f.covariance_used());
    if accepted
        && used.is_none()
        && let Some(f) = out
            .reference
            .and_then(|i| site.shot.set.framings().get(usize::from(i)))
    {
        *c.not_hold_averaged.entry(f.id.clone()).or_default() += 1;
    }
    for (zi, z) in site.zones.iter().enumerate() {
        // The registered e95 the gate reads (with the reference term), and
        // round 1's (the fit's covariance alone).
        let e95 = if accepted {
            site.shot.graphic_e95(reading, &z.graphic)
        } else {
            f64::INFINITY
        };
        let e95_r1 = match (&out.fit, accepted) {
            (Some(f), true) => site
                .shot
                .graphic_e95_with(reading, &z.graphic, &f.covariance),
            _ => f64::INFINITY,
        };
        let e95_inflated = match (&inflated, accepted) {
            (Some(cv), true) => site.shot.graphic_e95_with(reading, &z.graphic, cv),
            _ => f64::INFINITY,
        };
        let e95_jack = match (&jack, accepted) {
            (Some(cv), true) => site.shot.graphic_e95_with(reading, &z.graphic, cv),
            _ => f64::INFINITY,
        };
        let e95_corr = match (&corr, accepted) {
            (Some(cv), true) => site.shot.graphic_e95_with(reading, &z.graphic, cv),
            _ => f64::INFINITY,
        };
        let cal = site.sport.plane(&z.plane);
        let truth_plane = true_planes.iter().find(|p| p.id == z.plane).or(cal);
        // True error at every sample (refusal before error, T-WRONG) and at
        // the corners (T-REG) of the published pose.
        let mut max_err = f64::NAN;
        if let (Some(p), Some(cal), Some(tp)) = (published, cal, truth_plane) {
            max_err = 0.0;
            for s in &z.samples {
                if let Some(e) = plane_error(p, &t.camera, cal, tp, *s) {
                    max_err = max_err.max(e);
                }
            }
            worst_true_m = worst_true_m.max(max_err);
            if let (Some(fit), Some(i)) = (&out.fit, out.reference)
                && let Some(entry) = site.shot.set.entry(i)
            {
                let place = |s: [f64; 2]| cal.point(SurfacePoint::new(s[0], s[1]));
                for corner in &z.corners {
                    let Some(err) = plane_error(p, &t.camera, cal, tp, *corner) else {
                        continue;
                    };
                    let own = reg::sample_e95_m(
                        entry.plane_at(&z.plane, corner[0], corner[1]),
                        reg::registration_e95_m(p, &fit.motion, &fit.covariance, &place, *corner),
                    );
                    c.corners_own.add(err, own);
                    c.corners_graphic.add(err, e95_r1);
                    if let Some(cv) = &used {
                        let own_r = reg::sample_e95_m(
                            entry.plane_at(&z.plane, corner[0], corner[1]),
                            reg::registration_e95_m(p, &fit.motion, cv, &place, *corner),
                        );
                        c.corners_own_ref.add(err, own_r);
                        c.corners_graphic_ref.add(err, e95);
                    }
                    if let Some(cv) = &inflated {
                        let own_i = reg::sample_e95_m(
                            entry.plane_at(&z.plane, corner[0], corner[1]),
                            reg::registration_e95_m(p, &fit.motion, cv, &place, *corner),
                        );
                        c.corners_own_inflated.add(err, own_i);
                        c.corners_graphic_inflated.add(err, e95_inflated);
                    }
                    if let Some(cv) = &jack {
                        let own_j = reg::sample_e95_m(
                            entry.plane_at(&z.plane, corner[0], corner[1]),
                            reg::registration_e95_m(p, &fit.motion, cv, &place, *corner),
                        );
                        c.corners_own_jack.add(err, own_j);
                        c.corners_graphic_jack.add(err, e95_jack);
                    }
                    if let Some(cv) = &corr {
                        let own_c = reg::sample_e95_m(
                            entry.plane_at(&z.plane, corner[0], corner[1]),
                            reg::registration_e95_m(p, &fit.motion, cv, &place, *corner),
                        );
                        c.corners_own_corr.add(err, own_c);
                        c.corners_graphic_corr.add(err, e95_corr);
                    }
                }
            }
        }
        if zi + 1 == site.zones.len() && accepted {
            if e95.is_finite() {
                c.e95_tallest_in[bin].push(e95 / INCH);
            }
            if e95_r1.is_finite() {
                c.e95_tallest_r1_in[bin].push(e95_r1 / INCH);
            }
        }
        for ei in 0..2 {
            for (li, limit) in LIMITS_IN.iter().enumerate() {
                for mi in 0..2 {
                    let verifier = reading.verifier_for_gate(mi == 1);
                    let step =
                        gates.gates[zi][ei][li][mi].step(reading, e95, verifier, false, false);
                    let shown = step.output.alpha > SHOWN_GAIN;
                    let (f, s) = &mut c.avail[ei][li][mi][bin];
                    if zi == 0 {
                        *f += 1;
                    }
                    *s += u64::from(shown);
                    if zi + 1 == site.zones.len() {
                        c.avail_tallest[ei][li][mi][bin] += u64::from(shown);
                    }
                    if shown && t.expected_off.is_some() {
                        c.off_shown[ei][li][mi] += 1;
                    }
                    if shown && !(max_err.is_finite() && max_err <= limit * INCH) {
                        c.twrong[ei][li][mi] += 1;
                    }
                }
            }
        }
    }
    if accepted {
        for (li, limit) in LIMITS_IN.iter().enumerate() {
            c.rbe[li] += u64::from(worst_true_m > limit * INCH * 2.0 / 3.0);
        }
        c.rbe_max_in = c.rbe_max_in.max(worst_true_m / INCH);
    }
    c.lines.push(
        json!({
            "frame": reading.frame.0,
            "reference": out.reference,
            "refusal": out.refusal.map(|r| r.word()),
            "reacquire": out.reacquire,
            "counts": [out.counts.patches, out.counts.usable, out.counts.bracketed, out.counts.above_floor],
            "inliers": out.fit.as_ref().map(|f| f.inliers),
            "rms_px": out.fit.as_ref().map(|f| f.rms_px),
            "reference_term": used.is_some(),
            "model_ratio": out.fit.as_ref().and_then(|f| f.model_check.map(|m| m.ratio)),
            "contrast": out.contrast,
            "registration_error_px": frame_err,
            "zone_true_error_in": accepted.then_some(worst_true_m / INCH),
            "width_ft": t.width_ft,
            "line_score": reading.line_score,
            "us": us,
        })
        .to_string(),
    );
    // The pad: registration-only ratio (information).
    if let (Some((_, pid, samples)), Some(p), Some(fit)) = (&site.pad, published, &out.fit)
        && let Some(cal) = site.sport.plane(pid)
        && let Some(tp) = true_planes.iter().find(|q| q.id == *pid)
    {
        let tpa = aligned(tp, cal);
        let place = |s: [f64; 2]| cal.point(SurfacePoint::new(s[0], s[1]));
        for s in samples.iter().step_by(7) {
            if let Some(err) = plane_error(p, &t.camera, cal, &tpa, *s) {
                let r = reg::registration_e95_m(p, &fit.motion, &fit.covariance, &place, *s);
                c.pad_reg_only.add(err, 1.5 * r);
            }
        }
    }
    // The verifier change (decision 8): wrong poses forced on accepted
    // frames.
    if let (Some(every), true, Some(fit), Some(i)) = (o.inject, accepted, &out.fit, out.reference)
        && c.accepted.is_multiple_of(u64::from(every.max(1)))
    {
        inject(
            site,
            c,
            src,
            fit.motion,
            i,
            t,
            true_planes,
            luma,
            matte,
            rng,
        );
    }
}

/// The largest in-plane move of the zone's corners (6 ft 8 in) per unit
/// step along `d` from motion `m` (m per unit), by a small step.
fn corner_gain(site: &Site, cam: &CameraModel, m: &ReferenceMotion, d: [f64; 4]) -> Option<f64> {
    let z = site.zones.last()?;
    let cal = site.sport.plane(&z.plane)?;
    let eps = 1e-6;
    let p = m.params();
    let moved = ReferenceMotion::from_params(std::array::from_fn(|k| p[k] + eps * d[k]));
    let a = notele_core::pose::registered::compose(cam, m)?;
    let b = notele_core::pose::registered::compose(cam, &moved)?;
    let mut worst: f64 = 0.0;
    // Drawn by the moved pose, seen by the unmoved one, in the plane.
    for corner in &z.corners {
        worst = worst.max(plane_error(&b, &a, cal, cal, *corner)?);
    }
    Some(worst / eps)
}

#[allow(clippy::too_many_arguments)]
fn inject(
    site: &Site,
    c: &mut Counts,
    src: &notele_render::register::Registrar,
    m: ReferenceMotion,
    i: u16,
    t: &Truth,
    true_planes: &[SurfacePlane],
    luma: &[u16],
    matte: &MatteView<'_>,
    rng: &mut notele_core::conformance::SplitMix64,
) {
    let Some(framing) = site.shot.set.framings().get(usize::from(i)) else {
        return;
    };
    let cam = &framing.camera;
    let Some(z) = site.zones.last() else { return };
    let Some(cal) = site.sport.plane(&z.plane) else {
        return;
    };
    let tp = true_planes.iter().find(|p| p.id == z.plane).unwrap_or(cal);
    let mut dirs: Vec<(String, [f64; 4])> = (0..4)
        .flat_map(|k| {
            [1.0, -1.0].into_iter().map(move |s| {
                let mut d = [0.0; 4];
                d[k] = s;
                (format!("axis {k} {}", if s > 0.0 { "+" } else { "-" }), d)
            })
        })
        .collect();
    for r in 0..2 {
        let g: [f64; 4] = std::array::from_fn(|_| rng.range(-1.0, 1.0));
        dirs.push((format!("random {r}"), g));
    }
    for (name, d) in dirs {
        let Some(gain) = corner_gain(site, cam, &m, d) else {
            continue;
        };
        if !(gain.is_finite() && gain > 0.0) {
            continue;
        }
        for limit in LIMITS_IN {
            let cut = limit * INCH * 2.0 / 3.0;
            for factor in [0.5, 1.0, 2.0, 3.0, 5.0] {
                let step = factor * cut / gain;
                let p = m.params();
                let forced =
                    ReferenceMotion::from_params(std::array::from_fn(|k| p[k] + step * d[k]));
                let Some(fc) = notele_core::pose::registered::compose(cam, &forced) else {
                    continue;
                };
                let true_err = z
                    .corners
                    .iter()
                    .filter_map(|q| plane_error(&fc, &t.camera, cal, tp, *q))
                    .fold(0.0f64, f64::max);
                let (_, line) = site.shot.verify(&fc, luma, matte);
                let line_cut = line.is_some_and(|s| s < 0.8);
                let cons_cut = src.consensus(luma, matte, i, &forced).is_some();
                let ij = &mut c.inject;
                ij.injected += 1;
                ij.line_covered += u64::from(line.is_some());
                ij.line_cuts += u64::from(line_cut);
                ij.consensus_cuts += u64::from(cons_cut);
                ij.line_cut_consensus_passed += u64::from(line_cut && !cons_cut);
                let e = ij
                    .by_magnitude
                    .entry(format!("{factor}x cut at {limit} in"))
                    .or_default();
                e[0] += 1;
                e[1] += u64::from(cons_cut);
                e[2] += u64::from(line_cut);
                if !line_cut && !cons_cut {
                    ij.neither += 1;
                    ij.neither_max_true_in = ij.neither_max_true_in.max(true_err / INCH);
                    if true_err > cut && ij.neither_above_cut.len() < 50 {
                        ij.neither_above_cut.push(json!({"direction": name, "factor": factor, "limit_in": limit, "true_zone_error_in": true_err / INCH}));
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legs_parse_and_name() {
        assert_eq!(Leg::parse("none").unwrap(), Leg::Clean);
        assert_eq!(Leg::parse("h264:30").unwrap(), Leg::H264 { mbps: 30.0 });
        assert_eq!(Leg::parse("h264:10").unwrap().name(), "h264-10mbps");
        assert!(Leg::parse("h264:-1").is_err() && Leg::parse("prores").is_err());
    }

    #[test]
    fn widths_bin_at_their_lower_edges() {
        assert_eq!(width_bin(12.0), 0);
        assert_eq!(width_bin(19.2), 1);
        assert_eq!(width_bin(28.8), 3);
        assert_eq!(width_bin(31.0), 4);
        assert_eq!(bin_name(1), "15 to 20 ft");
        assert_eq!(bin_name(4), "30 ft and over");
    }

    #[test]
    fn the_zone_is_the_sports_rule_graphic_on_its_plane() {
        let def = crate::synth::load_sport(&crate::synth::SportRef {
            path: PathBuf::from(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../../data/sports/baseball.toml"
            )),
            options: notele_core::sport::LoadOptions::preset("ncaa"),
        })
        .unwrap();
        let short = zone_graphic(&def, 60.0).unwrap();
        let tall = zone_graphic(&def, 80.0).unwrap();
        assert_eq!(short.plane, tall.plane);
        assert_eq!(short.corners.len(), 4);
        let top = |z: &Zone| z.corners.iter().map(|c| c[1]).fold(f64::MIN, f64::max);
        // 53.5 % of the height: 80 in is 10.7 in above 60 in's top.
        assert!(((top(&tall) - top(&short)) / INCH - 0.535 * 20.0).abs() < 1e-6);
        assert!(short.samples.len() > short.corners.len());
    }

    #[test]
    fn a_ratio_tally_judges_coverage_and_the_2x_tail() {
        let mut r = Ratio::default();
        for k in 0..100 {
            r.add(if k < 96 { 0.5 } else { 1.2 }, 1.0);
        }
        let j = r.json();
        assert_eq!(j["pass"], json!(true));
        r.add(2.5, 1.0);
        assert_eq!(r.json()["pass"], json!(false));
        r.add(f64::NAN, 1.0);
        assert_eq!(r.n, 101);
    }
}
