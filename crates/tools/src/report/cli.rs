//! `notele-tools report ...`: write a report for a check that is not a Rust
//! command (`emit`), and check a gate run's reports (`verify`, T-REPORT).

use super::context::{Context, ProcessEnv};
use super::registry::{self, REGISTRY};
use super::{Dataset, Metric, Op, Outcome, Report};
use std::path::PathBuf;

pub fn main(args: &[String]) -> Result<bool, String> {
    match args.first().map(String::as_str) {
        Some("emit") => emit(&args[1..]),
        Some("verify") => verify(&args[1..]),
        Some("registry") => {
            for r in REGISTRY {
                println!(
                    "{:<26} required {:<9} {}  {}",
                    r.id,
                    r.required.as_str(),
                    if r.in_ci { "ci " } else { "   " },
                    r.command
                );
            }
            Ok(true)
        }
        _ => Err("usage: report emit|verify|registry (see --help)".into()),
    }
}

/// `name<=value`, `name<value`, `name>=value`, `name>value`, `name==value`.
pub fn parse_threshold(s: &str) -> Result<(String, Op, f64), String> {
    for (tok, op) in [
        ("<=", Op::Le),
        (">=", Op::Ge),
        ("==", Op::Eq),
        ("<", Op::Lt),
        (">", Op::Gt),
    ] {
        if let Some((name, v)) = s.split_once(tok) {
            let v: f64 = v
                .trim()
                .parse()
                .map_err(|_| format!("threshold '{s}': bad number"))?;
            return Ok((name.trim().to_owned(), op, v));
        }
    }
    Err(format!(
        "threshold '{s}': expected <name><op><value> with op one of <= < >= > =="
    ))
}

fn kv(s: &str, what: &str) -> Result<(String, String), String> {
    s.split_once('=')
        .map(|(a, b)| (a.trim().to_owned(), b.trim().to_owned()))
        .filter(|(a, b)| !a.is_empty() && !b.is_empty())
        .ok_or_else(|| format!("{what} '{s}': expected <name>=<value>"))
}

/// Builds the metrics of `report emit` from its arguments.
pub fn emit_metrics(
    metrics: &[(String, String)],
    thresholds: &[String],
    units: &[(String, String)],
) -> Result<Vec<Metric>, String> {
    let mut out = Vec::new();
    for (name, v) in metrics {
        let value: f64 = v
            .parse()
            .map_err(|_| format!("metric {name}: '{v}' is not a number"))?;
        let unit = units
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, u)| u.clone())
            .unwrap_or_default();
        out.push(Metric {
            name: name.clone(),
            value,
            unit,
            threshold: None,
        });
    }
    for t in thresholds {
        let (name, op, limit) = parse_threshold(t)?;
        let m = out
            .iter_mut()
            .find(|m| m.name == name)
            .ok_or_else(|| format!("threshold for unknown metric '{name}'"))?;
        m.threshold = Some(super::Threshold { op, value: limit });
    }
    Ok(out)
}

fn emit(args: &[String]) -> Result<bool, String> {
    let mut test = None;
    let mut metrics = Vec::new();
    let mut thresholds = Vec::new();
    let mut units = Vec::new();
    let mut dataset = None;
    let mut notes = Vec::new();
    let mut it = args.iter();
    while let Some(a) = it.next() {
        let mut val = || {
            it.next()
                .cloned()
                .ok_or_else(|| format!("{a} needs a value"))
        };
        match a.as_str() {
            "--test" => test = Some(val()?),
            "--metric" => metrics.push(kv(&val()?, "metric")?),
            "--threshold" => thresholds.push(val()?),
            "--unit" => units.push(kv(&val()?, "unit")?),
            "--dataset" => {
                let (id, checksum) = kv(&val()?, "dataset")?;
                dataset = Some(Dataset { id, checksum });
            }
            "--note" => notes.push(val()?),
            other => return Err(format!("report emit: unknown argument '{other}'")),
        }
    }
    let test = test.ok_or("report emit: --test is required")?;
    let metrics = emit_metrics(&metrics, &thresholds, &units)?;
    let ctx = Context::from_env(&ProcessEnv)?;
    let report = ctx.report(&test, dataset, metrics, notes)?;
    ctx.finish(&report)
}

/// The result of checking one gate run's reports.
#[derive(Debug, Default)]
pub struct Verdict {
    pub reports: Vec<Report>,
    pub problems: Vec<String>,
}

/// Checks every report of `run` under `root`: each parses and validates
/// (`Report::from_json`), names a registered test with the registered
/// required class, and does not fail; every `in_ci` test has one. With
/// `strict`, `not-run` is a problem too (CI must prove, not skip). With
/// `only`, the run is a sub-run that is expected to hold exactly those
/// test ids (card M2-14: the court set's T-SYNLINE and T-LOGO are filed
/// under `<run>.bb` so they do not overwrite the turf set's reports); a
/// report for any other test id in that run is a problem, and only the
/// listed ids must be present.
pub fn check_run(
    root: &std::path::Path,
    run: &str,
    strict: bool,
    only: Option<&[String]>,
) -> Verdict {
    let mut v = Verdict::default();
    let file = format!("{run}.json");
    let mut dirs: Vec<PathBuf> = match std::fs::read_dir(root) {
        Ok(rd) => rd
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.is_dir())
            .collect(),
        Err(e) => {
            v.problems.push(format!("{}: {e}", root.display()));
            return v;
        }
    };
    dirs.sort();
    for d in dirs {
        let p = d.join(&file);
        if !p.exists() {
            continue;
        }
        match Report::read(&p) {
            Err(e) => v.problems.push(format!("invalid report {e}")),
            Ok(r) => {
                let dir_name = d.file_name().map(|n| n.to_string_lossy().into_owned());
                if dir_name.as_deref() != Some(r.test_id.as_str()) || r.run != run {
                    v.problems.push(format!(
                        "{}: test id or run does not match its path",
                        p.display()
                    ));
                }
                match registry::lookup(&r.test_id) {
                    Err(e) => v.problems.push(e),
                    Ok(reg) if reg.required != r.required => v.problems.push(format!(
                        "{}: required class {} but the registry says {}",
                        r.test_id, r.required, reg.required
                    )),
                    Ok(_) => {}
                }
                match r.outcome() {
                    (Outcome::Fail, _) => v.problems.push(format!("{} failed", r.test_id)),
                    (Outcome::NotRun, why) if strict => v.problems.push(format!(
                        "{} not run ({}); --strict needs a pass",
                        r.test_id,
                        why.unwrap_or_default()
                    )),
                    _ => {}
                }
                v.reports.push(r);
            }
        }
    }
    if let Some(only) = only {
        for r in &v.reports {
            if !only.contains(&r.test_id) {
                v.problems.push(format!(
                    "{}: not one of the tests expected in sub-run {run} ({})",
                    r.test_id,
                    only.join(", ")
                ));
            }
        }
    }
    for reg in REGISTRY.iter().filter(|r| r.in_ci) {
        if only.is_some_and(|o| !o.iter().any(|id| *id == reg.id)) {
            continue;
        }
        if !v.reports.iter().any(|r| r.test_id == reg.id) {
            v.problems.push(format!(
                "{}: no report for run {run} (expected from: {})",
                reg.id, reg.command
            ));
        }
    }
    v
}

fn verify(args: &[String]) -> Result<bool, String> {
    let mut run = std::env::var("NOTELE_RUN").ok().filter(|s| !s.is_empty());
    let mut root = std::env::var("NOTELE_REPORTS")
        .ok()
        .filter(|s| !s.is_empty())
        .map(PathBuf::from);
    let mut strict = false;
    let mut only: Option<Vec<String>> = None;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--run" => run = it.next().cloned(),
            "--reports" => root = it.next().map(PathBuf::from),
            "--strict" => strict = true,
            "--only" => {
                let v = it
                    .next()
                    .ok_or("report verify: --only needs <id>[,<id>...]")?;
                let ids: Vec<String> = v
                    .split(',')
                    .map(|s| s.trim().to_owned())
                    .filter(|s| !s.is_empty())
                    .collect();
                if ids.is_empty() {
                    return Err("report verify: --only needs at least one test id".into());
                }
                for id in &ids {
                    registry::lookup(id)?;
                }
                only = Some(ids);
            }
            other => return Err(format!("report verify: unknown argument '{other}'")),
        }
    }
    let run = run.ok_or("report verify: give --run or set NOTELE_RUN")?;
    let root = root.ok_or("report verify: give --reports or set NOTELE_REPORTS")?;
    let v = check_run(&root, &run, strict, only.as_deref());
    for r in &v.reports {
        let (o, why) = r.outcome();
        println!(
            "{:<26} {:<8} class {:<9} required {:<9}{}",
            r.test_id,
            o.as_str(),
            r.class.as_str(),
            r.required.as_str(),
            why.map(|w| format!("  ({w})")).unwrap_or_default()
        );
    }
    for p in &v.problems {
        eprintln!("report verify: {p}");
    }
    println!(
        "report verify: run {run}: {} reports, {} problems",
        v.reports.len(),
        v.problems.len()
    );
    Ok(v.problems.is_empty())
}

#[cfg(test)]
mod tests {
    use super::super::{EvidenceClass, Host};
    use super::*;

    fn rep(id: &str, run: &str, value: f64) -> Report {
        Report {
            test_id: id.into(),
            run: run.into(),
            commit: "c".into(),
            dirty: false,
            host: Host {
                os: "linux".into(),
                arch: "x86_64".into(),
                label: "t".into(),
            },
            class: EvidenceClass::Ci,
            required: registry::lookup(id)
                .map(|r| r.required)
                .unwrap_or(EvidenceClass::Developer),
            dataset: None,
            metrics: vec![Metric::judged("violations", value, "count", Op::Le, 0.0)],
            notes: vec![],
            started_utc: "2026-11-29T00:00:00Z".into(),
            duration_ms: 0,
        }
    }

    fn tmp(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("notele-verify-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    #[test]
    fn thresholds_parse() {
        assert_eq!(
            parse_threshold("violations<=0"),
            Ok(("violations".into(), Op::Le, 0.0))
        );
        assert_eq!(parse_threshold("x >= 1.5"), Ok(("x".into(), Op::Ge, 1.5)));
        assert_eq!(parse_threshold("x<2"), Ok(("x".into(), Op::Lt, 2.0)));
        assert!(parse_threshold("x~2").is_err());
        assert!(parse_threshold("x<=two").is_err());
    }

    #[test]
    fn emit_metrics_attach_thresholds_and_units() {
        let m = emit_metrics(
            &[
                ("violations".into(), "0".into()),
                ("files".into(), "12".into()),
            ],
            &["violations<=0".into()],
            &[("files".into(), "count".into())],
        )
        .unwrap();
        assert_eq!(m[0].pass(), Some(true));
        assert_eq!(m[1].pass(), None);
        assert_eq!(m[1].unit, "count");
        assert!(emit_metrics(&[], &["nope<=0".into()], &[]).is_err());
        assert!(emit_metrics(&[("x".into(), "NaNish".into())], &[], &[]).is_err());
    }

    /// T-REPORT: a gate run passes verify only when every in-CI test wrote a
    /// valid, non-failing report for that run.
    #[test]
    fn verify_requires_every_ci_report() {
        let root = tmp("all");
        for r in REGISTRY.iter().filter(|r| r.in_ci) {
            rep(r.id, "run1", 0.0).write(&root).unwrap();
        }
        let v = check_run(&root, "run1", false, None);
        assert!(v.problems.is_empty(), "{:?}", v.problems);
        assert!(check_run(&root, "run1", true, None).problems.is_empty());

        // The same values from a developer host are not-run: fine locally,
        // a problem under --strict (what CI runs).
        let mut dev = rep("T-LICENCE", "run1", 0.0);
        dev.class = EvidenceClass::Developer;
        dev.write(&root).unwrap();
        assert!(check_run(&root, "run1", false, None).problems.is_empty());
        let strict = check_run(&root, "run1", true, None).problems;
        assert_eq!(strict.len(), 1, "{strict:?}");
        assert!(strict[0].starts_with("T-LICENCE not run"));
        rep("T-LICENCE", "run1", 0.0).write(&root).unwrap();
        // One missing report fails the run.
        std::fs::remove_file(root.join("T-CRATES/run1.json")).unwrap();
        let v = check_run(&root, "run1", false, None);
        assert!(
            v.problems
                .iter()
                .any(|p| p.starts_with("T-CRATES: no report"))
        );

        // Another run's reports do not count.
        assert!(
            check_run(&root, "run2", false, None).problems.len()
                >= REGISTRY.iter().filter(|r| r.in_ci).count()
        );
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// A sub-run verified with `only` must hold exactly the listed tests
    /// (card M2-14: the court set's reports under `<run>.bb`).
    #[test]
    fn verify_only_checks_a_sub_run() {
        let root = tmp("only");
        rep("T-SYNLINE", "run1.bb", 0.0).write(&root).unwrap();
        rep("T-LOGO", "run1.bb", 0.0).write(&root).unwrap();
        let only = ["T-SYNLINE".to_owned(), "T-LOGO".to_owned()];
        assert!(
            check_run(&root, "run1.bb", true, Some(&only))
                .problems
                .is_empty()
        );
        // A failing report in the sub-run fails it.
        rep("T-SYNLINE", "run1.bb", 3.0).write(&root).unwrap();
        let v = check_run(&root, "run1.bb", false, Some(&only));
        assert!(
            v.problems.iter().any(|p| p == "T-SYNLINE failed"),
            "{:?}",
            v.problems
        );
        rep("T-SYNLINE", "run1.bb", 0.0).write(&root).unwrap();
        // A missing listed test is a problem; an unlisted one present is too.
        std::fs::remove_file(root.join("T-LOGO/run1.bb.json")).unwrap();
        let v = check_run(&root, "run1.bb", false, Some(&only));
        assert!(
            v.problems
                .iter()
                .any(|p| p.starts_with("T-LOGO: no report"))
        );
        rep("T-LOGO", "run1.bb", 0.0).write(&root).unwrap();
        rep("T-MATTE", "run1.bb", 0.0).write(&root).unwrap();
        let v = check_run(&root, "run1.bb", false, Some(&only));
        assert!(
            v.problems
                .iter()
                .any(|p| p.starts_with("T-MATTE: not one of the tests expected"))
        );
        // Without `only` the sub-run lacks every other in-CI report.
        assert!(!check_run(&root, "run1.bb", false, None).problems.is_empty());
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn verify_fails_failed_tampered_and_misfiled_reports() {
        let root = tmp("bad");
        for r in REGISTRY.iter().filter(|r| r.in_ci) {
            rep(r.id, "run1", 0.0).write(&root).unwrap();
        }
        rep("T-LICENCE", "run1", 3.0).write(&root).unwrap();
        let v = check_run(&root, "run1", false, None);
        assert!(
            v.problems.iter().any(|p| p == "T-LICENCE failed"),
            "{:?}",
            v.problems
        );

        // Tampered verdict.
        let p = root.join("T-CRATES/run1.json");
        let text = std::fs::read_to_string(&p)
            .unwrap()
            .replace("\"pass\": true", "\"pass\": false");
        std::fs::write(&p, text).unwrap();
        assert!(
            check_run(&root, "run1", false, None)
                .problems
                .iter()
                .any(|p| p.starts_with("invalid report"))
        );

        // A lowered required class.
        let mut r = rep("T-HYGIENE", "run1", 0.0);
        r.required = EvidenceClass::Developer;
        r.write(&root).unwrap();
        assert!(
            check_run(&root, "run1", false, None)
                .problems
                .iter()
                .any(|p| p.contains("registry says"))
        );
        std::fs::remove_dir_all(&root).unwrap();
    }
}
