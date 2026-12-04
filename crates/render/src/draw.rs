//! Drawing field graphics into a layer on the GPU (docs/SPEC.md §11.2; card
//! M1-06), offline: one call draws one frame and reads the layer back.
//!
//! Alpha here is `coverage x opacity x gain`. `gain` is the caller's product
//! of the other SPEC §11.2 factors that are not per pixel (confidence gate,
//! operator fade); the per-pixel matte and texture-through are applied by
//! the compositor (card M2-05, [`crate::compositor`]), which reads the two
//! textures this pass leaves on the GPU: the premultiplied R'G'B'A layer
//! and an auxiliary target carrying, premultiplied and blended "over" like
//! a colour, the texture-through weight `tau x alpha` (red) and the
//! under-foreground share `under x alpha` (green). Dividing by alpha gives
//! the alpha-weighted mean `tau` of the styles covering the pixel and the
//! share of its alpha that the occlusion matte applies to (`Plane`).

use crate::drape::{
    DrapeStats, DrapedOutline, EdgeKind, ShapeError, ViewRegion, drape_outline, shape_outline,
};
use crate::gpu::{
    GpuContext, GpuError, f16_to_f32, f32_bytes, f32_to_f16, frame_uniform, u32_bytes,
};
use notele_core::camera::CameraModel;
use notele_core::field::Surface;
use notele_core::geometry::{ImagePoint, ImageSize};
use notele_core::scene::{Graphic, GraphicId, Plane, Style};
use std::fmt;
use wgpu::util::DeviceExt;

const LAYER_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;
/// The second cover target: `tau x alpha` in red, alpha in alpha (so the
/// "over" blend matches the layer's), green and blue unused.
const AUX_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;
const DISTANCE_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::R16Float;
const STENCIL_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Stencil8;
/// Cleared distance: "no outline segment within reach".
const FAR_PX: f64 = 1.0e4;
/// Edge quads reach this far beyond the ramp's outer half, px.
const EDGE_QUAD_PAD_PX: f32 = 1.0;
/// Widest edge ramp accepted, px.
pub const MAX_EDGE_PX: f32 = 64.0;

/// One graphic to draw this frame.
#[derive(Clone, Copy, Debug)]
pub struct DrawItem<'a> {
    pub graphic: &'a Graphic,
    /// Product of the non-per-pixel alpha factors (gate x operator fade),
    /// `0.0..=1.0`. Zero skips the graphic.
    pub gain: f32,
}

/// Why a frame could not be drawn. Nothing is drawn when any item is bad:
/// a frame with a wrong graphic is worse than a frame without graphics.
#[derive(Clone, Debug, PartialEq)]
pub enum DrawError {
    Shape {
        graphic: GraphicId,
        error: ShapeError,
    },
    /// Colour outside `0..=1`, opacity outside `0..=1`, edge width outside
    /// `0..=MAX_EDGE_PX`, gain outside `0..=1`, or a non-finite value.
    Style {
        graphic: GraphicId,
    },
    /// The camera's raster is not the renderer's.
    RasterMismatch {
        renderer: ImageSize,
        camera: ImageSize,
    },
    /// The lens model does not cover the raster for this frame.
    NoViewRegion,
    Gpu(GpuError),
}

impl fmt::Display for DrawError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            DrawError::Shape { graphic, error } => write!(f, "graphic {}: {error}", graphic.0),
            DrawError::Style { graphic } => write!(
                f,
                "graphic {}: style or gain out of range (colour, opacity, gain 0..=1; edge 0..={MAX_EDGE_PX} px)",
                graphic.0
            ),
            DrawError::RasterMismatch { renderer, camera } => write!(
                f,
                "camera raster {}x{} differs from the renderer's {}x{}",
                camera.width, camera.height, renderer.width, renderer.height
            ),
            DrawError::NoViewRegion => {
                write!(f, "lens model is not valid over the raster for this frame")
            }
            DrawError::Gpu(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for DrawError {}

impl From<GpuError> for DrawError {
    fn from(e: GpuError) -> Self {
        DrawError::Gpu(e)
    }
}

/// What happened to one item.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ItemStats {
    /// Drawn (in view, gain above zero).
    pub drawn: bool,
    /// Outline vertices uploaded.
    pub vertices: usize,
    /// Anti-aliased outline edges uploaded.
    pub edges: usize,
    /// Tessellation shortfalls and the item's worst accepted chord, px
    /// (`chord_max_px`, SPEC §4.8).
    pub drape: DrapeStats,
}

/// A layer read back to the CPU: premultiplied R'G'B'A, row-major, `f32`
/// values of the GPU's half floats, plus per pixel the premultiplied
/// texture-through weight `tau x alpha` and under-foreground share
/// `under x alpha` (`aux[0]`, `aux[1]`; SPEC §11.2; read by the
/// compositor's CPU reference).
#[derive(Clone, Debug, PartialEq)]
pub struct Layer {
    pub raster: ImageSize,
    pub rgba: Vec<[f32; 4]>,
    pub aux: Vec<[f32; 2]>,
}

impl Layer {
    /// Alpha of pixel `(i, j)`; `None` off the raster.
    pub fn alpha(&self, i: i64, j: i64) -> Option<f32> {
        let (w, h) = (i64::from(self.raster.width), i64::from(self.raster.height));
        if i < 0 || j < 0 || i >= w || j >= h {
            return None;
        }
        self.rgba.get((j * w + i) as usize).map(|p| p[3])
    }

    /// Alpha interpolated bilinearly between pixel centres at image
    /// position `p` (SPEC §4.4: pixel `(i, j)` is centred on
    /// `(i + 0.5, j + 0.5)`). `None` unless all four neighbours exist.
    pub fn bilinear_alpha(&self, p: ImagePoint) -> Option<f64> {
        let (x, y) = (p.u - 0.5, p.v - 0.5);
        if !(x.is_finite() && y.is_finite()) {
            return None;
        }
        let (i, j) = (x.floor(), y.floor());
        let (fx, fy) = (x - i, y - j);
        let (i, j) = (i as i64, j as i64);
        let a00 = f64::from(self.alpha(i, j)?);
        let a10 = f64::from(self.alpha(i + 1, j)?);
        let a01 = f64::from(self.alpha(i, j + 1)?);
        let a11 = f64::from(self.alpha(i + 1, j + 1)?);
        Some(
            a00 * (1.0 - fx) * (1.0 - fy)
                + a10 * fx * (1.0 - fy)
                + a01 * (1.0 - fx) * fy
                + a11 * fx * fy,
        )
    }
}

fn style_ok(s: &Style, gain: f32) -> bool {
    let unit = |v: f32| v.is_finite() && (0.0..=1.0).contains(&v);
    unit(s.colour.r)
        && unit(s.colour.g)
        && unit(s.colour.b)
        && unit(s.opacity)
        && unit(s.texture_through)
        && unit(gain)
        && s.edge_px.is_finite()
        && (0.0..=MAX_EDGE_PX).contains(&s.edge_px)
}

/// Draws field graphics for one raster size.
pub struct FieldGraphicsRenderer {
    raster: ImageSize,
    layer: wgpu::Texture,
    layer_view: wgpu::TextureView,
    aux: wgpu::Texture,
    aux_view: wgpu::TextureView,
    distance_view: wgpu::TextureView,
    stencil_view: wgpu::TextureView,
    frame_buf: wgpu::Buffer,
    paint_layout: wgpu::BindGroupLayout,
    distance_group: wgpu::BindGroup,
    fill: wgpu::RenderPipeline,
    edge: wgpu::RenderPipeline,
    cover_inside: wgpu::RenderPipeline,
    cover_outside: wgpu::RenderPipeline,
}

impl FieldGraphicsRenderer {
    pub fn new(gpu: &GpuContext, raster: ImageSize) -> Result<FieldGraphicsRenderer, GpuError> {
        let max = gpu.device.limits().max_texture_dimension_2d;
        if raster.width == 0 || raster.height == 0 || raster.width > max || raster.height > max {
            return Err(GpuError::TooLarge(format!(
                "raster {}x{} (limit {max})",
                raster.width, raster.height
            )));
        }
        let device = &gpu.device;
        let size = wgpu::Extent3d {
            width: raster.width,
            height: raster.height,
            depth_or_array_layers: 1,
        };
        let texture = |label: &str, format, usage| {
            device.create_texture(&wgpu::TextureDescriptor {
                label: Some(label),
                size,
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage,
                view_formats: &[],
            })
        };
        // COPY_DST: `write_layer` uploads a hand-made layer for tests of the
        // passes that read these textures.
        let layer = texture(
            "layer",
            LAYER_FORMAT,
            wgpu::TextureUsages::RENDER_ATTACHMENT
                | wgpu::TextureUsages::COPY_SRC
                | wgpu::TextureUsages::COPY_DST
                | wgpu::TextureUsages::TEXTURE_BINDING,
        );
        let aux = texture(
            "layer aux",
            AUX_FORMAT,
            wgpu::TextureUsages::RENDER_ATTACHMENT
                | wgpu::TextureUsages::COPY_SRC
                | wgpu::TextureUsages::COPY_DST
                | wgpu::TextureUsages::TEXTURE_BINDING,
        );
        let distance = texture(
            "edge distance",
            DISTANCE_FORMAT,
            wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
        );
        let stencil = texture(
            "fill stencil",
            STENCIL_FORMAT,
            wgpu::TextureUsages::RENDER_ATTACHMENT,
        );
        let layer_view = layer.create_view(&wgpu::TextureViewDescriptor::default());
        let aux_view = aux.create_view(&wgpu::TextureViewDescriptor::default());
        let distance_view = distance.create_view(&wgpu::TextureViewDescriptor::default());
        let stencil_view = stencil.create_view(&wgpu::TextureViewDescriptor::default());
        let frame_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("frame"),
            size: crate::gpu::FRAME_UNIFORM_BYTES as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

        let uniform = |binding| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::VERTEX | wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Uniform,
                has_dynamic_offset: false,
                min_binding_size: None,
            },
            count: None,
        };
        let paint_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("frame and paint"),
            entries: &[uniform(0), uniform(1)],
        });
        let distance_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("edge distance"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Float { filterable: false },
                    view_dimension: wgpu::TextureViewDimension::D2,
                    multisampled: false,
                },
                count: None,
            }],
        });
        let distance_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("edge distance"),
            layout: &distance_layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::TextureView(&distance_view),
            }],
        });
        let geometry_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("geometry"),
            bind_group_layouts: &[Some(&paint_layout)],
            immediate_size: 0,
        });
        let cover_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("cover"),
            bind_group_layouts: &[Some(&paint_layout), Some(&distance_layout)],
            immediate_size: 0,
        });

        let module = gpu.shader();
        let stencil_face = |compare, pass_op| wgpu::StencilFaceState {
            compare,
            fail_op: wgpu::StencilOperation::Keep,
            depth_fail_op: wgpu::StencilOperation::Keep,
            pass_op,
        };
        let stencil_state = |compare, pass_op, write_mask| wgpu::DepthStencilState {
            format: STENCIL_FORMAT,
            depth_write_enabled: None,
            depth_compare: None,
            stencil: wgpu::StencilState {
                front: stencil_face(compare, pass_op),
                back: stencil_face(compare, pass_op),
                read_mask: 0xff,
                write_mask,
            },
            bias: wgpu::DepthBiasState::default(),
        };
        let primitive = wgpu::PrimitiveState {
            topology: wgpu::PrimitiveTopology::TriangleList,
            cull_mode: None,
            ..Default::default()
        };

        let fill = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("fill"),
            layout: Some(&geometry_layout),
            vertex: wgpu::VertexState {
                module,
                entry_point: Some("vs_fill"),
                compilation_options: Default::default(),
                buffers: &[Some(wgpu::VertexBufferLayout {
                    array_stride: 12,
                    step_mode: wgpu::VertexStepMode::Vertex,
                    attributes: &wgpu::vertex_attr_array![0 => Float32x3],
                })],
            },
            primitive,
            depth_stencil: Some(stencil_state(
                wgpu::CompareFunction::Always,
                wgpu::StencilOperation::Invert,
                0xff,
            )),
            multisample: wgpu::MultisampleState::default(),
            fragment: None,
            multiview_mask: None,
            cache: None,
        });

        let min_blend = wgpu::BlendComponent {
            src_factor: wgpu::BlendFactor::One,
            dst_factor: wgpu::BlendFactor::One,
            operation: wgpu::BlendOperation::Min,
        };
        let edge = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("edge distance"),
            layout: Some(&geometry_layout),
            vertex: wgpu::VertexState {
                module,
                entry_point: Some("vs_edge"),
                compilation_options: Default::default(),
                buffers: &[Some(wgpu::VertexBufferLayout {
                    array_stride: 24,
                    step_mode: wgpu::VertexStepMode::Instance,
                    attributes: &wgpu::vertex_attr_array![0 => Float32x3, 1 => Float32x3],
                })],
            },
            primitive,
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            fragment: Some(wgpu::FragmentState {
                module,
                entry_point: Some("fs_edge"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: DISTANCE_FORMAT,
                    blend: Some(wgpu::BlendState {
                        color: min_blend,
                        alpha: min_blend,
                    }),
                    write_mask: wgpu::ColorWrites::RED,
                })],
            }),
            multiview_mask: None,
            cache: None,
        });

        let cover = |label: &str, entry: &str, compare| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(label),
                layout: Some(&cover_layout),
                vertex: wgpu::VertexState {
                    module,
                    entry_point: Some("vs_cover"),
                    compilation_options: Default::default(),
                    buffers: &[],
                },
                primitive,
                depth_stencil: Some(stencil_state(compare, wgpu::StencilOperation::Keep, 0)),
                multisample: wgpu::MultisampleState::default(),
                fragment: Some(wgpu::FragmentState {
                    module,
                    entry_point: Some(entry),
                    compilation_options: Default::default(),
                    targets: &[
                        Some(wgpu::ColorTargetState {
                            format: LAYER_FORMAT,
                            blend: Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
                            write_mask: wgpu::ColorWrites::ALL,
                        }),
                        Some(wgpu::ColorTargetState {
                            format: AUX_FORMAT,
                            blend: Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
                            write_mask: wgpu::ColorWrites::ALL,
                        }),
                    ],
                }),
                multiview_mask: None,
                cache: None,
            })
        };
        let cover_inside = cover(
            "cover inside",
            "fs_cover_inside",
            wgpu::CompareFunction::NotEqual,
        );
        let cover_outside = cover(
            "cover outside",
            "fs_cover_outside",
            wgpu::CompareFunction::Equal,
        );

        Ok(FieldGraphicsRenderer {
            raster,
            layer,
            layer_view,
            aux,
            aux_view,
            distance_view,
            stencil_view,
            frame_buf,
            paint_layout,
            distance_group,
            fill,
            edge,
            cover_inside,
            cover_outside,
        })
    }

    pub fn raster(&self) -> ImageSize {
        self.raster
    }

    /// The premultiplied R'G'B'A layer texture as left by the last
    /// [`FieldGraphicsRenderer::encode`] (for the compositor's passes).
    pub fn layer_view(&self) -> &wgpu::TextureView {
        &self.layer_view
    }

    /// The auxiliary texture of the last encode: `tau x alpha` in red,
    /// `under x alpha` in green (see the module doc).
    pub fn aux_view(&self) -> &wgpu::TextureView {
        &self.aux_view
    }

    /// Drapes, clips and tessellates every item for `cam` on `surface`
    /// (CPU, `f64`) without touching the GPU.
    pub fn prepare(
        &self,
        cam: &CameraModel,
        surface: &dyn Surface,
        items: &[DrawItem<'_>],
    ) -> Result<Vec<DrapedOutline>, DrawError> {
        if cam.raster != self.raster {
            return Err(DrawError::RasterMismatch {
                renderer: self.raster,
                camera: cam.raster,
            });
        }
        let region = ViewRegion::for_frame(cam).ok_or(DrawError::NoViewRegion)?;
        let mut out = Vec::with_capacity(items.len());
        for item in items {
            let g = item.graphic;
            if !style_ok(&g.style, item.gain) {
                return Err(DrawError::Style { graphic: g.id });
            }
            let shape = |error| DrawError::Shape {
                graphic: g.id,
                error,
            };
            let o = shape_outline(&g.anchor, &g.shape).map_err(shape)?;
            out.push(drape_outline(cam, surface, &region, &o).map_err(shape)?);
        }
        Ok(out)
    }

    /// Draws one frame and reads the layer back. Items are composited in
    /// order, each over the ones before (premultiplied "over").
    pub fn draw(
        &self,
        gpu: &GpuContext,
        cam: &CameraModel,
        surface: &dyn Surface,
        items: &[DrawItem<'_>],
    ) -> Result<(Layer, Vec<ItemStats>), DrawError> {
        let mut enc = gpu
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("field graphics"),
            });
        let stats = self.encode(gpu, &mut enc, cam, surface, items)?;
        let layer = self.read_layer(gpu, enc)?;
        Ok((layer, stats))
    }

    /// Records the drawing of one frame into `enc` (clear, then every item
    /// in order, each over the ones before) without submitting; the layer
    /// and `tau x alpha` textures hold the result once `enc` has run. The
    /// compositor appends its own passes to the same encoder.
    pub fn encode(
        &self,
        gpu: &GpuContext,
        enc: &mut wgpu::CommandEncoder,
        cam: &CameraModel,
        surface: &dyn Surface,
        items: &[DrawItem<'_>],
    ) -> Result<Vec<ItemStats>, DrawError> {
        let prepared = self.prepare(cam, surface, items)?;
        let device = &gpu.device;
        gpu.queue
            .write_buffer(&self.frame_buf, 0, &f32_bytes(&frame_uniform(cam)));
        let clear = |view| {
            Some(wgpu::RenderPassColorAttachment {
                view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                    store: wgpu::StoreOp::Store,
                },
            })
        };
        enc.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("clear layer"),
            color_attachments: &[clear(&self.layer_view), clear(&self.aux_view)],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        let (w, h) = (f64::from(self.raster.width), f64::from(self.raster.height));
        let mut stats = Vec::with_capacity(items.len());
        for (item, d) in items.iter().zip(&prepared) {
            let mut st = ItemStats {
                drape: d.stats,
                ..Default::default()
            };
            let style = item.graphic.style;
            let band = 0.5 * style.edge_px + EDGE_QUAD_PAD_PX;
            let bounds = d.image_bounds().map(|b| {
                let pad = f64::from(band) + 1.0;
                [
                    (b[0] - pad).max(0.0),
                    (b[1] - pad).max(0.0),
                    (b[2] + pad).min(w),
                    (b[3] + pad).min(h),
                ]
            });
            let Some(bounds) = bounds.filter(|b| b[0] < b[2] && b[1] < b[3]) else {
                stats.push(st);
                continue;
            };
            if d.is_empty() || item.gain == 0.0 || style.opacity == 0.0 {
                stats.push(st);
                continue;
            }
            let rel32: Vec<f32> = d.rel.iter().flat_map(|r| r.map(|c| c as f32)).collect();
            let n = d.rel.len();
            let mut fan: Vec<u32> = Vec::with_capacity(3 * n);
            for i in 1..n - 1 {
                fan.extend_from_slice(&[0, i as u32, (i + 1) as u32]);
            }
            // Only outline edges get the anti-aliased ramp: clip edges lie
            // off the picture and a ring's two seam edges cancel in the fill.
            let mut edges: Vec<f32> = Vec::new();
            for i in 0..n {
                if d.kinds[i] == EdgeKind::Outline {
                    let j = (i + 1) % n;
                    edges.extend(d.rel[i].iter().chain(d.rel[j].iter()).map(|c| *c as f32));
                }
            }
            st.drawn = true;
            st.vertices = n;
            st.edges = edges.len() / 6;
            let paint = [
                style.colour.r,
                style.colour.g,
                style.colour.b,
                style.opacity * item.gain,
                style.edge_px,
                band,
                style.texture_through,
                match item.graphic.plane {
                    Plane::UnderForeground => 1.0,
                    Plane::OverAll => 0.0,
                },
                bounds[0] as f32,
                bounds[1] as f32,
                bounds[2] as f32,
                bounds[3] as f32,
            ];
            let init = |label: &str, bytes: &[u8], usage| {
                device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                    label: Some(label),
                    contents: bytes,
                    usage,
                })
            };
            let vbuf = init("outline", &f32_bytes(&rel32), wgpu::BufferUsages::VERTEX);
            let ibuf = init("fan", &u32_bytes(&fan), wgpu::BufferUsages::INDEX);
            let ebuf = (!edges.is_empty())
                .then(|| init("edges", &f32_bytes(&edges), wgpu::BufferUsages::VERTEX));
            let pbuf = init("paint", &f32_bytes(&paint), wgpu::BufferUsages::UNIFORM);
            let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("frame and paint"),
                layout: &self.paint_layout,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: self.frame_buf.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: pbuf.as_entire_binding(),
                    },
                ],
            });
            let stencil_attachment = |load| wgpu::RenderPassDepthStencilAttachment {
                view: &self.stencil_view,
                depth_ops: None,
                stencil_ops: Some(wgpu::Operations {
                    load,
                    store: wgpu::StoreOp::Store,
                }),
            };
            {
                let mut rp = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("fill"),
                    color_attachments: &[],
                    depth_stencil_attachment: Some(stencil_attachment(wgpu::LoadOp::Clear(0))),
                    timestamp_writes: None,
                    occlusion_query_set: None,
                    multiview_mask: None,
                });
                rp.set_pipeline(&self.fill);
                rp.set_bind_group(0, &group, &[]);
                rp.set_vertex_buffer(0, vbuf.slice(..));
                rp.set_index_buffer(ibuf.slice(..), wgpu::IndexFormat::Uint32);
                rp.draw_indexed(0..fan.len() as u32, 0, 0..1);
            }
            {
                let mut rp = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("edge distance"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &self.distance_view,
                        depth_slice: None,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Clear(wgpu::Color {
                                r: FAR_PX,
                                g: 0.0,
                                b: 0.0,
                                a: 0.0,
                            }),
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    depth_stencil_attachment: None,
                    timestamp_writes: None,
                    occlusion_query_set: None,
                    multiview_mask: None,
                });
                if let Some(ebuf) = &ebuf {
                    rp.set_pipeline(&self.edge);
                    rp.set_bind_group(0, &group, &[]);
                    rp.set_vertex_buffer(0, ebuf.slice(..));
                    rp.draw(0..6, 0..(edges.len() / 6) as u32);
                }
            }
            {
                let attach = |view| {
                    Some(wgpu::RenderPassColorAttachment {
                        view,
                        depth_slice: None,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Load,
                            store: wgpu::StoreOp::Store,
                        },
                    })
                };
                let mut rp = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("cover"),
                    color_attachments: &[attach(&self.layer_view), attach(&self.aux_view)],
                    depth_stencil_attachment: Some(stencil_attachment(wgpu::LoadOp::Load)),
                    timestamp_writes: None,
                    occlusion_query_set: None,
                    multiview_mask: None,
                });
                rp.set_bind_group(0, &group, &[]);
                rp.set_bind_group(1, &self.distance_group, &[]);
                rp.set_stencil_reference(0);
                rp.set_pipeline(&self.cover_inside);
                rp.draw(0..6, 0..1);
                rp.set_pipeline(&self.cover_outside);
                rp.draw(0..6, 0..1);
            }
            stats.push(st);
        }
        Ok(stats)
    }

    /// Replaces the layer and auxiliary textures with `layer` (as half
    /// floats, round to nearest even), as if an encode had drawn exactly
    /// it. For tests and tools that run the compositor's passes on a
    /// hand-made layer; the next [`FieldGraphicsRenderer::encode`] clears
    /// it. The write is queued and runs before later submissions.
    pub fn write_layer(&self, gpu: &GpuContext, layer: &Layer) -> Result<(), DrawError> {
        let pixels = (self.raster.width * self.raster.height) as usize;
        if layer.raster != self.raster || layer.rgba.len() != pixels || layer.aux.len() != pixels {
            return Err(DrawError::RasterMismatch {
                renderer: self.raster,
                camera: layer.raster,
            });
        }
        let mut rgba = Vec::with_capacity(pixels * 8);
        for p in &layer.rgba {
            for c in p {
                rgba.extend_from_slice(&f32_to_f16(*c).to_le_bytes());
            }
        }
        let mut aux = Vec::with_capacity(pixels * 8);
        for p in &layer.aux {
            for c in [p[0], p[1], 0.0, 0.0] {
                aux.extend_from_slice(&f32_to_f16(c).to_le_bytes());
            }
        }
        let extent = wgpu::Extent3d {
            width: self.raster.width,
            height: self.raster.height,
            depth_or_array_layers: 1,
        };
        for (texture, bytes) in [(&self.layer, &rgba), (&self.aux, &aux)] {
            gpu.queue.write_texture(
                wgpu::TexelCopyTextureInfo {
                    texture,
                    mip_level: 0,
                    origin: wgpu::Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                },
                bytes,
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(self.raster.width * 8),
                    rows_per_image: Some(self.raster.height),
                },
                extent,
            );
        }
        Ok(())
    }

    /// Reads the layer and `tau x alpha` textures back after `enc` has
    /// drawn them (submits `enc`).
    pub fn read_layer(
        &self,
        gpu: &GpuContext,
        mut enc: wgpu::CommandEncoder,
    ) -> Result<Layer, GpuError> {
        let align = wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
        let bpr = self.raster.width * 8;
        let padded = bpr.div_ceil(align) * align;
        let size = u64::from(padded) * u64::from(self.raster.height);
        let staging = gpu.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("layer readback"),
            size: 2 * size,
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let extent = wgpu::Extent3d {
            width: self.raster.width,
            height: self.raster.height,
            depth_or_array_layers: 1,
        };
        for (texture, offset) in [(&self.layer, 0), (&self.aux, size)] {
            enc.copy_texture_to_buffer(
                wgpu::TexelCopyTextureInfo {
                    texture,
                    mip_level: 0,
                    origin: wgpu::Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                },
                wgpu::TexelCopyBufferInfo {
                    buffer: &staging,
                    layout: wgpu::TexelCopyBufferLayout {
                        offset,
                        bytes_per_row: Some(padded),
                        rows_per_image: Some(self.raster.height),
                    },
                },
                extent,
            );
        }
        gpu.queue.submit([enc.finish()]);
        let bytes = gpu.map_staging(&staging)?;
        let pixels = (self.raster.width * self.raster.height) as usize;
        let mut rgba = Vec::with_capacity(pixels);
        let mut aux = Vec::with_capacity(pixels);
        let (layer_bytes, aux_bytes) = bytes.split_at(size as usize);
        for row in layer_bytes.chunks_exact(padded as usize) {
            for px in row[..bpr as usize].as_chunks::<8>().0 {
                let c = |k: usize| f16_to_f32(u16::from_le_bytes([px[2 * k], px[2 * k + 1]]));
                rgba.push([c(0), c(1), c(2), c(3)]);
            }
        }
        for row in aux_bytes.chunks_exact(padded as usize) {
            for px in row[..bpr as usize].as_chunks::<8>().0 {
                let c = |k: usize| f16_to_f32(u16::from_le_bytes([px[2 * k], px[2 * k + 1]]));
                aux.push([c(0), c(1)]);
            }
        }
        Ok(Layer {
            raster: self.raster,
            rgba,
            aux,
        })
    }
}
