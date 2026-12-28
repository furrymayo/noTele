//! The GPU colour keyer (docs/SPEC.md §10.2; docs/DECISIONS.md D-027; card
//! M2-04): [`ColourKeyer`] implements [`notele_matte::MatteStage`] with the
//! render-owned GPU types [`Frame`] (an uploaded 10-bit 4:2:2 frame in
//! either SPEC §6.3 layout, plus an optional footprint mask) and [`Matte`]
//! (the packed 16-bit matte).
//!
//! Per preset revision the LUT is baked on the GPU (`cs_bake_lut` in
//! `keyer.wgsl`) from the palette entries. Per frame one submission runs
//! the per-pixel lookup (`cs_key`) and the 3 x 3 median with packing and
//! the [`MatteStats`] counters (`cs_filter`); `compute` waits for it, so
//! [`ColourKeyer::last_submission_ms`] is the wall time of exactly that
//! work (upload and readback excluded). It is a rough cost, not a timing
//! result (SPEC §17.3: Metal on the Mac is developer class; CI is a
//! software rasterizer).
//!
//! Everything here mirrors `notele_matte::reference`, which is the CPU
//! reference the GPU is tested against (`crates/render/src/tests.rs`).

use crate::gpu::{GpuContext, GpuError, f32_bytes, u32_bytes};
use notele_core::geometry::ImageSize;
use notele_core::video::PixelLayout;
use notele_matte::frame::{FrameView, v210_row_bytes};
use notele_matte::lut::LUT_LEN;
use notele_matte::palette::blend_pairs;
use notele_matte::plate::{Combine, Correction, DifferenceParams, PlateView};
use notele_matte::reference::Counts;
use notele_matte::{KeyerPreset, MatteContext, MatteError, MatteStage, MatteStats};
use std::time::Instant;
use wgpu::util::DeviceExt;

#[cfg(test)]
mod plate_tests;

/// The WGSL source of the keyer's three compute passes.
/// Shared frame fetch (`frame_fetch.wgsl`) plus the keyer's own passes.
pub const KEYER_SHADER_SOURCE: &str = concat!(
    include_str!("keyer.wgsl"),
    "\n",
    include_str!("frame_fetch.wgsl")
);

/// Most palette entries (include plus exclude) the bake accepts.
pub const MAX_ENTRIES: usize = 512;

/// Bytes of one `Entry` in `keyer.wgsl` (three `vec4<f32>`).
const ENTRY_BYTES: usize = 48;
/// Bytes of `Params` in `keyer.wgsl` (eight `u32`).
const PARAMS_BYTES: u64 = 32;
/// Bytes of `Stats` in `keyer.wgsl`.
const STATS_BYTES: u64 = 16;

/// An uploaded frame: the raw bytes of either layout in a storage buffer,
/// plus the footprint mask (one bit per pixel) when the caller passed one.
pub struct Frame {
    pub width: u32,
    pub height: u32,
    pub layout: PixelLayout,
    buf: wgpu::Buffer,
    footprint: Option<wgpu::Buffer>,
}

impl Frame {
    /// Uploads `view`. `footprint` is one byte per pixel (non-zero = inside
    /// the graphics footprint), row-major; `None` means the whole frame is
    /// the footprint (SPEC §10.2).
    pub fn upload(
        gpu: &GpuContext,
        view: &FrameView<'_>,
        footprint: Option<&[u8]>,
    ) -> Result<Frame, GpuError> {
        view.check()
            .map_err(|e| GpuError::TooLarge(format!("frame: {e}")))?;
        let (width, height) = (view.width(), view.height());
        let pixels = width as usize * height as usize;
        let (layout, bytes): (PixelLayout, Vec<u8>) = match view {
            FrameView::Planar16(p) => (PixelLayout::Planar16, p.to_bytes()),
            FrameView::V210(v) => (
                PixelLayout::V210,
                v.bytes[..v210_row_bytes(width) * height as usize].to_vec(),
            ),
        };
        let limit = gpu.device.limits().max_storage_buffer_binding_size;
        if bytes.len() as u64 > limit {
            return Err(GpuError::TooLarge(format!(
                "frame of {} bytes (limit {limit})",
                bytes.len()
            )));
        }
        let buf = gpu
            .device
            .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("keyer frame"),
                contents: &bytes,
                usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            });
        let footprint = match footprint {
            None => None,
            Some(mask) => {
                if mask.len() != pixels {
                    return Err(GpuError::TooLarge(format!(
                        "footprint mask has {} bytes for {pixels} pixels",
                        mask.len()
                    )));
                }
                let mut words = vec![0u32; pixels.div_ceil(32)];
                for (p, m) in mask.iter().enumerate() {
                    if *m != 0 {
                        words[p / 32] |= 1 << (p % 32);
                    }
                }
                Some(
                    gpu.device
                        .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                            label: Some("keyer footprint"),
                            contents: &u32_bytes(&words),
                            usage: wgpu::BufferUsages::STORAGE,
                        }),
                )
            }
        };
        Ok(Frame {
            width,
            height,
            layout,
            buf,
            footprint,
        })
    }

    /// Writes `view` into this frame's existing buffer: the per-frame path
    /// of a long-running render, with no GPU allocation (`scratch` is the
    /// caller's reused byte buffer). Returns `false`, changing nothing,
    /// when `view` does not fit this frame (raster, layout, or a frame
    /// uploaded with a footprint); the caller then uploads afresh.
    pub fn rewrite(
        &mut self,
        gpu: &GpuContext,
        view: &FrameView<'_>,
        scratch: &mut Vec<u8>,
    ) -> Result<bool, GpuError> {
        view.check()
            .map_err(|e| GpuError::TooLarge(format!("frame: {e}")))?;
        let layout = match view {
            FrameView::Planar16(_) => PixelLayout::Planar16,
            FrameView::V210(_) => PixelLayout::V210,
        };
        if view.width() != self.width
            || view.height() != self.height
            || layout != self.layout
            || self.footprint.is_some()
        {
            return Ok(false);
        }
        scratch.clear();
        match view {
            FrameView::Planar16(p) => {
                for plane in [p.y, p.cb, p.cr] {
                    for s in plane {
                        scratch.extend_from_slice(&s.to_le_bytes());
                    }
                }
            }
            FrameView::V210(v) => {
                scratch.extend_from_slice(
                    &v.bytes[..v210_row_bytes(self.width) * self.height as usize],
                );
            }
        }
        if scratch.len() as u64 != self.buf.size() {
            return Ok(false);
        }
        gpu.queue.write_buffer(&self.buf, 0, scratch);
        Ok(true)
    }

    pub fn has_footprint(&self) -> bool {
        self.footprint.is_some()
    }

    /// Writes a raw picture straight into this frame's buffer: the frame
    /// ring's bytes in `layout` (`Planar16`: the Y, Cb and Cr planes of
    /// little-endian samples, as `PlanarFrame::to_bytes` lays them out;
    /// `V210`: the rows), with no conversion. Returns `false`, changing
    /// nothing, when the picture does not fit this frame (size, layout, or
    /// a frame uploaded with a footprint).
    pub fn rewrite_raw(
        &mut self,
        gpu: &GpuContext,
        layout: PixelLayout,
        width: u32,
        height: u32,
        bytes: &[u8],
    ) -> bool {
        if width != self.width
            || height != self.height
            || layout != self.layout
            || self.footprint.is_some()
            || bytes.len() as u64 != self.buf.size()
        {
            return false;
        }
        gpu.queue.write_buffer(&self.buf, 0, bytes);
        true
    }

    /// The raw frame words (for the compositor's texture-through pass).
    pub(crate) fn buffer(&self) -> &wgpu::Buffer {
        &self.buf
    }
}

/// The matte: one `u16` per pixel, two per `u32` word, pixel `2k` in the low
/// half, `ceil(w h / 2)` words.
pub struct Matte {
    pub width: u32,
    pub height: u32,
    buf: wgpu::Buffer,
}

impl Matte {
    pub fn new(gpu: &GpuContext, raster: ImageSize) -> Result<Matte, GpuError> {
        let words = (raster.width as u64 * raster.height as u64).div_ceil(2);
        if words == 0 {
            return Err(GpuError::TooLarge("matte of zero pixels".into()));
        }
        let buf = gpu.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("keyer matte"),
            size: words * 4,
            usage: wgpu::BufferUsages::STORAGE
                | wgpu::BufferUsages::COPY_SRC
                | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        Ok(Matte {
            width: raster.width,
            height: raster.height,
            buf,
        })
    }

    /// Words of the packed matte.
    pub fn words(&self) -> u64 {
        (u64::from(self.width) * u64::from(self.height)).div_ceil(2)
    }

    /// The packed matte words (for the compositor's alpha pass).
    pub(crate) fn buffer(&self) -> &wgpu::Buffer {
        &self.buf
    }

    /// Uploads a matte computed elsewhere (a clip's exact matte, a test):
    /// one `u16` per pixel, row-major, `65535` = field.
    pub fn write(&self, gpu: &GpuContext, matte: &[u16]) {
        let n = (self.width as usize * self.height as usize).min(matte.len());
        let mut bytes = Vec::with_capacity(self.words() as usize * 4);
        for v in &matte[..n] {
            bytes.extend_from_slice(&v.to_le_bytes());
        }
        bytes.resize(self.words() as usize * 4, 0);
        gpu.queue.write_buffer(&self.buf, 0, &bytes);
    }

    /// Reads the matte back: one `u16` per pixel, row-major.
    pub fn read_back(&self, gpu: &GpuContext) -> Result<Vec<u16>, GpuError> {
        let bytes = gpu.read_buffer(&self.buf, self.words() * 4)?;
        let n = self.width as usize * self.height as usize;
        let mut out = Vec::with_capacity(n);
        for px in bytes.as_chunks::<2>().0 {
            if out.len() == n {
                break;
            }
            out.push(u16::from_le_bytes(*px));
        }
        Ok(out)
    }
}

/// `Params` of `keyer.wgsl`.
fn params(frame: &Frame) -> [u32; 8] {
    let pixels = frame.width * frame.height;
    [
        frame.width,
        frame.height,
        match frame.layout {
            PixelLayout::Planar16 => 0,
            PixelLayout::V210 => 1,
        },
        u32::from(frame.footprint.is_some()),
        (v210_row_bytes(frame.width) / 4) as u32,
        pixels,
        pixels.div_ceil(2),
        0,
    ]
}

/// The GPU colour keyer for one raster size.
pub struct ColourKeyer {
    device: wgpu::Device,
    queue: wgpu::Queue,
    raster: ImageSize,
    lut: wgpu::Buffer,
    raw: wgpu::Buffer,
    stats: wgpu::Buffer,
    params_buf: wgpu::Buffer,
    bake_params: wgpu::Buffer,
    plate: Option<wgpu::Buffer>,
    no_plate: wgpu::Buffer,
    difference_buf: wgpu::Buffer,
    /// Bound as the footprint when a frame has none (never read then).
    no_footprint: wgpu::Buffer,
    bake_layout: wgpu::BindGroupLayout,
    key_layout: wgpu::BindGroupLayout,
    filter_layout: wgpu::BindGroupLayout,
    bake: wgpu::ComputePipeline,
    key: wgpu::ComputePipeline,
    filter: wgpu::ComputePipeline,
    baked_revision: Option<u64>,
    last_bake_ms: Option<f64>,
    last_submission_ms: Option<f64>,
    last_counts: Counts,
}

impl ColourKeyer {
    pub fn new(gpu: &GpuContext, raster: ImageSize) -> Result<ColourKeyer, GpuError> {
        let device = &gpu.device;
        let pixels = u64::from(raster.width) * u64::from(raster.height);
        if raster.width == 0 || raster.height == 0 || !raster.width.is_multiple_of(2) {
            return Err(GpuError::TooLarge(format!(
                "raster {}x{} (width must be even and both > 0)",
                raster.width, raster.height
            )));
        }
        let limit = device.limits().max_storage_buffer_binding_size;
        if pixels * 4 > limit || (LUT_LEN as u64) * 4 > limit {
            return Err(GpuError::TooLarge(format!(
                "raster {}x{} (storage limit {limit} bytes)",
                raster.width, raster.height
            )));
        }
        let storage = |label: &str, size: u64, extra: wgpu::BufferUsages| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(label),
                size,
                usage: wgpu::BufferUsages::STORAGE | extra,
                mapped_at_creation: false,
            })
        };
        let lut = storage(
            "keyer lut",
            LUT_LEN as u64 * 4,
            wgpu::BufferUsages::COPY_SRC,
        );
        let raw = storage("keyer raw key", pixels * 4, wgpu::BufferUsages::empty());
        let stats = storage(
            "keyer stats",
            STATS_BYTES,
            wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::COPY_SRC,
        );
        let no_footprint = storage("keyer no footprint", 4, wgpu::BufferUsages::empty());
        let uniform = |label: &str, size: u64| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(label),
                size,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            })
        };
        let params_buf = uniform("keyer params", PARAMS_BYTES);
        let bake_params = uniform("keyer bake params", 16);
        let no_plate = storage("keyer no plate", 16, wgpu::BufferUsages::empty());
        let difference_buf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("keyer difference"),
            contents: &f32_bytes(&[1.0, 1.0, 1.0, 24.0, 0.0, 0.0, 0.0, 64.0, 2.0, 0.0, 0.0, 0.0]),
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        });

        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("keyer.wgsl"),
            source: wgpu::ShaderSource::Wgsl(KEYER_SHADER_SOURCE.into()),
        });
        let entry = |binding, ty| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::COMPUTE,
            ty: wgpu::BindingType::Buffer {
                ty,
                has_dynamic_offset: false,
                min_binding_size: None,
            },
            count: None,
        };
        let uni = wgpu::BufferBindingType::Uniform;
        let ro = wgpu::BufferBindingType::Storage { read_only: true };
        let rw = wgpu::BufferBindingType::Storage { read_only: false };
        let bake_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("keyer bake"),
            entries: &[entry(0, uni), entry(1, ro), entry(2, rw), entry(3, ro)],
        });
        let key_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("keyer key"),
            entries: &[
                entry(0, uni),
                entry(1, ro),
                entry(2, ro),
                entry(3, rw),
                entry(4, ro),
                entry(5, uni),
            ],
        });
        let filter_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("keyer filter"),
            entries: &[
                entry(0, uni),
                entry(1, ro),
                entry(2, ro),
                entry(3, rw),
                entry(4, rw),
            ],
        });
        let pipeline = |label: &str, layout: &wgpu::BindGroupLayout, entry_point: &str| {
            let pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some(label),
                bind_group_layouts: &[Some(layout)],
                immediate_size: 0,
            });
            device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some(label),
                layout: Some(&pl),
                module: &module,
                entry_point: Some(entry_point),
                compilation_options: Default::default(),
                cache: None,
            })
        };
        let bake = pipeline("keyer bake", &bake_layout, "cs_bake_lut");
        let key = pipeline("keyer key", &key_layout, "cs_key");
        let filter = pipeline("keyer filter", &filter_layout, "cs_filter");
        Ok(ColourKeyer {
            device: device.clone(),
            queue: gpu.queue.clone(),
            raster,
            lut,
            raw,
            stats,
            params_buf,
            bake_params,
            plate: None,
            no_plate,
            difference_buf,
            no_footprint,
            bake_layout,
            key_layout,
            filter_layout,
            bake,
            key,
            filter,
            baked_revision: None,
            last_bake_ms: None,
            last_submission_ms: None,
            last_counts: Counts::default(),
        })
    }

    /// Explicitly uploads an immutable drawn plate; `None` releases it. A
    /// failed upload leaves the previous view in force. Use this keyer's GPU.
    pub fn set_plate(
        &mut self,
        gpu: &GpuContext,
        view: Option<&PlateView>,
    ) -> Result<(), GpuError> {
        let Some(view) = view else {
            self.plate = None;
            return Ok(());
        };
        view.check()
            .map_err(|e| GpuError::TooLarge(format!("plate: {e}")))?;
        if view.width != self.raster.width || view.height != self.raster.height {
            return Err(GpuError::TooLarge(
                "plate view raster differs from keyer".into(),
            ));
        }
        let n = view.valid.len();
        if n as u64 * 16 > self.device.limits().max_storage_buffer_binding_size {
            return Err(GpuError::TooLarge(
                "plate view exceeds storage binding limit".into(),
            ));
        }
        let mut data = Vec::with_capacity(n * 4);
        for i in 0..n {
            data.extend_from_slice(&[view.y[i], view.cb[i], view.cr[i], f32::from(view.valid[i])]);
        }
        self.plate = Some(
            gpu.device
                .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                    label: Some("keyer plate view"),
                    contents: &f32_bytes(&data),
                    usage: wgpu::BufferUsages::STORAGE,
                }),
        );
        Ok(())
    }

    /// Cheap per-frame uniform update. `None` or invalid parameters disable
    /// the difference path (validate presets with `check` before publishing).
    pub fn set_difference(&mut self, params: Option<&DifferenceParams>, correction: Correction) {
        let params = params.filter(|p| p.check().is_ok() && correction.check().is_ok());
        let enabled = params.is_some();
        let p = params.copied().unwrap_or_default();
        let c = if enabled {
            correction
        } else {
            Correction::IDENTITY
        };
        self.queue.write_buffer(
            &self.difference_buf,
            0,
            &f32_bytes(&[
                c.gain[0],
                c.gain[1],
                c.gain[2],
                p.d_lo,
                c.offset[0],
                c.offset[1],
                c.offset[2],
                p.d_hi,
                p.w_c,
                if p.mode == Combine::Difference {
                    1.0
                } else {
                    0.0
                },
                if enabled { 1.0 } else { 0.0 },
                0.0,
            ]),
        );
    }

    pub fn raster(&self) -> ImageSize {
        self.raster
    }

    /// The preset revision whose LUT is baked, if any.
    pub fn baked_revision(&self) -> Option<u64> {
        self.baked_revision
    }

    /// Wall time of the last bake submission, ms (rough cost).
    pub fn last_bake_ms(&self) -> Option<f64> {
        self.last_bake_ms
    }

    /// Wall time of the last keyer submission (lookup + median + stats,
    /// without upload or readback), ms. A rough cost, not a timing result.
    pub fn last_submission_ms(&self) -> Option<f64> {
        self.last_submission_ms
    }

    /// The exact counts behind the last [`MatteStats`].
    pub fn last_counts(&self) -> Counts {
        self.last_counts
    }

    fn wait(&self) -> Result<(), GpuError> {
        self.device
            .poll(wgpu::PollType::wait_indefinitely())
            .map(|_| ())
            .map_err(|e| GpuError::Poll(e.to_string()))
    }

    /// Bakes the LUT for `preset` on the GPU (always; call it when the
    /// revision changes). Invalid presets are refused.
    pub fn set_preset(&mut self, preset: &KeyerPreset) -> Result<(), MatteError> {
        preset
            .check()
            .map_err(|e| MatteError::Unavailable(format!("preset: {e}")))?;
        let n = preset.include.len() + preset.exclude.len();
        if n > MAX_ENTRIES {
            return Err(MatteError::Unavailable(format!(
                "preset has {n} entries (limit {MAX_ENTRIES})"
            )));
        }
        let mut data: Vec<f32> = Vec::with_capacity(n * ENTRY_BYTES / 4);
        for e in preset.include.iter().chain(&preset.exclude) {
            let c = e.centre;
            data.extend_from_slice(&[
                f32::from(c.y),
                f32::from(c.cb),
                f32::from(c.cr),
                0.0,
                e.inner[0],
                e.inner[1],
                e.inner[2],
                0.0,
                e.outer[0],
                e.outer[1],
                e.outer[2],
                0.0,
            ]);
        }
        let entries = self
            .device
            .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("keyer entries"),
                contents: &f32_bytes(&data),
                usage: wgpu::BufferUsages::STORAGE,
            });
        // Blend pairs (D-027 l): include-entry index pairs, flat; a storage
        // binding cannot be empty, so no pairs still uploads one zero pair.
        let pair_list = blend_pairs(preset);
        let mut pair_words: Vec<u32> = pair_list
            .iter()
            .flat_map(|(i, j)| [*i as u32, *j as u32])
            .collect();
        if pair_words.is_empty() {
            pair_words = vec![0, 0];
        }
        let pairs = self
            .device
            .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("keyer blend pairs"),
                contents: &u32_bytes(&pair_words),
                usage: wgpu::BufferUsages::STORAGE,
            });
        self.queue.write_buffer(
            &self.bake_params,
            0,
            &u32_bytes(&[
                preset.include.len() as u32,
                preset.exclude.len() as u32,
                pair_list.len() as u32,
                0,
            ]),
        );
        let group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("keyer bake"),
            layout: &self.bake_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: self.bake_params.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: entries.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: self.lut.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: pairs.as_entire_binding(),
                },
            ],
        });
        let mut enc = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("keyer bake"),
            });
        {
            let mut cp = enc.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("keyer bake"),
                timestamp_writes: None,
            });
            cp.set_pipeline(&self.bake);
            cp.set_bind_group(0, &group, &[]);
            cp.dispatch_workgroups((LUT_LEN as u32).div_ceil(64), 1, 1);
        }
        // Flush the parameter write, then time the bake alone.
        self.queue.submit([]);
        let t0 = Instant::now();
        self.queue.submit([enc.finish()]);
        self.wait()
            .map_err(|e| MatteError::Unavailable(e.to_string()))?;
        self.last_bake_ms = Some(t0.elapsed().as_secs_f64() * 1e3);
        self.baked_revision = Some(preset.revision);
        Ok(())
    }

    /// Reads the baked LUT back (tests).
    pub fn read_lut(&self, gpu: &GpuContext) -> Result<Vec<f32>, GpuError> {
        let bytes = gpu.read_buffer(&self.lut, LUT_LEN as u64 * 4)?;
        Ok(bytes
            .as_chunks::<4>()
            .0
            .iter()
            .map(|b| f32::from_le_bytes(*b))
            .collect())
    }

    fn run(&mut self, frame: &Frame, out: &Matte) -> Result<Counts, GpuError> {
        let mut p = params(frame);
        p[7] = u32::from(self.plate.is_some());
        self.queue.write_buffer(&self.params_buf, 0, &u32_bytes(&p));
        self.queue
            .write_buffer(&self.stats, 0, &[0u8; STATS_BYTES as usize]);
        let key_group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("keyer key"),
            layout: &self.key_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: self.params_buf.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: frame.buf.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: self.lut.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: self.raw.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 4,
                    resource: self
                        .plate
                        .as_ref()
                        .unwrap_or(&self.no_plate)
                        .as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 5,
                    resource: self.difference_buf.as_entire_binding(),
                },
            ],
        });
        let footprint = frame.footprint.as_ref().unwrap_or(&self.no_footprint);
        let filter_group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("keyer filter"),
            layout: &self.filter_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: self.params_buf.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: self.raw.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: footprint.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: out.buf.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 4,
                    resource: self.stats.as_entire_binding(),
                },
            ],
        });
        let mut enc = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("keyer"),
            });
        {
            let mut cp = enc.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("keyer key"),
                timestamp_writes: None,
            });
            cp.set_pipeline(&self.key);
            cp.set_bind_group(0, &key_group, &[]);
            cp.dispatch_workgroups(frame.width.div_ceil(16), frame.height.div_ceil(16), 1);
        }
        {
            let mut cp = enc.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("keyer filter"),
                timestamp_writes: None,
            });
            cp.set_pipeline(&self.filter);
            cp.set_bind_group(0, &filter_group, &[]);
            cp.dispatch_workgroups(p[6].div_ceil(256), 1, 1);
        }
        // Flush the parameter and zeroing writes, then time the keyer alone.
        self.queue.submit([]);
        let t0 = Instant::now();
        self.queue.submit([enc.finish()]);
        self.wait()?;
        self.last_submission_ms = Some(t0.elapsed().as_secs_f64() * 1e3);
        // The counters: a small separate readback.
        let staging = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("keyer stats readback"),
            size: STATS_BYTES,
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let mut enc = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("keyer stats readback"),
            });
        enc.copy_buffer_to_buffer(&self.stats, 0, &staging, 0, STATS_BYTES);
        self.queue.submit([enc.finish()]);
        let (tx, rx) = std::sync::mpsc::channel();
        staging
            .slice(..)
            .map_async(wgpu::MapMode::Read, move |r| drop(tx.send(r)));
        self.wait()?;
        rx.recv()
            .map_err(|e| GpuError::Map(e.to_string()))?
            .map_err(|e| GpuError::Map(e.to_string()))?;
        let counts = {
            let view = staging
                .get_mapped_range(..)
                .map_err(|e| GpuError::Map(e.to_string()))?;
            let w = |k: usize| {
                u64::from(u32::from_le_bytes([
                    view[4 * k],
                    view[4 * k + 1],
                    view[4 * k + 2],
                    view[4 * k + 3],
                ]))
            };
            Counts {
                footprint: w(0),
                paintable: w(1),
                uncertain: w(2),
            }
        };
        staging.unmap();
        Ok(counts)
    }
}

impl MatteStage for ColourKeyer {
    type Frame = Frame;
    type Matte = Matte;

    fn name(&self) -> &str {
        "colour-keyer"
    }

    /// One submission: lookup, median, pack and counters. Fails without a
    /// baked LUT for `ctx.preset_revision`, or when `frame` or `out` is not
    /// this keyer's raster.
    fn compute(
        &mut self,
        frame: &Frame,
        ctx: &MatteContext<'_>,
        out: &mut Matte,
    ) -> Result<MatteStats, MatteError> {
        if self.baked_revision != Some(ctx.preset_revision) {
            return Err(MatteError::Unavailable(format!(
                "preset revision {} is not baked (baked: {:?})",
                ctx.preset_revision, self.baked_revision
            )));
        }
        let same = |w: u32, h: u32| w == self.raster.width && h == self.raster.height;
        if !same(frame.width, frame.height) || !same(out.width, out.height) {
            return Err(MatteError::Unavailable(format!(
                "frame {}x{} or matte {}x{} is not the keyer's raster {}x{}",
                frame.width,
                frame.height,
                out.width,
                out.height,
                self.raster.width,
                self.raster.height
            )));
        }
        let counts = self
            .run(frame, out)
            .map_err(|e| MatteError::Unavailable(e.to_string()))?;
        self.last_counts = counts;
        Ok(counts.stats())
    }
}
