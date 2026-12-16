//! Parameter layout, shared-shot blocks and frame-local numerical derivatives.
use super::super::lm::Problem;
use super::super::*;
use super::init::initialise;
use super::observation::{residual, rows};
use super::{camera, initial_mount, ptz};
use crate::camera::{CameraModel, MountAttitude};
use crate::geometry::ImagePoint;
use std::collections::{BTreeMap, BTreeSet};

pub(super) struct Frame {
    pub source: usize,
    pub lens: usize,
    /// Pan/tilt block, shared by a locked shot or a named sweep.
    pub block: usize,
    pub focal: usize,
    pub k: Option<usize>,
    pub kept: Vec<bool>,
    pub active: Vec<(usize, usize)>,
    pub start: usize,
    pub end: usize,
}

pub(super) struct Lens {
    pub name: String,
    pub pp: usize,
    pub sweeps: Vec<usize>,
}

pub(super) struct Joint<'a> {
    pub input: &'a CalInput,
    pub frames: Vec<Frame>,
    pub lenses: Vec<Lens>,
    pub steps: Vec<f64>,
    pub observation_rows: usize,
    pub total_rows: usize,
    // A column re-evaluates only these frames; sweep f/k additionally touch
    // the non-sweep frames consuming that lens's interpolated table.
    touches: Vec<Vec<bool>>,
}

impl<'a> Joint<'a> {
    pub fn build(
        input: &'a CalInput,
        skipped: &mut Vec<SkippedFrame>,
        mount: Option<&crate::camera::CameraMount>,
        previous: Option<&BTreeMap<usize, crate::camera::Ptz>>,
    ) -> Result<(Self, Vec<f64>), CalError> {
        let mut usable = Vec::new();
        for (i, f) in input.frames.iter().enumerate() {
            let count: usize = f.obs.iter().map(rows).sum();
            let labels: BTreeSet<_> = f.obs.iter().map(|o| &o.label).collect();
            if f.role == FrameRole::Moving && input.is_fixed_focal(&f.lens) {
                // D-052: a fixed-focal profile is valid at one zoom position
                // only, so a moving frame cannot share its distortion during
                // the joint fit; evaluation hand-solves it against the file.
                skipped.push(SkippedFrame {
                    frame: f.id.clone(),
                    reason: format!(
                        "moving frame on fixed-focal lens {}: hand-solved at evaluation only",
                        f.lens
                    ),
                });
            } else if count < input.settings.min_residuals_per_frame || labels.len() < 3 {
                skipped.push(SkippedFrame {
                    frame: f.id.clone(),
                    reason: format!(
                        "only {count} scalar residuals and {} distinct labels",
                        labels.len()
                    ),
                });
            } else {
                usable.push(i);
            }
        }
        if usable.is_empty() {
            return Err(CalError::TooFewObservations {
                detail: "no usable frames".into(),
            });
        }
        let names: BTreeSet<_> = input.frames.iter().map(|f| f.lens.clone()).collect();
        for name in &names {
            if input.is_fixed_focal(name) {
                // One usable locked shot makes the lens's only profile sample.
                if !usable.iter().any(|&i| {
                    input.frames[i].lens == *name
                        && matches!(input.frames[i].role, FrameRole::Locked { .. })
                }) {
                    return Err(CalError::TooFewObservations {
                        detail: format!("fixed-focal lens {name}: no usable locked-shot frame"),
                    });
                }
                continue;
            }
            let n = usable
                .iter()
                .filter(|&&i| {
                    input.frames[i].lens == *name
                        && matches!(input.frames[i].role, FrameRole::Sweep { .. })
                })
                .count();
            if n < input.settings.min_sweep_steps {
                return Err(CalError::NoZoomRange {
                    lens: name.clone(),
                    detail: format!("{n} usable sweep frames"),
                });
            }
        }
        let guess = mount.cloned().unwrap_or_else(|| initial_mount(input));
        let c = guess.rotation_centre;
        let mut x = vec![
            c.x,
            c.y,
            c.z,
            guess.attitude.roll_rad,
            guess.attitude.pitch_rad,
            guess.nodal_offset_m,
            0.0,
        ];
        let mut steps = vec![1e-6, 1e-6, 1e-6, 1e-7, 1e-7, 1e-6, 1e-6];
        let mut lenses = Vec::new();
        // D-052: fixed-focal lenses are zoom positions of one head and lens,
        // so they share ONE principal point (SPEC §4.6: constant over zoom);
        // a single locked shot cannot separate its own from pan and tilt.
        let mut fixed_pp = None;
        for name in names {
            let pp = if input.is_fixed_focal(&name)
                && let Some(pp) = fixed_pp
            {
                pp
            } else {
                let pp = x.len();
                x.extend([
                    f64::from(input.raster.width) / 2.0,
                    f64::from(input.raster.height) / 2.0,
                ]);
                steps.extend([1e-4; 2]);
                if input.is_fixed_focal(&name) {
                    fixed_pp = Some(pp);
                }
                pp
            };
            lenses.push(Lens {
                name,
                pp,
                sweeps: Vec::new(),
            });
        }
        // An enum-shaped key avoids a frame id colliding with a shot id.
        let mut groups: BTreeMap<(bool, String), Vec<usize>> = BTreeMap::new();
        for i in usable {
            let key = match &input.frames[i].role {
                FrameRole::Locked { shot } => (true, shot.clone()),
                _ => (false, input.frames[i].id.clone()),
            };
            groups.entry(key).or_default().push(i);
        }
        // Independent searches use the complete same grid and produce seeds
        // in stable group order. Bound threads so large annotation sets cannot
        // create one OS thread per frame (this is offline, not the live path).
        let groups: Vec<_> = groups.into_values().collect();
        let mut sweeps: BTreeMap<&str, Vec<usize>> = BTreeMap::new();
        for (g, sources) in groups.iter().enumerate() {
            if let FrameRole::Sweep { sweep } = &input.frames[sources[0]].role {
                sweeps.entry(sweep).or_default().push(g);
            }
        }
        // A sweep has ONE head, not one independent angular search per hold.
        // Search its two best-covered anchors; every other hold gets the full
        // focal search at those candidate heads below. Prefer distinct labels,
        // then scalar coverage, with stable group order breaking ties. Returning
        // holds do not multiply the expensive full-circle search in debug.
        let mut anchors = BTreeSet::new();
        for indices in sweeps.values() {
            let mut ranked = indices.clone();
            ranked.sort_by_key(|&g| {
                let obs = &input.frames[groups[g][0]].obs;
                std::cmp::Reverse((
                    obs.iter().map(|o| &o.label).collect::<BTreeSet<_>>().len(),
                    obs.iter().map(rows).sum::<usize>(),
                ))
            });
            anchors.extend(ranked.into_iter().take(2).map(|g| groups[g][0]));
        }
        let workers = std::thread::available_parallelism()
            .map_or(1, usize::from)
            .min(16);
        let mut seeds = Vec::with_capacity(groups.len());
        for batch in groups.chunks(workers) {
            let batch_seeds = std::thread::scope(|scope| {
                let handles: Vec<_> = batch
                    .iter()
                    .map(|sources| {
                        let anchor = anchors.contains(&sources[0]);
                        scope.spawn(move || {
                            if matches!(input.frames[sources[0]].role, FrameRole::Sweep { .. })
                                && !anchor
                            {
                                return None;
                            }
                            let observations =
                                sources.iter().flat_map(|&i| &input.frames[i].obs).collect();
                            let approx = previous.and_then(|p| p.get(&sources[0])).copied();
                            initialise(input, observations, mount, approx)
                                .filter(|(_, rms)| *rms <= 20.0)
                        })
                    })
                    .collect();
                handles
                    .into_iter()
                    .map(|h| {
                        h.join().map_err(|_| CalError::NoConvergence {
                            detail: "initialisation worker panicked".into(),
                        })
                    })
                    .collect::<Result<Vec<_>, _>>()
            })?;
            seeds.extend(batch_seeds);
        }
        // Rank candidate heads on the entire named sweep, fitting each
        // frame's focal at that SAME head. Independent line-only fits can be
        // ambiguous; blindly installing the first head invalidates every other
        // frame's previously checked RMS. No focal ratios or truth are used.
        for indices in sweeps.values() {
            // If both anchors were uninitialisable, try the remaining holds
            // before refusing a sweep; coverage ranking is not an admission
            // shortcut and must not hide a usable alternative head.
            if indices.iter().all(|&g| seeds[g].is_none()) {
                for &g in indices {
                    if anchors.contains(&groups[g][0]) {
                        continue;
                    }
                    let obs = groups[g]
                        .iter()
                        .flat_map(|&i| &input.frames[i].obs)
                        .collect();
                    seeds[g] = initialise(input, obs, mount, None).filter(|(_, rms)| *rms <= 20.0);
                    if seeds[g].is_some() {
                        break;
                    }
                }
            }
            let mut best = None;
            for candidate in indices.iter().filter_map(|&g| seeds[g]) {
                let trial: Vec<_> = indices
                    .iter()
                    .map(|&g| {
                        let observations = groups[g]
                            .iter()
                            .flat_map(|&i| &input.frames[i].obs)
                            .collect();
                        super::init::with_head(
                            input,
                            observations,
                            [candidate.0[0], candidate.0[1]],
                            mount,
                        )
                    })
                    .collect();
                let score = trial
                    .iter()
                    .zip(indices)
                    .map(|(seed, &g)| {
                        let rows: usize = groups[g]
                            .iter()
                            .flat_map(|&i| &input.frames[i].obs)
                            .map(rows)
                            .sum();
                        seed.map_or(2500.0, |(_, rms)| rms * rms) * rows as f64
                    })
                    .sum::<f64>();
                if best.as_ref().is_none_or(|(old, _)| score < *old) {
                    best = Some((score, trial));
                }
            }
            if let Some((_, trial)) = best {
                for (&g, seed) in indices.iter().zip(trial) {
                    seeds[g] = seed.filter(|(_, rms)| *rms <= 20.0);
                }
            }
        }
        let mut frames = Vec::new();
        let mut sweep_heads = BTreeMap::new();
        for (sources, seed) in groups.iter().zip(seeds) {
            if std::env::var_os("NOTELE_CAL_TRACE").is_some() {
                for &i in sources {
                    eprintln!("CAL_INIT {:?} {seed:?}", input.frames[i].id);
                }
            }
            let Some((seed, _)) = seed else {
                for &i in sources {
                    skipped.push(SkippedFrame {
                        frame: input.frames[i].id.clone(),
                        reason: "no pose found (best RMS exceeds 20 px)".into(),
                    });
                }
                continue;
            };
            let block = if let FrameRole::Sweep { sweep } = &input.frames[sources[0]].role {
                *sweep_heads.entry(sweep).or_insert_with(|| {
                    let block = x.len();
                    x.extend_from_slice(&seed[..2]);
                    steps.extend([1e-7; 2]);
                    block
                })
            } else {
                let block = x.len();
                x.extend_from_slice(&seed[..2]);
                steps.extend([1e-7; 2]);
                block
            };
            let focal = x.len();
            x.push(seed[2]);
            steps.push(1e-7);
            // D-052: a fixed-focal lens's locked shot owns ONE distortion
            // block shared by all its frames, with the sweep-step prior; the
            // shot is the lens's single profile sample.
            let first = &input.frames[sources[0]];
            let shot_k = if input.is_fixed_focal(&first.lens)
                && matches!(first.role, FrameRole::Locked { .. })
            {
                let k = x.len();
                x.extend([0.0; 2]);
                steps.extend([1e-6; 2]);
                Some(k)
            } else {
                None
            };
            for &source in sources {
                let f = &input.frames[source];
                let lens = lenses
                    .iter()
                    .position(|l| l.name == f.lens)
                    .ok_or_else(|| CalError::BadInput {
                        detail: "missing lens layout".into(),
                    })?;
                let k = if shot_k.is_some() {
                    if source == sources[0] {
                        lenses[lens].sweeps.push(frames.len());
                    }
                    shot_k
                } else if matches!(f.role, FrameRole::Sweep { .. }) {
                    let k = x.len();
                    x.extend([0.0; 2]);
                    steps.extend([1e-6; 2]);
                    lenses[lens].sweeps.push(frames.len());
                    Some(k)
                } else {
                    None
                };
                frames.push(Frame {
                    source,
                    lens,
                    block,
                    focal,
                    k,
                    kept: vec![true; f.obs.len()],
                    active: Vec::new(),
                    start: 0,
                    end: 0,
                });
            }
        }
        if frames.is_empty() {
            return Err(CalError::TooFewObservations {
                detail: "no frame could be initialised".into(),
            });
        }
        let mut touches = vec![vec![false; frames.len()]; x.len()];
        for (k, column) in touches.iter_mut().enumerate() {
            for (i, f) in frames.iter().enumerate() {
                column[i] = k < 7
                    || (lenses[f.lens].pp..lenses[f.lens].pp + 2).contains(&k)
                    || (f.block..f.block + 2).contains(&k)
                    || k == f.focal
                    || f.k.is_some_and(|s| (s..s + 2).contains(&k));
                if f.k.is_none() {
                    column[i] |= lenses[f.lens].sweeps.iter().any(|&s| {
                        let sweep = &frames[s];
                        k == sweep.focal || sweep.k.is_some_and(|s| (s..s + 2).contains(&k))
                    });
                }
            }
        }
        let mut joint = Self {
            input,
            frames,
            lenses,
            steps,
            touches,
            observation_rows: 0,
            total_rows: 0,
        };
        joint.rebuild(&x)?;
        Ok((joint, x))
    }

    pub fn mount(&self, x: &[f64]) -> CameraMount {
        CameraMount {
            rotation_centre: FieldPoint::new(x[0], x[1], x[2]),
            attitude: MountAttitude {
                roll_rad: x[3],
                pitch_rad: x[4],
            },
            nodal_offset_m: x[5],
            ..initial_mount(self.input)
        }
    }

    pub fn distortion(&self, x: &[f64], frame: &Frame) -> RadialDistortion {
        if let Some(k) = frame.k {
            return RadialDistortion {
                k1: x[k],
                k2: x[k + 1],
            };
        }
        let mut samples: Vec<_> = self.lenses[frame.lens]
            .sweeps
            .iter()
            .map(|&i| &self.frames[i])
            .collect();
        samples.sort_by(|a, b| x[a.focal].total_cmp(&x[b.focal]));
        let at = |s: &Frame| {
            s.k.map_or(RadialDistortion::NONE, |k| RadialDistortion {
                k1: x[k],
                k2: x[k + 1],
            })
        };
        // The published profile merges returning holds within a bounded
        // focal span from the knot's smallest focal (1% by default).
        // Apply the same knot resolution while evaluating its consumers:
        // otherwise independently fitted k values can form an arbitrarily
        // steep, near-zero-width interval as two holds exchange order. Central
        // differences then cross that interval and LM no longer sees a local
        // linear model. This averages profile samples, NOT observation rows;
        // every sweep still fits its own f/k against all its own observations.
        let mut knots = Vec::new();
        let mut begin = 0;
        while begin < samples.len() {
            let mut end = begin + 1;
            while end < samples.len()
                && (x[samples[end].focal] - x[samples[begin].focal]).exp()
                    < self.input.settings.focal_end_ratio
            {
                end += 1;
            }
            let group = &samples[begin..end];
            let count = group.len() as f64;
            let f = group.iter().map(|s| x[s.focal]).sum::<f64>() / count;
            let k = RadialDistortion {
                k1: group.iter().map(|s| at(s).k1).sum::<f64>() / count,
                k2: group.iter().map(|s| at(s).k2).sum::<f64>() / count,
            };
            knots.push((f, k));
            begin = end;
        }
        let Some(first) = knots.first() else {
            return RadialDistortion::NONE;
        };
        let focal = x[frame.focal];
        if focal <= first.0 {
            return first.1;
        }
        for pair in knots.windows(2) {
            let (a, ka) = pair[0];
            let (b, kb) = pair[1];
            if focal <= b {
                let t = ((focal - a) / (b - a)).clamp(0.0, 1.0);
                return RadialDistortion {
                    k1: (1.0 - t) * ka.k1 + t * kb.k1,
                    k2: (1.0 - t) * ka.k2 + t * kb.k2,
                };
            }
        }
        knots.last().map_or(RadialDistortion::NONE, |s| s.1)
    }

    pub fn ptz(&self, x: &[f64], frame: &Frame) -> Ptz {
        ptz(&[x[frame.block], x[frame.block + 1], x[frame.focal]])
    }

    pub fn camera(&self, x: &[f64], i: usize) -> CameraModel {
        let f = &self.frames[i];
        let pp = self.lenses[f.lens].pp;
        camera(
            self.mount(x),
            self.input.raster,
            ImagePoint::new(x[pp], x[pp + 1]),
            self.ptz(x, f),
            self.distortion(x, f),
        )
    }

    pub fn rebuild(&mut self, x: &[f64]) -> Result<(), CalError> {
        let mut row = 0;
        for i in 0..self.frames.len() {
            let cam = self.camera(x, i);
            let f = &mut self.frames[i];
            f.start = row;
            f.active.clear();
            for (o, obs) in self.input.frames[f.source].obs.iter().enumerate() {
                if f.kept[o] && residual(&cam, obs, x[6], self.input.crown_half_width_m).is_some() {
                    f.active.push((o, row));
                    row += rows(obs);
                }
            }
            f.end = row;
        }
        self.observation_rows = row;
        self.total_rows = row + 2 * self.priors().len();
        let parameters = self.steps.iter().filter(|s| **s > 0.0).count();
        if row < 2 * parameters {
            return Err(CalError::TooFewObservations {
                detail: format!(
                    "{row} scalar residuals for {parameters} parameters (need twice as many)"
                ),
            });
        }
        for lens in &self.lenses {
            if self.input.is_fixed_focal(&lens.name) {
                // D-052: the shot's frames share one block; count all of them.
                let k = lens.sweeps.first().and_then(|&i| self.frames[i].k);
                let n: usize = self
                    .frames
                    .iter()
                    .filter(|f| k.is_some() && f.k == k)
                    .map(|f| f.end - f.start)
                    .sum();
                if n < self.input.settings.min_residuals_per_frame {
                    return Err(CalError::TooFewObservations {
                        detail: format!(
                            "fixed-focal lens {}: {n} scalar residuals after initialisation or rejection",
                            lens.name
                        ),
                    });
                }
                continue;
            }
            let n = lens
                .sweeps
                .iter()
                .filter(|&&i| {
                    self.frames[i].end - self.frames[i].start
                        >= self.input.settings.min_residuals_per_frame
                })
                .count();
            if n < self.input.settings.min_sweep_steps {
                return Err(CalError::NoZoomRange {
                    lens: lens.name.clone(),
                    detail: format!("{n} usable sweep frames after initialisation or rejection"),
                });
            }
        }
        Ok(())
    }

    /// Distinct distortion blocks, each with one k/0.5 prior pair: a sweep
    /// frame's own, or a fixed-focal shot's shared block (D-052).
    pub fn priors(&self) -> Vec<usize> {
        self.frames
            .iter()
            .filter_map(|f| f.k)
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect()
    }
}

impl Problem for Joint<'_> {
    fn parameter_names(&self) -> Option<Vec<String>> {
        std::env::var_os("NOTELE_CAL_TRACE")?;
        let mut names: Vec<String> = ["cx", "cy", "cz", "roll", "pitch", "nodal", "crown"]
            .map(String::from)
            .to_vec();
        names.resize(self.steps.len(), String::new());
        for lens in &self.lenses {
            names[lens.pp] = format!("{}:cu", lens.name);
            names[lens.pp + 1] = format!("{}:cv", lens.name);
        }
        for f in &self.frames {
            let id = &self.input.frames[f.source].id;
            names[f.block] = format!("{id}:pan");
            names[f.block + 1] = format!("{id}:tilt");
            names[f.focal] = format!("{id}:ln_f");
            if let Some(k) = f.k {
                names[k] = format!("{id}:k1");
                names[k + 1] = format!("{id}:k2");
            }
        }
        Some(names)
    }

    fn residuals(&self, x: &[f64], changed: Option<usize>, baseline: &[f64]) -> Vec<f64> {
        let mut r = if changed.is_some() {
            baseline.to_vec()
        } else {
            vec![0.0; self.total_rows]
        };
        for (i, f) in self.frames.iter().enumerate() {
            if changed.is_some_and(|k| !self.touches[k][i]) {
                continue;
            }
            let cam = self.camera(x, i);
            for &(o, row) in &f.active {
                let obs = &self.input.frames[f.source].obs[o];
                let (v, n) = residual(&cam, obs, x[6], self.input.crown_half_width_m)
                    .unwrap_or(([50.0; 2], rows(obs)));
                r[row..row + n].copy_from_slice(&v[..n]);
            }
        }
        let mut row = self.observation_rows;
        for k in self.priors() {
            r[row] = x[k] / 0.5;
            r[row + 1] = x[k + 1] / 0.5;
            row += 2;
        }
        r
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn continuous_zoom_uses_span_bounded_knots_in_fit_report_and_file() {
        let focals = [1000.0_f64, 1006.0, 1012.0, 1018.0];
        let input = CalInput {
            camera: crate::CameraId("bounded".into()),
            raster: crate::geometry::ImageSize::HD_1080,
            approx_centre: FieldPoint::new(0.0, -15.0, 7.0),
            crown_half_width_m: 7.62,
            frames: (0..4)
                .map(|i| CalFrame {
                    id: format!("hold-{i}"),
                    role: FrameRole::Sweep {
                        sweep: "one".into(),
                    },
                    lens: "optic".into(),
                    obs: Vec::new(),
                })
                .collect(),
            settings: CalSettings {
                min_zoom_ratio: 1.001,
                ..CalSettings::DEFAULT
            },
            fixed_focal: Vec::new(),
        };
        let mut x = Vec::new();
        for (i, f) in focals.into_iter().enumerate() {
            x.extend([f.ln(), 0.01 * (i + 1) as f64, 0.0]);
        }
        x.extend([960.0, 540.0, 1000.0_f64.ln()]);
        let frame = |source, focal, k| Frame {
            source,
            lens: 0,
            block: 0,
            focal,
            k,
            kept: Vec::new(),
            active: Vec::new(),
            start: 3 * source,
            end: 3 * source + 3,
        };
        let joint = Joint {
            input: &input,
            frames: (0..4).map(|i| frame(i, 3 * i, Some(3 * i + 1))).collect(),
            lenses: vec![Lens {
                name: "optic".into(),
                pp: 12,
                sweeps: (0..4).collect(),
            }],
            steps: vec![1.0; x.len()],
            observation_rows: 0,
            total_rows: 0,
            touches: Vec::new(),
        };
        let moving = frame(0, 14, None);
        assert!((joint.distortion(&x, &moving).k1 - 0.015).abs() < 1e-12);
        x[14] = 1018.0_f64.ln();
        assert!((joint.distortion(&x, &moving).k1 - 0.035).abs() < 1e-12);
        let fit = super::super::super::lm::Fit {
            x,
            residuals: vec![0.2; 12],
            jacobian: Vec::new(),
            iterations: 0,
        };
        let lenses =
            super::super::report::profiles(&joint, &fit, &vec![0.01; fit.x.len()]).unwrap();
        let lens = &lenses[0];
        let expected = [
            ((1000.0_f64.ln() + 1006.0_f64.ln()) / 2.0).exp(),
            ((1012.0_f64.ln() + 1018.0_f64.ln()) / 2.0).exp(),
        ];
        assert_eq!(
            lens.profile
                .samples
                .iter()
                .map(|s| s.focal_px)
                .collect::<Vec<_>>(),
            expected
        );
        let file = crate::venue::file::LensFile::from_fit(lens, 1.0);
        assert_eq!(
            file.samples.iter().map(|s| s.k1).collect::<Vec<_>>(),
            vec![0.015, 0.035]
        );
        assert_eq!(
            file.samples.iter().map(|s| s.residuals).collect::<Vec<_>>(),
            vec![6, 6]
        );
        file.to_toml().unwrap();
    }

    #[test]
    fn returning_sweep_holds_use_one_continuous_profile_knot() {
        let input = CalInput {
            camera: crate::CameraId("sweep".into()),
            raster: crate::geometry::ImageSize::HD_1080,
            approx_centre: FieldPoint::new(0.0, -15.0, 7.0),
            crown_half_width_m: 7.62,
            frames: Vec::new(),
            settings: CalSettings::DEFAULT,
            fixed_focal: Vec::new(),
        };
        let frame = |focal, k| Frame {
            source: 0,
            lens: 0,
            block: 0,
            focal,
            k,
            kept: Vec::new(),
            active: Vec::new(),
            start: 0,
            end: 0,
        };
        let joint = Joint {
            input: &input,
            frames: vec![frame(0, Some(1)), frame(3, Some(4)), frame(6, None)],
            lenses: vec![Lens {
                name: "optic".into(),
                pp: 0,
                sweeps: vec![0, 1],
            }],
            steps: Vec::new(),
            observation_rows: 0,
            total_rows: 0,
            touches: Vec::new(),
        };
        // Two returning holds have almost identical fitted focal lengths,
        // but independent radial estimates. They are one report-profile knot
        // (the existing 1% merge rule), not a near-zero-width interpolation.
        let mut x = vec![
            3000.0_f64.ln(),
            -0.03,
            0.002,
            3000.0_f64.ln() + 5e-8,
            -0.04,
            0.004,
            3000.0_f64.ln(),
        ];
        for offset in [-1e-7, 0.0, 1e-7] {
            x[0] = 3000.0_f64.ln() + offset;
            let k = joint.distortion(&x, &joint.frames[2]);
            assert!((k.k1 + 0.035).abs() < 1e-12);
            assert!((k.k2 - 0.003).abs() < 1e-12);
        }
    }
}
