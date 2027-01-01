//! `notele-core`: the shared types of `docs/SPEC.md` (brief §2.7, "one
//! coordinate convention") and the maths that belongs to them.
//!
//! Implemented (card M1-02, SPEC §4): the one [`camera::Projection`]
//! implementation (field -> camera -> distorted pixels and back), mount
//! attitude composition, the Brown-Conrady lens model with its Newton
//! inverse, lens-profile interpolation in `ln(focal)`, the flat, crown and
//! survey-grid surfaces with ray intersection, and the T-CONV maths checks
//! ([`conformance`]). Implemented (card M1-03, SPEC §9.3): [`sport`] loads,
//! validates and evaluates sport-data files into markings, derived values
//! and rule graphics. Everything else here is still TYPES AND SIGNATURES
//! ONLY: no solver, filter, gate or scene logic exists yet and those types
//! are not working features (`docs/PLAN.md` M1-04 onward).
//!
//! Normative source: `docs/SPEC.md` §4 (coordinates, lens, pose), §5 (time and
//! latency), §6 (video format), §7 and §8 (pose estimates, confidence and
//! gating), §9 (scene). Field names and units are normative here; behaviour is
//! normative in the SPEC. If the two disagree, that is a bug in one of them:
//! fix both in the same pull request.
//!
//! Conventions used throughout:
//! - lengths in metres (`_m`), angles in radians (`_rad`), image positions in
//!   pixels (`_px`), time in frames or monotonic nanoseconds (`_ns`);
//! - CPU geometry in `f64`; the GPU gets `f32` only at the upload boundary
//!   (SPEC §4.8);
//! - this crate's public interface names no third-party type (SPEC §16): the
//!   one third-party crate it uses, `toml`, stays inside the sport-data
//!   loader behind private types (T-CRATES checks this).

pub mod camera;
pub mod confidence;
pub mod conformance;
pub mod field;
pub mod gate;
pub mod geometry;
pub mod hash;
pub mod pose;
pub mod scene;
pub mod sport;
pub mod time;
pub mod tracking;
pub mod venue;
pub mod video;

/// Identifies one camera channel (one camera feed through one video core,
/// SPEC §3.6). Stable for a show; used in every per-channel message.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ChannelId(pub u16);

/// Identifies one physical camera position in a venue (SPEC §4.5). A channel
/// carries exactly one camera at a time.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct CameraId(pub String);

#[cfg(test)]
mod tests {
    #[test]
    fn crate_identity() {
        assert_eq!(env!("CARGO_PKG_NAME"), "notele-core");
    }
}
