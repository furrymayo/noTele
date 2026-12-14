use super::{compare, evidence, input, output};
use crate::annotate::{self, format::FrameAnn};
use notele_core::camera::{CameraModel, LensProfile, LensSample, Projection, RadialDistortion};
use notele_core::field::{Surface, SurfaceModel};
use notele_core::geometry::SurfacePoint;

#[test]
fn truth_grid_includes_arcs_and_measures_shift_without_refitting() {
    let (sport, _) = annotate::load_sport_with("bb-ncaa", &[]).unwrap();
    let options = crate::synth::shot::Options {
        floor: crate::synth::court::FloorKind::Hardwood,
        surface: crate::synth::shot::SurfaceChoice::Flat,
        motion: crate::synth::shot::Motion::Static,
        ..crate::synth::shot::Options::default()
    };
    let (spec, field) = crate::synth::prepare(&sport, 7, 1, &options);
    let cam = spec.camera_at(0.0).unwrap();
    let idx = annotate::field_index(&sport);
    let samples = evidence::sample_xy(&idx, &crate::synth::logo_boxes(&sport));
    assert!(samples.len() > 100);
    let truth = annotate::check::SynthTruth::from_parts(
        "bb-ncaa",
        field.surface.clone(),
        vec![Some(cam.clone())],
        vec![Default::default()],
    );
    let (px, inches) = evidence::true_errors(
        &cam,
        &field.surface,
        &truth,
        0,
        &samples,
        &FrameAnn::default(),
    )
    .unwrap();
    assert!(px.n > 100 && px.max == 0.0 && inches.max < 1e-6);
    let mut shifted = cam.clone();
    shifted.principal_point.u += 2.0;
    let (px, _) = evidence::true_errors(
        &shifted,
        &field.surface,
        &truth,
        0,
        &samples,
        &FrameAnn::default(),
    )
    .unwrap();
    assert!((px.rms() - 2.0).abs() < 1e-8 && px.max > 1.5);
    assert!(
        evidence::true_errors(&cam, &field.surface, &truth, 0, &[], &FrameAnn::default()).is_err()
    );
}

#[test]
fn stillness_domain_excludes_all_masks_logo_regions_and_field_exterior() {
    let (sport, _) = annotate::load_sport_with("bb-ncaa", &[]).unwrap();
    let options = crate::synth::shot::Options {
        floor: crate::synth::court::FloorKind::Hardwood,
        surface: crate::synth::shot::SurfaceChoice::Flat,
        motion: crate::synth::shot::Motion::Static,
        ..crate::synth::shot::Options::default()
    };
    let (spec, field) = crate::synth::prepare(&sport, 7, 1, &options);
    let cam = spec.camera_at(0.0).unwrap();
    let xy = SurfacePoint::new(0.0, 0.0);
    use notele_core::camera::Projection;
    let p = cam.project(field.point(xy)).unwrap();
    assert!(output::patches_allowed(&cam, &field, &[], &[], p.u, p.v));
    assert!(!output::patches_allowed(
        &cam,
        &field,
        &[(-1.0, -1.0, 1.0, 1.0)],
        &[],
        p.u,
        p.v
    ));
    let mask = annotate::format::OccluderMask {
        label: "mask".into(),
        vertices: vec![
            (p.u - 5.0, p.v - 5.0),
            (p.u + 5.0, p.v - 5.0),
            (p.u + 5.0, p.v + 5.0),
            (p.u - 5.0, p.v + 5.0),
        ],
    };
    for reflection in [false, true] {
        let mut frame = FrameAnn::default();
        if reflection {
            frame.reflections.push(mask.clone());
        } else {
            frame.occluders.push(mask.clone());
        }
        assert!(!output::patches_allowed(
            &cam,
            &field,
            &[],
            &[&frame],
            p.u,
            p.v
        ));
    }
    let p = cam
        .project(SurfaceModel::Flat.point(SurfacePoint::new(0.0, field.extent.y_max_m + 0.1)))
        .unwrap();
    assert!(!output::patches_allowed(&cam, &field, &[], &[], p.u, p.v));
}

#[test]
fn displacement_checks_stationary_radius_not_only_corner() {
    let k = RadialDistortion { k1: 1.0, k2: -1.0 };
    let value = compare::radial_displacement(1.0, k, RadialDistortion::NONE, 1.0);
    let brute = (0..=10000)
        .map(|i| {
            let r = f64::from(i) / 10000.0;
            (r.powi(3) - r.powi(5)).abs()
        })
        .fold(0.0, f64::max);
    assert!((value - brute).abs() < 1e-7 && value > 0.1);
    let cov = [[4.0, 0.0, 0.0], [0.0, 9.0, 0.0], [0.0, 0.0, 16.0]];
    assert_eq!(compare::mahalanobis([2.0, 3.0, 4.0], cov).unwrap(), 3.0);
    assert!(compare::mahalanobis([1.0; 3], [[0.0; 3]; 3]).is_err());
}

#[test]
fn command_sport_resolution_matches_annotation_presets_and_parameters() {
    let root = crate::workspace::root().unwrap();
    for preset in ["ncaa", "nfhs", "nba"] {
        let entry = notele_core::venue::file::SportEntry {
            file: root
                .join("data/sports/basketball.toml")
                .to_string_lossy()
                .into_owned(),
            id: String::new(),
            preset: preset.into(),
            params: Default::default(),
            field_digest: String::new(),
        };
        let (_, identity) = input::sport(&entry).unwrap();
        let (sport, name) = annotate::load_sport_with(&format!("bb-{preset}"), &[]).unwrap();
        assert_eq!(identity, annotate::sport_ref(&sport, &name, &[]).unwrap());
    }
}

#[test]
fn distortion_profile_error_detects_a_bad_middle_step() {
    let mount = notele_core::camera::CameraMount {
        camera: notele_core::CameraId("test".into()),
        rotation_centre: Default::default(),
        attitude: Default::default(),
        nodal_offset_m: 0.0,
    };
    let true_profile = LensProfile {
        raster: notele_core::geometry::ImageSize::HD_1080,
        principal_point: notele_core::geometry::ImagePoint::new(960.0, 540.0),
        samples: vec![
            LensSample {
                focal_px: 1800.0,
                distortion: RadialDistortion::NONE,
            },
            LensSample {
                focal_px: 7200.0,
                distortion: RadialDistortion::NONE,
            },
        ],
        focal_range_px: (1800.0, 7200.0),
        max_valid_radius: 1.0,
    };
    let mut bad = true_profile.clone();
    bad.samples.insert(
        1,
        LensSample {
            focal_px: 3600.0,
            distortion: RadialDistortion { k1: 0.2, k2: 0.0 },
        },
    );
    assert!(compare::profile_displacement(&bad, &true_profile, &mount).unwrap() > 1.0);
    let cam = CameraModel::from_profile(
        mount,
        &true_profile,
        notele_core::camera::Ptz {
            pan_rad: 0.0,
            tilt_rad: 0.5,
            focal_px: 3600.0,
        },
    )
    .unwrap();
    assert!(cam.undistort(cam.principal_point).is_some());
}
