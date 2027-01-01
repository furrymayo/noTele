//! Wire encodings of the scene and gate types (SPEC §9.1, §9.4, §8.4,
//! §13.3) and the two messages that carry them between control and render:
//! `SceneSnapshot` and `GateThresholds` (control -> render,
//! [`crate::MsgKind::SCENE_SNAPSHOT`], [`crate::MsgKind::GATE_THRESHOLDS`])
//! and [`GateReport`] (render -> control, [`crate::MsgKind::GATE_STATUS`]).
//!
//! Added by card M5-10, the first sender of a snapshot; the render (M4-04)
//! decodes with the same code. Every encoding follows [`crate::wire`]'s
//! rules: structs are their fields in declaration order, enums a `u8` tag
//! then the fields, sequences a `u32` count. Tags are fixed here:
//!
//! | type | tags |
//! |---|---|
//! | `Anchor` | 0 `Field`, 1 `Screen`, 2 `Tracked` |
//! | `SurfaceRef` | 0 `Ground`, 1 `Plane` (then the plane id as a string) |
//! | `Plane` | 0 `UnderForeground`, 1 `OverAll` |
//! | `Shape` | 0 `Stripe`, 1 `Area`, 2 `Arc`, 3 `Outline` |
//! | `CutReason` | 0 `ErrorTooLarge`, 1 `IdentityUncertain`, 2 `VerifierFailed`, 3 `PredictionTooLong`, 4 `NoPose`, 5 `InputLost`, 6 `Emergency`, 7 `CameraMoved`, 8 `NotRegistered` |
//! | `GateState` | 0 `Off`, 1 `FadingIn`, 2 `On`, 3 `FadingOut`, 4 `Cut` |
//!
//! A `SceneImage` path travels as a UTF-8 string: the control process
//! refuses a show whose image path is not UTF-8 (SPEC §9.4 paths are on the
//! render machine, written by the operator). A new variant in any of these
//! enums is a `PROTOCOL_VERSION` bump (D-033). Card MB-01 (protocol 4) added
//! `Anchor::Field`'s surface (after the heading), `Shape::Outline` and
//! `Graphic::wrong_limit_m` (an option after `take_fade_frames`). Card
//! MB-04r (protocol 5) added `CutReason::NotRegistered` (tag 8).

use notele_core::field::{PlaneId, SurfaceRef};
use notele_core::gate::{CutReason, GateState, GateThresholds, GraphicConfidence};
use notele_core::geometry::{FieldVector, SurfacePoint};
use notele_core::scene::{
    Anchor, AreaImage, Graphic, GraphicId, ImageId, Plane, Rgb709, SceneImage, SceneSnapshot,
    ScreenPoint, Shape, Style, TrackId,
};
use notele_core::time::FrameId;
use std::path::PathBuf;

use crate::wire::{Reader, Wire, WireError, Writer};

macro_rules! newtype {
    ($t:ty, $inner:ty) => {
        impl Wire for $t {
            fn encode(&self, w: &mut Writer) {
                self.0.encode(w);
            }
            fn decode(r: &mut Reader<'_>) -> Result<Self, WireError> {
                Ok(Self(<$inner>::decode(r)?))
            }
            const MIN_BYTES: usize = <$inner as Wire>::MIN_BYTES;
        }
    };
}
newtype!(GraphicId, u32);
newtype!(ImageId, u32);
newtype!(TrackId, u64);

impl Wire for SurfacePoint {
    fn encode(&self, w: &mut Writer) {
        w.f64(self.x).f64(self.y);
    }
    fn decode(r: &mut Reader<'_>) -> Result<Self, WireError> {
        Ok(SurfacePoint::new(r.f64()?, r.f64()?))
    }
    const MIN_BYTES: usize = 16;
}

impl Wire for FieldVector {
    fn encode(&self, w: &mut Writer) {
        w.f64(self.x).f64(self.y).f64(self.z);
    }
    fn decode(r: &mut Reader<'_>) -> Result<Self, WireError> {
        Ok(FieldVector {
            x: r.f64()?,
            y: r.f64()?,
            z: r.f64()?,
        })
    }
    const MIN_BYTES: usize = 24;
}

impl Wire for ScreenPoint {
    fn encode(&self, w: &mut Writer) {
        w.f64(self.x).f64(self.y);
    }
    fn decode(r: &mut Reader<'_>) -> Result<Self, WireError> {
        Ok(ScreenPoint {
            x: r.f64()?,
            y: r.f64()?,
        })
    }
    const MIN_BYTES: usize = 16;
}

impl Wire for SurfaceRef {
    fn encode(&self, w: &mut Writer) {
        match self {
            SurfaceRef::Ground => {
                w.u8(0);
            }
            SurfaceRef::Plane(id) => {
                w.u8(1).str(id.as_str());
            }
        }
    }
    fn decode(r: &mut Reader<'_>) -> Result<Self, WireError> {
        match r.u8()? {
            0 => Ok(SurfaceRef::Ground),
            1 => {
                let s = r.string()?;
                PlaneId::new(&s)
                    .map(SurfaceRef::Plane)
                    .ok_or(WireError::BadTag {
                        what: "plane id",
                        tag: s.len().min(255) as u8,
                    })
            }
            tag => Err(WireError::BadTag {
                what: "surface",
                tag,
            }),
        }
    }
}

impl Wire for Anchor {
    fn encode(&self, w: &mut Writer) {
        match self {
            Anchor::Field {
                origin,
                heading_rad,
                surface,
            } => {
                w.u8(0).put(origin).f64(*heading_rad).put(surface);
            }
            Anchor::Screen { origin } => {
                w.u8(1).put(origin);
            }
            Anchor::Tracked { track, offset } => {
                w.u8(2).put(track).put(offset);
            }
        }
    }
    fn decode(r: &mut Reader<'_>) -> Result<Self, WireError> {
        match r.u8()? {
            0 => Ok(Anchor::Field {
                origin: r.get()?,
                heading_rad: r.f64()?,
                surface: r.get()?,
            }),
            1 => Ok(Anchor::Screen { origin: r.get()? }),
            2 => Ok(Anchor::Tracked {
                track: r.get()?,
                offset: r.get()?,
            }),
            tag => Err(WireError::BadTag {
                what: "anchor",
                tag,
            }),
        }
    }
    const MIN_BYTES: usize = 17;
}

impl Wire for Plane {
    fn encode(&self, w: &mut Writer) {
        w.u8(match self {
            Plane::UnderForeground => 0,
            Plane::OverAll => 1,
        });
    }
    fn decode(r: &mut Reader<'_>) -> Result<Self, WireError> {
        match r.u8()? {
            0 => Ok(Plane::UnderForeground),
            1 => Ok(Plane::OverAll),
            tag => Err(WireError::BadTag { what: "plane", tag }),
        }
    }
}

impl Wire for Rgb709 {
    fn encode(&self, w: &mut Writer) {
        w.f32(self.r).f32(self.g).f32(self.b);
    }
    fn decode(r: &mut Reader<'_>) -> Result<Self, WireError> {
        Ok(Rgb709 {
            r: r.f32()?,
            g: r.f32()?,
            b: r.f32()?,
        })
    }
    const MIN_BYTES: usize = 12;
}

impl Wire for AreaImage {
    fn encode(&self, w: &mut Writer) {
        w.put(&self.image)
            .f64(self.x_min_m)
            .f64(self.x_max_m)
            .f64(self.y_min_m)
            .f64(self.y_max_m);
    }
    fn decode(r: &mut Reader<'_>) -> Result<Self, WireError> {
        Ok(AreaImage {
            image: r.get()?,
            x_min_m: r.f64()?,
            x_max_m: r.f64()?,
            y_min_m: r.f64()?,
            y_max_m: r.f64()?,
        })
    }
    const MIN_BYTES: usize = 36;
}

impl Wire for Shape {
    fn encode(&self, w: &mut Writer) {
        match self {
            Shape::Stripe { a, b, width_m } => {
                w.u8(0).put(a).put(b).f64(*width_m);
            }
            Shape::Area { vertices, image } => {
                w.u8(1).put(vertices).put(image);
            }
            Shape::Arc {
                centre,
                radius_m,
                start_rad,
                sweep_rad,
                width_m,
            } => {
                w.u8(2)
                    .put(centre)
                    .f64(*radius_m)
                    .f64(*start_rad)
                    .f64(*sweep_rad)
                    .f64(*width_m);
            }
            Shape::Outline { vertices, width_m } => {
                w.u8(3).put(vertices).f64(*width_m);
            }
        }
    }
    fn decode(r: &mut Reader<'_>) -> Result<Self, WireError> {
        match r.u8()? {
            0 => Ok(Shape::Stripe {
                a: r.get()?,
                b: r.get()?,
                width_m: r.f64()?,
            }),
            1 => Ok(Shape::Area {
                vertices: r.get()?,
                image: r.get()?,
            }),
            2 => Ok(Shape::Arc {
                centre: r.get()?,
                radius_m: r.f64()?,
                start_rad: r.f64()?,
                sweep_rad: r.f64()?,
                width_m: r.f64()?,
            }),
            3 => Ok(Shape::Outline {
                vertices: r.get()?,
                width_m: r.f64()?,
            }),
            tag => Err(WireError::BadTag { what: "shape", tag }),
        }
    }
    const MIN_BYTES: usize = 6;
}

impl Wire for Style {
    fn encode(&self, w: &mut Writer) {
        w.put(&self.colour)
            .f32(self.opacity)
            .f32(self.texture_through)
            .f32(self.edge_px);
    }
    fn decode(r: &mut Reader<'_>) -> Result<Self, WireError> {
        Ok(Style {
            colour: r.get()?,
            opacity: r.f32()?,
            texture_through: r.f32()?,
            edge_px: r.f32()?,
        })
    }
    const MIN_BYTES: usize = 24;
}

impl Wire for Graphic {
    fn encode(&self, w: &mut Writer) {
        w.put(&self.id)
            .put(&self.anchor)
            .put(&self.plane)
            .put(&self.shape)
            .put(&self.style)
            .bool(self.taken)
            .u32(self.take_fade_frames)
            .put(&self.wrong_limit_m);
    }
    fn decode(r: &mut Reader<'_>) -> Result<Self, WireError> {
        Ok(Graphic {
            id: r.get()?,
            anchor: r.get()?,
            plane: r.get()?,
            shape: r.get()?,
            style: r.get()?,
            taken: r.bool()?,
            take_fade_frames: r.u32()?,
            wrong_limit_m: r.get()?,
        })
    }
    const MIN_BYTES: usize = 4 + 17 + 1 + 6 + 24 + 1 + 4 + 1;
}

impl Wire for SceneImage {
    fn encode(&self, w: &mut Writer) {
        // Non-UTF-8 paths cannot be encoded; the control process refuses them
        // before a snapshot is built (module docs), so this lossy conversion
        // never changes a path in practice.
        w.put(&self.id)
            .str(&self.path.to_string_lossy())
            .bytes(&self.sha256)
            .u32(self.width)
            .u32(self.height);
    }
    fn decode(r: &mut Reader<'_>) -> Result<Self, WireError> {
        let id = r.get()?;
        let path = PathBuf::from(r.string()?);
        let digest = r.bytes()?;
        let mut sha256 = [0u8; 32];
        if digest.len() != 32 {
            return Err(WireError::BadTag {
                what: "sha256 length",
                tag: digest.len().min(255) as u8,
            });
        }
        sha256.copy_from_slice(digest);
        Ok(SceneImage {
            id,
            path,
            sha256,
            width: r.u32()?,
            height: r.u32()?,
        })
    }
    const MIN_BYTES: usize = 4 + 4 + 4 + 4 + 4;
}

impl Wire for SceneSnapshot {
    fn encode(&self, w: &mut Writer) {
        w.u64(self.revision).put(&self.graphics).put(&self.images);
    }
    fn decode(r: &mut Reader<'_>) -> Result<Self, WireError> {
        Ok(SceneSnapshot {
            revision: r.u64()?,
            graphics: r.get()?,
            images: r.get()?,
        })
    }
    const MIN_BYTES: usize = 16;
}

impl Wire for GateThresholds {
    fn encode(&self, w: &mut Writer) {
        w.f64(self.show_e95_m)
            .f64(self.fade_e95_m)
            .f64(self.cut_e95_m)
            .f64(self.min_identity_p)
            .f64(self.min_verifier)
            .f64(self.unverified_e95_m)
            .u32(self.reshow_frames)
            .u32(self.fade_in_frames)
            .u32(self.fade_out_frames)
            .u32(self.max_prediction_frames);
    }
    fn decode(r: &mut Reader<'_>) -> Result<Self, WireError> {
        Ok(GateThresholds {
            show_e95_m: r.f64()?,
            fade_e95_m: r.f64()?,
            cut_e95_m: r.f64()?,
            min_identity_p: r.f64()?,
            min_verifier: r.f64()?,
            unverified_e95_m: r.f64()?,
            reshow_frames: r.u32()?,
            fade_in_frames: r.u32()?,
            fade_out_frames: r.u32()?,
            max_prediction_frames: r.u32()?,
        })
    }
    const MIN_BYTES: usize = 6 * 8 + 4 * 4;
}

impl Wire for CutReason {
    fn encode(&self, w: &mut Writer) {
        w.u8(match self {
            CutReason::ErrorTooLarge => 0,
            CutReason::IdentityUncertain => 1,
            CutReason::VerifierFailed => 2,
            CutReason::PredictionTooLong => 3,
            CutReason::NoPose => 4,
            CutReason::InputLost => 5,
            CutReason::Emergency => 6,
            CutReason::CameraMoved => 7,
            CutReason::NotRegistered => 8,
        });
    }
    fn decode(r: &mut Reader<'_>) -> Result<Self, WireError> {
        Ok(match r.u8()? {
            0 => CutReason::ErrorTooLarge,
            1 => CutReason::IdentityUncertain,
            2 => CutReason::VerifierFailed,
            3 => CutReason::PredictionTooLong,
            4 => CutReason::NoPose,
            5 => CutReason::InputLost,
            6 => CutReason::Emergency,
            7 => CutReason::CameraMoved,
            8 => CutReason::NotRegistered,
            tag => {
                return Err(WireError::BadTag {
                    what: "cut reason",
                    tag,
                });
            }
        })
    }
}

impl Wire for GateState {
    fn encode(&self, w: &mut Writer) {
        match self {
            GateState::Off { good_frames } => {
                w.u8(0).u32(*good_frames);
            }
            GateState::FadingIn { step } => {
                w.u8(1).u32(*step);
            }
            GateState::On => {
                w.u8(2);
            }
            GateState::FadingOut { step } => {
                w.u8(3).u32(*step);
            }
            GateState::Cut { reason } => {
                w.u8(4).put(reason);
            }
        }
    }
    fn decode(r: &mut Reader<'_>) -> Result<Self, WireError> {
        Ok(match r.u8()? {
            0 => GateState::Off {
                good_frames: r.u32()?,
            },
            1 => GateState::FadingIn { step: r.u32()? },
            2 => GateState::On,
            3 => GateState::FadingOut { step: r.u32()? },
            4 => GateState::Cut { reason: r.get()? },
            tag => {
                return Err(WireError::BadTag {
                    what: "gate state",
                    tag,
                });
            }
        })
    }
}

impl Wire for GraphicConfidence {
    fn encode(&self, w: &mut Writer) {
        w.put(&self.frame)
            .f64(self.e95_m)
            .f64(self.identity_p)
            .put(&self.verifier);
    }
    fn decode(r: &mut Reader<'_>) -> Result<Self, WireError> {
        Ok(GraphicConfidence {
            frame: r.get()?,
            e95_m: r.f64()?,
            identity_p: r.f64()?,
            verifier: r.get()?,
        })
    }
    const MIN_BYTES: usize = 8 + 8 + 8 + 1;
}

/// The load state of a graphic's image fill (SPEC §9.4), reported by the
/// render with the gate so control can show it and alarm on a refusal.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ImageLoad {
    /// The graphic has no image fill.
    NoImage,
    /// Named by the snapshot, not loaded yet: the graphic is not drawn.
    Loading,
    Loaded,
    /// Failed to load, failed its hash or exceeded the limits: the graphic
    /// stays undrawn and control raises an alarm.
    Refused,
}

impl Wire for ImageLoad {
    fn encode(&self, w: &mut Writer) {
        w.u8(match self {
            ImageLoad::NoImage => 0,
            ImageLoad::Loading => 1,
            ImageLoad::Loaded => 2,
            ImageLoad::Refused => 3,
        });
    }
    fn decode(r: &mut Reader<'_>) -> Result<Self, WireError> {
        Ok(match r.u8()? {
            0 => ImageLoad::NoImage,
            1 => ImageLoad::Loading,
            2 => ImageLoad::Loaded,
            3 => ImageLoad::Refused,
            tag => {
                return Err(WireError::BadTag {
                    what: "image load",
                    tag,
                });
            }
        })
    }
    const MIN_BYTES: usize = 1;
}

/// One graphic's gate as the render reports it (SPEC §13.3 "render ->
/// control: gate states and `GraphicConfidence`, on change and at 10 Hz").
#[derive(Clone, Debug, PartialEq)]
pub struct GraphicGate {
    pub id: GraphicId,
    pub state: GateState,
    /// `None` when the render has no confidence for this graphic yet, or the
    /// graphic is screen-anchored (no field error).
    pub confidence: Option<GraphicConfidence>,
    pub image: ImageLoad,
}

impl Wire for GraphicGate {
    fn encode(&self, w: &mut Writer) {
        w.put(&self.id)
            .put(&self.state)
            .put(&self.confidence)
            .put(&self.image);
    }
    fn decode(r: &mut Reader<'_>) -> Result<Self, WireError> {
        Ok(GraphicGate {
            id: r.get()?,
            state: r.get()?,
            confidence: r.get()?,
            image: r.get()?,
        })
    }
    const MIN_BYTES: usize = 4 + 1 + 1 + 1;
}

/// The render's report to control ([`crate::MsgKind::GATE_STATUS`], newest
/// wins): which scene revision it is drawing, the last frame it rendered,
/// and every graphic's gate.
#[derive(Clone, Debug, PartialEq)]
pub struct GateReport {
    /// The snapshot revision the render applied last.
    pub scene_revision: u64,
    /// The last frame the render committed a layer for.
    pub frame: FrameId,
    pub graphics: Vec<GraphicGate>,
}

impl Wire for GateReport {
    fn encode(&self, w: &mut Writer) {
        w.u64(self.scene_revision)
            .put(&self.frame)
            .put(&self.graphics);
    }
    fn decode(r: &mut Reader<'_>) -> Result<Self, WireError> {
        Ok(GateReport {
            scene_revision: r.u64()?,
            frame: r.get()?,
            graphics: r.get()?,
        })
    }
    const MIN_BYTES: usize = 8 + 8 + 4;
}

/// The render's frame counters since it started
/// ([`crate::MsgKind::RENDER_HEALTH`], newest wins; card t_18ac951a).
/// Control differences two reports to get the missed rate over a window:
/// the share of frames that went out without the render's layer, so without
/// graphics: captured frames (taken + not taken) minus those published by
/// their deadline (committed). The same counters are in the render's status
/// block (counters 0, 1, 2, 3, 7 and 8).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RenderHealth {
    /// Frames the render took from the frame ring (one record each).
    pub frames_taken: u64,
    /// Frames captured while the render was busy (never taken; out clean).
    pub frames_not_taken: u64,
    /// Taken frames whose layer was published by its deadline (the only
    /// frames that go out with graphics).
    pub frames_committed: u64,
    /// Taken frames whose layer missed the deadline.
    pub frames_late: u64,
    /// Taken frames held clean by the degraded state (graphics off).
    pub frames_degraded: u64,
    /// Times the render entered degraded.
    pub degraded_entries: u64,
}

impl Wire for RenderHealth {
    fn encode(&self, w: &mut Writer) {
        w.u64(self.frames_taken)
            .u64(self.frames_not_taken)
            .u64(self.frames_committed)
            .u64(self.frames_late)
            .u64(self.frames_degraded)
            .u64(self.degraded_entries);
    }
    fn decode(r: &mut Reader<'_>) -> Result<Self, WireError> {
        Ok(RenderHealth {
            frames_taken: r.u64()?,
            frames_not_taken: r.u64()?,
            frames_committed: r.u64()?,
            frames_late: r.u64()?,
            frames_degraded: r.u64()?,
            degraded_entries: r.u64()?,
        })
    }
    const MIN_BYTES: usize = 6 * 8;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wire::{from_slice, to_vec};

    fn snapshot() -> SceneSnapshot {
        SceneSnapshot {
            revision: 7,
            graphics: vec![
                Graphic {
                    wrong_limit_m: None,
                    id: GraphicId(1001),
                    anchor: Anchor::Field {
                        surface: notele_core::field::SurfaceRef::Ground,
                        origin: SurfacePoint::new(1.5, -2.0),
                        heading_rad: 0.25,
                    },
                    plane: Plane::UnderForeground,
                    shape: Shape::Area {
                        vertices: vec![
                            SurfacePoint::new(0.0, 0.0),
                            SurfacePoint::new(3.0, 0.0),
                            SurfacePoint::new(3.0, 2.0),
                        ],
                        image: Some(AreaImage {
                            image: ImageId(1),
                            x_min_m: 0.0,
                            x_max_m: 3.0,
                            y_min_m: 0.0,
                            y_max_m: 2.0,
                        }),
                    },
                    style: Style {
                        colour: Rgb709 {
                            r: 0.1,
                            g: 0.2,
                            b: 0.3,
                        },
                        opacity: 1.0,
                        texture_through: 0.2,
                        edge_px: 1.5,
                    },
                    taken: true,
                    take_fade_frames: 12,
                },
                Graphic {
                    wrong_limit_m: None,
                    id: GraphicId(2),
                    anchor: Anchor::Screen {
                        origin: ScreenPoint { x: 0.1, y: 0.9 },
                    },
                    plane: Plane::OverAll,
                    shape: Shape::Stripe {
                        a: SurfacePoint::new(0.0, 0.0),
                        b: SurfacePoint::new(1.0, 0.0),
                        width_m: 0.3,
                    },
                    style: Style {
                        colour: Rgb709 {
                            r: 1.0,
                            g: 1.0,
                            b: 0.0,
                        },
                        opacity: 0.9,
                        texture_through: 0.0,
                        edge_px: 1.0,
                    },
                    taken: false,
                    take_fade_frames: 0,
                },
                Graphic {
                    wrong_limit_m: None,
                    id: GraphicId(3),
                    anchor: Anchor::Tracked {
                        track: TrackId(99),
                        offset: FieldVector {
                            x: 1.0,
                            y: 2.0,
                            z: 3.0,
                        },
                    },
                    plane: Plane::OverAll,
                    shape: Shape::Arc {
                        centre: SurfacePoint::new(0.0, 0.0),
                        radius_m: 1.8,
                        start_rad: 0.0,
                        sweep_rad: -3.0,
                        width_m: 0.05,
                    },
                    style: Style {
                        colour: Rgb709 {
                            r: 0.0,
                            g: 0.0,
                            b: 1.0,
                        },
                        opacity: 0.5,
                        texture_through: 0.1,
                        edge_px: 2.0,
                    },
                    taken: false,
                    take_fade_frames: 6,
                },
            ],
            images: vec![SceneImage {
                id: ImageId(1),
                path: PathBuf::from("/show/logo.png"),
                sha256: [7u8; 32],
                width: 256,
                height: 128,
            }],
        }
    }

    #[test]
    fn snapshot_round_trips_and_is_strict() {
        let s = snapshot();
        let b = to_vec(&s);
        assert_eq!(from_slice::<SceneSnapshot>(&b).unwrap(), s);
        assert!(from_slice::<SceneSnapshot>(&b[..b.len() - 1]).is_err());
        let mut longer = b.clone();
        longer.push(0);
        assert!(from_slice::<SceneSnapshot>(&longer).is_err());
        // A bad anchor tag is refused.
        let mut bad = b.clone();
        bad[8 + 4 + 4] = 9; // revision (8), graphics count (4), id (4), anchor tag
        assert!(matches!(
            from_slice::<SceneSnapshot>(&bad),
            Err(WireError::BadTag { what: "anchor", .. })
        ));
    }

    /// The bytes of a snapshot are pinned: a change here is a protocol
    /// version bump (D-033).
    #[test]
    fn snapshot_bytes_are_pinned() {
        let s = SceneSnapshot {
            revision: 1,
            graphics: vec![Graphic {
                wrong_limit_m: None,
                id: GraphicId(5),
                anchor: Anchor::Field {
                    surface: notele_core::field::SurfaceRef::Ground,
                    origin: SurfacePoint::new(0.0, 0.0),
                    heading_rad: 0.0,
                },
                plane: Plane::OverAll,
                shape: Shape::Area {
                    vertices: Vec::new(),
                    image: None,
                },
                style: Style {
                    colour: Rgb709 {
                        r: 0.0,
                        g: 0.0,
                        b: 0.0,
                    },
                    opacity: 0.0,
                    texture_through: 0.0,
                    edge_px: 0.0,
                },
                taken: true,
                take_fade_frames: 2,
            }],
            images: Vec::new(),
        };
        let b = to_vec(&s);
        let mut want = vec![1, 0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0, 5, 0, 0, 0, 0];
        want.extend([0u8; 24]); // origin + heading
        want.push(0); // surface Ground (protocol 4)
        want.push(1); // plane OverAll
        want.push(1); // shape Area
        want.extend([0, 0, 0, 0, 0]); // 0 vertices, no image
        want.extend([0u8; 24]); // style
        want.extend([1, 2, 0, 0, 0]); // taken, fade
        want.push(0); // no own wrong_limit (protocol 4)
        want.extend([0, 0, 0, 0]); // 0 images
        assert_eq!(b, want);
    }

    /// Card MB-01 (protocol 4): a graphic on a surface plane, an outline
    /// and a graphic's own limit survive the wire; a bad plane id or
    /// surface tag is refused.
    #[test]
    fn plane_anchor_outline_and_limit_round_trip() {
        let wall = PlaneId::new("wall_2").unwrap();
        let mut s = snapshot();
        s.graphics[0].anchor = Anchor::Field {
            origin: SurfacePoint::new(0.5, 1.25),
            heading_rad: 0.25,
            surface: SurfaceRef::Plane(wall),
        };
        s.graphics[0].shape = Shape::Outline {
            vertices: vec![
                SurfacePoint::new(0.0, 0.0),
                SurfacePoint::new(0.4, 0.0),
                SurfacePoint::new(0.4, 0.6),
            ],
            width_m: 0.025,
        };
        s.graphics[0].wrong_limit_m = Some(0.0381);
        let b = to_vec(&s);
        assert_eq!(from_slice::<SceneSnapshot>(&b).unwrap(), s);
        for (tag, what) in [(2u8, "surface"), (1u8, "plane id")] {
            let mut w = Writer::new();
            w.u8(tag);
            if tag == 1 {
                w.str("Not-An-Id");
            }
            assert!(matches!(
                from_slice::<SurfaceRef>(&w.into_bytes()),
                Err(WireError::BadTag { what: w2, .. }) if w2 == what
            ));
        }
    }

    #[test]
    fn render_health_round_trip() {
        let h = RenderHealth {
            frames_taken: 3_596,
            frames_not_taken: 4,
            frames_committed: 1_495,
            frames_late: 116,
            frames_degraded: 1_985,
            degraded_entries: 33,
        };
        let b = to_vec(&h);
        assert_eq!(b.len(), 48);
        assert_eq!(&b[..8], &3_596u64.to_le_bytes());
        assert_eq!(&b[16..24], &1_495u64.to_le_bytes());
        assert_eq!(from_slice::<RenderHealth>(&b).unwrap(), h);
        assert!(from_slice::<RenderHealth>(&b[..47]).is_err());
    }

    #[test]
    fn thresholds_and_gate_report_round_trip() {
        let t = GateThresholds::for_limit(0.0762);
        assert_eq!(from_slice::<GateThresholds>(&to_vec(&t)).unwrap(), t);
        let states = [
            GateState::Off { good_frames: 9 },
            GateState::FadingIn { step: 3 },
            GateState::On,
            GateState::FadingOut { step: 1 },
            GateState::Cut {
                reason: CutReason::Emergency,
            },
            GateState::Cut {
                reason: CutReason::ErrorTooLarge,
            },
            GateState::Cut {
                reason: CutReason::InputLost,
            },
        ];
        let report = GateReport {
            scene_revision: 7,
            frame: FrameId(1234),
            graphics: states
                .iter()
                .enumerate()
                .map(|(i, s)| GraphicGate {
                    id: GraphicId(i as u32),
                    state: *s,
                    confidence: (i % 2 == 0).then_some(GraphicConfidence {
                        frame: FrameId(1234),
                        e95_m: 0.01 * i as f64,
                        identity_p: 0.999,
                        verifier: (i % 4 == 0).then_some(0.9),
                    }),
                    image: [
                        ImageLoad::NoImage,
                        ImageLoad::Loading,
                        ImageLoad::Loaded,
                        ImageLoad::Refused,
                    ][i % 4],
                })
                .collect(),
        };
        let b = to_vec(&report);
        assert_eq!(from_slice::<GateReport>(&b).unwrap(), report);
        assert!(from_slice::<GateReport>(&b[..b.len() - 2]).is_err());
        // Every cut reason has a distinct tag and comes back.
        for (i, reason) in [
            CutReason::ErrorTooLarge,
            CutReason::IdentityUncertain,
            CutReason::VerifierFailed,
            CutReason::PredictionTooLong,
            CutReason::NoPose,
            CutReason::InputLost,
            CutReason::Emergency,
            CutReason::CameraMoved,
            CutReason::NotRegistered,
        ]
        .iter()
        .enumerate()
        {
            assert_eq!(to_vec(reason), vec![i as u8]);
            assert_eq!(from_slice::<CutReason>(&[i as u8]).unwrap(), *reason);
        }
        assert!(from_slice::<CutReason>(&[9]).is_err());
        assert!(from_slice::<GateState>(&[5]).is_err());
        // Every image load state has a distinct tag and comes back.
        for (i, s) in [
            ImageLoad::NoImage,
            ImageLoad::Loading,
            ImageLoad::Loaded,
            ImageLoad::Refused,
        ]
        .iter()
        .enumerate()
        {
            assert_eq!(to_vec(s), vec![i as u8]);
            assert_eq!(from_slice::<ImageLoad>(&[i as u8]).unwrap(), *s);
        }
        assert!(from_slice::<ImageLoad>(&[4]).is_err());
    }

    #[test]
    fn scene_image_digest_must_be_32_bytes() {
        let mut w = Writer::new();
        w.put(&ImageId(1))
            .str("/x.png")
            .bytes(&[1, 2, 3])
            .u32(1)
            .u32(1);
        assert!(from_slice::<SceneImage>(w.as_bytes()).is_err());
    }
}
