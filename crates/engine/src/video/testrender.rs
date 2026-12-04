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
    FILL_SCALE, TILE_BYTES, TILE_H, TILE_W, TILE_WORDS, TileMut, clamp_pc, tile_index, tiles_for,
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
/// Graphic luma (10-bit code).
pub const BOX_Y: u32 = 700;
/// Graphic Cb (10-bit code).
pub const BOX_CB: i64 = 300;
/// Graphic Cr (10-bit code).
pub const BOX_CR: i64 = 800;

/// `Y'_g16 - 64 * 16`: the box's luma excursion in 1/16 codes; `P_Y` of a
/// pixel is `A_q * BOX_Y_EXCURSION16`.
pub const BOX_Y_EXCURSION16: i32 = (BOX_Y as i32 - 64) * FILL_SCALE;
/// `Cb_g16 - 512 * 16`.
pub const BOX_CB_EXCURSION16: i64 = (BOX_CB - 512) * FILL_SCALE as i64;
/// `Cr_g16 - 512 * 16`.
pub const BOX_CR_EXCURSION16: i64 = (BOX_CR - 512) * FILL_SCALE as i64;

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
/// the sorted indices of the tiles it touches into `mask`, in the merged
/// tile layout (D-035 a) exactly as the compositor writes it: per pixel
/// `alpha = A_q` and `py = A_q * (Y'_g16 - 64 * 16)`; per chroma site
/// `ac = A(x-1) + 2 A(x) + A(x+1)` (alpha 0 outside the raster, the
/// neighbour's alpha across a tile edge) and `pc = Σ [1 2 1] A (C_g16 -
/// 512 * 16)` clamped to `|pc| <= ac * 448 * 16`. A tile is in the mask when
/// any of its words is non-zero, so a drawn pixel in a tile's last column
/// marks the tile to its right too (D-034 d). Tiles in the box's footprint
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
    // Alpha of column `x`; 0 outside the raster.
    let alpha = |x: i64| -> u32 {
        if x < 0 || x >= i64::from(raster.width) {
            0
        } else {
            box_alpha(x as u32, x0)
        }
    };
    fn tile_of(words: &mut [u32], x: u32, y: u32, tiles_x: u32) -> Option<TileMut<'_>> {
        let t = tile_index(x, y, tiles_x) as usize;
        TileMut::new(&mut words[t * TILE_WORDS..])
    }
    for y in y0..y1 {
        for x in x0..x1 {
            let a = alpha(i64::from(x));
            if a == 0 {
                continue;
            }
            let Some(mut tile) = tile_of(words, x, y, tiles_x) else {
                continue;
            };
            tile.set_alpha(x % TILE_W, y % TILE_H, a);
            tile.set_py(x % TILE_W, y % TILE_H, a as i32 * BOX_Y_EXCURSION16);
        }
        for k in fx0 / 2..fx1.div_ceil(2) {
            let xc = i64::from(k * 2);
            let ac = alpha(xc - 1) + 2 * alpha(xc) + alpha(xc + 1);
            if ac == 0 {
                continue;
            }
            // A flat fill: the filter of `A (C - 512)` is `ac (C - 512)`.
            let pcb = clamp_pc(ac, i64::from(ac) * BOX_CB_EXCURSION16);
            let pcr = clamp_pc(ac, i64::from(ac) * BOX_CR_EXCURSION16);
            let Some(mut tile) = tile_of(words, k * 2, y, tiles_x) else {
                continue;
            };
            tile.set_chroma(k % (TILE_W / 2), y % TILE_H, ac, pcb, pcr);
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
    use crate::video::layer::{CHROMA_ALPHA_FULL, CHROMA_EXCURSION, MaskRef, TileRef, TileSet};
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
            let tile = TileRef::new(&words[t as usize * TILE_WORDS..]).unwrap();
            let (tx, ty) = (t % tiles_x, t / tiles_x);
            for r in 0..TILE_H {
                let y = ty * TILE_H + r;
                for c in 0..TILE_W {
                    let x = tx * TILE_W + c;
                    let a = tile.alpha(c, r);
                    let py = tile.py(c, r);
                    assert_eq!(
                        a,
                        box_alpha(x, x0) * u32::from((y0..y0 + BOX_H).contains(&y)),
                        "frame {n} ({x},{y})"
                    );
                    if a != 0 {
                        // The writer's exact P_Y at scale 65535 * 16.
                        assert_eq!(py, a as i32 * ((BOX_Y as i32 - 64) * 16));
                        assert!(
                            (x0..x0 + BOX_W).contains(&x) && (y0..y0 + BOX_H).contains(&y),
                            "luma outside the box"
                        );
                        luma_nonzero += 1;
                    } else {
                        assert_eq!(py, 0, "zero alpha carries zero P_Y");
                    }
                }
                for j in 0..TILE_W / 2 {
                    let (ac, pcb, pcr) = (tile.ac(j, r), tile.pcb(j, r), tile.pcr(j, r));
                    assert!(ac <= CHROMA_ALPHA_FULL);
                    let bound = i64::from(ac) * i64::from(CHROMA_EXCURSION) * 16;
                    assert!(
                        i64::from(pcb).abs() <= bound,
                        "frame {n}: pcb outside the clamp"
                    );
                    assert!(
                        i64::from(pcr).abs() <= bound,
                        "frame {n}: pcr outside the clamp"
                    );
                    if ac != 0 {
                        chroma_nonzero += 1;
                        let cx = tx * (TILE_W / 2) + j;
                        let xc = cx * 2;
                        assert!(
                            xc + 1 >= x0 && xc <= x0 + BOX_W,
                            "chroma outside the box footprint"
                        );
                        assert!((y0..y0 + BOX_H).contains(&y));
                        // The writer's exact words: the [1 2 1] filter of
                        // the box alpha (0 outside the raster) and of the
                        // premultiplied flat-fill excursion at 1/16 code.
                        let a_at = |x: i64| -> i64 {
                            if x < 0 || x >= i64::from(raster.width) {
                                0
                            } else {
                                i64::from(box_alpha(x as u32, x0))
                            }
                        };
                        let xc = i64::from(xc);
                        let sum = a_at(xc - 1) + 2 * a_at(xc) + a_at(xc + 1);
                        assert_eq!(i64::from(ac), sum);
                        assert_eq!(i64::from(pcb), sum * (BOX_CB - 512) * 16);
                        assert_eq!(i64::from(pcr), sum * (BOX_CR - 512) * 16);
                    } else {
                        assert_eq!((pcb, pcr), (0, 0));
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
        // Inside the box the picture became the graphic, exactly.
        let w = raster.width as usize;
        let mid = (y0 as usize + 50) * w + x0 as usize + 80;
        assert_eq!(oy[mid], BOX_Y as u16);
        assert_eq!(ocb[mid / 2], BOX_CB as u16);
        assert_eq!(ocr[mid / 2], BOX_CR as u16);
        // Every full-alpha column of the box reads the fill; the edge
        // pixels (alpha 0) keep the video.
        let row = (y0 as usize + 20) * w;
        for x in x0 + RAMP_PX..x0 + BOX_W - RAMP_PX {
            assert_eq!(oy[row + x as usize], BOX_Y as u16, "frame {n} x {x}");
        }
        assert_eq!(oy[row + x0 as usize], y[row + x0 as usize]);
        assert_eq!(
            oy[row + (x0 + BOX_W - 1) as usize],
            y[row + (x0 + BOX_W - 1) as usize]
        );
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
