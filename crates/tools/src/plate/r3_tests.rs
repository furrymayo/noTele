//! Round-3 offline diagnosis and tolerance measurements; never runtime state.
use super::*;
use crate::synth::colour::{display_rgb, ycbcr_codes};

fn rgb_frame(frame: &FrameView<'_>, x: usize, y: usize) -> [u8; 3] {
    let c = frame.colour(x, y);
    display_rgb(c[0] as f64, c[1] as f64, c[2] as f64).map(|v| (255.0 * v).round() as u8)
}

#[test]
#[ignore = "explicit tuning-only hotspot input, never acceptance"]
fn r3_painted_player_hotspots() {
    let manifest = input();
    let out = std::path::PathBuf::from(std::env::var("NOTELE_TUNING_OUTPUT").unwrap());
    std::fs::create_dir_all(&out).unwrap();
    let mut reports = Vec::new();
    for row in manifest["rows"].as_array().unwrap() {
        let preset =
            crate::matte::load_preset(Path::new(row["preset_path"].as_str().unwrap())).unwrap();
        let params = preset.difference.unwrap();
        let mut clip = SynthClip::open(Path::new(row["clip"].as_str().unwrap())).unwrap();
        fresh(&clip);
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
        let mut palette = Vec::new();
        for player in clip.clip["shot"]["occluders"].as_array().unwrap() {
            for (label, key) in [("jersey", "body_rgb"), ("skin", "head_rgb")] {
                let a = player[key].as_array().unwrap();
                palette.push((
                    label,
                    ycbcr_codes([
                        a[0].as_f64().unwrap(),
                        a[1].as_f64().unwrap(),
                        a[2].as_f64().unwrap(),
                    ]),
                ));
            }
        }
        let mut masses = [0.0_f64; 7]; // all, edge, body, nearest skin, nearest jersey, reflection-adjacent, unplated
        let mut f_total = 0u64;
        let mut worst = -1.0;
        let mut worst_frame = 0;
        let mut worst_pixels = Vec::new();
        let mut ppm = Vec::new();
        for n in 0..clip.frames {
            let truth = clip.truth(n).unwrap();
            let cam = clip.camera(&truth).unwrap();
            let (pic, ok) = clip.read_frame(n, &truth).unwrap();
            assert!(ok);
            let frame = FrameView::Planar16(PlanarFrame {
                width: pic.width,
                height: pic.height,
                y: &pic.y,
                cb: &pic.cb,
                cr: &pic.cr,
            });
            let plate = session.prepare(&pic, &cam, &clip.surface).unwrap();
            let k = notele_matte::plate::key_frame(
                &frame,
                &session.lut,
                &plate,
                notele_matte::plate::Correction::IDENTITY,
                &params,
            )
            .unwrap();
            let colour = notele_matte::reference::raw_key(&frame, &session.lut);
            let fp = footprint::footprint_regions(&cam, &clip.surface, &clip.extent, Some(&rs), 0);
            let m = clip.matte(n).unwrap();
            let r = clip.reflection(n).unwrap();
            let w = pic.width as usize;
            let h = pic.height as usize;
            let mut painted = Vec::new();
            let mut mass = 0.0;
            let mut f_count = 0;
            for i in 0..k.len() {
                if fp.mask[i] == 0 {
                    continue;
                }
                f_count += 1;
                let weight = f64::from(m[i]) * f64::from(k[i]) / (65535.0 * 65535.0);
                if weight == 0.0 {
                    continue;
                }
                mass += weight;
                masses[0] += weight;
                if plate.valid[i] == 0 {
                    masses[6] += weight;
                }
                let x = i % w;
                let y = i / w;
                let edge = m[i] < 62258
                    || [
                        (x.saturating_sub(1), y),
                        ((x + 1).min(w - 1), y),
                        (x, y.saturating_sub(1)),
                        (x, (y + 1).min(h - 1)),
                    ]
                    .iter()
                    .any(|(a, b)| m[b * w + a] == 0);
                masses[if edge { 1 } else { 2 }] += weight;
                let c = frame.colour(x, y);
                if let Some((label, _)) = palette.iter().min_by(|a, b| {
                    let d = |p: &[f64; 3]| {
                        (0..3)
                            .map(|ch| (f64::from(c[ch]) - p[ch]).powi(2))
                            .sum::<f64>()
                    };
                    d(&a.1).total_cmp(&d(&b.1))
                }) {
                    masses[if *label == "skin" { 3 } else { 4 }] += weight;
                }
                let adjacent = (y.saturating_sub(3)..=(y + 3).min(h - 1)).any(|yy| {
                    (x.saturating_sub(3)..=(x + 3).min(w - 1)).any(|xx| r[yy * w + xx] > 0)
                });
                if adjacent {
                    masses[5] += weight;
                }
                painted.push((weight, i, c, colour[i], edge, adjacent));
            }
            f_total += f_count;
            let p = mass / f_count.max(1) as f64;
            if p > worst {
                worst = p;
                worst_frame = n;
                painted.sort_by(|a, b| b.0.total_cmp(&a.0));
                worst_pixels=painted.iter().take(20).map(|(weight,i,c,col,edge,adj)|json!({"x":i%w,"y":i/w,"m":m[*i],"k":k[*i],"mass":weight,"frame_ycbcr":c,"plate_ycbcr":[plate.y[*i],plate.cb[*i],plate.cr[*i]],"plate_valid":plate.valid[*i],"colour_raw":col,"edge":edge,"reflection_adjacent":adj})).collect::<Vec<_>>();
                let (cx, cy) = painted
                    .first()
                    .map(|p| (p.1 % w, p.1 / w))
                    .unwrap_or((w / 2, h / 2));
                let x0 = cx.saturating_sub(320).min(w.saturating_sub(640));
                let y0 = cy.saturating_sub(180).min(h.saturating_sub(360));
                let tw = 640usize;
                let th = 360usize;
                ppm = format!("P6\n{} {}\n255\n", tw * 4, th).into_bytes();
                for yy in 0..th {
                    for panel in 0..4 {
                        for xx in 0..tw {
                            let x = (x0 + xx).min(w - 1);
                            let y = (y0 + yy).min(h - 1);
                            let i = y * w + x;
                            let pixel = match panel {
                                0 => display_rgb(
                                    plate.y[i] as f64,
                                    plate.cb[i] as f64,
                                    plate.cr[i] as f64,
                                )
                                .map(|v| (v * 255.0).round() as u8),
                                1 => rgb_frame(&frame, x, y),
                                2 => {
                                    let q = (f64::from(k[i]) * 255.0 / 65535.0).round() as u8;
                                    [q; 3]
                                }
                                _ => {
                                    let (a, _) = super::r3_contact_tests::contact_error_weights(
                                        m[i],
                                        k[i],
                                        fp.mask[i] != 0,
                                    );
                                    let mut c = rgb_frame(&frame, x, y);
                                    if a > 0.0 {
                                        c = [255, (255.0 * (1.0 - a)).round() as u8, 0];
                                    }
                                    c
                                }
                            };
                            ppm.extend_from_slice(&pixel);
                        }
                    }
                }
            }
        }
        let name = std::path::Path::new(row["clip"].as_str().unwrap())
            .file_name()
            .unwrap()
            .to_str()
            .unwrap();
        std::fs::write(out.join(format!("{name}.ppm")), ppm).unwrap();
        reports.push(json!({"clip":row["clip"],"seed":clip.clip["seed"],"P":masses[0]/f_total.max(1) as f64,"F":f_total,"paint_mass_labels":["all","edge","body","nearest_skin","nearest_jersey","reflection_adjacent","unplated"],"paint_mass":masses,"worst_frame":worst_frame,"worst_frame_P":worst,"pixels":worst_pixels,"panels":["corrected_plate","frame","matte","painted_player_heat"],"classification_note":"nearest solid truth material colour, not a new segmentation oracle"}));
    }
    std::fs::write(
        out.join("hotspots.json"),
        serde_json::to_string_pretty(&reports).unwrap(),
    )
    .unwrap();
}
