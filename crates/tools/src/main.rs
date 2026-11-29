//! `notele-tools`: offline tools (synthetic generator, annotator, benchmarks).
//!
//! SKELETON ONLY. This binary does nothing yet and nothing in it is done.
//! TODO(docs/SPEC.md, docs/PLAN.md): the synthetic generator and annotator are
//! Phase 1 M1 work, specified in `docs/SPEC.md` first.

use std::process::ExitCode;

/// Exit status of the skeleton: "not implemented", so no script mistakes it for
/// a working tool.
const EXIT_NOT_IMPLEMENTED: u8 = 2;

fn notice() -> String {
    format!(
        "{} {}: skeleton only, no functionality yet (see docs/PLAN.md)",
        env!("CARGO_PKG_NAME"),
        env!("CARGO_PKG_VERSION")
    )
}

fn main() -> ExitCode {
    eprintln!("{}", notice());
    ExitCode::from(EXIT_NOT_IMPLEMENTED)
}

#[cfg(test)]
mod tests {
    #[test]
    fn notice_names_the_crate_and_says_skeleton() {
        let n = super::notice();
        assert!(n.starts_with("notele-tools "));
        assert!(n.contains("skeleton only"));
    }
}
