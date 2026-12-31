//! Heat shimmer (card MB-06a, D-076): a local, time-varying warp in image
//! coordinates.
//!
//! Per image axis `c`, `d_c(p, t) = (D / sqrt 2) sqrt(2 / M) sum_m cos(k_m .
//! p + 2 pi f_m t + phi_m)` over [`MODES`] modes, `k_m` drawn from `N(0, I /
//! L^2)` per component, `f_m` uniform in `[0.9 f, 1.1 f]` and `phi_m` uniform,
//! with `p` and `d` in 1080p-equivalent pixels. In expectation each axis has
//! variance `D^2 / 2` and covariance `exp(-r^2 / (2 L^2))`, so the total 2D
//! RMS is `D`. The renderer samples the scene at `p + d(p, t)` (frame time,
//! the same for every subframe of the frame), from a grid of spacing about
//! `L / 8` bilinearly interpolated ([`Grid`]).

use notele_core::conformance::SplitMix64;
use serde_json::{Value, json};

/// Modes per image axis.
pub const MODES: usize = 128;

/// One Fourier mode, 1080p-equivalent pixels and seconds.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Mode {
    pub kx: f64,
    pub ky: f64,
    pub omega: f64,
    pub phase: f64,
}

/// The shimmer field of a clip.
#[derive(Clone, Debug, PartialEq)]
pub struct Shimmer {
    pub displacement_px: f64,
    pub correlation_px: f64,
    pub frequency_hz: f64,
    /// Modes of the x and the y component.
    pub modes: [Vec<Mode>; 2],
}

fn gaussian(rng: &mut SplitMix64) -> f64 {
    // Box-Muller; `1 - unit` is in (0, 1].
    let u1 = 1.0 - rng.unit();
    let u2 = rng.unit();
    (-2.0 * u1.ln()).sqrt() * (std::f64::consts::TAU * u2).cos()
}

impl Shimmer {
    /// Draws the field from its own random stream.
    pub fn draw(
        rng: &mut SplitMix64,
        displacement_px: f64,
        correlation_px: f64,
        frequency_hz: f64,
    ) -> Shimmer {
        let l = correlation_px.max(1e-6);
        let mut component = || {
            (0..MODES)
                .map(|_| Mode {
                    kx: gaussian(rng) / l,
                    ky: gaussian(rng) / l,
                    omega: std::f64::consts::TAU * frequency_hz * (0.9 + 0.2 * rng.unit()),
                    phase: std::f64::consts::TAU * rng.unit(),
                })
                .collect::<Vec<_>>()
        };
        let x = component();
        let y = component();
        Shimmer {
            displacement_px,
            correlation_px,
            frequency_hz,
            modes: [x, y],
        }
    }

    /// The per-mode amplitude.
    fn amplitude(&self) -> f64 {
        self.displacement_px / std::f64::consts::SQRT_2 * (2.0 / MODES as f64).sqrt()
    }

    /// Displacement at `(x, y)` (1080p-equivalent px) and time `t_s`,
    /// summed directly.
    pub fn at(&self, x: f64, y: f64, t_s: f64) -> [f64; 2] {
        let a = self.amplitude();
        let mut out = [0.0; 2];
        for (c, modes) in self.modes.iter().enumerate() {
            out[c] = a * modes
                .iter()
                .map(|m| (m.kx * x + m.ky * y + m.omega * t_s + m.phase).cos())
                .sum::<f64>();
        }
        out
    }

    /// The field on a grid over a `width` x `height` raster at frame time
    /// `t_s`, in that raster's pixels.
    pub fn grid(&self, t_s: f64, width: u32, height: u32) -> Grid {
        let to_1080 = 1920.0 / f64::from(width);
        let l_px = self.correlation_px / to_1080;
        let spacing = (l_px / 8.0).clamp(0.5, 8.0);
        let nx = (f64::from(width) / spacing).ceil() as usize + 2;
        let ny = (f64::from(height) / spacing).ceil() as usize + 2;
        let a = self.amplitude() / to_1080;
        let mut d = [vec![0.0f64; nx * ny], vec![0.0f64; nx * ny]];
        let mut col = vec![(0.0f64, 0.0f64); nx];
        let mut row = vec![(0.0f64, 0.0f64); ny];
        for (c, modes) in self.modes.iter().enumerate() {
            for m in modes {
                for (i, v) in col.iter_mut().enumerate() {
                    let x = i as f64 * spacing * to_1080;
                    let (s, co) = (m.kx * x).sin_cos();
                    *v = (co, s);
                }
                for (j, v) in row.iter_mut().enumerate() {
                    let y = j as f64 * spacing * to_1080;
                    let (s, co) = (m.ky * y + m.omega * t_s + m.phase).sin_cos();
                    *v = (co, s);
                }
                for (j, r) in row.iter().enumerate() {
                    let out = &mut d[c][j * nx..(j + 1) * nx];
                    for (o, cl) in out.iter_mut().zip(&col) {
                        *o += a * (cl.0 * r.0 - cl.1 * r.1);
                    }
                }
            }
        }
        let [dx, dy] = d;
        Grid {
            spacing,
            nx,
            ny,
            width,
            height,
            dx,
            dy,
        }
    }

    /// The clip-level record (`clip.json`).
    pub fn to_json(&self) -> Value {
        json!({
            "displacement_px": self.displacement_px,
            "correlation_px": self.correlation_px,
            "frequency_hz": self.frequency_hz,
            "modes_per_axis": MODES,
            "definition": "per image axis d(p, t) = (D / sqrt 2) sqrt(2 / M) sum_m cos(kx x + ky y + omega t + phase), p and d in 1080p-equivalent px; k ~ N(0, I / L^2), omega = 2 pi f u, u uniform in [0.9, 1.1], phase uniform; the full render samples the scene at p + d(p, t_frame), from a grid of spacing clamp(L / 8, 0.5, 8) raster px bilinearly interpolated; the clean measurement pass has no shimmer",
            "modes": self.modes.iter().map(|ms| ms.iter().map(|m| json!([m.kx, m.ky, m.omega, m.phase])).collect::<Vec<_>>()).collect::<Vec<_>>(),
        })
    }
}

/// The shimmer field of one frame sampled on a grid, raster pixels.
#[derive(Clone, Debug, PartialEq)]
pub struct Grid {
    pub spacing: f64,
    pub nx: usize,
    pub ny: usize,
    pub width: u32,
    pub height: u32,
    pub dx: Vec<f64>,
    pub dy: Vec<f64>,
}

impl Grid {
    /// The image sample position for raster position `(u, v)`.
    pub fn displace(&self, u: f64, v: f64) -> (f64, f64) {
        let gx = (u / self.spacing).clamp(0.0, (self.nx - 1) as f64);
        let gy = (v / self.spacing).clamp(0.0, (self.ny - 1) as f64);
        let (i, j) = (
            (gx.floor() as usize).min(self.nx - 2),
            (gy.floor() as usize).min(self.ny - 2),
        );
        let (fx, fy) = (gx - i as f64, gy - j as f64);
        let at = |d: &[f64]| {
            let k = j * self.nx + i;
            let top = d[k] * (1.0 - fx) + d[k + 1] * fx;
            let bottom = d[k + self.nx] * (1.0 - fx) + d[k + self.nx + 1] * fx;
            top * (1.0 - fy) + bottom * fy
        };
        (u + at(&self.dx), v + at(&self.dy))
    }

    /// The realised total 2D RMS over the grid nodes inside the raster,
    /// 1080p-equivalent pixels.
    pub fn rms_1080(&self) -> f64 {
        let (mut sum, mut n) = (0.0, 0usize);
        for j in 0..self.ny {
            if j as f64 * self.spacing > f64::from(self.height) {
                break;
            }
            for i in 0..self.nx {
                if i as f64 * self.spacing > f64::from(self.width) {
                    break;
                }
                let k = j * self.nx + i;
                sum += self.dx[k] * self.dx[k] + self.dy[k] * self.dy[k];
                n += 1;
            }
        }
        if n == 0 {
            return 0.0;
        }
        (sum / n as f64).sqrt() * 1920.0 / f64::from(self.width)
    }
}
