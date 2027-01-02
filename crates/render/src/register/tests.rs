//! The registered source on synthetic frames of a camera turning about a
//! fixed centre (GPU-free). The scene is a band-limited texture defined in
//! the reference's 1080p pixels; a frame under a motion is rendered by
//! mapping each of its pixels back into the reference through the same
//! rotation-and-zoom model, so the truth is exact. The light tests run on
//! a 960 x 540 raster; the heavier ones (`#[ignore]`, run by
//! `cargo test -p notele-render -- --ignored register`) at 1080p too.

use super::*;
use crate::stillness::choose_patches;
use notele_core::CameraId;
use notele_core::camera::{
    CameraMount, CameraPose, MountAttitude, Projection, Ptz, RadialDistortion,
};
use notele_core::conformance::SplitMix64;
use notele_core::field::SurfaceModel;
use notele_core::geometry::FieldPoint;
use notele_core::venue::CrownFit;
use notele_core::venue::file::{
    CalibrationSummary, CameraEntry, SportEntry, StillnessPatch, VenueFile,
};
use std::collections::BTreeMap;

pub(crate) const HALF: ImageSize = ImageSize {
    width: 960,
    height: 540,
};

/// The texture: smoothed noise on a grid over the reference's 1080p
/// pixels, with a margin, sampled bilinearly.
pub(crate) struct Scene {
    tex: Vec<f64>,
    tw: usize,
    th: usize,
    margin: f64,
}

impl Scene {
    pub(crate) fn new(seed: u64) -> Scene {
        let margin = 700.0;
        let (tw, th) = (1920 + 2 * 700, 1080 + 2 * 700);
        let mut rng = SplitMix64::new(seed);
        // Box blur of radius `r` (separable running sums, clamped at the
        // edges).
        let blur = |src: &[f64], r: usize| -> Vec<f64> {
            let pass = |src: &[f64], horizontal: bool| -> Vec<f64> {
                let (n, lines) = if horizontal { (tw, th) } else { (th, tw) };
                let mut out = vec![0.0; tw * th];
                let idx = |line: usize, i: usize| {
                    if horizontal {
                        line * tw + i
                    } else {
                        i * tw + line
                    }
                };
                let mut pre = vec![0.0; n + 1];
                for line in 0..lines {
                    for i in 0..n {
                        pre[i + 1] = pre[i] + src[idx(line, i)];
                    }
                    for i in 0..n {
                        let (lo, hi) = (i.saturating_sub(r), (i + r + 1).min(n));
                        out[idx(line, i)] = (pre[hi] - pre[lo]) / (hi - lo) as f64;
                    }
                }
                out
            };
            pass(&pass(src, true), false)
        };
        // Texture at several scales (about 3, 12 and 40 px), as a park has
        // grain, tufts and mowing stripes: every pyramid level sees some.
        let mut tex = vec![0.0; tw * th];
        for (r, w) in [(1usize, 1.0), (5, 2.5), (18, 5.0)] {
            let raw: Vec<f64> = (0..tw * th).map(|_| rng.range(0.0, 1.0)).collect();
            let b = blur(&blur(&raw, r), r);
            let (lo, hi) = b
                .iter()
                .fold((f64::MAX, f64::MIN), |(a, c), v| (a.min(*v), c.max(*v)));
            for (t, v) in tex.iter_mut().zip(&b) {
                *t += w * (v - lo) / (hi - lo);
            }
        }
        let (lo, hi) = tex
            .iter()
            .fold((f64::MAX, f64::MIN), |(a, b), v| (a.min(*v), b.max(*v)));
        let tex = tex
            .iter()
            .map(|v| 200.0 + 600.0 * (v - lo) / (hi - lo))
            .collect();
        Scene {
            tex,
            tw,
            th,
            margin,
        }
    }

    fn at(&self, u: f64, v: f64) -> f64 {
        let x = (u + self.margin - 0.5).clamp(0.0, (self.tw - 2) as f64);
        let y = (v + self.margin - 0.5).clamp(0.0, (self.th - 2) as f64);
        let (i, j) = (x.floor() as usize, y.floor() as usize);
        let (a, b) = (x - i as f64, y - j as f64);
        let t = |i: usize, j: usize| self.tex[j * self.tw + i];
        (1.0 - b) * ((1.0 - a) * t(i, j) + a * t(i + 1, j))
            + b * ((1.0 - a) * t(i, j + 1) + a * t(i + 1, j + 1))
    }

    /// A frame at `raster` of the reference camera `cam` (1080p) under
    /// motion `m`, with Gaussian noise `sigma` codes.
    pub(crate) fn frame(
        &self,
        cam: &CameraModel,
        m: &ReferenceMotion,
        raster: ImageSize,
        sigma: f64,
        rng: &mut SplitMix64,
    ) -> Vec<u16> {
        let k = 1920.0 / f64::from(raster.width);
        let rot = m.rotation();
        let f = cam.pose.ptz.focal_px;
        let ff = f * m.focal_ratio();
        let pp = cam.principal_point;
        let mut out = Vec::with_capacity((raster.width * raster.height) as usize);
        for y in 0..raster.height {
            for x in 0..raster.width {
                // The raster pixel's area in 1080p: average 2 x 2 samples at
                // half raster (the render's area sampling).
                let mut s = 0.0;
                let n = if k > 1.0 { 2 } else { 1 };
                for sy in 0..n {
                    for sx in 0..n {
                        let u = (f64::from(x) + (f64::from(sx) + 0.5) / f64::from(n)) * k;
                        let v = (f64::from(y) + (f64::from(sy) + 0.5) / f64::from(n)) * k;
                        let ray = [(u - pp.u) / ff, (v - pp.v) / ff, 1.0];
                        let r = rot.apply_transpose(ray);
                        s += self.at(pp.u + f * r[0] / r[2], pp.v + f * r[1] / r[2]);
                    }
                }
                let val = s / f64::from(n * n) + sigma * gauss(rng);
                out.push(val.round().clamp(0.0, 1023.0) as u16);
            }
        }
        out
    }
}

fn gauss(rng: &mut SplitMix64) -> f64 {
    let (u1, u2) = (rng.unit().max(1e-300), rng.unit());
    (-2.0 * u1.ln()).sqrt() * (2.0 * std::f64::consts::PI * u2).cos()
}

pub(crate) fn camera(pan: f64, focal: f64) -> CameraModel {
    CameraModel {
        mount: CameraMount {
            camera: CameraId("cf".into()),
            rotation_centre: FieldPoint::new(130.7, 3.0, 7.6),
            attitude: MountAttitude::default(),
            nodal_offset_m: 0.0,
        },
        raster: ImageSize::HD_1080,
        principal_point: ImagePoint::new(960.0, 540.0),
        max_valid_radius: 0.9,
        pose: CameraPose {
            ptz: Ptz {
                pan_rad: pan,
                tilt_rad: 0.057,
                focal_px: focal,
            },
            distortion: RadialDistortion::NONE,
        },
    }
}

fn hex(luma: &[u16]) -> String {
    luma.iter().map(|v| format!("{v:03x}")).collect()
}

/// A schema-3 venue with one reference per camera in `cams`, each with its
/// patches chosen on its own noise-free frame of `scene` (as
/// `calibrate venue` chooses them) and the stated lens certificate.
pub(crate) fn venue(scene: &Scene, refs: &[(CameraModel, bool)]) -> VenueFile {
    let mut rng = SplitMix64::new(1);
    let references = refs
        .iter()
        .enumerate()
        .map(|(i, (cam, certified))| {
            // The reference's image is the base camera's scene seen through
            // the motion from the base camera (refs share one centre).
            let m = ReferenceMotion::between(&refs[0].0, cam).unwrap();
            let img = scene.frame(&refs[0].0, &m, ImageSize::HD_1080, 0.0, &mut rng);
            let picks = choose_patches(&img, 1920, 1080, &|_, _| true, 64, 32);
            notele_core::venue::file::ReferenceEntry {
                id: format!("ref-{i}"),
                camera: "cf".into(),
                recording: "test".into(),
                recording_sha256: "ab".repeat(32),
                frame: 0,
                pan_rad: cam.pose.ptz.pan_rad,
                tilt_rad: cam.pose.ptz.tilt_rad,
                focal_px: cam.pose.ptz.focal_px,
                k1: 0.0,
                k2: 0.0,
                principal_point: [960.0, 540.0],
                focal_ratio_range: [0.85, 1.15],
                covariance: [[0.0; 3]; 3],
                residual_px_rms: 0.1,
                frames: Vec::new(),
                lens_certified: *certified,
                lens_note: if *certified {
                    "certified".into()
                } else {
                    "LENS UNCERTIFIED: test".into()
                },
                patches: picks
                    .iter()
                    .map(|p| StillnessPatch {
                        u: p.u,
                        v: p.v,
                        size_px: p.size,
                        texture: p.texture,
                        luma: hex(&p.luma),
                    })
                    .collect(),
                patch_exclude: Vec::new(),
                floor_e95: None,
                plane_e95: Vec::new(),
                patch_mean: None,
            }
        })
        .collect();
    VenueFile {
        revision: 1,
        written_by: "test".into(),
        sport: SportEntry {
            file: "data/sports/baseball.toml".into(),
            id: "baseball".into(),
            preset: "ncaa".into(),
            params: BTreeMap::new(),
            field_digest: "ab".repeat(32),
        },
        reference_sideline: notele_core::venue::file::SPORT_FRAME.into(),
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
            rotation_centre: refs[0].0.mount.rotation_centre,
            roll_rad: 0.0,
            pitch_rad: 0.0,
            nodal_offset_m: 0.0,
            se: [0.0; 6],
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
        references,
        priors: Vec::new(),
    }
}

pub(crate) fn all_paintable(r: ImageSize) -> Vec<u16> {
    vec![u16::MAX; (r.width * r.height) as usize]
}

pub(crate) fn view(m: &[u16], r: ImageSize) -> MatteView<'_> {
    MatteView {
        data: m,
        width: r.width,
        height: r.height,
    }
}

/// Largest image gap (1080p-equivalent px) between the published camera
/// and the truth over a grid of the raster.
fn gap(published: &CameraModel, truth: &CameraModel, k: f64) -> f64 {
    let mut worst: f64 = 0.0;
    for j in 0..5 {
        for i in 0..5 {
            let q = ImagePoint::new(
                f64::from(published.raster.width) * (0.1 + 0.2 * f64::from(i)),
                f64::from(published.raster.height) * (0.1 + 0.2 * f64::from(j)),
            );
            let Some(ray) = published.pixel_ray(q) else {
                continue;
            };
            let x = ray.at(100.0);
            if let Some(t) = truth.project(x) {
                worst = worst.max(t.distance(q) * k);
            }
        }
    }
    worst
}

pub(crate) fn motion(px: f64, py: f64, roll: f64, ratio: f64) -> ReferenceMotion {
    let f = 28_600.0;
    ReferenceMotion {
        right_rad: -py / f,
        down_rad: px / f,
        axis_rad: roll,
        ln_focal_ratio: ratio.ln(),
    }
}

#[test]
fn a_frame_registers_from_no_seed_and_a_flat_frame_is_refused() {
    let scene = Scene::new(7);
    let base = camera(-1.5894, 28_600.0);
    let v = venue(&scene, &[(base.clone(), true)]);
    let set = Arc::new(ReferenceSet::from_venue(v, HALF, 42).unwrap());
    assert!(set.framings()[0].patches.len() >= 40);
    let mut src = Registrar::new(Arc::clone(&set));
    let matte = all_paintable(HALF);
    let mut rng = SplitMix64::new(3);
    let truth = motion(60.0, -35.0, 2e-4, 1.03);
    let luma = scene.frame(&base, &truth, HALF, 2.0, &mut rng);
    // The first frame has no seed: it searches the reference and finds the
    // camera, but a new track has no recent frame for the contrast rule to
    // compare against, so it does not publish (D-083 round 3); its fit is
    // the next frame's seed.
    let o = src.step(&luma, &view(&matte, HALF));
    assert!(o.reacquire);
    assert_eq!(
        (o.refusal, o.contrast),
        (Some(RegistrationRefusal::ContrastDrop), None),
        "{:?} {:?}",
        o.counts,
        o.fit.as_ref().map(|f| (f.inliers, f.rms_px))
    );
    assert!(o.camera.is_none());
    let fit = o.fit.unwrap();
    assert!(fit.inliers >= reg::MIN_INLIERS && fit.rms_px <= reg::MAX_RESIDUAL_PX);
    assert_eq!(o.reference, Some(0));
    // The next frame tracks from the seed and publishes.
    let t2 = motion(63.0, -33.0, 2e-4, 1.031);
    let luma = scene.frame(&base, &t2, HALF, 2.0, &mut rng);
    let o = src.step(&luma, &view(&matte, HALF));
    assert!(!o.reacquire);
    assert_eq!(o.refusal, None);
    let contrast = o.contrast.unwrap();
    assert!((contrast - 1.0).abs() < 0.05, "{contrast}");
    let cam = o.camera.unwrap();
    let truth_cam = reg::compose(&set.framings()[0].camera, &t2).unwrap();
    let g = gap(&cam, &truth_cam, 2.0);
    assert!(g < 0.1, "published against truth: {g} px");
    // A flat frame has nothing to match: refused, never a pose.
    let flat = vec![512u16; (HALF.width * HALF.height) as usize];
    let o = src.step(&flat, &view(&matte, HALF));
    assert!(o.refusal.is_some() && o.camera.is_none(), "{:?}", o.refusal);
    // A frame keyed all foreground: no usable patch.
    let none = vec![0u16; (HALF.width * HALF.height) as usize];
    let luma = scene.frame(&base, &t2, HALF, 2.0, &mut rng);
    let o = Registrar::new(Arc::clone(&set)).step(&luma, &view(&none, HALF));
    assert!(o.camera.is_none());
}

#[test]
fn an_uncertified_reference_is_refused_by_name_and_never_publishes() {
    let scene = Scene::new(9);
    let base = camera(-1.5894, 28_600.0);
    let v = venue(&scene, &[(base.clone(), false)]);
    let set = Arc::new(ReferenceSet::from_venue(v, HALF, 1).unwrap());
    let mut src = Registrar::new(Arc::clone(&set));
    let matte = all_paintable(HALF);
    let mut rng = SplitMix64::new(4);
    for n in 0..4 {
        let luma = scene.frame(
            &base,
            &motion(10.0 + f64::from(n), 5.0, 0.0, 1.0),
            HALF,
            2.0,
            &mut rng,
        );
        let o = src.step(&luma, &view(&matte, HALF));
        assert_eq!(
            o.refusal,
            Some(RegistrationRefusal::LensUncertified { reference: 0 }),
            "frame {n}"
        );
        assert!(o.camera.is_none());
    }
}

#[test]
fn the_consensus_refuses_an_uncertified_reference_by_name_at_a_motion_that_passes() {
    // Two references of one framing: 0 certified, 1 not. At the frame's
    // true motion the consensus on 0 passes; on 1 it is the located refusal
    // naming 1, never a pass (the forced-motion tool path, D-083 (i)).
    let scene = Scene::new(19);
    let base = camera(-1.5894, 28_600.0);
    let v = venue(&scene, &[(base.clone(), true), (base.clone(), false)]);
    let set = Arc::new(ReferenceSet::from_venue(v, HALF, 7).unwrap());
    let mut src = Registrar::new(Arc::clone(&set));
    let matte = all_paintable(HALF);
    let mut rng = SplitMix64::new(12);
    let truth = motion(20.0, 10.0, 0.0, 1.0);
    let luma = scene.frame(&base, &truth, HALF, 2.0, &mut rng);
    // Without a track the contrast rule cannot pass (fail-closed).
    assert_eq!(
        src.consensus(&luma, &view(&matte, HALF), 0, &truth),
        Some(RegistrationRefusal::ContrastDrop)
    );
    // A track on reference 0 (its first frame starts the history).
    for _ in 0..2 {
        src.step(&luma, &view(&matte, HALF));
    }
    assert_eq!(src.consensus(&luma, &view(&matte, HALF), 0, &truth), None);
    assert_eq!(
        src.consensus(&luma, &view(&matte, HALF), 1, &truth),
        Some(RegistrationRefusal::LensUncertified { reference: 1 })
    );
}

/// The pre-step framing's weight in a transition frame whose shutter
/// straddles a step: `SYN-BSB-GATEOFF` `extender-step`'s frame 36, 14 of
/// its 32 subframes before the step at 0.6 s (D-083 review round 3).
const BLEND_PRE: f64 = 14.0 / 32.0;

/// A transition frame: `BLEND_PRE` of the frame at `pre` and the rest of the
/// frame at `post` (the renderer's shutter average of the two cameras).
/// The other image carries little texture at the patches' scale: on the
/// suite's frame 36 the wrong lock's residual was 0.23 to 0.47 px, like a
/// clean frame's; `post`'s texture at [`POST_CONTRAST`] of its contrast
/// gives the same here (about 0.3 px), where at full contrast its 2x
/// texture would push the residual to 1.3 px and the rule of SPEC §21.4
/// alone would refuse.
fn blend(
    scene: &Scene,
    base: &CameraModel,
    pre: &ReferenceMotion,
    post: &ReferenceMotion,
    rng: &mut SplitMix64,
) -> Vec<u16> {
    let a = scene.frame(base, pre, HALF, 1.5, rng);
    let b = scene.frame(base, post, HALF, 1.5, rng);
    let mean = b.iter().map(|x| f64::from(*x)).sum::<f64>() / b.len() as f64;
    a.iter()
        .zip(&b)
        .map(|(x, y)| {
            let y = mean + POST_CONTRAST * (f64::from(*y) - mean);
            (BLEND_PRE * f64::from(*x) + (1.0 - BLEND_PRE) * y).round() as u16
        })
        .collect()
}

/// The texture contrast of a transition frame's other image (see
/// [`blend`]).
const POST_CONTRAST: f64 = 0.2;

/// A 2x extender step on a held framing: frames 0 to 2 at `m(n)`, frame 3
/// the transition (the framing at `m(3)` blended with the same aim at twice
/// the focal), frame 4 after the step.
fn extender_frames(
    scene: &Scene,
    base: &CameraModel,
    rng: &mut SplitMix64,
) -> (Vec<Vec<u16>>, Vec<ReferenceMotion>) {
    let m = |n: u32| {
        motion(
            40.0 + 1.5 * f64::from(n),
            -20.0 + 0.5 * f64::from(n),
            1e-4,
            1.02,
        )
    };
    let step = |n: u32| ReferenceMotion {
        ln_focal_ratio: m(n).ln_focal_ratio + 2f64.ln(),
        ..m(n)
    };
    let mut frames: Vec<Vec<u16>> = (0..3)
        .map(|n| scene.frame(base, &m(n), HALF, 1.5, rng))
        .collect();
    frames.push(blend(scene, base, &m(3), &step(3), rng));
    frames.push(scene.frame(base, &step(4), HALF, 1.5, rng));
    (frames, vec![m(0), m(1), m(2), step(3), step(4)])
}

#[test]
fn a_transition_frame_is_refused_and_never_a_seed() {
    // The wrong lock of D-083 review round 3: on the transition frame of an
    // extender step the tracker finds the pre-step framing as a ghost at
    // 44 % contrast; every SPEC rule accepts it (the fit is at the seed,
    // its residual small) while the frame's true camera has twice the
    // focal. The contrast rule refuses it, and its fit is never the next
    // frame's seed.
    let scene = Scene::new(21);
    let base = camera(-1.5894, 28_600.0);
    let v = venue(&scene, &[(base.clone(), true)]);
    let set = Arc::new(ReferenceSet::from_venue(v, HALF, 3).unwrap());
    let mut src = Registrar::new(Arc::clone(&set));
    let matte = all_paintable(HALF);
    let mut rng = SplitMix64::new(31);
    let (frames, truth) = extender_frames(&scene, &base, &mut rng);
    let mut last_fit = None;
    for (n, luma) in frames.iter().enumerate().take(3) {
        let o = src.step(luma, &view(&matte, HALF));
        if n > 0 {
            assert_eq!(o.refusal, None, "frame {n} before the step");
        }
        last_fit = o.fit.map(|f| f.motion);
    }
    let o = src.step(&frames[3], &view(&matte, HALF));
    let published = o.camera.as_ref().map(|c| {
        let t = reg::compose(&set.framings()[0].camera, &truth[3]).unwrap();
        gap(c, &t, 2.0)
    });
    assert!(
        o.refusal.is_some() && o.camera.is_none(),
        "the transition frame was published: refusal {:?}, inliers {:?}, rms {:?} px, fitted ln focal ratio {:?} against the seed's {:?} (truth {:.4}), published {:?} px from its true camera",
        o.refusal,
        o.fit.as_ref().map(|f| f.inliers),
        o.fit.as_ref().map(|f| f.rms_px),
        o.fit.as_ref().map(|f| f.motion.ln_focal_ratio),
        o.seed.map(|s| s.1.ln_focal_ratio),
        truth[3].ln_focal_ratio,
        published,
    );
    assert_eq!(o.refusal.map(|r| r.word()), Some("contrast_drop"));
    // The next frame still looks from the last frame before the step.
    let o = src.step(&frames[4], &view(&matte, HALF));
    assert_eq!(
        o.seed.map(|s| s.1),
        last_fit,
        "the transition frame's fit became the seed"
    );
    assert!(o.camera.is_none(), "{:?}", o.refusal);
}

#[test]
fn a_transition_frame_reads_its_blend_weight_and_fails_the_consensus() {
    // The statistic on the transition frame is about the pre-step weight,
    // 0.2 or more under the bound; the consensus at the ghost's motion (the
    // forced-motion tool path) refuses it by the same rule.
    let scene = Scene::new(21);
    let base = camera(-1.5894, 28_600.0);
    let v = venue(&scene, &[(base.clone(), true)]);
    let set = Arc::new(ReferenceSet::from_venue(v, HALF, 3).unwrap());
    let mut src = Registrar::new(Arc::clone(&set));
    let matte = all_paintable(HALF);
    let mut rng = SplitMix64::new(31);
    let (frames, _) = extender_frames(&scene, &base, &mut rng);
    let mut ghost = ReferenceMotion::IDENTITY;
    for luma in frames.iter().take(3) {
        let o = src.step(luma, &view(&matte, HALF));
        ghost = o.fit.map_or(ghost, |f| f.motion);
    }
    let clean = src.consensus(&frames[2], &view(&matte, HALF), 0, &ghost);
    assert_eq!(clean, None, "the last clean frame at its own fit");
    let c = src.consensus(&frames[3], &view(&matte, HALF), 0, &ghost);
    assert_eq!(
        c,
        Some(RegistrationRefusal::ContrastDrop),
        "the consensus at the ghost's motion"
    );
    let o = src.step(&frames[3], &view(&matte, HALF));
    let x = o.contrast.unwrap();
    assert!(
        x < reg::MIN_CONTRAST_RATIO - 0.2 && (x - BLEND_PRE).abs() < 0.1,
        "statistic {x}"
    );
}

#[test]
fn a_transition_frame_met_by_a_reacquire_is_refused() {
    // The camera comes back from a whip on a transition frame, 70 px from
    // where it left (beyond the seed's search): the re-acquire finds the
    // ghost, and a new track cannot pass on its first frame (no history),
    // so the ghost never publishes.
    let scene = Scene::new(21);
    let base = camera(-1.5894, 28_600.0);
    let v = venue(&scene, &[(base.clone(), true)]);
    let set = Arc::new(ReferenceSet::from_venue(v, HALF, 3).unwrap());
    let mut src = Registrar::new(Arc::clone(&set));
    let matte = all_paintable(HALF);
    let mut rng = SplitMix64::new(31);
    let (frames, _) = extender_frames(&scene, &base, &mut rng);
    for luma in frames.iter().take(3) {
        src.step(luma, &view(&matte, HALF));
    }
    // Whipped off every reference for three frames: lost.
    for n in 0..3 {
        let m = motion(1500.0 + 100.0 * f64::from(n), 0.0, 0.0, 1.0);
        let away = scene.frame(&base, &m, HALF, 1.5, &mut rng);
        let o = src.step(&away, &view(&matte, HALF));
        assert!(o.camera.is_none());
    }
    let pre = motion(113.0, -18.5, 1e-4, 1.02);
    let post = ReferenceMotion {
        ln_focal_ratio: pre.ln_focal_ratio + 2f64.ln(),
        ..pre
    };
    let luma = blend(&scene, &base, &pre, &post, &mut rng);
    let o = src.step(&luma, &view(&matte, HALF));
    assert!(
        o.reacquire && o.fit.is_some(),
        "the re-acquire did not find the ghost: {:?}",
        o.refusal
    );
    assert!(
        o.refusal.is_some() && o.camera.is_none(),
        "the re-acquire published the transition frame: refusal {:?}, fitted ln focal ratio {:?} (truth {:.4})",
        o.refusal,
        o.fit.as_ref().map(|f| f.motion.ln_focal_ratio),
        post.ln_focal_ratio
    );
    assert_eq!(o.refusal.map(|r| r.word()), Some("contrast_drop"));
}

/// The hold-mean record `calibrate venue` writes (D-083 round 2) with the
/// stated sigma and a small common-mode covariance.
pub(crate) fn hold_mean(patch_sigma_px: f64) -> PatchMean {
    let mut motion_covariance = [[0.0; 4]; 4];
    for (i, row) in motion_covariance.iter_mut().enumerate() {
        row[i] = if i < 2 {
            (0.1 / 28_600.0f64).powi(2)
        } else {
            1e-10
        };
    }
    PatchMean {
        frames: 41,
        dropped: 0,
        patch_sigma_px,
        motion_covariance,
        note: notele_core::venue::file::PATCH_MEAN_NOTE.into(),
    }
}

/// The ground point on the optical axis of `cam` (the plate region for
/// the test camera).
pub(crate) fn ground_at_centre(cam: &CameraModel) -> [f64; 2] {
    let c = ImagePoint::new(
        f64::from(cam.raster.width) / 2.0,
        f64::from(cam.raster.height) / 2.0,
    );
    let ray = cam.pixel_ray(c).unwrap();
    let t = -ray.origin.z / ray.direction.z;
    let p = ray.at(t);
    [p.x, p.y]
}

#[test]
fn a_reference_with_the_hold_mean_record_gets_a_finite_registered_covariance() {
    // Rayleigh's round-2 mutant B (stage 2 passing no record): the real
    // stage 2 must hand the framing's record to the fit, so an accepted
    // frame on a hold-averaged reference carries the reference term and a
    // finite registered e95.
    let scene = Scene::new(27);
    let base = camera(-1.5894, 28_600.0);
    let mut v = venue(&scene, &[(base.clone(), true)]);
    v.references[0].patch_mean = Some(hold_mean(0.2));
    let set = Arc::new(ReferenceSet::from_venue(v, HALF, 5).unwrap());
    assert!(set.framings()[0].patch_mean.is_some());
    let mut src = Registrar::new(Arc::clone(&set));
    let matte = all_paintable(HALF);
    let mut rng = SplitMix64::new(9);
    let mut last = None;
    for n in 0..2 {
        let m = motion(30.0 + f64::from(n), -12.0, 1e-4, 1.01);
        let luma = scene.frame(&base, &m, HALF, 2.0, &mut rng);
        last = Some(src.step(&luma, &view(&matte, HALF)));
    }
    let o = last.unwrap();
    assert_eq!(o.refusal, None);
    let f = o.fit.unwrap();
    let reference = f
        .covariance_reference
        .expect("an accepted frame on a hold-averaged reference carries the reference term");
    let used = f.covariance_used().unwrap();
    assert!(used.iter().flatten().all(|x| x.is_finite()));
    assert!(reference[0][0] > 0.0 && used[0][0] > f.covariance[0][0]);
    let cam = o.camera.unwrap();
    let at = ground_at_centre(&cam);
    let place = |s: [f64; 2]| FieldPoint::new(s[0], s[1], 0.0);
    let e = reg::registration_e95_m(&cam, &f.motion, &used, &place, at);
    assert!(e.is_finite() && e > 0.0, "registered e95 {e}");
}

#[test]
fn no_api_takes_a_live_frame_into_a_reference() {
    // Review check in code (SPEC §18, D-083): the reference types have no
    // `&mut self` method and no interior mutability, and nothing in this
    // module gets mutable access to the shared set.
    let src = include_str!("../register.rs");
    for ty in ["ReferenceSet", "RefFraming", "RefPatch", "Level"] {
        let Some(start) = src.find(&format!("impl {ty} {{")) else {
            continue;
        };
        let body = &src[start..];
        let end = body.find("\n}\n").unwrap();
        let body = &body[..end];
        assert!(
            !body.contains("&mut self"),
            "impl {ty} has a &mut self method"
        );
        assert!(!body.contains("&[u16]"), "impl {ty} takes luma");
    }
    for banned in [
        "Cell<",
        "RefCell",
        "Mutex",
        "RwLock",
        "Arc::get_mut",
        "Arc::make_mut",
        "&mut ReferenceSet",
        "&mut RefFraming",
        "&mut RefPatch",
        "unsafe",
    ] {
        assert!(!src.contains(banned), "register.rs mentions {banned}");
    }
}

/// Drives the source over `n` frames of a run with holds, a whip away
/// (frames the stored patches cannot match), a return and a re-acquire;
/// returns (accepted, refused, reacquire frames, worst published gap px).
fn drive(
    set: &Arc<ReferenceSet>,
    scene: &Scene,
    base: &CameraModel,
    raster: ImageSize,
) -> (u32, u32, u32, f64) {
    let mut src = Registrar::new(Arc::clone(set));
    let matte = all_paintable(raster);
    let k = 1920.0 / f64::from(raster.width);
    let mut rng = SplitMix64::new(77);
    let (mut acc, mut refused, mut re, mut worst) = (0, 0, 0, 0.0f64);
    for n in 0..40 {
        let t = f64::from(n);
        let m = if (14..20).contains(&n) {
            // Whipped far off the reference (beyond every search range).
            motion(900.0 + 100.0 * t, 0.0, 0.0, 1.0)
        } else {
            motion(
                30.0 + 3.0 * (t * 0.7).sin(),
                -20.0 + 2.0 * (t * 1.3).cos(),
                1e-4,
                1.0 + 0.0005 * t,
            )
        };
        let luma = scene.frame(base, &m, raster, 2.0, &mut rng);
        let o = src.step(&luma, &view(&matte, raster));
        re += u32::from(o.reacquire);
        match (&o.refusal, &o.camera) {
            (None, Some(cam)) => {
                acc += 1;
                let truth = reg::compose(&set.framings()[0].camera, &m).unwrap();
                worst = worst.max(gap(cam, &truth, k));
                assert!(
                    !(14..20).contains(&n),
                    "frame {n} published while off every reference"
                );
            }
            _ => refused += 1,
        }
    }
    (acc, refused, re, worst)
}

#[test]
#[ignore = "heavier: 40 frames at half raster; cargo test -p notele-render -- --ignored register"]
fn register_static_references_over_a_loss_and_a_reacquire() {
    let scene = Scene::new(11);
    let base = camera(-1.5894, 28_600.0);
    let v = venue(&scene, &[(base.clone(), true)]);
    let set = Arc::new(ReferenceSet::from_venue(v, HALF, 7).unwrap());
    let before = set.content_digest();
    let (acc, refused, re, worst) = drive(&set, &scene, &base, HALF);
    eprintln!(
        "half raster: accepted {acc}, refused {refused}, re-acquire frames {re}, worst gap {worst:.3} px"
    );
    assert!(acc >= 30, "{acc}");
    assert!(re >= 1);
    assert!(worst < 0.15, "{worst}");
    // The reference set is byte for byte what the venue gave.
    assert_eq!(set.content_digest(), before);
}

#[test]
#[ignore = "heavier: 1080p frames; cargo test -p notele-render -- --ignored register"]
fn register_at_1080p_matches_the_half_raster() {
    let scene = Scene::new(13);
    let base = camera(-1.5894, 28_600.0);
    let v = venue(&scene, &[(base.clone(), true)]);
    let set = Arc::new(ReferenceSet::from_venue(v, ImageSize::HD_1080, 7).unwrap());
    let before = set.content_digest();
    let mut src = Registrar::new(Arc::clone(&set));
    let matte = all_paintable(ImageSize::HD_1080);
    let mut rng = SplitMix64::new(5);
    let mut worst: f64 = 0.0;
    for n in 0..5 {
        let m = motion(40.0 + f64::from(n), -25.0, 1e-4, 1.02);
        let luma = scene.frame(&base, &m, ImageSize::HD_1080, 2.0, &mut rng);
        let o = src.step(&luma, &view(&matte, ImageSize::HD_1080));
        if n == 0 {
            // The first frame of the track (D-083 round 3).
            assert_eq!(o.refusal, Some(RegistrationRefusal::ContrastDrop));
            assert_eq!(o.contrast, None);
            continue;
        }
        assert_eq!(o.refusal, None, "frame {n}");
        let truth = reg::compose(&set.framings()[0].camera, &m).unwrap();
        worst = worst.max(gap(o.camera.as_ref().unwrap(), &truth, 1.0));
    }
    eprintln!("1080p: worst gap {worst:.3} px");
    assert!(worst < 0.08, "{worst}");
    assert_eq!(set.content_digest(), before);
}

#[test]
#[ignore = "heavier: two references; cargo test -p notele-render -- --ignored register"]
fn register_hands_over_to_the_reference_geometry_picks() {
    // Two framings 400 px apart at one zoom: a frame near the second is
    // registered against the second, by geometry from the seed.
    let scene = Scene::new(15);
    let a = camera(-1.5894, 28_600.0);
    let b = reg::compose(&a, &motion(400.0, 0.0, 0.0, 1.0)).unwrap();
    let v = venue(&scene, &[(a.clone(), true), (b, true)]);
    let set = Arc::new(ReferenceSet::from_venue(v, HALF, 7).unwrap());
    let mut src = Registrar::new(Arc::clone(&set));
    let matte = all_paintable(HALF);
    let mut rng = SplitMix64::new(6);
    let mut refs = Vec::new();
    // Pan from near a (30 px) to near b (370 px) in steps of 6 px.
    for n in 0..60 {
        let px = 30.0 + 6.0 * f64::from(n);
        let luma = scene.frame(&a, &motion(px, 0.0, 0.0, 1.0), HALF, 2.0, &mut rng);
        let o = src.step(&luma, &view(&matte, HALF));
        if o.refusal.is_none() {
            refs.push((px, o.reference.unwrap()));
        }
    }
    assert!(refs.len() >= 50, "{}", refs.len());
    assert!(
        refs.iter()
            .filter(|(px, _)| *px < 150.0)
            .all(|(_, r)| *r == 0)
    );
    assert!(
        refs.iter()
            .filter(|(px, _)| *px > 250.0)
            .all(|(_, r)| *r == 1)
    );
}

#[test]
#[ignore = "heavier: the consensus at forced wrong motions; cargo test -p notele-render -- --ignored register"]
fn register_consensus_refuses_a_forced_wrong_motion() {
    let scene = Scene::new(17);
    let base = camera(-1.5894, 28_600.0);
    let v = venue(&scene, &[(base.clone(), true)]);
    let set = Arc::new(ReferenceSet::from_venue(v, HALF, 7).unwrap());
    let mut src = Registrar::new(Arc::clone(&set));
    let matte = all_paintable(HALF);
    let mut rng = SplitMix64::new(8);
    let truth = motion(20.0, 10.0, 0.0, 1.0);
    let luma = scene.frame(&base, &truth, HALF, 2.0, &mut rng);
    for _ in 0..2 {
        src.step(&luma, &view(&matte, HALF));
    }
    assert_eq!(src.consensus(&luma, &view(&matte, HALF), 0, &truth), None);
    for (dx, dy) in [(1.0, 0.0), (0.0, -1.0), (3.0, 3.0), (20.0, 0.0)] {
        let wrong = motion(20.0 + dx, 10.0 + dy, 0.0, 1.0);
        assert!(
            src.consensus(&luma, &view(&matte, HALF), 0, &wrong)
                .is_some(),
            "a {dx}, {dy} px wrong motion passed the consensus"
        );
    }
}
