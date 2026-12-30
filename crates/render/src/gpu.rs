//! The GPU context and the per-frame upload (docs/SPEC.md §4.8).
//!
//! The context is headless: no window, no surface. The adapter is any native
//! backend wgpu finds (Metal on macOS, Vulkan on Linux); `WGPU_BACKEND`
//! overrides the backend list. In CI only Mesa lavapipe is visible to Vulkan
//! (`scripts/ci-local.sh`), so CI evidence comes from the software
//! rasterizer.

use notele_core::camera::{CameraModel, Projection};
use std::fmt;
use std::sync::mpsc;

/// The WGSL source of every GPU stage in this crate: one projection, used
/// by the drawing passes and by the agreement pass.
pub const SHADER_SOURCE: &str = include_str!("field.wgsl");

/// Why the GPU could not be used.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GpuError {
    /// No adapter on any allowed backend.
    NoAdapter(String),
    /// The adapter refused to create a device.
    Device(String),
    /// Waiting for submitted work failed.
    Poll(String),
    /// Mapping a readback buffer failed.
    Map(String),
    /// A request the GPU cannot hold (too large a buffer or texture).
    TooLarge(String),
}

impl fmt::Display for GpuError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            GpuError::NoAdapter(e) => write!(f, "no GPU adapter: {e}"),
            GpuError::Device(e) => write!(f, "GPU device request failed: {e}"),
            GpuError::Poll(e) => write!(f, "GPU poll failed: {e}"),
            GpuError::Map(e) => write!(f, "GPU readback failed: {e}"),
            GpuError::TooLarge(e) => write!(f, "GPU resource too large: {e}"),
        }
    }
}

impl std::error::Error for GpuError {}

/// A headless wgpu device and queue.
pub struct GpuContext {
    pub device: wgpu::Device,
    pub queue: wgpu::Queue,
    pub info: wgpu::AdapterInfo,
    shader: wgpu::ShaderModule,
}

impl GpuContext {
    /// Opens the first adapter on the native backends (or `WGPU_BACKEND`).
    pub fn new() -> Result<GpuContext, GpuError> {
        GpuContext::open(SHADER_SOURCE)
    }

    /// [`GpuContext::new`] with another WGSL source in place of
    /// [`SHADER_SOURCE`]: tests compare drawings of the same adapter under
    /// an earlier shader (review R2-N2).
    #[cfg(test)]
    pub(crate) fn with_shader_source(source: &str) -> Result<GpuContext, GpuError> {
        GpuContext::open(source)
    }

    fn open(source: &str) -> Result<GpuContext, GpuError> {
        let mut desc = wgpu::InstanceDescriptor::new_without_display_handle();
        desc.backends = wgpu::Backends::from_env().unwrap_or(wgpu::Backends::PRIMARY);
        let instance = wgpu::Instance::new(desc);
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            ..Default::default()
        }))
        .map_err(|e| GpuError::NoAdapter(e.to_string()))?;
        let info = adapter.get_info();
        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            label: Some("notele-render"),
            ..Default::default()
        }))
        .map_err(|e| GpuError::Device(e.to_string()))?;
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("field.wgsl"),
            source: wgpu::ShaderSource::Wgsl(source.into()),
        });
        Ok(GpuContext {
            device,
            queue,
            info,
            shader,
        })
    }

    /// The compiled [`SHADER_SOURCE`].
    pub fn shader(&self) -> &wgpu::ShaderModule {
        &self.shader
    }

    /// The adapter is a CPU (software) rasterizer, as in CI (lavapipe).
    pub fn is_software(&self) -> bool {
        self.info.device_type == wgpu::DeviceType::Cpu
    }

    /// One line naming the adapter, for reports and logs.
    pub fn describe(&self) -> String {
        format!(
            "{} ({:?}, {:?}, driver {} {})",
            self.info.name,
            self.info.backend,
            self.info.device_type,
            self.info.driver,
            self.info.driver_info
        )
    }

    /// Blocks until all submitted work is done.
    pub fn wait(&self) -> Result<(), GpuError> {
        self.device
            .poll(wgpu::PollType::wait_indefinitely())
            .map(|_| ())
            .map_err(|e| GpuError::Poll(e.to_string()))
    }

    /// Copies `size` bytes of `buffer` (needs `COPY_SRC`) back to the CPU.
    pub fn read_buffer(&self, buffer: &wgpu::Buffer, size: u64) -> Result<Vec<u8>, GpuError> {
        let staging = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("readback"),
            size,
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let mut enc = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("readback"),
            });
        enc.copy_buffer_to_buffer(buffer, 0, &staging, 0, size);
        self.queue.submit([enc.finish()]);
        self.map_staging(&staging)
    }

    /// Maps a `MAP_READ` buffer after the work writing it was submitted.
    pub fn map_staging(&self, staging: &wgpu::Buffer) -> Result<Vec<u8>, GpuError> {
        self.map_staging_range(staging, staging.size())
    }

    /// Maps the first `size` bytes of a `MAP_READ` buffer after the work
    /// writing it was submitted.
    pub fn map_staging_range(
        &self,
        staging: &wgpu::Buffer,
        size: u64,
    ) -> Result<Vec<u8>, GpuError> {
        if size == 0 {
            return Ok(Vec::new());
        }
        let (tx, rx) = mpsc::channel();
        staging
            .slice(..size)
            .map_async(wgpu::MapMode::Read, move |r| drop(tx.send(r)));
        self.wait()?;
        rx.recv()
            .map_err(|e| GpuError::Map(e.to_string()))?
            .map_err(|e| GpuError::Map(e.to_string()))?;
        let bytes = {
            let view = staging
                .slice(..size)
                .get_mapped_range()
                .map_err(|e| GpuError::Map(e.to_string()))?;
            view.to_vec()
        };
        staging.unmap();
        Ok(bytes)
    }
}

/// Size in bytes of one `Frame` record of `field.wgsl` (six `vec4<f32>`).
pub const FRAME_UNIFORM_BYTES: usize = 7 * 16;

/// The `f32` per-frame values the GPU projection needs, in `field.wgsl`'s
/// `Frame` layout: the rotation rows, focal length, principal point,
/// distortion, raster (SPEC §4.8), and for image fills (SPEC §11.2) the
/// projection centre and the surface's closed form `z = -k y^2`
/// (`k_per_m`, 0 for a flat field). Vertex geometry still arrives relative
/// to the centre; only the per-pixel unprojection reads it.
pub fn frame_uniform_with(cam: &CameraModel, k_per_m: f64) -> [f32; 28] {
    let r = cam.rotation();
    let f = cam.pose.ptz.focal_px;
    let pp = cam.principal_point;
    let k = cam.pose.distortion;
    let c = cam.centre();
    let row = |i: usize| [r.m[i][0] as f32, r.m[i][1] as f32, r.m[i][2] as f32, 0.0];
    let [a, b, cc] = [row(0), row(1), row(2)];
    [
        a[0],
        a[1],
        a[2],
        a[3],
        b[0],
        b[1],
        b[2],
        b[3],
        cc[0],
        cc[1],
        cc[2],
        cc[3],
        f as f32,
        pp.u as f32,
        pp.v as f32,
        0.0,
        k.k1 as f32,
        k.k2 as f32,
        0.0,
        0.0,
        cam.raster.width as f32,
        cam.raster.height as f32,
        0.0,
        0.0,
        c.x as f32,
        c.y as f32,
        c.z as f32,
        k_per_m as f32,
    ]
}

/// [`frame_uniform_with`] for a flat surface (`k = 0`).
pub fn frame_uniform(cam: &CameraModel) -> [f32; 28] {
    frame_uniform_with(cam, 0.0)
}

/// Little-endian bytes of a slice of `f32`.
pub fn f32_bytes(v: &[f32]) -> Vec<u8> {
    let mut out = Vec::with_capacity(v.len() * 4);
    for x in v {
        out.extend_from_slice(&x.to_le_bytes());
    }
    out
}

/// Little-endian bytes of a slice of `u32`.
pub fn u32_bytes(v: &[u32]) -> Vec<u8> {
    let mut out = Vec::with_capacity(v.len() * 4);
    for x in v {
        out.extend_from_slice(&x.to_le_bytes());
    }
    out
}

/// IEEE 754 binary16 to `f32` (layer readback).
pub fn f16_to_f32(h: u16) -> f32 {
    let sign = if h & 0x8000 != 0 { -1.0 } else { 1.0 };
    let exp = i32::from((h >> 10) & 0x1f);
    let frac = f32::from(h & 0x3ff);
    match exp {
        0 => sign * frac * (2.0f32).powi(-24),
        31 => {
            if frac == 0.0 {
                sign * f32::INFINITY
            } else {
                f32::NAN
            }
        }
        _ => sign * (1.0 + frac / 1024.0) * (2.0f32).powi(exp - 15),
    }
}

/// `f32` to IEEE 754 binary16, round to nearest even (layer upload for
/// hand-made layers; the inverse of [`f16_to_f32`] on every binary16
/// value). NaN becomes a quiet NaN, out-of-range magnitudes infinity.
pub fn f32_to_f16(v: f32) -> u16 {
    let bits = v.to_bits();
    let sign = ((bits >> 16) & 0x8000) as u16;
    let exp = ((bits >> 23) & 0xff) as i32;
    let frac = bits & 0x7f_ffff;
    if exp == 0xff {
        // Infinity or NaN.
        return sign | 0x7c00 | if frac != 0 { 0x200 } else { 0 };
    }
    // Unbiased exponent in binary16 terms (bias 15 vs 127).
    let e = exp - 127 + 15;
    if e >= 31 {
        return sign | 0x7c00;
    }
    // Round `mant` (with `shift` bits to drop) to nearest even.
    let round = |mant: u32, shift: u32| -> u32 {
        let half = 1u32 << (shift - 1);
        let rest = mant & ((1u32 << shift) - 1);
        let mut out = mant >> shift;
        if rest > half || (rest == half && out & 1 == 1) {
            out += 1;
        }
        out
    };
    if e <= 0 {
        // Subnormal (or zero) in binary16: the value is
        // (1.frac) x 2^(e - 1) x 2^-14 relative to the subnormal unit 2^-24.
        if e < -10 {
            return sign;
        }
        let mant = frac | 0x80_0000;
        let shift = (13 + 1 - e) as u32;
        return sign | round(mant, shift) as u16;
    }
    let rounded = round(frac, 13);
    // A carry out of the fraction bumps the exponent (and may overflow).
    let h = ((e as u32) << 10) + rounded;
    if h >= 0x7c00 {
        return sign | 0x7c00;
    }
    sign | h as u16
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn f16_encoding_round_trips_every_finite_half() {
        for h in 0..=0xffffu16 {
            let v = f16_to_f32(h);
            if v.is_nan() {
                assert!(f16_to_f32(f32_to_f16(v)).is_nan());
                continue;
            }
            let back = f32_to_f16(v);
            // -0 and +0 both decode to 0.0; otherwise bit-exact.
            assert!(
                back == h || (v == 0.0 && back & 0x7fff == 0),
                "{h:#06x} -> {v} -> {back:#06x}"
            );
        }
        assert_eq!(f32_to_f16(0.5), 0x3800);
        assert_eq!(f32_to_f16(1.0), 0x3c00);
        assert_eq!(f32_to_f16(-2.0), 0xc000);
        assert_eq!(f32_to_f16(65504.0), 0x7bff);
        assert_eq!(f32_to_f16(70000.0), 0x7c00);
        assert_eq!(f32_to_f16(f32::NEG_INFINITY), 0xfc00);
        // Round to nearest even: 1 + 2^-11 is the midpoint between 1 and
        // 1 + 2^-10; it rounds to the even 1.0. 1 + 3 x 2^-11 rounds up.
        assert_eq!(f32_to_f16(1.0 + 2.0f32.powi(-11)), 0x3c00);
        assert_eq!(f32_to_f16(1.0 + 3.0 * 2.0f32.powi(-11)), 0x3c02);
        // Tiny values underflow to zero; the smallest subnormal survives.
        assert_eq!(f32_to_f16(1e-9), 0);
        assert_eq!(f32_to_f16(2.0f32.powi(-24)), 0x0001);
    }

    #[test]
    fn f16_decoding() {
        assert_eq!(f16_to_f32(0x0000), 0.0);
        assert_eq!(f16_to_f32(0x3c00), 1.0);
        assert_eq!(f16_to_f32(0x3800), 0.5);
        assert_eq!(f16_to_f32(0xc000), -2.0);
        assert_eq!(f16_to_f32(0x7bff), 65504.0);
        assert_eq!(f16_to_f32(0x0001), 2.0f32.powi(-24));
        assert!(f16_to_f32(0x7c00).is_infinite());
        assert!(f16_to_f32(0x7e00).is_nan());
    }

    #[test]
    fn frame_uniform_matches_the_wgsl_layout() {
        assert_eq!(FRAME_UNIFORM_BYTES, 28 * 4);
        let mut rng = notele_core::conformance::SplitMix64::new(3);
        let cam = notele_core::conformance::random_camera(&mut rng);
        let u = frame_uniform(&cam);
        assert_eq!(u[12], cam.pose.ptz.focal_px as f32);
        assert_eq!(u[16], cam.pose.distortion.k1 as f32);
        assert_eq!(u[20], 1920.0);
        assert_eq!(u[21], 1080.0);
    }
}
