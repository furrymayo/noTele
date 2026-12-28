//! R23 (rayleigh's R22 item 2, evidence before the declaration): run the
//! real checked lighting fit with hypothetical capture-time station layouts
//! on the R22 tuning rows. Offline experiment, never acceptance, selection
//! or runtime.
//!
//! A layout is a list of rings around the graphic (`offset_m`, `quota`):
//! each ring has 64 stations (D-060 (c) geometry at that offset), the
//! stations are admitted from the empty twin alone (every pixel drawn,
//! colour gate >= 90 %, per-channel plate MAD <= 6 codes), and the ring's
//! quota is chosen with the D-060 (c) nearest-target rule at
//! `j * 64 / quota`, never overlapping an already chosen square (inner rings
//! first). At most 16 patches in total. Layout `prod` is the real plate and
//! its real patch list. Every other layout's plate is a larger plate captured
//! from the same empty twin with the same fixed pose and drawn the way
//! production draws one, so stations beyond the real plate margin have plate
//! texels. The larger region also widens the plate-range colour support,
//! which a real design need not do: that is this experiment's approximation.
use super::*;
use crate::matte::{clip::SynthClip, eval, footprint};
use notele_matte::plate::{MARGIN_M, MAX_PATCHES, PATCH_M, PATCH_TEXTURE_MAD_CODES};

fn ring(g: [f64; 4], d: f64) -> Vec<[f64; 2]> {
    let r = [g[0] - d, g[1] + d, g[2] - d, g[3] + d];
    let (w, h) = (r[1] - r[0], r[3] - r[2]);
    let p = 2.0 * (w + h);
    (0..64)
        .map(|k| {
            let s = p * k as f64 / 64.0;
            if s < w {
                [r[0] + s, r[2]]
            } else if s < w + h {
                [r[1], r[2] + s - w]
            } else if s < 2.0 * w + h {
                [r[1] - (s - w - h), r[3]]
            } else {
                [r[0], r[3] - (s - 2.0 * w - h)]
            }
        })
        .collect()
}

fn overlap(a: [f64; 2], b: [f64; 2]) -> bool {
    (a[0] - b[0]).abs() < PATCH_M && (a[1] - b[1]).abs() < PATCH_M
}

fn mad(v: &[f64]) -> f64 {
    if v.is_empty() {
        return f64::INFINITY;
    }
    let mut s = v.to_vec();
    s.sort_by(f64::total_cmp);
    let m = s[s.len() / 2];
    let mut d: Vec<f64> = s.iter().map(|x| (x - m).abs()).collect();
    d.sort_by(f64::total_cmp);
    d[d.len() / 2]
}

fn layouts() -> Vec<(String, Vec<(f64, usize)>)> {
    let spec = std::env::var("NOTELE_R23_LAYOUTS").unwrap_or_else(|_| {
        "prod;0.25x16;0.45x16;1.0x16;1.5x16;2.0x16;2.5x16;3.0x16;0.25x8,2.5x8;0.25x8,1.5x8;1.5x8,3.0x8;2.0x8,3.0x8;0.25x6,1.5x5,3.0x5".into()
    });
    spec.split(';')
        .map(|l| {
            let rings: Vec<(f64, usize)> = if l == "prod" {
                Vec::new()
            } else {
                l.split(',')
                    .map(|r| {
                        let (o, q) = r.split_once('x').unwrap();
                        (o.parse().unwrap(), q.parse().unwrap())
                    })
                    .collect()
            };
            assert!(rings.iter().map(|r| r.1).sum::<usize>() <= MAX_PATCHES);
            (l.to_owned(), rings)
        })
        .collect()
}

#[test]
#[ignore = "explicit R23 station-layout experiment on R22 tuning rows; not acceptance or selection"]
fn r23_station_layout_experiment() {
    let root = PathBuf::from(std::env::var("NOTELE_R23_ROOT").unwrap());
    let out_path = PathBuf::from(std::env::var("NOTELE_R23_OUT").unwrap());
    let empty_only = std::env::var("NOTELE_R23_EMPTY_ONLY").is_ok();
    let layouts = layouts();
    // The lighting fit reads only d_lo and w_c (reset_sweep_tests.rs): the
    // D-061 grid's 24 pairs, d_hi irrelevant to the fit.
    let pairs: Vec<(f32, f32)> = [8.0f32, 16.0, 24.0, 32.0, 48.0, 64.0]
        .iter()
        .flat_map(|d| [0.5f32, 1.0, 2.0, 4.0].map(|w| (*d, w)))
        .collect();
    let mut rows_out = Vec::new();
    for id in std::env::var("NOTELE_R23_ROWS").unwrap().split(':') {
        let status: Value = serde_json::from_str(
            &std::fs::read_to_string(root.join(format!("status/{id}.json"))).unwrap(),
        )
        .unwrap();
        let shot = status["shot"].as_str().unwrap().to_owned();
        let venue = root.join(format!("venues/{id}/court.toml"));
        let graphics = root.join(format!("graphics/{id}.toml"));
        let mut clip = SynthClip::open(&root.join(format!("played/{id}"))).unwrap();
        let mut twin = SynthClip::open(&root.join(format!("empty/{id}"))).unwrap();
        let evidence = EvidenceSet::open(&venue, Path::new(".")).unwrap();
        let fixed = evidence.fixed_camera_for_shot(&shot).unwrap();
        let vsurface = evidence.venue.surface.clone();
        let preset =
            crate::matte::load_preset(&live::venue_preset(&venue, &evidence).unwrap()).unwrap();
        let params = preset.difference.unwrap();
        let regions = eval::clip_regions(&clip.clip, &graphics).unwrap().unwrap();
        let session = Session::from_venue(&venue, &evidence, &shot, &preset).unwrap();
        assert!(session.matches_regions(&regions));
        assert_eq!(session.regions.len(), 1);
        let g = session.regions[0].plate.region().graphic;
        let base = plate::draw(&session.regions[0].plate, &fixed, &vsurface, 0);
        let (w, h) = (base.width as usize, base.height as usize);
        // Empty twin frame 0: the colour gate for station admission.
        let eraw = {
            let t = twin.truth(0).unwrap();
            let (pic, ok) = twin.read_frame(0, &t).unwrap();
            assert!(ok);
            let f = FrameView::Planar16(PlanarFrame {
                width: pic.width,
                height: pic.height,
                y: &pic.y,
                cb: &pic.cb,
                cr: &pic.cr,
            });
            notele_matte::reference::raw_key(&f, &session.lut)
        };
        let fp = footprint::footprint(&fixed, &vsurface, &clip.extent, 0);
        // Station pixel lists for every ring offset used by any layout.
        let mut offsets: Vec<f64> = layouts
            .iter()
            .flat_map(|l| l.1.iter().map(|r| r.0))
            .collect();
        offsets.sort_by(f64::total_cmp);
        offsets.dedup();
        let centres: Vec<Vec<[f64; 2]>> = offsets.iter().map(|d| ring(g, *d)).collect();
        let mut px: Vec<Vec<Vec<usize>>> = offsets.iter().map(|_| vec![Vec::new(); 64]).collect();
        let max_off = offsets.iter().copied().fold(0.0, f64::max) + PATCH_M;
        for i in 0..w * h {
            if fp.mask[i] == 0 {
                continue;
            }
            let xy = [f64::from(fp.field_xy[i][0]), f64::from(fp.field_xy[i][1])];
            let o = (g[0] - xy[0])
                .max(xy[0] - g[1])
                .max(g[2] - xy[1])
                .max(xy[1] - g[3]);
            if o < 0.0 || o > max_off {
                continue;
            }
            for (ri, d) in offsets.iter().enumerate() {
                if (o - d).abs() > PATCH_M {
                    continue;
                }
                for (k, c) in centres[ri].iter().enumerate() {
                    if (xy[0] - c[0]).abs() <= PATCH_M / 2.0
                        && (xy[1] - c[1]).abs() <= PATCH_M / 2.0
                    {
                        px[ri][k].push(i);
                    }
                }
            }
        }
        // A larger plate captured from the same empty twin with the same
        // fixed pose: the plate colour for stations outside the real region,
        // drawn exactly as production draws a plate. Its graphic is the real
        // graphic grown so its region reaches past the farthest station.
        let grow = max_off + 0.05 - MARGIN_M;
        let big_graphic = [g[0] - grow, g[1] + grow, g[2] - grow, g[3] + grow];
        let mut cap =
            PlateCapture::new(PlateRegion::around(9999, big_graphic).unwrap(), &vsurface).unwrap();
        for n in 0..twin.frames {
            let t = twin.truth(n).unwrap();
            let (pic, _) = twin.read_frame(n, &t).unwrap();
            let f = FrameView::Planar16(PlanarFrame {
                width: pic.width,
                height: pic.height,
                y: &pic.y,
                cb: &pic.cb,
                cr: &pic.cr,
            });
            cap.add_frame(&f, &fixed).unwrap();
        }
        let big = cap
            .finish(
                1,
                PlateSource {
                    clip_sha256: "0".repeat(64),
                    frames: (0..twin.frames).collect(),
                    view: shot.clone(),
                    captured_by: "r23 layout experiment".into(),
                },
            )
            .unwrap();
        let bigview = plate::draw(&big, &fixed, &vsurface, 0);
        // A station is admitted from the empty twin only: every pixel drawn,
        // colour gate on the empty frame, plate texture MAD <= 6 codes.
        let admitted: Vec<Vec<bool>> = (0..offsets.len())
            .map(|ri| {
                (0..64)
                    .map(|k| {
                        let p = &px[ri][k];
                        p.len() >= 16
                            && p.iter().all(|i| bigview.valid[*i] == 1)
                            && p.iter().filter(|i| eraw[**i] >= 0.9).count() * 10 >= p.len() * 9
                            && [&bigview.y, &bigview.cb, &bigview.cr].iter().all(|plane| {
                                mad(&p.iter().map(|i| f64::from(plane[*i])).collect::<Vec<_>>())
                                    <= PATCH_TEXTURE_MAD_CODES
                            })
                    })
                    .collect()
            })
            .collect();
        let mut layouts_out = Vec::new();
        for (name, rings) in &layouts {
            let production = name == "prod";
            // Choose: inner rings first, D-060 (c) rule per ring.
            let mut chosen: Vec<(usize, usize)> = Vec::new(); // (ring index, station)
            for (off, quota) in rings.iter().filter(|_| !production) {
                let ri = offsets.iter().position(|d| d == off).unwrap();
                let mut mine: Vec<usize> = Vec::new();
                for j in 0..*quota {
                    let target = j * 64 / quota;
                    let best = (0..64)
                        .filter(|k| admitted[ri][*k] && !mine.contains(k))
                        .filter(|k| {
                            !chosen
                                .iter()
                                .chain(mine.iter().map(|m| (ri, *m)).collect::<Vec<_>>().iter())
                                .any(|(r2, k2)| overlap(centres[*r2][*k2], centres[ri][*k]))
                        })
                        .min_by_key(|k| {
                            let d = k.abs_diff(target);
                            (d.min(64 - d), *k)
                        });
                    if let Some(k) = best {
                        mine.push(k);
                    }
                }
                chosen.extend(mine.into_iter().map(|k| (ri, k)));
            }
            let mut view = if production {
                base.clone()
            } else {
                bigview.clone()
            };
            if !production {
                view.patch.fill(0);
                for (n, (ri, k)) in chosen.iter().enumerate() {
                    for i in &px[*ri][*k] {
                        view.patch[*i] = (n + 1) as u8;
                    }
                }
            }
            let mut per_clip = Vec::new();
            for (label, c) in [("empty", &mut twin), ("played", &mut clip)] {
                if label == "played" && empty_only {
                    continue;
                }
                let mut frames = Vec::new();
                for n in 0..c.frames {
                    let truth = c.truth(n).unwrap();
                    let (pic, ok) = c.read_frame(n, &truth).unwrap();
                    assert!(ok);
                    let frame = FrameView::Planar16(PlanarFrame {
                        width: pic.width,
                        height: pic.height,
                        y: &pic.y,
                        cb: &pic.cb,
                        cr: &pic.cr,
                    });
                    let raw = notele_matte::reference::raw_key(&frame, &session.lut);
                    let mut by_pair = Vec::new();
                    for (d_lo, w_c) in &pairs {
                        let p = plate::DifferenceParams {
                            d_lo: *d_lo,
                            w_c: *w_c,
                            d_hi: d_lo + 1.0,
                            ..params
                        };
                        let (fit, _) = plate::fit_correction_regions_checked_diagnostic(
                            &frame,
                            &[&view],
                            &raw,
                            &p,
                        )
                        .unwrap();
                        by_pair.push(if fit.correction.is_some() { 1 } else { 0 });
                    }
                    let (fit, d) = plate::fit_correction_regions_checked_diagnostic(
                        &frame,
                        &[&view],
                        &raw,
                        &params,
                    )
                    .unwrap();
                    let reason = if fit.correction.is_some() {
                        "applied"
                    } else if !fit.no_fit_reason.is_empty() {
                        fit.no_fit_reason
                    } else if !fit.unsupported_reason.is_empty() {
                        fit.unsupported_reason
                    } else {
                        d.failure_reason
                    };
                    frames.push(json!({"frame": n, "reason": reason, "used": fit.patches_used,
                        "seen": fit.patches_seen, "truth_light_gain": truth["light_gain"],
                        "applied_by_pair": by_pair,
                        "gain": fit.correction.map(|c| c.gain), "offset": fit.correction.map(|c| c.offset)}));
                }
                per_clip.push(json!({"clip": label, "frames": frames}));
            }
            println!("R23_LAYOUT {id} {name} chosen {}", chosen.len());
            layouts_out.push(json!({"layout": name, "chosen": chosen.len(),
                "chosen_offsets_m": chosen.iter().map(|(ri, _)| offsets[*ri]).collect::<Vec<_>>(),
                "clips": per_clip}));
        }
        rows_out.push(json!({"row": id, "shot": shot, "graphic_m": g, "pairs": pairs,
            "admitted_of_64": offsets.iter().zip(&admitted).map(|(o, a)| json!([o, a.iter().filter(|b| **b).count()])).collect::<Vec<_>>(),
            "layouts": layouts_out}));
    }
    std::fs::write(
        out_path,
        serde_json::to_string_pretty(&json!({
            "scope": "R23 station-layout experiment: real checked fit, hypothetical capture-time layouts; layout plates drawn from a larger plate captured from the same empty twin and pose; prod = the real R22 plate and patches; offline, not acceptance or selection",
            "rows": rows_out,
        }))
        .unwrap()
            + "\n",
    )
    .unwrap();
}
