//! `sport check [--preset <name>]... [--param <name>=<value>]... <file>...`
//! (docs/PLAN.md M1-03, M2-09 "Prove"): loads each sport file through
//! `notele_core::sport` and prints one line per valid load or every located
//! error of an invalid one.
//!
//! With no `--preset`, each file is loaded once with no preset (a file that
//! declares presets then fails, naming them). With one or more `--preset`,
//! each file is loaded once per preset, and the `ok` line names the preset
//! and the parameter values in force. `--param name=value` applies to every
//! load after the preset (docs/SPEC.md §9.3.1); repeat it for several
//! parameters. A value with spaces is one argument: `--param 'court_length =
//! 94 ft'` or `--param court_length=94ft`.
//!
//! Exit status: 0 when every load is valid, 1 when any is invalid, 2 when no
//! file was given, an option is malformed or a file could not be read
//! (`Err`).

use notele_core::sport::{Basis, LoadOptions, SportDefinition, Value};
use std::io::Write;

pub fn main(args: &[String]) -> Result<bool, String> {
    match args.first().map(String::as_str) {
        Some("check") => {
            let CheckArgs {
                files,
                presets,
                params,
            } = parse_check_args(&args[1..])?;
            if files.is_empty() {
                return Err("sport check: no files given".into());
            }
            let stdout = std::io::stdout();
            let mut out = stdout.lock();
            check_with(&files, &presets, &params, &mut out)
        }
        Some(other) => Err(format!(
            "sport: unknown subcommand '{other}' (expected: check [--preset <name>]... [--param <name>=<value>]... <file>...)"
        )),
        None => Err("sport: expected a subcommand: check [--preset <name>]... [--param <name>=<value>]... <file>...".into()),
    }
}

/// The parsed `sport check` command line.
struct CheckArgs {
    files: Vec<String>,
    presets: Vec<String>,
    params: Vec<(String, String)>,
}

/// Splits `sport check` arguments into files, presets and `(name, value)`
/// overrides. Options may come in any order with the files.
fn parse_check_args(args: &[String]) -> Result<CheckArgs, String> {
    let mut files = Vec::new();
    let mut presets = Vec::new();
    let mut params = Vec::new();
    let mut i = 0;
    while i < args.len() {
        let a = args[i].as_str();
        let value = |i: &mut usize, flag: &str| -> Result<String, String> {
            *i += 1;
            args.get(*i)
                .cloned()
                .ok_or_else(|| format!("sport check: {flag} needs a value"))
        };
        if a == "--preset" {
            presets.push(value(&mut i, "--preset")?);
        } else if let Some(v) = a.strip_prefix("--preset=") {
            presets.push(v.to_owned());
        } else if a == "--param" {
            params.push(parse_param(&value(&mut i, "--param")?)?);
        } else if let Some(v) = a.strip_prefix("--param=") {
            params.push(parse_param(v)?);
        } else if a.starts_with("--") {
            return Err(format!(
                "sport check: unknown option '{a}' (expected --preset <name> or --param <name>=<value>)"
            ));
        } else {
            files.push(a.to_owned());
        }
        i += 1;
    }
    Ok(CheckArgs {
        files,
        presets,
        params,
    })
}

/// `name=value` with optional spaces around `=`; the value may be empty
/// only by mistake, so it is an error.
fn parse_param(text: &str) -> Result<(String, String), String> {
    let Some((name, value)) = text.split_once('=') else {
        return Err(format!(
            "sport check: --param expects <name>=<value>, got '{text}'"
        ));
    };
    let (name, value) = (name.trim(), value.trim());
    if name.is_empty() || value.is_empty() {
        return Err(format!(
            "sport check: --param expects <name>=<value>, got '{text}'"
        ));
    }
    Ok((name.to_owned(), value.to_owned()))
}

/// Checks every file with no preset and no overrides, writing the result
/// lines to `out`. `Ok(true)` when all are valid; `Err` when a file cannot be
/// read.
#[cfg(test)]
pub fn check(paths: &[String], out: &mut impl Write) -> Result<bool, String> {
    check_with(paths, &[], &[], out)
}

/// [`check`] with presets and overrides: every file is loaded once per
/// preset (once with none when `presets` is empty).
pub fn check_with(
    paths: &[String],
    presets: &[String],
    params: &[(String, String)],
    out: &mut impl Write,
) -> Result<bool, String> {
    let mut all_ok = true;
    let loads: Vec<Option<&str>> = if presets.is_empty() {
        vec![None]
    } else {
        presets.iter().map(|p| Some(p.as_str())).collect()
    };
    for path in paths {
        let text = std::fs::read_to_string(path).map_err(|e| format!("{path}: {e}"))?;
        for preset in &loads {
            let options = LoadOptions {
                preset: preset.map(str::to_owned),
                overrides: params.to_vec(),
            };
            let what = match preset {
                Some(p) => format!("{path} --preset {p}"),
                None => path.clone(),
            };
            match SportDefinition::from_toml_str_with(path, &text, &options) {
                Ok(d) => writeln!(out, "{}", summary(&what, &d)).map_err(|e| e.to_string())?,
                Err(errors) => {
                    for e in &errors.errors {
                        writeln!(out, "{e}").map_err(|e| e.to_string())?;
                    }
                    writeln!(out, "FAIL {what}: {} errors", errors.errors.len())
                        .map_err(|e| e.to_string())?;
                    all_ok = false;
                }
            }
        }
    }
    Ok(all_ok)
}

fn summary(what: &str, d: &SportDefinition) -> String {
    let literal: Vec<_> = d.constants().iter().filter(|c| c.literal).collect();
    let count = |b: Basis| literal.iter().filter(|c| c.basis == Some(b)).count();
    let mut line = format!(
        "ok {what}: {} (schema {}): {} markings in {} families, {} state, {} derived, {} rule graphics, {} actions; {} literal constants ({} documented, {} inferred, {} choice)",
        d.id(),
        d.schema_version(),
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
    );
    if !d.parameters().is_empty() || d.preset().is_some() {
        let params: Vec<String> = d
            .parameters()
            .iter()
            .map(|p| format!("{}={} ({})", p.name, tidy(&p.value), p.set_by))
            .collect();
        line.push_str(&format!(
            "; preset {}; parameters: {}",
            d.preset().unwrap_or("none"),
            if params.is_empty() {
                "none".to_owned()
            } else {
                params.join(", ")
            }
        ));
    }
    if !d.planes().is_empty() {
        // Schema 2 (card MB-01): the markings above are the ground's.
        let unverified = d.families().iter().filter(|f| !f.verify).count();
        line.push_str(&format!(
            "; {} planes ({}), {} plane markings; verify = false (calibration only) on {unverified} of {} families",
            d.planes().len(),
            d.planes()
                .iter()
                .map(|p| format!("{} tilt {:.4} rad", p.id, p.tilt_rad))
                .collect::<Vec<_>>()
                .join(", "),
            d.plane_markings().len(),
            d.families().len()
        ));
    }
    line.push_str(&format!("; wrong_limit {:.4} m", d.wrong_limit_m()));
    line
}

/// A parameter value for the `ok` line: numbers to six decimals with the
/// trailing zeros dropped (`28.6512 m`, not `28.651200000000003 m`).
fn tidy(v: &Value) -> String {
    fn num(x: f64) -> String {
        let s = format!("{x:.6}");
        let s = s.trim_end_matches('0');
        s.strip_suffix('.').unwrap_or(s).to_owned()
    }
    match v {
        Value::Number(x) => num(*x),
        Value::Length(x) => format!("{} m", num(*x)),
        other => other.to_string(),
    }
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
        // Card MB-01: the toy is schema 2 with three planes; its 15 ground
        // markings, state, actions and constants are the schema-1 toy's.
        assert!(lines[3].contains("toy-lanes (schema 2): 15 markings in 6 families, 2 state, 0 derived, 6 rule graphics, 2 actions; 7 literal constants (0 documented, 0 inferred, 7 choice); 3 planes (end_wall tilt 1.5708 rad, bank tilt 0.1571 rad, dais tilt 0.0000 rad), 3 plane markings; verify = false (calibration only) on 1 of 6 families"), "{}", lines[3]);
        for l in &lines[..3] {
            assert!(
                l.contains("literal constants (") && !l.contains("(0 documented"),
                "{l}"
            );
        }
        // No parameters: the line carries the default limit and no preset.
        for l in &lines {
            assert!(l.ends_with("; wrong_limit 0.1524 m"), "{l}");
            assert!(!l.contains("preset"), "{l}");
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
        let s = |v: &[&str]| -> Vec<String> { v.iter().map(|x| (*x).to_owned()).collect() };
        assert!(main(&s(&["check", "--preset"])).is_err());
        assert!(main(&s(&["check", "--param", "x", "a.toml"])).is_err());
        assert!(main(&s(&["check", "--param", "=1", "a.toml"])).is_err());
        assert!(main(&s(&["check", "--bogus", "a.toml"])).is_err());
        assert!(main(&s(&["check", "--preset", "a"])).is_err());
    }

    #[test]
    fn check_args_are_parsed_in_any_order() {
        let s = |v: &[&str]| -> Vec<String> { v.iter().map(|x| (*x).to_owned()).collect() };
        let CheckArgs {
            files,
            presets,
            params,
        } = parse_check_args(&s(&[
            "--preset",
            "ncaa",
            "a.toml",
            "--param",
            "court_length=94ft",
            "--preset=nfhs",
            "--param= x = 2 m ",
            "b.toml",
        ]))
        .unwrap();
        assert_eq!(files, ["a.toml", "b.toml"]);
        assert_eq!(presets, ["ncaa", "nfhs"]);
        assert_eq!(
            params,
            [
                ("court_length".to_owned(), "94ft".to_owned()),
                ("x".to_owned(), "2 m".to_owned())
            ]
        );
    }

    /// A parametric file (two presets, one length parameter) written to a
    /// temp dir; the same shape M2-10 will use for the court.
    fn parametric_file(dir: &std::path::Path) -> String {
        let text = r#"
format = "notele-sport"
schema_version = 1
id = "param-check"
name = "parameters"
[[source]]
id = "rules"
edition = "test"
[units]
m = 1.0
ft = 0.3048
in = 0.0254
[parameter.court_length]
type = "length"
min = "84 ft"
max = "94 ft"
default = "84 ft"
basis = "choice"
note = "test"
[preset.short]
court_length = "84 ft"
[preset.long]
court_length = "94 ft"
[constants]
half_length = "court_length / 2"
half_width = { value = "25 ft", basis = "choice", note = "test" }
line_width = { value = "2 in", basis = "choice", note = "test" }
[gate]
wrong_limit = "3 in"
[frame]
extent = { x_min = "-(half_length + line_width)", x_max = "half_length + line_width", y_min = "-(half_width + line_width)", y_max = "half_width + line_width" }
[[family]]
id = "centre"
label = "centre"
class = "line"
shape = "stripe"
a = { x = "0 m", y = "-half_width" }
b = { x = "0 m", y = "half_width" }
width = "line_width"
"#;
        let path = dir.join("param.toml");
        std::fs::write(&path, text).unwrap();
        path.to_string_lossy().into_owned()
    }

    #[test]
    fn presets_and_params_load_once_per_preset() {
        let dir = std::env::temp_dir().join(format!("notele-sport-params-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = parametric_file(&dir);
        // Without a preset: one FAIL naming the choices.
        let mut out = Vec::new();
        assert_eq!(check(std::slice::from_ref(&p), &mut out), Ok(false));
        let text = String::from_utf8(out).unwrap();
        assert!(
            text.contains("this sport has presets; load it with one of: short, long"),
            "{text}"
        );
        assert!(text.contains(&format!("FAIL {p}: 1 errors")), "{text}");
        // Two presets: two ok lines, each naming its preset and values.
        let mut out = Vec::new();
        let presets = ["short".to_owned(), "long".to_owned()];
        assert_eq!(
            check_with(std::slice::from_ref(&p), &presets, &[], &mut out),
            Ok(true)
        );
        let text = String::from_utf8(out).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 2, "{text}");
        assert!(
            lines[0].starts_with(&format!("ok {p} --preset short: param-check")),
            "{}",
            lines[0]
        );
        assert!(
            lines[0].contains(
                "; preset short; parameters: court_length=25.6032 m (preset); wrong_limit 0.0762 m"
            ),
            "{}",
            lines[0]
        );
        assert!(
            lines[1].contains("--preset long")
                && lines[1].contains("court_length=28.6512 m (preset)"),
            "{}",
            lines[1]
        );
        // An override on top of a preset, in the M2-10 "94ft" spelling.
        let mut out = Vec::new();
        let params = [("court_length".to_owned(), "94ft".to_owned())];
        assert_eq!(
            check_with(std::slice::from_ref(&p), &presets[..1], &params, &mut out),
            Ok(true)
        );
        let text = String::from_utf8(out).unwrap();
        assert!(text.contains("court_length=28.6512 m (override)"), "{text}");
        // An override out of range: a located error and FAIL.
        let mut out = Vec::new();
        let params = [("court_length".to_owned(), "100 ft".to_owned())];
        assert_eq!(
            check_with(std::slice::from_ref(&p), &presets[..1], &params, &mut out),
            Ok(false)
        );
        let text = String::from_utf8(out).unwrap();
        assert!(
            text.contains("param.court_length") && text.contains("is above the maximum"),
            "{text}"
        );
        // A preset the file lacks fails for that load only.
        let mut out = Vec::new();
        let presets = ["short".to_owned(), "nba".to_owned()];
        assert_eq!(
            check_with(std::slice::from_ref(&p), &presets, &[], &mut out),
            Ok(false)
        );
        let text = String::from_utf8(out).unwrap();
        assert!(
            text.contains("ok ")
                && text.contains("unknown preset 'nba'; this sport has: short, long"),
            "{text}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
