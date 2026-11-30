//! CPU views of a 10-bit 4:2:2 Y'CbCr frame in either SPEC §6.3 layout,
//! and the one chroma rule (D-026 item 3) shared with the GPU keyer:
//!
//! - even pixel `x` uses the co-sited chroma sample `x / 2`;
//! - odd pixel `x` uses the mean of samples `(x - 1) / 2` and `(x + 1) / 2`;
//!   the last odd pixel of a row (no sample `(x + 1) / 2`) uses
//!   `(x - 1) / 2` alone.
//!
//! Samples are returned as `f32` code values (the mean can be `.5`).

use notele_core::video::{V210_BYTES_PER_BLOCK, V210_PIXELS_PER_BLOCK};

/// A `Planar16` frame: Y' at full resolution, Cb and Cr at half horizontal
/// resolution, one 10-bit code per `u16` (SPEC §6.3).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PlanarFrame<'a> {
    pub width: u32,
    pub height: u32,
    pub y: &'a [u16],
    pub cb: &'a [u16],
    pub cr: &'a [u16],
}

/// A `V210` frame: rows of 128-byte blocks of 48 pixels, four little-endian
/// `u32` words per 6 pixels (SPEC §6.3).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct V210Frame<'a> {
    pub width: u32,
    pub height: u32,
    pub bytes: &'a [u8],
}

/// Either layout.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FrameView<'a> {
    Planar16(PlanarFrame<'a>),
    V210(V210Frame<'a>),
}

/// Bytes of one v210 row for `width` pixels (rows are padded to whole
/// 48-pixel, 128-byte blocks).
pub fn v210_row_bytes(width: u32) -> usize {
    width.div_ceil(V210_PIXELS_PER_BLOCK) as usize * V210_BYTES_PER_BLOCK as usize
}

/// Why a frame view is malformed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FrameError {
    /// Zero width or height, or an odd width (4:2:2 needs pairs).
    Size { width: u32, height: u32 },
    /// A plane or the byte buffer is shorter than the layout needs.
    Short {
        what: &'static str,
        need: usize,
        have: usize,
    },
}

impl std::fmt::Display for FrameError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            FrameError::Size { width, height } => {
                write!(f, "frame {width}x{height}: width must be even and both > 0")
            }
            FrameError::Short { what, need, have } => {
                write!(f, "{what}: {have} elements, {need} needed")
            }
        }
    }
}

impl std::error::Error for FrameError {}

impl<'a> PlanarFrame<'a> {
    pub fn check(&self) -> Result<(), FrameError> {
        check_size(self.width, self.height)?;
        let (w, h) = (self.width as usize, self.height as usize);
        let want = |what, need, have| {
            if have < need {
                Err(FrameError::Short { what, need, have })
            } else {
                Ok(())
            }
        };
        want("y plane", w * h, self.y.len())?;
        want("cb plane", w / 2 * h, self.cb.len())?;
        want("cr plane", w / 2 * h, self.cr.len())
    }

    /// The frame as `yuv422p10le` bytes: Y', Cb, Cr planes, little-endian
    /// `u16`, the GPU upload layout.
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(2 * (self.y.len() + self.cb.len() + self.cr.len()));
        for plane in [self.y, self.cb, self.cr] {
            for s in plane {
                out.extend_from_slice(&s.to_le_bytes());
            }
        }
        out
    }
}

impl<'a> V210Frame<'a> {
    pub fn check(&self) -> Result<(), FrameError> {
        check_size(self.width, self.height)?;
        let need = v210_row_bytes(self.width) * self.height as usize;
        if self.bytes.len() < need {
            return Err(FrameError::Short {
                what: "v210 bytes",
                need,
                have: self.bytes.len(),
            });
        }
        Ok(())
    }

    fn word(&self, row: usize, index: usize) -> u32 {
        let o = row * v210_row_bytes(self.width) + 4 * index;
        match self.bytes.get(o..o + 4) {
            Some(b) => u32::from_le_bytes([b[0], b[1], b[2], b[3]]),
            None => 0,
        }
    }

    /// Luma of pixel `x` in `row`: group `x / 6`, position `x % 6` in the
    /// words `Cb0 Y0 Cr0 | Y1 Cb1 Y2 | Cr1 Y3 Cb2 | Y4 Cr2 Y5`.
    pub fn luma(&self, x: usize, row: usize) -> u16 {
        let g = x / 6;
        let (word, shift) = match x % 6 {
            0 => (0, 10),
            1 => (1, 0),
            2 => (1, 20),
            3 => (2, 10),
            4 => (3, 0),
            _ => (3, 20),
        };
        ((self.word(row, 4 * g + word) >> shift) & 0x3ff) as u16
    }

    /// Chroma sample `k` (co-sited with luma `2k`) in `row`: `(cb, cr)`.
    pub fn chroma(&self, k: usize, row: usize) -> (u16, u16) {
        let g = k / 3;
        let (cb_word, cb_shift, cr_word, cr_shift) = match k % 3 {
            0 => (0, 0, 0, 20),
            1 => (1, 10, 2, 0),
            _ => (2, 20, 3, 10),
        };
        let cb = (self.word(row, 4 * g + cb_word) >> cb_shift) & 0x3ff;
        let cr = (self.word(row, 4 * g + cr_word) >> cr_shift) & 0x3ff;
        (cb as u16, cr as u16)
    }
}

fn check_size(width: u32, height: u32) -> Result<(), FrameError> {
    if width == 0 || height == 0 || !width.is_multiple_of(2) {
        return Err(FrameError::Size { width, height });
    }
    Ok(())
}

impl<'a> FrameView<'a> {
    pub fn width(&self) -> u32 {
        match self {
            FrameView::Planar16(p) => p.width,
            FrameView::V210(v) => v.width,
        }
    }

    pub fn height(&self) -> u32 {
        match self {
            FrameView::Planar16(p) => p.height,
            FrameView::V210(v) => v.height,
        }
    }

    pub fn check(&self) -> Result<(), FrameError> {
        match self {
            FrameView::Planar16(p) => p.check(),
            FrameView::V210(v) => v.check(),
        }
    }

    /// Luma code of pixel `(x, row)`.
    pub fn luma(&self, x: usize, row: usize) -> u16 {
        match self {
            FrameView::Planar16(p) => p.y.get(row * p.width as usize + x).copied().unwrap_or(0),
            FrameView::V210(v) => v.luma(x, row),
        }
    }

    /// Chroma sample `k` of `row`: `(cb, cr)`.
    pub fn chroma(&self, k: usize, row: usize) -> (u16, u16) {
        match self {
            FrameView::Planar16(p) => {
                let i = row * (p.width as usize / 2) + k;
                (
                    p.cb.get(i).copied().unwrap_or(0),
                    p.cr.get(i).copied().unwrap_or(0),
                )
            }
            FrameView::V210(v) => v.chroma(k, row),
        }
    }

    /// The colour of pixel `(x, row)` as `[y, cb, cr]` code values by the
    /// chroma rule (module docs).
    pub fn colour(&self, x: usize, row: usize) -> [f32; 3] {
        let y = f32::from(self.luma(x, row));
        let (cb, cr) = pixel_chroma(self.width() as usize, x, |k| self.chroma(k, row));
        [y, cb, cr]
    }
}

/// The chroma rule for pixel `x` of a row of `width` pixels, given the
/// row's chroma samples through `sample(k)`.
pub fn pixel_chroma(width: usize, x: usize, sample: impl Fn(usize) -> (u16, u16)) -> (f32, f32) {
    if x.is_multiple_of(2) {
        let (cb, cr) = sample(x / 2);
        return (f32::from(cb), f32::from(cr));
    }
    // For odd x, (x - 1) / 2 is x / 2 and (x + 1) / 2 is x / 2 + 1.
    let (cb0, cr0) = sample(x / 2);
    if x + 1 >= width {
        return (f32::from(cb0), f32::from(cr0));
    }
    let (cb1, cr1) = sample(x / 2 + 1);
    (
        0.5 * (f32::from(cb0) + f32::from(cb1)),
        0.5 * (f32::from(cr0) + f32::from(cr1)),
    )
}

/// Packs a planar frame as v210 (tests and tools; the engine's SDI path has
/// its own packer).
pub fn pack_v210(p: &PlanarFrame<'_>) -> Vec<u8> {
    let w = p.width as usize;
    let cw = w / 2;
    let row_bytes = v210_row_bytes(p.width);
    let mut out = Vec::with_capacity(row_bytes * p.height as usize);
    let word = |out: &mut Vec<u8>, a: u16, b: u16, c: u16| {
        let v = u32::from(a) | (u32::from(b) << 10) | (u32::from(c) << 20);
        out.extend_from_slice(&v.to_le_bytes());
    };
    for j in 0..p.height as usize {
        let start = out.len();
        let get = |s: &[u16], k: usize| s.get(k).copied().unwrap_or(0);
        let groups = w.div_ceil(6);
        for g in 0..groups {
            let y = |k: usize| get(p.y, j * w + (g * 6 + k).min(w - 1)).min(0x3ff);
            let cb = |k: usize| get(p.cb, j * cw + (g * 3 + k).min(cw - 1)).min(0x3ff);
            let cr = |k: usize| get(p.cr, j * cw + (g * 3 + k).min(cw - 1)).min(0x3ff);
            // Samples past the row end (partial group) repeat the last ones.
            word(&mut out, cb(0), y(0), cr(0));
            word(&mut out, y(1), cb(1), y(2));
            word(&mut out, cr(1), y(3), cb(2));
            word(&mut out, y(4), cr(2), y(5));
        }
        out.resize(start + row_bytes, 0);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn planar(w: u32, h: u32) -> (Vec<u16>, Vec<u16>, Vec<u16>) {
        let (wu, hu) = (w as usize, h as usize);
        let y: Vec<u16> = (0..wu * hu).map(|i| ((i * 7) % 1020 + 4) as u16).collect();
        let cb: Vec<u16> = (0..wu / 2 * hu)
            .map(|i| ((i * 11) % 1020 + 4) as u16)
            .collect();
        let cr: Vec<u16> = (0..wu / 2 * hu)
            .map(|i| ((i * 13) % 1020 + 4) as u16)
            .collect();
        (y, cb, cr)
    }

    #[test]
    fn chroma_rule() {
        let samples = [(100u16, 200u16), (110, 220), (130, 260)];
        let s = |k: usize| samples[k];
        assert_eq!(pixel_chroma(6, 0, s), (100.0, 200.0));
        assert_eq!(pixel_chroma(6, 1, s), (105.0, 210.0));
        assert_eq!(pixel_chroma(6, 2, s), (110.0, 220.0));
        assert_eq!(pixel_chroma(6, 3, s), (120.0, 240.0));
        assert_eq!(pixel_chroma(6, 4, s), (130.0, 260.0));
        // The last odd pixel has no sample to its right.
        assert_eq!(pixel_chroma(6, 5, s), (130.0, 260.0));
    }

    #[test]
    fn v210_and_planar_views_give_the_same_colours() {
        let (w, h) = (54u32, 3u32);
        let (y, cb, cr) = planar(w, h);
        let p = PlanarFrame {
            width: w,
            height: h,
            y: &y,
            cb: &cb,
            cr: &cr,
        };
        p.check().unwrap();
        let bytes = pack_v210(&p);
        assert_eq!(bytes.len(), 2 * 128 * 3);
        let v = V210Frame {
            width: w,
            height: h,
            bytes: &bytes,
        };
        v.check().unwrap();
        let (a, b) = (FrameView::Planar16(p), FrameView::V210(v));
        for row in 0..h as usize {
            for x in 0..w as usize {
                assert_eq!(a.colour(x, row), b.colour(x, row), "({x}, {row})");
            }
        }
        // First group by hand: Cb0 | Y0 << 10 | Cr0 << 20.
        let w0 = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
        assert_eq!(
            w0,
            u32::from(cb[0]) | u32::from(y[0]) << 10 | u32::from(cr[0]) << 20
        );
        assert_eq!(p.to_bytes().len(), 2 * (y.len() + cb.len() + cr.len()));
    }

    #[test]
    fn malformed_views_are_refused() {
        let (y, cb, cr) = planar(8, 2);
        let short = PlanarFrame {
            width: 8,
            height: 2,
            y: &y[..10],
            cb: &cb,
            cr: &cr,
        };
        assert!(matches!(
            short.check(),
            Err(FrameError::Short {
                what: "y plane",
                ..
            })
        ));
        let odd = PlanarFrame {
            width: 7,
            height: 2,
            y: &y,
            cb: &cb,
            cr: &cr,
        };
        assert_eq!(
            odd.check(),
            Err(FrameError::Size {
                width: 7,
                height: 2
            })
        );
        let v = V210Frame {
            width: 48,
            height: 2,
            bytes: &[0u8; 128],
        };
        assert!(matches!(v.check(), Err(FrameError::Short { .. })));
        assert!(
            !FrameError::Size {
                width: 0,
                height: 0
            }
            .to_string()
            .is_empty()
        );
    }
}
