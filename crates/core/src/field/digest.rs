//! The canonical text of a field model's geometry and its digest (D-043,
//! `sport.field_digest` in annotation and venue files). Here in the core so
//! that every process that resolves a venue's sport file (the tools'
//! calibration and the render process, card M4-04) checks it the same way.

use std::fmt::Write as _;

use super::{FieldModel, MarkingClass, MarkingGeometry};

/// The name a marking class has in files.
pub fn class_name(c: MarkingClass) -> &'static str {
    match c {
        MarkingClass::Line => "line",
        MarkingClass::ShortMark => "short_mark",
        MarkingClass::Glyph => "glyph",
        MarkingClass::Region => "region",
    }
}

/// The canonical text of a field model's geometry (D-043): one line per
/// marking in id order, `marking <id> <class> <label> <ordinal or ->
/// <shape> <numbers>`, the numbers in metres or radians with 6 decimals
/// (`{:.6}`), after `sport <id>` and `extent <x_min> <x_max> <y_min>
/// <y_max>`. It changes only when the resolved geometry changes: not with
/// comments, unrelated presets or the order of tables in the sport file.
pub fn field_text(model: &FieldModel) -> String {
    let mut t = format!("sport {}\n", model.sport);
    let e = &model.extent;
    let _ = writeln!(
        t,
        "extent {:.6} {:.6} {:.6} {:.6}",
        e.x_min_m, e.x_max_m, e.y_min_m, e.y_max_m
    );
    let mut ms: Vec<_> = model.markings.iter().collect();
    ms.sort_by(|a, b| a.id.cmp(&b.id));
    for m in ms {
        let _ = write!(
            t,
            "marking {} {} {} {}",
            m.id,
            class_name(m.class),
            m.label,
            m.ordinal.map_or("-".to_owned(), |o| o.to_string())
        );
        match &m.geometry {
            MarkingGeometry::Stripe { a, b, width_m } => {
                let _ = write!(
                    t,
                    " stripe {:.6} {:.6} {:.6} {:.6} {:.6}",
                    a.x, a.y, b.x, b.y, width_m
                );
            }
            MarkingGeometry::Arc {
                centre,
                radius_m,
                start_rad,
                sweep_rad,
                width_m,
            } => {
                let _ = write!(
                    t,
                    " arc {:.6} {:.6} {:.6} {:.6} {:.6} {:.6}",
                    centre.x, centre.y, radius_m, start_rad, sweep_rad, width_m
                );
            }
            MarkingGeometry::Polygon { vertices } => {
                let _ = write!(t, " polygon");
                for p in vertices {
                    let _ = write!(t, " {:.6} {:.6}", p.x, p.y);
                }
            }
        }
        t.push('\n');
    }
    t
}

/// SHA-256 of [`field_text`], lowercase hex.
pub fn field_digest(model: &FieldModel) -> String {
    crate::hash::hex(&crate::hash::sha256(field_text(model).as_bytes()))
}
