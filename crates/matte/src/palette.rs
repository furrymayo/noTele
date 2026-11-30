//! Palette scoring and validation (SPEC §10.2; D-026 item 1).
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
//! The key of a colour is `s_in * (1 - s_ex)` with `s_in` the largest
//! include score and `s_ex` the largest exclude score (0 for an empty
//! list): exclude wins over include.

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
    /// No include entry: nothing could ever be painted.
    NoInclude,
}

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
    /// Validation of D-026 item 1: every `inner` axis finite and `> 0`,
    /// every `outer` axis finite and `>=` the matching `inner`, centre codes
    /// `0..=1023`. `list` and `index` name the entry in the error.
    pub fn check(&self, list: &'static str, index: usize) -> Result<(), PaletteError> {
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
    /// Every entry valid (D-026 item 1), `camera` and `lighting` slugs, at
    /// least one include entry.
    pub fn check(&self) -> Result<(), PaletteError> {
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
        Ok(())
    }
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

/// The largest score over a list (0 for an empty list).
pub fn list_score(c: [f64; 3], list: &[PaletteEntry]) -> f64 {
    list.iter().map(|e| entry_score(c, e)).fold(0.0, f64::max)
}

/// The key of colour `c` under `preset`: `s_in * (1 - s_ex)`.
pub fn key_score(c: [f64; 3], preset: &KeyerPreset) -> f64 {
    let s_in = list_score(c, &preset.include);
    let s_ex = list_score(c, &preset.exclude);
    s_in * (1.0 - s_ex)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(centre: [u16; 3], inner: [f32; 3], outer: [f32; 3]) -> PaletteEntry {
        PaletteEntry {
            label: "t".into(),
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
    }
}
