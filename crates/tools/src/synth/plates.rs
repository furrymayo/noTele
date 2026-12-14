//! Explicit empty-floor renders of immutable court-suite recipes.

use super::suite::{self, Manifest, Suite};
use std::path::{Path, PathBuf};

pub const USAGE: &str = "synth plates <MANIFEST.json | suite dir | sub-suite dir> --out <dir> [--only SYN-BB-OCCL,SYN-BB-GLOSS] [--threads n]";

struct Args {
    input: PathBuf,
    out: PathBuf,
    only: Vec<String>,
    threads: usize,
}

fn parse(args: &[String]) -> Result<Args, String> {
    let (mut input, mut out, mut only, mut threads) = (None, None, None, 0);
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--out" => {
                out = Some(PathBuf::from(
                    it.next().ok_or("synth plates: --out needs a directory")?,
                ))
            }
            "--only" => {
                let value = it.next().ok_or("synth plates: --only needs sub-suites")?;
                let mut names = Vec::new();
                for name in value.split(',') {
                    if !Suite::Court.sub_suites().contains(&name) {
                        return Err(format!(
                            "synth plates: --only: unknown court sub-suite '{name}'"
                        ));
                    }
                    if !names.iter().any(|n| n == name) {
                        names.push(name.to_owned());
                    }
                }
                only = Some(names);
            }
            "--threads" => {
                threads = it
                    .next()
                    .ok_or("synth plates: --threads needs a value")?
                    .parse::<usize>()
                    .ok()
                    .filter(|n| *n > 0)
                    .ok_or("synth plates: --threads must be >= 1")?;
            }
            s if !s.starts_with('-') && input.is_none() => input = Some(PathBuf::from(s)),
            s => return Err(format!("synth plates: unexpected '{s}'\n{USAGE}")),
        }
    }
    Ok(Args {
        input: input.ok_or_else(|| format!("synth plates: name an input\n{USAGE}"))?,
        out: out.ok_or("synth plates: --out is required")?,
        only: only.unwrap_or_else(|| {
            Suite::Court
                .matte_sub_suites()
                .iter()
                .map(|s| (*s).to_owned())
                .collect()
        }),
        threads,
    })
}

fn selection(input: &Path, only: &[String]) -> Result<(Manifest, Vec<suite::ClipDef>), String> {
    let (mp, sub) = if input.is_dir() && !input.join(suite::MANIFEST).is_file() {
        let sub = input
            .file_name()
            .and_then(|s| s.to_str())
            .ok_or("synth plates: invalid sub-suite")?;
        if !Suite::Court.sub_suites().contains(&sub) {
            return Err(format!("synth plates: unknown court sub-suite '{sub}'"));
        }
        (
            input
                .parent()
                .ok_or("synth plates: sub-suite has no parent")?
                .join(suite::MANIFEST),
            Some(sub),
        )
    } else {
        (input.to_path_buf(), None)
    };
    let m = suite::load_manifest(&mp)?;
    if m.suite != Suite::Court {
        return Err("synth plates: turf suites are refused".into());
    }
    let mut defs = Vec::new();
    for c in m.clips() {
        let name = c["sub_suite"]
            .as_str()
            .ok_or("synth plates: missing sub_suite")?;
        if !Suite::Court.sub_suites().contains(&name) {
            return Err(format!("synth plates: unknown court sub-suite '{name}'"));
        }
        if only.iter().any(|s| s == name) && sub.is_none_or(|s| s == name) {
            let d = m.def_of(c)?;
            if c["recipe"]["options"] != suite::options_json(&d.options)
                || c["recipe"]["kind"] != d.kind.as_str()
                || name != d.sub_suite
            {
                return Err(format!(
                    "{}: manifest recipe options/kind/sub_suite differ from the recipe",
                    d.id()
                ));
            }
            defs.push(d);
        }
    }
    if defs.is_empty() {
        return Err("synth plates: no selected court clips".into());
    }
    Ok((m, defs))
}

pub fn main(args: &[String]) -> Result<bool, String> {
    let a = parse(args)?;
    let (m, defs) = selection(&a.input, &a.only)?;
    // Never let prepare_out_dir replace any part of the input suite.
    std::fs::create_dir_all(&a.out).map_err(|e| format!("{}: {e}", a.out.display()))?;
    let out = a.out.canonicalize().map_err(|e| e.to_string())?;
    let root = m.root.canonicalize().map_err(|e| e.to_string())?;
    if out.starts_with(&root) || root.starts_with(&out) {
        return Err("synth plates: --out must be separate from the source suite".into());
    }
    super::fileio::require_tools()?;
    let mut pass = true;
    for d in defs {
        let result = (|| {
            let (name, reference) = super::resolve_preset_with(d.preset, &d.params_owned())?;
            let sport = super::load_sport(&reference)?;
            let mut b = suite::build(&d, &sport)?;
            if b.spec.court.is_none() {
                return Err(format!("{}: not hardwood", d.id()));
            }
            b.spec.empty_floor = true;
            let args = suite::clip_args(&d, out.join(d.id()), a.threads);
            let r = super::run_spec(
                &args,
                &name,
                &sport,
                &b.spec,
                &b.field,
                true,
                &mut std::io::sink(),
            )?;
            Ok(r.passes())
        })();
        match result {
            Ok(ok) => {
                println!(
                    "synth plates: {}: {}",
                    d.id(),
                    if ok { "PASS" } else { "FAIL" }
                );
                pass &= ok;
            }
            Err(e) => {
                eprintln!("synth plates: {}: FAIL: {e}", d.id());
                pass = false;
            }
        }
    }
    Ok(pass)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plates_cli_rejects_turf_unknown_and_bad_threads() {
        let parse_text =
            |s: &str| parse(&s.split_whitespace().map(str::to_owned).collect::<Vec<_>>());
        assert!(parse_text("suite --out out --only SYN-OCCL").is_err());
        assert!(parse_text("suite --out out --only SYN-BB-BOGUS").is_err());
        assert!(parse_text("suite --out out --threads 0").is_err());
        assert!(parse_text("suite").is_err());
        let a = parse_text("suite --out out --threads 2").unwrap();
        assert_eq!(a.only, vec!["SYN-BB-OCCL", "SYN-BB-GLOSS"]);
        assert_eq!(a.threads, 2);
    }
}
