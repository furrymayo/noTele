//! The fixed-pose path of the render (SPEC §7.6, D-031 e, D-054): the pose
//! comes from the venue file, not from analysis.
//!
//! A [`FixedShot`] is what the render needs of one locked framing: the
//! calibrated camera, the stillness reference crops, the verifier positions
//! of every verifiable line, the propagated floor e95 map and the
//! calibration revision. [`FixedShot::from_venue`] builds it from a venue
//! file written by `notele-tools calibrate venue`; tests and the T-LAYER
//! bench build it directly from a synthetic truth camera.
//!
//! Every graphic's `e95_m` is [`graphic_e95`]: the D-054 value
//! (`gate::fixed::graphic_e95_m`, the largest map value over the graphic's
//! SPEC §8.2 samples times `FIXED_E95_SAFETY`), infinite when any sample is
//! outside the evidenced region or the map is absent. Nothing here lowers
//! that value or skips the gate: a graphic the map cannot vouch for is never
//! shown.

use std::collections::BTreeSet;
use std::f64::consts::PI;
use std::path::Path;

use notele_core::camera::CameraModel;
use notele_core::field::digest::field_digest;
use notele_core::field::{FieldModel, OutlineBand, SurfaceModel, SurfaceRef};
use notele_core::gate::GateThresholds;
use notele_core::gate::fixed::{
    FloorE95Map, OUTLINE_STEP_M, area_samples, calibration_revision, graphic_e95_m,
};
use notele_core::geometry::SurfacePoint;
use notele_core::scene::{Anchor, Graphic, Shape};
use notele_core::sport::{LoadOptions, SportDefinition};
use notele_core::venue::DEFAULT_VERIFY_CONTRAST_CODES;
use notele_core::venue::file::{LensFile, VenueFile};

use crate::gate::FixedGraphicGate;
use crate::stillness::StillnessCheck;
use crate::verifier::{SampleTriple, sample_groups};

/// One locked framing (shot) as the render uses it: the calibrated core
/// `CameraModel` and surface plus the gate inputs for that shot.
#[derive(Clone, Debug)]
pub struct FixedShot {
    /// The shot id in the venue file (or a synthetic label).
    pub shot: String,
    pub camera: CameraModel,
    pub surface: SurfaceModel,
    pub stillness: StillnessCheck,
    /// Verifier positions per marking of the calibrated pose (every
    /// verifiable line in view, SPEC §7.6, D-054).
    pub verifier_groups: Vec<(String, Vec<SampleTriple>)>,
    pub contrast_codes: f64,
    /// The shot's propagated floor e95 (D-054); `None` never shows.
    pub floor_e95: Option<FloorE95Map>,
    /// `PoseSource::Fixed { calibration_revision }`.
    pub revision: u64,
    /// The venue sport's gate thresholds (SPEC §8.4, D-031 d:
    /// `GateThresholds::for_limit` of the sport's `wrong_limit`). The
    /// render starts at these and never gates looser, whatever control
    /// sends ([`no_looser_than`]).
    pub limit: GateThresholds,
}

impl FixedShot {
    /// Builds the fixed pose of `shot` from the venue file at `venue_path`:
    /// the lens files it names (SHA-256 checked), the sport file it names
    /// (field digest checked), the camera mount, the pose and its distortion,
    /// the stillness crops, the verifiable lines (the venue's
    /// `not_verifiable` entries for this shot excluded) and the floor e95
    /// map. Any mismatch is an error, never a fallback.
    pub fn from_venue(venue_path: &Path, shot: &str) -> Result<FixedShot, String> {
        let dir = venue_path.parent().unwrap_or(Path::new("."));
        let text = read(venue_path)?;
        let venue =
            VenueFile::parse(&text).map_err(|e| format!("{}: {e}", venue_path.display()))?;
        let entry = venue
            .fixed_poses
            .iter()
            .find(|p| p.shot == shot)
            .ok_or_else(|| {
                let shots: Vec<&str> = venue.fixed_poses.iter().map(|p| p.shot.as_str()).collect();
                format!(
                    "{}: no fixed pose for shot {shot:?} (shots: {shots:?})",
                    venue_path.display()
                )
            })?;
        let lens_ref = venue
            .lenses
            .iter()
            .find(|l| l.id == entry.lens)
            .ok_or_else(|| {
                format!(
                    "fixed pose {shot}: lens {:?} not in the venue file",
                    entry.lens
                )
            })?;
        let lens_path = dir.join(&lens_ref.file);
        let lens_bytes =
            std::fs::read(&lens_path).map_err(|e| format!("{}: {e}", lens_path.display()))?;
        let digest = notele_core::hash::hex(&notele_core::hash::sha256(&lens_bytes));
        if digest != lens_ref.sha256 {
            return Err(format!(
                "{}: lens sha256 differs from the venue file",
                lens_path.display()
            ));
        }
        let lens_text = String::from_utf8(lens_bytes)
            .map_err(|_| format!("{}: not UTF-8", lens_path.display()))?;
        let lens =
            LensFile::parse(&lens_text).map_err(|e| format!("{}: {e}", lens_path.display()))?;
        if lens.id != entry.lens {
            return Err(format!("{}: lens id differs", lens_path.display()));
        }
        let profile = lens
            .profile()
            .map_err(|e| format!("{}: {e}", lens_path.display()))?;
        notele_core::venue::solve::check_profile_corners(&profile)
            .map_err(|e| format!("{}: invalid lens corners: {e:?}", lens_path.display()))?;
        let mount = venue
            .camera_mount(&entry.camera)
            .ok_or_else(|| format!("fixed pose {shot}: unknown camera {:?}", entry.camera))?;
        let mut camera = CameraModel::from_profile(mount, &profile, entry.ptz())
            .ok_or_else(|| format!("fixed pose {shot}: focal outside the lens profile"))?;
        camera.pose.distortion = entry.distortion();

        let sport = nominal_venue_sport(&venue, dir)?;
        let field = venue
            .field_model(&sport)
            .map_err(|e| format!("{}: {e}", venue_path.display()))?;
        let not_verifiable: BTreeSet<String> = venue
            .not_verifiable
            .iter()
            .filter(|n| n.camera == entry.camera && n.shot == entry.shot)
            .map(|n| n.marking.clone())
            .collect();
        let verifier_groups = sample_groups(&field, &camera, &not_verifiable);
        let stillness = StillnessCheck::from_venue(&entry.patches)
            .map_err(|e| format!("fixed pose {shot}: {e}"))?;
        Ok(FixedShot {
            shot: shot.to_owned(),
            camera,
            surface: venue.surface.clone(),
            stillness,
            verifier_groups,
            contrast_codes: DEFAULT_VERIFY_CONTRAST_CODES,
            floor_e95: entry.floor_e95.clone(),
            revision: calibration_revision(&venue),
            limit: sport.gate_thresholds(),
        })
    }

    /// The gate of `graphic` on this pose with `thresholds`, made no looser
    /// than the graphic's own limit ([`graphic_thresholds`]).
    pub fn gate(&self, graphic: &Graphic, thresholds: GateThresholds) -> FixedGraphicGate {
        FixedGraphicGate::new(
            graphic_thresholds(graphic, thresholds),
            self.stillness.clone(),
            self.verifier_groups.clone(),
            self.contrast_codes,
            graphic_e95(self.floor_e95.as_ref(), graphic),
            self.revision,
        )
    }
}

/// The thresholds one graphic is gated at (SPEC §8.4; card MB-01): the
/// frame's `thresholds` (the sport's, or stricter from control) made no
/// looser than `GateThresholds::for_limit` of the graphic's own limit, so
/// the distances follow the smaller of its limit and the sport's. A graphic
/// without a limit of its own gets `thresholds` unchanged.
pub fn graphic_thresholds(graphic: &Graphic, thresholds: GateThresholds) -> GateThresholds {
    match graphic.wrong_limit_m {
        None => thresholds,
        Some(w) => no_looser_than(thresholds, GateThresholds::for_limit(w)).0,
    }
}

fn read(path: &Path) -> Result<String, String> {
    std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))
}

/// `requested` made no looser than `limit`, field by field (AGENTS.md rule
/// 1, D-054): the distance thresholds and the prediction horizon at most the
/// limit's, the identity and verifier minimums and the re-show hysteresis
/// and fade-in at least the limit's, the fade-out at most the limit's.
/// Returns the thresholds to gate at and the names of the fields that were
/// looser than the limit (empty when `requested` was already as strict). A
/// NaN field counts as looser and takes the limit's value.
pub fn no_looser_than(
    requested: GateThresholds,
    limit: GateThresholds,
) -> (GateThresholds, Vec<&'static str>) {
    let mut looser = Vec::new();
    let mut t = requested;
    let mut at_most = |name: &'static str, v: &mut f64, l: f64| {
        if v.is_nan() || *v > l {
            *v = l;
            looser.push(name);
        }
    };
    at_most("show_e95_m", &mut t.show_e95_m, limit.show_e95_m);
    at_most("fade_e95_m", &mut t.fade_e95_m, limit.fade_e95_m);
    at_most("cut_e95_m", &mut t.cut_e95_m, limit.cut_e95_m);
    at_most(
        "unverified_e95_m",
        &mut t.unverified_e95_m,
        limit.unverified_e95_m,
    );
    let mut at_least = |name: &'static str, v: &mut f64, l: f64| {
        if v.is_nan() || *v < l {
            *v = l;
            looser.push(name);
        }
    };
    at_least(
        "min_identity_p",
        &mut t.min_identity_p,
        limit.min_identity_p,
    );
    at_least("min_verifier", &mut t.min_verifier, limit.min_verifier);
    if t.reshow_frames < limit.reshow_frames {
        t.reshow_frames = limit.reshow_frames;
        looser.push("reshow_frames");
    }
    if t.fade_in_frames < limit.fade_in_frames {
        t.fade_in_frames = limit.fade_in_frames;
        looser.push("fade_in_frames");
    }
    if t.fade_out_frames > limit.fade_out_frames {
        t.fade_out_frames = limit.fade_out_frames;
        looser.push("fade_out_frames");
    }
    if t.max_prediction_frames > limit.max_prediction_frames {
        t.max_prediction_frames = limit.max_prediction_frames;
        looser.push("max_prediction_frames");
    }
    (t, looser)
}

/// The venue's sport definition: its sport file (relative paths from the
/// venue's directory), preset and parameters, checked against the venue's
/// `sport.id` and `field_digest` (D-043) so a different sport file can
/// never place the verifier's lines.
pub fn venue_sport(venue: &VenueFile, dir: &Path) -> Result<SportDefinition, String> {
    let nominal = nominal_venue_sport(venue, dir)?;
    // Card MB-01 (review B3): the venue's planes replace the sport's by id
    // and every plane item is re-checked against them, so a graphics file
    // loaded against this sport, and its rule graphics, use the final
    // planes.
    venue
        .sport(&nominal)
        .map_err(|e| format!("venue file: {e}"))
}

/// The venue's sport file as written (its preset and parameters), checked
/// against the venue's `sport.id` and `field_digest` and its frame; the
/// venue's planes not applied (see [`venue_sport`]).
fn nominal_venue_sport(venue: &VenueFile, dir: &Path) -> Result<SportDefinition, String> {
    let entry = &venue.sport;
    let path = {
        let p = Path::new(&entry.file);
        if p.is_absolute() {
            p.to_path_buf()
        } else {
            dir.join(p)
        }
    };
    let text = read(&path)?;
    let mut options = LoadOptions::preset(&entry.preset);
    for (k, v) in &entry.params {
        options = options.with_override(k, v);
    }
    let def = SportDefinition::from_toml_str_with(&path.to_string_lossy(), &text, &options)
        .map_err(|errors| {
            let lines: Vec<String> = errors.errors.iter().map(|e| e.to_string()).collect();
            format!(
                "{}: invalid sport file:\n{}",
                path.display(),
                lines.join("\n")
            )
        })?;
    let digest = field_digest(&def.field_model(SurfaceModel::Flat, 0));
    if def.id() != entry.id || digest != entry.field_digest {
        return Err(format!(
            "{}: sport id or field digest differs from the venue file (venue {} {}, file {} {digest})",
            path.display(),
            entry.id,
            entry.field_digest,
            def.id()
        ));
    }
    // Venue schema 2 (card MB-01): the venue's sideline token must match
    // the sport's frame convention (SPEC §4.1).
    venue
        .check_frame(&def)
        .map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(def)
}

/// The venue's field model: [`venue_sport`] on the venue's surface with
/// the venue's planes and markings applied (`VenueFile::field_model`; a
/// schema-1 venue gives exactly the sport's nominal model).
pub fn venue_field(venue: &VenueFile, dir: &Path) -> Result<FieldModel, String> {
    venue
        .field_model(&nominal_venue_sport(venue, dir)?)
        .map_err(|e| e.to_string())
}

/// Whether the fixed-pose path draws `graphic` at all: a field-anchored
/// graphic on the ground. A screen or tracked anchor is a later card, and
/// a graphic on a surface plane has no fixed-pose evidence (a floor e95
/// map, D-054; plane maps are card MB-04's), so its gain is zero.
pub fn fixed_pose_draws(graphic: &Graphic) -> bool {
    matches!(
        graphic.anchor,
        Anchor::Field {
            surface: SurfaceRef::Ground,
            ..
        }
    )
}

/// Anchor-local `(x, y)` to the field frame. Ground anchors only: the
/// fixed-pose e95 is a floor map (D-054), so a graphic on a surface plane
/// has no samples here, an infinite `e95_m` and is never shown on a fixed
/// pose (plane e95 maps are card MB-04's).
fn to_field(anchor: &Anchor, p: SurfacePoint) -> Option<[f64; 2]> {
    match anchor {
        Anchor::Field {
            origin,
            heading_rad,
            surface: SurfaceRef::Ground,
        } => {
            let (s, c) = heading_rad.sin_cos();
            Some([origin.x + c * p.x - s * p.y, origin.y + s * p.x + c * p.y])
        }
        Anchor::Field {
            surface: SurfaceRef::Plane(_),
            ..
        }
        | Anchor::Screen { .. }
        | Anchor::Tracked { .. } => None,
    }
}

/// The graphic's outline as a polygon in anchor-local coordinates: an
/// area's vertices, a stripe's four corners, an arc band's outer edge then
/// its inner edge (every [`OUTLINE_STEP_M`] along the outer edge), an
/// outline band's outer loop (its hole sampled too: conservative).
fn local_outline(shape: &Shape) -> Option<Vec<SurfacePoint>> {
    match shape {
        Shape::Outline { vertices, width_m } => {
            OutlineBand::new(vertices, *width_m).ok().map(|b| b.outer)
        }
        Shape::Area { vertices, .. } => Some(vertices.clone()),
        Shape::Stripe { a, b, width_m } => {
            let (dx, dy) = (b.x - a.x, b.y - a.y);
            let len = dx.hypot(dy);
            if !(len > 0.0 && width_m.is_finite() && *width_m > 0.0) {
                return None;
            }
            let (nx, ny) = (-dy / len * width_m / 2.0, dx / len * width_m / 2.0);
            Some(vec![
                SurfacePoint::new(a.x + nx, a.y + ny),
                SurfacePoint::new(b.x + nx, b.y + ny),
                SurfacePoint::new(b.x - nx, b.y - ny),
                SurfacePoint::new(a.x - nx, a.y - ny),
            ])
        }
        Shape::Arc {
            centre,
            radius_m,
            start_rad,
            sweep_rad,
            width_m,
        } => {
            let (ro, ri) = (radius_m + width_m / 2.0, radius_m - width_m / 2.0);
            if !(ri >= 0.0 && ro > ri && sweep_rad.is_finite() && sweep_rad.abs() <= 2.0 * PI) {
                return None;
            }
            let n = ((sweep_rad.abs() * ro / OUTLINE_STEP_M).ceil() as usize).clamp(1, 10_000);
            let at = |r: f64, k: usize| {
                let t = start_rad + sweep_rad * k as f64 / n as f64;
                SurfacePoint::new(centre.x + r * t.cos(), centre.y + r * t.sin())
            };
            let mut v: Vec<SurfacePoint> = (0..=n).map(|k| at(ro, k)).collect();
            v.extend((0..=n).rev().map(|k| at(ri, k)));
            Some(v)
        }
    }
}

/// The SPEC §8.2 sample points of a field-anchored graphic in the field
/// frame; empty for a graphic that is not on the field or has a degenerate
/// shape (which then has an infinite `e95_m`).
pub fn graphic_samples(graphic: &Graphic) -> Vec<[f64; 2]> {
    let Some(outline) = local_outline(&graphic.shape) else {
        return Vec::new();
    };
    let field: Option<Vec<[f64; 2]>> = outline
        .iter()
        .map(|p| to_field(&graphic.anchor, *p))
        .collect();
    field.map_or_else(Vec::new, |v| area_samples(&v))
}

/// `e95_m` of `graphic` on a fixed pose (D-054): infinite without a map,
/// without samples, or with any sample outside the evidenced region.
pub fn graphic_e95(map: Option<&FloorE95Map>, graphic: &Graphic) -> f64 {
    graphic_e95_m(map, &graphic_samples(graphic))
}

#[cfg(test)]
mod tests {
    use super::*;
    use notele_core::gate::fixed::FIXED_E95_SAFETY;
    use notele_core::scene::{GraphicId, Plane, Rgb709, Style};

    fn graphic(anchor: Anchor, shape: Shape) -> Graphic {
        Graphic {
            wrong_limit_m: None,
            id: GraphicId(1),
            anchor,
            plane: Plane::UnderForeground,
            shape,
            style: Style {
                colour: Rgb709 {
                    r: 1.0,
                    g: 0.0,
                    b: 0.0,
                },
                opacity: 1.0,
                texture_through: 0.0,
                edge_px: 1.0,
            },
            taken: true,
            take_fade_frames: 0,
        }
    }

    fn field_anchor(x: f64, y: f64, heading: f64) -> Anchor {
        Anchor::Field {
            surface: notele_core::field::SurfaceRef::Ground,
            origin: SurfacePoint::new(x, y),
            heading_rad: heading,
        }
    }

    fn square(h: f64) -> Shape {
        Shape::Area {
            vertices: vec![
                SurfacePoint::new(-h, -h),
                SurfacePoint::new(h, -h),
                SurfacePoint::new(h, h),
                SurfacePoint::new(-h, h),
            ],
            image: None,
        }
    }

    /// 0.25 m nodes over x -2..2, y -2..2; finite only for x <= 1.
    fn map() -> FloorE95Map {
        let (nx, ny) = (17u32, 17u32);
        let e95_m = (0..ny)
            .flat_map(|_| {
                (0..nx).map(|i| {
                    let x = -2.0 + 0.25 * f64::from(i);
                    if x <= 1.0 {
                        0.01 + 0.001 * f64::from(i)
                    } else {
                        f64::INFINITY
                    }
                })
            })
            .collect();
        FloorE95Map {
            x0_m: -2.0,
            y0_m: -2.0,
            step_m: 0.25,
            nx,
            ny,
            e95_m,
        }
    }

    #[test]
    fn control_thresholds_never_loosen_the_sport_limit() {
        let court = GateThresholds::for_limit(0.0762);
        // Control's no-show fallback is the football default (6 in): every
        // distance threshold is looser than the court's 3 in, and clamped.
        let (t, looser) = no_looser_than(GateThresholds::DEFAULT, court);
        assert_eq!(t, court);
        assert_eq!(
            looser,
            vec!["show_e95_m", "fade_e95_m", "cut_e95_m", "unverified_e95_m"]
        );
        // As strict or stricter: unchanged, nothing reported.
        let strict = GateThresholds::for_limit(0.0508);
        assert_eq!(no_looser_than(strict, court), (strict, Vec::new()));
        assert_eq!(no_looser_than(court, court), (court, Vec::new()));
        // Every field direction, and NaN.
        let loose = GateThresholds {
            show_e95_m: f64::NAN,
            min_identity_p: 0.5,
            min_verifier: f64::NAN,
            reshow_frames: 1,
            fade_in_frames: 0,
            fade_out_frames: 100,
            max_prediction_frames: 1_000,
            ..court
        };
        let (t, looser) = no_looser_than(loose, court);
        assert_eq!(t, court);
        assert_eq!(
            looser,
            vec![
                "show_e95_m",
                "min_identity_p",
                "min_verifier",
                "reshow_frames",
                "fade_in_frames",
                "fade_out_frames",
                "max_prediction_frames"
            ]
        );
        // A stricter request in some fields keeps them; only the looser
        // ones move.
        let mixed = GateThresholds {
            show_e95_m: 0.01,
            cut_e95_m: 1.0,
            reshow_frames: 30,
            ..court
        };
        let (t, looser) = no_looser_than(mixed, court);
        assert_eq!(looser, vec!["cut_e95_m"]);
        assert_eq!(
            (t.show_e95_m, t.cut_e95_m, t.reshow_frames),
            (0.01, court.cut_e95_m, 30)
        );
    }

    #[test]
    fn the_court_sport_gates_stricter_than_the_default() {
        // The limit `from_venue` takes (`sport.gate_thresholds()`) for the
        // shipped court sport file: 3 in (show 1 in), not the 6 in football
        // default the binary used to start from.
        let text = include_str!("../../../../data/sports/basketball.toml");
        let def = SportDefinition::from_toml_str_with(
            "basketball.toml",
            text,
            &LoadOptions::preset("ncaa"),
        )
        .unwrap_or_else(|e| panic!("{e:?}"));
        let limit = def.gate_thresholds();
        assert!((def.wrong_limit_m() - 0.0762).abs() < 1e-9);
        assert!((limit.show_e95_m - 0.0254).abs() < 1e-9);
        let (t, looser) = no_looser_than(GateThresholds::DEFAULT, limit);
        assert_eq!(t, limit);
        assert!(looser.contains(&"show_e95_m"));
    }

    #[test]
    fn samples_follow_the_anchor() {
        let g = graphic(field_anchor(10.0, -3.0, PI / 2.0), square(0.5));
        let s = graphic_samples(&g);
        assert!(!s.is_empty());
        for p in &s {
            assert!(
                (9.49..=10.51).contains(&p[0]) && (-3.51..=-2.49).contains(&p[1]),
                "{p:?}"
            );
        }
        // Screen-anchored graphics have no floor samples: never shown on a
        // fixed pose by field confidence.
        let screen = graphic(
            Anchor::Screen {
                origin: notele_core::scene::ScreenPoint { x: 0.5, y: 0.5 },
            },
            square(0.1),
        );
        assert!(graphic_samples(&screen).is_empty());
        assert_eq!(graphic_e95(Some(&map()), &screen), f64::INFINITY);
    }

    #[test]
    fn e95_is_the_safety_factor_times_the_largest_value_and_infinite_outside() {
        let m = map();
        let inside = graphic(field_anchor(-1.0, 0.0, 0.0), square(0.5));
        let e = graphic_e95(Some(&m), &inside);
        // Largest node touched: x = -0.5 (i = 6) -> 0.016.
        assert!((e - FIXED_E95_SAFETY * 0.016).abs() < 1e-12, "{e}");
        // Reaching past x = 1 m (unevidenced nodes): never shown.
        let across = graphic(field_anchor(0.8, 0.0, 0.0), square(0.5));
        assert_eq!(graphic_e95(Some(&m), &across), f64::INFINITY);
        // No map: never shown.
        assert_eq!(graphic_e95(None, &inside), f64::INFINITY);
    }

    #[test]
    fn stripes_and_arcs_are_sampled_over_their_band() {
        let stripe = graphic(
            field_anchor(0.0, 0.0, 0.0),
            Shape::Stripe {
                a: SurfacePoint::new(-1.0, 0.0),
                b: SurfacePoint::new(0.5, 0.0),
                width_m: 0.1,
            },
        );
        let s = graphic_samples(&stripe);
        assert!(s.iter().all(|p| p[1].abs() <= 0.05 + 1e-9));
        assert!(s.iter().any(|p| (p[0] + 1.0).abs() < 1e-9));
        let arc = graphic(
            field_anchor(0.0, 0.0, 0.0),
            Shape::Arc {
                centre: SurfacePoint::new(0.0, 0.0),
                radius_m: 1.0,
                start_rad: 0.0,
                sweep_rad: PI / 2.0,
                width_m: 0.1,
            },
        );
        let s = graphic_samples(&arc);
        assert!(!s.is_empty());
        for p in &s {
            let r = p[0].hypot(p[1]);
            assert!((0.95 - 1e-9..=1.05 + 1e-9).contains(&r), "{p:?} r {r}");
        }
        // Degenerate shapes give no samples (never shown).
        let bad = graphic(
            field_anchor(0.0, 0.0, 0.0),
            Shape::Stripe {
                a: SurfacePoint::new(0.0, 0.0),
                b: SurfacePoint::new(0.0, 0.0),
                width_m: 0.1,
            },
        );
        assert!(graphic_samples(&bad).is_empty());
    }
    /// Card MB-01: a graphic on a surface plane gets no floor-map samples
    /// (an infinite e95) and no gain on the fixed-pose path; the same
    /// graphic on the ground does.
    #[test]
    fn plane_graphics_are_never_shown_on_a_fixed_pose() {
        let shape = Shape::Stripe {
            a: SurfacePoint::new(0.0, 0.0),
            b: SurfacePoint::new(1.0, 0.0),
            width_m: 0.1,
        };
        let ground = graphic(field_anchor(0.0, 0.0, 0.0), shape.clone());
        let plane = graphic(
            Anchor::Field {
                origin: SurfacePoint::new(0.0, 0.0),
                heading_rad: 0.0,
                surface: SurfaceRef::Plane(notele_core::field::PlaneId::new("face").unwrap()),
            },
            shape,
        );
        assert!(!graphic_samples(&ground).is_empty());
        assert!(fixed_pose_draws(&ground));
        assert!(graphic_samples(&plane).is_empty());
        assert!(!fixed_pose_draws(&plane));
        let map = FloorE95Map {
            x0_m: -5.0,
            y0_m: -5.0,
            step_m: 0.5,
            nx: 21,
            ny: 21,
            e95_m: vec![0.001; 441],
        };
        assert!(graphic_e95(Some(&map), &ground).is_finite());
        assert_eq!(graphic_e95(Some(&map), &plane), f64::INFINITY);
    }

    /// Card MB-01: a graphic with its own limit is gated at the smaller of
    /// it and the sport's; without one, exactly at the frame's thresholds.
    #[test]
    fn graphics_are_gated_at_their_own_tighter_limit() {
        let court = GateThresholds::for_limit(0.0762);
        let mut g = graphic(
            field_anchor(0.0, 0.0, 0.0),
            Shape::Stripe {
                a: SurfacePoint::new(0.0, 0.0),
                b: SurfacePoint::new(1.0, 0.0),
                width_m: 0.1,
            },
        );
        assert_eq!(graphic_thresholds(&g, court), court);
        g.wrong_limit_m = Some(0.0381);
        assert_eq!(
            graphic_thresholds(&g, court),
            GateThresholds::for_limit(0.0381)
        );
        g.wrong_limit_m = Some(0.1524);
        assert_eq!(graphic_thresholds(&g, court), court, "never looser");
        // A stricter request from control stays.
        let strict = GateThresholds::for_limit(0.0254);
        g.wrong_limit_m = Some(0.0381);
        assert_eq!(graphic_thresholds(&g, strict), strict);
    }
}
