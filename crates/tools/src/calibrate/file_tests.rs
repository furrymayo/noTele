//! File-boundary fixtures: bytes are hash fixtures, not pretend decoded video.
use super::{acc, cli, compare, evidence::EvidenceSet, input, output};
use crate::annotate::{self, format::*};
use notele_core::camera::Projection;
use notele_core::field::Surface;
use notele_core::geometry::SurfacePoint;
use notele_core::venue::{CrownFit, file::*};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

struct TestFiles {
    root: PathBuf,
    venue: PathBuf,
    ann: Annotations,
}
impl Drop for TestFiles {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.root).unwrap();
    }
}
fn fixture() -> TestFiles {
    static ID: AtomicU64 = AtomicU64::new(0);
    let root = std::env::temp_dir().join(format!(
        "notele-cal-integration-{}-{}",
        std::process::id(),
        ID.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::create_dir_all(&root).unwrap();
    let repo = crate::workspace::root().unwrap();
    let mut binding = SportEntry {
        file: repo
            .join("data/sports/basketball.toml")
            .to_string_lossy()
            .into_owned(),
        id: String::new(),
        preset: "ncaa".into(),
        params: BTreeMap::new(),
        field_digest: String::new(),
    };
    let (sport, identity) = input::sport(&binding).unwrap();
    binding.id = identity.id.clone();
    binding.field_digest = identity.field_digest.clone();
    let options = crate::synth::shot::Options {
        floor: crate::synth::court::FloorKind::Hardwood,
        surface: crate::synth::shot::SurfaceChoice::Flat,
        motion: crate::synth::shot::Motion::Static,
        ..crate::synth::shot::Options::default()
    };
    let (spec, field) = crate::synth::prepare(&sport, 7, 1, &options);
    let cam = spec.camera_at(0.0).unwrap();
    let profile = &spec.optics;
    let lens = LensFile {
        id: "optic1".into(),
        extender_factor: 1.0,
        raster: profile.raster,
        principal_point: profile.principal_point,
        principal_point_se_px: [0.01; 2],
        focal_range_px: [profile.focal_range_px.0, profile.focal_range_px.1],
        max_valid_radius: profile.max_valid_radius,
        samples: profile
            .samples
            .iter()
            .map(|s| LensSampleEntry {
                focal_px: s.focal_px,
                k1: s.distortion.k1,
                k2: s.distortion.k2,
                se_k1: 0.001,
                se_k2: 0.001,
                residual_px_rms: 0.01,
                residuals: 20,
            })
            .collect(),
    };
    output::atomic(&root.join("lens.toml"), &lens.to_toml().unwrap()).unwrap();
    std::fs::write(root.join("clip-bytes"), b"hash boundary fixture").unwrap();
    let hash = crate::fileio::sha256(&root.join("clip-bytes")).unwrap();
    let mut frame = FrameAnn::default();
    for m in annotate::field_index(&sport).markings {
        let Some(c) = m.centre_line() else {
            continue;
        };
        let samples: Vec<_> = (1..10)
            .filter_map(|i| {
                let (x, y) = c.point(f64::from(i) / 10.0);
                cam.project(field.point(SurfacePoint::new(x, y)))
                    .filter(|p| super::evidence::in_view(&cam, *p))
                    .map(|p| Placed::at(p.u, p.v))
            })
            .collect();
        if samples.len() >= 2 {
            frame.traces.push(Trace {
                marking: m.id,
                samples,
            });
        }
    }
    assert!(frame.traces.len() >= 3);
    frame.shot = Some(Shot::Locked);
    let ann = Annotations {
        schema_version: 2,
        sport: identity,
        split: Some(Split::HeldOut),
        clip: ClipRef {
            path: "clip-bytes".into(),
            frames: 1,
            width: cam.raster.width,
            height: cam.raster.height,
            rate_num: 60000,
            rate_den: 1001,
            sha256: hash.clone(),
        },
        frames: BTreeMap::from([(0, frame)]),
    };
    annotate::format::write(&root.join("held.json"), &ann).unwrap();
    let source = SourceEntry {
        annotations: "held.json".into(),
        clip_sha256: hash,
        split: "held-out".into(),
        role: PlanRole::Locked,
        lens: "optic1".into(),
        shot: Some("wide".into()),
    };
    let m = &cam.mount;
    let v = VenueFile {
        revision: 4,
        written_by: "test".into(),
        sport: binding,
        reference_sideline: REFERENCE_SIDELINE.into(),
        surface: field.surface.clone(),
        crown_fit: CrownFit {
            height_m: 0.0,
            se_m: 0.001,
            adopted: false,
            surface: field.surface,
        },
        survey_corrections: vec![],
        not_verifiable: vec![],
        lenses: vec![LensReference {
            id: "optic1".into(),
            file: "lens.toml".into(),
            sha256: crate::fileio::sha256(&root.join("lens.toml")).unwrap(),
        }],
        cameras: vec![CameraEntry {
            id: m.camera.0.clone(),
            rotation_centre: m.rotation_centre,
            roll_rad: m.attitude.roll_rad,
            pitch_rad: m.attitude.pitch_rad,
            nodal_offset_m: m.nodal_offset_m,
            se: [0.001; 6],
        }],
        fixed_poses: vec![FixedPoseEntry {
            camera: m.camera.0.clone(),
            shot: "wide".into(),
            lens: "optic1".into(),
            pan_rad: cam.pose.ptz.pan_rad,
            tilt_rad: cam.pose.ptz.tilt_rad,
            focal_px: cam.pose.ptz.focal_px,
            k1: cam.pose.distortion.k1,
            k2: cam.pose.distortion.k2,
            covariance: [[1e-8, 0.0, 0.0], [0.0, 1e-8, 0.0], [0.0, 0.0, 1e-8]],
            markings_matched: 3,
            inliers: 20,
            residual_px_rms: 0.01,
            iterations: 1,
            frames: vec!["tune.json#0".into()],
            held_out_rms_px: None,
            patches: vec![],
        }],
        calibration: CalibrationSummary {
            residual_px_rms: 0.01,
            iterations: 1,
            dropped_outside_extent: 0,
            dropped_outliers: 0,
            skipped_frames: 0,
            reflection_points_used: 0,
            notes: vec![],
            sources: vec![
                SourceEntry {
                    annotations: "absent-tuning.json".into(),
                    split: "tuning".into(),
                    ..source.clone()
                },
                source,
            ],
        },
    };
    let venue = root.join("court.toml");
    output::atomic(&venue, &v.to_toml().unwrap()).unwrap();
    TestFiles { root, venue, ann }
}
fn options(f: &TestFiles, command: &str) -> cli::Options {
    let mut args = vec![
        command.to_owned(),
        "--venue".into(),
        f.venue.to_string_lossy().into_owned(),
        "--annotations".into(),
        f.root.to_string_lossy().into_owned(),
    ];
    if command == "acc-real" {
        args.push("--hand".into());
    }
    cli::parse(&args).unwrap()
}

#[test]
fn evaluation_opens_only_held_out_and_refuses_split_and_byte_mismatches() {
    let mut f = fixture();
    let set = EvidenceSet::open(&f.venue, &f.root).unwrap();
    assert_eq!(set.held_out().unwrap().len(), 1);
    assert!(
        set.annotation(&set.venue.calibration.sources[0], Split::HeldOut)
            .unwrap_err()
            .contains("refusing tuning")
    );
    f.ann.split = Some(Split::Tuning);
    annotate::format::write(&f.root.join("held.json"), &f.ann).unwrap();
    assert!(set.held_out().unwrap_err().contains("refusing"));
    f.ann.split = Some(Split::HeldOut);
    annotate::format::write(&f.root.join("held.json"), &f.ann).unwrap();
    std::fs::write(f.root.join("clip-bytes"), b"changed fixture").unwrap();
    assert!(set.held_out().unwrap_err().contains("clip.sha256"));
}

#[test]
fn locked_evaluation_does_not_refit_and_compare_requires_truth() {
    let f = fixture();
    assert!(acc::run(&options(&f, "acc-real")).unwrap());
    assert!(
        compare::run(&options(&f, "compare"))
            .unwrap_err()
            .contains("absent-tuning")
    );
    let mut v = VenueFile::parse(&input::text(&f.venue).unwrap()).unwrap();
    v.calibration.sources.remove(0);
    output::atomic(&f.venue, &v.to_toml().unwrap()).unwrap();
    assert_eq!(
        compare::run(&options(&f, "compare")).unwrap_err(),
        "compare needs synthetic truth"
    );
    v.fixed_poses[0].pan_rad += 0.01;
    output::atomic(&f.venue, &v.to_toml().unwrap()).unwrap();
    assert!(!acc::run(&options(&f, "acc-real")).unwrap());
}

#[test]
fn lens_hash_missing_held_out_and_revision_rules_fail_closed() {
    let f = fixture();
    assert_eq!(output::revision(&f.venue, None).unwrap(), 5);
    assert_eq!(output::revision(&f.venue, Some(9)).unwrap(), 9);
    assert_eq!(output::revision(&f.root.join("new.toml"), None).unwrap(), 1);
    let mut set = EvidenceSet::open(&f.venue, &f.root).unwrap();
    set.venue
        .calibration
        .sources
        .retain(|s| s.split == "tuning");
    assert!(set.held_out().unwrap_err().contains("no held-out"));
    std::fs::write(f.root.join("lens.toml"), "changed").unwrap();
    assert!(
        EvidenceSet::open(&f.venue, &f.root)
            .err()
            .unwrap()
            .contains("lens.sha256")
    );
}
