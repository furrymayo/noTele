//! `lint-licences` (docs/ACCEPTANCE.md T-LICENCE; docs/PLAN.md "Dependency
//! and licence gate"; brief §2.8).
//!
//! 1. Every third-party package in `Cargo.lock` (any version) has a row in a
//!    `## Rust crates` table of `THIRD_PARTY.md` naming that exact version.
//! 2. The row's licence equals the licence the crate declares (`cargo
//!    metadata`), and that expression is satisfiable with the allowed set
//!    (`spdx::ALLOWED`). A crate that declares no SPDX licence fails.
//! 3. No row names a package that is not in `Cargo.lock` (stale rows).
//! 4. Rows under `## Models and datasets` carry an allowed SPDX licence.
//! 5. Nothing on the "do not use" list (`DENIED`) appears as a crate in
//!    `Cargo.lock` or as an item in any table outside the `Flagged` and
//!    `Historical` sections.
//! 6. Every tracked file under `testdata/fixtures/` or `assets/` is named in
//!    `THIRD_PARTY.md`.

use super::markdown::{self, Row, plain};
use super::spdx;
use crate::report::{Metric, Op};
use crate::workspace;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

/// The "do not use" list of docs/PLAN.md and docs/SPEC.md §18, as
/// lower-case names with spaces, `-` and `_` removed; matched as substrings
/// of a package or item name normalised the same way.
pub const DENIED: &[&str] = &[
    "slint",
    "ndisdksys",
    "ntv2gst",
    "broadtrack",
    "pnlcalib",
    "nobellsjustwhistles",
    "sngamestate",
    "ultralytics",
    "fulbo",
    "robustvideomatting",
    "sportsfieldrelease",
    "soccernet",
    "sportsmot",
    "deepsportradar",
    "cityscapes",
    "kaggle",
];

fn squash(s: &str) -> String {
    s.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

pub fn denied(name: &str) -> Option<&'static str> {
    let n = squash(name);
    DENIED.iter().copied().find(|d| n.contains(d))
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct LockPkg {
    pub name: String,
    pub version: String,
    pub third_party: bool,
}

/// The `[[package]]` entries of a `Cargo.lock`.
pub fn parse_lock(text: &str) -> Vec<LockPkg> {
    let mut out = Vec::new();
    let mut cur: Option<LockPkg> = None;
    for l in text.lines() {
        let t = l.trim();
        if t.starts_with('[') {
            if let Some(p) = cur.take() {
                out.push(p);
            }
            if t == "[[package]]" {
                cur = Some(LockPkg {
                    name: String::new(),
                    version: String::new(),
                    third_party: false,
                });
            }
            continue;
        }
        let Some(p) = cur.as_mut() else { continue };
        let Some((k, v)) = t.split_once('=') else {
            continue;
        };
        let v = v.trim().trim_matches('"').to_owned();
        match k.trim() {
            "name" => p.name = v,
            "version" => p.version = v,
            "source" => p.third_party = true,
            _ => {}
        }
    }
    if let Some(p) = cur {
        out.push(p);
    }
    out
}

/// Declared licence per (name, version) of every non-workspace package.
pub fn metadata_licences(meta: &Value) -> BTreeMap<(String, String), Option<String>> {
    let mut out = BTreeMap::new();
    for p in meta["packages"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or(&[])
    {
        if p["source"].is_null() {
            continue;
        }
        let key = (
            p["name"].as_str().unwrap_or("").to_owned(),
            p["version"].as_str().unwrap_or("").to_owned(),
        );
        out.insert(key, p["license"].as_str().map(str::to_owned));
    }
    out
}

fn skipped(section: &str) -> bool {
    section.contains("Flagged") || section.starts_with("Historical")
}

pub struct Inputs<'a> {
    pub lock: &'a [LockPkg],
    pub licences: &'a BTreeMap<(String, String), Option<String>>,
    pub third_party_md: &'a str,
    pub tracked: &'a [String],
}

#[derive(Debug, Default)]
pub struct Findings {
    /// (metric name, messages).
    pub by_rule: BTreeMap<&'static str, Vec<String>>,
    pub unlisted: Vec<LockPkg>,
}

impl Findings {
    fn add(&mut self, rule: &'static str, msg: String) {
        self.by_rule.entry(rule).or_default().push(msg);
    }
    pub fn count(&self, rule: &str) -> usize {
        self.by_rule.get(rule).map_or(0, Vec::len)
    }
    pub fn all(&self) -> Vec<String> {
        self.by_rule.values().flatten().cloned().collect()
    }
}

pub const RULES: &[&str] = &[
    "unlisted_packages",
    "licence_mismatches",
    "disallowed_licences",
    "stale_rows",
    "bad_model_rows",
    "denied_names",
    "unlisted_fixtures",
];

pub fn check(inp: &Inputs<'_>) -> Findings {
    let mut f = Findings::default();
    for r in RULES {
        f.by_rule.entry(r).or_default();
    }
    let rows = markdown::tables(inp.third_party_md);
    let crate_rows: Vec<&Row> = rows
        .iter()
        .filter(|r| r.section.starts_with("Rust crates"))
        .collect();
    // (name, version) -> (row line, licence cell)
    let mut listed: BTreeMap<(String, String), (usize, String)> = BTreeMap::new();
    for r in &crate_rows {
        let (Some(name), Some(ver)) = (r.get(&["Crate"]), r.get(&["Version", "Pinned version"]))
        else {
            continue;
        };
        let lic = plain(r.get(&["Licence", "License"]).unwrap_or(""));
        for v in ver.split(',') {
            listed.insert((plain(name), plain(v)), (r.line, lic.clone()));
        }
    }
    let third: Vec<&LockPkg> = inp.lock.iter().filter(|p| p.third_party).collect();
    for p in &third {
        if let Some(d) = denied(&p.name) {
            f.add(
                "denied_names",
                format!(
                    "Cargo.lock: crate {} matches the do-not-use list ('{d}')",
                    p.name
                ),
            );
        }
        let key = (p.name.clone(), p.version.clone());
        let declared = inp.licences.get(&key).cloned().flatten();
        match (listed.get(&key), declared) {
            (None, _) => {
                f.add(
                    "unlisted_packages",
                    format!(
                        "Cargo.lock: {} {} has no row in THIRD_PARTY.md",
                        p.name, p.version
                    ),
                );
                f.unlisted.push((*p).clone());
            }
            (Some(_), None) => f.add(
                "disallowed_licences",
                format!(
                    "{} {}: declares no SPDX licence (license-file only); needs a manual review",
                    p.name, p.version
                ),
            ),
            (Some((line, cell)), Some(decl)) => {
                if spdx::normalise(cell) != spdx::normalise(&decl) {
                    f.add(
                        "licence_mismatches",
                        format!("THIRD_PARTY.md:{line}: {} {} lists '{cell}' but the crate declares '{decl}'", p.name, p.version),
                    );
                }
                if let Err(e) = spdx::check(&decl) {
                    f.add(
                        "disallowed_licences",
                        format!("{} {}: {e}", p.name, p.version),
                    );
                }
            }
        }
    }
    let in_lock: BTreeSet<(String, String)> = third
        .iter()
        .map(|p| (p.name.clone(), p.version.clone()))
        .collect();
    for (key, (line, _)) in &listed {
        if !in_lock.contains(key) {
            f.add(
                "stale_rows",
                format!(
                    "THIRD_PARTY.md:{line}: {} {} is not in Cargo.lock",
                    key.0, key.1
                ),
            );
        }
    }
    for r in rows
        .iter()
        .filter(|r| r.section.starts_with("Models and datasets"))
    {
        let item = r.cells.first().map(|(_, v)| plain(v)).unwrap_or_default();
        let lic = plain(r.get(&["Licence", "License"]).unwrap_or(""));
        if let Err(e) = spdx::check(&lic) {
            f.add(
                "bad_model_rows",
                format!("THIRD_PARTY.md:{}: {item}: {e}", r.line),
            );
        }
    }
    for r in rows.iter().filter(|r| !skipped(&r.section)) {
        let item = r.cells.first().map(|(_, v)| plain(v)).unwrap_or_default();
        if let Some(d) = denied(&item) {
            f.add(
                "denied_names",
                format!(
                    "THIRD_PARTY.md:{}: '{item}' matches the do-not-use list ('{d}')",
                    r.line
                ),
            );
        }
    }
    for t in inp.tracked {
        if !(t.starts_with("testdata/fixtures/") || t.starts_with("assets/")) {
            continue;
        }
        let base = t.rsplit('/').next().unwrap_or(t);
        if !inp.third_party_md.contains(base) {
            f.add(
                "unlisted_fixtures",
                format!("{t}: not named in THIRD_PARTY.md"),
            );
        }
    }
    f
}

pub fn main(args: &[String]) -> Result<bool, String> {
    let print_rows = match args.first().map(String::as_str) {
        None => false,
        Some("--print-rows") => true,
        Some(a) => return Err(format!("lint-licences: unexpected argument '{a}'")),
    };
    let root = workspace::root()?;
    let lock_text =
        std::fs::read_to_string(root.join("Cargo.lock")).map_err(|e| format!("Cargo.lock: {e}"))?;
    let md = std::fs::read_to_string(root.join("THIRD_PARTY.md"))
        .map_err(|e| format!("THIRD_PARTY.md: {e}"))?;
    let meta = workspace::cargo_metadata(&root)?;
    let lock = parse_lock(&lock_text);
    let licences = metadata_licences(&meta);
    let tracked = workspace::tracked_files(&root);
    let f = check(&Inputs {
        lock: &lock,
        licences: &licences,
        third_party_md: &md,
        tracked: &tracked,
    });
    if print_rows {
        for p in &f.unlisted {
            let lic = licences
                .get(&(p.name.clone(), p.version.clone()))
                .cloned()
                .flatten()
                .unwrap_or_default();
            println!("| `{}` | {} | {} | | | |", p.name, p.version, lic);
        }
    }
    let mut metrics: Vec<Metric> = RULES
        .iter()
        .map(|r| Metric::judged(r, f.count(r) as f64, "count", Op::Le, 0.0))
        .collect();
    metrics.push(Metric::info(
        "lock_third_party_packages",
        lock.iter().filter(|p| p.third_party).count() as f64,
        "count",
    ));
    super::finish(
        "T-LICENCE",
        &f.all(),
        metrics,
        "cargo-lock-and-third-party-md",
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const LOCK: &str = r#"version = 4

[[package]]
name = "notele-core"
version = "0.0.0"

[[package]]
name = "serde_json"
version = "1.0.154"
source = "registry+https://github.com/rust-lang/crates.io-index"
checksum = "00"
dependencies = [
 "itoa",
]

[[package]]
name = "itoa"
version = "1.0.19"
source = "registry+https://github.com/rust-lang/crates.io-index"
"#;

    const MD: &str = "# Third-party\n## Rust crates (linked into the build)\n\n| Crate | Pinned version | Licence | Why |\n|---|---|---|---|\n| `serde_json` | =1.0.154 | MIT OR Apache-2.0 | json |\n| `itoa` | 1.0.19 | MIT OR Apache-2.0 | transitive |\n\n## Models and datasets\n\n| Model or dataset | Licence |\n|---|---|\n| `tiny.onnx` | MIT OR Apache-2.0 |\n\n## Flagged: not adopted\n\n| Item | Terms |\n|---|---|\n| Slint | GPL |\n";

    fn lic(pairs: &[(&str, &str, Option<&str>)]) -> BTreeMap<(String, String), Option<String>> {
        pairs
            .iter()
            .map(|(n, v, l)| (((*n).into(), (*v).into()), l.map(str::to_owned)))
            .collect()
    }

    fn good_lic() -> BTreeMap<(String, String), Option<String>> {
        lic(&[
            ("serde_json", "1.0.154", Some("MIT OR Apache-2.0")),
            ("itoa", "1.0.19", Some("MIT/Apache-2.0")),
        ])
    }

    fn run(
        lock: &str,
        md: &str,
        l: &BTreeMap<(String, String), Option<String>>,
        tracked: &[&str],
    ) -> Findings {
        let lock = parse_lock(lock);
        let tracked: Vec<String> = tracked.iter().map(|s| (*s).to_owned()).collect();
        check(&Inputs {
            lock: &lock,
            licences: l,
            third_party_md: md,
            tracked: &tracked,
        })
    }

    #[test]
    fn lock_parsing() {
        let p = parse_lock(LOCK);
        assert_eq!(p.len(), 3);
        assert!(!p[0].third_party && p[1].third_party);
        assert_eq!(
            (p[1].name.as_str(), p[1].version.as_str()),
            ("serde_json", "1.0.154")
        );
    }

    #[test]
    fn a_complete_listing_is_clean() {
        let f = run(
            LOCK,
            MD,
            &good_lic(),
            &["testdata/fixtures/models/tiny.onnx", "crates/x.rs"],
        );
        assert!(f.all().is_empty(), "{:#?}", f.all());
    }

    #[test]
    fn unlisted_stale_and_mismatched_rows() {
        let md = MD
            .replace("| `itoa` | 1.0.19 |", "| `itoa` | 1.0.18 |")
            .replace("MIT OR Apache-2.0 | json", "MIT | json");
        let f = run(LOCK, &md, &good_lic(), &[]);
        assert_eq!(f.count("unlisted_packages"), 1);
        assert_eq!(f.count("stale_rows"), 1);
        assert_eq!(f.count("licence_mismatches"), 1);
        assert_eq!(f.unlisted[0].name, "itoa");
    }

    #[test]
    fn disallowed_and_missing_licences() {
        let l = lic(&[
            ("serde_json", "1.0.154", Some("GPL-3.0-only")),
            ("itoa", "1.0.19", None),
        ]);
        let md = MD.replace("MIT OR Apache-2.0 | json", "GPL-3.0-only | json");
        let f = run(LOCK, &md, &l, &[]);
        assert_eq!(f.count("disallowed_licences"), 2, "{:#?}", f.all());
        assert_eq!(f.count("licence_mismatches"), 0);
    }

    #[test]
    fn denied_names_in_lock_and_tables_but_not_in_flagged() {
        let lock = format!(
            "{LOCK}\n[[package]]\nname = \"slint\"\nversion = \"1.0.0\"\nsource = \"registry+x\"\n"
        );
        let md = format!(
            "{}\n## Models and datasets (again)\n\n| Item | Licence |\n|---|---|\n| SoccerNet-trained weights | MIT |\n",
            MD.replace("| `itoa` |", "| `slint` | 1.0.0 | MIT | x |\n| `itoa` |")
        );
        let l = {
            let mut l = good_lic();
            l.insert(("slint".into(), "1.0.0".into()), Some("MIT".into()));
            l
        };
        let f = run(&lock, &md, &l, &[]);
        // slint in Cargo.lock and in the crates table; SoccerNet in a table.
        // The Flagged section's "Slint" row is not counted.
        assert_eq!(f.count("denied_names"), 3, "{:#?}", f.all());
    }

    #[test]
    fn model_rows_and_fixtures() {
        let md = MD.replace(
            "| `tiny.onnx` | MIT OR Apache-2.0 |",
            "| `tiny.onnx` | CC-BY-NC-4.0 |",
        );
        let f = run(
            LOCK,
            &md,
            &good_lic(),
            &["testdata/fixtures/models/tiny.onnx", "assets/logo.svg"],
        );
        assert_eq!(f.count("bad_model_rows"), 1);
        assert_eq!(f.count("unlisted_fixtures"), 1);
        assert!(f.all().iter().any(|m| m.starts_with("assets/logo.svg")));
    }

    #[test]
    fn denied_matching() {
        assert_eq!(denied("Robust Video Matting"), Some("robustvideomatting"));
        assert_eq!(denied("ndi-sdk-sys"), Some("ndisdksys"));
        assert_eq!(denied("serde"), None);
    }
}
