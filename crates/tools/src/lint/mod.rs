//! Workspace gates (docs/SPEC.md §16, docs/ACCEPTANCE.md T-CRATES,
//! T-CONV static part, T-ONE-ENGINE static part, T-LICENCE).
//!
//! Each lint is a pure function over parsed inputs (unit-tested with
//! fixtures, including a deliberately forbidden edge) plus a thin `main`
//! that reads this workspace, prints every violation, and writes a report.

pub mod crates;
pub mod licences;
pub mod markdown;
pub mod spdx;
pub mod sport;
pub mod types;

use crate::report::context::{Context, ProcessEnv};
use crate::report::{Dataset, Metric};

/// Prints violations, builds and writes the report; true when clean.
pub fn finish(
    test_id: &str,
    violations: &[String],
    metrics: Vec<Metric>,
    dataset_id: &str,
) -> Result<bool, String> {
    finish_noted(test_id, violations, metrics, dataset_id, Vec::new())
}

/// [`finish`] with extra report notes (for example the GPU adapter).
pub fn finish_noted(
    test_id: &str,
    violations: &[String],
    metrics: Vec<Metric>,
    dataset_id: &str,
    extra_notes: Vec<String>,
) -> Result<bool, String> {
    for v in violations {
        eprintln!("{test_id}: {v}");
    }
    let ctx = Context::from_env(&ProcessEnv)?;
    let dataset = Dataset {
        id: dataset_id.into(),
        checksum: ctx.git.tree.clone(),
    };
    let mut notes = if ctx.git.dirty {
        vec!["working tree differs from the commit: the checksum is marked +dirty".into()]
    } else {
        vec![]
    };
    notes.extend(extra_notes);
    let report = ctx.report(test_id, Some(dataset), metrics, notes)?;
    ctx.finish(&report)
}

/// Refuses arguments for lints that take none.
pub fn no_args(cmd: &str, args: &[String]) -> Result<(), String> {
    match args.first() {
        Some(a) => Err(format!("{cmd}: unexpected argument '{a}'")),
        None => Ok(()),
    }
}
