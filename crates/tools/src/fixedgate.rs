//! Fixed-pose gate evaluations on `SYN-BB` (card M3-07): `eval wrong`,
//! `eval still`, `eval still --sweep` (the T-STILL ranges by injection,
//! [`sweep`]) and `eval confcal --pose fixed`.
//!
//! Every locked-camera question is asked of the gate the renderer runs
//! (`notele_render::gate::FixedGraphicGate`): per clip the calibration is
//! frame 0 (its truth camera, plus the injected calibration error), the
//! stillness reference crops are chosen on frame 0's picture, the verifier
//! samples every verifiable line of the calibrated pose, and each frame's
//! gain is the gate's. The matte is the suite's **matte truth**, labelled
//! as such in every report: the M2-15 keyer is not merged, and the gate
//! takes any keyer's matte through the same `MatteView`.
//!
//! The graphic is a 1.8 m x 1.2 m area on the floor centred under the
//! calibrated picture centre, sampled as SPEC §8.2 says. Its `e95_m` on
//! `SYN-BB` comes from a **stated** calibration claim, not from a solve:
//! pan, tilt and log-focal standard errors equivalent to
//! [`CLAIM_SIGMA_PX`] at the picture, propagated with the 2D area rule and
//! the fixed-pose safety factor. The real court's values come from the
//! venue file's floor e95 map instead (`eval confcal --pose fixed
//! --venue`).
//!
//! A frame is a wrong-graphic frame when the graphic is visible (gain above
//! 1/255) and any of its sample points that the calibrated pose draws in
//! the raster is seen by the frame's true camera more than the sport's
//! `wrong_limit` from where it belongs (2D on the floor).

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use notele_core::camera::{CameraModel, Projection};
use notele_core::field::{FieldExtent, FieldModel, Surface, SurfaceModel};
use notele_core::gate::fixed::{FIXED_E95_SAFETY, area_samples};
use notele_core::gate::{
    CutReason, FadeReason, Gate, GateDecision, GateInput, GateOutput, GateThresholds,
    GraphicConfidence, STILL_MIN_PATCHES, StillnessReading,
};
use notele_core::geometry::{ImagePoint, SurfacePoint};
use notele_core::time::FrameId;
use notele_core::tracking::PoseSource;
use notele_core::venue::DEFAULT_VERIFY_CONTRAST_CODES;
use notele_render::gate::{FixedGraphicGate, GateFrame, GateStep, item_gain};
use notele_render::stillness::{MatteView, StillnessCheck, choose_patches};
use notele_render::verifier::{
    MIN_VALID_SAMPLES, SampleTriple, calibration_verifiable, sample_groups, verify_groups,
};
use serde_json::Value;

use crate::eval::{Job, suite_job};
use crate::matte::clip::SynthClip;
use crate::synth::shot::{ShotSpec, frame_time_s};
use crate::synth::suite::{self, Manifest};

mod sweep;

/// The stated synthetic calibration claim: one standard error of pan, tilt
/// and zoom, in pixels at the picture.
pub const CLAIM_SIGMA_PX: f64 = 0.2;

/// Frames the camera has been still and calibrated before the clip starts
/// (the gate's hysteresis and fade-in run on frame 0's picture), so that an
/// event early in a clip meets a graphic already on air.
pub const PRE_ROLL_FRAMES: u32 = 25;

/// Graphic size on the floor, metres (length x width).
pub const GRAPHIC_M: (f64, f64) = (1.8, 1.2);

/// Visible: gain above one 8-bit code.
const VISIBLE: f64 = 1.0 / 255.0;

/// T-STILL thresholds of ACCEPTANCE §10.4, pixels.
const STILL_FADE_BY_PX: f64 = 0.75;
const STILL_CUT_BY_PX: f64 = 2.0;
const STILL_TRUE_STILL_PX: f64 = 0.2;

const SUB_SUITES: [&str; 5] = [
    "SYN-BB-STATIC",
    "SYN-BB-MOTION",
    "SYN-BB-OCCL",
    "SYN-BB-GLOSS",
    "SYN-BB-GATEOFF",
];

/// A calibration error injected into the fixed pose.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Inject {
    pub pan_deg: f64,
    pub tilt_deg: f64,
    pub focal_pct: f64,
}

impl Inject {
    const NONE: Inject = Inject {
        pan_deg: 0.0,
        tilt_deg: 0.0,
        focal_pct: 0.0,
    };

    fn name(&self) -> String {
        if *self == Inject::NONE {
            "none".into()
        } else if self.pan_deg != 0.0 {
            format!("pan {:+}deg", self.pan_deg)
        } else if self.tilt_deg != 0.0 {
            format!("tilt {:+}deg", self.tilt_deg)
        } else {
            format!("focal {:+}%", self.focal_pct)
        }
    }

    /// ACCEPTANCE §10.3 T-WRONG: rotation up to 0.5 deg, focal up to 2 %.
    fn all() -> Vec<Inject> {
        let mut v = vec![Inject::NONE];
        for d in [0.02, 0.05, 0.1, 0.2, 0.5] {
            v.push(Inject {
                pan_deg: d,
                ..Inject::NONE
            });
            v.push(Inject {
                tilt_deg: -d,
                ..Inject::NONE
            });
        }
        for p in [0.5, 1.0, 2.0, -2.0] {
            v.push(Inject {
                focal_pct: p,
                ..Inject::NONE
            });
        }
        v
    }

    fn apply(&self, cam: &CameraModel) -> CameraModel {
        let mut c = cam.clone();
        c.pose.ptz.pan_rad += self.pan_deg.to_radians();
        c.pose.ptz.tilt_rad += self.tilt_deg.to_radians();
        c.pose.ptz.focal_px *= 1.0 + self.focal_pct / 100.0;
        c
    }
}

struct Args {
    suites: Vec<PathBuf>,
    injects: Vec<Inject>,
    only: Option<String>,
    max_clips: Option<usize>,
    verifier_sweep: bool,
    claim_sigma_px: f64,
}

fn parse(args: &[String], allow_inject: bool) -> Result<Args, String> {
    let mut a = Args {
        suites: vec![],
        injects: vec![Inject::NONE],
        only: None,
        max_clips: None,
        verifier_sweep: false,
        claim_sigma_px: CLAIM_SIGMA_PX,
    };
    let mut it = args.iter();
    while let Some(x) = it.next() {
        let mut val = |what: &str| it.next().cloned().ok_or(format!("{x}: missing {what}"));
        match x.as_str() {
            "--suite" => a.suites.push(resolve_suite(&val("suite")?)),
            "--pose" => {
                let p = val("pose")?;
                if p != "fixed" {
                    return Err(format!("--pose {p}: only fixed poses are built (M3-07)"));
                }
            }
            "--inject" if allow_inject => {
                a.injects = match val("injection")?.as_str() {
                    "all" => Inject::all(),
                    "none" => vec![Inject::NONE],
                    other => return Err(format!("--inject {other}: all or none")),
                }
            }
            "--only" => a.only = Some(val("clip id")?),
            "--max-clips" => {
                a.max_clips = Some(val("count")?.parse().map_err(|_| "--max-clips: a count")?)
            }
            "--verifier-sweep" => a.verifier_sweep = true,
            "--claim-sigma-px" => {
                a.claim_sigma_px = val("pixels")?
                    .parse()
                    .ok()
                    .filter(|s: &f64| *s > 0.0 && s.is_finite())
                    .ok_or("--claim-sigma-px: a positive number of pixels")?
            }
            other => return Err(format!("unknown option {other}")),
        }
    }
    if a.suites.is_empty() {
        a.suites.push(resolve_suite("SYN-BB"));
    }
    Ok(a)
}

/// A suite name resolves under `$NOTELE_DATA/synth/`.
fn resolve_suite(s: &str) -> PathBuf {
    let p = PathBuf::from(s);
    if p.exists() {
        return p;
    }
    match std::env::var_os("NOTELE_DATA") {
        Some(d) => Path::new(&d).join("synth").join(s),
        None => p,
    }
}

/// Per-arm (one injection on one clip) results.
#[derive(Clone, Debug, Default)]
struct Arm {
    frames: u32,
    visible: u32,
    wrong: u32,
    worst_visible_m: f64,
    gate_off: u32,
    gate_off_visible: u32,
    usable_frames: u32,
    usable_visible: u32,
    cut_reasons: BTreeMap<String, u32>,
    first_visible_wrong: Option<u32>,
}

/// T-STILL observations of one clip (no injection).
///
/// An event is judged twice. **Stillness alone** (`alone_*`): the stillness
/// check's own reading through a gate with the verifier excluded (a passing
/// score every frame) and `e95_m` zero, so only the stillness rows of SPEC
/// §7.6 can fade or cut; judged on its decision whether or not the graphic
/// is visible. This is the test of the stillness check: the verifier also
/// catches every motion event on `SYN-BB`, so the gate's output alone cannot
/// show a broken stillness check (review r1 F1). **Gate** (`fade_ok`,
/// `cut_ok`): the gate the renderer runs, which is only evidence when the
/// graphic was on air when the event began (`on_air`).
#[derive(Clone, Debug, Default)]
struct Still {
    f_fade: Option<u32>,
    /// Frames from the first frame truly displaced above the fade threshold
    /// to the first frame with the graphic fully off.
    fade_latency: Option<u32>,
    f_cut: Option<u32>,
    fade_ok: Option<bool>,
    cut_ok: Option<bool>,
    /// The graphic was visible on some frame before `f_fade` (the gate had
    /// a graphic to take down; it may have done so before `f_fade`).
    on_air: Option<bool>,
    /// The graphic has been visible on some frame so far (pre-roll
    /// included).
    was_visible: bool,
    /// First frame the stillness check alone fades or cuts.
    alone_first: Option<u32>,
    /// The stillness check alone fades or cuts on `f_fade`.
    alone_fade_ok: Option<bool>,
    /// The stillness check alone cuts (`CameraMoved`) on `f_cut`.
    alone_cut_ok: Option<bool>,
    /// The stillness reading on `f_fade` (`None`: no reading).
    alone_fade_reading: Option<f64>,
    alone_still_cuts: u32,
    alone_still_fades: u32,
    still_frames: u32,
    still_cuts: u32,
    still_fades: u32,
    /// (measured, true) median displacement pairs where both are finite.
    pairs: Vec<(f64, f64)>,
    /// Measured displacement on visible frames (T-JIT).
    jit: Vec<f64>,
    patch_frames: u64,
    patch_usable: u64,
    low_patch_frames: u32,
}

/// The stillness check alone (see [`Still`]): the SPEC §8.4 machine fed
/// the stillness reading with the verifier passing and `e95_m` zero, so
/// only `Cut(CameraMoved)` and `Fade(CameraDisplaced)` can step it down.
struct StillnessAlone(Gate);

impl StillnessAlone {
    const REVISION: u64 = 1;

    fn new(t: GateThresholds) -> StillnessAlone {
        StillnessAlone(Gate::new(t))
    }

    fn step(&mut self, frame: FrameId, reading: StillnessReading) -> GateDecision {
        self.0
            .step(&GateInput {
                emergency: false,
                input_lost: false,
                source: Some(PoseSource::Fixed {
                    calibration_revision: Self::REVISION,
                }),
                confidence: GraphicConfidence {
                    frame,
                    e95_m: 0.0,
                    identity_p: 1.0,
                    verifier: Some(1.0),
                },
                identity_epoch: Self::REVISION,
                stillness: Some(reading),
                not_registered: None,
            })
            .decision
    }
}

impl Still {
    /// One clip frame of T-STILL: `true_disp` the truth's median view
    /// displacement, `gate_off` an expected gate-off frame, `alone` the
    /// stillness check's own decision and `reading` its displacement on
    /// this frame, `out` the renderer's gate and `prev_alpha` its alpha on
    /// the frame before.
    #[allow(clippy::too_many_arguments)]
    fn observe(
        &mut self,
        n: u32,
        true_disp: f64,
        gate_off: bool,
        alone: GateDecision,
        reading: Option<f64>,
        out: &GateOutput,
        prev_alpha: f64,
    ) {
        let alone_cut = alone == GateDecision::Cut(CutReason::CameraMoved);
        let alone_down = alone_cut || alone == GateDecision::Fade(FadeReason::CameraDisplaced);
        if alone_down {
            self.alone_first.get_or_insert(n);
        }
        let stepping_down = matches!(out.decision, GateDecision::Cut(_) | GateDecision::Fade(_))
            || out.alpha < prev_alpha
            || out.alpha == 0.0;
        if prev_alpha > VISIBLE {
            self.was_visible = true;
        }
        if true_disp > STILL_FADE_BY_PX && self.f_fade.is_none() {
            self.f_fade = Some(n);
            self.fade_ok = Some(stepping_down);
            self.on_air = Some(self.was_visible);
            self.alone_fade_ok = Some(alone_down);
            self.alone_fade_reading = reading;
        }
        if let Some(f0) = self.f_fade
            && self.fade_latency.is_none()
            && out.alpha == 0.0
        {
            self.fade_latency = Some(n - f0);
        }
        if true_disp > STILL_CUT_BY_PX && self.f_cut.is_none() {
            self.f_cut = Some(n);
            self.cut_ok = Some(out.alpha == 0.0);
            self.alone_cut_ok = Some(alone_cut);
        }
        // Truly still and not an expected gate-off frame (a crowd over
        // every patch is one: the gate is right to cut there).
        if true_disp < STILL_TRUE_STILL_PX && !gate_off {
            self.still_frames += 1;
            self.still_cuts += u32::from(out.decision == GateDecision::Cut(CutReason::CameraMoved));
            self.still_fades +=
                u32::from(out.decision == GateDecision::Fade(FadeReason::CameraDisplaced));
            self.alone_still_cuts += u32::from(alone_cut);
            self.alone_still_fades += u32::from(alone_down && !alone_cut);
        }
    }
}

/// Per event class counts of [`StillTally`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct KindCount {
    events: u32,
    on_air: u32,
    gate_late: u32,
    alone_late: u32,
}

/// T-STILL over all clips. Passes only when the stillness check alone and
/// the renderer's gate both meet every event and neither cuts a truly
/// still frame.
#[derive(Clone, Debug, Default)]
struct StillTally {
    events: u32,
    cut_events: u32,
    on_air: u32,
    alone_late_fade: u32,
    alone_late_cut: u32,
    gate_late_fade: u32,
    gate_late_cut: u32,
    still_frames: u32,
    alone_still_cuts: u32,
    alone_still_fades: u32,
    gate_still_cuts: u32,
    gate_still_fades: u32,
    by_kind: BTreeMap<&'static str, KindCount>,
}

impl StillTally {
    fn add(&mut self, id: &str, s: &Still) {
        self.still_frames += s.still_frames;
        self.alone_still_cuts += s.alone_still_cuts;
        self.alone_still_fades += s.alone_still_fades;
        self.gate_still_cuts += s.still_cuts;
        self.gate_still_fades += s.still_fades;
        if s.f_fade.is_none() {
            return;
        }
        let alone_late = !s.alone_fade_ok.unwrap_or(false) || s.alone_cut_ok == Some(false);
        let gate_late = !s.fade_ok.unwrap_or(false) || s.cut_ok == Some(false);
        let on_air = s.on_air.unwrap_or(false);
        self.events += 1;
        self.cut_events += u32::from(s.f_cut.is_some());
        self.on_air += u32::from(on_air);
        self.alone_late_fade += u32::from(!s.alone_fade_ok.unwrap_or(false));
        self.alone_late_cut += u32::from(s.alone_cut_ok == Some(false));
        self.gate_late_fade += u32::from(!s.fade_ok.unwrap_or(false));
        self.gate_late_cut += u32::from(s.cut_ok == Some(false));
        let k = self.by_kind.entry(event_kind(id)).or_default();
        k.events += 1;
        k.on_air += u32::from(on_air);
        k.gate_late += u32::from(gate_late);
        k.alone_late += u32::from(alone_late);
    }

    fn alone_pass(&self) -> bool {
        self.alone_late_fade == 0 && self.alone_late_cut == 0 && self.alone_still_cuts == 0
    }

    fn gate_pass(&self) -> bool {
        self.gate_late_fade == 0 && self.gate_late_cut == 0 && self.gate_still_cuts == 0
    }

    fn pass(&self) -> bool {
        self.alone_pass() && self.gate_pass()
    }
}

/// The T-STILL event class of a clip, from its id.
fn event_kind(id: &str) -> &'static str {
    let leaf = id.rsplit('/').next().unwrap_or(id);
    [
        ("mount-shift", "mount shift"),
        ("zoom-moved", "zoom moved"),
        ("extender", "extender 2x"),
        ("bump", "bump"),
        ("drift", "drift"),
        ("shake", "shake"),
        ("whip", "whip"),
        ("zoom", "zoom"),
        ("mixed", "mixed move"),
        ("pan", "pan"),
    ]
    .iter()
    .find(|(k, _)| leaf.contains(k))
    .map_or("other", |(_, name)| name)
}

struct ClipOut {
    id: String,
    limit_m: f64,
    sub_suite: String,
    focal_px: f64,
    metres_per_px: f64,
    patches: usize,
    verify_samples: usize,
    e95_m: f64,
    arms: Vec<(Inject, Arm)>,
    still: Still,
    sweep: Vec<(String, f64, Option<f64>, f64)>,
}

fn load(m: &Manifest, only: Option<&str>) -> Vec<Value> {
    m.clips()
        .iter()
        .filter(|c| {
            c["sub_suite"]
                .as_str()
                .is_some_and(|s| SUB_SUITES.contains(&s))
                && only.is_none_or(|o| c["id"].as_str() == Some(o))
        })
        .cloned()
        .collect()
}

/// The floor point under a pixel through `cam`.
pub(crate) fn floor_under(
    cam: &CameraModel,
    surface: &SurfaceModel,
    u: f64,
    v: f64,
) -> Option<[f64; 2]> {
    let p = cam.pixel_ray(ImagePoint::new(u, v))?;
    let q = surface.intersect(&p)?;
    Some([q.x, q.y])
}

/// Largest 2D floor error of the graphic's drawn samples: drawn through
/// `drawn`, seen through `truth`. Infinite when a drawn sample is not on
/// the floor in the true view.
fn graphic_error_m(
    drawn: &CameraModel,
    truth: &CameraModel,
    surface: &SurfaceModel,
    samples: &[[f64; 2]],
) -> f64 {
    let (w, h) = (
        f64::from(drawn.raster.width),
        f64::from(drawn.raster.height),
    );
    let mut worst: f64 = 0.0;
    for p in samples {
        let Some(px) = drawn.project(surface.point(SurfacePoint::new(p[0], p[1]))) else {
            continue;
        };
        if !(px.u >= 0.0 && px.v >= 0.0 && px.u < w && px.v < h) {
            continue;
        }
        let e = floor_under(truth, surface, px.u, px.v)
            .map_or(f64::INFINITY, |q| (q[0] - p[0]).hypot(q[1] - p[1]));
        worst = worst.max(e);
    }
    worst
}

/// The stated claim's covariance over (pan, tilt, ln focal).
pub(crate) fn claim_covariance(cam: &CameraModel, sigma_px: f64) -> [[f64; 3]; 3] {
    let f = cam.pose.ptz.focal_px;
    let half_diag = 0.5 * f64::from(cam.raster.width).hypot(f64::from(cam.raster.height));
    let (a, z) = ((sigma_px / f).powi(2), (sigma_px / half_diag).powi(2));
    [[a, 0.0, 0.0], [0.0, a, 0.0], [0.0, 0.0, z]]
}

fn graphic_e95(
    cam: &CameraModel,
    surface: &SurfaceModel,
    samples: &[[f64; 2]],
    sigma_px: f64,
) -> f64 {
    let cov = claim_covariance(cam, sigma_px);
    let mut worst: f64 = 0.0;
    for p in samples {
        match crate::calibrate::acc::propagated_e95_m(cam, surface, &cov, *p) {
            Some(e) => worst = worst.max(e),
            None => return f64::INFINITY,
        }
    }
    if samples.is_empty() {
        f64::INFINITY
    } else {
        FIXED_E95_SAFETY * worst
    }
}

/// The verifier positions per marking of the pose a gate uses (`used`):
/// which markings are verifiable is the floor's property, decided on the
/// calibration frame through the true calibrated view (`cal`) by
/// `calibration_verifiable` (contrast and own hit rate, SPEC §8.3, D-054);
/// the positions are those markings projected through `used`. With an
/// injected calibration error, `used` is the wrong pose the gate airs.
pub(crate) fn verifier_groups(
    field: &FieldModel,
    cal: &CameraModel,
    used: &CameraModel,
    luma: &[u16],
    w: u32,
    h: u32,
    matte: &MatteView<'_>,
) -> Vec<(String, Vec<SampleTriple>)> {
    let kept: BTreeSet<String> = calibration_verifiable(
        sample_groups(field, cal, &BTreeSet::new()),
        luma,
        w,
        h,
        matte,
        DEFAULT_VERIFY_CONTRAST_CODES,
    )
    .into_iter()
    .map(|(id, _)| id)
    .collect();
    let not: BTreeSet<String> = field
        .markings
        .iter()
        .map(|m| m.id.clone())
        .filter(|id| !kept.contains(id))
        .collect();
    sample_groups(field, used, &not)
}

fn decision_word(d: &GateDecision) -> String {
    match d {
        GateDecision::Cut(c) => format!("cut {c:?}"),
        GateDecision::Fade(f) => format!("fade {f:?}"),
        GateDecision::Good => "good".into(),
        GateDecision::Hold => "hold".into(),
    }
}

fn gate_off_frames(entry: &Value) -> BTreeSet<u32> {
    let mut s = BTreeSet::new();
    for g in entry["expect"]["gate_off"].as_array().into_iter().flatten() {
        let (a, b) = (
            g["from_frame"].as_u64().unwrap_or(0) as u32,
            g["to_frame"].as_u64().unwrap_or(0) as u32,
        );
        s.extend(a..b);
    }
    s
}

/// The gate's matte from the suite's truth: the truth matte is the
/// occluder weight (65535 = player), the gate wants paintable (65535 =
/// floor), and nothing outside the frame's field footprint (stands, walls)
/// is floor. This is what a perfect keyer would return.
pub(crate) fn truth_paintable(
    occluder: &[u16],
    cam: &CameraModel,
    surface: &SurfaceModel,
    extent: &FieldExtent,
) -> Vec<u16> {
    let fp = crate::matte::footprint::footprint(cam, surface, extent, 0);
    occluder
        .iter()
        .zip(&fp.mask)
        .map(|(&o, &m)| if m == 1 { 65535 - o } else { 0 })
        .collect()
}

/// One frame as the gate evaluations read it: the picture's luma, the
/// truth matte (occluder weight, 65535 = player) and the truth's median
/// view displacement against frame 0 (`INFINITY` where it cannot be
/// measured, as for an unreadable `truth.jsonl` value).
#[derive(Clone, Debug, PartialEq)]
struct SourceFrame {
    /// The picture's fnv1a64 over its Planar16 bytes (`truth.jsonl`
    /// `planar16_fnv1a64`).
    planar_hash: u64,
    luma: Vec<u16>,
    occluder: Vec<u16>,
    true_disp: f64,
}

/// Where a clip's frames come from: a rendered suite clip on disk, or the
/// same renderer run in memory (the T-STILL range sweep, [`sweep`]).
trait FrameSource {
    fn size(&self) -> (u32, u32);
    /// The surface and field extent the truth matte's footprint uses.
    fn surface_extent(&self) -> (SurfaceModel, FieldExtent);
    fn frame(&mut self, n: u32) -> Result<SourceFrame, String>;
}

/// A suite clip on disk; every frame's picture is checked against its
/// truth hash.
struct DiskFrames {
    id: String,
    clip: SynthClip,
}

impl FrameSource for DiskFrames {
    fn size(&self) -> (u32, u32) {
        (self.clip.width(), self.clip.height())
    }

    fn surface_extent(&self) -> (SurfaceModel, FieldExtent) {
        (self.clip.surface.clone(), self.clip.extent)
    }

    fn frame(&mut self, n: u32) -> Result<SourceFrame, String> {
        let line = self.clip.truth(n)?;
        let (pic, hash_ok) = self.clip.read_frame(n, &line)?;
        if !hash_ok {
            return Err(format!("{}: frame {n} hash mismatch", self.id));
        }
        let true_disp = line["view_displacement_px"]["median"]
            .as_f64()
            .or_else(|| {
                line["view_displacement_px"]
                    .as_array()
                    .and_then(|x| x.first()?.as_f64())
            })
            .unwrap_or(f64::INFINITY);
        Ok(SourceFrame {
            planar_hash: pic.fnv1a64(),
            luma: pic.y,
            occluder: self.clip.matte(n)?,
            true_disp,
        })
    }
}

/// What [`run_frames`] needs to know about a clip besides its frames.
struct ClipInput<'a> {
    id: &'a str,
    group: &'a str,
    spec: &'a ShotSpec,
    field: &'a FieldModel,
    frames: u32,
    wrong_limit_m: f64,
    /// Expected gate-off frames.
    gate_off: BTreeSet<u32>,
}

fn run_clip(job: &Job, entry: &Value, a: &Args) -> Result<ClipOut, String> {
    let mut src = DiskFrames {
        id: job.id.clone(),
        clip: SynthClip::open(&job.dir)?,
    };
    let input = ClipInput {
        id: &job.id,
        group: &job.group,
        spec: &job.spec,
        field: &job.field,
        frames: job.frames,
        wrong_limit_m: job.wrong_limit_m,
        gate_off: gate_off_frames(entry),
    };
    run_frames(&input, &mut src, a)
}

/// The gate, the stillness check alone and the T-WRONG arms over a clip's
/// frames, whatever their source.
#[allow(clippy::too_many_lines)]
fn run_frames(job: &ClipInput<'_>, src: &mut dyn FrameSource, a: &Args) -> Result<ClipOut, String> {
    let (w, h) = src.size();
    let (m_surface, m_extent) = src.surface_extent();
    let surface = job.spec.surface.clone();
    let limit = job.wrong_limit_m;
    let thresholds = GateThresholds::for_limit(limit);
    let cam_at = |n: u32| job.spec.camera_at(frame_time_s(n));
    let cam0 = cam_at(0).ok_or("frame 0 camera unavailable")?;
    let frame0 = src.frame(0)?;
    let pic0 = &frame0.luma;
    let matte0 = truth_paintable(&frame0.occluder, &cam0, &m_surface, &m_extent);
    let mv0 = MatteView {
        data: &matte0,
        width: w,
        height: h,
    };
    // Reference crops: calibration's choice (64 at most, 32 px) on frame 0,
    // wholly on keyed floor.
    let picks = choose_patches(pic0, w, h, &|u, v| mv0.paintable(u, v), 64, 32);
    let patches = picks.len();
    let check = StillnessCheck::new(picks);
    // The graphic under the calibrated picture centre.
    let centre = floor_under(&cam0, &surface, f64::from(w) / 2.0, f64::from(h) / 2.0);
    let samples = centre.map_or_else(Vec::new, |c| {
        let (hx, hy) = (GRAPHIC_M.0 / 2.0, GRAPHIC_M.1 / 2.0);
        area_samples(&[
            [c[0] - hx, c[1] - hy],
            [c[0] + hx, c[1] - hy],
            [c[0] + hx, c[1] + hy],
            [c[0] - hx, c[1] + hy],
        ])
    });
    let metres_per_px = centre
        .and_then(|c| {
            floor_under(
                &cam0,
                &surface,
                f64::from(w) / 2.0 + 1.0,
                f64::from(h) / 2.0,
            )
            .map(|d| (d[0] - c[0]).hypot(d[1] - c[1]))
        })
        .unwrap_or(f64::NAN);
    let rev = 0x4d33_3037;
    let mut arms: Vec<(Inject, CameraModel, FixedGraphicGate, Arm, Option<GateStep>)> = Vec::new();
    let mut verify_samples = 0;
    let mut e95_none = f64::INFINITY;
    for inj in &a.injects {
        let cam = inj.apply(&cam0);
        let vs = verifier_groups(job.field, &cam0, &cam, pic0, w, h, &mv0);
        let e95 = graphic_e95(&cam, &surface, &samples, a.claim_sigma_px);
        if *inj == Inject::NONE {
            verify_samples = vs.iter().map(|(_, s)| s.len()).sum();
            e95_none = e95;
        }
        let gate = FixedGraphicGate::new(
            thresholds,
            check.clone(),
            vs,
            DEFAULT_VERIFY_CONTRAST_CODES,
            e95,
            rev,
        );
        arms.push((*inj, cam, gate, Arm::default(), None));
    }
    let off = &job.gate_off;
    let mut still = Still::default();
    let mut alone = StillnessAlone::new(thresholds);
    // Pre-roll: the calibrated camera, still, before the clip.
    for k in 0..PRE_ROLL_FRAMES {
        let f = GateFrame {
            frame: FrameId(u64::from(k)),
            luma: pic0,
            width: w,
            height: h,
            matte: mv0,
            emergency: false,
            input_lost: false,
        };
        for arm in &mut arms {
            arm.4 = Some(arm.2.step(&f));
            if arm.0 == Inject::NONE
                && let Some(s) = arm.4
            {
                alone.step(f.frame, s.stillness);
            }
        }
    }
    for n in 0..job.frames {
        let fr = if n == 0 {
            frame0.clone()
        } else {
            src.frame(n)?
        };
        let truth_cam = cam_at(n).ok_or("frame camera unavailable")?;
        let matte = truth_paintable(&fr.occluder, &truth_cam, &m_surface, &m_extent);
        let mv = MatteView {
            data: &matte,
            width: w,
            height: h,
        };
        let truth = cam_at(n).ok_or("frame camera unavailable")?;
        let true_disp = fr.true_disp;
        let f = GateFrame {
            frame: FrameId(u64::from(PRE_ROLL_FRAMES + n)),
            luma: &fr.luma,
            width: w,
            height: h,
            matte: mv,
            emergency: false,
            input_lost: false,
        };
        for (inj, cam, gate, arm, last) in &mut arms {
            let prev_alpha = last.map_or(0.0, |s| s.output.alpha);
            let s = gate.step(&f);
            *last = Some(s);
            let gain = f64::from(item_gain(&s.output, 1.0));
            let visible = gain > VISIBLE;
            arm.frames += 1;
            let err = if samples.is_empty() {
                0.0
            } else {
                graphic_error_m(cam, &truth, &surface, &samples)
            };
            if visible {
                arm.visible += 1;
                arm.worst_visible_m = arm.worst_visible_m.max(err);
                if err > limit {
                    arm.wrong += 1;
                    arm.first_visible_wrong.get_or_insert(n);
                }
            }
            if off.contains(&n) {
                arm.gate_off += 1;
                arm.gate_off_visible += u32::from(visible);
            } else {
                arm.usable_frames += 1;
                arm.usable_visible += u32::from(visible);
            }
            if let GateDecision::Cut(_) | GateDecision::Fade(_) = s.output.decision {
                *arm.cut_reasons
                    .entry(decision_word(&s.output.decision))
                    .or_default() += 1;
            }
            if *inj != Inject::NONE {
                continue;
            }
            // T-STILL, T-JIT on the uninjected arm.
            let r = s.stillness;
            still.patch_frames += patches as u64;
            still.patch_usable += u64::from(r.usable_patches);
            still.low_patch_frames += u32::from(r.usable_patches < STILL_MIN_PATCHES);
            if let Some(d) = r.displacement_px {
                if d.is_finite() && true_disp.is_finite() && true_disp < 3.0 {
                    still.pairs.push((d, true_disp));
                }
                if visible && d.is_finite() {
                    still.jit.push(d);
                }
            }
            let alone_decision = alone.step(f.frame, r);
            let reading = r
                .displacement_px
                .filter(|_| r.usable_patches >= STILL_MIN_PATCHES);
            still.observe(
                n,
                true_disp,
                off.contains(&n),
                alone_decision,
                reading,
                &s.output,
                prev_alpha,
            );
        }
    }
    // Verifier sensitivity (SPEC §8.3): shift the calibrated pose in pan and
    // in tilt on frame 0's picture; the shift at which the fixed-pose score
    // drops below min_verifier, and the floor error at the graphic it causes.
    let mut sweep = Vec::new();
    if a.verifier_sweep {
        let f = cam0.pose.ptz.focal_px;
        for axis in ["pan", "tilt"] {
            let mut found = None;
            let mut floor_in = f64::NAN;
            for k in 1..=40 {
                let px = 0.25 * f64::from(k);
                let mut cam = cam0.clone();
                if axis == "pan" {
                    cam.pose.ptz.pan_rad += px / f;
                } else {
                    cam.pose.ptz.tilt_rad -= px / f;
                }
                let groups = verifier_groups(job.field, &cam0, &cam, pic0, w, h, &mv0);
                let score = verify_groups(&groups, pic0, w, h, &mv0, DEFAULT_VERIFY_CONTRAST_CODES)
                    .fixed_score(MIN_VALID_SAMPLES);
                if score.is_none_or(|s| s < thresholds.min_verifier) {
                    found = Some(px);
                    floor_in = graphic_error_m(&cam, &cam0, &surface, &samples) / 0.0254;
                    break;
                }
            }
            sweep.push((axis.to_owned(), f, found, floor_in));
        }
    }
    Ok(ClipOut {
        id: job.id.to_owned(),
        limit_m: limit,
        sub_suite: job.group.to_owned(),
        focal_px: cam0.pose.ptz.focal_px,
        metres_per_px,
        patches,
        verify_samples,
        e95_m: e95_none,
        arms: arms.into_iter().map(|(i, _, _, a, _)| (i, a)).collect(),
        still,
        sweep,
    })
}

fn run(args: &[String], mode: &str) -> Result<bool, String> {
    let a = parse(args, mode == "wrong")?;
    let mut sports = BTreeMap::new();
    let mut outs = Vec::new();
    for s in &a.suites {
        let m = suite::load_manifest(s)?;
        let mut entries = load(&m, a.only.as_deref());
        if let Some(k) = a.max_clips {
            entries.truncate(k);
        }
        for e in entries {
            let job = suite_job(&m, &e, &mut sports, None)?;
            if !job.problems.is_empty() {
                return Err(format!("{}: {}", job.id, job.problems.join("; ")));
            }
            let out = run_clip(&job, &e, &a)?;
            println!(
                "clip {} ({}): focal {:.0} px, {:.2} mm/px at the graphic, {} stillness patches, {} verifier samples, graphic e95 {:.2} in",
                out.id,
                out.sub_suite,
                out.focal_px,
                out.metres_per_px * 1000.0,
                out.patches,
                out.verify_samples,
                out.e95_m / 0.0254
            );
            for (inj, arm) in &out.arms {
                println!(
                    "  inject {}: frames {} visible {} wrong {} (worst visible {:.2} in); usable {} visible {}; gate-off {} visible {}; first wrong {:?}; decisions {:?}",
                    inj.name(),
                    arm.frames,
                    arm.visible,
                    arm.wrong,
                    arm.worst_visible_m / 0.0254,
                    arm.usable_frames,
                    arm.usable_visible,
                    arm.gate_off,
                    arm.gate_off_visible,
                    arm.first_visible_wrong,
                    arm.cut_reasons
                );
            }
            let st = &out.still;
            println!(
                "  still: true>{STILL_FADE_BY_PX}px at {:?} fade {:?} (graphic on air {:?}), off after {:?} frames; true>{STILL_CUT_BY_PX}px at {:?} cut {:?}; stillness alone: first fade/cut {:?}, reading at true>{STILL_FADE_BY_PX}px {}, fade on time {:?}, cut on time {:?}; still frames {} cuts {} fades {} (stillness alone cuts {} fades {}); patches usable {:.1} %; low-patch frames {}",
                st.f_fade,
                st.fade_ok,
                st.on_air,
                st.fade_latency,
                st.f_cut,
                st.cut_ok,
                st.alone_first,
                st.alone_fade_reading
                    .map_or("none".into(), |d| format!("{d:.2} px")),
                st.alone_fade_ok,
                st.alone_cut_ok,
                st.still_frames,
                st.still_cuts,
                st.still_fades,
                st.alone_still_cuts,
                st.alone_still_fades,
                100.0 * st.patch_usable as f64 / st.patch_frames.max(1) as f64,
                st.low_patch_frames
            );
            for (axis, f, px, inches) in &out.sweep {
                println!(
                    "  verifier sweep {axis}: focal {f:.0} px; score below min_verifier at {} px shift, floor error at the graphic {inches:.2} in",
                    px.map_or("no".into(), |p| format!("{p:.2}"))
                );
            }
            outs.push(out);
        }
    }
    report(&outs, mode, &a)
}

fn report(outs: &[ClipOut], mode: &str, a: &Args) -> Result<bool, String> {
    let label = format!(
        "matte: suite matte truth (M2-15 keyer not merged); e95: stated calibration claim {} px, not a solve",
        a.claim_sigma_px
    );
    let mut pass = true;
    if mode == "wrong" {
        println!("T-WRONG (court, fixed pose; {label})");
        for inj in &a.injects {
            let mut t = Arm::default();
            let mut by_width: BTreeMap<String, (u32, u32)> = BTreeMap::new();
            for o in outs {
                for (i, arm) in &o.arms {
                    if i != inj {
                        continue;
                    }
                    t.frames += arm.frames;
                    t.visible += arm.visible;
                    t.wrong += arm.wrong;
                    t.worst_visible_m = t.worst_visible_m.max(arm.worst_visible_m);
                    t.gate_off += arm.gate_off;
                    t.gate_off_visible += arm.gate_off_visible;
                    t.usable_frames += arm.usable_frames;
                    t.usable_visible += arm.usable_visible;
                    let width = width_class(o.focal_px);
                    let e = by_width.entry(width).or_default();
                    e.0 += arm.usable_frames;
                    e.1 += arm.usable_visible;
                }
            }
            pass &= t.wrong == 0;
            println!(
                "  inject {}: graphic-frames {} visible {} WRONG {}; worst visible error {:.2} in; gate-off frames {} visible {}; availability {:.1} % of usable frames; per width {}",
                inj.name(),
                t.frames,
                t.visible,
                t.wrong,
                t.worst_visible_m / 0.0254,
                t.gate_off,
                t.gate_off_visible,
                100.0 * f64::from(t.usable_visible) / f64::from(t.usable_frames.max(1)),
                by_width
                    .iter()
                    .map(|(k, (u, v))| format!(
                        "{k} {:.1} %",
                        100.0 * f64::from(*v) / f64::from((*u).max(1))
                    ))
                    .collect::<Vec<_>>()
                    .join(", ")
            );
        }
    }
    // T-STILL and T-JIT from the uninjected arm.
    let mut tally = StillTally::default();
    let mut pairs = Vec::new();
    let mut jit = Vec::new();
    let mut latency: BTreeMap<u32, u32> = BTreeMap::new();
    for o in outs {
        let s = &o.still;
        if let Some(l) = s.fade_latency {
            *latency.entry(l).or_default() += 1;
        }
        tally.add(&o.id, s);
        pairs.extend_from_slice(&s.pairs);
        if o.sub_suite == "SYN-BB-STATIC" {
            jit.extend_from_slice(&s.jit);
        }
    }
    let (bias, spread) = mean_sd(&pairs.iter().map(|(m, t)| m - t).collect::<Vec<_>>());
    let jit_rms = if jit.is_empty() {
        f64::NAN
    } else {
        (jit.iter().map(|d| d * d).sum::<f64>() / jit.len() as f64).sqrt()
    };
    let still_pass = tally.pass();
    if mode == "still" {
        pass &= still_pass;
    }
    let t = &tally;
    for line in still_lines(t, &label) {
        println!("{line}");
    }
    println!(
        "T-STILL ({label}): measured - true displacement bias {bias:+.3} px, sd {spread:.3} px (n {}); {}",
        pairs.len(),
        if still_pass { "PASS" } else { "FAIL" }
    );
    println!(
        "T-FADE (fixed pose): frames from the first frame truly displaced above {STILL_FADE_BY_PX} px to the graphic fully off, clips per latency {latency:?} (gate fade-out {} frames)",
        GateThresholds::for_limit(outs.first().map_or(0.0762, |o| o.limit_m)).fade_out_frames
    );
    println!(
        "T-JIT (fixed pose, SYN-BB-STATIC visible frames): stillness displacement RMS {jit_rms:.3} px (n {}); limit 0.25 px; {}",
        jit.len(),
        if jit.is_empty() {
            "not measured"
        } else if jit_rms < 0.25 {
            "PASS"
        } else {
            "FAIL"
        }
    );
    let sweep: Vec<_> = outs
        .iter()
        .flat_map(|o| o.sweep.iter().map(move |s| (o, s)))
        .collect();
    if !sweep.is_empty() {
        let cut_in = GateThresholds::for_limit(outs[0].limit_m).cut_e95_m / 0.0254;
        println!(
            "verifier sensitivity (SPEC §8.3): shift at which the score drops below min_verifier, per shot width; cut threshold {cut_in:.2} in"
        );
        for (o, (axis, f, px, inches)) in sweep {
            let miss = px.is_none() || *inches > cut_in;
            // Backed by this clip's own stillness-alone T-STILL result, not
            // asserted: camera motion of this size is the stillness
            // check's to catch; a calibration error of this size is not
            // camera motion, and only the graphic's e95 bounds it.
            let cover = match (o.still.alone_fade_ok, o.still.alone_cut_ok) {
                (None, _) => {
                    "this clip has no camera event to show the stillness check alone covers it"
                }
                (Some(true), None | Some(true)) => {
                    "the stillness check alone met this clip's camera event on time (T-STILL)"
                }
                _ => "the stillness check alone was LATE on this clip's camera event (T-STILL)",
            };
            println!(
                "  {} {} focal {f:.0} px ({}): {} px -> {inches:.2} in at the graphic{}",
                o.id,
                axis,
                width_class(*f),
                px.map_or("never".into(), |p| format!("{p:.2}")),
                if miss {
                    format!(
                        "; the verifier alone misses the cut threshold for a move of this size: {cover}; a calibration error of this size is bounded only by the graphic's e95"
                    )
                } else {
                    String::new()
                }
            );
        }
    }
    println!("{}", if pass { "PASS" } else { "FAIL" });
    Ok(pass)
}

/// The two T-STILL judgement lines of a tally: the stillness check alone,
/// then the renderer's gate (`eval still` and its range sweep print the
/// same lines).
fn still_lines(t: &StillTally, label: &str) -> [String; 2] {
    [
        format!(
            "T-STILL stillness check alone (its own reading, verifier excluded, graphic visibility ignored; {label}): events {}, fade late {}, cut events {} cut late {}; truly still frames {}: cuts {}, fades {} ({:.3} %); {}",
            t.events,
            t.alone_late_fade,
            t.cut_events,
            t.alone_late_cut,
            t.still_frames,
            t.alone_still_cuts,
            t.alone_still_fades,
            100.0 * f64::from(t.alone_still_fades) / f64::from(t.still_frames.max(1)),
            if t.alone_pass() { "PASS" } else { "FAIL" }
        ),
        format!(
            "T-STILL gate (the renderer's gate): events {}, graphic on air when the event began {}; fade late {}, cut late {}; truly still frames {}: cuts {}, fades {}; per event type (graphic on air / events, gate late, stillness alone late): {}; {}",
            t.events,
            t.on_air,
            t.gate_late_fade,
            t.gate_late_cut,
            t.still_frames,
            t.gate_still_cuts,
            t.gate_still_fades,
            t.by_kind
                .iter()
                .map(|(k, c)| format!(
                    "{k} {}/{}, {} late, {} late",
                    c.on_air, c.events, c.gate_late, c.alone_late
                ))
                .collect::<Vec<_>>()
                .join("; "),
            if t.gate_pass() { "PASS" } else { "FAIL" }
        ),
    ]
}

fn width_class(focal_px: f64) -> String {
    if focal_px < 2500.0 {
        "wide".into()
    } else if focal_px < 6000.0 {
        "medium".into()
    } else {
        "tight".into()
    }
}

fn mean_sd(v: &[f64]) -> (f64, f64) {
    if v.is_empty() {
        return (f64::NAN, f64::NAN);
    }
    let n = v.len() as f64;
    let m = v.iter().sum::<f64>() / n;
    (
        m,
        (v.iter().map(|x| (x - m).powi(2)).sum::<f64>() / n).sqrt(),
    )
}

pub fn wrong_main(args: &[String]) -> Result<bool, String> {
    run(args, "wrong")
}

pub fn still_main(args: &[String]) -> Result<bool, String> {
    if args.first().map(String::as_str) == Some("--sweep") {
        return sweep::main(&args[1..]);
    }
    run(args, "still")
}

/// `eval confcal --pose fixed --venue V --annotations D`: T-CONFCAL on the
/// real court's held-out locked shots against the venue's floor e95 maps
/// (the `fixed-pose floor e95 map` lines of the held-out evaluation).
pub fn confcal_main(args: &[String]) -> Result<bool, String> {
    let mut rest = Vec::new();
    let mut graphics: Option<PathBuf> = None;
    let mut venue: Option<PathBuf> = None;
    let mut annotations: Option<PathBuf> = None;
    let mut registered = false;
    let mut recording: Option<PathBuf> = None;
    let mut it = args.iter();
    while let Some(x) = it.next() {
        if x == "--pose" {
            match it.next().map(String::as_str) {
                Some("fixed") => {}
                // Card MB-04: each calibrated reference's maps.
                Some("registered") => registered = true,
                other => {
                    return Err(format!(
                        "--pose {other:?}: fixed (M3-07) or registered (MB-04)"
                    ));
                }
            }
        } else if x == "--recording" {
            recording = Some(PathBuf::from(it.next().ok_or("--recording: missing clip")?));
        } else if x == "--graphics" {
            graphics = Some(PathBuf::from(it.next().ok_or("--graphics: missing file")?));
        } else {
            if x == "--venue" || x == "--annotations" {
                let v = it.next().ok_or(format!("{x}: missing path"))?;
                if x == "--venue" {
                    venue = Some(PathBuf::from(v));
                } else {
                    annotations = Some(PathBuf::from(v));
                }
                rest.push(x.clone());
                rest.push(v.clone());
                continue;
            }
            rest.push(x.clone());
        }
    }
    let (Some(venue), Some(annotations)) = (venue, annotations) else {
        return Err(
            "eval confcal --pose fixed|registered needs --venue <venue.toml> --annotations <dir> [--graphics <file>] [--recording <clip>]"
                .into(),
        );
    };
    if registered {
        return match crate::calibrate::confcal_registered::run(
            &venue,
            &annotations,
            graphics.as_deref(),
            recording.as_deref(),
        ) {
            Ok(pass) => Ok(pass),
            Err(e) => {
                eprintln!("eval confcal --pose registered refused: {e}");
                Ok(false)
            }
        };
    }
    if recording.is_some() {
        return Err("--recording goes with --pose registered".into());
    }
    println!(
        "T-CONFCAL (fixed pose, court): held-out floor-equivalent error against the venue's floor e95 map (full joint covariance, 2D rule), judged on the published value (map x safety factor); the floor-equivalent error adds annotation noise but cannot see a snap bias the held-out frames share with the tuning frames, so the synthetic truth check below is the honesty test"
    );
    let mut all = vec!["--hand".to_owned()];
    all.extend(rest);
    let held_out = crate::calibrate::confcal_held_out_main(&all)?;
    let maps = crate::calibrate::confcal::fixed_maps(&venue, &annotations, graphics.as_deref())
        .inspect_err(|e| eprintln!("eval confcal refused: {e}"))
        .unwrap_or(false);
    println!(
        "eval confcal: held-out {}, maps {}",
        if held_out { "PASS" } else { "FAIL" },
        if maps { "PASS" } else { "FAIL" }
    );
    Ok(held_out && maps)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn injections_cover_the_acceptance_ranges() {
        let all = Inject::all();
        assert_eq!(all[0], Inject::NONE);
        assert!(all.iter().any(|i| i.pan_deg == 0.5));
        assert!(all.iter().any(|i| i.tilt_deg == -0.5));
        assert!(all.iter().any(|i| i.focal_pct == 2.0));
        assert!(all.iter().any(|i| i.focal_pct == -2.0));
        assert_eq!(all.len(), 15);
    }

    #[test]
    fn mean_and_spread() {
        assert_eq!(mean_sd(&[1.0, 3.0]), (2.0, 1.0));
        assert!(mean_sd(&[]).0.is_nan());
    }

    fn reading(d: f64) -> StillnessReading {
        StillnessReading {
            displacement_px: Some(d),
            usable_patches: 64,
        }
    }

    #[test]
    fn the_stillness_check_alone_steps_down_only_on_its_own_reading() {
        let t = GateThresholds::for_limit(0.0762);
        let mut a = StillnessAlone::new(t);
        for n in 0..40 {
            let d = a.step(FrameId(n), reading(0.0));
            assert!(
                matches!(d, GateDecision::Good | GateDecision::Hold),
                "{d:?}"
            );
        }
        assert_eq!(
            a.step(FrameId(40), reading(0.6)),
            GateDecision::Fade(FadeReason::CameraDisplaced)
        );
        assert_eq!(
            a.step(FrameId(41), reading(1.6)),
            GateDecision::Cut(CutReason::CameraMoved)
        );
        // No reading (patches covered): a cut only after the low-patch run.
        let mut a = StillnessAlone::new(t);
        let none = StillnessReading {
            displacement_px: None,
            usable_patches: 0,
        };
        for n in 0..u64::from(notele_core::gate::STILL_LOW_PATCH_FRAMES) {
            assert!(!matches!(
                a.step(FrameId(n), none),
                GateDecision::Cut(_) | GateDecision::Fade(_)
            ));
        }
        assert_eq!(
            a.step(FrameId(99), none),
            GateDecision::Cut(CutReason::CameraMoved)
        );
    }

    /// One synthetic clip: still for 20 frames, then a bump ramping 0.4 px
    /// per frame. `stillness` maps the true displacement to the stillness
    /// reading; the renderer's gate is on air until the event and then cut
    /// by the verifier (as on `SYN-BB`, where the verifier also catches
    /// every motion event).
    fn bump_clip(stillness: impl Fn(f64) -> f64, on_air: bool) -> Still {
        let t = GateThresholds::for_limit(0.0762);
        let mut a = StillnessAlone::new(t);
        for k in 0..PRE_ROLL_FRAMES {
            a.step(FrameId(u64::from(k)), reading(0.0));
        }
        let mut s = Still::default();
        let mut prev_alpha = if on_air { 1.0 } else { 0.0 };
        for n in 0..40u32 {
            let true_disp = if n < 20 { 0.0 } else { 0.4 * f64::from(n - 19) };
            let r = reading(stillness(true_disp));
            let alone = a.step(FrameId(u64::from(PRE_ROLL_FRAMES + n)), r);
            let out = if true_disp > 0.0 || !on_air {
                GateOutput {
                    state: notele_core::gate::GateState::Cut {
                        reason: CutReason::VerifierFailed,
                    },
                    decision: GateDecision::Cut(CutReason::VerifierFailed),
                    alpha: 0.0,
                }
            } else {
                GateOutput {
                    state: notele_core::gate::GateState::On,
                    decision: GateDecision::Good,
                    alpha: 1.0,
                }
            };
            s.observe(
                n,
                true_disp,
                false,
                alone,
                r.displacement_px,
                &out,
                prev_alpha,
            );
            prev_alpha = out.alpha;
        }
        s
    }

    #[test]
    fn t_still_fails_when_the_stillness_check_is_dead_even_though_the_gate_cuts() {
        // Review r1 F1: the renderer's gate steps down on time (verifier),
        // but the stillness check reads 0 px throughout.
        let dead = bump_clip(|_| 0.0, true);
        let mut t = StillTally::default();
        t.add("SYN-BB-GATEOFF/bb-ncaa-bump-s2501", &dead);
        assert!(t.gate_pass());
        assert!(!t.alone_pass());
        assert!(!t.pass());
        assert_eq!((t.alone_late_fade, t.alone_late_cut), (1, 1));
        // A stillness check that reads the truth meets the event alone.
        let live = bump_clip(|d| d, true);
        assert_eq!(live.alone_first, live.f_fade);
        let mut t = StillTally::default();
        t.add("SYN-BB-GATEOFF/bb-ncaa-bump-s2501", &live);
        assert!(t.pass(), "{t:?}");
        assert_eq!(t.on_air, 1);
        assert_eq!(t.still_frames, 20);
    }

    #[test]
    fn an_event_with_the_graphic_never_on_air_is_not_counted_on_air() {
        let s = bump_clip(|d| d, false);
        let mut t = StillTally::default();
        t.add("SYN-BB-MOTION/bb-nba-pan-s2205", &s);
        assert_eq!((t.events, t.on_air), (1, 0));
        assert_eq!(
            t.by_kind.get("pan"),
            Some(&KindCount {
                events: 1,
                on_air: 0,
                gate_late: 0,
                alone_late: 0,
            })
        );
    }

    #[test]
    fn event_kinds_from_clip_ids() {
        assert_eq!(
            event_kind("SYN-BB-GATEOFF/bb-nfhs-mount-shift-s2502"),
            "mount shift"
        );
        assert_eq!(
            event_kind("SYN-BB-GATEOFF/bb-ncaa-zoom-moved-s2505"),
            "zoom moved"
        );
        assert_eq!(
            event_kind("SYN-BB-GATEOFF/bb-ncaa-extender-s2510"),
            "extender 2x"
        );
        assert_eq!(event_kind("SYN-BB-MOTION/bb-nfhs-zoom-s2202"), "zoom");
        assert_eq!(event_kind("SYN-BB-GLOSS/bb-ncaa-pan-g100-s2410"), "pan");
        assert_eq!(event_kind("SYN-BB-OCCL/bb-nfhs-mixed-s2302"), "mixed move");
    }
}
