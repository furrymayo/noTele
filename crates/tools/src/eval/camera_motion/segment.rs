//! Segmentation of a clip's trajectory (card MB-06a, D-076): hold,
//! reframe, return, whip and cut. One function, [`label`], labels the
//! measured trajectory and the ground truth's alike.
//!
//! Input: per frame, the pose (a similarity from a component's base frame
//! to the frame, 1080p-equivalent px) or none (not registered), and the
//! component it belongs to (frames whose poses are related to each other).
//!
//! - **Speed** at frame n: the relative motion between the registered
//!   frames furthest from n within [`SPEED_BASELINE`] frames on each side
//!   (contiguous with n, same component), as the centre's displacement plus
//!   `|ln scale|` and `|roll|` times the half-diagonal (1101 px), per second.
//! - **Hold**: a run of registered frames slower than [`V_HOLD`] lasting at
//!   least [`MIN_HOLD_S`]. A gap of unregistered frames whose two sides are
//!   still and in the same place (within [`FRAMING_OFFSET_FW`] and
//!   [`FRAMING_SCALE`]) is a **cut**; the still frames on either side count
//!   as one run.
//! - **Framing**: holds are grouped by framing: a hold joins the group of an
//!   earlier hold whose start or end pose is within [`FRAMING_OFFSET_FW`] of
//!   the frame width and [`FRAMING_SCALE`] in scale of its start pose
//!   (the nearest such hold; same component), else it starts a new group.
//! - **Transitions** (everything between holds): a **whip** if any frame in
//!   it is faster than [`V_WHIP`], or it holds a gap that is not a cut and
//!   whose sides are in different components or jump faster than
//!   [`V_WHIP`]; else a **return** if the hold it ends at is in the group
//!   of the hold it starts from (out and back to the framing it left), else
//!   a **reframe**, also when it ends at a framing seen before (a batter
//!   change back to an earlier batter's framing), and for the frames before
//!   the first hold and after the last.

use crate::synth::motion::similarity::Similarity;
use serde_json::{Value, json};

/// Hold speed threshold, 1080p-equivalent px/s.
pub const V_HOLD: f64 = 150.0;
/// Whip speed threshold, px/s (returns peak near 3 300 px/s and the
/// widest reframes near 6 600 px/s in the model; a whip is far above).
pub const V_WHIP: f64 = 12_000.0;
/// Shortest hold, s (longer than the excursion's 0.3 s out-hold).
pub const MIN_HOLD_S: f64 = 0.6;
/// Same framing: aim offset within this share of the frame width (1920 px)
/// and scale within this ratio.
pub const FRAMING_OFFSET_FW: f64 = 0.12;
pub const FRAMING_SCALE: f64 = 1.12;
/// Frames on each side for the speed.
pub const SPEED_BASELINE: usize = 6;
/// The half-diagonal of the 1080p-equivalent frame, px.
pub const HALF_DIAGONAL: f64 = 1101.4;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Label {
    Hold,
    Reframe,
    Return,
    Whip,
    Cut,
}

impl Label {
    pub fn as_str(self) -> &'static str {
        match self {
            Label::Hold => "hold",
            Label::Reframe => "reframe",
            Label::Return => "return",
            Label::Whip => "whip",
            Label::Cut => "cut",
        }
    }

    pub fn all() -> [Label; 5] {
        [
            Label::Hold,
            Label::Reframe,
            Label::Return,
            Label::Whip,
            Label::Cut,
        ]
    }
}

/// One frame's pose: component and similarity, or not registered.
pub type Track = Vec<Option<(usize, Similarity)>>;

/// The size of a relative motion: centre displacement plus the scale and
/// roll change at the half-diagonal, px.
pub fn motion_size(r: &Similarity) -> f64 {
    let t = r.aim_offset().map_or(f64::INFINITY, |(x, y)| x.hypot(y));
    t + (r.scale().ln().abs() + r.roll().abs()) * HALF_DIAGONAL
}

/// `b` relative to `a` (frame a px -> frame b px).
pub fn relative(a: &Similarity, b: &Similarity) -> Option<Similarity> {
    Some(b.after(&a.inverse()?))
}

/// Whether two poses are the same framing.
pub fn same_framing(a: &Similarity, b: &Similarity) -> Option<f64> {
    let r = relative(a, b)?;
    let (x, y) = r.aim_offset()?;
    let off = x.hypot(y) / 1920.0;
    let sc = r.scale().ln().abs();
    (off <= FRAMING_OFFSET_FW && sc <= FRAMING_SCALE.ln())
        .then_some(off / FRAMING_OFFSET_FW + sc / FRAMING_SCALE.ln())
}

/// Per-frame speed (px/s); `None` without registered neighbours.
pub fn speeds(track: &Track, dt: f64) -> Vec<Option<f64>> {
    let n = track.len();
    (0..n)
        .map(|i| {
            let (c, _) = track[i]?;
            let mut lo = i;
            while lo > 0 && i - lo < SPEED_BASELINE && track[lo - 1].is_some_and(|(k, _)| k == c) {
                lo -= 1;
            }
            let mut hi = i;
            while hi + 1 < n
                && hi - i < SPEED_BASELINE
                && track[hi + 1].is_some_and(|(k, _)| k == c)
            {
                hi += 1;
            }
            if hi == lo {
                return None;
            }
            let (a, b) = (track[lo]?.1, track[hi]?.1);
            Some(motion_size(&relative(&a, &b)?) / ((hi - lo) as f64 * dt))
        })
        .collect()
}

/// A hold: frames `start..=end` and its framing group.
#[derive(Clone, Debug, PartialEq)]
pub struct Hold {
    pub start: usize,
    pub end: usize,
    pub group: usize,
}

/// A transition between holds (or before the first, after the last).
#[derive(Clone, Debug, PartialEq)]
pub struct Transition {
    pub start: usize,
    pub end: usize,
    pub label: Label,
    pub from_hold: Option<usize>,
    pub to_hold: Option<usize>,
    pub peak_speed: f64,
}

/// The segmentation of a clip.
#[derive(Clone, Debug, PartialEq)]
pub struct Segmentation {
    pub labels: Vec<Label>,
    pub speeds: Vec<Option<f64>>,
    pub holds: Vec<Hold>,
    pub transitions: Vec<Transition>,
    /// Frames of each cut gap.
    pub cuts: Vec<(usize, usize)>,
    /// The number of framing groups.
    pub groups: usize,
}

/// The thresholds, as the report states them.
pub fn thresholds_json() -> Value {
    json!({
        "v_hold_px_s": V_HOLD,
        "v_whip_px_s": V_WHIP,
        "min_hold_s": MIN_HOLD_S,
        "framing_offset_fw": FRAMING_OFFSET_FW,
        "framing_scale": FRAMING_SCALE,
        "speed_baseline_frames": SPEED_BASELINE,
        "speed_definition": "centre displacement plus (|ln scale| + |roll|) * 1101.4 px between the registered frames up to 6 frames either side, per second",
        "rules": "hold: registered frames slower than v_hold for at least min_hold_s; cut: an unregistered gap with still frames on both sides in the same framing (they join one hold); framing: a hold joins the nearest earlier hold's group within framing_offset_fw of the frame width and framing_scale; transition: whip if a frame is faster than v_whip or a gap (not a cut) joins different components or jumps faster than v_whip; else return if it ends at a hold in the group of the hold it starts from, else reframe (also back to an earlier framing)",
    })
}

/// Labels a trajectory.
pub fn label(track: &Track, dt: f64) -> Segmentation {
    let n = track.len();
    let sp = speeds(track, dt);
    let still: Vec<bool> = (0..n)
        .map(|i| track[i].is_some() && sp[i].is_some_and(|s| s < V_HOLD))
        .collect();
    // Unregistered gaps and which are cuts.
    let mut gaps = Vec::new();
    let mut i = 0;
    while i < n {
        if track[i].is_none() {
            let a = i;
            while i < n && track[i].is_none() {
                i += 1;
            }
            gaps.push((a, i - 1));
        } else {
            i += 1;
        }
    }
    let mut cut = vec![false; n];
    let mut whip_gap = vec![false; n];
    let mut cuts = Vec::new();
    for &(a, b) in &gaps {
        let before = a.checked_sub(1).and_then(|p| track[p].map(|x| (p, x)));
        let after = (b + 1 < n)
            .then(|| track[b + 1].map(|x| (b + 1, x)))
            .flatten();
        let is_cut = match (before, after) {
            (Some((p, (cp, sp_))), Some((q, (cq, sq)))) => {
                cp == cq && still[p] && still[q] && same_framing(&sp_, &sq).is_some()
            }
            _ => false,
        };
        let is_whip = !is_cut
            && match (before, after) {
                (Some((p, (cp, sp_))), Some((q, (cq, sq)))) => {
                    cp != cq
                        || relative(&sp_, &sq)
                            .is_none_or(|r| motion_size(&r) / ((q - p) as f64 * dt) > V_WHIP)
                }
                _ => false,
            };
        for f in a..=b {
            cut[f] = is_cut;
            whip_gap[f] = is_whip;
        }
        if is_cut {
            cuts.push((a, b));
        }
    }
    // Still runs (cut gaps bridged) long enough to be holds.
    let min_frames = (MIN_HOLD_S / dt).ceil() as usize;
    let mut holds: Vec<Hold> = Vec::new();
    let mut i = 0;
    while i < n {
        if still[i] {
            let a = i;
            let mut b = i;
            let mut j = i;
            while j < n && (still[j] || cut[j]) {
                if still[j] {
                    b = j;
                }
                j += 1;
            }
            let frames = (a..=b).filter(|&f| still[f]).count();
            if frames >= min_frames {
                holds.push(Hold {
                    start: a,
                    end: b,
                    group: 0,
                });
            }
            i = j.max(i + 1);
        } else {
            i += 1;
        }
    }
    // Framing groups.
    let mut groups = 0usize;
    for h in 0..holds.len() {
        let Some((c, s)) = track[holds[h].start] else {
            continue;
        };
        let mut best: Option<(f64, usize)> = None;
        for g in &holds[..h] {
            for f in [g.start, g.end] {
                if let Some((cg, sg)) = track[f]
                    && cg == c
                    && let Some(d) = same_framing(&sg, &s)
                    && best.is_none_or(|(bd, _)| d < bd)
                {
                    best = Some((d, g.group));
                }
            }
        }
        holds[h].group = match best {
            Some((_, g)) => g,
            None => {
                groups += 1;
                groups - 1
            }
        };
    }
    // Labels.
    let mut labels = vec![Label::Reframe; n];
    for h in &holds {
        for f in h.start..=h.end {
            labels[f] = if cut[f] { Label::Cut } else { Label::Hold };
        }
    }
    let mut transitions = Vec::new();
    let mut starts: Vec<(usize, usize, Option<usize>, Option<usize>)> = Vec::new();
    let mut prev_end: Option<(usize, usize)> = None;
    for (hi, h) in holds.iter().enumerate() {
        let a = prev_end.map_or(0, |(e, _)| e + 1);
        if h.start > a {
            starts.push((a, h.start - 1, prev_end.map(|(_, k)| k), Some(hi)));
        }
        prev_end = Some((h.end, hi));
    }
    let tail = prev_end.map_or(0, |(e, _)| e + 1);
    if tail < n {
        starts.push((tail, n - 1, prev_end.map(|(_, k)| k), None));
    }
    for (a, b, from, to) in starts {
        let peak = (a..=b).filter_map(|f| sp[f]).fold(0.0f64, f64::max);
        let whip = peak > V_WHIP || (a..=b).any(|f| whip_gap[f]);
        let lab = if whip {
            Label::Whip
        } else if let (Some(f), Some(t)) = (from, to)
            && holds[f].group == holds[t].group
        {
            Label::Return
        } else {
            Label::Reframe
        };
        for f in a..=b {
            labels[f] = if cut[f] { Label::Cut } else { lab };
        }
        transitions.push(Transition {
            start: a,
            end: b,
            label: lab,
            from_hold: from,
            to_hold: to,
            peak_speed: peak,
        });
    }
    Segmentation {
        labels,
        speeds: sp,
        holds,
        transitions,
        cuts,
        groups,
    }
}

/// The frames that score the labels (D-076): not within 3 frames of a
/// truth label boundary and with a truth speed not within a factor 1.5 of
/// a threshold.
pub fn unambiguous(truth: &Segmentation) -> Vec<bool> {
    let n = truth.labels.len();
    (0..n)
        .map(|i| {
            let lo = i.saturating_sub(3);
            let hi = (i + 3).min(n.saturating_sub(1));
            let steady = (lo..=hi).all(|j| truth.labels[j] == truth.labels[i]);
            let near = truth.speeds[i].is_some_and(|s| {
                [V_HOLD, V_WHIP]
                    .iter()
                    .any(|v| s >= v / 1.5 && s <= v * 1.5)
            });
            steady && !near
        })
        .collect()
}
