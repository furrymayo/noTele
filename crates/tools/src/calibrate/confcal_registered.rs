//! `eval confcal --pose registered` (card MB-04; ACCEPTANCE §11.2a, §11.3
//! T-CONFCAL): each calibrated reference's e95 maps at the reference's own
//! frame (the registration motion is the identity there; MB-04r adds the
//! registration covariance and the later frames), judged against the true
//! camera of that frame on a synthetic recording, and what the gate does
//! with the zone (at 1.5 in and 3 in, for batter heights 5 ft to 6 ft 8 in)
//! and with each logo region of a graphics file.
//!
//! At every evidenced node the true error is where the true camera sees the
//! pixel the calibrated camera draws the node at, intersected with the true
//! surface, against the node itself, both in that surface: the ground, the
//! plate's front plane, the pad, the back slope (a calibrated plane's node
//! means the same lateral position and height from the foot on the true
//! face: the true plane re-based at the calibrated base's start). M3-07's rule judges it
//! (`confcal.rs`): the published value (map x 1.5) covers at least 95 % of
//! the nodes, and none is above 2x the published value, per node class and
//! overall. A reference whose lens is uncertified is reported unavailable for
//! every graphic, by name, with its failing bound.

use super::recording::{FOCAL_RATIO_RANGE, zone_outline};
use crate::annotate::simulate::{Injection, venue_planes};
use crate::annotate::{check::SynthTruth, format};
use notele_core::camera::{
    CameraModel, CameraMount, CameraPose, MountAttitude, Projection, Ptz, RadialDistortion,
};
use notele_core::confidence::{SAFETY, plane_area_samples};
use notele_core::field::{PlaneId, SurfacePlane};
use notele_core::gate::GateThresholds;
use notele_core::gate::fixed::FloorE95Map;
use notele_core::geometry::{FieldPoint, ImagePoint, SurfacePoint};
use notele_core::scene::{Anchor, Shape};
use notele_core::sport::SportDefinition;
use notele_core::sport::graphics::GraphicsFile;
use notele_core::venue::file::{ReferenceEntry, VenueFile};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

const INCH: f64 = 0.0254;
/// Batter heights the zone is reported at (ACCEPTANCE §11.2a), inches.
pub const BATTER_HEIGHTS_IN: [f64; 6] = [60.0, 64.0, 68.0, 72.0, 76.0, 80.0];
/// The zone limits every availability report gives (ACCEPTANCE §11.2).
pub const REPORTED_LIMITS_IN: [f64; 2] = [1.5, 3.0];

/// One node class's tally under M3-07's rule.
#[derive(Clone, Debug, Default)]
pub struct Tally {
    pub n: usize,
    pub covered: usize,
    pub above_15: usize,
    pub above_2: usize,
    pub worst: f64,
    pub errors_in: Vec<f64>,
}

impl Tally {
    fn add(&mut self, err: f64, map: f64) {
        let published = SAFETY * map;
        self.n += 1;
        self.covered += usize::from(err <= published);
        self.above_15 += usize::from(err > 1.5 * published);
        self.above_2 += usize::from(err > 2.0 * published);
        self.worst = self.worst.max(err / published);
        self.errors_in.push(err / INCH);
    }

    fn merge(&mut self, o: &Tally) {
        self.n += o.n;
        self.covered += o.covered;
        self.above_15 += o.above_15;
        self.above_2 += o.above_2;
        self.worst = self.worst.max(o.worst);
        self.errors_in.extend(&o.errors_in);
    }

    pub fn coverage(&self) -> f64 {
        100.0 * self.covered as f64 / self.n.max(1) as f64
    }

    /// M3-07's rule; a class with no node is not judged (`None`).
    pub fn pass(&self) -> Option<bool> {
        (self.n > 0).then(|| self.coverage() >= 95.0 && self.above_2 == 0)
    }

    fn json(&self) -> Value {
        let mut e = self.errors_in.clone();
        e.sort_by(f64::total_cmp);
        let q = |f: f64| {
            e.get(((e.len().max(1) - 1) as f64 * f).round() as usize)
                .copied()
        };
        json!({
            "nodes": self.n,
            "coverage_pct": self.coverage(),
            "above_1_5x_published": self.above_15,
            "above_2x_published": self.above_2,
            "worst_ratio_to_published": self.worst,
            "true_error_in": {"median": q(0.5), "p95": q(0.95), "max": q(1.0)},
            "pass": self.pass(),
        })
    }
}

/// The calibrated camera of a reference.
pub fn reference_camera(v: &VenueFile, r: &ReferenceEntry) -> Option<CameraModel> {
    let c = v.cameras.first()?;
    let distortion = RadialDistortion { k1: r.k1, k2: r.k2 };
    Some(CameraModel {
        mount: CameraMount {
            camera: notele_core::CameraId(c.id.clone()),
            rotation_centre: c.rotation_centre,
            attitude: MountAttitude {
                roll_rad: c.roll_rad,
                pitch_rad: c.pitch_rad,
            },
            nodal_offset_m: c.nodal_offset_m,
        },
        raster: notele_core::geometry::ImageSize::HD_1080,
        principal_point: ImagePoint::new(r.principal_point[0], r.principal_point[1]),
        max_valid_radius: distortion.conditioned_radius().min(2.0),
        pose: CameraPose {
            ptz: Ptz {
                pan_rad: r.pan_rad,
                tilt_rad: r.tilt_rad,
                focal_px: r.focal_px,
            },
            distortion,
        },
    })
}

fn in_raster(cam: &CameraModel, q: ImagePoint) -> bool {
    q.u >= 0.0
        && q.v >= 0.0
        && q.u < f64::from(cam.raster.width)
        && q.v < f64::from(cam.raster.height)
}

/// The true plane in the calibrated plane's coordinates: its own face and
/// foot, with its base starting where the calibrated base's start projects
/// onto it, so `(u, v)` mean the same lateral position and the same height
/// from the foot on both (a node's intended place on the true face).
fn aligned(truth: &SurfacePlane, cal: &SurfacePlane) -> SurfacePlane {
    let (ta, tb) = (truth.base_a, truth.base_b);
    let len = truth.length_m();
    let e = [(tb.x - ta.x) / len, (tb.y - ta.y) / len];
    let s = (cal.base_a.x - ta.x) * e[0] + (cal.base_a.y - ta.y) * e[1];
    let a = SurfacePoint::new(ta.x + s * e[0], ta.y + s * e[1]);
    let l = cal.length_m();
    SurfacePlane {
        base_a: a,
        base_b: SurfacePoint::new(a.x + l * e[0], a.y + l * e[1]),
        v_max_m: truth.v_max_m.max(cal.v_max_m),
        ..truth.clone()
    }
}

/// `p` turned about `pivot` (field `(x, y)`) by `a` about `z`.
fn turn(p: &SurfacePlane, pivot: [f64; 2], a: f64) -> SurfacePlane {
    let (sa, ca) = a.sin_cos();
    let r = |q: SurfacePoint| {
        let (dx, dy) = (q.x - pivot[0], q.y - pivot[1]);
        SurfacePoint::new(pivot[0] + ca * dx - sa * dy, pivot[1] + sa * dx + ca * dy)
    };
    SurfacePlane {
        base_a: r(p.base_a),
        base_b: r(p.base_b),
        ..p.clone()
    }
}

/// The true in-surface error of one node (module docs); `None` when the
/// node is not drawn in the raster or its pixel does not see the surface.
fn node_error(
    drawn: &CameraModel,
    truth: &CameraModel,
    calibrated: Option<&SurfacePlane>,
    true_plane: Option<&SurfacePlane>,
    uv: [f64; 2],
) -> Option<f64> {
    let x = match calibrated {
        Some(p) => p.point(SurfacePoint::new(uv[0], uv[1])),
        None => FieldPoint::new(uv[0], uv[1], 0.0),
    };
    let q = drawn.project(x)?;
    if !in_raster(drawn, q) {
        return None;
    }
    let ray = truth.pixel_ray(q)?;
    match true_plane {
        Some(tp) => {
            let (hit, _) = tp.intersect(&ray)?;
            Some((hit.x - uv[0]).hypot(hit.y - uv[1]))
        }
        None => {
            if ray.direction.z >= -1e-12 {
                return None;
            }
            let h = ray.at(-ray.origin.z / ray.direction.z);
            Some((h.x - x.x).hypot(h.y - x.y))
        }
    }
}

fn nodes(map: &FloorE95Map) -> Vec<([f64; 2], f64)> {
    let mut out = Vec::new();
    for j in 0..map.ny {
        for i in 0..map.nx {
            let v = map.e95_m[(j * map.nx + i) as usize];
            if v.is_finite() {
                out.push((
                    [
                        map.x0_m + f64::from(i) * map.step_m,
                        map.y0_m + f64::from(j) * map.step_m,
                    ],
                    v,
                ));
            }
        }
    }
    out
}

fn verdict(e95: f64, limit_m: f64) -> &'static str {
    let t = GateThresholds::for_limit(limit_m);
    if !e95.is_finite() {
        "never shown (a sample outside the evidenced region)"
    } else if e95 <= t.show_e95_m {
        "shows"
    } else if e95 <= t.fade_e95_m {
        "not shown (above show)"
    } else if e95 <= t.cut_e95_m {
        "not shown (fades)"
    } else {
        "not shown (cut)"
    }
}

/// A reference's frame width at the plate, feet.
fn frame_width_at_plate_ft(cam: &CameraModel, r: &ReferenceEntry) -> f64 {
    let plate = FieldPoint::new(0.2159, 0.0, 0.0);
    f64::from(cam.raster.width) * plate.distance(cam.mount.rotation_centre) / r.focal_px / 0.3048
}

/// What the gate does with one reference (the report's `availability`
/// entry, printed as it goes): the zone at each batter height and reported
/// limit, and each logo region of a graphics file on a plane. Every map is
/// read through the reference's gating accessors, so an uncertified lens or
/// an unverified plane map is infinite here (D-082 (j)); an uncertified
/// reference is reported unavailable for every graphic with its failing
/// bound.
pub fn reference_availability(
    r: &ReferenceEntry,
    cam: &CameraModel,
    sport: &SportDefinition,
    zone_plane_id: Option<PlaneId>,
    graphics_file: Option<&GraphicsFile>,
) -> Value {
    let sport_limit = sport.wrong_limit_m();
    let mut zone_rows = Vec::new();
    for h in BATTER_HEIGHTS_IN {
        let (e95, in_frame) = match zone_outline(sport, h) {
            Some((pid, uv, _)) => {
                let samples = plane_area_samples(&uv);
                let plane = sport.plane(&pid);
                let in_frame = plane.is_some_and(|p| {
                    samples.iter().all(|s| {
                        cam.project(p.point(SurfacePoint::new(s[0], s[1])))
                            .is_some_and(|q| in_raster(cam, q))
                    })
                });
                (
                    zone_plane_id.map_or(f64::INFINITY, |id| r.plane_graphic_e95_m(&id, &samples)),
                    in_frame,
                )
            }
            None => (f64::INFINITY, false),
        };
        let verdicts: Vec<Value> = REPORTED_LIMITS_IN
            .iter()
            .map(|l| {
                let word = if !r.lens_certified {
                    format!("unavailable: {}", r.lens_note)
                } else if !in_frame {
                    "not in frame".into()
                } else {
                    verdict(e95, l * INCH).into()
                };
                json!({"limit_in": l, "verdict": word})
            })
            .collect();
        println!(
            "  {} zone, batter {:.0} ft {:.0} in: published e95 {}; at 1.5 in: {}; at 3 in: {}",
            r.id,
            (h / 12.0).floor(),
            h % 12.0,
            if e95.is_finite() {
                format!("{:.3} in", e95 / INCH)
            } else {
                "infinite".into()
            },
            verdicts[0]["verdict"].as_str().unwrap_or(""),
            verdicts[1]["verdict"].as_str().unwrap_or("")
        );
        zone_rows.push(json!({"batter_height_in": h, "published_e95_in": e95.is_finite().then_some(e95 / INCH), "in_frame": in_frame, "verdicts": verdicts}));
    }
    let mut logo_rows = Vec::new();
    if let Some(file) = graphics_file {
        for (g, name) in file.graphics().iter().zip(file.graphic_names()) {
            let (
                Anchor::Field {
                    origin,
                    heading_rad,
                    surface,
                },
                Shape::Area { vertices, .. },
            ) = (&g.anchor, &g.shape)
            else {
                continue;
            };
            let Some(pid) = surface.plane().copied() else {
                continue;
            };
            let (sh, ch) = heading_rad.sin_cos();
            let uv: Vec<[f64; 2]> = vertices
                .iter()
                .map(|v| {
                    [
                        origin.x + ch * v.x - sh * v.y,
                        origin.y + sh * v.x + ch * v.y,
                    ]
                })
                .collect();
            let samples = plane_area_samples(&uv);
            let unverified = r
                .plane_e95
                .iter()
                .find(|e| e.plane == pid)
                .is_some_and(|e| !e.verified);
            let plane = sport.plane(&pid);
            let in_frame = plane.is_some_and(|p| {
                samples.iter().any(|s| {
                    cam.project(p.point(SurfacePoint::new(s[0], s[1])))
                        .is_some_and(|q| in_raster(cam, q))
                })
            });
            let e95 = r.plane_graphic_e95_m(&pid, &samples);
            let limit = g.wrong_limit_m.map_or(sport_limit, |w| w.min(sport_limit));
            let word = if !r.lens_certified {
                format!("unavailable: {}", r.lens_note)
            } else if !in_frame {
                "not in frame".into()
            } else if unverified {
                "never shown: its plane map is unverified (D-082 finding 4; fail-closed)".into()
            } else {
                verdict(e95, limit).into()
            };
            println!(
                "  {} {name} on {pid}: published e95 {} at the sport's {:.1} in limit: {word}",
                r.id,
                if e95.is_finite() {
                    format!("{:.3} in", e95 / INCH)
                } else {
                    "infinite".into()
                },
                limit / INCH
            );
            logo_rows.push(json!({"graphic": name, "plane": pid.to_string(), "published_e95_in": e95.is_finite().then_some(e95 / INCH), "limit_in": limit / INCH, "verdict": word}));
        }
    }
    json!({"reference": r.id, "frame_width_at_plate_ft": frame_width_at_plate_ft(cam, r), "lens_certified": r.lens_certified, "lens_note": r.lens_note, "zone": zone_rows, "logos": logo_rows})
}

/// Where the recording of an annotation file is: `--recording`, else its
/// clip path under the annotation directory or one of its ancestors.
fn find_recording(
    explicit: Option<&Path>,
    dir: &Path,
    ann: &format::Annotations,
) -> Result<PathBuf, String> {
    if let Some(p) = explicit {
        return Ok(p.to_path_buf());
    }
    let mut d = Some(dir);
    while let Some(base) = d {
        let p = base.join(&ann.clip.path);
        if p.exists() {
            return Ok(p);
        }
        d = base.parent();
    }
    Err(format!(
        "{}: the recording {} is not under the annotation directory or its parents; pass --recording <clip>",
        dir.display(),
        ann.clip.path
    ))
}

/// `eval confcal --pose registered` (module docs). Returns PASS.
pub fn run(
    venue_path: &Path,
    dir: &Path,
    graphics: Option<&Path>,
    recording: Option<&Path>,
) -> Result<bool, String> {
    let venue = VenueFile::parse(&super::input::text(venue_path)?)
        .map_err(|e| format!("{}: {e}", venue_path.display()))?;
    if venue.references.is_empty() {
        return Err(format!(
            "{}: no [[reference]] (schema 3; calibrate venue --recording writes them)",
            venue_path.display()
        ));
    }
    let (nominal, _) = super::input::sport(&venue.sport)?;
    let sport = venue.sport(&nominal).map_err(|e| e.to_string())?;
    let zone_limit_in = crate::synth::ballpark::zone_limit_in(&sport);
    // The annotation file of the recording, its truth and any injection.
    let mut ann_path = None;
    let mut names: Vec<PathBuf> = std::fs::read_dir(dir)
        .map_err(|e| format!("{}: {e}", dir.display()))?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| {
            p.extension().is_some_and(|x| x == "json")
                && !p.to_string_lossy().ends_with(".injection.json")
        })
        .collect();
    names.sort();
    for p in names {
        let a = format::read(&p)?;
        if a.clip.sha256 == venue.references[0].recording_sha256 {
            ann_path = Some((p, a));
            break;
        }
    }
    let (ann_file, ann) = ann_path
        .ok_or("no annotation file of the venue's recording in the annotation directory")?;
    let clip = find_recording(recording, dir, &ann)?;
    let truth = SynthTruth::open(&clip)?;
    let sidecar = std::fs::read_to_string(ann_file.with_extension("injection.json"))
        .ok()
        .and_then(|t| serde_json::from_str::<Value>(&t).ok());
    let injection = sidecar.as_ref().and_then(Injection::from_json);
    // A plane attached to a rotated marking turns with it (the zone is over
    // the plate as set): the judged truth; the render's unturned plane is
    // reported beside it as a diagnostic.
    let turned: Option<([f64; 2], f64)> = sidecar.as_ref().and_then(Injection::rotation);
    let turns = |id: &str| {
        injection
            .as_ref()
            .is_some_and(|i| i.rotate_planes.iter().any(|p| p == id))
    };
    let graphics_file = match graphics {
        Some(g) => {
            let text = std::fs::read_to_string(g).map_err(|e| format!("{}: {e}", g.display()))?;
            Some(
                GraphicsFile::from_toml_str(&g.display().to_string(), &text, &sport).map_err(
                    |e| {
                        let lines: Vec<String> = e.errors.iter().map(|x| x.to_string()).collect();
                        format!(
                            "{}: did not load against the venue's sport:\n{}",
                            g.display(),
                            lines.join("\n")
                        )
                    },
                )?,
            )
        }
        None => None,
    };
    let label = if truth.is_some() { "synthetic" } else { "real" };
    println!(
        "T-CONFCAL (registered pose, {label}): each reference's maps at its own frame (registration motion the identity; MB-04r adds the registration covariance); published = map x {SAFETY}; PASS needs >= 95 % covered and none above 2x published, per node class and overall (M3-07's rule)"
    );
    if let Some(i) = &injection {
        println!(
            "  evidence switch in the annotations: {i:?} (the true camera below carries it; the rendered images do not)"
        );
    }
    let zone_plane_id = zone_outline(&sport, 72.0).map(|z| z.0);
    let true_planes: Vec<SurfacePlane> = truth
        .as_ref()
        .and_then(|t| t.ballpark.as_ref())
        .map(|b| venue_planes(&b.venue))
        .unwrap_or_default();
    let mut classes: BTreeMap<String, Tally> = BTreeMap::new();
    // Classes whose maps are written unverified (fail-closed for gating);
    // they are still judged here: this is the evidence that may one day
    // flip the marker (D-082).
    let mut unverified_classes: std::collections::BTreeSet<String> = Default::default();
    let mut report_refs = Vec::new();
    let mut availability = Vec::new();
    for r in &venue.references {
        let Some(cam) = reference_camera(&venue, r) else {
            continue;
        };
        let width_ft = frame_width_at_plate_ft(&cam, r);
        let mut ref_classes: BTreeMap<String, Tally> = BTreeMap::new();
        if let Some(t) = &truth {
            let frame = u32::try_from(r.frame).map_err(|_| "frame number")?;
            let true_cam = t
                .camera(frame)
                .ok_or("missing truth for a reference frame")?;
            let true_cam = injection
                .as_ref()
                .map_or_else(|| true_cam.clone(), |i| i.camera(true_cam));
            if let Some(m) = &r.floor_e95 {
                let tally = ref_classes.entry("ground".into()).or_default();
                for (uv, v) in nodes(m) {
                    if let Some(e) = node_error(&cam, &true_cam, None, None, uv) {
                        tally.add(e, v);
                    }
                }
            }
            for entry in &r.plane_e95 {
                let (id, m) = (&entry.plane, &entry.map);
                unverified_classes.extend((!entry.verified).then(|| format!("plane {id}")));
                let class = if Some(*id) == zone_plane_id {
                    "zone height (plate_front)".to_owned()
                } else {
                    format!("plane {id}")
                };
                let calibrated = sport.plane(id).cloned();
                let Some(cal) = calibrated else { continue };
                // The zone's plane is the plate's: its truth is the true
                // plane itself (the zone belongs over the real plate); a
                // solved plane's truth is re-based at the calibrated base.
                let is_zone = Some(*id) == zone_plane_id;
                let tp = match true_planes.iter().find(|p| p.id == *id) {
                    Some(t) if is_zone => t.clone(),
                    Some(t) => aligned(t, &cal),
                    None => nominal.plane(id).cloned().unwrap_or_else(|| cal.clone()),
                };
                let judged = match turned {
                    Some((pivot, a)) if turns(id.as_str()) => {
                        let diag = ref_classes
                            .entry(format!("{class}, unturned (diagnostic, not judged)"))
                            .or_default();
                        for (uv, v) in nodes(m) {
                            if let Some(e) = node_error(&cam, &true_cam, Some(&cal), Some(&tp), uv)
                            {
                                diag.add(e, v);
                            }
                        }
                        turn(&tp, pivot, a)
                    }
                    _ => tp,
                };
                let mut bands: BTreeMap<String, Tally> = BTreeMap::new();
                let tally = ref_classes.entry(class.clone()).or_default();
                for (uv, v) in nodes(m) {
                    if let Some(e) = node_error(&cam, &true_cam, Some(&cal), Some(&judged), uv) {
                        tally.add(e, v);
                        // Heights above the foot, in 0.5 m bands (a
                        // breakdown, not judged separately).
                        let band = (uv[1] / 0.5).floor().max(0.0) * 0.5;
                        bands
                            .entry(format!(
                                "{class}, {band:.1} to {:.1} m up (breakdown)",
                                band + 0.5
                            ))
                            .or_default()
                            .add(e, v);
                    }
                }
                for (k, b) in bands {
                    ref_classes.entry(k).or_default().merge(&b);
                }
            }
        }
        for (k, t) in &ref_classes {
            classes.entry(k.clone()).or_default().merge(t);
            let j = t.json();
            println!(
                "  {} ({:.1} ft wide at the plate): {k}: {} nodes, covered {:.1} %, above 2x {}, worst {:.2}x, true error median {:.3} max {:.3} in: {}",
                r.id,
                width_ft,
                t.n,
                t.coverage(),
                t.above_2,
                t.worst,
                j["true_error_in"]["median"].as_f64().unwrap_or(f64::NAN),
                j["true_error_in"]["max"].as_f64().unwrap_or(f64::NAN),
                match t.pass() {
                    Some(true) => "PASS",
                    Some(false) => "FAIL",
                    None => "no nodes",
                }
            );
        }
        availability.push(reference_availability(
            r,
            &cam,
            &sport,
            zone_plane_id,
            graphics_file.as_ref(),
        ));
        report_refs.push(json!({"reference": r.id, "frame": r.frame, "frame_width_at_plate_ft": width_ft, "focal_px": r.focal_px, "focal_ratio_range": FOCAL_RATIO_RANGE, "classes": ref_classes.iter().map(|(k, t)| (k.clone(), t.json())).collect::<serde_json::Map<_, _>>()}));
    }
    let mut overall = Tally::default();
    for (k, t) in &classes {
        if !k.contains("diagnostic") && !k.contains("breakdown") {
            overall.merge(t);
        }
    }
    let mut pass = truth.is_some();
    for (k, t) in &classes {
        let p = if k.contains("diagnostic") {
            None
        } else {
            t.pass()
        };
        pass &= p != Some(false);
        println!(
            "T-CONFCAL {k}: {} nodes, covered {:.1} % (>= 95 %), above 1.5x {}, above 2x {} (none allowed), worst {:.2}x: {}{}",
            t.n,
            t.coverage(),
            t.above_15,
            t.above_2,
            t.worst,
            match p {
                Some(true) => "PASS",
                Some(false) => "FAIL",
                None => "not judged",
            },
            if unverified_classes.contains(k) {
                " [map written verified = false: fail-closed for gating, D-082 finding 4]"
            } else if k.starts_with("zone height (plate_front)") {
                " [map written verified = true]"
            } else {
                ""
            }
        );
    }
    pass &= overall.pass() == Some(true);
    println!(
        "T-CONFCAL overall: {} nodes, covered {:.1} %, above 2x {}, worst {:.2}x: {}",
        overall.n,
        overall.coverage(),
        overall.above_2,
        overall.worst,
        if truth.is_none() {
            "NOT JUDGED (no synthetic truth)"
        } else if pass {
            "PASS"
        } else {
            "FAIL"
        }
    );
    let out = venue_path.with_extension("confcal.json");
    let report = json!({
        "format": "notele-confcal-registered",
        "label": label,
        "venue": venue_path.display().to_string(),
        "injection": injection.as_ref().map(|i| format!("{i:?}")),
        "zone_limit_in": zone_limit_in,
        "reported_limits_in": REPORTED_LIMITS_IN,
        "rule": "published = map x 1.5; >= 95 % covered and none above 2x published (M3-07)",
        "classes": classes.iter().map(|(k, t)| (k.clone(), t.json())).collect::<serde_json::Map<_, _>>(),
        "unverified_classes": unverified_classes,
        "overall": overall.json(),
        "pass": pass,
        "references": report_refs,
        "availability": availability,
    });
    std::fs::write(
        &out,
        serde_json::to_string_pretty(&report).unwrap_or_default() + "\n",
    )
    .map_err(|e| format!("{}: {e}", out.display()))?;
    println!("  report: {}", out.display());
    Ok(pass)
}
