//! The keyer lookup table (SPEC §10.2; D-027 item 2).
//!
//! A 3D table of [`LUT_NODES`] x [`LUT_NODES`] x [`LUT_NODES`] `f32`
//! nodes; node `i` on an axis sits at code `LUT_STEP * i` (0, 8, ..., 1024),
//! index order `[y][cb][cr]` with `cr` fastest. Node values are the
//! `f64` [`crate::palette::key_score`] of the node colour, stored as `f32`.
//! A colour is looked up by `u = clamp(code, 0, 1023) / 8` on each axis
//! and trilinear interpolation of the eight surrounding nodes, in `f32`,
//! in the same expression order as the GPU shader.
//!
//! The GPU bakes the same table from the preset ([`notele_render`]'s
//! `keyer.wgsl`); the test there compares it with [`Lut::bake`].

use crate::KeyerPreset;
use crate::palette::{blend_pairs, key_score_with_pairs};

/// Nodes per axis.
pub const LUT_NODES: usize = 129;
/// Code spacing of the nodes.
pub const LUT_STEP: f32 = 8.0;
/// Total node count.
pub const LUT_LEN: usize = LUT_NODES * LUT_NODES * LUT_NODES;

/// The baked table.
#[derive(Clone, Debug, PartialEq)]
pub struct Lut {
    /// `LUT_LEN` values, `[y][cb][cr]`, `cr` fastest.
    pub nodes: Vec<f32>,
}

/// Flat index of node `(iy, icb, icr)`.
pub fn node_index(iy: usize, icb: usize, icr: usize) -> usize {
    (iy * LUT_NODES + icb) * LUT_NODES + icr
}

impl Lut {
    /// Bakes the table from `preset` on the CPU (the reference).
    pub fn bake(preset: &KeyerPreset) -> Lut {
        let mut nodes = vec![0.0f32; LUT_LEN];
        let step = f64::from(LUT_STEP);
        let pairs = blend_pairs(preset);
        for iy in 0..LUT_NODES {
            for icb in 0..LUT_NODES {
                for icr in 0..LUT_NODES {
                    let c = [iy as f64 * step, icb as f64 * step, icr as f64 * step];
                    nodes[node_index(iy, icb, icr)] =
                        key_score_with_pairs(c, preset, &pairs) as f32;
                }
            }
        }
        Lut { nodes }
    }

    /// A table from node values (for example read back from the GPU).
    /// `None` if the length is wrong.
    pub fn from_nodes(nodes: Vec<f32>) -> Option<Lut> {
        (nodes.len() == LUT_LEN).then_some(Lut { nodes })
    }

    /// Trilinear lookup of a colour given as code values (`f32`, as the
    /// GPU sees them; the odd-pixel chroma mean can be `.5`).
    pub fn lookup(&self, c: [f32; 3]) -> f32 {
        lookup_nodes(&self.nodes, c)
    }

    /// Largest absolute node difference between two tables (NaN if a node
    /// is not finite).
    pub fn max_abs_diff(&self, other: &Lut) -> f32 {
        let mut worst = 0.0f32;
        for (a, b) in self.nodes.iter().zip(&other.nodes) {
            let d = (a - b).abs();
            if d.is_nan() {
                return f32::NAN;
            }
            worst = worst.max(d);
        }
        worst
    }
}

/// Axis position: `(index of the lower node, fraction)`. The code is
/// clamped to `0..=1023`, so the upper node is at most 128.
fn axis(code: f32) -> (usize, f32) {
    let u = code.clamp(0.0, f32::from(crate::palette::MAX_CODE)) / LUT_STEP;
    let i = u.floor();
    (i as usize, u - i)
}

/// Trilinear interpolation over `nodes` (length [`LUT_LEN`]). Expression
/// order matches `keyer.wgsl`: lerp along `cr`, then `cb`, then `y`.
pub fn lookup_nodes(nodes: &[f32], c: [f32; 3]) -> f32 {
    let (iy, fy) = axis(c[0]);
    let (ib, fb) = axis(c[1]);
    let (ir, fr) = axis(c[2]);
    let at = |dy: usize, db: usize, dr: usize| -> f32 {
        nodes
            .get(node_index(iy + dy, ib + db, ir + dr))
            .copied()
            .unwrap_or(0.0)
    };
    let lerp = |a: f32, b: f32, t: f32| a + (b - a) * t;
    let c00 = lerp(at(0, 0, 0), at(0, 0, 1), fr);
    let c01 = lerp(at(0, 1, 0), at(0, 1, 1), fr);
    let c10 = lerp(at(1, 0, 0), at(1, 0, 1), fr);
    let c11 = lerp(at(1, 1, 0), at(1, 1, 1), fr);
    let c0 = lerp(c00, c01, fb);
    let c1 = lerp(c10, c11, fb);
    lerp(c0, c1, fy)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::{PaletteEntry, YCbCr10};

    fn preset() -> KeyerPreset {
        KeyerPreset {
            name: "t".into(),
            revision: 1,
            camera: "c".into(),
            lighting: "day".into(),
            include: vec![PaletteEntry {
                label: "a".into(),
                group: String::new(),
                centre: YCbCr10 {
                    y: 400,
                    cb: 480,
                    cr: 496,
                },
                inner: [40.0, 30.0, 20.0],
                outer: [120.0, 90.0, 60.0],
            }],
            exclude: vec![PaletteEntry {
                label: "b".into(),
                group: String::new(),
                centre: YCbCr10 {
                    y: 480,
                    cb: 480,
                    cr: 496,
                },
                inner: [8.0; 3],
                outer: [24.0; 3],
            }],
            blend: Vec::new(),
            difference: None,
        }
    }

    #[test]
    fn layout_and_node_values() {
        let p = preset();
        let lut = Lut::bake(&p);
        assert_eq!(lut.nodes.len(), LUT_LEN);
        assert_eq!(node_index(0, 0, 1), 1);
        assert_eq!(node_index(0, 1, 0), LUT_NODES);
        assert_eq!(node_index(1, 0, 0), LUT_NODES * LUT_NODES);
        // Node (50, 60, 62) is code (400, 480, 496): inside the include.
        assert_eq!(lut.nodes[node_index(50, 60, 62)], 1.0);
        // Node (60, 60, 62) is code (480, 480, 496): inside the exclude.
        assert_eq!(lut.nodes[node_index(60, 60, 62)], 0.0);
        // Exact at the nodes, and the last node is code 1024.
        for (c, want) in [
            ([400.0, 480.0, 496.0], 1.0),
            ([1024.0, 1024.0, 1024.0], 0.0),
            ([0.0, 0.0, 0.0], 0.0),
        ] {
            assert_eq!(lut.lookup(c), want);
        }
        let exact = crate::palette::key_score([456.0, 480.0, 496.0], &p) as f32;
        assert_eq!(lut.lookup([456.0, 480.0, 496.0]), exact);
    }

    #[test]
    fn trilinear_is_exact_for_a_linear_taper_and_clamps_codes() {
        let p = preset();
        let lut = Lut::bake(&p);
        // Along the y axis through the centre (cb, cr at nodes) the score is
        // linear in y between the inner and outer surfaces, so the
        // interpolation reproduces it to f32 rounding.
        for y in [444.0f32, 452.5, 510.0, 519.0] {
            let want = crate::palette::key_score([f64::from(y), 480.0, 496.0], &p) as f32;
            let got = lut.lookup([y, 480.0, 496.0]);
            assert!((got - want).abs() < 2e-7, "{y}: {got} vs {want}");
        }
        // Codes beyond 1023 or below 0 clamp.
        assert_eq!(
            lut.lookup([2000.0, 480.0, 496.0]),
            lut.lookup([1023.0, 480.0, 496.0])
        );
        assert_eq!(
            lut.lookup([-5.0, 480.0, 496.0]),
            lut.lookup([0.0, 480.0, 496.0])
        );
        assert!(lut.lookup([1023.0, 1023.0, 1023.0]).is_finite());
        assert_eq!(Lut::from_nodes(vec![0.0; 3]), None);
        let mut other = lut.clone();
        other.nodes[7] += 0.25;
        assert_eq!(lut.max_abs_diff(&other), 0.25);
    }

    /// D-027 l: the blend order does not matter to the bake, and a preset
    /// with groups but no blends bakes exactly as one without groups.
    #[test]
    fn blend_order_and_no_blend_regression() {
        let mut p = preset();
        let mut second = p.include[0].clone();
        second.centre.y = 800;
        second.label = "b".into();
        p.include.push(second);
        p.include[0].group = "a".into();
        p.include[1].group = "b".into();
        let plain = Lut::bake(&preset());
        let mut grouped_no_blend = Lut::bake(&p);
        // The extra entry changes the table; compare with the same entries
        // and no groups instead.
        let mut ungrouped = p.clone();
        for e in &mut ungrouped.include {
            e.group.clear();
        }
        assert_eq!(grouped_no_blend, Lut::bake(&ungrouped));
        assert_ne!(grouped_no_blend, plain);
        let mut ab = p.clone();
        ab.blend = vec![("a".into(), "b".into())];
        let mut ba = p.clone();
        ba.blend = vec![("b".into(), "a".into())];
        let lab = Lut::bake(&ab);
        assert_eq!(lab, Lut::bake(&ba));
        assert_ne!(lab, grouped_no_blend);
        // A point halfway between the two centres is paintable only with
        // the blend.
        let mid = [600.0, 480.0, 496.0];
        assert_eq!(lab.lookup(mid), 1.0);
        assert_eq!(grouped_no_blend.lookup(mid), 0.0);
        grouped_no_blend.nodes.clear();
    }

    /// D-027 item 2, reported not gated: the trilinear table against the
    /// exact score over random colours inside the outer ellipsoids. This
    /// test uses a code-built preset; `committed_preset_lut_error` in
    /// `preset.rs` runs the same on `data/keyer/syn-p1.toml`.
    #[test]
    fn lut_approximation_error_is_small_on_a_synthetic_preset() {
        let p = preset();
        let lut = Lut::bake(&p);
        let (max, mean, n) = approximation_error(&lut, &p, 1, 100_000);
        eprintln!("lut approximation (synthetic preset): n={n} max {max:.4e} mean {mean:.4e}");
        assert!(n > 0);
        assert!(max < 0.2, "{max}");
    }

    /// `(max, mean, n)` of `|trilinear - exact|` over `n` colours drawn
    /// uniformly inside the outer ellipsoids of the preset's entries.
    pub fn approximation_error(
        lut: &Lut,
        p: &KeyerPreset,
        seed: u64,
        n: usize,
    ) -> (f64, f64, usize) {
        let mut rng = notele_core::conformance::SplitMix64::new(seed);
        let entries: Vec<&PaletteEntry> = p.include.iter().chain(&p.exclude).collect();
        let mut max = 0.0f64;
        let mut sum = 0.0f64;
        let mut count = 0usize;
        while count < n {
            let e = entries[(rng.next_u64() % entries.len() as u64) as usize];
            let m = e.centre.codes();
            // Rejection sampling of a point in the unit ball, scaled by outer.
            let v = [
                rng.range(-1.0, 1.0),
                rng.range(-1.0, 1.0),
                rng.range(-1.0, 1.0),
            ];
            if v[0] * v[0] + v[1] * v[1] + v[2] * v[2] > 1.0 {
                continue;
            }
            let c = [
                m[0] + v[0] * f64::from(e.outer[0]),
                m[1] + v[1] * f64::from(e.outer[1]),
                m[2] + v[2] * f64::from(e.outer[2]),
            ];
            if c.iter().any(|x| *x < 0.0 || *x > 1023.0) {
                continue;
            }
            let exact = crate::palette::key_score(c, p);
            let got = f64::from(lut.lookup([c[0] as f32, c[1] as f32, c[2] as f32]));
            let d = (got - exact).abs();
            max = max.max(d);
            sum += d;
            count += 1;
        }
        (max, sum / count.max(1) as f64, count)
    }
}
