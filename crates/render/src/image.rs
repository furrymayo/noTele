//! Images for image-filled areas (SPEC §6.2, §9.4, §11.2; card M2-12):
//! PNG decode with colour-metadata refusal, the one-time conversion to the
//! premultiplied texture with its mipmaps (`f64`, off the frame path), the
//! per-channel GPU image store with its limits, and the `f64` CPU reference
//! for where a pixel samples the image (T-LOGO).
//!
//! Texture format: `Rgba16Float`, premultiplied gamma-encoded BT.709
//! R'G'B'A (D-037). The M2-05 layer (D-034) is premultiplied R'G'B'A and
//! image fills ride that layer unchanged, so the image stays R'G'B'A and
//! the compositor's `cs_pixel` makes the one Y'CbCr conversion per pixel,
//! exactly as it does for flat colours; the BT.709 matrix is linear in the
//! gamma-encoded components, so filtering here equals filtering in
//! premultiplied Y'CbCr (D-037 b), and D-031 b's per-pixel chroma
//! premultiplication holds. No step converts video to RGB. The format and
//! the anisotropy are recorded in docs/STATUS.md (SPEC §19).

use std::collections::HashMap;
use std::fmt;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use notele_core::camera::{CameraModel, Projection};
use notele_core::field::{Surface, SurfaceRef};
use notele_core::geometry::{FieldPoint, ImagePoint, SurfacePoint};
use notele_core::hash;
use notele_core::scene::{
    Anchor, AreaImage, ImageId, MAX_IMAGE_SIDE, MAX_IMAGE_TEXTURE_BYTES, MAX_IMAGES_PER_CHANNEL,
    SceneImage,
};

use crate::gpu::{GpuContext, f32_to_f16};

/// Texture format of a loaded image (see the module doc).
pub const IMAGE_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;
/// Anisotropic filtering requested of the sampler (SPEC §11.2: "up to 16x").
pub const ANISOTROPY: u16 = 16;
/// Largest PNG file read, bytes (a 4096 x 4096 RGBA16 image is 128 MiB raw).
pub const MAX_PNG_BYTES: u64 = 256 * 1024 * 1024;

/// Why an image could not be used. Every variant names the file.
#[derive(Clone, Debug, PartialEq)]
pub enum ImageError {
    /// The file could not be read.
    Io { path: PathBuf, message: String },
    /// The bytes are not a PNG this build decodes.
    Decode { path: PathBuf, message: String },
    /// Larger than [`MAX_IMAGE_SIDE`] on a side, or over [`MAX_PNG_BYTES`].
    TooLarge {
        path: PathBuf,
        width: u32,
        height: u32,
    },
    /// Not 8 or 16 bits per channel RGB or RGBA (SPEC §6.2).
    Format { path: PathBuf, found: String },
    /// A colour chunk other than sRGB / BT.709 (SPEC §6.2): refused, never
    /// converted. `chunk` names it; `detail` says what it carried.
    Colour {
        path: PathBuf,
        chunk: &'static str,
        detail: String,
    },
    /// The file's SHA-256 is not the one the scene named (SPEC §9.4).
    Hash {
        path: PathBuf,
        expected: String,
        actual: String,
    },
    /// The file decodes to a different size than the scene named.
    Size {
        path: PathBuf,
        expected: (u32, u32),
        actual: (u32, u32),
    },
    /// The channel's image count or texture budget would be exceeded.
    Budget { images: usize, bytes: u64 },
}

impl fmt::Display for ImageError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ImageError::Io { path, message } => write!(f, "{}: {message}", path.display()),
            ImageError::Decode { path, message } => {
                write!(f, "{}: not a readable PNG: {message}", path.display())
            }
            ImageError::TooLarge {
                path,
                width,
                height,
            } => write!(
                f,
                "{}: {width} x {height} exceeds {MAX_IMAGE_SIDE} x {MAX_IMAGE_SIDE} or {} bytes",
                path.display(),
                MAX_PNG_BYTES
            ),
            ImageError::Format { path, found } => write!(
                f,
                "{}: {found}; images are 8 or 16 bits per channel RGB or RGBA (SPEC 6.2)",
                path.display()
            ),
            ImageError::Colour {
                path,
                chunk,
                detail,
            } => write!(
                f,
                "{}: {chunk} chunk {detail}; only sRGB / BT.709 images are accepted and nothing is converted (SPEC 6.2)",
                path.display()
            ),
            ImageError::Hash {
                path,
                expected,
                actual,
            } => write!(
                f,
                "{}: SHA-256 {actual} is not the scene's {expected}",
                path.display()
            ),
            ImageError::Size {
                path,
                expected,
                actual,
            } => write!(
                f,
                "{}: decodes to {} x {}, the scene says {} x {}",
                path.display(),
                actual.0,
                actual.1,
                expected.0,
                expected.1
            ),
            ImageError::Budget { images, bytes } => write!(
                f,
                "channel image budget: {images} images / {bytes} texture bytes would exceed {MAX_IMAGES_PER_CHANNEL} / {MAX_IMAGE_TEXTURE_BYTES}"
            ),
        }
    }
}

impl std::error::Error for ImageError {}

/// A decoded PNG: straight (not premultiplied) R'G'B'A, 16 bits per
/// channel (8-bit sources scaled by 257), row-major from the top-left.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DecodedImage {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<[u16; 4]>,
    /// SHA-256 of the file's bytes.
    pub sha256: [u8; 32],
}

impl DecodedImage {
    /// Straight R'G'B'A of texel `(i, j)` in `0..1`, `None` off the image.
    pub fn texel(&self, i: i64, j: i64) -> Option<[f64; 4]> {
        if i < 0 || j < 0 || i >= i64::from(self.width) || j >= i64::from(self.height) {
            return None;
        }
        let p = self.rgba[(j as u64 * u64::from(self.width) + i as u64) as usize];
        Some(p.map(|c| f64::from(c) / 65535.0))
    }
}

/// Decodes the PNG at `path` (SPEC §6.2). The size and metadata are
/// checked before the pixels are read.
pub fn decode_png(path: &Path) -> Result<DecodedImage, ImageError> {
    let io_err = |e: io::Error| ImageError::Io {
        path: path.to_path_buf(),
        message: e.to_string(),
    };
    let meta = fs::metadata(path).map_err(io_err)?;
    if meta.len() > MAX_PNG_BYTES {
        return Err(ImageError::TooLarge {
            path: path.to_path_buf(),
            width: 0,
            height: 0,
        });
    }
    let bytes = fs::read(path).map_err(io_err)?;
    decode_png_bytes(path, &bytes)
}

/// [`decode_png`] on bytes already read; `path` names them in errors.
pub fn decode_png_bytes(path: &Path, bytes: &[u8]) -> Result<DecodedImage, ImageError> {
    let sha256 = hash::sha256(bytes);
    let decode_err = |e: png::DecodingError| ImageError::Decode {
        path: path.to_path_buf(),
        message: e.to_string(),
    };
    let limits = png::Limits {
        bytes: (MAX_PNG_BYTES as usize).saturating_mul(2),
    };
    let mut decoder = png::Decoder::new_with_limits(io::Cursor::new(bytes), limits);
    decoder.set_transformations(png::Transformations::IDENTITY);
    decoder.set_ignore_text_chunk(true);
    let mut reader = decoder.read_info().map_err(decode_err)?;
    let info = reader.info();
    let (width, height) = (info.width, info.height);
    if width == 0 || height == 0 || width > MAX_IMAGE_SIDE || height > MAX_IMAGE_SIDE {
        return Err(ImageError::TooLarge {
            path: path.to_path_buf(),
            width,
            height,
        });
    }
    let channels = match info.color_type {
        png::ColorType::Rgb => 3,
        png::ColorType::Rgba => 4,
        other => {
            return Err(ImageError::Format {
                path: path.to_path_buf(),
                found: format!("colour type {other:?}"),
            });
        }
    };
    let bytes_per_sample = match info.bit_depth {
        png::BitDepth::Eight => 1,
        png::BitDepth::Sixteen => 2,
        other => {
            return Err(ImageError::Format {
                path: path.to_path_buf(),
                found: format!("bit depth {other:?}"),
            });
        }
    };
    check_colour_metadata(path, info)?;

    let mut buf = vec![0u8; reader.output_buffer_size().unwrap_or(0)];
    let out = reader.next_frame(&mut buf).map_err(decode_err)?;
    if out.width != width || out.height != height {
        return Err(ImageError::Decode {
            path: path.to_path_buf(),
            message: "frame size differs from the header".to_owned(),
        });
    }
    let stride = width as usize * channels * bytes_per_sample;
    let mut rgba = Vec::with_capacity(width as usize * height as usize);
    for row in buf[..stride * height as usize].chunks_exact(stride) {
        for px in row.chunks_exact(channels * bytes_per_sample) {
            let sample = |k: usize| -> u16 {
                if bytes_per_sample == 2 {
                    u16::from_be_bytes([px[2 * k], px[2 * k + 1]])
                } else {
                    u16::from(px[k]) * 257
                }
            };
            let a = if channels == 4 { sample(3) } else { 65535 };
            rgba.push([sample(0), sample(1), sample(2), a]);
        }
    }
    Ok(DecodedImage {
        width,
        height,
        rgba,
        sha256,
    })
}

/// sRGB / BT.709 `gAMA` (1 / 2.2) and `cHRM` values, in PNG's scaled units.
const SRGB_GAMMA: u32 = 45455;
const SRGB_CHRM: [(u32, u32); 4] = [
    (31270, 32900),
    (64000, 33000),
    (30000, 60000),
    (15000, 6000),
];

fn check_colour_metadata(path: &Path, info: &png::Info<'_>) -> Result<(), ImageError> {
    let refuse = |chunk: &'static str, detail: String| {
        Err(ImageError::Colour {
            path: path.to_path_buf(),
            chunk,
            detail,
        })
    };
    if let Some(icc) = &info.icc_profile {
        return refuse(
            "iCCP",
            format!("embeds an ICC profile ({} bytes)", icc.len()),
        );
    }
    if let Some(g) = info.gama_chunk
        && g.into_scaled() != SRGB_GAMMA
    {
        return refuse(
            "gAMA",
            format!("gamma {} is not sRGB's {SRGB_GAMMA}", g.into_scaled()),
        );
    }
    if let Some(c) = info.chrm_chunk {
        let got = [
            (c.white.0.into_scaled(), c.white.1.into_scaled()),
            (c.red.0.into_scaled(), c.red.1.into_scaled()),
            (c.green.0.into_scaled(), c.green.1.into_scaled()),
            (c.blue.0.into_scaled(), c.blue.1.into_scaled()),
        ];
        if got != SRGB_CHRM {
            return refuse("cHRM", format!("primaries {got:?} are not BT.709"));
        }
    }
    if let Some(cicp) = info.coding_independent_code_points {
        let ok = cicp.color_primaries == 1
            && (cicp.transfer_function == 13 || cicp.transfer_function == 1)
            && cicp.matrix_coefficients == 0
            && cicp.is_video_full_range_image;
        if !ok {
            return refuse(
                "cICP",
                format!(
                    "primaries {} transfer {} matrix {} full-range {}",
                    cicp.color_primaries,
                    cicp.transfer_function,
                    cicp.matrix_coefficients,
                    cicp.is_video_full_range_image
                ),
            );
        }
    }
    if info.mastering_display_color_volume.is_some() {
        return refuse("mDCV", "describes an HDR mastering display".to_owned());
    }
    if info.content_light_level.is_some() {
        return refuse("cLLI", "describes HDR content light levels".to_owned());
    }
    Ok(())
}

/// Loads the image a scene names: reads the file at `path` (the scene's
/// path, or the caller's resolution of it), checks the SHA-256 and the
/// size the scene carries (SPEC §9.4).
pub fn load_scene_image(image: &SceneImage, path: &Path) -> Result<DecodedImage, ImageError> {
    let d = decode_png(path)?;
    if d.sha256 != image.sha256 {
        return Err(ImageError::Hash {
            path: path.to_path_buf(),
            expected: hash::hex(&image.sha256),
            actual: hash::hex(&d.sha256),
        });
    }
    if (d.width, d.height) != (image.width, image.height) {
        return Err(ImageError::Size {
            path: path.to_path_buf(),
            expected: (image.width, image.height),
            actual: (d.width, d.height),
        });
    }
    Ok(d)
}

/// The texture an image becomes: premultiplied R'G'B'A half floats, every
/// mip level, built in `f64` from the straight source (SPEC §6.2: mipmaps
/// in premultiplied space). Level `n` is a `2^n x 2^n` box filter of the
/// premultiplied source over the texels it covers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ImageTexels {
    pub width: u32,
    pub height: u32,
    /// Per level: `[r, g, b, a]` half-float bits, row-major, level size
    /// `max(1, width >> n) x max(1, height >> n)`.
    pub levels: Vec<Vec<[u16; 4]>>,
}

impl ImageTexels {
    pub fn from_decoded(d: &DecodedImage) -> ImageTexels {
        let count = 32 - d.width.max(d.height).leading_zeros();
        let mut levels = Vec::with_capacity(count as usize);
        for n in 0..count {
            let (lw, lh) = (1.max(d.width >> n), 1.max(d.height >> n));
            let block = 1u32 << n;
            let mut level = Vec::with_capacity(lw as usize * lh as usize);
            for j in 0..lh {
                for i in 0..lw {
                    let mut acc = [0.0f64; 4];
                    let mut n_tex = 0.0;
                    let (x0, y0) = (i * block, j * block);
                    for y in y0..(y0 + block).min(d.height) {
                        for x in x0..(x0 + block).min(d.width) {
                            let p = d.rgba[(y as usize) * d.width as usize + x as usize];
                            let a = f64::from(p[3]) / 65535.0;
                            for k in 0..3 {
                                acc[k] += a * f64::from(p[k]) / 65535.0;
                            }
                            acc[3] += a;
                            n_tex += 1.0;
                        }
                    }
                    level.push(acc.map(|v| f32_to_f16((v / n_tex) as f32)));
                }
            }
            levels.push(level);
        }
        ImageTexels {
            width: d.width,
            height: d.height,
            levels,
        }
    }

    /// Bytes the texture occupies on the GPU (8 per texel, all levels).
    pub fn texture_bytes(&self) -> u64 {
        self.levels.iter().map(|l| l.len() as u64 * 8).sum()
    }

    /// Premultiplied R'G'B'A of level 0 texel `(i, j)` as the GPU holds it
    /// (half-float rounded), `None` off the image.
    pub fn premultiplied(&self, i: i64, j: i64) -> Option<[f32; 4]> {
        if i < 0 || j < 0 || i >= i64::from(self.width) || j >= i64::from(self.height) {
            return None;
        }
        let p = self.levels[0][(j as u64 * u64::from(self.width) + i as u64) as usize];
        Some(p.map(crate::gpu::f16_to_f32))
    }
}

/// One image on the GPU.
pub struct ImageTexture {
    pub texture: wgpu::Texture,
    pub view: wgpu::TextureView,
    pub width: u32,
    pub height: u32,
    pub bytes: u64,
}

impl ImageTexture {
    pub fn upload(gpu: &GpuContext, t: &ImageTexels) -> ImageTexture {
        let texture = gpu.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("graphic image"),
            size: wgpu::Extent3d {
                width: t.width,
                height: t.height,
                depth_or_array_layers: 1,
            },
            mip_level_count: t.levels.len() as u32,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: IMAGE_FORMAT,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        for (n, level) in t.levels.iter().enumerate() {
            let (lw, lh) = (1.max(t.width >> n), 1.max(t.height >> n));
            let mut bytes = Vec::with_capacity(level.len() * 8);
            for p in level {
                for c in p {
                    bytes.extend_from_slice(&c.to_le_bytes());
                }
            }
            gpu.queue.write_texture(
                wgpu::TexelCopyTextureInfo {
                    texture: &texture,
                    mip_level: n as u32,
                    origin: wgpu::Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                },
                &bytes,
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(lw * 8),
                    rows_per_image: Some(lh),
                },
                wgpu::Extent3d {
                    width: lw,
                    height: lh,
                    depth_or_array_layers: 1,
                },
            );
        }
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        ImageTexture {
            texture,
            view,
            width: t.width,
            height: t.height,
            bytes: t.texture_bytes(),
        }
    }
}

/// The images one channel's render holds, by id, within SPEC §9.4's
/// limits. An image that is not here leaves its graphics undrawn.
#[derive(Default)]
pub struct ImageStore {
    images: HashMap<ImageId, ImageTexture>,
}

impl ImageStore {
    pub fn new() -> ImageStore {
        ImageStore::default()
    }

    /// Uploads `texels` as `id`, replacing any image under that id.
    /// Refused (nothing changes) when the count or byte budget would be
    /// exceeded.
    pub fn insert(
        &mut self,
        gpu: &GpuContext,
        id: ImageId,
        texels: &ImageTexels,
    ) -> Result<(), ImageError> {
        let others: u64 = self
            .images
            .iter()
            .filter(|(k, _)| **k != id)
            .map(|(_, t)| t.bytes)
            .sum();
        let count = self.images.len() + usize::from(!self.images.contains_key(&id));
        let bytes = others + texels.texture_bytes();
        if count > MAX_IMAGES_PER_CHANNEL || bytes > MAX_IMAGE_TEXTURE_BYTES {
            return Err(ImageError::Budget {
                images: count,
                bytes,
            });
        }
        self.images.insert(id, ImageTexture::upload(gpu, texels));
        Ok(())
    }

    pub fn remove(&mut self, id: ImageId) -> bool {
        self.images.remove(&id).is_some()
    }

    pub fn get(&self, id: ImageId) -> Option<&ImageTexture> {
        self.images.get(&id)
    }

    pub fn len(&self) -> usize {
        self.images.len()
    }

    pub fn is_empty(&self) -> bool {
        self.images.is_empty()
    }

    /// Texture bytes held.
    pub fn bytes(&self) -> u64 {
        self.images.values().map(|t| t.bytes).sum()
    }
}

/// Where the pixel centre `px` samples an image fill, in `f64`: the ray
/// through the pixel (SPEC §4.7) meets `surface`; the hit is taken to the
/// anchor's local frame and to the fill's texel coordinates ([`AreaImage::texel`]).
/// `None` when the ray misses the surface or the pixel is outside the
/// lens's valid region. This is the T-LOGO reference the GPU's per-pixel
/// unprojection is measured against (ACCEPTANCE §10.4 a).
pub fn texel_under_pixel(
    cam: &CameraModel,
    surface: &dyn Surface,
    anchor: &Anchor,
    fill: &AreaImage,
    width: u32,
    height: u32,
    px: ImagePoint,
) -> Option<(f64, f64)> {
    let local = local_under_pixel(cam, surface, anchor, px)?;
    Some(fill.texel(local, width, height))
}

/// The anchor-local surface point under `px` (see [`texel_under_pixel`]).
/// On the ground the pixel ray meets the surface; on a surface plane
/// (SPEC §11.2) it meets the plane from its visible side, in `f64`, and the
/// hit's `(u, v)` are taken (`None` from behind, or for a plane `surface`
/// does not carry): the CPU reference of T-PLANE.
pub fn local_under_pixel(
    cam: &CameraModel,
    surface: &dyn Surface,
    anchor: &Anchor,
    px: ImagePoint,
) -> Option<SurfacePoint> {
    let Anchor::Field {
        origin,
        heading_rad,
        surface: on,
    } = *anchor
    else {
        return None;
    };
    let ray = cam.pixel_ray(px)?;
    let hit = match on {
        SurfaceRef::Ground => surface.intersect(&ray)?.surface_point(),
        SurfaceRef::Plane(id) => surface.plane(&id)?.intersect(&ray)?.0,
    };
    let (dx, dy) = (hit.x - origin.x, hit.y - origin.y);
    let (s, c) = heading_rad.sin_cos();
    Some(SurfacePoint::new(c * dx + s * dy, -s * dx + c * dy))
}

/// The field point of an anchor-local point (the inverse of
/// [`local_under_pixel`]'s frame change), for projecting fill positions.
/// Ground anchors only: `None` on a surface plane, whose local points are
/// not field `(x, y)` (use [`local_to_point`]).
pub fn local_to_field(anchor: &Anchor, local: SurfacePoint) -> Option<SurfacePoint> {
    let Anchor::Field {
        origin,
        heading_rad,
        surface: SurfaceRef::Ground,
    } = *anchor
    else {
        return None;
    };
    let (s, c) = heading_rad.sin_cos();
    Some(SurfacePoint::new(
        origin.x + c * local.x - s * local.y,
        origin.y + s * local.x + c * local.y,
    ))
}

/// The 3D field point of an anchor-local point on whichever surface the
/// anchor is on: the ground's height under the field point, or the plane's
/// point at `(u, v)`. `None` for a plane `surface` does not carry.
pub fn local_to_point(
    surface: &dyn Surface,
    anchor: &Anchor,
    local: SurfacePoint,
) -> Option<FieldPoint> {
    let Anchor::Field {
        origin,
        heading_rad,
        surface: on,
    } = *anchor
    else {
        return None;
    };
    let (s, c) = heading_rad.sin_cos();
    let p = SurfacePoint::new(
        origin.x + c * local.x - s * local.y,
        origin.y + s * local.x + c * local.y,
    );
    match on {
        SurfaceRef::Ground => Some(surface.point(p)),
        SurfaceRef::Plane(id) => Some(surface.plane(&id)?.point(p)),
    }
}

/// Encodes straight R'G'B'A 16-bit texels as an sRGB-tagged PNG (for
/// `notele-tools testimage` and tests). `depth` is 8 or 16.
pub fn encode_png(
    width: u32,
    height: u32,
    rgba: &[[u16; 4]],
    depth: u8,
    tag_srgb: bool,
) -> Result<Vec<u8>, String> {
    if rgba.len() != width as usize * height as usize {
        return Err("texel count does not match the size".to_owned());
    }
    let mut out = Vec::new();
    {
        let mut enc = png::Encoder::new(&mut out, width, height);
        enc.set_color(png::ColorType::Rgba);
        enc.set_depth(match depth {
            8 => png::BitDepth::Eight,
            16 => png::BitDepth::Sixteen,
            _ => return Err(format!("bit depth {depth} is not 8 or 16")),
        });
        if tag_srgb {
            enc.set_source_srgb(png::SrgbRenderingIntent::RelativeColorimetric);
        }
        let mut w = enc.write_header().map_err(|e| e.to_string())?;
        let mut data = Vec::with_capacity(rgba.len() * 4 * usize::from(depth / 8));
        for p in rgba {
            for c in p {
                if depth == 16 {
                    data.extend_from_slice(&c.to_be_bytes());
                } else {
                    data.push((u32::from(*c) * 255 / 65535) as u8);
                }
            }
        }
        w.write_image_data(&data).map_err(|e| e.to_string())?;
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A zlib stream with one stored (uncompressed) block.
    fn zlib_stored(data: &[u8]) -> Vec<u8> {
        let mut out = vec![0x78, 0x01, 0x01];
        let n = data.len() as u16;
        out.extend_from_slice(&n.to_le_bytes());
        out.extend_from_slice(&(!n).to_le_bytes());
        out.extend_from_slice(data);
        let (mut a, mut b) = (1u32, 0u32);
        for &d in data {
            a = (a + u32::from(d)) % 65521;
            b = (b + a) % 65521;
        }
        out.extend_from_slice(&((b << 16) | a).to_be_bytes());
        out
    }

    fn crc32(bytes: &[u8]) -> u32 {
        let mut c = 0xffff_ffffu32;
        for &b in bytes {
            c ^= u32::from(b);
            for _ in 0..8 {
                c = if c & 1 == 1 {
                    (c >> 1) ^ 0xedb8_8320
                } else {
                    c >> 1
                };
            }
        }
        !c
    }

    fn tiny(depth: u8, tag: bool) -> Vec<u8> {
        let px = [
            [65535, 0, 0, 65535],
            [0, 65535, 0, 32768],
            [0, 0, 65535, 0],
            [65535, 65535, 65535, 65535],
        ];
        encode_png(2, 2, &px, depth, tag).unwrap()
    }

    #[test]
    fn decodes_8_and_16_bit_rgba_and_premultiplies() {
        for depth in [8u8, 16] {
            let d = decode_png_bytes(Path::new("t.png"), &tiny(depth, true)).unwrap();
            assert_eq!((d.width, d.height), (2, 2));
            assert_eq!(d.texel(0, 0), Some([1.0, 0.0, 0.0, 1.0]));
            let g = d.texel(1, 0).unwrap();
            assert!((g[3] - 0.5).abs() < 2.0 / 255.0, "{g:?}");
            assert_eq!(d.texel(0, 1).map(|p| p[3]), Some(0.0));
            assert_eq!(d.texel(2, 0), None);
            let t = ImageTexels::from_decoded(&d);
            assert_eq!(t.levels.len(), 2);
            let p = t.premultiplied(1, 0).unwrap();
            assert!((p[1] - g[3] as f32).abs() < 1e-3, "{p:?}");
            assert_eq!(t.premultiplied(0, 1), Some([0.0, 0.0, 0.0, 0.0]));
            // Level 1 is the mean of the four premultiplied texels.
            let m = t.levels[1][0].map(crate::gpu::f16_to_f32);
            assert!(
                (m[3] - (1.0 + g[3] as f32 + 0.0 + 1.0) / 4.0).abs() < 1e-3,
                "{m:?}"
            );
            assert_eq!(t.texture_bytes(), 4 * 8 + 8);
        }
    }

    #[test]
    fn rgb_without_alpha_is_opaque_and_untagged_is_accepted() {
        let mut out = Vec::new();
        {
            let mut enc = png::Encoder::new(&mut out, 1, 1);
            enc.set_color(png::ColorType::Rgb);
            enc.set_depth(png::BitDepth::Eight);
            let mut w = enc.write_header().unwrap();
            w.write_image_data(&[10, 20, 30]).unwrap();
        }
        let d = decode_png_bytes(Path::new("t.png"), &out).unwrap();
        assert_eq!(d.rgba[0], [10 * 257, 20 * 257, 30 * 257, 65535]);
    }

    #[test]
    fn refuses_icc_gamma_chromaticity_and_formats() {
        let with = |f: &dyn Fn(&mut png::Encoder<'_, &mut Vec<u8>>)| {
            let mut out = Vec::new();
            {
                let mut enc = png::Encoder::new(&mut out, 1, 1);
                enc.set_color(png::ColorType::Rgba);
                enc.set_depth(png::BitDepth::Eight);
                f(&mut enc);
                let mut w = enc.write_header().unwrap();
                w.write_image_data(&[1, 2, 3, 4]).unwrap();
            }
            decode_png_bytes(Path::new("t.png"), &out)
        };
        let gamma = with(&|e| e.set_source_gamma(png::ScaledFloat::new(1.0 / 1.8)));
        assert!(
            matches!(gamma, Err(ImageError::Colour { chunk: "gAMA", .. })),
            "{gamma:?}"
        );
        let srgb_gamma = with(&|e| e.set_source_gamma(png::ScaledFloat::from_scaled(45455)));
        assert!(srgb_gamma.is_ok(), "{srgb_gamma:?}");
        let chrm = with(&|e| {
            e.set_source_chromaticities(png::SourceChromaticities::new(
                (0.3127, 0.3290),
                (0.708, 0.292),
                (0.170, 0.797),
                (0.131, 0.046),
            ))
        });
        assert!(
            matches!(chrm, Err(ImageError::Colour { chunk: "cHRM", .. })),
            "{chrm:?}"
        );
        let bt709 = with(&|e| {
            e.set_source_chromaticities(png::SourceChromaticities::new(
                (0.3127, 0.3290),
                (0.64, 0.33),
                (0.30, 0.60),
                (0.15, 0.06),
            ))
        });
        assert!(bt709.is_ok(), "{bt709:?}");
        let icc = {
            // The encoder cannot write iCCP; splice one in after IHDR.
            let plain = with(&|_| {}).map(|_| ()).ok();
            assert!(plain.is_some());
            let mut out = Vec::new();
            {
                let mut enc = png::Encoder::new(&mut out, 1, 1);
                enc.set_color(png::ColorType::Rgba);
                enc.set_depth(png::BitDepth::Eight);
                let mut w = enc.write_header().unwrap();
                w.write_image_data(&[1, 2, 3, 4]).unwrap();
            }
            // IHDR chunk ends at 8 (signature) + 4 + 4 + 13 + 4 = 33.
            let mut data = b"p\0\0".to_vec(); // name "p", null, method 0
            data.extend_from_slice(&zlib_stored(&[0u8; 16]));
            let mut chunk = (data.len() as u32).to_be_bytes().to_vec();
            chunk.extend_from_slice(b"iCCP");
            chunk.extend_from_slice(&data);
            chunk.extend_from_slice(&crc32(&chunk[4..]).to_be_bytes());
            let mut spliced = out[..33].to_vec();
            spliced.extend_from_slice(&chunk);
            spliced.extend_from_slice(&out[33..]);
            decode_png_bytes(Path::new("t.png"), &spliced)
        };
        assert!(
            matches!(icc, Err(ImageError::Colour { chunk: "iCCP", .. })),
            "{icc:?}"
        );
        let msg = icc.unwrap_err().to_string();
        assert!(msg.starts_with("t.png: iCCP chunk"), "{msg}");

        let grey = {
            let mut out = Vec::new();
            {
                let mut enc = png::Encoder::new(&mut out, 1, 1);
                enc.set_color(png::ColorType::Grayscale);
                enc.set_depth(png::BitDepth::Eight);
                let mut w = enc.write_header().unwrap();
                w.write_image_data(&[7]).unwrap();
            }
            decode_png_bytes(Path::new("g.png"), &out)
        };
        assert!(matches!(grey, Err(ImageError::Format { .. })), "{grey:?}");
        let junk = decode_png_bytes(Path::new("j.png"), b"not a png");
        assert!(matches!(junk, Err(ImageError::Decode { .. })), "{junk:?}");
    }

    #[test]
    fn scene_image_hash_and_size_are_checked() {
        let bytes = tiny(8, true);
        let dir = std::env::temp_dir().join(format!("notele-image-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("t.png");
        fs::write(&path, &bytes).unwrap();
        let mut image = SceneImage {
            id: ImageId(1),
            path: path.clone(),
            sha256: hash::sha256(&bytes),
            width: 2,
            height: 2,
        };
        assert!(load_scene_image(&image, &path).is_ok());
        image.width = 3;
        assert!(matches!(
            load_scene_image(&image, &path),
            Err(ImageError::Size { .. })
        ));
        image.width = 2;
        image.sha256[0] ^= 1;
        assert!(matches!(
            load_scene_image(&image, &path),
            Err(ImageError::Hash { .. })
        ));
        let missing = load_scene_image(&image, &dir.join("nope.png"));
        assert!(matches!(missing, Err(ImageError::Io { .. })), "{missing:?}");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn local_frame_round_trips() {
        let anchor = Anchor::Field {
            surface: notele_core::field::SurfaceRef::Ground,
            origin: SurfacePoint::new(3.0, -2.0),
            heading_rad: 0.7,
        };
        let local = SurfacePoint::new(1.5, -0.25);
        let field = local_to_field(&anchor, local).unwrap();
        let (s, c) = 0.7f64.sin_cos();
        let (dx, dy) = (field.x - 3.0, field.y + 2.0);
        let back = SurfacePoint::new(c * dx + s * dy, -s * dx + c * dy);
        assert!((back.x - local.x).abs() < 1e-12 && (back.y - local.y).abs() < 1e-12);
    }
}
