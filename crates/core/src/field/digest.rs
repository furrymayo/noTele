//! The canonical text of a field model's geometry and its digest (D-043,
//! `sport.field_digest` in annotation and venue files). Here in the core so
//! that every process that resolves a venue's sport file (the tools'
//! calibration and the render process, card M4-04) checks it the same way.

use std::fmt::Write as _;

use super::{FieldModel, MarkingClass, MarkingGeometry, SurfaceRef};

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
///
/// Card MB-01 adds, only where a model has them (so a schema-1 model's
/// text is unchanged): one `plane <id> <a_x> <a_y> <b_x> <b_y> <z0> <tilt>
/// <v_min> <v_max>` line per surface plane in id order after the extent;
/// the markings on planes among the others in id order, with ` on <plane
/// id>` after the ordinal; and ` noverify` after the ordinal of a marking
/// the live verifier may not sample.
pub fn field_text(model: &FieldModel) -> String {
    let mut t = format!("sport {}\n", model.sport);
    let e = &model.extent;
    let _ = writeln!(
        t,
        "extent {:.6} {:.6} {:.6} {:.6}",
        e.x_min_m, e.x_max_m, e.y_min_m, e.y_max_m
    );
    let mut planes: Vec<_> = model.planes.iter().collect();
    planes.sort_by_key(|p| p.id);
    for p in planes {
        let _ = writeln!(
            t,
            "plane {} {:.6} {:.6} {:.6} {:.6} {:.6} {:.6} {:.6} {:.6}",
            p.id,
            p.base_a.x,
            p.base_a.y,
            p.base_b.x,
            p.base_b.y,
            p.base_z_m,
            p.tilt_rad,
            p.v_min_m,
            p.v_max_m
        );
    }
    let mut ms: Vec<_> = model
        .markings
        .iter()
        .chain(model.plane_markings.iter())
        .collect();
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
        if let SurfaceRef::Plane(id) = m.surface {
            let _ = write!(t, " on {id}");
        }
        if !m.verify {
            t.push_str(" noverify");
        }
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
