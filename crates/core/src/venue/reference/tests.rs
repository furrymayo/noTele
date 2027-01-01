//! The reference solve on generated observations (card MB-04): a long-lens
//! camera far from a small marked ground patch, a raised level face with a
//! marking, a vertical wall behind the patch (a dependent plane) and a face
//! hinged on the level face's back edge. Generic names and invented
//! coordinates; no render. Shared with the confidence tests.
use super::*;
use crate::confidence::{self, HeightRule};

/// splitmix64 with a Box-Muller normal.
pub(crate) struct Rng(pub u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    fn unit(&mut self) -> f64 {
        (self.next() >> 11) as f64 / (1u64 << 53) as f64
    }

    pub(crate) fn normal(&mut self) -> f64 {
        let u1 = self.unit().max(f64::MIN_POSITIVE);
        let u2 = self.unit();
        (-2.0 * u1.ln()).sqrt() * (std::f64::consts::TAU * u2).cos()
    }
}

/// Options of a generated venue.
#[derive(Clone, Copy, Debug)]
pub(crate) struct SceneOptions {
    pub bias_px: f64,
    pub noise_px: f64,
    pub seed: u64,
    pub wall: bool,
    pub wall_prior: Option<f64>,
    pub slope_prior: Option<f64>,
    pub segment: bool,
    pub segment_sigma: f64,
    pub box_sigma: [f64; 2],
    pub repeats: usize,
}

impl SceneOptions {
    pub(crate) const DEFAULT: SceneOptions = SceneOptions {
        bias_px: 0.5,
        noise_px: 0.16,
        seed: 7,
        wall: true,
        wall_prior: None,
        slope_prior: None,
        segment: false,
        segment_sigma: 0.01,
        box_sigma: [0.0762, 0.0254],
        repeats: 3,
    };
}

/// The generated venue's truth.
pub(crate) struct Truth {
    pub cameras: Vec<CameraModel>,
    pub wall_d: f64,
    pub slope_tilt: f64,
}

pub(crate) const CENTRE: [f64; 3] = [130.718, 3.048, 7.62];
pub(crate) const HINGE_X: f64 = 19.1516;
pub(crate) const LEVEL_Z: f64 = 0.254;

fn pid(s: &str) -> PlaneId {
    PlaneId::new(s).unwrap()
}

pub(crate) fn level_face() -> SurfacePlane {
    SurfacePlane {
        id: pid("level"),
        base_a: SurfacePoint::new(18.288, 0.762),
        base_b: SurfacePoint::new(18.288, -0.762),
        base_z_m: LEVEL_Z,
        tilt_rad: 0.0,
        v_min_m: 0.0,
        v_max_m: 0.8636,
    }
}

pub(crate) fn zone_plane() -> SurfacePlane {
    SurfacePlane {
        id: pid("front"),
        base_a: SurfacePoint::new(0.4318, -0.8255),
        base_b: SurfacePoint::new(0.4318, 0.8255),
        base_z_m: 0.0,
        tilt_rad: FRAC_PI_2,
        v_min_m: 0.0,
        v_max_m: 1.8288,
    }
}

fn true_camera(aim: [f64; 3], width_m: f64, pp: [f64; 2], k1: f64, nodal: f64) -> CameraModel {
    let d = [aim[0] - CENTRE[0], aim[1] - CENTRE[1], aim[2] - CENTRE[2]];
    let n = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt();
    let distortion = RadialDistortion { k1, k2: 0.0 };
    CameraModel {
        mount: CameraMount {
            camera: CameraId("gen".into()),
            rotation_centre: FieldPoint::new(CENTRE[0], CENTRE[1], CENTRE[2]),
            attitude: MountAttitude::default(),
            nodal_offset_m: nodal,
        },
        raster: ImageSize::HD_1080,
        principal_point: ImagePoint::new(pp[0], pp[1]),
        max_valid_radius: distortion.conditioned_radius().min(2.0),
        pose: CameraPose {
            ptz: Ptz {
                pan_rad: d[0].atan2(d[1]),
                tilt_rad: (-d[2] / n).asin(),
                focal_px: 1920.0 * n / width_m,
            },
            distortion,
        },
    }
}

/// A generated venue: the solver's input and the truth.
pub(crate) fn scene(o: SceneOptions) -> (RefInput, Truth) {
    let framings = [
        ([0.2159, -0.61, 0.15], 8.78),
        ([0.2159, 0.61, 0.15], 8.78),
        ([0.2159, -0.61, -0.15], 6.10),
        ([0.2159, 0.61, -0.15], 6.10),
    ];
    let cameras: Vec<CameraModel> = framings
        .iter()
        .map(|(aim, w)| true_camera(*aim, *w, [963.0, 536.0], -0.002, 0.0))
        .collect();
    let wall_d = 15.85;
    let slope_tilt = 9.5_f64.to_radians();
    let level = level_face();
    let nuisance_truth = [[0.0254, 0.0127], [-0.0254, 0.0254]];
    let mut rng = Rng(o.seed);
    let mut references = Vec::new();
    let inside = |q: ImagePoint| q.u > 10.0 && q.u < 1910.0 && q.v > 10.0 && q.v < 1070.0;
    for (r, cam) in cameras.iter().enumerate() {
        let mut obs = Vec::new();
        let mut biases: BTreeMap<(String, usize), f64> = BTreeMap::new();
        let mut bias = |rng: &mut Rng, label: &str, c: usize| {
            *biases
                .entry((label.to_owned(), c))
                .or_insert_with(|| o.bias_px * rng.normal())
        };
        let mut add = |rng: &mut Rng,
                       p: FieldPoint,
                       label: &str,
                       target: SpaceTarget,
                       nuisance: Option<usize>,
                       line_normal: bool| {
            let Some(q) = cam.project(p) else { return };
            if !inside(q) {
                return;
            }
            let (bu, bv) = if line_normal {
                let b = bias(rng, label, 0);
                (b, b)
            } else {
                (bias(rng, label, 0), bias(rng, label, 1))
            };
            obs.push(SpaceObservation {
                px: ImagePoint::new(
                    q.u + bu + o.noise_px * rng.normal(),
                    q.v + bv + o.noise_px * rng.normal(),
                ),
                target,
                label: label.to_owned(),
                nuisance,
            });
        };
        // A pentagon of vertices and edges at the origin.
        let pent = [
            [0.0, 0.0],
            [0.2159, -0.2159],
            [0.4318, -0.2159],
            [0.4318, 0.2159],
            [0.2159, 0.2159],
        ];
        for _ in 0..o.repeats {
            for (k, v) in pent.iter().enumerate() {
                add(
                    &mut rng,
                    FieldPoint::new(v[0], v[1], 0.0),
                    &format!("pent#{k}"),
                    SpaceTarget::Ground(Target::Point(*v)),
                    None,
                    false,
                );
            }
        }
        for k in 0..5 {
            let (a, b) = (pent[k], pent[(k + 1) % 5]);
            for t in [0.25, 0.5, 0.75] {
                let p = [a[0] + t * (b[0] - a[0]), a[1] + t * (b[1] - a[1])];
                add(
                    &mut rng,
                    FieldPoint::new(p[0], p[1], 0.0),
                    &format!("pent_edge#{k}"),
                    SpaceTarget::Ground(Target::Curve(CentreCurve::Segment { a, b })),
                    None,
                    true,
                );
            }
        }
        // Two boxes of lines, each with its own nuisance offset.
        for (g, sign) in [(0usize, -1.0), (1, 1.0)] {
            let d = nuisance_truth[g];
            let lines = [
                ([-0.724, sign * 0.375], [1.105, sign * 0.375]),
                ([-0.724, sign * 1.530], [1.105, sign * 1.530]),
                ([1.073, sign * 0.343], [1.073, sign * 1.562]),
                ([-0.692, sign * 0.343], [-0.692, sign * 1.562]),
            ];
            for (i, (a, b)) in lines.iter().enumerate() {
                let label = format!("box{g}_{i}");
                for t in [0.2, 0.4, 0.6, 0.8] {
                    let p = [
                        a[0] + t * (b[0] - a[0]) + d[0],
                        a[1] + t * (b[1] - a[1]) + d[1],
                    ];
                    add(
                        &mut rng,
                        FieldPoint::new(p[0], p[1], 0.0),
                        &label,
                        SpaceTarget::Ground(Target::Curve(CentreCurve::Segment { a: *a, b: *b })),
                        Some(g),
                        true,
                    );
                }
            }
        }
        // Two long diagonal lines.
        for (i, sign) in [(0, -1.0), (1, 1.0)] {
            let (a, b) = ([1.1303, sign * 1.0854], [71.146, sign * 71.101]);
            for t in [0.01, 0.03, 0.05, 0.08, 0.11] {
                let p = [a[0] + t * (b[0] - a[0]), a[1] + t * (b[1] - a[1])];
                add(
                    &mut rng,
                    FieldPoint::new(p[0], p[1], 0.0),
                    &format!("diag{i}"),
                    SpaceTarget::Ground(Target::Curve(CentreCurve::Segment { a, b })),
                    None,
                    true,
                );
            }
        }
        // A rectangle on the level face (its corners).
        let rect = [
            [0.4572, 0.1524],
            [1.0668, 0.1524],
            [1.0668, 0.3048],
            [0.4572, 0.3048],
        ];
        for _ in 0..o.repeats {
            for (k, uv) in rect.iter().enumerate() {
                add(
                    &mut rng,
                    level.point(SurfacePoint::new(uv[0], uv[1])),
                    &format!("rect#{k}"),
                    SpaceTarget::PlanePoint { plane: 0, uv: *uv },
                    None,
                    false,
                );
            }
        }
        // The level face's back edge (the hinge) and the hinged face's foot.
        let ha = [HINGE_X, 0.762, LEVEL_Z];
        let hb = [HINGE_X, -0.762, LEVEL_Z];
        let foot_x = HINGE_X + LEVEL_Z / slope_tilt.tan();
        for y in [-0.6, -0.2, 0.2, 0.6] {
            add(
                &mut rng,
                FieldPoint::new(HINGE_X, y, LEVEL_Z),
                "hinge",
                SpaceTarget::FixedLine { a: ha, b: hb },
                None,
                true,
            );
            add(
                &mut rng,
                FieldPoint::new(foot_x, y, 0.0),
                "slope_foot",
                SpaceTarget::Foot { plane: 0 },
                None,
                true,
            );
        }
        if o.wall {
            for y in [-3.0, -2.0, -1.0, 0.0, 1.0, 2.0, 3.0] {
                add(
                    &mut rng,
                    FieldPoint::new(-wall_d, y, 0.0),
                    "wall_foot",
                    SpaceTarget::Foot { plane: 1 },
                    None,
                    true,
                );
            }
            for (line, y) in [(0usize, -1.5), (1, 1.5)] {
                for z in [0.3, 0.7, 1.1, 1.5] {
                    add(
                        &mut rng,
                        FieldPoint::new(-wall_d, y, z),
                        &format!("wall_edge#{line}"),
                        SpaceTarget::Upright { plane: 1, line },
                        None,
                        true,
                    );
                }
            }
        }
        if o.segment {
            for _ in 0..o.repeats {
                add(
                    &mut rng,
                    FieldPoint::new(0.2, 0.0, 0.0),
                    "pole_foot",
                    SpaceTarget::Ground(Target::Point([0.2, 0.0])),
                    None,
                    false,
                );
                add(
                    &mut rng,
                    FieldPoint::new(0.2, 0.0, 2.0),
                    "pole_top",
                    SpaceTarget::SegmentTop { segment: 0 },
                    None,
                    false,
                );
            }
        }
        references.push(ReferenceInput {
            id: format!("ref{r}"),
            obs,
        });
    }
    let mut solved_planes = vec![SolvedPlaneSpec {
        id: pid("slope"),
        kind: SolvedPlaneKind::Hinged {
            hinge_a: [HINGE_X, 0.762, LEVEL_Z],
            hinge_b: [HINGE_X, -0.762, LEVEL_Z],
            falls_toward: [1.0, 0.0],
            tilt_start_rad: 9.0_f64.to_radians(),
            tilt_prior: o.slope_prior.map(|s| Prior {
                mean: slope_tilt,
                sigma: s,
                provenance: "measured".into(),
            }),
        },
        uprights: 0,
        dependent: false,
    }];
    solved_planes.push(SolvedPlaneSpec {
        id: pid("wall"),
        kind: SolvedPlaneKind::Vertical {
            origin: [0.0, 0.0],
            facing: [1.0, 0.0],
            half_width_m: 12.0,
            height_m: 1.8288,
            distance_prior: o.wall_prior.map(|s| Prior {
                mean: wall_d,
                sigma: s,
                provenance: "entered".into(),
            }),
            distance_start_m: 15.0,
        },
        uprights: 2,
        dependent: true,
    });
    let input = RefInput {
        camera: CameraId("gen".into()),
        raster: ImageSize::HD_1080,
        references,
        planes: vec![level.clone()],
        solved_planes,
        nuisances: vec![
            NuisanceGroup {
                name: "box0".into(),
                sigma_x_m: o.box_sigma[0],
                sigma_y_m: o.box_sigma[1],
                turn: None,
            },
            NuisanceGroup {
                name: "box1".into(),
                sigma_x_m: o.box_sigma[0],
                sigma_y_m: o.box_sigma[1],
                turn: None,
            },
        ],
        segments: if o.segment {
            vec![StandingSegment {
                name: "pole".into(),
                foot: [0.2, 0.0],
                length: Prior {
                    mean: 2.0,
                    sigma: o.segment_sigma,
                    provenance: "entered".into(),
                },
            }]
        } else {
            Vec::new()
        },
        attached: Vec::new(),
        settings: RefSettings::DEFAULT,
    };
    (
        input,
        Truth {
            cameras,
            wall_d,
            slope_tilt,
        },
    )
}

/// The zone plane's map of reference 0 of a solution.
pub(crate) fn zone_map(s: &RefSolution, r: usize) -> crate::gate::fixed::FloorE95Map {
    let world = ReferenceWorld {
        solution: s,
        reference: r,
        surface: MapSurface::Known(zone_plane()),
    };
    confidence::plane_map(
        &s.joint(),
        &world,
        &s.references[r].footprints,
        HeightRule::Footprint,
    )
    .unwrap()
}

#[test]
fn joint_solve_recovers_a_generated_venue_without_any_prior() {
    let (input, truth) = scene(SceneOptions::DEFAULT);
    let s = calibrate(&input).unwrap();
    assert_eq!(s.references.len(), 4);
    let z = |v: f64, t: f64, se: f64| (v - t) / se;
    // Every solved quantity within 5 standard errors of the truth.
    let c = [CENTRE[0], CENTRE[1], CENTRE[2]];
    for i in 0..3 {
        let e = z(s.x[i], c[i], s.mount_se[i]);
        assert!(
            e.abs() < 5.0,
            "centre {i}: {} vs {} (se {})",
            s.x[i],
            c[i],
            s.mount_se[i]
        );
    }
    assert!(z(s.x[6], 963.0, s.principal_point_se_px[0]).abs() < 5.0);
    assert!(z(s.x[7], 536.0, s.principal_point_se_px[1]).abs() < 5.0);
    let slope = s.planes[0].as_ref().unwrap();
    let (_, tilt, tilt_se) = slope.parameters[0].clone();
    assert!(
        z(tilt, truth.slope_tilt, tilt_se).abs() < 5.0,
        "tilt {tilt} se {tilt_se}"
    );
    let wall = s.planes[1].as_ref().unwrap();
    let (_, d, d_se) = wall.parameters[0].clone();
    assert!(z(d, truth.wall_d, d_se).abs() < 5.0, "wall {d} se {d_se}");
    for (r, fit) in s.references.iter().enumerate() {
        let t = truth.cameras[r].pose.ptz;
        assert!(
            (fit.ptz.focal_px / t.focal_px - 1.0).abs() < 0.05,
            "focal {r}"
        );
    }
    // The error model and the budget: parts sum to the covariance.
    assert!(s.error_model.between_px >= 0.05);
    let mut total = vec![vec![0.0; s.x.len()]; s.x.len()];
    for p in &s.budget {
        total = add(&total, &p.matrix);
    }
    for i in 0..s.x.len() {
        for k in 0..s.x.len() {
            assert!(
                (total[i][k] - s.covariance[i][k]).abs()
                    <= 1e-9
                        * s.covariance[i][i]
                            .abs()
                            .max(s.covariance[k][k].abs())
                            .max(1e-30)
            );
        }
    }
    println!(
        "generated venue: rms {:.3} px, within {:.3} px, between {:.3} px (estimated {:.3}), tilt {:.3} deg (se {:.3}), wall {:.3} m (se {:.3})",
        s.residual_px_rms,
        s.error_model.within_px,
        s.error_model.between_px,
        s.error_model.between_estimated_px,
        tilt.to_degrees(),
        tilt_se.to_degrees(),
        d,
        d_se
    );
}

#[test]
fn a_dependent_plane_never_moves_the_cameras_or_the_zone_map() {
    let (with, _) = scene(SceneOptions::DEFAULT);
    // The same observations without the wall's (the wall stays declared,
    // unobserved, so it is not solved).
    let mut without = with.clone();
    for r in &mut without.references {
        r.obs.retain(|o| {
            !matches!(
                o.target,
                SpaceTarget::Foot { plane: 1 } | SpaceTarget::Upright { plane: 1, .. }
            )
        });
    }
    let a = calibrate(&with).unwrap();
    let b = calibrate(&without).unwrap();
    let n1 = b.layout.stage1_len;
    assert_eq!(a.layout.stage1_len, n1);
    assert_eq!(a.x[..n1], b.x[..n1]);
    for i in 0..n1 {
        assert_eq!(a.covariance[i][..n1], b.covariance[i][..n1]);
    }
    assert_eq!(a.error_model, b.error_model);
    let (ma, mb) = (zone_map(&a, 0), zone_map(&b, 0));
    assert_eq!(ma, mb);
    assert!(ma.e95_m.iter().any(|v| v.is_finite()));
}

#[test]
fn each_optional_prior_buys_a_stated_reduction() {
    let base = calibrate(&scene(SceneOptions::DEFAULT).0).unwrap();
    let with_wall = calibrate(
        &scene(SceneOptions {
            wall_prior: Some(0.05),
            ..SceneOptions::DEFAULT
        })
        .0,
    )
    .unwrap();
    let with_slope = calibrate(
        &scene(SceneOptions {
            slope_prior: Some(0.5_f64.to_radians()),
            ..SceneOptions::DEFAULT
        })
        .0,
    )
    .unwrap();
    let no_pole = calibrate(
        &scene(SceneOptions {
            segment: true,
            segment_sigma: 10.0,
            ..SceneOptions::DEFAULT
        })
        .0,
    )
    .unwrap();
    let with_pole = calibrate(
        &scene(SceneOptions {
            segment: true,
            ..SceneOptions::DEFAULT
        })
        .0,
    )
    .unwrap();
    let wall_se = |s: &RefSolution| s.planes[1].as_ref().unwrap().parameters[0].2;
    let tilt_se = |s: &RefSolution| s.planes[0].as_ref().unwrap().parameters[0].2;
    let top = |s: &RefSolution| {
        let m = zone_map(s, 0);
        (0..m.nx)
            .map(|i| m.at(f64::from(i) * m.step_m, 1.0))
            .fold(0.0, f64::max)
    };
    println!(
        "wall distance se: {:.4} m without a prior, {:.4} m with 0.05 m",
        wall_se(&base),
        wall_se(&with_wall)
    );
    println!(
        "slope tilt se: {:.4} deg without a prior, {:.4} deg with 0.5 deg",
        tilt_se(&base).to_degrees(),
        tilt_se(&with_slope).to_degrees()
    );
    println!(
        "zone e95 at 1 m up: {:.4} in with an unconstrained pole, {:.4} in with a 1 cm pole",
        top(&no_pole) / 0.0254,
        top(&with_pole) / 0.0254
    );
    assert!(wall_se(&with_wall) < wall_se(&base));
    assert!(tilt_se(&with_slope) < tilt_se(&base));
    assert!(top(&with_pole) <= top(&no_pole) * (1.0 + 1e-9));
    // A prior never touches another plane's parameters beyond rounding.
    assert!(wall_se(&with_slope) <= wall_se(&base) * 1.001);
}

#[test]
fn nuisance_offsets_are_estimated_and_carried_in_the_budget() {
    let s = calibrate(&scene(SceneOptions::DEFAULT).0).unwrap();
    for (g, (est, se)) in s.nuisances.iter().enumerate() {
        assert!(
            se[0] > 0.0 && se[0] <= 0.0762 * 1.0001,
            "group {g} x se {}",
            se[0]
        );
        assert!(
            se[1] > 0.0 && se[1] <= 0.0254 * 1.0001,
            "group {g} y se {}",
            se[1]
        );
        assert!(est[0].is_finite() && est[1].is_finite());
    }
    assert!(s.budget.iter().any(|p| p.source == "nuisance box0"));
    // Its share at the zone's top corner is positive.
    let world = ReferenceWorld {
        solution: &s,
        reference: 0,
        surface: MapSurface::Known(zone_plane()),
    };
    let a = confidence::sensitivity(&s.joint(), &world, [0.6096, 1.03]).unwrap();
    let shares = confidence::variance_shares(&a, &s.budget_parts());
    let sum: f64 = shares.iter().map(|(_, v)| v).sum();
    assert!((sum - 1.0).abs() < 1e-9, "{shares:?}");
    assert!(
        shares
            .iter()
            .any(|(n, v)| n.starts_with("nuisance") && *v > 0.0)
    );
}

#[test]
fn a_reference_with_too_few_observations_is_refused_by_name() {
    let (mut input, _) = scene(SceneOptions::DEFAULT);
    input.references[2].obs.truncate(3);
    let e = calibrate(&input).unwrap_err();
    assert!(e.to_string().contains("ref2"), "{e}");
}

#[test]
fn one_marking_seen_by_several_references_is_one_cluster() {
    // The generated venue's biases are drawn per reference and label; the
    // error model must count one cluster per (label, component) whatever the
    // number of references that see it (D-082 (c)).
    let (input, _) = scene(SceneOptions::DEFAULT);
    let s = calibrate(&input).unwrap();
    let mut keys = std::collections::BTreeSet::new();
    let mut per_reference = std::collections::BTreeSet::new();
    for (r, reference) in s.input.references.iter().enumerate() {
        for o in &reference.obs {
            if s.layout.dependent(&s.input, &o.target) {
                continue;
            }
            for c in 0..o.target.rows() {
                keys.insert((o.label.clone(), c));
                per_reference.insert((r, o.label.clone(), c));
            }
        }
    }
    assert!(per_reference.len() > keys.len());
    // Outlier rejection can only remove whole clusters' rows, never add any.
    assert!(
        s.error_model.clusters <= keys.len(),
        "{} clusters for {} (label, component) pairs",
        s.error_model.clusters,
        keys.len()
    );
    assert!(s.error_model.clusters + 2 >= keys.len());
    // "pent#0" is seen by every reference: one cluster per component.
    let seen: std::collections::BTreeSet<usize> = s
        .input
        .references
        .iter()
        .enumerate()
        .filter(|(_, r)| r.obs.iter().any(|o| o.label == "pent#0"))
        .map(|(i, _)| i)
        .collect();
    assert!(seen.len() >= 2);
}
