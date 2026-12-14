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
    pub block: usize,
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
    ) -> Result<(Self, Vec<f64>), CalError> {
        let mut usable = Vec::new();
        for (i, f) in input.frames.iter().enumerate() {
            let count: usize = f.obs.iter().map(rows).sum();
            let labels: BTreeSet<_> = f.obs.iter().map(|o| &o.label).collect();
            if count < input.settings.min_residuals_per_frame || labels.len() < 3 {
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
            let n = usable
                .iter()
                .filter(|&&i| {
                    input.frames[i].lens == *name && input.frames[i].role == FrameRole::Sweep
                })
                .count();
            if n < input.settings.min_sweep_steps {
                return Err(CalError::NoZoomRange {
                    lens: name.clone(),
                    detail: format!("{n} usable sweep frames"),
                });
            }
        }
        let c = input.approx_centre;
        let mut x = vec![c.x, c.y, c.z, 0.0, 0.0, 0.0, 0.0];
        let mut steps = vec![1e-6, 1e-6, 1e-6, 1e-7, 1e-7, 1e-6, 1e-6];
        let mut lenses = Vec::new();
        for name in names {
            lenses.push(Lens {
                name,
                pp: x.len(),
                sweeps: Vec::new(),
            });
            x.extend([
                f64::from(input.raster.width) / 2.0,
                f64::from(input.raster.height) / 2.0,
            ]);
            steps.extend([1e-4; 2]);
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
        let mut frames = Vec::new();
        for sources in groups.values() {
            let observations = sources.iter().flat_map(|&i| &input.frames[i].obs).collect();
            let seed = initialise(input, observations).filter(|(_, rms)| *rms <= 20.0);
            let Some((seed, _)) = seed else {
                for &i in sources {
                    skipped.push(SkippedFrame {
                        frame: input.frames[i].id.clone(),
                        reason: "no pose found (best RMS exceeds 20 px)".into(),
                    });
                }
                continue;
            };
            let block = x.len();
            x.extend(seed);
            steps.extend([1e-7; 3]);
            for &source in sources {
                let f = &input.frames[source];
                let lens = lenses
                    .iter()
                    .position(|l| l.name == f.lens)
                    .ok_or_else(|| CalError::BadInput {
                        detail: "missing lens layout".into(),
                    })?;
                let k = if f.role == FrameRole::Sweep {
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
                    || (f.block..f.block + 3).contains(&k)
                    || f.k.is_some_and(|s| (s..s + 2).contains(&k));
                if f.k.is_none() {
                    column[i] |= lenses[f.lens].sweeps.iter().any(|&s| {
                        let sweep = &frames[s];
                        k == sweep.block + 2 || sweep.k.is_some_and(|s| (s..s + 2).contains(&k))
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
        samples.sort_by(|a, b| x[a.block + 2].total_cmp(&x[b.block + 2]));
        let at = |s: &Frame| {
            s.k.map_or(RadialDistortion::NONE, |k| RadialDistortion {
                k1: x[k],
                k2: x[k + 1],
            })
        };
        let Some(first) = samples.first() else {
            return RadialDistortion::NONE;
        };
        let focal = x[frame.block + 2];
        if focal <= x[first.block + 2] {
            return at(first);
        }
        for pair in samples.windows(2) {
            let a = pair[0];
            let b = pair[1];
            if focal <= x[b.block + 2] {
                let t =
                    ((focal - x[a.block + 2]) / (x[b.block + 2] - x[a.block + 2])).clamp(0.0, 1.0);
                let ka = at(a);
                let kb = at(b);
                return RadialDistortion {
                    k1: (1.0 - t) * ka.k1 + t * kb.k1,
                    k2: (1.0 - t) * ka.k2 + t * kb.k2,
                };
            }
        }
        samples.last().map_or(RadialDistortion::NONE, |s| at(s))
    }

    pub fn camera(&self, x: &[f64], i: usize) -> CameraModel {
        let f = &self.frames[i];
        let pp = self.lenses[f.lens].pp;
        camera(
            self.mount(x),
            self.input.raster,
            ImagePoint::new(x[pp], x[pp + 1]),
            ptz(&x[f.block..]),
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
        self.total_rows = row + 2 * self.frames.iter().filter(|f| f.k.is_some()).count();
        let parameters = self.steps.iter().filter(|s| **s > 0.0).count();
        if row < 2 * parameters {
            return Err(CalError::TooFewObservations {
                detail: format!(
                    "{row} scalar residuals for {parameters} parameters (need twice as many)"
                ),
            });
        }
        for lens in &self.lenses {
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
}

impl Problem for Joint<'_> {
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
        for f in &self.frames {
            if let Some(k) = f.k {
                r[row] = x[k] / 0.5;
                r[row + 1] = x[k + 1] / 0.5;
                row += 2;
            }
        }
        r
    }
}
