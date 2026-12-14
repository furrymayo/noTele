//! Ground-truth JSON (card M1-04, D3): `clip.json` (clip level: the shot,
//! optics, mount, surface, every marking and dressing region, occluders,
//! settings) and one `truth.jsonl` line per frame. Every `f64` is written
//! by `serde_json` in its shortest round-trip form, so a reader recovers
//! the exact value; the tests here parse a pose back and check bit
//! equality.

use super::court::{CourtSpec, FloorKind};
use super::coverage::{Paint, PaintSource, Xy};
use super::raster::{FrameOut, Scene};
use super::shot::{
    AimPath, DressingSpec, LogoShape, Motion, NoiseSpec, OccluderSpec, OccluderState, ShadowSpec,
    ShotSpec, ShutterSpec, TurfSpec,
};
use notele_core::camera::{
    CameraMount, LensProfile, LensSample, MountAttitude, Projection, Ptz, RadialDistortion,
};
use notele_core::field::{FieldExtent, FieldModel, MarkingClass, MarkingGeometry, SurfaceModel};
use notele_core::geometry::{FieldPoint, ImagePoint, SurfacePoint};
use serde_json::{Value, json};

/// `format` of `clip.json`.
pub const FORMAT: &str = "notele-synth";
/// `format_version` of `clip.json`.
pub const FORMAT_VERSION: u32 = 1;

fn xy(p: Xy) -> Value {
    json!({ "x_m": p.x, "y_m": p.y })
}

fn surface_point(p: SurfacePoint) -> Value {
    json!({ "x_m": p.x, "y_m": p.y })
}

fn field_point(p: FieldPoint) -> Value {
    json!({ "x_m": p.x, "y_m": p.y, "z_m": p.z })
}

fn rgb(c: [f64; 3]) -> Value {
    json!([c[0], c[1], c[2]])
}

pub fn ptz_json(p: &Ptz) -> Value {
    json!({ "pan_rad": p.pan_rad, "tilt_rad": p.tilt_rad, "focal_px": p.focal_px })
}

pub fn distortion_json(d: &RadialDistortion) -> Value {
    json!({ "k1": d.k1, "k2": d.k2 })
}

#[allow(dead_code, reason = "readers for tests and card M1-05's verifier")]
fn number(v: &Value, key: &str) -> Option<f64> {
    v.get(key)?.as_f64()
}

/// Reads a pose back (for tests and downstream tools).
#[allow(dead_code, reason = "readers for tests and card M1-05's verifier")]
pub fn ptz_from_json(v: &Value) -> Option<Ptz> {
    Some(Ptz {
        pan_rad: number(v, "pan_rad")?,
        tilt_rad: number(v, "tilt_rad")?,
        focal_px: number(v, "focal_px")?,
    })
}

#[allow(dead_code, reason = "readers for tests and card M1-05's verifier")]
pub fn distortion_from_json(v: &Value) -> Option<RadialDistortion> {
    Some(RadialDistortion {
        k1: number(v, "k1")?,
        k2: number(v, "k2")?,
    })
}

pub fn mount_json(m: &CameraMount) -> Value {
    json!({
        "camera": m.camera.0,
        "rotation_centre": field_point(m.rotation_centre),
        "attitude": { "roll_rad": m.attitude.roll_rad, "pitch_rad": m.attitude.pitch_rad },
        "nodal_offset_m": m.nodal_offset_m,
    })
}

#[allow(dead_code, reason = "readers for tests and card M1-05's verifier")]
pub fn mount_from_json(v: &Value) -> Option<CameraMount> {
    let rc = v.get("rotation_centre")?;
    let at = v.get("attitude")?;
    Some(CameraMount {
        camera: notele_core::CameraId(v.get("camera")?.as_str()?.to_owned()),
        rotation_centre: FieldPoint::new(
            number(rc, "x_m")?,
            number(rc, "y_m")?,
            number(rc, "z_m")?,
        ),
        attitude: MountAttitude {
            roll_rad: number(at, "roll_rad")?,
            pitch_rad: number(at, "pitch_rad")?,
        },
        nodal_offset_m: number(v, "nodal_offset_m")?,
    })
}

pub fn optics_json(l: &LensProfile) -> Value {
    json!({
        "raster": { "width": l.raster.width, "height": l.raster.height },
        "principal_point": { "u": l.principal_point.u, "v": l.principal_point.v },
        "samples": l.samples.iter().map(|s| json!({
            "focal_px": s.focal_px,
            "distortion": distortion_json(&s.distortion),
        })).collect::<Vec<_>>(),
        "focal_range_px": [l.focal_range_px.0, l.focal_range_px.1],
        "max_valid_radius": l.max_valid_radius,
    })
}

#[allow(dead_code, reason = "readers for tests and card M1-05's verifier")]
pub fn optics_from_json(v: &Value) -> Option<LensProfile> {
    let r = v.get("raster")?;
    let pp = v.get("principal_point")?;
    let samples = v
        .get("samples")?
        .as_array()?
        .iter()
        .map(|s| {
            Some(LensSample {
                focal_px: number(s, "focal_px")?,
                distortion: distortion_from_json(s.get("distortion")?)?,
            })
        })
        .collect::<Option<Vec<_>>>()?;
    let fr = v.get("focal_range_px")?.as_array()?;
    Some(LensProfile {
        raster: notele_core::geometry::ImageSize {
            width: u32::try_from(r.get("width")?.as_u64()?).ok()?,
            height: u32::try_from(r.get("height")?.as_u64()?).ok()?,
        },
        principal_point: ImagePoint::new(number(pp, "u")?, number(pp, "v")?),
        samples,
        focal_range_px: (fr.first()?.as_f64()?, fr.get(1)?.as_f64()?),
        max_valid_radius: number(v, "max_valid_radius")?,
    })
}

pub fn surface_json(s: &SurfaceModel) -> Value {
    match s {
        SurfaceModel::Flat => json!({ "model": "flat" }),
        SurfaceModel::Crown(c) => json!({
            "model": "crown",
            "crown_height_m": c.crown_height_m,
            "half_width_m": c.half_width_m,
        }),
        SurfaceModel::Grid(g) => json!({
            "model": "grid",
            "origin": surface_point(g.origin),
            "spacing_x_m": g.spacing_x_m,
            "spacing_y_m": g.spacing_y_m,
            "nodes_x": g.nodes_x,
            "nodes_y": g.nodes_y,
            "heights_m": g.heights_m,
        }),
    }
}

fn extent_json(e: &FieldExtent) -> Value {
    json!({ "x_min_m": e.x_min_m, "x_max_m": e.x_max_m, "y_min_m": e.y_min_m, "y_max_m": e.y_max_m })
}

fn class_str(c: MarkingClass) -> &'static str {
    match c {
        MarkingClass::Line => "line",
        MarkingClass::ShortMark => "short_mark",
        MarkingClass::Glyph => "glyph",
        MarkingClass::Region => "region",
    }
}

fn geometry_json(g: &MarkingGeometry) -> Value {
    match g {
        MarkingGeometry::Stripe { a, b, width_m } => json!({
            "shape": "stripe", "a": surface_point(*a), "b": surface_point(*b), "width_m": width_m,
        }),
        MarkingGeometry::Polygon { vertices } => json!({
            "shape": "polygon",
            "vertices": vertices.iter().map(|p| surface_point(*p)).collect::<Vec<_>>(),
        }),
        MarkingGeometry::Arc {
            centre,
            radius_m,
            start_rad,
            sweep_rad,
            width_m,
        } => json!({
            "shape": "arc",
            "centre": surface_point(*centre),
            "radius_m": radius_m,
            "start_rad": start_rad,
            "sweep_rad": sweep_rad,
            "width_m": width_m,
        }),
    }
}

#[allow(dead_code, reason = "readers for tests and downstream tools")]
fn surface_point_from_json(v: &Value) -> Option<SurfacePoint> {
    Some(SurfacePoint::new(number(v, "x_m")?, number(v, "y_m")?))
}

/// Reads a marking geometry back (for tests and downstream tools): the
/// inverse of the `geometry` object of `clip.json`'s markings.
#[allow(dead_code, reason = "readers for tests and downstream tools")]
pub fn geometry_from_json(v: &Value) -> Option<MarkingGeometry> {
    match v.get("shape")?.as_str()? {
        "stripe" => Some(MarkingGeometry::Stripe {
            a: surface_point_from_json(v.get("a")?)?,
            b: surface_point_from_json(v.get("b")?)?,
            width_m: number(v, "width_m")?,
        }),
        "polygon" => Some(MarkingGeometry::Polygon {
            vertices: v
                .get("vertices")?
                .as_array()?
                .iter()
                .map(surface_point_from_json)
                .collect::<Option<Vec<_>>>()?,
        }),
        "arc" => Some(MarkingGeometry::Arc {
            centre: surface_point_from_json(v.get("centre")?)?,
            radius_m: number(v, "radius_m")?,
            start_rad: number(v, "start_rad")?,
            sweep_rad: number(v, "sweep_rad")?,
            width_m: number(v, "width_m")?,
        }),
        _ => None,
    }
}

/// The field model's markings plus the dressing regions as `Region`
/// markings with `dressing/` ids (D3).
pub fn markings_json(field: &FieldModel, paints: &[Paint]) -> Value {
    let mut out: Vec<Value> = field
        .markings
        .iter()
        .map(|m| {
            json!({
                "id": m.id,
                "class": class_str(m.class),
                "label": m.label,
                "ordinal": m.ordinal,
                "geometry": geometry_json(&m.geometry),
            })
        })
        .collect();
    for p in paints.iter().filter(|p| p.source == PaintSource::Dressing) {
        out.push(json!({
            "id": p.id,
            "class": "region",
            "label": "dressing",
            "ordinal": Value::Null,
            "rgb": rgb(p.rgb),
            "geometry": {
                "shape": "signed_polygons",
                "parts": p.parts.iter().map(|part| json!({
                    "sign": part.sign,
                    "vertices": part.vertices.iter().map(|v| xy(*v)).collect::<Vec<_>>(),
                })).collect::<Vec<_>>(),
            },
        }));
    }
    Value::Array(out)
}

fn path_json(p: &AimPath) -> Value {
    json!({
        "interpolation": "catmull-rom, uniform keys, clamped ends; aim in surface metres, ln(focal_px)",
        "keys": p.keys.iter().map(|k| json!({
            "t_s": k.t_s, "aim": xy(k.aim), "ln_focal": k.ln_focal, "focal_px": k.ln_focal.exp(),
        })).collect::<Vec<_>>(),
    })
}

fn occluder_json(o: &OccluderSpec) -> Value {
    json!({
        "id": o.id,
        "shape": "capsule body standing on the surface plus a sphere head",
        "body_radius_m": o.body_radius_m,
        "shoulder_height_m": o.shoulder_height_m,
        "head_radius_m": o.head_radius_m,
        "height_m": o.height_m(),
        "body_rgb": rgb(o.body_rgb),
        "head_rgb": rgb(o.head_rgb),
        "motion": "piecewise linear between keys, clamped outside",
        "keys": o.keys.iter().map(|(t, p)| json!({ "t_s": t, "position": xy(*p) })).collect::<Vec<_>>(),
    })
}

fn shadow_json(s: &ShadowSpec) -> Value {
    json!({
        "enabled": s.enabled,
        "stadium": s.stadium.map(|st| json!({
            "normal": xy(st.normal),
            "offset_m": st.offset_m,
            "penumbra_m": st.penumbra_m,
            "darkening": st.darkening,
            "definition": "edge where dot(p, normal) = offset_m; smoothstep over penumbra_m into the shadow; multiplies turf and paint; never in the matte",
        })),
        "contact_radius_m": s.contact_radius_m,
        "contact_darkening": s.contact_darkening,
    })
}

fn noise_json(n: &NoiseSpec) -> Value {
    json!({
        "model": "gaussian in the 10-bit code domain after compositing, Box-Muller from the counter hash keyed on (seed, frame, plane, sample); then round and clamp to 4..1019",
        "sigma_y_codes": n.sigma_y_codes,
        "sigma_c_codes": n.sigma_c_codes,
    })
}

fn shutter_json(s: &ShutterSpec) -> Value {
    json!({
        "open_s": s.open_s,
        "blur": s.blur,
        "px_per_subframe": s.px_per_subframe,
        "max_subframes": s.max_subframes,
        "definition": "K subframes at the centres of K equal parts of the shutter interval centred on t_s; the frame's pose is the pose at t_s",
    })
}

fn turf_json(t: &TurfSpec) -> Value {
    json!({
        "base_rgb": rgb(t.base_rgb),
        "variation_amp": t.variation_amp,
        "variation_wavelength_m": t.variation_wavelength_m,
        "stripe_pitch_m": t.stripe_pitch_m,
        "stripe_contrast": t.stripe_contrast,
        "stripe_phase_m": t.stripe_phase_m,
        "texture_amp": t.texture_amp,
        "texture_wavelengths_m": t.texture_wavelengths_m,
        "surround_rgb": rgb(t.surround_rgb),
        "surround_amp": t.surround_amp,
        "sky_low_rgb": rgb(t.sky_low_rgb),
        "sky_high_rgb": rgb(t.sky_high_rgb),
        "paint_rgb": rgb(t.paint_rgb),
    })
}

fn dressing_json(d: &DressingSpec) -> Value {
    json!({
        "end_zones": d.end_zones,
        "end_zone_rgb": rgb(d.end_zone_rgb),
        "numeral_stroke_fraction": d.numeral_stroke_fraction,
        "logos": d.logos.iter().map(|l| json!({
            "centre": xy(l.centre),
            "rgb": rgb(l.rgb),
            "shape": match l.shape {
                LogoShape::Ring { outer_m, inner_m } => json!({ "kind": "ring", "outer_m": outer_m, "inner_m": inner_m }),
                LogoShape::Diamond { half_x_m, half_y_m } => json!({ "kind": "diamond", "half_x_m": half_x_m, "half_y_m": half_y_m }),
                // The image is `notele-tools testimage --seed <seed> --size
                // <width>x<height>`; its PNG's SHA-256 is what a graphics
                // file would name for it (card M2-14).
                LogoShape::Image { seed, width, height, half_x_m, half_y_m } => json!({
                    "kind": "image",
                    "seed": seed,
                    "width": width,
                    "height": height,
                    "half_x_m": half_x_m,
                    "half_y_m": half_y_m,
                    "x_min_m": l.centre.x - half_x_m,
                    "x_max_m": l.centre.x + half_x_m,
                    "y_min_m": l.centre.y - half_y_m,
                    "y_max_m": l.centre.y + half_y_m,
                    "png_sha256": notele_core::hash::hex(&notele_render::testimage::TestImage::generate(seed, width, height).decoded().sha256),
                }),
            },
        })).collect::<Vec<_>>(),
    })
}

fn motion_str(m: Motion) -> &'static str {
    m.as_str()
}

pub fn shot_json(s: &ShotSpec) -> Value {
    let mut v = json!({
        "seed": s.seed,
        "frames": s.frames,
        "motion": motion_str(s.motion),
        "raster": { "width": s.raster.width, "height": s.raster.height },
        "mount": mount_json(&s.mount),
        "optics": optics_json(&s.optics),
        "surface": surface_json(&s.surface),
        "path": path_json(&s.path),
        "occluders": s.occluders.iter().map(occluder_json).collect::<Vec<_>>(),
        "shadow": shadow_json(&s.shadow),
        "noise": noise_json(&s.noise),
        "shutter": shutter_json(&s.shutter),
        "turf": turf_json(&s.turf),
        "dressing": dressing_json(&s.dressing),
        "mount_shift": s.mount_shift.map(|m| json!({
            "t_s": m.t_s, "d_roll_rad": m.d_roll_rad, "d_pitch_rad": m.d_pitch_rad,
        })),
        "extender": s.extender.map(|e| json!({ "t_s": e.t_s, "factor": e.factor })),
        "crowd": s.crowd.map(|c| json!({ "margin_m": c.margin_m, "cell_m": c.cell_m })),
        "court": s.court.as_ref().map(court_json),
    });
    // Locked-camera disturbances (card M2-14) are written only when set,
    // so a turf clip's bytes are unchanged.
    if let Some(d) = s.mount_drift {
        v["mount_drift"] = json!({
            "t_s": d.t_s,
            "roll_rate_rad_s": d.roll_rate_rad_s,
            "pitch_rate_rad_s": d.pitch_rate_rad_s,
        });
    }
    if let Some(k) = s.mount_shake {
        v["mount_shake"] = json!({
            "t_s": k.t_s,
            "amp_rad": k.amp_rad,
            "hz": k.hz,
            "roll_share": k.roll_share,
        });
    }
    if let Some(f) = s.light_flicker {
        v["light_flicker"] = json!({
            "model": "per-frame light gain = 1 + amp * sin(2 pi hz t + phase_rad), t the frame time; scales the floor illumination and the lights' highlights",
            "amp": f.amp,
            "hz": f.hz,
            "phase_rad": f.phase_rad,
        });
    }
    v
}

/// The court block (card M2-11, D-038): floor kind, hardwood, lights,
/// gloss and paint, enough to rebuild the shot and to read the recipe.
fn court_json(c: &CourtSpec) -> Value {
    let h = &c.hardwood;
    json!({
        "floor": FloorKind::Hardwood.as_str(),
        "hardwood": {
            "model": "strips along x of strip_width_m; boards of board_pitch_m with a hashed phase per strip; per-strip and per-board tone; stretched grain fading below two pixel footprints; dark joints; low-frequency wear",
            "base_rgb": h.base_rgb,
            "strip_width_m": h.strip_width_m,
            "board_pitch_m": h.board_pitch_m,
            "strip_tone_amp": h.strip_tone_amp,
            "board_tone_amp": h.board_tone_amp,
            "grain_amp": h.grain_amp,
            "grain_wavelengths_m": h.grain_wavelengths_m.iter().map(|(a, b)| json!([a, b])).collect::<Vec<_>>(),
            "joint_half_width_m": h.joint_half_width_m,
            "joint_darkening": h.joint_darkening,
            "wear_amp": h.wear_amp,
            "wear_wavelength_m": h.wear_wavelength_m,
        },
        "lighting": {
            "model": "brightness = ambient + (1 - ambient) * direct / direct_max, direct = sum over lights of h^3 / (d^2 + h^2)^(3/2); no hard shadows",
            "ambient": c.lighting.ambient,
            "direct_max": c.lighting.direct_max,
            "lights": c.lighting.lights.iter().map(|l| json!({
                "centre": { "x_m": l.centre.x, "y_m": l.centre.y, "z_m": l.centre.z },
                "radius_m": l.radius_m,
                "rgb": l.rgb,
            })).collect::<Vec<_>>(),
        },
        "gloss": {
            "model": "floor = floor * (1 - w) + w * mirrored; w = gloss * (f0 + (1 - f0) * (1 - cos theta)^5); mirrored = players (nearest hit of the floor-mirrored ray against players shifted by a Gaussian of blur_m, 4x4 stratified per subframe inside the mirrored image boxes) else arena + lights (Gaussian highlight about each light's mirror image, sigma = radius + blur_m * distance / 4); reflections are floor in the matte and go to the reflection mask",
            "gloss": c.gloss.gloss,
            "fresnel_f0": c.gloss.fresnel_f0,
            "blur_m": c.gloss.blur_m,
            "light_gain": c.gloss.light_gain,
        },
        "paint": {
            "lane_rgb": c.paint.lane_rgb,
            "centre_rgb": c.paint.centre_rgb,
            "three_point_rgb": c.paint.three_point_rgb,
            "line_rgb": c.paint.line_rgb,
            "boundary_rgb": c.paint.boundary_rgb,
            "arc_rgb": c.paint.arc_rgb,
        },
    })
}

/// `clip.json`.
pub fn clip_json(
    scene: &Scene<'_>,
    preset_name: &str,
    sport_id: &str,
    fileio_hash_name: &str,
) -> Value {
    let s = scene.spec;
    json!({
        "format": FORMAT,
        "format_version": FORMAT_VERSION,
        "seed": s.seed,
        "preset": { "name": preset_name, "sport": sport_id },
        "frames": s.frames,
        "frame_rate": { "num": super::shot::RATE.num, "den": super::shot::RATE.den },
        "video": {
            "width": s.raster.width,
            "height": s.raster.height,
            "scan": "progressive",
            "sampling": "4:2:2 chroma co-sited with even luma samples",
            "bit_depth": 10,
            "colorimetry": "BT.709 primaries, transfer and matrix",
            "range": "limited (Y' 64..940, Cb/Cr 64..960)",
            "codec": "v210 in QuickTime (clip.mov), timescale 60000, sample duration 1001",
            "frame_hash": fileio_hash_name,
        },
        "shot": shot_json(s),
        "mount": mount_json(&s.mount),
        "optics": optics_json(&s.optics),
        "surface": surface_json(&s.surface),
        "surface_note": "the bare surface model is evaluated everywhere (also beyond the field extent) when casting rays; markings all lie inside the extent, where it agrees with the venue surface",
        "field": {
            "sport": scene.field.sport,
            "venue_revision": scene.field.venue_revision,
            "extent": extent_json(&scene.field.extent),
            "markings": markings_json(scene.field, &scene.paints),
        },
        "occluders": s.occluders.iter().map(occluder_json).collect::<Vec<_>>(),
        "shadow": shadow_json(&s.shadow),
        "noise": noise_json(&s.noise),
        "shutter": shutter_json(&s.shutter),
        "matte": {
            "file": "matte/NNNNNN.pgm",
            "format": "binary PGM P5, maxval 65535, big-endian u16",
            "definition": "the occluder compositing weight (1/K) sum over subframes of the pixel's occluder hit fraction, quantised once: round(m * 65535)",
        },
    })
}

fn occluder_state_json(s: &OccluderState) -> Value {
    json!({
        "id": s.id,
        "base": field_point(s.base),
        "vx_mps": s.vx_mps,
        "vy_mps": s.vy_mps,
    })
}

/// Visibility of one paint in a frame.
#[derive(Clone, Debug, PartialEq)]
pub struct Visibility {
    pub id: String,
    pub coverage_px: f64,
    pub visible_px: f64,
}

/// Per-paint coverage and visibility from the clean pass's touches and the
/// full pass's matte (D3). Only paints with any coverage appear.
pub fn visibility(scene: &Scene<'_>, clean: &FrameOut, matte: &[f64]) -> Vec<Visibility> {
    let mut cov = vec![0.0; scene.paints.len()];
    let mut vis = vec![0.0; scene.paints.len()];
    for t in &clean.touches {
        let k = t.paint as usize;
        if let (Some(c), Some(v), Some(m)) =
            (cov.get_mut(k), vis.get_mut(k), matte.get(t.pixel as usize))
        {
            *c += t.coverage;
            *v += t.coverage * (1.0 - m);
        }
    }
    scene
        .paints
        .iter()
        .enumerate()
        .filter(|(k, _)| cov[*k] > 0.0)
        .map(|(k, p)| Visibility {
            id: p.id.clone(),
            coverage_px: cov[k],
            visible_px: vis[k],
        })
        .collect()
}

/// One `truth.jsonl` line. `mount` is the true mount of this frame (it
/// differs from `clip.json`'s nominal mount after a mount shift, card
/// M1-05); `hashes` are the full picture's and the clean pass's planar
/// FNV-1a 64.
pub fn frame_json(
    full: &FrameOut,
    cam: &impl Projection,
    mount: &CameraMount,
    hashes: [u64; 2],
    vis: &[Visibility],
) -> Value {
    let r = cam.rotation().m;
    let [hash, clean_hash] = hashes;
    json!({
        "frame": full.frame,
        "t_s": full.t_s,
        "ptz": ptz_json(&full.ptz),
        "distortion": distortion_json(&full.distortion),
        "mount": mount_json(mount),
        "centre": field_point(cam.centre()),
        "rotation_field_to_camera": [r[0], r[1], r[2]],
        "clean_planar16_fnv1a64": format!("{clean_hash:016x}"),
        "subframes": full.subframes,
        "shutter_s": [full.shutter.0, full.shutter.1],
        "occluders": full.occluders.iter().map(occluder_state_json).collect::<Vec<_>>(),
        "planar16_fnv1a64": format!("{hash:016x}"),
        "fallback_px": full.fallback_px,
        "unusable_px": full.unusable_px,
        "occluder_px": full.occluder_px,
        "reflection_px": full.reflection_px,
        "reflection_mean": if full.reflection.is_empty() {
            Value::Null
        } else {
            json!(full.reflection.iter().sum::<f64>() / full.reflection.len() as f64)
        },
        "markings": vis.iter().map(|v| json!({
            "id": v.id,
            "coverage_px": v.coverage_px,
            "visible_px": v.visible_px,
            "visible_fraction": if v.coverage_px > 0.0 { v.visible_px / v.coverage_px } else { 0.0 },
        })).collect::<Vec<_>>(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::synth::coverage::FieldDims;
    use crate::synth::shot::Options;

    #[test]
    fn poses_round_trip_bit_exactly_through_json() {
        let spec = ShotSpec::generate(
            11,
            30,
            FieldDims {
                half_length_m: 54.864,
                half_width_m: 24.384,
            },
            &Options::default(),
        );
        for n in 0..30 {
            let ptz = spec.ptz_at(super::super::shot::frame_time_s(n));
            let text = serde_json::to_string(&ptz_json(&ptz)).unwrap();
            let v: Value = serde_json::from_str(&text).unwrap();
            let back = ptz_from_json(&v).unwrap();
            assert_eq!(back.pan_rad.to_bits(), ptz.pan_rad.to_bits());
            assert_eq!(back.tilt_rad.to_bits(), ptz.tilt_rad.to_bits());
            assert_eq!(back.focal_px.to_bits(), ptz.focal_px.to_bits());
        }
        let d = RadialDistortion {
            k1: -0.012_345_678_901_234_568,
            k2: 1.0 / 3.0,
        };
        let v: Value =
            serde_json::from_str(&serde_json::to_string(&distortion_json(&d)).unwrap()).unwrap();
        assert_eq!(distortion_from_json(&v), Some(d));
        let v: Value =
            serde_json::from_str(&serde_json::to_string(&mount_json(&spec.mount)).unwrap())
                .unwrap();
        assert_eq!(mount_from_json(&v), Some(spec.mount.clone()));
        let v: Value =
            serde_json::from_str(&serde_json::to_string(&optics_json(&spec.optics)).unwrap())
                .unwrap();
        assert_eq!(optics_from_json(&v), Some(spec.optics.clone()));
        let s = shot_json(&spec);
        assert_eq!(s["occluders"].as_array().unwrap().len(), 8);
        assert_eq!(s["motion"], "mixed");
    }

    /// Every marking geometry of the toy sport (stripes and both arcs)
    /// round-trips bit-exactly through its `clip.json` object.
    #[test]
    fn marking_geometries_round_trip_through_json() {
        let root = crate::workspace::root().unwrap();
        let sport = crate::synth::load_sport(&crate::synth::SportRef::file(
            root.join("data/sports/toy.toml"),
        ))
        .unwrap();
        let field = sport.field_model(SurfaceModel::Flat, 0);
        let mut arcs = 0;
        for m in &field.markings {
            let text = serde_json::to_string(&geometry_json(&m.geometry)).unwrap();
            let v: Value = serde_json::from_str(&text).unwrap();
            let back = geometry_from_json(&v).expect("readable geometry");
            assert_eq!(back, m.geometry, "{}", m.id);
            if let MarkingGeometry::Arc { sweep_rad, .. } = &m.geometry {
                arcs += 1;
                assert_eq!(v["shape"], "arc");
                assert!(*sweep_rad > 0.0, "stored normalised");
            }
        }
        assert_eq!(arcs, 2, "the toy sport has a ring and a half circle");
        assert!(geometry_from_json(&json!({ "shape": "blob" })).is_none());
        assert!(geometry_from_json(&json!(null)).is_none());
    }
}
