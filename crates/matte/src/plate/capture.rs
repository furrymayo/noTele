use super::*;

/// Accumulator used only during an explicit capture, consumed by `finish`.
/// It is not a live background model and is never passed to the keyer.
pub struct PlateCapture {
    region: PlateRegion,
    width: u32,
    height: u32,
    points: Vec<notele_core::geometry::FieldPoint>,
    sums: Vec<[f64; 3]>,
    counts: Vec<u32>,
    frames: u32,
}
impl PlateCapture {
    pub fn new(region: PlateRegion, surface: &SurfaceModel) -> Result<Self, PlateError> {
        let (width, height) = region.dimensions()?;
        surface
            .check()
            .map_err(|e| error("surface", &e.to_string()))?;
        let n = width as usize * height as usize;
        let mut points = Vec::with_capacity(n);
        for j in 0..height {
            for i in 0..width {
                let [x, y] = region.centre(i, j);
                let point = surface.point(SurfacePoint::new(x, y));
                if !point.z.is_finite() {
                    return Err(error("surface", "non-finite texel height"));
                }
                points.push(point);
            }
        }
        Ok(Self {
            region,
            width,
            height,
            points,
            sums: vec![[0.0; 3]; n],
            counts: vec![0; n],
            frames: 0,
        })
    }
    pub fn add_frame(
        &mut self,
        frame: &FrameView<'_>,
        cam: &CameraModel,
    ) -> Result<(), PlateError> {
        frame.check().map_err(|e| error("frame", &e.to_string()))?;
        if frame.width() != cam.raster.width || frame.height() != cam.raster.height {
            return Err(error("frame", "raster differs from camera"));
        }
        if self.frames == u32::MAX {
            return Err(error("frames", "capture frame count overflow"));
        }
        for (i, p) in self.points.iter().enumerate() {
            if let Some(image) = cam.project(*p)
                && let Some(c) = sample_frame(frame, image)
            {
                for (sum, v) in self.sums[i].iter_mut().zip(c) {
                    *sum += f64::from(v);
                }
                self.counts[i] += 1;
            }
        }
        self.frames += 1;
        Ok(())
    }
    pub fn finish(self, revision: u64, source: PlateSource) -> Result<Plate, PlateError> {
        if self.frames == 0 {
            return Err(error("frames", "no frames added"));
        }
        if source.frames.len() != self.frames as usize {
            return Err(error("source.frames", "count differs from added frames"));
        }
        let n = self.counts.len();
        let mut planes = [vec![0.0; n], vec![0.0; n], vec![0.0; n]];
        let mut valid = vec![0; n];
        for (i, count) in self.counts.iter().copied().enumerate() {
            // Every sampleable projection is sampled by add_frame. Thus the
            // in-picture denominator equals count, not the whole clip length.
            // Unseen centres stay invalid; a pan cannot erase a briefly seen texel.
            valid[i] = u8::from(count > 0);
            if count > 0 {
                for (ch, plane) in planes.iter_mut().enumerate() {
                    plane[i] = (self.sums[i][ch] / f64::from(count)) as f32;
                }
            }
        }
        low_pass(
            &mut planes,
            &valid,
            self.width as usize,
            self.height as usize,
        );
        let [y, cb, cr] = planes;
        let mut plate = Plate {
            revision,
            region: self.region,
            width: self.width,
            height: self.height,
            y,
            cb,
            cr,
            valid,
            patches: Vec::new(),
            source,
            support: None,
        };
        plate.patches = choose_patches(&plate);
        plate.support = PlateSupport::of_plate(&plate).map(Arc::new);
        plate.check()?;
        Ok(plate)
    }
}

pub(super) fn sample_frame(frame: &FrameView<'_>, p: ImagePoint) -> Option<[f32; 3]> {
    let (x, y) = (p.u - 0.5, p.v - 0.5);
    let (i, j) = (x.floor(), y.floor());
    if !x.is_finite()
        || !y.is_finite()
        || i < 0.0
        || j < 0.0
        || i + 1.0 >= f64::from(frame.width())
        || j + 1.0 >= f64::from(frame.height())
    {
        return None;
    }
    let (i, j) = (i as usize, j as usize);
    let (a, b) = ((x - i as f64) as f32, (y - j as f64) as f32);
    let c = [
        frame.colour(i, j),
        frame.colour(i + 1, j),
        frame.colour(i, j + 1),
        frame.colour(i + 1, j + 1),
    ];
    Some(std::array::from_fn(|k| {
        let lo = c[0][k] + (c[1][k] - c[0][k]) * a;
        let hi = c[2][k] + (c[3][k] - c[2][k]) * a;
        lo + (hi - lo) * b
    }))
}

pub(super) fn low_pass(planes: &mut [Vec<f32>; 3], valid: &[u8], w: usize, h: usize) {
    let weights: [f64; 5] = std::array::from_fn(|i| (-0.5 * (i as f64 - 2.0).powi(2)).exp());
    // Out-of-grid taps are omitted, and the 2D kernel is normalised over
    // valid texels only. Invalid centres stay invalid, not filled in.
    for plane in planes {
        let original = plane.clone();
        for y in 0..h {
            for x in 0..w {
                let i = y * w + x;
                if valid[i] == 0 {
                    continue;
                }
                let mut sum = 0.0;
                let mut norm = 0.0;
                for (dy, wy) in weights.iter().enumerate() {
                    for (dx, wx) in weights.iter().enumerate() {
                        let (sx, sy) = (x as isize + dx as isize - 2, y as isize + dy as isize - 2);
                        if sx < 0 || sy < 0 || sx >= w as isize || sy >= h as isize {
                            continue;
                        }
                        let k = sy as usize * w + sx as usize;
                        if valid[k] == 1 {
                            let weight = wx * wy;
                            sum += weight * f64::from(original[k]);
                            norm += weight;
                        }
                    }
                }
                plane[i] = (sum / norm) as f32;
            }
        }
    }
}

/// D-060 summary of a plate's 64-station ring: how many stations were
/// admitted as sensor patches and why the rest were not (capture report
/// only; never per frame).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct StationReport {
    /// Stations on the ring (`PATCH_STATIONS`).
    pub stations: usize,
    /// Stations whose square overlaps an invalid texel.
    pub invalid: usize,
    /// Valid stations whose texture MAD exceeds `PATCH_TEXTURE_MAD_CODES`.
    pub textured: usize,
    /// Largest per-channel texture MAD among the textured stations (codes).
    pub max_textured_mad: f64,
    /// Admitted (valid and flat) stations, before the at-most-16 choice.
    pub admitted: usize,
}

/// D-060 ring: rectangle 0.25 m outside the graphic, station `k` at arc
/// `k * P / PATCH_STATIONS` in perimeter order.
fn station_ring(p: &Plate) -> ([f64; 4], f64) {
    let g = p.region.graphic;
    let r = [
        g[0] - MARGIN_M / 2.0,
        g[1] + MARGIN_M / 2.0,
        g[2] - MARGIN_M / 2.0,
        g[3] + MARGIN_M / 2.0,
    ];
    (r, 2.0 * ((r[1] - r[0]) + (r[3] - r[2])))
}
fn station(r: [f64; 4], perimeter: f64, k: usize) -> SensorPatch {
    let (w, h) = (r[1] - r[0], r[3] - r[2]);
    let d = perimeter * k as f64 / PATCH_STATIONS as f64;
    let centre = if d < w {
        [r[0] + d, r[2]]
    } else if d < w + h {
        [r[1], r[2] + d - w]
    } else if d < 2.0 * w + h {
        [r[1] - (d - w - h), r[3]]
    } else {
        [r[0], r[3] - (d - 2.0 * w - h)]
    };
    SensorPatch {
        centre,
        size_m: PATCH_M,
    }
}

enum Station {
    Invalid,
    Textured(f64),
    Flat,
}
fn classify(p: &Plate, patch: &SensorPatch) -> Station {
    if !patch_valid(p, patch) {
        return Station::Invalid;
    }
    let mad = patch_texture_mad(p, patch);
    let worst = mad.iter().copied().fold(0.0, f64::max);
    if mad.iter().all(|m| *m <= PATCH_TEXTURE_MAD_CODES) {
        Station::Flat
    } else {
        Station::Textured(worst)
    }
}

/// D-060 (b): per channel, the MAD of the plate's texels whose cell overlaps
/// the square (the same texel set `patch_valid` checks), in codes.
pub(super) fn patch_texture_mad(p: &Plate, patch: &SensorPatch) -> [f64; 3] {
    let (x0, x1, y0, y1) = patch_texels(p, patch);
    let mut values =
        Vec::with_capacity(x1.saturating_sub(x0) as usize * y1.saturating_sub(y0) as usize);
    [&p.y, &p.cb, &p.cr].map(|plane| {
        values.clear();
        for j in y0..y1 {
            for i in x0..x1 {
                values.push(f64::from(plane[j as usize * p.width as usize + i as usize]));
            }
        }
        let m = median(&mut values);
        for v in values.iter_mut() {
            *v = (*v - m).abs();
        }
        median(&mut values)
    })
}
fn median(v: &mut [f64]) -> f64 {
    if v.is_empty() {
        return f64::INFINITY;
    }
    v.sort_by(f64::total_cmp);
    let n = v.len();
    if n % 2 == 1 {
        v[n / 2]
    } else {
        0.5 * (v[n / 2 - 1] + v[n / 2])
    }
}

/// D-060 station summary of a plate (capture report).
pub(super) fn station_report(p: &Plate) -> StationReport {
    let (r, perimeter) = station_ring(p);
    let mut out = StationReport {
        stations: PATCH_STATIONS,
        invalid: 0,
        textured: 0,
        max_textured_mad: 0.0,
        admitted: 0,
    };
    for k in 0..PATCH_STATIONS {
        match classify(p, &station(r, perimeter, k)) {
            Station::Invalid => out.invalid += 1,
            Station::Textured(m) => {
                out.textured += 1;
                out.max_textured_mad = out.max_textured_mad.max(m);
            }
            Station::Flat => out.admitted += 1,
        }
    }
    out
}

/// D-060 (c): admitted (valid, flat) stations of the 64-station ring; for
/// each of `MAX_PATCHES` evenly spaced targets the nearest admitted station
/// along the perimeter (cyclic, ties to the lower index) not yet chosen and
/// not overlapping a chosen square; stored in station order.
pub(super) fn choose_patches(p: &Plate) -> Vec<SensorPatch> {
    let (r, perimeter) = station_ring(p);
    let admitted: Vec<(usize, SensorPatch)> = (0..PATCH_STATIONS)
        .map(|k| (k, station(r, perimeter, k)))
        .filter(|(_, s)| matches!(classify(p, s), Station::Flat))
        .collect();
    let step = PATCH_STATIONS / MAX_PATCHES;
    let mut chosen: Vec<(usize, SensorPatch)> = Vec::with_capacity(MAX_PATCHES);
    for j in 0..MAX_PATCHES {
        let target = j * step;
        let best = admitted
            .iter()
            .filter(|(k, s)| !chosen.iter().any(|(c, t)| c == k || overlaps(s, t)))
            .min_by_key(|(k, _)| {
                let d = k.abs_diff(target);
                (d.min(PATCH_STATIONS - d), *k)
            });
        if let Some(&(k, s)) = best {
            chosen.push((k, s));
        }
    }
    chosen.sort_by_key(|(k, _)| *k);
    chosen.into_iter().map(|(_, s)| s).collect()
}
fn overlaps(a: &SensorPatch, b: &SensorPatch) -> bool {
    (a.centre[0] - b.centre[0]).abs() < (a.size_m + b.size_m) / 2.0
        && (a.centre[1] - b.centre[1]).abs() < (a.size_m + b.size_m) / 2.0
}
fn patch_texels(p: &Plate, patch: &SensorPatch) -> (u32, u32, u32, u32) {
    let half = patch.size_m / 2.0;
    // Include every texel whose cell overlaps the square (not only centres).
    let x0 = ((patch.centre[0] - half - p.region.region[0]) / TEXEL_M)
        .floor()
        .max(0.0) as u32;
    let x1 = ((patch.centre[0] + half - p.region.region[0]) / TEXEL_M)
        .ceil()
        .min(f64::from(p.width)) as u32;
    let y0 = ((patch.centre[1] - half - p.region.region[2]) / TEXEL_M)
        .floor()
        .max(0.0) as u32;
    let y1 = ((patch.centre[1] + half - p.region.region[2]) / TEXEL_M)
        .ceil()
        .min(f64::from(p.height)) as u32;
    (x0, x1, y0, y1)
}
fn patch_valid(p: &Plate, patch: &SensorPatch) -> bool {
    let half = patch.size_m / 2.0;
    if !inside(
        p.region.region,
        [patch.centre[0] - half, patch.centre[1] - half],
    ) || !inside(
        p.region.region,
        [patch.centre[0] + half, patch.centre[1] + half],
    ) {
        return false;
    }
    let (x0, x1, y0, y1) = patch_texels(p, patch);
    (y0..y1).all(|j| (x0..x1).all(|i| p.valid[j as usize * p.width as usize + i as usize] == 1))
}

fn sample_plate(p: &Plate, xy: [f64; 2]) -> Option<[f32; 3]> {
    if !inside(p.region.region, xy) {
        return None;
    }
    let (x, y) = (
        (xy[0] - p.region.region[0]) / TEXEL_M - 0.5,
        (xy[1] - p.region.region[2]) / TEXEL_M - 0.5,
    );
    let (i, j) = (x.floor(), y.floor());
    if i < 0.0 || j < 0.0 || i + 1.0 >= f64::from(p.width) || j + 1.0 >= f64::from(p.height) {
        return None;
    }
    let base = j as usize * p.width as usize + i as usize;
    let indices = [
        base,
        base + 1,
        base + p.width as usize,
        base + p.width as usize + 1,
    ];
    if indices.iter().any(|k| p.valid[*k] != 1) {
        return None;
    }
    let (a, b) = ((x - i) as f32, (y - j) as f32);
    Some([&p.y, &p.cb, &p.cr].map(|plane| {
        let c = indices.map(|i| plane[i]);
        let lo = c[0] + (c[1] - c[0]) * a;
        let hi = c[2] + (c[3] - c[2]) * a;
        lo + (hi - lo) * b
    }))
}

/// Pure draw through core's pixel ray and surface intersection. With a fixed
/// pose the caller caches this result; nothing refreshes the captured plate.
pub fn draw(plate: &Plate, cam: &CameraModel, surface: &SurfaceModel, threads: usize) -> PlateView {
    let (w, h) = (cam.raster.width as usize, cam.raster.height as usize);
    let n = w * h;
    let mut view = PlateView {
        width: cam.raster.width,
        height: cam.raster.height,
        y: vec![0.0; n],
        cb: vec![0.0; n],
        cr: vec![0.0; n],
        valid: vec![0; n],
        patch: vec![0; n],
        support: plate.support.clone(),
    };
    if w == 0 || h == 0 {
        return view;
    }
    let threads = if threads == 0 {
        std::thread::available_parallelism().map_or(1, |n| n.get())
    } else {
        threads
    }
    .clamp(1, 256)
    .min(h);
    let rows = h.div_ceil(threads);
    std::thread::scope(|s| {
        for (band, ((((ys, cbs), crs), valid), patches)) in view
            .y
            .chunks_mut(rows * w)
            .zip(view.cb.chunks_mut(rows * w))
            .zip(view.cr.chunks_mut(rows * w))
            .zip(view.valid.chunks_mut(rows * w))
            .zip(view.patch.chunks_mut(rows * w))
            .enumerate()
        {
            s.spawn(move || {
                for i in 0..ys.len() {
                    let centre =
                        ImagePoint::new((i % w) as f64 + 0.5, (band * rows + i / w) as f64 + 0.5);
                    if let Some(ray) = cam.pixel_ray(centre)
                        && let Some(hit) = surface.intersect(&ray)
                    {
                        let xy = [hit.x, hit.y];
                        if let Some(c) = sample_plate(plate, xy) {
                            ys[i] = c[0];
                            cbs[i] = c[1];
                            crs[i] = c[2];
                            valid[i] = 1;
                            if let Some(k) = plate.patches.iter().position(|p| p.contains(xy)) {
                                patches[i] = (k + 1) as u8;
                            }
                        }
                    }
                }
            });
        }
    });
    view
}
