use super::*;
use notele_core::camera::{CameraMount, CameraPose, MountAttitude, Ptz, RadialDistortion};
use notele_core::geometry::{FieldPoint, ImagePoint, ImageSize};

fn strings(args: &[&str]) -> Vec<String> {
    args.iter().map(|s| (*s).into()).collect()
}

#[test]
fn capture_publishes_partial_skips_unseen_and_refuses_an_empty_shot() {
    let dir = std::env::temp_dir().join(format!("notele-plate-shot-{}", std::process::id()));
    let mut partly = fixture_with_id(1001);
    let mut cam = notele_core::conformance::random_camera(
        &mut notele_core::conformance::SplitMix64::new(4201),
    );
    cam.mount.rotation_centre = FieldPoint::new(0.0, 0.0, 2.0);
    cam.mount.attitude = MountAttitude::default();
    cam.mount.nodal_offset_m = 0.0;
    cam.pose.ptz = Ptz {
        pan_rad: 0.0,
        tilt_rad: std::f64::consts::FRAC_PI_2,
        focal_px: 24.0,
    };
    cam.pose.distortion = RadialDistortion::NONE;
    cam.raster = ImageSize {
        width: 48,
        height: 24,
    };
    cam.principal_point = ImagePoint::new(0.5, 12.0);
    let (y, cb, cr) = (vec![400; 48 * 24], vec![480; 24 * 24], vec![520; 24 * 24]);
    let frame = FrameView::Planar16(PlanarFrame {
        width: 48,
        height: 24,
        y: &y,
        cb: &cb,
        cr: &cr,
    });
    let mut cap = PlateCapture::new(*partly.region(), &SurfaceModel::Flat).unwrap();
    cap.add_frame(&frame, &cam).unwrap();
    partly = cap.finish(1, partly.source().clone()).unwrap();
    assert!(valid_fractions(&partly).0 > 0.0 && valid_fractions(&partly).0 < 1.0);
    let mut cap = PlateCapture::new(
        PlateRegion::around(1002, [100.0, 100.2, -0.1, 0.1]).unwrap(),
        &SurfaceModel::Flat,
    )
    .unwrap();
    cap.add_frame(&frame, &cam).unwrap();
    let unseen = cap.finish(1, partly.source().clone()).unwrap();
    assert!(
        publish(&dir, vec![unseen.clone()])
            .unwrap_err()
            .contains("no graphic")
    );
    assert!(!dir.exists());
    let paths = publish(&dir, vec![partly.clone(), unseen]).unwrap();
    assert_eq!(paths.len(), 1);
    assert_eq!(load(&paths[0]).unwrap(), partly);
    assert!(!dir.join("plate-1002.toml").exists());
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn venue_binding_preserves_not_in_shot_graphics_and_other_shots() {
    let entry = |graphic_id, shot: &str, revision| PlateReference {
        graphic_id,
        shot: shot.into(),
        file: format!("plate-{graphic_id}.toml"),
        sha256: "a".repeat(64),
        revision,
    };
    let mut bound = vec![
        entry(1001, "wide", 1),
        entry(1002, "wide", 1),
        entry(1001, "medium", 1),
    ];
    bind_written(&mut bound, vec![entry(1001, "wide", 2)]);
    assert_eq!(bound.len(), 3);
    assert_eq!(
        bound
            .iter()
            .find(|p| p.graphic_id == 1002)
            .unwrap()
            .revision,
        1
    );
    assert_eq!(
        bound
            .iter()
            .find(|p| p.graphic_id == 1001 && p.shot == "wide")
            .unwrap()
            .revision,
        2
    );
    assert_eq!(
        bound.iter().find(|p| p.shot == "medium").unwrap().revision,
        1
    );
}

pub(super) fn fixture() -> Plate {
    fixture_with_id(1001)
}

pub(super) fn fixture_with_id(graphic_id: u32) -> Plate {
    let cam = CameraModel {
        mount: CameraMount {
            camera: notele_core::CameraId("test".into()),
            rotation_centre: FieldPoint::new(0.0, 0.0, 2.0),
            attitude: MountAttitude::default(),
            nodal_offset_m: 0.0,
        },
        raster: ImageSize {
            width: 48,
            height: 24,
        },
        principal_point: ImagePoint::new(24.0, 12.0),
        max_valid_radius: 3.0,
        pose: CameraPose {
            ptz: Ptz {
                pan_rad: 0.0,
                tilt_rad: std::f64::consts::FRAC_PI_2,
                focal_px: 24.0,
            },
            distortion: RadialDistortion::NONE,
        },
    };
    let (y, cb, cr) = (vec![400; 48 * 24], vec![480; 24 * 24], vec![520; 24 * 24]);
    let frame = FrameView::Planar16(PlanarFrame {
        width: 48,
        height: 24,
        y: &y,
        cb: &cb,
        cr: &cr,
    });
    let mut capture = PlateCapture::new(
        PlateRegion::around(graphic_id, [-0.1, 0.1, -0.1, 0.1]).unwrap(),
        &SurfaceModel::Flat,
    )
    .unwrap();
    capture.add_frame(&frame, &cam).unwrap();
    capture
        .finish(
            1,
            PlateSource {
                clip_sha256: "ab".repeat(32),
                frames: vec![0],
                view: "truth".into(),
                captured_by: "test".into(),
            },
        )
        .unwrap()
}

#[test]
fn current_directory_headers_and_atomic_replacement_are_supported() {
    assert_eq!(files::parent_dir(Path::new("venue.toml")), Path::new("."));
    let dir = std::env::temp_dir().join(format!("notele-plate-atomic-{}", std::process::id()));
    let target = dir.join("nested/venue.toml");
    files::atomic(&target, b"first").unwrap();
    files::atomic(&target, b"second").unwrap();
    assert_eq!(std::fs::read(&target).unwrap(), b"second");
    assert_eq!(std::fs::read_dir(dir.join("nested")).unwrap().count(), 1);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn capture_arguments_require_one_input_and_one_view() {
    let base = [
        "capture",
        "--clip",
        "clip",
        "--graphics",
        "g.toml",
        "--truth",
        "--out",
        "plates",
    ];
    let args = cli::parse(&strings(&base)).unwrap();
    assert!(args.truth);
    assert_eq!(args.frames, None);
    assert!(
        cli::parse(&strings(&[
            "capture",
            "--clip",
            "clip",
            "--graphics",
            "g",
            "--out",
            "p"
        ]))
        .is_err()
    );
    for extra in [
        vec!["--venue", "v"],
        vec!["--shot", "wide"],
        vec!["--write-venue"],
        vec!["--clips", "all"],
        vec!["--revision", "0"],
        vec!["--frames", "4..4"],
        vec!["--frames", "0..999999999999"],
        vec!["--typo"],
    ] {
        let mut a = strings(&base);
        a.extend(strings(&extra));
        assert!(cli::parse(&a).is_err(), "{a:?}");
    }
    let a = cli::parse(&strings(&[
        "capture",
        "--clip",
        "c",
        "--graphics",
        "g",
        "--venue",
        "v",
        "--shot",
        "wide",
        "--write-venue",
        "--frames",
        "2..5",
        "--out",
        "p",
    ]))
    .unwrap();
    assert_eq!(a.frames, Some(2..5));
    assert!(a.write_venue);
}

#[test]
fn plate_pair_round_trip_hash_binding_and_revisions() {
    let dir = std::env::temp_dir().join(format!("notele-plate-pair-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let plate = fixture();
    let header = save(&dir, &plate).unwrap();
    assert_eq!(load(&header).unwrap(), plate);
    assert_eq!(next_revision(&header, None).unwrap(), 2);
    assert!(next_revision(&header, Some(1)).is_err());
    assert_eq!(next_revision(&header, Some(3)).unwrap(), 3);
    assert!(save(&dir, &plate).is_err());
    let mut bytes = std::fs::read(dir.join("plate-1001.bin")).unwrap();
    bytes[0] ^= 1;
    std::fs::write(dir.join("plate-1001.bin"), bytes).unwrap();
    assert!(load(&header).unwrap_err().contains("sha256"));
    assert!(next_revision(&header, None).is_err()); // corrupt newest is not fallback
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn plate_loader_refuses_wrong_sidecar_name_and_graphic_binding() {
    let dir = std::env::temp_dir().join(format!("notele-plate-binding-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let header = save(&dir, &fixture()).unwrap();
    let text = std::fs::read_to_string(&header).unwrap();
    std::fs::write(&header, text.replace("plate-1001.bin", "other.bin")).unwrap();
    assert!(load(&header).unwrap_err().contains("data"));
    std::fs::write(&header, &text).unwrap();
    std::fs::rename(&header, dir.join("plate-1002.toml")).unwrap();
    assert!(load(&dir.join("plate-1002.toml")).is_err());
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn batch_layout_is_mirrored_and_truth_is_not_inferred_for_real_files() {
    let dir = std::env::temp_dir().join(format!("notele-plate-layout-{}", std::process::id()));
    let clip = dir.join("SYN-BB-OCCL/clip-a");
    std::fs::create_dir_all(&clip).unwrap();
    // Invalid truth is refused by the capture reader, never labelled synthetic.
    std::fs::write(clip.join("clip.json"), "{}").unwrap();
    assert!(
        capture_truth(
            &clip,
            Path::new("graphics.toml"),
            &dir.join("out"),
            None,
            None
        )
        .is_err()
    );
    assert_eq!(
        mirrored_path(&dir, &clip).unwrap(),
        PathBuf::from("SYN-BB-OCCL/clip-a")
    );
    assert_eq!(
        mirrored_path(&dir.join("SYN-BB-OCCL"), &clip).unwrap(),
        PathBuf::from("SYN-BB-OCCL/clip-a")
    );
    assert!(mirrored_path(&clip, &dir).is_err());
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn output_protection_resolves_missing_components_and_parent_traversal() {
    let dir = std::env::temp_dir().join(format!("notele-plate-protect-{}", std::process::id()));
    let source = dir.join("input/clip.mov");
    std::fs::create_dir_all(source.parent().unwrap()).unwrap();
    std::fs::write(&source, b"source").unwrap();
    assert!(files::protect_source(&source, &dir.join("input/plates")).is_err());
    assert!(files::protect_source(&source, &dir.join("new/../input/plates")).is_err());
    assert!(files::protect_source(&source, &dir.join("new/../output/plates")).is_ok());
    assert!(!dir.join("new").exists());
    assert_eq!(std::fs::read(&source).unwrap(), b"source");
    std::fs::remove_dir_all(dir).unwrap();
}
