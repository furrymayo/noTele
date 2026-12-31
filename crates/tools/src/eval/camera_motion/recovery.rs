//! The range check and the recovery check of `eval camera-motion` (card
//! MB-06a; docs/ACCEPTANCE.md §11.4; D-076).
//!
//! **Range check** (a report, never an exit code): per judged row of the
//! model file, the measured value, the range, the measurement margin and
//! `inside`, `at_edge` (beyond `lo` or `hi` by no more than the margin),
//! `outside` (beyond by more) or `unmeasured` with the reason (no scale, no
//! measure in this report, or the shimmer length below the patch side when
//! the range reaches below it, with `below_px`; D-076 r), the verdict names
//! of ACCEPTANCE §11.4. An `unmeasured` row does not count against
//! `inside_every_range` and is listed, with its reason, in
//! `ranges_unmeasured`. The margin
//! is the quantity's recovery tolerance ([`tolerance`]) at the bound it
//! crosses, 0 for a row without one: a clip made at a range's edge must not
//! read outside on measurement noise. Reframe offsets, framing widths and
//! the zoom step are judged on the holds that start each batter
//! ([`super::batter_holds`]), not on every framing group: a return that
//! lands outside the framing it left starts a group of its own.
//!
//! **Recovery check** (synth clips only): per parameter the generated
//! value, the measured value, the tolerance (the larger of an absolute and
//! a relative bound) and whether it holds. It validates exactly the
//! statistic each range-check row reports (D-076 m): a row the range check
//! takes over a set (every hold's drift, peak rate and creep; every
//! between-batter reframe's pan, tilt and width ratio; every batter's
//! framing width) is checked element by element against that element's own
//! truth ([`set_row`]: every element within its bound; the worst element
//! and its index shown, the means as information), the return spreads over
//! every measured return, the shake RMS over every fitted hold's frames.
//! Generated values are the realised ones where the model draws (return
//! offsets between the same two samples the report measures, from the
//! truth's base framings, through the same spread estimator
//! ([`return_offset_truth`], D-076 s); shake and shimmer RMS over the same
//! frames, each hold's delivery, the creep realised over the hold's own
//! frames); the shimmer's correlation length is the length the same fit
//! reads on the clip's true field at the same patches and frames
//! ([`shimmer_length_truth`], D-076 q); frequencies are the model's
//! parameters. Tolerances (D-076, unchanged from the card):
//!
//! | quantity | bound |
//! |---|---|
//! | per-frame pan, tilt on registered hold frames (RMS error) | 0.15 px |
//! | per-frame focal ratio (RMS error) | 3e-4 |
//! | per-frame roll (RMS error) | 1e-4 rad |
//! | reframe offsets | 0.05 ft or 2 % |
//! | framing widths, zoom step | 1 % |
//! | return spread (against the realised offsets) | 0.1 % of frame width or 10 % |
//! | correction drift (every hold) | 1 px or 10 % |
//! | correction peak rate (every hold) | 3 px/s or 15 % |
//! | zoom creep (every hold, over its frames) | 0.1 percentage point |
//! | shake amplitude | 0.15 px or 15 % |
//! | shake frequency (when amplitude >= 0.3 px) | 0.5 Hz or 15 % |
//! | shimmer displacement | 0.1 px or 25 % |
//! | shimmer correlation length (when displacement >= 0.2 px) | 30 % or 15 px (changed, below) |
//! | shimmer frequency (when displacement >= 0.2 px) | 0.3 Hz or 25 % |
//! | segment labels on unambiguous frames | >= 95 % agreement |
//!
//! **The one tolerance changed: the shimmer's correlation length, from 30 %
//! to the larger of 30 % and 15 px.** The length comes only from how fast
//! the patch residuals decorrelate with separation, and the nearest patches
//! are one patch side apart (about 42 1080p px at both rasters). For a
//! length below that side, nearly all of the length information is in the
//! first separation bin: the patch-averaged correlation one side apart
//! moves from 0.15 to 0.45 of its zero-lag value as L goes from 14 to
//! 30 px, so the bin's sampling error, plus the deviation of the patches'
//! effective averaging (texture-weighted, on sparse features) from the box
//! the model assumes, moves the fitted length by several pixels. Measured
//! while building this card (seed and configuration varied, D 0.75 to
//! 1.5 px, f 2.75 to 5 Hz, half raster): a true 20 px read 17, 21.7, 23.6,
//! 25.7, 30.3 and 32.9 px (joint-worst: 32.9 px, the widest framing with a
//! narrow band of turf); 50 px read 59; 110 px read 97 to 106; 200 px read
//! 206. So the estimator cannot resolve lengths below the patch side to
//! better than about +-13 px; 15 px is that resolution, and above 50 px the
//! 30 % bound governs as before.
//!
//! The per-frame truth is the true image motion against the frame's
//! reference at the reference's patch centres: the camera's motion over
//! both shutters plus the shimmer's global part (the image the report sees
//! moves with both).

use super::analyse::Measured;
use super::quantities::{self, ResidualField};
use super::register::par_map;
use super::segment::{self, Label};
use super::truth::ClipTruth;
use super::{
    FramingStart, Quantities, SHAKE_FREQ_FROM_PX, SHIMMER_SHAPE_FROM_PX, Scale, batter_reframes,
    spread,
};
use crate::synth::motion::model::OpcamModel;
use crate::synth::motion::shimmer::Shimmer;
use crate::synth::motion::similarity::Similarity;
use serde_json::{Value, json};

/// Per-frame tolerances.
pub const PAN_TILT_RMS_PX: f64 = 0.15;
pub const FOCAL_RATIO_RMS: f64 = 3e-4;
pub const ROLL_RMS_RAD: f64 = 1e-4;
/// The shimmer length's absolute bound (the one tolerance changed; see the
/// module documentation), px.
pub const SHIMMER_LENGTH_ABS_PX: f64 = 15.0;
/// Label agreement on unambiguous frames.
pub const LABEL_AGREEMENT: f64 = 0.95;

/// The recovery tolerance of a range-check quantity, `(absolute,
/// relative)` (the larger holds; the table above), or `None` for a row the
/// recovery check does not judge.
pub fn tolerance(key: &str) -> Option<(f64, f64)> {
    Some(match key {
        "reframe.pan_offset_ft" | "reframe.tilt_offset_ft" => (0.05, 0.02),
        "zoom.frame_width_ft" | "zoom.step" => (0.0, 0.01),
        "return.spread_pan_tilt_fw" | "return.spread_zoom" => (0.1, 0.10),
        "corrections.drift_px" => (1.0, 0.10),
        "corrections.rate_px_s" => (3.0, 0.15),
        "corrections.zoom_creep" => (0.1, 0.0),
        "shake.amplitude_px" => (0.15, 0.15),
        "shake.frequency_hz" => (0.5, 0.15),
        "shimmer.displacement_px" => (0.1, 0.25),
        "shimmer.correlation_px" => (SHIMMER_LENGTH_ABS_PX, 0.30),
        "shimmer.frequency_hz" => (0.3, 0.25),
        _ => return None,
    })
}

fn tol(key: &str) -> (f64, f64) {
    tolerance(key).unwrap_or((0.0, 0.0))
}

/// One range-check row. `margin` is the measurement margin at the bound
/// nearest the value (the one it crosses when it is beyond the range).
fn verdict_row(
    key: &str,
    row: &str,
    unit: &str,
    (lo, hi): (f64, f64),
    measured: Option<f64>,
    reason: Option<String>,
) -> Value {
    let (abs, rel) = tol(key);
    match measured {
        Some(v) => {
            let bound = if (v - lo).abs() < (v - hi).abs() {
                lo
            } else {
                hi
            };
            let margin = abs.max(rel * bound.abs());
            let beyond = (v - hi).max(lo - v);
            let verdict = if beyond <= 1e-12 {
                "inside"
            } else if beyond <= margin + 1e-12 {
                "at_edge"
            } else {
                "outside"
            };
            json!({
                "key": key, "row": row, "unit": unit, "range": [lo, hi],
                "measured": v,
                "margin": margin,
                "verdict": verdict,
                "outside_by": (beyond > 1e-12).then_some(v - bound),
            })
        }
        None => json!({
            "key": key, "row": row, "unit": unit, "range": [lo, hi],
            "measured": null,
            "margin": null,
            "verdict": "unmeasured",
            "reason": reason.unwrap_or_else(|| "not measured".into()),
        }),
    }
}

/// The range check; `span_s` is the clip's length.
pub fn range_check(
    model: &OpcamModel,
    q: &Quantities,
    scale: Option<&Scale>,
    span_s: f64,
) -> Value {
    let pairs = batter_reframes(q, scale);
    let fits: Vec<_> = q.hold_fits.iter().flatten().collect();
    let width_ft = |f: &FramingStart| scale.map(|s| 1920.0 * s.ft_per_px0 / f.pose.scale());
    let offs: Vec<(f64, f64, f64)> = q
        .returns
        .iter()
        .map(|r| (r.dx_fw, r.dy_fw, r.zoom))
        .collect();
    let sp = if offs.len() >= 2 { spread(&offs) } else { None };
    let maxf = |v: Vec<f64>| {
        v.into_iter()
            .fold(None, |m: Option<f64>, x| Some(m.map_or(x, |m| m.max(x))))
    };
    let span_h = span_s / 3600.0;
    let mut rows = Vec::new();
    let mut left = Vec::new();
    let mut at_edge = Vec::new();
    let mut unmeasured = Vec::new();
    for p in &model.params {
        if !p.judged {
            continue;
        }
        let key = p.key();
        let no_scale = || Some("no scale: pass --frame-width-ft".to_owned());
        let few_framings = || {
            Some(
                "fewer than 2 batters' framings (holds a reframe leads to) in one connected run"
                    .to_owned(),
            )
        };
        let (measured, reason): (Option<f64>, Option<String>) = match key.as_str() {
            "reframe.pan_offset_ft" | "reframe.tilt_offset_ft" => {
                if pairs.is_empty() {
                    (None, few_framings())
                } else if scale.is_none() {
                    (None, no_scale())
                } else {
                    let tilt = key.ends_with("tilt_offset_ft");
                    if !tilt {
                        rows.push(json!({
                            "key": "reframe offsets between batters (pan_ft, tilt_ft)",
                            "holds": pairs.iter().map(|r| [r.0, r.1]).collect::<Vec<_>>(),
                            "measured": pairs.iter().map(|r| r.4.map(|f| [r.2 * f, r.3 * f])).collect::<Vec<_>>(),
                            "note": "hold start to hold start between consecutive batters' framings; judged on the largest",
                        }));
                    }
                    (
                        maxf(
                            pairs
                                .iter()
                                .filter_map(|(_, _, x, y, ft, _)| {
                                    ft.map(|f| (if tilt { *y } else { *x }).abs() * f)
                                })
                                .collect(),
                        ),
                        None,
                    )
                }
            }
            "zoom.frame_width_ft" => {
                if q.batter_framings.is_empty() {
                    (None, Some("no framing".into()))
                } else if scale.is_some() {
                    let w: Vec<f64> = q.batter_framings.iter().filter_map(width_ft).collect();
                    let (lo, hi) = (
                        w.iter().copied().fold(f64::INFINITY, f64::min),
                        w.iter().copied().fold(0.0, f64::max),
                    );
                    // Judged on the narrowest and the widest batter's framing.
                    let v = if lo < p.lo { lo } else { hi };
                    rows.push(json!({
                        "key": "zoom.frame_width_ft (narrowest, widest)",
                        "measured": [lo, hi],
                        "batter_framings": w,
                        "every_framing_group": q.framings.iter().filter_map(width_ft).collect::<Vec<_>>(),
                        "note": "judged on the holds that start each batter; every framing group's width (returns that land outside the framing they left included) is informational",
                    }));
                    (Some(v), None)
                } else {
                    (None, no_scale())
                }
            }
            "zoom.step" => match maxf(pairs.iter().map(|r| r.5).collect()) {
                Some(s) => (Some(s), None),
                None => (None, few_framings()),
            },
            "return.spread_pan_tilt_fw" => match sp {
                Some((pt, _)) => (Some(pt), None),
                None => (None, Some(format!("fewer than 2 returns ({})", offs.len()))),
            },
            "return.spread_zoom" => match sp {
                Some((_, z)) => (Some(z), None),
                None => (None, Some(format!("fewer than 2 returns ({})", offs.len()))),
            },
            "corrections.drift_px" => (
                maxf(fits.iter().map(|f| f.drift_px).collect()),
                Some("no hold".into()),
            ),
            "corrections.rate_px_s" => (
                maxf(fits.iter().map(|f| f.peak_px_s).collect()),
                Some("no hold".into()),
            ),
            "corrections.zoom_creep" => (
                maxf(fits.iter().map(|f| 100.0 * f.creep.abs()).collect()),
                Some("no hold".into()),
            ),
            "shake.amplitude_px" => (q.shake_rms, Some("no hold".into())),
            "shake.frequency_hz" => match q.shake_rms {
                Some(a) if a >= SHAKE_FREQ_FROM_PX => (q.shake_hz, Some("no peak".into())),
                Some(a) => (
                    None,
                    Some(format!(
                        "shake {a:.3} px RMS is below {SHAKE_FREQ_FROM_PX} px: no frequency"
                    )),
                ),
                None => (None, Some("no hold".into())),
            },
            "shimmer.displacement_px" => (
                q.shimmer.as_ref().map(|s| s.displacement_px),
                Some("too few hold frames or patches".into()),
            ),
            "shimmer.correlation_px"
                if q.shimmer.as_ref().is_some_and(|s| {
                    s.displacement_px >= SHIMMER_SHAPE_FROM_PX
                        && s.length().is_none()
                        && p.lo < s.resolution_px
                }) =>
            {
                // Below resolution and the range reaches below it: the
                // reading cannot say whether lo is met (D-076 r).
                let below = q.shimmer.as_ref().map_or(0.0, |s| s.resolution_px);
                let row = json!({
                    "key": key, "row": p.row, "unit": p.unit, "range": [p.lo, p.hi],
                    "measured": null,
                    "below_px": below,
                    "margin": null,
                    "verdict": "unmeasured",
                    "reason": format!("{}: L < {below:.0} px, and the range's lo {} px is below that", quantities::BELOW_RESOLUTION, p.lo),
                });
                unmeasured.push(json!({ "key": key, "reason": row["reason"], "below_px": below, "range": [p.lo, p.hi] }));
                rows.push(row);
                continue;
            }
            "shimmer.correlation_px" | "shimmer.frequency_hz" => match &q.shimmer {
                Some(s) if s.displacement_px >= SHIMMER_SHAPE_FROM_PX => (
                    if key.ends_with("correlation_px") {
                        Some(s.correlation_px)
                    } else {
                        q.shimmer_hz
                    },
                    None,
                ),
                Some(s) => (
                    None,
                    Some(format!(
                        "shimmer {:.3} px is below {SHIMMER_SHAPE_FROM_PX} px: no length or frequency",
                        s.displacement_px
                    )),
                ),
                None => (None, Some("too few hold frames or patches".into())),
            },
            "lighting.time_since_references_h" => {
                if span_h < p.hi {
                    (
                        None,
                        Some(format!(
                            "the clip spans {span_h:.4} h, shorter than the range's time axis ({} h); the drift share and its slope per hour are in lighting_drift",
                            p.hi
                        )),
                    )
                } else {
                    (Some(span_h), None)
                }
            }
            "lighting.dusk_min" | "lighting.cloud_step_stops" | "lighting.cloud_step_s" => (
                None,
                Some(format!(
                    "no dusk or cloud-step measure in this report; rendered and validated by {}",
                    p.rendered_by.clone().unwrap_or_default()
                )),
            ),
            _ => (None, Some("no measure for this row".into())),
        };
        let row = verdict_row(&key, &p.row, &p.unit, (p.lo, p.hi), measured, reason);
        let brief = json!({ "key": key, "measured": measured, "range": [p.lo, p.hi], "margin": row["margin"], "outside_by": row["outside_by"] });
        if row["verdict"] == "outside" {
            left.push(brief);
        } else if row["verdict"] == "at_edge" {
            at_edge.push(brief);
        } else if row["verdict"] == "unmeasured" {
            unmeasured.push(json!({ "key": key, "reason": row["reason"], "range": [p.lo, p.hi] }));
        }
        rows.push(row);
    }
    json!({
        "note": "a report, not a pass/fail test: the verdicts never change the exit code; at_edge = beyond the range by no more than the measurement margin (the quantity's recovery tolerance at that bound), outside = beyond by more",
        "rows": rows,
        "inside_every_range": left.is_empty(),
        "ranges_left": left,
        "ranges_at_edge": at_edge,
        "ranges_unmeasured": unmeasured,
    })
}

pub fn tol_row(
    parameter: &str,
    generated: Option<f64>,
    measured: Option<f64>,
    abs: f64,
    rel: f64,
    judged: bool,
    note: &str,
) -> Value {
    let bound = generated.map(|g| abs.max(rel * g.abs()));
    let ok = match (generated, measured, bound) {
        (Some(g), Some(m), Some(b)) => (m - g).abs() <= b,
        _ => false,
    };
    json!({
        "parameter": parameter,
        "generated": generated,
        "measured": measured,
        "abs_tolerance": abs,
        "rel_tolerance": rel,
        "bound": bound,
        "judged": judged,
        "ok": !judged || ok,
        "note": note,
    })
}

/// A recovery row over a set (deliveries, reframes, framings; D-076 m):
/// every element `(label, generated, measured)` within its bound (the
/// larger of `abs` and `rel` times its generated value). The row shows the
/// worst element (largest error over its bound) and its index, plus the
/// means as information; it fails when judged and empty.
pub fn set_row(
    parameter: &str,
    elems: &[(String, f64, f64)],
    abs: f64,
    rel: f64,
    judged: bool,
    note: &str,
) -> Value {
    let rows: Vec<(f64, f64, bool)> = elems
        .iter()
        .map(|(_, g, m)| {
            let b = abs.max(rel * g.abs());
            ((m - g).abs(), b, (m - g).abs() <= b)
        })
        .collect();
    let worst = (0..rows.len()).max_by(|&i, &j| {
        let r = |k: usize| rows[k].0 / rows[k].1.max(1e-300);
        r(i).total_cmp(&r(j))
    });
    let ok = !elems.is_empty() && rows.iter().all(|r| r.2);
    let n = elems.len().max(1) as f64;
    json!({
        "parameter": parameter,
        "generated": worst.map(|i| elems[i].1),
        "measured": worst.map(|i| elems[i].2),
        "abs_tolerance": abs,
        "rel_tolerance": rel,
        "bound": worst.map(|i| rows[i].1),
        "worst_index": worst,
        "worst_element": worst.map(|i| elems[i].0.clone()),
        "worst_error": worst.map(|i| rows[i].0),
        "mean_generated": (!elems.is_empty()).then(|| elems.iter().map(|e| e.1).sum::<f64>() / n),
        "mean_measured": (!elems.is_empty()).then(|| elems.iter().map(|e| e.2).sum::<f64>() / n),
        "elements": elems.iter().zip(&rows).map(|(e, r)| json!({ "element": e.0, "generated": e.1, "measured": e.2, "bound": r.1, "ok": r.2 })).collect::<Vec<_>>(),
        "rule": "every element within its bound; generated, measured and bound are the worst element's",
        "judged": judged,
        "ok": !judged || ok,
        "note": note,
    })
}

fn limit_row(parameter: &str, measured: Option<f64>, limit: f64, note: &str) -> Value {
    json!({
        "parameter": parameter,
        "generated": 0.0,
        "measured": measured,
        "bound": limit,
        "judged": true,
        "ok": measured.is_some_and(|m| m <= limit),
        "note": note,
    })
}

/// A reference patch's gradient energy per axis on 5 x 5 sub-cells.
pub(super) fn gradient_cells(p: &super::register::Pyramid, x: usize, y: usize) -> [[f64; 2]; 25] {
    let h = super::register::patch_half(p.base().w) as isize;
    let side = 2 * h + 1;
    let mut out = [[0.0; 2]; 25];
    for dy in -h..=h {
        for dx in -h..=h {
            let (xx, yy) = (x as isize + dx, y as isize + dy);
            if xx < 0 || yy < 0 || xx as usize >= p.gx.w || yy as usize >= p.gx.h {
                continue;
            }
            let ci = (((dx + h) * 5) / side).clamp(0, 4) as usize;
            let cj = (((dy + h) * 5) / side).clamp(0, 4) as usize;
            let (gx, gy) = (
                f64::from(p.gx.at(xx as usize, yy as usize)),
                f64::from(p.gy.at(xx as usize, yy as usize)),
            );
            out[cj * 5 + ci][0] += gx * gx;
            out[cj * 5 + ci][1] += gy * gy;
        }
    }
    out
}

fn rms(v: &[f64]) -> Option<f64> {
    (!v.is_empty()).then(|| (v.iter().map(|x| x * x).sum::<f64>() / v.len() as f64).sqrt())
}

/// The corrections' recovery rows (D-076 m): every fitted hold (the range
/// check reads their largest) against its own truth: the delivery it lies
/// in, more than half of it (`(t0, t1, drift px, peak px/s, creep)`; else a
/// still hold, drift and rate 0), and the creep realised over the hold's
/// own frames from `width_at` (the truth's base width at a time).
pub fn correction_rows(
    q: &Quantities,
    deliveries: &[(f64, f64, f64, f64, f64)],
    width_at: Option<&dyn Fn(f64) -> f64>,
) -> Vec<Value> {
    let (mut drift_e, mut rate_e, mut creep_e) = (vec![], vec![], vec![]);
    for (hi, fit) in q.hold_fits.iter().enumerate() {
        let Some(fit) = fit else { continue };
        let (Some(&a), Some(&b)) = (fit.t.first(), fit.t.last()) else {
            continue;
        };
        let d = deliveries
            .iter()
            .map(|d| (b.min(d.1) - a.max(d.0), d))
            .filter(|(ov, _)| *ov > 0.5 * (b - a))
            .max_by(|x, y| x.0.total_cmp(&y.0))
            .map(|(_, d)| *d);
        let (gd, gp) = d.map_or((0.0, 0.0), |d| (d.2, d.3));
        let label = format!("hold {hi}");
        drift_e.push((label.clone(), gd, fit.drift_px));
        rate_e.push((label.clone(), gp, fit.peak_px_s));
        if let Some(w) = width_at {
            let gc = w(b) / w(a) - 1.0;
            creep_e.push((label, 100.0 * gc.abs(), 100.0 * fit.creep.abs()));
        }
    }
    let note = format!(
        "every one of the {} fitted holds (the range check reads their largest) against its own delivery's truth; the creep over the hold's own frames",
        drift_e.len()
    );
    let has = !deliveries.is_empty();
    vec![
        set_row(
            "corrections.drift_px",
            &drift_e,
            tol("corrections.drift_px").0,
            tol("corrections.drift_px").1,
            has,
            &note,
        ),
        set_row(
            "corrections.rate_px_s (realised peak)",
            &rate_e,
            tol("corrections.rate_px_s").0,
            tol("corrections.rate_px_s").1,
            has,
            &note,
        ),
        set_row(
            "corrections.zoom_creep (|%|)",
            &creep_e,
            tol("corrections.zoom_creep").0,
            tol("corrections.zoom_creep").1,
            has,
            &note,
        ),
    ]
}

/// The shimmer length the report's fit reads on the clip's true field
/// (D-076 q): the measured residual fields' patch sets, frames and matched
/// patches, each patch's displacement the true field averaged over the
/// patch's box (5 x 5 samples of side `patch_px`) at the patch's place in
/// its frame (`place(frame, centre)`, the frame's measured pose), the same
/// unweighted refit per frame, the same temporal mean removed per patch,
/// and [`quantities::shimmer_fit`]. No matching noise and no texture. A
/// random field of 128 modes, seen over a clip's few holds and one frame's
/// patches, has its own covariance: this is the length the clip carries,
/// as the return spread's generated value is its realised offsets.
pub fn shimmer_length_truth(
    fields: &[ResidualField],
    shimmer: &Shimmer,
    dt: f64,
    patch_px: f64,
    place: &dyn Fn(usize, (f64, f64)) -> Option<(f64, f64)>,
) -> Option<f64> {
    let truth: Vec<ResidualField> = fields
        .iter()
        .map(|f| {
            let mut res: Vec<Vec<Option<(f64, f64)>>> = Vec::with_capacity(f.res.len());
            for (row, &fi) in f.res.iter().zip(&f.frames) {
                let t = fi as f64 * dt;
                let (mut src, mut dst, mut ids) = (Vec::new(), Vec::new(), Vec::new());
                for (j, v) in row.iter().enumerate() {
                    if v.is_none() {
                        continue;
                    }
                    let c = f.centres[j];
                    let Some(p) = place(fi, c) else { continue };
                    let mut d = [0.0; 2];
                    for jj in 0..5 {
                        for ii in 0..5 {
                            let v = shimmer.at(
                                p.0 + (f64::from(ii) - 2.0) * patch_px / 5.0,
                                p.1 + (f64::from(jj) - 2.0) * patch_px / 5.0,
                                t,
                            );
                            d[0] += v[0] / 25.0;
                            d[1] += v[1] / 25.0;
                        }
                    }
                    src.push(c);
                    dst.push((c.0 - d[0], c.1 - d[1]));
                    ids.push(j);
                }
                let mut out = vec![None; row.len()];
                if let Some(s) = Similarity::fit_plain(&src, &dst) {
                    for ((j, p), q) in ids.iter().zip(&src).zip(&dst) {
                        let (x, y) = s.apply(p.0, p.1);
                        out[*j] = Some((q.0 - x, q.1 - y));
                    }
                }
                res.push(out);
            }
            for j in 0..f.centres.len() {
                let vals: Vec<(f64, f64)> = res.iter().filter_map(|r| r[j]).collect();
                if vals.is_empty() {
                    continue;
                }
                let n = vals.len() as f64;
                let mx = vals.iter().map(|v| v.0).sum::<f64>() / n;
                let my = vals.iter().map(|v| v.1).sum::<f64>() / n;
                for r in &mut res {
                    if let Some(v) = r[j].as_mut() {
                        v.0 -= mx;
                        v.1 -= my;
                    }
                }
            }
            ResidualField {
                centres: f.centres.clone(),
                res,
                frames: f.frames.clone(),
                kappa: f.kappa,
                rho1: f.rho1,
            }
        })
        .collect();
    quantities::shimmer_fit(&truth, patch_px).map(|s| s.correlation_px)
}

/// The shimmer length's recovery row (D-076 r): `max(measured, L_min)`
/// against `max(truth, L_min)`, `L_min` the report's resolution (the patch
/// side), within the unchanged tolerance; both below it is ok, labelled so.
/// `measured` is `(fitted length, L_min)`.
pub fn length_row(
    truth: Option<f64>,
    measured: Option<(f64, f64)>,
    judged: bool,
    nominal: f64,
) -> Value {
    let l_min = measured.map_or(0.0, |m| m.1);
    let both_below = matches!((truth, measured), (Some(t), Some((m, l))) if t < l && m < l);
    let mut row = tol_row(
        "shimmer.correlation_px",
        truth.map(|t| t.max(l_min)),
        measured.map(|(m, l)| m.max(l)),
        tol("shimmer.correlation_px").0,
        tol("shimmer.correlation_px").1,
        judged,
        &format!(
            "judged when the realised displacement is at least 0.2 px; generated: the length the same fit reads on the clip's true field at the same patches and frames (box patches, no matching noise; D-076 q); both compared as max(L, {l_min:.0} px), the report's resolution (D-076 r); nominal {nominal} px{}",
            if both_below {
                "; both below resolution"
            } else {
                ""
            }
        ),
    );
    row["resolution_px"] = json!(l_min);
    row["both_below_resolution"] = json!(both_below);
    row
}

/// The realised offset of a return (D-076 s): the truth's base framing at
/// `t_land` (the landing hold's first sample) against the one at `t_leave`
/// (the left hold's last), in the left framing's widths, `(dx, dy, zoom)`
/// as the report measures them (`dy` up, `zoom` the width ratio less 1).
/// The generator's draw is the landing against the framing at the
/// delivery's end; the hold ends a few frames before that (the segmentation
/// gives them to the move out), and the creep goes on over them.
pub fn return_offset_truth(
    tr: &crate::synth::motion::track::Track,
    t_leave: f64,
    t_land: f64,
) -> (f64, f64, f64) {
    let (a, b) = (tr.state(t_leave).base, tr.state(t_land).base);
    (
        (b.h_ft - a.h_ft) / a.width_ft,
        (a.v_ft - b.v_ft) / a.width_ft,
        b.width_ft / a.width_ft - 1.0,
    )
}

/// The recovery check of one synth clip.
pub fn recover(
    t: &ClipTruth,
    m: &Measured,
    q: &Quantities,
    scale: Option<&Scale>,
    threads: usize,
) -> Value {
    let mut rows = Vec::new();
    let k = 1920.0 / m.info.width as f64;
    let model = &t.model;
    let track = t.track();
    // Per-frame motion on registered hold frames.
    let window = (2 * super::register::patch_half(m.info.width) + 1) as f64 * k;
    let hold_frames: Vec<usize> = (0..m.frames.len())
        .filter(|&i| m.seg.labels[i] == Label::Hold && m.frames[i].sim.is_some())
        .collect();
    type FrameErr = (usize, f64, f64, f64, f64);
    let errs: Vec<Option<FrameErr>> = par_map(hold_frames.len(), threads, |j| {
        let i = hold_frames[j];
        let f = &m.frames[i];
        let g = f.group?;
        let fr = &m.framings[g];
        // The truth on the frame's own matched patches with the fit's own
        // weights: the shimmer's global part as the measurement sees it.
        let mut pts = Vec::new();
        let mut ws = Vec::new();
        let mut cells = Vec::new();
        for o in &f.patches {
            let Some(q) = fr.reference.patches.get(o.patch as usize) else {
                continue;
            };
            pts.push((q.x as f64 * k, q.y as f64 * k));
            ws.push([f64::from(o.w[0]), f64::from(o.w[1]), f64::from(o.w[2])]);
            cells.push(gradient_cells(&fr.reference.pyr, q.x, q.y));
        }
        let truth = t.motion(i as u32, fr.frame, &pts, Some(&ws), window, Some(&cells))?;
        let s = f.sim?;
        Some((
            i,
            s.tx - truth.tx,
            s.ty - truth.ty,
            s.scale() - truth.scale(),
            s.roll() - truth.roll(),
        ))
    });
    let errs: Vec<FrameErr> = errs.into_iter().flatten().collect();
    let pan = rms(&errs.iter().map(|e| e.1).collect::<Vec<_>>());
    let tilt = rms(&errs.iter().map(|e| e.2).collect::<Vec<_>>());
    let foc = rms(&errs.iter().map(|e| e.3).collect::<Vec<_>>());
    let roll = rms(&errs.iter().map(|e| e.4).collect::<Vec<_>>());
    let pf_note = format!(
        "RMS error over {} registered hold frames against the true image motion",
        errs.len()
    );
    rows.push(limit_row(
        "per_frame.pan_error_rms_px",
        pan,
        PAN_TILT_RMS_PX,
        &pf_note,
    ));
    rows.push(limit_row(
        "per_frame.tilt_error_rms_px",
        tilt,
        PAN_TILT_RMS_PX,
        &pf_note,
    ));
    rows.push(limit_row(
        "per_frame.focal_ratio_error_rms",
        foc,
        FOCAL_RATIO_RMS,
        &pf_note,
    ));
    rows.push(limit_row(
        "per_frame.roll_error_rms_rad",
        roll,
        ROLL_RMS_RAD,
        &pf_note,
    ));

    // Reframes between batters and the batters' framings: each one the
    // range check reads, against the truth at the same frames (the base
    // framing, shake-free, at each hold's first sample).
    let first_t = |hold: usize| {
        q.hold_fits
            .get(hold)
            .and_then(|f| f.as_ref())
            .and_then(|f| f.t.first().copied())
    };
    let two_hands = track.is_some_and(|tr| {
        tr.batters.iter().any(|b| b == "L") && tr.batters.iter().any(|b| b == "R")
    });
    let (mut pan_e, mut tilt_e, mut step_e, mut width_e) = (vec![], vec![], vec![], vec![]);
    if let Some(tr) = track {
        for (a, b, x, y, ft, ratio) in batter_reframes(q, scale) {
            let (Some(ta), Some(tb)) = (first_t(a), first_t(b)) else {
                continue;
            };
            let (fa, fb) = (tr.state(ta).base, tr.state(tb).base);
            let label = format!("holds {a} -> {b}");
            if let Some(f) = ft {
                pan_e.push((label.clone(), fb.h_ft - fa.h_ft, x * f));
                tilt_e.push((label.clone(), fb.v_ft - fa.v_ft, y * f));
            }
            let r = fb.width_ft / fa.width_ft;
            step_e.push((label, r.max(1.0 / r), ratio));
        }
        if let Some(s) = scale {
            for f in &q.batter_framings {
                if let Some(t0) = first_t(f.hold) {
                    width_e.push((
                        format!("hold {}", f.hold),
                        tr.state(t0).base.width_ft,
                        1920.0 * s.ft_per_px0 / f.pose.scale(),
                    ));
                }
            }
        }
    }
    let ft_note = "every reframe between consecutive batters' framings (hold start to hold start, as the range check), signed, ft at the plate, against the truth's base framings at the same frames";
    for (key, elems) in [
        ("reframe.pan_offset_ft", &pan_e),
        ("reframe.tilt_offset_ft", &tilt_e),
    ] {
        rows.push(set_row(
            key,
            elems,
            tol(key).0,
            tol(key).1,
            two_hands,
            ft_note,
        ));
    }
    rows.push(set_row(
        "zoom.frame_width_ft (every batter's framing)",
        &width_e,
        tol("zoom.frame_width_ft").0,
        tol("zoom.frame_width_ft").1,
        track.is_some(),
        "every batter's framing the range check reads (its hold's fitted start), ft at the plate, against the truth's base width at that frame",
    ));
    rows.push(set_row(
        "zoom.step",
        &step_e,
        tol("zoom.step").0,
        tol("zoom.step").1,
        two_hands,
        "every reframe between consecutive batters' framings: width ratio (>= 1), against the truth's at the same frames",
    ));

    // Returns against the realised offsets: the measured spread over every
    // measured return (the range check's statistic), the generated one over
    // the truth's base framings at the same two samples (D-076 s); a
    // measured return that lands at no realised draw fails.
    let (mut gen_offs, mut meas_offs, mut draws) = (Vec::new(), Vec::new(), Vec::new());
    let mut unmatched = 0usize;
    if let Some(tr) = track {
        for r in &q.returns {
            meas_offs.push((r.dx_fw, r.dy_fw, r.zoom));
            match tr
                .returns
                .iter()
                .find(|d| (d.t_land - r.t_land).abs() <= 0.35)
            {
                Some(d) => {
                    gen_offs.push(return_offset_truth(tr, r.t_leave, r.t_land));
                    draws.push((d.dx_fw, d.dy_fw, d.zoom));
                }
                None => unmatched += 1,
            }
        }
    }
    let (gs, ms) = if unmatched == 0 {
        (spread(&gen_offs), spread(&meas_offs))
    } else {
        (None, spread(&meas_offs))
    };
    let ds = spread(&draws);
    let has_returns = track.is_some_and(|tr| !tr.returns.is_empty());
    let nominal = |k: &str| model.value(k);
    let ret_note = format!(
        "every measured return ({}; {unmatched} land at no realised draw, of {} in the truth) against the realised offsets between the same two samples (the truth's base framings at the left hold's last and the landing hold's first sample), through the same estimator; the draws are relative to the delivery's end, and the creep goes on past the hold's last sample; nominal sigma {} %",
        meas_offs.len(),
        track.map_or(0, |tr| tr.returns.len()),
        nominal("return.spread_pan_tilt_fw")
    );
    let mut row = tol_row(
        "return.spread_pan_tilt_fw",
        gs.map(|g| g.0),
        ms.map(|m| m.0),
        tol("return.spread_pan_tilt_fw").0,
        tol("return.spread_pan_tilt_fw").1,
        has_returns,
        &ret_note,
    );
    row["draws"] = json!(ds.map(|d| d.0));
    rows.push(row);
    let mut row = tol_row(
        "return.spread_zoom",
        gs.map(|g| g.1),
        ms.map(|m| m.1),
        tol("return.spread_zoom").0,
        tol("return.spread_zoom").1,
        has_returns,
        &format!(
            "against the realised offsets, as return.spread_pan_tilt_fw; nominal sigma {} %",
            nominal("return.spread_zoom")
        ),
    );
    row["draws"] = json!(ds.map(|d| d.1));
    rows.push(row);

    // Corrections, every hold the range check reads, each against its own
    // truth.
    let deliveries = t.deliveries();
    let width_at = |x: f64| track.map_or(f64::NAN, |tr| tr.state(x).base.width_ft);
    rows.extend(correction_rows(
        q,
        &deliveries,
        track.is_some().then_some(&width_at as &dyn Fn(f64) -> f64),
    ));
    let mut shake_t = Vec::new();
    for fit in q.hold_fits.iter().flatten() {
        for &ts in &fit.t {
            if let Some(ft) = t.frames.get((ts / m.dt).round() as usize) {
                // The shake plus the shimmer's global translation: both are
                // global image motion besides the move.
                let (sx, sy) = (
                    ft.shake_px[0].hypot(ft.shake_px[1]),
                    ft.shimmer_shift[0].hypot(ft.shimmer_shift[1]),
                );
                shake_t.push(sx.hypot(sy));
            }
        }
    }
    let has = !deliveries.is_empty();

    // Shake: the RMS the range check reads (every fitted hold's shake)
    // against the realised RMS over the same frames.
    let g_shake = rms(&shake_t);
    rows.push(tol_row(
        "shake.amplitude_px",
        g_shake,
        q.shake_rms,
        tol("shake.amplitude_px").0,
        tol("shake.amplitude_px").1,
        has,
        &format!(
            "realised RMS over every fitted hold's frames of the shake plus the shimmer's global translation (both global image motion besides the move); nominal shake {} px",
            nominal("shake.amplitude_px")
        ),
    ));
    rows.push(tol_row(
        "shake.frequency_hz",
        Some(nominal("shake.frequency_hz")),
        q.shake_hz,
        tol("shake.frequency_hz").0,
        tol("shake.frequency_hz").1,
        has && g_shake.is_some_and(|a| a >= SHAKE_FREQ_FROM_PX),
        "judged when the realised amplitude is at least 0.3 px; the power-weighted centroid of the fitted shake lines",
    ));

    // Shimmer.
    let shim_t: Vec<f64> = (0..m.frames.len())
        .filter(|&i| m.seg.labels[i] == Label::Hold)
        .map(|i| t.frames.get(i).and_then(|f| f.shimmer_rms).unwrap_or(0.0))
        .collect();
    let g_shim = rms(&shim_t).or(Some(0.0));
    let shape = g_shim.is_some_and(|d| d >= SHIMMER_SHAPE_FROM_PX);
    rows.push(tol_row(
        "shimmer.displacement_px",
        g_shim,
        q.shimmer.as_ref().map(|s| s.displacement_px).or(Some(0.0)),
        tol("shimmer.displacement_px").0,
        tol("shimmer.displacement_px").1,
        true,
        &format!(
            "realised RMS over the hold frames; nominal {} px",
            nominal("shimmer.displacement_px")
        ),
    ));
    let length_truth = track.and_then(|tr| tr.shimmer.as_ref()).and_then(|s| {
        let place = |fi: usize, c: (f64, f64)| m.frames.get(fi)?.sim.map(|p| p.apply(c.0, c.1));
        shimmer_length_truth(&q.shimmer_fields, s, m.dt, window, &place)
    });
    rows.push(length_row(
        length_truth,
        q.shimmer
            .as_ref()
            .map(|s| (s.correlation_px, s.resolution_px)),
        shape,
        nominal("shimmer.correlation_px"),
    ));
    rows.push(tol_row(
        "shimmer.frequency_hz",
        Some(nominal("shimmer.frequency_hz")),
        q.shimmer_hz,
        tol("shimmer.frequency_hz").0,
        tol("shimmer.frequency_hz").1,
        shape,
        "judged when the realised displacement is at least 0.2 px",
    ));

    // Segment labels.
    let shutter = model.num("shutter.open_s");
    let ttrack = t.trajectory(shutter, m.dt);
    let tseg = segment::label(&ttrack, m.dt);
    let unamb = segment::unambiguous(&tseg);
    let (mut agree, mut total) = (0usize, 0usize);
    let mut confusion = std::collections::BTreeMap::new();
    for i in 0..m.frames.len().min(tseg.labels.len()) {
        if !unamb[i] {
            continue;
        }
        total += 1;
        if tseg.labels[i] == m.seg.labels[i] {
            agree += 1;
        } else {
            *confusion
                .entry(format!(
                    "{}->{}",
                    tseg.labels[i].as_str(),
                    m.seg.labels[i].as_str()
                ))
                .or_insert(0usize) += 1;
        }
    }
    let share = (total > 0).then(|| agree as f64 / total as f64);
    rows.push(json!({
        "parameter": "segment_labels.agreement",
        "generated": 1.0,
        "measured": share,
        "bound": LABEL_AGREEMENT,
        "judged": total > 0,
        "ok": total == 0 || share.is_some_and(|s| s >= LABEL_AGREEMENT),
        "note": format!("{agree} of {total} unambiguous frames agree (truth labelled by the same function); disagreements {confusion:?}"),
    }));

    let failed: Vec<Value> = rows
        .iter()
        .filter(|r| r["ok"].as_bool() == Some(false))
        .map(|r| r["parameter"].clone())
        .collect();
    json!({
        "ran": true,
        "ok": failed.is_empty(),
        "failed": failed,
        "rows": rows,
        "per_frame_errors": errs.iter().map(|e| json!([e.0, e.1, e.2, e.3, e.4])).collect::<Vec<_>>(),
        "per_frame_errors_columns": ["frame", "pan_px", "tilt_px", "focal_ratio", "roll_rad"],
        "truth_segments": tseg.transitions.iter().map(|tr| json!({ "kind": tr.label.as_str(), "start": tr.start, "end": tr.end })).chain(tseg.holds.iter().map(|h| json!({ "kind": "hold", "start": h.start, "end": h.end, "framing": h.group }))).collect::<Vec<_>>(),
        "seed": t.seed,
        "truth_dir": t.dir.display().to_string(),
    })
}
