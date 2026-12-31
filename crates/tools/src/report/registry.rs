//! The registry of implemented acceptance tests that write reports
//! (docs/ACCEPTANCE.md §1). The required evidence class of a test lives here
//! and only here: a report's `required` field must equal it, so a writer
//! cannot lower its own bar. A test id that is not registered cannot write
//! a report.
//!
//! Every entry with `in_ci` set must have a report from every
//! `scripts/ci-local.sh` run; `report verify` fails the gate otherwise
//! (T-REPORT). Cards that build a test from docs/ACCEPTANCE.md add its
//! entry here in the same PR.

use super::EvidenceClass::{self, Ci};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Registered {
    /// Test id from docs/ACCEPTANCE.md, with an optional `.part`.
    pub id: &'static str,
    /// Lowest evidence class that can pass it (SPEC §17.3).
    pub required: EvidenceClass,
    /// Runs on every CI push (`scripts/ci-local.sh`).
    pub in_ci: bool,
    /// The command that produces the report.
    pub command: &'static str,
}

/// docs/ACCEPTANCE.md §9 requires CI evidence for every process check, so a
/// run on a developer host records its values and reports `not-run`; the
/// command still exits 1 when a value fails (`report::any_metric_fails`).
pub const REGISTRY: &[Registered] = &[
    Registered {
        id: "T-HYGIENE",
        required: Ci,
        in_ci: true,
        command: "bash scripts/check-hygiene.sh (reported by scripts/ci-local.sh)",
    },
    Registered {
        id: "T-CRATES",
        required: Ci,
        in_ci: true,
        command: "cargo run -p notele-tools -- lint-crates",
    },
    Registered {
        id: "T-LICENCE",
        required: Ci,
        in_ci: true,
        command: "cargo run -p notele-tools -- lint-licences",
    },
    Registered {
        id: "T-CONV.static",
        required: Ci,
        in_ci: true,
        command: "cargo run -p notele-tools -- lint-types",
    },
    Registered {
        id: "T-CONV.maths",
        required: Ci,
        in_ci: true,
        command: "cargo run -p notele-tools -- conv",
    },
    Registered {
        id: "T-ONE-ENGINE.lint-sport",
        required: Ci,
        in_ci: true,
        command: "cargo run -p notele-tools -- lint-sport",
    },
    Registered {
        id: "T-CONV.gpu",
        required: Ci,
        in_ci: true,
        command: "cargo run -p notele-tools -- render-check",
    },
    // T-CONV arcs row (card M2-08, docs/ACCEPTANCE.md §10.3): a ring and a
    // partial arc per pose, GPU against f64 and chord error against the
    // outer edge, inner edge and centre line. scripts/ci-local.sh runs
    // `render-check --arcs`.
    Registered {
        id: "T-CONV.gpu-arcs",
        required: Ci,
        in_ci: true,
        command: "cargo run -p notele-tools -- render-check --arcs",
    },
    // Supplementary to T-SYNLINE (D-024): drawn stripes against their
    // analytic f64 edges, independent of the generator. It was the
    // stand-in until card M1-05 registered T-SYNLINE itself.
    Registered {
        id: "T-SYNLINE.analytic",
        required: Ci,
        in_ci: true,
        command: "cargo run -p notele-tools -- render-check",
    },
    // T-SYNLINE proper (card M1-05): every frame of a SYN-P1 suite; CI runs
    // it on the reduced set (`synth suite SYN-P1 --set ci`) with lavapipe.
    Registered {
        id: "T-SYNLINE",
        required: Ci,
        in_ci: true,
        command: "cargo run -p notele-tools --release -- eval synline <SYN-P1 dir>",
    },
    // Card M2-06 (D-026): the file backend's boundaries, including the D-012
    // end-of-stream case. Needs GStreamer and the FFmpeg CLI; CI installs
    // both (`bootstrap.sh --ci`) and `ci-local.sh --require-gstreamer
    // --require-ffmpeg` fails without them. A developer host without them
    // gets a not-run report from ci-local.sh.
    Registered {
        id: "T-FILEIO",
        required: Ci,
        in_ci: true,
        command: "cargo run -p notele-tools --release --features fileio -- eval fileio",
    },
    // T-MATTE (card M2-04, D-027): the GPU colour keyer against the exact
    // occluder mattes of SYN-OCCL inside the graphics footprint; CI runs it
    // on the reduced set's SYN-OCCL clip with lavapipe.
    Registered {
        id: "T-MATTE",
        required: Ci,
        in_ci: true,
        command: "cargo run -p notele-tools --release -- eval matte <dir>",
    },
    // T-PASS (card M2-05): the offline compositor on a synthetic clip, both
    // frame layouts mixed every frame: nothing changed under zero alpha or
    // outside the stored tiles, every output code legal, V210 equal to
    // Planar16 (the tile-edge case), the GPU layer against the CPU
    // reference. CI runs it on the reduced set's SYN-OCCL clip with lavapipe.
    Registered {
        id: "T-PASS",
        required: Ci,
        in_ci: true,
        command: "cargo run -p notele-tools --release -- composite <clip dir> --out <file.mov>",
    },
    // T-LOGO (card M2-12): image-filled areas from a graphics file on court
    // poses, the texel the GPU sampled at every pixel against the f64
    // reference (ACCEPTANCE §10.4 a); refusals reported. CI runs it on the
    // committed data/graphics/bb-test.toml with lavapipe.
    Registered {
        id: "T-LOGO",
        required: Ci,
        in_ci: true,
        command: "cargo run -p notele-tools --release -- eval logo --sport data/sports/basketball.toml --preset ncaa --graphics data/graphics/bb-test.toml",
    },
    // T-PLANE (card MB-01): graphics on surface planes (walls, slopes,
    // raised level faces) on seeded far long-lens and near-high poses: GPU
    // texels against the f64 ray-plane reference, edges, fiducials, chords,
    // the back side never drawn, an off-plane graphic refused at load. CI
    // runs the reduced set on data/sports/toy.toml with lavapipe.
    Registered {
        id: "T-PLANE",
        required: Ci,
        in_ci: true,
        command: "cargo run -p notele-tools --release -- eval plane --sport data/sports/toy.toml",
    },
    // T-IPC (card M4-01, D-033): torn reads detected and discarded under a
    // stress writer, version mismatch refused, no producer blocked by a
    // stalled reader or peer. The stress tests write their metrics and
    // scripts/ci-local.sh emits the report from them.
    Registered {
        id: "T-IPC",
        required: Ci,
        in_ci: true,
        command: "cargo test -p notele-ipc --release -- --ignored --test-threads=1 stress (reported by scripts/ci-local.sh)",
    },
    // T-LAYER (card M4-04): layer deadline behaviour, the render process
    // against the real video core in RealTime. Target evidence; a developer
    // run records its values and reports not-run. Not in CI (it needs the
    // SYN-BB suite on disk and a GPU, and the CI runner's timing is not the
    // evidence).
    Registered {
        id: "T-LAYER",
        required: EvidenceClass::Target,
        in_ci: false,
        command: "cargo run -p notele-tools --release -- bench layer --inject-delays --pose fixed",
    },
];

pub fn lookup(id: &str) -> Result<&'static Registered, String> {
    REGISTRY.iter().find(|r| r.id == id).ok_or_else(|| {
        format!("test id '{id}' is not registered in crates/tools/src/report/registry.rs")
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registry_ids_are_valid_and_unique() {
        let mut seen = std::collections::BTreeSet::new();
        for r in REGISTRY {
            assert!(super::super::valid_test_id(r.id), "{}", r.id);
            assert!(seen.insert(r.id), "duplicate {}", r.id);
        }
    }

    #[test]
    fn unregistered_ids_are_refused() {
        assert!(lookup("T-CRATES").is_ok());
        assert!(lookup("T-NOPE").is_err());
    }

    /// Every registered id exists in docs/ACCEPTANCE.md (the part before
    /// any `.part`), so the registry cannot invent tests.
    #[test]
    fn registry_ids_exist_in_acceptance() {
        let root = crate::workspace::root().unwrap();
        let text = std::fs::read_to_string(root.join("docs/ACCEPTANCE.md")).unwrap();
        for r in REGISTRY {
            let main = r.id.split('.').next().unwrap();
            assert!(text.contains(main), "{main} not in docs/ACCEPTANCE.md");
        }
    }
}
