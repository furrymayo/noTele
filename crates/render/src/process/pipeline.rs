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

use notele_core::gate::{GateState, GateThresholds};
use notele_core::geometry::ImageSize;
use notele_core::scene::{Anchor, Graphic, GraphicId, Plane, SceneSnapshot};
use notele_core::time::FrameId;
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

use super::fixed::{FixedShot, graphic_e95};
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
    graphics: Vec<GraphicState>,
    counters: PipelineCounters,
    /// Negative control (bench only): load images on the render thread,
    /// which must make frames miss their deadline.
    block_on_image_load: bool,
    alarms: Vec<String>,
}

impl Pipeline {
    pub fn new(
        gpu: GpuContext,
        pose: FixedShot,
        source: MatteSource,
        loader: ImageLoader,
        thresholds: GateThresholds,
    ) -> Result<Pipeline, String> {
        let raster = pose.camera.raster;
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
            graphics: Vec::new(),
            counters: PipelineCounters::default(),
            block_on_image_load: false,
            alarms: Vec::new(),
        })
    }

    /// Negative control: load images on the render thread (blocks frames).
    pub fn set_block_on_image_load(&mut self, on: bool) {
        self.block_on_image_load = on;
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

    /// Applies a scene snapshot (SPEC §9.4): unchanged graphics keep their
    /// gate and fade; new images are requested from the loader (never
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
            let kept = self
                .graphics
                .iter()
                .position(|s| s.graphic.id == g.id && same_placement(&s.graphic, g));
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

    /// New gate thresholds: every gate restarts from `Off` (the thresholds
    /// change what the gate may decide; a running state is not carried over).
    pub fn apply_thresholds(&mut self, t: GateThresholds) {
        if t == self.thresholds {
            return;
        }
        self.thresholds = t;
        for s in &mut self.graphics {
            s.gate = self.pose.gate(&s.graphic, t);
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
        let reused = match self.frame.as_mut() {
            Some(f) => f
                .rewrite(&self.gpu, view, &mut self.upload_scratch)
                .map_err(|e| e.to_string())?,
            None => false,
        };
        if !reused {
            self.frame = Some(Frame::upload(&self.gpu, view, None).map_err(|e| e.to_string())?);
        }
        let Some(gpu_frame) = self.frame.as_ref() else {
            return Err("no frame uploaded".into());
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
                return Ok(Rendered {
                    layer: TileLayer::empty(self.raster).map_err(|e| e.to_string())?,
                    drawn: 0,
                    image_waits: 0,
                });
            }
        };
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
            if !matches!(s.graphic.anchor, Anchor::Field { .. }) {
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
            gains.push(gain);
        }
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
            return Ok(Rendered {
                layer: TileLayer::empty(self.raster).map_err(|e| e.to_string())?,
                drawn: 0,
                image_waits,
            });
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
        })
    }

    /// The e95 of `g` on this pose (D-054), for reports.
    pub fn graphic_e95(&self, g: &Graphic) -> f64 {
        graphic_e95(self.pose.floor_e95.as_ref(), g)
    }
}

/// Whether two versions of a graphic sit at the same place with the same
/// shape (the gate's `e95_m` depends only on that); style, take and fade
/// changes keep the gate running.
fn same_placement(a: &Graphic, b: &Graphic) -> bool {
    a.anchor == b.anchor && a.shape == b.shape && a.plane == b.plane
}
