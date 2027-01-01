//! The measurement passes of `eval camera-motion` (card MB-06a; SPEC
//! §21.4's rule: every frame against fixed references, never chained).
//!
//! 1. **Coarse pass.** Every frame at about 240 px wide is registered to
//!    the frame before it (after a failure, to the last frame of each
//!    earlier run, so a cut or a whip that comes back rejoins its run). This
//!    chained trajectory is only used to find holds and to seed searches.
//! 2. **References.** The coarse trajectory is labelled ([`segment::label`]);
//!    each hold's candidate reference is its first stable frame (two frames
//!    in). Candidates are taken in time order and registered at full
//!    resolution to every earlier framing's reference (seeded by the coarse
//!    chain); a candidate joins the framing whose earlier holds' poses it
//!    matches within the framing tolerance, else it is a new framing and
//!    its reference. References are related to each other by registering
//!    them to one another (any earlier reference they overlap, partial
//!    overlap allowed; from the coarse chain's seed and from starts about it,
//!    the most inliers winning: [`link`]), so every frame of a connected run
//!    has one pose in reference 0's pixels.
//! 3. **Fine pass.** Every frame is registered at full resolution to its
//!    hold's reference, or in a transition to the previous and the next
//!    hold's references (the one with more inliers wins), seeded by the
//!    previous frame's result moved by the coarse step, else by the coarse
//!    chain: the seed is where to search, never a reference.

use super::decode::{self, VideoInfo};
use super::register::{Img, Pyramid, Reference, Registration, SearchPlan, register, register_with};
use super::segment::{self, Segmentation};
use crate::synth::motion::similarity::Similarity;
use std::collections::BTreeMap;
use std::io::Write;
use std::path::Path;

/// Pyramid levels of a full-resolution frame.
pub const LEVELS: usize = 6;
/// The coarse pass works at a width of at most this.
pub const COARSE_MAX_WIDTH: usize = 480;

/// One frame's fine registration.
#[derive(Clone, Debug, PartialEq)]
pub struct FrameResult {
    /// The framing (reference) it registered to.
    pub group: Option<usize>,
    /// Frame against its reference.
    pub sim: Option<Similarity>,
    pub reason: Option<String>,
    pub inliers: usize,
    pub quadrants: usize,
    pub residual_px: f64,
    pub rms4_px: f64,
    pub rms8_px: Option<f64>,
    pub median_ncc: f64,
    pub attempted: usize,
    pub good_ncc: usize,
    /// Every matched patch, against the 4-parameter fit.
    pub patches: Vec<PatchObs>,
}

/// One matched patch of a frame: residual against the fit and the fit's
/// weight, 1080p px.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PatchObs {
    pub patch: u32,
    pub ex: f32,
    pub ey: f32,
    pub w: [f32; 3],
    pub inlier: bool,
}

impl FrameResult {
    fn refused(reason: String) -> FrameResult {
        FrameResult {
            group: None,
            sim: None,
            reason: Some(reason),
            inliers: 0,
            quadrants: 0,
            residual_px: f64::NAN,
            rms4_px: f64::NAN,
            rms8_px: None,
            median_ncc: 0.0,
            attempted: 0,
            good_ncc: 0,
            patches: Vec::new(),
        }
    }

    fn from_registration(group: usize, r: &Registration) -> FrameResult {
        FrameResult {
            group: Some(group),
            sim: Some(r.sim),
            reason: None,
            inliers: r.inliers,
            quadrants: r.quadrants,
            residual_px: r.residual_px,
            rms4_px: r.rms4_px,
            rms8_px: r.rms8_px,
            median_ncc: r.median_ncc,
            attempted: r.attempted,
            good_ncc: r.matches.iter().filter(|m| m.ncc >= 0.5).count(),
            patches: Vec::new(),
        }
    }
}

/// A framing's reference.
#[derive(Clone, Debug)]
pub struct Framing {
    pub frame: u32,
    pub reference: Reference,
    /// Reference 0's pixels -> this reference's pixels, when connected.
    pub pose: Similarity,
    /// The connected run (component) it belongs to.
    pub component: usize,
}

/// Everything the passes measured.
pub struct Measured {
    pub info: VideoInfo,
    pub dt: f64,
    pub frames: Vec<FrameResult>,
    pub framings: Vec<Framing>,
    /// Per frame: component and pose in reference 0's (or its component's
    /// first reference's) pixels.
    pub track: segment::Track,
    pub seg: Segmentation,
    /// The coarse pass's frames that registered, of all.
    pub coarse_registered: usize,
    pub timing_s: BTreeMap<&'static str, f64>,
}

pub fn downsample(mut img: Img, max_w: usize) -> Img {
    while img.w > max_w {
        img = img.half();
    }
    img
}

/// The coarse chained pass: per frame `(component, pose)` (pose against
/// the component's first frame).
pub fn coarse_pass(coarse: &[Img], threads: usize) -> Vec<(usize, Similarity, bool)> {
    let n = coarse.len();
    let mut out: Vec<(usize, Similarity, bool)> = Vec::with_capacity(n);
    let mut last_of: Vec<usize> = Vec::new();
    let mut prev_ref: Option<(usize, Reference)> = None;
    for i in 0..n {
        let pyr = Pyramid::new(coarse[i].clone(), 3);
        if i == 0 {
            out.push((0, Similarity::IDENTITY, true));
            last_of.push(0);
            prev_ref = Some((0, Reference::new(0, pyr)));
            continue;
        }
        let (pc, pp, _) = out[i - 1];
        let velocity = if i >= 2 && out[i - 2].0 == pc {
            out[i - 2]
                .1
                .inverse()
                .map_or(Similarity::IDENTITY, |inv| pp.after(&inv))
        } else {
            Similarity::IDENTITY
        };
        let mut placed = None;
        if let Some((_, r)) = &prev_ref
            && let Ok(reg) = register(
                r,
                &pyr,
                &velocity,
                SearchPlan::for_uncertainty(8.0, pyr.levels.len()),
                threads,
            )
        {
            placed = Some((pc, reg.sim.after(&pp), true));
        }
        if placed.is_none() {
            // Rejoin an earlier run: the last frame of each, newest first.
            let mut runs: Vec<(usize, usize)> = last_of
                .iter()
                .enumerate()
                .map(|(c, f)| (c, *f))
                .filter(|(_, f)| *f + 1 < i)
                .collect();
            runs.sort_by_key(|r| std::cmp::Reverse(r.1));
            for (c, f) in runs.into_iter().take(4) {
                let r = Reference::new(f as u32, Pyramid::new(coarse[f].clone(), 3));
                if let Ok(reg) = register(
                    &r,
                    &pyr,
                    &Similarity::IDENTITY,
                    SearchPlan::for_uncertainty(16.0, pyr.levels.len()),
                    threads,
                ) {
                    placed = Some((c, reg.sim.after(&out[f].1), true));
                    break;
                }
            }
        }
        let entry = placed.unwrap_or_else(|| {
            last_of.push(i);
            (last_of.len() - 1, Similarity::IDENTITY, false)
        });
        last_of[entry.0] = i;
        out.push(entry);
        prev_ref = Some((i, Reference::new(i as u32, pyr)));
    }
    out
}

/// Offsets of the link's starts about its seed, 1080p px (D-076 p).
pub const LINK_STARTS_PX: [f64; 5] = [0.0, -8.0, 8.0, -16.0, 16.0];

/// Relates reference `frame` to `reference` (partial overlap allowed): the
/// registration from the seed and from starts offset from it by
/// [`LINK_STARTS_PX`] in x and y, the one with the most inliers (then the
/// least residual). A turf texture regular across the image can hold a
/// registration in a basin a period away from the truth when its seed is
/// off by more than half a period (on joint-worst a link from the coarse
/// chain's seed locked 11 px off, with a fifth fewer inliers than the true
/// basin); the coarse chain's seed is a guide, so the link searches its
/// neighbourhood.
pub fn link(
    reference: &Reference,
    frame: &Pyramid,
    seed: &Similarity,
    unc: f64,
    threads: usize,
) -> Option<Registration> {
    let mut best: Option<Registration> = None;
    for dx in LINK_STARTS_PX {
        for dy in LINK_STARTS_PX {
            let start =
                Similarity::from_parts(seed.scale(), seed.roll(), seed.tx + dx, seed.ty + dy);
            let plan = SearchPlan::for_uncertainty(unc, LEVELS);
            if let Ok(r) = register_with(reference, frame, &start, plan, threads, 1)
                && best
                    .as_ref()
                    .is_none_or(|b| (r.inliers, -r.residual_px) > (b.inliers, -b.residual_px))
            {
                best = Some(r);
            }
        }
    }
    best
}

/// Runs every pass on one video.
pub fn analyse(path: &Path, threads: usize, log: &mut dyn Write) -> Result<Measured, String> {
    let info = decode::probe(path)?;
    let dt = 1.0 / info.fps;
    let mut timing = BTreeMap::new();
    let t0 = std::time::Instant::now();
    let mut coarse = Vec::new();
    decode::decode(path, &info, None, |_, img| {
        coarse.push(downsample(img, COARSE_MAX_WIDTH));
        Ok(())
    })?;
    let n = coarse.len();
    if n < 2 {
        return Err(format!(
            "{}: {n} frames decoded; need 2 or more",
            path.display()
        ));
    }
    let cs = info.width as f64 / coarse[0].w as f64;
    let chain = coarse_pass(&coarse, threads);
    drop(coarse);
    timing.insert("coarse_s", t0.elapsed().as_secs_f64());
    let coarse_track: segment::Track = chain
        .iter()
        .map(|(c, s, ok)| ok.then_some((*c, *s)))
        .collect();
    let coarse_registered = coarse_track.iter().filter(|t| t.is_some()).count();
    let cseg = segment::label(&chain.iter().map(|(c, s, _)| Some((*c, *s))).collect(), dt);
    let _ = writeln!(
        log,
        "eval camera-motion: {}: {n} frames {}x{} at {}, coarse holds {}",
        path.display(),
        info.width,
        info.height,
        info.rate,
        cseg.holds.len()
    );
    // Candidate references: two frames into each coarse hold.
    let cands: Vec<u32> = cseg
        .holds
        .iter()
        .map(|h| (h.start + 2).min(h.end) as u32)
        .collect();
    let mut pyrs: BTreeMap<u32, Pyramid> = BTreeMap::new();
    decode::decode(path, &info, Some(&cands), |i, img| {
        pyrs.insert(i, Pyramid::new(img, LEVELS));
        Ok(())
    })?;
    let coarse_rel = |a: usize, b: usize| -> Option<Similarity> {
        // b against a, when both are in one coarse run.
        let (ca, sa, _) = chain[a];
        let (cb, sb, _) = chain[b];
        (ca == cb)
            .then(|| sa.inverse().map(|inv| sb.after(&inv)))
            .flatten()
    };
    // Group the candidates into framings.
    let mut framings: Vec<Framing> = Vec::new();
    // Per framing: member holds' (start, end) poses in its reference's px.
    let mut members: Vec<Vec<(Similarity, Similarity)>> = Vec::new();
    let mut hold_framing: Vec<Option<usize>> = vec![None; cseg.holds.len()];
    for (hi, &cf) in cands.iter().enumerate() {
        let Some(pyr) = pyrs.get(&cf) else { continue };
        let hold = &cseg.holds[hi];
        let mut best: Option<(f64, usize, Similarity)> = None;
        for (g, f) in framings.iter().enumerate() {
            let Some(seed) = coarse_rel(f.frame as usize, cf as usize) else {
                continue;
            };
            let plan = SearchPlan::for_uncertainty(3.0 * cs, LEVELS);
            let Ok(reg) = register(&f.reference, pyr, &seed, plan, threads) else {
                continue;
            };
            for (s, e) in &members[g] {
                for m in [s, e] {
                    if let Some(d) = segment::same_framing(m, &reg.sim)
                        && best.as_ref().is_none_or(|b| d < b.0)
                    {
                        best = Some((d, g, reg.sim));
                    }
                }
            }
        }
        let end_rel = coarse_rel(cf as usize, hold.end).unwrap_or(Similarity::IDENTITY);
        match best {
            Some((_, g, p)) => {
                members[g].push((p, end_rel.after(&p)));
                hold_framing[hi] = Some(g);
            }
            None => {
                let reference = Reference::new(cf, pyr.clone());
                framings.push(Framing {
                    frame: cf,
                    reference,
                    pose: Similarity::IDENTITY,
                    component: framings.len(),
                });
                members.push(vec![(Similarity::IDENTITY, end_rel)]);
                hold_framing[hi] = Some(framings.len() - 1);
            }
        }
    }
    drop(pyrs);
    // Relate the references: each to an earlier one it overlaps.
    for g in 1..framings.len() {
        let mut linked = None;
        for h in (0..g).rev() {
            let seed = coarse_rel(framings[h].frame as usize, framings[g].frame as usize);
            let (seed, unc) = match seed {
                Some(s) => (s, 3.0 * cs),
                None => (Similarity::IDENTITY, info.width as f64 / 8.0),
            };
            if let Some(reg) = link(
                &framings[h].reference,
                &framings[g].reference.pyr,
                &seed,
                unc,
                threads,
            ) {
                linked = Some((reg.sim.after(&framings[h].pose), framings[h].component));
                break;
            }
        }
        if let Some((pose, comp)) = linked {
            framings[g].pose = pose;
            framings[g].component = comp;
        }
    }
    timing.insert("references_s", t0.elapsed().as_secs_f64());
    // Fine pass.
    let mut frames: Vec<FrameResult> = Vec::with_capacity(n);
    let hold_of: Vec<Option<usize>> = {
        let mut v = vec![None; n];
        for (hi, h) in cseg.holds.iter().enumerate() {
            for f in v.iter_mut().take(h.end + 1).skip(h.start) {
                *f = Some(hi);
            }
        }
        v
    };
    let prev_hold: Vec<Option<usize>> = (0..n)
        .map(|i| cseg.holds.iter().rposition(|h| h.start <= i))
        .collect();
    let next_hold: Vec<Option<usize>> = (0..n)
        .map(|i| cseg.holds.iter().position(|h| h.start > i))
        .collect();
    decode::decode(path, &info, None, |i, img| {
        let i = i as usize;
        let pyr = Pyramid::new(img, LEVELS);
        let mut cand_groups: Vec<usize> = Vec::new();
        let push = |v: &mut Vec<usize>, h: Option<usize>| {
            if let Some(g) = h.and_then(|h| hold_framing[h])
                && !v.contains(&g)
            {
                v.push(g);
            }
        };
        match hold_of[i] {
            Some(h) => push(&mut cand_groups, Some(h)),
            None => {
                push(&mut cand_groups, prev_hold[i]);
                push(&mut cand_groups, next_hold[i]);
            }
        }
        let mut best: Option<(usize, Registration)> = None;
        let mut why = String::from("no reference near this frame");
        for g in cand_groups {
            let f = &framings[g];
            let prev = frames
                .last()
                .filter(|p: &&FrameResult| p.group == Some(g))
                .and_then(|p| p.sim);
            let (seed, unc) = match (prev, i.checked_sub(1).and_then(|p| coarse_rel(p, i))) {
                (Some(p), Some(step)) => (step.after(&p), 2.0 * cs + 3.0),
                (Some(p), None) => (p, 4.0 * cs + 3.0),
                (None, _) => match coarse_rel(f.frame as usize, i) {
                    Some(s) => (s, 4.0 * cs),
                    None => continue,
                },
            };
            match register(
                &f.reference,
                &pyr,
                &seed,
                SearchPlan::for_uncertainty(unc, LEVELS),
                threads,
            ) {
                Ok(r) => {
                    if best.as_ref().is_none_or(|(_, b)| {
                        (r.inliers, -r.residual_px) > (b.inliers, -b.residual_px)
                    }) {
                        best = Some((g, r));
                    }
                }
                Err(e) => why = e.reason(),
            }
        }
        frames.push(match best {
            Some((g, r)) => {
                let k = 1920.0 / info.width as f64;
                let mut fr = FrameResult::from_registration(g, &r);
                fr.patches = r
                    .matches
                    .iter()
                    .zip(&r.inlier)
                    .zip(&r.weights)
                    .map(|((m, ok), w)| {
                        let (x, y) = r.sim.apply(m.x0.0 * k, m.x0.1 * k);
                        PatchObs {
                            patch: m.patch as u32,
                            ex: (m.m.0 * k - x) as f32,
                            ey: (m.m.1 * k - y) as f32,
                            w: [w[0] as f32, w[1] as f32, w[2] as f32],
                            inlier: *ok,
                        }
                    })
                    .collect();
                fr
            }
            None => FrameResult::refused(why),
        });
        Ok(())
    })?;
    timing.insert("fine_s", t0.elapsed().as_secs_f64());
    if frames.len() != n {
        return Err(format!(
            "{}: the fine pass decoded {} frames, the coarse pass {n}",
            path.display(),
            frames.len()
        ));
    }
    let track: segment::Track = frames
        .iter()
        .map(|f| {
            let g = f.group?;
            let fr = &framings[g];
            Some((fr.component, f.sim?.after(&fr.pose)))
        })
        .collect();
    let seg = segment::label(&track, dt);
    Ok(Measured {
        info,
        dt,
        frames,
        framings,
        track,
        seg,
        coarse_registered,
        timing_s: timing,
    })
}
