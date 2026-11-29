//! `lint-crates` (T-CRATES, docs/SPEC.md §16).
//!
//! 1. Every edge between workspace crates (normal, build and dev) is in the
//!    SPEC §16 table; a workspace crate missing from the table is itself a
//!    violation, so a new crate needs a SPEC change first.
//! 2. Nothing reachable from `notele-engine` over normal and build edges,
//!    through any crate, is `notele-vision`, `notele-matte`, `notele-render`
//!    or a GPU or ML crate (`wgpu`, `ort`, ...). Dev-only edges do not link
//!    into the engine and are not followed.
//! 3. `notele-core`'s public items name no type from its third-party
//!    dependencies (text check over the lexed source; limits in `rustsrc`).

use crate::report::{Metric, Op};
use crate::rustsrc::{Tok, Token, lex, matching_close, test_mask};
use crate::workspace;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet, VecDeque};

/// SPEC §16 "May depend on" (workspace crates only). `None` = any.
pub const ALLOWED: &[(&str, Option<&[&str]>)] = &[
    ("notele-core", Some(&[])),
    ("notele-ipc", Some(&["notele-core"])),
    ("notele-io", Some(&["notele-core"])),
    (
        "notele-engine",
        Some(&["notele-core", "notele-ipc", "notele-io"]),
    ),
    ("notele-vision", Some(&["notele-core", "notele-ipc"])),
    ("notele-matte", Some(&["notele-core"])),
    (
        "notele-render",
        Some(&["notele-core", "notele-ipc", "notele-matte"]),
    ),
    ("notele-api", Some(&["notele-core", "notele-ipc"])),
    (
        "notele-app",
        Some(&["notele-core", "notele-api", "notele-ipc"]),
    ),
    ("notele-tools", None),
];

/// The crate that must stay GPU-free and analysis-free (SPEC §3.2, §16).
pub const ENGINE: &str = "notele-engine";

/// Workspace crates `notele-engine` must never reach.
pub const ENGINE_FORBIDDEN_WORKSPACE: &[&str] = &["notele-vision", "notele-matte", "notele-render"];

/// GPU and ML crate families `notele-engine` must never reach: a package
/// matches when its name equals the entry or starts with `<entry>-`.
pub const GPU_ML_FAMILIES: &[&str] = &[
    "wgpu",
    "naga",
    "ash",
    "vulkano",
    "metal",
    "glow",
    "gpu-alloc",
    "gpu-descriptor",
    "ort",
    "onnxruntime",
    "tract",
    "candle",
    "tch",
    "torch-sys",
    "burn",
    "cudarc",
    "cust",
    "opencl3",
    "egui",
    "eframe",
];

pub fn is_gpu_ml(name: &str) -> bool {
    GPU_ML_FAMILIES.iter().any(|f| {
        name == *f
            || name
                .strip_prefix(f)
                .is_some_and(|r| r.starts_with('-') || r.starts_with('_'))
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Kind {
    Normal,
    Build,
    Dev,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pkg {
    pub name: String,
    pub version: String,
    pub workspace: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Edge {
    pub from: usize,
    pub to: usize,
    /// The name the dependent crate uses for it (`use <extern_name>::...`).
    pub extern_name: String,
    pub kinds: BTreeSet<Kind>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Graph {
    pub pkgs: Vec<Pkg>,
    pub edges: Vec<Edge>,
}

impl Graph {
    pub fn index(&self, name: &str) -> Option<usize> {
        self.pkgs
            .iter()
            .position(|p| p.name == name && p.workspace)
            .or_else(|| self.pkgs.iter().position(|p| p.name == name))
    }

    /// Builds the graph from `cargo metadata --format-version 1` output.
    pub fn from_metadata(v: &Value) -> Result<Self, String> {
        let members: BTreeSet<&str> = v["workspace_members"]
            .as_array()
            .ok_or("metadata: no workspace_members")?
            .iter()
            .filter_map(Value::as_str)
            .collect();
        let mut g = Graph::default();
        let mut by_id: BTreeMap<&str, usize> = BTreeMap::new();
        for p in v["packages"].as_array().ok_or("metadata: no packages")? {
            let id = p["id"].as_str().ok_or("metadata: package without id")?;
            by_id.insert(id, g.pkgs.len());
            g.pkgs.push(Pkg {
                name: p["name"].as_str().unwrap_or("").to_owned(),
                version: p["version"].as_str().unwrap_or("").to_owned(),
                workspace: members.contains(id),
            });
        }
        let nodes = v["resolve"]["nodes"]
            .as_array()
            .ok_or("metadata: no resolve graph")?;
        for n in nodes {
            let from = *by_id
                .get(n["id"].as_str().unwrap_or(""))
                .ok_or("metadata: unknown node")?;
            for d in n["deps"].as_array().map(Vec::as_slice).unwrap_or(&[]) {
                let to = *by_id
                    .get(d["pkg"].as_str().unwrap_or(""))
                    .ok_or("metadata: unknown dep")?;
                let mut kinds = BTreeSet::new();
                for k in d["dep_kinds"].as_array().map(Vec::as_slice).unwrap_or(&[]) {
                    kinds.insert(match k["kind"].as_str() {
                        None => Kind::Normal,
                        Some("build") => Kind::Build,
                        Some(_) => Kind::Dev,
                    });
                }
                if kinds.is_empty() {
                    kinds.insert(Kind::Normal);
                }
                let extern_name = d["name"].as_str().unwrap_or("").to_owned();
                g.edges.push(Edge {
                    from,
                    to,
                    extern_name,
                    kinds,
                });
            }
        }
        Ok(g)
    }
}

/// Rules 1 and 2 over the dependency graph.
pub fn check_graph(g: &Graph) -> Vec<String> {
    let mut out = Vec::new();
    let table: BTreeMap<&str, Option<&[&str]>> = ALLOWED.iter().copied().collect();
    for p in g.pkgs.iter().filter(|p| p.workspace) {
        if !table.contains_key(p.name.as_str()) {
            out.push(format!(
                "workspace crate {} is not in the docs/SPEC.md §16 table (add it there first)",
                p.name
            ));
        }
    }
    for e in &g.edges {
        let (a, b) = (&g.pkgs[e.from], &g.pkgs[e.to]);
        if !a.workspace || !b.workspace {
            continue;
        }
        if let Some(Some(allowed)) = table.get(a.name.as_str())
            && !allowed.contains(&b.name.as_str())
        {
            let kinds: Vec<&str> = e
                .kinds
                .iter()
                .map(|k| match k {
                    Kind::Normal => "normal",
                    Kind::Build => "build",
                    Kind::Dev => "dev",
                })
                .collect();
            out.push(format!(
                "forbidden edge {} -> {} ({}); docs/SPEC.md §16 allows {}: [{}]",
                a.name,
                b.name,
                kinds.join("+"),
                a.name,
                allowed.join(", ")
            ));
        }
    }
    if let Some(start) = g.pkgs.iter().position(|p| p.workspace && p.name == ENGINE) {
        let mut parent: Vec<Option<usize>> = vec![None; g.pkgs.len()];
        let mut seen = vec![false; g.pkgs.len()];
        seen[start] = true;
        let mut q = VecDeque::from([start]);
        while let Some(i) = q.pop_front() {
            for e in g.edges.iter().filter(|e| e.from == i) {
                if !e.kinds.iter().any(|k| *k != Kind::Dev) || seen[e.to] {
                    continue;
                }
                seen[e.to] = true;
                parent[e.to] = Some(i);
                q.push_back(e.to);
            }
        }
        for (i, p) in g.pkgs.iter().enumerate() {
            if i == start || !seen[i] {
                continue;
            }
            let bad_ws = p.workspace && ENGINE_FORBIDDEN_WORKSPACE.contains(&p.name.as_str());
            if bad_ws || (!p.workspace && is_gpu_ml(&p.name)) {
                let mut chain = vec![p.name.clone()];
                let mut k = i;
                while let Some(pp) = parent[k] {
                    chain.push(g.pkgs[pp].name.clone());
                    k = pp;
                }
                chain.reverse();
                out.push(format!(
                    "{ENGINE} reaches {} {} (path: {}); the video core must stay GPU-free and analysis-free (docs/SPEC.md §3.2, §16)",
                    if bad_ws { "forbidden crate" } else { "GPU/ML crate" },
                    p.name,
                    chain.join(" -> ")
                ));
            }
        }
    }
    out
}

/// Names a file brings in from the given crate roots: (roots incl. aliases,
/// imported item names, glob-import lines).
fn imports(
    toks: &[Token],
    mask: &[bool],
    externs: &BTreeSet<String>,
) -> (BTreeSet<String>, BTreeSet<String>, Vec<usize>) {
    let mut roots: BTreeSet<String> = externs.clone();
    let mut names = BTreeSet::new();
    let mut globs = Vec::new();
    let mut i = 0;
    while i < toks.len() {
        let is_use = toks[i].is_ident("use") && !mask[i];
        let is_extern =
            toks[i].is_ident("extern") && toks.get(i + 1).is_some_and(|t| t.is_ident("crate"));
        if !is_use && !is_extern {
            i += 1;
            continue;
        }
        let end = (i..toks.len())
            .find(|&k| toks[k].is_punct(';'))
            .unwrap_or(toks.len());
        let body = &toks[if is_extern { i + 2 } else { i + 1 }..end];
        let body: Vec<&Token> = body.iter().skip_while(|t| t.is_punct(':')).collect();
        let root = body.first().and_then(|t| t.ident()).unwrap_or("");
        if externs.contains(root) {
            for (k, t) in body.iter().enumerate() {
                if t.is_punct('*') {
                    globs.push(t.line);
                }
                let Some(id) = t.ident() else { continue };
                let next = body.get(k + 1);
                let prev = if k > 0 { body.get(k - 1) } else { None };
                if prev.is_some_and(|p| p.is_ident("as")) {
                    if k == 2 && body.len() == 3 {
                        roots.insert(id.to_owned()); // use glam as g;
                    } else {
                        names.insert(id.to_owned());
                    }
                    continue;
                }
                if k == 0 || id == "as" || id == "self" || id == "super" || id == "crate" {
                    continue;
                }
                let last = next.is_none_or(|n| n.is_punct(',') || n.is_punct('}'));
                if last {
                    names.insert(id.to_owned());
                }
            }
        }
        i = end + 1;
    }
    (roots, names, globs)
}

/// End of an item header that starts at `start`: the first `{`, `;` or `,`
/// at bracket depth 0, or a closing bracket that leaves the header.
fn header_end(toks: &[Token], start: usize) -> usize {
    let mut depth: i32 = 0;
    for k in start..toks.len() {
        let prev_dash = k > 0 && toks[k - 1].is_punct('-');
        match &toks[k].tok {
            Tok::Punct('(' | '[' | '<') => depth += 1,
            Tok::Punct('>') if prev_dash => {}
            Tok::Punct('>') => depth -= 1,
            Tok::Punct(')' | ']' | '}') if depth == 0 => return k,
            Tok::Punct(')' | ']') => depth -= 1,
            Tok::Punct('{' | ';' | ',') if depth <= 0 => return k,
            _ => {}
        }
    }
    toks.len().saturating_sub(1)
}

/// Rule 3 over one file of `notele-core`.
pub fn core_public_leaks(path: &str, src: &str, externs: &BTreeSet<String>) -> Vec<String> {
    if externs.is_empty() {
        return Vec::new();
    }
    let toks = lex(src);
    let mask = test_mask(&toks);
    let (roots, names, globs) = imports(&toks, &mask, externs);
    let mut out: Vec<String> = globs
        .iter()
        .map(|l| format!("{path}:{l}: glob import from a third-party crate hides which types notele-core uses"))
        .collect();
    let mut flagged = BTreeSet::new();
    for i in 0..toks.len() {
        if mask[i] {
            continue;
        }
        let is_pub = toks[i].is_ident("pub") && !toks.get(i + 1).is_some_and(|t| t.is_punct('('));
        let is_impl = toks[i].is_ident("impl");
        if !is_pub && !is_impl {
            continue;
        }
        let mut end = header_end(&toks, i + 1);
        let kw = toks[i + 1..end.min(toks.len())]
            .iter()
            .filter_map(Token::ident)
            .find(|w| !matches!(*w, "const" | "unsafe" | "async" | "extern"));
        if is_pub
            && matches!(kw, Some("enum" | "trait"))
            && toks.get(end).is_some_and(|t| t.is_punct('{'))
        {
            end = matching_close(&toks, end);
        }
        let is_use = kw == Some("use");
        for k in i + 1..end.min(toks.len()) {
            let Some(id) = toks[k].ident() else { continue };
            let path_root = roots.contains(id)
                && (is_use
                    || (toks.get(k + 1).is_some_and(|t| t.is_punct(':'))
                        && toks.get(k + 2).is_some_and(|t| t.is_punct(':'))));
            if (path_root || names.contains(id)) && flagged.insert(toks[k].line) {
                out.push(format!(
                    "{path}:{}: public item of notele-core names third-party '{id}' (docs/SPEC.md §16: no third-party types in core's public interface)",
                    toks[k].line
                ));
            }
        }
    }
    out
}

pub fn main(args: &[String]) -> Result<bool, String> {
    super::no_args("lint-crates", args)?;
    let root = workspace::root()?;
    let meta = workspace::cargo_metadata(&root)?;
    let g = Graph::from_metadata(&meta)?;
    let mut violations = check_graph(&g);
    let edge_violations = violations.len();
    let core = g
        .index("notele-core")
        .ok_or("notele-core not in the workspace")?;
    let externs: BTreeSet<String> = g
        .edges
        .iter()
        .filter(|e| {
            e.from == core && !g.pkgs[e.to].workspace && e.kinds.iter().any(|k| *k != Kind::Dev)
        })
        .map(|e| e.extern_name.clone())
        .collect();
    let dirs = workspace::crate_dirs(&root)?;
    let core_dir = dirs
        .iter()
        .find(|c| c.name == "notele-core")
        .ok_or("crates/core not found")?;
    for f in core_dir
        .rust_files
        .iter()
        .filter(|f| !workspace::is_test_path(f))
    {
        let src = std::fs::read_to_string(root.join(f)).map_err(|e| format!("{f}: {e}"))?;
        violations.extend(core_public_leaks(f, &src, &externs));
    }
    let leaks = violations.len() - edge_violations;
    let ws = g.pkgs.iter().filter(|p| p.workspace).count();
    let metrics = vec![
        Metric::judged(
            "forbidden_edges",
            edge_violations as f64,
            "count",
            Op::Le,
            0.0,
        ),
        Metric::judged(
            "core_public_third_party",
            leaks as f64,
            "count",
            Op::Le,
            0.0,
        ),
        Metric::info("workspace_crates", ws as f64, "count"),
        Metric::info("third_party_packages", (g.pkgs.len() - ws) as f64, "count"),
        Metric::info("core_third_party_deps", externs.len() as f64, "count"),
    ];
    super::finish(
        "T-CRATES",
        &violations,
        metrics,
        "workspace-dependency-graph",
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A graph shaped like the SPEC §16 table, plus optional extra edges.
    fn graph(extra: &[(&str, &str, Kind)]) -> Graph {
        let mut g = Graph::default();
        for (name, _) in ALLOWED {
            g.pkgs.push(Pkg {
                name: (*name).into(),
                version: "0.0.0".into(),
                workspace: true,
            });
        }
        for n in ["wgpu", "wgpu-core", "serde_json", "proptest"] {
            g.pkgs.push(Pkg {
                name: n.into(),
                version: "1.0.0".into(),
                workspace: false,
            });
        }
        let add = |g: &mut Graph, a: &str, b: &str, k: Kind| {
            let (from, to) = (g.index(a).unwrap(), g.index(b).unwrap());
            g.edges.push(Edge {
                from,
                to,
                extern_name: b.replace('-', "_"),
                kinds: BTreeSet::from([k]),
            });
        };
        for (name, allowed) in ALLOWED {
            for dep in allowed.unwrap_or(&[]) {
                add(&mut g, name, dep, Kind::Normal);
            }
        }
        add(&mut g, "wgpu", "wgpu-core", Kind::Normal);
        add(&mut g, "notele-render", "wgpu", Kind::Normal);
        add(&mut g, "notele-tools", "notele-render", Kind::Normal);
        for (a, b, k) in extra {
            add(&mut g, a, b, *k);
        }
        g
    }

    #[test]
    fn the_spec_table_itself_is_clean() {
        assert_eq!(check_graph(&graph(&[])), Vec::<String>::new());
    }

    /// The card's acceptance case: `notele-engine -> notele-vision` fails.
    #[test]
    fn engine_to_vision_is_forbidden() {
        let v = check_graph(&graph(&[("notele-engine", "notele-vision", Kind::Normal)]));
        assert!(
            v.iter()
                .any(|m| m.starts_with("forbidden edge notele-engine -> notele-vision")),
            "{v:?}"
        );
        assert!(
            v.iter()
                .any(|m| m.contains("reaches forbidden crate notele-vision")),
            "{v:?}"
        );
    }

    #[test]
    fn engine_reaching_a_gpu_crate_through_a_third_party_crate_is_caught() {
        let v = check_graph(&graph(&[
            ("notele-engine", "serde_json", Kind::Normal),
            ("serde_json", "wgpu", Kind::Normal),
        ]));
        assert!(
            v.iter().any(
                |m| m.contains("GPU/ML crate wgpu (path: notele-engine -> serde_json -> wgpu)")
            ),
            "{v:?}"
        );
        assert!(v.iter().any(|m| m.contains("GPU/ML crate wgpu-core")));
    }

    #[test]
    fn engine_reaching_render_through_an_allowed_crate_is_caught() {
        // ipc is allowed for engine, but ipc -> render is itself forbidden
        // and makes engine reach render.
        let v = check_graph(&graph(&[("notele-ipc", "notele-render", Kind::Normal)]));
        assert!(
            v.iter()
                .any(|m| m.starts_with("forbidden edge notele-ipc -> notele-render"))
        );
        assert!(
            v.iter()
                .any(|m| m.contains("path: notele-engine -> notele-ipc -> notele-render")),
            "{v:?}"
        );
    }

    #[test]
    fn dev_edges_are_table_checked_but_not_followed() {
        let v = check_graph(&graph(&[
            ("notele-engine", "proptest", Kind::Dev),
            ("proptest", "wgpu", Kind::Normal),
        ]));
        assert!(v.is_empty(), "{v:?}");
        let v = check_graph(&graph(&[("notele-core", "notele-ipc", Kind::Dev)]));
        assert!(
            v.iter()
                .any(|m| m.starts_with("forbidden edge notele-core -> notele-ipc (dev)"))
        );
    }

    #[test]
    fn build_edges_are_followed() {
        let v = check_graph(&graph(&[("notele-engine", "wgpu", Kind::Build)]));
        assert!(v.iter().any(|m| m.contains("GPU/ML crate wgpu")));
    }

    #[test]
    fn unknown_workspace_crates_need_a_spec_row() {
        let mut g = graph(&[]);
        g.pkgs.push(Pkg {
            name: "notele-new".into(),
            version: "0.0.0".into(),
            workspace: true,
        });
        assert!(
            check_graph(&g)
                .iter()
                .any(|m| m.contains("notele-new is not in the docs/SPEC.md §16 table"))
        );
    }

    #[test]
    fn gpu_families() {
        assert!(
            is_gpu_ml("wgpu")
                && is_gpu_ml("wgpu-hal")
                && is_gpu_ml("ort-sys")
                && is_gpu_ml("candle-core")
        );
        assert!(!is_gpu_ml("ortho") && !is_gpu_ml("metallic") && !is_gpu_ml("serde"));
    }

    #[test]
    fn metadata_json_is_parsed() {
        let v: Value = serde_json::from_str(
            r#"{
              "workspace_members": ["e", "v"],
              "packages": [
                {"id": "e", "name": "notele-engine", "version": "0.0.0"},
                {"id": "v", "name": "notele-vision", "version": "0.0.0"},
                {"id": "o", "name": "ort", "version": "2.0.0-rc.15"}
              ],
              "resolve": {"nodes": [
                {"id": "e", "deps": [{"name": "notele_vision", "pkg": "v", "dep_kinds": [{"kind": null, "target": null}]}]},
                {"id": "v", "deps": [{"name": "ort", "pkg": "o", "dep_kinds": [{"kind": null, "target": null}, {"kind": "dev", "target": null}]}]},
                {"id": "o", "deps": []}
              ]}
            }"#,
        )
        .unwrap();
        let g = Graph::from_metadata(&v).unwrap();
        assert_eq!(g.edges.len(), 2);
        assert_eq!(g.edges[1].kinds, BTreeSet::from([Kind::Normal, Kind::Dev]));
        let out = check_graph(&g);
        assert!(
            out.iter()
                .any(|m| m.starts_with("forbidden edge notele-engine -> notele-vision (normal)"))
        );
        assert!(
            out.iter()
                .any(|m| m
                    .contains("GPU/ML crate ort (path: notele-engine -> notele-vision -> ort)"))
        );
    }

    fn ext(names: &[&str]) -> BTreeSet<String> {
        names.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn core_public_leaks_are_found() {
        let src = r#"
use glam::{DVec3, f64::DMat3 as M3};
use std::fmt;
pub struct P { pub v: DVec3, x: f64 }
pub fn mat() -> M3 { todo() }
pub fn full(a: glam::DQuat) {}
fn private(a: glam::DQuat) -> DVec3 { a * DVec3::ZERO }
pub(crate) fn internal(a: DVec3) {}
impl From<DVec3> for P { fn from(v: DVec3) -> Self { P { v, x: 0.0 } } }
pub enum E { A(glam::DVec2) }
pub use glam::DVec4;
pub fn ok(x: f64) -> fmt::Result { Ok(()) }
#[cfg(test)]
mod tests { pub fn t(a: glam::DVec3) {} }
"#;
        let v = core_public_leaks("core.rs", src, &ext(&["glam"]));
        let lines: Vec<usize> = v
            .iter()
            .map(|m| m.split(':').nth(1).unwrap().parse().unwrap())
            .collect();
        assert_eq!(lines, vec![4, 5, 6, 9, 10, 11], "{v:#?}");
    }

    #[test]
    fn aliases_and_globs() {
        let v = core_public_leaks(
            "c.rs",
            "use glam as g;\npub fn f(x: g::DVec3) {}\nuse glam::*;\n",
            &ext(&["glam"]),
        );
        assert_eq!(v.len(), 2, "{v:?}");
        assert!(v[0].contains("glob import"));
    }

    #[test]
    fn core_without_third_party_deps_is_clean() {
        assert!(core_public_leaks("c.rs", "pub fn f(x: glam::DVec3) {}", &ext(&[])).is_empty());
    }
}
