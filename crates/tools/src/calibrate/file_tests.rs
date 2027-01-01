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
        planes: Vec::new(),
        venue_markings: Vec::new(),
        references: Vec::new(),
        priors: Vec::new(),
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
            floor_e95: None,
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
fn sweep_plan_load_refuses_second_clip_and_command_returns_failure() {
    let f = fixture();
    let v = VenueFile::parse(&input::text(&f.venue).unwrap()).unwrap();
    let mut tuning = f.ann.clone();
    tuning.split = Some(Split::Tuning);
    annotate::format::write(&f.root.join("sweep-tuning.json"), &tuning).unwrap();
    let mut second = tuning.clone();
    second.clip.sha256 = "cd".repeat(32);
    annotate::format::write(&f.root.join("pan-tuning.json"), &second).unwrap();
    let plan_text = "format = \"notele-calibration-plan\"\nschema_version = 1\ncamera = \"cam1\"\napprox_centre = [0.0, -15.0, 7.0]\n[[optic]]\nid = \"lens1\"\nextender_factor = 1.0\n[[file]]\nannotations = \"sweep-tuning.json\"\nrole = \"sweep\"\noptic = \"lens1\"\n[[file]]\nannotations = \"pan-tuning.json\"\nrole = \"sweep\"\noptic = \"lens1\"\n";
    std::fs::write(f.root.join("calibration.toml"), plan_text).unwrap();
    let plan = input::plan(&f.root).unwrap();
    let error = input::load(&f.root, &plan, &tuning.sport).unwrap_err();
    assert_eq!(
        error,
        "optic lens1: sweep files sweep-tuning.json and pan-tuning.json come from different clips (clip.sha256 differs); one optic's sweep is one locked head, and plan schema 1 has no named sweeps"
    );
    let args = vec![
        "venue".into(),
        "--sport".into(),
        v.sport.file,
        "--preset".into(),
        "ncaa".into(),
        "--annotations".into(),
        f.root.to_string_lossy().into_owned(),
        "--out".into(),
        f.root.join("refused.toml").to_string_lossy().into_owned(),
    ];
    assert!(!super::main(&args).unwrap());
    assert!(!f.root.join("refused.toml").exists());
    // The same plan can load a second split of the original clip; paths and
    // file names do not define clip identity.
    second.clip.sha256 = tuning.clip.sha256;
    second.clip.path = "same-bytes-at-another-path".into();
    second.split = Some(Split::HeldOut);
    annotate::format::write(&f.root.join("pan-tuning.json"), &second).unwrap();
    assert_eq!(input::load(&f.root, &plan, &tuning.sport).unwrap().len(), 2);
}

#[test]
fn proof_driver_runs_both_presets_after_stage_failures() {
    let f = fixture();
    let script = input::text(
        &crate::workspace::root()
            .unwrap()
            .join("scripts/calib-synth-proof.sh"),
    )
    .unwrap();
    let (setup, driver) = script.split_once("[[ -x \"$BIN\" ]]").unwrap();
    // Exercise the real driver with explicit stage test doubles, not the
    // render/annotation/solve proof. Fail one stage of the first preset.
    let harness = format!(
        "{setup}\nrender_case() {{ printf 'render %s\\n' \"$1\"; [[ $FAIL_AT != render || $1 != bb-ncaa ]]; }}\nannotate_case() {{ printf 'annotate %s\\n' \"$1\"; [[ $FAIL_AT != annotate || $1 != bb-ncaa ]]; }}\ncalibrate_case() {{ printf 'calibrate %s\\n' \"$1\"; [[ $FAIL_AT != calibrate || $1 != bb-ncaa ]]; }}\n[[ -x \"$BIN\" ]]{driver}"
    );
    let path = f.root.join("driver-test.sh");
    std::fs::write(&path, harness).unwrap();
    for (stage, fail_at) in [
        ("all", "render"),
        ("all", "annotate"),
        ("all", "calibrate"),
        ("calibrate", "calibrate"),
    ] {
        let result = std::process::Command::new("bash")
            .arg(&path)
            .arg(&f.root)
            .arg(stage)
            .env("NOTELE_TOOLS", "/usr/bin/true")
            .env("FAIL_AT", fail_at)
            .output()
            .unwrap();
        let stdout = String::from_utf8(result.stdout).unwrap();
        assert_eq!(result.status.code(), Some(1), "{stdout}");
        assert!(
            stdout.contains("calibrate bb-nfhs"),
            "{stage}/{fail_at}: {stdout}"
        );
        assert!(
            stdout.contains(&format!("done ({stage}), failure flag 1")),
            "{stdout}"
        );
        if fail_at == "render" {
            assert!(!stdout.contains("annotate bb-ncaa"), "{stdout}");
        }
        if fail_at != "calibrate" {
            assert!(!stdout.contains("calibrate bb-ncaa"), "{stdout}");
        }
    }
}

#[test]
fn proof_recipe_covers_wide_stop_splits_and_four_refusals() {
    let f = fixture();
    let script = input::text(
        &crate::workspace::root()
            .unwrap()
            .join("scripts/calib-synth-proof.sh"),
    )
    .unwrap();
    let (setup, _) = script.split_once("[[ -x \"$BIN\" ]]").unwrap();
    // Record render/simulate calls and refusal contracts without invoking a
    // renderer, annotator or solver. The plan and relocation remain real.
    let harness = format!(
        "{setup}\n{}",
        r#"
render_one() { printf 'render %s\n' "$*"; }
simulate() { printf 'simulate %s\n' "$*"; }
holds() { printf '3,15,27\n'; }
calibration_step() { return 0; }
expect_refusal() { printf 'refusal %s: %s\n' "$1" "$2"; }
for c in "${CASES[@]}"; do
  read -r p s lane ft <<< "$c"
  render_case "$p" "$s" "$lane" "$ft"
  annotate_case "$p" "$s"
  calibrate_case "$p" "$s"
done
"#
    );
    let path = f.root.join("recipe-test.sh");
    std::fs::write(&path, harness).unwrap();
    for case in ["bb-ncaa-s7", "bb-nfhs-s11"] {
        let d = f.root.join(case);
        std::fs::create_dir_all(d.join("wide")).unwrap();
        std::fs::write(
            d.join("wide/clip.json"),
            r#"{"mount":{"rotation_centre":{"x_m":0.1,"y_m":-15.1,"z_m":7.1}}}"#,
        )
        .unwrap();
        std::fs::create_dir_all(d.join("ann")).unwrap();
        std::fs::write(
            d.join("ann/pan-tuning.json"),
            r#"{"clip":{"path":"pan"},"frames":[]}"#,
        )
        .unwrap();
    }
    let result = std::process::Command::new("bash")
        .arg(&path)
        .arg(&f.root)
        .output()
        .unwrap();
    let stdout = String::from_utf8(result.stdout).unwrap();
    let stderr = String::from_utf8(result.stderr).unwrap();
    assert!(result.status.success(), "{stdout}\n{stderr}");
    for (case, preset, seed) in [("bb-ncaa-s7", "bb-ncaa", 7), ("bb-nfhs-s11", "bb-nfhs", 11)] {
        let d = f.root.join(case);
        assert!(stdout.contains(&format!("render {}/stop --preset {preset} --seed {seed} --motion static --focal 1800 --aim 0,0 --frames 30 --occluders 4", d.display())), "{stdout}");
        for (split, frames, seed) in [("tuning", "0,10,20", 1), ("held-out", "5,15,25", 2)] {
            assert!(
                stdout.contains(&format!(
                    "simulate {}/stop stop {split} locked {frames} {seed}",
                    d.display()
                )),
                "{stdout}"
            );
        }
        let plan = input::plan(&d.join("ann")).unwrap();
        for split in ["tuning", "held-out"] {
            assert!(
                plan.files
                    .iter()
                    .any(|file| file.annotations == format!("stop-{split}.json")
                        && file.role == PlanRole::Locked
                        && file.shot.as_deref() == Some("stop")
                        && file.optic == "lens1")
            );
        }
        let refused = input::plan(&d.join("refusal-two-sweep-clips")).unwrap();
        assert!(
            refused
                .files
                .iter()
                .any(|file| file.annotations == "pan-tuning.json"
                    && file.role == PlanRole::Sweep
                    && file.optic == "lens1")
        );
        assert!(
            stdout.contains(&format!(
                "refusal {preset} two-sweep-clips: come from different clips"
            )),
            "{stdout}"
        );
    }
    assert_eq!(
        stdout
            .lines()
            .filter(|line| line.starts_with("refusal "))
            .count(),
        8
    );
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

fn hand_fixture(role: PlanRole) -> TestFiles {
    let mut f = fixture();
    let mut v = VenueFile::parse(&input::text(&f.venue).unwrap()).unwrap();
    v.calibration.sources[1].role = role;
    v.calibration.sources[1].shot = None;
    output::atomic(&f.venue, &v.to_toml().unwrap()).unwrap();
    f.ann.clip.frames = 2;
    let mut sparse = FrameAnn::default();
    let mut trace = f.ann.frames[&0].traces[0].clone();
    trace.samples.truncate(1);
    sparse.traces.push(trace);
    f.ann.frames.insert(1, sparse);
    annotate::format::write(&f.root.join("held.json"), &f.ann).unwrap();
    f
}

#[test]
fn hand_evaluation_reports_sparse_frames_and_keeps_good_frames() {
    for role in [PlanRole::Sweep, PlanRole::Moving] {
        let f = hand_fixture(role);
        let mut lines = Vec::new();
        assert!(acc::evaluate(&options(&f, "acc-real"), |s| lines.push(s)).unwrap());
        let report = lines.join("\n");
        assert!(
            report.contains("held-out held.json#1: not evaluable: too few observations:"),
            "{report}"
        );
        assert!(report.contains("evaluated 1 not-evaluable 1"), "{report}");
        assert!(
            report.contains("total evaluated 1 not-evaluable 1"),
            "{report}"
        );
        println!("{report}");
    }
}

#[test]
fn hand_evaluation_fails_a_group_with_only_sparse_frames() {
    let mut f = hand_fixture(PlanRole::Moving);
    f.ann.frames.remove(&0);
    annotate::format::write(&f.root.join("held.json"), &f.ann).unwrap();
    let mut lines = Vec::new();
    assert!(!acc::evaluate(&options(&f, "acc-real"), |s| lines.push(s)).unwrap());
    let report = lines.join("\n");
    assert!(report.contains("evaluated 0 not-evaluable 1"), "{report}");
    assert!(
        report.contains("FAIL: no evaluable held-out frame"),
        "{report}"
    );
    println!("{report}");
}

#[test]
fn hand_evaluation_cannot_hide_an_empty_group_behind_a_good_group() {
    let f = hand_fixture(PlanRole::Moving);
    let mut sparse = f.ann.clone();
    sparse.frames.remove(&0);
    annotate::format::write(&f.root.join("sparse.json"), &sparse).unwrap();
    let mut v = VenueFile::parse(&input::text(&f.venue).unwrap()).unwrap();
    let mut source = v.calibration.sources[1].clone();
    source.annotations = "sparse.json".into();
    source.role = PlanRole::Sweep;
    v.calibration.sources.push(source);
    output::atomic(&f.venue, &v.to_toml().unwrap()).unwrap();
    let mut lines = Vec::new();
    assert!(!acc::evaluate(&options(&f, "acc-real"), |s| lines.push(s)).unwrap());
    let report = lines.join("\n");
    assert!(
        report.contains("zoom Moving optic1: evaluated 1 not-evaluable 1"),
        "{report}"
    );
    assert!(
        report.contains("zoom Sweep optic1: evaluated 0 not-evaluable 1"),
        "{report}"
    );
    assert!(
        report.contains("FAIL: no evaluable held-out frame"),
        "{report}"
    );
    assert!(
        report.contains("total evaluated 1 not-evaluable 2"),
        "{report}"
    );
}

#[test]
fn locked_evaluation_counts_sparse_annotations_as_evaluated_without_refitting() {
    let mut f = fixture();
    f.ann.frames.get_mut(&0).unwrap().traces.truncate(1);
    f.ann.frames.get_mut(&0).unwrap().traces[0]
        .samples
        .truncate(1);
    annotate::format::write(&f.root.join("held.json"), &f.ann).unwrap();
    let mut lines = Vec::new();
    assert!(acc::evaluate(&options(&f, "acc-real"), |s| lines.push(s)).unwrap());
    let report = lines.join("\n");
    assert!(
        report.contains("zoom fixed wide: evaluated 1 not-evaluable 0"),
        "{report}"
    );
    assert!(!report.contains("not evaluable:"), "{report}");
    // Review r1 F1: where the evidence sits and whether the framing sees
    // the default logo boxes are reported with the per-marking inches.
    assert!(
        report.contains("floor region of the held-out evidence"),
        "{report}"
    );
    assert!(report.contains("floor-equivalent RMS"), "{report}");
}

#[test]
fn hand_evaluation_aborts_on_non_coverage_solver_errors() {
    let f = hand_fixture(PlanRole::Moving);
    let mut v = VenueFile::parse(&input::text(&f.venue).unwrap()).unwrap();
    // A valid mount pointing away from the annotated court cannot fit these rows.
    v.cameras[0].rotation_centre.z = -100.0;
    output::atomic(&f.venue, &v.to_toml().unwrap()).unwrap();
    let error = acc::run(&options(&f, "acc-real")).unwrap_err();
    assert!(
        error.contains("held.json#0: hand calibration refused:"),
        "{error}"
    );
    assert!(!error.contains("too few observations"), "{error}");
    println!("{error}");
}

fn outside_range_fixture(role: PlanRole, offset_px: f64) -> TestFiles {
    let mut f = hand_fixture(role);
    let set = EvidenceSet::open(&f.venue, &f.root).unwrap();
    let mut cam = set.fixed_camera(&set.venue.calibration.sources[0]).unwrap();
    let focal = cam.pose.ptz.focal_px;
    let mut lens = set.lenses["optic1"].clone();
    // A measured range ending a quarter pixel short of the held-out solve.
    lens.focal_range_px = [focal - 0.25, focal + 0.25];
    let sample = lens.samples[0].clone();
    lens.samples = lens
        .focal_range_px
        .iter()
        .map(|&focal_px| LensSampleEntry {
            focal_px,
            k1: cam.pose.distortion.k1,
            k2: cam.pose.distortion.k2,
            ..sample.clone()
        })
        .collect();
    output::atomic(&f.root.join("lens.toml"), &lens.to_toml().unwrap()).unwrap();
    let mut v = set.venue.clone();
    v.lenses[0].sha256 = crate::fileio::sha256(&f.root.join("lens.toml")).unwrap();
    output::atomic(&f.venue, &v.to_toml().unwrap()).unwrap();
    cam.pose.ptz.focal_px += offset_px;
    let mut frame = FrameAnn::default();
    for m in &set.idx.markings {
        let Some(c) = m.centre_line() else {
            continue;
        };
        let samples: Vec<_> = (1..10)
            .filter_map(|i| {
                let (x, y) = c.point(f64::from(i) / 10.0);
                cam.project(set.venue.surface.point(SurfacePoint::new(x, y)))
                    .filter(|p| super::evidence::in_view(&cam, *p))
                    .map(|p| Placed::at(p.u, p.v))
            })
            .collect();
        if samples.len() >= 2 {
            frame.traces.push(Trace {
                marking: m.id.clone(),
                samples,
            });
        }
    }
    assert!(frame.traces.len() >= 3);
    f.ann.frames.insert(2, frame);
    f.ann.clip.frames = 3;
    annotate::format::write(&f.root.join("held.json"), &f.ann).unwrap();
    f
}

#[test]
fn hand_evaluation_reports_outside_profile_range_and_keeps_good_frames() {
    for (role, offset) in [(PlanRole::Sweep, 0.5), (PlanRole::Moving, -0.5)] {
        let expected_group = format!(
            "zoom {role:?} optic1: evaluated 1 not-evaluable 1 (too few observations 0; outside profile range 1;"
        );
        let mut f = outside_range_fixture(role, offset);
        f.ann.frames.remove(&1);
        annotate::format::write(&f.root.join("held.json"), &f.ann).unwrap();
        let lens = LensFile::parse(&input::text(&f.root.join("lens.toml")).unwrap()).unwrap();
        let [lo, hi] = lens.focal_range_px;
        let mut lines = Vec::new();
        assert!(acc::evaluate(&options(&f, "acc-real"), |s| lines.push(s)).unwrap());
        let report = lines.join("\n");
        let refusal = lines
            .iter()
            .find_map(|s| s.strip_prefix("held-out held.json#2: not evaluable: focal "))
            .unwrap();
        let (focal, range) = refusal
            .split_once(" px outside the written profile range ")
            .unwrap();
        let focal: f64 = focal.parse().unwrap();
        assert_eq!(range, format!("[{lo}, {hi}] px"));
        assert!((focal - ((lo + hi) / 2.0 + offset)).abs() < 1e-6);
        assert!(focal < lo || focal > hi);
        assert!(report.contains(&expected_group), "{report}");
        assert!(report.contains("total evaluated 1 not-evaluable 1 (too few observations 0; outside profile range 1)"), "{report}");
        println!("{report}");
    }
}

#[test]
fn hand_evaluation_reports_sparse_and_outside_range_separately() {
    let f = outside_range_fixture(PlanRole::Moving, 0.5);
    let mut lines = Vec::new();
    assert!(acc::evaluate(&options(&f, "acc-real"), |s| lines.push(s)).unwrap());
    let report = lines.join("\n");
    assert!(
        report.contains(
            "total evaluated 1 not-evaluable 2 (too few observations 1; outside profile range 1)"
        ),
        "{report}"
    );
    println!("{report}");
}

#[test]
fn hand_evaluation_fails_a_group_with_only_outside_range_frames() {
    let mut f = outside_range_fixture(PlanRole::Sweep, 0.5);
    f.ann.frames.remove(&0);
    f.ann.frames.remove(&1);
    annotate::format::write(&f.root.join("held.json"), &f.ann).unwrap();
    let mut lines = Vec::new();
    assert!(!acc::evaluate(&options(&f, "acc-real"), |s| lines.push(s)).unwrap());
    let report = lines.join("\n");
    assert!(
        report.contains(
            "total evaluated 0 not-evaluable 1 (too few observations 0; outside profile range 1)"
        ),
        "{report}"
    );
    assert!(
        report.contains("FAIL: no evaluable held-out frame"),
        "{report}"
    );
    println!("{report}");
}

#[test]
fn incomplete_synthetic_directory_is_not_labelled_court() {
    let f = fixture();
    let set = EvidenceSet::open(&f.venue, &f.root).unwrap();
    std::fs::create_dir_all(f.root.join("incomplete-synth")).unwrap();
    std::fs::write(f.root.join("incomplete-synth/clip.json"), "{}").unwrap();
    let mut ann = f.ann.clone();
    ann.clip.path = "incomplete-synth".into();
    assert!(set.truth(&ann).is_err());
}

#[test]
fn venue_writer_decodes_a_bound_movie_and_persists_reference_evidence() {
    use notele_core::venue::{Calibration, LensFit, MountFit, StepFit};
    let f = fixture();
    let v = VenueFile::parse(&input::text(&f.venue).unwrap()).unwrap();
    let mut lens = LensFile::parse(&input::text(&f.root.join("lens.toml")).unwrap()).unwrap();
    lens.raster = notele_core::geometry::ImageSize {
        width: 192,
        height: 108,
    };
    lens.principal_point.u /= 10.0;
    lens.principal_point.v /= 10.0;
    lens.focal_range_px.iter_mut().for_each(|x| *x /= 10.0);
    for sample in &mut lens.samples {
        sample.focal_px /= 10.0;
    }
    let mut fixed = v.fixed_poses[0].fit();
    fixed.ptz.focal_px /= 10.0;
    fixed.frames = vec!["tune.json#0".into()];
    let fit = Calibration {
        mount: MountFit {
            mount: v.camera_mount(&v.cameras[0].id).unwrap(),
            se: [0.001; 6],
        },
        lenses: vec![LensFit {
            lens: lens.id.clone(),
            profile: lens.profile().unwrap(),
            principal_point_se_px: [0.01; 2],
            steps: lens
                .samples
                .iter()
                .enumerate()
                .map(|(i, s)| StepFit {
                    frame: format!("sweep.json#{i}"),
                    focal_px: s.focal_px,
                    distortion: notele_core::camera::RadialDistortion { k1: s.k1, k2: s.k2 },
                    se_k: [s.se_k1, s.se_k2],
                    residual_px_rms: s.residual_px_rms,
                    residuals: s.residuals as usize,
                })
                .collect(),
        }],
        crown: v.crown_fit.clone(),
        fixed_poses: vec![fixed],
        frames: vec![],
        skipped: vec![],
        dropped: vec![],
        residual_px_rms: 0.01,
        error_model: notele_core::venue::ErrorModel {
            within_px: 0.01,
            between_px: 0.0,
            between_estimated_px: 0.0,
            clusters: 3,
        },
        iterations: 1,
        notes: vec![],
    };
    // A genuine, constant-luma movie. This is a writer/decoder fixture, not
    // calibration accuracy evidence: its known result is zero useful texture
    // and zero measured paint contrast, which must fail closed in the file.
    let clip_dir = f.root.join("flat-raster");
    std::fs::create_dir_all(&clip_dir).unwrap();
    std::fs::write(clip_dir.join("clip.json"), "{}").unwrap();
    let img = crate::synth::colour::Planar {
        width: 192,
        height: 108,
        y: vec![512; 192 * 108],
        cb: vec![512; 96 * 108],
        cr: vec![512; 96 * 108],
    };
    let mut bytes = Vec::new();
    crate::synth::colour::pack_v210(&img, &mut bytes);
    let mut mov =
        crate::synth::mov::MovWriter::create(&clip_dir.join("clip.mov"), 192, 108).unwrap();
    mov.write_frame(&bytes).unwrap();
    mov.finish().unwrap();
    let mut ann = f.ann.clone();
    ann.split = Some(Split::Tuning);
    ann.clip.path = "flat-raster".into();
    ann.clip.width = 192;
    ann.clip.height = 108;
    ann.clip.sha256 = crate::fileio::sha256(&clip_dir.join("clip.mov")).unwrap();
    let file = PlanFile {
        annotations: "tune.json".into(),
        role: PlanRole::Locked,
        optic: lens.id.clone(),
        shot: Some("wide".into()),
    };
    let plan = CalibrationPlan {
        camera: v.cameras[0].id.clone(),
        approx_centre: v.cameras[0].rotation_centre,
        optics: vec![PlanOptic {
            id: lens.id.clone(),
            extender_factor: 1.0,
            fixed_focal: false,
        }],
        files: vec![file.clone()],
    };
    let (sport, _) = input::sport(&v.sport).unwrap();
    let args = [
        "venue".into(),
        "--sport".into(),
        v.sport.file.clone(),
        "--preset".into(),
        "ncaa".into(),
        "--annotations".into(),
        f.root.to_string_lossy().into_owned(),
        "--out".into(),
        f.venue.to_string_lossy().into_owned(),
    ];
    let options = cli::parse(&args).unwrap();
    let loaded = vec![(file, ann.clone())];
    output::save(&options, &plan, &loaded, &sport, v.sport.clone(), &fit, 0).unwrap();
    let saved = EvidenceSet::open(&f.venue, &f.root).unwrap();
    assert_eq!(saved.venue.revision, 5);
    assert!(saved.venue.fixed_poses[0].patches.is_empty());
    assert!(
        saved
            .venue
            .calibration
            .notes
            .iter()
            .any(|n| n.contains("fewer than 8"))
    );
    assert!(!saved.venue.not_verifiable.is_empty());
    assert!(
        saved
            .venue
            .not_verifiable
            .iter()
            .all(|m| m.contrast_codes == 0.0 && m.required_codes == 40.0)
    );
    ann.frames
        .get_mut(&0)
        .unwrap()
        .occluders
        .push(OccluderMask {
            label: "entire raster".into(),
            vertices: vec![(0.0, 0.0), (192.0, 0.0), (192.0, 108.0), (0.0, 108.0)],
        });
    let obscured = vec![(plan.files[0].clone(), ann.clone())];
    output::save(&options, &plan, &obscured, &sport, v.sport.clone(), &fit, 0).unwrap();
    let obscured = EvidenceSet::open(&f.venue, &f.root).unwrap();
    assert!(!obscured.venue.not_verifiable.is_empty());
    assert!(
        obscured
            .venue
            .calibration
            .notes
            .iter()
            .any(|n| n.contains("no valid contrast samples"))
    );
    ann.clip.sha256 = "00".repeat(32);
    assert!(
        input::bound_clip(&f.root, &ann)
            .unwrap_err()
            .contains("clip.sha256")
    );
}

#[test]
fn lens_hash_missing_held_out_and_revision_rules_fail_closed() {
    let f = fixture();
    let plan_error = input::plan(&f.root).unwrap_err();
    assert!(plan_error.contains("calibration.toml"));
    assert!(plan_error.contains("SPEC §9.2 / D-047"));
    assert!(plan_error.contains("notele-calibration-plan"));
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

#[test]
fn confcal_judges_the_floor_map_only_when_asked() {
    let f = fixture();
    let mut v = VenueFile::parse(&input::text(&f.venue).unwrap()).unwrap();
    // A pose a little off (about a pixel), so the held-out floor errors are
    // a few millimetres, with a map that claims far less.
    v.fixed_poses[0].pan_rad += 0.0004;
    let map = |e95: f64| notele_core::gate::fixed::FloorE95Map {
        x0_m: -20.0,
        y0_m: -10.0,
        step_m: 1.0,
        nx: 41,
        ny: 21,
        e95_m: vec![e95; 41 * 21],
    };
    v.fixed_poses[0].floor_e95 = Some(map(1e-5));
    output::atomic(&f.venue, &v.to_toml().unwrap()).unwrap();
    let mut judged = options(&f, "acc-real");
    judged.judge_map = true;
    let mut lines = Vec::new();
    assert!(acc::evaluate(&options(&f, "acc-real"), |s| lines.push(s)).unwrap());
    assert!(!acc::evaluate(&judged, |s| lines.push(s)).unwrap());
    assert!(
        lines
            .iter()
            .any(|l| l.contains("T-CONFCAL held-out") && l.contains("FAIL"))
    );
    v.fixed_poses[0].floor_e95 = Some(map(1.0));
    output::atomic(&f.venue, &v.to_toml().unwrap()).unwrap();
    lines.clear();
    assert!(acc::evaluate(&judged, |s| lines.push(s)).unwrap());
    assert!(
        lines
            .iter()
            .any(|l| l.contains("T-CONFCAL held-out") && l.contains("PASS"))
    );
}

/// Review R2-S2 (MB-01 round 3): the offline evaluation loader
/// (`EvidenceSet::open`, used by `eval confcal`, `eval acc` and the
/// comparison) checks the venue's binding against the nominal sport, then
/// evaluates against the venue's final planes, like render startup. A venue
/// override shrinking the toy's `end_wall` to 1 m (the review's fixture)
/// is refused at `plane[0]`, naming the sport's items it leaves; a 2.45 m
/// override that keeps them loads, keeps the nominal annotation identity,
/// and a graphics-file item that fits only the nominal 2.5 m wall is
/// refused when `eval confcal --pose fixed --graphics` loads it.
#[test]
fn the_evaluation_loader_checks_items_against_the_venue_s_final_planes() {
    struct Scratch(PathBuf);
    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let dir = Scratch(
        std::env::temp_dir().join(format!("notele-cal-venue-planes-{}", std::process::id())),
    );
    std::fs::create_dir_all(&dir.0).unwrap();
    let repo = crate::workspace::root().unwrap();
    // The toy sport with a preset, as a venue binding names one.
    let sport_path = dir.0.join("toy.toml");
    let text = std::fs::read_to_string(repo.join("data/sports/toy.toml")).unwrap();
    std::fs::write(&sport_path, text + "\n[preset.ncaa]\n").unwrap();
    let mut binding = SportEntry {
        file: sport_path.to_string_lossy().into_owned(),
        id: String::new(),
        preset: "ncaa".into(),
        params: BTreeMap::new(),
        field_digest: String::new(),
    };
    let (nominal, identity) = input::sport(&binding).unwrap();
    binding.id = identity.id.clone();
    binding.field_digest = identity.field_digest.clone();
    let base = repo.join("crates/core/src/venue/tests/venue-schema1-flat-empty.toml");
    let mut v = VenueFile::parse(&std::fs::read_to_string(base).unwrap()).unwrap();
    v.sport = binding;
    v.cameras = vec![CameraEntry {
        id: "synthetic".into(),
        rotation_centre: notele_core::geometry::FieldPoint::new(0.0, -20.0, 10.0),
        roll_rad: 0.0,
        pitch_rad: 0.0,
        nodal_offset_m: 0.0,
        se: [0.0; 6],
    }];
    let wall_id = notele_core::field::PlaneId::new("end_wall").unwrap();
    let wall = |v_max_m: f64| {
        let mut plane = nominal.plane(&wall_id).unwrap().clone();
        plane.v_max_m = v_max_m;
        VenuePlane {
            plane,
            provenance: Provenance::Entered,
            evidence: "synthetic test fixture".into(),
            covariance: [[0.0; 6]; 6],
            nets: vec![],
        }
    };
    let venue = dir.0.join("venue.toml");

    v.planes = vec![wall(1.0)];
    output::atomic(&venue, &v.to_toml().unwrap()).unwrap();
    let e = EvidenceSet::open(&venue, &dir.0).err().unwrap_or_default();
    assert!(
        e.contains("plane[0]") && e.contains("'wall_cap'") && e.contains("'wall_frame'"),
        "a 1 m wall override was not refused naming plane[0] and its items: {e:?}"
    );

    v.planes = vec![wall(2.45)];
    output::atomic(&venue, &v.to_toml().unwrap()).unwrap();
    let set = EvidenceSet::open(&venue, &dir.0).unwrap();
    assert_eq!(set.sport.plane(&wall_id).map(|p| p.v_max_m), Some(2.45));
    assert_eq!(set.identity, identity);
    let graphics = dir.0.join("graphics.toml");
    std::fs::write(
        &graphics,
        r#"format = "notele-graphics"
schema_version = 2
sport = "toy-lanes"

[[graphic]]
id = 901
name = "top_band"
plane = "over_all"
visible = true
take_fade_frames = 0
surface = "end_wall"
shape = "area"
vertices = [
  { x = "9 m", y = "2 m" },
  { x = "10 m", y = "2 m" },
  { x = "10 m", y = "2.48 m" },
  { x = "9 m", y = "2.48 m" },
]
colour = [1, 1, 1]
opacity = 1
texture_through = 0
edge_px = 1
"#,
    )
    .unwrap();
    let e = super::confcal::fixed_maps(&venue, &dir.0, Some(&graphics))
        .err()
        .unwrap_or_default();
    assert!(
        e.contains("graphics file did not load") && e.contains("top_band"),
        "a graphics item off the final wall was not refused at load: {e:?}"
    );
}
