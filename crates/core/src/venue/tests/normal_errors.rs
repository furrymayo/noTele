//! Shared snap bias is a signed normal offset, not a translated whole arc.
use super::*;

fn correlated_covariance_case(seed: u64) -> (Fixture, Calibration) {
    let mut f = fixture(seed, 0.0);
    let retained = [0, 2, 4, 5, 7, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18];
    (f.input.frames, f.truth) = f
        .input
        .frames
        .into_iter()
        .zip(f.truth)
        .enumerate()
        .filter(|(i, _)| retained.contains(i))
        .map(|(_, pair)| pair)
        .unzip();
    let mut rng = SplitMix64::new(seed + 1000);
    let mut shifts = std::collections::BTreeMap::new();
    for (frame, cam) in f.input.frames.iter_mut().zip(&f.truth) {
        let group = match &frame.role {
            FrameRole::Locked { shot } => format!("locked:{shot}"),
            _ => format!("frame:{}", frame.id),
        };
        for obs in &mut frame.obs {
            // Remove the fixture's localisation noise. Its noisy along-curve
            // location is immaterial; the exact surface target is projected
            // anew before injecting the stated shared + independent errors.
            let (xy, tangent) = match obs.target {
                Target::Point(xy) => (xy, None),
                Target::Curve(curve) => {
                    let p = f
                        .surface
                        .intersect(&cam.pixel_ray(obs.px).unwrap())
                        .unwrap();
                    match curve {
                        CentreCurve::Segment { a, b } => {
                            let d = [b[0] - a[0], b[1] - a[1]];
                            let t = ((p.x - a[0]) * d[0] + (p.y - a[1]) * d[1])
                                / (d[0] * d[0] + d[1] * d[1]);
                            let len = d[0].hypot(d[1]);
                            (
                                [a[0] + t * d[0], a[1] + t * d[1]],
                                Some([d[0] / len, d[1] / len]),
                            )
                        }
                        CentreCurve::Arc {
                            centre,
                            radius_m,
                            sweep_rad,
                            ..
                        } => {
                            let d = [p.x - centre[0], p.y - centre[1]];
                            let len = d[0].hypot(d[1]);
                            let s = radius_m / len;
                            (
                                [centre[0] + s * d[0], centre[1] + s * d[1]],
                                Some([
                                    -sweep_rad.signum() * d[1] / len,
                                    sweep_rad.signum() * d[0] / len,
                                ]),
                            )
                        }
                    }
                }
            };
            obs.px = cam
                .project(f.surface.point(SurfacePoint::new(xy[0], xy[1])))
                .unwrap();
            let delta = shifts
                .entry((group.clone(), obs.label.clone()))
                .or_insert_with(|| {
                    let a = 0.3 * normal_noise(&mut rng);
                    [
                        a,
                        if tangent.is_some() {
                            0.0
                        } else {
                            0.3 * normal_noise(&mut rng)
                        },
                    ]
                });
            if let Some(tangent) = tangent {
                // Match the solver's local one-centimetre projected tangent.
                // Its orientation follows the marking parametrisation, so a
                // shared signed offset remains consistent around an arc.
                let next = cam
                    .project(f.surface.point(SurfacePoint::new(
                        xy[0] + 0.01 * tangent[0],
                        xy[1] + 0.01 * tangent[1],
                    )))
                    .unwrap();
                let d = [next.u - obs.px.u, next.v - obs.px.v];
                let len = d[0].hypot(d[1]);
                obs.px.u -= delta[0] * d[1] / len;
                obs.px.v += delta[0] * d[0] / len;
            } else {
                obs.px.u += delta[0];
                obs.px.v += delta[1];
            }
            obs.px.u += 0.1 * normal_noise(&mut rng);
            obs.px.v += 0.1 * normal_noise(&mut rng);
        }
    }
    let fit = calibrate(&f.input).unwrap();
    println!(
        "normal-offset error model seed {seed}: {:?}",
        fit.error_model
    );
    (f, fit)
}

#[test]
fn fixed_pose_covariance_is_honest_with_correlated_marking_errors() {
    let start = Instant::now();
    let solved = std::thread::scope(|scope| {
        let handles: Vec<_> = (50..58)
            .map(|seed| scope.spawn(move || correlated_covariance_case(seed)))
            .collect();
        handles
            .into_iter()
            .map(|h| h.join().unwrap())
            .collect::<Vec<_>>()
    });
    let mut values = Vec::new();
    for (seed, (f, fit)) in (50..58).zip(solved) {
        assert!(fit.skipped.is_empty(), "{:?}", fit.skipped);
        assert_eq!(fit.fixed_poses.len(), 3);
        for shot in &fit.fixed_poses {
            assert_eq!(shot.frames.len(), 3);
            let index = f
                .input
                .frames
                .iter()
                .position(
                    |fr| matches!(&fr.role, FrameRole::Locked { shot: name } if name == &shot.shot),
                )
                .unwrap();
            let truth = f.truth[index].pose.ptz;
            let value = mahalanobis(
                [
                    (shot.ptz.pan_rad - truth.pan_rad + PI).rem_euclid(TAU) - PI,
                    shot.ptz.tilt_rad - truth.tilt_rad,
                    (shot.ptz.focal_px / truth.focal_px).ln(),
                ],
                shot.covariance,
            );
            println!(
                "correlated covariance seed {seed} shot {}: e^T C^-1 e = {value:.6}",
                shot.shot
            );
            values.push(value);
        }
    }
    let mean = values.iter().sum::<f64>() / values.len() as f64;
    let tail = values.iter().filter(|&&v| v > 11.34).count();
    let allowed = (values.len() as f64 * 0.05).ceil() as usize;
    println!(
        "correlated fixed-pose covariance: {} poses, mean {mean:.6}, above 11.34 {tail} (<= {}), wall {:.6} s",
        values.len(),
        allowed.max(1),
        start.elapsed().as_secs_f64()
    );
    assert!((0.5..=6.0).contains(&mean));
    assert!(tail <= allowed.max(1));
}
