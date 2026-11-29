//! T-CONV, GPU part (docs/ACCEPTANCE.md T-CONV; docs/SPEC.md §4.8): the GPU
//! projection, given `f32` camera-relative geometry, agrees with the `f64`
//! reference projection of `notele-core` within [`GPU_AGREEMENT_LIMIT_PX`];
//! and the tessellated outlines stay within
//! [`crate::drape::TESSELLATION_LIMIT_PX`] of the true draped, distorted
//! projection.
//!
//! Poses come from [`notele_core::conformance::random_camera`], the same
//! generator as the T-CONV maths part (900 to 40 000 px focal length,
//! `k1` from -0.25 to 0.08). Points are field points seen through random
//! raster pixels: each pixel's ray meets a flat or crowned surface. The
//! `SYN-P1` poses of the ACCEPTANCE wording are produced by card M1-05;
//! until then this generator stands in for them and the report says so in
//! its dataset id.

use crate::drape::{ViewRegion, chord_error, drape, outline};
use crate::gpu::{FRAME_UNIFORM_BYTES, GpuContext, GpuError, f32_bytes, frame_uniform};
use notele_core::camera::{CameraModel, Projection};
use notele_core::conformance::{ErrorStats, SplitMix64, random_camera};
use notele_core::field::{CrownProfile, Surface, SurfaceModel};
use notele_core::geometry::{ImagePoint, SurfacePoint};
use notele_core::scene::{Anchor, Shape};

/// SPEC §4.8 / ACCEPTANCE T-CONV.
pub const GPU_AGREEMENT_LIMIT_PX: f64 = 0.05;

/// How much to measure.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AgreementSettings {
    pub seed: u64,
    pub poses: u32,
    /// Random raster pixels per pose.
    pub points_per_pose: u32,
    /// Interior test points per tessellated edge for the chord check.
    pub chord_samples: u32,
}

impl AgreementSettings {
    pub const fn quick(seed: u64) -> AgreementSettings {
        AgreementSettings {
            seed,
            poses: 200,
            points_per_pose: 64,
            chord_samples: 7,
        }
    }
}

/// Measured values.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct AgreementMeasurement {
    /// |GPU - f64 reference|, px.
    pub agreement_px: ErrorStats,
    /// The same, per pose surface: flat, crown.
    pub agreement_by_surface_px: [ErrorStats; 2],
    /// Largest chord-to-curve distance of the tessellated outlines, px.
    pub chord_max_px: f64,
    pub chord_samples: u64,
    pub chord_samples_skipped: u64,
    /// Outlines that hit the subdivision depth cap or an unprojectable
    /// test point (must be zero).
    pub tessellation_shortfalls: u64,
    /// Pixels whose ray missed the surface (skipped, not an error).
    pub pixels_without_surface: u64,
    /// GPU results that were not finite (must be zero).
    pub non_finite: u64,
    pub adapter: String,
}

/// The surface of pose `i`: even poses flat, odd poses a random crown.
fn pose_surface(rng: &mut SplitMix64, i: u32) -> SurfaceModel {
    if i.is_multiple_of(2) {
        SurfaceModel::Flat
    } else {
        SurfaceModel::Crown(CrownProfile {
            crown_height_m: rng.range(0.0, 0.6),
            half_width_m: rng.range(24.0, 35.0),
        })
    }
}

/// One random camera with its surface.
struct Case {
    cam: CameraModel,
    surface: SurfaceModel,
}

/// One random camera and surface, with a field point through a random pixel.
fn sample_point(rng: &mut SplitMix64, p: &Case) -> Option<(ImagePoint, [f64; 3])> {
    let w = f64::from(p.cam.raster.width);
    let h = f64::from(p.cam.raster.height);
    let px = ImagePoint::new(rng.range(0.0, w), rng.range(0.0, h));
    let ray = p.cam.pixel_ray(px)?;
    let f = p.surface.intersect(&ray)?;
    let reference = p.cam.project(f)?;
    let c = p.cam.centre();
    Some((reference, [f.x - c.x, f.y - c.y, f.z - c.z]))
}

pub fn measure(gpu: &GpuContext, s: AgreementSettings) -> Result<AgreementMeasurement, GpuError> {
    // The frame index rides in an f32 lane: exact up to 2^24.
    if s.poses > 1 << 24 {
        return Err(GpuError::TooLarge(format!(
            "{} poses (limit 2^24)",
            s.poses
        )));
    }
    let mut m = AgreementMeasurement {
        adapter: gpu.describe(),
        ..Default::default()
    };
    let mut rng = SplitMix64::new(s.seed);
    let mut frames: Vec<f32> = Vec::with_capacity(s.poses as usize * 24);
    let mut inputs: Vec<f32> = Vec::new();
    let mut refs: Vec<(ImagePoint, usize)> = Vec::new();
    for i in 0..s.poses {
        let cam = random_camera(&mut rng);
        let surface = pose_surface(&mut rng, i);
        let pose = Case { cam, surface };
        frames.extend_from_slice(&frame_uniform(&pose.cam));
        for _ in 0..s.points_per_pose {
            match sample_point(&mut rng, &pose) {
                Some((reference, rel)) => {
                    inputs.extend_from_slice(&[
                        rel[0] as f32,
                        rel[1] as f32,
                        rel[2] as f32,
                        i as f32,
                    ]);
                    refs.push((reference, (i % 2) as usize));
                }
                None => m.pixels_without_surface += 1,
            }
        }
        // Tessellation: a stripe across the field and a rotated area
        // through the middle of the picture.
        if let Some(ray) = pose.cam.pixel_ray(ImagePoint::new(
            0.5 * f64::from(pose.cam.raster.width),
            0.5 * f64::from(pose.cam.raster.height),
        )) && let Some(c) = pose.surface.intersect(&ray)
            && let Some(region) = ViewRegion::for_frame(&pose.cam)
        {
            let shapes = [
                (
                    Anchor::Field {
                        origin: SurfacePoint::new(c.x, 0.0),
                        heading_rad: 0.0,
                    },
                    Shape::Stripe {
                        a: SurfacePoint::new(0.0, -30.0),
                        b: SurfacePoint::new(0.0, 30.0),
                        width_m: rng.range(0.1, 1.0),
                    },
                ),
                (
                    Anchor::Field {
                        origin: c.surface_point(),
                        heading_rad: rng.range(-3.1, 3.1),
                    },
                    Shape::Area {
                        vertices: vec![
                            SurfacePoint::new(-8.0, -5.0),
                            SurfacePoint::new(8.0, -5.0),
                            SurfacePoint::new(8.0, 5.0),
                            SurfacePoint::new(0.0, 9.0),
                            SurfacePoint::new(-8.0, 5.0),
                        ],
                    },
                ),
            ];
            for (anchor, shape) in &shapes {
                let Ok(xy) = outline(anchor, shape) else {
                    continue;
                };
                let Ok(d) = drape(&pose.cam, &pose.surface, &region, &xy) else {
                    continue;
                };
                m.tessellation_shortfalls +=
                    u64::from(d.stats.depth_capped) + u64::from(d.stats.unprojectable);
                let (worst, skipped) = chord_error(&pose.cam, &pose.surface, &d, s.chord_samples);
                m.chord_max_px = m.chord_max_px.max(worst);
                let edges = d
                    .kinds
                    .iter()
                    .filter(|k| **k == crate::drape::EdgeKind::Outline)
                    .count() as u64;
                m.chord_samples += edges * u64::from(s.chord_samples) - skipped;
                m.chord_samples_skipped += skipped;
            }
        }
    }
    if refs.is_empty() {
        return Ok(m);
    }
    let out = project_on_gpu(gpu, &frames, &inputs)?;
    for (k, (reference, surface)) in refs.iter().enumerate() {
        let (u, v) = (f64::from(out[2 * k]), f64::from(out[2 * k + 1]));
        if !(u.is_finite() && v.is_finite()) {
            m.non_finite += 1;
            continue;
        }
        let e = (u - reference.u).hypot(v - reference.v);
        m.agreement_px.add(e);
        m.agreement_by_surface_px[*surface].add(e);
    }
    Ok(m)
}

/// Runs `cs_project` (the shared WGSL projection) over `inputs`
/// (`[x, y, z, frame index]` per point) with `frames` (24 `f32` each).
pub fn project_on_gpu(
    gpu: &GpuContext,
    frames: &[f32],
    inputs: &[f32],
) -> Result<Vec<f32>, GpuError> {
    let device = &gpu.device;
    let n = inputs.len() / 4;
    let out_bytes = (n * 8) as u64;
    let limit = device.limits().max_storage_buffer_binding_size;
    if (inputs.len() * 4) as u64 > limit || (frames.len() * 4) as u64 > limit {
        return Err(GpuError::TooLarge(format!("{n} points")));
    }
    let groups = u32::try_from(n.div_ceil(64))
        .ok()
        .filter(|g| *g <= device.limits().max_compute_workgroups_per_dimension)
        .ok_or_else(|| GpuError::TooLarge(format!("{n} points")))?;
    debug_assert_eq!(frames.len() * 4 % FRAME_UNIFORM_BYTES, 0);
    use wgpu::util::DeviceExt;
    let storage = |label: &str, data: &[f32]| {
        device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some(label),
            contents: &f32_bytes(data),
            usage: wgpu::BufferUsages::STORAGE,
        })
    };
    let fbuf = storage("agreement frames", frames);
    let ibuf = storage("agreement inputs", inputs);
    let obuf = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("agreement outputs"),
        size: out_bytes,
        usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
        mapped_at_creation: false,
    });
    let entry = |binding, read_only| wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::COMPUTE,
        ty: wgpu::BindingType::Buffer {
            ty: wgpu::BufferBindingType::Storage { read_only },
            has_dynamic_offset: false,
            min_binding_size: None,
        },
        count: None,
    };
    let bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("agreement"),
        entries: &[entry(10, true), entry(11, true), entry(12, false)],
    });
    let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("agreement"),
        bind_group_layouts: &[Some(&bgl)],
        immediate_size: 0,
    });
    let pipe = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
        label: Some("agreement"),
        layout: Some(&layout),
        module: gpu.shader(),
        entry_point: Some("cs_project"),
        compilation_options: Default::default(),
        cache: None,
    });
    let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("agreement"),
        layout: &bgl,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 10,
                resource: fbuf.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 11,
                resource: ibuf.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 12,
                resource: obuf.as_entire_binding(),
            },
        ],
    });
    let mut enc = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
        label: Some("agreement"),
    });
    {
        let mut cp = enc.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some("agreement"),
            timestamp_writes: None,
        });
        cp.set_pipeline(&pipe);
        cp.set_bind_group(0, &group, &[]);
        cp.dispatch_workgroups(groups, 1, 1);
    }
    gpu.queue.submit([enc.finish()]);
    let bytes = gpu.read_buffer(&obuf, out_bytes)?;
    Ok(bytes
        .as_chunks::<4>()
        .0
        .iter()
        .map(|b| f32::from_le_bytes(*b))
        .collect())
}
