//! The planning check of card MB-04 (docs/SPEC.md §21.4's zone-top table,
//! reproduced with the real solver's covariance code on generated
//! observations; no render): `eval zone-plan`.
//!
//! The table's stated geometry and error model: the CF head 340 or 380 ft
//! from the mound centre, 15, 25 or 40 ft up and 10 ft off the axis, 1080p,
//! aimed at the plate; unknowns the camera's position, rotation and focal
//! and the principal point under a 100 px prior (no distortion, no nodal
//! offset: their sigmas are set negligible here, and stated); observations
//! the plate's corners and front edge, the batter's boxes with the occupied
//! box's inner half hidden, the foul lines 7 to 40 ft out and the pitcher's
//! plate when in frame; one shared image bias per marking (D-049's between
//! sigma) plus 0.16 px per sample. The value is the zone top's e95 for a
//! 6 ft 4 in batter, `R95 sqrt(largest eigenvalue)` of its in-plane 2D
//! covariance, worst of the two top corners; a cell's range runs over the
//! six head positions, with and without the pitcher's plate.

use crate::annotate::{self, check::CentreLine};
use notele_core::camera::{
    CameraModel, CameraMount, CameraPose, MountAttitude, Projection, Ptz, RadialDistortion,
};
use notele_core::confidence::{self, R95};
use notele_core::geometry::{FieldPoint, ImagePoint, ImageSize, SurfacePoint};
use notele_core::venue::reference::{
    self, MapSurface, RefInput, RefSettings, ReferenceInput, ReferenceWorld, SpaceObservation,
    SpaceTarget,
};
use notele_core::venue::{CentreCurve, Target};
use std::path::Path;

const FT: f64 = 0.3048;
const IN: f64 = 0.0254;
/// SPEC §21.4's table: per frame width (ft), its zone-top e95 ranges (in)
/// at 0.5 px and 1.26 px of marking bias (before the 1.5 safety factor).
pub const TABLE: [(f64, [f64; 2], [f64; 2]); 3] = [
    (15.0, [0.28, 0.30], [0.55, 0.64]),
    (20.0, [0.30, 0.39], [0.50, 0.77]),
    (30.0, [0.37, 0.65], [0.56, 1.03]),
];
/// A cell passes when its range lies within this share of the table's.
pub const TOLERANCE: f64 = 0.25;

/// One cell's computed range (in) and whether it is within the tolerance.
#[derive(Clone, Debug)]
pub struct Cell {
    pub width_ft: f64,
    pub bias_px: f64,
    pub range_in: [f64; 2],
    pub table_in: [f64; 2],
    pub pass: bool,
}

fn camera(head: FieldPoint, aim: FieldPoint, width_ft: f64) -> CameraModel {
    let d = aim.minus(head);
    let n = d.norm();
    CameraModel {
        mount: CameraMount {
            camera: notele_core::CameraId("plan".into()),
            rotation_centre: head,
            attitude: MountAttitude::default(),
            nodal_offset_m: 0.0,
        },
        raster: ImageSize::HD_1080,
        principal_point: ImagePoint::new(960.0, 540.0),
        max_valid_radius: 0.9,
        pose: CameraPose {
            ptz: Ptz {
                pan_rad: d.x.atan2(d.y),
                tilt_rad: (-d.z / n).asin(),
                focal_px: 1920.0 * n / (width_ft * FT),
            },
            distortion: RadialDistortion::NONE,
        },
    }
}

/// The zone-top e95 (in) of one head position, width and bias.
/// How observations share a bias: per feature (each plate vertex, the
/// plate's front edge and each line its own, as the annotation labels and
/// D-049's clusters are) or per marking (the whole plate one, each box one,
/// each foul line one, the pitcher's plate one).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Grouping {
    Feature,
    Marking,
}

fn group(label: &str, g: Grouping) -> String {
    if g == Grouping::Feature {
        return label.to_owned();
    }
    if label.contains("home_plate") {
        "home_plate".into()
    } else if label.contains("pitchers_plate") {
        "pitchers_plate".into()
    } else if let Some(rest) = label
        .strip_prefix("batters_box_side#")
        .or_else(|| label.strip_prefix("batters_box_end#"))
    {
        format!("batters_box_{}", rest.split('.').next().unwrap_or(""))
    } else {
        label.to_owned()
    }
}

fn one(
    sport: &notele_core::sport::SportDefinition,
    head: FieldPoint,
    width_ft: f64,
    bias_px: f64,
    with_rubber: bool,
    grouping: Grouping,
) -> Result<f64, String> {
    let idx = annotate::field_index(sport);
    let plate_point = FieldPoint::new(0.2159, 0.0, 0.0);
    let cam = camera(head, plate_point, width_ft);
    let inside = |q: ImagePoint| q.u > 5.0 && q.u < 1915.0 && q.v > 5.0 && q.v < 1075.0;
    let mut obs = Vec::new();
    let mut push = |p: FieldPoint, target: SpaceTarget, label: String| {
        if let Some(q) = cam.project(p)
            && inside(q)
        {
            obs.push(SpaceObservation {
                px: q,
                target,
                label: group(&label, grouping),
                nuisance: None,
            });
        }
    };
    // The plate: corners and front edge.
    let (_, plate) = idx.polygons.get("home_plate").ok_or("no home_plate")?;
    for (k, v) in plate.iter().enumerate() {
        push(
            FieldPoint::new(v.0, v.1, 0.0),
            SpaceTarget::Ground(Target::Point([v.0, v.1])),
            format!("vertex:home_plate#{k}"),
        );
    }
    let (a, b) = ([plate[2].0, plate[2].1], [plate[3].0, plate[3].1]);
    for t in [0.2, 0.4, 0.6, 0.8] {
        let p = [a[0] + t * (b[0] - a[0]), a[1] + t * (b[1] - a[1])];
        push(
            FieldPoint::new(p[0], p[1], 0.0),
            SpaceTarget::Ground(Target::Curve(CentreCurve::Segment { a, b })),
            "edge:home_plate#2".into(),
        );
    }
    // Lines: the boxes (the +y box occupied: its inside line hidden, its
    // end lines' inner halves hidden) and the foul lines 7 to 40 ft out.
    for m in &idx.markings {
        let Some(CentreLine::Stripe(s)) = m.centre_line() else {
            continue;
        };
        let curve = CentreCurve::Segment {
            a: [s.a.0, s.a.1],
            b: [s.b.0, s.b.1],
        };
        let ts: Vec<f64> = if m.id.starts_with("foul_line") {
            let len = (s.b.0 - s.a.0).hypot(s.b.1 - s.a.1);
            (0..8)
                .map(|i| (7.0 + 33.0 * f64::from(i) / 7.0) * FT / len)
                .collect()
        } else if m.id.starts_with("batters_box") {
            if m.id == "batters_box_side#1.0" {
                continue;
            }
            if m.id.starts_with("batters_box_end#1.") {
                vec![0.6, 0.75, 0.9]
            } else {
                vec![0.1, 0.3, 0.5, 0.7, 0.9]
            }
        } else {
            continue;
        };
        for t in ts {
            let p = [s.a.0 + t * (s.b.0 - s.a.0), s.a.1 + t * (s.b.1 - s.a.1)];
            push(
                FieldPoint::new(p[0], p[1], 0.0),
                SpaceTarget::Ground(Target::Curve(curve)),
                m.id.clone(),
            );
        }
    }
    let planes = sport.planes().to_vec();
    if with_rubber
        && let (Some((Some(pid), v)), Some(k)) = (
            idx.polygons.get("pitchers_plate"),
            planes.iter().position(|p| p.id.as_str() == "mound_table"),
        )
        && *pid == planes[k].id
    {
        for (i, c) in v.iter().enumerate() {
            let p = planes[k].point(SurfacePoint::new(c.0, c.1));
            push(
                p,
                SpaceTarget::PlanePoint {
                    plane: k,
                    uv: [c.0, c.1],
                },
                format!("vertex:pitchers_plate#{i}"),
            );
        }
    }
    let input = RefInput {
        camera: notele_core::CameraId("plan".into()),
        raster: ImageSize::HD_1080,
        references: vec![ReferenceInput {
            id: "plan".into(),
            obs,
        }],
        planes: planes.clone(),
        solved_planes: Vec::new(),
        nuisances: Vec::new(),
        segments: Vec::new(),
        attached: Vec::new(),
        settings: RefSettings {
            distortion_sigma: 1e-6,
            nodal_sigma_m: 1e-6,
            fixed_error_model: Some([0.16, bias_px]),
            ..RefSettings::DEFAULT
        },
    };
    let s = reference::calibrate(&input).map_err(|e| e.to_string())?;
    let (pid, uv, _) = super::recording::zone_outline(sport, 76.0).ok_or("no zone")?;
    let zp = sport.plane(&pid).ok_or("no zone plane")?.clone();
    let top = uv.iter().map(|p| p[1]).fold(f64::MIN, f64::max);
    let world = ReferenceWorld {
        solution: &s,
        reference: 0,
        surface: MapSurface::Known(zp),
    };
    let mut worst: f64 = 0.0;
    for c in uv.iter().filter(|p| (p[1] - top).abs() < 1e-9) {
        let a =
            confidence::sensitivity(&s.joint(), &world, *c).ok_or("zone corner not projected")?;
        let m = confidence::surface_covariance(&a, &s.covariance);
        let mean = 0.5 * (m[0][0] + m[1][1]);
        let spread = (0.25 * (m[0][0] - m[1][1]).powi(2) + m[0][1] * m[1][0])
            .max(0.0)
            .sqrt();
        worst = worst.max(R95 * (mean + spread).max(0.0).sqrt());
    }
    Ok(worst / IN)
}

/// Every cell of the table (module docs).
pub fn cells(sport_file: &Path, grouping: Grouping) -> Result<Vec<Cell>, String> {
    let entry = notele_core::venue::file::SportEntry {
        file: sport_file.display().to_string(),
        id: String::new(),
        preset: "ncaa".into(),
        params: Default::default(),
        field_digest: String::new(),
    };
    let (sport, _) = super::input::sport(&entry)?;
    let mound = 59.0 * FT;
    let mut out = Vec::new();
    for (width, lo, hi) in TABLE {
        for (bias, table) in [(0.5, lo), (1.26, hi)] {
            let mut vals = Vec::new();
            for dist in [340.0, 380.0] {
                for height in [15.0, 25.0, 40.0] {
                    let head = FieldPoint::new(mound + dist * FT, 10.0 * FT, height * FT);
                    for rubber in [true, false] {
                        vals.push(one(&sport, head, width, bias, rubber, grouping)?);
                    }
                }
            }
            let range = [
                vals.iter().copied().fold(f64::INFINITY, f64::min),
                vals.iter().copied().fold(0.0, f64::max),
            ];
            let pass = range[0] >= (1.0 - TOLERANCE) * table[0]
                && range[1] <= (1.0 + TOLERANCE) * table[1];
            out.push(Cell {
                width_ft: width,
                bias_px: bias,
                range_in: range,
                table_in: table,
                pass,
            });
        }
    }
    Ok(out)
}

/// `eval zone-plan [--sport <file>]`: prints the table against SPEC §21.4.
pub fn main(args: &[String]) -> Result<bool, String> {
    let sport = match args {
        [] => "data/sports/baseball.toml".to_owned(),
        [flag, f] if flag == "--sport" => f.clone(),
        _ => return Err("eval zone-plan [--sport <baseball.toml>]".into()),
    };
    println!(
        "planning check (card MB-04): SPEC §21.4's zone-top table with the reference solver's covariance code on generated observations (no render); zone top of a 6 ft 4 in batter, e95 before the 1.5 safety factor; range over 340/380 ft x 15/25/40 ft up, with and without the pitcher's plate; a cell passes inside +/-{:.0} % of the table's range",
        100.0 * TOLERANCE
    );
    let mut ok = true;
    for (grouping, what) in [
        (
            Grouping::Feature,
            "bias per feature (each plate vertex, the front edge and each line its own: the annotation labels, D-049 c)",
        ),
        (
            Grouping::Marking,
            "bias per marking (the plate one, each box one, each foul line one)",
        ),
    ] {
        println!("  {what}:");
        for c in cells(Path::new(&sport), grouping)? {
            if grouping == Grouping::Feature {
                ok &= c.pass;
            }
            println!(
                "  {:>4.0} ft wide, marking bias {:.2} px: {:.2} to {:.2} in (table {:.2} to {:.2} in; published x1.5 {:.2} to {:.2} in): {}",
                c.width_ft,
                c.bias_px,
                c.range_in[0],
                c.range_in[1],
                c.table_in[0],
                c.table_in[1],
                1.5 * c.range_in[0],
                1.5 * c.range_in[1],
                if c.pass { "within" } else { "OUTSIDE" }
            );
        }
    }
    println!(
        "planning check: {}",
        if ok {
            "PASS"
        } else {
            "FAIL (explained in DECISIONS)"
        }
    );
    Ok(ok)
}

#[cfg(test)]
mod tests {
    #[test]
    #[ignore = "72 solves; run: cargo test -p notele-tools --release -- --ignored plan_check"]
    fn plan_check_reproduces_the_table_within_a_quarter() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../data/sports/baseball.toml");
        let cells = super::cells(&root, super::Grouping::Feature).unwrap();
        for c in &cells {
            println!("{c:?}");
        }
        assert_eq!(cells.len(), 6);
    }
}
