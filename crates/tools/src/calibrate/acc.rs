//! Hand evaluation reads held-out annotations only; locked shots never re-solve.
use super::cli::Options;
use super::evidence::{self, EvidenceSet, SampleTally, verdict};
use super::observe;
use notele_core::camera::{CameraModel, Projection};
use notele_core::venue::{CalError, Target, file::PlanRole, solve};
use std::collections::BTreeMap;

/// SPEC §8.2 core for a fixed pose, at one floor point: the pose covariance
/// over (pan, tilt, ln focal) propagated to the image and mapped back to the
/// floor; `2.448 * sqrt(larger eigenvalue)`, metres. No published safety
/// factor and no model-error floor (those are M3-05's), so this is the raw
/// covariance claim that a held-out floor error can be checked against.
pub(crate) fn propagated_e95_m(
    cam: &CameraModel,
    surface: &notele_core::field::SurfaceModel,
    covariance: &[[f64; 3]; 3],
    at: [f64; 2],
) -> Option<f64> {
    use notele_core::field::Surface;
    use notele_core::geometry::SurfacePoint;
    let floor = |x: f64, y: f64| surface.point(SurfacePoint::new(x, y));
    let base = cam.project(floor(at[0], at[1]))?;
    // Image Jacobian with respect to pan, tilt, ln focal (central differences).
    let mut j = [[0.0; 3]; 2];
    for (k, h) in [1e-6, 1e-6, 1e-6].into_iter().enumerate() {
        let shifted = |s: f64| {
            let mut c = cam.clone();
            match k {
                0 => c.pose.ptz.pan_rad += s,
                1 => c.pose.ptz.tilt_rad += s,
                _ => c.pose.ptz.focal_px *= s.exp(),
            }
            c.project(floor(at[0], at[1]))
        };
        let (p, m) = (shifted(h)?, shifted(-h)?);
        j[0][k] = (p.u - m.u) / (2.0 * h);
        j[1][k] = (p.v - m.v) / (2.0 * h);
    }
    // Floor-to-image Jacobian at the point.
    let d = 1e-3;
    let mut g = [[0.0; 2]; 2];
    for k in 0..2 {
        let (dx, dy) = if k == 0 { (d, 0.0) } else { (0.0, d) };
        let p = cam.project(floor(at[0] + dx, at[1] + dy))?;
        let m = cam.project(floor(at[0] - dx, at[1] - dy))?;
        g[0][k] = (p.u - m.u) / (2.0 * d);
        g[1][k] = (p.v - m.v) / (2.0 * d);
    }
    let det = g[0][0] * g[1][1] - g[0][1] * g[1][0];
    if det.abs() < 1e-12 || !base.u.is_finite() {
        return None;
    }
    let inv = [
        [g[1][1] / det, -g[0][1] / det],
        [-g[1][0] / det, g[0][0] / det],
    ];
    // A = G^-1 J maps pose error to floor error; floor covariance = A C A^T.
    let mut a = [[0.0; 3]; 2];
    for r in 0..2 {
        for c in 0..3 {
            a[r][c] = inv[r][0] * j[0][c] + inv[r][1] * j[1][c];
        }
    }
    let mut s = [[0.0; 2]; 2];
    for r in 0..2 {
        for t in 0..2 {
            for p in 0..3 {
                for q in 0..3 {
                    s[r][t] += a[r][p] * covariance[p][q] * a[t][q];
                }
            }
        }
    }
    let mean = 0.5 * (s[0][0] + s[1][1]);
    let spread = (0.25 * (s[0][0] - s[1][1]).powi(2) + s[0][1] * s[1][0]).sqrt();
    Some(5.991_f64.sqrt() * (mean + spread).max(0.0).sqrt())
}

#[derive(Default)]
struct ZoomBin {
    name: String,
    focal: f64,
    residual: SampleTally,
    truth: SampleTally,
    inches: SampleTally,
    /// Court evidence on the floor (no truth): each held-out annotation's
    /// field-equivalent error, inches (D-052).
    floor_inches: SampleTally,
    /// Fixed poses only: the propagated pose-covariance e95 (SPEC §8.2 core,
    /// inches) at each held-out annotation's floor position, and how many
    /// floor-equivalent errors exceed it (an honest claim keeps that <= 5 %).
    e95_inches: Vec<f64>,
    e95_exceeded: usize,
    /// Fixed poses with a written floor e95 map (D-054, full joint
    /// covariance, no safety factor): the map's value at each held-out
    /// floor position inside the evidenced region (inches), the floor
    /// errors above 1x, the safety factor (published), 1.5x and 2x
    /// published, and positions outside the region.
    map_e95_inches: Vec<f64>,
    map_exceeded: [usize; 4],
    map_outside: usize,
    /// Per marking: count, sum and sum of squares of signed pixel rows.
    marks: BTreeMap<String, (usize, f64, f64)>,
    /// Per marking: floor-equivalent error, inches.
    mark_inches: BTreeMap<String, SampleTally>,
    /// Floor extent of the held-out evidence (ray hits): x min, x max,
    /// y min, y max, metres. Accuracy is evidenced inside it only.
    extent: Option<[f64; 4]>,
    /// Per default logo box: perimeter stations in frame, stations tried.
    logo: Vec<(usize, usize)>,
    frames: usize,
}

#[derive(Default)]
struct Coverage {
    evaluated: usize,
    too_few: usize,
    outside_profile: usize,
}

impl Coverage {
    fn not_evaluable(&self) -> usize {
        self.too_few + self.outside_profile
    }
}

pub fn run(o: &Options) -> Result<bool, String> {
    evaluate(o, |line| println!("{line}"))
}

pub(super) fn evaluate(o: &Options, mut report: impl FnMut(String)) -> Result<bool, String> {
    let set = EvidenceSet::open(o.venue.as_deref().ok_or("missing venue")?, &o.annotations)?;
    let files = set.held_out()?;
    let boxes = crate::synth::logo_boxes(&set.sport);
    let samples = evidence::sample_xy(&set.idx, &boxes);
    let mount = set
        .venue
        .camera_mount(&set.venue.cameras[0].id)
        .ok_or("missing mount")?;
    let mut bins: Vec<ZoomBin> = Vec::new();
    let mut coverage: BTreeMap<String, Coverage> = BTreeMap::new();
    let mut synthetic_files = 0;
    let total_files = files.len();
    let mut pass = true;
    report(
        "Held-out only; RMS of core solver scalar residuals: point 2D, curve signed normal distance. Limit <= 2.5 px per zoom position (T-ACC-REAL). No tuning files opened.".into()
    );
    for (source, ann) in files {
        let truth = set.truth(&ann)?;
        synthetic_files += usize::from(truth.is_some());
        report(format!(
            "T-ACC-REAL ({}) file {}",
            if truth.is_some() {
                "synthetic"
            } else {
                "court"
            },
            source.annotations
        ));
        let profile = set.profile(&source.lens)?;
        let name = if source.role == PlanRole::Locked {
            format!(
                "fixed {}",
                source.shot.as_deref().ok_or("missing locked shot")?
            )
        } else {
            format!(
                "{:?} {}",
                source.role,
                source.shot.as_deref().unwrap_or(&source.lens)
            )
        };
        let group = coverage.entry(name.clone()).or_default();
        let fixed_covariance = if source.role == PlanRole::Locked {
            Some(set.fixed(&source)?.covariance)
        } else {
            None
        };
        let floor_map = if source.role == PlanRole::Locked {
            set.fixed(&source)?.floor_e95.clone()
        } else {
            None
        };
        for (&n, frame) in &ann.frames {
            let observed = observe::observations(frame, &set.idx)
                .map_err(|e| format!("{}#{n}: {e}", source.annotations))?;
            let cam = if source.role == PlanRole::Locked {
                set.fixed_camera(&source)?
            } else {
                let result = solve::solve_frame_pose(
                    &mount,
                    &profile,
                    &set.venue.surface,
                    profile.raster,
                    &observed.obs,
                    None,
                );
                let (ptz, _, _, _) = match result {
                    Ok(fit) => fit,
                    Err(e @ CalError::TooFewObservations { .. }) => {
                        report(format!(
                            "held-out {}#{n}: not evaluable: {e}",
                            source.annotations
                        ));
                        group.too_few += 1;
                        continue;
                    }
                    Err(CalError::FocalOutsideProfile { focal_px, .. })
                        if focal_px.is_finite()
                            && (focal_px < profile.focal_range_px.0
                                || focal_px > profile.focal_range_px.1) =>
                    {
                        let (lo, hi) = profile.focal_range_px;
                        report(format!(
                            "held-out {}#{n}: not evaluable: focal {focal_px} px outside the written profile range [{lo}, {hi}] px",
                            source.annotations
                        ));
                        group.outside_profile += 1;
                        continue;
                    }
                    Err(e) => {
                        return Err(format!(
                            "{}#{n}: hand calibration refused: {e}",
                            source.annotations
                        ));
                    }
                };
                CameraModel::from_profile(mount.clone(), &profile, ptz)
                    .ok_or("hand pose outside lens profile")?
            };
            // Evaluate ALL annotations, not just rows the hand solver could retain.
            let rows = solve::frame_residuals(&cam, &set.venue.surface, &observed.obs)
                .map_err(|e| format!("{}#{n}: {e}", source.annotations))?;
            let mut residual = SampleTally::default();
            for row in &rows {
                residual.add(*row);
            }
            report(format!(
                "held-out {}#{n} {:?} focal {:.6}: residual RMS {:.6} px residuals {}; {}",
                source.annotations,
                source.role,
                cam.pose.ptz.focal_px,
                residual.rms(),
                residual.n,
                verdict(residual.rms() <= 2.5)
            ));
            pass &= residual.rms() <= 2.5;
            group.evaluated += 1;
            let focal = cam.pose.ptz.focal_px;
            let index = bins.iter().position(|b| {
                b.name == name
                    && (source.role == PlanRole::Locked || (focal / b.focal - 1.0).abs() <= 0.05)
            });
            let bin = if let Some(index) = index {
                &mut bins[index]
            } else {
                bins.push(ZoomBin {
                    name: name.clone(),
                    focal,
                    ..ZoomBin::default()
                });
                bins.last_mut().ok_or("missing new zoom bin")?
            };
            bin.frames += 1;
            bin.residual.merge(&residual);
            let mut at = 0;
            for o in &observed.obs {
                let k = if matches!(o.target, Target::Point(_)) {
                    2
                } else {
                    1
                };
                let entry = bin.marks.entry(o.label.clone()).or_default();
                for r in &rows[at..at + k] {
                    entry.0 += 1;
                    entry.1 += r;
                    entry.2 += r * r;
                }
                at += k;
                let metres =
                    solve::field_error_m(&cam, &set.venue.surface, o).ok_or_else(|| {
                        format!(
                            "{}#{n}: held-out observation {} has no floor position",
                            source.annotations, o.label
                        )
                    })?;
                bin.floor_inches.add(metres / 0.0254);
                bin.mark_inches
                    .entry(o.label.clone())
                    .or_default()
                    .add(metres / 0.0254);
                let hit = cam.pixel_ray(o.px).and_then(|ray| {
                    notele_core::field::Surface::intersect(&set.venue.surface, &ray)
                });
                if let Some(hit) = hit {
                    let e = bin.extent.get_or_insert([hit.x, hit.x, hit.y, hit.y]);
                    *e = [
                        e[0].min(hit.x),
                        e[1].max(hit.x),
                        e[2].min(hit.y),
                        e[3].max(hit.y),
                    ];
                }
                if let Some(covariance) = &fixed_covariance
                    && let Some(hit) = hit
                    && let Some(e95) =
                        propagated_e95_m(&cam, &set.venue.surface, covariance, [hit.x, hit.y])
                {
                    bin.e95_inches.push(e95 / 0.0254);
                    if metres.abs() > e95 {
                        bin.e95_exceeded += 1;
                    }
                }
                if let Some(map) = &floor_map
                    && let Some(hit) = hit
                {
                    let e95 = map.at(hit.x, hit.y);
                    if e95.is_finite() {
                        bin.map_e95_inches.push(e95 / 0.0254);
                        // The map value, the published value, 1.5x and 2x it.
                        let s = notele_core::gate::fixed::FIXED_E95_SAFETY;
                        for (k, f) in [1.0, s, 1.5 * s, 2.0 * s].into_iter().enumerate() {
                            if metres.abs() > f * e95 {
                                bin.map_exceeded[k] += 1;
                            }
                        }
                    } else {
                        bin.map_outside += 1;
                    }
                }
            }
            // Can this framing see the preset's default logo boxes at all?
            bin.logo.resize(boxes.len(), (0, 0));
            for (k, b) in boxes.iter().enumerate() {
                for xy in evidence::box_xy(std::slice::from_ref(b)) {
                    bin.logo[k].1 += 1;
                    let seen = cam
                        .project(notele_core::field::Surface::point(&set.venue.surface, xy))
                        .is_some_and(|p| evidence::in_view(&cam, p));
                    bin.logo[k].0 += usize::from(seen);
                }
            }
            if let Some(truth) = &truth {
                let (px, inches) =
                    evidence::true_errors(&cam, &set.venue.surface, truth, n, &samples, frame)?;
                report(format!(
                    "  true 0.25 m samples: RMS {:.6} max {:.6} px; field RMS {:.6} max {:.6} in (2D); n {}",
                    px.rms(),
                    px.max,
                    inches.rms(),
                    inches.max,
                    px.n
                ));
                bin.truth.merge(&px);
                bin.inches.merge(&inches);
            }
        }
    }
    bins.sort_by(|a, b| a.name.cmp(&b.name).then(a.focal.total_cmp(&b.focal)));
    for bin in bins {
        let good = bin.frames > 0 && bin.residual.rms() <= 2.5;
        pass &= good;
        report(format!(
            "zoom {} focal {:.6} (+/-5% for moving/sweep) evaluated {}: residual RMS {:.6} px, n {}; {}",
            bin.name,
            bin.focal,
            bin.frames,
            bin.residual.rms(),
            bin.residual.n,
            verdict(good)
        ));
        if bin.truth.n > 0 {
            report(format!(
                "  true RMS {:.6} max {:.6} px; field RMS {:.6} max {:.6} in (2D), n {}",
                bin.truth.rms(),
                bin.truth.max,
                bin.inches.rms(),
                bin.inches.max,
                bin.truth.n
            ));
        }
        report(format!(
            "  floor-equivalent (each annotated position's ray hit to its marking; not truth): RMS {:.6} max {:.6} in, n {}",
            bin.floor_inches.rms(),
            bin.floor_inches.max,
            bin.floor_inches.n
        ));
        if let Some([x0, x1, y0, y1]) = bin.extent {
            report(format!(
                "  floor region of the held-out evidence (annotated positions' ray hits, court frame, m): x {x0:+.2}..{x1:+.2} y {y0:+.2}..{y1:+.2}; accuracy is evidenced inside it only"
            ));
        }
        for (k, (seen, tried)) in bin.logo.iter().enumerate() {
            let (x0, y0, x1, y1) = boxes[k];
            report(format!(
                "  default logo box {} (x {x0:+.2}..{x1:+.2} y {y0:+.2}..{y1:+.2} m): perimeter stations in frame {seen} of {tried} over {} frames",
                k + 1,
                bin.frames
            ));
        }
        if !bin.e95_inches.is_empty() {
            let mut e = bin.e95_inches.clone();
            e.sort_by(f64::total_cmp);
            report(format!(
                "  fixed-pose covariance (SPEC §8.2 core, no safety factor or model floor): propagated e95 median {:.3} min {:.3} max {:.3} in; floor-equivalent error above it {} of {} ({:.1} %; an honest claim keeps this <= 5 %)",
                e[e.len() / 2],
                e[0],
                e[e.len() - 1],
                bin.e95_exceeded,
                e.len(),
                100.0 * bin.e95_exceeded as f64 / e.len() as f64
            ));
        }
        if !bin.map_e95_inches.is_empty() || bin.map_outside > 0 {
            let mut e = bin.map_e95_inches.clone();
            e.sort_by(f64::total_cmp);
            let n = e.len();
            let q = |f: f64| {
                e.get(((n as f64 - 1.0) * f).round() as usize)
                    .copied()
                    .unwrap_or(f64::NAN)
            };
            let safety = notele_core::gate::fixed::FIXED_E95_SAFETY;
            let show_in = notele_core::gate::GateThresholds::for_limit(set.sport.wrong_limit_m())
                .show_e95_m
                / 0.0254;
            let showable = e.iter().filter(|v| safety * **v <= show_in).count();
            // T-CONFCAL on held-out (ACCEPTANCE): the published value covers
            // at least 95 %, none above twice it. The floor-equivalent error
            // carries annotation noise, so this is judged on an upper bound.
            let covered = n - bin.map_exceeded[1];
            let map_ok = n == 0 || (covered as f64 >= 0.95 * n as f64 && bin.map_exceeded[3] == 0);
            report(format!(
                "  fixed-pose floor e95 map (D-054, full joint covariance, 2D rule, no safety factor): inside the evidenced region {n}, outside {}; e95 median {:.3} min {:.3} max {:.3} in; floor-equivalent error above the map value {} ({:.1} %), above the published value (x{safety}) {}, above 1.5x published {}, above 2x published {}; with the {safety} safety factor at or below the {show_in:.2} in show threshold: {showable} of {n}{}",
                bin.map_outside,
                q(0.5),
                q(0.0),
                q(1.0),
                bin.map_exceeded[0],
                if n > 0 {
                    100.0 * bin.map_exceeded[0] as f64 / n as f64
                } else {
                    f64::NAN
                },
                bin.map_exceeded[1],
                bin.map_exceeded[2],
                bin.map_exceeded[3],
                if o.judge_map {
                    format!(
                        "; T-CONFCAL held-out: published covers {covered} of {n} (>= 95 %), none above 2x: {}",
                        verdict(map_ok)
                    )
                } else {
                    String::new()
                }
            ));
            if o.judge_map {
                pass &= map_ok;
            }
        }
        if bin.floor_inches.n > 0 {
            // D-054 option b: a confidence from the held-out residuals in
            // the region the shot covers. Isotropic 2D Gaussian with the 1D
            // floor-equivalent RMS per axis; 2.448 sigma is its 95 % radius
            // (SPEC §8.2). Printed for comparison only: held-out frames of a
            // locked shot share its snap bias, so on a shared bias this
            // understates the true error (D-054 b, synthetic evidence).
            let safety = notele_core::gate::fixed::FIXED_E95_SAFETY;
            let show_in = notele_core::gate::GateThresholds::for_limit(set.sport.wrong_limit_m())
                .show_e95_m
                / 0.0254;
            let e95 = 2.448 * bin.floor_inches.rms();
            report(format!(
                "  fixed-pose held-out-residual alternative (D-054 option b, rejected: not a confidence; 2.448 x the floor-equivalent RMS, isotropic 2D): e95 {e95:.3} in (held-out max {:.3} in, n {}); with the {safety} safety factor {:.3} in against the {show_in:.2} in show threshold: {}",
                bin.floor_inches.max,
                bin.floor_inches.n,
                safety * e95,
                if safety * e95 <= show_in {
                    "would show"
                } else {
                    "would not show"
                }
            ));
        }
        for (label, (n, sum, squares)) in &bin.marks {
            let (f_rms, f_max, f_n) = bin
                .mark_inches
                .get(label)
                .map_or((f64::NAN, f64::NAN, 0), |t| (t.rms(), t.max, t.n));
            report(format!(
                "  marking {label}: rows {n} mean signed {:+.3} px RMS {:.3} px; floor-equivalent RMS {f_rms:.2} max {f_max:.2} in, n {f_n}",
                sum / *n as f64,
                (squares / *n as f64).sqrt(),
            ));
        }
    }
    let mut total = Coverage::default();
    for (name, group) in coverage {
        total.evaluated += group.evaluated;
        total.too_few += group.too_few;
        total.outside_profile += group.outside_profile;
        // Sparse hand fits have no focal; outside-range fits have no usable
        // profile. Neither enters a residual bin, nor may another shot/lens
        // conceal a wholly unevaluable group.
        let good = group.evaluated > 0;
        pass &= good;
        report(format!(
            "zoom {name}: evaluated {} not-evaluable {} (too few observations {}; outside profile range {}; too-few focal unavailable); {}{}",
            group.evaluated,
            group.not_evaluable(),
            group.too_few,
            group.outside_profile,
            verdict(good),
            if good {
                ""
            } else {
                ": no evaluable held-out frame"
            }
        ));
    }
    report(format!(
        "total evaluated {} not-evaluable {} (too few observations {}; outside profile range {})",
        total.evaluated,
        total.not_evaluable(),
        total.too_few,
        total.outside_profile
    ));
    let label = if synthetic_files == total_files {
        "T-ACC-REAL (synthetic)"
    } else if synthetic_files == 0 {
        "T-ACC-REAL (court)"
    } else {
        "T-ACC-REAL (mixed synthetic/court; see per-file labels)"
    };
    report(format!("{label}: {}", verdict(pass)));
    if synthetic_files > 0 {
        report(
            "Synthetic evidence is not real-footage acceptance; T-ACC-REAL (court) PENDING M2-13b."
                .into(),
        );
    }
    Ok(pass)
}
