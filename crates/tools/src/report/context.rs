//! The run context a report is stamped with, from the environment.
//!
//! - `NOTELE_REPORTS`: report root; else `$NOTELE_DATA/reports`; else none
//!   (commands still run and print, but write no report).
//! - `NOTELE_RUN`: run id shared by every report of one gate run; else
//!   `<UTC>-<short commit>`.
//! - `NOTELE_EVIDENCE`: the class this run claims; else `ci` on GitHub
//!   Actions (Linux), `developer` everywhere else. A class the host cannot
//!   produce (target on a Mac, CI off Linux) is refused, not downgraded.
//! - `NOTELE_HOST_LABEL`: a human label for the host; else `github-actions`
//!   on Actions, `unlabelled` elsewhere. Never the hostname (AGENTS.md rule 9).

use super::utc;
use super::{Dataset, EvidenceClass, Host, Metric, Report, registry};
use crate::workspace::{self, GitState};
use std::path::PathBuf;
use std::time::Instant;

#[derive(Clone, Debug)]
pub struct Context {
    pub reports: Option<PathBuf>,
    pub run: String,
    pub class: EvidenceClass,
    pub host: Host,
    pub git: GitState,
    pub started_secs: i64,
    started: Instant,
}

/// Environment lookup, injectable for tests.
pub trait Env {
    fn get(&self, key: &str) -> Option<String>;
}

pub struct ProcessEnv;

impl Env for ProcessEnv {
    fn get(&self, key: &str) -> Option<String> {
        std::env::var(key).ok().filter(|v| !v.is_empty())
    }
}

/// The evidence class for this host and environment.
pub fn evidence_class(env: &dyn Env, os: &str, arch: &str) -> Result<EvidenceClass, String> {
    let on_actions = env.get("GITHUB_ACTIONS").as_deref() == Some("true");
    let class = match env.get("NOTELE_EVIDENCE") {
        Some(c) => EvidenceClass::parse(&c)?,
        None if on_actions && os == "linux" => EvidenceClass::Ci,
        None => EvidenceClass::Developer,
    };
    if !class.host_may_claim(os, arch) {
        return Err(format!(
            "NOTELE_EVIDENCE={class} cannot be claimed on a {os}/{arch} host (docs/SPEC.md §17.3)"
        ));
    }
    Ok(class)
}

impl Context {
    pub fn from_env(env: &dyn Env) -> Result<Self, String> {
        let root = workspace::root()?;
        let git = workspace::git_state(&root);
        let os = std::env::consts::OS.to_owned();
        let arch = std::env::consts::ARCH.to_owned();
        let class = evidence_class(env, &os, &arch)?;
        let on_actions = env.get("GITHUB_ACTIONS").as_deref() == Some("true");
        let label = env.get("NOTELE_HOST_LABEL").unwrap_or_else(|| {
            if on_actions {
                "github-actions".into()
            } else {
                "unlabelled".into()
            }
        });
        let reports = env.get("NOTELE_REPORTS").map(PathBuf::from).or_else(|| {
            env.get("NOTELE_DATA")
                .map(|d| PathBuf::from(d).join("reports"))
        });
        let started_secs = utc::now_secs();
        let run = match env.get("NOTELE_RUN") {
            Some(r) if super::valid_run_id(&r) => r,
            Some(r) => {
                return Err(format!(
                    "NOTELE_RUN '{r}' is not a valid run id ([A-Za-z0-9._-])"
                ));
            }
            None => {
                let short: String = git.commit.chars().take(12).collect();
                format!("{}-{short}", utc::compact(started_secs))
            }
        };
        Ok(Context {
            reports,
            run,
            class,
            host: Host { os, arch, label },
            git,
            started_secs,
            started: Instant::now(),
        })
    }

    /// A report for a registered test, stamped with this context.
    pub fn report(
        &self,
        test_id: &str,
        dataset: Option<Dataset>,
        metrics: Vec<Metric>,
        notes: Vec<String>,
    ) -> Result<Report, String> {
        let reg = registry::lookup(test_id)?;
        Ok(Report {
            test_id: test_id.into(),
            run: self.run.clone(),
            commit: self.git.commit.clone(),
            dirty: self.git.dirty,
            host: self.host.clone(),
            class: self.class,
            required: reg.required,
            dataset,
            metrics,
            notes,
            started_utc: utc::rfc3339(self.started_secs),
            duration_ms: u64::try_from(self.started.elapsed().as_millis()).unwrap_or(u64::MAX),
        })
    }

    /// Prints the summary and writes the report if a root is configured.
    /// Returns whether every judged metric held (independent of class).
    pub fn finish(&self, report: &Report) -> Result<bool, String> {
        println!("{}", report.summary());
        if let Some(root) = &self.reports {
            let p = report.write(root)?;
            println!("report: {}", p.display());
        }
        Ok(!super::any_metric_fails(&report.metrics) && report.outcome().0 != super::Outcome::Fail)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    struct MapEnv(BTreeMap<&'static str, &'static str>);
    impl Env for MapEnv {
        fn get(&self, key: &str) -> Option<String> {
            self.0.get(key).map(|v| (*v).to_owned())
        }
    }

    fn env(pairs: &[(&'static str, &'static str)]) -> MapEnv {
        MapEnv(pairs.iter().copied().collect())
    }

    #[test]
    fn default_class_is_developer_off_actions_and_ci_on_actions() {
        assert_eq!(
            evidence_class(&env(&[]), "macos", "aarch64"),
            Ok(EvidenceClass::Developer)
        );
        assert_eq!(
            evidence_class(&env(&[]), "linux", "x86_64"),
            Ok(EvidenceClass::Developer)
        );
        assert_eq!(
            evidence_class(&env(&[("GITHUB_ACTIONS", "true")]), "linux", "x86_64"),
            Ok(EvidenceClass::Ci)
        );
    }

    #[test]
    fn impossible_claims_are_refused() {
        assert!(
            evidence_class(&env(&[("NOTELE_EVIDENCE", "target")]), "macos", "aarch64").is_err()
        );
        assert!(evidence_class(&env(&[("NOTELE_EVIDENCE", "hil")]), "linux", "aarch64").is_err());
        assert!(evidence_class(&env(&[("NOTELE_EVIDENCE", "ci")]), "macos", "aarch64").is_err());
        assert!(evidence_class(&env(&[("NOTELE_EVIDENCE", "bogus")]), "linux", "x86_64").is_err());
        assert_eq!(
            evidence_class(&env(&[("NOTELE_EVIDENCE", "target")]), "linux", "x86_64"),
            Ok(EvidenceClass::Target)
        );
    }

    #[test]
    fn reports_use_the_registered_class() {
        let ctx = Context::from_env(&env(&[("NOTELE_RUN", "unit")])).unwrap();
        let r = ctx
            .report(
                "T-CRATES",
                None,
                vec![Metric::judged("x", 0.0, "", super::super::Op::Le, 0.0)],
                vec![],
            )
            .unwrap();
        assert_eq!(r.required, registry::lookup("T-CRATES").unwrap().required);
        assert_eq!(r.run, "unit");
        assert!(ctx.report("T-UNREGISTERED", None, vec![], vec![]).is_err());
        assert!(Context::from_env(&env(&[("NOTELE_RUN", "a/b")])).is_err());
    }
}
