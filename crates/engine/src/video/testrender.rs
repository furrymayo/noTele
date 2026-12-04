//! The built-in test render (SPEC §11.3; stands in for card M4-04's render
//! in tests and the Prove run). This module holds its deterministic layer,
//! [`layer_for`]: a box whose position depends on the frame number, with
//! soft left and right edges, written in the tile encoding of
//! `video::layer` exactly as a real render would write it.
//!
//! The box never touches rows 0..71 (the frame-code row stays clean) and
//! stays inside the raster, which must be at least 384 x 288.
//!
//! [`run_test_render`] is the render thread: it attaches to the frame and
//! layer rings like a real render, draws the layer of every new frame and
//! commits it, with two scripted faults (a late commit every k-th frame, and
//! dying inside a slot) so the core's clean fallbacks can be tested.

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use notele_core::geometry::ImageSize;
use notele_core::time::{FrameId, MonoNs};
use notele_ipc::{FrameRingReader, LayerRingSpec, LayerRingWriter};

use super::clock::{SPIN_NS, layer_deadline, sleep_until};
use super::config::TestRenderConfig;
use super::layer::{
    ChromaSite, TILE_BYTES, TILE_H, TILE_W, TILE_WORDS, chroma_word_index, luma_word,
    luma_word_index, tile_index, tiles_for,
};

/// How long after the layer deadline a scripted late commit lands.
pub const LATE_BY_NS: u64 = 2_000_000;

/// What the render thread needs.
#[derive(Clone, Debug)]
pub struct RenderArgs {
    pub frame_ring: String,
    pub layer_ring: String,
    pub spec: LayerRingSpec,
    pub raster: ImageSize,
    pub faults: TestRenderConfig,
}

/// The test render thread (DESIGN §10.3). Returns when `stop` is set, when
/// the first frame at or after the scripted death frame is reached (the
/// slot is left open, which the core reads as `Busy`), or with the first
/// ring error.
pub fn run_test_render(args: &RenderArgs, stop: &AtomicBool) -> Result<(), String> {
    let mut reader = FrameRingReader::open(&args.frame_ring).map_err(|e| e.to_string())?;
    let mut writer =
        LayerRingWriter::attach(&args.layer_ring, &args.spec).map_err(|e| e.to_string())?;
    let run = writer.run();
    let tile_count = args.spec.tile_count as usize;
    let mut words = vec![0u32; tile_count * TILE_WORDS];
    let mut mask: Vec<u32> = Vec::new();
    let mut tile = vec![0u8; TILE_BYTES as usize];
    let mut last: Option<FrameId> = None;
    while !stop.load(Ordering::Acquire) {
        let Some(f) = reader.latest() else {
            std::thread::sleep(Duration::from_micros(500));
            continue;
        };
        if last == Some(f) {
            std::thread::sleep(Duration::from_micros(500));
            continue;
        }
        last = Some(f);
        let n = f.0;
        let captured_at = reader
            .read_with(f, |v| v.info().meta.captured_at)
            .map_or(MonoNs(0), |(_, t)| t);
        // The first frame at or after the scripted one: the render draws
        // only the latest captured frame, so on a stalled host the exact
        // frame may never be seen (a late commit of frame N-1 lands after
        // frame N+1 was captured), and the death must still happen.
        if args.faults.die_at_frame.is_some_and(|d| n >= d) {
            // Begin and never commit: the slot stays odd.
            let _open = writer.begin(run, f).map_err(|e| e.to_string())?;
            return Ok(());
        }
        layer_for(n, args.raster, &mut words, &mut mask);
        let mut slot = writer.begin(run, f).map_err(|e| e.to_string())?;
        for &t in &mask {
            let s = t as usize * TILE_WORDS;
            for (dst, w) in tile
                .as_chunks_mut::<4>()
                .0
                .iter_mut()
                .zip(&words[s..s + TILE_WORDS])
            {
                *dst = w.to_le_bytes();
            }
            slot.write_tile(t, &tile).map_err(|e| e.to_string())?;
        }
        let k = args.faults.late_every;
        if k > 0 && n % k == k - 1 {
            let late = MonoNs(layer_deadline(captured_at).0.saturating_add(LATE_BY_NS));
            sleep_until(late, SPIN_NS);
        }
        slot.commit(0).map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// Box width in pixels.
pub const BOX_W: u32 = 160;
/// Box height in pixels.
pub const BOX_H: u32 = 100;
/// Pixels over which the left and right edges ramp from 0 to full alpha.
pub const RAMP_PX: u32 = 6;
/// Graphic luma.
pub const BOX_Y: u32 = 700;
/// Graphic Cb.
pub const BOX_CB: i64 = 300;
/// Graphic Cr.
pub const BOX_CR: i64 = 800;

/// Top-left corner of frame `n`'s box.
pub fn box_origin(n: u64, raster: ImageSize) -> (u32, u32) {
    let xr = u64::from(raster.width.saturating_sub(288)).max(1);
    let yr = u64::from(raster.height.saturating_sub(216)).max(1);
    let x0 = TILE_W as u64 + (n * 8) % xr;
    let y0 = TILE_H as u64 + (n * 4) % yr;
    (x0 as u32, y0 as u32)
}

/// Luma alpha of column `x` in a box starting at `x0`: 0 at the edge
/// pixels, rising linearly over [`RAMP_PX`] pixels, full inside.
pub fn box_alpha(x: u32, x0: u32) -> u32 {
    if x < x0 || x >= x0 + BOX_W {
        return 0;
    }
    let d = (x - x0).min(x0 + BOX_W - 1 - x);
    if d >= RAMP_PX {
        65_535
    } else {
        65_535 * d / RAMP_PX
    }
}

/// Writes frame `n`'s layer into `words` (tile `t` at `t * TILE_WORDS`) and
/// the sorted indices of the tiles it touches into `mask`. Tiles it touches
/// are cleared first; other tiles are left alone (they are not in the mask
/// and are never read). Does nothing if the raster is not whole tiles or
/// `words` is too small.
pub fn layer_for(n: u64, raster: ImageSize, words: &mut [u32], mask: &mut Vec<u32>) {
    mask.clear();
    let Some((tiles_x, tiles_y)) = tiles_for(raster) else {
        return;
    };
    if words.len() < (tiles_x * tiles_y) as usize * TILE_WORDS {
        return;
    }
    let (x0, y0) = box_origin(n, raster);
    let x1 = (x0 + BOX_W).min(raster.width);
    let y1 = (y0 + BOX_H).min(raster.height);
    // The chroma footprint reaches one pixel beyond the box on each side.
    let fx0 = x0.saturating_sub(2);
    let fx1 = (x1 + 2).min(raster.width);
    let tx0 = fx0 / TILE_W;
    let tx1 = (fx1 - 1) / TILE_W;
    let ty0 = y0 / TILE_H;
    let ty1 = (y1 - 1) / TILE_H;
    for ty in ty0..=ty1 {
        for tx in tx0..=tx1 {
            let t = (ty * tiles_x + tx) as usize;
            words[t * TILE_WORDS..(t + 1) * TILE_WORDS].fill(0);
        }
    }
    let alpha = |x: u32| box_alpha(x, x0);
    for y in y0..y1 {
        for x in x0..x1 {
            let a = alpha(x);
            if a == 0 {
                continue;
            }
            let t = tile_index(x, y, tiles_x) as usize;
            words[t * TILE_WORDS + luma_word_index(x, y)] = luma_word(a, BOX_Y);
        }
        for cx in fx0 / 2..fx1.div_ceil(2) {
            let xc = cx * 2;
            let xl = xc.saturating_sub(1);
            let xr = (xc + 1).min(raster.width - 1);
            let sum = i64::from(alpha(xl)) + 2 * i64::from(alpha(xc)) + i64::from(alpha(xr));
            if sum == 0 {
                continue;
            }
            let a_c4 = sum as u32;
            let site = ChromaSite {
                a_c4,
                p_cb4: ChromaSite::clamp_p(a_c4, sum * (BOX_CB - 512)),
                p_cr4: ChromaSite::clamp_p(a_c4, sum * (BOX_CR - 512)),
            };
            let t = tile_index(xc, y, tiles_x) as usize;
            let i = t * TILE_WORDS + chroma_word_index(cx, y);
            words[i..i + 3].copy_from_slice(&site.to_words());
        }
    }
    for ty in ty0..=ty1 {
        for tx in tx0..=tx1 {
            let t = ty * tiles_x + tx;
            let tile = &words[t as usize * TILE_WORDS..(t as usize + 1) * TILE_WORDS];
            if tile.iter().any(|&w| w != 0) {
                mask.push(t);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::video::layer::{ALPHA4_MAX, MaskRef, TILE_ROW_WORDS, TileSet, decode_luma};
    use crate::video::mix::mix_reference;
    use notele_core::conformance::SplitMix64;
    use notele_core::video::{MAX_LEGAL_CODE_10, MIN_LEGAL_CODE_10};

    fn check_layer(n: u64, raster: ImageSize, rng: &mut SplitMix64) {
        let (tiles_x, tiles_y) = tiles_for(raster).unwrap();
        let mut words = vec![0xFFFF_FFFFu32; (tiles_x * tiles_y) as usize * TILE_WORDS];
        let mut mask = vec![99u32];
        layer_for(n, raster, &mut words, &mut mask);
        assert!(
            !mask.is_empty(),
            "frame {n}: the box touches at least one tile"
        );
        assert!(
            mask.windows(2).all(|w| w[0] < w[1]),
            "mask sorted and unique"
        );
        assert!(
            mask.iter().all(|&t| t < tiles_x * tiles_y),
            "inside the raster"
        );
        // Row 0..71 (tile row 0) is never touched: no mask tile in tile
        // row 0 and every word of tile row 0 in masked tiles is zero alpha.
        assert!(
            mask.iter().all(|&t| t / tiles_x >= 1),
            "frame {n}: mask {mask:?} touches tile row 0"
        );
        let (x0, y0) = box_origin(n, raster);
        assert!(x0 >= 96 && y0 >= 72);
        assert!(
            x0 + BOX_W < raster.width && y0 + BOX_H < raster.height,
            "box inside the raster"
        );
        let mut luma_nonzero = 0u64;
        let mut chroma_nonzero = 0u64;
        for &t in &mask {
            let tile = &words[t as usize * TILE_WORDS..(t as usize + 1) * TILE_WORDS];
            let (tx, ty) = (t % tiles_x, t / tiles_x);
            for r in 0..TILE_H {
                let y = ty * TILE_H + r;
                let row = &tile[(r as usize) * TILE_ROW_WORDS..(r as usize + 1) * TILE_ROW_WORDS];
                for (c, &w) in row[..TILE_W as usize].iter().enumerate() {
                    let x = tx * TILE_W + c as u32;
                    let (a, yg) = decode_luma(w);
                    assert_eq!(
                        a,
                        box_alpha(x, x0) * u32::from((y0..y0 + BOX_H).contains(&y)),
                        "frame {n} ({x},{y})"
                    );
                    if a != 0 {
                        assert_eq!(yg, BOX_Y);
                        assert!(
                            (x0..x0 + BOX_W).contains(&x) && (y0..y0 + BOX_H).contains(&y),
                            "luma outside the box"
                        );
                        luma_nonzero += 1;
                    } else {
                        assert_eq!(w, 0, "zero alpha words are all-zero");
                    }
                }
                for (j, s) in row[TILE_W as usize..].as_chunks::<3>().0.iter().enumerate() {
                    let site = ChromaSite::from_words(s);
                    assert!(site.a_c4 <= ALPHA4_MAX);
                    let bound = 448 * i64::from(site.a_c4);
                    assert!(
                        i64::from(site.p_cb4).abs() <= bound,
                        "frame {n}: p_cb4 outside the clamp"
                    );
                    assert!(
                        i64::from(site.p_cr4).abs() <= bound,
                        "frame {n}: p_cr4 outside the clamp"
                    );
                    if site.a_c4 != 0 {
                        chroma_nonzero += 1;
                        let cx = tx * (TILE_W / 2) + j as u32;
                        let xc = cx * 2;
                        assert!(
                            xc + 1 >= x0 && xc <= x0 + BOX_W,
                            "chroma outside the box footprint"
                        );
                        assert!((y0..y0 + BOX_H).contains(&y));
                        // The writer's exact words.
                        let xl = xc.saturating_sub(1);
                        let xr = (xc + 1).min(raster.width - 1);
                        let sum = i64::from(box_alpha(xl, x0))
                            + 2 * i64::from(box_alpha(xc, x0))
                            + i64::from(box_alpha(xr, x0));
                        assert_eq!(i64::from(site.a_c4), sum);
                        assert_eq!(i64::from(site.p_cb4), sum * (BOX_CB - 512));
                        assert_eq!(i64::from(site.p_cr4), sum * (BOX_CR - 512));
                    } else {
                        assert_eq!(*s, [0, 0, 0]);
                    }
                }
            }
        }
        // 158 columns with non-zero alpha (the two edge pixels are 0) x 100 rows.
        assert_eq!(luma_nonzero, u64::from((BOX_W - 2) * BOX_H));
        assert!(chroma_nonzero >= u64::from((BOX_W / 2 - 1) * BOX_H));
        // Tiles not in the mask were left alone (the sentinel survives)
        // unless they are in the cleared bounding box.
        let untouched = (0..tiles_x * tiles_y)
            .filter(|t| !mask.contains(t))
            .filter(|&t| words[t as usize * TILE_WORDS] == 0xFFFF_FFFF)
            .count();
        assert!(untouched + mask.len() + 4 >= (tiles_x * tiles_y) as usize);

        // Mixes legally over random video: every sample in 4..=1019.
        let tiles = TileSet {
            mask: MaskRef::Tiles(&mask),
            words: &words,
            tiles_x,
            tiles_y,
        };
        let np = (raster.width * raster.height) as usize;
        let mut samples = |k: usize| {
            (0..k)
                .map(|_| (rng.next_u64() % 1024) as u16)
                .collect::<Vec<u16>>()
        };
        let (y, cb, cr) = (samples(np), samples(np / 2), samples(np / 2));
        // Legal video in, legal video out.
        let legal = |v: &[u16]| {
            v.iter()
                .map(|&s| s.clamp(MIN_LEGAL_CODE_10, MAX_LEGAL_CODE_10))
                .collect::<Vec<u16>>()
        };
        let (y, cb, cr) = (legal(&y), legal(&cb), legal(&cr));
        let (oy, ocb, ocr) = mix_reference((&y, &cb, &cr), raster.width, raster.height, &tiles);
        for v in oy.iter().chain(&ocb).chain(&ocr) {
            assert!((MIN_LEGAL_CODE_10..=MAX_LEGAL_CODE_10).contains(v));
        }
        // Row 0 identical (frame code row untouched).
        assert_eq!(&oy[..raster.width as usize], &y[..raster.width as usize]);
        // Inside the box the luma became the graphic.
        let w = raster.width as usize;
        let mid = (y0 as usize + 50) * w + x0 as usize + 80;
        assert_eq!(oy[mid], BOX_Y as u16);
        assert_eq!(ocb[mid / 2], BOX_CB as u16);
        assert_eq!(ocr[mid / 2], BOX_CR as u16);
    }

    #[test]
    fn layer_is_deterministic_legal_and_keeps_row_zero() {
        let mut rng = SplitMix64::new(3);
        let small = ImageSize {
            width: 384,
            height: 288,
        };
        for n in [0u64, 1, 7, 11, 12, 13, 95, 96, 1000, 123_456] {
            check_layer(n, small, &mut rng);
        }
        check_layer(5, ImageSize::HD_1080, &mut rng);
        check_layer(777, ImageSize::HD_1080, &mut rng);
        // Deterministic: two calls give the same words and mask.
        let (tx, ty) = tiles_for(small).unwrap();
        let mut a = vec![0u32; (tx * ty) as usize * TILE_WORDS];
        let mut b = vec![7u32; (tx * ty) as usize * TILE_WORDS];
        let (mut ma, mut mb) = (Vec::new(), Vec::new());
        layer_for(42, small, &mut a, &mut ma);
        layer_for(42, small, &mut b, &mut mb);
        assert_eq!(ma, mb);
        for &t in &ma {
            assert_eq!(
                a[t as usize * TILE_WORDS..(t as usize + 1) * TILE_WORDS],
                b[t as usize * TILE_WORDS..(t as usize + 1) * TILE_WORDS]
            );
        }
        // The box moves with n.
        assert_ne!(box_origin(0, small), box_origin(1, small));
        assert_eq!(box_origin(0, small), (96, 72));
        // Too small a raster or buffer: nothing written, empty mask.
        let mut m = vec![1u32];
        layer_for(
            0,
            ImageSize {
                width: 100,
                height: 100,
            },
            &mut a,
            &mut m,
        );
        assert!(m.is_empty());
        let mut short = vec![0u32; 10];
        layer_for(0, small, &mut short, &mut m);
        assert!(m.is_empty());
    }
}
