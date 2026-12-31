//! The ballpark's cameras (card MB-03a): the operated CF camera, placed per
//! venue and driven by MB-06a's motion model, and the high-home camera.
//!
//! **CF.** The head stands `cf_distance_ft` horizontally from the mound
//! centre, `cf_height_ft` up and `cf_offset_ft` off the axis (`+y`), looking
//! at the plate point (the plate's centre on the ground). The track is
//! `Track::build_at` with that geometry: the timeline, every draw and every
//! adjustment are MB-06a's, unchanged (no draw depends on the geometry).
//! The shot is the generator's `ShotSpec` with the head, the model's
//! long-lens optics, shutter and noise set after generation, exactly as
//! `synth motion` builds it, so `eval camera-motion` rebuilds it from
//! `clip.json`.
//!
//! **References** are a venue's pre-game pitch framings: the right- and
//! left-handed batter framings (the model's pan and tilt offsets) at the
//! two widths the model's nominal framings use, `w sqrt(step)` and
//! `w / sqrt(step)`: four true cameras. The pre-game clip holds each in
//! turn with raised-cosine reframes between (the model's shake and shimmer,
//! no deliveries).
//!
//! **High home** stands behind and above the backstop, looking out at the
//! mound and the infield; static (a `ShotSpec` with one aim key).

use super::park::Park;
use super::venue::FT;
use crate::synth::coverage::Xy;
use crate::synth::motion::model::OpcamModel;
use crate::synth::motion::track::{Framing, Geometry, Phase, Seg, Track, optics};
use crate::synth::shot::{AimKey, AimPath, Motion, Options, ShotSpec, SurfaceChoice};
use notele_core::CameraId;
use notele_core::camera::{
    CameraModel, CameraMount, LensProfile, LensSample, MountAttitude, RadialDistortion,
};
use notele_core::geometry::{FieldPoint, ImagePoint, ImageSize};
use serde_json::{Value, json};

/// The plate point the CF head looks at: the plate's centre on the ground.
pub fn plate_point(park: &Park) -> [f64; 3] {
    [park.regions.home_centre_x, 0.0, 0.0]
}

/// The CF head of a park's venue, field metres.
pub fn cf_head(park: &Park) -> [f64; 3] {
    let v = &park.venue;
    let (d, y) = (v.cf_distance_ft * FT, v.cf_offset_ft * FT);
    let x = park.regions.mound_centre_x + (d * d - y * y).max(0.0).sqrt();
    [x, y, v.cf_height_ft * FT]
}

/// The CF geometry of a park.
pub fn cf_geometry(park: &Park) -> Geometry {
    Geometry::from_points(cf_head(park), plate_point(park))
}

/// One reference framing: a hand at one of the two widths.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Reference {
    pub id: &'static str,
    pub hand: &'static str,
    pub framing: Framing,
}

/// The four references of a model (its mid values give a venue's): R and
/// L at the wide and the narrow nominal width.
pub fn references(m: &OpcamModel) -> [Reference; 4] {
    let v = |k: &str| m.param(k).map_or(0.0, |p| p.mid);
    let (pan, tilt, w, step) = (
        v("reframe.pan_offset_ft"),
        v("reframe.tilt_offset_ft"),
        v("zoom.frame_width_ft"),
        v("zoom.step"),
    );
    let (wide, narrow) = (w * step.sqrt(), w / step.sqrt());
    let r = |width| Framing {
        h_ft: -pan / 2.0,
        v_ft: -tilt / 2.0,
        width_ft: width,
    };
    let l = |width| Framing {
        h_ft: pan / 2.0,
        v_ft: tilt / 2.0,
        width_ft: width,
    };
    [
        Reference {
            id: "R-wide",
            hand: "R",
            framing: r(wide),
        },
        Reference {
            id: "L-wide",
            hand: "L",
            framing: l(wide),
        },
        Reference {
            id: "L-narrow",
            hand: "L",
            framing: l(narrow),
        },
        Reference {
            id: "R-narrow",
            hand: "R",
            framing: r(narrow),
        },
    ]
}

/// The pre-game timeline: a lead-in hold then each reference held
/// `hold_s`, raised-cosine reframes of `move_s` between them.
pub const PREGAME_HOLD_S: f64 = 0.7;
pub const PREGAME_MOVE_S: f64 = 0.4;

/// The CF shot of a track (MB-06a's `build_spec` with the ballpark's head).
pub fn cf_spec(
    model: &OpcamModel,
    seed: u64,
    raster: ImageSize,
    track: Track,
    frames: u32,
) -> Result<ShotSpec, String> {
    let options = Options {
        motion: Motion::Static,
        occluders: 0,
        surface: SurfaceChoice::Flat,
        noise_sigma_y: model.num("noise.sigma_y_codes"),
        blur: true,
        shadows: true,
        ..Options::default()
    };
    let dims = crate::synth::coverage::FieldDims {
        half_length_m: 60.0,
        half_width_m: 40.0,
    };
    let mut spec = ShotSpec::generate(seed, frames, dims, &options);
    let lens = optics(model, raster);
    lens.check()
        .map_err(|e| format!("synth ballpark: optics fail LensProfile::check: {e}"))?;
    spec.raster = raster;
    spec.mount = track.geometry.mount(model.num("geometry.nodal_offset_m"));
    spec.optics = lens;
    spec.shutter.open_s = model.num("shutter.open_s");
    spec.shutter.px_per_subframe = model.num("shutter.px_per_subframe");
    spec.shutter.max_subframes = model.num("shutter.max_subframes").round().max(1.0) as u32;
    let plate = Xy::new(track.geometry.plate[0], track.geometry.plate[1]);
    spec.path = AimPath {
        keys: vec![AimKey {
            t_s: 0.0,
            aim: plate,
            ln_focal: track.geometry.focal_1080(track.nominal[0].width_ft).ln(),
        }],
    };
    spec.frames = frames;
    spec.opcam = Some(Box::new(track));
    Ok(spec)
}

/// The model's track with the park's head (`Track::build_at`).
pub fn game_track(
    model: &OpcamModel,
    seed: u64,
    raster: ImageSize,
    park: &Park,
) -> Result<Track, String> {
    Track::build_at(model, seed, raster, cf_geometry(park))
}

/// The pre-game track: the model's track at the park's head (its shake and
/// shimmer, every draw unchanged) with the timeline replaced by the four
/// reference holds. Returns the track and each hold's `(t0, t1)`.
pub fn pregame_track(
    model: &OpcamModel,
    seed: u64,
    raster: ImageSize,
    park: &Park,
) -> Result<(Track, Vec<(f64, f64)>), String> {
    let mut track = game_track(model, seed, raster, park)?;
    let refs = references(model);
    let mut segs = Vec::new();
    let mut holds = Vec::new();
    let mut t = 0.0;
    for (i, r) in refs.iter().enumerate() {
        if i > 0 {
            segs.push(Seg {
                phase: Phase::Reframe,
                t0: t,
                t1: t + PREGAME_MOVE_S,
                from: refs[i - 1].framing,
                to: r.framing,
                batter: i,
                pitch: None,
                correction: None,
            });
            t += PREGAME_MOVE_S;
        }
        segs.push(Seg {
            phase: Phase::LeadIn,
            t0: t,
            t1: t + PREGAME_HOLD_S,
            from: r.framing,
            to: r.framing,
            batter: i,
            pitch: None,
            correction: None,
        });
        holds.push((t, t + PREGAME_HOLD_S));
        t += PREGAME_HOLD_S;
    }
    track.batters = refs.iter().map(|r| r.hand.to_owned()).collect();
    track.nominal = [refs[0].framing, refs[1].framing];
    track.segs = segs;
    track.returns.clear();
    track.cut = None;
    track.duration_s = t;
    Ok((track, holds))
}

/// The true camera of a framing on the CF head (no shake).
pub fn framing_camera(track: &Track, spec: &ShotSpec, f: &Framing) -> Option<CameraModel> {
    track.camera_at_framing(f, &spec.mount, &spec.optics)
}

/// The high-home camera's head and aim: behind the backstop above the
/// stands' front, looking at a point between the plate and the mound.
pub fn high_home_head(park: &Park) -> ([f64; 3], [f64; 2]) {
    let d = park.venue.pad_distance_ft * FT;
    (
        [-d - 1.5, 0.0, 15.0 + 0.1 * park.venue.pad_height_ft * FT],
        [0.62 * park.regions.mound_centre_x, 0.0],
    )
}

/// The high-home camera's optics: a broadcast zoom at its wide end.
pub fn high_home_optics(raster: ImageSize) -> LensProfile {
    let s = f64::from(raster.width) / 1920.0;
    LensProfile {
        raster,
        principal_point: ImagePoint::new(
            f64::from(raster.width) / 2.0,
            f64::from(raster.height) / 2.0,
        ),
        samples: [(1500.0, -0.02), (6000.0, -0.006), (30000.0, 0.0)]
            .iter()
            .map(|(f, k1)| LensSample {
                focal_px: f * s,
                distortion: RadialDistortion { k1: *k1, k2: 0.0 },
            })
            .collect(),
        focal_range_px: (1500.0 * s, 30000.0 * s),
        max_valid_radius: 0.9,
    }
}

/// The high-home shot: static, the frame `HIGH_HOME_WIDTH_FT` wide at the
/// aim point.
pub const HIGH_HOME_WIDTH_FT: f64 = 120.0;

pub fn high_home_spec(
    park: &Park,
    seed: u64,
    raster: ImageSize,
    frames: u32,
    noise: f64,
) -> Result<ShotSpec, String> {
    let (head, aim) = high_home_head(park);
    let options = Options {
        motion: Motion::Static,
        occluders: 0,
        surface: SurfaceChoice::Flat,
        noise_sigma_y: noise,
        blur: true,
        shadows: true,
        ..Options::default()
    };
    let dims = crate::synth::coverage::FieldDims {
        half_length_m: 60.0,
        half_width_m: 40.0,
    };
    let mut spec = ShotSpec::generate(seed, frames, dims, &options);
    let lens = high_home_optics(raster);
    lens.check()
        .map_err(|e| format!("synth ballpark: high-home optics: {e}"))?;
    let dist = ((aim[0] - head[0]).powi(2) + aim[1].powi(2) + head[2].powi(2)).sqrt();
    let focal = f64::from(raster.width) * dist / (HIGH_HOME_WIDTH_FT * FT);
    spec.raster = raster;
    spec.mount = CameraMount {
        camera: CameraId("high-home".into()),
        rotation_centre: FieldPoint::new(head[0], head[1], head[2]),
        attitude: MountAttitude::default(),
        nodal_offset_m: 0.0,
    };
    spec.optics = lens;
    spec.path = AimPath {
        keys: vec![AimKey {
            t_s: 0.0,
            aim: Xy::new(aim[0], aim[1]),
            ln_focal: focal.ln(),
        }],
    };
    spec.motion = Motion::Static;
    spec.frames = frames;
    Ok(spec)
}

/// A reference's record in `venue.json`: its framing and true camera.
pub fn reference_json(r: &Reference, cam: &CameraModel, geometry: &Geometry) -> Value {
    json!({
        "id": r.id,
        "hand": r.hand,
        "framing": r.framing.to_json(),
        "focal_px_1080": geometry.focal_1080(r.framing.width_ft),
        "frame_width_at_plate_ft": r.framing.width_ft,
        "px_per_inch_at_plate": 1920.0 / (r.framing.width_ft * 12.0),
        "camera": {
            "ptz": crate::synth::truth::ptz_json(&cam.pose.ptz),
            "distortion": crate::synth::truth::distortion_json(&cam.pose.distortion),
            "mount": crate::synth::truth::mount_json(&cam.mount),
            "principal_point": [cam.principal_point.u, cam.principal_point.v],
            "raster": [cam.raster.width, cam.raster.height],
        },
        "validated_focal_ratio": [0.85, 1.15],
        "validated_note": "SPEC §21.4 default: a reference covers focal ratios within 15 % of its own",
    })
}
