//! GPU plate tests, deliberately opt-in like the existing keyer tests.
use super::*;
use crate::tests::{gpu, overhead};
use notele_core::camera::Projection;
use notele_core::field::{Surface, SurfaceModel};
use notele_core::geometry::ImagePoint;
use notele_core::time::FrameId;
use notele_matte::frame::{PlanarFrame, V210Frame, pack_v210};
use notele_matte::lut::Lut;
use notele_matte::plate::{
    self, Combine, Correction, DifferenceParams, PlateCapture, PlateRegion, PlateSource, PlateView,
};
use notele_matte::{PaletteEntry, YCbCr10};

fn preset() -> KeyerPreset {
    KeyerPreset {
        name: "plate-test".into(),
        revision: 1,
        camera: "test".into(),
        lighting: "day".into(),
        include: vec![PaletteEntry {
            label: "floor".into(),
            group: String::new(),
            centre: YCbCr10 {
                y: 450,
                cb: 480,
                cr: 510,
            },
            inner: [55.0, 20.0, 20.0],
            outer: [140.0, 75.0, 75.0],
        }],
        exclude: vec![],
        blend: vec![],
        difference: None,
    }
}
fn ctx() -> MatteContext<'static> {
    MatteContext {
        frame: FrameId(1),
        camera: None,
        preset_revision: 1,
    }
}
fn cam(raster: ImageSize) -> notele_core::camera::CameraModel {
    let mut c = overhead(if raster.width == 1920 {
        18000.0
    } else {
        5000.0
    });
    c.raster = raster;
    c.principal_point = ImagePoint::new(
        f64::from(raster.width) / 2.0,
        f64::from(raster.height) / 2.0,
    );
    c
}
fn picture(c: &notele_core::camera::CameraModel) -> [Vec<u16>; 3] {
    let (w, h) = (c.raster.width as usize, c.raster.height as usize);
    let mut p = [vec![0; w * h], vec![0; w * h / 2], vec![0; w * h / 2]];
    for row in 0..h {
        for x in 0..w {
            let ray = c
                .pixel_ray(ImagePoint::new(x as f64 + 0.5, row as f64 + 0.5))
                .unwrap();
            let hit = SurfaceModel::Flat.intersect(&ray).unwrap();
            p[0][row * w + x] = (450.0 + 35.0 * hit.x + 10.0 * (hit.y * 5.0).sin())
                .round()
                .clamp(4.0, 1019.0) as u16;
            if x % 2 == 0 {
                p[1][row * w / 2 + x / 2] =
                    (480.0 + 15.0 * hit.x).round().clamp(4.0, 1019.0) as u16;
                p[2][row * w / 2 + x / 2] =
                    (510.0 + 15.0 * hit.y).round().clamp(4.0, 1019.0) as u16;
            }
        }
    }
    p
}
fn frame<'a>(p: &'a [Vec<u16>; 3], r: ImageSize) -> FrameView<'a> {
    FrameView::Planar16(PlanarFrame {
        width: r.width,
        height: r.height,
        y: &p[0],
        cb: &p[1],
        cr: &p[2],
    })
}
fn view(r: ImageSize) -> PlateView {
    let small = ImageSize {
        width: 320,
        height: 180,
    };
    let c = cam(small);
    let p = picture(&c);
    let mut cap = PlateCapture::new(
        PlateRegion::around(1, [-1.0, 1.0, -0.7, 0.7]).unwrap(),
        &SurfaceModel::Flat,
    )
    .unwrap();
    cap.add_frame(&frame(&p, small), &c).unwrap();
    let plate = cap
        .finish(
            1,
            PlateSource {
                clip_sha256: "a".repeat(64),
                frames: vec![0],
                view: "truth".into(),
                captured_by: "test".into(),
            },
        )
        .unwrap();
    plate::draw(&plate, &cam(r), &SurfaceModel::Flat, 4)
}
fn run(mode: Combine) {
    let g = gpu();
    let r = ImageSize::HD_1080;
    let p = preset();
    let mut k = ColourKeyer::new(&g, r).unwrap();
    k.set_preset(&p).unwrap();
    let v = view(r);
    assert!(v.valid.contains(&1));
    assert!(v.valid.contains(&0));
    k.set_plate(&g, Some(&v)).unwrap();
    let corr = Correction {
        gain: [1.05, 0.95, 1.1],
        offset: [-8.0, 12.0, -24.0],
    };
    let params = DifferenceParams {
        mode,
        ..DifferenceParams::default()
    };
    k.set_difference(Some(&params), corr);
    let mut pic = picture(&cam(r));
    // An occluder and an intermediate delta exercise both hard and soft keys.
    for row in 400..650 {
        for x in 800..1100 {
            pic[0][row * 1920 + x] = if x < 950 { 850 } else { 510 };
        }
    }
    let f = frame(&pic, r);
    let FrameView::Planar16(planar) = f else {
        unreachable!()
    };
    let packed = pack_v210(&planar);
    let refs = plate::key_frame(&f, &Lut::bake(&p), &v, corr, &params).unwrap();
    let mut results = Vec::new();
    for f in [
        f,
        FrameView::V210(V210Frame {
            width: r.width,
            height: r.height,
            bytes: &packed,
        }),
    ] {
        let uploaded = Frame::upload(&g, &f, None).unwrap();
        let mut matte = Matte::new(&g, r).unwrap();
        k.compute(&uploaded, &ctx(), &mut matte).unwrap();
        let got = matte.read_back(&g).unwrap();
        let worst = got
            .iter()
            .zip(&refs)
            .map(|(a, b)| f64::from(a.abs_diff(*b)) / 65535.0)
            .fold(0.0, f64::max);
        assert!(worst <= 1e-3, "{worst}"); // exact existing GPU reference tolerance
        assert_eq!(
            k.last_counts(),
            notele_matte::reference::recount(&got, None)
        );
        eprintln!(
            "keyer plate {mode:?} {:?} 1080p: max error {worst:.9} full scale; last_submission_ms={:.6}; {}",
            f.width(),
            k.last_submission_ms().unwrap(),
            g.describe()
        );
        results.push(got);
    }
    assert_eq!(results[0], results[1]);
}
#[test]
#[ignore = "needs a GPU adapter (lavapipe in CI)"]
fn keyer_plate_matches_cpu_reference_min() {
    run(Combine::Min);
}
#[test]
#[ignore = "needs a GPU adapter (lavapipe in CI)"]
fn keyer_plate_matches_cpu_reference_difference() {
    run(Combine::Difference);
}

#[test]
#[ignore = "needs a GPU adapter (lavapipe in CI)"]
fn keyer_plate_colour_only_comparison_1080p() {
    let g = gpu();
    let raster = ImageSize::HD_1080;
    let preset = preset();
    let lut = Lut::bake(&preset);
    let picture = picture(&cam(raster));
    let planar = frame(&picture, raster);
    let FrameView::Planar16(planes) = planar else {
        unreachable!()
    };
    let packed = pack_v210(&planes);
    let plate = view(raster);
    let colour_reference = notele_matte::reference::key_frame(&planar, &lut);
    for (layout, input) in [
        ("Planar16", planar),
        (
            "V210",
            FrameView::V210(V210Frame {
                width: raster.width,
                height: raster.height,
                bytes: &packed,
            }),
        ),
    ] {
        let uploaded = Frame::upload(&g, &input, None).unwrap();
        let mut keyer = ColourKeyer::new(&g, raster).unwrap();
        keyer.set_preset(&preset).unwrap();
        let mut matte = Matte::new(&g, raster).unwrap();
        for mode in [None, Some(Combine::Min), Some(Combine::Difference)] {
            let params = DifferenceParams {
                mode: mode.unwrap_or(Combine::Min),
                ..DifferenceParams::default()
            };
            keyer.set_plate(&g, mode.map(|_| &plate)).unwrap();
            keyer.set_difference(mode.map(|_| &params), Correction::IDENTITY);
            // Same frame, preset, adapter and raster. Exclude the first
            // submission's warm-up from both sides of the comparison.
            keyer.compute(&uploaded, &ctx(), &mut matte).unwrap();
            let mut elapsed = Vec::new();
            for _ in 0..5 {
                keyer.compute(&uploaded, &ctx(), &mut matte).unwrap();
                elapsed.push(keyer.last_submission_ms().unwrap());
            }
            assert!(elapsed.iter().all(|v| v.is_finite() && *v >= 0.0));
            let got = matte.read_back(&g).unwrap();
            assert_eq!(
                keyer.last_counts(),
                notele_matte::reference::recount(&got, None)
            );
            let reference = if mode.is_some() {
                plate::key_frame(&input, &lut, &plate, Correction::IDENTITY, &params).unwrap()
            } else {
                colour_reference.clone()
            };
            let worst = got
                .iter()
                .zip(reference)
                .map(|(a, b)| f64::from(a.abs_diff(b)) / 65535.0)
                .fold(0.0, f64::max);
            assert!(worst <= 1e-3, "{worst}");
            let mean = elapsed.iter().sum::<f64>() / elapsed.len() as f64;
            let min = elapsed.iter().copied().fold(f64::INFINITY, f64::min);
            let max = elapsed.iter().copied().fold(0.0, f64::max);
            eprintln!(
                "paired keyer {layout} 1080p mode={mode:?}: submissions=5 mean_ms={mean:.6} min_ms={min:.6} max_ms={max:.6}; max_cpu_error={worst:.9}; {} (submission wall cost, not target hardware timing)",
                g.describe()
            );
        }
    }
}

#[test]
#[ignore = "needs a GPU adapter (lavapipe in CI)"]
fn keyer_plate_has_no_state_between_frames() {
    let g = gpu();
    let r = ImageSize {
        width: 320,
        height: 180,
    };
    let p = preset();
    let v = view(r);
    let params = DifferenceParams::default();
    let mut a = ColourKeyer::new(&g, r).unwrap();
    let mut fresh = ColourKeyer::new(&g, r).unwrap();
    for k in [&mut a, &mut fresh] {
        k.set_preset(&p).unwrap();
        k.set_plate(&g, Some(&v)).unwrap();
        k.set_difference(Some(&params), Correction::IDENTITY);
    }
    let mut pic = picture(&cam(r));
    let mut m = Matte::new(&g, r).unwrap();
    a.compute(
        &Frame::upload(&g, &frame(&pic, r), None).unwrap(),
        &ctx(),
        &mut m,
    )
    .unwrap();
    pic[0].fill(620);
    let b = Frame::upload(&g, &frame(&pic, r), None).unwrap();
    a.compute(&b, &ctx(), &mut m).unwrap();
    let got = m.read_back(&g).unwrap();
    fresh.compute(&b, &ctx(), &mut m).unwrap();
    assert_eq!(got, m.read_back(&g).unwrap());
    let wrong = view(ImageSize {
        width: 640,
        height: 360,
    });
    assert!(a.set_plate(&g, Some(&wrong)).is_err());
    let mut bad = v.clone();
    bad.valid.pop();
    assert!(a.set_plate(&g, Some(&bad)).is_err());
    a.set_plate(&g, None).unwrap();
    a.compute(&b, &ctx(), &mut m).unwrap();
    let cleared = m.read_back(&g).unwrap();
    fresh.set_plate(&g, None).unwrap();
    fresh.set_difference(None, Correction::IDENTITY);
    fresh.compute(&b, &ctx(), &mut m).unwrap();
    assert_eq!(cleared, m.read_back(&g).unwrap());
}
