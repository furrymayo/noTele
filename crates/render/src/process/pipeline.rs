//! One frame of the render (SPEC §3.1, §9.4, §10, §11): key the matte, step
//! every graphic's fixed-pose gate, draw the graphics that may show and
//! build the tile layer. No shared memory here: [`super::run`] feeds frames
//! from the frame ring and publishes the layers; tests feed frames directly.
//!
//! Fail-closed rules (AGENTS.md rule 1, SPEC §15):
//! - no matte for a frame (no keyer preset, or a supplied matte missing):
//!   nothing is drawn and every gate restarts from off (the gate cannot see
//!   the floor and an under-foreground graphic would cover players);
//! - a graphic's gate is not `On`/fading: gain 0;
//! - an image fill not yet loaded (or refused): that graphic is not drawn;
//! - any GPU or draw error: no layer for that frame (the frame goes out
//!   clean).

use std::collections::BTreeMap;
use std::time::Instant;

use notele_core::gate::{GateState, GateThresholds};
use notele_core::geometry::ImageSize;
use notele_core::scene::{Graphic, GraphicId, Plane, SceneSnapshot};
use notele_core::time::FrameId;
use notele_core::video::PixelLayout;
use notele_ipc::scene::{GraphicGate, ImageLoad};
use notele_matte::KeyerPreset;
use notele_matte::frame::FrameView;
use notele_matte::{MatteContext, MatteStage};

use crate::compositor::TileLayer;
use crate::compositor::gpu::LayerBuilder;
use crate::draw::{DrawItem, FieldGraphicsRenderer};
use crate::gate::{FixedGraphicGate, GateFrame, GateStep, item_gain};
use crate::gpu::GpuContext;
use crate::image::ImageStore;
use crate::keyer::{ColourKeyer, Frame, Matte};
use crate::stillness::MatteView;

use super::fixed::{FixedShot, graphic_e95, graphic_thresholds, no_looser_than};
use super::images::{ImageLoader, Loaded};

/// One graphic's state across frames.
struct GraphicState {
    graphic: Graphic,
    gate: FixedGraphicGate,
    /// The operator's take/out fade, `0..=1` (SPEC §8.4).
    fade: f64,
    last: Option<GateStep>,
}

/// What one frame produced.
#[derive(Clone, Debug)]
pub struct Rendered {
    pub layer: TileLayer,
    /// Graphics drawn with a non-zero gain.
    pub drawn: u32,
    /// Graphics whose image fill was not loaded (left undrawn).
    pub image_waits: u32,
    /// At least one graphic is taken and every taken graphic was drawn at
    /// full gain: its gate's alpha and its take/out fade both at 1, so no
    /// fade in progress and not gated off (render status counters 9 and
    /// 10, D-068 j; [`all_taken_at_full_gain`]).
    pub full: bool,
    /// Sub-stage times of this frame (ns): picture upload, matte, gate,
    /// draw (graphics, layer build and read-back); `0` for a stage that did
    /// not run.
    pub upload_ns: u64,
    pub matte_ns: u64,
    pub gate_ns: u64,
    pub draw_ns: u64,
}

fn nanos(since: Instant) -> u64 {
    u64::try_from(since.elapsed().as_nanos())
        .unwrap_or(u64::MAX)
        .max(1)
}

/// The bench's per-frame gain factor ([`Pipeline::set_frame_marking`]):
/// `1 - 0.01 * (frame mod 16)`, so the layer of a frame differs from the
/// layers of the 15 frames before it (more than the layer ring holds).
pub fn frame_mark(frame: FrameId) -> f32 {
    1.0 - 0.01 * (frame.0 % 16) as f32
}

/// Counters of the run (SPEC §17.1).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PipelineCounters {
    pub images_loaded: u64,
    pub images_refused: u64,
    pub scene_revisions: u64,
    pub frames_without_matte: u64,
}

/// Where the render's matte comes from.
#[derive(Clone, Debug)]
pub enum MatteSource {
    /// The GPU colour keyer with this preset (production, SPEC §10.2).
    Keyer(KeyerPreset),
    /// The caller supplies each frame's matte (65535 = paintable floor):
    /// the synthetic suites' matte truth in benches and tests, labelled so
    /// in their reports. Never the production path.
    Supplied,
    /// No matte: nothing is ever drawn.
    None,
}

/// The GPU pipeline of one channel on one fixed pose.
pub struct Pipeline {
    gpu: GpuContext,
    raster: ImageSize,
    pose: FixedShot,
    renderer: FieldGraphicsRenderer,
    builder: LayerBuilder,
    keyer: ColourKeyer,
    source: MatteSource,
    matte: Matte,
    /// The picture's GPU buffer, rewritten in place each frame.
    frame: Option<Frame>,
    upload_scratch: Vec<u8>,
    images: ImageStore,
    loader: ImageLoader,
    /// Image ids and hashes in the store.
    loaded: BTreeMap<notele_core::scene::ImageId, [u8; 32]>,
    refused: BTreeMap<notele_core::scene::ImageId, ([u8; 32], String)>,
    scene: SceneSnapshot,
    thresholds: GateThresholds,
    /// The last thresholds control asked for (before [`no_looser_than`]).
    requested: Option<GateThresholds>,
    graphics: Vec<GraphicState>,
    counters: PipelineCounters,
    /// Negative control (bench only): load images on the render thread,
    /// which must make frames miss their deadline.
    block_on_image_load: bool,
    /// Bench only: scale every graphic's gain by a factor that steps with
    /// the frame id, so each frame's layer differs from the layers of the
    /// frames before it and the bench checker can tell a stale layer.
    frame_marking: bool,
    alarms: Vec<String>,
}

impl Pipeline {
    /// The pipeline of `pose`, gating at the pose's sport limit
    /// (`pose.limit`) until control sends thresholds; control can make the
    /// gate stricter, never looser ([`Pipeline::apply_thresholds`]).
    pub fn new(
        gpu: GpuContext,
        pose: FixedShot,
        source: MatteSource,
        loader: ImageLoader,
    ) -> Result<Pipeline, String> {
        let raster = pose.camera.raster;
        let thresholds = pose.limit;
        let renderer = FieldGraphicsRenderer::new(&gpu, raster).map_err(|e| e.to_string())?;
        let builder = LayerBuilder::new(&gpu, raster).map_err(|e| e.to_string())?;
        let mut keyer = ColourKeyer::new(&gpu, raster).map_err(|e| e.to_string())?;
        if let MatteSource::Keyer(p) = &source {
            keyer
                .set_preset(p)
                .map_err(|e| format!("keyer preset: {e}"))?;
        }
        let matte = Matte::new(&gpu, raster).map_err(|e| e.to_string())?;
        Ok(Pipeline {
            gpu,
            raster,
            pose,
            renderer,
            builder,
            keyer,
            source,
            matte,
            frame: None,
            upload_scratch: Vec::new(),
            images: ImageStore::new(),
            loader,
            loaded: BTreeMap::new(),
            refused: BTreeMap::new(),
            scene: SceneSnapshot {
                revision: 0,
                graphics: Vec::new(),
                images: Vec::new(),
            },
            thresholds,
            requested: None,
            graphics: Vec::new(),
            counters: PipelineCounters::default(),
            block_on_image_load: false,
            frame_marking: false,
            alarms: Vec::new(),
        })
    }

    /// Negative control: load images on the render thread (blocks frames).
    pub fn set_block_on_image_load(&mut self, on: bool) {
        self.block_on_image_load = on;
    }

    /// Bench only: mark each frame's layer (see the field). Never on in
    /// production.
    pub fn set_frame_marking(&mut self, on: bool) {
        self.frame_marking = on;
    }

    /// The thresholds the gates run at now.
    pub fn thresholds(&self) -> GateThresholds {
        self.thresholds
    }

    pub fn raster(&self) -> ImageSize {
        self.raster
    }

    pub fn pose(&self) -> &FixedShot {
        &self.pose
    }

    pub fn counters(&self) -> PipelineCounters {
        self.counters
    }

    pub fn scene_revision(&self) -> u64 {
        self.scene.revision
    }

    /// Alarms raised since the last call (refused images, scene problems).
    pub fn take_alarms(&mut self) -> Vec<String> {
        std::mem::take(&mut self.alarms)
    }

    /// Applies a scene snapshot (SPEC §9.4): unchanged graphics (same
    /// placement and the same effective thresholds, [`same_gate`]) keep
    /// their gate and fade; new images are requested from the loader (never
    /// loaded here unless the negative control is on); images no longer
    /// named are dropped from the store.
    pub fn apply_scene(&mut self, scene: SceneSnapshot) {
        for img in &scene.images {
            let have = self.loaded.get(&img.id) == Some(&img.sha256)
                || self
                    .refused
                    .get(&img.id)
                    .is_some_and(|(s, _)| *s == img.sha256);
            if have || self.loader.is_pending(img.id, &img.sha256) {
                continue;
            }
            if self.block_on_image_load {
                self.load_inline(img);
            } else if let Err(e) = self.loader.request(img) {
                self.alarms.push(format!("image {}: {e}", img.id.0));
            }
        }
        let named: Vec<_> = scene.images.iter().map(|i| i.id).collect();
        let stale: Vec<_> = self
            .loaded
            .keys()
            .filter(|id| !named.contains(id))
            .copied()
            .collect();
        for id in stale {
            self.images.remove(id);
            self.loaded.remove(&id);
        }
        self.refused.retain(|id, _| named.contains(id));
        let mut next = Vec::with_capacity(scene.graphics.len());
        for g in &scene.graphics {
            let thresholds = self.thresholds;
            let kept = self
                .graphics
                .iter()
                .position(|s| s.graphic.id == g.id && same_gate(&s.graphic, g, thresholds));
            let state = match kept {
                Some(i) => {
                    let mut s = self.graphics.swap_remove(i);
                    s.graphic = g.clone();
                    s
                }
                None => GraphicState {
                    graphic: g.clone(),
                    gate: self.pose.gate(g, self.thresholds),
                    fade: 0.0,
                    last: None,
                },
            };
            next.push(state);
        }
        self.graphics = next;
        self.scene = scene;
        self.counters.scene_revisions += 1;
    }

    /// Thresholds from control, made no looser than the pose's sport limit
    /// ([`no_looser_than`]; a looser request raises an alarm once per
    /// distinct request). A change restarts every gate from `Off` (the
    /// thresholds change what the gate may decide; a running state is not
    /// carried over).
    pub fn apply_thresholds(&mut self, requested: GateThresholds) {
        if self.requested == Some(requested) {
            return;
        }
        self.requested = Some(requested);
        let (t, looser) = no_looser_than(requested, self.pose.limit);
        if !looser.is_empty() {
            self.alarms.push(format!(
                "gate thresholds from control are looser than the venue sport's limit ({}); \
                 gating at the sport's",
                looser.join(", ")
            ));
        }
        if t == self.thresholds {
            return;
        }
        self.thresholds = t;
        self.hold_off();
    }

    /// Graphics off: every gate restarts from `Off`, so a graphic shows
    /// again only through the gate's pre-roll and fade-in (the degraded
    /// state of SPEC §5.4 holds this for its whole second).
    pub fn hold_off(&mut self) {
        for s in &mut self.graphics {
            s.gate = self.pose.gate(&s.graphic, self.thresholds);
            s.last = None;
        }
    }

    /// Uploads images the loader finished (between frames; the upload is a
    /// texture write, the decode already happened on the loader thread).
    pub fn poll_images(&mut self) {
        for l in self.loader.poll() {
            match l {
                Loaded::Ready { id, sha256, texels } => {
                    match self.images.insert(&self.gpu, id, &texels) {
                        Ok(()) => {
                            self.loaded.insert(id, sha256);
                            self.counters.images_loaded += 1;
                        }
                        Err(e) => self.refuse(id, sha256, e.to_string()),
                    }
                }
                Loaded::Refused { id, sha256, reason } => self.refuse(id, sha256, reason),
            }
        }
    }

    fn refuse(&mut self, id: notele_core::scene::ImageId, sha256: [u8; 32], reason: String) {
        self.alarms.push(format!(
            "image {} refused: {reason}; its graphics stay undrawn",
            id.0
        ));
        self.counters.images_refused += 1;
        self.refused.insert(id, (sha256, reason));
    }

    fn load_inline(&mut self, img: &notele_core::scene::SceneImage) {
        let path = self.loader.resolve(img);
        if let Some(d) = self.loader.scripted_delay() {
            std::thread::sleep(d);
        }
        match crate::image::load_scene_image(img, &path) {
            Ok(d) => {
                let t = crate::image::ImageTexels::from_decoded(&d);
                match self.images.insert(&self.gpu, img.id, &t) {
                    Ok(()) => {
                        self.loaded.insert(img.id, img.sha256);
                        self.counters.images_loaded += 1;
                    }
                    Err(e) => self.refuse(img.id, img.sha256, e.to_string()),
                }
            }
            Err(e) => self.refuse(img.id, img.sha256, e.to_string()),
        }
    }

    /// Whether every image the scene names is loaded or refused.
    pub fn images_settled(&self) -> bool {
        self.scene.images.iter().all(|i| {
            self.loaded.get(&i.id) == Some(&i.sha256)
                || self.refused.get(&i.id).is_some_and(|(s, _)| *s == i.sha256)
        })
    }

    /// The gate and image state of every graphic after the last frame, for
    /// the control report (SPEC §13.3, §9.4).
    pub fn gates(&self) -> Vec<GraphicGate> {
        self.graphics
            .iter()
            .map(|s| GraphicGate {
                id: s.graphic.id,
                state: s
                    .last
                    .map_or(GateState::Off { good_frames: 0 }, |l| l.output.state),
                confidence: s.last.map(|l| l.confidence),
                image: self.image_load(&s.graphic),
            })
            .collect()
    }

    /// The load state of `graphic`'s image fill.
    pub fn image_load(&self, graphic: &Graphic) -> ImageLoad {
        match graphic.shape.image() {
            None => ImageLoad::NoImage,
            Some(img) if self.refused.contains_key(&img.image) => ImageLoad::Refused,
            Some(img) if self.images.get(img.image).is_some() => ImageLoad::Loaded,
            Some(_) => ImageLoad::Loading,
        }
    }

    /// The last gate step of graphic `id`.
    pub fn last_step(&self, id: GraphicId) -> Option<GateStep> {
        self.graphics
            .iter()
            .find(|s| s.graphic.id == id)
            .and_then(|s| s.last)
    }

    /// Renders one frame: `view` is the picture, `luma` its 10-bit luma
    /// (row-major), `input_lost` the frame's signal state, `supplied` the
    /// frame's matte when the source is [`MatteSource::Supplied`].
    pub fn render(
        &mut self,
        frame: FrameId,
        view: &FrameView<'_>,
        luma: &[u16],
        input_lost: bool,
        supplied: Option<&[u16]>,
    ) -> Result<Rendered, String> {
        let (w, h) = (self.raster.width, self.raster.height);
        if view.width() != w || view.height() != h || luma.len() != (w * h) as usize {
            return Err(format!(
                "frame {}x{} is not the pose's raster {w}x{h}",
                view.width(),
                view.height()
            ));
        }
        let t = Instant::now();
        let reused = match self.frame.as_mut() {
            Some(f) => f
                .rewrite(&self.gpu, view, &mut self.upload_scratch)
                .map_err(|e| e.to_string())?,
            None => false,
        };
        if !reused {
            self.frame = Some(Frame::upload(&self.gpu, view, None).map_err(|e| e.to_string())?);
        }
        let upload_ns = nanos(t);
        self.render_uploaded(frame, luma, input_lost, supplied, upload_ns)
    }

    /// [`Pipeline::render`] from the frame ring's bytes of a picture in
    /// `layout` (the per-frame path of [`super::run`]): the bytes go to the
    /// GPU buffer as they are, with no conversion (only the first frame,
    /// which allocates the buffer, is decoded).
    pub fn render_raw(
        &mut self,
        frame: FrameId,
        layout: PixelLayout,
        bytes: &[u8],
        luma: &[u16],
        input_lost: bool,
        supplied: Option<&[u16]>,
    ) -> Result<Rendered, String> {
        let (w, h) = (self.raster.width, self.raster.height);
        let want = notele_ipc::frame_ring::picture_bytes(layout, self.raster);
        if want != Some(bytes.len()) || luma.len() != (w * h) as usize {
            return Err(format!(
                "picture of {} bytes is not one {layout:?} frame of the pose's raster {w}x{h}",
                bytes.len()
            ));
        }
        let t = Instant::now();
        let reused = match self.frame.as_mut() {
            Some(f) => f.rewrite_raw(&self.gpu, layout, w, h, bytes),
            None => false,
        };
        if !reused {
            let mut planes = Vec::new();
            let view = super::picture_view(layout, self.raster, bytes, &mut planes);
            self.frame = Some(Frame::upload(&self.gpu, &view, None).map_err(|e| e.to_string())?);
        }
        let upload_ns = nanos(t);
        self.render_uploaded(frame, luma, input_lost, supplied, upload_ns)
    }

    /// The rest of a frame once its picture is on the GPU.
    fn render_uploaded(
        &mut self,
        frame: FrameId,
        luma: &[u16],
        input_lost: bool,
        supplied: Option<&[u16]>,
        upload_ns: u64,
    ) -> Result<Rendered, String> {
        let (w, h) = (self.raster.width, self.raster.height);
        let Some(gpu_frame) = self.frame.as_ref() else {
            return Err("no frame uploaded".into());
        };
        let t = Instant::now();
        let empty =
            |raster: ImageSize, image_waits: u32, times: [u64; 4]| -> Result<Rendered, String> {
                Ok(Rendered {
                    layer: TileLayer::empty(raster).map_err(|e| e.to_string())?,
                    drawn: 0,
                    image_waits,
                    full: false,
                    upload_ns: times[0],
                    matte_ns: times[1],
                    gate_ns: times[2],
                    draw_ns: times[3],
                })
            };
        let key: std::borrow::Cow<'_, [u16]> = match (&self.source, supplied) {
            (MatteSource::Keyer(preset), _) => {
                let ctx = MatteContext {
                    frame,
                    camera: Some(&self.pose.camera),
                    preset_revision: preset.revision,
                };
                self.keyer
                    .compute(gpu_frame, &ctx, &mut self.matte)
                    .map_err(|e| format!("keyer: {e}"))?;
                self.matte
                    .read_back(&self.gpu)
                    .map_err(|e| e.to_string())?
                    .into()
            }
            (MatteSource::Supplied, Some(m)) if m.len() == (w * h) as usize => {
                self.matte.write(&self.gpu, m);
                m.into()
            }
            _ => {
                // No matte: nothing is drawn and every gate starts again
                // from off (it saw no floor this frame).
                self.counters.frames_without_matte += 1;
                for s in &mut self.graphics {
                    s.gate = self.pose.gate(&s.graphic, self.thresholds);
                    s.last = None;
                }
                return empty(self.raster, 0, [upload_ns, nanos(t), 0, 0]);
            }
        };
        let matte_ns = nanos(t);
        let t = Instant::now();
        let gf = GateFrame {
            frame,
            luma,
            width: w,
            height: h,
            matte: MatteView {
                data: &key,
                width: w,
                height: h,
            },
            emergency: false,
            input_lost,
        };
        let mut gains = Vec::with_capacity(self.graphics.len());
        let mut taken_gains = Vec::with_capacity(self.graphics.len());
        let mut image_waits = 0u32;
        // Stillness and verifier once per frame: every graphic's gate comes
        // from this pose and measures alike (checked, never assumed).
        let measure = self.graphics.first().map(|s| s.gate.measure(&gf));
        for k in 0..self.graphics.len() {
            let alike = k == 0 || self.graphics[k].gate.measures_like(&self.graphics[0].gate);
            let s = &mut self.graphics[k];
            let step = match measure {
                Some(m) if alike => s.gate.step_measured(&gf, m),
                _ => s.gate.step(&gf),
            };
            s.last = Some(step);
            let target = if s.graphic.taken { 1.0 } else { 0.0 };
            let n = f64::from(s.graphic.take_fade_frames.max(1));
            s.fade = if s.fade < target {
                (s.fade + 1.0 / n).min(target)
            } else {
                (s.fade - 1.0 / n).max(target)
            };
            let mut gain = item_gain(&step.output, s.fade);
            if !super::fixed::fixed_pose_draws(&s.graphic) {
                gain = 0.0;
            }
            if let Some(img) = s.graphic.shape.image()
                && self.images.get(img.image).is_none()
            {
                if gain > 0.0 {
                    image_waits += 1;
                }
                gain = 0.0;
            }
            if s.graphic.taken {
                taken_gains.push(gain);
            }
            if self.frame_marking {
                gain *= frame_mark(frame);
            }
            gains.push(gain);
        }
        let gate_ns = nanos(t);
        let full = all_taken_at_full_gain(&taken_gains);
        let t = Instant::now();
        let items: Vec<DrawItem<'_>> = self
            .graphics
            .iter()
            .zip(&gains)
            .filter(|(_, g)| **g > 0.0)
            .map(|(s, g)| DrawItem {
                graphic: &s.graphic,
                gain: *g,
            })
            .collect();
        let drawn = items.len() as u32;
        if items.is_empty() {
            return empty(self.raster, image_waits, [upload_ns, matte_ns, gate_ns, 0]);
        }
        let under = items
            .iter()
            .any(|i| i.graphic.plane == Plane::UnderForeground);
        let (layer, _readback, _stats) = self
            .builder
            .build_with(
                &self.gpu,
                &self.renderer,
                &self.pose.camera,
                &self.pose.surface,
                &items,
                &self.images,
                gpu_frame,
                under.then_some(&self.matte),
                1.0,
            )
            .map_err(|e| e.to_string())?;
        Ok(Rendered {
            layer,
            drawn,
            image_waits,
            full,
            upload_ns,
            matte_ns,
            gate_ns,
            draw_ns: nanos(t),
        })
    }

    /// The e95 of `g` on this pose (D-054), for reports.
    pub fn graphic_e95(&self, g: &Graphic) -> f64 {
        graphic_e95(self.pose.floor_e95.as_ref(), g)
    }
}

/// Whether a frame showed every taken graphic fully (render status counter
/// 9, D-068 j): `taken_gains` are the draw gains of the frame's taken
/// graphics (gate alpha times take/out fade, before the bench's frame
/// marking; 0 for one not drawn: gated off, image not loaded, not a field
/// graphic). True when there is at least one and each is exactly 1: the
/// gain is clamped to `0..=1`, and both factors reach 1 exactly (the gate's
/// alpha at `On`, the fade by `min(target)`). The graphic's own style
/// opacity is what "fully" looks like; it is not a fade.
pub fn all_taken_at_full_gain(taken_gains: &[f32]) -> bool {
    !taken_gains.is_empty() && taken_gains.iter().all(|g| *g >= 1.0)
}

/// Whether two versions of a graphic sit at the same place with the same
/// shape (the gate's `e95_m` depends only on that); style, take and fade
/// changes keep the gate running.
/// Whether a graphic's running gate may carry over from `a` to `b` across a
/// scene update: the same placement (anchor, shape, compositing plane) and
/// the same effective gate thresholds under `thresholds` (card MB-01,
/// review B1: a changed own limit, tighter or looser, added or removed,
/// builds a fresh gate, so a tightened limit is never served from a state
/// acquired under a looser one). Style and take changes keep it.
fn same_gate(a: &Graphic, b: &Graphic, thresholds: GateThresholds) -> bool {
    a.anchor == b.anchor
        && a.shape == b.shape
        && a.plane == b.plane
        && graphic_thresholds(a, thresholds) == graphic_thresholds(b, thresholds)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn full_gain_needs_a_taken_graphic_and_every_one_at_one() {
        assert!(
            !all_taken_at_full_gain(&[]),
            "nothing taken is not fully shown"
        );
        assert!(all_taken_at_full_gain(&[1.0]));
        assert!(all_taken_at_full_gain(&[1.0, 1.0]));
        // Fading in, fading out, gated off, image still loading.
        assert!(!all_taken_at_full_gain(&[0.99]));
        assert!(!all_taken_at_full_gain(&[1.0, 0.5]));
        assert!(!all_taken_at_full_gain(&[0.0, 1.0]));
        // The fade and gate factors reach 1 exactly.
        let mut fade = 0.0f64;
        let n = 12.0;
        for _ in 0..12 {
            fade = (fade + 1.0 / n).min(1.0);
        }
        assert_eq!(fade, 1.0);
        let out = notele_core::gate::GateOutput {
            state: GateState::On,
            decision: notele_core::gate::GateDecision::Good,
            alpha: 1.0,
        };
        assert_eq!(item_gain(&out, fade), 1.0);
    }
}
