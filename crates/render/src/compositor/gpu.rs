//! The GPU layer build and its readback (docs/SPEC.md §11.3; card M2-05):
//! `compositor.wgsl` turns the drawn layer textures, the matte and the video
//! frame into the packed tile layer; only the active tiles are copied back.
//!
//! Readback is two steps because the number of active tiles is decided on
//! the GPU: the small header and slot table come back first, then exactly
//! `count x TILE_BYTES` of the compact tile buffer. [`Readback`] reports the
//! time of each step; the figure the §5.3 budget wants is `tiles_ms`.

use super::layer::{LayerError, NO_SLOT, TILE_BYTES, TileLayer, tile_grid};
use crate::draw::{DrawError, DrawItem, FieldGraphicsRenderer, ItemStats};
use crate::gpu::{GpuContext, GpuError, u32_bytes};
use crate::keyer::{Frame, Matte};
use notele_core::camera::CameraModel;
use notele_core::field::Surface;
use notele_core::geometry::ImageSize;
use notele_core::video::PixelLayout;
use std::time::Instant;

/// `compositor.wgsl` followed by the shared frame fetch.
pub const COMPOSITOR_SHADER_SOURCE: &str = concat!(
    include_str!("../compositor.wgsl"),
    "\n",
    include_str!("../frame_fetch.wgsl")
);

const PARAMS_BYTES: u64 = 48;

/// Timing of one layer readback.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Readback {
    /// Active tiles copied back.
    pub tiles: usize,
    /// Bytes copied back (tiles only; the header and slot table are
    /// `4 + 4 x tile count` more).
    pub bytes: usize,
    /// Submit of the draw and the three passes until the GPU is idle.
    pub gpu_ms: f64,
    /// Copy and map of the header and slot table.
    pub header_ms: f64,
    /// Copy and map of the active tiles.
    pub tiles_ms: f64,
}

impl Readback {
    /// Both readback steps.
    pub fn readback_ms(&self) -> f64 {
        self.header_ms + self.tiles_ms
    }
}

/// Why a layer could not be built on the GPU.
#[derive(Debug)]
pub enum BuildError {
    Layer(LayerError),
    Gpu(GpuError),
    Draw(DrawError),
    /// The frame, matte or renderer is not the builder's raster.
    Raster(String),
}

impl std::fmt::Display for BuildError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            BuildError::Layer(e) => write!(f, "{e}"),
            BuildError::Gpu(e) => write!(f, "{e}"),
            BuildError::Draw(e) => write!(f, "{e}"),
            BuildError::Raster(s) => write!(f, "layer build: {s}"),
        }
    }
}

impl std::error::Error for BuildError {}

impl From<LayerError> for BuildError {
    fn from(e: LayerError) -> Self {
        BuildError::Layer(e)
    }
}

impl From<GpuError> for BuildError {
    fn from(e: GpuError) -> Self {
        BuildError::Gpu(e)
    }
}

impl From<DrawError> for BuildError {
    fn from(e: DrawError) -> Self {
        BuildError::Draw(e)
    }
}

/// The layer build for one raster: pipelines and the frame-sized buffers.
pub struct LayerBuilder {
    raster: ImageSize,
    tile_count: u32,
    layout: wgpu::BindGroupLayout,
    pixel: wgpu::ComputePipeline,
    slots: wgpu::ComputePipeline,
    pack: wgpu::ComputePipeline,
    params: wgpu::Buffer,
    /// Per pixel `vec4<i32>`: alpha, py, pcb, pcr.
    px_terms: wgpu::Buffer,
    /// `[count, slot per tile...]`.
    tile_slot: wgpu::Buffer,
    tiles: wgpu::Buffer,
    no_matte: wgpu::Buffer,
    /// Persistent readback targets (mapped and unmapped per frame).
    head_staging: wgpu::Buffer,
    tiles_staging: wgpu::Buffer,
}

impl LayerBuilder {
    pub fn new(gpu: &GpuContext, raster: ImageSize) -> Result<LayerBuilder, BuildError> {
        let grid = tile_grid(raster)?;
        let tile_count = grid.count() as u32;
        let device = &gpu.device;
        let pixels = u64::from(raster.width) * u64::from(raster.height);
        let tiles_bytes = u64::from(tile_count) * TILE_BYTES as u64;
        let limit = device.limits().max_storage_buffer_binding_size;
        if tiles_bytes > limit {
            return Err(BuildError::Gpu(GpuError::TooLarge(format!(
                "tile buffer of {tiles_bytes} bytes exceeds the device's {limit}"
            ))));
        }
        let storage = |label: &str, size: u64, extra: wgpu::BufferUsages| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(label),
                size,
                usage: wgpu::BufferUsages::STORAGE | extra,
                mapped_at_creation: false,
            })
        };
        let none = wgpu::BufferUsages::empty();
        let copy_src = wgpu::BufferUsages::COPY_SRC;
        let px_terms = storage("layer px terms", pixels * 16, none);
        let tile_slot = storage(
            "layer tile slots",
            4 + u64::from(tile_count) * 4,
            copy_src | wgpu::BufferUsages::COPY_DST,
        );
        let tiles = storage("layer tiles", tiles_bytes, copy_src);
        let no_matte = storage("layer no matte", 4, none);
        let staging = |label: &str, size: u64| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(label),
                size,
                usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            })
        };
        let head_staging = staging("layer header readback", 4 + u64::from(tile_count) * 4);
        let tiles_staging = staging("layer tiles readback", tiles_bytes);
        let params = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("layer params"),
            size: PARAMS_BYTES,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("compositor.wgsl"),
            source: wgpu::ShaderSource::Wgsl(COMPOSITOR_SHADER_SOURCE.into()),
        });
        let buffer = |binding, ty| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::COMPUTE,
            ty: wgpu::BindingType::Buffer {
                ty,
                has_dynamic_offset: false,
                min_binding_size: None,
            },
            count: None,
        };
        let texture = |binding| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::COMPUTE,
            ty: wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: false },
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        };
        let uni = wgpu::BufferBindingType::Uniform;
        let ro = wgpu::BufferBindingType::Storage { read_only: true };
        let rw = wgpu::BufferBindingType::Storage { read_only: false };
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("layer build"),
            entries: &[
                buffer(0, uni),
                buffer(1, ro),
                buffer(2, ro),
                texture(3),
                texture(4),
                buffer(5, rw),
                buffer(6, rw),
                buffer(7, rw),
            ],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("layer build"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let pipeline = |entry: &str| {
            device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some(entry),
                layout: Some(&pipeline_layout),
                module: &module,
                entry_point: Some(entry),
                compilation_options: Default::default(),
                cache: None,
            })
        };
        Ok(LayerBuilder {
            raster,
            tile_count,
            pixel: pipeline("cs_pixel"),
            slots: pipeline("cs_slots"),
            pack: pipeline("cs_pack"),
            layout,
            params,
            px_terms,
            tile_slot,
            tiles,
            no_matte,
            head_staging,
            tiles_staging,
        })
    }

    pub fn raster(&self) -> ImageSize {
        self.raster
    }

    /// Appends the three layer passes to `enc`, after
    /// [`FieldGraphicsRenderer::encode`] on the same encoder. `frame` is the
    /// video frame the layer will be mixed into (texture-through reads its
    /// luma); `matte` the keyer's output for it, or `None` for no matte;
    /// `gain` the frame's gate x fade.
    pub fn encode(
        &self,
        gpu: &GpuContext,
        enc: &mut wgpu::CommandEncoder,
        renderer: &FieldGraphicsRenderer,
        frame: &Frame,
        matte: Option<&Matte>,
        gain: f32,
    ) -> Result<(), BuildError> {
        let (w, h) = (self.raster.width, self.raster.height);
        let same = |fw: u32, fh: u32| fw == w && fh == h;
        if !same(renderer.raster().width, renderer.raster().height) {
            return Err(BuildError::Raster(format!(
                "renderer is {}x{}, the builder {w}x{h}",
                renderer.raster().width,
                renderer.raster().height
            )));
        }
        if !same(frame.width, frame.height) {
            return Err(BuildError::Raster(format!(
                "frame is {}x{}, the builder {w}x{h}",
                frame.width, frame.height
            )));
        }
        if let Some(m) = matte
            && !same(m.width, m.height)
        {
            return Err(BuildError::Raster(format!(
                "matte is {}x{}, the builder {w}x{h}",
                m.width, m.height
            )));
        }
        let grid = tile_grid(self.raster)?;
        let row_words = match frame.layout {
            PixelLayout::V210 => (notele_matte::frame::v210_row_bytes(w) / 4) as u32,
            PixelLayout::Planar16 => 0,
        };
        let layout_code = match frame.layout {
            PixelLayout::Planar16 => 0,
            PixelLayout::V210 => 1,
        };
        let params: [u32; 12] = [
            w,
            h,
            layout_code,
            row_words,
            u32::from(matte.is_some()),
            grid.cols,
            grid.rows,
            self.tile_count,
            gain.to_bits(),
            0,
            0,
            0,
        ];
        gpu.queue.write_buffer(&self.params, 0, &u32_bytes(&params));
        let matte_buf = matte.map_or(&self.no_matte, |m| m.buffer());
        let bind = |binding, resource| wgpu::BindGroupEntry { binding, resource };
        let group = gpu.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("layer build"),
            layout: &self.layout,
            entries: &[
                bind(0, self.params.as_entire_binding()),
                bind(1, frame.buffer().as_entire_binding()),
                bind(2, matte_buf.as_entire_binding()),
                bind(3, wgpu::BindingResource::TextureView(renderer.layer_view())),
                bind(4, wgpu::BindingResource::TextureView(renderer.aux_view())),
                bind(5, self.px_terms.as_entire_binding()),
                bind(6, self.tile_slot.as_entire_binding()),
                bind(7, self.tiles.as_entire_binding()),
            ],
        });
        enc.clear_buffer(&self.tile_slot, 0, None);
        {
            let mut pass = enc.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("layer pixel terms"),
                timestamp_writes: None,
            });
            pass.set_pipeline(&self.pixel);
            pass.set_bind_group(0, &group, &[]);
            pass.dispatch_workgroups(w.div_ceil(8), h.div_ceil(8), 1);
            pass.set_pipeline(&self.slots);
            pass.dispatch_workgroups(1, 1, 1);
            pass.set_pipeline(&self.pack);
            pass.dispatch_workgroups((w / 2).div_ceil(8), h.div_ceil(8), 1);
        }
        Ok(())
    }

    /// Draws `items` and builds their layer in one submission: the whole
    /// offline frame path. Returns the layer, the readback timing and the
    /// draw's per-item statistics.
    #[allow(clippy::too_many_arguments, reason = "one frame's inputs")]
    pub fn build(
        &self,
        gpu: &GpuContext,
        renderer: &FieldGraphicsRenderer,
        cam: &CameraModel,
        surface: &dyn Surface,
        items: &[DrawItem<'_>],
        frame: &Frame,
        matte: Option<&Matte>,
        gain: f32,
    ) -> Result<(TileLayer, Readback, Vec<ItemStats>), BuildError> {
        self.build_with(
            gpu,
            renderer,
            cam,
            surface,
            items,
            &crate::image::ImageStore::new(),
            frame,
            matte,
            gain,
        )
    }

    /// [`LayerBuilder::build`] with the images the items' fills refer to
    /// (card M2-12).
    #[allow(clippy::too_many_arguments, reason = "one frame's inputs")]
    pub fn build_with(
        &self,
        gpu: &GpuContext,
        renderer: &FieldGraphicsRenderer,
        cam: &CameraModel,
        surface: &dyn Surface,
        items: &[DrawItem<'_>],
        images: &crate::image::ImageStore,
        frame: &Frame,
        matte: Option<&Matte>,
        gain: f32,
    ) -> Result<(TileLayer, Readback, Vec<ItemStats>), BuildError> {
        let mut enc = gpu
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("compositor frame"),
            });
        let stats = renderer.encode_with(gpu, &mut enc, cam, surface, items, images)?;
        self.encode(gpu, &mut enc, renderer, frame, matte, gain)?;
        let (layer, readback) = self.read_back(gpu, enc)?;
        Ok((layer, readback, stats))
    }

    /// Submits `enc` and reads the active tiles back.
    pub fn read_back(
        &self,
        gpu: &GpuContext,
        enc: wgpu::CommandEncoder,
    ) -> Result<(TileLayer, Readback), BuildError> {
        let device = &gpu.device;
        let t0 = Instant::now();
        gpu.queue.submit([enc.finish()]);
        gpu.wait()?;
        let t1 = Instant::now();
        let head_bytes = 4 + u64::from(self.tile_count) * 4;
        let mut enc = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("layer header readback"),
        });
        enc.copy_buffer_to_buffer(&self.tile_slot, 0, &self.head_staging, 0, head_bytes);
        gpu.queue.submit([enc.finish()]);
        let head = gpu.map_staging(&self.head_staging)?;
        let word = |k: usize| {
            u32::from_le_bytes([
                head[4 * k],
                head[4 * k + 1],
                head[4 * k + 2],
                head[4 * k + 3],
            ])
        };
        let count = word(0) as usize;
        let slots: Vec<u32> = (0..self.tile_count as usize).map(|t| word(t + 1)).collect();
        let t2 = Instant::now();
        let bytes = count * TILE_BYTES;
        let words = if count == 0 {
            Vec::new()
        } else {
            let mut enc = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("layer tiles readback"),
            });
            enc.copy_buffer_to_buffer(&self.tiles, 0, &self.tiles_staging, 0, bytes as u64);
            gpu.queue.submit([enc.finish()]);
            let raw = gpu.map_staging_range(&self.tiles_staging, bytes as u64)?;
            raw.as_chunks::<4>()
                .0
                .iter()
                .map(|b| u32::from_le_bytes(*b))
                .collect()
        };
        let t3 = Instant::now();
        debug_assert!(slots.iter().all(|&s| s == NO_SLOT || (s as usize) < count));
        let layer = TileLayer::from_parts(self.raster, slots, words)?;
        let ms = |a: Instant, b: Instant| b.duration_since(a).as_secs_f64() * 1e3;
        Ok((
            layer,
            Readback {
                tiles: count,
                bytes,
                gpu_ms: ms(t0, t1),
                header_ms: ms(t1, t2),
                tiles_ms: ms(t2, t3),
            },
        ))
    }
}
