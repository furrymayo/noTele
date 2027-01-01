//! `eval reg --summary <out dir>` (card MB-04r, D-083): the sweep's tables
//! from every report an `eval reg` run wrote under `<out dir>`: per run
//! (venue and rule) and media leg, the table per clip (axis and level,
//! accepted share, dominant refusal, T-REG coverage and worst ratio,
//! refusal before error, T-WRONG, availability at 1.5 in and 3 in,
//! registration error), the breakdown points per axis, the GATEOFF
//! windows, the game-time bins, the compressed legs beside the clean one
//! and the verifier-change counts. Labelled synthetic, matte truth.

use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

fn reports(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    let mut v: Vec<PathBuf> = rd.filter_map(|e| e.ok().map(|e| e.path())).collect();
    v.sort();
    for p in v {
        if p.file_name()
            .is_some_and(|n| n.to_string_lossy().starts_with('.'))
        {
            continue;
        }
        if p.is_dir() {
            reports(&p, out);
        } else if p.extension().is_some_and(|e| e == "json")
            && p.file_name()
                .is_some_and(|n| n.to_string_lossy().starts_with("reg"))
        {
            out.push(p);
        }
    }
}

fn f(v: &Value) -> f64 {
    v.as_f64().unwrap_or(f64::NAN)
}

fn u(v: &Value) -> u64 {
    v.as_u64().unwrap_or(0)
}

/// The dominant refusal of a report and its share of the frames.
fn dominant(r: &Value) -> (String, f64) {
    let frames = u(&r["frames"]).max(1) as f64;
    r["refusals"]
        .as_object()
        .and_then(|m| {
            m.iter()
                .max_by_key(|(_, v)| u(v))
                .map(|(k, v)| (k.clone(), u(v) as f64 / frames))
        })
        .unwrap_or_else(|| ("none".into(), 0.0))
}

/// Availability share (all heights) at a limit and rule over every width.
fn availability(r: &Value, limit: &str, mode: &str) -> f64 {
    let key = format!("{limit} in, {mode}");
    let (mut frames, mut shown) = (0.0, 0.0);
    if let Some(bins) = r["zone_availability"][&key].as_object() {
        for b in bins.values() {
            let n = f(&b["frames"]);
            frames += n;
            shown += n * f(&b["shown_share_all_heights"]);
        }
    }
    if frames > 0.0 {
        shown / frames
    } else {
        f64::NAN
    }
}

fn pct(x: f64) -> String {
    if x.is_finite() {
        format!("{:.1} %", 100.0 * x)
    } else {
        "n/a".into()
    }
}

fn num(x: f64, d: usize) -> String {
    if x.is_finite() {
        format!("{x:.d$}")
    } else {
        "n/a".into()
    }
}

/// `eval reg --summary <dir>` (module docs).
pub fn main(dir: &Path) -> Result<bool, String> {
    let mut files = Vec::new();
    reports(dir, &mut files);
    if files.is_empty() {
        return Err(format!("{}: no eval reg report", dir.display()));
    }
    // (run, leg) -> clip id -> report
    let mut runs: BTreeMap<(String, String), BTreeMap<String, Value>> = BTreeMap::new();
    for p in &files {
        let v: Value = serde_json::from_str(
            &std::fs::read_to_string(p).map_err(|e| format!("{}: {e}", p.display()))?,
        )
        .map_err(|e| format!("{}: {e}", p.display()))?;
        if v["format"] != "notele-eval-reg" {
            continue;
        }
        let run = p
            .file_stem()
            .map_or_else(String::new, |s| s.to_string_lossy().into_owned());
        let leg = v["leg"].as_str().unwrap_or("?").to_owned();
        let clip = v["clip"].as_str().unwrap_or("?").to_owned();
        runs.entry((run, leg)).or_default().insert(clip, v);
    }
    let mut text = String::new();
    let mut summary = serde_json::Map::new();
    let _ = writeln!(
        text,
        "# eval reg summary (synthetic; matte truth; {} reports)\n",
        files.len()
    );
    for ((run, leg), clips) in &runs {
        let first = clips.values().next().cloned().unwrap_or(Value::Null);
        let _ = writeln!(
            text,
            "## {run} [{leg}]\n\nvenue {}; rule: {}\n",
            first["venue"].as_str().unwrap_or("?"),
            first["rule"].as_str().unwrap_or("?")
        );
        let _ = writeln!(
            text,
            "| clip | frames | accepted | dominant refusal | T-REG corners covered / above 2x / worst | refusal before error (1 in, 2 in) | T-WRONG (1.5 in, 3 in; both rules) | zone shown at 1.5 in / 3 in (consensus) | registration error RMS / centre pan px |\n|---|---|---|---|---|---|---|---|---|"
        );
        let mut tot = json!({"frames": 0, "accepted": 0, "treg_n": 0, "treg_covered": 0, "treg_above_2x": 0, "treg_worst": 0.0, "rbe": [0, 0], "twrong": 0});
        let mut axes: BTreeMap<String, Vec<(u64, f64, String)>> = BTreeMap::new();
        let mut inject = [0u64; 6];
        let mut inject_above = Vec::new();
        let mut inject_max = 0.0f64;
        for (clip, v) in clips {
            let r = &v["results"];
            let t = &r["t_reg_zone_corners"]["vs_corner_sample_e95"];
            let (dom, share) = dominant(r);
            let tw: u64 = r["t_wrong_zone_frames_shown_above_limit"]
                .as_object()
                .map_or(0, |m| m.values().map(u).sum());
            let rbe = &r["refusal_before_error"];
            let _ = writeln!(
                text,
                "| {clip} | {} | {} | {dom} ({}) | {} / {} / {} | {}, {} | {tw} | {} / {} | {} / {} |",
                u(&r["frames"]),
                pct(f(&r["accepted_share"])),
                pct(share),
                if u(&t["n"]) > 0 {
                    format!("{} %", num(f(&t["coverage_pct"]), 1))
                } else {
                    "n/a".into()
                },
                u(&t["above_2x"]),
                num(f(&t["worst_ratio"]), 2),
                u(&rbe["published_frames_above_1_in_at_any_zone_sample"]),
                u(&rbe["published_frames_above_2_in_at_any_zone_sample"]),
                pct(availability(r, "1.5", "consensus_where_uncovered")),
                pct(availability(r, "3", "consensus_where_uncovered")),
                num(
                    f(&r["registration_error_px"]["rms_over_accepted_frames"]),
                    3
                ),
                num(f(&r["registration_error_px"]["centre_pan_rms"]), 3),
            );
            tot["frames"] = json!(u(&tot["frames"]) + u(&r["frames"]));
            tot["accepted"] = json!(u(&tot["accepted"]) + u(&r["accepted"]));
            tot["treg_n"] = json!(u(&tot["treg_n"]) + u(&t["n"]));
            tot["treg_covered"] = json!(
                u(&tot["treg_covered"])
                    + (f(&t["coverage_pct"]) / 100.0 * f(&t["n"])).round() as u64
            );
            tot["treg_above_2x"] = json!(u(&tot["treg_above_2x"]) + u(&t["above_2x"]));
            tot["treg_worst"] = json!(f(&tot["treg_worst"]).max(f(&t["worst_ratio"]).max(0.0)));
            tot["rbe"] = json!([
                u(&tot["rbe"][0]) + u(&rbe["published_frames_above_1_in_at_any_zone_sample"]),
                u(&tot["rbe"][1]) + u(&rbe["published_frames_above_2_in_at_any_zone_sample"])
            ]);
            tot["twrong"] = json!(u(&tot["twrong"]) + tw);
            if let (Some(axis), Some(level)) = (v["axis"].as_str(), v["level"].as_u64()) {
                axes.entry(axis.to_owned()).or_default().push((
                    level,
                    f(&r["accepted_share"]),
                    dom.clone(),
                ));
            }
            let vc = &r["verifier_change"];
            for (k, key) in [
                "injected",
                "line_verifier_covered",
                "line_verifier_cuts",
                "consensus_cuts",
                "line_cut_but_consensus_passed",
                "neither_cut",
            ]
            .iter()
            .enumerate()
            {
                inject[k] += u(&vc[*key]);
            }
            inject_max = inject_max.max(f(&vc["neither_cut_largest_true_zone_error_in"]).max(0.0));
            if let Some(a) = vc["neither_cut_above_the_cut_threshold"].as_array() {
                for x in a.iter().take(5) {
                    inject_above.push(json!({"clip": clip, "case": x}));
                }
            }
        }
        let cov = if u(&tot["treg_n"]) > 0 {
            u(&tot["treg_covered"]) as f64 / u(&tot["treg_n"]) as f64
        } else {
            f64::NAN
        };
        let _ = writeln!(
            text,
            "\nTotals: {} frames, accepted {}; T-REG corners {} covered {}, above 2x {}, worst {}; refusal before error {}, {}; T-WRONG {}.\n",
            u(&tot["frames"]),
            pct(u(&tot["accepted"]) as f64 / u(&tot["frames"]).max(1) as f64),
            u(&tot["treg_n"]),
            pct(cov),
            u(&tot["treg_above_2x"]),
            num(f(&tot["treg_worst"]), 2),
            u(&tot["rbe"][0]),
            u(&tot["rbe"][1]),
            u(&tot["twrong"]),
        );
        // Breakdown points per axis.
        let mut bp = serde_json::Map::new();
        if !axes.is_empty() {
            let _ = writeln!(
                text,
                "Breakdown points (the first sweep level where accepted frames fall below 50 % and 10 %, with that level's dominant refusal):\n\n| axis | accepted L0..L4 | below 50 % | below 10 % |\n|---|---|---|---|"
            );
            for (axis, mut lv) in axes {
                lv.sort_by_key(|x| x.0);
                let first = |th: f64| {
                    lv.iter().find(|x| x.1 < th).map_or_else(
                        || "not reached".to_owned(),
                        |x| format!("L{} ({})", x.0, x.2),
                    )
                };
                let shares: Vec<String> = lv.iter().map(|x| pct(x.1)).collect();
                let (b50, b10) = (first(0.5), first(0.1));
                let _ = writeln!(text, "| {axis} | {} | {b50} | {b10} |", shares.join(", "));
                bp.insert(axis, json!({"accepted_by_level": lv.iter().map(|x| json!({"level": x.0, "accepted_share": x.1, "dominant_refusal": x.2})).collect::<Vec<_>>(), "below_50pct": b50, "below_10pct": b10}));
            }
        }
        let _ = writeln!(
            text,
            "\nVerifier change (decision 8): injected {}, line verifier covered {}, line cuts {}, consensus cuts {}, line cut but consensus passed {}, neither cut {} (largest true zone error among them {} in); neither cut above the cut threshold: {} listed.\n",
            inject[0],
            inject[1],
            inject[2],
            inject[3],
            inject[4],
            inject[5],
            num(inject_max, 3),
            inject_above.len()
        );
        summary.insert(
            format!("{run} [{leg}]"),
            json!({"totals": tot, "treg_coverage": cov, "breakdown": bp, "verifier_change": {"injected": inject[0], "line_covered": inject[1], "line_cuts": inject[2], "consensus_cuts": inject[3], "line_cut_but_consensus_passed": inject[4], "neither_cut": inject[5], "neither_cut_largest_true_in": inject_max, "neither_above_cut_examples": inject_above}}),
        );
    }
    let out = dir.join("summary.json");
    std::fs::write(
        &out,
        serde_json::to_string_pretty(&json!({"format": "notele-eval-reg-summary", "label": "synthetic", "matte": "matte truth", "runs": summary})).unwrap_or_default() + "\n",
    )
    .map_err(|e| format!("{}: {e}", out.display()))?;
    std::fs::write(dir.join("summary.md"), &text).map_err(|e| e.to_string())?;
    print!("{text}");
    Ok(true)
}
