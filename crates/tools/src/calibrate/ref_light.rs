//! `eval ref-light` (card MB-04, a statement for MB-04r, not a gate): how
//! a calibrated venue's stored reference patches survive light and motion
//! on a synthetic clip. For every evaluated frame whose **true** motion to a
//! reference is within that reference's validated focal-ratio range (truth is
//! allowed in an evaluation, never in calibration), each stored patch is
//! warped by the true motion and compared with the frame by NCC; the share of
//! patches at NCC >= 0.5 and the image quadrants they still cover are
//! recorded (SPEC §21.4 registers a frame with at least 16 inliers in at
//! least 3 quadrants), against the game time since the references, the
//! towers and the cloud factor of the frame's truth.

use crate::eval::camera_motion::decode;
use crate::synth::motion::clip::sim_from_json;
use crate::synth::motion::similarity::Similarity;
use notele_core::venue::file::VenueFile;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// Least NCC of a patch that still matches (SPEC §21.4).
pub const MIN_NCC: f64 = 0.5;
/// A frame registers with this many matching patches ...
pub const MIN_PATCHES: usize = 16;
/// ... in this many quadrants.
pub const MIN_QUADRANTS: usize = 3;

fn truth_lines(dir: &Path) -> Result<Vec<Value>, String> {
    let p = dir.join("truth.jsonl");
    std::fs::read_to_string(&p)
        .map_err(|e| format!("{}: {e}", p.display()))?
        .lines()
        .map(|l| serde_json::from_str(l).map_err(|e| format!("{}: {e}", p.display())))
        .collect()
}

fn reference_sims(line: &Value) -> BTreeMap<String, Similarity> {
    line["references"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|r| {
            Some((
                r["id"].as_str()?.to_owned(),
                sim_from_json(&r["similarity"])?,
            ))
        })
        .collect()
}

fn ncc(a: &[f64], b: &[f64]) -> f64 {
    let n = a.len() as f64;
    let (ma, mb) = (a.iter().sum::<f64>() / n, b.iter().sum::<f64>() / n);
    let (mut sab, mut saa, mut sbb) = (0.0, 0.0, 0.0);
    for (x, y) in a.iter().zip(b) {
        let (dx, dy) = (x - ma, y - mb);
        sab += dx * dy;
        saa += dx * dx;
        sbb += dy * dy;
    }
    if saa <= 0.0 || sbb <= 0.0 {
        0.0
    } else {
        sab / (saa * sbb).sqrt()
    }
}

/// `eval ref-light --venue V --pregame <clip> --clip <clip> [--step N]`.
pub fn main(args: &[String]) -> Result<bool, String> {
    let mut venue = None;
    let mut pregame = None;
    let mut clip = None;
    let mut step = 2usize;
    let mut out = None;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        let mut v = || it.next().cloned().ok_or(format!("{a} needs a value"));
        match a.as_str() {
            "--venue" => venue = Some(PathBuf::from(v()?)),
            "--pregame" => pregame = Some(PathBuf::from(v()?)),
            "--clip" => clip = Some(PathBuf::from(v()?)),
            "--step" => step = v()?.parse().map_err(|_| "--step needs a whole number")?,
            "--out" => out = Some(PathBuf::from(v()?)),
            _ => return Err("eval ref-light --venue <venue.toml> --pregame <pre-game clip dir> --clip <clip dir> [--step N] [--out <file.json>]".into()),
        }
    }
    let (Some(venue), Some(pregame), Some(clip)) = (venue, pregame, clip) else {
        return Err("eval ref-light needs --venue, --pregame and --clip".into());
    };
    let v = VenueFile::parse(&super::input::text(&venue)?).map_err(|e| e.to_string())?;
    // Each calibrated reference's truth id: the pre-game truth reference its
    // own frame is nearest to.
    let pre = truth_lines(&pregame)?;
    let mut mapping = Vec::new();
    for r in &v.references {
        let line = pre
            .get(r.frame as usize)
            .ok_or("reference frame beyond the pre-game truth")?;
        let best = reference_sims(line)
            .into_iter()
            .map(|(id, s)| (id, (s.scale() - 1.0).abs() * 1000.0 + s.tx.hypot(s.ty)))
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .ok_or("no truth references")?;
        mapping.push(best.0);
    }
    let truth = truth_lines(&clip)?;
    let video = clip.join("clip.mov");
    let info = decode::probe(&video)?;
    let k = info.width as f64 / 1920.0;
    let frames: Vec<u32> = (0..truth.len())
        .step_by(step.max(1))
        .map(|i| i as u32)
        .collect();
    let mut rows = Vec::new();
    // Every frame is decoded and the step applied here: a long frame list
    // overflows FFmpeg's select expression.
    let wanted: std::collections::BTreeSet<u32> = frames.iter().copied().collect();
    decode::decode(&video, &info, None, |n, img| {
        if !wanted.contains(&n) {
            return Ok(());
        }
        let line = &truth[n as usize];
        let sims = reference_sims(line);
        // The reference whose true focal ratio is nearest 1 inside its range.
        let pick =
            v.references
                .iter()
                .zip(&mapping)
                .filter_map(|(r, id)| {
                    let s = sims.get(id)?;
                    let ratio = s.scale();
                    (ratio >= r.focal_ratio_range[0] && ratio <= r.focal_ratio_range[1])
                        .then_some((r, *s, (ratio - 1.0).abs()))
                })
                .min_by(|a, b| a.2.total_cmp(&b.2));
        let Some((r, s, _)) = pick else { return Ok(()) };
        let mut good = 0;
        let mut quads = [false; 4];
        let mut evaluated = 0;
        for p in &r.patches {
            let size = p.size_px as usize;
            let luma: Vec<f64> = p
                .luma
                .as_bytes()
                .chunks(3)
                .filter_map(|c| {
                    std::str::from_utf8(c)
                        .ok()
                        .and_then(|h| u32::from_str_radix(h, 16).ok())
                })
                .map(f64::from)
                .collect();
            if luma.len() != size * size {
                continue;
            }
            let mut sampled = Vec::with_capacity(size * size);
            let mut inside = true;
            for j in 0..size {
                for i in 0..size {
                    let x = p.u - size as f64 / 2.0 + i as f64 + 0.5;
                    let y = p.v - size as f64 / 2.0 + j as f64 + 0.5;
                    let (fx, fy) = s.apply(x, y);
                    match img.sample(fx * k - 0.5, fy * k - 0.5) {
                        Some(val) => sampled.push(val),
                        None => {
                            inside = false;
                            break;
                        }
                    }
                }
                if !inside {
                    break;
                }
            }
            if !inside {
                continue;
            }
            evaluated += 1;
            if ncc(&luma, &sampled) >= MIN_NCC {
                good += 1;
                let (fx, fy) = s.apply(p.u, p.v);
                quads[usize::from(fx >= 960.0) + 2 * usize::from(fy >= 540.0)] = true;
            }
        }
        let q = quads.iter().filter(|x| **x).count();
        rows.push(json!({
            "frame": n,
            "reference": r.id,
            "focal_ratio": s.scale(),
            "patches": r.patches.len(),
            "evaluated": evaluated,
            "good": good,
            "good_share": if r.patches.is_empty() { 0.0 } else { good as f64 / r.patches.len() as f64 },
            "quadrants": q,
            "registers": good >= MIN_PATCHES && q >= MIN_QUADRANTS,
            "time_since_references_h": line["light"]["time_since_references_s"].as_f64().map(|t| t / 3600.0),
            "towers_on": line["light"]["towers_on"].as_bool(),
            "cloud_factor": line["light"]["cloud_factor"].as_f64(),
            "label": line["opcam"]["label"].as_str(),
        }));
        Ok(())
    })?;
    let n = rows.len();
    let mean = |f: &dyn Fn(&Value) -> f64| rows.iter().map(f).sum::<f64>() / n.max(1) as f64;
    let share = mean(&|r: &Value| r["good_share"].as_f64().unwrap_or(0.0));
    let reg = mean(&|r: &Value| {
        if r["registers"].as_bool() == Some(true) {
            1.0
        } else {
            0.0
        }
    });
    let min_share = rows
        .iter()
        .filter_map(|r| r["good_share"].as_f64())
        .fold(f64::INFINITY, f64::min);
    // By game time (half-hour bins) and by towers.
    let mut bins: BTreeMap<String, (usize, f64, usize)> = BTreeMap::new();
    for r in &rows {
        let key = match (
            r["time_since_references_h"].as_f64(),
            r["towers_on"].as_bool(),
        ) {
            (Some(t), Some(true)) => format!("{:.1} h, towers on", (t * 2.0).floor() / 2.0),
            (Some(t), _) => format!("{:.1} h", (t * 2.0).floor() / 2.0),
            _ => "unknown".into(),
        };
        let e = bins.entry(key).or_insert((0, 0.0, 0));
        e.0 += 1;
        e.1 += r["good_share"].as_f64().unwrap_or(0.0);
        e.2 += usize::from(r["registers"].as_bool() == Some(true));
    }
    println!(
        "eval ref-light {} against {} (synthetic; truth motion): {n} frames within a reference's range (every {step}th frame); patches at NCC >= {MIN_NCC}: mean share {:.3}, least {:.3}; frames with >= {MIN_PATCHES} in >= {MIN_QUADRANTS} quadrants {:.1} %",
        clip.display(),
        venue.display(),
        share,
        if min_share.is_finite() {
            min_share
        } else {
            f64::NAN
        },
        100.0 * reg
    );
    for (k, (c, s, g)) in &bins {
        println!(
            "  {k}: {c} frames, mean share {:.3}, registering {:.1} %",
            s / *c as f64,
            100.0 * *g as f64 / *c as f64
        );
    }
    let report = json!({
        "format": "notele-ref-light",
        "label": "synthetic",
        "venue": venue.display().to_string(),
        "clip": clip.display().to_string(),
        "frames": n,
        "mean_good_share": share,
        "least_good_share": min_share.is_finite().then_some(min_share),
        "registering_share": reg,
        "bins": bins.iter().map(|(k, (c, s, g))| json!({"bin": k, "frames": c, "mean_good_share": s / *c as f64, "registering_share": *g as f64 / *c as f64})).collect::<Vec<_>>(),
        "rows": rows,
    });
    if let Some(o) = out {
        std::fs::write(
            &o,
            serde_json::to_string_pretty(&report).unwrap_or_default() + "\n",
        )
        .map_err(|e| format!("{}: {e}", o.display()))?;
    }
    Ok(true)
}
