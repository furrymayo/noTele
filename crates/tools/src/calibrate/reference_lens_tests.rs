//! Card MB-04, review r4 F1 (D-082 (j)): a reference whose lens fails the
//! render's certificate is written `lens_certified = false` with its failing
//! bound, its maps stay as diagnostics, every gating read of them is
//! infinite, and the availability report refuses it by name.
use super::confcal_registered::{REPORTED_LIMITS_IN, reference_availability, reference_camera};
use super::input;
use super::recording::{FOCAL_RATIO_RANGE, certify_reference_lens, zone_outline};
use notele_core::CameraId;
use notele_core::camera::{
    CameraModel, CameraMount, CameraPose, MountAttitude, Ptz, RadialDistortion,
};
use notele_core::confidence::plane_area_samples;
use notele_core::field::{PlaneId, SurfaceModel};
use notele_core::geometry::{FieldPoint, ImagePoint, ImageSize};
use notele_core::venue::CrownFit;
use notele_core::venue::file::*;
use std::collections::BTreeMap;

/// A level camera at `centre` looking at `target` (the render's test
/// helper `aim`, reproduced: tools may not import render test code).
fn aim(centre: FieldPoint, target: FieldPoint, focal_px: f64, k1: f64) -> CameraModel {
    let v = target.minus(centre).to_array();
    let len = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
    let distortion = RadialDistortion { k1, k2: 0.0 };
    CameraModel {
        mount: CameraMount {
            camera: CameraId("cf".into()),
            rotation_centre: centre,
            attitude: MountAttitude::default(),
            nodal_offset_m: 0.0,
        },
        raster: ImageSize::HD_1080,
        principal_point: ImagePoint::new(960.0, 540.0),
        max_valid_radius: distortion.conditioned_radius().min(3.0),
        pose: CameraPose {
            ptz: Ptz {
                pan_rad: v[0].atan2(v[1]),
                tilt_rad: (-v[2] / len).asin(),
                focal_px,
            },
            distortion,
        },
    }
}

/// The render's `uncertifiable_camera()` (ground_inverse_tests.rs): a valid
/// HD lens, k1 = -0.5 at 2 050 px, principal point at 960, 540, whose raster
/// corners reach almost to the conditioned radius.
fn uncertifiable_camera() -> CameraModel {
    let mut cam = aim(
        FieldPoint::new(0.0, -30.0, 20.0),
        FieldPoint::new(0.0, 0.0, 0.0),
        2_050.0,
        -0.5,
    );
    cam.pose.distortion = RadialDistortion { k1: -0.5, k2: 0.0 };
    cam.max_valid_radius = cam.pose.distortion.conditioned_radius().min(0.9);
    cam.principal_point = ImagePoint::new(960.0, 540.0);
    cam
}

/// A distortion-free centre-field camera framing the plate.
fn certifiable_camera() -> CameraModel {
    aim(
        FieldPoint::new(130.0, 3.0, 7.6),
        FieldPoint::new(0.2159, 0.0, 0.6),
        28_000.0,
        0.0,
    )
}

fn map(x0_m: f64, y0_m: f64, step_m: f64, nx: u32, ny: u32, e95: f64) -> FloorE95Map {
    FloorE95Map {
        x0_m,
        y0_m,
        step_m,
        nx,
        ny,
        e95_m: vec![e95; (nx * ny) as usize],
    }
}

/// A schema-3 venue with one reference of `cam` carrying `verdict`, a
/// finite floor map and a verified zone-plane map over every batter's zone.
fn venue(
    cam: &CameraModel,
    verdict: &super::recording::CertificateVerdict,
    binding: SportEntry,
    zone: PlaneId,
    zone_uv: [[f64; 2]; 2],
) -> VenueFile {
    let step = 0.05;
    let [lo, hi] = zone_uv;
    let x0 = lo[0] - step;
    let y0 = lo[1] - step;
    let nx = ((hi[0] - x0) / step).ceil() as u32 + 2;
    let ny = ((hi[1] - y0) / step).ceil() as u32 + 2;
    let p = cam.pose.ptz;
    VenueFile {
        revision: 1,
        written_by: "test".into(),
        sport: binding,
        reference_sideline: SPORT_FRAME.into(),
        surface: SurfaceModel::Flat,
        crown_fit: CrownFit {
            height_m: 0.0,
            se_m: 0.0,
            adopted: false,
            surface: SurfaceModel::Flat,
        },
        survey_corrections: Vec::new(),
        not_verifiable: Vec::new(),
        lenses: Vec::new(),
        cameras: vec![CameraEntry {
            id: "cf".into(),
            rotation_centre: cam.mount.rotation_centre,
            roll_rad: 0.0,
            pitch_rad: 0.0,
            nodal_offset_m: 0.0,
            se: [0.001; 6],
        }],
        fixed_poses: Vec::new(),
        calibration: CalibrationSummary {
            residual_px_rms: 0.1,
            iterations: 1,
            dropped_outside_extent: 0,
            dropped_outliers: 0,
            skipped_frames: 0,
            reflection_points_used: 0,
            notes: Vec::new(),
            sources: Vec::new(),
        },
        planes: Vec::new(),
        venue_markings: Vec::new(),
        references: vec![ReferenceEntry {
            id: "ref-60".into(),
            camera: "cf".into(),
            recording: "cf-pregame".into(),
            recording_sha256: "ab".repeat(32),
            frame: 60,
            pan_rad: p.pan_rad,
            tilt_rad: p.tilt_rad,
            focal_px: p.focal_px,
            k1: cam.pose.distortion.k1,
            k2: cam.pose.distortion.k2,
            principal_point: [cam.principal_point.u, cam.principal_point.v],
            focal_ratio_range: FOCAL_RATIO_RANGE,
            covariance: [[1e-10, 0.0, 0.0], [0.0, 1e-10, 0.0], [0.0, 0.0, 1e-6]],
            residual_px_rms: 0.1,
            frames: vec!["ann.json#60".into()],
            lens_certified: verdict.certified,
            lens_note: verdict.note.clone(),
            patches: Vec::new(),
            patch_exclude: Vec::new(),
            floor_e95: Some(map(-2.0, -2.0, 0.5, 9, 9, 0.004)),
            plane_e95: vec![PlaneE95Entry {
                plane: zone,
                map: map(x0, y0, step, nx, ny, 0.002),
                verified: true,
                note: "attached to the plate; judged by the matrix".into(),
            }],
            patch_mean: None,
        }],
        priors: Vec::new(),
    }
}

#[test]
fn an_uncertified_reference_is_written_refused_and_never_gates() {
    let repo = crate::workspace::root().unwrap();
    let mut binding = SportEntry {
        file: repo
            .join("data/sports/baseball.toml")
            .to_string_lossy()
            .into_owned(),
        id: String::new(),
        preset: "ncaa".into(),
        params: BTreeMap::new(),
        field_digest: String::new(),
    };
    let (sport, identity) = input::sport(&binding).unwrap();
    binding.id = identity.id;
    binding.field_digest = identity.field_digest;
    let zone = zone_outline(&sport, 72.0).unwrap().0;
    // Every batter height's zone samples, for the zone map's extent.
    let mut lo = [f64::INFINITY; 2];
    let mut hi = [f64::NEG_INFINITY; 2];
    for h in super::confcal_registered::BATTER_HEIGHTS_IN {
        for s in plane_area_samples(&zone_outline(&sport, h).unwrap().1) {
            for k in 0..2 {
                lo[k] = lo[k].min(s[k]);
                hi[k] = hi[k].max(s[k]);
            }
        }
    }

    // The fixture's lens fails the render's own certificate at the focal
    // (so it cannot silently become certified), and the calibrate branch
    // names the failing bound.
    let bad = uncertifiable_camera();
    let cert = notele_render::draw::lens_certificate(&bad);
    assert!(
        !cert.ground,
        "the fixture lens must fail the ground certificate"
    );
    let verdict = certify_reference_lens(&bad);
    assert!(!verdict.certified);
    assert_eq!(
        verdict.note,
        "LENS UNCERTIFIED: ground image certificate fails at focal ratio 0.85; \
         ground image certificate fails at focal ratio 1"
    );

    // Written with the verdict and finite maps; read back, every gating
    // read is None or infinite while the raw maps are kept.
    let v = venue(&bad, &verdict, binding.clone(), zone, [lo, hi]);
    let text = v.to_toml().unwrap();
    assert!(text.contains("lens_certified = false"), "{text}");
    assert!(text.contains(&verdict.note), "{text}");
    let parsed = VenueFile::parse(&text).unwrap();
    assert_eq!(parsed, v);
    let r = &parsed.references[0];
    assert!(r.floor_e95.is_some() && r.plane_e95[0].verified);
    assert!(r.floor_gating_map().is_none() && r.plane_gating_map(&zone).is_none());
    assert_eq!(r.floor_at(0.0, 0.0), f64::INFINITY);
    assert_eq!(r.floor_graphic_e95_m(&[[0.0, 0.0]]), f64::INFINITY);
    assert_eq!(r.plane_at(&zone, lo[0], lo[1]), f64::INFINITY);
    assert_eq!(r.plane_graphic_e95_m(&zone, &[lo]), f64::INFINITY);

    // The availability report refuses it by name at every batter height and
    // limit, with no published e95.
    let vs = parsed.sport(&sport).unwrap();
    let cam = reference_camera(&parsed, r).unwrap();
    let a = reference_availability(r, &cam, &vs, Some(zone), None);
    let expected = format!("unavailable: {}", verdict.note);
    let rows = a["zone"].as_array().unwrap();
    assert_eq!(rows.len(), 6);
    for row in rows {
        assert!(row["published_e95_in"].is_null(), "{row}");
        let verdicts = row["verdicts"].as_array().unwrap();
        assert_eq!(verdicts.len(), REPORTED_LIMITS_IN.len());
        for (w, l) in verdicts.iter().zip(REPORTED_LIMITS_IN) {
            assert_eq!(w["limit_in"].as_f64(), Some(l));
            assert_eq!(w["verdict"].as_str(), Some(expected.as_str()), "{row}");
        }
    }
    assert_eq!(a["lens_certified"], false);

    // The control: the same venue with a certifiable camera and
    // lens_certified = true gates on its maps.
    let good = certifiable_camera();
    let verdict = certify_reference_lens(&good);
    assert!(verdict.certified, "{}", verdict.note);
    let parsed = VenueFile::parse(
        &venue(&good, &verdict, binding, zone, [lo, hi])
            .to_toml()
            .unwrap(),
    )
    .unwrap();
    let r = &parsed.references[0];
    let cam = reference_camera(&parsed, r).unwrap();
    assert_eq!(certify_reference_lens(&cam), verdict);
    let a = reference_availability(r, &cam, &vs, Some(zone), None);
    let rows = a["zone"].as_array().unwrap();
    assert!(rows.iter().all(|row| row["in_frame"] == true), "{a}");
    for row in rows {
        let e95 = row["published_e95_in"].as_f64().unwrap();
        assert!(e95.is_finite() && e95 > 0.0, "{row}");
        for w in row["verdicts"].as_array().unwrap() {
            let w = w["verdict"].as_str().unwrap();
            assert!(!w.starts_with("unavailable"), "{row}");
            assert_eq!(w, "shows", "{row}");
        }
    }
}

#[test]
fn a_venue_with_a_hold_mean_round_trips_and_one_without_loads_unchanged() {
    // D-083 round 2: `calibrate venue` writes `[reference.patch_mean]`;
    // a schema-3 file from before it (none) loads to the same model and
    // writes back byte for byte.
    let repo = crate::workspace::root().unwrap();
    let mut binding = SportEntry {
        file: repo
            .join("data/sports/baseball.toml")
            .to_string_lossy()
            .into_owned(),
        id: String::new(),
        preset: "ncaa".into(),
        params: BTreeMap::new(),
        field_digest: String::new(),
    };
    let (sport, identity) = input::sport(&binding).unwrap();
    binding.id = identity.id;
    binding.field_digest = identity.field_digest;
    let zone = zone_outline(&sport, 72.0).unwrap().0;
    let cam = uncertifiable_camera();
    let verdict = certify_reference_lens(&cam);
    let mut v = venue(&cam, &verdict, binding, zone, [[-0.3, 0.0], [0.3, 1.2]]);
    let old = v.to_toml().unwrap();
    assert!(!old.contains("patch_mean"));
    let parsed = VenueFile::parse(&old).unwrap();
    assert_eq!(parsed.references[0].patch_mean, None);
    assert_eq!(parsed.to_toml().unwrap(), old);
    let mut c = [[0.0; 4]; 4];
    for (i, row) in c.iter_mut().enumerate() {
        row[i] = 2.5e-11 * (i + 1) as f64;
    }
    v.references[0].patch_mean = Some(PatchMean {
        frames: 39,
        dropped: 2,
        patch_sigma_px: 0.041,
        motion_covariance: c,
        note: PATCH_MEAN_NOTE.into(),
    });
    let text = v.to_toml().unwrap();
    assert!(text.contains("[reference.patch_mean]"), "{text}");
    assert_eq!(VenueFile::parse(&text).unwrap(), v);
}
