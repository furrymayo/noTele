use super::*;
use crate::annotate::{
    self,
    format::{Annotations, ClipRef, FrameAnn, Split},
};
use notele_core::geometry::ImageSize;
use notele_core::venue::file::{CalibrationPlan, PlanFile, PlanOptic, PlanRole};
use std::collections::BTreeMap;

fn ann(split: Split) -> Annotations {
    let (sport, name) = annotate::load_sport_with("bb-ncaa", &[]).unwrap();
    Annotations {
        schema_version: 2,
        sport: annotate::sport_ref(&sport, &name, &[]).unwrap(),
        split: Some(split),
        clip: ClipRef {
            path: "../clip".into(),
            frames: 2,
            width: 1920,
            height: 1080,
            rate_num: 60000,
            rate_den: 1001,
            sha256: "ab".repeat(32),
        },
        frames: BTreeMap::from([(0, FrameAnn::default())]),
    }
}

#[test]
fn cli_requires_plan_inputs_and_rejects_bad_numbers() {
    let args = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    assert!(cli::parse(&args(&["venue"])).is_err());
    let base = args(&[
        "venue",
        "--sport",
        "data/sports/basketball.toml",
        "--preset",
        "ncaa",
        "--annotations",
        "ann",
        "--out",
        "court.toml",
    ]);
    assert!(cli::parse(&base).is_ok());
    for (flag, value) in [
        ("--revision", "0"),
        ("--verify-contrast", "NaN"),
        ("--verify-contrast", "-1"),
        ("--unknown", "1"),
    ] {
        let mut bad = base.clone();
        bad.extend([flag.into(), value.into()]);
        assert!(cli::parse(&bad).is_err());
    }
    assert!(
        cli::parse(&args(&[
            "compare",
            "--venue",
            "v.toml",
            "--annotations",
            "ann"
        ]))
        .is_ok()
    );
}

#[test]
fn plan_hand_evaluation_command_requires_annotations() {
    let mut args: Vec<String> = ["acc-real", "--hand", "--venue", "venues/court1.toml"]
        .into_iter()
        .map(str::to_owned)
        .collect();
    assert!(cli::parse(&args).is_err());
    args.extend(["--annotations".into(), "real/ann".into()]);
    let options = cli::parse(&args).unwrap();
    assert_eq!(options.annotations, std::path::Path::new("real/ann"));
}

#[test]
fn tuning_conversion_never_interprets_held_out_features() {
    let tune = ann(Split::Tuning);
    let mut held = ann(Split::HeldOut);
    held.frames
        .get_mut(&0)
        .unwrap()
        .traces
        .push(crate::annotate::format::Trace {
            marking: "does-not-exist".into(),
            samples: vec![],
        });
    let plan = CalibrationPlan {
        camera: "cam1".into(),
        approx_centre: notele_core::geometry::FieldPoint::new(0.0, -15.0, 7.0),
        optics: vec![PlanOptic {
            id: "optic1".into(),
            extender_factor: 1.0,
            fixed_focal: false,
        }],
        files: vec![],
    };
    let file = |name: &str| PlanFile {
        annotations: name.into(),
        role: PlanRole::Sweep,
        optic: "optic1".into(),
        shot: None,
    };
    let (sport, _) = annotate::load_sport_with("bb-ncaa", &[]).unwrap();
    let loaded = vec![(file("tuning.json"), tune), (file("held-out.json"), held)];
    let (input, reflections) =
        input::build_input(&plan, &loaded, &annotate::field_index(&sport)).unwrap();
    assert_eq!(input.raster, ImageSize::HD_1080);
    let field = sport.field_model(notele_core::field::SurfaceModel::Flat, 0);
    assert_eq!(
        input.crown_half_width_m,
        (field.extent.y_max_m - field.extent.y_min_m) / 2.0
    );
    assert_eq!(input.frames.len(), 1);
    assert_eq!(input.frames[0].id, "tuning.json#0");
    assert_eq!(
        input.frames[0].role,
        notele_core::venue::FrameRole::Sweep {
            sweep: "optic1".into()
        }
    );
    assert_eq!(reflections, 0);
}

fn sweep_input(
    split: Split,
    same_clip: bool,
    other_optic: bool,
) -> (CalibrationPlan, Vec<(PlanFile, Annotations)>) {
    let tuning = ann(Split::Tuning);
    let mut second = ann(split);
    if !same_clip {
        second.clip.sha256 = "cd".repeat(32);
    }
    let file = |name: &str, optic: &str| PlanFile {
        annotations: name.into(),
        role: PlanRole::Sweep,
        optic: optic.into(),
        shot: None,
    };
    let loaded = vec![
        (file("sweep-tuning.json", "lens1"), tuning),
        (
            file(
                "pan-tuning.json",
                if other_optic { "lens1-x2" } else { "lens1" },
            ),
            second,
        ),
    ];
    let plan = CalibrationPlan {
        camera: "cam1".into(),
        approx_centre: notele_core::geometry::FieldPoint::new(0.0, -15.0, 7.0),
        optics: ["lens1", "lens1-x2"]
            .into_iter()
            .map(|id| PlanOptic {
                id: id.into(),
                extender_factor: if id == "lens1" { 1.0 } else { 2.0 },
                fixed_focal: false,
            })
            .collect(),
        files: loaded.iter().map(|(file, _)| file.clone()).collect(),
    };
    (plan, loaded)
}

#[test]
fn sweep_input_refuses_different_clips_on_one_optic_before_split_filtering() {
    let (sport, _) = annotate::load_sport_with("bb-ncaa", &[]).unwrap();
    for split in [Split::Tuning, Split::HeldOut] {
        let (plan, loaded) = sweep_input(split, false, false);
        let error = input::build_input(&plan, &loaded, &annotate::field_index(&sport)).unwrap_err();
        assert_eq!(
            error,
            "optic lens1: sweep files sweep-tuning.json and pan-tuning.json come from different clips (clip.sha256 differs); one optic's sweep is one locked head, and plan schema 1 has no named sweeps"
        );
    }
}

#[test]
fn sweep_input_accepts_same_clip_tuning_and_held_out() {
    let (sport, _) = annotate::load_sport_with("bb-ncaa", &[]).unwrap();
    let (plan, mut loaded) = sweep_input(Split::HeldOut, true, false);
    loaded[1].0.annotations = "sweep-held-out.json".into();
    let (input, _) = input::build_input(&plan, &loaded, &annotate::field_index(&sport)).unwrap();
    assert_eq!(input.frames.len(), 1);
}

#[test]
fn sweep_input_allows_separate_optics_and_non_sweep_clips() {
    let (sport, _) = annotate::load_sport_with("bb-ncaa", &[]).unwrap();
    let idx = annotate::field_index(&sport);
    let (plan, mut loaded) = sweep_input(Split::Tuning, false, true);
    assert!(input::build_input(&plan, &loaded, &idx).is_ok());
    loaded[1].0.optic = "lens1".into();
    for role in [PlanRole::Moving, PlanRole::Locked] {
        loaded[1].0.role = role;
        loaded[1].0.shot = (role == PlanRole::Locked).then(|| "pan".into());
        assert!(input::build_input(&plan, &loaded, &idx).is_ok());
    }
}

#[test]
fn annotation_identity_errors_name_file_and_field() {
    let mut a = ann(Split::Tuning);
    let expected = a.sport.clone();
    a.sport.field_digest = "cd".repeat(32);
    let err = input::check_annotation("wrong.json", &a, &expected).unwrap_err();
    assert!(err.contains("wrong.json") && err.contains("field"), "{err}");
}

#[test]
fn optic_ids_cannot_escape_output_directory() {
    for bad in ["../x", "a/b", "a\\b", "", ".", "a..b"] {
        assert!(input::safe_optic(bad).is_err(), "{bad}");
    }
    assert!(input::safe_optic("lens1-x2").is_ok());
}

#[test]
fn propagated_e95_scales_with_range_and_pose_error() {
    use notele_core::camera::{
        CameraModel, CameraMount, CameraPose, MountAttitude, Ptz, RadialDistortion,
    };
    use notele_core::field::SurfaceModel;
    use notele_core::geometry::{FieldPoint, ImagePoint};
    // Level head 20 m back from the floor point and 8 m up, aimed at it.
    let cam = CameraModel {
        mount: CameraMount {
            camera: notele_core::CameraId("c".into()),
            rotation_centre: FieldPoint::new(0.0, -20.0, 8.0),
            attitude: MountAttitude {
                roll_rad: 0.0,
                pitch_rad: 0.0,
            },
            nodal_offset_m: 0.0,
        },
        raster: ImageSize::HD_1080,
        principal_point: ImagePoint::new(960.0, 540.0),
        max_valid_radius: 1.0,
        pose: CameraPose {
            ptz: Ptz {
                pan_rad: 0.0,
                tilt_rad: 8.0_f64.atan2(20.0),
                focal_px: 3000.0,
            },
            distortion: RadialDistortion { k1: 0.0, k2: 0.0 },
        },
    };
    let sigma = 1e-3;
    let z = 5.991_f64.sqrt();
    // Pan only: the floor point moves sideways by R_h * d(pan).
    let pan = [[sigma * sigma, 0.0, 0.0], [0.0; 3], [0.0; 3]];
    let e = acc::propagated_e95_m(&cam, &SurfaceModel::Flat, &pan, [0.0, 0.0]).unwrap();
    assert!((e / (z * 20.0 * sigma) - 1.0).abs() < 1e-3, "{e}");
    // Tilt only: along the line of sight, R^2 / height per radian.
    let tilt = [[0.0; 3], [0.0, sigma * sigma, 0.0], [0.0; 3]];
    let e = acc::propagated_e95_m(&cam, &SurfaceModel::Flat, &tilt, [0.0, 0.0]).unwrap();
    let expected = z * (20.0_f64.powi(2) + 64.0) / 8.0 * sigma;
    assert!((e / expected - 1.0).abs() < 1e-3, "{e} {expected}");
    // Focal only at the image centre: no movement.
    let focal = [[0.0; 3], [0.0; 3], [0.0, 0.0, sigma * sigma]];
    let e = acc::propagated_e95_m(&cam, &SurfaceModel::Flat, &focal, [0.0, 0.0]).unwrap();
    assert!(e < 1e-6, "{e}");
}
