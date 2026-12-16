//! Post-freeze contact-only rendering; never used for tuning or acceptance metrics.
use super::*;
use crate::synth::colour::display_rgb;

pub(super) fn contact_error_weights(m: u16, k: u16, inside: bool) -> (f64, f64) {
    if !inside {
        return (0.0, 0.0);
    }
    let p = f64::from(m) / 65535.0;
    let k = f64::from(k) / 65535.0;
    (p * k, (1.0 - p) * (1.0 - k))
}

#[test]
fn contact_overlay_never_labels_outside_footprint_as_error() {
    assert_eq!(contact_error_weights(0, 0, false), (0.0, 0.0));
    assert_eq!(contact_error_weights(65535, 65535, false), (0.0, 0.0));
    assert_eq!(contact_error_weights(0, 0, true), (0.0, 1.0));
    assert_eq!(contact_error_weights(65535, 65535, true), (1.0, 0.0));
}

#[test]
#[ignore = "explicit rev3 GLOSS contact inputs, only after pushed freeze and acceptance"]
fn r3_gloss_contact_frames() {
    let manifest = input();
    let out = PathBuf::from(std::env::var("NOTELE_TUNING_OUTPUT").unwrap());
    let mut panels = Vec::new();
    let mut facts = Vec::new();
    for row in manifest["rows"].as_array().unwrap() {
        let preset =
            crate::matte::load_preset(Path::new(row["preset_path"].as_str().unwrap())).unwrap();
        assert_eq!(preset.revision, 3);
        let params = preset.difference.unwrap();
        let mut keyer =
            crate::matte::GpuKeyer::new(notele_render::GpuContext::new().unwrap(), preset.clone());
        let mut clip = SynthClip::open(Path::new(row["clip"].as_str().unwrap())).unwrap();
        let rs = eval::clip_regions(
            &clip.clip,
            &crate::workspace::root()
                .unwrap()
                .join("data/graphics/bb-test.toml"),
        )
        .unwrap()
        .unwrap();
        let mut session =
            Session::from_dir(Path::new(row["plates"].as_str().unwrap()), &rs, &preset).unwrap();
        let mut used = 0;
        let mut last = None;
        for n in 0..clip.frames {
            if used >= 3 || facts.len() >= 12 {
                break;
            }
            let truth = clip.truth(n).unwrap();
            let cam = clip.camera(&truth).unwrap();
            let (pic, ok) = clip.read_frame(n, &truth).unwrap();
            assert!(ok);
            let plate = session.prepare(&pic, &cam, &clip.surface).unwrap();
            if last.is_some_and(|f| n - f < 8) {
                continue;
            }
            let fp = footprint::footprint_regions(&cam, &clip.surface, &clip.extent, Some(&rs), 0);
            let m = clip.matte(n).unwrap();
            let r = clip.reflection(n).unwrap();
            let mut player_logo = 0_u64;
            let mut reflection_logo = 0.0;
            for (i, inside) in fp.mask.iter().enumerate() {
                if *inside == 0 {
                    continue;
                }
                let [x, y] = fp.field_xy[i].map(f64::from);
                if !rs.iter().any(|r| {
                    (r.graphic[0]..=r.graphic[1]).contains(&x)
                        && (r.graphic[2]..=r.graphic[3]).contains(&y)
                }) {
                    continue;
                }
                player_logo += u64::from(m[i] > 0);
                if m[i] == 0 {
                    reflection_logo += f64::from(r[i]) / 65535.0;
                }
            }
            if player_logo == 0 || reflection_logo == 0.0 {
                continue;
            }
            let keyed = keyer
                .key_with_plate(&pic, Some(&fp.mask), u64::from(n), &plate, &params)
                .unwrap();
            let frame = FrameView::Planar16(PlanarFrame {
                width: pic.width,
                height: pic.height,
                y: &pic.y,
                cb: &pic.cb,
                cr: &pic.cr,
            });
            let mut bytes = Vec::with_capacity(2560 * 360 * 3);
            for y in 0..360 {
                for panel in 0..4 {
                    for x in 0..640 {
                        let xx = x * pic.width as usize / 640;
                        let yy = y * pic.height as usize / 360;
                        let i = yy * pic.width as usize + xx;
                        let rgb = |c: [f64; 3]| {
                            display_rgb(c[0], c[1], c[2]).map(|v| (255.0 * v).round() as u8)
                        };
                        let c = frame.colour(xx, yy);
                        let base = rgb(c.map(f64::from));
                        let pixel = match panel {
                            0 => rgb([
                                f64::from(plate.y[i]),
                                f64::from(plate.cb[i]),
                                f64::from(plate.cr[i]),
                            ]),
                            1 => base,
                            2 => {
                                let v = (f64::from(keyed.matte[i]) * 255.0 / 65535.0).round() as u8;
                                [v; 3]
                            }
                            _ => {
                                let (painted, hole) =
                                    contact_error_weights(m[i], keyed.matte[i], fp.mask[i] != 0);
                                [
                                    (f64::from(base[0]) * 0.45 + 255.0 * painted * 0.55).round()
                                        as u8,
                                    (f64::from(base[1]) * 0.45).round() as u8,
                                    (f64::from(base[2]) * 0.45 + 255.0 * hole * 0.55).round() as u8,
                                ]
                            }
                        };
                        bytes.extend_from_slice(&pixel);
                    }
                }
            }
            panels.push(bytes);
            facts.push(json!({"clip":row["clip"],"frame":n,"player_logo_px":player_logo,"reflection_logo_weight":reflection_logo,"panels":["corrected_plate","frame","matte","paint_red_all_holes_blue_overlay"],"preset_sha256":crate::fileio::sha256(Path::new(row["preset_path"].as_str().unwrap())).unwrap()}));
            used += 1;
            last = Some(n);
        }
    }
    assert!(
        (6..=12).contains(&facts.len()),
        "only {} supported contact rows",
        facts.len()
    );
    let mut ppm = format!("P6\n2560 {}\n255\n", 360 * facts.len()).into_bytes();
    for bytes in panels {
        ppm.extend(bytes);
    }
    std::fs::write(out.with_extension("ppm"), ppm).unwrap();
    std::fs::write(
        out.with_extension("json"),
        serde_json::to_string_pretty(&facts).unwrap(),
    )
    .unwrap();
}
