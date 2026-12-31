//! The ballpark renderer (card MB-03a): the generator's primitives over the
//! ground plus surface planes.
//!
//! Per subframe, the pixel-corner rays are cast once (the shimmer displaces
//! where a corner samples the scene, full pass only) and each corner takes
//! the nearest visible hit among the ground, the mound solid and the
//! bounded faces ([`Park::hit`]). A pixel whose four corners lie on one
//! surface is clipped exactly against that surface's paint in its own 2D
//! coordinates (the ground in field `(x, y)`, a face in its `(u, v)`):
//! `coverage::{Quad, Clipper, Paint}`, as the ground generator. A pixel
//! across a crease or a silhouette is supersampled on a [`MIXED_GRID`]
//! grid. Texture is a pure function of the surface position (detail down
//! to about 6 mm, faded below two footprints); the full pass adds chalk
//! wear, light and shadows ([`super::light`]) and averages the shutter's
//! subframes; the clean pass ([`Shading::Clean`]) is a uniform base and
//! white paint at one subframe, no texture, shadow, shimmer or noise, so
//! coverage is exact.
//!
//! Every pixel is a pure function of `(scene, frame, pixel)`; rows go in
//! fixed bands of [`BAND_ROWS`] whatever the thread count (D11, D-022).

use super::light::{self, Timeline};
use super::park::{GROUND, Hit, MIXED, Material, Park, SKY};
use crate::synth::coverage::{Bbox, Clipper, PaintLayer, Quad, Xy};
use crate::synth::hash;
use crate::synth::raster::{
    BAND_ROWS, CLEAN_PAINT_RGB, CLEAN_TURF_RGB, MAX_FOOTPRINT_EDGE_M, RayCaster, Shading, Touch,
    Window,
};
use crate::synth::shot::{ShotSpec, frame_time_s};
use notele_core::geometry::{FieldPoint, ImagePoint};
use std::sync::{Mutex, mpsc};

/// Supersampling grid of a pixel across surfaces.
pub const MIXED_GRID: u32 = 6;

/// Hash streams of the ballpark's textures (outside the legacy streams).
const S_GRASS: u64 = 0xB5B0_0100;
const S_DIRT: u64 = 0xB5B0_0200;
const S_PAD: u64 = 0xB5B0_0300;
const S_WALL: u64 = 0xB5B0_0400;
const S_STANDS: u64 = 0xB5B0_0500;
const S_WEAR: u64 = 0xB5B0_0600;
const S_MOUND: u64 = 0xB5B0_0700;

/// What the renderer needs: the park, the shot (cameras, shutter,
/// shimmer), the light timeline.
pub struct Scene<'a> {
    pub park: &'a Park,
    pub spec: &'a ShotSpec,
    pub light: &'a Timeline,
    pub tower_norm: f64,
}

impl<'a> Scene<'a> {
    pub fn new(park: &'a Park, spec: &'a ShotSpec, light: &'a Timeline) -> Scene<'a> {
        Scene {
            park,
            spec,
            light,
            tower_norm: light::tower_norm(park),
        }
    }
}

/// One rendered frame (or window of it).
#[derive(Clone, Debug, PartialEq)]
pub struct FrameOut {
    pub frame: u32,
    pub window: Window,
    pub rgb: Vec<[f64; 3]>,
    /// The surface every corner of each pixel's footprint is on (the last
    /// subframe's), [`MIXED`] across surfaces, [`SKY`] for none.
    pub surf: Vec<u8>,
    /// Paint coverage per pixel (clean pass only).
    pub touches: Vec<Touch>,
    pub subframes: u32,
    pub mixed_px: u64,
}

#[derive(Clone, Copy, Debug)]
struct Corner {
    hit: Option<Hit>,
}

struct Sub {
    cast: RayCaster,
    light: light::State,
    wear: f64,
}

#[derive(Default)]
struct Scratch {
    clipper: Clipper,
    cand: Vec<u16>,
    hits: Vec<(usize, f64)>,
    corners: Vec<Corner>,
    touches: Vec<Touch>,
    mixed_px: u64,
    bands: usize,
}

fn smoothstep(x: f64) -> f64 {
    let t = x.clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

fn lerp3(a: [f64; 3], b: [f64; 3], t: f64) -> [f64; 3] {
    [
        a[0] + (b[0] - a[0]) * t,
        a[1] + (b[1] - a[1]) * t,
        a[2] + (b[2] - a[2]) * t,
    ]
}

fn scale3(a: [f64; 3], f: f64) -> [f64; 3] {
    [a[0] * f, a[1] * f, a[2] * f]
}

/// Value-noise octaves of wavelengths `lambdas` (m), each of amplitude
/// `amp`, faded where a wavelength is below two footprints.
fn octaves(seed: u64, stream: u64, x: f64, y: f64, lambdas: &[f64], amp: f64, fp: f64) -> f64 {
    let mut t = 0.0;
    for (i, l) in lambdas.iter().enumerate() {
        let a = smoothstep((l / fp.max(1e-6) - 2.0) / 2.0);
        if a > 0.0 {
            t += a * amp * 2.0 * hash::value_noise(seed, stream + i as u64, x / l, y / l);
        }
    }
    t
}

/// Grass albedo at field `(x, y)`: base, low-frequency variation, the
/// venue's mowing stripes and blade texture.
fn grass(park: &Park, x: f64, y: f64, fp: f64) -> [f64; 3] {
    let v = &park.venue;
    let seed = v.texture_seed;
    let var = 0.12 * hash::value_noise(seed, S_GRASS, x / 4.0, y / 4.0);
    let a = v.stripe_angle_deg.to_radians();
    let s = x * a.cos() + y * a.sin();
    let pitch = 2.0 * v.stripe_width_ft * super::venue::FT;
    let u = (s / pitch).rem_euclid(1.0);
    let edge = u.min((u - 0.5).abs()).min(1.0 - u) * pitch;
    let soft = smoothstep(edge / 0.15);
    let stripe = 0.08 * if u < 0.5 { 1.0 } else { -1.0 } * soft;
    let tex = octaves(
        seed,
        S_GRASS + 1,
        x,
        y,
        &[0.35, 0.09, 0.03, 0.012, 0.006],
        0.05,
        fp,
    );
    scale3(v.grass.rgb, 1.0 + var + stripe + tex)
}

/// Dirt albedo at field `(x, y)`.
fn dirt(park: &Park, x: f64, y: f64, fp: f64, stream: u64) -> [f64; 3] {
    let seed = park.venue.texture_seed;
    let var = 0.10 * hash::value_noise(seed, stream, x / 2.5, y / 2.5);
    let tex = octaves(
        seed,
        stream + 1,
        x,
        y,
        &[0.25, 0.06, 0.02, 0.009, 0.005],
        0.06,
        fp,
    );
    scale3(park.venue.dirt.rgb, 1.0 + var + tex)
}

/// The ground's albedo: grass or dirt, blended over the boundary's
/// footprint.
fn ground_albedo(park: &Park, x: f64, y: f64, fp: f64) -> [f64; 3] {
    let sd = park.regions.dirt_sd(x, y);
    let f = (0.5 - sd / fp.max(0.002)).clamp(0.0, 1.0);
    if f >= 1.0 {
        return dirt(park, x, y, fp, S_DIRT);
    }
    if f <= 0.0 {
        return grass(park, x, y, fp);
    }
    lerp3(grass(park, x, y, fp), dirt(park, x, y, fp, S_DIRT), f)
}

/// A face's albedo at face coordinates `(u, v)` (field point `p`).
fn face_albedo(park: &Park, m: Material, u: f64, v: f64, p: FieldPoint, fp: f64) -> [f64; 3] {
    let ven = &park.venue;
    let seed = ven.texture_seed;
    match m {
        Material::MoundDirt => {
            let mut c = dirt(park, p.x, p.y, fp, S_MOUND);
            c[0] *= 1.04;
            c
        }
        Material::Pad => {
            let f = 1.0
                + 0.04 * hash::value_noise(seed, S_PAD, u / 1.5, v / 1.5)
                + octaves(seed, S_PAD + 1, u, v, &[0.05, 0.015, 0.006], 0.035, fp);
            scale3(ven.pad_colour.rgb, f)
        }
        Material::PadCap => scale3(
            [0.80, 0.80, 0.78],
            1.0 + octaves(seed, S_PAD + 8, u, v, &[0.02, 0.006], 0.03, fp),
        ),
        Material::Wall => {
            let rgb = ven.wall.map_or([0.45; 3], |w| w.colour.rgb);
            let f = 1.0
                + 0.06 * hash::value_noise(seed, S_WALL, u / 2.0, v / 2.0)
                + octaves(seed, S_WALL + 1, u, v, &[0.2, 0.05, 0.015, 0.006], 0.05, fp);
            scale3(rgb, f)
        }
        Material::StandsFront => scale3(
            [0.30, 0.31, 0.33],
            1.0 + octaves(seed, S_STANDS, u, v, &[0.3, 0.06, 0.012], 0.06, fp),
        ),
        Material::StandsRake => {
            // Seat rows every 0.85 m up the rake, aisles every 12 m.
            let row = (v / 0.85).rem_euclid(1.0);
            let aisle = (u / 12.0).rem_euclid(1.0) < 0.08;
            let base = if aisle || row > 0.72 {
                [0.52, 0.52, 0.50]
            } else {
                [0.20, 0.26, 0.38]
            };
            scale3(
                base,
                1.0 + octaves(seed, S_STANDS + 4, u, v, &[0.4, 0.08, 0.02], 0.08, fp),
            )
        }
    }
}

/// The paint colour (albedo) of a paint id: chalk and the plate white,
/// pad and wall lines a light paint, the double first base its own.
fn paint_albedo(id: &str, rgb: [f64; 3]) -> [f64; 3] {
    if id.starts_with("pad_") || id.starts_with("wall_") {
        [0.86, 0.86, 0.84]
    } else if id.starts_with("first_base_foul") {
        rgb
    } else {
        [0.93, 0.93, 0.91]
    }
}

/// Chalk wear's alpha at field `(x, y)` for wear `w` (0 fresh): an
/// overall loss and noise-shaped gaps.
fn wear_alpha(seed: u64, x: f64, y: f64, w: f64) -> f64 {
    if w <= 0.0 {
        return 1.0;
    }
    let m = 0.5
        + hash::value_noise(seed, S_WEAR, x / 0.10, y / 0.10)
        + 0.5 * hash::value_noise(seed, S_WEAR + 1, x / 0.03, y / 0.03);
    let gap = smoothstep((m - 1.0 + 0.8 * w) / 0.25);
    ((1.0 - 0.35 * w) * (1.0 - w * (1.0 - gap))).clamp(0.0, 1.0)
}

/// The sky's colour for a ray direction (nothing hit).
fn sky_rgb(st: &light::State, dz: f64) -> [f64; 3] {
    let k = st.sky_level.max(0.05);
    let base = lerp3([0.70, 0.78, 0.86], [0.42, 0.58, 0.86], smoothstep(dz / 0.4));
    [base[0] * k, base[1] * k, base[2] * k]
}

/// Renders frame `frame` over `window` with `threads` workers (0 =
/// available parallelism).
pub fn render_frame(
    scene: &Scene<'_>,
    frame: u32,
    shading: Shading,
    window: Window,
    threads: usize,
) -> Result<FrameOut, String> {
    let spec = scene.spec;
    let raster = spec.raster;
    if window.width == 0
        || window.height == 0
        || window.x0 + window.width > raster.width
        || window.y0 + window.height > raster.height
    {
        return Err(format!("render window {window:?} is not inside the raster"));
    }
    let t_s = frame_time_s(frame);
    let (k, times) = match shading {
        Shading::Full => {
            let k = spec.subframe_count(frame);
            (k, spec.subframe_times(frame, k))
        }
        Shading::Clean => (1, vec![t_s]),
    };
    let mut subs = Vec::with_capacity(times.len());
    for t in &times {
        let cam = spec
            .camera_at(*t)
            .ok_or_else(|| format!("frame {frame}: focal length outside the optics' range"))?;
        subs.push(Sub {
            cast: RayCaster::new(cam),
            light: scene.light.state(*t),
            wear: scene.light.wear(*t),
        });
    }
    let warp = match shading {
        Shading::Full => spec.shimmer_grid(frame),
        Shading::Clean => None,
    };
    let n_bands = window.height.div_ceil(BAND_ROWS) as usize;
    let threads = if threads == 0 {
        std::thread::available_parallelism().map_or(1, |n| n.get())
    } else {
        threads
    }
    .clamp(1, 256)
    .min(n_bands.max(1));
    let w = window.width as usize;
    let mut rgb = vec![[0.0f64; 3]; window.pixels()];
    let mut surf = vec![SKY; window.pixels()];
    #[allow(clippy::type_complexity)]
    let slots: Vec<Mutex<Option<(&mut [[f64; 3]], &mut [u8])>>> = rgb
        .chunks_mut(BAND_ROWS as usize * w)
        .zip(surf.chunks_mut(BAND_ROWS as usize * w))
        .map(|(r, s)| Mutex::new(Some((r, s))))
        .collect();
    let next = std::sync::atomic::AtomicUsize::new(0);
    let (tx, rx) = mpsc::channel::<Scratch>();
    std::thread::scope(|s| {
        for _ in 0..threads {
            let tx = tx.clone();
            let (next, subs, slots, warp) = (&next, &subs, &slots, warp.as_ref());
            s.spawn(move || {
                let mut scratch = Scratch::default();
                loop {
                    let b = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    if b >= n_bands {
                        break;
                    }
                    let taken = slots[b].lock().ok().and_then(|mut g| g.take());
                    let Some((rgb_band, surf_band)) = taken else {
                        break;
                    };
                    render_band(
                        scene,
                        subs,
                        shading,
                        &window,
                        b,
                        rgb_band,
                        surf_band,
                        warp,
                        &mut scratch,
                    );
                }
                let _ = tx.send(scratch);
            });
        }
    });
    drop(tx);
    let mut out = FrameOut {
        frame,
        window,
        rgb: Vec::new(),
        surf: Vec::new(),
        touches: Vec::new(),
        subframes: k,
        mixed_px: 0,
    };
    let mut bands_done = 0;
    for s in rx.iter() {
        out.touches.extend_from_slice(&s.touches);
        out.mixed_px += s.mixed_px;
        bands_done += s.bands;
    }
    if bands_done != n_bands {
        return Err(format!(
            "frame {frame}: {bands_done} of {n_bands} bands rendered"
        ));
    }
    drop(slots);
    out.rgb = rgb;
    out.surf = surf;
    out.touches.sort_unstable_by_key(|a| (a.pixel, a.paint));
    Ok(out)
}

#[allow(clippy::too_many_arguments)]
fn render_band(
    scene: &Scene<'_>,
    subs: &[Sub],
    shading: Shading,
    window: &Window,
    band: usize,
    rgb_out: &mut [[f64; 3]],
    surf_out: &mut [u8],
    warp: Option<&crate::synth::motion::shimmer::Grid>,
    scratch: &mut Scratch,
) {
    let w = window.width as usize;
    let row0 = window.y0 + band as u32 * BAND_ROWS;
    let rows = (rgb_out.len() / w).min(BAND_ROWS as usize);
    scratch.bands += 1;
    let inv_k = 1.0 / subs.len() as f64;
    let park = scene.park;
    for (si, sub) in subs.iter().enumerate() {
        scratch.corners.clear();
        for r in 0..=rows {
            let v = f64::from(row0) + r as f64;
            for c in 0..=w {
                let u = f64::from(window.x0) + c as f64;
                let (u, v) = match warp {
                    Some(g) => g.displace(u, v),
                    None => (u, v),
                };
                let hit = sub
                    .cast
                    .ray(ImagePoint::new(u, v))
                    .and_then(|ray| park.hit(&ray));
                scratch.corners.push(Corner { hit });
            }
        }
        for r in 0..rows {
            let py = i64::from(row0) + r as i64;
            for c in 0..w {
                let px = i64::from(window.x0) + c as i64;
                let cs = [
                    scratch.corners[r * (w + 1) + c],
                    scratch.corners[r * (w + 1) + c + 1],
                    scratch.corners[(r + 1) * (w + 1) + c + 1],
                    scratch.corners[(r + 1) * (w + 1) + c],
                ];
                let idx = r * w + c;
                let window_pixel =
                    ((py - i64::from(window.y0)) * w as i64 + (px - i64::from(window.x0))) as u32;
                let (shade, s) = shade_pixel(scene, sub, shading, px, py, &cs, scratch);
                let acc = &mut rgb_out[idx];
                acc[0] += shade[0] * inv_k;
                acc[1] += shade[1] * inv_k;
                acc[2] += shade[2] * inv_k;
                if si + 1 == subs.len() {
                    surf_out[idx] = s;
                }
                if s == MIXED {
                    scratch.mixed_px += 1;
                }
                if shading == Shading::Clean {
                    for &(paint, coverage) in &scratch.hits {
                        if let Ok(p) = u16::try_from(paint) {
                            scratch.touches.push(Touch {
                                pixel: window_pixel,
                                paint: p,
                                coverage,
                            });
                        }
                    }
                }
            }
        }
    }
}

/// The paint candidates and their coverage on a single-surface pixel, into
/// `scratch.hits` (global paint index, coverage > 0).
fn quad_coverage(park: &Park, surface: u8, q: &Quad, scratch: &mut Scratch) {
    scratch.hits.clear();
    let (paints, index, base) = match park.face(surface) {
        None => (
            &park.paints[..park.ground_paint_count],
            &park.ground_index,
            0,
        ),
        Some(f) => (&f.paints[..], &f.index, f.paint_base),
    };
    if paints.is_empty() {
        return;
    }
    index.candidates(&q.bbox, &mut scratch.cand);
    for &k in &scratch.cand {
        if let Some(p) = paints.get(k as usize) {
            let c = p.coverage(&mut scratch.clipper, q);
            if c > 0.0 {
                scratch.hits.push((base + k as usize, c));
            }
        }
    }
}

/// Shade of one surface point: albedo, paint (with wear), light.
#[allow(clippy::too_many_arguments)]
fn shade_point(
    scene: &Scene<'_>,
    sub: &Sub,
    shading: Shading,
    h: &Hit,
    fp: f64,
    paints: &[(usize, f64)],
) -> [f64; 3] {
    let park = scene.park;
    if shading == Shading::Clean {
        let mut white = 0.0;
        for &(k, c) in paints {
            if park
                .paints
                .get(k)
                .is_some_and(|p| p.layer == PaintLayer::White)
            {
                white += c;
            }
        }
        return lerp3(CLEAN_TURF_RGB, CLEAN_PAINT_RGB, white.min(1.0));
    }
    let mut rgb = if h.back {
        [0.14, 0.14, 0.15]
    } else {
        match park.face(h.surface) {
            None => ground_albedo(park, h.point.x, h.point.y, fp),
            Some(f) => face_albedo(park, f.material, h.uv.0, h.uv.1, h.point, fp),
        }
    };
    for layer in [PaintLayer::Fill, PaintLayer::White] {
        for &(k, c) in paints {
            let Some(p) = park.paints.get(k) else {
                continue;
            };
            if p.layer != layer {
                continue;
            }
            let wears = h.surface == GROUND
                && (p.id.starts_with("batters_box") || p.id.starts_with("catchers_box"));
            let alpha = if wears {
                wear_alpha(park.venue.texture_seed, h.point.x, h.point.y, sub.wear)
            } else {
                1.0
            };
            rgb = lerp3(rgb, paint_albedo(&p.id, p.rgb), c * alpha);
        }
    }
    // Smear: a faint chalk dust about worn box lines.
    if sub.wear > 0.0 && h.surface == GROUND {
        let smear = smear_share(park, h.point.x, h.point.y);
        if smear > 0.0 {
            rgb = lerp3(rgb, [0.85, 0.84, 0.80], 0.16 * sub.wear * smear);
        }
    }
    let n = park.normal(h);
    let st = &sub.light;
    let vis = if st.sun_level > 0.0
        && n.x * st.sun_dir[0] + n.y * st.sun_dir[1] + n.z * st.sun_dir[2] > 0.0
    {
        let q = [
            h.point.x + n.x * 1e-4,
            h.point.y + n.y * 1e-4,
            h.point.z + n.z * 1e-4,
        ];
        light::visibility(park, q, st.sun_dir)
    } else {
        0.0
    };
    // The light acts in linear light: on gamma-encoded R'G'B' it is the
    // factor to the power 1 / 2.2.
    let f = light::factor(park, st, scene.tower_norm, h.point, n, vis)
        .map(|c| c.max(0.0).powf(1.0 / 2.2));
    [rgb[0] * f[0], rgb[1] * f[1], rgb[2] * f[2]]
}

/// How much chalk dust lies at `(x, y)`: 1 within 1 in of a box line's
/// edge, falling to 0 at 4 in.
fn smear_share(park: &Park, x: f64, y: f64) -> f64 {
    let mut best = 0.0_f64;
    for s in park.stripes.iter().filter(|s| s.wears && s.face.is_none()) {
        let (dx, dy) = (s.b.x - s.a.x, s.b.y - s.a.y);
        let len2 = dx * dx + dy * dy;
        if len2 <= 0.0 {
            continue;
        }
        let t = (((x - s.a.x) * dx + (y - s.a.y) * dy) / len2).clamp(0.0, 1.0);
        let d = (x - s.a.x - t * dx).hypot(y - s.a.y - t * dy) - 0.5 * s.width_m;
        if d < 0.1 {
            let m = 1.0 - smoothstep((d - 0.0254) / 0.0762);
            best = best.max(m);
        }
    }
    best
}

fn shade_pixel(
    scene: &Scene<'_>,
    sub: &Sub,
    shading: Shading,
    px: i64,
    py: i64,
    cs: &[Corner; 4],
    scratch: &mut Scratch,
) -> ([f64; 3], u8) {
    let park = scene.park;
    let s0 = cs[0]
        .hit
        .map_or(SKY, |h| if h.back { MIXED } else { h.surface });
    let single = s0 != SKY
        && s0 != MIXED
        && cs
            .iter()
            .all(|c| c.hit.is_some_and(|h| !h.back && h.surface == s0));
    if single {
        let pts = cs.map(|c| c.hit.map_or(Xy::default(), |h| Xy::new(h.uv.0, h.uv.1)));
        if let Some(q) = Quad::new(pts).filter(|q| q.max_edge <= MAX_FOOTPRINT_EDGE_M) {
            quad_coverage(park, s0, &q, scratch);
            let mut p = [0.0; 3];
            let mut uv = (0.0, 0.0);
            for c in cs.iter().filter_map(|c| c.hit) {
                p[0] += 0.25 * c.point.x;
                p[1] += 0.25 * c.point.y;
                p[2] += 0.25 * c.point.z;
                uv.0 += 0.25 * c.uv.0;
                uv.1 += 0.25 * c.uv.1;
            }
            let b = Bbox::of(&pts);
            let fp = b.width().max(b.height());
            let h = Hit {
                surface: s0,
                t: 0.0,
                point: FieldPoint::new(p[0], p[1], p[2]),
                uv,
                back: false,
            };
            let hits = std::mem::take(&mut scratch.hits);
            let rgb = shade_point(scene, sub, shading, &h, fp, &hits);
            scratch.hits = hits;
            return (rgb, s0);
        }
    }
    // Across surfaces, a silhouette or an unusable footprint: supersample.
    scratch.hits.clear();
    let n = MIXED_GRID;
    let inv = 1.0 / f64::from(n * n);
    let mut acc = [0.0; 3];
    let mut sums: Vec<(usize, f64)> = Vec::new();
    let mut surface: Option<u8> = None;
    let mut all_same = true;
    for a in 0..n {
        for b in 0..n {
            let u = px as f64 + (f64::from(a) + 0.5) / f64::from(n);
            let v = py as f64 + (f64::from(b) + 0.5) / f64::from(n);
            let ray = sub.cast.ray(ImagePoint::new(u, v));
            let hit = ray.and_then(|r| park.hit(&r));
            let rgb = match hit {
                None => match shading {
                    Shading::Clean => CLEAN_TURF_RGB,
                    Shading::Full => sky_rgb(&sub.light, ray.map_or(0.0, |r| r.direction.z)),
                },
                Some(h) => {
                    let id = if h.back { MIXED } else { h.surface };
                    match surface {
                        None => surface = Some(id),
                        Some(s) if s != id => all_same = false,
                        _ => {}
                    }
                    let mut local: Vec<(usize, f64)> = Vec::new();
                    if !h.back {
                        let pnt = Xy::new(h.uv.0, h.uv.1);
                        let (paints, base) = match park.face(h.surface) {
                            None => (&park.paints[..park.ground_paint_count], 0),
                            Some(f) => (&f.paints[..], f.paint_base),
                        };
                        for (k, p) in paints.iter().enumerate() {
                            let c = p.contains(pnt);
                            if c > 0.0 {
                                local.push((base + k, 1.0));
                                match sums.iter_mut().find(|s| s.0 == base + k) {
                                    Some(s) => s.1 += inv,
                                    None => sums.push((base + k, inv)),
                                }
                            }
                        }
                    }
                    let fp =
                        0.002_f64.max(h.t * 1.0 / sub.cast.cam.pose.ptz.focal_px / f64::from(n));
                    shade_point(scene, sub, shading, &h, fp, &local)
                }
            };
            if hit.is_none() {
                all_same = false;
            }
            acc[0] += rgb[0] * inv;
            acc[1] += rgb[1] * inv;
            acc[2] += rgb[2] * inv;
        }
    }
    scratch.hits = sums;
    let id = match surface {
        Some(s) if all_same && s != MIXED => {
            // One surface but an unusable footprint: still a mixed sample.
            let _ = s;
            MIXED
        }
        None => SKY,
        _ => MIXED,
    };
    (acc, id)
}
