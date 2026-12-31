//! Golden digests of the shipped sport files (docs/PLAN.md M2-09): the
//! football files and the toy file must load to exactly the same markings,
//! extent and constants as before parameters existed, with the default
//! wrong-graphic limit (6 in). The digests were taken on main at `c6b941e`
//! (M2-08 merged) with this same function; a change here means a sport file
//! or the layout changed, which is a decision, not an accident.
//!
//! Card MB-01 (docs/ACCEPTANCE.md T-PLANE, "Schema") widens the net before
//! any type changes: every preset of every shipped sport file, its rule
//! graphics over a set of states, its D-043 field digest, every shipped
//! graphics file on every preset it loads with, a frozen copy of the
//! schema-1 toy file and the venue-file fixtures. Those digests were taken
//! on main at `93cd6b4` (before MB-01 changed a type) and must never change:
//! a later commit may change how the text below is written only so that a
//! new field at its schema-1 default contributes nothing.
//!
//! The shipped toy file moved to schema 2 in card MB-01 (it gained surface
//! planes). Its schema-1 part, the ground (extent, ground markings,
//! constants, enums, the ground rule graphics and the ground field text),
//! is checked against the values recorded for it; the frozen schema-1 copy
//! is checked whole against the same values.

use super::{NCAA, NFHS, NFL, TOY, load};
use crate::field::digest::field_digest;
use crate::field::{Marking, SurfaceModel, SurfaceRef};
use crate::gate::WRONG_LINE_LIMIT_M;
use crate::scene::{Anchor, Graphic};
use crate::sport::graphics::GraphicsFile;
use crate::sport::{FrameConvention, GameState, LoadOptions, SportDefinition, Value};
use std::collections::BTreeSet;

pub(crate) const BASKETBALL: &str = include_str!("../../../../../data/sports/basketball.toml");
/// `data/sports/toy.toml` as it was at schema 1 (main `93cd6b4`), frozen
/// so the shipped toy file can move on (card MB-01) while this copy proves
/// that schema-1 content still loads to the same model and graphics.
pub(crate) const TOY_SCHEMA1: &str = include_str!("toy-schema1.toml");
const GRAPHICS_FILES: [(&str, &str); 3] = [
    (
        "bb-ad-test.toml",
        include_str!("../../../../../data/graphics/bb-ad-test.toml"),
    ),
    (
        "bb-first-use.toml",
        include_str!("../../../../../data/graphics/bb-first-use.toml"),
    ),
    (
        "bb-test.toml",
        include_str!("../../../../../data/graphics/bb-test.toml"),
    ),
];
const COURT_PRESETS: [&str; 3] = ["ncaa", "nfhs", "nba"];

/// FNV-1a 64 over `text`.
fn fnv(text: &str) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in text.bytes() {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

/// One marking as the derived `Debug` of a schema-1 marking printed it.
/// Fields added by card MB-01 are printed only when they differ from their
/// schema-1 default (`surface` ground, `verify` true), so a schema-1
/// marking's text is unchanged.
pub(crate) fn marking_text(m: &Marking) -> String {
    let mut extra = String::new();
    if m.surface != SurfaceRef::Ground {
        extra.push_str(&format!(", surface: {:?}", m.surface));
    }
    if !m.verify {
        extra.push_str(", verify: false");
    }
    format!(
        "Marking {{ id: {:?}, class: {:?}, label: {:?}, ordinal: {:?}{extra}, geometry: {:?} }}",
        m.id, m.class, m.label, m.ordinal, m.geometry
    )
}

/// One graphic as the derived `Debug` of a schema-1 graphic printed it.
/// Fields added by card MB-01 are printed only when they differ from their
/// schema-1 default (the anchor's `surface` ground, no `wrong_limit_m`).
pub(crate) fn graphic_text(g: &Graphic) -> String {
    let anchor = match &g.anchor {
        Anchor::Field {
            origin,
            heading_rad,
            surface,
        } => {
            let on = match surface {
                SurfaceRef::Ground => String::new(),
                other => format!(", surface: {other:?}"),
            };
            format!("Field {{ origin: {origin:?}, heading_rad: {heading_rad:?}{on} }}")
        }
        other => format!("{other:?}"),
    };
    let limit = g
        .wrong_limit_m
        .map_or(String::new(), |w| format!(", wrong_limit_m: {w:?}"));
    format!(
        "Graphic {{ id: {:?}, anchor: {anchor}, plane: {:?}, shape: {:?}, style: {:?}, taken: {:?}, take_fade_frames: {:?}{limit} }}",
        g.id, g.plane, g.shape, g.style, g.taken, g.take_fade_frames
    )
}

/// FNV-1a 64 over the `Debug` text of what a sport file produces. `Debug` of
/// an `f64` is its shortest round-trip form, so the digest is exact.
pub(crate) fn digest(d: &SportDefinition) -> u64 {
    fnv(&model_text(d, false))
}

/// [`digest`] of the ground part only (no frame convention, planes or
/// plane markings).
pub(crate) fn ground_digest(d: &SportDefinition) -> u64 {
    fnv(&model_text(d, true))
}

fn model_text(d: &SportDefinition, ground_only: bool) -> String {
    let mut text = String::new();
    text.push_str(&format!("{:?}\n", d.extent()));
    for m in d.markings() {
        text.push_str(&marking_text(m));
        text.push('\n');
    }
    for c in d.constants() {
        text.push_str(&format!("{} = {:?} {:?}\n", c.name, c.value, c.basis));
    }
    for (name, variants) in d.enums() {
        text.push_str(&format!("enum {name} = {variants:?}\n"));
    }
    if ground_only {
        return text;
    }
    // Card MB-01: present only in schema-2 files that use them.
    if let FrameConvention::Stated { origin_note } = d.frame_convention() {
        text.push_str(&format!("frame stated {origin_note:?}\n"));
    }
    for p in d.planes() {
        text.push_str(&format!("{p:?}\n"));
    }
    for m in d.plane_markings() {
        text.push_str(&marking_text(m));
        text.push('\n');
    }
    text
}

/// The states the rule graphics are digested at: the initial state, then
/// every action applied once to it (an action with parameters once with
/// every parameter at its declared minimum and once at its maximum, where
/// both are declared). Refused actions are skipped.
fn states(d: &SportDefinition) -> Vec<(String, GameState)> {
    let init = d.initial_state();
    let mut out = vec![("initial".to_owned(), init.clone())];
    for a in d.actions() {
        let ends: Vec<Vec<(String, Value)>> = if a.params.is_empty() {
            vec![Vec::new()]
        } else {
            let lo: Option<Vec<_>> = a
                .params
                .iter()
                .map(|p| p.min.clone().map(|v| (p.name.clone(), v)))
                .collect();
            let hi: Option<Vec<_>> = a
                .params
                .iter()
                .map(|p| p.max.clone().map(|v| (p.name.clone(), v)))
                .collect();
            [lo, hi].into_iter().flatten().collect()
        };
        for (k, args) in ends.iter().enumerate() {
            let refs: Vec<(&str, Value)> =
                args.iter().map(|(n, v)| (n.as_str(), v.clone())).collect();
            if let Ok(s) = d.apply(&init, &a.name, &refs) {
                out.push((format!("{}#{k}", a.name), s));
            }
        }
    }
    out
}

/// FNV-1a 64 over the rule graphics (templates, then every visible graphic
/// and every failure at each of [`states`], nothing taken).
pub(crate) fn graphics_digest(d: &SportDefinition) -> u64 {
    fnv(&graphics_text(d, false))
}

/// [`graphics_digest`] of the ground rule graphics only.
pub(crate) fn ground_graphics_digest(d: &SportDefinition) -> u64 {
    fnv(&graphics_text(d, true))
}

fn graphics_text(d: &SportDefinition, ground_only: bool) -> String {
    let ground: BTreeSet<u32> = d
        .graphics
        .iter()
        .filter(|t| !ground_only || t.surface.is_ground())
        .map(|t| t.id.0)
        .collect();
    let mut text = String::new();
    for (id, name) in d
        .graphic_templates()
        .filter(|(id, _)| ground.contains(&id.0))
    {
        text.push_str(&format!("template {} {name}\n", id.0));
    }
    for (label, s) in states(d) {
        text.push_str(&format!("state {label} {s:?}\n"));
        let b = d.graphics(&s, &BTreeSet::new());
        for g in b.graphics.iter().filter(|g| ground.contains(&g.id.0)) {
            text.push_str(&graphic_text(g));
            text.push('\n');
        }
        for f in b.failures.iter().filter(|f| ground.contains(&f.id.0)) {
            text.push_str(&format!("failure {f:?}\n"));
        }
    }
    text
}

/// FNV-1a 64 over a loaded graphics file: images, names and graphics.
pub(crate) fn graphics_file_digest(f: &GraphicsFile) -> u64 {
    let mut text = format!("sport {}\n", f.sport_id());
    for im in f.images() {
        text.push_str(&format!("{im:?}\n"));
    }
    for (g, n) in f.graphics().iter().zip(f.graphic_names()) {
        text.push_str(&format!("{n} {}\n", graphic_text(g)));
    }
    fnv(&text)
}

fn check(origin: &str, text: &str, want: u64) {
    check_with(origin, text, want, digest);
}

fn check_with(origin: &str, text: &str, want: u64, f: fn(&SportDefinition) -> u64) {
    let d = load(origin, text);
    assert_eq!(
        f(&d),
        want,
        "{origin}: markings, extent or constants changed (got {:#018x})",
        f(&d)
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

/// The shipped toy is schema 2 since card MB-01: its ground part is the
/// recorded schema-1 toy's.
#[test]
fn toy_is_unchanged() {
    check_with("toy.toml", TOY, GOLDEN_TOY, ground_digest);
    assert_eq!(load("toy.toml", TOY).schema_version(), 2);
}

#[test]
fn frozen_schema1_toy_is_unchanged() {
    check("toy-schema1.toml", TOY_SCHEMA1, GOLDEN_TOY);
}

const GOLDEN_NCAA: u64 = 0xfc00_f45d_99bb_c38d;
const GOLDEN_NFL: u64 = 0x9a47_516d_8e19_b619;
const GOLDEN_NFHS: u64 = 0x1121_a208_2ba1_52e2;
const GOLDEN_TOY: u64 = 0xe77d_ec54_6008_9a5b;

/// One sport file and preset: model digest, graphics digest, D-043 field
/// digest (card MB-01; taken on main `93cd6b4`).
struct Golden {
    origin: &'static str,
    text: &'static str,
    preset: Option<&'static str>,
    model: u64,
    graphics: u64,
    field: &'static str,
    /// Check only the ground part (a shipped file that moved to schema 2
    /// with planes; its frozen schema-1 copy is checked whole).
    ground_view: bool,
}

fn load_golden(g: &Golden) -> SportDefinition {
    let options = g
        .preset
        .map_or_else(LoadOptions::default, LoadOptions::preset);
    match SportDefinition::from_toml_str_with(g.origin, g.text, &options) {
        Ok(d) => d,
        Err(e) => panic!("{} {:?} failed to load:\n{e}", g.origin, g.preset),
    }
}

const GOLDEN_PRESETS: [Golden; 8] = [
    Golden {
        origin: "ncaa.toml",
        text: NCAA,
        preset: None,
        model: GOLDEN_NCAA,
        graphics: 0xfc19_c549_fbeb_7674,
        field: "e513360733a9a9fd28ee73be91be9b6f1c883baed028e16bf7485b777ef0b4b0",
        ground_view: false,
    },
    Golden {
        origin: "nfl.toml",
        text: NFL,
        preset: None,
        model: GOLDEN_NFL,
        graphics: 0xfc19_c549_fbeb_7674,
        field: "8141ad034424e429cc0a6d1b399e26ee36a6ca3823868b408bd7cadb37ee723a",
        ground_view: false,
    },
    Golden {
        origin: "nfhs.toml",
        text: NFHS,
        preset: None,
        model: GOLDEN_NFHS,
        graphics: 0xfc19_c549_fbeb_7674,
        field: "2f33a116b0baa7a7f7348d41aa8583d705617528749c1579904dc19f3bac5763",
        ground_view: false,
    },
    Golden {
        origin: "basketball.toml",
        text: BASKETBALL,
        preset: Some("ncaa"),
        model: 0x4e4e_bcff_1c64_4412,
        graphics: 0x3d74_3a21_5895_bfab,
        field: "cc6012e73954be71419f64421ecb70d81d1f8eae60192c6166fdbf3d40f9cf3a",
        ground_view: false,
    },
    Golden {
        origin: "basketball.toml",
        text: BASKETBALL,
        preset: Some("nfhs"),
        model: 0x299d_6ec1_ad08_bd3b,
        graphics: 0x3d74_3a21_5895_bfab,
        field: "b68641b3d839f06af10e533106820961ac9b0b64edb7ccdbc9d2a60e58ec1ecd",
        ground_view: false,
    },
    Golden {
        origin: "basketball.toml",
        text: BASKETBALL,
        preset: Some("nba"),
        model: 0x5bbb_c08e_569b_79d1,
        graphics: 0x3d74_3a21_5895_bfab,
        field: "2c7deddc8f1face7df7d61026396ae886445e9a62c0eae05b1642a9675c7dfc2",
        ground_view: false,
    },
    Golden {
        origin: "toy.toml",
        text: TOY,
        preset: None,
        model: GOLDEN_TOY,
        graphics: 0x7ba4_f2b1_0930_07f2,
        field: "6faf7856dfc59725719a3d7e09b6d7f2a955bac81b611f9db4d3d1a59ed8fdcd",
        ground_view: true,
    },
    Golden {
        origin: "toy-schema1.toml",
        text: TOY_SCHEMA1,
        preset: None,
        model: GOLDEN_TOY,
        graphics: 0x7ba4_f2b1_0930_07f2,
        field: "6faf7856dfc59725719a3d7e09b6d7f2a955bac81b611f9db4d3d1a59ed8fdcd",
        ground_view: false,
    },
];

/// Every preset of every shipped sport file (and the frozen schema-1 toy)
/// loads to the recorded model, rule graphics and field digest.
#[test]
fn every_shipped_preset_model_and_graphics_are_unchanged() {
    let mut bad = Vec::new();
    for g in &GOLDEN_PRESETS {
        let d = load_golden(g);
        let mut field = d.field_model(SurfaceModel::Flat, 0);
        let (m, gr) = if g.ground_view {
            field.planes.clear();
            field.plane_markings.clear();
            (ground_digest(&d), ground_graphics_digest(&d))
        } else {
            (digest(&d), graphics_digest(&d))
        };
        let f = field_digest(&field);
        if (m, gr, f.as_str()) != (g.model, g.graphics, g.field) {
            bad.push(format!(
                "{} {:?}: model {m:#018x} graphics {gr:#018x} field {f}",
                g.origin, g.preset
            ));
        }
    }
    assert!(bad.is_empty(), "changed:\n{}", bad.join("\n"));
}

/// `(file, preset, digest)` of every shipped graphics file on every court
/// preset it loads with (card MB-01; taken on main `93cd6b4`).
const GOLDEN_GRAPHICS_FILES: [(&str, &str, u64); 9] = [
    ("bb-ad-test.toml", "ncaa", 0x0e28_845e_f82c_41ce),
    ("bb-ad-test.toml", "nfhs", 0x167c_a404_08fe_7bcd),
    ("bb-ad-test.toml", "nba", 0x0e28_845e_f82c_41ce),
    ("bb-first-use.toml", "ncaa", 0x206b_0199_cb5a_c81b),
    ("bb-first-use.toml", "nfhs", 0x654f_bc25_bb24_c5b9),
    ("bb-first-use.toml", "nba", 0x60fe_b042_844d_67e1),
    ("bb-test.toml", "ncaa", 0x85d4_589f_318c_93bf),
    ("bb-test.toml", "nfhs", 0x85d4_589f_318c_93bf),
    ("bb-test.toml", "nba", 0x85d4_589f_318c_93bf),
];

#[test]
fn every_shipped_graphics_file_is_unchanged() {
    let mut got = Vec::new();
    for (name, text) in GRAPHICS_FILES {
        for preset in COURT_PRESETS {
            let sport = SportDefinition::from_toml_str_with(
                "basketball.toml",
                BASKETBALL,
                &LoadOptions::preset(preset),
            )
            .unwrap_or_else(|e| panic!("basketball {preset}: {e}"));
            if let Ok(f) = GraphicsFile::from_toml_str(name, text, &sport) {
                got.push((name, preset, graphics_file_digest(&f)));
            }
        }
    }
    let want: Vec<(&str, &str, u64)> = GOLDEN_GRAPHICS_FILES.to_vec();
    assert_eq!(
        got,
        want,
        "graphics files changed:\n{}",
        got.iter()
            .map(|(n, p, d)| format!("(\"{n}\", \"{p}\", {d:#018x}),"))
            .collect::<Vec<_>>()
            .join("\n")
    );
}

/// The digest functions above ignore a new field only at its schema-1
/// default: a non-default value of each field card MB-01 added changes
/// them (so the recorded digests can never be kept by hiding a change).
#[test]
fn non_default_new_fields_change_the_digest_text() {
    use crate::field::PlaneId;
    let d = load("toy-schema1.toml", TOY_SCHEMA1);
    let m = d.markings()[0].clone();
    let base = marking_text(&m);
    let on_plane = Marking {
        surface: SurfaceRef::Plane(PlaneId::new("face").unwrap()),
        ..m.clone()
    };
    let no_verify = Marking {
        verify: false,
        ..m.clone()
    };
    assert_ne!(marking_text(&on_plane), base);
    assert_ne!(marking_text(&no_verify), base);
    assert_eq!(
        marking_text(&m),
        format!("{:?}", m).replace(", surface: Ground, verify: true", "")
    );

    let g = d.graphics(&d.initial_state(), &BTreeSet::new()).graphics[0].clone();
    let base = graphic_text(&g);
    let mut moved = g.clone();
    if let Anchor::Field { surface, .. } = &mut moved.anchor {
        *surface = SurfaceRef::Plane(PlaneId::new("face").unwrap());
    }
    let limited = Graphic {
        wrong_limit_m: Some(0.05),
        ..g.clone()
    };
    assert_ne!(graphic_text(&moved), base);
    assert_ne!(graphic_text(&limited), base);
    assert_eq!(
        graphic_text(&g),
        format!("{:?}", g)
            .replace(", surface: Ground", "")
            .replace(", wrong_limit_m: None", "")
    );
}
