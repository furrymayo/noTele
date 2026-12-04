//! Golden digests of the shipped sport files (docs/PLAN.md M2-09): the
//! football files and the toy file must load to exactly the same markings,
//! extent and constants as before parameters existed, with the default
//! wrong-graphic limit (6 in). The digests were taken on main at `c6b941e`
//! (M2-08 merged) with this same function; a change here means a sport file
//! or the layout changed, which is a decision, not an accident.

use super::{NCAA, NFHS, NFL, TOY, load};
use crate::gate::WRONG_LINE_LIMIT_M;
use crate::sport::SportDefinition;

/// FNV-1a 64 over the `Debug` text of what a sport file produces. `Debug` of
/// an `f64` is its shortest round-trip form, so the digest is exact.
pub(crate) fn digest(d: &SportDefinition) -> u64 {
    let mut text = String::new();
    text.push_str(&format!("{:?}\n", d.extent()));
    for m in d.markings() {
        text.push_str(&format!("{m:?}\n"));
    }
    for c in d.constants() {
        text.push_str(&format!("{} = {:?} {:?}\n", c.name, c.value, c.basis));
    }
    for (name, variants) in d.enums() {
        text.push_str(&format!("enum {name} = {variants:?}\n"));
    }
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in text.bytes() {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

fn check(origin: &str, text: &str, want: u64) {
    let d = load(origin, text);
    assert_eq!(
        digest(&d),
        want,
        "{origin}: markings, extent or constants changed (got {:#018x})",
        digest(&d)
    );
    assert_eq!(
        d.wrong_limit_m(),
        WRONG_LINE_LIMIT_M,
        "{origin}: default limit"
    );
    assert!(d.parameters().is_empty(), "{origin}: has no parameters");
    assert!(d.presets().is_empty(), "{origin}: has no presets");
    assert_eq!(d.preset(), None);
}

#[test]
fn ncaa_is_unchanged() {
    check("ncaa.toml", NCAA, GOLDEN_NCAA);
}

#[test]
fn nfl_is_unchanged() {
    check("nfl.toml", NFL, GOLDEN_NFL);
}

#[test]
fn nfhs_is_unchanged() {
    check("nfhs.toml", NFHS, GOLDEN_NFHS);
}

#[test]
fn toy_is_unchanged() {
    check("toy.toml", TOY, GOLDEN_TOY);
}

const GOLDEN_NCAA: u64 = 0xfc00_f45d_99bb_c38d;
const GOLDEN_NFL: u64 = 0x9a47_516d_8e19_b619;
const GOLDEN_NFHS: u64 = 0x1121_a208_2ba1_52e2;
const GOLDEN_TOY: u64 = 0xe77d_ec54_6008_9a5b;
