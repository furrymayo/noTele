//! Where a venue file meets the sport it names (card MB-01; SPEC §4.1,
//! §9.2): the frame cross-check and the venue's field model, the sport's
//! nominal layout with the venue's planes and markings applied.

use super::*;
use crate::field::{ArcBand, FieldExtent, FieldModel, Marking, PlaneId};
use crate::geometry::SurfacePoint;
use crate::sport::{FrameConvention, SportDefinition};

/// Tolerance of the inside-the-extent test for venue markings, metres (as
/// for sport markings).
const EXTENT_TOLERANCE_M: f64 = 1e-9;

fn inside(e: &FieldExtent, p: SurfacePoint) -> bool {
    let t = EXTENT_TOLERANCE_M;
    p.x >= e.x_min_m - t && p.x <= e.x_max_m + t && p.y >= e.y_min_m - t && p.y <= e.y_max_m + t
}

impl VenueFile {
    /// Checks the venue's frame against the sport's: `sport-frame` only
    /// with a sport whose `[frame] convention` is `stated`, and a sport
    /// that states its frame only with `sport-frame` (an error, not a
    /// silent no-op: a venue that recorded a sideline choice for such a
    /// sport would claim a choice it never made).
    pub fn check_frame(&self, sport: &SportDefinition) -> Result<(), FileError> {
        match (sport.frame_convention(), self.reference_sideline.as_str()) {
            (FrameConvention::CentreLines, REFERENCE_SIDELINE)
            | (FrameConvention::Stated { .. }, SPORT_FRAME) => Ok(()),
            (FrameConvention::CentreLines, _) => Err(FileError::new(
                "reference_sideline",
                format!(
                    "sport-frame needs a sport whose [frame] convention is \"stated\"; sport '{}' uses the centre lines (SPEC 4.1)",
                    sport.id()
                ),
            )),
            (FrameConvention::Stated { .. }, _) => Err(FileError::new(
                "reference_sideline",
                format!(
                    "sport '{}' states its own frame ([frame] convention = \"stated\"), so the venue records no sideline: expected sport-frame (SPEC 4.1)",
                    sport.id()
                ),
            )),
        }
    }

    /// The venue's field model: [`check_frame`](Self::check_frame), then
    /// the sport's layout on the venue's surface, every venue plane
    /// replacing the sport's plane of the same id or added, and every venue
    /// marking added on its surface (ground markings to `markings`, plane
    /// markings to `plane_markings`; polygons counter-clockwise, arcs with
    /// a positive sweep). A venue marking whose id is already used, whose
    /// plane is unknown or which leaves its surface's extent is an error
    /// naming its key. A schema-1 venue gives exactly
    /// `sport.field_model(surface, revision)`.
    pub fn field_model(&self, sport: &SportDefinition) -> Result<FieldModel, FileError> {
        self.check_frame(sport)?;
        let mut field = sport.field_model(self.surface.clone(), self.revision);
        for vp in &self.planes {
            match field.planes.iter_mut().find(|p| p.id == vp.plane.id) {
                Some(p) => *p = vp.plane.clone(),
                None => field.planes.push(vp.plane.clone()),
            }
        }
        for (i, m) in self.venue_markings.iter().enumerate() {
            let key = |k: &str| format!("venue_marking[{i}].{k}");
            let used = field
                .markings
                .iter()
                .chain(&field.plane_markings)
                .any(|x| x.id == m.id);
            if used {
                return Err(FileError::new(
                    key("id"),
                    format!("marking id '{}' is already used by the field model", m.id),
                ));
            }
            let extent = match m.surface {
                SurfaceRef::Ground => field.extent,
                SurfaceRef::Plane(id) => plane_extent(&field, id).ok_or_else(|| {
                    FileError::new(
                        key("surface"),
                        format!("no plane '{id}' in the sport or the venue"),
                    )
                })?,
            };
            let geometry = normalised(&m.geometry)
                .ok_or_else(|| FileError::new(key("shape"), "geometry is degenerate"))?;
            if !geometry_inside(&geometry, &extent) {
                return Err(FileError::new(
                    key("shape"),
                    format!(
                        "marking '{}' leaves its surface's extent (x or u {:.4}..{:.4}, y or v {:.4}..{:.4})",
                        m.id, extent.x_min_m, extent.x_max_m, extent.y_min_m, extent.y_max_m
                    ),
                ));
            }
            let marking = Marking {
                id: m.id.clone(),
                class: m.class,
                label: m.id.clone(),
                ordinal: None,
                surface: m.surface,
                verify: m.verify,
                geometry,
            };
            if m.surface.is_ground() {
                field.markings.push(marking);
            } else {
                field.plane_markings.push(marking);
            }
        }
        Ok(field)
    }
}

fn plane_extent(field: &FieldModel, id: PlaneId) -> Option<FieldExtent> {
    field.plane(&id).map(|p| p.extent())
}

/// Polygons counter-clockwise, arcs normalised (as sport markings are).
fn normalised(g: &MarkingGeometry) -> Option<MarkingGeometry> {
    match g {
        MarkingGeometry::Stripe { .. } => Some(g.clone()),
        MarkingGeometry::Polygon { vertices } => {
            let n = vertices.len();
            let a2: f64 = (0..n)
                .map(|k| {
                    let (a, b) = (vertices[k], vertices[(k + 1) % n]);
                    a.x * b.y - b.x * a.y
                })
                .sum();
            let mut v = vertices.clone();
            if a2 < 0.0 {
                v.reverse();
            }
            (a2 != 0.0).then_some(MarkingGeometry::Polygon { vertices: v })
        }
        MarkingGeometry::Arc { .. } => {
            let band = g.arc_band()?.ok()?;
            Some(MarkingGeometry::Arc {
                centre: band.centre,
                radius_m: band.radius_m,
                start_rad: band.start_rad,
                sweep_rad: band.sweep_rad,
                width_m: band.width_m,
            })
        }
    }
}

/// The marking's points (a stripe's ends, a polygon's vertices, an arc
/// band's bounding box) inside `e`, as for sport markings.
fn geometry_inside(g: &MarkingGeometry, e: &FieldExtent) -> bool {
    match g {
        MarkingGeometry::Stripe { a, b, .. } => inside(e, *a) && inside(e, *b),
        MarkingGeometry::Polygon { vertices } => vertices.iter().all(|p| inside(e, *p)),
        MarkingGeometry::Arc {
            centre,
            radius_m,
            start_rad,
            sweep_rad,
            width_m,
        } => ArcBand::new(*centre, *radius_m, *start_rad, *sweep_rad, *width_m).is_ok_and(|b| {
            let x = b.bounds();
            inside(e, SurfacePoint::new(x.x_min_m, x.y_min_m))
                && inside(e, SurfacePoint::new(x.x_max_m, x.y_max_m))
        }),
    }
}
