//! THROWAWAY spike GPU path (wgpu): upload a 10-bit 4:2:2 frame, render the
//! graphics layer (or the synthetic field), key it over the video in
//! Y'CbCr, prepare the model input, read back.

use std::sync::mpsc;

use anyhow::{Context, Result, anyhow, bail};
use wgpu::util::DeviceExt;

use crate::camera::{CameraUniform, FIELD_WIDTH, YARD};

pub const MODEL_W: usize = 512;
pub const MODEL_H: usize = 288;
pub const MODEL_LEN: usize = 3 * MODEL_W * MODEL_H;
const GFX_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;

#[repr(C)]
#[derive(Clone, Copy, Debug, bytemuck::Pod, bytemuck::Zeroable)]
pub struct LineGpu {
    pub x: f32,
    pub half_w: f32,
    pub y0: f32,
    pub y1: f32,
    pub color: [f32; 4],
}

/// The spike's two hard-coded lines: line of scrimmage (blue) on the 25 and
/// first-down line (yellow) on the 35, sideline to sideline.
pub fn spike_lines() -> [LineGpu; 2] {
    [
        LineGpu {
            x: 25.0 * YARD,
            half_w: 0.15,
            y0: 0.0,
            y1: FIELD_WIDTH,
            color: [0.15, 0.35, 1.0, 0.85],
        },
        LineGpu {
            x: 35.0 * YARD,
            half_w: 0.15,
            y0: 0.0,
            y1: FIELD_WIDTH,
            color: [1.0, 0.86, 0.0, 0.9],
        },
    ]
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Layer {
    /// Render the synthetic field opaque over a zero input (clip generator).
    Field,
    /// Render the lines over the uploaded video.
    Lines,
}

pub struct Gpu {
    pub device: wgpu::Device,
    pub queue: wgpu::Queue,
    pub info: wgpu::AdapterInfo,
    width: u32,
    height: u32,
    frame_bytes: u64,
    cam_buf: wgpu::Buffer,
    src_buf: wgpu::Buffer,
    dst_buf: wgpu::Buffer,
    model_buf: wgpu::Buffer,
    dst_staging: wgpu::Buffer,
    model_staging: wgpu::Buffer,
    gfx_tex: wgpu::Texture,
    gfx_view: wgpu::TextureView,
    render_bg: wgpu::BindGroup,
    compute_bg: wgpu::BindGroup,
    field_pipe: wgpu::RenderPipeline,
    line_pipe: wgpu::RenderPipeline,
    composite_pipe: wgpu::ComputePipeline,
    model_pipe: wgpu::ComputePipeline,
    field_vb: wgpu::Buffer,
    field_ib: wgpu::Buffer,
    field_indices: u32,
    line_vb: wgpu::Buffer,
    line_vertices: u32,
}

fn wait(device: &wgpu::Device) -> Result<()> {
    device
        .poll(wgpu::PollType::wait_indefinitely())
        .map_err(|e| anyhow!("device poll: {e}"))?;
    Ok(())
}

impl Gpu {
    pub fn new(width: u32, height: u32) -> Result<Gpu> {
        if !width.is_multiple_of(4) {
            bail!("width must be a multiple of 4");
        }
        let instance =
            wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env());
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            ..Default::default()
        }))
        .context("no GPU adapter (wgpu)")?;
        let info = adapter.get_info();
        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            label: Some("spike"),
            ..Default::default()
        }))
        .context("request_device")?;

        let frame_bytes = u64::from(width) * u64::from(height) * 4; // 4:2:2, 2 bytes/sample
        let storage = |label: &str, size: u64, extra: wgpu::BufferUsages| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(label),
                size,
                usage: wgpu::BufferUsages::STORAGE | extra,
                mapped_at_creation: false,
            })
        };
        let src_buf = storage("src", frame_bytes, wgpu::BufferUsages::COPY_DST);
        let dst_buf = storage("dst", frame_bytes, wgpu::BufferUsages::COPY_SRC);
        let model_buf = storage(
            "model_in",
            (MODEL_LEN * 4) as u64,
            wgpu::BufferUsages::COPY_SRC,
        );
        let staging = |label: &str, size: u64| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(label),
                size,
                usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            })
        };
        let dst_staging = staging("dst_staging", frame_bytes);
        let model_staging = staging("model_staging", (MODEL_LEN * 4) as u64);
        let cam_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("cam"),
            size: std::mem::size_of::<CameraUniform>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let lines = spike_lines();
        let lines_buf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("lines"),
            contents: bytemuck::cast_slice(&lines),
            usage: wgpu::BufferUsages::STORAGE,
        });
        let gfx_tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("gfx"),
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: GFX_FORMAT,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                | wgpu::TextureUsages::TEXTURE_BINDING
                | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let gfx_view = gfx_tex.create_view(&wgpu::TextureViewDescriptor::default());

        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("spike.wgsl"),
            source: wgpu::ShaderSource::Wgsl(include_str!("shaders.wgsl").into()),
        });

        let uniform_entry = |vis| wgpu::BindGroupLayoutEntry {
            binding: 0,
            visibility: vis,
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Uniform,
                has_dynamic_offset: false,
                min_binding_size: None,
            },
            count: None,
        };
        let storage_entry = |binding, vis, read_only| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: vis,
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Storage { read_only },
                has_dynamic_offset: false,
                min_binding_size: None,
            },
            count: None,
        };
        let vf = wgpu::ShaderStages::VERTEX | wgpu::ShaderStages::FRAGMENT;
        let cs = wgpu::ShaderStages::COMPUTE;
        let render_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("render"),
            entries: &[uniform_entry(vf), storage_entry(1, vf, true)],
        });
        let compute_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("compute"),
            entries: &[
                uniform_entry(cs),
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: cs,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: false },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                storage_entry(3, cs, true),
                storage_entry(4, cs, false),
                storage_entry(5, cs, false),
            ],
        });
        let render_bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("render"),
            layout: &render_bgl,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: cam_buf.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: lines_buf.as_entire_binding(),
                },
            ],
        });
        let compute_bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("compute"),
            layout: &compute_bgl,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: cam_buf.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::TextureView(&gfx_view),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: src_buf.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 4,
                    resource: dst_buf.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 5,
                    resource: model_buf.as_entire_binding(),
                },
            ],
        });
        let render_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("render"),
            bind_group_layouts: &[Some(&render_bgl)],
            immediate_size: 0,
        });
        let compute_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("compute"),
            bind_group_layouts: &[Some(&compute_bgl)],
            immediate_size: 0,
        });

        let vb_layout = [Some(wgpu::VertexBufferLayout {
            array_stride: 8,
            step_mode: wgpu::VertexStepMode::Vertex,
            attributes: &wgpu::vertex_attr_array![0 => Float32x2],
        })];
        let render_pipe = |label: &str, vs: &str, fs: &str, topology, blend| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(label),
                layout: Some(&render_layout),
                vertex: wgpu::VertexState {
                    module: &module,
                    entry_point: Some(vs),
                    compilation_options: Default::default(),
                    buffers: &vb_layout,
                },
                primitive: wgpu::PrimitiveState {
                    topology,
                    ..Default::default()
                },
                depth_stencil: None,
                multisample: wgpu::MultisampleState::default(),
                fragment: Some(wgpu::FragmentState {
                    module: &module,
                    entry_point: Some(fs),
                    compilation_options: Default::default(),
                    targets: &[Some(wgpu::ColorTargetState {
                        format: GFX_FORMAT,
                        blend,
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                }),
                multiview_mask: None,
                cache: None,
            })
        };
        let field_pipe = render_pipe(
            "field",
            "vs_field",
            "fs_field",
            wgpu::PrimitiveTopology::TriangleList,
            None,
        );
        let line_pipe = render_pipe(
            "line",
            "vs_line",
            "fs_line",
            wgpu::PrimitiveTopology::TriangleStrip,
            Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
        );
        let compute_pipe = |label: &str, entry: &str| {
            device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some(label),
                layout: Some(&compute_layout),
                module: &module,
                entry_point: Some(entry),
                compilation_options: Default::default(),
                cache: None,
            })
        };
        let composite_pipe = compute_pipe("composite", "cs_composite");
        let model_pipe = compute_pipe("model_in", "cs_model_in");

        // Stadium floor grid, field metres.
        let (gx, gy) = (120u32, 72u32);
        let (x0, x1, y0, y1) = (-16.0f32, 107.5f32, -10.0f32, 62.0f32);
        let mut verts: Vec<[f32; 2]> = Vec::new();
        for j in 0..=gy {
            for i in 0..=gx {
                verts.push([
                    x0 + (x1 - x0) * i as f32 / gx as f32,
                    y0 + (y1 - y0) * j as f32 / gy as f32,
                ]);
            }
        }
        let mut idx: Vec<u32> = Vec::new();
        for j in 0..gy {
            for i in 0..gx {
                let a = j * (gx + 1) + i;
                let b = a + 1;
                let c = a + gx + 1;
                let d = c + 1;
                idx.extend_from_slice(&[a, c, b, b, c, d]);
            }
        }
        let field_vb = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("field_vb"),
            contents: bytemuck::cast_slice(&verts),
            usage: wgpu::BufferUsages::VERTEX,
        });
        let field_ib = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("field_ib"),
            contents: bytemuck::cast_slice(&idx),
            usage: wgpu::BufferUsages::INDEX,
        });
        // Line strip: 96 segments along the line.
        let segs = 96u32;
        let mut lv: Vec<[f32; 2]> = Vec::new();
        for s in 0..=segs {
            let t = s as f32 / segs as f32;
            lv.push([-1.0, t]);
            lv.push([1.0, t]);
        }
        let line_vb = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("line_vb"),
            contents: bytemuck::cast_slice(&lv),
            usage: wgpu::BufferUsages::VERTEX,
        });

        Ok(Gpu {
            device,
            queue,
            info,
            width,
            height,
            frame_bytes,
            cam_buf,
            src_buf,
            dst_buf,
            model_buf,
            dst_staging,
            model_staging,
            gfx_tex,
            gfx_view,
            render_bg,
            compute_bg,
            field_pipe,
            line_pipe,
            composite_pipe,
            model_pipe,
            field_vb,
            field_ib,
            field_indices: idx.len() as u32,
            line_vb,
            line_vertices: lv.len() as u32,
        })
    }

    pub fn frame_bytes(&self) -> usize {
        self.frame_bytes as usize
    }

    /// Stage "upload": host frame -> GPU storage buffer, synchronised.
    pub fn upload(&self, frame: &[u8]) -> Result<()> {
        if frame.len() as u64 != self.frame_bytes {
            bail!("frame is {} bytes, want {}", frame.len(), self.frame_bytes);
        }
        self.queue.write_buffer(&self.src_buf, 0, frame);
        self.queue.submit([]);
        wait(&self.device)
    }

    /// Stage "render/composite": draw the layer, key it over the video,
    /// build the model input if asked. Synchronised.
    pub fn render(&self, cam: &CameraUniform, layer: Layer, model_input: bool) -> Result<()> {
        self.queue
            .write_buffer(&self.cam_buf, 0, bytemuck::bytes_of(cam));
        let mut enc = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("frame"),
            });
        {
            let clear = match layer {
                // "Stands" behind the field: opaque.
                Layer::Field => wgpu::Color {
                    r: 0.16,
                    g: 0.16,
                    b: 0.19,
                    a: 1.0,
                },
                Layer::Lines => wgpu::Color::TRANSPARENT,
            };
            let mut rp = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("gfx"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &self.gfx_view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(clear),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            rp.set_bind_group(0, &self.render_bg, &[]);
            match layer {
                Layer::Field => {
                    rp.set_pipeline(&self.field_pipe);
                    rp.set_vertex_buffer(0, self.field_vb.slice(..));
                    rp.set_index_buffer(self.field_ib.slice(..), wgpu::IndexFormat::Uint32);
                    rp.draw_indexed(0..self.field_indices, 0, 0..1);
                }
                Layer::Lines => {
                    rp.set_pipeline(&self.line_pipe);
                    rp.set_vertex_buffer(0, self.line_vb.slice(..));
                    rp.draw(0..self.line_vertices, 0..spike_lines().len() as u32);
                }
            }
        }
        {
            let mut cp = enc.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("composite"),
                timestamp_writes: None,
            });
            cp.set_bind_group(0, &self.compute_bg, &[]);
            cp.set_pipeline(&self.composite_pipe);
            cp.dispatch_workgroups((self.width / 4).div_ceil(16), self.height.div_ceil(16), 1);
            if model_input {
                cp.set_pipeline(&self.model_pipe);
                cp.dispatch_workgroups(
                    (MODEL_W as u32).div_ceil(16),
                    (MODEL_H as u32).div_ceil(16),
                    1,
                );
            }
        }
        self.queue.submit([enc.finish()]);
        wait(&self.device)
    }

    /// Stage "readback": composited frame (and model input) -> host.
    pub fn readback(&self, out: &mut [u8], model_in: Option<&mut [f32]>) -> Result<()> {
        if out.len() as u64 != self.frame_bytes {
            bail!(
                "output buffer is {} bytes, want {}",
                out.len(),
                self.frame_bytes
            );
        }
        let mut enc = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("readback"),
            });
        enc.copy_buffer_to_buffer(&self.dst_buf, 0, &self.dst_staging, 0, self.frame_bytes);
        if model_in.is_some() {
            enc.copy_buffer_to_buffer(
                &self.model_buf,
                0,
                &self.model_staging,
                0,
                (MODEL_LEN * 4) as u64,
            );
        }
        self.queue.submit([enc.finish()]);
        let (tx, rx) = mpsc::channel();
        let tx2 = tx.clone();
        self.dst_staging
            .slice(..)
            .map_async(wgpu::MapMode::Read, move |r| drop(tx.send(r)));
        let want = if model_in.is_some() {
            self.model_staging
                .slice(..)
                .map_async(wgpu::MapMode::Read, move |r| drop(tx2.send(r)));
            2
        } else {
            drop(tx2);
            1
        };
        wait(&self.device)?;
        for _ in 0..want {
            rx.recv()
                .context("map callback dropped")?
                .map_err(|e| anyhow!("map_async: {e}"))?;
        }
        {
            let view = self
                .dst_staging
                .get_mapped_range(..)
                .map_err(|e| anyhow!("{e}"))?;
            out.copy_from_slice(&view);
        }
        self.dst_staging.unmap();
        if let Some(m) = model_in {
            {
                let view = self
                    .model_staging
                    .get_mapped_range(..)
                    .map_err(|e| anyhow!("{e}"))?;
                m.copy_from_slice(bytemuck::cast_slice(&view));
            }
            self.model_staging.unmap();
        }
        Ok(())
    }

    /// Verification only: which pixels the graphics layer touched
    /// (alpha != 0), row-major, from the last `render`.
    pub fn layer_mask(&self) -> Result<Vec<bool>> {
        let bpr = self.width * 8; // Rgba16Float
        let padded = bpr.div_ceil(256) * 256;
        let size = u64::from(padded) * u64::from(self.height);
        let buf = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("mask_staging"),
            size,
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let mut enc = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("mask"),
            });
        enc.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture: &self.gfx_tex,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyBufferInfo {
                buffer: &buf,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(padded),
                    rows_per_image: Some(self.height),
                },
            },
            wgpu::Extent3d {
                width: self.width,
                height: self.height,
                depth_or_array_layers: 1,
            },
        );
        self.queue.submit([enc.finish()]);
        let (tx, rx) = mpsc::channel();
        buf.slice(..)
            .map_async(wgpu::MapMode::Read, move |r| drop(tx.send(r)));
        wait(&self.device)?;
        rx.recv()
            .context("map callback dropped")?
            .map_err(|e| anyhow!("map_async: {e}"))?;
        let mut mask = Vec::with_capacity((self.width * self.height) as usize);
        {
            let view = buf.get_mapped_range(..).map_err(|e| anyhow!("{e}"))?;
            for row in view.chunks_exact(padded as usize) {
                for px in row[..bpr as usize].as_chunks::<8>().0 {
                    // alpha is the 4th f16; +0 and -0 both mean untouched
                    let a = u16::from_le_bytes([px[6], px[7]]) & 0x7fff;
                    mask.push(a != 0);
                }
            }
        }
        buf.unmap();
        Ok(mask)
    }
}
