//! One operated-camera clip (card MB-06a): the shot over the existing
//! generator, the render loop and the ground truth.
//!
//! The shot is `ShotSpec::generate` on the model's preset (flat turf, the
//! generator's default noise, its turf, shadow and dressing draws) with the
//! head, the long-lens optics, the raster, the shutter and the track set
//! after generation, so the legacy draws are untouched. The frames go
//! through the generator's renderer, colour conversion and v210 writer; the
//! clean measurement pass (the 0.05 px reprojection check) runs without
//! shimmer; T-FILEIO runs on the written file as for `synth`.

use super::model::OpcamModel;
use super::similarity::{Similarity, camera_motion, grid_points};
use super::track::{Phase, Track};
use crate::synth::coverage::{self, Xy};
use crate::synth::raster::{self, Scene, Shading, Window};
use crate::synth::shot::{AimKey, AimPath, Motion, Options, ShotSpec, SurfaceChoice, frame_time_s};
use crate::synth::{PAINT_PRESENT_PX, colour, fileio, measure, measure_clean, mov, truth};
use notele_core::camera::CameraModel;
use notele_core::field::{FieldModel, SurfaceModel};
use notele_core::geometry::ImageSize;
use notele_core::sport::SportDefinition;
use serde_json::{Value, json};
use std::io::Write;
use std::path::Path;
use std::time::Instant;

/// The label of every output of this generator.
pub const LABEL: &str = "synthetic";
/// The truth's motion grid: 9 x 5 points over the frame.
pub const TRUTH_GRID: (u32, u32) = (9, 5);

/// A similarity as the truth and the report write it (1080p-equivalent).
pub fn sim_json(s: &Similarity) -> Value {
    json!({
        "pan_px": s.tx,
        "tilt_px": s.ty,
        "roll_rad": s.roll(),
        "focal_ratio": s.scale(),
    })
}

/// Reads [`sim_json`] back.
pub fn sim_from_json(v: &Value) -> Option<Similarity> {
    Some(Similarity::from_parts(
        v.get("focal_ratio")?.as_f64()?,
        v.get("roll_rad")?.as_f64()?,
        v.get("pan_px")?.as_f64()?,
        v.get("tilt_px")?.as_f64()?,
    ))
}

/// The shot of a clip: the generated shot with the operated camera set.
pub fn build_spec(
    model: &OpcamModel,
    seed: u64,
    raster: ImageSize,
    occluders: u32,
    sport: &SportDefinition,
) -> Result<(ShotSpec, FieldModel), String> {
    let track = Track::build(model, seed, raster)?;
    let frames = track.frames();
    let nominal = sport.field_model(SurfaceModel::Flat, 0);
    let dims = coverage::field_dims(&nominal);
    let options = Options {
        motion: Motion::Static,
        occluders,
        surface: SurfaceChoice::Flat,
        noise_sigma_y: model.num("noise.sigma_y_codes"),
        blur: true,
        shadows: true,
        ..Options::default()
    };
    let mut spec = ShotSpec::generate(seed, frames, dims, &options);
    let plate = Xy::new(track.geometry.plate[0], track.geometry.plate[1]);
    // Occluders (off by default) were drawn about the generated path's
    // aim; move them to the plate with their paths unchanged.
    if let Some(k) = spec.path.keys.first() {
        let (dx, dy) = (plate.x - k.aim.x, plate.y - k.aim.y);
        for o in &mut spec.occluders {
            for (_, p) in &mut o.keys {
                *p = Xy::new(p.x + dx, p.y + dy);
            }
        }
    }
    let lens = super::track::optics(model, raster);
    lens.check()
        .map_err(|e| format!("synth motion: optics fail LensProfile::check: {e}"))?;
    spec.raster = raster;
    spec.mount = track.geometry.mount(model.num("geometry.nodal_offset_m"));
    spec.optics = lens;
    spec.shutter.open_s = model.num("shutter.open_s");
    spec.shutter.px_per_subframe = model.num("shutter.px_per_subframe");
    spec.shutter.max_subframes = model.num("shutter.max_subframes").round().max(1.0) as u32;
    // The path is not followed (the track is); it holds the plate so the
    // recorded shot names where the camera looks.
    spec.path = AimPath {
        keys: vec![AimKey {
            t_s: 0.0,
            aim: plate,
            ln_focal: track.geometry.focal_1080(track.nominal[0].width_ft).ln(),
        }],
    };
    spec.opcam = Some(Box::new(track));
    let field = sport.field_model(SurfaceModel::Flat, 0);
    Ok((spec, field))
}

/// What one clip produced.
#[derive(Clone, Debug, PartialEq)]
pub struct ClipResult {
    pub frames: u32,
    pub reprojection: measure::Measurement,
    pub fileio_run: bool,
    pub probe_problems: Vec<String>,
    pub decode_problems: Vec<String>,
    pub mov_bytes: u64,
    pub total_s: f64,
}

impl ClipResult {
    pub fn passes(&self) -> bool {
        self.reprojection.passes()
            && self.probe_problems.is_empty()
            && self.decode_problems.is_empty()
    }
}

/// Makes `out` an empty directory: a previous clip (`clip.json`) is
/// replaced; any other non-empty directory is refused.
pub fn prepare_clip_dir(out: &Path) -> Result<(), String> {
    if out.exists() {
        if !out.is_dir() {
            return Err(format!("{}: exists and is not a directory", out.display()));
        }
        let mut entries = std::fs::read_dir(out).map_err(|e| format!("{}: {e}", out.display()))?;
        if entries.next().is_some() {
            if !out.join("clip.json").is_file() {
                return Err(format!(
                    "{}: exists, is not empty and holds no clip.json; refusing to overwrite",
                    out.display()
                ));
            }
            std::fs::remove_dir_all(out).map_err(|e| format!("{}: {e}", out.display()))?;
        }
    }
    std::fs::create_dir_all(out).map_err(|e| format!("{}: {e}", out.display()))
}

fn write_json(path: &Path, v: &Value) -> Result<(), String> {
    let text = serde_json::to_string_pretty(v).map_err(|e| format!("{}: {e}", path.display()))?;
    std::fs::write(path, text + "\n").map_err(|e| format!("{}: {e}", path.display()))
}

/// The shutter's cameras of frame `n` (the renderer's subframes).
pub fn subframe_cameras(spec: &ShotSpec, n: u32) -> Vec<CameraModel> {
    let k = spec.subframe_count(n);
    spec.subframe_times(n, k)
        .into_iter()
        .filter_map(|t| spec.camera_at(t))
        .collect()
}

/// The similarity of the shimmer's content displacement (`p -> p - d(p)`)
/// over the truth grid: the part of the warp a global fit absorbs.
pub fn shimmer_similarity(track: &Track, t_s: f64, points: &[(f64, f64)]) -> Option<Similarity> {
    let s = track.shimmer.as_ref()?;
    let dst: Vec<(f64, f64)> = points
        .iter()
        .map(|&(x, y)| {
            let d = s.at(x, y, t_s);
            (x - d[0], y - d[1])
        })
        .collect();
    Similarity::fit_plain(points, &dst)
}

/// A clip's `clip.json`: a function of the plan (the shot, the scene's
/// markings, the model and the track), not of the rendered pixels, so
/// `--plan-only` writes the same bytes as a render.
pub fn clip_json(
    scene: &Scene<'_>,
    track: &Track,
    model: &OpcamModel,
    seed: u64,
    occluders: u32,
    sport: &SportDefinition,
    extra: &Value,
) -> Value {
    let with_matte = occluders > 0;
    let preset = model
        .choice("geometry.preset")
        .and_then(Value::as_str)
        .unwrap_or("ncaa")
        .to_owned();
    let mut clip = truth::clip_json(
        scene,
        &preset,
        sport.id(),
        "fnv1a64 over the Planar16 bytes (Y', Cb, Cr planes, little-endian u16)",
    );
    clip["label"] = json!(LABEL);
    clip["generator"] = json!("notele-tools synth motion (card MB-06a)");
    clip["preset"]["params"] = json!([]);
    if !with_matte {
        clip["matte"] = json!({
            "written": false,
            "reason": "no occluders (the default), so no matte/ directory",
        });
    }
    let scale_ft = track
        .geometry
        .ft_per_px(track.geometry.focal_1080(track.nominal[0].width_ft));
    clip["opcam"] = json!({
        "label": LABEL,
        "units": "pixel quantities are 1080p-equivalent px (a 1920-wide raster); this clip's raster px are 1080p-equivalent px times width / 1920",
        "raster_scale": track.scale(),
        "seed": seed,
        "model": model.to_json(),
        "values": model.values_json(),
        "track": track.to_json(),
        "path_note": "the shot's `path` is not followed: pan, tilt and focal come from `opcam.track` at every subframe time",
        "occluders": occluders,
        "measure_clean": "the clean measurement pass (the 0.05 px reprojection check) renders without shimmer; the full render samples the scene at p + d(p, t_frame)",
        "truth_motion": "per frame: the shutter-mean image similarity against frame 0's camera and against each nominal framing's camera (no shake), fitted on a 9 x 5 grid; the shimmer's own similarity (content displacement p - d(p) on the same grid) separately",
        "scale": {
            "frame0_ft_per_px": scale_ft,
            "definition": "plate-plane ft per 1080p-equivalent px = slant distance (ft) / focal (1080p px); the report's scale source for a synth clip",
        },
        "extra": extra,
    });
    clip
}

/// `--plan-only`: builds the clip's shot and writes its `clip.json` into
/// `out` (prepared as for a render); returns the track.
pub fn plan_clip(
    out: &Path,
    model: &OpcamModel,
    seed: u64,
    raster: ImageSize,
    occluders: u32,
    sport: &SportDefinition,
    extra: &Value,
) -> Result<Track, String> {
    let (spec, field) = build_spec(model, seed, raster, occluders, sport)?;
    let Some(track) = spec.opcam.as_deref() else {
        return Err("synth motion: no track".into());
    };
    let scene = Scene::new(&spec, &field);
    prepare_clip_dir(out)?;
    let clip = clip_json(&scene, track, model, seed, occluders, sport, extra);
    write_json(&out.join("clip.json"), &clip)?;
    Ok(track.clone())
}

/// Renders one clip into `out` and writes `clip.json`, `truth.jsonl`,
/// `summary.json` and `clip.mov` (plus `matte/` only with occluders).
#[allow(clippy::too_many_arguments)]
pub fn render_clip(
    out: &Path,
    model: &OpcamModel,
    seed: u64,
    raster: ImageSize,
    occluders: u32,
    threads: usize,
    fileio_check: bool,
    sport: &SportDefinition,
    extra: &Value,
    log: &mut dyn Write,
) -> Result<ClipResult, String> {
    let t_start = Instant::now();
    let (spec, field) = build_spec(model, seed, raster, occluders, sport)?;
    let Some(track) = spec.opcam.as_deref() else {
        return Err("synth motion: no track".into());
    };
    let scene = Scene::new(&spec, &field);
    let window = Window::full(raster);
    let io = |e: std::io::Error, what: &str| format!("{what}: {e}");
    prepare_clip_dir(out)?;
    let with_matte = occluders > 0;
    if with_matte {
        std::fs::create_dir_all(out.join("matte")).map_err(|e| io(e, "matte"))?;
    }
    let clip = clip_json(&scene, track, model, seed, occluders, sport, extra);
    write_json(&out.join("clip.json"), &clip)?;

    let mov_path = out.join("clip.mov");
    let mut writer = mov::MovWriter::create(&mov_path, raster.width, raster.height)
        .map_err(|e| io(e, "clip.mov"))?;
    let mut truth_file = std::io::BufWriter::new(
        std::fs::File::create(out.join("truth.jsonl")).map_err(|e| io(e, "truth.jsonl"))?,
    );
    let frames = track.frames();
    let points = grid_points(TRUTH_GRID.0, TRUTH_GRID.1);
    let cam0 = spec
        .camera_at(0.0)
        .ok_or("synth motion: frame 0 camera unavailable")?;
    let framing_cams: Vec<CameraModel> = track
        .nominal
        .iter()
        .filter_map(|f| track.camera_at_framing(f, &spec.mount, &spec.optics))
        .collect();
    if framing_cams.len() != 2 {
        return Err("synth motion: a nominal framing is outside the optics' range".into());
    }
    let mut hashes = Vec::with_capacity(frames as usize);
    let mut reprojection = measure::Measurement::default();
    let mut v210 = Vec::new();
    for n in 0..frames {
        let full = raster::render_frame(&scene, n, Shading::Full, window, threads)?;
        let planar = colour::to_planar(
            &full.rgb,
            raster.width,
            raster.height,
            Some((spec.seed, n, &spec.noise)),
        );
        let hash = planar.fnv1a64();
        hashes.push(hash);
        colour::pack_v210(&planar, &mut v210);
        writer.write_frame(&v210).map_err(|e| io(e, "clip.mov"))?;
        if with_matte {
            crate::synth::write_matte_pgm(
                &out.join(format!("matte/{n:06}.pgm")),
                &full.matte,
                raster.width,
                raster.height,
            )
            .map_err(|e| io(e, "matte"))?;
        }
        let (clean, m, clean_hash) = measure_clean(&scene, n, window, threads)?;
        reprojection.merge(&m);
        let t = frame_time_s(n);
        let cam = spec
            .camera_at(t)
            .ok_or("synth motion: frame camera unavailable")?;
        let vis = truth::visibility(&scene, &clean, &full.matte);
        let mut line = truth::frame_json(&full, &cam, &spec.mount_at(t), [hash, clean_hash], &vis);
        line["label"] = json!(LABEL);
        line["opcam"] = frame_truth(track, &spec, n, &cam0, &framing_cams, &points);
        line["markings_present"] = json!(
            vis.iter()
                .filter(|v| v.coverage_px >= PAINT_PRESENT_PX)
                .count()
        );
        serde_json::to_writer(&mut truth_file, &line).map_err(|e| format!("truth.jsonl: {e}"))?;
        truth_file
            .write_all(b"\n")
            .map_err(|e| io(e, "truth.jsonl"))?;
        if n % 60 == 59 || n + 1 == frames {
            let _ = writeln!(
                log,
                "synth motion: {} frame {}/{} K={} reprojection max {:.4} px (n={}) {:.1} s",
                out.display(),
                n + 1,
                frames,
                full.subframes,
                reprojection.error_px.max,
                reprojection.error_px.count,
                t_start.elapsed().as_secs_f64()
            );
        }
    }
    truth_file.flush().map_err(|e| io(e, "truth.jsonl"))?;
    let mov_bytes = writer.finish().map_err(|e| io(e, "clip.mov"))?;
    let (probe, decode) = if fileio_check {
        let probe = fileio::ffprobe(&mov_path)?;
        let decode = fileio::decode_and_compare(
            &mov_path,
            &hashes,
            colour::Planar::byte_len(raster.width, raster.height),
        )?;
        (Some(probe), Some(decode))
    } else {
        (None, None)
    };
    let probe_problems = probe.as_ref().map_or_else(Vec::new, |p| {
        fileio::probe_problems(
            p,
            u64::from(frames),
            u64::from(raster.width),
            u64::from(raster.height),
        )
    });
    let decode_problems = decode
        .as_ref()
        .map_or_else(Vec::new, |d| d.problems(u64::from(frames)));
    let result = ClipResult {
        frames,
        reprojection,
        fileio_run: fileio_check,
        probe_problems,
        decode_problems,
        mov_bytes,
        total_s: t_start.elapsed().as_secs_f64(),
    };
    let fileio_json = match (&probe, &decode) {
        (Some(p), Some(d)) => {
            let pass = result.probe_problems.is_empty() && result.decode_problems.is_empty();
            json!({
                "status": if pass { "PASS" } else { "FAIL" },
                "values": fileio::values_line(p, d, u64::from(frames)),
                "ffprobe_problems": result.probe_problems,
                "decode_problems": result.decode_problems,
            })
        }
        _ => json!({ "status": "NOT RUN", "reason": fileio::NOT_RUN_REASON }),
    };
    let m = &result.reprojection;
    write_json(
        &out.join("summary.json"),
        &json!({
            "format": "notele-opcam-summary",
            "label": LABEL,
            "seed": seed,
            "frames": frames,
            "raster": { "width": raster.width, "height": raster.height },
            "pass": result.passes(),
            "reprojection": {
                "limit_px": measure::MAX_ERROR_PX,
                "pass": m.passes(),
                "n": m.error_px.count,
                "max_px": m.error_px.max,
                "rms_px": m.error_px.rms(),
                "note": "clean pass, no shimmer",
            },
            "fileio": fileio_json,
            "clip_mov_bytes": mov_bytes,
            "timing": {
                "note": "timings vary between runs; every other file is deterministic",
                "total_s": result.total_s,
            },
        }),
    )?;
    let _ = writeln!(
        log,
        "synth motion: {}: {} frames {}x{}, reprojection n={} max={:.5} px, T-FILEIO {}, {:.1} s, clip.mov {} bytes; {}",
        out.display(),
        frames,
        raster.width,
        raster.height,
        m.error_px.count,
        m.error_px.max,
        if !result.fileio_run {
            "NOT RUN"
        } else if result.probe_problems.is_empty() && result.decode_problems.is_empty() {
            "PASS"
        } else {
            "FAIL"
        },
        result.total_s,
        mov_bytes,
        if result.passes() { "PASS" } else { "FAIL" }
    );
    for p in result.probe_problems.iter().chain(&result.decode_problems) {
        let _ = writeln!(log, "synth motion: T-FILEIO: {p}");
    }
    Ok(result)
}

/// One frame's operated-camera truth.
pub fn frame_truth(
    track: &Track,
    spec: &ShotSpec,
    n: u32,
    cam0: &CameraModel,
    framing_cams: &[CameraModel],
    points: &[(f64, f64)],
) -> Value {
    let t = frame_time_s(n);
    let st = track.state(t);
    let seg = &track.segs[st.seg.min(track.segs.len().saturating_sub(1))];
    let ptz = track.geometry.ptz(&st.framing, 1.0);
    let subs = subframe_cameras(spec, n);
    let motion = |r: &CameraModel| camera_motion(r, &subs, points).map(|s| sim_json(&s));
    let shimmer = track.shimmer.as_ref().map(|s| {
        let g = s.grid(t, spec.raster.width, spec.raster.height);
        json!({
            "rms_px": g.rms_1080(),
            "similarity": shimmer_similarity(track, t, points).map(|s| sim_json(&s)),
        })
    });
    json!({
        "phase": seg.phase.as_str(),
        "label": if st.in_cut { "cut" } else { seg.phase.label() },
        "in_cut": st.in_cut,
        "batter": seg.batter,
        "hand": track.batters.get(seg.batter),
        "pitch": seg.pitch,
        "pan_rad": ptz.pan_rad,
        "tilt_rad": ptz.tilt_rad,
        "roll_rad": 0.0,
        "focal_px_1080": ptz.focal_px,
        "framing": st.framing.to_json(),
        "base_framing": st.base.to_json(),
        "plate_ft_per_px": st.framing.width_ft / 1920.0,
        "correction_px": st.correction_px,
        "shake_px": st.shake_px,
        "subframes": subs.len(),
        "motion_vs_frame0": motion(cam0),
        "motion_vs_framing": {
            "R": framing_cams.first().and_then(motion),
            "L": framing_cams.get(1).and_then(motion),
        },
        "delivery_hold": seg.phase == Phase::Delivery,
        "shimmer": shimmer,
    })
}
