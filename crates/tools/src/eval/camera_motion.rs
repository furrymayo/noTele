//! `notele-tools eval camera-motion` (card MB-06a; docs/ACCEPTANCE.md
//! §11.4 "Camera-motion report"; docs/DECISIONS.md D-076): measures any
//! clip's per-frame motion against reference frames picked from the clip,
//! with no calibration, segments it, and reports where it falls on the
//! `SYN-BSB-OPCAM` ranges of the motion model file. On a `synth motion`
//! clip or sweep it also checks the measurement against the ground truth.
//!
//! Camera motion only (D-072 guard-rails): nothing about the ball, a batter
//! or any player is derived from the image.
//!
//! **Label.** A `synth motion` clip or manifest is labelled `synthetic`
//! (from its `clip.json`/`MANIFEST.json`; `--label real` is refused). Any
//! other input (a camera file) needs `--label synthetic|real` (a usage
//! error, exit 2, without it): a camera file is never assumed real.
//!
//! **Scale.** Ft at the plate need a scale: `--frame-width-ft` gives
//! reference 0's frame width at the plate (an operator measure); a synth
//! clip's comes from its truth (`scale_source: "synthetic truth
//! (clip.json)"`). Without one, ft quantities are `null` with the reason
//! and their range verdict is `unmeasured`.
//!
//! **Units.** Pixel quantities are 1080p-equivalent pixels: measured raster
//! pixels times 1920 / width.
//!
//! **Exit codes** (as `main.rs`): 0 = report written and every recovery
//! check passed (or no truth); 1 = a recovery check failed; 2 = usage,
//! input or tool error. The range check never changes the exit code.

pub mod analyse;
pub mod decode;
pub mod quantities;
pub mod recovery;
pub mod register;
pub mod segment;
pub mod truth;

#[cfg(test)]
mod tests;

use crate::synth::motion::clip::sim_json;
use crate::synth::motion::model::OpcamModel;
use crate::synth::motion::similarity::Similarity;
use analyse::Measured;
use quantities::{HoldFit, HoldSeries, ResidualField, ShimmerFit};
use segment::Label;
use serde_json::{Value, json};
use std::io::Write;
use std::path::{Path, PathBuf};
use truth::ClipTruth;

pub const USAGE: &str = "\
eval camera-motion <synth clip dir | synth motion MANIFEST dir | video file>
                   [--label synthetic|real] [--model-file <file.toml>] [--frame-width-ft <ft>]
                   [--threads <n>] [--out <dir>]";
/// The report's schema tag.
pub const SCHEMA: &str = "notele-camera-motion/1";
pub const REPORT_JSON: &str = "camera-motion.json";
pub const REPORT_TXT: &str = "camera-motion.txt";
/// The shake frequency is judged from this amplitude (px RMS).
pub const SHAKE_FREQ_FROM_PX: f64 = 0.3;
/// Shimmer length and frequency are judged from this displacement.
pub const SHIMMER_SHAPE_FROM_PX: f64 = 0.2;
/// A patch enters the shimmer fit only if its matching sigma is at most
/// this in its weakest direction (1080p px, from the reference's texture
/// and noise).
pub const SHIMMER_PATCH_SIGMA_PX: f64 = 0.35;
/// At most this many patches per framing enter the shimmer fit.
pub const SHIMMER_MAX_PATCHES: usize = 160;

#[derive(Clone, Debug, PartialEq)]
pub struct Args {
    pub input: PathBuf,
    pub label: Option<String>,
    pub model_file: Option<PathBuf>,
    pub frame_width_ft: Option<f64>,
    pub threads: usize,
    pub out: Option<PathBuf>,
}

pub fn parse(args: &[String]) -> Result<Args, String> {
    let mut a = Args {
        input: PathBuf::new(),
        label: None,
        model_file: None,
        frame_width_ft: None,
        threads: 0,
        out: None,
    };
    let mut input = None;
    let mut it = args.iter();
    while let Some(flag) = it.next() {
        let mut value = || {
            it.next()
                .ok_or_else(|| format!("eval camera-motion: {flag} needs a value\n{USAGE}"))
        };
        match flag.as_str() {
            "--label" => {
                let v = value()?;
                if v != "synthetic" && v != "real" {
                    return Err(format!(
                        "eval camera-motion: --label must be synthetic or real, not '{v}'"
                    ));
                }
                a.label = Some(v.clone());
            }
            "--model-file" => a.model_file = Some(PathBuf::from(value()?)),
            "--frame-width-ft" => {
                let v = value()?;
                a.frame_width_ft = Some(
                    v.parse::<f64>()
                        .ok()
                        .filter(|x| x.is_finite() && *x > 0.0)
                        .ok_or_else(|| {
                            format!("eval camera-motion: --frame-width-ft '{v}' must be > 0")
                        })?,
                );
            }
            "--threads" => {
                let v = value()?;
                a.threads = v.parse::<usize>().ok().filter(|n| *n > 0).ok_or_else(|| {
                    format!("eval camera-motion: --threads '{v}' must be a whole number >= 1")
                })?;
            }
            "--out" => a.out = Some(PathBuf::from(value()?)),
            other if other.starts_with("--") => {
                return Err(format!(
                    "eval camera-motion: unexpected argument '{other}'\n{USAGE}"
                ));
            }
            other => {
                if input.is_some() {
                    return Err(format!("eval camera-motion: one input only\n{USAGE}"));
                }
                input = Some(PathBuf::from(other));
            }
        }
    }
    a.input = input.ok_or_else(|| format!("eval camera-motion: name the input\n{USAGE}"))?;
    if a.threads == 0 {
        a.threads = std::thread::available_parallelism().map_or(1, |n| n.get());
    }
    Ok(a)
}

/// What the input is.
#[derive(Clone, Debug, PartialEq)]
pub enum Input {
    Manifest(PathBuf),
    Clip(PathBuf),
    Video(PathBuf),
}

/// Classifies the input and decides its label (the label rule, D-076).
pub fn classify(a: &Args) -> Result<(Input, String), String> {
    let p = &a.input;
    let synthetic_only = |what: &str| -> Result<String, String> {
        match a.label.as_deref() {
            Some("real") => Err(format!(
                "eval camera-motion: {what} is the generator's output and is synthetic; --label real is refused"
            )),
            _ => Ok("synthetic".into()),
        }
    };
    if p.is_dir() {
        if crate::synth::motion::is_motion_manifest(p) {
            return Ok((
                Input::Manifest(p.clone()),
                synthetic_only("a synth motion manifest")?,
            ));
        }
        if ClipTruth::is_clip(p) {
            return Ok((
                Input::Clip(p.clone()),
                synthetic_only("a synth motion clip")?,
            ));
        }
        return Err(format!(
            "eval camera-motion: {}: a directory must hold a synth motion clip (clip.json) or MANIFEST.json",
            p.display()
        ));
    }
    if p.file_name().is_some_and(|n| n == "MANIFEST.json")
        && crate::synth::motion::is_motion_manifest(p)
    {
        let dir = p.parent().map_or_else(PathBuf::new, Path::to_path_buf);
        return Ok((
            Input::Manifest(dir),
            synthetic_only("a synth motion manifest")?,
        ));
    }
    if !p.is_file() {
        return Err(format!(
            "eval camera-motion: {}: no such file or directory",
            p.display()
        ));
    }
    let label = a.label.clone().ok_or_else(|| {
        format!(
            "eval camera-motion: {}: a camera file needs --label synthetic|real (it is never assumed real)",
            p.display()
        )
    })?;
    if a.out.is_none() {
        return Err("eval camera-motion: a video file input needs --out <dir>".into());
    }
    Ok((Input::Video(p.clone()), label))
}

pub fn main(args: &[String]) -> Result<bool, String> {
    let a = parse(args)?;
    let (input, label) = classify(&a)?;
    let model = match &a.model_file {
        Some(p) => OpcamModel::load(p)?,
        None => OpcamModel::default_model()?,
    };
    let mut log = std::io::stderr();
    match input {
        Input::Video(path) => {
            let out = a.out.clone().unwrap_or_default();
            let scale = a.frame_width_ft.map(|w| Scale {
                ft_per_px0: w / 1920.0,
                source: "operator measure (--frame-width-ft)".into(),
            });
            let r = run_clip(&path, None, &label, &model, scale, a.threads, &mut log)?;
            write_reports(&out, &r)?;
            Ok(r.recovery_ok())
        }
        Input::Clip(dir) => {
            let r = run_synth_clip(&dir, &label, &model, a.threads, &mut log)?;
            let out = a.out.clone().unwrap_or_else(|| dir.clone());
            write_reports(&out, &r)?;
            Ok(r.recovery_ok())
        }
        Input::Manifest(dir) => {
            let text = std::fs::read_to_string(dir.join("MANIFEST.json"))
                .map_err(|e| format!("{}: {e}", dir.display()))?;
            let man: Value =
                serde_json::from_str(&text).map_err(|e| format!("MANIFEST.json: {e}"))?;
            let clips = man["clips"].as_array().cloned().unwrap_or_default();
            let mut rows = Vec::new();
            let mut ok = true;
            for c in &clips {
                let p = c["path"].as_str().unwrap_or("");
                let cdir = dir.join(p);
                let r = run_synth_clip(&cdir, &label, &model, a.threads, &mut log)?;
                write_reports(&cdir, &r)?;
                ok &= r.recovery_ok();
                rows.push(json!({
                    "path": p,
                    "axis": c["axis"],
                    "level": c["level"],
                    "recovery_ok": r.recovery_ok(),
                    "inside_every_range": r.json["range_check"]["inside_every_range"],
                    "ranges_left": r.json["range_check"]["ranges_left"],
                    "ranges_at_edge": r.json["range_check"]["ranges_at_edge"],
                    "ranges_unmeasured": r.json["range_check"]["ranges_unmeasured"],
                    "recovery": r.json["recovery"]["rows"],
                    "failed": r.json["recovery"]["failed"],
                }));
            }
            let out = a.out.clone().unwrap_or_else(|| dir.clone());
            let root = json!({
                "schema": SCHEMA,
                "label": label,
                "input": dir.display().to_string(),
                "kind": man["kind"],
                "clips": rows,
                "recovery_ok": ok,
                "note": "each clip's full report is camera-motion.json in its own directory",
            });
            std::fs::create_dir_all(&out).map_err(|e| format!("{}: {e}", out.display()))?;
            write_json(&out.join(REPORT_JSON), &root)?;
            let txt = manifest_summary(&root);
            std::fs::write(out.join(REPORT_TXT), &txt)
                .map_err(|e| format!("{}: {e}", out.display()))?;
            let _ = write!(log, "{txt}");
            Ok(ok)
        }
    }
}

/// The plate scale of reference 0.
#[derive(Clone, Debug, PartialEq)]
pub struct Scale {
    /// Plate-plane ft per 1080p-equivalent px at reference 0.
    pub ft_per_px0: f64,
    pub source: String,
}

/// One clip's finished report.
pub struct ClipReport {
    pub json: Value,
    pub txt: String,
}

impl ClipReport {
    pub fn recovery_ok(&self) -> bool {
        self.json["recovery"]["ok"].as_bool().unwrap_or(true)
    }
}

fn write_json(path: &Path, v: &Value) -> Result<(), String> {
    let text = serde_json::to_string_pretty(v).map_err(|e| format!("{}: {e}", path.display()))?;
    std::fs::write(path, text + "\n").map_err(|e| format!("{}: {e}", path.display()))
}

pub fn write_reports(out: &Path, r: &ClipReport) -> Result<(), String> {
    std::fs::create_dir_all(out).map_err(|e| format!("{}: {e}", out.display()))?;
    write_json(&out.join(REPORT_JSON), &r.json)?;
    std::fs::write(out.join(REPORT_TXT), &r.txt).map_err(|e| format!("{}: {e}", out.display()))
}

fn run_synth_clip(
    dir: &Path,
    label: &str,
    model: &OpcamModel,
    threads: usize,
    log: &mut dyn Write,
) -> Result<ClipReport, String> {
    let t = ClipTruth::load(dir)?;
    run_clip(
        &dir.join("clip.mov"),
        Some(&t),
        label,
        model,
        None,
        threads,
        log,
    )
}

/// Measures one clip and builds its report.
pub fn run_clip(
    video: &Path,
    truth: Option<&ClipTruth>,
    label: &str,
    model: &OpcamModel,
    scale: Option<Scale>,
    threads: usize,
    log: &mut dyn Write,
) -> Result<ClipReport, String> {
    let m = analyse::analyse(video, threads, log)?;
    let scale = match (truth, scale) {
        (_, Some(s)) => Some(s),
        (Some(t), None) => m.framings.first().and_then(|f| {
            t.frames.get(f.frame as usize).map(|ft| Scale {
                ft_per_px0: ft.ft_per_px,
                source: "synthetic truth (clip.json)".into(),
            })
        }),
        (None, None) => None,
    };
    let q = measure_quantities(&m);
    // A ballpark clip's truth carries compressed game time since the
    // references (card MB-03a): the lighting series and the time axis use
    // it; every other clip uses the clip time.
    let game_time: Option<Vec<f64>> =
        truth.and_then(|t| t.frames.iter().map(|f| f.since_refs_s).collect());
    let span_s = game_time
        .as_ref()
        .map_or(m.frames.len() as f64 * m.dt, |g| {
            g.iter().copied().fold(0.0, f64::max)
        });
    let range = recovery::range_check(model, &q, scale.as_ref(), span_s);
    let rec = truth.map(|t| recovery::recover(t, &m, &q, scale.as_ref(), threads));
    let mut json = report_json(
        video,
        label,
        model,
        &m,
        &q,
        &range,
        rec.as_ref(),
        scale.as_ref(),
    );
    if let Some(g) = &game_time {
        json["lighting_drift"] = lighting_json_game(&q, m.dt, g);
    }
    let txt = clip_summary(&json);
    let _ = write!(log, "{txt}");
    Ok(ClipReport { json, txt })
}

// ---------------------------------------------------------------------------
// Quantities from the measurement

/// One framing group's measured pose and the hold it comes from.
#[derive(Clone, Debug, PartialEq)]
pub struct FramingStart {
    pub group: usize,
    pub hold: usize,
    pub component: usize,
    /// Shake-free start pose of the group's first hold (base -> frame).
    pub pose: Similarity,
    /// Entered by a return or reframe (or the clip's first hold), not a whip.
    pub pitch: bool,
}

/// One return between holds.
#[derive(Clone, Debug, PartialEq)]
pub struct ReturnOffset {
    pub transition: usize,
    pub from_hold: usize,
    pub to_hold: usize,
    /// The hold it leaves's last sample and the hold it lands at's first,
    /// s: the two poses the offset is taken between.
    pub t_leave: f64,
    pub t_land: f64,
    pub dx_fw: f64,
    pub dy_fw: f64,
    pub zoom: f64,
}

/// Everything computed from the measurement.
pub struct Quantities {
    /// Per final hold (None without enough registered frames).
    pub hold_fits: Vec<Option<HoldFit>>,
    pub hold_t: Vec<(f64, f64)>,
    pub shake_hz: Option<f64>,
    pub shake_rms: Option<f64>,
    pub shake_spectrum: (Vec<f64>, Vec<f64>),
    pub framings: Vec<FramingStart>,
    /// The hold that starts each batter ([`batter_holds`]), in clip order;
    /// `group` is the hold's framing group.
    pub batter_framings: Vec<FramingStart>,
    pub returns: Vec<ReturnOffset>,
    pub shimmer: Option<ShimmerFit>,
    pub shimmer_hz: Option<f64>,
    pub shimmer_spectrum: (Vec<f64>, Vec<f64>),
    /// The residual fields the shimmer was fitted on (per hold: its patch
    /// set, frames and which patches matched), for the recovery's truth.
    pub shimmer_fields: Vec<ResidualField>,
    /// Per hold frame: (t, framing group, share of low-NCC patches).
    pub lighting: Vec<(f64, usize, f64)>,
}

/// The spread estimator of the returns: `(pan/tilt sigma, zoom sigma)` in %
/// (`sqrt(mean((dx^2 + dy^2) / 2))` and `sqrt(mean(e^2))`).
pub fn spread(offsets: &[(f64, f64, f64)]) -> Option<(f64, f64)> {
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

/// The holds that start a batter, from the image alone: the clip's first
/// hold, then every hold a reframe leads to from the hold before, unless
/// that reframe goes out and comes back (its farthest registered frame from
/// the hold it leaves is further than the hold it lands at by more than
/// [`segment::FRAMING_OFFSET_FW`] of the frame width, in
/// [`segment::motion_size`]). Such a reframe is a return that landed
/// outside the framing it left (a sloppy return, not a batter change): the
/// excursion goes 0.3 frame widths aside and back, a reframe between
/// batters moves straight. Whips and the holds they reach are skipped.
pub fn batter_holds(seg: &segment::Segmentation, track: &segment::Track) -> Vec<usize> {
    let mut out = Vec::new();
    if seg.holds.is_empty() {
        return out;
    }
    out.push(0);
    for t in &seg.transitions {
        if t.label != Label::Reframe {
            continue;
        }
        let (Some(a), Some(b)) = (t.from_hold, t.to_hold) else {
            continue;
        };
        let (Some((ca, end)), Some((cb, land))) =
            (track[seg.holds[a].end], track[seg.holds[b].start])
        else {
            continue;
        };
        let size = |p: &Similarity| segment::relative(&end, p).map(|r| segment::motion_size(&r));
        let Some(landed) = (ca == cb).then(|| size(&land)).flatten() else {
            continue;
        };
        let farthest = (t.start..=t.end)
            .filter_map(|f| track[f].filter(|(c, _)| *c == ca))
            .filter_map(|(_, p)| size(&p))
            .fold(0.0, f64::max);
        if farthest <= landed + segment::FRAMING_OFFSET_FW * 1920.0 {
            out.push(b);
        }
    }
    out
}

fn hold_series(m: &Measured, h: &segment::Hold) -> Option<(HoldSeries, Similarity, usize)> {
    let comp = m.track[h.start]?.0;
    let mut t = Vec::new();
    let mut poses = Vec::new();
    for f in h.start..=h.end {
        if let Some((c, s)) = m.track[f]
            && c == comp
            && m.seg.labels[f] == Label::Hold
        {
            t.push(f as f64 * m.dt);
            poses.push(s);
        }
    }
    let first = *poses.first()?;
    Some((HoldSeries::from_poses(&t, &poses)?, first, comp))
}

pub fn measure_quantities(m: &Measured) -> Quantities {
    let holds = &m.seg.holds;
    let series: Vec<Option<(HoldSeries, Similarity, usize)>> =
        holds.iter().map(|h| hold_series(m, h)).collect();
    let max_hz = (0.45 / m.dt).min(30.0);
    let freqs = quantities::freq_grid(0.5, max_hz, 0.05);
    // Corrections and shake: every hold's move and one shake over the clip,
    // fitted jointly (quantities::fit_holds).
    let plain: Vec<Option<HoldSeries>> = series
        .iter()
        .map(|s| s.as_ref().map(|(s, _, _)| s.clone()))
        .collect();
    let clip_fit = quantities::fit_holds(&plain, &freqs);
    let fits = clip_fit.fits;
    let power = clip_fit.power;
    let hz = clip_fit.band.map(|b| b.2);
    let (mut sq, mut cnt) = (0.0, 0usize);
    for f in fits.iter().flatten() {
        for (x, y) in &f.shake {
            sq += x * x + y * y;
            cnt += 1;
        }
    }
    let shake_rms = (cnt > 0).then(|| (sq / cnt as f64).sqrt());
    let hold_t: Vec<(f64, f64)> = holds
        .iter()
        .map(|h| (h.start as f64 * m.dt, h.end as f64 * m.dt))
        .collect();
    // A hold's shake-free start pose.
    let start = |hi: usize| -> Option<FramingStart> {
        let (Some((s, first, comp)), Some(fit)) = (&series[hi], &fits[hi]) else {
            return None;
        };
        let (x, y, ls) = fit.at(s.t[0]);
        let entered = m
            .seg
            .transitions
            .iter()
            .find(|t| t.to_hold == Some(hi))
            .map(|t| t.label);
        Some(FramingStart {
            group: holds[hi].group,
            hold: hi,
            component: *comp,
            pose: quantities::pose_from_fit(first, x, y, ls),
            pitch: !matches!(entered, Some(Label::Whip)),
        })
    };
    // Framings: first hold of each group.
    let framings: Vec<FramingStart> = (0..m.seg.groups)
        .filter_map(|g| holds.iter().position(|h| h.group == g))
        .filter_map(start)
        .collect();
    let batter_framings: Vec<FramingStart> = batter_holds(&m.seg, &m.track)
        .into_iter()
        .filter_map(start)
        .collect();
    // Returns.
    let mut returns = Vec::new();
    for (ti, t) in m.seg.transitions.iter().enumerate() {
        if t.label != Label::Return {
            continue;
        }
        let (Some(a), Some(b)) = (t.from_hold, t.to_hold) else {
            continue;
        };
        let (Some((sa, fa, ca)), Some(fita), Some((sb, fb, cb)), Some(fitb)) =
            (&series[a], &fits[a], &series[b], &fits[b])
        else {
            continue;
        };
        if ca != cb {
            continue;
        }
        let ta = sa.t[sa.t.len() - 1];
        let (xa, ya, la) = fita.at(ta);
        let end = quantities::pose_from_fit(fa, xa, ya, la);
        let tb = sb.t[0];
        let (xb, yb, lb) = fitb.at(tb);
        let start = quantities::pose_from_fit(fb, xb, yb, lb);
        let Some(r) = segment::relative(&end, &start) else {
            continue;
        };
        let Some((x, y)) = r.aim_offset() else {
            continue;
        };
        returns.push(ReturnOffset {
            transition: ti,
            from_hold: a,
            to_hold: b,
            t_leave: ta,
            t_land: tb,
            dx_fw: x / 1920.0,
            dy_fw: y / 1920.0,
            zoom: 1.0 / r.scale() - 1.0,
        });
    }
    // Shimmer: per framing group, residuals of its hold frames.
    let (shimmer, shimmer_hz, shimmer_spectrum, shimmer_fields) = shimmer_measure(m);
    // Lighting drift: hold frames registered to their group's reference.
    let mut lighting = Vec::new();
    for (i, f) in m.frames.iter().enumerate() {
        if m.seg.labels[i] != Label::Hold {
            continue;
        }
        if let Some(g) = f.group
            && f.attempted > 0
        {
            lighting.push((
                i as f64 * m.dt,
                g,
                1.0 - (f.good_ncc.min(f.attempted)) as f64 / f.attempted as f64,
            ));
        }
    }
    Quantities {
        hold_fits: fits,
        hold_t,
        shake_hz: hz,
        shake_rms,
        shake_spectrum: (freqs, power),
        framings,
        batter_framings,
        returns,
        shimmer,
        shimmer_hz,
        shimmer_spectrum,
        shimmer_fields,
        lighting,
    }
}

/// The shimmer from the patch residuals (see `quantities::shimmer_fit`):
/// per hold, its frames registered to one reference; a patch set matched in
/// at least 90 % of them and textured in both directions (at most
/// [`SHIMMER_MAX_PATCHES`], evenly taken); each frame refitted with an
/// unweighted similarity over the set; each patch's temporal mean over the
/// hold removed (that removes the reference frame's own shimmer and the
/// hold's fixed projective misfit against its reference, both constant per
/// patch), with the retained variance at the measured frequency applied to
/// the model.
/// The shimmer fit, its frequency and its spectrum (frequencies, power).
type ShimmerResult = (
    Option<ShimmerFit>,
    Option<f64>,
    (Vec<f64>, Vec<f64>),
    Vec<ResidualField>,
);

fn shimmer_measure(m: &Measured) -> ShimmerResult {
    let k = 1920.0 / m.info.width as f64;
    let mut prepared = Vec::new();
    for h in &m.seg.holds {
        // The hold's frames registered to the reference its first frame used.
        let Some(g) = (h.start..=h.end).find_map(|i| m.frames[i].group) else {
            continue;
        };
        let fr = &m.framings[g];
        let frames: Vec<usize> = (h.start..=h.end)
            .filter(|&i| m.frames[i].group == Some(g) && m.seg.labels[i] == Label::Hold)
            .collect();
        if frames.len() < 8 {
            continue;
        }
        let np = fr.reference.patches.len();
        let mut seen = vec![0usize; np];
        for &i in &frames {
            for o in m.frames[i].patches.iter().filter(|o| o.inlier) {
                if let Some(s) = seen.get_mut(o.patch as usize) {
                    *s += 1;
                }
            }
        }
        let need = (0.9 * frames.len() as f64).ceil() as usize;
        // Only patches textured in both directions: matching noise along a
        // weak direction would read as shimmer.
        let pyr = &fr.reference.pyr;
        let side = (2 * register::patch_half(m.info.width) + 1) as f64;
        let nv = side * side * pyr.grad_var;
        // Residual variance per pixel of two smoothed noisy images
        // (2 sigma^2 sum K^2 = 2 sigma^2 / corr), times the correlation
        // divisor, as `register::refine` forms the information.
        let var = 2.0 * pyr.noise * pyr.noise;
        let min_info = 1.0 / (SHIMMER_PATCH_SIGMA_PX * SHIMMER_PATCH_SIGMA_PX);
        let mut set: Vec<usize> = (0..np)
            .filter(|&p| seen[p] >= need)
            .filter(|&p| {
                let q = fr.reference.patches[p];
                (q.weakest - nv).max(0.0) / var / (k * k) >= min_info
            })
            .collect();
        if set.len() > SHIMMER_MAX_PATCHES {
            let step = set.len() as f64 / SHIMMER_MAX_PATCHES as f64;
            set = (0..SHIMMER_MAX_PATCHES)
                .map(|i| set[(i as f64 * step) as usize])
                .collect();
        }
        if set.len() < 8 {
            continue;
        }
        let centres: Vec<(f64, f64)> = set
            .iter()
            .map(|&p| {
                let q = fr.reference.patches[p];
                (q.x as f64 * k, q.y as f64 * k)
            })
            .collect();
        let mut index = vec![usize::MAX; np];
        for (j, &p) in set.iter().enumerate() {
            index[p] = j;
        }
        let mut res: Vec<Vec<Option<(f64, f64)>>> = Vec::new();
        let mut times = Vec::new();
        for &i in &frames {
            let f = &m.frames[i];
            let mut raw: Vec<Option<(f64, f64)>> = vec![None; set.len()];
            for o in f.patches.iter().filter(|o| o.inlier) {
                let j = index.get(o.patch as usize).copied().unwrap_or(usize::MAX);
                if j != usize::MAX {
                    raw[j] = Some((f64::from(o.ex), f64::from(o.ey)));
                }
            }
            // Positions back from residuals (residual + weighted fit), then
            // an unweighted refit over the present patches.
            let (mut src, mut dst, mut ids) = (Vec::new(), Vec::new(), Vec::new());
            for (j, v) in raw.iter().enumerate() {
                if let Some(e) = v {
                    src.push(centres[j]);
                    dst.push((centres[j].0 + e.0, centres[j].1 + e.1));
                    ids.push(j);
                }
            }
            let Some(s) = Similarity::fit_plain(&src, &dst) else {
                continue;
            };
            let mut row = vec![None; set.len()];
            for ((j, p), q) in ids.iter().zip(&src).zip(&dst) {
                let (x, y) = s.apply(p.0, p.1);
                row[*j] = Some((q.0 - x, q.1 - y));
            }
            res.push(row);
            times.push(i as f64 * m.dt);
        }
        // Temporal mean per patch over the hold.
        for j in 0..set.len() {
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
        let fidx: Vec<usize> = times.iter().map(|t| (t / m.dt).round() as usize).collect();
        prepared.push((centres, res, times, fidx));
    }
    // Frequency: least-squares periodogram of every patch series per hold.
    let freqs = quantities::freq_grid(0.25, 10.0_f64.min(0.45 / m.dt), 0.05);
    let mut series = Vec::new();
    for (_, res, times, _) in &prepared {
        // Split into holds by gaps in time.
        let mut start = 0;
        for i in 1..=times.len() {
            if i == times.len() || times[i] - times[i - 1] > 1.5 * m.dt {
                for j in 0..res.first().map_or(0, Vec::len) {
                    let (mut t, mut vx, mut vy) = (Vec::new(), Vec::new(), Vec::new());
                    for (row, tf) in res[start..i].iter().zip(&times[start..i]) {
                        if let Some(v) = row[j] {
                            t.push(*tf);
                            vx.push(v.0);
                            vy.push(v.1);
                        }
                    }
                    series.push((t.clone(), vx));
                    series.push((t, vy));
                }
                start = i;
            }
        }
    }
    let power = quantities::periodogram(&series, &freqs);
    let hz = quantities::peak_frequency(&freqs, &power, 0.25);
    let fields: Vec<ResidualField> = prepared
        .into_iter()
        .map(|(centres, res, times, frames)| ResidualField {
            centres,
            res,
            frames,
            kappa: hz.map_or(1.0, |f| quantities::retained_variance(&times, f)),
            rho1: hz.map_or(1.0, |f| quantities::lag_correlation(f, m.dt)),
        })
        .collect();
    let patch_px = (2 * register::patch_half(m.info.width) + 1) as f64 * k;
    (
        quantities::shimmer_fit(&fields, patch_px),
        hz,
        (freqs, power),
        fields,
    )
}

// ---------------------------------------------------------------------------
// The report

fn round_json(v: f64) -> Value {
    if v.is_finite() { json!(v) } else { Value::Null }
}

#[allow(clippy::too_many_arguments)]
fn report_json(
    video: &Path,
    label: &str,
    model: &OpcamModel,
    m: &Measured,
    q: &Quantities,
    range: &Value,
    rec: Option<&Value>,
    scale: Option<&Scale>,
) -> Value {
    let k = 1920.0 / m.info.width as f64;
    let rows: Vec<Value> = m
        .frames
        .iter()
        .enumerate()
        .map(|(i, f)| {
            let pose0 = m.track[i];
            json!({
                "frame": i,
                "t_s": i as f64 * m.dt,
                "registered": f.sim.is_some(),
                "reason": f.reason,
                "reference": f.group.map(|g| m.framings[g].frame),
                "framing": f.group,
                "vs_reference": f.sim.map(|s| sim_json(&s)),
                "component": pose0.map(|p| p.0),
                "vs_reference0": pose0.map(|p| sim_json(&p.1)),
                "residual_px": round_json(f.residual_px),
                "inliers": f.inliers,
                "quadrants": f.quadrants,
                "rms4_px": round_json(f.rms4_px),
                "rms8_px": f.rms8_px.map_or(Value::Null, round_json),
                "fit8_improvement": match (f.rms4_px, f.rms8_px) {
                    (a, Some(b)) if b > 0.0 && a.is_finite() => json!(a / b),
                    _ => Value::Null,
                },
                "median_ncc": f.median_ncc,
                "speed_px_s": m.seg.speeds[i],
                "label": m.seg.labels[i].as_str(),
            })
        })
        .collect();
    let segments: Vec<Value> = {
        let mut v = Vec::new();
        for (hi, h) in m.seg.holds.iter().enumerate() {
            let fit = q.hold_fits.get(hi).and_then(|f| f.as_ref());
            v.push(json!({
                "kind": "hold",
                "start": h.start,
                "end": h.end,
                "t0_s": h.start as f64 * m.dt,
                "t1_s": h.end as f64 * m.dt,
                "duration_s": (h.end - h.start) as f64 * m.dt,
                "framing": h.group,
                "drift_px": fit.map(|f| f.drift_px),
                "drift_vector_px": fit.map(|f| [f.d.0, f.d.1]),
                "move_t0_s": fit.map(|f| f.t0),
                "move_s": fit.map(|f| f.move_s),
                "peak_rate_px_s": fit.map(|f| f.peak_px_s),
                "zoom_creep_pct": fit.map(|f| 100.0 * f.creep),
                "shake_rms_px": fit.map(HoldFit::shake_rms),
            }));
        }
        for t in &m.seg.transitions {
            v.push(json!({
                "kind": t.label.as_str(),
                "start": t.start,
                "end": t.end,
                "t0_s": t.start as f64 * m.dt,
                "t1_s": t.end as f64 * m.dt,
                "from_hold": t.from_hold,
                "to_hold": t.to_hold,
                "peak_speed_px_s": t.peak_speed,
            }));
        }
        for &(a, b) in &m.seg.cuts {
            v.push(json!({ "kind": "cut", "start": a, "end": b }));
        }
        v.sort_by_key(|s| s["start"].as_u64().unwrap_or(0));
        v
    };
    // Per segment type: spreads of the per-frame motion between frames.
    let mut per_type = serde_json::Map::new();
    for lab in Label::all() {
        let speeds: Vec<f64> = (0..m.frames.len())
            .filter(|&i| m.seg.labels[i] == lab)
            .filter_map(|i| m.seg.speeds[i])
            .collect();
        let frames = (0..m.frames.len())
            .filter(|&i| m.seg.labels[i] == lab)
            .count();
        let (mean, max) = if speeds.is_empty() {
            (Value::Null, Value::Null)
        } else {
            (
                json!(speeds.iter().sum::<f64>() / speeds.len() as f64),
                json!(speeds.iter().copied().fold(0.0, f64::max)),
            )
        };
        let residuals: Vec<f64> = (0..m.frames.len())
            .filter(|&i| m.seg.labels[i] == lab)
            .map(|i| m.frames[i].residual_px)
            .filter(|r| r.is_finite())
            .collect();
        per_type.insert(
            lab.as_str().into(),
            json!({
                "frames": frames,
                "speed_mean_px_s": mean,
                "speed_max_px_s": max,
                "residual_rms_px": if residuals.is_empty() { Value::Null } else {
                    json!((residuals.iter().map(|r| r * r).sum::<f64>() / residuals.len() as f64).sqrt())
                },
            }),
        );
    }
    let ft0 = scale.map(|s| s.ft_per_px0);
    let framings: Vec<Value> = q
        .framings
        .iter()
        .map(|f| {
            let rel_scale = f.pose.scale();
            let width_ft = ft0.map(|s| 1920.0 * s / rel_scale);
            json!({
                "framing": f.group,
                "reference_frame": m.framings.get(f.group).map(|x| x.frame),
                "first_hold": f.hold,
                "component": f.component,
                "pitch_framing": f.pitch,
                "pose_vs_reference0": sim_json(&f.pose),
                "scale_vs_reference0": rel_scale,
                "width_ft": width_ft,
            })
        })
        .collect();
    let lighting = lighting_json(q, m.dt);
    let shimmer = match &q.shimmer {
        Some(s) => json!({
            "displacement_px": s.displacement_px,
            "correlation_px": s.length(),
            "correlation_below_px": s.length().is_none().then_some(s.resolution_px),
            "correlation_reason": s.length().is_none().then_some(quantities::BELOW_RESOLUTION),
            "correlation_resolution_px": s.resolution_px,
            "frequency_hz": q.shimmer_hz,
            "patches": s.patches,
            "frames": s.frames,
            "covariance_bins_one_frame_apart": s.bins.iter().map(|b| json!({ "r_px": b.0, "pairs": b.1, "empirical_px2": b.2, "fitted_px2": b.3 })).collect::<Vec<_>>(),
            "method": "patch residuals (patches textured in both directions) after the per-frame fit, refitted with an unweighted similarity over a fixed patch set per hold, minus each patch's temporal mean over the hold (removes the reference's own shimmer and the hold's fixed projective misfit; the retained variance at the measured frequency is applied to the model); covariance between frames one apart (sum over axes; the matching noise is independent between frames, so no nugget) binned by separation and fitted with a patch-averaged Gaussian (box of the patch side) pushed through the same unweighted fit and times the shimmer's correlation one frame apart at the measured frequency; displacement = sqrt(2) sigma",
        }),
        None => Value::Null,
    };
    let spec = |f: &(Vec<f64>, Vec<f64>)| {
        // Binned to 0.25 Hz for the file.
        let mut out = Vec::new();
        let mut i = 0;
        while i < f.0.len() {
            let j = (i + 5).min(f.0.len());
            let p = f.1[i..j].iter().sum::<f64>() / (j - i) as f64;
            out.push(json!([f.0[i], p]));
            i = j;
        }
        out
    };
    json!({
        "schema": SCHEMA,
        "label": label,
        "input": video.display().to_string(),
        "video": {
            "width": m.info.width,
            "height": m.info.height,
            "rate": m.info.rate,
            "fps": m.info.fps,
            "codec": m.info.codec,
            "pix_fmt": m.info.pix_fmt,
            "frames": m.frames.len(),
        },
        "units": format!("pixel quantities are 1080p-equivalent px: measured raster px times 1920 / {} = {k}", m.info.width),
        "guard_rails": "camera motion only: nothing about the ball, a batter or any player is derived from the image (D-072)",
        "model": { "name": model.name, "source": model.source },
        "scale": match scale {
            Some(s) => json!({ "ft_per_px_reference0": s.ft_per_px0, "frame_width_ft_reference0": 1920.0 * s.ft_per_px0, "scale_source": s.source }),
            None => json!({ "ft_per_px_reference0": null, "scale_source": null, "reason": "no scale: pass --frame-width-ft (reference 0's frame width at the plate); ft quantities are null" }),
        },
        "thresholds": {
            "registration": {
                "min_inliers": register::MIN_INLIERS,
                "min_quadrants": register::MIN_QUADRANTS,
                "min_ncc": register::MIN_NCC,
                "inlier_sigmas": register::INLIER_SIGMAS,
                "max_residual_px": register::MAX_RESIDUAL_PX,
                "huber_k": register::HUBER_K,
                "floor_px": register::FLOOR_PX,
                "patch_side_px": (2 * register::patch_half(m.info.width) + 1) as f64 * k,
            },
            "segmentation": segment::thresholds_json(),
            "shake_frequency_judged_from_px": SHAKE_FREQ_FROM_PX,
            "shimmer_shape_judged_from_px": SHIMMER_SHAPE_FROM_PX,
        },
        "references": m.framings.iter().enumerate().map(|(g, f)| json!({
            "framing": g,
            "frame": f.reference.frame,
            "component": f.component,
            "pose_vs_reference0": sim_json(&f.pose),
            "patches": f.reference.patches.len(),
        })).collect::<Vec<_>>(),
        "coarse_pass": { "registered_frames": m.coarse_registered },
        "segments": segments,
        "per_segment_type": per_type,
        "framings": framings,
        "measured": measured_json(m, q, scale),
        "shake_spectrum": spec(&q.shake_spectrum),
        "shimmer": shimmer,
        "shimmer_spectrum": spec(&q.shimmer_spectrum),
        "lighting_drift": lighting,
        "range_check": range,
        "recovery": rec.cloned().unwrap_or_else(|| json!({ "ran": false, "ok": true, "reason": "no ground truth (not a synth motion clip)" })),
        "timing_s": m.timing_s,
        "frames": rows,
    })
}

/// Framing pairs between pitch framings of one component: `(a, b, pan px,
/// tilt px (up), ft per px of a)`.
pub fn framing_pairs(
    q: &Quantities,
    scale: Option<&Scale>,
) -> Vec<(usize, usize, f64, f64, Option<f64>)> {
    let mut out = Vec::new();
    let pf: Vec<&FramingStart> = q.framings.iter().filter(|f| f.pitch).collect();
    for i in 0..pf.len() {
        for j in i + 1..pf.len() {
            let (a, b) = (pf[i], pf[j]);
            if a.component != b.component {
                continue;
            }
            let Some(r) = segment::relative(&a.pose, &b.pose) else {
                continue;
            };
            let Some((x, y)) = r.aim_offset() else {
                continue;
            };
            let ft = scale.map(|s| s.ft_per_px0 / a.pose.scale());
            out.push((a.group, b.group, x, -y, ft));
        }
    }
    out
}

/// The reframes between consecutive batters' framings of one component,
/// hold start to hold start: `(hold a, hold b, pan px, tilt px (up), ft per
/// px of a, width ratio (>= 1))`.
pub fn batter_reframes(
    q: &Quantities,
    scale: Option<&Scale>,
) -> Vec<(usize, usize, f64, f64, Option<f64>, f64)> {
    q.batter_framings
        .windows(2)
        .filter(|w| w[0].component == w[1].component)
        .filter_map(|w| {
            let (a, b) = (&w[0], &w[1]);
            let (x, y) = segment::relative(&a.pose, &b.pose)?.aim_offset()?;
            let ft = scale.map(|s| s.ft_per_px0 / a.pose.scale());
            let r = b.pose.scale() / a.pose.scale();
            Some((a.hold, b.hold, x, -y, ft, r.max(1.0 / r)))
        })
        .collect()
}

fn measured_json(m: &Measured, q: &Quantities, scale: Option<&Scale>) -> Value {
    let pairs = framing_pairs(q, scale);
    let fits: Vec<&HoldFit> = q.hold_fits.iter().flatten().collect();
    let widths: Vec<Value> = q
        .framings
        .iter()
        .filter(|f| f.pitch)
        .map(|f| {
            json!({
                "framing": f.group,
                "width_px_reference0": 1920.0 / f.pose.scale(),
                "width_ft": scale.map(|s| 1920.0 * s.ft_per_px0 / f.pose.scale()),
            })
        })
        .collect();
    let offs: Vec<(f64, f64, f64)> = q
        .returns
        .iter()
        .map(|r| (r.dx_fw, r.dy_fw, r.zoom))
        .collect();
    let sp = spread(&offs);
    let durations: Vec<f64> = q.hold_t.iter().map(|(a, b)| b - a).collect();
    json!({
        "reframe_offsets": pairs.iter().map(|(a, b, x, y, ft)| json!({
            "framings": [a, b],
            "pan_px": x,
            "tilt_px": y,
            "pan_fw_pct": 100.0 * x / 1920.0,
            "tilt_fw_pct": 100.0 * y / 1920.0,
            "pan_ft": ft.map(|f| x * f),
            "tilt_ft": ft.map(|f| y * f),
            "ft_reason": if ft.is_none() { json!("no scale") } else { Value::Null },
        })).collect::<Vec<_>>(),
        "framing_widths": widths,
        "zoom_steps": pairs.iter().map(|(a, b, _, _, _)| {
            let sa = q.framings.iter().find(|f| f.group == *a).map_or(1.0, |f| f.pose.scale());
            let sb = q.framings.iter().find(|f| f.group == *b).map_or(1.0, |f| f.pose.scale());
            json!({ "framings": [a, b], "width_ratio": (sa / sb).max(sb / sa) })
        }).collect::<Vec<_>>(),
        "returns": q.returns.iter().map(|r| json!({
            "from_hold": r.from_hold,
            "to_hold": r.to_hold,
            "t_land_s": r.t_land,
            "pan_fw_pct": 100.0 * r.dx_fw,
            "tilt_fw_pct": 100.0 * r.dy_fw,
            "zoom_pct": 100.0 * r.zoom,
        })).collect::<Vec<_>>(),
        "return_spread": sp.map(|(pt, z)| json!({
            "pan_tilt_sigma_fw_pct": pt,
            "zoom_sigma_pct": z,
            "returns": q.returns.len(),
            "estimator": "sqrt(mean((dx^2 + dy^2) / 2)) and sqrt(mean(e^2)) over the returns, each from the hold before (fitted end) to the landing (next hold's fitted start)",
        })),
        "corrections": {
            "holds": fits.len(),
            "drift_px_mean": mean(fits.iter().map(|f| f.drift_px)),
            "drift_px_max": max(fits.iter().map(|f| f.drift_px)),
            "peak_rate_px_s_mean": mean(fits.iter().map(|f| f.peak_px_s)),
            "peak_rate_px_s_max": max(fits.iter().map(|f| f.peak_px_s)),
            "zoom_creep_pct_mean_abs": mean(fits.iter().map(|f| 100.0 * f.creep.abs())),
            "zoom_creep_pct_max_abs": max(fits.iter().map(|f| 100.0 * f.creep.abs())),
            "hold_durations_s": durations,
        },
        "shake": {
            "rms_px": q.shake_rms,
            "frequency_hz": q.shake_hz,
            "frequency_definition": "the power-weighted centroid of the fitted shake lines (sinusoids of one phase over the clip; D-076 l, o)",
        },
        "registered_frames": m.frames.iter().filter(|f| f.sim.is_some()).count(),
    })
}

fn mean(v: impl Iterator<Item = f64>) -> Option<f64> {
    let v: Vec<f64> = v.collect();
    (!v.is_empty()).then(|| v.iter().sum::<f64>() / v.len() as f64)
}

fn max(v: impl Iterator<Item = f64>) -> Option<f64> {
    v.fold(None, |m: Option<f64>, x| Some(m.map_or(x, |m| m.max(x))))
}

fn lighting_json(q: &Quantities, dt: f64) -> Value {
    if q.lighting.is_empty() {
        return json!({ "series": [], "slope_per_hour": null, "reason": "no hold frames" });
    }
    let t_end = q.lighting.iter().map(|l| l.0).fold(0.0, f64::max);
    let bin = (t_end / 20.0).max(1.0).max(dt);
    let mut bins: std::collections::BTreeMap<usize, (f64, usize)> = Default::default();
    for (t, _, s) in &q.lighting {
        let e = bins.entry((t / bin).floor() as usize).or_insert((0.0, 0));
        e.0 += s;
        e.1 += 1;
    }
    let xs: Vec<f64> = q.lighting.iter().map(|l| l.0 / 3600.0).collect();
    let ys: Vec<f64> = q.lighting.iter().map(|l| l.2).collect();
    json!({
        "definition": "for hold frames of each framing, the share of the reference's patches (inside the frame) whose NCC at their matched place against that framing's reference (its first hold's first stable frame) is below 0.5; a patch that does not match counts as below; matched places include each patch's own refinement, so shimmer and residual motion do not count as drift",
        "time_source": "clip",
        "bin_s": bin,
        "series": bins.iter().map(|(b, (s, n))| json!({ "t_s": (*b as f64 + 0.5) * bin, "share_below_0_5": s / *n as f64, "frames": n })).collect::<Vec<_>>(),
        "mean_share": ys.iter().sum::<f64>() / ys.len() as f64,
        "slope_per_hour": quantities::slope(&xs, &ys),
    })
}

/// [`lighting_json`] on a synthetic clip whose truth carries compressed
/// game time since the references (card MB-03a): the series, the bins and
/// the slope per hour use that time, and every hold frame is listed.
fn lighting_json_game(q: &Quantities, dt: f64, game_s: &[f64]) -> Value {
    if q.lighting.is_empty() {
        return json!({ "series": [], "slope_per_hour": null, "reason": "no hold frames", "time_source": "truth (synthetic, compressed game time)" });
    }
    let at = |t: f64| {
        let n = (t / dt).round().max(0.0) as usize;
        (n, game_s.get(n).copied().unwrap_or(t))
    };
    let t_end = q.lighting.iter().map(|l| at(l.0).1).fold(0.0, f64::max);
    let bin = (t_end / 20.0).max(1.0).max(dt);
    let mut bins: std::collections::BTreeMap<usize, (f64, usize)> = Default::default();
    for (t, _, s) in &q.lighting {
        let e = bins
            .entry((at(*t).1 / bin).floor() as usize)
            .or_insert((0.0, 0));
        e.0 += s;
        e.1 += 1;
    }
    let xs: Vec<f64> = q.lighting.iter().map(|l| at(l.0).1 / 3600.0).collect();
    let ys: Vec<f64> = q.lighting.iter().map(|l| l.2).collect();
    json!({
        "definition": "for hold frames of each framing, the share of the reference's patches (inside the frame) whose NCC at their matched place against that framing's reference (its first hold's first stable frame) is below 0.5; a patch that does not match counts as below; matched places include each patch's own refinement, so shimmer and residual motion do not count as drift",
        "time_source": "truth (synthetic, compressed game time)",
        "bin_s": bin,
        "series": bins.iter().map(|(b, (s, n))| json!({ "t_s": (*b as f64 + 0.5) * bin, "share_below_0_5": s / *n as f64, "frames": n })).collect::<Vec<_>>(),
        "mean_share": ys.iter().sum::<f64>() / ys.len() as f64,
        "slope_per_hour": quantities::slope(&xs, &ys),
        "frames": q.lighting.iter().map(|l| {
            let (n, g) = at(l.0);
            json!({ "frame": n, "framing_group": l.1, "time_since_references_s": g, "share_below_0_5": l.2 })
        }).collect::<Vec<_>>(),
    })
}

fn fmt_opt(v: &Value, digits: usize) -> String {
    match v.as_f64() {
        Some(x) => format!("{x:.digits$}"),
        None => "-".into(),
    }
}

fn clip_summary(j: &Value) -> String {
    let mut s = String::new();
    let m = &j["measured"];
    s.push_str(&format!(
        "eval camera-motion [{}] {}: {} frames {}x{}, {} registered; scale {}\n",
        j["label"].as_str().unwrap_or(""),
        j["input"].as_str().unwrap_or(""),
        j["video"]["frames"],
        j["video"]["width"],
        j["video"]["height"],
        m["registered_frames"],
        j["scale"]["scale_source"].as_str().unwrap_or("none"),
    ));
    let mut counts = std::collections::BTreeMap::new();
    if let Some(segs) = j["segments"].as_array() {
        for g in segs {
            *counts
                .entry(g["kind"].as_str().unwrap_or("").to_owned())
                .or_insert(0) += 1;
        }
    }
    s.push_str(&format!("  segments: {counts:?}\n"));
    s.push_str(&format!(
        "  shake {} px RMS at {} Hz; shimmer {} px, L {}, {} Hz; corrections drift mean {} px, peak {} px/s, creep {} %\n",
        fmt_opt(&m["shake"]["rms_px"], 3),
        fmt_opt(&m["shake"]["frequency_hz"], 2),
        fmt_opt(&j["shimmer"]["displacement_px"], 3),
        match j["shimmer"]["correlation_below_px"].as_f64() {
            Some(b) => format!("< {b:.0} px (below resolution)"),
            None => format!("{} px", fmt_opt(&j["shimmer"]["correlation_px"], 0)),
        },
        fmt_opt(&j["shimmer"]["frequency_hz"], 2),
        fmt_opt(&m["corrections"]["drift_px_mean"], 2),
        fmt_opt(&m["corrections"]["peak_rate_px_s_mean"], 1),
        fmt_opt(&m["corrections"]["zoom_creep_pct_mean_abs"], 3),
    ));
    s.push_str(&format!(
        "  range check: inside every range {}{}; left: {}; at edge: {}\n",
        j["range_check"]["inside_every_range"],
        unmeasured_note(&j["range_check"]["ranges_unmeasured"]),
        j["range_check"]["ranges_left"],
        j["range_check"]["ranges_at_edge"],
    ));
    let r = &j["recovery"];
    if r["ran"].as_bool() == Some(true) {
        s.push_str(&format!(
            "  recovery vs truth: {}; failed: {}\n",
            if r["ok"].as_bool() == Some(true) {
                "PASS"
            } else {
                "FAIL"
            },
            r["failed"]
        ));
        if let Some(rows) = r["rows"].as_array() {
            for row in rows {
                if row["judged"].as_bool() == Some(false) {
                    continue;
                }
                s.push_str(&format!(
                    "    {:<34} generated {:>12} measured {:>12} bound {:>10} {}\n",
                    row["parameter"].as_str().unwrap_or(""),
                    fmt_opt(&row["generated"], 4),
                    fmt_opt(&row["measured"], 4),
                    fmt_opt(&row["bound"], 4),
                    if row["ok"].as_bool() == Some(true) {
                        "ok"
                    } else {
                        "FAIL"
                    }
                ));
            }
        }
    }
    s
}

/// ` (unmeasured: <key>, ...)` for the range check's `unmeasured` rows (no
/// scale, no measure, or below resolution; each reason is in the JSON), or
/// nothing: `inside every range` says nothing about a row not measured.
fn unmeasured_note(list: &Value) -> String {
    let keys: Vec<&str> = list
        .as_array()
        .map(|a| a.iter().filter_map(|r| r["key"].as_str()).collect())
        .unwrap_or_default();
    if keys.is_empty() {
        String::new()
    } else {
        format!(" (unmeasured: {})", keys.join(", "))
    }
}

fn manifest_summary(root: &Value) -> String {
    let mut s = format!(
        "eval camera-motion [{}] {}: recovery {}\n",
        root["label"].as_str().unwrap_or(""),
        root["input"].as_str().unwrap_or(""),
        if root["recovery_ok"].as_bool() == Some(true) {
            "PASS"
        } else {
            "FAIL"
        }
    );
    let keys = |v: &Value| -> Vec<String> {
        v.as_array()
            .map(|a| {
                a.iter()
                    .map(|r| r["key"].as_str().unwrap_or("").to_owned())
                    .collect()
            })
            .unwrap_or_default()
    };
    if let Some(clips) = root["clips"].as_array() {
        for c in clips {
            s.push_str(&format!(
                "  {:<28} recovery {:<4} inside every range {}{} outside {:?} at edge {:?} failed {}\n",
                c["path"].as_str().unwrap_or(""),
                if c["recovery_ok"].as_bool() == Some(true) {
                    "ok"
                } else {
                    "FAIL"
                },
                c["inside_every_range"],
                unmeasured_note(&c["ranges_unmeasured"]),
                keys(&c["ranges_left"]),
                keys(&c["ranges_at_edge"]),
                c["failed"]
            ));
        }
    }
    s
}
