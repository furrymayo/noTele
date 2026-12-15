use super::*;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Fit {
    pub correction: Option<Correction>,
    pub patches_seen: usize,
    pub patches_used: usize,
    /// Per-channel model used by the final successful fit, not live state.
    pub offset_only: [bool; 3],
}

/// Optional, transient observation of the same fit used by the live caller.
/// No diagnostic history or per-pixel state is retained by the keyer.
#[derive(Clone, Debug)]
pub struct PatchFitDiagnostic {
    pub region: usize,
    pub patch: usize,
    pub pixels: u64,
    pub paintable_pixels: usize,
    pub reason: &'static str,
    /// Three-channel vector RMS against the initial fit (rejection statistic).
    pub residual_codes: Option<f64>,
    pub plate_mean: [f64; 3],
    pub plate_std: [f64; 3],
    pub frame_mean: [f64; 3],
}

#[derive(Clone, Debug, Default)]
pub struct FitDiagnostics {
    pub patches: Vec<PatchFitDiagnostic>,
    pub initial: Option<Correction>,
    pub rejection_limit_codes: Option<f64>,
    pub final_rms_codes: Option<f64>,
    pub failure_reason: &'static str,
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
fn solve(moments: &[Moments], usable: &[bool]) -> Option<(Correction, [bool; 3])> {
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
    fit_correction_regions(frame, &[view], colour_raw)
}

/// Pool capture-time sensor patches across graphic regions for one global
/// per-frame fit. This has no temporal state; callers retain one LightingHold.
pub fn fit_correction_regions(
    frame: &FrameView<'_>,
    views: &[&PlateView],
    colour_raw: &[f32],
) -> Result<Fit, PlateError> {
    fit_regions(frame, views, colour_raw, None)
}

/// Offline inspection only; observes the identical fit/rejection decisions.
pub fn fit_correction_regions_diagnostic(
    frame: &FrameView<'_>,
    views: &[&PlateView],
    colour_raw: &[f32],
) -> Result<(Fit, FitDiagnostics), PlateError> {
    let mut detail = FitDiagnostics::default();
    let fit = fit_regions(frame, views, colour_raw, Some(&mut detail))?;
    Ok((fit, detail))
}

fn fit_regions(
    frame: &FrameView<'_>,
    views: &[&PlateView],
    colour_raw: &[f32],
    mut detail: Option<&mut FitDiagnostics>,
) -> Result<Fit, PlateError> {
    frame.check().map_err(|e| error("frame", &e.to_string()))?;
    for view in views {
        view.check_frame(frame)?;
    }
    if colour_raw.len() != frame.width() as usize * frame.height() as usize {
        return Err(error("colour_raw", "length differs from view raster"));
    }
    if colour_raw
        .iter()
        .any(|v| !v.is_finite() || !(0.0..=1.0).contains(v))
    {
        return Err(error("colour_raw", "expected finite keys in [0, 1]"));
    }
    let count = views
        .len()
        .checked_mul(MAX_PATCHES)
        .ok_or_else(|| error("views", "patch count overflow"))?;
    let mut fit = Fit::default();
    let mut moments = vec![Moments::default(); count];
    let mut paintable = vec![0usize; count];
    for (region, view) in views.iter().enumerate() {
        for (i, raw) in colour_raw.iter().enumerate() {
            let id = view.patch[i];
            if id == 0 || view.valid[i] != 1 {
                continue;
            }
            let k = region * MAX_PATCHES + usize::from(id - 1);
            paintable[k] += usize::from(*raw >= 0.9);
            moments[k].add(
                [view.y[i], view.cb[i], view.cr[i]],
                frame.colour(i % view.width as usize, i / view.width as usize),
            );
        }
    }
    fit.patches_seen = moments.iter().filter(|m| m.n > 0).count();
    let mut usable: Vec<bool> = moments
        .iter()
        .zip(&paintable)
        .map(|(m, p)| m.n >= 16 && *p as u64 * 10 >= m.n * 9)
        .collect();
    fit.patches_used = usable.iter().filter(|v| **v).count();
    if let Some(d) = detail.as_deref_mut() {
        d.patches = moments
            .iter()
            .enumerate()
            .map(|(k, m)| {
                let n = m.n.max(1) as f64;
                PatchFitDiagnostic {
                    region: k / MAX_PATCHES,
                    patch: k % MAX_PATCHES + 1,
                    pixels: m.n,
                    paintable_pixels: paintable[k],
                    reason: if m.n == 0 {
                        "no_samples"
                    } else if m.n < 16 {
                        "too_few_pixels"
                    } else if !usable[k] {
                        "colour_gate"
                    } else {
                        "used"
                    },
                    residual_codes: None,
                    plate_mean: m.x.map(|x| x / n),
                    plate_std: std::array::from_fn(|ch| {
                        (m.xx[ch] / n - (m.x[ch] / n).powi(2)).max(0.0).sqrt()
                    }),
                    frame_mean: m.y.map(|y| y / n),
                }
            })
            .collect();
    }
    if fit.patches_used < MIN_PATCHES {
        if let Some(d) = detail {
            d.failure_reason = "fewer_than_four_usable_patches";
        }
        return Ok(fit);
    }
    let Some((initial, _)) = solve(&moments, &usable) else {
        if let Some(d) = detail {
            d.failure_reason = "initial_solve_failed";
        }
        return Ok(fit);
    };
    let mut residual = vec![0.0; count];
    for (region, view) in views.iter().enumerate() {
        for i in 0..view.valid.len() {
            let id = view.patch[i];
            if id == 0 || view.valid[i] != 1 {
                continue;
            }
            let patch = region * MAX_PATCHES + usize::from(id - 1);
            if !usable[patch] {
                continue;
            }
            let f = frame.colour(i % view.width as usize, i / view.width as usize);
            let p = [view.y[i], view.cb[i], view.cr[i]];
            for k in 0..3 {
                let d = f64::from(f[k])
                    - (f64::from(initial.gain[k]) * f64::from(p[k]) + f64::from(initial.offset[k]));
                residual[patch] += d * d;
            }
        }
    }
    let mut rms = Vec::new();
    for k in 0..count {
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
    if let Some(d) = detail.as_deref_mut() {
        d.initial = Some(initial);
        d.rejection_limit_codes = Some(limit);
        for k in 0..count {
            if usable[k] {
                d.patches[k].residual_codes = Some(residual[k]);
                if residual[k] > limit {
                    d.patches[k].reason = "residual_outlier";
                }
            }
        }
    }
    for k in 0..count {
        usable[k] &= residual[k] <= limit;
    }
    fit.patches_used = usable.iter().filter(|u| **u).count();
    if fit.patches_used >= MIN_PATCHES
        && let Some((correction, offset_only)) = solve(&moments, &usable)
        && correction.check().is_ok()
    {
        fit.correction = Some(correction);
        fit.offset_only = offset_only;
    }
    if let Some(d) = detail {
        d.failure_reason = if fit.patches_used < MIN_PATCHES {
            "fewer_than_four_after_rejection"
        } else if fit.correction.is_none() {
            "refit_failed_or_gain_out_of_bounds"
        } else {
            ""
        };
        if let Some(c) = fit.correction {
            let mut sum = 0.0;
            let mut n = 0u64;
            for (region, view) in views.iter().enumerate() {
                for i in 0..view.valid.len() {
                    let id = view.patch[i];
                    if id == 0
                        || view.valid[i] != 1
                        || !usable[region * MAX_PATCHES + usize::from(id - 1)]
                    {
                        continue;
                    }
                    let p = [view.y[i], view.cb[i], view.cr[i]];
                    let f = frame.colour(i % view.width as usize, i / view.width as usize);
                    for ch in 0..3 {
                        sum += (f64::from(f[ch])
                            - (f64::from(c.gain[ch]) * f64::from(p[ch]) + f64::from(c.offset[ch])))
                        .powi(2);
                    }
                    n += 1;
                }
            }
            d.final_rms_codes = Some((sum / n.max(1) as f64).sqrt());
        }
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
