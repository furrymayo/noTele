//! Palette scoring and validation (SPEC §10.2; D-027 item 1).
//!
//! The score of a colour `c` (Y', Cb, Cr as code values) against one entry
//! with centre `m`, inner semi-axes `a` and outer semi-axes `b`:
//!
//! ```text
//! d_i = || (c - m) / a ||      d_o = || (c - m) / b ||     (per axis, Euclidean)
//! d_i <= 1          -> 1
//! d_o >= 1          -> 0
//! otherwise         -> d_i (1 - d_o) / (d_i - d_o)
//! ```
//!
//! The last line is linear in distance along the ray from the centre
//! between the inner surface (where it is 1) and the outer surface (where
//! it is 0). Identical ellipsoids give a hard edge.
//!
//! **Blends** (D-027 l). At every paint edge (anti-aliasing) and across a
//! thin far line the pixel colour is a mixture of two field colours, and
//! with 4:2:2 sampling luma and chroma mix with different weights (chroma
//! is smeared over two or more pixels), so such colours lie in neither
//! ellipsoid. The preset declares which include groups touch
//! ([`KeyerPreset::blend`]); for every implied pair of include entries
//! `(A, B)` the blend score of `c` is the ellipsoid score against a point
//! interpolated between the two entries with separate luma and chroma
//! weights:
//!
//! ```text
//! t_y = clamp((c_y - A_y) / (B_y - A_y), 0, 1)            (0 when B_y == A_y)
//! d   = (B_cb - A_cb, B_cr - A_cr)
//! t_c = clamp(dot((c_cb - A_cb, c_cr - A_cr), d) / dot(d, d), 0, 1)   (0 when d == 0)
//! p   = (lerp(A_y, B_y, t_y), lerp(A_cb, B_cb, t_c), lerp(A_cr, B_cr, t_c))
//! inner = (lerp(A.inner_y, B.inner_y, t_y), lerp(A.inner_cb, B.inner_cb, t_c), lerp(A.inner_cr, B.inner_cr, t_c))
//! outer = likewise
//! blend score = ellipsoid score of c against (p, inner, outer)
//! ```
//!
//! The key of a colour is `s_in * (1 - s_ex)` with `s_in` the largest
//! include score over the entries and the blend pairs, and `s_ex` the
//! largest exclude score (0 for an empty list): exclude wins over include.
//! Blends apply to include entries only.

use crate::{KeyerPreset, PaletteEntry, YCbCr10};
use std::fmt;

/// Largest 10-bit code.
pub const MAX_CODE: u16 = 1023;

/// Why a palette entry or preset is invalid.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PaletteError {
    /// `inner[axis]` is not finite and `> 0`.
    Inner {
        list: &'static str,
        index: usize,
        axis: usize,
    },
    /// `outer[axis]` is not finite or is below `inner[axis]`.
    Outer {
        list: &'static str,
        index: usize,
        axis: usize,
    },
    /// A centre code is above 1023.
    Centre {
        list: &'static str,
        index: usize,
        axis: usize,
    },
    /// `camera` or `lighting` is not `[a-z0-9-]+`.
    Slug { field: &'static str, value: String },
    /// An entry's `group` is neither empty nor `[a-z0-9-]+`.
    Group {
        list: &'static str,
        index: usize,
        value: String,
    },
    /// A `blend` item names a group that no include entry has.
    BlendGroup { index: usize, group: String },
    /// The blends imply more than [`MAX_BLEND_PAIRS`] entry pairs.
    BlendPairs { count: usize },
    /// No include entry: nothing could ever be painted.
    NoInclude,
    /// Invalid optional floor difference parameters.
    Difference(String),
}

/// Most include-entry pairs the blends of one preset may imply.
pub const MAX_BLEND_PAIRS: usize = 2048;

impl fmt::Display for PaletteError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let axis = |a: usize| ["y", "cb", "cr"].get(a).copied().unwrap_or("?");
        match self {
            PaletteError::Inner {
                list,
                index,
                axis: a,
            } => write!(
                f,
                "{list}[{index}].inner.{}: must be finite and > 0",
                axis(*a)
            ),
            PaletteError::Outer {
                list,
                index,
                axis: a,
            } => write!(
                f,
                "{list}[{index}].outer.{}: must be finite and >= inner",
                axis(*a)
            ),
            PaletteError::Centre {
                list,
                index,
                axis: a,
            } => write!(
                f,
                "{list}[{index}].centre.{}: code must be 0..=1023",
                axis(*a)
            ),
            PaletteError::Slug { field, value } => {
                write!(f, "{field}: '{value}' is not [a-z0-9-]+")
            }
            PaletteError::Group { list, index, value } => {
                write!(f, "{list}[{index}].group: '{value}' is not [a-z0-9-]+")
            }
            PaletteError::BlendGroup { index, group } => {
                write!(f, "blend[{index}]: no include entry has group '{group}'")
            }
            PaletteError::BlendPairs { count } => write!(
                f,
                "blend: {count} entry pairs implied; the limit is {MAX_BLEND_PAIRS}"
            ),
            PaletteError::Difference(e) => write!(f, "difference.{e}"),
            PaletteError::NoInclude => f.write_str("include: at least one entry is needed"),
        }
    }
}

impl std::error::Error for PaletteError {}

/// `[a-z0-9-]+`.
pub fn is_slug(s: &str) -> bool {
    !s.is_empty()
        && s.chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

impl YCbCr10 {
    /// The colour as code values.
    pub fn codes(self) -> [f64; 3] {
        [f64::from(self.y), f64::from(self.cb), f64::from(self.cr)]
    }
}

impl PaletteEntry {
    /// Validation of D-027 item 1: every `inner` axis finite and `> 0`,
    /// every `outer` axis finite and `>=` the matching `inner`, centre codes
    /// `0..=1023`. `list` and `index` name the entry in the error.
    pub fn check(&self, list: &'static str, index: usize) -> Result<(), PaletteError> {
        if !self.group.is_empty() && !is_slug(&self.group) {
            return Err(PaletteError::Group {
                list,
                index,
                value: self.group.clone(),
            });
        }
        let c = [self.centre.y, self.centre.cb, self.centre.cr];
        for axis in 0..3 {
            if c[axis] > MAX_CODE {
                return Err(PaletteError::Centre { list, index, axis });
            }
            let a = self.inner[axis];
            if !(a.is_finite() && a > 0.0) {
                return Err(PaletteError::Inner { list, index, axis });
            }
            let b = self.outer[axis];
            if !(b.is_finite() && b >= a) {
                return Err(PaletteError::Outer { list, index, axis });
            }
        }
        Ok(())
    }
}

impl KeyerPreset {
    /// Every entry valid (D-027 item 1), `camera` and `lighting` slugs, at
    /// least one include entry.
    pub fn check(&self) -> Result<(), PaletteError> {
        if let Some(d) = &self.difference {
            d.check()
                .map_err(|e| PaletteError::Difference(e.to_string()))?;
        }
        if !is_slug(&self.camera) {
            return Err(PaletteError::Slug {
                field: "camera",
                value: self.camera.clone(),
            });
        }
        if !is_slug(&self.lighting) {
            return Err(PaletteError::Slug {
                field: "lighting",
                value: self.lighting.clone(),
            });
        }
        if self.include.is_empty() {
            return Err(PaletteError::NoInclude);
        }
        for (i, e) in self.include.iter().enumerate() {
            e.check("include", i)?;
        }
        for (i, e) in self.exclude.iter().enumerate() {
            e.check("exclude", i)?;
        }
        for (i, (a, b)) in self.blend.iter().enumerate() {
            for g in [a, b] {
                if !self.include.iter().any(|e| &e.group == g) {
                    return Err(PaletteError::BlendGroup {
                        index: i,
                        group: g.clone(),
                    });
                }
            }
        }
        let count = blend_pairs(self).len();
        if count > MAX_BLEND_PAIRS {
            return Err(PaletteError::BlendPairs { count });
        }
        Ok(())
    }
}

/// The include-entry pairs `(i, j)`, `i < j`, implied by the blends: every
/// entry of the first group with every entry of the second, each pair once
/// whatever the order or repetition in `blend`. Sorted.
pub fn blend_pairs(preset: &KeyerPreset) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    for (ga, gb) in &preset.blend {
        for (i, a) in preset.include.iter().enumerate() {
            if &a.group != ga {
                continue;
            }
            for (j, b) in preset.include.iter().enumerate() {
                if &b.group != gb || i == j {
                    continue;
                }
                out.push((i.min(j), i.max(j)));
            }
        }
    }
    out.sort_unstable();
    out.dedup();
    out
}

/// Normalised distance of `c` from `centre` with semi-axes `axes`.
fn ellipsoid_distance(c: [f64; 3], centre: [f64; 3], axes: [f32; 3]) -> f64 {
    let mut s = 0.0;
    for k in 0..3 {
        let d = (c[k] - centre[k]) / f64::from(axes[k]);
        s += d * d;
    }
    s.sqrt()
}

/// The score of colour `c` (code values) against one entry, in `0..=1`
/// (module docs). `f64`; the GPU bake does the same in `f32`.
pub fn entry_score(c: [f64; 3], e: &PaletteEntry) -> f64 {
    let m = e.centre.codes();
    let d_i = ellipsoid_distance(c, m, e.inner);
    if d_i <= 1.0 {
        return 1.0;
    }
    let d_o = ellipsoid_distance(c, m, e.outer);
    if d_o >= 1.0 {
        return 0.0;
    }
    let den = d_i - d_o;
    if den <= 0.0 {
        // Identical ellipsoids: the hard edge (d_i > 1 here).
        return 0.0;
    }
    (d_i * (1.0 - d_o) / den).clamp(0.0, 1.0)
}

/// The ellipsoid score of `c` against a centre and axes given as `f64`.
fn score_at(c: [f64; 3], centre: [f64; 3], inner: [f64; 3], outer: [f64; 3]) -> f64 {
    let dist = |axes: [f64; 3]| {
        let mut s = 0.0;
        for k in 0..3 {
            let d = (c[k] - centre[k]) / axes[k];
            s += d * d;
        }
        s.sqrt()
    };
    let d_i = dist(inner);
    if d_i <= 1.0 {
        return 1.0;
    }
    let d_o = dist(outer);
    if d_o >= 1.0 {
        return 0.0;
    }
    let den = d_i - d_o;
    if den <= 0.0 {
        return 0.0;
    }
    (d_i * (1.0 - d_o) / den).clamp(0.0, 1.0)
}

/// The blend score of `c` between include entries `a` and `b` (module
/// docs). Symmetric in `a` and `b`. Colours outside the union of the two
/// entries' outer boxes score 0 without the arithmetic (the interpolated
/// ellipsoid always lies inside that box).
pub fn blend_score(c: [f64; 3], a: &PaletteEntry, b: &PaletteEntry) -> f64 {
    let (ma, mb) = (a.centre.codes(), b.centre.codes());
    for k in 0..3 {
        let lo = (ma[k] - f64::from(a.outer[k])).min(mb[k] - f64::from(b.outer[k]));
        let hi = (ma[k] + f64::from(a.outer[k])).max(mb[k] + f64::from(b.outer[k]));
        if c[k] < lo || c[k] > hi {
            return 0.0;
        }
    }
    let dy = mb[0] - ma[0];
    let t_y = if dy == 0.0 {
        0.0
    } else {
        ((c[0] - ma[0]) / dy).clamp(0.0, 1.0)
    };
    let d = [mb[1] - ma[1], mb[2] - ma[2]];
    let dd = d[0] * d[0] + d[1] * d[1];
    let t_c = if dd == 0.0 {
        0.0
    } else {
        (((c[1] - ma[1]) * d[0] + (c[2] - ma[2]) * d[1]) / dd).clamp(0.0, 1.0)
    };
    let lerp = |x: f64, y: f64, t: f64| x + (y - x) * t;
    let t = [t_y, t_c, t_c];
    let mut centre = [0.0; 3];
    let mut inner = [0.0; 3];
    let mut outer = [0.0; 3];
    for k in 0..3 {
        centre[k] = lerp(ma[k], mb[k], t[k]);
        inner[k] = lerp(f64::from(a.inner[k]), f64::from(b.inner[k]), t[k]);
        outer[k] = lerp(f64::from(a.outer[k]), f64::from(b.outer[k]), t[k]);
    }
    score_at(c, centre, inner, outer)
}

/// The largest score over a list (0 for an empty list).
pub fn list_score(c: [f64; 3], list: &[PaletteEntry]) -> f64 {
    list.iter().map(|e| entry_score(c, e)).fold(0.0, f64::max)
}

/// [`key_score`] with the blend pairs computed once by the caller
/// ([`blend_pairs`]), for the LUT bake.
pub fn key_score_with_pairs(c: [f64; 3], preset: &KeyerPreset, pairs: &[(usize, usize)]) -> f64 {
    let mut s_in = list_score(c, &preset.include);
    for &(i, j) in pairs {
        if let (Some(a), Some(b)) = (preset.include.get(i), preset.include.get(j)) {
            s_in = s_in.max(blend_score(c, a, b));
        }
    }
    let s_ex = list_score(c, &preset.exclude);
    s_in * (1.0 - s_ex)
}

/// The key of colour `c` under `preset`: `s_in * (1 - s_ex)`, `s_in` over
/// the include entries and the blend pairs.
pub fn key_score(c: [f64; 3], preset: &KeyerPreset) -> f64 {
    key_score_with_pairs(c, preset, &blend_pairs(preset))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(centre: [u16; 3], inner: [f32; 3], outer: [f32; 3]) -> PaletteEntry {
        PaletteEntry {
            label: "t".into(),
            group: String::new(),
            centre: YCbCr10 {
                y: centre[0],
                cb: centre[1],
                cr: centre[2],
            },
            inner,
            outer,
        }
    }

    #[test]
    fn score_is_one_inside_zero_outside_and_linear_between() {
        let e = entry([500, 512, 512], [10.0, 10.0, 10.0], [30.0, 30.0, 30.0]);
        assert_eq!(entry_score([500.0, 512.0, 512.0], &e), 1.0);
        assert_eq!(entry_score([510.0, 512.0, 512.0], &e), 1.0);
        assert_eq!(entry_score([530.0, 512.0, 512.0], &e), 0.0);
        assert_eq!(entry_score([600.0, 512.0, 512.0], &e), 0.0);
        // Along one axis the taper is linear in distance: at 20 codes,
        // halfway between 10 and 30.
        let mid = entry_score([520.0, 512.0, 512.0], &e);
        assert!((mid - 0.5).abs() < 1e-12, "{mid}");
        let q = entry_score([515.0, 512.0, 512.0], &e);
        assert!((q - 0.75).abs() < 1e-12, "{q}");
        // Anisotropic axes: the ray through (3, 4, 0) direction hits the
        // inner ellipsoid at a different scale than the outer one, and the
        // formula is still the fraction of the way between them.
        let e2 = entry([500, 512, 512], [10.0, 20.0, 5.0], [40.0, 40.0, 40.0]);
        let dir = [3.0, 4.0, 0.0];
        // Inner surface along dir: t_i with (3t/10)^2 + (4t/20)^2 = 1.
        let t_i = 1.0 / ((0.3f64).powi(2) + (0.2f64).powi(2)).sqrt();
        // Outer: t_o with (5t/40)^2 = 1 -> t_o = 8.
        let t_o = 8.0;
        let t = 0.5 * (t_i + t_o);
        let c = [500.0 + dir[0] * t, 512.0 + dir[1] * t, 512.0 + dir[2] * t];
        let s = entry_score(c, &e2);
        assert!((s - 0.5).abs() < 1e-9, "{s}");
    }

    #[test]
    fn identical_ellipsoids_give_a_hard_edge() {
        let e = entry([500, 512, 512], [10.0, 10.0, 10.0], [10.0, 10.0, 10.0]);
        assert_eq!(entry_score([509.9, 512.0, 512.0], &e), 1.0);
        assert_eq!(entry_score([510.1, 512.0, 512.0], &e), 0.0);
    }

    #[test]
    fn exclude_wins_over_include() {
        let p = KeyerPreset {
            name: "t".into(),
            revision: 1,
            camera: "c".into(),
            lighting: "day".into(),
            include: vec![entry([500, 512, 512], [50.0; 3], [100.0; 3])],
            exclude: vec![entry([500, 512, 512], [5.0; 3], [10.0; 3])],
            blend: vec![],
            difference: None,
        };
        assert_eq!(key_score([500.0, 512.0, 512.0], &p), 0.0);
        assert_eq!(key_score([520.0, 512.0, 512.0], &p), 1.0);
        let half = key_score([507.5, 512.0, 512.0], &p);
        assert!((half - 0.5).abs() < 1e-12, "{half}");
        assert_eq!(key_score([700.0, 512.0, 512.0], &p), 0.0);
        let empty = KeyerPreset {
            exclude: vec![],
            ..p.clone()
        };
        assert_eq!(key_score([500.0, 512.0, 512.0], &empty), 1.0);
        assert!(p.check().is_ok());
    }

    #[test]
    fn validation_rules() {
        let good = entry([500, 512, 512], [10.0; 3], [10.0; 3]);
        assert!(good.check("include", 0).is_ok());
        let mut e = good.clone();
        e.inner[1] = 0.0;
        assert_eq!(
            e.check("include", 2),
            Err(PaletteError::Inner {
                list: "include",
                index: 2,
                axis: 1
            })
        );
        let mut e = good.clone();
        e.inner[0] = f32::NAN;
        assert!(matches!(e.check("x", 0), Err(PaletteError::Inner { .. })));
        let mut e = good.clone();
        e.outer[2] = 9.0;
        assert_eq!(
            e.check("exclude", 1),
            Err(PaletteError::Outer {
                list: "exclude",
                index: 1,
                axis: 2
            })
        );
        let mut e = good.clone();
        e.outer[2] = f32::INFINITY;
        assert!(matches!(e.check("x", 0), Err(PaletteError::Outer { .. })));
        let mut e = good.clone();
        e.centre.cr = 1024;
        assert_eq!(
            e.check("include", 0),
            Err(PaletteError::Centre {
                list: "include",
                index: 0,
                axis: 2
            })
        );
        let p = KeyerPreset {
            name: "t".into(),
            revision: 1,
            camera: "Cam 1".into(),
            lighting: "day".into(),
            include: vec![good.clone()],
            exclude: vec![],
            blend: vec![],
            difference: None,
        };
        assert!(matches!(
            p.check(),
            Err(PaletteError::Slug {
                field: "camera",
                ..
            })
        ));
        let p2 = KeyerPreset {
            camera: "cam-1".into(),
            lighting: "".into(),
            ..p.clone()
        };
        assert!(matches!(
            p2.check(),
            Err(PaletteError::Slug {
                field: "lighting",
                ..
            })
        ));
        let p3 = KeyerPreset {
            camera: "cam-1".into(),
            include: vec![],
            ..p.clone()
        };
        assert_eq!(p3.check(), Err(PaletteError::NoInclude));
        assert!(is_slug("syn-p1") && !is_slug("Syn") && !is_slug("a_b") && !is_slug(""));
        assert!(PaletteError::NoInclude.to_string().contains("include"));
        let mut g = good.clone();
        g.group = "Turf".into();
        assert!(matches!(
            g.check("include", 0),
            Err(PaletteError::Group { .. })
        ));
        g.group = String::new();
        assert!(g.check("include", 0).is_ok());
    }

    /// Two groups: turf (two entries, one lit one shadowed) and paint.
    fn blend_preset(blend: Vec<(String, String)>) -> KeyerPreset {
        let mut turf_lit = entry([400, 440, 460], [40.0, 12.0, 10.0], [64.0, 36.0, 34.0]);
        turf_lit.group = "turf".into();
        let mut turf_shadow = entry([220, 460, 455], [30.0, 9.0, 9.0], [54.0, 33.0, 33.0]);
        turf_shadow.group = "turf".into();
        let mut paint = entry([900, 508, 512], [40.0, 8.0, 8.0], [64.0, 32.0, 32.0]);
        paint.group = "paint".into();
        KeyerPreset {
            name: "b".into(),
            revision: 1,
            camera: "c".into(),
            lighting: "day".into(),
            include: vec![turf_lit, turf_shadow, paint],
            exclude: vec![],
            blend,
            difference: None,
        }
    }

    #[test]
    fn blend_pairs_are_unordered_and_counted_once() {
        let s = |x: &str| x.to_owned();
        let p = blend_preset(vec![
            (s("turf"), s("paint")),
            (s("paint"), s("turf")),
            (s("turf"), s("turf")),
        ]);
        assert_eq!(blend_pairs(&p), vec![(0, 1), (0, 2), (1, 2)]);
        assert!(p.check().is_ok());
        let only_turf = blend_preset(vec![(s("turf"), s("turf"))]);
        assert_eq!(blend_pairs(&only_turf), vec![(0, 1)]);
        assert!(blend_pairs(&blend_preset(vec![])).is_empty());
        let bad = blend_preset(vec![(s("turf"), s("logo"))]);
        assert_eq!(
            bad.check(),
            Err(PaletteError::BlendGroup {
                index: 0,
                group: s("logo")
            })
        );
        // Too many implied pairs.
        let mut many = blend_preset(vec![(s("turf"), s("turf"))]);
        for k in 0..70 {
            let mut e = entry([300 + k, 440, 460], [10.0; 3], [34.0; 3]);
            e.group = "turf".into();
            many.include.push(e);
        }
        assert!(matches!(many.check(), Err(PaletteError::BlendPairs { .. })));
        assert!(
            PaletteError::BlendPairs { count: 3000 }
                .to_string()
                .contains("2048")
        );
    }

    #[test]
    fn blend_scores() {
        let s = |x: &str| x.to_owned();
        let p = blend_preset(vec![(s("turf"), s("paint"))]);
        let (a, b) = (&p.include[0], &p.include[2]);
        let (ma, mb) = (a.centre.codes(), b.centre.codes());
        let lerp = |x: f64, y: f64, t: f64| x + (y - x) * t;
        // A point on the 3D segment between the centres scores 1.
        let on = [
            lerp(ma[0], mb[0], 0.4),
            lerp(ma[1], mb[1], 0.4),
            lerp(ma[2], mb[2], 0.4),
        ];
        assert_eq!(blend_score(on, a, b), 1.0);
        assert_eq!(key_score(on, &p), 1.0);
        // Neither entry alone reaches it.
        assert_eq!(entry_score(on, a), 0.0);
        assert_eq!(entry_score(on, b), 0.0);
        // Luma and chroma mixed with different weights: t_y = 0.7, t_c = 0.2.
        let mixed = [
            lerp(ma[0], mb[0], 0.7),
            lerp(ma[1], mb[1], 0.2),
            lerp(ma[2], mb[2], 0.2),
        ];
        assert_eq!(blend_score(mixed, a, b), 1.0);
        // Chroma-only mixture (luma at A), and luma-only mixture (chroma at A).
        assert_eq!(
            blend_score(
                [ma[0], lerp(ma[1], mb[1], 0.5), lerp(ma[2], mb[2], 0.5)],
                a,
                b
            ),
            1.0
        );
        assert_eq!(
            blend_score([lerp(ma[0], mb[0], 0.5), ma[1], ma[2]], a, b),
            1.0
        );
        // Twice the outer axes off the slab, in the chroma plane normal to d.
        let d = [mb[1] - ma[1], mb[2] - ma[2]];
        let n = [-d[1], d[0]];
        let nl = (n[0] * n[0] + n[1] * n[1]).sqrt();
        let far = [
            on[0],
            on[1] + 2.0 * 36.0 * n[0] / nl,
            on[2] + 2.0 * 36.0 * n[1] / nl,
        ];
        assert_eq!(blend_score(far, a, b), 0.0);
        // Outside the union of the outer boxes: 0 without arithmetic.
        assert_eq!(blend_score([1000.0, 300.0, 300.0], a, b), 0.0);
        // Symmetric.
        for c in [on, mixed, [450.0, 470.0, 480.0], [700.0, 500.0, 505.0]] {
            assert_eq!(blend_score(c, a, b), blend_score(c, b, a));
        }
        // Without blends the key is the plain entry key.
        let plain = blend_preset(vec![]);
        assert_eq!(key_score(on, &plain), 0.0);
        assert_eq!(key_score(ma, &plain), 1.0);
        // Exclude still wins over a blend.
        let mut ex = p.clone();
        let mut e = entry(
            [on[0] as u16, on[1] as u16, on[2] as u16],
            [5.0; 3],
            [10.0; 3],
        );
        e.group = String::new();
        ex.exclude.push(e);
        assert_eq!(key_score(on, &ex), 0.0);
        // Degenerate pair: identical centres (t_y = t_c = 0) is just A's ellipsoid.
        let same = blend_score(ma, a, a);
        assert_eq!(same, 1.0);
    }
}
