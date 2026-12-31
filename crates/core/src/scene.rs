//! The scene (SPEC §9, brief §2.6 "one engine"): every graphic is an object
//! anchored to the field, the screen or a tracked object, all in one scene.
//! A rule graphic such as a first-down line is an ordinary field-anchored
//! graphic whose parameters come from the sport definition and the game
//! state (SPEC §9.3); nothing here knows a sport.

use crate::field::{ArcBand, ArcError, OutlineBand, OutlineError, SurfaceRef};
use crate::geometry::{FieldVector, SurfacePoint};
use std::path::PathBuf;

/// Identifies a graphic within a show. Stable across scene revisions.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct GraphicId(pub u32);

/// Identifies an image a scene's graphics use (SPEC §9.1, §9.4). Stable
/// across scene revisions; the render keeps the loaded texture by this id.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ImageId(pub u32);

/// Largest image side the render accepts, texels (SPEC §9.4).
pub const MAX_IMAGE_SIDE: u32 = 4096;
/// Most images one channel's scene may name (SPEC §9.4).
pub const MAX_IMAGES_PER_CHANNEL: usize = 16;
/// Texture memory budget per channel, bytes (SPEC §9.4).
pub const MAX_IMAGE_TEXTURE_BYTES: u64 = 256 * 1024 * 1024;

/// One image a scene snapshot names (SPEC §9.4): where the render process
/// finds the PNG, the SHA-256 the file must have and the size it must
/// decode to. The render loads it once, off the frame path; a file that is
/// missing, fails the hash, exceeds the limits or carries colour metadata
/// other than sRGB/BT.709 (SPEC §6.2) leaves its graphics undrawn.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SceneImage {
    pub id: ImageId,
    /// Path on the render machine.
    pub path: PathBuf,
    /// SHA-256 of the file's bytes.
    pub sha256: [u8; 32],
    pub width: u32,
    pub height: u32,
}

/// An image fill on an [`Shape::Area`] (SPEC §9.1): the whole image covers
/// the local rectangle `x_min..x_max`, `y_min..y_max` (metres in the
/// anchor's frame); image column `u` runs along local `+x`, image row `v`
/// toward local `-y`, so it reads upright for a camera looking along local
/// `+y`. The polygon clips the image; outside the rectangle the image is
/// transparent. With an image the style colour is ignored (SPEC §11.2).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AreaImage {
    pub image: ImageId,
    pub x_min_m: f64,
    pub x_max_m: f64,
    pub y_min_m: f64,
    pub y_max_m: f64,
}

impl AreaImage {
    /// The rectangle is finite and non-empty.
    pub fn is_valid(&self) -> bool {
        [self.x_min_m, self.x_max_m, self.y_min_m, self.y_max_m]
            .iter()
            .all(|v| v.is_finite())
            && self.x_min_m < self.x_max_m
            && self.y_min_m < self.y_max_m
    }

    /// Image-normalised coordinates `(s, t)` of a local point: `s` runs
    /// `0..1` from `x_min` to `x_max`, `t` from `y_max` (top row) to
    /// `y_min`. Outside `0..1` the point is off the image.
    pub fn normalised(&self, local: SurfacePoint) -> (f64, f64) {
        (
            (local.x - self.x_min_m) / (self.x_max_m - self.x_min_m),
            (self.y_max_m - local.y) / (self.y_max_m - self.y_min_m),
        )
    }

    /// Texel coordinates of a local point for an image of `width` x
    /// `height` texels (SPEC §4.4 convention: texel `(i, j)` is centred on
    /// `(i + 0.5, j + 0.5)`).
    pub fn texel(&self, local: SurfacePoint, width: u32, height: u32) -> (f64, f64) {
        let (s, t) = self.normalised(local);
        (s * f64::from(width), t * f64::from(height))
    }
}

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
    /// On a field surface (SPEC §9.1): draped on the ground, or flat on a
    /// surface plane. Shape coordinates are metres in a local frame at
    /// `origin`, rotated by `heading_rad`. On the ground `origin` is field
    /// `(x, y)` and the heading turns about `+z` (zero = local `+x` along
    /// field `+x`); on a plane `origin` is the plane's `(u, v)` and the
    /// heading turns within the plane (zero = local `+x` along `u`), seen
    /// from its visible side.
    Field {
        origin: SurfacePoint,
        heading_rad: f64,
        surface: SurfaceRef,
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
/// Stripes, areas, arcs and outlines exist; further shapes arrive as new
/// variants, not new code paths.
#[derive(Clone, Debug, PartialEq)]
pub enum Shape {
    /// A stripe of constant width on the surface from `a` to `b`.
    Stripe {
        a: SurfacePoint,
        b: SurfacePoint,
        width_m: f64,
    },
    /// A filled polygon on the surface, counter-clockwise from above,
    /// optionally filled with an image (SPEC §9.1).
    Area {
        vertices: Vec<SurfacePoint>,
        image: Option<AreaImage>,
    },
    /// A circular band in anchor-local coordinates (SPEC §9.1); the sweep may be negative.
    Arc {
        centre: SurfacePoint,
        radius_m: f64,
        start_rad: f64,
        sweep_rad: f64,
        width_m: f64,
    },
    /// A closed polygon drawn as a band of constant width centred on its
    /// edges, mitre joins with a bevel past 4 half widths (SPEC §9.1;
    /// [`OutlineBand`]). One graphic: gated as one, never partly.
    Outline {
        vertices: Vec<SurfacePoint>,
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

    /// The outline as an [`OutlineBand`], `None` for other shapes.
    pub fn outline_band(&self) -> Option<Result<OutlineBand, OutlineError>> {
        match self {
            Shape::Outline { vertices, width_m } => Some(OutlineBand::new(vertices, *width_m)),
            _ => None,
        }
    }

    /// The image fill of an area, `None` for other shapes and plain areas.
    pub fn image(&self) -> Option<&AreaImage> {
        match self {
            Shape::Area { image, .. } => image.as_ref(),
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
    /// This graphic's own wrong-graphic limit, metres (SPEC §8.4): never
    /// above the sport's (the loaders refuse a larger one), and the gate
    /// uses the smaller of the two. `None` = the sport's.
    pub wrong_limit_m: Option<f64>,
}

impl Graphic {
    /// The surface a field-anchored graphic lies on; `None` for screen and
    /// tracked anchors.
    pub fn surface(&self) -> Option<SurfaceRef> {
        match self.anchor {
            Anchor::Field { surface, .. } => Some(surface),
            _ => None,
        }
    }

    /// Why this graphic does not lie inside `plane`'s extent (its whole
    /// footprint: a stripe's corners, an area's vertices, an arc band's
    /// bounds, an outline band's loops); `None` when it does (SPEC §9.3.1).
    /// The renderer refuses a plane graphic whose plane it is drawn on says
    /// it leaves it (review B3).
    pub fn plane_extent_error(&self, plane: &crate::field::SurfacePlane) -> Option<String> {
        crate::sport::planes::extent_error(self, plane)
    }

    /// The limit the gate judges this graphic against: the smaller of its
    /// own and the sport's `sport_limit_m` (SPEC §8.4).
    pub fn effective_limit_m(&self, sport_limit_m: f64) -> f64 {
        self.wrong_limit_m
            .map_or(sport_limit_m, |w| w.min(sport_limit_m))
    }
}

/// A complete, versioned scene for one channel (SPEC §9.4, §13.3). The
/// control process publishes a new snapshot on every change; the render
/// process applies it on a frame boundary.
#[derive(Clone, Debug, PartialEq)]
pub struct SceneSnapshot {
    /// Monotonic per show; the render process ignores older revisions.
    pub revision: u64,
    pub graphics: Vec<Graphic>,
    /// The images the graphics' fills refer to (SPEC §9.4).
    pub images: Vec<SceneImage>,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fill() -> AreaImage {
        AreaImage {
            image: ImageId(7),
            x_min_m: 1.0,
            x_max_m: 4.0,
            y_min_m: -2.0,
            y_max_m: 0.0,
        }
    }

    #[test]
    fn area_image_validity_needs_a_finite_non_empty_rectangle() {
        assert!(fill().is_valid());
        for bad in [
            AreaImage {
                x_max_m: 1.0,
                ..fill()
            },
            AreaImage {
                y_min_m: 0.0,
                ..fill()
            },
            AreaImage {
                x_min_m: f64::NAN,
                ..fill()
            },
            AreaImage {
                y_max_m: f64::INFINITY,
                ..fill()
            },
        ] {
            assert!(!bad.is_valid(), "{bad:?}");
        }
    }

    /// Image column `u` runs along local `+x`, row `v` toward local `-y`
    /// (SPEC §9.1): the top-left texel sits at `(x_min, y_max)`.
    #[test]
    fn area_image_maps_local_metres_to_texels_upright() {
        let f = fill();
        let (w, h) = (300, 100);
        assert_eq!(f.texel(SurfacePoint::new(1.0, 0.0), w, h), (0.0, 0.0));
        assert_eq!(f.texel(SurfacePoint::new(4.0, -2.0), w, h), (300.0, 100.0));
        let (s, t) = f.normalised(SurfacePoint::new(2.5, -1.0));
        assert!((s - 0.5).abs() < 1e-12 && (t - 0.5).abs() < 1e-12);
        // Off the rectangle: outside 0..1, never clamped.
        let (s, t) = f.normalised(SurfacePoint::new(0.0, 1.0));
        assert!(s < 0.0 && t < 0.0);
    }

    #[test]
    fn shape_image_is_the_area_fill_only() {
        let area = Shape::Area {
            vertices: vec![
                SurfacePoint::new(1.0, -2.0),
                SurfacePoint::new(4.0, -2.0),
                SurfacePoint::new(4.0, 0.0),
                SurfacePoint::new(1.0, 0.0),
            ],
            image: Some(fill()),
        };
        assert_eq!(area.image().map(|i| i.image), Some(ImageId(7)));
        let plain = Shape::Area {
            vertices: Vec::new(),
            image: None,
        };
        assert!(plain.image().is_none());
        let stripe = Shape::Stripe {
            a: SurfacePoint::new(0.0, 0.0),
            b: SurfacePoint::new(1.0, 0.0),
            width_m: 0.1,
        };
        assert!(stripe.image().is_none());
    }

    #[test]
    fn scene_image_limits_are_the_spec_values() {
        // SPEC §9.4: at most 4096 x 4096, 16 images and 256 MiB per channel.
        assert_eq!(MAX_IMAGE_SIDE, 4096);
        assert_eq!(MAX_IMAGES_PER_CHANNEL, 16);
        assert_eq!(MAX_IMAGE_TEXTURE_BYTES, 256 * 1024 * 1024);
        let im = SceneImage {
            id: ImageId(1),
            path: PathBuf::from("/show/logo.png"),
            sha256: [0; 32],
            width: 256,
            height: 128,
        };
        assert_eq!(im.id, ImageId(1));
        assert!(im.width <= MAX_IMAGE_SIDE && im.height <= MAX_IMAGE_SIDE);
    }
}
