//! The registered-pose path of the render (SPEC §7.7, §21.4; card MB-04r,
//! D-083): the twin of [`super::fixed`] for an operated camera. The pose
//! comes from registering each frame against the venue's static reference
//! framings ([`crate::register`]), not from analysis and not from one
//! calibrated pose.
//!
//! A [`RegisteredShot`] is what the render needs of one registered camera:
//! the venue's references and patches (loaded once, read-only, behind an
//! `Arc`), the venue's sport and field (the line verifier's markings and the
//! planes graphics stand on) and the calibration revision. Per frame,
//! [`RegisteredShot::read`] runs the source and the line verifier on the
//! composed camera; per graphic, [`RegisteredGraphicGate`] feeds the core
//! gate with the registered `e95_m` (the reference's gating map combined
//! with the registration covariance at every SPEC §8.2 sample,
//! `pose::registered::graphic_e95_m`; the covariance used is the fit's plus
//! the reference term, infinite without the reference's hold-mean record,
//! D-083 round 2), the verifier result and the refusal. Were
//! `pose::registered::REGISTERED_E95_GATES` false the gate would read every
//! registered e95 as infinite, so no registered graphic would fade in
//! ([`RegisteredStep::note`] says why); it is true since T-REG passed on
//! the synthetic sweep (D-083 round 2).
//!
//! **Opt-in, and what is drawn.** Nothing on the live loop builds a
//! `RegisteredShot` unless the render's configuration names a venue and a
//! registered camera; no shipped show turns it on. A registered pose draws
//! only what a fixed pose may draw today ([`super::fixed::fixed_pose_draws`]:
//! ground graphics); the gate decisions of plane graphics (the zone) are
//! computed, which is what `notele-tools eval reg` judges, and not drawn by
//! the live process in this card (the zone on air is card MB-07's). The pad
//! and back-slope maps are `verified = false` and gate nothing (D-082 (q)).
//! TODO(docs/PLAN.md MB-04r): the live frame loop (`process::run`,
//! `pipeline::Pipeline`) still takes a `FixedShot`; switching it to a
//! `RegisteredShot` by configuration is not built here (MB-07 drives it).

use std::path::Path;
use std::sync::Arc;

use notele_core::camera::CameraModel;
use notele_core::confidence::plane_area_samples;
use notele_core::field::{FieldModel, SurfaceRef};
use notele_core::gate::fixed::calibration_revision;
use notele_core::gate::{Gate, GateInput, GateOutput, GateThresholds, GraphicConfidence};
use notele_core::geometry::{FieldPoint, ImageSize, SurfacePoint};
use notele_core::pose::registered::{self as reg, RegistrationRefusal};
use notele_core::scene::{Anchor, Graphic, Shape};
use notele_core::sport::SportDefinition;
use notele_core::time::FrameId;
use notele_core::tracking::PoseSource;
use notele_core::venue::DEFAULT_VERIFY_CONTRAST_CODES;
use notele_core::venue::file::VenueFile;

use super::fixed::{graphic_samples, graphic_thresholds, venue_field, venue_sport};
use crate::register::{Outcome, ReferenceSet, Registrar};
use crate::stillness::MatteView;
use crate::verifier::{MIN_VALID_SAMPLES, VerifierScore, sample_groups, verify_groups};

/// Whether a frame without the line verifier's coverage (D-054 (f): 8 valid
/// samples in each of 12 directions) is judged by the registration's patch
/// consensus (SPEC §21.4's proposed change). **Not adopted** (D-083, review
/// round 2, Rayleigh's D3): the verifier-change evidence is vacuous (the
/// line verifier cut 0 of the injected wrong poses, because it never has
/// coverage in the CF pitch framings, so "the consensus cuts every wrong
/// pose the line verifier cuts" holds by having nothing to compare), and the
/// consensus cannot see calibration error (on the 1.26 px calibration it
/// passed 0.5x injections whose true zone error was 1.09 to 1.20 in, above
/// the 1.5 in zone's 1 in cut). So an accepted frame without line coverage
/// has no verifier result and no graphic fades in on it. The consensus stays
/// computed; `eval reg` reports availability under both rules.
pub const CONSENSUS_VERIFIES: bool = false;

/// One registered camera as the render uses it (module docs).
#[derive(Clone, Debug)]
pub struct RegisteredShot {
    pub set: Arc<ReferenceSet>,
    pub sport: SportDefinition,
    pub field: FieldModel,
    pub contrast_codes: f64,
    /// `PoseSource::Registered { calibration_revision }`.
    pub revision: u64,
    /// The venue sport's gate thresholds; the render never gates looser.
    pub limit: GateThresholds,
    /// Whether an uncovered frame is verified by the consensus
    /// ([`CONSENSUS_VERIFIES`]; evaluation reports both ways).
    pub consensus_verifies: bool,
}

/// What one frame gave: the source's outcome and, on an accepted frame, the
/// line verifier on the composed camera.
#[derive(Clone, Debug, PartialEq)]
pub struct Reading {
    pub frame: FrameId,
    pub outcome: Outcome,
    pub verifier: VerifierScore,
    /// The line verifier's score under D-054 (f)'s coverage rule (`None`
    /// without coverage).
    pub line_score: Option<f64>,
}

impl Reading {
    /// The verifier result the gate reads: the line score where it has
    /// coverage, else (when the consensus verifies) the accepted
    /// registration's consensus, 1.0.
    pub fn verifier_for_gate(&self, consensus_verifies: bool) -> Option<f64> {
        match self.line_score {
            Some(s) => Some(s),
            None if consensus_verifies && self.outcome.refusal.is_none() => Some(1.0),
            None => None,
        }
    }
}

impl RegisteredShot {
    /// The registered camera of the venue file at `venue_path` for frames
    /// of `raster`: the file opened read-only, its sport file (relative to
    /// the venue's directory, field digest checked), its field and its
    /// references.
    pub fn from_venue(venue_path: &Path, raster: ImageSize) -> Result<RegisteredShot, String> {
        let dir = venue_path.parent().unwrap_or(Path::new("."));
        let text = std::fs::read_to_string(venue_path)
            .map_err(|e| format!("{}: {e}", venue_path.display()))?;
        let venue =
            VenueFile::parse(&text).map_err(|e| format!("{}: {e}", venue_path.display()))?;
        let sport = venue_sport(&venue, dir)?;
        let field = venue_field(&venue, dir)?;
        Self::from_parts(venue, sport, field, raster)
    }

    /// From a parsed venue and its (venue-applied) sport and field.
    pub fn from_parts(
        venue: VenueFile,
        sport: SportDefinition,
        field: FieldModel,
        raster: ImageSize,
    ) -> Result<RegisteredShot, String> {
        let revision = calibration_revision(&venue);
        let limit = sport.gate_thresholds();
        let set = Arc::new(ReferenceSet::from_venue(venue, raster, revision)?);
        Ok(RegisteredShot {
            set,
            sport,
            field,
            contrast_codes: DEFAULT_VERIFY_CONTRAST_CODES,
            revision,
            limit,
            consensus_verifies: CONSENSUS_VERIFIES,
        })
    }

    /// A new source on this shot's references (no seed).
    pub fn source(&self) -> Registrar {
        Registrar::new(Arc::clone(&self.set))
    }

    /// One frame: the source's step and the line verifier on the composed
    /// camera of an accepted frame.
    pub fn read(
        &self,
        src: &mut Registrar,
        frame: FrameId,
        luma: &[u16],
        matte: &MatteView<'_>,
    ) -> Reading {
        let outcome = src.step(luma, matte);
        let (verifier, line_score) = match &outcome.camera {
            Some(cam) => self.verify(cam, luma, matte),
            None => (VerifierScore::default(), None),
        };
        Reading {
            frame,
            outcome,
            verifier,
            line_score,
        }
    }

    /// The line verifier (SPEC §8.3, D-054's fixed-pose score) at `cam`.
    pub fn verify(
        &self,
        cam: &CameraModel,
        luma: &[u16],
        matte: &MatteView<'_>,
    ) -> (VerifierScore, Option<f64>) {
        let groups = sample_groups(&self.field, cam, &Default::default());
        let r = self.set.raster();
        let v = verify_groups(&groups, luma, r.width, r.height, matte, self.contrast_codes);
        (v, v.fixed_score(MIN_VALID_SAMPLES))
    }

    /// The gate of `graphic` on this camera, made no looser than its own
    /// limit, gating on the registered e95 only as
    /// [`reg::REGISTERED_E95_GATES`] says.
    pub fn gate(&self, graphic: &Graphic, thresholds: GateThresholds) -> RegisteredGraphicGate {
        RegisteredGraphicGate {
            gate: Gate::new(graphic_thresholds(graphic, thresholds)),
            revision: self.revision,
            e95_gates: reg::REGISTERED_E95_GATES,
        }
    }

    /// [`RegisteredShot::gate`] that trusts the registered e95 whatever
    /// [`reg::REGISTERED_E95_GATES`] says: for evaluation only (`eval reg`'s
    /// "diagnostic: registered e95 trusted", every report of it labelled);
    /// the live path never builds one.
    pub fn gate_trusting_e95(
        &self,
        graphic: &Graphic,
        thresholds: GateThresholds,
    ) -> RegisteredGraphicGate {
        RegisteredGraphicGate {
            e95_gates: true,
            ..self.gate(graphic, thresholds)
        }
    }

    /// The graphic's published `e95_m` on an accepted frame (module docs)
    /// with the covariance used (`Fit::covariance_used`: the fit's plus the
    /// reference term); infinite on a refused frame, on a reference without
    /// the hold-mean record, without samples, or with any sample whose map
    /// or registration value is not finite.
    pub fn graphic_e95(&self, reading: &Reading, graphic: &Graphic) -> f64 {
        match reading
            .outcome
            .fit
            .as_ref()
            .and_then(|f| f.covariance_used())
        {
            Some(cv) => self.graphic_e95_with(reading, graphic, &cv),
            None => f64::INFINITY,
        }
    }

    /// [`RegisteredShot::graphic_e95`] with another motion covariance (an
    /// evaluation's comparison of covariance estimates, D-083).
    pub fn graphic_e95_with(
        &self,
        reading: &Reading,
        graphic: &Graphic,
        covariance: &[[f64; 4]; 4],
    ) -> f64 {
        let o = &reading.outcome;
        let (Some(cam), Some(fit), Some(i)) = (&o.camera, &o.fit, o.reference) else {
            return f64::INFINITY;
        };
        let Some(entry) = self.set.entry(i) else {
            return f64::INFINITY;
        };
        let Some((surface, samples)) = surface_samples(graphic) else {
            return f64::INFINITY;
        };
        match surface {
            SurfaceRef::Ground => {
                let place = |s: [f64; 2]| FieldPoint::new(s[0], s[1], 0.0);
                reg::graphic_e95_m(samples.iter().map(|s| {
                    (
                        entry.floor_at(s[0], s[1]),
                        reg::registration_e95_m(cam, &fit.motion, covariance, &place, *s),
                    )
                }))
            }
            SurfaceRef::Plane(pid) => {
                let Some(plane) = self.sport.plane(&pid) else {
                    return f64::INFINITY;
                };
                let place = |s: [f64; 2]| plane.point(SurfacePoint::new(s[0], s[1]));
                reg::graphic_e95_m(samples.iter().map(|s| {
                    (
                        entry.plane_at(&pid, s[0], s[1]),
                        reg::registration_e95_m(cam, &fit.motion, covariance, &place, *s),
                    )
                }))
            }
        }
    }
}

/// A graphic's surface and its SPEC §8.2 samples in that surface's 2D
/// coordinates: the ground's field `(x, y)` ([`graphic_samples`]), or a
/// plane's `(u, v)` (`confidence::plane_area_samples` of its outline);
/// `None` for a graphic not anchored to the field or with a degenerate
/// shape.
pub fn surface_samples(graphic: &Graphic) -> Option<(SurfaceRef, Vec<[f64; 2]>)> {
    let Anchor::Field {
        origin,
        heading_rad,
        surface,
    } = &graphic.anchor
    else {
        return None;
    };
    match surface {
        SurfaceRef::Ground => {
            let s = graphic_samples(graphic);
            (!s.is_empty()).then_some((SurfaceRef::Ground, s))
        }
        SurfaceRef::Plane(pid) => {
            let outline: Vec<SurfacePoint> = match &graphic.shape {
                Shape::Outline { vertices, .. } | Shape::Area { vertices, .. } => vertices.clone(),
                _ => return None,
            };
            let (sh, ch) = heading_rad.sin_cos();
            let uv: Vec<[f64; 2]> = outline
                .iter()
                .map(|v| {
                    [
                        origin.x + ch * v.x - sh * v.y,
                        origin.y + sh * v.x + ch * v.y,
                    ]
                })
                .collect();
            let s = plane_area_samples(&uv);
            (!s.is_empty()).then_some((SurfaceRef::Plane(*pid), s))
        }
    }
}

/// The gate of one graphic on a registered camera (SPEC §7.7, §8.4).
#[derive(Clone, Debug)]
pub struct RegisteredGraphicGate {
    gate: Gate,
    revision: u64,
    /// Whether the registered e95 is gated on ([`reg::REGISTERED_E95_GATES`]).
    e95_gates: bool,
}

/// Why a registered e95 was read as infinite while
/// [`reg::REGISTERED_E95_GATES`] is false.
pub const E95_NOT_TRUSTED: &str = "registered e95 not trusted: no graphic gates on it until T-REG's accuracy row passes (D-083; pose::registered::REGISTERED_E95_GATES)";

/// What one registered gate step read and decided.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RegisteredStep {
    pub output: GateOutput,
    /// The e95 the gate read (infinite while the registered e95 does not
    /// gate).
    pub e95_m: f64,
    pub confidence: GraphicConfidence,
    pub refusal: Option<RegistrationRefusal>,
    /// Why the gate read the e95 as infinite ([`E95_NOT_TRUSTED`]).
    pub note: Option<&'static str>,
}

impl RegisteredGraphicGate {
    pub fn thresholds(&self) -> GateThresholds {
        self.gate.thresholds()
    }

    /// Steps the gate on one frame's reading with the graphic's `e95_m`
    /// ([`RegisteredShot::graphic_e95`]) and the verifier result the shot
    /// chose ([`Reading::verifier_for_gate`]). A refused frame cuts on the
    /// frame (no coasting on prediction). While the registered e95 does not
    /// gate, `e95_m` is read as infinite.
    pub fn step(
        &mut self,
        reading: &Reading,
        e95_m: f64,
        verifier: Option<f64>,
        emergency: bool,
        input_lost: bool,
    ) -> RegisteredStep {
        let o = &reading.outcome;
        let refusal = o.refusal;
        let (e95_m, note) = if self.e95_gates {
            (e95_m, None)
        } else {
            (f64::INFINITY, Some(E95_NOT_TRUSTED))
        };
        let source = match (refusal, o.reference) {
            (None, Some(reference)) => Some(PoseSource::Registered {
                calibration_revision: self.revision,
                reference,
            }),
            _ => None,
        };
        let confidence = GraphicConfidence {
            frame: reading.frame,
            e95_m,
            identity_p: 1.0,
            verifier,
        };
        let input = GateInput {
            emergency,
            input_lost,
            source,
            confidence,
            identity_epoch: self.revision,
            stillness: None,
            not_registered: refusal,
        };
        RegisteredStep {
            output: self.gate.step(&input),
            e95_m,
            confidence,
            refusal,
            note,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::register::Outcome;
    use notele_core::gate::{CutReason, GateDecision};
    use notele_core::pose::registered::MatchCounts;

    fn reading(refusal: Option<RegistrationRefusal>, line: Option<f64>) -> Reading {
        Reading {
            frame: FrameId(3),
            outcome: Outcome {
                reference: Some(1),
                counts: MatchCounts::default(),
                fit: None,
                refusal,
                camera: None,
                matches: Vec::new(),
                patch_gains: Vec::new(),
                contrast: None,
                reacquire: false,
                seed: None,
            },
            verifier: VerifierScore::default(),
            line_score: line,
        }
    }

    /// Steps the gate `n` times on `r` with the shot's verifier rule
    /// `consensus_verifies` and a small e95; the last step's output.
    fn run(r: &Reading, consensus_verifies: bool, n: u32) -> GateOutput {
        let mut g = RegisteredGraphicGate {
            gate: Gate::new(GateThresholds::for_limit(0.0762)),
            revision: 9,
            e95_gates: true,
        };
        let mut out = None;
        for _ in 0..n {
            let v = r.verifier_for_gate(consensus_verifies);
            out = Some(g.step(r, 0.001, v, false, false).output);
        }
        out.unwrap()
    }

    #[test]
    fn with_the_shipped_rule_an_uncovered_accepted_frame_never_fades_in() {
        // D-083 round 2 (D3): the consensus does not verify.
        const { assert!(!CONSENSUS_VERIFIES) };
        let r = reading(None, None);
        assert_eq!(r.verifier_for_gate(CONSENSUS_VERIFIES), None);
        // 60 accepted frames with a tiny e95 and no line coverage: the zone
        // stays off (no verifier result, never a fade-in).
        let out = run(&r, CONSENSUS_VERIFIES, 60);
        assert!(out.alpha == 0.0, "{out:?}");
        // Where the line verifier has coverage and passes, it fades in.
        let out = run(&reading(None, Some(1.0)), CONSENSUS_VERIFIES, 60);
        assert!(out.alpha > 0.99, "{out:?}");
    }

    #[test]
    fn with_the_e95_rule_false_no_registered_graphic_fades_in_and_trusted_it_does() {
        // D-083 round 2: built fail-closed; true since T-REG passed.
        const { assert!(reg::REGISTERED_E95_GATES) };
        let r = reading(None, Some(1.0));
        let mut closed = RegisteredGraphicGate {
            gate: Gate::new(GateThresholds::for_limit(0.0762)),
            revision: 9,
            e95_gates: false,
        };
        let mut shipped = RegisteredGraphicGate {
            e95_gates: reg::REGISTERED_E95_GATES,
            ..closed.clone()
        };
        let (mut a, mut b) = (None, None);
        // A good sequence: accepted, the line verifier passing, a tiny e95.
        for _ in 0..60 {
            a = Some(closed.step(&r, 0.001, Some(1.0), false, false));
            b = Some(shipped.step(&r, 0.001, Some(1.0), false, false));
        }
        let (a, b) = (a.unwrap(), b.unwrap());
        assert_eq!(a.output.alpha, 0.0, "{a:?}");
        assert_eq!(a.e95_m, f64::INFINITY);
        assert_eq!(a.note, Some(E95_NOT_TRUSTED));
        assert!(b.output.alpha > 0.99, "{b:?}");
        assert_eq!((b.e95_m, b.note), (0.001, None));
    }

    #[test]
    fn the_consensus_rule_constructed_explicitly_still_verifies_an_uncovered_frame() {
        let out = run(&reading(None, None), true, 60);
        assert!(out.alpha > 0.99, "{out:?}");
    }

    #[test]
    fn the_consensus_verifies_only_an_accepted_frame_without_line_coverage() {
        assert_eq!(reading(None, None).verifier_for_gate(true), Some(1.0));
        assert_eq!(reading(None, None).verifier_for_gate(false), None);
        // The line verifier, where it has coverage, always decides.
        assert_eq!(reading(None, Some(0.6)).verifier_for_gate(true), Some(0.6));
        // A refused frame is never verified by the consensus.
        assert_eq!(
            reading(Some(RegistrationRefusal::Residual), None).verifier_for_gate(true),
            None
        );
    }

    #[test]
    fn the_shot_publishes_the_e95_of_the_covariance_used_not_the_fits_alone() {
        // Rayleigh's round-2 mutant A (`graphic_e95` reading the fit's
        // covariance instead of `covariance_used()`: fail-open on the live
        // gate). A hold-averaged reference with a large stored-patch sigma:
        // the published e95 is the one of the covariance used, well above
        // the fit's alone.
        use crate::register::tests::{
            HALF, Scene, all_paintable, camera, ground_at_centre, hold_mean, motion, venue, view,
        };
        use notele_core::field::SurfaceModel;
        use notele_core::gate::fixed::FloorE95Map;
        use notele_core::geometry::SurfacePoint;
        use notele_core::scene::{Anchor, GraphicId, Plane, Rgb709, Shape, Style};
        use notele_core::sport::LoadOptions;

        let scene = Scene::new(29);
        let base = camera(-1.5894, 28_600.0);
        let at = ground_at_centre(&base);
        let mut v = venue(&scene, &[(base.clone(), true)]);
        v.references[0].patch_mean = Some(hold_mean(1.0));
        // A small, flat floor map around the plate: the registration term
        // dominates the published e95.
        v.references[0].floor_e95 = Some(FloorE95Map {
            x0_m: at[0] - 10.0,
            y0_m: at[1] - 10.0,
            step_m: 1.0,
            nx: 21,
            ny: 21,
            e95_m: vec![0.002; 21 * 21],
        });
        let sport = SportDefinition::from_toml_str_with(
            "baseball.toml",
            include_str!("../../../../data/sports/baseball.toml"),
            &LoadOptions::preset("ncaa"),
        )
        .unwrap();
        let field = sport.field_model(SurfaceModel::Flat, 1);
        let shot = RegisteredShot::from_parts(v, sport, field, HALF).unwrap();
        let mut src = shot.source();
        let matte = all_paintable(HALF);
        let mut rng = notele_core::conformance::SplitMix64::new(11);
        let mut reading = None;
        for n in 0..2u32 {
            let m = motion(25.0 + f64::from(n), -10.0, 1e-4, 1.01);
            let luma = scene.frame(&base, &m, HALF, 2.0, &mut rng);
            let frame = FrameId(u64::from(n));
            reading = Some(shot.read(&mut src, frame, &luma, &view(&matte, HALF)));
        }
        let reading = reading.unwrap();
        assert_eq!(reading.outcome.refusal, None);
        let fit = reading.outcome.fit.clone().unwrap();
        let graphic = Graphic {
            wrong_limit_m: None,
            id: GraphicId(1),
            anchor: Anchor::Field {
                surface: SurfaceRef::Ground,
                origin: SurfacePoint::new(at[0], at[1]),
                heading_rad: 0.0,
            },
            plane: Plane::UnderForeground,
            shape: Shape::Area {
                vertices: vec![
                    SurfacePoint::new(-0.3, -0.3),
                    SurfacePoint::new(0.3, -0.3),
                    SurfacePoint::new(0.3, 0.3),
                    SurfacePoint::new(-0.3, 0.3),
                ],
                image: None,
            },
            style: Style {
                colour: Rgb709 {
                    r: 1.0,
                    g: 0.0,
                    b: 0.0,
                },
                opacity: 1.0,
                texture_through: 0.0,
                edge_px: 1.0,
            },
            taken: true,
            take_fade_frames: 0,
        };
        let published = shot.graphic_e95(&reading, &graphic);
        let used = shot.graphic_e95_with(&reading, &graphic, &fit.covariance_used().unwrap());
        let alone = shot.graphic_e95_with(&reading, &graphic, &fit.covariance);
        assert!(used.is_finite() && alone.is_finite(), "{used} {alone}");
        assert_eq!(
            published, used,
            "the published e95 is not the covariance used's (the fit's alone: {alone})"
        );
        assert!(
            used > 2.0 * alone,
            "the reference term barely moved the e95: used {used}, the fit's alone {alone}"
        );
    }

    #[test]
    fn a_refused_frame_cuts_its_graphic_as_not_registered() {
        let mut g = RegisteredGraphicGate {
            gate: Gate::new(GateThresholds::for_limit(0.0762)),
            revision: 9,
            e95_gates: true,
        };
        let s = g.step(
            &reading(Some(RegistrationRefusal::NccFloor), None),
            0.001,
            Some(1.0),
            false,
            false,
        );
        assert_eq!(
            s.output.decision,
            GateDecision::Cut(CutReason::NotRegistered)
        );
        assert_eq!(s.refusal, Some(RegistrationRefusal::NccFloor));
        let s = g.step(
            &reading(Some(RegistrationRefusal::MountShift), None),
            0.001,
            Some(1.0),
            false,
            false,
        );
        assert_eq!(s.output.decision, GateDecision::Cut(CutReason::CameraMoved));
        // An accepted frame with a finite, small e95 counts toward showing.
        let s = g.step(&reading(None, None), 0.001, Some(1.0), false, false);
        assert_eq!(s.output.decision, GateDecision::Good);
    }
}
