//! Compositor tests (card M2-05). The CPU ones run everywhere; the GPU ones
//! are `#[ignore]` and run with `cargo test -p notele-render -- --include-ignored`
//! (lavapipe in CI, scripts/ci-local.sh step 5b).

use super::layer::{ALPHA_FULL, CHROMA_EXCURSION, FILL_SCALE, TILE_H, TILE_W, TileLayer};
use super::mix::{
    mix_chroma_sample, mix_luma_sample, mix_planar16, mix_reference, mix_v210, pass_check,
};
use super::reference::{LayerInputs, build_reference, chroma_terms, pixel_terms, ycbcr_codes};
use crate::draw::Layer;
use notele_core::geometry::ImageSize;
use notele_matte::frame::{FrameView, PlanarFrame, V210Frame, pack_v210, v210_row_bytes};

fn raster(w: u32, h: u32) -> ImageSize {
    ImageSize {
        width: w,
        height: h,
    }
}

/// A small deterministic generator (no crate).
struct Lcg(u64);

impl Lcg {
    fn next(&mut self) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        self.0 >> 33
    }

    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }

    /// A legal code, 4 to 1019.
    fn code(&mut self) -> u16 {
        4 + self.below(1016) as u16
    }
}

struct Planes {
    w: u32,
    h: u32,
    y: Vec<u16>,
    cb: Vec<u16>,
    cr: Vec<u16>,
}

impl Planes {
    fn random(w: u32, h: u32, rng: &mut Lcg) -> Planes {
        let n = (w * h) as usize;
        Planes {
            w,
            h,
            y: (0..n).map(|_| rng.code()).collect(),
            cb: (0..n / 2).map(|_| rng.code()).collect(),
            cr: (0..n / 2).map(|_| rng.code()).collect(),
        }
    }

    fn flat(w: u32, h: u32, y: u16, cb: u16, cr: u16) -> Planes {
        let n = (w * h) as usize;
        Planes {
            w,
            h,
            y: vec![y; n],
            cb: vec![cb; n / 2],
            cr: vec![cr; n / 2],
        }
    }

    fn view(&self) -> FrameView<'_> {
        FrameView::Planar16(PlanarFrame {
            width: self.w,
            height: self.h,
            y: &self.y,
            cb: &self.cb,
            cr: &self.cr,
        })
    }

    fn v210(&self) -> Vec<u8> {
        match self.view() {
            FrameView::Planar16(p) => pack_v210(&p),
            FrameView::V210(_) => unreachable!(),
        }
    }
}

/// Planes from a v210 buffer, through the frame view (the mixer's output).
fn unpack(bytes: &[u8], w: u32, h: u32) -> Planes {
    let v = FrameView::V210(V210Frame {
        width: w,
        height: h,
        bytes,
    });
    let mut p = Planes::flat(w, h, 0, 0, 0);
    for y in 0..h as usize {
        for x in 0..w as usize {
            p.y[y * w as usize + x] = v.luma(x, y);
        }
        for k in 0..w as usize / 2 {
            let (cb, cr) = v.chroma(k, y);
            p.cb[y * (w as usize / 2) + k] = cb;
            p.cr[y * (w as usize / 2) + k] = cr;
        }
    }
    p
}

/// A random layer: `active` of the tiles stored, each pixel drawn with
/// probability `fill`, every term in its legal range, with per-pixel chroma
/// that differs across every 4:2:2 pair (D-031 b).
fn random_layer(r: ImageSize, rng: &mut Lcg, active: usize, fill: u64) -> TileLayer {
    let mut layer = TileLayer::empty(r).unwrap();
    let grid = layer.grid();
    let mut picked = Vec::new();
    while picked.len() < active {
        let t = (
            rng.below(grid.cols as u64) as u32,
            rng.below(grid.rows as u64) as u32,
        );
        if !picked.contains(&t) {
            picked.push(t);
        }
    }
    for (col, row) in picked {
        // Per-pixel terms first, then the filter, like the reference.
        let mut px = vec![(0u32, 0i32, 0i32, 0i32); (TILE_W * TILE_H) as usize];
        for (i, t) in px.iter_mut().enumerate() {
            if rng.below(100) >= fill {
                continue;
            }
            let a = 1 + rng.below(u64::from(ALPHA_FULL)) as u32;
            let y16 = (64 * 16 + rng.below(876 * 16 + 1)) as i32;
            let cb16 = (64 * 16 + rng.below(896 * 16 + 1)) as i32;
            let cr16 = (64 * 16 + rng.below(896 * 16 + 1)) as i32;
            let _ = i;
            *t = (
                a,
                a as i32 * (y16 - 64 * FILL_SCALE),
                a as i32 * (cb16 - 512 * FILL_SCALE),
                a as i32 * (cr16 - 512 * FILL_SCALE),
            );
        }
        let mut tile = layer.tile_mut(col, row);
        for y in 0..TILE_H {
            for x in 0..TILE_W {
                let (a, py, _, _) = px[(y * TILE_W + x) as usize];
                tile.set_alpha(x, y, a);
                tile.set_py(x, y, py);
            }
            for k in 0..TILE_W / 2 {
                let at =
                    |x: i64| px[(y * TILE_W) as usize + x.clamp(0, TILE_W as i64 - 1) as usize];
                let x = 2 * k as i64;
                let (l, c, rr) = (at(x - 1), at(x), at(x + 1));
                let ac = l.0 + 2 * c.0 + rr.0;
                let lim = i64::from(ac) * i64::from(CHROMA_EXCURSION) * i64::from(FILL_SCALE);
                let f = |a: i32, b: i32, d: i32| {
                    (i64::from(a) + 2 * i64::from(b) + i64::from(d)).clamp(-lim, lim) as i32
                };
                tile.set_chroma(k, y, ac, f(l.2, c.2, rr.2), f(l.3, c.3, rr.3));
            }
        }
    }
    layer
}

#[test]
fn luma_sample_follows_the_spec_formula() {
    // Zero alpha copies the input, whatever py says.
    assert_eq!(mix_luma_sample(700, 0, 1_000_000), 700);
    // Full alpha, fill at exactly code 500: 500.
    let py = ALPHA_FULL as i32 * ((500 - 64) * FILL_SCALE);
    assert_eq!(mix_luma_sample(100, ALPHA_FULL, py), 500);
    // Half alpha, video 64, fill 940: 64 + 876 / 2 = 502.
    let half = ALPHA_FULL.div_ceil(2);
    let py = half as i32 * ((940 - 64) * FILL_SCALE);
    assert_eq!(mix_luma_sample(64, half, py), 502);
    // Fill 64 with full alpha over any video: 64.
    assert_eq!(mix_luma_sample(1019, ALPHA_FULL, 0), 64);
    // Legal range is enforced on sub-black video partially covered.
    assert!(mix_luma_sample(4, 1, 0) >= 4);
    // Chroma: zero ac copies; full ac onto fill 960: 960.
    assert_eq!(mix_chroma_sample(10, 0, 5), 10);
    let pc = 4 * ALPHA_FULL as i32 * (448 * FILL_SCALE);
    assert_eq!(mix_chroma_sample(100, 4 * ALPHA_FULL, pc), 960);
    assert_eq!(mix_chroma_sample(100, 4 * ALPHA_FULL, -pc), 64);
}

#[test]
fn planar16_mix_matches_the_reference_bit_for_bit() {
    let r = raster(384, 216);
    let mut rng = Lcg(7);
    for round in 0..4 {
        let layer = random_layer(r, &mut rng, 3, [100, 60, 20, 100][round]);
        let input = Planes::random(r.width, r.height, &mut rng);
        let mut a = Planes::random(r.width, r.height, &mut Lcg(0));
        a.y.copy_from_slice(&input.y);
        a.cb.copy_from_slice(&input.cb);
        a.cr.copy_from_slice(&input.cr);
        let mut b = Planes::random(r.width, r.height, &mut Lcg(0));
        b.y.copy_from_slice(&input.y);
        b.cb.copy_from_slice(&input.cb);
        b.cr.copy_from_slice(&input.cr);
        let sa = mix_planar16(&layer, r.width, r.height, &mut a.y, &mut a.cb, &mut a.cr).unwrap();
        let sb = mix_reference(&layer, r.width, r.height, &mut b.y, &mut b.cb, &mut b.cr).unwrap();
        assert_eq!(sa.luma_written, sb.luma_written);
        assert_eq!(sa.chroma_sites_written, sb.chroma_sites_written);
        assert!(sa.luma_written > 0 && sa.chroma_sites_written > 0);
        assert!(a.y == b.y, "round {round}: luma differs");
        assert!(
            a.cb == b.cb && a.cr == b.cr,
            "round {round}: chroma differs"
        );
        let check = pass_check(&layer, &input.view(), &a.view());
        assert!(check.pass(), "round {round}: {check:?}");
        assert!(check.changed > 0);
    }
}

#[test]
fn v210_mix_matches_the_reference_and_keeps_padding_bits() {
    let r = raster(384, 216);
    let mut rng = Lcg(11);
    let layer = random_layer(r, &mut rng, 4, 70);
    let input = Planes::random(r.width, r.height, &mut rng);
    let mut v = input.v210();
    assert_eq!(v.len(), v210_row_bytes(r.width) * r.height as usize);
    // Set both padding bits of every word; the mixer must leave them.
    for w in v.as_chunks_mut::<4>().0 {
        w[3] |= 0xc0;
    }
    let before = v.clone();
    let stats = mix_v210(&layer, r.width, r.height, &mut v).unwrap();
    assert!(stats.luma_written > 0);
    assert!(v.as_chunks::<4>().0.iter().all(|w| w[3] & 0xc0 == 0xc0));
    let got = unpack(&v, r.width, r.height);
    let mut want = Planes::flat(r.width, r.height, 0, 0, 0);
    want.y.copy_from_slice(&input.y);
    want.cb.copy_from_slice(&input.cb);
    want.cr.copy_from_slice(&input.cr);
    mix_reference(
        &layer,
        r.width,
        r.height,
        &mut want.y,
        &mut want.cb,
        &mut want.cr,
    )
    .unwrap();
    assert!(got.y == want.y, "v210 luma differs from the reference");
    assert!(
        got.cb == want.cb && got.cr == want.cr,
        "v210 chroma differs"
    );
    let bv = FrameView::V210(V210Frame {
        width: r.width,
        height: r.height,
        bytes: &before,
    });
    let av = FrameView::V210(V210Frame {
        width: r.width,
        height: r.height,
        bytes: &v,
    });
    let check = pass_check(&layer, &bv, &av);
    assert!(check.pass(), "{check:?}");
}

#[test]
fn empty_layer_leaves_both_layouts_untouched() {
    let r = raster(192, 144);
    let mut rng = Lcg(3);
    let input = Planes::random(r.width, r.height, &mut rng);
    let layer = TileLayer::empty(r).unwrap();
    let mut p = Planes::flat(r.width, r.height, 0, 0, 0);
    p.y.copy_from_slice(&input.y);
    p.cb.copy_from_slice(&input.cb);
    p.cr.copy_from_slice(&input.cr);
    let s = mix_planar16(&layer, r.width, r.height, &mut p.y, &mut p.cb, &mut p.cr).unwrap();
    assert_eq!(s.luma_written, 0);
    assert!(p.y == input.y && p.cb == input.cb && p.cr == input.cr);
    let mut v = input.v210();
    let before = v.clone();
    mix_v210(&layer, r.width, r.height, &mut v).unwrap();
    assert_eq!(v, before);
    let check = pass_check(&layer, &input.view(), &p.view());
    assert_eq!(check.changed, 0);
    assert!(check.pass());
}

/// A drawn layer with nothing in it.
fn blank_layer(r: ImageSize) -> Layer {
    let n = (r.width * r.height) as usize;
    Layer {
        raster: r,
        rgba: vec![[0.0; 4]; n],
        aux: vec![[0.0; 2]; n],
    }
}

fn paint(layer: &mut Layer, x: u32, y: u32, rgb: [f32; 3], a: f32, tau: f32, under: f32) {
    let p = (y * layer.raster.width + x) as usize;
    layer.rgba[p] = [rgb[0] * a, rgb[1] * a, rgb[2] * a, a];
    layer.aux[p] = [tau * a, under * a];
}

#[test]
fn chroma_differs_across_the_pair_uses_per_pixel_premultiplied_excursion() {
    // Even pixels blue, odd pixels red, full alpha: the site's P_C is the
    // [1 2 1] filter of two different excursions, not A_c x one colour.
    let r = raster(96, 72);
    let mut drawn = blank_layer(r);
    let (blue, red) = ([0.0, 0.0, 1.0], [1.0, 0.0, 0.0]);
    for x in 0..r.width {
        paint(
            &mut drawn,
            x,
            10,
            if x % 2 == 0 { blue } else { red },
            1.0,
            0.0,
            1.0,
        );
    }
    let frame = Planes::flat(r.width, r.height, 500, 512, 512);
    let inputs = LayerInputs {
        layer: &drawn,
        matte: None,
        frame: &frame.view(),
        gain: 1.0,
    };
    let layer = build_reference(&inputs).unwrap();
    assert_eq!(layer.active_tiles(), 1);
    let cb_blue = (ycbcr_codes([0.0, 0.0, 1.0])[1] * 16.0 + 0.5).floor() as i32;
    let cb_red = (ycbcr_codes([1.0, 0.0, 0.0])[1] * 16.0 + 0.5).floor() as i32;
    let a = ALPHA_FULL as i32;
    let (ac, pcb, _) = layer.chroma_at(10, 10);
    assert_eq!(ac, 4 * ALPHA_FULL);
    // Taps: red (x = 19), blue x 2 (x = 20), red (x = 21).
    let want = 2 * a * (cb_red - 512 * 16) + 2 * a * (cb_blue - 512 * 16);
    assert_eq!(pcb, want);
    assert_ne!(pcb, 4 * a * (cb_blue - 512 * 16));
    // And the two mixers agree on it.
    let mut p = Planes::flat(r.width, r.height, 500, 512, 512);
    let mut q = Planes::flat(r.width, r.height, 500, 512, 512);
    mix_planar16(&layer, r.width, r.height, &mut p.y, &mut p.cb, &mut p.cr).unwrap();
    mix_reference(&layer, r.width, r.height, &mut q.y, &mut q.cb, &mut q.cr).unwrap();
    assert!(p.y == q.y && p.cb == q.cb && p.cr == q.cr);
    // The mixed chroma is the mean of the two colours' Cb at full alpha.
    let mean = (f64::from(cb_red + cb_blue) / 32.0).round() as u16;
    assert!((i32::from(p.cb[10 * 48 + 10]) - i32::from(mean)).abs() <= 1);
}

#[test]
fn soft_edge_ending_on_a_tile_boundary_activates_the_next_tile() {
    // Alpha only on x = 95, the last (odd) pixel of tile 0: the chroma site
    // at x = 96 in tile 1 gets one tap of it. Tile 1 must be stored so the
    // mixer writes that site and T-PASS still holds on both layouts.
    let r = raster(192, 72);
    let mut drawn = blank_layer(r);
    for y in 20..30 {
        paint(&mut drawn, 95, y, [1.0, 1.0, 1.0], 0.5, 0.0, 1.0);
    }
    let mut rng = Lcg(5);
    let frame = Planes::random(r.width, r.height, &mut rng);
    let inputs = LayerInputs {
        layer: &drawn,
        matte: None,
        frame: &frame.view(),
        gain: 1.0,
    };
    let layer = build_reference(&inputs).unwrap();
    assert!(layer.is_active(0, 0) && layer.is_active(1, 0));
    assert_eq!(layer.active_tiles(), 2);
    let t1 = layer.tile(1, 0).unwrap();
    assert!((0..TILE_W).all(|x| (0..TILE_H).all(|y| t1.alpha(x, y) == 0)));
    let a95 = layer.alpha_at(95, 25);
    assert!(a95 > 0);
    assert_eq!(t1.ac(0, 25), a95);
    assert_eq!(layer.chroma_at(47, 25).0, a95);
    // Planar16.
    let mut p = Planes::flat(r.width, r.height, 0, 0, 0);
    p.y.copy_from_slice(&frame.y);
    p.cb.copy_from_slice(&frame.cb);
    p.cr.copy_from_slice(&frame.cr);
    let s = mix_planar16(&layer, r.width, r.height, &mut p.y, &mut p.cb, &mut p.cr).unwrap();
    assert_eq!(s.luma_written, 10);
    assert_eq!(s.chroma_sites_written, 20);
    let check = pass_check(&layer, &frame.view(), &p.view());
    assert!(check.pass(), "{check:?}");
    assert!(
        p.cb[25 * 96 + 48] != frame.cb[25 * 96 + 48]
            || p.cr[25 * 96 + 48] != frame.cr[25 * 96 + 48]
    );
    // V210: the site at x = 96 is the first chroma of the third 48-pixel
    // block's first group.
    let mut v = frame.v210();
    let before = v.clone();
    mix_v210(&layer, r.width, r.height, &mut v).unwrap();
    let got = unpack(&v, r.width, r.height);
    assert!(got.y == p.y && got.cb == p.cb && got.cr == p.cr);
    let bv = FrameView::V210(V210Frame {
        width: r.width,
        height: r.height,
        bytes: &before,
    });
    let av = FrameView::V210(V210Frame {
        width: r.width,
        height: r.height,
        bytes: &v,
    });
    let check = pass_check(&layer, &bv, &av);
    assert!(check.pass(), "{check:?}");
}

#[test]
fn reference_applies_matte_gain_plane_and_texture_through() {
    let r = raster(96, 72);
    let mut drawn = blank_layer(r);
    let grey = [0.5, 0.5, 0.5];
    // (x, tau, under)
    paint(&mut drawn, 10, 10, grey, 0.8, 0.0, 1.0);
    paint(&mut drawn, 12, 10, grey, 0.8, 0.0, 0.0);
    paint(&mut drawn, 14, 10, grey, 0.8, 1.0, 1.0);
    paint(&mut drawn, 16, 10, grey, 0.8, 0.5, 0.5);
    let mut frame = Planes::flat(r.width, r.height, 400, 512, 512);
    // A bright spot under pixel 14 and 16: local mean stays near 400.
    frame.y[10 * 96 + 14] = 600;
    frame.y[10 * 96 + 16] = 600;
    let mut matte = vec![ALPHA_FULL as u16; (r.width * r.height) as usize];
    matte[10 * 96 + 10] = 0;
    matte[10 * 96 + 12] = 0;
    matte[10 * 96 + 14] = ALPHA_FULL as u16 / 2;
    matte[10 * 96 + 16] = 0;
    let view = frame.view();
    let inputs = LayerInputs {
        layer: &drawn,
        matte: Some(&matte),
        frame: &view,
        gain: 0.5,
    };
    // Under the foreground with matte 0: nothing.
    assert_eq!(pixel_terms(&inputs, 10, 10).alpha, 0);
    // Over all: the matte is ignored; alpha = 0.8 x gain 0.5.
    let over = pixel_terms(&inputs, 12, 10);
    assert_eq!(over.alpha, (0.8f64 * 0.5 * 65535.0 + 0.5).floor() as u32);
    // Half matte, tau 1: alpha = 0.8 x 0.5 x 0.5; luma excursion follows the
    // video above its local mean.
    let tex = pixel_terms(&inputs, 14, 10);
    assert_eq!(
        tex.alpha,
        (0.8f64 * 0.5 * 0.5 * 65535.0 + 0.5).floor() as u32
    );
    let y_fill = ycbcr_codes([0.5, 0.5, 0.5])[0];
    let y16_flat = (y_fill * 16.0 + 0.5).floor() as i32;
    assert_eq!(over.py, over.alpha as i32 * (y16_flat - 1024));
    let y_tex = tex.py as f64 / f64::from(tex.alpha) / 16.0 + 64.0;
    // Mean over the 15 x 15 window: 400 + 2 x 200 / 225.
    let mean = 400.0 + 400.0 / 225.0;
    let want = y_fill + (600.0 - mean);
    assert!((y_tex - want).abs() < 0.07, "{y_tex} vs {want}");
    // Half under, matte 0: alpha = 0.8 x (0.5 x 0 + 0.5) x gain.
    let mixed = pixel_terms(&inputs, 16, 10);
    assert_eq!(
        mixed.alpha,
        (0.8f64 * 0.5 * 0.5 * 65535.0 + 0.5).floor() as u32
    );
    // The filter clamps |pc| to ac x 448 x 16.
    let row = [super::reference::PixelTerms {
        alpha: 65535,
        py: 0,
        pcb: i32::MAX / 2,
        pcr: i32::MIN / 2,
    }; 4];
    let (ac, pcb, pcr) = chroma_terms(&row, 1);
    assert_eq!(ac, 4 * 65535);
    assert_eq!(pcb, 4 * 65535 * 448 * 16);
    assert_eq!(pcr, -(4 * 65535 * 448 * 16));
}

#[test]
fn reference_refuses_mismatched_inputs() {
    let r = raster(96, 72);
    let drawn = blank_layer(r);
    let frame = Planes::flat(192, 72, 400, 512, 512);
    let inputs = LayerInputs {
        layer: &drawn,
        matte: None,
        frame: &frame.view(),
        gain: 1.0,
    };
    assert!(build_reference(&inputs).is_err());
    let frame = Planes::flat(96, 72, 400, 512, 512);
    let short = vec![0u16; 10];
    let inputs = LayerInputs {
        layer: &drawn,
        matte: Some(&short),
        frame: &frame.view(),
        gain: 1.0,
    };
    assert!(build_reference(&inputs).is_err());
}

/// GPU: the layer the compute passes build against the CPU reference of the
/// same drawn layer, then the mix of each against the other.
#[cfg(test)]
mod gpu {
    use super::*;
    use crate::compositor::gpu::LayerBuilder;
    use crate::draw::{DrawItem, FieldGraphicsRenderer};
    use crate::gpu::GpuContext;
    use crate::keyer::{Frame, Matte};
    use crate::tests::{BLUE, YELLOW, graphic, overhead};
    use notele_core::field::SurfaceModel;
    use notele_core::geometry::SurfacePoint;
    use notele_core::scene::Shape;

    fn gpu() -> GpuContext {
        let g = GpuContext::new().expect("GPU adapter (lavapipe in CI)");
        eprintln!("adapter: {}", g.describe());
        g
    }

    fn compare(name: &str, gpu_layer: &TileLayer, cpu_layer: &TileLayer, frame: &Planes) {
        assert_eq!(
            gpu_layer.slots(),
            cpu_layer.slots(),
            "{name}: active tiles differ"
        );
        let r = frame.w;
        let (mut a, mut b) = (
            Planes::flat(frame.w, frame.h, 0, 0, 0),
            Planes::flat(frame.w, frame.h, 0, 0, 0),
        );
        for p in [&mut a, &mut b] {
            p.y.copy_from_slice(&frame.y);
            p.cb.copy_from_slice(&frame.cb);
            p.cr.copy_from_slice(&frame.cr);
        }
        mix_planar16(gpu_layer, frame.w, frame.h, &mut a.y, &mut a.cb, &mut a.cr).unwrap();
        mix_reference(cpu_layer, frame.w, frame.h, &mut b.y, &mut b.cb, &mut b.cr).unwrap();
        let mut max_alpha = 0i64;
        let grid = gpu_layer.grid();
        for row in 0..grid.rows {
            for col in 0..grid.cols {
                if let (Some(g), Some(c)) = (gpu_layer.tile(col, row), cpu_layer.tile(col, row)) {
                    for y in 0..TILE_H {
                        for x in 0..TILE_W {
                            max_alpha = max_alpha
                                .max((i64::from(g.alpha(x, y)) - i64::from(c.alpha(x, y))).abs());
                        }
                    }
                }
            }
        }
        let mut off = [0u64; 3];
        let mut max_diff = 0i32;
        for (k, (ga, cb)) in [(&a.y, &b.y), (&a.cb, &b.cb), (&a.cr, &b.cr)]
            .iter()
            .enumerate()
        {
            for (x, y) in ga.iter().zip(cb.iter()) {
                let d = (i32::from(*x) - i32::from(*y)).abs();
                if d != 0 {
                    off[k] += 1;
                }
                max_diff = max_diff.max(d);
            }
        }
        eprintln!(
            "{name}: {} tiles; max |alpha_gpu - alpha_cpu| = {max_alpha} / 65535; samples off by one: Y' {} Cb {} Cr {} of {}; max {max_diff} code",
            gpu_layer.active_tiles(),
            off[0],
            off[1],
            off[2],
            a.y.len() + a.cb.len() + a.cr.len()
        );
        assert!(
            max_alpha <= 1,
            "{name}: alpha differs by more than rounding"
        );
        assert!(
            max_diff <= 1,
            "{name}: mixed samples differ by {max_diff} codes"
        );
        let _ = r;
    }

    #[test]
    #[ignore = "needs a GPU adapter (lavapipe in CI)"]
    fn gpu_layer_matches_cpu_reference_and_reports_readback() {
        let g = gpu();
        let cam = overhead(1000.0);
        let r = cam.raster;
        let renderer = FieldGraphicsRenderer::new(&g, r).unwrap();
        let builder = LayerBuilder::new(&g, r).unwrap();
        let mut rng = Lcg(21);
        let video = Planes::random(r.width, r.height, &mut rng);
        let frame = Frame::upload(&g, &video.view(), None).unwrap();
        // Two stripes (one with texture-through) and a half-opaque area.
        let mut s1 = graphic(
            1,
            Shape::Stripe {
                a: SurfacePoint::new(0.33, -20.0),
                b: SurfacePoint::new(0.33, 20.0),
                width_m: 2.0,
            },
            4.0,
            YELLOW,
        );
        s1.style.texture_through = 0.6;
        let s2 = graphic(
            2,
            Shape::Stripe {
                a: SurfacePoint::new(-40.0, 10.0),
                b: SurfacePoint::new(40.0, 10.0),
                width_m: 1.5,
            },
            2.0,
            BLUE,
        );
        let mut area = graphic(
            3,
            Shape::Area {
                vertices: vec![
                    SurfacePoint::new(-30.0, -30.0),
                    SurfacePoint::new(-10.0, -30.0),
                    SurfacePoint::new(-10.0, -5.0),
                    SurfacePoint::new(-30.0, -5.0),
                ],
                image: None,
            },
            3.0,
            BLUE,
        );
        area.style.opacity = 0.45;
        area.plane = notele_core::scene::Plane::OverAll;
        let items: Vec<DrawItem<'_>> = [&s1, &s2, &area]
            .into_iter()
            .map(|graphic| DrawItem { graphic, gain: 1.0 })
            .collect();
        // A matte with a hole: a 200 x 200 "player" over the first stripe.
        let mut matte_cpu = vec![65535u16; (r.width * r.height) as usize];
        for y in 300..500 {
            for x in 900..1100 {
                matte_cpu[y * r.width as usize + x] = 0;
            }
        }
        let matte = Matte::new(&g, r).unwrap();
        matte.write(&g, &matte_cpu);

        // The drawn layer as the CPU sees it.
        let (drawn, stats) = renderer
            .draw(&g, &cam, &SurfaceModel::Flat, &items)
            .unwrap();
        assert!(stats.iter().all(|s| s.drawn));
        let cpu_layer = build_reference(&LayerInputs {
            layer: &drawn,
            matte: Some(&matte_cpu),
            frame: &video.view(),
            gain: 0.9,
        })
        .unwrap();
        // The same frame through the GPU passes.
        let mut enc = g
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("compositor test"),
            });
        renderer
            .encode(&g, &mut enc, &cam, &SurfaceModel::Flat, &items)
            .unwrap();
        builder
            .encode(&g, &mut enc, &renderer, &frame, Some(&matte), 0.9)
            .unwrap();
        let (gpu_layer, rb) = builder.read_back(&g, enc).unwrap();
        eprintln!(
            "readback: {} tiles, {} bytes; gpu {:.3} ms, header {:.3} ms, tiles {:.3} ms",
            rb.tiles, rb.bytes, rb.gpu_ms, rb.header_ms, rb.tiles_ms
        );
        assert!(gpu_layer.active_tiles() > 0);
        assert_eq!(rb.tiles, gpu_layer.active_tiles());
        compare("stripes+area", &gpu_layer, &cpu_layer, &video);
        // T-PASS on the GPU layer, both layouts.
        let mut p = Planes::flat(r.width, r.height, 0, 0, 0);
        p.y.copy_from_slice(&video.y);
        p.cb.copy_from_slice(&video.cb);
        p.cr.copy_from_slice(&video.cr);
        mix_planar16(
            &gpu_layer, r.width, r.height, &mut p.y, &mut p.cb, &mut p.cr,
        )
        .unwrap();
        let check = pass_check(&gpu_layer, &video.view(), &p.view());
        assert!(check.pass(), "{check:?}");
        let mut v = video.v210();
        let before = v.clone();
        mix_v210(&gpu_layer, r.width, r.height, &mut v).unwrap();
        let bv = FrameView::V210(V210Frame {
            width: r.width,
            height: r.height,
            bytes: &before,
        });
        let av = FrameView::V210(V210Frame {
            width: r.width,
            height: r.height,
            bytes: &v,
        });
        let check = pass_check(&gpu_layer, &bv, &av);
        assert!(check.pass(), "{check:?}");
        // The matte hole left the stripe's alpha at zero there.
        assert_eq!(gpu_layer.alpha_at(963, 400), 0);
        // No matte, V210 frame upload: the same layer apart from the hole.
        let v210_frame = Frame::upload(
            &g,
            &FrameView::V210(V210Frame {
                width: r.width,
                height: r.height,
                bytes: &before,
            }),
            None,
        )
        .unwrap();
        let mut enc = g.device.create_command_encoder(&Default::default());
        renderer
            .encode(&g, &mut enc, &cam, &SurfaceModel::Flat, &items)
            .unwrap();
        builder
            .encode(&g, &mut enc, &renderer, &v210_frame, None, 1.0)
            .unwrap();
        let (gpu2, rb2) = builder.read_back(&g, enc).unwrap();
        eprintln!(
            "readback (no matte, v210 source): {} tiles, {} bytes; gpu {:.3} ms, header {:.3} ms, tiles {:.3} ms",
            rb2.tiles, rb2.bytes, rb2.gpu_ms, rb2.header_ms, rb2.tiles_ms
        );
        let cpu2 = build_reference(&LayerInputs {
            layer: &drawn,
            matte: None,
            frame: &video.view(),
            gain: 1.0,
        })
        .unwrap();
        compare("no matte", &gpu2, &cpu2, &video);
        assert!(gpu2.alpha_at(963, 400) > 0);
    }

    /// The spill in `cs_pixel`: a drawn pixel in a tile's last column must
    /// store the tile to its right too (its first chroma site reads that
    /// pixel), with zero alpha of its own and `ac` at site 0. The hand-made
    /// layer goes straight into the renderer's textures so the GPU build
    /// path is tested on exactly the CPU test's layer. Fails with the
    /// `atomicMax(&tile_slot[t + 1u], 1u)` mark removed from the shader.
    #[test]
    #[ignore = "needs a GPU adapter (lavapipe in CI)"]
    fn gpu_tile_edge_spill_activates_the_next_tile() {
        let g = gpu();
        // 3 x 2 tiles.
        let r = raster(3 * TILE_W, 2 * TILE_H);
        let renderer = FieldGraphicsRenderer::new(&g, r).unwrap();
        let builder = LayerBuilder::new(&g, r).unwrap();
        let mut drawn = blank_layer(r);
        // Tile (0, 0): alpha only on its last column, x = 95.
        for y in 20..30 {
            paint(&mut drawn, 95, y, [1.0, 1.0, 1.0], 0.5, 0.0, 1.0);
        }
        // Tile (1, 1): alpha only on x = 191, half-alpha blue.
        for y in 100..110 {
            paint(&mut drawn, 191, y, [0.0, 0.0, 1.0], 0.5, 0.0, 1.0);
        }
        // Tile (2, 0): the raster's last column; nothing to spill into.
        for y in 20..30 {
            paint(&mut drawn, 287, y, [1.0, 0.0, 0.0], 0.5, 0.0, 1.0);
        }
        let mut rng = Lcg(5);
        let video = Planes::random(r.width, r.height, &mut rng);
        let cpu_layer = build_reference(&LayerInputs {
            layer: &drawn,
            matte: None,
            frame: &video.view(),
            gain: 1.0,
        })
        .unwrap();
        let v210_bytes = video.v210();
        for layout in [
            video.view(),
            FrameView::V210(V210Frame {
                width: r.width,
                height: r.height,
                bytes: &v210_bytes,
            }),
        ] {
            let frame = Frame::upload(&g, &layout, None).unwrap();
            renderer.write_layer(&g, &drawn).unwrap();
            let mut enc = g.device.create_command_encoder(&Default::default());
            builder
                .encode(&g, &mut enc, &renderer, &frame, None, 1.0)
                .unwrap();
            let (gpu_layer, rb) = builder.read_back(&g, enc).unwrap();
            eprintln!(
                "tile edge ({:?}): {} tiles; gpu {:.3} ms, header {:.3} ms, tiles {:.3} ms",
                frame.layout, rb.tiles, rb.gpu_ms, rb.header_ms, rb.tiles_ms
            );
            // The spilled-into tiles are stored: (1, 0) for x = 95 and
            // (2, 1) for x = 191; (2, 0) spills nowhere.
            assert_eq!(gpu_layer.active_tiles(), 5, "{:?}", gpu_layer.slots());
            for (col, row) in [(0, 0), (1, 0), (1, 1), (2, 1), (2, 0)] {
                assert!(
                    gpu_layer.is_active(col, row),
                    "tile ({col}, {row}) not stored"
                );
            }
            assert!(!gpu_layer.is_active(0, 1));
            for ((col, row), (x, y0)) in [((1, 0), (95, 20)), ((2, 1), (191, 100))] {
                let t = gpu_layer.tile(col, row).unwrap();
                assert!(
                    (0..TILE_W).all(|x| (0..TILE_H).all(|y| t.alpha(x, y) == 0)),
                    "tile ({col}, {row}) has alpha of its own"
                );
                for y in 0..TILE_H {
                    let a = gpu_layer.alpha_at(x, row * TILE_H + y);
                    let drawn_row = (y0..y0 + 10).contains(&(row * TILE_H + y));
                    assert_eq!(a > 0, drawn_row);
                    // Site 0 of the right-hand tile: one tap of that pixel.
                    assert_eq!(t.ac(0, y), a, "tile ({col}, {row}) ac at row {y}");
                    assert_eq!(gpu_layer.chroma_at(x.div_ceil(2), row * TILE_H + y).0, a);
                }
            }
            // Same slot table as the reference, same layer within rounding,
            // same mix within one code.
            assert_eq!(gpu_layer.slots(), cpu_layer.slots());
            compare("tile edge", &gpu_layer, &cpu_layer, &video);
            // T-PASS on the GPU layer, both layouts (the V210 tile-edge
            // case: the site at x = 96 is the third 48-pixel block's first
            // chroma word).
            let mut p = Planes::flat(r.width, r.height, 0, 0, 0);
            p.y.copy_from_slice(&video.y);
            p.cb.copy_from_slice(&video.cb);
            p.cr.copy_from_slice(&video.cr);
            let s = mix_planar16(
                &gpu_layer, r.width, r.height, &mut p.y, &mut p.cb, &mut p.cr,
            )
            .unwrap();
            assert_eq!(s.luma_written, 30);
            assert_eq!(s.chroma_sites_written, 50);
            let check = pass_check(&gpu_layer, &video.view(), &p.view());
            assert!(check.pass(), "{check:?}");
            let mut v = video.v210();
            let before = v.clone();
            mix_v210(&gpu_layer, r.width, r.height, &mut v).unwrap();
            let got = unpack(&v, r.width, r.height);
            assert!(got.y == p.y && got.cb == p.cb && got.cr == p.cr);
            let bv = FrameView::V210(V210Frame {
                width: r.width,
                height: r.height,
                bytes: &before,
            });
            let av = FrameView::V210(V210Frame {
                width: r.width,
                height: r.height,
                bytes: &v,
            });
            let check = pass_check(&gpu_layer, &bv, &av);
            assert!(check.pass(), "{check:?}");
            // The spilled site was written.
            assert!(
                p.cb[25 * 144 + 48] != video.cb[25 * 144 + 48]
                    || p.cr[25 * 144 + 48] != video.cr[25 * 144 + 48]
            );
        }
    }

    #[test]
    #[ignore = "needs a GPU adapter (lavapipe in CI)"]
    fn gpu_empty_layer_has_no_tiles() {
        let g = gpu();
        let cam = overhead(1000.0);
        let r = cam.raster;
        let renderer = FieldGraphicsRenderer::new(&g, r).unwrap();
        let builder = LayerBuilder::new(&g, r).unwrap();
        let video = Planes::flat(r.width, r.height, 400, 512, 512);
        let frame = Frame::upload(&g, &video.view(), None).unwrap();
        let mut enc = g.device.create_command_encoder(&Default::default());
        renderer
            .encode(&g, &mut enc, &cam, &SurfaceModel::Flat, &[])
            .unwrap();
        builder
            .encode(&g, &mut enc, &renderer, &frame, None, 1.0)
            .unwrap();
        let (layer, rb) = builder.read_back(&g, enc).unwrap();
        assert_eq!(layer.active_tiles(), 0);
        assert_eq!(rb.bytes, 0);
        eprintln!(
            "empty: gpu {:.3} ms, header {:.3} ms",
            rb.gpu_ms, rb.header_ms
        );
    }
}
