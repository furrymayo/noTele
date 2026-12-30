//! Where a venue file meets the sport it names (card MB-01; SPEC §4.1,
//! §9.2): the frame cross-check, the venue's sport (the sport with the
//! venue's planes, every plane item re-checked against them) and the
//! venue's field model (that sport's layout with the venue's markings).

use super::*;
use crate::field::{FieldExtent, FieldModel, Marking, PlaneId};
use crate::sport::{FrameConvention, SportDefinition};

impl VenueFile {
    /// The venue's sport: [`check_frame`](Self::check_frame), then `sport`
    /// with every venue plane replacing the sport's plane of the same id or
    /// added (`SportDefinition::with_planes`), and every plane marking and
    /// plane rule graphic the sport can produce re-checked against the final
    /// planes (rule graphics over the loader's state sampling). A graphics
    /// file loaded against the result is checked against the final planes
    /// too, and so is its run-time evaluation. An item that leaves a final
    /// plane is an error keyed `plane[i]` (the venue's plane) naming every
    /// offending item; nothing is clipped.
    pub fn sport(&self, sport: &SportDefinition) -> Result<SportDefinition, FileError> {
        self.check_frame(sport)?;
        let planes: Vec<_> = self.planes.iter().map(|p| p.plane.clone()).collect();
        let (merged, problems) = sport.with_planes(&planes);
        let Some((first, _)) = problems.first() else {
            return Ok(merged);
        };
        let index = self
            .planes
            .iter()
            .position(|p| p.plane.id == *first)
            .unwrap_or(0);
        let items: Vec<String> = problems
            .iter()
            .filter(|(id, _)| id == first)
            .map(|(_, m)| m.clone())
            .collect();
        let more = problems.iter().filter(|(id, _)| id != first).count();
        Err(FileError::new(
            format!("plane[{index}]"),
            format!(
                "plane '{first}' (the venue's {}) leaves items of sport '{}' off it: {}{}",
                if sport.plane(first).is_some() {
                    "override of the sport's plane"
                } else {
                    "plane"
                },
                sport.id(),
                items.join("; "),
                if more > 0 {
                    format!("; and {more} on other venue planes")
                } else {
                    String::new()
                }
            ),
        ))
    }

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
        let merged = self.sport(sport)?;
        let mut field = merged.field_model(self.surface.clone(), self.revision);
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
            if !geometry.footprint_inside(&extent, !m.surface.is_ground()) {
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
