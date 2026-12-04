//! The scene (SPEC §9, brief §2.6 "one engine"): every graphic is an object
//! anchored to the field, the screen or a tracked object, all in one scene.
//! A rule graphic such as a first-down line is an ordinary field-anchored
//! graphic whose parameters come from the sport definition and the game
//! state (SPEC §9.3); nothing here knows a sport.

use crate::field::{ArcBand, ArcError};
use crate::geometry::{FieldVector, SurfacePoint};

/// Identifies a graphic within a show. Stable across scene revisions.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct GraphicId(pub u32);

/// Identifies a tracked object (Phase 3: players, ball). Declared now so the
/// anchor model is complete; no tracker produces one in Phase 1.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct TrackId(pub u64);

/// A position on the screen as a fraction of the active raster: `(0, 0)` is
/// the top-left corner, `(1, 1)` the bottom-right. Resolution-independent.
#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub struct ScreenPoint {
    pub x: f64,
    pub y: f64,
}

/// What a graphic is attached to (SPEC §9.1).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Anchor {
    /// Draped on the playing surface. Shape coordinates are metres in a
    /// local frame at `origin`, rotated by `heading_rad` about `+z` (zero =
    /// local `+x` along field `+x`).
    Field {
        origin: SurfacePoint,
        heading_rad: f64,
    },
    /// Fixed on the screen. Shape coordinates are fractions of the raster
    /// relative to `origin`.
    Screen { origin: ScreenPoint },
    /// Follows a tracked object, offset in field metres (Phase 3).
    Tracked { track: TrackId, offset: FieldVector },
}

/// Where a graphic sits relative to the foreground (SPEC §9.1, §10).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Plane {
    /// Under players and officials: multiplied by the occlusion matte.
    UnderForeground,
    /// Over everything: not matted.
    OverAll,
}

/// A graphics colour as gamma-encoded BT.709 R'G'B', each `0.0..=1.0`
/// full scale (SPEC §6.2). Converted to Y'CbCr once, in the render process.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rgb709 {
    pub r: f32,
    pub g: f32,
    pub b: f32,
}

/// The geometry of a graphic in its anchor's local coordinates (SPEC §9.1).
/// Stripes, areas and arcs exist; further shapes arrive as new variants, not
/// new code paths.
#[derive(Clone, Debug, PartialEq)]
pub enum Shape {
    /// A stripe of constant width on the surface from `a` to `b`.
    Stripe {
        a: SurfacePoint,
        b: SurfacePoint,
        width_m: f64,
    },
    /// A filled polygon on the surface, counter-clockwise from above.
    Area { vertices: Vec<SurfacePoint> },
    /// A circular band in anchor-local coordinates (SPEC §9.1); the sweep may be negative.
    Arc {
        centre: SurfacePoint,
        radius_m: f64,
        start_rad: f64,
        sweep_rad: f64,
        width_m: f64,
    },
}

impl Shape {
    /// The arc as an [`ArcBand`], `None` for other shapes.
    pub fn arc_band(&self) -> Option<Result<ArcBand, ArcError>> {
        match self {
            Shape::Arc {
                centre,
                radius_m,
                start_rad,
                sweep_rad,
                width_m,
            } => Some(ArcBand::new(
                *centre, *radius_m, *start_rad, *sweep_rad, *width_m,
            )),
            _ => None,
        }
    }
}

/// How a graphic is drawn (SPEC §11.2).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Style {
    pub colour: Rgb709,
    /// Peak opacity, `0.0..=1.0`, before matte, gate and fades.
    pub opacity: f32,
    /// How much of the video's local luma texture shows through the fill,
    /// `0.0` (flat colour) to `1.0` (SPEC §11.2).
    pub texture_through: f32,
    /// Width of the anti-aliased edge ramp, pixels.
    pub edge_px: f32,
}

/// One graphic in the scene (SPEC §9.1).
#[derive(Clone, Debug, PartialEq)]
pub struct Graphic {
    pub id: GraphicId,
    pub anchor: Anchor,
    pub plane: Plane,
    pub shape: Shape,
    pub style: Style,
    /// Operator take state: `true` after "take", `false` after "out". The
    /// confidence gate can still hide a taken graphic (SPEC §8.4).
    pub taken: bool,
    /// Length of the operator's take/out fade, frames.
    pub take_fade_frames: u32,
}

/// A complete, versioned scene for one channel (SPEC §9.4, §13.3). The
/// control process publishes a new snapshot on every change; the render
/// process applies it on a frame boundary.
#[derive(Clone, Debug, PartialEq)]
pub struct SceneSnapshot {
    /// Monotonic per show; the render process ignores older revisions.
    pub revision: u64,
    pub graphics: Vec<Graphic>,
}
