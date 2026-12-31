//! The park's geometry (card MB-03a): the ground (`z = 0`, flat apart from
//! the mound), the faces (the mound's closed piecewise-planar solid, the
//! backstop pad and its cap, the wall above, the stands), the chalk and
//! paint on each surface in that surface's own 2D coordinates, the shadow
//! casters and the light towers, all built from the sport preset and a
//! venue recipe. Field frame of docs/SPEC.md §21.1, metres.
//!
//! **The mound** is a convex polyhedron: the intersection of the half-spaces
//! below the sport file's three faces (`mound_table` 10 in up,
//! `mound_front`, and `mound_back` with the venue's back slope, the same id:
//! SPEC §21.2's calibrated override), two side faces descending from the
//! table's long edges to grade at the mound circle, and four diagonal skirt
//! facets, clipped by the ground. Where a sport face's plane is the surface
//! but the point lies outside that face's declared extent, it is skirt
//! (`mound_skirt`): only the declared extents carry the sport's names. Skirt
//! and sides carry no marking and no calibration point.

use super::venue::{CutShape, FT, IN, Venue};
use crate::synth::coverage::{
    Bbox, Paint, PaintLayer, PaintPart, PaintSource, SpatialIndex, Xy, stripe_polygon,
};
use notele_core::field::{
    FieldExtent, FieldModel, MarkingGeometry, PlaneId, SurfaceModel, SurfacePlane, SurfaceRef,
};
use notele_core::geometry::{FieldPoint, FieldRay, FieldVector, SurfacePoint};
use notele_core::sport::SportDefinition;
use serde_json::{Value, json};

/// Surface ids of a hit: 0 is the ground, `1 + k` is `Park::faces[k]`.
pub const GROUND: u8 = 0;
/// No surface (sky).
pub const SKY: u8 = 255;
/// More than one surface inside a pixel's footprint (render).
pub const MIXED: u8 = 254;

/// The pad's thickness (its cap's depth), m.
pub const PAD_THICKNESS_M: f64 = 0.08;
/// Half the pad's width, m (wide enough to fill the pitch framings'
/// background: about 79 ft).
pub const PAD_HALF_WIDTH_M: f64 = 12.0;
/// The stands' front stands this far behind the pad, m.
pub const STANDS_SETBACK_M: f64 = 4.0;
/// The stands' front wall height and the rake's length and tilt.
pub const STANDS_FRONT_M: f64 = 3.0;
pub const STANDS_RAKE_M: f64 = 20.0;
pub const STANDS_RAKE_DEG: f64 = 30.0;
pub const STANDS_HALF_WIDTH_M: f64 = 40.0;
/// The mound's diagonal skirt facets: reach grade this far from the mound
/// centre and rise at this slope.
pub const SKIRT_REACH_FT: f64 = 9.5;
pub const SKIRT_SLOPE: f64 = 0.2;

/// What a face is made of (its texture and colour).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Material {
    MoundDirt,
    Pad,
    PadCap,
    Wall,
    StandsFront,
    StandsRake,
}

/// One face: a bounded flat surface with its paint in its own `(u, v)`.
#[derive(Clone, Debug)]
pub struct Face {
    /// The id the truth names: a sport plane's id inside its declared
    /// extent, else `name_outside`.
    pub plane: SurfacePlane,
    pub material: Material,
    /// One of the mound's polyhedron faces (hit through the solid, not by
    /// its extent).
    pub mound: bool,
    /// For a sport face: the name of points outside its declared extent.
    pub name_outside: Option<&'static str>,
    /// Paint in face coordinates, and the index over it; `paint_base` is
    /// the index of its first paint in [`Park::paints`].
    pub paints: Vec<Paint>,
    pub index: SpatialIndex,
    pub paint_base: usize,
}

impl Face {
    pub fn id(&self) -> &str {
        self.plane.id.as_str()
    }

    /// Whether `uv` lies within the face's extent grown by `m`.
    pub fn inside(&self, uv: (f64, f64), m: f64) -> bool {
        uv.0 >= -m
            && uv.0 <= self.plane.length_m() + m
            && uv.1 >= self.plane.v_min_m - m
            && uv.1 <= self.plane.v_max_m + m
    }
}

/// A shadow caster: a box about `centre` with half extents `half`, turned
/// by `yaw` about `+z`.
#[derive(Clone, Debug, PartialEq)]
pub struct Caster {
    pub name: String,
    pub centre: [f64; 3],
    pub half: [f64; 3],
    pub yaw_rad: f64,
}

impl Caster {
    pub fn to_json(&self) -> Value {
        json!({ "name": self.name, "centre_m": self.centre, "half_extent_m": self.half, "yaw_rad": self.yaw_rad })
    }
}

/// A measurable stripe marking: on the ground (`face` None, field `(x,
/// y)`) or on a face (its `(u, v)`).
#[derive(Clone, Debug, PartialEq)]
pub struct StripeMark {
    pub id: String,
    pub face: Option<usize>,
    pub a: SurfacePoint,
    pub b: SurfacePoint,
    pub width_m: f64,
    /// Index into [`Park::paints`].
    pub paint: usize,
    /// A box line (worn in game segments).
    pub wears: bool,
}

/// The ground's grass/dirt layout.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Regions {
    pub home_centre_x: f64,
    pub home_r: f64,
    pub mound_centre_x: f64,
    pub mound_r: f64,
    pub path_half_w: f64,
    pub base_path: f64,
    pub arc_r: f64,
    pub dirt_behind: bool,
}

impl Regions {
    /// Signed distance to the dirt region's boundary, m (negative on dirt).
    pub fn dirt_sd(&self, x: f64, y: f64) -> f64 {
        let circle = |cx: f64, r: f64| (x - cx).hypot(y) - r;
        let s2 = std::f64::consts::FRAC_1_SQRT_2;
        // Along the first-base line (`-y` side) and the third-base line.
        let a = (x - y) * s2;
        let b = (x + y) * s2;
        let strip = |along: f64, across: f64| {
            (across.abs() - self.path_half_w)
                .max(-along)
                .max(along - self.base_path)
        };
        let paths = strip(a, b).min(strip(b, a));
        let lo = self.path_half_w;
        let hi = self.base_path - self.path_half_w;
        let grass_sq = (lo - a).max(a - hi).max(lo - b).max(b - hi);
        let arc = circle(self.mound_centre_x, self.arc_r);
        let skin = arc.max(-grass_sq);
        let mut d = circle(self.home_centre_x, self.home_r)
            .min(circle(self.mound_centre_x, self.mound_r))
            .min(paths)
            .min(skin);
        if self.dirt_behind {
            // Foul territory behind home: behind both foul lines.
            d = d.min(a.max(b));
        }
        d
    }
}

/// The whole park.
pub struct Park {
    pub venue: Venue,
    pub sport: SportDefinition,
    pub field: FieldModel,
    /// Every paint: the ground's (field `(x, y)`) then each face's (its
    /// `(u, v)`), in that order.
    pub paints: Vec<Paint>,
    pub ground_paint_count: usize,
    pub ground_index: SpatialIndex,
    pub faces: Vec<Face>,
    pub stripes: Vec<StripeMark>,
    pub regions: Regions,
    pub casters: Vec<Caster>,
    /// Light-tower heads (point lights), field m.
    pub towers: Vec<[f64; 3]>,
    /// The mound solid's bounding box.
    pub mound_box: ([f64; 3], [f64; 3]),
    /// The realised box-line offsets, m, as `(marking id prefix, dx, dy)`.
    pub box_offsets_m: Vec<(String, f64, f64)>,
    /// The declared net (drawn by MB-03b): field corners.
    pub net: Option<Vec<[f64; 3]>>,
    /// The pitcher's plate's surface plane index and the zone's plane.
    pub plate_front: SurfacePlane,
}

fn plane(
    id: &str,
    a: (f64, f64),
    b: (f64, f64),
    z0: f64,
    tilt: f64,
    v: (f64, f64),
) -> Result<SurfacePlane, String> {
    let p = SurfacePlane {
        id: PlaneId::new(id).ok_or_else(|| format!("bad plane id {id}"))?,
        base_a: SurfacePoint::new(a.0, a.1),
        base_b: SurfacePoint::new(b.0, b.1),
        base_z_m: z0,
        tilt_rad: tilt,
        v_min_m: v.0,
        v_max_m: v.1,
    };
    p.check().map_err(|e| format!("plane {id}: {e}"))?;
    Ok(p)
}

/// A face falling outward along horizontal unit `d` from `centre`: it
/// meets grade `reach` from `centre` (base line perpendicular to `d`,
/// `half_len` each way), rises toward `centre` at `tilt`, `v` up to `v_max`.
fn slope_face(
    id: &str,
    centre: (f64, f64),
    d: (f64, f64),
    reach: f64,
    half_len: f64,
    tilt: f64,
    v_max: f64,
) -> Result<SurfacePlane, String> {
    let foot = (centre.0 + reach * d.0, centre.1 + reach * d.1);
    // e_u = rot90(d), so the face rises toward -d (its left).
    let eu = (-d.1, d.0);
    plane(
        id,
        (foot.0 - half_len * eu.0, foot.1 - half_len * eu.1),
        (foot.0 + half_len * eu.0, foot.1 + half_len * eu.1),
        0.0,
        tilt,
        (0.0, v_max),
    )
}

fn length_const(sport: &SportDefinition, name: &str) -> Result<f64, String> {
    sport
        .constants()
        .iter()
        .find(|c| c.name == name)
        .and_then(|c| match c.value {
            notele_core::sport::Value::Length(m) => Some(m),
            notele_core::sport::Value::Number(m) => Some(m),
            _ => None,
        })
        .ok_or_else(|| format!("baseball sport file: no length constant {name}"))
}

fn stripe_paint(id: &str, source: PaintSource, a: SurfacePoint, b: SurfacePoint, w: f64) -> Paint {
    Paint::new(
        id.to_owned(),
        source,
        PaintLayer::White,
        [1.0; 3],
        vec![PaintPart::new(stripe_polygon(a, b, w), 1.0)],
    )
}

/// Whether a ground marking's lines are a box's (they wear in play).
fn box_family(id: &str) -> Option<usize> {
    if id.starts_with("catchers_box") {
        return Some(2);
    }
    if id.starts_with("batters_box") {
        // Ordinal 2 i + j: i = 0 is the -y box, i = 1 the +y box.
        let ord: i32 = id
            .rsplit('#')
            .next()
            .and_then(|s| s.parse().ok())
            .unwrap_or(0);
        return Some(if ord >= 2 { 0 } else { 1 });
    }
    None
}

impl Park {
    /// Builds the park of `preset` (`ncaa`, `nfhs`, `mlb`) at `venue`; the
    /// sport is loaded with the venue's chalk width (`line_width`).
    pub fn build(sport_path: &std::path::Path, preset: &str, venue: Venue) -> Result<Park, String> {
        let options = notele_core::sport::LoadOptions::preset(preset)
            .with_override("line_width", &format!("{} in", venue.chalk_in));
        let text = std::fs::read_to_string(sport_path)
            .map_err(|e| format!("{}: {e}", sport_path.display()))?;
        let sport =
            SportDefinition::from_toml_str_with(&sport_path.to_string_lossy(), &text, &options)
                .map_err(|errors| {
                    let lines: Vec<String> = errors.errors.iter().map(|e| e.to_string()).collect();
                    format!(
                        "{}: invalid sport file:\n{}",
                        sport_path.display(),
                        lines.join("\n")
                    )
                })?;
        if sport.id() != "baseball" {
            return Err(format!(
                "{}: the ballpark needs the baseball sport file",
                sport_path.display()
            ));
        }
        let field = sport.field_model(SurfaceModel::Flat, 0);
        let find = |id: &str| -> Result<SurfacePlane, String> {
            field
                .planes
                .iter()
                .find(|p| p.id.as_str() == id)
                .cloned()
                .ok_or_else(|| format!("baseball sport file: no plane {id}"))
        };
        let table = find("mound_table")?;
        let front = find("mound_front")?;
        let plate_front = find("plate_front")?;
        let mound_h = length_const(&sport, "mound_height")?;
        let table_back_x = length_const(&sport, "table_back_x")?;
        let hw = length_const(&sport, "table_half_width")?;
        let mound_cx = length_const(&sport, "mound_centre_from_plate")?;
        let mound_r = length_const(&sport, "mound_radius")?;
        let plate_front_x = length_const(&sport, "plate_front_x")?;
        let base_path = length_const(&sport, "base_path")?;

        // The venue's back slope: from the table's back edge down to grade.
        let tilt = venue.back_slope_deg.to_radians();
        let run = mound_h / tilt.tan();
        let back = plane(
            "mound_back",
            (table_back_x + run, -hw),
            (table_back_x + run, hw),
            0.0,
            tilt,
            (0.0, run / tilt.cos()),
        )?;
        let side_tilt = (mound_h / (mound_r - hw)).atan();
        let side_v = (mound_r - hw) / side_tilt.cos();
        let reach_d = SKIRT_REACH_FT * FT;
        let skirt_tilt = SKIRT_SLOPE.atan();
        let s2 = std::f64::consts::FRAC_1_SQRT_2;
        let mut mound_planes: Vec<(SurfacePlane, Option<&'static str>)> = vec![
            (table, Some("mound_skirt")),
            (front, Some("mound_skirt")),
            (back, Some("mound_skirt")),
            (
                slope_face(
                    "mound_side_3b",
                    (mound_cx, 0.0),
                    (0.0, 1.0),
                    mound_r,
                    4.0,
                    side_tilt,
                    side_v,
                )?,
                None,
            ),
            (
                slope_face(
                    "mound_side_1b",
                    (mound_cx, 0.0),
                    (0.0, -1.0),
                    mound_r,
                    4.0,
                    side_tilt,
                    side_v,
                )?,
                None,
            ),
        ];
        for (k, d) in [(s2, s2), (-s2, s2), (-s2, -s2), (s2, -s2)]
            .into_iter()
            .enumerate()
        {
            mound_planes.push((
                slope_face(
                    &format!("mound_skirt_{k}"),
                    (mound_cx, 0.0),
                    d,
                    reach_d,
                    4.0,
                    skirt_tilt,
                    reach_d * 1.1,
                )?,
                None,
            ));
        }

        let d = venue.pad_distance_ft * FT;
        let pad_h = venue.pad_height_ft * FT;
        let w = PAD_HALF_WIDTH_M;
        let pad = plane(
            "backstop_pad",
            (-d, -w),
            (-d, w),
            0.0,
            std::f64::consts::FRAC_PI_2,
            (0.0, pad_h),
        )?;
        let cap = plane(
            "backstop_pad_cap",
            (-d, -w),
            (-d, w),
            pad_h,
            0.0,
            (0.0, PAD_THICKNESS_M),
        )?;
        let mut faces: Vec<Face> = Vec::new();
        let empty_index = |e: FieldExtent| SpatialIndex::build(&[], &e, 1.0);
        for (p, name_outside) in mound_planes {
            faces.push(Face {
                index: empty_index(p.extent()),
                plane: p,
                material: Material::MoundDirt,
                mound: true,
                name_outside,
                paints: Vec::new(),
                paint_base: 0,
            });
        }
        let mut push_face = |p: SurfacePlane, material: Material| {
            faces.push(Face {
                index: empty_index(p.extent()),
                plane: p,
                material,
                mound: false,
                name_outside: None,
                paints: Vec::new(),
                paint_base: 0,
            });
        };
        push_face(pad, Material::Pad);
        push_face(cap, Material::PadCap);
        if let Some(wall) = venue.wall {
            push_face(
                plane(
                    "backstop_wall",
                    (-d - PAD_THICKNESS_M, -w),
                    (-d - PAD_THICKNESS_M, w),
                    pad_h,
                    std::f64::consts::FRAC_PI_2,
                    (0.0, wall.height_ft * FT),
                )?,
                Material::Wall,
            );
        }
        let sx = -d - STANDS_SETBACK_M;
        let sw = STANDS_HALF_WIDTH_M;
        push_face(
            plane(
                "stands_front",
                (sx, -sw),
                (sx, sw),
                0.0,
                std::f64::consts::FRAC_PI_2,
                (0.0, STANDS_FRONT_M),
            )?,
            Material::StandsFront,
        );
        push_face(
            plane(
                "stands_rake",
                (sx, -sw),
                (sx, sw),
                STANDS_FRONT_M,
                STANDS_RAKE_DEG.to_radians(),
                (0.0, STANDS_RAKE_M),
            )?,
            Material::StandsRake,
        );

        // Ground paint: the sport's ground markings, box lines moved by the
        // venue's offsets.
        let mut paints = Vec::new();
        let mut stripes = Vec::new();
        let offsets_m: Vec<(f64, f64)> = venue
            .box_offsets_in
            .iter()
            .map(|o| (o[0] * IN, o[1] * IN))
            .collect();
        for (k, m) in field.markings.iter().enumerate() {
            if !m.surface.is_ground() {
                continue;
            }
            let shift = box_family(&m.id).map_or((0.0, 0.0), |b| offsets_m[b]);
            let mv = |p: SurfacePoint| SurfacePoint::new(p.x + shift.0, p.y + shift.1);
            let idx = paints.len();
            match &m.geometry {
                MarkingGeometry::Stripe { a, b, width_m } => {
                    if *width_m <= 0.0 {
                        continue;
                    }
                    let (a, b) = (mv(*a), mv(*b));
                    paints.push(stripe_paint(&m.id, PaintSource::Marking(k), a, b, *width_m));
                    stripes.push(StripeMark {
                        id: m.id.clone(),
                        face: None,
                        a,
                        b,
                        width_m: *width_m,
                        paint: idx,
                        wears: box_family(&m.id).is_some(),
                    });
                }
                MarkingGeometry::Polygon { vertices } => {
                    let v: Vec<Xy> = vertices.iter().map(|p| Xy::from_surface(mv(*p))).collect();
                    // The NCAA double first base is coloured (not chalk).
                    let rgb = if m.id.starts_with("first_base_foul") {
                        [0.95, 0.45, 0.12]
                    } else {
                        [1.0; 3]
                    };
                    let layer = if m.id.starts_with("first_base_foul") {
                        PaintLayer::Fill
                    } else {
                        PaintLayer::White
                    };
                    paints.push(Paint::new(
                        m.id.clone(),
                        PaintSource::Marking(k),
                        layer,
                        rgb,
                        vec![PaintPart::new(v, 1.0)],
                    ));
                }
                MarkingGeometry::Arc { .. } => {}
            }
        }
        let ground_paint_count = paints.len();
        let ext = FieldExtent {
            x_min_m: -d - 2.0,
            x_max_m: field.extent.x_max_m,
            y_min_m: field.extent.y_min_m,
            y_max_m: field.extent.y_max_m,
        };
        let ground_index = SpatialIndex::build(&paints, &ext, 1.0);

        // Plane paint: the pitcher's plate (the sport's plane marking on the
        // table), the pad's seams and edge lines, the wall's cap line.
        let face_of = |faces: &[Face], id: &str| faces.iter().position(|f| f.id() == id);
        for (k, m) in field.plane_markings.iter().enumerate() {
            let SurfaceRef::Plane(pid) = &m.surface else {
                continue;
            };
            let Some(fi) = face_of(&faces, pid.as_str()) else {
                continue;
            };
            if let MarkingGeometry::Polygon { vertices } = &m.geometry {
                let b = Bbox::of(
                    &vertices
                        .iter()
                        .map(|p| Xy::from_surface(*p))
                        .collect::<Vec<_>>(),
                );
                // A rectangle: a stripe along its longer side.
                let (a, bb, w) = if b.width() >= b.height() {
                    let y = 0.5 * (b.y0 + b.y1);
                    (
                        SurfacePoint::new(b.x0, y),
                        SurfacePoint::new(b.x1, y),
                        b.height(),
                    )
                } else {
                    let x = 0.5 * (b.x0 + b.x1);
                    (
                        SurfacePoint::new(x, b.y0),
                        SurfacePoint::new(x, b.y1),
                        b.width(),
                    )
                };
                faces[fi]
                    .paints
                    .push(stripe_paint(&m.id, PaintSource::Marking(k), a, bb, w));
                stripes.push(StripeMark {
                    id: m.id.clone(),
                    face: Some(fi),
                    a,
                    b: bb,
                    width_m: w,
                    paint: 0,
                    wears: false,
                });
            }
        }
        if let Some(fi) = face_of(&faces, "backstop_pad") {
            let len = 2.0 * w;
            let seam = venue.seam_ft * FT;
            let seam_w = 1.5 * IN;
            let edge_w = 2.0 * IN;
            let mut marks: Vec<(String, SurfacePoint, SurfacePoint, f64)> = vec![
                (
                    "pad_bottom_line".into(),
                    SurfacePoint::new(0.3, 3.0 * IN),
                    SurfacePoint::new(len - 0.3, 3.0 * IN),
                    edge_w,
                ),
                (
                    "pad_top_line".into(),
                    SurfacePoint::new(0.3, pad_h - 2.0 * IN),
                    SurfacePoint::new(len - 0.3, pad_h - 2.0 * IN),
                    edge_w,
                ),
            ];
            let n = (len / seam).floor() as i64;
            for k in 1..n {
                let u = len / 2.0 + (k - n / 2) as f64 * seam;
                if u > 0.5 && u < len - 0.5 {
                    marks.push((
                        format!("pad_seam#{k}"),
                        SurfacePoint::new(u, 6.0 * IN),
                        SurfacePoint::new(u, pad_h - 5.0 * IN),
                        seam_w,
                    ));
                }
            }
            for (id, a, b, wd) in marks {
                faces[fi]
                    .paints
                    .push(stripe_paint(&id, PaintSource::Dressing, a, b, wd));
                stripes.push(StripeMark {
                    id,
                    face: Some(fi),
                    a,
                    b,
                    width_m: wd,
                    paint: 0,
                    wears: false,
                });
            }
        }
        if let (Some(fi), Some(wall)) = (face_of(&faces, "backstop_wall"), venue.wall) {
            let len = 2.0 * w;
            let h = wall.height_ft * FT;
            let (a, b) = (
                SurfacePoint::new(0.3, h - 2.5 * IN),
                SurfacePoint::new(len - 0.3, h - 2.5 * IN),
            );
            faces[fi].paints.push(stripe_paint(
                "wall_cap_line",
                PaintSource::Dressing,
                a,
                b,
                2.0 * IN,
            ));
            stripes.push(StripeMark {
                id: "wall_cap_line".into(),
                face: Some(fi),
                a,
                b,
                width_m: 2.0 * IN,
                paint: 0,
                wears: false,
            });
        }
        for f in &mut faces {
            f.paint_base = paints.len();
            f.index = SpatialIndex::build(&f.paints, &f.plane.extent(), 0.25);
            paints.extend(f.paints.iter().cloned());
        }
        for s in &mut stripes {
            if let Some(fi) = s.face {
                let f = &faces[fi];
                let local = f.paints.iter().position(|p| p.id == s.id).unwrap_or(0);
                s.paint = f.paint_base + local;
            }
        }

        let (r_home, path_w, arc, behind) = venue.shape.values();
        let regions = Regions {
            home_centre_x: plate_front_x / 2.0,
            home_r: r_home * FT,
            mound_centre_x: mound_cx,
            mound_r,
            path_half_w: 0.5 * path_w * FT,
            base_path,
            arc_r: arc * FT,
            dirt_behind: behind,
        };
        let casters = casters(&venue, d, pad_h);
        let towers = towers(&venue);
        let r = reach_d.max(mound_r) + 0.5;
        let mound_box = (
            [mound_cx - r - 1.5, -r, -0.01],
            [mound_cx + r + 1.5, r, mound_h + 0.01],
        );
        let net = venue.net.then(|| {
            let (x, u0, u1, top) = (-d + 0.3, -6.0, 6.0, pad_h + 7.0);
            vec![[x, u0, 0.0], [x, u1, 0.0], [x, u1, top], [x, u0, top]]
        });
        let box_offsets_m = ["batters_box (+y)", "batters_box (-y)", "catchers_box"]
            .iter()
            .zip(&offsets_m)
            .map(|(n, o)| ((*n).to_owned(), o.0, o.1))
            .collect();
        let _ = CutShape::Round;
        Ok(Park {
            venue,
            sport,
            field,
            paints,
            ground_paint_count,
            ground_index,
            faces,
            stripes,
            regions,
            casters,
            towers,
            mound_box,
            box_offsets_m,
            net,
            plate_front,
        })
    }

    /// The surface plane of face surface id `s` (`None` for the ground and
    /// the sky).
    pub fn face(&self, s: u8) -> Option<&Face> {
        if s == GROUND || s >= MIXED {
            return None;
        }
        self.faces.get(usize::from(s) - 1)
    }

    /// The field point of surface coordinates `uv` on surface `s`.
    pub fn point(&self, s: u8, uv: SurfacePoint) -> FieldPoint {
        match self.face(s) {
            Some(f) => f.plane.point(uv),
            None => FieldPoint::new(uv.x, uv.y, 0.0),
        }
    }

    /// The surface id of a stripe.
    pub fn stripe_surface(&self, s: &StripeMark) -> u8 {
        s.face.map_or(GROUND, |f| (f + 1) as u8)
    }

    /// The `venue.json` geometry block: the true pad face and the
    /// overridden back slope as `SurfacePlane` parameters, the casters,
    /// the towers and the declared net.
    pub fn geometry_json(&self) -> Value {
        let plane_json = |p: &SurfacePlane| {
            json!({
                "id": p.id.as_str(),
                "base_a": [p.base_a.x, p.base_a.y],
                "base_b": [p.base_b.x, p.base_b.y],
                "base_z_m": p.base_z_m,
                "tilt_rad": p.tilt_rad,
                "tilt_deg": p.tilt_rad.to_degrees(),
                "v_min_m": p.v_min_m,
                "v_max_m": p.v_max_m,
            })
        };
        json!({
            "frame": "docs/SPEC.md §21.1 (origin at the back point of home plate, +x toward second base, +y toward third, +z up), metres",
            "faces": self.faces.iter().map(|f| json!({
                "plane": plane_json(&f.plane),
                "material": format!("{:?}", f.material),
                "mound_solid": f.mound,
                "sport_face": f.name_outside.is_some(),
                "outside_extent_is": f.name_outside,
            })).collect::<Vec<_>>(),
            "pad_face": self.faces.iter().find(|f| f.id() == "backstop_pad").map(|f| plane_json(&f.plane)),
            "back_slope_override": self.faces.iter().find(|f| f.id() == "mound_back").map(|f| plane_json(&f.plane)),
            "plate_front": plane_json(&self.plate_front),
            "regions": {
                "home_circle": { "centre_x_m": self.regions.home_centre_x, "radius_m": self.regions.home_r },
                "mound_circle": { "centre_x_m": self.regions.mound_centre_x, "radius_m": self.regions.mound_r },
                "base_path_half_width_m": self.regions.path_half_w,
                "skin_arc_radius_m": self.regions.arc_r,
                "dirt_behind_plate": self.regions.dirt_behind,
            },
            "box_offsets_m": self.box_offsets_m.iter().map(|(n, dx, dy)| json!({ "box": n, "dx_m": dx, "dy_m": dy })).collect::<Vec<_>>(),
            "stripes": self.stripes.iter().map(|s| json!({
                "id": s.id,
                "surface": s.face.map_or("ground", |f| self.faces[f].id()),
                "a": [s.a.x, s.a.y],
                "b": [s.b.x, s.b.y],
                "width_m": s.width_m,
                "wears_in_play": s.wears,
            })).collect::<Vec<_>>(),
            "casters": self.casters.iter().map(Caster::to_json).collect::<Vec<_>>(),
            "towers_m": self.towers,
            "casters_note": "shadow casters are boxes; the towers, wings and press box stand outside every CF and high-home framing and are not drawn, only their shadows; the stands and the backstop are drawn as faces",
            "net": match &self.net {
                Some(c) => json!({ "declared": true, "polygon_m": c, "net_rendered": false, "net_rendered_by": "MB-03b" }),
                None => json!({ "declared": false, "net_rendered": false, "net_rendered_by": "MB-03b" }),
            },
        })
    }
}

/// The shadow casters of a venue: the stands as stepped boxes, the press
/// box, the stands' wings along the lines, the pad and wall
/// structure, and the light towers' poles and heads.
fn casters(v: &Venue, d: f64, pad_h: f64) -> Vec<Caster> {
    let mut out = Vec::new();
    let sx = -d - STANDS_SETBACK_M;
    let rake = STANDS_RAKE_DEG.to_radians();
    let depth = STANDS_RAKE_M * rake.cos();
    let top = STANDS_FRONT_M + STANDS_RAKE_M * rake.sin();
    for k in 0..4 {
        let x0 = sx - depth * f64::from(k) / 4.0;
        let x1 = sx - depth - 3.0;
        let z1 = STANDS_FRONT_M + (top - STANDS_FRONT_M) * f64::from(k + 1) / 4.0;
        out.push(Caster {
            name: format!("stands_step_{k}"),
            centre: [0.5 * (x0 + x1), 0.0, 0.5 * z1],
            half: [0.5 * (x0 - x1), STANDS_HALF_WIDTH_M, 0.5 * z1],
            yaw_rad: 0.0,
        });
    }
    out.push(Caster {
        name: "press_box".into(),
        centre: [sx - depth + 1.0, 0.0, top + 2.0],
        half: [4.5, 9.0, 2.0],
        yaw_rad: 0.0,
    });
    let wall_h = v.wall.map_or(0.0, |w| w.height_ft * FT);
    out.push(Caster {
        name: "backstop".into(),
        centre: [-d - 0.15, 0.0, 0.5 * (pad_h + wall_h)],
        half: [0.15, PAD_HALF_WIDTH_M, 0.5 * (pad_h + wall_h)],
        yaw_rad: 0.0,
    });
    let s2 = std::f64::consts::FRAC_1_SQRT_2;
    for (side, name) in [(1.0, "third"), (-1.0, "first")] {
        // Along the line (1, side) / sqrt 2; outward (-side, 1) / sqrt 2 * side.
        let (ux, uy) = (s2, side * s2);
        let (nx, ny) = (-s2, side * s2);
        // The stands' wings along the lines (outside every CF and
        // high-home framing; no dugouts, which the high-home view would
        // show undrawn).
        let (what, along, out_m, half_along, half_across, h) = ("wing", 45.0, 16.0, 22.0, 6.0, 9.0);
        {
            out.push(Caster {
                name: format!("{what}_{name}"),
                centre: [along * ux + out_m * nx, along * uy + out_m * ny, 0.5 * h],
                half: [half_along, half_across, 0.5 * h],
                yaw_rad: uy.atan2(ux),
            });
        }
    }
    for (k, t) in towers(v).iter().enumerate() {
        out.push(Caster {
            name: format!("tower_{k}_pole"),
            centre: [t[0], t[1], 0.5 * t[2]],
            half: [0.4, 0.4, 0.5 * t[2]],
            yaw_rad: 0.0,
        });
        out.push(Caster {
            name: format!("tower_{k}_head"),
            centre: [t[0], t[1], t[2] + 1.0],
            half: [0.6, 3.0, 1.5],
            yaw_rad: t[1].atan2(t[0]),
        });
    }
    out
}

/// The light towers' head positions: the first `towers` of eight places
/// around the field (home-centred polar angle and radius), heads 27 m up.
pub fn towers(v: &Venue) -> Vec<[f64; 3]> {
    const PLACES: [(f64, f64); 8] = [
        (115.0, 80.0),
        (-115.0, 80.0),
        (70.0, 95.0),
        (-70.0, 95.0),
        (150.0, 66.0),
        (-150.0, 66.0),
        (40.0, 115.0),
        (-40.0, 115.0),
    ];
    PLACES
        .iter()
        .take(v.towers as usize)
        .map(|(a, r)| {
            let t = f64::to_radians(*a);
            [r * t.cos(), r * t.sin(), 27.0]
        })
        .collect()
}

/// A ray's hit on the park.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Hit {
    pub surface: u8,
    pub t: f64,
    pub point: FieldPoint,
    /// Surface coordinates: field `(x, y)` on the ground, `(u, v)` on a face.
    pub uv: (f64, f64),
    /// The face is seen from behind (an occluder only).
    pub back: bool,
}

const MAX_RANGE_M: f64 = 5000.0;

fn slab(o: f64, d: f64, lo: f64, hi: f64, t0: &mut f64, t1: &mut f64) -> bool {
    if d == 0.0 {
        return o >= lo && o <= hi;
    }
    let (a, b) = ((lo - o) / d, (hi - o) / d);
    let (a, b) = if a < b { (a, b) } else { (b, a) };
    *t0 = t0.max(a);
    *t1 = t1.min(b);
    t0 <= t1
}

impl Park {
    /// The nearest surface the ray meets: the ground, the mound solid (from
    /// outside), or a bounded face (from either side; from behind it is an
    /// occluder, `back`).
    pub fn hit(&self, ray: &FieldRay) -> Option<Hit> {
        let o = ray.origin;
        let dir = ray.direction;
        let mut best: Option<Hit> = None;
        if dir.z < 0.0 && o.z > 0.0 {
            let t = -o.z / dir.z;
            if t <= MAX_RANGE_M {
                let p = ray.at(t);
                best = Some(Hit {
                    surface: GROUND,
                    t,
                    point: p,
                    uv: (p.x, p.y),
                    back: false,
                });
            }
        }
        // The mound: a box test, then the polyhedron.
        let (lo, hi) = self.mound_box;
        let (mut t0, mut t1) = (0.0_f64, f64::INFINITY);
        if slab(o.x, dir.x, lo[0], hi[0], &mut t0, &mut t1)
            && slab(o.y, dir.y, lo[1], hi[1], &mut t0, &mut t1)
            && slab(o.z, dir.z, lo[2], hi[2], &mut t0, &mut t1)
            && let Some(h) = self.hit_mound(ray)
            && best.is_none_or(|b| h.t < b.t)
        {
            best = Some(h);
        }
        for (k, f) in self.faces.iter().enumerate() {
            if f.mound {
                continue;
            }
            let n = f.plane.normal();
            let h = f.plane.height_above(o);
            let dn = dir.dot(n);
            if dn == 0.0 || h == 0.0 {
                continue;
            }
            let t = -h / dn;
            if !(t > 0.0 && t <= MAX_RANGE_M) || best.is_some_and(|b| t >= b.t) {
                continue;
            }
            let p = ray.at(t);
            let c = f.plane.coords(p);
            if !f.inside((c.x, c.y), 0.0) {
                continue;
            }
            best = Some(Hit {
                surface: (k + 1) as u8,
                t,
                point: p,
                uv: (c.x, c.y),
                back: h < 0.0,
            });
        }
        best
    }

    /// The mound solid from outside: `None` when the ray misses it.
    fn hit_mound(&self, ray: &FieldRay) -> Option<Hit> {
        let o = ray.origin;
        let dir = ray.direction;
        let mut t_in = 0.0_f64;
        let mut t_out = f64::INFINITY;
        let mut face = None;
        if dir.z < 0.0 {
            t_out = -o.z / dir.z;
        } else if o.z <= 0.0 {
            return None;
        }
        for (k, f) in self.faces.iter().enumerate() {
            if !f.mound {
                continue;
            }
            let n = f.plane.normal();
            let h = f.plane.height_above(o);
            let dn = dir.dot(n);
            if dn == 0.0 {
                if h > 0.0 {
                    return None;
                }
                continue;
            }
            let t = -h / dn;
            if dn < 0.0 {
                if t > t_in {
                    t_in = t;
                    face = Some(k);
                }
            } else if t < t_out {
                t_out = t;
            }
            if t_in > t_out {
                return None;
            }
        }
        let k = face?;
        if !(t_in > 0.0 && t_in <= t_out) {
            return None;
        }
        let p = ray.at(t_in);
        let c = self.faces[k].plane.coords(p);
        Some(Hit {
            surface: (k + 1) as u8,
            t: t_in,
            point: p,
            uv: (c.x, c.y),
            back: false,
        })
    }

    /// The visible normal at a hit (the ground's `+z`; a back hit's is the
    /// face's reversed).
    pub fn normal(&self, h: &Hit) -> FieldVector {
        match self.face(h.surface) {
            Some(f) if h.back => f.plane.normal().scaled(-1.0),
            Some(f) => f.plane.normal(),
            None => FieldVector::new(0.0, 0.0, 1.0),
        }
    }
}
