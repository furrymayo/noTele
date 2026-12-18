//! `e95_m` for a fixed pose (SPEC §8.2, §7.6; D-054).
//!
//! A locked shot's pose is solved together with the mount and the lens at
//! venue calibration. Parameters the shot cannot separate (the principal
//! point and the nodal offset trade against pan and tilt) have large
//! marginal variances, but their errors are strongly correlated with the
//! pose's, and the image of the floor the shot actually observed is pinned
//! by the observations whatever the split. So the calibration propagates the
//! **full joint covariance**, every parameter the shot's projection depends
//! on together with its correlations, to the floor at each node of a grid
//! over the floor region that shot's own calibration observations cover
//! ([`FloorE95Map`], written into the venue file). Outside that region there
//! is no evidence and no value: a graphic with any sample point outside it
//! has an infinite `e95_m` and is never shown (the logo stays out where
//! nothing was validated). The gate reads the map; it does no matrix work at
//! frame rate.

use crate::venue::file::VenueFile;

/// Safety factor over the propagated value (SPEC §8.2: "about 1.5 or more
/// even for Gaussian errors"). Provisional for fixed poses; the
/// `eval confcal --pose fixed` run reports the factor the tuning evidence
/// needs, and this is changed only with that evidence (D-054).
pub const FIXED_E95_SAFETY: f64 = 1.5;

/// Grid step of a [`FloorE95Map`], metres.
pub const FLOOR_E95_STEP_M: f64 = 0.25;

/// Graphic outline sampling step (SPEC §8.2), metres.
pub const OUTLINE_STEP_M: f64 = 0.1;

/// Graphic interior sampling step (SPEC §8.2), metres.
pub const INTERIOR_STEP_M: f64 = 0.25;

/// The propagated 95 % floor-error radius of one fixed pose over a grid of
/// floor positions (court frame, metres; SPEC §8.2 2D area rule, no safety
/// factor). Node `(i, j)` is at `(x0_m + i * step_m, y0_m + j * step_m)`
/// and its value is `e95_m[j * nx + i]`; `f64::INFINITY` marks a node
/// outside the floor region the shot's calibration observed.
#[derive(Clone, Debug, PartialEq)]
pub struct FloorE95Map {
    pub x0_m: f64,
    pub y0_m: f64,
    pub step_m: f64,
    pub nx: u32,
    pub ny: u32,
    pub e95_m: Vec<f64>,
}

impl FloorE95Map {
    fn node(&self, i: i64, j: i64) -> f64 {
        if i < 0 || j < 0 || i >= i64::from(self.nx) || j >= i64::from(self.ny) {
            return f64::INFINITY;
        }
        let v = self.e95_m[(j * i64::from(self.nx) + i) as usize];
        if v.is_finite() { v } else { f64::INFINITY }
    }

    /// The propagated e95 at a floor position: the largest of the four
    /// surrounding grid nodes (never interpolated down), infinite outside the
    /// evidenced region or for a malformed map.
    pub fn at(&self, x_m: f64, y_m: f64) -> f64 {
        let n = u64::from(self.nx) * u64::from(self.ny);
        if self.step_m.partial_cmp(&0.0) != Some(std::cmp::Ordering::Greater)
            || self.e95_m.len() as u64 != n
            || n == 0
        {
            return f64::INFINITY;
        }
        let fx = (x_m - self.x0_m) / self.step_m;
        let fy = (y_m - self.y0_m) / self.step_m;
        if !fx.is_finite() || !fy.is_finite() {
            return f64::INFINITY;
        }
        let (i, j) = (fx.floor() as i64, fy.floor() as i64);
        // A position exactly on the last node still needs its cell's corners.
        let i1 = if fx == fx.floor() { i } else { i + 1 };
        let j1 = if fy == fy.floor() { j } else { j + 1 };
        [(i, j), (i1, j), (i, j1), (i1, j1)]
            .into_iter()
            .map(|(a, b)| self.node(a, b))
            .fold(0.0, f64::max)
    }

    /// The fraction of nodes with a finite value.
    pub fn evidenced_fraction(&self) -> f64 {
        if self.e95_m.is_empty() {
            return 0.0;
        }
        self.e95_m.iter().filter(|v| v.is_finite()).count() as f64 / self.e95_m.len() as f64
    }
}

/// `e95_m` of a graphic on a fixed pose: `FIXED_E95_SAFETY` times the
/// largest propagated value over its sample points (SPEC §8.2). Infinite
/// when any sample point is outside the evidenced region, when there is no
/// map, or when there are no samples.
pub fn graphic_e95_m(map: Option<&FloorE95Map>, samples: &[[f64; 2]]) -> f64 {
    let Some(map) = map else {
        return f64::INFINITY;
    };
    if samples.is_empty() {
        return f64::INFINITY;
    }
    FIXED_E95_SAFETY
        * samples
            .iter()
            .map(|p| map.at(p[0], p[1]))
            .fold(0.0, f64::max)
}

/// Sample points of a filled polygon on the floor (SPEC §8.2): its outline
/// every [`OUTLINE_STEP_M`] (vertices included) and an interior grid every
/// [`INTERIOR_STEP_M`].
pub fn area_samples(vertices: &[[f64; 2]]) -> Vec<[f64; 2]> {
    let mut out = Vec::new();
    let n = vertices.len();
    if n == 0 {
        return out;
    }
    for k in 0..n {
        let (a, b) = (vertices[k], vertices[(k + 1) % n]);
        let len = ((b[0] - a[0]).powi(2) + (b[1] - a[1]).powi(2)).sqrt();
        let steps = (len / OUTLINE_STEP_M).ceil().max(1.0) as usize;
        for s in 0..steps {
            let t = s as f64 / steps as f64;
            out.push([a[0] + t * (b[0] - a[0]), a[1] + t * (b[1] - a[1])]);
        }
    }
    let (mut x0, mut x1, mut y0, mut y1) = (f64::MAX, f64::MIN, f64::MAX, f64::MIN);
    for v in vertices {
        x0 = x0.min(v[0]);
        x1 = x1.max(v[0]);
        y0 = y0.min(v[1]);
        y1 = y1.max(v[1]);
    }
    let mut y = y0 + INTERIOR_STEP_M;
    while y < y1 {
        let mut x = x0 + INTERIOR_STEP_M;
        while x < x1 {
            if inside(vertices, [x, y]) {
                out.push([x, y]);
            }
            x += INTERIOR_STEP_M;
        }
        y += INTERIOR_STEP_M;
    }
    out
}

fn inside(poly: &[[f64; 2]], p: [f64; 2]) -> bool {
    let mut c = false;
    let n = poly.len();
    for k in 0..n {
        let (a, b) = (poly[k], poly[(k + n - 1) % n]);
        if (a[1] > p[1]) != (b[1] > p[1])
            && p[0] < (b[0] - a[0]) * (p[1] - a[1]) / (b[1] - a[1]) + a[0]
        {
            c = !c;
        }
    }
    c
}

/// The revision a fixed pose carries in [`crate::tracking::PoseSource::Fixed`]:
/// the first 8 bytes of the SHA-256 of the venue file's canonical text, so
/// any re-calibration (new pose, covariance or patches) is a new revision.
pub fn calibration_revision(venue: &VenueFile) -> u64 {
    let text = venue.to_toml().unwrap_or_default();
    let d = crate::hash::sha256(text.as_bytes());
    u64::from_be_bytes([d[0], d[1], d[2], d[3], d[4], d[5], d[6], d[7]])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn map() -> FloorE95Map {
        // 3 x 2 nodes at 0.25 m; one node not evidenced.
        FloorE95Map {
            x0_m: -1.0,
            y0_m: 2.0,
            step_m: 0.25,
            nx: 3,
            ny: 2,
            e95_m: vec![0.01, 0.02, 0.03, 0.04, 0.05, f64::INFINITY],
        }
    }

    #[test]
    fn lookup_takes_the_largest_corner_and_never_interpolates_down() {
        let m = map();
        assert_eq!(m.at(-1.0, 2.0), 0.01);
        assert_eq!(m.at(-0.9, 2.1), 0.05);
        assert_eq!(m.at(-0.75, 2.0), 0.02);
        // Cell touching the unevidenced node.
        assert_eq!(m.at(-0.6, 2.1), f64::INFINITY);
        // Outside the grid.
        assert_eq!(m.at(-1.01, 2.0), f64::INFINITY);
        assert_eq!(m.at(-1.0, 2.26), f64::INFINITY);
        assert_eq!(m.at(f64::NAN, 2.0), f64::INFINITY);
        assert!((m.evidenced_fraction() - 5.0 / 6.0).abs() < 1e-12);
    }

    #[test]
    fn malformed_maps_never_show() {
        let mut m = map();
        m.e95_m.pop();
        assert_eq!(m.at(-1.0, 2.0), f64::INFINITY);
        let mut m = map();
        m.step_m = 0.0;
        assert_eq!(m.at(-1.0, 2.0), f64::INFINITY);
    }

    #[test]
    fn graphic_e95_is_safety_times_the_worst_sample_and_infinite_outside() {
        let m = map();
        let e = graphic_e95_m(Some(&m), &[[-1.0, 2.0], [-0.75, 2.0]]);
        assert!((e - FIXED_E95_SAFETY * 0.02).abs() < 1e-15);
        assert_eq!(
            graphic_e95_m(Some(&m), &[[-1.0, 2.0], [5.0, 5.0]]),
            f64::INFINITY
        );
        assert_eq!(graphic_e95_m(None, &[[-1.0, 2.0]]), f64::INFINITY);
        assert_eq!(graphic_e95_m(Some(&m), &[]), f64::INFINITY);
    }

    #[test]
    fn area_samples_cover_outline_and_interior() {
        let sq = [[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]];
        let s = area_samples(&sq);
        // 4 edges x 10 outline steps + 3 x 3 interior.
        assert_eq!(s.len(), 40 + 9);
        assert!(s.contains(&[0.0, 0.0]) && s.contains(&[1.0, 1.0]));
        assert!(
            s.iter()
                .all(|p| (0.0..=1.0).contains(&p[0]) && (0.0..=1.0).contains(&p[1]))
        );
    }
}
