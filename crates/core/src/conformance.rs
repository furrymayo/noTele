//! The T-CONV maths checks (docs/ACCEPTANCE.md T-CONV; SPEC §4.6, §4.7),
//! written once and run two ways: as `notele-core` property tests
//! (`cargo test -p notele-core`, and the long `proptest_projection` run)
//! and by `notele-tools conv`, which writes the T-CONV.maths report. The
//! thresholds come from SPEC §4.6 and §4.7; this module only measures.
//!
//! Inputs are random but deterministic: a [`SplitMix64`] stream from a
//! seed draws broadcast-like cameras (raised positions beside the field,
//! small mount attitude, nodal offset, focal lengths from wide to long
//! telephoto, barrel or pincushion distortion with `max_valid_radius` at the
//! conditioned limit) and one surface per pose: flat, bare crown (closed-form
//! intersection), venue crown and venue survey grid (both clamped to the
//! field extent, generic march).

use crate::CameraId;
use crate::camera::{
    CameraModel, CameraMount, CameraPose, MountAttitude, Projection, Ptz, RadialDistortion,
    UNDISTORT_TOLERANCE,
};
use crate::field::{CrownProfile, FieldExtent, FieldModel, Surface, SurfaceModel, SurveyGrid};
use crate::geometry::{FieldPoint, FieldVector, ImagePoint, ImageSize, SurfacePoint};

/// SPEC §4.7: project, pixel ray, intersect returns the surface point
/// within this, metres.
pub const ROUNDTRIP_LIMIT_M: f64 = 1e-6;

/// SPEC §4.7: the optical axis projects to the principal point within
/// this, pixels.
pub const AXIS_LIMIT_PX: f64 = 1e-9;

/// SplitMix64 (Steele, Lea and Flood 2014): a small, fast, deterministic
/// 64-bit generator. Not for anything but test inputs.
#[derive(Clone, Debug)]
pub struct SplitMix64(u64);

impl SplitMix64 {
    pub fn new(seed: u64) -> SplitMix64 {
        SplitMix64(seed)
    }

    pub fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    /// Uniform in `[0, 1)` with 53 random bits.
    pub fn unit(&mut self) -> f64 {
        (self.next_u64() >> 11) as f64 * (1.0 / (1u64 << 53) as f64)
    }

    /// Uniform in `[lo, hi)`.
    pub fn range(&mut self, lo: f64, hi: f64) -> f64 {
        lo + (hi - lo) * self.unit()
    }

    /// Log-uniform in `[lo, hi)`, both positive.
    pub fn log_range(&mut self, lo: f64, hi: f64) -> f64 {
        self.range(lo.ln(), hi.ln()).exp()
    }
}

/// How much to measure.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ConvSettings {
    pub seed: u64,
    /// Random cameras.
    pub poses: u32,
    /// Random pixels per camera for the surface round trip.
    pub pixels_per_pose: u32,
    /// Random radii per camera for the distortion inverse.
    pub radii_per_pose: u32,
}

impl ConvSettings {
    pub const fn quick(seed: u64) -> ConvSettings {
        ConvSettings {
            seed,
            poses: 2_000,
            pixels_per_pose: 8,
            radii_per_pose: 8,
        }
    }
}

/// The surfaces a pose can draw, in report order.
pub const SURFACE_KINDS: [&str; 4] = ["flat", "crown-bare", "crown-venue", "grid-venue"];

/// Running max and root-mean-square of a non-negative error.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ErrorStats {
    pub count: u64,
    pub max: f64,
    sum_sq: f64,
}

impl ErrorStats {
    pub fn add(&mut self, e: f64) {
        self.count += 1;
        // NaN must not hide: it becomes the max.
        if e.is_nan() || e > self.max {
            self.max = e;
        }
        self.sum_sq += e * e;
    }

    pub fn rms(&self) -> f64 {
        if self.count == 0 {
            0.0
        } else {
            (self.sum_sq / self.count as f64).sqrt()
        }
    }
}

/// Measured values. Counts of failures must be zero; errors are judged
/// against the constants above by the caller.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ConvMeasurement {
    pub settings: Option<ConvSettings>,
    /// Field round trip (surface point -> pixel -> ray -> surface), metres,
    /// over every surface kind.
    pub roundtrip_m: ErrorStats,
    /// The same, per [`SURFACE_KINDS`] entry.
    pub roundtrip_by_surface_m: [ErrorStats; 4],
    /// Reprojection (pixel -> ray -> surface -> pixel), pixels.
    pub reprojection_px: ErrorStats,
    /// A surface point obtained from a valid pixel that then failed to
    /// project, give a ray or intersect again.
    pub roundtrip_failures: u64,
    /// Sampled pixels whose ray missed the surface or left the valid
    /// radius (sky, beyond the lens's range): not a failure, reported.
    pub pixels_without_surface: u64,
    /// Optical axis to principal point, pixels.
    pub axis_px: ErrorStats,
    /// Level camera at pan 0: `+x` must go right and `+z` up in the image.
    pub orientation_checks: u64,
    pub orientation_failures: u64,
    /// Distortion inverse inside the valid radius: `|r' - r|`.
    pub undistort_r: ErrorStats,
    /// Radii inside the valid radius that failed to invert.
    pub undistort_failures: u64,
    /// Pixel -> undistort -> distort -> pixel, pixels.
    pub pixel_roundtrip_px: ErrorStats,
    /// Largest `|R R^T - I|` / `|det R - 1|` over all poses.
    pub rotation_error_max: f64,
}

/// A field-sized extent used for the venue surfaces, metres.
const EXTENT: FieldExtent = FieldExtent {
    x_min_m: -70.0,
    x_max_m: 70.0,
    y_min_m: -40.0,
    y_max_m: 40.0,
};

/// A level camera (no roll or pitch of the head, no nodal offset) at
/// `centre` aimed exactly at `target`, 1080p, principal point at the raster
/// centre (for tests and tools that place a camera by eye).
pub fn aimed_camera(
    centre: FieldPoint,
    target: FieldPoint,
    focal_px: f64,
    distortion: RadialDistortion,
) -> CameraModel {
    let v = target.minus(centre);
    let len = v.norm();
    CameraModel {
        mount: CameraMount {
            camera: CameraId("aimed".into()),
            rotation_centre: centre,
            attitude: MountAttitude {
                roll_rad: 0.0,
                pitch_rad: 0.0,
            },
            nodal_offset_m: 0.0,
        },
        raster: ImageSize::HD_1080,
        principal_point: ImagePoint::new(960.0, 540.0),
        max_valid_radius: distortion.conditioned_radius().min(3.0),
        pose: CameraPose {
            ptz: Ptz {
                pan_rad: v.x.atan2(v.y),
                tilt_rad: (-v.z / len).clamp(-1.0, 1.0).asin(),
                focal_px,
            },
            distortion,
        },
    }
}

/// A random broadcast-like camera aimed at a random point of the field.
pub fn random_camera(rng: &mut SplitMix64) -> CameraModel {
    let attitude = MountAttitude {
        roll_rad: rng.range(-0.03, 0.03),
        pitch_rad: rng.range(-0.03, 0.03),
    };
    let rotation_centre = FieldPoint::new(
        rng.range(-60.0, 60.0),
        rng.range(-90.0, -30.0),
        rng.range(3.0, 45.0),
    );
    let target = FieldPoint::new(rng.range(-55.0, 55.0), rng.range(-28.0, 28.0), 0.0);
    // Aim in the head frame: v_H = M^T (target - rotation centre).
    let v = attitude
        .matrix()
        .apply_transpose(target.minus(rotation_centre).to_array());
    let len = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
    let pan = v[0].atan2(v[1]) + rng.range(-0.02, 0.02);
    let tilt = (-v[2] / len).clamp(-1.0, 1.0).asin() + rng.range(-0.02, 0.02);
    let focal_px = rng.log_range(900.0, 40_000.0);
    let distortion = RadialDistortion {
        k1: rng.range(-0.25, 0.08),
        k2: rng.range(-0.05, 0.05),
    };
    // SPEC §4.6: max_valid_radius at its largest allowed value, the
    // conditioned radius (capped for lenses that never turn over).
    let max_valid_radius = distortion.conditioned_radius().min(3.0);
    CameraModel {
        mount: CameraMount {
            camera: CameraId("conformance".into()),
            rotation_centre,
            attitude,
            nodal_offset_m: rng.range(-0.3, 0.5),
        },
        raster: ImageSize::HD_1080,
        principal_point: ImagePoint::new(rng.range(950.0, 970.0), rng.range(530.0, 550.0)),
        max_valid_radius,
        pose: CameraPose {
            ptz: Ptz {
                pan_rad: pan,
                tilt_rad: tilt,
                focal_px,
            },
            distortion,
        },
    }
}

fn random_crown(rng: &mut SplitMix64) -> CrownProfile {
    CrownProfile {
        crown_height_m: rng.range(0.0, 0.6),
        half_width_m: rng.range(24.0, 35.0),
    }
}

/// A survey grid over [`EXTENT`]: a crown plus bumps of a few centimetres.
fn random_grid(rng: &mut SplitMix64) -> SurveyGrid {
    let crown = random_crown(rng);
    let spacing = rng.range(4.0, 8.0);
    let nodes_x = (140.0 / spacing).ceil() as u32 + 1;
    let nodes_y = (80.0 / spacing).ceil() as u32 + 1;
    let origin = SurfacePoint::new(EXTENT.x_min_m, EXTENT.y_min_m);
    let bare = SurfaceModel::Crown(crown);
    let mut heights_m = Vec::with_capacity((nodes_x * nodes_y) as usize);
    for j in 0..nodes_y {
        for i in 0..nodes_x {
            let p = SurfacePoint::new(
                origin.x + spacing * f64::from(i),
                origin.y + spacing * f64::from(j),
            );
            heights_m.push(bare.height_m(p) + rng.range(-0.03, 0.03));
        }
    }
    SurveyGrid {
        origin,
        spacing_x_m: spacing,
        spacing_y_m: spacing,
        nodes_x,
        nodes_y,
        heights_m,
    }
}

fn venue(surface: SurfaceModel) -> FieldModel {
    FieldModel {
        sport: "conformance".into(),
        venue_revision: 0,
        extent: EXTENT,
        surface,
        markings: Vec::new(),
        planes: Vec::new(),
        plane_markings: Vec::new(),
    }
}

enum AnySurface {
    Bare(SurfaceModel),
    Venue(FieldModel),
}

impl AnySurface {
    fn get(&self) -> &dyn Surface {
        match self {
            AnySurface::Bare(s) => s,
            AnySurface::Venue(v) => v,
        }
    }
}

fn random_surface(rng: &mut SplitMix64, kind: usize) -> AnySurface {
    match kind {
        0 => AnySurface::Venue(venue(SurfaceModel::Flat)),
        1 => AnySurface::Bare(SurfaceModel::Crown(random_crown(rng))),
        2 => AnySurface::Venue(venue(SurfaceModel::Crown(random_crown(rng)))),
        _ => AnySurface::Venue(venue(SurfaceModel::Grid(random_grid(rng)))),
    }
}

/// One surface round trip from pixel `px0`. Returns `None` when the pixel
/// shows no surface (not a failure), `Some(Err(()))` on a failure,
/// `Some(Ok((metres, pixels)))` otherwise.
fn surface_roundtrip(
    cam: &CameraModel,
    s: &dyn Surface,
    px0: ImagePoint,
) -> Option<Result<(f64, f64), ()>> {
    let p0 = s.intersect(&cam.pixel_ray(px0)?)?;
    let once = || -> Option<(f64, f64)> {
        let px1 = cam.project(p0)?;
        let p1 = s.intersect(&cam.pixel_ray(px1)?)?;
        Some((p1.distance(p0), px1.distance(px0)))
    };
    Some(once().ok_or(()))
}

/// Level camera at pan 0 (SPEC §4.7): a step along `+x` moves the image
/// point right, a step along `+z` moves it up. Returns pass.
fn orientation_holds(rng: &mut SplitMix64) -> bool {
    let cam = CameraModel {
        mount: CameraMount {
            camera: CameraId("conformance-level".into()),
            rotation_centre: FieldPoint::new(
                rng.range(-60.0, 60.0),
                rng.range(-90.0, -30.0),
                rng.range(3.0, 45.0),
            ),
            attitude: MountAttitude::default(),
            nodal_offset_m: rng.range(-0.3, 0.5),
        },
        raster: ImageSize::HD_1080,
        principal_point: ImagePoint::new(960.0, 540.0),
        max_valid_radius: 1.0,
        pose: CameraPose {
            ptz: Ptz {
                pan_rad: 0.0,
                tilt_rad: rng.range(-0.5, 0.5),
                focal_px: rng.log_range(900.0, 40_000.0),
            },
            distortion: RadialDistortion::NONE,
        },
    };
    let p = cam
        .centre()
        .offset(cam.optical_axis(), rng.range(10.0, 300.0));
    let step = 0.01 * cam.centre().distance(p);
    let (Some(a), Some(bx), Some(bz)) = (
        cam.project(p),
        cam.project(p.offset(FieldVector::new(1.0, 0.0, 0.0), step)),
        cam.project(p.offset(FieldVector::new(0.0, 0.0, 1.0), step)),
    ) else {
        return false;
    };
    bx.u > a.u && (bx.v - a.v).abs() < 1e-6 && bz.v < a.v && (bz.u - a.u).abs() < 1e-6
}

/// Runs every T-CONV maths check over `settings` and returns the values.
pub fn measure(settings: ConvSettings) -> ConvMeasurement {
    let mut rng = SplitMix64::new(settings.seed);
    let mut m = ConvMeasurement {
        settings: Some(settings),
        ..ConvMeasurement::default()
    };
    let raster = ImageSize::HD_1080;
    let (w, h) = (f64::from(raster.width), f64::from(raster.height));
    for pose in 0..settings.poses {
        let cam = random_camera(&mut rng);
        m.rotation_error_max = m
            .rotation_error_max
            .max(cam.rotation().orthonormality_error());

        // Surface round trips.
        let kind = (pose % 4) as usize;
        let surface = random_surface(&mut rng, kind);
        for _ in 0..settings.pixels_per_pose {
            let px0 = ImagePoint::new(rng.range(0.0, w), rng.range(0.0, h));
            match surface_roundtrip(&cam, surface.get(), px0) {
                None => m.pixels_without_surface += 1,
                Some(Err(())) => m.roundtrip_failures += 1,
                Some(Ok((e_m, e_px))) => {
                    m.roundtrip_m.add(e_m);
                    if let Some(s) = m.roundtrip_by_surface_m.get_mut(kind) {
                        s.add(e_m);
                    }
                    m.reprojection_px.add(e_px);
                }
            }
        }

        // Optical axis to principal point.
        let p = cam
            .centre()
            .offset(cam.optical_axis(), rng.range(5.0, 500.0));
        match cam.project(p) {
            Some(px) => m.axis_px.add(px.distance(cam.principal_point)),
            None => m.axis_px.add(f64::INFINITY),
        }

        // Level camera orientation.
        m.orientation_checks += 1;
        if !orientation_holds(&mut rng) {
            m.orientation_failures += 1;
        }

        // Distortion inverse inside the valid radius, and the pixel round
        // trip through it.
        let k = cam.pose.distortion;
        let limit = cam.valid_radius();
        for i in 0..settings.radii_per_pose {
            // Half uniform, half crowded toward the limit, where the inverse
            // is hardest.
            let u = rng.unit();
            let r = if i % 2 == 0 {
                limit * u
            } else {
                limit * (1.0 - u.powi(4))
            };
            match k.undistort_radius(k.distorted_radius(r), limit) {
                Some(r2) => m.undistort_r.add((r2 - r).abs()),
                None => m.undistort_failures += 1,
            }
            let px = ImagePoint::new(rng.range(0.0, w), rng.range(0.0, h));
            if let Some(n) = cam.undistort(px)
                && let Some(back) = cam.normalised_to_image(n)
            {
                m.pixel_roundtrip_px.add(back.distance(px));
            }
        }
    }
    m
}

/// One judged T-CONV check: holds when `value <= limit`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ConvCheck {
    pub name: &'static str,
    pub value: f64,
    pub unit: &'static str,
    pub limit: f64,
}

impl ConvCheck {
    pub fn holds(&self) -> bool {
        self.value <= self.limit
    }
}

impl ConvMeasurement {
    /// Every judged check. The limits are the docs/ACCEPTANCE.md T-CONV
    /// values (SPEC §4.7); this is what the core tests assert and what the
    /// `notele-tools conv` report judges.
    pub fn judged(&self) -> Vec<ConvCheck> {
        let c = |name, value, unit, limit| ConvCheck {
            name,
            value,
            unit,
            limit,
        };
        vec![
            c(
                "roundtrip_max",
                self.roundtrip_m.max,
                "m",
                ROUNDTRIP_LIMIT_M,
            ),
            c(
                "roundtrip_failures",
                self.roundtrip_failures as f64,
                "count",
                0.0,
            ),
            c("axis_max", self.axis_px.max, "px", AXIS_LIMIT_PX),
            c(
                "orientation_failures",
                self.orientation_failures as f64,
                "count",
                0.0,
            ),
            c(
                "undistort_failures",
                self.undistort_failures as f64,
                "count",
                0.0,
            ),
            c(
                "undistort_error_max",
                self.undistort_r.max,
                "normalised",
                UNDISTORT_TOLERANCE,
            ),
        ]
    }

    /// Whether every judged check holds and enough samples were taken to
    /// mean something (at least one per check).
    pub fn all_hold(&self) -> bool {
        self.judged().iter().all(ConvCheck::holds)
            && self.roundtrip_m.count > 0
            && self.axis_px.count > 0
            && self.orientation_checks > 0
            && self.undistort_r.count > 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn print(m: &ConvMeasurement) {
        println!("{m:#?}");
        for (i, k) in SURFACE_KINDS.iter().enumerate() {
            let s = m.roundtrip_by_surface_m[i];
            println!("{k}: n={} max={:e} rms={:e}", s.count, s.max, s.rms());
        }
        println!(
            "roundtrip max={:e} m rms={:e} m; reprojection max={:e} px rms={:e} px; axis max={:e} px; undistort max={:e}; pixel roundtrip max={:e} px",
            m.roundtrip_m.max,
            m.roundtrip_m.rms(),
            m.reprojection_px.max,
            m.reprojection_px.rms(),
            m.axis_px.max,
            m.undistort_r.max,
            m.pixel_roundtrip_px.max
        );
    }

    fn assert_holds(m: &ConvMeasurement) {
        print(m);
        for c in m.judged() {
            assert!(
                c.holds(),
                "{} = {:e} {} fails (limit {:e})",
                c.name,
                c.value,
                c.unit,
                c.limit
            );
        }
        assert!(m.all_hold());
        // Every surface kind was exercised with real round trips.
        for (i, s) in m.roundtrip_by_surface_m.iter().enumerate() {
            assert!(s.count > 0, "no round trips on {}", SURFACE_KINDS[i]);
        }
        // Most sampled pixels see the surface: the poses are aimed at it.
        let tried = m.roundtrip_m.count + m.pixels_without_surface + m.roundtrip_failures;
        assert!(
            m.roundtrip_m.count * 2 > tried,
            "{} of {tried}",
            m.roundtrip_m.count
        );
    }

    #[test]
    fn splitmix_is_deterministic_and_in_range() {
        let mut a = SplitMix64::new(7);
        let mut b = SplitMix64::new(7);
        for _ in 0..1000 {
            let x = a.unit();
            assert_eq!(x, b.unit());
            assert!((0.0..1.0).contains(&x));
        }
        // Reference value of SplitMix64 from seed 0 (first output).
        assert_eq!(SplitMix64::new(0).next_u64(), 0xE220_A839_7B1D_CDAF);
    }

    #[test]
    fn measurement_is_deterministic() {
        let s = ConvSettings {
            seed: 3,
            poses: 40,
            pixels_per_pose: 4,
            radii_per_pose: 4,
        };
        assert_eq!(measure(s), measure(s));
    }

    /// T-CONV maths over random poses (quick set, every `cargo test`).
    #[test]
    fn conv_quick() {
        assert_holds(&measure(ConvSettings::quick(1)));
    }

    /// T-CONV maths, long property run over random poses. Run with
    /// `cargo test -p notele-core --release -- --ignored proptest_projection`.
    /// Seed from `NOTELE_PROPTEST_SEED` (default 1), so a failure can be
    /// replayed.
    #[test]
    #[ignore = "long run; release build"]
    fn proptest_projection() {
        let seed = std::env::var("NOTELE_PROPTEST_SEED")
            .ok()
            .and_then(|s| s.parse().ok())
            .unwrap_or(1);
        println!("seed {seed}");
        assert_holds(&measure(ConvSettings {
            seed,
            poses: 1_000_000,
            pixels_per_pose: 8,
            radii_per_pose: 8,
        }));
    }
}
