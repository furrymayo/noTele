//! The JSON test-report harness (docs/SPEC.md §17.3; docs/ACCEPTANCE.md §1,
//! T-REPORT, T-EVIDENCE).
//!
//! A report carries values, not verdicts: every metric with its value and
//! threshold. The outcome is **computed** from those values and from the
//! evidence class of the run against the class the test requires
//! (`registry`); nobody types `pass`. A report read back is rejected unless
//! its stored outcome equals the recomputed one.

pub mod cli;
pub mod context;
pub mod registry;
pub mod utc;

use serde_json::{Map, Value, json};
use std::fmt;
use std::path::{Path, PathBuf};

/// Schema tag of the report format.
pub const SCHEMA: &str = "notele-report/1";

/// Evidence classes, lowest to highest (SPEC §17.3).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum EvidenceClass {
    /// The macOS worker host or a container on it.
    Developer,
    /// GitHub `ubuntu-latest` (or `scripts/ci-local.sh` on Linux with lavapipe).
    Ci,
    /// Linux x86_64 + NVIDIA bench or production machine, file I/O.
    Target,
    /// The production machine with its SDI hardware.
    Hil,
}

impl EvidenceClass {
    pub const ALL: [EvidenceClass; 4] = [
        EvidenceClass::Developer,
        EvidenceClass::Ci,
        EvidenceClass::Target,
        EvidenceClass::Hil,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            EvidenceClass::Developer => "developer",
            EvidenceClass::Ci => "ci",
            EvidenceClass::Target => "target",
            EvidenceClass::Hil => "hil",
        }
    }

    pub fn parse(s: &str) -> Result<Self, String> {
        EvidenceClass::ALL
            .into_iter()
            .find(|c| c.as_str() == s)
            .ok_or_else(|| format!("unknown evidence class '{s}' (developer, ci, target, hil)"))
    }

    /// Whether a run of this class may claim it on a host with this OS and
    /// architecture (Rust `std::env::consts` names). CI is Linux; target and
    /// HIL are Linux x86_64 (SPEC §17.3). A Mac can never produce target
    /// evidence, whatever the environment says (brief §2.5).
    pub fn host_may_claim(self, os: &str, arch: &str) -> bool {
        match self {
            EvidenceClass::Developer => true,
            EvidenceClass::Ci => os == "linux",
            EvidenceClass::Target | EvidenceClass::Hil => os == "linux" && arch == "x86_64",
        }
    }
}

impl fmt::Display for EvidenceClass {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Comparison of a metric value against its limit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Op {
    Le,
    Lt,
    Ge,
    Gt,
    Eq,
}

impl Op {
    pub fn as_str(self) -> &'static str {
        match self {
            Op::Le => "<=",
            Op::Lt => "<",
            Op::Ge => ">=",
            Op::Gt => ">",
            Op::Eq => "==",
        }
    }

    fn parse(s: &str) -> Result<Self, String> {
        [Op::Le, Op::Lt, Op::Ge, Op::Gt, Op::Eq]
            .into_iter()
            .find(|o| o.as_str() == s)
            .ok_or_else(|| format!("unknown threshold operator '{s}'"))
    }

    /// `value op limit`. Any NaN or infinity fails.
    pub fn holds(self, value: f64, limit: f64) -> bool {
        if !value.is_finite() || !limit.is_finite() {
            return false;
        }
        match self {
            Op::Le => value <= limit,
            Op::Lt => value < limit,
            Op::Ge => value >= limit,
            Op::Gt => value > limit,
            #[allow(clippy::float_cmp)]
            Op::Eq => value == limit,
        }
    }
}

/// The limit a metric is judged against.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Threshold {
    pub op: Op,
    pub value: f64,
}

/// One measured value.
#[derive(Clone, Debug, PartialEq)]
pub struct Metric {
    pub name: String,
    pub value: f64,
    pub unit: String,
    /// `None` = reported value with no pass line of its own.
    pub threshold: Option<Threshold>,
}

impl Metric {
    pub fn judged(name: &str, value: f64, unit: &str, op: Op, limit: f64) -> Self {
        Metric {
            name: name.into(),
            value,
            unit: unit.into(),
            threshold: Some(Threshold { op, value: limit }),
        }
    }

    pub fn info(name: &str, value: f64, unit: &str) -> Self {
        Metric {
            name: name.into(),
            value,
            unit: unit.into(),
            threshold: None,
        }
    }

    /// `Some(pass)` for a judged metric, `None` for a reported value.
    pub fn pass(&self) -> Option<bool> {
        self.threshold.map(|t| t.op.holds(self.value, t.value))
    }
}

/// The data a test ran on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Dataset {
    pub id: String,
    /// `<algorithm>:<value>`, e.g. `git-tree:<id>` or `sha256:<hex>`.
    pub checksum: String,
}

/// The host a report was produced on. No hostnames or addresses: reports
/// may be attached to public PRs (AGENTS.md rule 9).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Host {
    pub os: String,
    pub arch: String,
    /// A label such as `github-actions`, `worker host` or `bench box`.
    pub label: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    Pass,
    Fail,
    NotRun,
}

impl Outcome {
    pub fn as_str(self) -> &'static str {
        match self {
            Outcome::Pass => "pass",
            Outcome::Fail => "fail",
            Outcome::NotRun => "not-run",
        }
    }

    fn parse(s: &str) -> Result<Self, String> {
        [Outcome::Pass, Outcome::Fail, Outcome::NotRun]
            .into_iter()
            .find(|o| o.as_str() == s)
            .ok_or_else(|| format!("unknown outcome '{s}'"))
    }
}

/// The outcome rule (T-EVIDENCE), in this order:
/// 1. the run's class is below the required class: `not-run`, whatever the
///    values say (they are still recorded);
/// 2. no metric has a threshold: `fail` (nothing was judged, so nothing
///    passed);
/// 3. any judged metric fails, or any value is not finite: `fail`;
/// 4. otherwise `pass`.
pub fn compute_outcome(
    class: EvidenceClass,
    required: EvidenceClass,
    metrics: &[Metric],
) -> (Outcome, Option<String>) {
    if class < required {
        return (
            Outcome::NotRun,
            Some(format!(
                "evidence class {class} is below the required class {required}"
            )),
        );
    }
    if let Some(m) = metrics.iter().find(|m| !m.value.is_finite()) {
        return (
            Outcome::Fail,
            Some(format!("metric {} is not a finite number", m.name)),
        );
    }
    if !metrics.iter().any(|m| m.threshold.is_some()) {
        return (
            Outcome::Fail,
            Some("no metric has a threshold: nothing was judged".into()),
        );
    }
    let failed: Vec<&str> = metrics
        .iter()
        .filter(|m| m.pass() == Some(false))
        .map(|m| m.name.as_str())
        .collect();
    if failed.is_empty() {
        (Outcome::Pass, None)
    } else {
        (
            Outcome::Fail,
            Some(format!("failed: {}", failed.join(", "))),
        )
    }
}

/// Whether any judged metric fails, regardless of evidence class. Commands
/// exit non-zero on this so a broken check is never hidden by `not-run`.
pub fn any_metric_fails(metrics: &[Metric]) -> bool {
    metrics
        .iter()
        .any(|m| m.pass() == Some(false) || !m.value.is_finite())
}

/// One test report (docs/ACCEPTANCE.md §1).
#[derive(Clone, Debug, PartialEq)]
pub struct Report {
    pub test_id: String,
    pub run: String,
    pub commit: String,
    pub dirty: bool,
    pub host: Host,
    pub class: EvidenceClass,
    pub required: EvidenceClass,
    pub dataset: Option<Dataset>,
    pub metrics: Vec<Metric>,
    pub notes: Vec<String>,
    pub started_utc: String,
    pub duration_ms: u64,
}

/// Test ids: `T-NAME` with an optional `.part` (`T-CONV.static`).
pub fn valid_test_id(id: &str) -> bool {
    let (main, part) = match id.split_once('.') {
        Some((m, p)) => (m, Some(p)),
        None => (id, None),
    };
    let main_ok = main.strip_prefix("T-").is_some_and(|r| {
        !r.is_empty()
            && r.chars()
                .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '-')
    });
    let part_ok = part.is_none_or(|p| {
        !p.is_empty()
            && p.chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
    });
    main_ok && part_ok
}

/// Run ids become file names: `[A-Za-z0-9._-]`, not starting with `.`.
pub fn valid_run_id(run: &str) -> bool {
    !run.is_empty()
        && !run.starts_with('.')
        && run.len() <= 128
        && run
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
}

fn num(v: f64) -> Value {
    serde_json::Number::from_f64(v).map_or(Value::Null, Value::Number)
}

impl Report {
    pub fn outcome(&self) -> (Outcome, Option<String>) {
        compute_outcome(self.class, self.required, &self.metrics)
    }

    pub fn to_json(&self) -> Value {
        let (outcome, reason) = self.outcome();
        let metrics: Vec<Value> = self
            .metrics
            .iter()
            .map(|m| {
                json!({
                    "name": m.name,
                    "value": num(m.value),
                    "unit": m.unit,
                    "threshold": m.threshold.map(|t| json!({"op": t.op.as_str(), "value": num(t.value)})),
                    "pass": m.pass(),
                })
            })
            .collect();
        json!({
            "schema": SCHEMA,
            "test_id": self.test_id,
            "run": self.run,
            "commit": self.commit,
            "dirty": self.dirty,
            "host": {"os": self.host.os, "arch": self.host.arch, "label": self.host.label},
            "evidence": {"class": self.class.as_str(), "required": self.required.as_str()},
            "dataset": self.dataset.as_ref().map(|d| json!({"id": d.id, "checksum": d.checksum})),
            "metrics": metrics,
            "notes": self.notes,
            "started_utc": self.started_utc,
            "duration_ms": self.duration_ms,
            "outcome": outcome.as_str(),
            "reason": reason,
        })
    }

    /// Parses a report and checks it: schema, ids, classes, and that the
    /// stored per-metric `pass` and the stored outcome equal the values
    /// recomputed from the metrics. A hand-edited `"outcome": "pass"` is an
    /// error, not a pass.
    pub fn from_json(v: &Value) -> Result<Self, String> {
        let o = v.as_object().ok_or("report is not a JSON object")?;
        let s = |k: &str| -> Result<String, String> {
            o.get(k)
                .and_then(Value::as_str)
                .map(str::to_owned)
                .ok_or(format!("missing string '{k}'"))
        };
        let obj = |k: &str| -> Result<&Map<String, Value>, String> {
            o.get(k)
                .and_then(Value::as_object)
                .ok_or(format!("missing object '{k}'"))
        };
        if s("schema")? != SCHEMA {
            return Err(format!("schema is not {SCHEMA}"));
        }
        let test_id = s("test_id")?;
        if !valid_test_id(&test_id) {
            return Err(format!("bad test id '{test_id}'"));
        }
        let run = s("run")?;
        if !valid_run_id(&run) {
            return Err(format!("bad run id '{run}'"));
        }
        let host = obj("host")?;
        let hs = |k: &str| -> Result<String, String> {
            host.get(k)
                .and_then(Value::as_str)
                .map(str::to_owned)
                .ok_or(format!("missing host.{k}"))
        };
        let ev = obj("evidence")?;
        let es = |k: &str| -> Result<EvidenceClass, String> {
            EvidenceClass::parse(
                ev.get(k)
                    .and_then(Value::as_str)
                    .ok_or(format!("missing evidence.{k}"))?,
            )
        };
        let dataset = match o.get("dataset") {
            None | Some(Value::Null) => None,
            Some(Value::Object(d)) => {
                let id = d
                    .get("id")
                    .and_then(Value::as_str)
                    .ok_or("missing dataset.id")?;
                let checksum = d
                    .get("checksum")
                    .and_then(Value::as_str)
                    .ok_or("missing dataset.checksum")?;
                if id.is_empty() || !checksum.contains(':') {
                    return Err("dataset needs an id and an '<algorithm>:<value>' checksum".into());
                }
                Some(Dataset {
                    id: id.into(),
                    checksum: checksum.into(),
                })
            }
            Some(_) => return Err("dataset is not an object".into()),
        };
        let mut metrics = Vec::new();
        for (k, m) in o
            .get("metrics")
            .and_then(Value::as_array)
            .ok_or("missing array 'metrics'")?
            .iter()
            .enumerate()
        {
            let name = m
                .get("name")
                .and_then(Value::as_str)
                .ok_or(format!("metric {k}: no name"))?;
            let value = m.get("value").and_then(Value::as_f64).unwrap_or(f64::NAN);
            let unit = m
                .get("unit")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            let threshold = match m.get("threshold") {
                None | Some(Value::Null) => None,
                Some(t) => Some(Threshold {
                    op: Op::parse(
                        t.get("op")
                            .and_then(Value::as_str)
                            .ok_or(format!("metric {name}: no op"))?,
                    )?,
                    value: t
                        .get("value")
                        .and_then(Value::as_f64)
                        .ok_or(format!("metric {name}: no limit"))?,
                }),
            };
            let metric = Metric {
                name: name.into(),
                value,
                unit,
                threshold,
            };
            let stored = m.get("pass").and_then(Value::as_bool);
            if stored != metric.pass() {
                return Err(format!(
                    "metric {name}: stored pass {stored:?} != recomputed {:?}",
                    metric.pass()
                ));
            }
            metrics.push(metric);
        }
        if metrics.is_empty() {
            return Err("report has no metrics".into());
        }
        let notes = o
            .get("notes")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default();
        let r = Report {
            test_id,
            run,
            commit: s("commit")?,
            dirty: o
                .get("dirty")
                .and_then(Value::as_bool)
                .ok_or("missing bool 'dirty'")?,
            host: Host {
                os: hs("os")?,
                arch: hs("arch")?,
                label: hs("label")?,
            },
            class: es("class")?,
            required: es("required")?,
            dataset,
            metrics,
            notes,
            started_utc: s("started_utc")?,
            duration_ms: o
                .get("duration_ms")
                .and_then(Value::as_u64)
                .ok_or("missing 'duration_ms'")?,
        };
        if !r.class.host_may_claim(&r.host.os, &r.host.arch) {
            return Err(format!(
                "evidence class {} cannot come from a {}/{} host",
                r.class, r.host.os, r.host.arch
            ));
        }
        let stored = Outcome::parse(&s("outcome")?)?;
        let (computed, _) = r.outcome();
        if stored != computed {
            return Err(format!(
                "stored outcome {} != outcome {} computed from the metrics",
                stored.as_str(),
                computed.as_str()
            ));
        }
        Ok(r)
    }

    /// `<root>/<test_id>/<run>.json`.
    pub fn path(&self, root: &Path) -> PathBuf {
        root.join(&self.test_id).join(format!("{}.json", self.run))
    }

    /// Writes the report atomically (temp file + rename) and returns its path.
    pub fn write(&self, root: &Path) -> Result<PathBuf, String> {
        if !valid_test_id(&self.test_id) || !valid_run_id(&self.run) {
            return Err(format!(
                "bad test id '{}' or run id '{}'",
                self.test_id, self.run
            ));
        }
        let path = self.path(root);
        // A writer may not produce what a reader rejects.
        Report::from_json(&self.to_json())
            .map_err(|e| format!("refusing to write an invalid report: {e}"))?;
        let dir = path.parent().ok_or("report path has no parent")?;
        std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        let text = serde_json::to_string_pretty(&self.to_json()).map_err(|e| e.to_string())?;
        let tmp = dir.join(format!(".{}.json.tmp", self.run));
        std::fs::write(&tmp, format!("{text}\n")).map_err(|e| format!("{}: {e}", tmp.display()))?;
        std::fs::rename(&tmp, &path).map_err(|e| format!("{}: {e}", path.display()))?;
        Ok(path)
    }

    pub fn read(path: &Path) -> Result<Self, String> {
        let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
        let v: Value =
            serde_json::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))?;
        Report::from_json(&v).map_err(|e| format!("{}: {e}", path.display()))
    }

    /// One line per metric, for logs.
    pub fn summary(&self) -> String {
        let (outcome, reason) = self.outcome();
        let mut s = format!(
            "{} [{}; class {}, required {}]",
            self.test_id,
            outcome.as_str(),
            self.class,
            self.required
        );
        if let Some(r) = reason {
            s.push_str(&format!(" ({r})"));
        }
        for m in &self.metrics {
            let unit = if m.unit.is_empty() {
                String::new()
            } else {
                format!(" {}", m.unit)
            };
            match m.threshold {
                Some(t) => s.push_str(&format!(
                    "\n  {} = {}{unit} (threshold {} {}: {})",
                    m.name,
                    m.value,
                    t.op.as_str(),
                    t.value,
                    if m.pass() == Some(true) { "ok" } else { "FAIL" }
                )),
                None => s.push_str(&format!("\n  {} = {}{unit} (reported)", m.name, m.value)),
            }
        }
        s
    }
}

#[cfg(test)]
mod tests {
    use super::EvidenceClass::{Ci, Developer, Hil, Target};
    use super::*;

    fn report(class: EvidenceClass, required: EvidenceClass, metrics: Vec<Metric>) -> Report {
        Report {
            test_id: "T-LAT".into(),
            run: "r1".into(),
            commit: "abc".into(),
            dirty: false,
            host: Host {
                os: "linux".into(),
                arch: "x86_64".into(),
                label: "test".into(),
            },
            class,
            required,
            dataset: Some(Dataset {
                id: "SYN-P1".into(),
                checksum: "sha256:00".into(),
            }),
            metrics,
            notes: vec![],
            started_utc: "2026-11-29T00:00:00Z".into(),
            duration_ms: 1,
        }
    }

    fn good() -> Vec<Metric> {
        vec![
            Metric::judged("latency_frames", 4.0, "frames", Op::Le, 5.0),
            Metric::info("p99_ms", 3.2, "ms"),
        ]
    }

    fn bad() -> Vec<Metric> {
        vec![Metric::judged("latency_frames", 6.0, "frames", Op::Le, 5.0)]
    }

    #[test]
    fn class_order_is_developer_ci_target_hil() {
        assert!(Developer < Ci && Ci < Target && Target < Hil);
    }

    /// T-EVIDENCE: a test that needs target or HIL evidence never passes on
    /// a lower class, even with perfect values; it reports not-run.
    #[test]
    fn target_and_hil_tests_never_pass_on_lower_classes() {
        for required in [Target, Hil] {
            for class in EvidenceClass::ALL.into_iter().filter(|c| *c < required) {
                for metrics in [good(), bad()] {
                    let (o, why) = compute_outcome(class, required, &metrics);
                    assert_eq!(o, Outcome::NotRun, "{class} vs {required}");
                    assert!(why.is_some_and(|w| w.contains("below the required class")));
                }
            }
            assert_eq!(
                compute_outcome(required, required, &good()).0,
                Outcome::Pass
            );
            assert_eq!(compute_outcome(Hil, required, &good()).0, Outcome::Pass);
            assert_eq!(compute_outcome(required, required, &bad()).0, Outcome::Fail);
        }
    }

    #[test]
    fn nothing_judged_is_not_a_pass() {
        let (o, _) = compute_outcome(Ci, Developer, &[Metric::info("x", 1.0, "")]);
        assert_eq!(o, Outcome::Fail);
        assert_eq!(compute_outcome(Ci, Developer, &[]).0, Outcome::Fail);
    }

    #[test]
    fn non_finite_values_fail() {
        for v in [f64::NAN, f64::INFINITY] {
            let m = vec![Metric::judged("x", v, "", Op::Le, 1.0)];
            assert_eq!(compute_outcome(Ci, Ci, &m).0, Outcome::Fail);
            assert!(any_metric_fails(&m));
        }
        // An unjudged NaN still fails the report.
        let m = vec![
            Metric::judged("x", 0.0, "", Op::Le, 1.0),
            Metric::info("y", f64::NAN, ""),
        ];
        assert_eq!(compute_outcome(Ci, Ci, &m).0, Outcome::Fail);
    }

    #[test]
    fn operators() {
        assert!(Op::Le.holds(1.0, 1.0) && !Op::Lt.holds(1.0, 1.0));
        assert!(Op::Ge.holds(1.0, 1.0) && !Op::Gt.holds(1.0, 1.0));
        assert!(Op::Eq.holds(0.0, 0.0) && !Op::Eq.holds(0.0, 1e-12));
        assert!(!Op::Le.holds(f64::NAN, 1.0));
    }

    #[test]
    fn json_round_trip() {
        let r = report(Target, Target, good());
        let back = Report::from_json(&r.to_json()).unwrap();
        assert_eq!(back, r);
        assert_eq!(r.to_json()["outcome"], "pass");
        assert_eq!(r.to_json()["metrics"][1]["pass"], Value::Null);
    }

    /// The pass line is computed, never typed: an edited outcome or metric
    /// verdict is rejected when the report is read back.
    #[test]
    fn hand_edited_verdicts_are_rejected() {
        let mut v = report(Developer, Target, good()).to_json();
        assert_eq!(v["outcome"], "not-run");
        v["outcome"] = json!("pass");
        assert!(
            Report::from_json(&v)
                .unwrap_err()
                .contains("stored outcome pass")
        );

        let mut v = report(Target, Target, bad()).to_json();
        v["metrics"][0]["pass"] = json!(true);
        assert!(Report::from_json(&v).unwrap_err().contains("stored pass"));

        // Lowering the bar by editing the class is caught too: the outcome
        // no longer matches, and the host cannot claim the class.
        let mut v = report(Developer, Target, good()).to_json();
        v["evidence"]["class"] = json!("target");
        assert!(Report::from_json(&v).is_err());
        let mut v = report(Target, Target, good()).to_json();
        v["host"]["os"] = json!("macos");
        assert!(
            Report::from_json(&v)
                .unwrap_err()
                .contains("cannot come from")
        );
    }

    #[test]
    fn host_claims() {
        assert!(Developer.host_may_claim("macos", "aarch64"));
        assert!(!Ci.host_may_claim("macos", "aarch64"));
        assert!(Ci.host_may_claim("linux", "aarch64"));
        assert!(!Target.host_may_claim("linux", "aarch64"));
        assert!(!Hil.host_may_claim("macos", "x86_64"));
        assert!(Target.host_may_claim("linux", "x86_64"));
    }

    #[test]
    fn malformed_reports_are_rejected() {
        let good = report(Ci, Ci, good()).to_json();
        for (k, bad) in [
            ("schema", json!("notele-report/0")),
            ("test_id", json!("lat")),
            ("run", json!("../x")),
            ("metrics", json!([])),
            ("dataset", json!({"id": "x", "checksum": "nocolon"})),
        ] {
            let mut v = good.clone();
            v[k] = bad;
            assert!(Report::from_json(&v).is_err(), "{k}");
        }
    }

    #[test]
    fn ids() {
        assert!(valid_test_id("T-CRATES") && valid_test_id("T-CONV.static"));
        assert!(valid_test_id("T-ONE-ENGINE.lint-sport"));
        assert!(!valid_test_id("T-") && !valid_test_id("crates") && !valid_test_id("T-X.Bad"));
        assert!(
            valid_run_id("20261129T120000Z-abc1234") && !valid_run_id("a/b") && !valid_run_id(".x")
        );
    }

    #[test]
    fn write_and_read_back() {
        let dir = std::env::temp_dir().join(format!("notele-report-test-{}", std::process::id()));
        let r = report(Ci, Developer, good());
        let p = r.write(&dir).unwrap();
        assert!(p.ends_with("T-LAT/r1.json"));
        assert_eq!(Report::read(&p).unwrap(), r);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn invalid_reports_are_never_written() {
        let dir =
            std::env::temp_dir().join(format!("notele-report-invalid-{}", std::process::id()));
        let mut r = report(Ci, Developer, good());
        r.dataset = Some(Dataset {
            id: "d".into(),
            checksum: "no-algorithm".into(),
        });
        assert!(r.write(&dir).unwrap_err().starts_with("refusing to write"));
        assert!(!r.path(&dir).exists());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
