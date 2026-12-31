//! The command-line names of sport files with presets (card MB-03a; carried
//! from the MB-02 review): one table for `synth` and `annotate`, so a name
//! like `bb-ncaa` or `bsb-ncaa` means the same file and preset in both.
//!
//! A name is `<prefix><preset>`: the prefix picks the sport file under
//! `data/sports/` and the family of picture the generator draws, the rest is
//! the preset the file is loaded with (docs/SPEC.md §9.2, §21.3).

/// Which kind of venue a sport file draws (the generator's renderer).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Family {
    /// A basketball court: hardwood floor under indoor lights (card M2-11).
    Court,
    /// A ballpark: the ground plus surface planes (card MB-03a).
    Ballpark,
}

/// One prefixed name family.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Prefix {
    pub prefix: &'static str,
    /// The sport file stem under `data/sports/`.
    pub sport: &'static str,
    pub family: Family,
    /// Example names, for messages.
    pub examples: &'static str,
}

/// Every prefixed name family.
pub const PREFIXES: [Prefix; 2] = [
    Prefix {
        prefix: "bb-",
        sport: "basketball",
        family: Family::Court,
        examples: "bb-ncaa, bb-nfhs, bb-nba",
    },
    Prefix {
        prefix: "bsb-",
        sport: "baseball",
        family: Family::Ballpark,
        examples: "bsb-ncaa, bsb-nfhs, bsb-mlb",
    },
];

/// The prefix of `name` and the rest after it (possibly empty), or `None`
/// for a name with no known prefix.
pub fn split(name: &str) -> Option<(&'static Prefix, &str)> {
    PREFIXES
        .iter()
        .find_map(|p| name.strip_prefix(p.prefix).map(|rest| (p, rest)))
}

/// The family of a prefixed name (`None` for any other name).
pub fn family(name: &str) -> Option<Family> {
    split(name).map(|(p, _)| p.family)
}

/// `(sport file stem, preset)` of a prefixed name; an error naming the
/// prefix when the preset is missing; `None` for a name with no prefix.
pub fn resolve(name: &str) -> Option<Result<(&'static str, &str), String>> {
    let (p, rest) = split(name)?;
    Some(if rest.is_empty() {
        Err(format!(
            "'{name}': the prefix '{}' needs a preset name after it ({}: data/sports/{}.toml with that preset)",
            p.prefix, p.examples, p.sport
        ))
    } else {
        Ok((p.sport, rest))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prefixes_resolve_to_their_file_and_preset() {
        assert_eq!(resolve("bb-ncaa"), Some(Ok(("basketball", "ncaa"))));
        assert_eq!(resolve("bsb-mlb"), Some(Ok(("baseball", "mlb"))));
        assert_eq!(resolve("ncaa"), None);
        assert_eq!(family("bb-nba"), Some(Family::Court));
        assert_eq!(family("bsb-nfhs"), Some(Family::Ballpark));
        assert_eq!(family("toy"), None);
        let e = resolve("bsb-").and_then(Result::err).unwrap_or_default();
        assert!(e.contains("bsb-") && e.contains("baseball.toml"), "{e}");
    }
}
