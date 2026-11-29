//! `lint-types` (docs/ACCEPTANCE.md T-CONV, static part; docs/SPEC.md §4,
//! §16): no crate other than `notele-core` defines a camera, pose, point,
//! lens or projection type, or redefines a type name that `notele-core`
//! exports.
//!
//! A definition is `struct`, `enum`, `union`, `trait` or `type` followed by
//! a name, anywhere in a crate's tracked Rust files, test code included (a
//! test double of a camera is still a second camera type). Names are split
//! into words (`ScreenPoint` -> screen, point), so `Checkpoint` or
//! `PointerState` do not match.

use crate::report::{Metric, Op};
use crate::rustsrc::{Token, lex, test_mask, words};
use crate::workspace;
use std::collections::BTreeSet;

/// Words that make a type name a geometry type owned by `notele-core`.
pub const OWNED_WORDS: &[&str] = &[
    "camera",
    "cameras",
    "pose",
    "poses",
    "point",
    "points",
    "lens",
    "lenses",
    "projection",
    "projections",
    "projector",
    "intrinsics",
    "extrinsics",
    "distortion",
    "homography",
];

const DEF_KEYWORDS: &[&str] = &["struct", "enum", "union", "trait", "type"];

/// Type definitions in a file: (name, line, under `#[cfg(test)]`).
pub fn definitions(src: &str) -> Vec<(String, usize, bool)> {
    let toks: Vec<Token> = lex(src);
    let mask = test_mask(&toks);
    let mut out = Vec::new();
    for (i, t) in toks.iter().enumerate() {
        let Some(kw) = t.ident() else { continue };
        if !DEF_KEYWORDS.contains(&kw) {
            continue;
        }
        // Associated types (`type Output = ...;` in an impl) are not
        // excluded on purpose: an associated type named `Point` is still a
        // second point type.
        if let Some(name) = toks.get(i + 1).and_then(Token::ident)
            && name.chars().next().is_some_and(char::is_uppercase)
        {
            out.push((name.to_owned(), toks[i + 1].line, mask[i]));
        }
    }
    out
}

/// Public type names exported by `notele-core` (outside test code).
pub fn core_names(sources: &[(String, String)]) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    for (_, src) in sources {
        let toks = lex(src);
        let mask = test_mask(&toks);
        for i in 0..toks.len() {
            if mask[i]
                || !toks[i].is_ident("pub")
                || toks.get(i + 1).is_some_and(|t| t.is_punct('('))
            {
                continue;
            }
            let kw = toks.get(i + 1).and_then(Token::ident);
            if kw.is_some_and(|k| DEF_KEYWORDS.contains(&k))
                && let Some(name) = toks.get(i + 2).and_then(Token::ident)
            {
                out.insert(name.to_owned());
            }
        }
    }
    out
}

/// Why a type name defined outside core is not allowed, if it is not.
pub fn owned_reason(name: &str, core: &BTreeSet<String>) -> Option<String> {
    if core.contains(name) {
        return Some("redefines a type exported by notele-core".into());
    }
    let w = words(name);
    w.iter()
        .find(|x| OWNED_WORDS.contains(&x.as_str()))
        .map(|x| format!("a '{x}' type belongs in notele-core (docs/SPEC.md §4)"))
}

/// Checks one non-core crate's files.
pub fn check(crate_name: &str, files: &[(String, String)], core: &BTreeSet<String>) -> Vec<String> {
    let mut out = Vec::new();
    for (path, src) in files {
        for (name, line, in_test) in definitions(src) {
            if let Some(why) = owned_reason(&name, core) {
                let t = if in_test { " (test code)" } else { "" };
                out.push(format!(
                    "{path}:{line}: {crate_name} defines {name}{t}: {why}"
                ));
            }
        }
    }
    out
}

fn read(root: &std::path::Path, files: &[String]) -> Result<Vec<(String, String)>, String> {
    files
        .iter()
        .map(|f| {
            std::fs::read_to_string(root.join(f))
                .map(|s| (f.clone(), s))
                .map_err(|e| format!("{f}: {e}"))
        })
        .collect()
}

pub fn main(args: &[String]) -> Result<bool, String> {
    super::no_args("lint-types", args)?;
    let root = workspace::root()?;
    let crates = workspace::crate_dirs(&root)?;
    let core = crates
        .iter()
        .find(|c| c.name == "notele-core")
        .ok_or("crates/core not found")?;
    let core_src: Vec<(String, String)> = read(
        &root,
        &core
            .rust_files
            .iter()
            .filter(|f| !workspace::is_test_path(f))
            .cloned()
            .collect::<Vec<_>>(),
    )?;
    let names = core_names(&core_src);
    let mut violations = Vec::new();
    let mut files = 0usize;
    for c in crates.iter().filter(|c| c.name != "notele-core") {
        let src = read(&root, &c.rust_files)?;
        files += src.len();
        violations.extend(check(&c.name, &src, &names));
    }
    let metrics = vec![
        Metric::judged(
            "foreign_geometry_types",
            violations.len() as f64,
            "count",
            Op::Le,
            0.0,
        ),
        Metric::info("core_type_names", names.len() as f64, "count"),
        Metric::info("files_scanned", files as f64, "count"),
    ];
    super::finish(
        "T-CONV.static",
        &violations,
        metrics,
        "workspace-rust-sources",
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn core() -> BTreeSet<String> {
        core_names(&[(
            "core.rs".into(),
            "pub struct FieldModel;\npub enum GateState {}\npub(crate) struct Hidden;\npub trait Surface {}\n#[cfg(test)]\nmod t { pub struct Fixture; }".into(),
        )])
    }

    #[test]
    fn core_names_are_public_non_test_definitions() {
        let c = core();
        assert_eq!(
            c,
            ["FieldModel", "GateState", "Surface"]
                .iter()
                .map(|s| (*s).to_owned())
                .collect()
        );
    }

    #[test]
    fn geometry_words_and_core_names_are_flagged() {
        let src = "struct RenderCamera;\npub enum PoseKind {}\ntype ScreenPoint = (f64, f64);\ntrait Projector {}\nstruct FieldModel;\nstruct Checkpoint;\nstruct PointerState;\nstruct Vertex;\n// struct CommentCamera;\nconst S: &str = \"struct StrCamera\";\n#[cfg(test)]\nmod t { struct FakeLens; }";
        let v = check("notele-render", &[("r.rs".into(), src.into())], &core());
        let got: Vec<&str> = v
            .iter()
            .map(|m| m.split_whitespace().nth(3).unwrap().trim_end_matches(':'))
            .collect();
        assert_eq!(
            got,
            vec![
                "RenderCamera",
                "PoseKind",
                "ScreenPoint",
                "Projector",
                "FieldModel",
                "FakeLens"
            ],
            "{v:#?}"
        );
        assert!(v[5].contains("(test code)"));
        assert!(v[4].contains("redefines a type exported by notele-core"));
    }

    #[test]
    fn lowercase_after_keyword_is_not_a_definition() {
        // `type` as a field name via raw identifier, and macro fragments.
        assert!(
            definitions("let r#type = 1; macro_rules! m { ($t:ty) => { struct $t; } }").is_empty()
        );
    }
}
