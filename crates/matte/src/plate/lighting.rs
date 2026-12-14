use super::*;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Fit {
    pub correction: Option<Correction>,
    pub patches_seen: u8,
    pub patches_used: u8,
    /// Per-channel model used by the final successful fit, not live state.
    pub offset_only: [bool; 3],
}

#[derive(Clone, Copy, Default)]
struct Moments {
    n: u64,
    x: [f64; 3],
    y: [f64; 3],
    xx: [f64; 3],
    xy: [f64; 3],
}
impl Moments {
    fn add(&mut self, p: [f32; 3], f: [f32; 3]) {
        self.n += 1;
        for k in 0..3 {
            let (x, y) = (f64::from(p[k]), f64::from(f[k]));
            self.x[k] += x;
            self.y[k] += y;
            self.xx[k] += x * x;
            self.xy[k] += x * y;
        }
    }
    fn merge(&mut self, b: &Self) {
        self.n += b.n;
        for k in 0..3 {
            self.x[k] += b.x[k];
            self.y[k] += b.y[k];
            self.xx[k] += b.xx[k];
            self.xy[k] += b.xy[k];
        }
    }
    fn solve(&self) -> Option<(Correction, [bool; 3])> {
        let mut c = Correction::IDENTITY;
        let mut offset_only = [false; 3];
        if self.n < 2 {
            return None;
        }
        let n = self.n as f64;
        for (k, model) in offset_only.iter_mut().enumerate() {
            let den = (self.xx[k] - self.x[k] * self.x[k] / n).max(0.0);
            // Below six codes of plate spread gain is not identifiable.
            // Choose independently for each channel, again after rejection.
            *model = den / n < 6.0_f64.powi(2);
            let g = if *model {
                1.0
            } else {
                (self.xy[k] - self.x[k] * self.y[k] / n) / den
            };
            c.gain[k] = g as f32;
            c.offset[k] = ((self.y[k] - g * self.x[k]) / n) as f32;
        }
        // Initial fit may exceed gain bounds due to an outlier; only the
        // once-refitted result is judged against the physical gain limits.
        if c.gain.iter().chain(&c.offset).all(|v| v.is_finite()) {
            Some((c, offset_only))
        } else {
            None
        }
    }
}
fn solve(
    moments: &[Moments; MAX_PATCHES],
    usable: &[bool; MAX_PATCHES],
) -> Option<(Correction, [bool; 3])> {
    let mut all = Moments::default();
    for (m, u) in moments.iter().zip(usable) {
        if *u {
            all.merge(m);
        }
    }
    all.solve()
}

/// Independent per-frame fit. Patch membership is fixed at capture/draw;
/// masking only admits/rejects scalar patches, never partitions the key.
/// Shape/value errors must not masquerade as insufficient usable patch data.
pub fn fit_correction(
    frame: &FrameView<'_>,
    view: &PlateView,
    colour_raw: &[f32],
) -> Result<Fit, PlateError> {
    view.check_frame(frame)?;
    if colour_raw.len() != view.valid.len() {
        return Err(error("colour_raw", "length differs from view raster"));
    }
    if colour_raw
        .iter()
        .any(|v| !v.is_finite() || !(0.0..=1.0).contains(v))
    {
        return Err(error("colour_raw", "expected finite keys in [0, 1]"));
    }
    let mut fit = Fit::default();
    let mut moments = [Moments::default(); MAX_PATCHES];
    let mut paintable = [0usize; MAX_PATCHES];
    for (i, raw) in colour_raw.iter().enumerate() {
        let id = view.patch[i];
        if id == 0 || view.valid[i] != 1 {
            continue;
        }
        let k = usize::from(id - 1);
        paintable[k] += usize::from(*raw >= 0.9);
        moments[k].add(
            [view.y[i], view.cb[i], view.cr[i]],
            frame.colour(i % view.width as usize, i / view.width as usize),
        );
    }
    fit.patches_seen = moments.iter().filter(|m| m.n > 0).count() as u8;
    let mut usable =
        std::array::from_fn(|k| moments[k].n >= 16 && paintable[k] as u64 * 10 >= moments[k].n * 9);
    fit.patches_used = usable.iter().filter(|v| **v).count() as u8;
    if usize::from(fit.patches_used) < MIN_PATCHES {
        return Ok(fit);
    }
    let Some((initial, _)) = solve(&moments, &usable) else {
        return Ok(fit);
    };
    let mut residual = [0.0; MAX_PATCHES];
    for i in 0..view.valid.len() {
        let id = view.patch[i];
        if id == 0 || view.valid[i] != 1 || !usable[usize::from(id - 1)] {
            continue;
        }
        let f = frame.colour(i % view.width as usize, i / view.width as usize);
        let p = [view.y[i], view.cb[i], view.cr[i]];
        for k in 0..3 {
            let d = f64::from(f[k])
                - (f64::from(initial.gain[k]) * f64::from(p[k]) + f64::from(initial.offset[k]));
            residual[usize::from(id - 1)] += d * d;
        }
    }
    let mut rms = Vec::new();
    for k in 0..MAX_PATCHES {
        if usable[k] {
            residual[k] = (residual[k] / moments[k].n as f64).sqrt();
            rms.push(residual[k]);
        }
    }
    rms.sort_by(f64::total_cmp);
    let median = if rms.len() % 2 == 0 {
        (rms[rms.len() / 2 - 1] + rms[rms.len() / 2]) / 2.0
    } else {
        rms[rms.len() / 2]
    };
    let limit = (3.0 * median).max(8.0);
    for k in 0..MAX_PATCHES {
        usable[k] &= residual[k] <= limit;
    }
    fit.patches_used = usable.iter().filter(|u| **u).count() as u8;
    if usize::from(fit.patches_used) >= MIN_PATCHES
        && let Some((correction, offset_only)) = solve(&moments, &usable)
        && correction.check().is_ok()
    {
        fit.correction = Some(correction);
        fit.offset_only = offset_only;
    }
    Ok(fit)
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LightingState {
    pub correction: Correction,
    pub held_frames: u32,
    pub alarm: bool,
}
/// Exactly six correction scalars and one hold counter, independent of raster.
pub struct LightingHold {
    correction: Correction,
    held_frames: u32,
}
impl Default for LightingHold {
    fn default() -> Self {
        Self {
            correction: Correction::IDENTITY,
            held_frames: 0,
        }
    }
}
impl LightingHold {
    pub fn update(&mut self, fit: Option<Correction>) -> LightingState {
        if let Some(c) = fit.filter(|c| c.check().is_ok()) {
            self.correction = c;
            self.held_frames = 0;
        } else {
            self.held_frames = self.held_frames.saturating_add(1);
            if self.held_frames > HOLD_FRAMES {
                self.correction = Correction::IDENTITY;
            }
        }
        LightingState {
            correction: self.correction,
            held_frames: self.held_frames,
            alarm: self.held_frames > HOLD_FRAMES,
        }
    }
}
