//! The synthetic venues of `SYN-BSB-VENUES` (card MB-03a; docs/ACCEPTANCE.md
//! §11.1): eight fixed recipes `v01`..`v08` and a mid-range `stand-in`, each
//! a data value recorded whole in its `venue.json`. Across the eight, every
//! varied quantity reaches both ends of its range (unit-tested from this
//! table). Synthetic: no recipe describes a real park; colours have plain
//! names.
//!
//! Everything a venue varies is a venue value, never sport data (docs/PLAN.md
//! MB-02): the CF head, the backstop, the net (declared only: it is drawn by
//! card MB-03b), the wall, the ground's colours and cut shapes, the mowing,
//! the chalk width and how far the box lines sit off the book, the mound's
//! back slope, the light and the park's orientation.

use serde_json::{Value, json};

/// Metres per foot and per inch.
pub const FT: f64 = 0.3048;
pub const IN: f64 = 0.0254;

/// A plain-named colour, gamma-encoded R'G'B' albedo.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Colour {
    pub name: &'static str,
    pub rgb: [f64; 3],
}

impl Colour {
    pub fn to_json(self) -> Value {
        json!({ "name": self.name, "rgb": self.rgb })
    }
}

/// How a venue is lit over its game (docs/ACCEPTANCE.md §11.1).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LightKind {
    /// Sun and sky the whole game; the towers stand but stay off.
    Day,
    /// Under the towers the whole game.
    Night,
    /// Starts in daylight; the sun sets during the game, the sky light
    /// falls over the dusk and the towers come on in one step.
    DayToDusk,
}

impl LightKind {
    pub fn as_str(self) -> &'static str {
        match self {
            LightKind::Day => "day",
            LightKind::Night => "night",
            LightKind::DayToDusk => "day-to-dusk",
        }
    }
}

/// The grass/dirt boundary set (the "cut line" shapes).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CutShape {
    /// A home-plate circle, grass behind it, the infield skin to the arc.
    Round,
    /// A smaller home circle and dirt all the way back to the backstop.
    SkinBack,
    /// A wide home circle and wide base-path cuts, a shorter skin arc.
    Wide,
}

impl CutShape {
    pub fn as_str(self) -> &'static str {
        match self {
            CutShape::Round => "round",
            CutShape::SkinBack => "skin-back",
            CutShape::Wide => "wide",
        }
    }

    /// `(home circle radius ft, base path width ft, skin arc radius ft from
    /// the mound centre, dirt behind the plate)`.
    pub fn values(self) -> (f64, f64, f64, bool) {
        match self {
            CutShape::Round => (13.0, 6.0, 95.0, false),
            CutShape::SkinBack => (12.0, 6.0, 95.0, true),
            CutShape::Wide => (14.5, 8.0, 90.0, false),
        }
    }
}

/// The wall above the pad.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Wall {
    pub height_ft: f64,
    pub colour: Colour,
}

/// One synthetic venue.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Venue {
    pub id: &'static str,
    /// The CF head, horizontally from the mound centre, ft.
    pub cf_distance_ft: f64,
    pub cf_height_ft: f64,
    /// Off the plate-mound axis, ft (`+y`, the third-base side).
    pub cf_offset_ft: f64,
    /// Back point of home plate to the pad's face, ft.
    pub pad_distance_ft: f64,
    pub pad_height_ft: f64,
    pub pad_colour: Colour,
    /// The pad's vertical seams, every this many ft.
    pub seam_ft: f64,
    /// Whether a net hangs in front of the pad (declared; drawn by MB-03b).
    pub net: bool,
    pub wall: Option<Wall>,
    pub dirt: Colour,
    pub grass: Colour,
    pub shape: CutShape,
    /// Mowing stripes: direction in the field frame (degrees from `+x`
    /// toward `+y`) and width, ft.
    pub stripe_angle_deg: f64,
    pub stripe_width_ft: f64,
    /// Chalk width, in (the sport's `line_width` override).
    pub chalk_in: f64,
    /// Box lines off the book, in: `(dx, dy)` of the `+y` batter's box,
    /// the `-y` batter's box and the catcher's box.
    pub box_offsets_in: [[f64; 2]; 3],
    /// The mound's back slope, degrees (the calibrated override of
    /// `mound_back`, SPEC §21.2).
    pub back_slope_deg: f64,
    pub light: LightKind,
    /// Compass bearing of `+x` (home toward centre field), degrees.
    pub orientation_deg: f64,
    /// Local solar time at game time 0 (the pre-game references), hours.
    pub start_solar_h: f64,
    /// Light towers, 4 to 8.
    pub towers: u32,
    /// The procedural texture's seed (fixed per venue, so every clip of a
    /// venue shows the same park).
    pub texture_seed: u64,
}

const NAVY: Colour = Colour {
    name: "navy",
    rgb: [0.10, 0.13, 0.30],
};
const FOREST_PAD: Colour = Colour {
    name: "forest green",
    rgb: [0.09, 0.26, 0.15],
};
const MAROON: Colour = Colour {
    name: "maroon",
    rgb: [0.34, 0.09, 0.13],
};
const CHARCOAL: Colour = Colour {
    name: "charcoal",
    rgb: [0.20, 0.21, 0.22],
};
const ROYAL: Colour = Colour {
    name: "royal blue",
    rgb: [0.12, 0.22, 0.55],
};
const BLACK: Colour = Colour {
    name: "black",
    rgb: [0.07, 0.07, 0.08],
};
const CLAY: Colour = Colour {
    name: "red clay",
    rgb: [0.58, 0.34, 0.24],
};
const TAN: Colour = Colour {
    name: "tan",
    rgb: [0.64, 0.50, 0.36],
};
const BROWN: Colour = Colour {
    name: "brown",
    rgb: [0.47, 0.33, 0.24],
};
const KELLY: Colour = Colour {
    name: "kelly green",
    rgb: [0.22, 0.47, 0.20],
};
const FOREST: Colour = Colour {
    name: "forest green",
    rgb: [0.17, 0.37, 0.17],
};
const OLIVE: Colour = Colour {
    name: "olive green",
    rgb: [0.31, 0.42, 0.18],
};
const BLUE_GREEN: Colour = Colour {
    name: "blue green",
    rgb: [0.17, 0.42, 0.29],
};
const GREY: Colour = Colour {
    name: "grey",
    rgb: [0.46, 0.46, 0.45],
};
const SAND: Colour = Colour {
    name: "sand",
    rgb: [0.62, 0.57, 0.47],
};
const DARK_GREY: Colour = Colour {
    name: "dark grey",
    rgb: [0.27, 0.28, 0.29],
};

/// The eight venues of `SYN-BSB-VENUES`, then the stand-in.
pub const VENUES: [Venue; 9] = [
    Venue {
        id: "v01",
        cf_distance_ft: 340.0,
        cf_height_ft: 15.0,
        cf_offset_ft: 0.0,
        pad_distance_ft: 40.0,
        pad_height_ft: 3.0,
        pad_colour: NAVY,
        seam_ft: 4.0,
        net: false,
        wall: Some(Wall {
            height_ft: 6.0,
            colour: GREY,
        }),
        dirt: CLAY,
        grass: KELLY,
        shape: CutShape::Round,
        stripe_angle_deg: 0.0,
        stripe_width_ft: 15.0,
        chalk_in: 2.0,
        box_offsets_in: [[0.0, 0.0], [0.0, 0.0], [0.0, 0.0]],
        back_slope_deg: 7.0,
        light: LightKind::Day,
        orientation_deg: 70.0,
        start_solar_h: 13.0,
        towers: 4,
        texture_seed: 0x0b51_0001,
    },
    Venue {
        id: "v02",
        cf_distance_ft: 400.0,
        cf_height_ft: 40.0,
        cf_offset_ft: 20.0,
        pad_distance_ft: 65.0,
        pad_height_ft: 10.0,
        pad_colour: FOREST_PAD,
        seam_ft: 6.0,
        net: true,
        wall: None,
        dirt: TAN,
        grass: FOREST,
        shape: CutShape::SkinBack,
        stripe_angle_deg: 45.0,
        stripe_width_ft: 12.0,
        chalk_in: 3.0,
        box_offsets_in: [[3.0, -3.0], [-1.5, 3.0], [2.0, 0.0]],
        back_slope_deg: 11.0,
        light: LightKind::Night,
        orientation_deg: 120.0,
        start_solar_h: 20.5,
        towers: 8,
        texture_seed: 0x0b51_0002,
    },
    Venue {
        id: "v03",
        cf_distance_ft: 360.0,
        cf_height_ft: 25.0,
        cf_offset_ft: 10.0,
        pad_distance_ft: 50.0,
        pad_height_ft: 6.0,
        pad_colour: MAROON,
        seam_ft: 5.0,
        net: true,
        wall: Some(Wall {
            height_ft: 4.0,
            colour: SAND,
        }),
        dirt: BROWN,
        grass: OLIVE,
        shape: CutShape::Wide,
        stripe_angle_deg: 90.0,
        stripe_width_ft: 10.0,
        chalk_in: 2.5,
        box_offsets_in: [[1.5, 1.0], [0.0, -1.0], [-1.0, 1.5]],
        back_slope_deg: 9.0,
        light: LightKind::DayToDusk,
        orientation_deg: 75.0,
        start_solar_h: 15.7,
        towers: 6,
        texture_seed: 0x0b51_0003,
    },
    Venue {
        id: "v04",
        cf_distance_ft: 380.0,
        cf_height_ft: 30.0,
        cf_offset_ft: 5.0,
        pad_distance_ft: 55.0,
        pad_height_ft: 8.0,
        pad_colour: CHARCOAL,
        seam_ft: 4.0,
        net: false,
        wall: None,
        dirt: CLAY,
        grass: BLUE_GREEN,
        shape: CutShape::Round,
        stripe_angle_deg: -45.0,
        stripe_width_ft: 14.0,
        chalk_in: 2.25,
        box_offsets_in: [[-2.0, 1.5], [1.0, 2.5], [0.0, -2.0]],
        back_slope_deg: 8.0,
        light: LightKind::Day,
        orientation_deg: 125.0,
        start_solar_h: 14.0,
        towers: 5,
        texture_seed: 0x0b51_0004,
    },
    Venue {
        id: "v05",
        cf_distance_ft: 350.0,
        cf_height_ft: 20.0,
        cf_offset_ft: 15.0,
        pad_distance_ft: 45.0,
        pad_height_ft: 4.0,
        pad_colour: NAVY,
        seam_ft: 5.0,
        net: false,
        wall: Some(Wall {
            height_ft: 8.0,
            colour: DARK_GREY,
        }),
        dirt: TAN,
        grass: KELLY,
        shape: CutShape::Wide,
        stripe_angle_deg: 30.0,
        stripe_width_ft: 16.0,
        chalk_in: 2.75,
        box_offsets_in: [[0.5, -2.5], [2.0, 0.5], [-3.0, 1.0]],
        back_slope_deg: 10.0,
        light: LightKind::Night,
        orientation_deg: 200.0,
        start_solar_h: 21.0,
        towers: 6,
        texture_seed: 0x0b51_0005,
    },
    Venue {
        id: "v06",
        cf_distance_ft: 390.0,
        cf_height_ft: 35.0,
        cf_offset_ft: 0.0,
        pad_distance_ft: 60.0,
        pad_height_ft: 5.0,
        pad_colour: ROYAL,
        seam_ft: 6.0,
        net: true,
        wall: None,
        dirt: BROWN,
        grass: FOREST,
        shape: CutShape::SkinBack,
        stripe_angle_deg: 0.0,
        stripe_width_ft: 12.0,
        chalk_in: 2.0,
        box_offsets_in: [[2.5, 0.5], [-0.5, -1.5], [1.0, 2.0]],
        back_slope_deg: 11.0,
        light: LightKind::Day,
        orientation_deg: 15.0,
        start_solar_h: 12.5,
        towers: 4,
        texture_seed: 0x0b51_0006,
    },
    Venue {
        id: "v07",
        cf_distance_ft: 370.0,
        cf_height_ft: 18.0,
        cf_offset_ft: 20.0,
        pad_distance_ft: 42.0,
        pad_height_ft: 9.0,
        pad_colour: BLACK,
        seam_ft: 4.5,
        net: false,
        wall: Some(Wall {
            height_ft: 3.0,
            colour: GREY,
        }),
        dirt: CLAY,
        grass: OLIVE,
        shape: CutShape::Round,
        stripe_angle_deg: 60.0,
        stripe_width_ft: 10.0,
        chalk_in: 3.0,
        box_offsets_in: [[-3.0, 3.0], [1.5, -2.0], [0.5, 0.5]],
        back_slope_deg: 7.0,
        light: LightKind::DayToDusk,
        orientation_deg: 100.0,
        start_solar_h: 16.2,
        towers: 7,
        texture_seed: 0x0b51_0007,
    },
    Venue {
        id: "v08",
        cf_distance_ft: 345.0,
        cf_height_ft: 38.0,
        cf_offset_ft: 8.0,
        pad_distance_ft: 63.0,
        pad_height_ft: 7.0,
        pad_colour: FOREST_PAD,
        seam_ft: 5.5,
        net: true,
        wall: Some(Wall {
            height_ft: 5.0,
            colour: SAND,
        }),
        dirt: TAN,
        grass: BLUE_GREEN,
        shape: CutShape::Wide,
        stripe_angle_deg: -30.0,
        stripe_width_ft: 13.0,
        chalk_in: 2.4,
        box_offsets_in: [[1.0, -1.0], [-2.5, 0.0], [0.0, 3.0]],
        back_slope_deg: 9.5,
        light: LightKind::Night,
        orientation_deg: 280.0,
        start_solar_h: 20.0,
        towers: 8,
        texture_seed: 0x0b51_0008,
    },
    Venue {
        id: "stand-in",
        cf_distance_ft: 370.0,
        cf_height_ft: 25.0,
        cf_offset_ft: 10.0,
        pad_distance_ft: 52.0,
        pad_height_ft: 6.0,
        pad_colour: NAVY,
        seam_ft: 5.0,
        net: false,
        wall: Some(Wall {
            height_ft: 5.0,
            colour: GREY,
        }),
        dirt: CLAY,
        grass: KELLY,
        shape: CutShape::Round,
        stripe_angle_deg: 0.0,
        stripe_width_ft: 14.0,
        chalk_in: 2.5,
        box_offsets_in: [[1.0, 0.5], [-1.0, 1.0], [0.5, -0.5]],
        back_slope_deg: 9.0,
        light: LightKind::Day,
        orientation_deg: 60.0,
        start_solar_h: 13.5,
        towers: 6,
        texture_seed: 0x0b51_0009,
    },
];

/// The ids `--venue` takes.
pub fn ids() -> Vec<&'static str> {
    VENUES.iter().map(|v| v.id).collect()
}

/// The venue named `id`.
pub fn by_id(id: &str) -> Result<Venue, String> {
    VENUES
        .iter()
        .find(|v| v.id == id)
        .copied()
        .ok_or_else(|| format!("--venue '{id}' is not one of {}", ids().join(", ")))
}

/// The eight `SYN-BSB-VENUES` venues (not the stand-in).
#[cfg(test)]
pub fn suite_venues() -> impl Iterator<Item = &'static Venue> {
    VENUES.iter().filter(|v| v.id != "stand-in")
}

impl Venue {
    /// Every value, as recorded in `venue.json` and the manifest.
    pub fn to_json(self) -> Value {
        let (r_home, path_w, arc, behind) = self.shape.values();
        json!({
            "id": self.id,
            "label": crate::synth::motion::clip::LABEL,
            "cf_head": {
                "distance_from_mound_ft": self.cf_distance_ft,
                "height_ft": self.cf_height_ft,
                "off_axis_ft": self.cf_offset_ft,
            },
            "pad": {
                "distance_from_plate_ft": self.pad_distance_ft,
                "height_ft": self.pad_height_ft,
                "colour": self.pad_colour.to_json(),
                "seam_spacing_ft": self.seam_ft,
            },
            "net": { "declared": self.net, "net_rendered": false, "net_rendered_by": "MB-03b" },
            "wall_above": self.wall.map(|w| json!({ "height_ft": w.height_ft, "colour": w.colour.to_json() })),
            "dirt": self.dirt.to_json(),
            "grass": self.grass.to_json(),
            "cut_shape": {
                "name": self.shape.as_str(),
                "home_circle_radius_ft": r_home,
                "base_path_width_ft": path_w,
                "skin_arc_radius_ft": arc,
                "dirt_behind_plate": behind,
            },
            "mowing": { "angle_deg": self.stripe_angle_deg, "width_ft": self.stripe_width_ft },
            "chalk_in": self.chalk_in,
            "box_offsets_in": {
                "batters_box_plus_y": self.box_offsets_in[0],
                "batters_box_minus_y": self.box_offsets_in[1],
                "catchers_box": self.box_offsets_in[2],
                "definition": "(dx, dy) inches the box's lines are drawn off the book (the rendered geometry; truth records the realised markings)",
            },
            "back_slope_deg": self.back_slope_deg,
            "light": self.light.as_str(),
            "orientation_deg": self.orientation_deg,
            "start_solar_h": self.start_solar_h,
            "towers": self.towers,
            "texture_seed": self.texture_seed,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reaches(name: &str, values: &[f64], lo: f64, hi: f64) {
        let min = values.iter().copied().fold(f64::INFINITY, f64::min);
        let max = values.iter().copied().fold(f64::NEG_INFINITY, f64::max);
        assert!(
            (min - lo).abs() < 1e-9 && (max - hi).abs() < 1e-9,
            "{name}: {min}..{max}, want {lo}..{hi}"
        );
    }

    fn distinct(values: impl Iterator<Item = &'static str>) -> usize {
        let mut v: Vec<&str> = values.collect();
        v.sort_unstable();
        v.dedup();
        v.len()
    }

    /// ACCEPTANCE §11.1 `SYN-BSB-VENUES`: across the eight venues every
    /// varied quantity reaches both ends of its range.
    #[test]
    fn the_eight_venues_cover_every_range() {
        let vs: Vec<&Venue> = suite_venues().collect();
        assert_eq!(vs.len(), 8);
        let col = |f: fn(&Venue) -> f64| vs.iter().map(|v| f(v)).collect::<Vec<_>>();
        reaches("CF distance", &col(|v| v.cf_distance_ft), 340.0, 400.0);
        reaches("CF height", &col(|v| v.cf_height_ft), 15.0, 40.0);
        reaches("CF off axis", &col(|v| v.cf_offset_ft), 0.0, 20.0);
        reaches("plate to pad", &col(|v| v.pad_distance_ft), 40.0, 65.0);
        reaches("pad height", &col(|v| v.pad_height_ft), 3.0, 10.0);
        reaches("chalk", &col(|v| v.chalk_in), 2.0, 3.0);
        reaches("back slope", &col(|v| v.back_slope_deg), 7.0, 11.0);
        let offsets: Vec<f64> = vs
            .iter()
            .flat_map(|v| v.box_offsets_in.iter().flatten().map(|o| o.abs()))
            .collect();
        reaches("box offsets", &offsets, 0.0, 3.0);
        assert!(distinct(vs.iter().map(|v| v.pad_colour.name)) >= 4);
        assert!(distinct(vs.iter().map(|v| v.dirt.name)) >= 3);
        assert!(distinct(vs.iter().map(|v| v.grass.name)) >= 3);
        assert!(distinct(vs.iter().map(|v| v.shape.as_str())) >= 3);
        assert!(vs.iter().any(|v| v.net) && vs.iter().any(|v| !v.net));
        assert!(vs.iter().any(|v| v.wall.is_some()) && vs.iter().any(|v| v.wall.is_none()));
        let n = |k: LightKind| vs.iter().filter(|v| v.light == k).count();
        assert!(n(LightKind::Day) >= 2, "day venues");
        assert!(n(LightKind::Night) >= 2, "night venues");
        assert!(n(LightKind::DayToDusk) >= 1, "day-to-dusk venues");
        assert!(vs.iter().all(|v| (4..=8).contains(&v.towers)));
        let s = by_id("stand-in").unwrap();
        assert_eq!(s.light, LightKind::Day);
        assert!(!s.net && s.towers > 0);
        assert!(by_id("v09").is_err());
    }
}
