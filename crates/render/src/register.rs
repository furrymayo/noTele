//! Registration of an operated camera on the aired frame (SPEC §7.7, §21.4;
//! card MB-04r, D-083): the render's registered pose source, beside the
//! stillness search (CPU, 10-bit luma).
//!
//! **Static references (SPEC §18, the US 8,599,317 row).** A
//! [`ReferenceSet`] is built only from a venue file's `[[reference]]`
//! entries ([`ReferenceSet::from_venue`]) and is never changed afterwards: it
//! has no `&mut self` method and no interior mutability, and the
//! [`Registrar`] holds it behind an `Arc`. Nothing here takes a live frame
//! into a reference or a patch; every measurement is against the stored
//! reference patches. The previous frame's accepted result is only a
//! **search seed** (where to look), never a reference and never stored as
//! one. The review check names this module, `notele_core::pose::registered`
//! and `process::registered` (D-083).
//!
//! **Per frame** ([`Registrar::step`]):
//! 1. **Reference by geometry.** The seed (the last accepted frame's
//!    reference and motion) gives the frame's camera; the reference is
//!    chosen by `pose::registered::choose_reference` (validated focal range,
//!    nearest optical axis, then the smallest focal ratio). A reference with
//!    `lens_certified = false` is never used to publish: the frame is
//!    refused [`RegistrationRefusal::LensUncertified`] naming it.
//! 2. **Coarse** (stage 1): the [`TRACK_PATCHES`] most textured patches
//!    (spread over the quadrants) at the pyramid level where a patch is 16 px,
//!    each warped by the seed's motion (its local affine map) and searched
//!    by NCC over ±[`TRACK_RADIUS_PX`]; a parabola refines each peak; the
//!    robust fit of those matches is the fine stage's start.
//! 3. **Fine** (stage 2): every patch at full resolution, warped by the
//!    stage-1 motion; usable only where the matte keys all of it paintable;
//!    integer NCC over ±[`FINE_RADIUS`] raster px (a peak on the window's
//!    edge is not bracketed and never an inlier), then inverse-compositional
//!    Lucas-Kanade with a gain and an offset to sub-pixel; the robust
//!    4-parameter fit and SPEC §21.4's refusal rules with the contrast rule
//!    of D-083 review round 3 (`pose::registered::judge_with_contrast`).
//! 4. **Contrast** (D-083 review round 3, a refusal narrower than SPEC
//!    §21.4). Each inlier's LK gain is compared with the same patch's gain
//!    on the track's last [`reg::CONTRAST_HISTORY`] frames whose matching
//!    found the camera on this reference; the median ratio below
//!    [`reg::MIN_CONTRAST_RATIO`] refuses the frame as
//!    [`RegistrationRefusal::ContrastDrop`]: a transition frame (an extender
//!    step, an iris flash, a dissolve straddling the shutter) holds the
//!    known framing only as a partial-contrast ghost that every other rule
//!    accepts. Such a frame is never a seed and never enters the history. A
//!    frame with no recent frame to compare against (the first of a track:
//!    after a re-acquire or a change of reference) cannot pass either; its
//!    fit is a seed and starts the history, so the next frame can. The
//!    history is per-frame tracker state like the seed (the track's own
//!    match statistics), never matched against and never a reference.
//! 5. **Seed.** The next frame looks from the last accepted frame's fit, or
//!    from a refused frame's fit when its matching found the camera (at
//!    least 16 inliers in 3 quadrants, refused only for its residual, focal
//!    range or model check, or for the contrast rule without a history):
//!    where to look, never published, never a reference. A focal-range
//!    refusal so hands over to the reference whose range holds the next
//!    frame.
//! 6. **Loss and re-acquire.** After [`LOST_AFTER`] refused frames whose
//!    reason says the matching lost the camera (search range, NCC floor,
//!    too few inliers or quadrants, no reference, a measured contrast
//!    drop), the source is lost and its contrast history cleared: each
//!    frame first tries the seed, then searches one reference (in order of
//!    geometric nearness to the seed) coarse to fine: stage 0 at the level
//!    where a patch is 8 px, a joint NCC of [`REACQUIRE_PATCHES`] patches
//!    over a ±[`REACQUIRE_RADIUS_PX`] shift grid at [`REACQUIRE_RATIOS`],
//!    then stages 1 and 2. Every frame before an accepted fit is refused
//!    ([`RegistrationRefusal::SearchLost`], or the found fit's own reason).
//! 7. **Mount shift.** The model check failing on [`MOUNT_SHIFT_FRAMES`]
//!    consecutive frames with otherwise good matches is reported as
//!    [`RegistrationRefusal::MountShift`] (the gate cuts `CameraMoved`).
//!
//! Positions are raster pixels of the frame being registered; thresholds
//! are 1080p-equivalent pixels. A venue's references are calibrated at
//! 1080p; a 960 x 540 raster uses them at half scale (the camera's focal and
//! principal point halved, each stored 32 px patch box-averaged to 16 px),
//! with the thresholds unchanged in 1080p-equivalent pixels (D-083).
//! No learned component, no shot classifier and no image feature of people
//! (D-032 b, D-072).

use std::sync::Arc;

use notele_core::camera::CameraModel;
use notele_core::geometry::{ImagePoint, ImageSize};
use notele_core::pose::registered::{
    self as reg, Correspondence, Fit, MatchCounts, ReferenceMotion, RegistrationRefusal,
};
use notele_core::venue::file::{PatchMean, ReferenceEntry, VenueFile};

use crate::stillness::{MatteView, bilinear, raster_valid};

/// Stage-1 search radius, 1080p-equivalent px (frame-to-frame shake of
/// 3 px RMS at 15 Hz moves about 7 px per frame at 59.94 Hz).
pub const TRACK_RADIUS_PX: f64 = 12.0;
/// Stage-1 patches.
pub const TRACK_PATCHES: usize = 20;
/// Stage-2 integer search radius, raster px, around the stage-1 motion.
pub const FINE_RADIUS: i32 = 3;
/// Re-acquire: the stage-0 shift range about each reference's own aim,
/// 1080p-equivalent px (ACCEPTANCE §11.1's return spread reaches 5 % of the
/// frame width, 96 px, as a sigma).
pub const REACQUIRE_RADIUS_PX: f64 = 256.0;
/// Re-acquire: the focal ratios stage 0 tries against each reference.
pub const REACQUIRE_RATIOS: [f64; 3] = [0.94, 1.0, 1.06];
/// Re-acquire: stage-0 patches.
pub const REACQUIRE_PATCHES: usize = 24;
/// Re-acquire: the stage-0 best must beat the best score anywhere more than
/// [`REACQUIRE_APART`] level px away by this much (an ambiguous search, a
/// repeated texture, is refused, never locked on a wrong period).
pub const REACQUIRE_MARGIN: f64 = 0.1;
pub const REACQUIRE_APART: i32 = 6;
/// Consecutive refused frames with a lost-matching reason before the
/// source searches the references.
pub const LOST_AFTER: u32 = 2;
/// Consecutive frames whose model check fails with otherwise good matches
/// (at least `MIN_INLIERS` inliers in `MIN_QUADRANTS` quadrants) before a
/// mount shift is reported (D-083).
pub const MOUNT_SHIFT_FRAMES: u32 = 8;
/// Lucas-Kanade iterations at most, and its convergence step (template
/// px).
pub const LK_ITERATIONS: u32 = 8;
pub const LK_STEP: f64 = 0.002;
/// A sub-pixel refinement that travels farther than this from its integer
/// peak (template px, across an edge patch's edge) is not bracketed.
pub const LK_MAX_TRAVEL: f64 = 1.5;
/// A patch whose shift information has its smaller eigenvalue below this
/// share of the larger is an edge patch (the aperture problem): it is
/// searched, bracketed and refined across its edge only, and its position
/// along the edge carries no weight in the fit (its information shape).
pub const EDGE_ANISOTROPY: f64 = 0.1;

/// A reference patch at one pyramid level (mean-free, with its energy).
#[derive(Clone, Debug, PartialEq)]
struct Level {
    size: usize,
    centred: Vec<f64>,
    energy: f64,
}

impl Level {
    fn new(size: usize, values: &[f64]) -> Level {
        let n = values.len().max(1) as f64;
        let mean = values.iter().sum::<f64>() / n;
        let centred: Vec<f64> = values.iter().map(|v| v - mean).collect();
        let energy = centred.iter().map(|v| v * v).sum();
        Level {
            size,
            centred,
            energy,
        }
    }
}

/// One stored reference patch, prepared for matching (read-only).
#[derive(Clone, Debug, PartialEq)]
pub struct RefPatch {
    /// Centre in the reference image, raster px.
    pub u: f64,
    pub v: f64,
    pub texture: f64,
    /// Side at the raster, px.
    pub size: usize,
    /// Pyramid: level `k` is the patch box-averaged by `2^k`.
    levels: Vec<Level>,
    /// Raster-level values and gradients for Lucas-Kanade (interior pixels
    /// only), and the inverse of its constant normal matrix over
    /// `(gain, offset, shift x, shift y)`.
    lk_t: Vec<f64>,
    lk_gx: Vec<f64>,
    lk_gy: Vec<f64>,
    lk_offsets: Vec<(f64, f64)>,
    lk_inv: [[f64; 4]; 4],
    /// The interior pixels mean-free, and their energy (the refined NCC).
    lk_centred: Vec<f64>,
    lk_energy: f64,
    /// The shift's information in template px (`[xx, xy, yy]`, the gain and
    /// offset marginalised): the aperture of the patch.
    lk_info: [f64; 3],
    /// For an edge patch ([`EDGE_ANISOTROPY`]), the unit direction across
    /// its edge (template px); `None` for a patch textured both ways.
    across: Option<(f64, f64)>,
}

fn box_down(values: &[f64], size: usize) -> Vec<f64> {
    let h = size / 2;
    let mut out = Vec::with_capacity(h * h);
    for j in 0..h {
        for i in 0..h {
            let at = |x: usize, y: usize| values[y * size + x];
            out.push(
                0.25 * (at(2 * i, 2 * j)
                    + at(2 * i + 1, 2 * j)
                    + at(2 * i, 2 * j + 1)
                    + at(2 * i + 1, 2 * j + 1)),
            );
        }
    }
    out
}

impl RefPatch {
    fn new(u: f64, v: f64, texture: f64, size: usize, values: Vec<f64>) -> Option<RefPatch> {
        if size < 8 || values.len() != size * size {
            return None;
        }
        let mut levels = vec![Level::new(size, &values)];
        let (mut cur, mut s) = (values.clone(), size);
        while s >= 16 && s.is_multiple_of(2) {
            cur = box_down(&cur, s);
            s /= 2;
            levels.push(Level::new(s, &cur));
        }
        let (mut lk_t, mut lk_gx, mut lk_gy, mut lk_offsets) =
            (Vec::new(), Vec::new(), Vec::new(), Vec::new());
        let half = size as f64 / 2.0;
        for j in 1..size - 1 {
            for i in 1..size - 1 {
                let at = |x: usize, y: usize| values[y * size + x];
                lk_t.push(at(i, j));
                lk_gx.push(0.5 * (at(i + 1, j) - at(i - 1, j)));
                lk_gy.push(0.5 * (at(i, j + 1) - at(i, j - 1)));
                lk_offsets.push((i as f64 + 0.5 - half, j as f64 + 0.5 - half));
            }
        }
        let mut m = [[0.0; 4]; 4];
        for k in 0..lk_t.len() {
            let row = [lk_t[k], 1.0, -lk_gx[k], -lk_gy[k]];
            for a in 0..4 {
                for b in 0..4 {
                    m[a][b] += row[a] * row[b];
                }
            }
        }
        let lk_inv = reg::invert(m)?;
        if levels[0].energy <= f64::EPSILON {
            return None;
        }
        let mean = lk_t.iter().sum::<f64>() / lk_t.len().max(1) as f64;
        let lk_centred: Vec<f64> = lk_t.iter().map(|t| t - mean).collect();
        let lk_energy = lk_centred.iter().map(|v| v * v).sum();
        // The shift block of the inverse normal matrix is the shift's
        // covariance shape; its inverse the information.
        let (cxx, cxy, cyy) = (
            lk_inv[2][2],
            0.5 * (lk_inv[2][3] + lk_inv[3][2]),
            lk_inv[3][3],
        );
        let det = cxx * cyy - cxy * cxy;
        let lk_info = if det > 0.0 {
            [cyy / det, -cxy / det, cxx / det]
        } else {
            reg::ISOTROPIC
        };
        let across = {
            let [a, b, c] = lk_info;
            let tr = a + c;
            let disc = (0.25 * tr * tr - (a * c - b * b)).max(0.0).sqrt();
            let (l1, l2) = (0.5 * tr + disc, 0.5 * tr - disc);
            if l1 > 0.0 && l2 < EDGE_ANISOTROPY * l1 {
                let (vx, vy) = if b.abs() > 1e-300 {
                    (l1 - c, b)
                } else if a >= c {
                    (1.0, 0.0)
                } else {
                    (0.0, 1.0)
                };
                let n = vx.hypot(vy);
                Some((vx / n, vy / n))
            } else {
                None
            }
        };
        Some(RefPatch {
            u,
            v,
            texture,
            size,
            levels,
            lk_t,
            lk_gx,
            lk_gy,
            lk_offsets,
            lk_inv,
            lk_centred,
            lk_energy,
            lk_info,
            across,
        })
    }

    fn level(&self, k: usize) -> Option<&Level> {
        self.levels.get(k)
    }
}

/// One reference framing as the source holds it (read-only).
#[derive(Clone, Debug, PartialEq)]
pub struct RefFraming {
    /// Its index in the venue's `[[reference]]` list.
    pub index: u16,
    pub id: String,
    /// The calibrated camera at the live raster.
    pub camera: CameraModel,
    pub focal_ratio_range: [f64; 2],
    pub lens_certified: bool,
    pub lens_note: String,
    pub patches: Vec<RefPatch>,
    /// The venue's hold-mean record of the patches (D-083 round 2): the
    /// reference term of the registered covariance; `None` gives an
    /// infinite registered e95.
    pub patch_mean: Option<PatchMean>,
    /// The calibrated camera at each pyramid level (level 0 = `camera`).
    level_cameras: Vec<CameraModel>,
    /// Stage-1 and stage-0 patch choices (indices into `patches`).
    track_pick: Vec<usize>,
    reacquire_pick: Vec<usize>,
}

/// The venue's references, prepared once and never changed (module docs).
#[derive(Debug, PartialEq)]
pub struct ReferenceSet {
    framings: Vec<RefFraming>,
    raster: ImageSize,
    /// 1080p-equivalent px per raster px.
    px_scale: f64,
    /// The venue calibration's revision (`PoseSource::Registered`).
    revision: u64,
    venue: VenueFile,
}

fn decode_luma(hex: &str, n: usize) -> Option<Vec<f64>> {
    let v: Option<Vec<f64>> = hex
        .as_bytes()
        .chunks(3)
        .map(|c| {
            std::str::from_utf8(c)
                .ok()
                .and_then(|s| u16::from_str_radix(s, 16).ok())
                .map(f64::from)
        })
        .collect();
    v.filter(|v| v.len() == n)
}

/// The most textured `n` patches, taken round-robin over the image
/// quadrants so every quadrant is represented where it can be.
fn pick(patches: &[RefPatch], raster: ImageSize, n: usize) -> Vec<usize> {
    let mut by_quad: Vec<Vec<usize>> = vec![Vec::new(); 4];
    for (i, p) in patches.iter().enumerate() {
        by_quad[reg::quadrant(raster, ImagePoint::new(p.u, p.v))].push(i);
    }
    for q in &mut by_quad {
        q.sort_by(|a, b| {
            patches[*b]
                .texture
                .total_cmp(&patches[*a].texture)
                .then(a.cmp(b))
        });
    }
    let mut out = Vec::new();
    let mut k = 0;
    while out.len() < n && by_quad.iter().any(|q| k < q.len()) {
        for q in &by_quad {
            if let Some(&i) = q.get(k)
                && out.len() < n
            {
                out.push(i);
            }
        }
        k += 1;
    }
    out
}

/// The camera of a reference entry (the venue's camera mount with the
/// reference's pose and optics) at 1080p.
pub fn reference_camera(venue: &VenueFile, r: &ReferenceEntry) -> Option<CameraModel> {
    let mount = venue.camera_mount(&r.camera)?;
    let distortion = notele_core::camera::RadialDistortion { k1: r.k1, k2: r.k2 };
    Some(CameraModel {
        mount,
        raster: ImageSize::HD_1080,
        principal_point: ImagePoint::new(r.principal_point[0], r.principal_point[1]),
        max_valid_radius: distortion.conditioned_radius().min(2.0),
        pose: notele_core::camera::CameraPose {
            ptz: notele_core::camera::Ptz {
                pan_rad: r.pan_rad,
                tilt_rad: r.tilt_rad,
                focal_px: r.focal_px,
            },
            distortion,
        },
    })
}

/// `cam` at a raster `k` times the size (focal and principal point scaled;
/// SPEC §4.4 pixel centres scale exactly).
fn scaled_camera(cam: &CameraModel, k: f64, raster: ImageSize) -> CameraModel {
    let mut c = cam.clone();
    c.raster = raster;
    c.principal_point = ImagePoint::new(cam.principal_point.u * k, cam.principal_point.v * k);
    c.pose.ptz.focal_px *= k;
    c
}

impl ReferenceSet {
    /// Prepares every `[[reference]]` of `venue` for a live raster of
    /// `raster` (1920 x 1080, or 960 x 540 at half scale). The venue is
    /// taken by value and kept read-only (its maps are read through
    /// [`ReferenceEntry`]'s gating accessors). `revision` is the venue's
    /// `gate::fixed::calibration_revision`.
    pub fn from_venue(
        venue: VenueFile,
        raster: ImageSize,
        revision: u64,
    ) -> Result<ReferenceSet, String> {
        let k = f64::from(raster.width) / 1920.0;
        let shrink = match (raster.width, raster.height) {
            (1920, 1080) => 0,
            (960, 540) => 1,
            (w, h) => {
                return Err(format!(
                    "registration supports a 1920 x 1080 or 960 x 540 raster, not {w} x {h}"
                ));
            }
        };
        if venue.references.is_empty() {
            return Err(
                "the venue has no [[reference]] (calibrate venue --recording writes them)".into(),
            );
        }
        let mut framings = Vec::new();
        for (i, r) in venue.references.iter().enumerate() {
            let index = u16::try_from(i).map_err(|_| "too many references")?;
            let cam = reference_camera(&venue, r)
                .ok_or_else(|| format!("reference {}: unknown camera {:?}", r.id, r.camera))?;
            let camera = scaled_camera(&cam, k, raster);
            let mut patches = Vec::new();
            for (pi, p) in r.patches.iter().enumerate() {
                let n = (p.size_px as usize).pow(2);
                let mut values = decode_luma(&p.luma, n)
                    .ok_or_else(|| format!("reference {} patch {pi}: bad luma", r.id))?;
                let mut size = p.size_px as usize;
                for _ in 0..shrink {
                    if !size.is_multiple_of(2) {
                        return Err(format!("reference {} patch {pi}: odd size", r.id));
                    }
                    values = box_down(&values, size);
                    size /= 2;
                }
                if let Some(rp) = RefPatch::new(p.u * k, p.v * k, p.texture, size, values) {
                    patches.push(rp);
                }
            }
            let levels = patches.first().map_or(1, |p| p.levels.len());
            let level_cameras = (0..levels)
                .map(|l| {
                    let s = 1.0 / f64::from(1u32 << l);
                    let rs = ImageSize {
                        width: raster.width >> l,
                        height: raster.height >> l,
                    };
                    scaled_camera(&camera, s, rs)
                })
                .collect();
            let track_pick = pick(&patches, raster, TRACK_PATCHES);
            let reacquire_pick = pick(&patches, raster, REACQUIRE_PATCHES);
            framings.push(RefFraming {
                index,
                id: r.id.clone(),
                camera,
                focal_ratio_range: r.focal_ratio_range,
                lens_certified: r.lens_certified,
                lens_note: r.lens_note.clone(),
                patches,
                patch_mean: r.patch_mean.clone(),
                level_cameras,
                track_pick,
                reacquire_pick,
            });
        }
        Ok(ReferenceSet {
            framings,
            raster,
            px_scale: 1.0 / k,
            revision,
            venue,
        })
    }

    pub fn framings(&self) -> &[RefFraming] {
        &self.framings
    }

    pub fn raster(&self) -> ImageSize {
        self.raster
    }

    pub fn px_scale(&self) -> f64 {
        self.px_scale
    }

    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// The venue the set was built from (read-only).
    pub fn venue(&self) -> &VenueFile {
        &self.venue
    }

    /// The venue's entry of reference `i` (its maps, read through the
    /// gating accessors).
    pub fn entry(&self, i: u16) -> Option<&ReferenceEntry> {
        self.venue.references.get(usize::from(i))
    }

    /// A SHA-256 over everything the set holds (cameras, ranges, lens
    /// flags, every patch value at every level), for the static-reference
    /// test: it must not change while the source runs.
    pub fn content_digest(&self) -> [u8; 32] {
        let mut b: Vec<u8> = Vec::new();
        let mut f = |x: f64| b.extend_from_slice(&x.to_bits().to_le_bytes());
        for r in &self.framings {
            let c = &r.camera;
            for x in [
                c.pose.ptz.pan_rad,
                c.pose.ptz.tilt_rad,
                c.pose.ptz.focal_px,
                c.pose.distortion.k1,
                c.pose.distortion.k2,
                c.principal_point.u,
                c.principal_point.v,
                c.mount.rotation_centre.x,
                c.mount.rotation_centre.y,
                c.mount.rotation_centre.z,
                c.mount.attitude.roll_rad,
                c.mount.attitude.pitch_rad,
                c.mount.nodal_offset_m,
                r.focal_ratio_range[0],
                r.focal_ratio_range[1],
                f64::from(u8::from(r.lens_certified)),
            ] {
                f(x);
            }
            if let Some(m) = &r.patch_mean {
                f(m.patch_sigma_px);
                for v in m.motion_covariance.iter().flatten() {
                    f(*v);
                }
            }
            for p in &r.patches {
                f(p.u);
                f(p.v);
                for l in &p.levels {
                    for v in &l.centred {
                        f(*v);
                    }
                    f(l.energy);
                }
                for v in p.lk_t.iter().chain(&p.lk_gx).chain(&p.lk_gy) {
                    f(*v);
                }
            }
        }
        let mut text = self.venue.to_toml().unwrap_or_default().into_bytes();
        b.append(&mut text);
        notele_core::hash::sha256(&b)
    }
}

/// The live frame's luma pyramid (level 0 borrowed).
pub struct Pyramid<'a> {
    l0: &'a [u16],
    w: u32,
    h: u32,
    up: Vec<(Vec<u16>, u32, u32)>,
}

impl<'a> Pyramid<'a> {
    /// `None` for a malformed raster.
    pub fn new(luma: &'a [u16], w: u32, h: u32) -> Option<Pyramid<'a>> {
        raster_valid(luma, w, h).then_some(Pyramid {
            l0: luma,
            w,
            h,
            up: Vec::new(),
        })
    }

    fn ensure(&mut self, level: usize) {
        while self.up.len() < level {
            let (src, w, h) = match self.up.last() {
                Some((v, w, h)) => (v.as_slice(), *w, *h),
                None => (self.l0, self.w, self.h),
            };
            let (nw, nh) = (w / 2, h / 2);
            let mut out = Vec::with_capacity((nw * nh) as usize);
            for j in 0..nh as usize {
                for i in 0..nw as usize {
                    let at = |x: usize, y: usize| u32::from(src[y * w as usize + x]);
                    let s = at(2 * i, 2 * j)
                        + at(2 * i + 1, 2 * j)
                        + at(2 * i, 2 * j + 1)
                        + at(2 * i + 1, 2 * j + 1);
                    out.push(((s + 2) / 4) as u16);
                }
            }
            self.up.push((out, nw, nh));
        }
    }

    fn level(&self, level: usize) -> (&[u16], u32, u32) {
        if level == 0 {
            return (self.l0, self.w, self.h);
        }
        match self.up.get(level - 1) {
            Some((v, w, h)) => (v.as_slice(), *w, *h),
            None => (self.l0, self.w, self.h),
        }
    }
}

/// Zero-mean NCC of a mean-free template against samples (`None` for a
/// flat window).
pub fn zncc(centred: &[f64], energy: f64, samples: impl Iterator<Item = f64>) -> Option<f64> {
    let (mut sum, mut sq, mut cross, mut n) = (0.0, 0.0, 0.0, 0.0f64);
    for (t, v) in centred.iter().zip(samples) {
        sum += v;
        sq += v * v;
        cross += t * v;
        n += 1.0;
    }
    let var = sq - sum * sum / n.max(1.0);
    (var > f64::EPSILON && energy > f64::EPSILON)
        .then(|| (cross / (energy * var).sqrt()).clamp(-1.0, 1.0))
}

/// The warp's local affine map at a reference position: frame px per
/// reference px (central differences of the core warp over 1 px).
fn local_map(
    cam: &CameraModel,
    m: &ReferenceMotion,
    c: ImagePoint,
) -> Option<(ImagePoint, [[f64; 2]; 2])> {
    let p = reg::warp(cam, m, c)?;
    let px = reg::warp(cam, m, ImagePoint::new(c.u + 0.5, c.v))?;
    let mx = reg::warp(cam, m, ImagePoint::new(c.u - 0.5, c.v))?;
    let py = reg::warp(cam, m, ImagePoint::new(c.u, c.v + 0.5))?;
    let my = reg::warp(cam, m, ImagePoint::new(c.u, c.v - 0.5))?;
    Some((p, [[px.u - mx.u, py.u - my.u], [px.v - mx.v, py.v - my.v]]))
}

/// One patch's match on one frame.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum PatchMatch {
    /// Not keyed paintable everywhere, or off the raster: not used.
    NotUsable,
    /// Searched; the NCC peak on the window's edge (or the refinement
    /// travelled off it): not bracketed.
    NotBracketed,
    /// Matched: its centre's position in the frame, its NCC, its
    /// information shape in the frame and its LK gain.
    Found {
        frame_px: ImagePoint,
        ncc: f64,
        info: [f64; 3],
        gain: f64,
    },
}

/// Integer NCC search of a patch level around `p` (level px) over `±r`
/// steps of the template grid through the local map `a`. Returns the best
/// offset (template px), its NCC and the NCC surface around it (3 x 3) for
/// a parabola, or `None` when the window leaves the raster.
#[allow(clippy::type_complexity)]
fn search(
    img: (&[u16], u32, u32),
    t: &Level,
    p: (f64, f64),
    a: [[f64; 2]; 2],
    r: i32,
) -> Option<((i32, i32), f64, [[f64; 3]; 3])> {
    let s = t.size as i32;
    let side = (s + 2 * r) as usize;
    let half = f64::from(s) / 2.0;
    let mut grid = Vec::with_capacity(side * side);
    for j in 0..side {
        for i in 0..side {
            let ox = i as f64 - f64::from(r) + 0.5 - half;
            let oy = j as f64 - f64::from(r) + 0.5 - half;
            let x = p.0 + a[0][0] * ox + a[0][1] * oy;
            let y = p.1 + a[1][0] * ox + a[1][1] * oy;
            grid.push(bilinear(img.0, img.1, img.2, x, y)?);
        }
    }
    let n = (2 * r + 1) as usize;
    let mut scores = vec![f64::NEG_INFINITY; n * n];
    for dy in 0..n {
        for dx in 0..n {
            let it = (0..t.size).flat_map(|j| {
                let row = (dy + j) * side + dx;
                grid[row..row + t.size].iter().copied()
            });
            if let Some(v) = zncc(&t.centred, t.energy, it) {
                scores[dy * n + dx] = v;
            }
        }
    }
    let (best, &v) = scores
        .iter()
        .enumerate()
        .max_by(|x, y| x.1.total_cmp(y.1).then(y.0.cmp(&x.0)))?;
    let (bx, by) = ((best % n) as i32, (best / n) as i32);
    let at = |x: i32, y: i32| -> f64 {
        if x < 0 || y < 0 || x >= n as i32 || y >= n as i32 {
            f64::NEG_INFINITY
        } else {
            scores[y as usize * n + x as usize]
        }
    };
    let around =
        std::array::from_fn(|j| std::array::from_fn(|i| at(bx + i as i32 - 1, by + j as i32 - 1)));
    Some(((bx - r, by - r), v, around))
}

/// The sub-pixel offset of a 3 x 3 NCC peak (separable parabolas,
/// clamped to half a step); `(0, 0)` when not a peak.
fn parabola(s: &[[f64; 3]; 3]) -> (f64, f64) {
    let one = |l: f64, c: f64, r: f64| {
        let d = l - 2.0 * c + r;
        if l.is_finite() && r.is_finite() && d < 0.0 {
            (0.5 * (l - r) / d).clamp(-0.5, 0.5)
        } else {
            0.0
        }
    };
    (
        one(s[1][0], s[1][1], s[1][2]),
        one(s[0][1], s[1][1], s[2][1]),
    )
}

/// Inverse-compositional Lucas-Kanade with a gain and an offset from the
/// template offset `d0`: returns the refined offset (template px), the NCC
/// there and the gain there (the least-squares `a` of `frame ≈ a × patch +
/// b` over the interior pixels: the contrast the frame holds of the patch,
/// [`reg::contrast_ratio`]), or `None` when it leaves the raster or travels
/// more than [`LK_MAX_TRAVEL`].
fn refine(
    img: (&[u16], u32, u32),
    patch: &RefPatch,
    p: (f64, f64),
    a: [[f64; 2]; 2],
    d0: (f64, f64),
) -> Option<((f64, f64), f64, f64)> {
    let mut d = d0;
    let sample = |d: (f64, f64)| -> Option<Vec<f64>> {
        patch
            .lk_offsets
            .iter()
            .map(|&(ox, oy)| {
                let (x, y) = (ox + d.0, oy + d.1);
                bilinear(
                    img.0,
                    img.1,
                    img.2,
                    p.0 + a[0][0] * x + a[0][1] * y,
                    p.1 + a[1][0] * x + a[1][1] * y,
                )
            })
            .collect()
    };
    // The least-squares (gain, offset, shift x, shift y) of the values.
    let solve = |values: &[f64]| -> [f64; 4] {
        let mut rhs = [0.0; 4];
        for (k, v) in values.iter().enumerate() {
            let row = [patch.lk_t[k], 1.0, -patch.lk_gx[k], -patch.lk_gy[k]];
            for (r, x) in rhs.iter_mut().zip(row) {
                *r += x * v;
            }
        }
        std::array::from_fn(|i| (0..4).map(|j| patch.lk_inv[i][j] * rhs[j]).sum())
    };
    let mut values = sample(d)?;
    for _ in 0..LK_ITERATIONS {
        let x = solve(&values);
        let gain = x[0];
        if !(gain.is_finite() && gain.abs() > 1e-6) {
            return None;
        }
        let mut step = (x[2] / gain, x[3] / gain);
        if let Some(v) = patch.across {
            // An edge patch moves across its edge only.
            let t = step.0 * v.0 + step.1 * v.1;
            step = (t * v.0, t * v.1);
        }
        d = (d.0 + step.0, d.1 + step.1);
        if (d.0 - d0.0).hypot(d.1 - d0.1) > LK_MAX_TRAVEL {
            return None;
        }
        values = sample(d)?;
        if step.0.hypot(step.1) < LK_STEP {
            break;
        }
    }
    // NCC and gain over the interior pixels refined (the rim carries no
    // gradient).
    let ncc = zncc(&patch.lk_centred, patch.lk_energy, values.iter().copied())?;
    let gain = solve(&values)[0];
    gain.is_finite().then_some((d, ncc, gain))
}

/// What the source did on one frame.
#[derive(Clone, Debug, PartialEq)]
pub struct Outcome {
    /// The reference registered against (or refused for), when one was
    /// chosen.
    pub reference: Option<u16>,
    pub counts: MatchCounts,
    pub fit: Option<Fit>,
    /// `None`: the frame publishes its pose.
    pub refusal: Option<RegistrationRefusal>,
    /// The composed camera when accepted (raster of the frame).
    pub camera: Option<CameraModel>,
    /// Stage-2 correspondences (raster px).
    pub matches: Vec<Correspondence>,
    /// Per stage-2 correspondence: the patch's index in the reference and
    /// its LK gain.
    pub patch_gains: Vec<(usize, f64)>,
    /// The contrast the inliers kept against the track's recent frames
    /// ([`reg::contrast_ratio`]); `None` without a fit or without a recent
    /// frame of the track on this reference (the frame cannot pass).
    pub contrast: Option<f64>,
    /// Whether this frame searched the references (a re-acquire frame).
    pub reacquire: bool,
    /// The search seed this frame started from (reference and motion):
    /// only where it looked, never a reference.
    pub seed: Option<(u16, ReferenceMotion)>,
}

impl Outcome {
    fn refused(reference: Option<u16>, refusal: RegistrationRefusal) -> Outcome {
        Outcome {
            reference,
            counts: MatchCounts::default(),
            fit: None,
            refusal: Some(refusal),
            camera: None,
            matches: Vec::new(),
            patch_gains: Vec::new(),
            contrast: None,
            reacquire: false,
            seed: None,
        }
    }
}

/// The refusal bound a source applies. [`Registrar::new`] uses SPEC
/// §21.4's value; [`Registrar::diagnostic`] takes another one for
/// evaluation only (`eval reg --diagnostic-max-residual-px`, every report of
/// it labelled a diagnostic, D-083): the render's live path never builds one.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Bounds {
    /// Inlier RMS residual bound, 1080p-equivalent px.
    pub max_residual_px: f64,
}

impl Bounds {
    /// SPEC §21.4's bound.
    pub const SPEC: Bounds = Bounds {
        max_residual_px: reg::MAX_RESIDUAL_PX,
    };
}

/// The registered pose source of one camera (module docs). It holds the
/// reference set behind a shared, immutable `Arc` and, per frame, only the
/// search seed, the loss state and the contrast history.
#[derive(Clone, Debug)]
pub struct Registrar {
    set: Arc<ReferenceSet>,
    bounds: Bounds,
    seed: Option<(u16, ReferenceMotion)>,
    refused_run: u32,
    lost: bool,
    cursor: usize,
    model_run: u32,
    /// The track's own recent match statistics (D-083 review round 3): the
    /// reference and, for up to [`reg::CONTRAST_HISTORY`] of the last frames
    /// whose matching found the camera on it, each patch's LK gain (inliers
    /// only; indexed by patch). What [`reg::contrast_ratio`] compares a
    /// frame against; never matched against and never a reference. Cleared
    /// when the source loses the camera (a re-acquire starts a new track).
    history: Option<(u16, Vec<Vec<Option<f64>>>)>,
}

/// The stage-2 measurement of one reference at one motion.
struct Measured {
    counts: MatchCounts,
    matches: Vec<Correspondence>,
    /// Per match: the patch's index and its LK gain.
    patch_gains: Vec<(usize, f64)>,
}

impl Registrar {
    /// A source with no seed: its first frame searches the references.
    pub fn new(set: Arc<ReferenceSet>) -> Registrar {
        Registrar::diagnostic(set, Bounds::SPEC)
    }

    /// A source with another residual bound, for evaluation only (see
    /// [`Bounds`]).
    pub fn diagnostic(set: Arc<ReferenceSet>, bounds: Bounds) -> Registrar {
        Registrar {
            set,
            bounds,
            seed: None,
            refused_run: 0,
            lost: true,
            cursor: 0,
            model_run: 0,
            history: None,
        }
    }

    pub fn references(&self) -> &Arc<ReferenceSet> {
        &self.set
    }

    /// Registers one frame (module docs). `luma` is the frame's 10-bit
    /// luma at the set's raster, `matte` its key.
    pub fn step(&mut self, luma: &[u16], matte: &MatteView<'_>) -> Outcome {
        let raster = self.set.raster;
        let Some(mut pyr) = Pyramid::new(luma, raster.width, raster.height) else {
            return Outcome::refused(None, RegistrationRefusal::PatchCount);
        };
        let mut out = match self.seed {
            Some(seed) => {
                let mut o = self.track(&mut pyr, matte, seed);
                o.seed = Some(seed);
                o
            }
            None => Outcome::refused(None, RegistrationRefusal::SearchLost),
        };
        if out.refusal.is_none() {
            self.accept(&out);
            return out;
        }
        // Mount shift: the model check failing with otherwise good matches.
        let good_matches_model_fails = out.fit.as_ref().is_some_and(|f| {
            f.inliers >= reg::MIN_INLIERS
                && f.quadrants >= reg::MIN_QUADRANTS
                && f.model_check
                    .is_some_and(|m| m.ratio > reg::MODEL_CHECK_MARGIN)
        }) && matches!(
            out.refusal,
            Some(RegistrationRefusal::ModelCheck | RegistrationRefusal::Residual)
        );
        self.model_run = if good_matches_model_fails {
            self.model_run + 1
        } else {
            0
        };
        if self.matched(&out) {
            // The matching found the camera (the frame is refused for its
            // residual, focal range or model): the fit is where the next
            // frame looks (a search start only, never published).
            self.look_from(&out);
        } else {
            self.refused_run += 1;
        }
        if self.model_run >= MOUNT_SHIFT_FRAMES {
            out.refusal = Some(RegistrationRefusal::MountShift);
            return out;
        }
        // A contrast drop not matched (a measured drop, not a missing
        // history) is a frame whose matching did not find the camera whole.
        let lost_reason = matches!(
            out.refusal,
            Some(
                RegistrationRefusal::NoReference
                    | RegistrationRefusal::SearchLost
                    | RegistrationRefusal::SearchRange
                    | RegistrationRefusal::NccFloor
                    | RegistrationRefusal::TooFewInliers
                    | RegistrationRefusal::TooFewQuadrants
                    | RegistrationRefusal::ContrastDrop
            )
        ) && !self.matched(&out);
        if lost_reason && (self.lost || self.refused_run >= LOST_AFTER) {
            self.lost = true;
            // A re-acquire starts a new track: its own frame has no recent
            // frame to compare against, so it cannot pass (fail-closed).
            self.history = None;
            let mut r = self.reacquire(&mut pyr, matte);
            r.reacquire = true;
            r.seed = out.seed;
            if r.refusal.is_none() {
                self.accept(&r);
                return r;
            }
            if matches!(r.refusal, Some(RegistrationRefusal::LensUncertified { .. })) {
                return r;
            }
            if self.matched(&r) {
                self.look_from(&r);
                return r;
            }
            out = Outcome {
                refusal: Some(RegistrationRefusal::SearchLost),
                ..r
            };
        }
        out
    }

    /// A refused outcome whose matching found the camera: at least
    /// `MIN_INLIERS` inliers in `MIN_QUADRANTS` quadrants, refused only for
    /// its residual, focal range or model check, or for the contrast rule
    /// with no recent frame to compare against (the first frame of a track).
    /// A measured contrast drop is never matched: a transition frame's fit
    /// is never the next frame's seed and never enters the history.
    fn matched(&self, o: &Outcome) -> bool {
        let reason = match o.refusal {
            Some(
                RegistrationRefusal::Residual
                | RegistrationRefusal::FocalRange
                | RegistrationRefusal::ModelCheck,
            ) => true,
            Some(RegistrationRefusal::ContrastDrop) => o.contrast.is_none(),
            _ => false,
        };
        reason
            && o.fit
                .as_ref()
                .is_some_and(|f| f.inliers >= reg::MIN_INLIERS && f.quadrants >= reg::MIN_QUADRANTS)
    }

    /// Where the next frame looks from a refused but matched outcome (a
    /// search start; the frame stays refused).
    fn look_from(&mut self, o: &Outcome) {
        if let (Some(r), Some(f)) = (o.reference, &o.fit) {
            self.seed = Some((r, f.motion));
        }
        self.remember(o);
        self.refused_run = 0;
        self.lost = false;
    }

    fn accept(&mut self, o: &Outcome) {
        if let (Some(r), Some(f)) = (o.reference, &o.fit) {
            self.seed = Some((r, f.motion));
        }
        self.remember(o);
        self.refused_run = 0;
        self.model_run = 0;
        self.lost = false;
    }

    /// Adds a frame whose matching found the camera to the contrast history
    /// (its inliers' gains; a new history on another reference).
    fn remember(&mut self, o: &Outcome) {
        let (Some(r), Some(f)) = (o.reference, &o.fit) else {
            return;
        };
        let n = self
            .set
            .framings
            .get(usize::from(r))
            .map_or(0, |x| x.patches.len());
        let mut gains = vec![None; n];
        for (&(p, g), _) in o
            .patch_gains
            .iter()
            .zip(&f.inlier)
            .filter(|(_, inlier)| **inlier)
        {
            if let Some(x) = gains.get_mut(p) {
                *x = Some(g);
            }
        }
        match &mut self.history {
            Some((i, h)) if *i == r => {
                h.push(gains);
                if h.len() > reg::CONTRAST_HISTORY {
                    h.remove(0);
                }
            }
            _ => self.history = Some((r, vec![gains])),
        }
    }

    /// The contrast of matches against the history on reference `r`
    /// (`keep`: which matches count).
    fn contrast(&self, r: u16, patch_gains: &[(usize, f64)], keep: &[bool]) -> Option<f64> {
        let (i, h) = self.history.as_ref()?;
        if *i != r {
            return None;
        }
        let current: Vec<(usize, f64)> = patch_gains
            .iter()
            .zip(keep)
            .filter(|(_, k)| **k)
            .map(|(g, _)| *g)
            .collect();
        reg::contrast_ratio(&current, h)
    }

    /// Tracking from a seed: reference by geometry, then stages 1 and 2.
    fn track(
        &mut self,
        pyr: &mut Pyramid<'_>,
        matte: &MatteView<'_>,
        seed: (u16, ReferenceMotion),
    ) -> Outcome {
        let set = Arc::clone(&self.set);
        let Some(from) = set.framings.get(usize::from(seed.0)) else {
            return Outcome::refused(None, RegistrationRefusal::SearchLost);
        };
        let Some(frame_cam) = reg::compose(&from.camera, &seed.1) else {
            return Outcome::refused(None, RegistrationRefusal::SearchLost);
        };
        let refs: Vec<(&CameraModel, [f64; 2])> = set
            .framings
            .iter()
            .map(|r| (&r.camera, r.focal_ratio_range))
            .collect();
        let Some((i, m)) = reg::choose_reference(&refs, &frame_cam) else {
            return Outcome::refused(None, RegistrationRefusal::NoReference);
        };
        let r = &set.framings[i];
        if !r.lens_certified {
            // The refusal is a located one, naming the reference; the seed
            // stays where it was.
            return Outcome::refused(
                Some(r.index),
                RegistrationRefusal::LensUncertified { reference: r.index },
            );
        }
        self.register(pyr, matte, r, m, false)
    }

    /// Stages 1 and 2 against reference `r` from motion `m`; `wide`: the
    /// start came from the re-acquire search (stage 1 runs at twice its
    /// radius first).
    fn register(
        &self,
        pyr: &mut Pyramid<'_>,
        matte: &MatteView<'_>,
        r: &RefFraming,
        m: ReferenceMotion,
        wide: bool,
    ) -> Outcome {
        let mut start = m;
        if wide {
            start = self
                .coarse(pyr, r, start, 2.0 * TRACK_RADIUS_PX)
                .unwrap_or(start);
        }
        let start = self.coarse(pyr, r, start, TRACK_RADIUS_PX).unwrap_or(start);
        let meas = self.fine(pyr, matte, r, &start);
        let fit = reg::fit_with_reference(
            &r.camera,
            &meas.matches,
            start,
            self.set.raster,
            self.set.px_scale,
            r.patch_mean.as_ref(),
        );
        let contrast = fit
            .as_ref()
            .and_then(|f| self.contrast(r.index, &meas.patch_gains, &f.inlier));
        let refusal = reg::judge_with_contrast(
            &meas.counts,
            fit.as_ref(),
            r.focal_ratio_range,
            self.bounds.max_residual_px,
            contrast,
        );
        let camera = match (&refusal, &fit) {
            (None, Some(f)) => reg::compose(&r.camera, &f.motion),
            _ => None,
        };
        let refusal = match (refusal, &camera) {
            (None, None) => Some(RegistrationRefusal::TooFewInliers),
            (x, _) => x,
        };
        Outcome {
            reference: Some(r.index),
            counts: meas.counts,
            fit,
            refusal,
            camera,
            matches: meas.matches,
            patch_gains: meas.patch_gains,
            contrast,
            reacquire: false,
            seed: None,
        }
    }

    /// The pyramid level where a patch of `r` is about `side` px.
    fn level_for(r: &RefFraming, side: usize) -> usize {
        let s = r.patches.first().map_or(side, |p| p.size);
        let mut l = 0;
        while (s >> (l + 1)) >= side && l + 1 < r.level_cameras.len() {
            l += 1;
        }
        l
    }

    /// Stage 1 (module docs): the motion from the coarse matches, or
    /// `None` with too few of them.
    fn coarse(
        &self,
        pyr: &mut Pyramid<'_>,
        r: &RefFraming,
        m: ReferenceMotion,
        radius_px: f64,
    ) -> Option<ReferenceMotion> {
        let l = Self::level_for(r, 16);
        pyr.ensure(l);
        let img = pyr.level(l);
        let cam = r.level_cameras.get(l)?;
        let step = f64::from(1u32 << l);
        let radius = ((radius_px / self.set.px_scale / step).round() as i32).max(2);
        let mut matches = Vec::new();
        for &pi in &r.track_pick {
            let patch = &r.patches[pi];
            let Some(t) = patch.level(l) else { continue };
            let c = ImagePoint::new(patch.u / step, patch.v / step);
            let Some((p, a)) = local_map(cam, &m, c) else {
                continue;
            };
            let Some(((dx, dy), ncc, around)) = search(img, t, (p.u, p.v), a, radius) else {
                continue;
            };
            if ncc < reg::MIN_INLIER_NCC || dx.abs() >= radius || dy.abs() >= radius {
                continue;
            }
            let (fx, fy) = parabola(&around);
            let (ox, oy) = (f64::from(dx) + fx, f64::from(dy) + fy);
            matches.push(Correspondence {
                reference_px: c,
                frame_px: ImagePoint::new(
                    p.u + a[0][0] * ox + a[0][1] * oy,
                    p.v + a[1][0] * ox + a[1][1] * oy,
                ),
                ncc,
                info: reg::ISOTROPIC,
            });
        }
        if matches.len() < 6 {
            return None;
        }
        let raster = ImageSize {
            width: self.set.raster.width >> l,
            height: self.set.raster.height >> l,
        };
        reg::fit(cam, &matches, m, raster, self.set.px_scale * step).map(|f| f.motion)
    }

    /// Stage 2 (module docs) at motion `m`.
    fn fine(
        &self,
        pyr: &Pyramid<'_>,
        matte: &MatteView<'_>,
        r: &RefFraming,
        m: &ReferenceMotion,
    ) -> Measured {
        let img = pyr.level(0);
        let mut counts = MatchCounts {
            patches: r.patches.len(),
            ..MatchCounts::default()
        };
        let (mut matches, mut patch_gains) = (Vec::new(), Vec::new());
        for (k, patch) in r.patches.iter().enumerate() {
            match self.match_patch(img, matte, r, patch, m) {
                PatchMatch::NotUsable => {}
                PatchMatch::NotBracketed => counts.usable += 1,
                PatchMatch::Found {
                    frame_px,
                    ncc,
                    info,
                    gain,
                } => {
                    counts.usable += 1;
                    counts.bracketed += 1;
                    counts.above_floor += usize::from(ncc >= reg::MIN_INLIER_NCC);
                    matches.push(Correspondence {
                        reference_px: ImagePoint::new(patch.u, patch.v),
                        frame_px,
                        ncc,
                        info,
                    });
                    patch_gains.push((k, gain));
                }
            }
        }
        Measured {
            counts,
            matches,
            patch_gains,
        }
    }

    /// One patch at full resolution at motion `m` (stage 2).
    fn match_patch(
        &self,
        img: (&[u16], u32, u32),
        matte: &MatteView<'_>,
        r: &RefFraming,
        patch: &RefPatch,
        m: &ReferenceMotion,
    ) -> PatchMatch {
        let Some((p, a)) = local_map(&r.camera, m, ImagePoint::new(patch.u, patch.v)) else {
            return PatchMatch::NotUsable;
        };
        let half = patch.size as f64 / 2.0;
        // Usable: every pixel of its predicted footprint in the raster and
        // keyed paintable.
        let clear = (0..patch.size).all(|j| {
            (0..patch.size).all(|i| {
                let (ox, oy) = (i as f64 + 0.5 - half, j as f64 + 0.5 - half);
                matte.paintable(
                    p.u + a[0][0] * ox + a[0][1] * oy,
                    p.v + a[1][0] * ox + a[1][1] * oy,
                )
            })
        });
        if !clear {
            return PatchMatch::NotUsable;
        }
        let Some(t) = patch.level(0) else {
            return PatchMatch::NotUsable;
        };
        let Some(((dx, dy), ncc, _)) = search(img, t, (p.u, p.v), a, FINE_RADIUS) else {
            return PatchMatch::NotUsable;
        };
        let start = match patch.across {
            // An edge patch: bracketed across its edge (its peak along the
            // edge is noise), and refined from the peak's across component.
            Some(v) => {
                let t = f64::from(dx) * v.0 + f64::from(dy) * v.1;
                if t.abs() >= f64::from(FINE_RADIUS) - 0.5 || ncc < 0.2 {
                    return PatchMatch::NotBracketed;
                }
                (t * v.0, t * v.1)
            }
            None => {
                if dx.abs() >= FINE_RADIUS || dy.abs() >= FINE_RADIUS || ncc < 0.2 {
                    return PatchMatch::NotBracketed;
                }
                (f64::from(dx), f64::from(dy))
            }
        };
        let Some((d, ncc, gain)) = refine(img, patch, (p.u, p.v), a, start) else {
            return PatchMatch::NotBracketed;
        };
        // The information in frame px: A⁻ᵀ H A⁻¹ (d_frame = A d_template).
        let det = a[0][0] * a[1][1] - a[0][1] * a[1][0];
        let info = if det.abs() > 1e-12 {
            let ai = [
                [a[1][1] / det, -a[0][1] / det],
                [-a[1][0] / det, a[0][0] / det],
            ];
            let h = patch.lk_info;
            let hm = [[h[0], h[1]], [h[1], h[2]]];
            let mut out = [[0.0; 2]; 2];
            for i in 0..2 {
                for j in 0..2 {
                    out[i][j] = (0..2)
                        .map(|k| (0..2).map(|l| ai[k][i] * hm[k][l] * ai[l][j]).sum::<f64>())
                        .sum();
                }
            }
            reg::info_shape([out[0][0], 0.5 * (out[0][1] + out[1][0]), out[1][1]])
        } else {
            reg::ISOTROPIC
        };
        PatchMatch::Found {
            frame_px: ImagePoint::new(
                p.u + a[0][0] * d.0 + a[0][1] * d.1,
                p.v + a[1][0] * d.0 + a[1][1] * d.1,
            ),
            ncc,
            info,
            gain,
        }
    }

    /// The references in the order the search tries them: geometric
    /// nearness (optical axis angle) to the seed's camera when there is a
    /// seed, else the venue's order.
    fn search_order(&self) -> Vec<usize> {
        let set = &self.set;
        let mut order: Vec<usize> = (0..set.framings.len()).collect();
        if let Some((i, m)) = self.seed
            && let Some(from) = set.framings.get(usize::from(i))
            && let Some(cam) = reg::compose(&from.camera, &m)
        {
            let axis = cam.optical_axis();
            order.sort_by(|a, b| {
                let ang = |k: usize| set.framings[k].camera.optical_axis().dot(axis);
                ang(*b).total_cmp(&ang(*a)).then(a.cmp(b))
            });
        }
        order
    }

    /// Re-acquire (module docs): stage 0 on the next reference in the
    /// search order, then stages 1 and 2.
    fn reacquire(&mut self, pyr: &mut Pyramid<'_>, matte: &MatteView<'_>) -> Outcome {
        let order = self.search_order();
        if order.is_empty() {
            return Outcome::refused(None, RegistrationRefusal::NoReference);
        }
        let k = order[self.cursor % order.len()];
        self.cursor = self.cursor.wrapping_add(1);
        let set = Arc::clone(&self.set);
        let r = &set.framings[k];
        let Some(m) = self.stage0(pyr, r) else {
            return Outcome::refused(Some(r.index), RegistrationRefusal::SearchLost);
        };
        let o = self.register(pyr, matte, r, m, true);
        // Would publish but for the missing history of a new track.
        let found = o.refusal.is_none()
            || (o.refusal == Some(RegistrationRefusal::ContrastDrop) && o.contrast.is_none());
        if found && !r.lens_certified {
            // Found on an uncertified reference: never published; the seed
            // is kept as a search start so the refusal stays located.
            if let Some(f) = &o.fit {
                self.seed = Some((r.index, f.motion));
                self.lost = false;
            }
            return Outcome {
                refusal: Some(RegistrationRefusal::LensUncertified { reference: r.index }),
                camera: None,
                ..o
            };
        }
        o
    }

    /// Stage 0: the joint NCC of the stage-0 patches over a shift grid and
    /// the focal ratios, at the level where a patch is about 8 px; the best
    /// as a motion (pan and tilt from the shift, the ratio's zoom).
    fn stage0(&self, pyr: &mut Pyramid<'_>, r: &RefFraming) -> Option<ReferenceMotion> {
        let l = Self::level_for(r, 8);
        pyr.ensure(l);
        let (img, w, h) = pyr.level(l);
        let cam = r.level_cameras.get(l)?;
        let step = f64::from(1u32 << l);
        let f = cam.pose.ptz.focal_px;
        let radius = (REACQUIRE_RADIUS_PX / self.set.px_scale / step).round() as i32;
        // The mean NCC of the stage-0 patches at a focal ratio and a shift
        // (level px), over the patches inside the raster (at least
        // MIN_INLIERS of them, else no score).
        let score = |ratio: f64, dx: i32, dy: i32| -> Option<f64> {
            let zoom = ReferenceMotion {
                ln_focal_ratio: ratio.ln(),
                ..ReferenceMotion::IDENTITY
            };
            let (mut sum, mut n, mut tried) = (0.0, 0usize, 0usize);
            for &pi in &r.reacquire_pick {
                let patch = &r.patches[pi];
                let Some(t) = patch.level(l) else { continue };
                let Some(p) =
                    reg::warp(cam, &zoom, ImagePoint::new(patch.u / step, patch.v / step))
                else {
                    continue;
                };
                tried += 1;
                let s = t.size as i64;
                let x = (p.u - t.size as f64 / 2.0).round() as i64 + i64::from(dx);
                let y = (p.v - t.size as f64 / 2.0).round() as i64 + i64::from(dy);
                if x < 0 || y < 0 || x + s > i64::from(w) || y + s > i64::from(h) {
                    continue;
                }
                let it = (0..t.size).flat_map(|j| {
                    let row = (y as usize + j) * w as usize + x as usize;
                    img[row..row + t.size].iter().map(|v| f64::from(*v))
                });
                if let Some(v) = zncc(&t.centred, t.energy, it) {
                    sum += v;
                    n += 1;
                }
            }
            (n >= reg::MIN_INLIERS).then(|| sum / tried.max(1) as f64)
        };
        // A grid of 2 level px over the range at each ratio.
        let mut best: Option<(f64, f64, i32, i32)> = None;
        fn consider(
            best: &mut Option<(f64, f64, i32, i32)>,
            v: Option<f64>,
            ratio: f64,
            dx: i32,
            dy: i32,
        ) {
            if let Some(v) = v
                && best.is_none_or(|b| v > b.0)
            {
                *best = Some((v, ratio, dx, dy));
            }
        }
        let mut grid: Vec<(f64, i32, i32)> = Vec::new();
        for ratio in REACQUIRE_RATIOS {
            let mut dy = -radius;
            while dy <= radius {
                let mut dx = -radius;
                while dx <= radius {
                    let v = score(ratio, dx, dy);
                    if let Some(v) = v {
                        grid.push((v, dx, dy));
                    }
                    consider(&mut best, v, ratio, dx, dy);
                    dx += 2;
                }
                dy += 2;
            }
        }
        // The best must stand clear of every other place (a repeated
        // texture, pad seams or mowing stripes, would otherwise lock on a
        // wrong period): the best score elsewhere, more than
        // REACQUIRE_APART level px away, is at least REACQUIRE_MARGIN below.
        let (top, _, bx, by) = best?;
        let elsewhere = grid
            .iter()
            .filter(|(_, x, y)| {
                (x - bx).abs() > REACQUIRE_APART || (y - by).abs() > REACQUIRE_APART
            })
            .map(|g| g.0)
            .fold(f64::NEG_INFINITY, f64::max);
        if top - elsewhere < REACQUIRE_MARGIN {
            return None;
        }
        // Then every level px around the best and finer ratios.
        let (_, ratio, bx, by) = best?;
        for q in [
            ratio / 1.02,
            ratio / 1.01,
            ratio,
            ratio * 1.01,
            ratio * 1.02,
        ] {
            for dy in by - 2..=by + 2 {
                for dx in bx - 2..=bx + 2 {
                    consider(&mut best, score(q, dx, dy), q, dx, dy);
                }
            }
        }
        let (v, ratio, dx, dy) = best?;
        (v >= 0.3).then(|| ReferenceMotion {
            right_rad: -f64::from(dy) / f,
            down_rad: f64::from(dx) / f,
            axis_rad: 0.0,
            ln_focal_ratio: ratio.ln(),
        })
    }

    /// The patch consensus at a forced motion against reference `i`,
    /// without a refit (the verifier-change test of SPEC §21.4, D-083):
    /// stage 2 around the forced motion's predictions and the refusal rules
    /// on the residuals against it, then the contrast rule (D-083 review
    /// round 3) on the matches at or above the NCC floor against the
    /// track's history as it stands (after this frame's own step when
    /// called after it; none on another reference: refused). Changes no
    /// state.
    pub fn consensus(
        &self,
        luma: &[u16],
        matte: &MatteView<'_>,
        i: u16,
        m: &ReferenceMotion,
    ) -> Option<RegistrationRefusal> {
        let raster = self.set.raster;
        let pyr = Pyramid::new(luma, raster.width, raster.height)?;
        let r = self.set.framings.get(usize::from(i))?;
        if !r.lens_certified {
            return Some(RegistrationRefusal::LensUncertified { reference: r.index });
        }
        let meas = self.fine(&pyr, matte, r, m);
        let c = reg::consensus(&r.camera, &meas.matches, m, raster, self.set.px_scale);
        let above: Vec<bool> = meas
            .matches
            .iter()
            .map(|x| x.ncc >= reg::MIN_INLIER_NCC)
            .collect();
        let contrast = self.contrast(i, &meas.patch_gains, &above);
        reg::contrast_rule(reg::judge_consensus(&meas.counts, &c), contrast)
    }
}

#[cfg(test)]
pub(crate) mod tests;
