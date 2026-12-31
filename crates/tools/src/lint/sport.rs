//! `lint-sport` (docs/ACCEPTANCE.md T-ONE-ENGINE, static part; docs/SPEC.md
//! §9.3, brief §2.6 "a sport is data, not a code path"): no sport-specific
//! identifier or string in the engine crates.
//!
//! Scanned: every workspace crate except `notele-tools` (offline tooling may
//! name presets), non-test code only (unit tests may load the football
//! presets by name). Identifiers and string literals are split into words;
//! a hit is one of `SPORT_WORDS` or a run of words in `SPORT_PHRASES`.
//! Comments are not scanned: prose may explain football. Sport data files
//! (`data/sports/*.toml`) are data and are not scanned.

use crate::report::{Metric, Op};
use crate::rustsrc::{Tok, lex, test_mask, words};
use crate::workspace;

/// Crates allowed to name sports.
pub const EXEMPT_CRATES: &[&str] = &["notele-tools"];

/// Single words that only mean something in a sport.
pub const SPORT_WORDS: &[&str] = &[
    "football",
    "gridiron",
    "soccer",
    "rugby",
    "lacrosse",
    "hockey",
    "basketball",
    "baseball",
    "softball",
    "volleyball",
    "yard",
    "yards",
    "yardline",
    "yardage",
    "scrimmage",
    "touchdown",
    "endzone",
    "hashmark",
    "hashmarks",
    "redzone",
    "goaltogo",
    "firstdown",
    "kickoff",
    "punt",
    "quarterback",
    "offside",
    "nfl",
    "ncaa",
    "nfhs",
    // Baseball (card MB-01, docs/SPEC.md §21.9). Not the bare words
    // `plate` or `pitch`, which the engine uses in their generic sense (a
    // reference plate, a stride), nor `zone` or `strike`.
    "mound",
    "backstop",
    "pitcher",
    "batter",
    "catcher",
    "umpire",
    "inning",
    "mlb",
];

/// Word sequences that only mean something in a sport.
pub const SPORT_PHRASES: &[&[&str]] = &[
    &["first", "down"],
    &["fourth", "down"],
    &["end", "zone"],
    &["hash", "mark"],
    &["hash", "marks"],
    &["red", "zone"],
    &["goal", "to", "go"],
    &["goal", "line"],
    &["down", "and", "distance"],
    &["home", "plate"],
    &["strike", "zone"],
];

/// The sport term in this identifier or text, if any.
pub fn sport_term(text: &str) -> Option<String> {
    let w = words(text);
    if let Some(x) = w.iter().find(|x| SPORT_WORDS.contains(&x.as_str())) {
        return Some(x.clone());
    }
    for p in SPORT_PHRASES {
        if w.windows(p.len())
            .any(|win| win.iter().zip(p.iter()).all(|(a, b)| a == b))
        {
            return Some(p.join(" "));
        }
    }
    None
}

/// Hits in one file: `path:line: 'token' (term)`.
pub fn check_file(path: &str, src: &str) -> Vec<String> {
    let toks = lex(src);
    let mask = test_mask(&toks);
    let mut out = Vec::new();
    for (t, m) in toks.iter().zip(&mask) {
        if *m {
            continue;
        }
        let (text, what) = match &t.tok {
            Tok::Ident(s) => (s.as_str(), "identifier"),
            Tok::Str(s) => (s.as_str(), "string"),
            _ => continue,
        };
        if let Some(term) = sport_term(text) {
            let shown: String = text.chars().take(60).collect();
            out.push(format!(
                "{path}:{}: {what} '{shown}' names a sport ('{term}'); sports are data (docs/SPEC.md §9.3)",
                t.line
            ));
        }
    }
    out
}

pub fn main(args: &[String]) -> Result<bool, String> {
    super::no_args("lint-sport", args)?;
    let root = workspace::root()?;
    let mut violations = Vec::new();
    let mut files = 0usize;
    for c in workspace::crate_dirs(&root)?
        .iter()
        .filter(|c| !EXEMPT_CRATES.contains(&c.name.as_str()))
    {
        for f in c.rust_files.iter().filter(|f| !workspace::is_test_path(f)) {
            let src = std::fs::read_to_string(root.join(f)).map_err(|e| format!("{f}: {e}"))?;
            files += 1;
            violations.extend(check_file(f, &src));
        }
    }
    let metrics = vec![
        Metric::judged(
            "sport_terms_in_engine_crates",
            violations.len() as f64,
            "count",
            Op::Le,
            0.0,
        ),
        Metric::info("files_scanned", files as f64, "count"),
    ];
    super::finish(
        "T-ONE-ENGINE.lint-sport",
        &violations,
        metrics,
        "workspace-rust-sources",
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn terms() {
        assert_eq!(sport_term("first_down_line").as_deref(), Some("first down"));
        assert_eq!(sport_term("FirstDown").as_deref(), Some("first down"));
        assert_eq!(sport_term("yards_to_metres").as_deref(), Some("yards"));
        assert_eq!(sport_term("the NCAA preset").as_deref(), Some("ncaa"));
        assert_eq!(sport_term("goal to go").as_deref(), Some("goal to go"));
        assert_eq!(sport_term("shutdown"), None);
        assert_eq!(sport_term("pointer_down"), None);
        assert_eq!(sport_term("Hash"), None);
        assert_eq!(sport_term("line_scale"), None);
        assert_eq!(sport_term("goal"), None);
    }

    /// Card MB-01 (SPEC §21.9): the baseball words and phrases are caught;
    /// the generic `plate`, `pitch`, `zone` and `strike` are not.
    #[test]
    fn baseball_terms() {
        for (text, term) in [
            ("mound_slope", "mound"),
            ("BackstopPad", "backstop"),
            ("the pitcher's plate", "pitcher"),
            ("batter_height", "batter"),
            ("catcher_box", "catcher"),
            ("umpire", "umpire"),
            ("inning_break", "inning"),
            ("MLB preset", "mlb"),
            ("baseball", "baseball"),
            ("softball", "softball"),
            ("home_plate_front", "home plate"),
            ("HomePlate", "home plate"),
            ("strike zone box", "strike zone"),
            ("StrikeZone", "strike zone"),
        ] {
            assert_eq!(sport_term(text).as_deref(), Some(term), "{text}");
        }
        for text in [
            "reference_plate",
            "plate_capture",
            "pitch_bytes",
            "row_pitch",
            "zone_tint",
            "strike_through",
            "home_dir",
            "battery",
        ] {
            assert_eq!(sport_term(text), None, "{text}");
        }
    }

    #[test]
    fn comments_and_tests_are_skipped_code_and_strings_are_not() {
        let src = "//! The first-down line is data.\n/// yards\nfn draw(stripe: u8) {}\nconst K: &str = \"football\";\nfn scrimmage_x() {}\n#[cfg(test)]\nmod tests { fn ncaa_preset_loads() { let _ = \"nfl\"; } }\n";
        let v = check_file("x.rs", src);
        assert_eq!(v.len(), 2, "{v:#?}");
        assert!(v[0].starts_with("x.rs:4: string 'football'"));
        assert!(v[1].starts_with("x.rs:5: identifier 'scrimmage_x'"));
    }
}
