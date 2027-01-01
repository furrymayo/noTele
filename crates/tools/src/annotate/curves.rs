//! Feature curves of an annotation file (card MB-04; docs/SPEC.md §21.4):
//! a labelled image polyline per frame, the label `<kind>:<name>` from a
//! fixed, generic vocabulary.
//!
//! | kind | name | samples | what it is |
//! |---|---|---|---|
//! | `vertex` | `<marking>#<k>` | 1 | vertex `k` of a polygon marking (ground or plane) |
//! | `edge` | `<marking>#<k>` | 2 or more | on the edge from vertex `k` to `k + 1` |
//! | `plane_foot` | `<plane>` | 2 or more | where a plane meets the ground |
//! | `plane_edge` | `<plane>#<k>` | 2 or more | vertical edge or seam `k` of a vertical plane |
//! | `plane_top` | `<plane>` | 2 or more | a plane's top edge (its extent only; it calibrates nothing) |
//! | `plane_hinge` | `<plane>` | 2 or more | the known edge a hinged plane hangs from |
//! | `pole` | `<name>` | exactly 2 | a standing pole: its foot, then its top |
//!
//! `annotate check` checks the grammar, the markings and the sample counts;
//! which planes exist is the calibration's data (`data/calibration/`), so
//! a plane name is checked as a plane id here and against that file by
//! `calibrate venue`. The interactive page for drawing these is card MB-06's.

use super::check::FieldIndex;
use super::format::Curve;
use notele_core::field::PlaneId;

/// The kinds of a feature curve.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Kind {
    Vertex,
    Edge,
    PlaneFoot,
    PlaneEdge,
    PlaneTop,
    PlaneHinge,
    Pole,
}

/// The vocabulary: each kind's label prefix.
pub const KINDS: [(&str, Kind); 7] = [
    ("vertex", Kind::Vertex),
    ("edge", Kind::Edge),
    ("plane_foot", Kind::PlaneFoot),
    ("plane_edge", Kind::PlaneEdge),
    ("plane_top", Kind::PlaneTop),
    ("plane_hinge", Kind::PlaneHinge),
    ("pole", Kind::Pole),
];

/// A parsed label: its kind, its name and its index (`#k`) where the kind
/// takes one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Label {
    pub kind: Kind,
    pub name: String,
    pub index: Option<u32>,
}

impl Label {
    #[cfg(test)]
    pub fn text(&self) -> String {
        let prefix = KINDS
            .iter()
            .find(|(_, k)| *k == self.kind)
            .map_or("", |(p, _)| *p);
        match self.index {
            Some(i) => format!("{prefix}:{}#{i}", self.name),
            None => format!("{prefix}:{}", self.name),
        }
    }
}

/// Parses a feature-curve label.
pub fn parse(label: &str) -> Result<Label, String> {
    let (prefix, rest) = label
        .split_once(':')
        .ok_or_else(|| format!("`{label}` is not `<kind>:<name>`"))?;
    let kind = KINDS
        .iter()
        .find(|(p, _)| *p == prefix)
        .map(|(_, k)| *k)
        .ok_or_else(|| {
            format!(
                "unknown curve kind `{prefix}` (one of {})",
                KINDS.iter().map(|(p, _)| *p).collect::<Vec<_>>().join(", ")
            )
        })?;
    let indexed = matches!(kind, Kind::Vertex | Kind::Edge | Kind::PlaneEdge);
    let (name, index) = match rest.rsplit_once('#') {
        Some((n, i)) if indexed => (
            n.to_owned(),
            Some(
                i.parse::<u32>()
                    .map_err(|_| format!("`{label}`: `#{i}` is not an index"))?,
            ),
        ),
        _ if indexed => return Err(format!("`{label}` needs an index `#k`")),
        _ => (rest.to_owned(), None),
    };
    if name.is_empty() {
        return Err(format!("`{label}` has no name"));
    }
    if matches!(
        kind,
        Kind::PlaneFoot | Kind::PlaneEdge | Kind::PlaneTop | Kind::PlaneHinge
    ) && PlaneId::new(&name).is_none()
    {
        return Err(format!(
            "`{label}`: `{name}` is not a plane id ([a-z0-9_]+)"
        ));
    }
    Ok(Label { kind, name, index })
}

/// The sample count a kind needs: `(least, most)`.
pub fn samples_needed(kind: Kind) -> (usize, usize) {
    match kind {
        Kind::Vertex => (1, 1),
        Kind::Pole => (2, 2),
        _ => (2, usize::MAX),
    }
}

/// Checks one curve against the sport's markings (module docs).
pub fn check(c: &Curve, idx: &FieldIndex) -> Result<(), String> {
    let l = parse(&c.label)?;
    let (lo, hi) = samples_needed(l.kind);
    if c.samples.len() < lo || c.samples.len() > hi {
        return Err(if lo == hi {
            format!("{} sample(s); needs exactly {lo}", c.samples.len())
        } else {
            format!("{} sample(s); needs at least {lo}", c.samples.len())
        });
    }
    if matches!(l.kind, Kind::Vertex | Kind::Edge) {
        let (_, vertices) = idx
            .polygons
            .get(&l.name)
            .ok_or_else(|| format!("`{}` is not a polygon marking of the sport", l.name))?;
        let k = l.index.unwrap_or(0) as usize;
        if k >= vertices.len() {
            return Err(format!(
                "`{}` has {} vertices (0 to {})",
                l.name,
                vertices.len(),
                vertices.len() - 1
            ));
        }
    }
    Ok(())
}

/// The field geometry of a `vertex:` or `edge:` curve: its surface (`None`
/// for the ground) and the vertex, or the edge's two ends, in that surface's
/// coordinates.
pub fn polygon_feature(
    l: &Label,
    idx: &FieldIndex,
) -> Option<(Option<PlaneId>, [f64; 2], [f64; 2])> {
    let (plane, vertices) = idx.polygons.get(&l.name)?;
    let k = l.index? as usize;
    let a = *vertices.get(k)?;
    let b = vertices[(k + 1) % vertices.len()];
    Some((*plane, [a.0, a.1], [b.0, b.1]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn labels_parse_and_print_back() {
        for text in [
            "vertex:plate#2",
            "edge:plate#4",
            "plane_foot:wall",
            "plane_edge:wall#3",
            "plane_top:wall",
            "plane_hinge:slope",
            "pole:one",
        ] {
            assert_eq!(parse(text).unwrap().text(), text);
        }
        for bad in [
            "vertex:plate",
            "edge:plate#x",
            "plane_foot:Wall",
            "nope:x",
            "vertex:",
            "plane_top",
        ] {
            assert!(parse(bad).is_err(), "{bad}");
        }
        assert_eq!(samples_needed(Kind::Pole), (2, 2));
    }

    fn placed(u: f64, v: f64) -> crate::annotate::format::Placed {
        crate::annotate::format::Placed {
            u,
            v,
            click_u: u,
            click_v: v,
            snapped: false,
        }
    }

    #[test]
    fn curves_check_against_the_sport_and_round_trip_without_touching_old_files() {
        use crate::annotate::format::{self, FrameAnn};
        let (sport, _) = crate::annotate::load_sport_with("bsb-ncaa", &[]).unwrap();
        let idx = crate::annotate::field_index(&sport);
        let c = |label: &str, n: usize| Curve {
            label: label.into(),
            samples: (0..n).map(|i| placed(100.0 + i as f64, 200.0)).collect(),
        };
        assert!(check(&c("vertex:home_plate#4", 1), &idx).is_ok());
        assert!(
            check(&c("vertex:pitchers_plate#3", 1), &idx).is_ok(),
            "a plane marking's vertex"
        );
        assert!(
            check(&c("vertex:home_plate#5", 1), &idx)
                .unwrap_err()
                .contains("vertices")
        );
        assert!(
            check(&c("edge:home_plate#2", 1), &idx)
                .unwrap_err()
                .contains("at least 2")
        );
        assert!(
            check(&c("vertex:foul_line#0", 1), &idx)
                .unwrap_err()
                .contains("polygon")
        );
        assert!(check(&c("plane_foot:backstop_pad", 3), &idx).is_ok());
        assert!(
            check(&c("pole:one", 3), &idx)
                .unwrap_err()
                .contains("exactly 2")
        );
        // A frame without curves writes exactly as before (no key); with one,
        // it reads back equal.
        let mut fa = FrameAnn {
            note: "n".into(),
            ..FrameAnn::default()
        };
        let text = serde_json::to_string(&format::frame_json_for_test(3, &fa)).unwrap();
        assert!(!text.contains("curves"));
        fa.curves.push(c("edge:home_plate#2", 3));
        let v = format::frame_json_for_test(3, &fa);
        assert_eq!(format::frame_from_json_for_test(&v).unwrap(), (3, fa));
    }
}
