//! What a clip is made with, against what was asked (card MB-06a, D-076 n):
//! the plan's adjustments and the realised statistics of a built track.
//!
//! **Rule.** Every clip of a sweep level and of joint-worst has every
//! realised value inside every stated range. Only a clip made deliberately
//! outside (the stand-in's `outside-shake`, or a `--param` beyond a range)
//! leaves one, and nothing is adjusted on a parameter whose value is
//! outside its range (that parameter is the clip's `intended_outside`).
//! Adjustments are made after the draws, without consuming more or fewer
//! random values, so a clip that needs none is the clip it was before.
//!
//! **Plan adjustments** ([`realise`], on the values):
//! - widths: `w` is clamped to `[lo sqrt(step), hi / sqrt(step)]` of the
//!   width range, so both framings (`w sqrt(step)`, `w / sqrt(step)`) lie in
//!   it;
//! - the rate is a cap: the move lasts `T = pi drift / (2 rate)`; when `T`
//!   exceeds the delivery, (a) the delivery is lengthened up to its range's
//!   top, (b) the rate is raised up to its range's top so the move fits,
//!   (c) the drift is lowered to `2 rate delivery / pi`, each step only on a
//!   parameter that is not protected (the swept axis's parameters and every
//!   `--param`; joint-worst protects none) and only while the move still
//!   does not fit; else the plan is refused. A rate of 0 is a cap of 0.
//!
//! **Draw adjustments** (in [`super::track::Track::build`], recorded in the
//! track's `adjustments`): a return's width is clamped into the width
//! range; a delivery whose creep would take it outside the width range has
//! its creep sign flipped; the return spreads' sample sigmas, the shake's
//! RMS over the clip and the shimmer's RMS, correlation length and
//! frequency are scaled into their ranges when the draws' realised value
//! leaves them. The excursion (aside, wider) is not a framing and is not
//! judged.

use super::model::OpcamModel;
use super::track::{Phase, Track};
use crate::synth::shot::frame_time_s;
use serde_json::{Value, json};
use std::f64::consts::PI;

/// Realised values within this relative distance of a range end count as
/// inside: analytically equal values (a peak rate of exactly the cap) may
/// differ in the last bits.
pub const INSIDE_REL_EPS: f64 = 1e-9;

/// Whether `key`'s value is inside its range (so it may be adjusted).
pub fn value_inside(m: &OpcamModel, key: &str) -> bool {
    m.param(key)
        .is_some_and(|p| p.outside_by(p.value).is_none())
}

/// The range of `key`, `(lo, hi)`.
pub fn range(m: &OpcamModel, key: &str) -> (f64, f64) {
    m.param(key).map_or((f64::NAN, f64::NAN), |p| (p.lo, p.hi))
}

fn adjustment(key: &str, requested: f64, realised: f64, reason: &str) -> Value {
    json!({ "key": key, "requested": requested, "realised": realised, "reason": reason })
}

/// The plan adjustments of `m` (values in force) with `protected`
/// parameters left as they are: the realised model and the adjustments.
pub fn realise(m: &OpcamModel, protected: &[String]) -> Result<(OpcamModel, Vec<Value>), String> {
    let mut r = m.clone();
    let mut adj = Vec::new();
    let free = |k: &str| !protected.iter().any(|p| p == k) && value_inside(m, k);
    // Widths.
    let (w, step) = (m.value("zoom.frame_width_ft"), m.value("zoom.step"));
    if value_inside(m, "zoom.frame_width_ft") && value_inside(m, "zoom.step") && step > 0.0 {
        let (lo, hi) = range(m, "zoom.frame_width_ft");
        let (a, b) = (lo * step.sqrt(), hi / step.sqrt());
        if a > b {
            return Err(format!(
                "synth motion: zoom.step {step}: no w puts both framings inside {lo} to {hi} ft"
            ));
        }
        let c = w.clamp(a, b);
        if c != w {
            r.set_value("zoom.frame_width_ft", c)?;
            adj.push(adjustment(
                "zoom.frame_width_ft",
                w,
                c,
                &format!(
                    "w clamped to [{lo} sqrt(step), {hi} / sqrt(step)] = [{a}, {b}] ft so both framings (w sqrt(step) and w / sqrt(step)) lie in {lo} to {hi} ft"
                ),
            ));
        }
    }
    // The rate is a cap.
    let (drift, rate, delivery) = (
        m.value("corrections.drift_px").max(0.0),
        m.value("corrections.rate_px_s").max(0.0),
        m.value("corrections.delivery_s"),
    );
    let need = |drift: f64, rate: f64| {
        if drift <= 0.0 {
            0.0
        } else if rate > 0.0 {
            PI * drift / (2.0 * rate)
        } else {
            f64::INFINITY
        }
    };
    let (mut d, mut v, mut l) = (drift, rate, delivery);
    if need(d, v) > l {
        let why = |s: &str| {
            format!(
                "the move of drift {drift} px at the rate cap {rate} px/s lasts pi drift / (2 rate) = {} s, longer than the {delivery} s delivery: {s}",
                need(drift, rate)
            )
        };
        if free("corrections.delivery_s") {
            let (_, hi) = range(m, "corrections.delivery_s");
            let nl = need(d, v).min(hi).max(l);
            if nl != l {
                adj.push(adjustment(
                    "corrections.delivery_s",
                    l,
                    nl,
                    &why("(a) the delivery lengthened, up to its range's top"),
                ));
                l = nl;
            }
        }
        if need(d, v) > l && free("corrections.rate_px_s") {
            let (_, hi) = range(m, "corrections.rate_px_s");
            let nv = (PI * d / (2.0 * l)).min(hi).max(v);
            if nv != v {
                adj.push(adjustment(
                    "corrections.rate_px_s",
                    v,
                    nv,
                    &why("(b) the rate raised so the move fits, up to its range's top"),
                ));
                v = nv;
            }
        }
        if need(d, v) > l && free("corrections.drift_px") {
            let nd = 2.0 * v * l / PI;
            adj.push(adjustment(
                "corrections.drift_px",
                d,
                nd,
                &why("(c) the drift lowered to 2 rate delivery / pi"),
            ));
            d = nd;
        }
        if need(d, v) > l * (1.0 + INSIDE_REL_EPS) {
            return Err(format!(
                "synth motion: corrections: drift {d} px at a rate of at most {v} px/s needs {} s, longer than the {l} s delivery, and the delivery, the rate and the drift are each protected (the swept axis or a --param) or at their range's end; refusing the combination",
                need(d, v)
            ));
        }
        r.set_value("corrections.delivery_s", l)?;
        r.set_value("corrections.rate_px_s", v)?;
        r.set_value("corrections.drift_px", d)?;
    }
    Ok((r, adj))
}

/// The shimmer's realised total 2D RMS over the 1080p-equivalent frame
/// (`[0, 1920] x [0, 1080]`, continuous) and the clip's frame times,
/// exactly: per axis `a^2 sum_mn mean(cos th_m cos th_n)`, each mean a
/// product of the box averages in x and y and the mean over the frames.
pub fn shimmer_rms(s: &super::shimmer::Shimmer, frames: u32) -> f64 {
    let (w, h) = (1920.0, 1080.0);
    let dt = frame_time_s(1);
    let n = f64::from(frames.max(1));
    // mean over [0, len] of exp(i k x), and over the frames of exp(i w t).
    let box_avg = |k: f64, len: f64| -> (f64, f64) {
        let x = k * len;
        if x.abs() < 1e-6 {
            (1.0, 0.5 * x)
        } else {
            (x.sin() / x, (1.0 - x.cos()) / x)
        }
    };
    let time_avg = |om: f64| -> (f64, f64) {
        let x = om * dt;
        let s1 = (x * 0.5).sin();
        if s1.abs() < 1e-12 {
            return (1.0, 0.0);
        }
        // sum_{j<N} e^{i j x} = e^{i (N-1) x / 2} sin(N x / 2) / sin(x / 2).
        let mag = (x * n * 0.5).sin() / s1 / n;
        let ph = 0.5 * (n - 1.0) * x;
        (mag * ph.cos(), mag * ph.sin())
    };
    let mul = |a: (f64, f64), b: (f64, f64)| (a.0 * b.0 - a.1 * b.1, a.0 * b.1 + a.1 * b.0);
    let a2 = {
        let a = s.displacement_px / std::f64::consts::SQRT_2
            * (2.0 / super::shimmer::MODES as f64).sqrt();
        a * a
    };
    let mut total = 0.0;
    for modes in &s.modes {
        let mut sum = 0.0;
        for p in modes {
            for q in modes {
                for sign in [-1.0, 1.0] {
                    let (kx, ky, om, ph) = (
                        p.kx + sign * q.kx,
                        p.ky + sign * q.ky,
                        p.omega + sign * q.omega,
                        p.phase + sign * q.phase,
                    );
                    let z = mul(
                        mul(box_avg(kx, w), box_avg(ky, h)),
                        mul(time_avg(om), (ph.cos(), ph.sin())),
                    );
                    sum += 0.5 * z.0;
                }
            }
        }
        total += a2 * sum;
    }
    total.max(0.0).sqrt()
}

/// The shimmer's realised correlation length: per axis `k ~ N(0, I / L^2)`
/// has `E |k|^2 = 2 / L^2`, so `sqrt(2 / mean |k|^2)` over every mode.
pub fn shimmer_length(s: &super::shimmer::Shimmer) -> f64 {
    let (mut sum, mut n) = (0.0, 0usize);
    for m in s.modes.iter().flatten() {
        sum += m.kx * m.kx + m.ky * m.ky;
        n += 1;
    }
    if sum <= 0.0 {
        return f64::INFINITY;
    }
    (2.0 * n as f64 / sum).sqrt()
}

/// The shimmer's realised frequency: the power-weighted centroid of its
/// modes' frequencies (equal amplitudes, so their mean).
pub fn shimmer_frequency(s: &super::shimmer::Shimmer) -> f64 {
    let (mut sum, mut n) = (0.0, 0usize);
    for m in s.modes.iter().flatten() {
        sum += m.omega / std::f64::consts::TAU;
        n += 1;
    }
    if n == 0 { 0.0 } else { sum / n as f64 }
}

/// The shake's realised 2D RMS over the clip's frame times.
pub fn shake_rms(shake: &super::track::Shake, frames: u32) -> f64 {
    let mut sq = 0.0;
    for n in 0..frames {
        let s = shake.at(frame_time_s(n));
        sq += s[0] * s[0] + s[1] * s[1];
    }
    (sq / f64::from(frames.max(1))).sqrt()
}

/// The return spreads' sample sigmas in %: `sqrt(mean((dx^2 + dy^2) / 2))`
/// and `sqrt(mean(e^2))` (the report's estimator).
pub fn return_sigmas(offsets: &[(f64, f64, f64)]) -> Option<(f64, f64)> {
    if offsets.is_empty() {
        return None;
    }
    let n = offsets.len() as f64;
    let pt = (offsets
        .iter()
        .map(|o| 0.5 * (o.0 * o.0 + o.1 * o.1))
        .sum::<f64>()
        / n)
        .sqrt();
    let z = (offsets.iter().map(|o| o.2 * o.2).sum::<f64>() / n).sqrt();
    Some((100.0 * pt, 100.0 * z))
}

/// One realised statistic against its range.
#[derive(Clone, Debug, PartialEq)]
pub struct Realised {
    pub key: String,
    pub statistic: String,
    pub value: f64,
    pub lo: f64,
    pub hi: f64,
}

impl Realised {
    pub fn inside(&self) -> bool {
        let tol = INSIDE_REL_EPS * self.lo.abs().max(self.hi.abs()).max(1.0);
        self.value >= self.lo - tol && self.value <= self.hi + tol
    }

    pub fn to_json(&self) -> Value {
        json!({
            "key": self.key,
            "statistic": self.statistic,
            "value": self.value,
            "range": [self.lo, self.hi],
            "inside": self.inside(),
        })
    }
}

/// Every realised statistic of a built track against the model's ranges
/// (rendered rows; the widths over every delivery hold with its creep).
pub fn realised(m: &OpcamModel, t: &Track) -> Vec<Realised> {
    let mut out = Vec::new();
    let mut push = |key: &str, statistic: &str, value: f64| {
        let (lo, hi) = range(m, key);
        out.push(Realised {
            key: key.to_owned(),
            statistic: statistic.to_owned(),
            value,
            lo,
            hi,
        });
    };
    let [r, l] = t.nominal;
    push(
        "reframe.pan_offset_ft",
        "|pan| between the two nominal framings",
        (l.h_ft - r.h_ft).abs(),
    );
    push(
        "reframe.tilt_offset_ft",
        "|tilt| between the two nominal framings",
        (l.v_ft - r.v_ft).abs(),
    );
    let holds: Vec<_> = t
        .segs
        .iter()
        .filter(|s| matches!(s.phase, Phase::LeadIn | Phase::Delivery))
        .collect();
    let widths: Vec<f64> = holds
        .iter()
        .flat_map(|s| [s.from.width_ft, s.to.width_ft])
        .chain(t.nominal.iter().map(|f| f.width_ft))
        .collect();
    push(
        "zoom.frame_width_ft",
        "narrowest framing (every hold over its creep, both nominal framings)",
        widths.iter().copied().fold(f64::INFINITY, f64::min),
    );
    push(
        "zoom.frame_width_ft",
        "widest framing (every hold over its creep, both nominal framings)",
        widths.iter().copied().fold(0.0, f64::max),
    );
    let ratio = r.width_ft / l.width_ft;
    push(
        "zoom.step",
        "width ratio of the nominal framings",
        ratio.max(1.0 / ratio),
    );
    let offs: Vec<(f64, f64, f64)> = t
        .returns
        .iter()
        .map(|d| (d.dx_fw, d.dy_fw, d.zoom))
        .collect();
    if let Some((pt, z)) = return_sigmas(&offs) {
        push(
            "return.spread_pan_tilt_fw",
            "sample sigma over the returns",
            pt,
        );
        push("return.spread_zoom", "sample sigma over the returns", z);
    }
    for s in t.segs.iter().filter(|s| s.phase == Phase::Delivery) {
        push(
            "corrections.delivery_s",
            &format!("delivery {}", s.pitch.unwrap_or(0)),
            s.t1 - s.t0,
        );
        if let Some(c) = s.correction {
            let p = s.pitch.unwrap_or(0);
            push("corrections.drift_px", &format!("delivery {p}"), c.drift_px);
            push(
                "corrections.rate_px_s",
                &format!("delivery {p} peak"),
                c.peak_px_s,
            );
            push(
                "corrections.zoom_creep",
                &format!("delivery {p} |creep|"),
                100.0 * c.creep.abs(),
            );
        }
    }
    let frames = t.frames();
    push(
        "shake.amplitude_px",
        "2D RMS over the clip's frames",
        shake_rms(&t.shake, frames),
    );
    if t.shake.amplitude_px > 0.0 {
        // Equal sinusoids at 0.9 f, f and 1.1 f: power-weighted centroid f.
        let c = super::track::Shake::FACTORS.iter().sum::<f64>()
            / super::track::Shake::FACTORS.len() as f64;
        push(
            "shake.frequency_hz",
            "power-weighted centroid of the sinusoids",
            t.shake.frequency_hz * c,
        );
    }
    match &t.shimmer {
        Some(s) => {
            push(
                "shimmer.displacement_px",
                "2D RMS over the frame and the clip's frames",
                shimmer_rms(s, frames),
            );
            push(
                "shimmer.correlation_px",
                "sqrt(2 / mean |k|^2) over the modes",
                shimmer_length(s),
            );
            push(
                "shimmer.frequency_hz",
                "mean of the modes' frequencies",
                shimmer_frequency(s),
            );
        }
        None => push("shimmer.displacement_px", "no shimmer", 0.0),
    }
    out
}
