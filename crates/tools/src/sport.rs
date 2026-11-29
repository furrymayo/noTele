//! `sport check <file>...` (docs/PLAN.md M1-03 "Prove"): loads each sport
//! file through `notele_core::sport` and prints one line per valid file or
//! every located error of an invalid one.
//!
//! Exit status: 0 when every file is valid, 1 when any is invalid, 2 when no
//! file was given or one could not be read (`Err`).

use notele_core::sport::{Basis, SCHEMA_VERSION, SportDefinition};
use std::io::Write;

pub fn main(args: &[String]) -> Result<bool, String> {
    match args.first().map(String::as_str) {
        Some("check") => {
            let files = &args[1..];
            if files.is_empty() {
                return Err("sport check: no files given".into());
            }
            let stdout = std::io::stdout();
            let mut out = stdout.lock();
            check(files, &mut out)
        }
        Some(other) => Err(format!(
            "sport: unknown subcommand '{other}' (expected: check <file>...)"
        )),
        None => Err("sport: expected a subcommand: check <file>...".into()),
    }
}

/// Checks every file, writing the result lines to `out`. `Ok(true)` when all
/// are valid; `Err` when a file cannot be read.
pub fn check(paths: &[String], out: &mut impl Write) -> Result<bool, String> {
    let mut all_ok = true;
    for path in paths {
        let text = std::fs::read_to_string(path).map_err(|e| format!("{path}: {e}"))?;
        match SportDefinition::from_toml_str(path, &text) {
            Ok(d) => writeln!(out, "{}", summary(path, &d)).map_err(|e| e.to_string())?,
            Err(errors) => {
                for e in &errors.errors {
                    writeln!(out, "{e}").map_err(|e| e.to_string())?;
                }
                writeln!(out, "FAIL {path}: {} errors", errors.errors.len())
                    .map_err(|e| e.to_string())?;
                all_ok = false;
            }
        }
    }
    Ok(all_ok)
}

fn summary(path: &str, d: &SportDefinition) -> String {
    let literal: Vec<_> = d.constants().iter().filter(|c| c.literal).collect();
    let count = |b: Basis| literal.iter().filter(|c| c.basis == Some(b)).count();
    format!(
        "ok {path}: {} (schema {SCHEMA_VERSION}): {} markings in {} families, {} state, {} derived, {} rule graphics, {} actions; {} literal constants ({} documented, {} inferred, {} choice)",
        d.id(),
        d.markings().len(),
        d.families().len(),
        d.state_names().count(),
        d.derived_names().count(),
        d.graphic_templates().count(),
        d.actions().count(),
        literal.len(),
        count(Basis::Documented),
        count(Basis::Inferred),
        count(Basis::Choice),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn presets() -> Vec<String> {
        let root = crate::workspace::root().unwrap();
        ["ncaa", "nfl", "nfhs", "toy"]
            .iter()
            .map(|p| {
                root.join("data/sports")
                    .join(format!("{p}.toml"))
                    .to_string_lossy()
                    .into_owned()
            })
            .collect()
    }

    #[test]
    fn presets_are_ok() {
        let mut out = Vec::new();
        assert_eq!(check(&presets(), &mut out), Ok(true));
        let text = String::from_utf8(out).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 4, "{text}");
        assert!(lines[0].contains("ok ") && lines[0].contains("football-ncaa (schema 1): 363 markings in 10 families, 4 state, 8 derived, 3 rule graphics, 8 actions;"), "{}", lines[0]);
        assert!(
            lines[1].contains("football-nfl (schema 1): 381 markings in 13 families"),
            "{}",
            lines[1]
        );
        assert!(
            lines[2].contains("football-nfhs (schema 1): 83 markings in 9 families"),
            "{}",
            lines[2]
        );
        assert!(lines[3].contains("toy-lanes (schema 1): 13 markings in 2 families, 2 state, 0 derived, 2 rule graphics, 2 actions; 5 literal constants (0 documented, 0 inferred, 5 choice)"), "{}", lines[3]);
        for l in &lines[..3] {
            assert!(
                l.contains("literal constants (") && !l.contains("(0 documented"),
                "{l}"
            );
        }
    }

    #[test]
    fn a_broken_file_fails_with_located_lines() {
        let dir = std::env::temp_dir().join(format!("notele-sport-check-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("broken.toml");
        let text = std::fs::read_to_string(&presets()[0])
            .unwrap()
            .replace(
                "hash_length = { value = \"24 in\"",
                "hash_length = { value = \"24 inn\"",
            )
            .replace("count = 19\n", "count = 19\nbogus = true\n");
        std::fs::write(&path, text).unwrap();
        let p = path.to_string_lossy().into_owned();
        let mut out = Vec::new();
        assert_eq!(check(std::slice::from_ref(&p), &mut out), Ok(false));
        let text = String::from_utf8(out).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        assert!(lines.len() >= 3, "{text}");
        assert!(
            lines
                .iter()
                .any(|l| l.starts_with(&format!("{p}:")) && l.contains("unknown unit 'inn'")),
            "{text}"
        );
        assert!(
            lines
                .iter()
                .any(|l| l.contains("family[3].bogus: unknown key")),
            "{text}"
        );
        assert_eq!(
            lines.last().copied(),
            Some(format!("FAIL {p}: {} errors", lines.len() - 1).as_str())
        );
        // A valid file after a broken one still reports, and the result is false.
        let mut out = Vec::new();
        assert_eq!(check(&[p, presets()[3].clone()], &mut out), Ok(false));
        let text = String::from_utf8(out).unwrap();
        assert!(text.contains("FAIL ") && text.contains("ok "), "{text}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn missing_file_and_usage_are_errors() {
        let mut out = Vec::new();
        assert!(check(&["/nonexistent/sport.toml".to_owned()], &mut out).is_err());
        assert!(main(&[]).is_err());
        assert!(main(&["check".to_owned()]).is_err());
        assert!(main(&["bogus".to_owned()]).is_err());
    }
}
