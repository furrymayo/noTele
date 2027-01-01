//! Confidence maps, the height rule and plane graphics (card MB-04).
use super::*;
use crate::venue::reference::tests::{SceneOptions, scene, zone_map, zone_plane};
use crate::venue::reference::{MapSurface, ReferenceWorld, calibrate};

#[test]
fn hull_tolerance_admits_a_foot_on_the_hull_edge_only() {
    let hull = convex_hull(vec![[0.0, 0.0], [2.0, 0.0], [2.0, 1.0], [0.0, 1.0]]);
    assert!(near_hull(&hull, [1.0, 0.0], HULL_TOLERANCE_M));
    assert!(near_hull(&hull, [1.0, -0.5e-6], HULL_TOLERANCE_M));
    assert!(!near_hull(&hull, [1.0, -2e-6], HULL_TOLERANCE_M));
    assert!(!near_hull(&hull[..2], [1.0, 0.0], HULL_TOLERANCE_M));
}

#[test]
fn plane_step_is_the_smaller_of_a_quarter_metre_and_an_eighth() {
    let p = zone_plane();
    assert!((plane_step(&p) - 1.651 / 8.0).abs() < 1e-12);
    let mut big = p.clone();
    big.base_b.y = 20.0;
    big.v_max_m = 5.0;
    assert_eq!(plane_step(&big), 0.25);
}

#[test]
fn the_height_rule_evidences_a_vertical_plane_over_the_hull_up_to_its_top() {
    let p = zone_plane();
    let hull = convex_hull(vec![[-1.0, -1.0], [1.0, -1.0], [1.0, 1.0], [-1.0, 1.0]]);
    // Over the hull at any height within the plane.
    assert!(plane_node_evidenced(
        HeightRule::Footprint,
        &p,
        &hull,
        [0.8, 0.0]
    ));
    assert!(plane_node_evidenced(
        HeightRule::Footprint,
        &p,
        &hull,
        [0.8, 1.8288]
    ));
    // A footprint outside the hull is never evidenced, whatever its height.
    let narrow = convex_hull(vec![[-1.0, -0.2], [1.0, -0.2], [1.0, 0.2], [-1.0, 0.2]]);
    assert!(!plane_node_evidenced(
        HeightRule::Footprint,
        &p,
        &narrow,
        [0.1, 0.5]
    ));
}

#[test]
fn plane_samples_put_at_least_eight_along_a_small_box() {
    // A 17 in by 20 in box: outline steps are at most an eighth of 17 in.
    let (w, h) = (0.4318, 0.508);
    let s = plane_area_samples(&[[0.0, 0.0], [w, 0.0], [w, h], [0.0, h]]);
    let bottom = s.iter().filter(|p| p[1] == 0.0).count();
    assert!(bottom >= 8, "{bottom}");
    assert!(
        s.iter()
            .any(|p| p[0] > 0.0 && p[0] < w && p[1] > 0.0 && p[1] < h)
    );
}

#[test]
fn a_plane_graphic_is_safety_times_its_worst_lookup_and_infinite_outside() {
    let s = calibrate(&scene(SceneOptions::DEFAULT).0).unwrap();
    let m = zone_map(&s, 0);
    assert!(m.e95_m.iter().any(|v| v.is_finite()));
    let samples = plane_area_samples(&[[0.6096, 0.3], [1.0414, 0.3], [1.0414, 1.0], [0.6096, 1.0]]);
    let e = plane_graphic_e95_m(Some(&m), &samples);
    let worst = samples.iter().map(|p| m.at(p[0], p[1])).fold(0.0, f64::max);
    assert!((e - SAFETY * worst).abs() <= 1e-15 * e);
    assert_eq!(plane_graphic_e95_m(Some(&m), &[[5.0, 0.5]]), f64::INFINITY);
    assert_eq!(plane_graphic_e95_m(None, &samples), f64::INFINITY);
}

#[test]
fn maps_cover_the_generated_truth_at_floor_and_plane_nodes() {
    // The linearised map against the true error of the calibrated camera at
    // every evidenced node of reference 0 (one seed; the matrix covers more).
    let (input, truth) = scene(SceneOptions::DEFAULT);
    let s = calibrate(&input).unwrap();
    let cam = s.camera(0);
    let t = &truth.cameras[0];
    let judge = |surface: MapSurface, map: &crate::gate::fixed::FloorE95Map| {
        let plane = match &surface {
            MapSurface::Known(p) => Some(p.clone()),
            _ => None,
        };
        let (mut n, mut covered, mut worst) = (0, 0, 0.0_f64);
        for j in 0..map.ny {
            for i in 0..map.nx {
                let v = map.e95_m[(j * map.nx + i) as usize];
                if !v.is_finite() {
                    continue;
                }
                let uv = [
                    map.x0_m + f64::from(i) * map.step_m,
                    map.y0_m + f64::from(j) * map.step_m,
                ];
                let p = surface_point(plane.as_ref(), uv);
                let Some(q) = cam.project(p) else { continue };
                let Some(ray) = t.pixel_ray(q) else { continue };
                let hit = match &plane {
                    Some(pl) => pl.intersect(&ray).map(|(c, _)| [c.x, c.y]),
                    None => {
                        let h = ray.at(-ray.origin.z / ray.direction.z);
                        Some([h.x, h.y])
                    }
                };
                let Some(h) = hit else { continue };
                let e = (h[0] - uv[0]).hypot(h[1] - uv[1]);
                n += 1;
                if e <= v {
                    covered += 1;
                }
                worst = worst.max(e / v);
            }
        }
        (n, covered, worst)
    };
    let world = ReferenceWorld {
        solution: &s,
        reference: 0,
        surface: MapSurface::Ground,
    };
    let floor = floor_map(&s.joint(), &world, &s.references[0].footprints).unwrap();
    let (n, c, w) = judge(MapSurface::Ground, &floor);
    println!("floor: {c} of {n} covered, worst ratio {w:.3}");
    let zone = zone_map(&s, 0);
    let (zn, zc, zw) = judge(MapSurface::Known(zone_plane()), &zone);
    println!("zone plane: {zc} of {zn} covered, worst ratio {zw:.3}");
    assert!(n > 50 && zn > 20);
    assert!(w < 3.0 && zw < 3.0);
}
