//! Field-frame logo bounds shared by plate capture and the court T-MATTE gate.

use notele_core::scene::Shape;
use notele_core::sport::{SportDefinition, graphics::GraphicsFile};
use notele_render::image::local_to_field;
use std::path::Path;

pub const DEFAULT_GRAPHICS: &str = "data/graphics/bb-test.toml";

/// Axis-aligned field-frame bounds [x_min, x_max, y_min, y_max], metres.
#[derive(Clone, Debug, PartialEq)]
pub struct RegionRect {
    pub graphic_id: u32,
    pub graphic: [f64; 4],
    pub region: [f64; 4],
}

/// Load areas against the caller's sport, already resolved with its preset
/// and overrides (the same loader as eval logo). Images need not be decoded
/// to resolve geometry. Non-field areas are refused rather than mislocated.
pub fn plate_regions(file: &Path, sport: &SportDefinition) -> Result<Vec<RegionRect>, String> {
    let text = std::fs::read_to_string(file).map_err(|e| format!("{}: {e}", file.display()))?;
    let graphics =
        GraphicsFile::from_toml_str(&file.display().to_string(), &text, sport).map_err(|e| {
            e.errors
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join("\n")
        })?;
    let mut out = Vec::new();
    for g in graphics.graphics() {
        let Shape::Area { vertices, .. } = &g.shape else {
            continue;
        };
        let mut b = [
            f64::INFINITY,
            f64::NEG_INFINITY,
            f64::INFINITY,
            f64::NEG_INFINITY,
        ];
        for v in vertices {
            let p = local_to_field(&g.anchor, *v).ok_or_else(|| {
                format!(
                    "{}: graphic {}: area needs a field anchor",
                    file.display(),
                    g.id.0
                )
            })?;
            b[0] = b[0].min(p.x);
            b[1] = b[1].max(p.x);
            b[2] = b[2].min(p.y);
            b[3] = b[3].max(p.y);
        }
        if !b.iter().all(|v| v.is_finite()) || b[0] >= b[1] || b[2] >= b[3] {
            return Err(format!(
                "{}: graphic {}: area has no finite bounds",
                file.display(),
                g.id.0
            ));
        }
        out.push(RegionRect {
            graphic_id: g.id.0,
            graphic: b,
            region: [b[0] - 0.5, b[1] + 0.5, b[2] - 0.5, b[3] + 0.5],
        });
    }
    if out.is_empty() {
        return Err(format!("{}: no area graphics", file.display()));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::synth;

    #[test]
    fn area_bounds_are_in_the_field_frame_and_bad_graphics_are_refused() {
        let root = crate::workspace::root().unwrap();
        let (_, reference) = synth::resolve_preset_with("bb-ncaa", &[]).unwrap();
        let sport = synth::load_sport(&reference).unwrap();
        let source = root.join(DEFAULT_GRAPHICS);
        let original = plate_regions(&source, &sport).unwrap();
        let text = std::fs::read_to_string(source).unwrap();
        let dir = std::env::temp_dir().join(format!("notele-region-rotate-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("graphics.toml");
        let rotated = text.replace(
            "shape = \"area\"",
            "anchor = { x = \"1 ft\", y = \"2 ft\", heading = \"pi / 2\" }\nshape = \"area\"",
        );
        std::fs::write(&path, &rotated).unwrap();
        let rs = plate_regions(&path, &sport).unwrap();
        for (r, old) in rs.iter().zip(original) {
            let [x0, x1, y0, y1] = old.graphic;
            let expected = [
                0.3048 - y1,
                0.3048 - y0,
                2.0 * 0.3048 + x0,
                2.0 * 0.3048 + x1,
            ];
            for (got, want) in r.graphic.iter().zip(expected) {
                assert!((got - want).abs() < 1e-12);
            }
        }
        std::fs::write(&path, rotated.replace("opacity = 1", "typo = 1")).unwrap();
        assert!(plate_regions(&path, &sport).unwrap_err().contains("typo"));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn regions_follow_each_presets_resolved_params_with_exact_margin() {
        let file = crate::workspace::root().unwrap().join(DEFAULT_GRAPHICS);
        let mut all = Vec::new();
        for (preset, params) in [
            ("bb-ncaa", vec![]),
            ("bb-nfhs", vec![]),
            ("bb-nfhs", vec![("court_length".into(), "74 ft".into())]),
        ] {
            let (_, r) = synth::resolve_preset_with(preset, &params).unwrap();
            let sport = synth::load_sport(&r).unwrap();
            let regions = plate_regions(&file, &sport).unwrap();
            assert_eq!(regions.len(), 2);
            for (r, b) in regions.iter().zip(synth::logo_boxes(&sport)) {
                assert_eq!(r.graphic, [b.0, b.2, b.1, b.3]);
                assert_eq!(r.region, [b.0 - 0.5, b.2 + 0.5, b.1 - 0.5, b.3 + 0.5]);
            }
            assert_eq!(regions[0].graphic_id, 1001);
            all.push(regions);
        }
        assert_ne!(all[1], all[2]);
        assert!(
            plate_regions(
                Path::new("missing-graphics.toml"),
                &synth::load_sport(&synth::resolve_preset_with("bb-ncaa", &[]).unwrap().1).unwrap()
            )
            .is_err()
        );
    }
}
