//! `notele-core`: the shared types of `docs/SPEC.md` (brief §2.7, "one
//! coordinate convention").
//!
//! TYPES AND SIGNATURES ONLY. Card P0-D fixed these types and their meaning;
//! no projection, solver, filter or interpolation logic exists here yet and
//! nothing in this crate is a working feature. The maths lands in Phase 1
//! cards (`docs/PLAN.md`, M1-02 onward), behind the trait signatures declared
//! here.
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
//! - this crate has no third-party dependencies, so its types never leak a
//!   maths library into another crate's public interface (SPEC §16).

pub mod camera;
pub mod field;
pub mod gate;
pub mod geometry;
pub mod scene;
pub mod time;
pub mod tracking;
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
