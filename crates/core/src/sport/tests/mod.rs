//! Tests of the sport-data module. Sport words (yards, football, the preset
//! names) are allowed here and nowhere else in `notele-core` (`lint-sport`
//! skips files under `tests/`).

mod errors;
mod expr;
mod fuzz;
mod golden;
mod params;
mod planes;
mod presets;
mod rules;

use super::*;

pub(crate) const NCAA: &str = include_str!("../../../../../data/sports/ncaa.toml");
pub(crate) const NFL: &str = include_str!("../../../../../data/sports/nfl.toml");
pub(crate) const NFHS: &str = include_str!("../../../../../data/sports/nfhs.toml");
pub(crate) const TOY: &str = include_str!("../../../../../data/sports/toy.toml");

pub(crate) fn load(origin: &str, text: &str) -> SportDefinition {
    match SportDefinition::from_toml_str(origin, text) {
        Ok(d) => d,
        Err(e) => panic!("{origin} failed to load:\n{e}"),
    }
}

pub(crate) fn ncaa() -> SportDefinition {
    load("ncaa.toml", NCAA)
}

pub(crate) fn nfl() -> SportDefinition {
    load("nfl.toml", NFL)
}

pub(crate) fn nfhs() -> SportDefinition {
    load("nfhs.toml", NFHS)
}

pub(crate) fn toy() -> SportDefinition {
    load("toy.toml", TOY)
}

/// Metres per yard, foot and inch, written independently of the data files.
pub(crate) const YD: f64 = 0.9144;
pub(crate) const FT: f64 = 0.3048;
pub(crate) const IN: f64 = 0.0254;

pub(crate) fn close(a: f64, b: f64) -> bool {
    (a - b).abs() <= 1e-9
}

#[track_caller]
pub(crate) fn assert_close(a: f64, b: f64, what: &str) {
    assert!(close(a, b), "{what}: {a} != {b} (diff {:e})", (a - b).abs());
}
