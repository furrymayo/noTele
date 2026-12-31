//! The 4-parameter image similarity of SPEC §21.4 (card MB-06a): pan (x
//! shift of the image centre), tilt (y shift), roll and a focal ratio, in
//! 1080p-equivalent pixels about the centre `(960, 540)`, and its fit from
//! correspondences. Shared by the generator's ground truth and `eval
//! camera-motion`.
//!
//! `p' = c + [a -b; b a] (p - c) + (tx, ty)`, mapping a reference image's
//! pixel to where that content is in the frame: scale `sqrt(a^2 + b^2)`,
//! roll `atan2(b, a)` (image y points down, so a positive roll turns the
//! content clockwise on screen).

use notele_core::camera::{CameraModel, Projection};
use notele_core::geometry::ImagePoint;

/// The image centre of the 1080p-equivalent frame.
pub const CENTRE: (f64, f64) = (960.0, 540.0);

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Similarity {
    pub a: f64,
    pub b: f64,
    pub tx: f64,
    pub ty: f64,
}

impl Default for Similarity {
    fn default() -> Self {
        Similarity::IDENTITY
    }
}

impl Similarity {
    pub const IDENTITY: Similarity = Similarity {
        a: 1.0,
        b: 0.0,
        tx: 0.0,
        ty: 0.0,
    };

    pub fn from_parts(scale: f64, roll_rad: f64, tx: f64, ty: f64) -> Similarity {
        Similarity {
            a: scale * roll_rad.cos(),
            b: scale * roll_rad.sin(),
            tx,
            ty,
        }
    }

    pub fn scale(&self) -> f64 {
        self.a.hypot(self.b)
    }

    pub fn roll(&self) -> f64 {
        self.b.atan2(self.a)
    }

    pub fn apply(&self, x: f64, y: f64) -> (f64, f64) {
        let (dx, dy) = (x - CENTRE.0, y - CENTRE.1);
        (
            CENTRE.0 + self.a * dx - self.b * dy + self.tx,
            CENTRE.1 + self.b * dx + self.a * dy + self.ty,
        )
    }

    /// The inverse map (`None` for a degenerate scale).
    pub fn inverse(&self) -> Option<Similarity> {
        let n = self.a * self.a + self.b * self.b;
        if !(n.is_finite() && n > 1e-18) {
            return None;
        }
        let (ia, ib) = (self.a / n, -self.b / n);
        // p = c + R^-1 (p' - c - t)
        Some(Similarity {
            a: ia,
            b: ib,
            tx: -(ia * self.tx - ib * self.ty),
            ty: -(ib * self.tx + ia * self.ty),
        })
    }

    /// `self` after `first`: `p -> self(first(p))`.
    pub fn after(&self, first: &Similarity) -> Similarity {
        Similarity {
            a: self.a * first.a - self.b * first.b,
            b: self.b * first.a + self.a * first.b,
            tx: self.a * first.tx - self.b * first.ty + self.tx,
            ty: self.b * first.tx + self.a * first.ty + self.ty,
        }
    }

    /// Where the frame's centre lies in the reference's pixels, minus the
    /// centre: the aim's displacement in the reference's pixels (px).
    pub fn aim_offset(&self) -> Option<(f64, f64)> {
        let inv = self.inverse()?;
        let (x, y) = inv.apply(CENTRE.0, CENTRE.1);
        Some((x - CENTRE.0, y - CENTRE.1))
    }

    /// Weighted least-squares fit of `dst ~ self(src)` with a 2 x 2
    /// information matrix per correspondence (`[[wxx, wxy], [wxy, wyy]]`);
    /// `None` when the system is singular.
    pub fn fit(src: &[(f64, f64)], dst: &[(f64, f64)], w: &[[f64; 3]]) -> Option<Similarity> {
        // Unknowns (a, b, tx, ty); residual rows
        // x: a dx - b dy + tx - (x' - cx); y: b dx + a dy + ty - (y' - cy).
        let mut n = [[0.0f64; 4]; 4];
        let mut r = [0.0f64; 4];
        for ((s, d), w) in src.iter().zip(dst).zip(w) {
            let (dx, dy) = (s.0 - CENTRE.0, s.1 - CENTRE.1);
            let jx = [dx, -dy, 1.0, 0.0];
            let jy = [dy, dx, 0.0, 1.0];
            let (ex, ey) = (d.0 - CENTRE.0, d.1 - CENTRE.1);
            for i in 0..4 {
                let wi_x = w[0] * jx[i] + w[1] * jy[i];
                let wi_y = w[1] * jx[i] + w[2] * jy[i];
                for k in 0..4 {
                    n[i][k] += wi_x * jx[k] + wi_y * jy[k];
                }
                r[i] += wi_x * ex + wi_y * ey;
            }
        }
        let x = solve4(n, r)?;
        Some(Similarity {
            a: x[0],
            b: x[1],
            tx: x[2],
            ty: x[3],
        })
    }

    /// Unit-weight fit.
    pub fn fit_plain(src: &[(f64, f64)], dst: &[(f64, f64)]) -> Option<Similarity> {
        let w = vec![[1.0, 0.0, 1.0]; src.len()];
        Similarity::fit(src, dst, &w)
    }
}

/// Solves a 4 x 4 system by Gaussian elimination with partial pivoting.
pub fn solve4(mut a: [[f64; 4]; 4], mut b: [f64; 4]) -> Option<[f64; 4]> {
    solve_n(
        &mut a.iter_mut().map(|r| r.to_vec()).collect::<Vec<_>>(),
        &mut b,
    )
    .map(|x| {
        let mut o = [0.0; 4];
        o.copy_from_slice(&x);
        o
    })
}

/// Solves `a x = b` in place by Gaussian elimination with partial
/// pivoting; `None` when singular.
pub fn solve_n(a: &mut [Vec<f64>], b: &mut [f64]) -> Option<Vec<f64>> {
    let n = b.len();
    let scale = a
        .iter()
        .flat_map(|r| r.iter())
        .fold(0.0f64, |m, v| m.max(v.abs()));
    if !(scale.is_finite() && scale > 0.0) {
        return None;
    }
    for col in 0..n {
        let piv = (col..n).max_by(|&i, &j| a[i][col].abs().total_cmp(&a[j][col].abs()))?;
        if a[piv][col].abs() <= 1e-14 * scale {
            return None;
        }
        a.swap(col, piv);
        b.swap(col, piv);
        for row in col + 1..n {
            let f = a[row][col] / a[col][col];
            if f == 0.0 {
                continue;
            }
            for k in col..n {
                a[row][k] -= f * a[col][k];
            }
            b[row] -= f * b[col];
        }
    }
    let mut x = vec![0.0; n];
    for i in (0..n).rev() {
        let mut s = b[i];
        for k in i + 1..n {
            s -= a[i][k] * x[k];
        }
        x[i] = s / a[i][i];
    }
    x.iter().all(|v| v.is_finite()).then_some(x)
}

/// The true image motion between two cameras on one fixed head (nodal
/// offset 0, so a pure homography): for each 1080p-equivalent point of
/// `points` in `reference`'s image, the ray is cast and projected through
/// every camera of `frame` (the frame's subframes), the positions averaged
/// (what the shutter shows), and the similarity fitted to the pairs. Points
/// that do not project are skipped; `None` with fewer than 4.
pub fn camera_motion(
    reference: &CameraModel,
    frame: &[CameraModel],
    points: &[(f64, f64)],
) -> Option<Similarity> {
    let k = f64::from(reference.raster.width) / 1920.0;
    let mut src = Vec::with_capacity(points.len());
    let mut dst = Vec::with_capacity(points.len());
    'pts: for &(x, y) in points {
        let Some(ray) = reference.pixel_ray(ImagePoint::new(x * k, y * k)) else {
            continue;
        };
        let p = ray.at(100.0);
        let (mut sx, mut sy) = (0.0, 0.0);
        for cam in frame {
            let Some(q) = cam.project(p) else {
                continue 'pts;
            };
            sx += q.u;
            sy += q.v;
        }
        let n = frame.len().max(1) as f64;
        src.push((x, y));
        dst.push((sx / n / k, sy / n / k));
    }
    if src.len() < 4 {
        return None;
    }
    Similarity::fit_plain(&src, &dst)
}

/// A grid of `nx` x `ny` 1080p-equivalent points at the centres of equal
/// cells of the frame.
pub fn grid_points(nx: u32, ny: u32) -> Vec<(f64, f64)> {
    let mut out = Vec::with_capacity((nx * ny) as usize);
    for j in 0..ny {
        for i in 0..nx {
            out.push((
                (f64::from(i) + 0.5) * 1920.0 / f64::from(nx),
                (f64::from(j) + 0.5) * 1080.0 / f64::from(ny),
            ));
        }
    }
    out
}
