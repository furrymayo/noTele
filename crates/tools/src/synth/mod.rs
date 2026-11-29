//! `notele-tools synth`: the synthetic clip generator (docs/PLAN.md M1-04;
//! docs/SPEC.md §4, §6, §9). Skeleton only at this commit: the scene,
//! coverage, raster and colour modules exist; the writers, measurement and
//! verification follow in the next commits (TODO(docs/SPEC.md) is tracked
//! by card M1-04).

pub mod colour;
pub mod coverage;
pub mod hash;
pub mod raster;
pub mod mov;
pub mod shot;
pub mod truth;

pub fn main(_args: &[String]) -> Result<bool, String> {
    Err("synth: output and verification are not wired yet (card M1-04 in progress)".into())
}
