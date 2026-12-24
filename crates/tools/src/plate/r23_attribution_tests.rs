//! R23 (rayleigh's R22 item 1): patch-level occlusion attribution on the
//! tuning rows that hold the lighting fit under a 32-player crowd over the
//! first-use graphic. Offline diagnostic, never acceptance or selection.
//!
//! Per frame, the same checked fit `eval matte` runs (venue fixed pose,
//! rev3 preset, the row's own plates) with its diagnostic twin; per sensor
//! patch the truth coverage by player bodies (matte > 0), reflections
//! (reflection mask > 0, and >= 0.25) and contact shadows (shadow factor
//! below 0.995, from the truth foot positions and the clip's own shadow
//! parameters), plus where the patch sits relative to the graphic.
//!
//! It also surveys the floor around the graphic (truth only): 0.10 m tiles
//! out to 4 m from the graphic edge, and hypothetical D-060 rings at other
//! offsets, so the station-layout decision rests on measured coverage. The
//! floor admissibility of a surveyed square (colour gate, texture) is taken
//! from the empty twin's frame 0, an approximation of the plate's own test
//! (the plate is a low-passed texel average; the frame is single pixels).
use super::*;
use crate::matte::{clip::SynthClip, eval, footprint};
use notele_matte::plate::{PATCH_M, PATCH_TEXTURE_MAD_CODES};

const SURVEY_M: f64 = 4.0;
const TILE_M: f64 = 0.10;
const SHADOW_EPS: f64 = 0.005;
const STRONG_REFLECTION: u16 = 16384; // 0.25 of full scale
const RING_OFFSETS_M: [f64; 13] = [
    0.05, 0.15, 0.25, 0.35, 0.45, 0.75, 1.0, 1.25, 1.5, 2.0, 2.5, 3.0, 3.5,
];
const BANDS_M: [f64; 8] = [0.0, 0.5, 1.0, 1.5, 2.0, 2.5, 3.0, 4.0];

#[derive(Clone, Copy, Default)]
struct Cover {
    n: u32,
    player: u32,
    reflection: u32,
    strong_reflection: u32,
    shadow: u32,
}
impl Cover {
    fn clean(&self) -> bool {
        self.player == 0 && self.reflection == 0 && self.shadow == 0
    }
    fn json(&self) -> Value {
        json!({"pixels": self.n, "player_px": self.player, "reflection_px": self.reflection,
               "strong_reflection_px": self.strong_reflection, "shadow_px": self.shadow})
    }
}

/// Chebyshev distance of a point outside the graphic rectangle (negative inside).
fn outside(g: [f64; 4], p: [f64; 2]) -> f64 {
    let dx = (g[0] - p[0]).max(p[0] - g[1]);
    let dy = (g[2] - p[1]).max(p[1] - g[3]);
    dx.max(dy)
}

/// D-060 ring geometry at offset `d` outside the graphic: 64 stations.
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

/// The D-060 (c) choice applied to admitted stations of a hypothetical ring.
fn choose16(admitted: &[bool], centres: &[[f64; 2]]) -> Vec<usize> {
    let mut chosen: Vec<usize> = Vec::new();
    for j in 0..16 {
        let target = j * 4;
        let best = (0..64)
            .filter(|k| admitted[*k])
            .filter(|k| {
                !chosen.iter().any(|c| {
                    *c == *k
                        || ((centres[*c][0] - centres[*k][0]).abs() < PATCH_M
                            && (centres[*c][1] - centres[*k][1]).abs() < PATCH_M)
                })
            })
            .min_by_key(|k| {
                let d = k.abs_diff(target);
                (d.min(64 - d), *k)
            });
        if let Some(k) = best {
            chosen.push(k);
        }
    }
    chosen.sort_unstable();
    chosen
}

fn mad(v: &mut [f64]) -> f64 {
    if v.is_empty() {
        return f64::INFINITY;
    }
    v.sort_by(f64::total_cmp);
    let m = v[v.len() / 2];
    for x in v.iter_mut() {
        *x = (*x - m).abs();
    }
    v.sort_by(f64::total_cmp);
    v[v.len() / 2]
}

#[test]
#[ignore = "explicit R23 patch occlusion attribution on R22 tuning rows; not acceptance or selection"]
fn r23_held_row_patch_attribution() {
    let root = PathBuf::from(std::env::var("NOTELE_R23_ROOT").unwrap());
    let out_path = PathBuf::from(std::env::var("NOTELE_R23_OUT").unwrap());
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
        let drawn: Vec<_> = session
            .regions
            .iter()
            .map(|r| plate::draw(&r.plate, &fixed, &vsurface, 0))
            .collect();
        let views: Vec<_> = drawn.iter().collect();
        // One graphic per reset row (D-061 (c)).
        assert_eq!(session.regions.len(), 1);
        let g = session.regions[0].plate.region().graphic;
        let patches: Vec<_> = session.regions[0].plate.patches().to_vec();
        let shadow = &clip.clip["shadow"];
        let (sh_on, sh_r, sh_d) = (
            shadow["enabled"].as_bool().unwrap(),
            shadow["contact_radius_m"].as_f64().unwrap(),
            shadow["contact_darkening"].as_f64().unwrap(),
        );
        // Survey grid over graphic +- SURVEY_M.
        let (gx0, gy0) = (g[0] - SURVEY_M, g[2] - SURVEY_M);
        let nx = ((g[1] - g[0] + 2.0 * SURVEY_M) / TILE_M).round() as usize;
        let ny = ((g[3] - g[2] + 2.0 * SURVEY_M) / TILE_M).round() as usize;
        let tile_of = |xy: [f64; 2]| -> Option<usize> {
            let (i, j) = ((xy[0] - gx0) / TILE_M, (xy[1] - gy0) / TILE_M);
            (i >= 0.0 && j >= 0.0 && (i as usize) < nx && (j as usize) < ny)
                .then(|| j as usize * nx + i as usize)
        };
        let tile_centre = |t: usize| {
            [
                gx0 + ((t % nx) as f64 + 0.5) * TILE_M,
                gy0 + ((t / nx) as f64 + 0.5) * TILE_M,
            ]
        };
        // Hypothetical ring stations, each a 0.10 m square.
        let rings: Vec<Vec<[f64; 2]>> = RING_OFFSETS_M.iter().map(|d| ring(g, *d)).collect();
        let station_hit = |xy: [f64; 2]| -> Vec<(usize, usize)> {
            let mut hits = Vec::new();
            for (ri, st) in rings.iter().enumerate() {
                if (outside(g, xy) - RING_OFFSETS_M[ri]).abs() > PATCH_M {
                    continue;
                }
                for (k, c) in st.iter().enumerate() {
                    if (xy[0] - c[0]).abs() <= PATCH_M / 2.0
                        && (xy[1] - c[1]).abs() <= PATCH_M / 2.0
                    {
                        hits.push((ri, k));
                    }
                }
            }
            hits
        };
        // Floor admissibility from the empty twin's frame 0.
        let et = twin.truth(0).unwrap();
        let ecam = twin.camera(&et).unwrap();
        let (epic, ok) = twin.read_frame(0, &et).unwrap();
        assert!(ok);
        let ef = FrameView::Planar16(PlanarFrame {
            width: epic.width,
            height: epic.height,
            y: &epic.y,
            cb: &epic.cb,
            cr: &epic.cr,
        });
        let eraw = notele_matte::reference::raw_key(&ef, &session.lut);
        let efp = footprint::footprint(&ecam, &twin.surface, &twin.extent, 0);
        let w = epic.width as usize;
        let mut tile_vals: Vec<[Vec<f64>; 3]> = (0..nx * ny).map(|_| Default::default()).collect();
        let mut tile_paint = vec![0u32; nx * ny];
        let mut st_vals: Vec<Vec<[Vec<f64>; 3]>> = rings
            .iter()
            .map(|r| r.iter().map(|_| Default::default()).collect())
            .collect();
        let mut st_paint: Vec<Vec<u32>> = rings.iter().map(|r| vec![0; r.len()]).collect();
        for (i, xy) in efp.field_xy.iter().enumerate() {
            if efp.mask[i] == 0 {
                continue;
            }
            let xy = [f64::from(xy[0]), f64::from(xy[1])];
            let c = ef.colour(i % w, i / w);
            let paint = u32::from(eraw[i] >= 0.9);
            if let Some(t) = tile_of(xy) {
                for ch in 0..3 {
                    tile_vals[t][ch].push(f64::from(c[ch]));
                }
                tile_paint[t] += paint;
            }
            for (ri, k) in station_hit(xy) {
                for ch in 0..3 {
                    st_vals[ri][k][ch].push(f64::from(c[ch]));
                }
                st_paint[ri][k] += paint;
            }
        }
        let admissible = |vals: &mut [Vec<f64>; 3], paint: u32| -> (bool, f64) {
            let n = vals[0].len();
            let worst = vals.iter_mut().map(|v| mad(v)).fold(0.0_f64, f64::max);
            (
                n >= 16 && paint as usize * 10 >= n * 9 && worst <= PATCH_TEXTURE_MAD_CODES,
                worst,
            )
        };
        let tile_empty_y: Vec<f64> = tile_vals
            .iter_mut()
            .map(|v| {
                let y = &mut v[0];
                if y.is_empty() {
                    return f64::NAN;
                }
                y.sort_by(f64::total_cmp);
                y[y.len() / 2]
            })
            .collect();
        let tile_ok: Vec<bool> = (0..nx * ny)
            .map(|t| admissible(&mut tile_vals[t], tile_paint[t]).0)
            .collect();
        let adm_tiles: Vec<usize> = (0..nx * ny).filter(|t| tile_ok[*t]).collect();
        let st_ok: Vec<Vec<bool>> = (0..rings.len())
            .map(|ri| {
                (0..64)
                    .map(|k| admissible(&mut st_vals[ri][k], st_paint[ri][k]).0)
                    .collect()
            })
            .collect();
        drop(tile_vals);
        drop(st_vals);
        let st_chosen: Vec<Vec<usize>> = rings
            .iter()
            .zip(&st_ok)
            .map(|(r, ok)| choose16(ok, r))
            .collect();
        let mut frames = Vec::new();
        let mut reasons: std::collections::BTreeMap<String, u32> = Default::default();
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
            let raw = notele_matte::reference::raw_key(&frame, &session.lut);
            let (fit, d) =
                plate::fit_correction_regions_checked_diagnostic(&frame, &views, &raw, &params)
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
            *reasons.entry(reason.to_owned()).or_default() += 1;
            let m = clip.matte(n).unwrap();
            let r = clip.reflection(n).unwrap();
            let fp = footprint::footprint(&cam, &clip.surface, &clip.extent, 0);
            let feet: Vec<[f64; 2]> = truth["occluders"]
                .as_array()
                .unwrap()
                .iter()
                .map(|o| {
                    [
                        o["base"]["x_m"].as_f64().unwrap(),
                        o["base"]["y_m"].as_f64().unwrap(),
                    ]
                })
                .collect();
            let shadowed = |xy: [f64; 2]| -> bool {
                if !sh_on {
                    return false;
                }
                let mut f = 1.0;
                for p in &feet {
                    let dd = (xy[0] - p[0]).hypot(xy[1] - p[1]);
                    if dd < 3.0 * sh_r {
                        f *= 1.0 - sh_d * (-(dd * dd) / (sh_r * sh_r)).exp();
                    }
                }
                f < 1.0 - SHADOW_EPS
            };
            let mut patch_cover = vec![Cover::default(); patches.len()];
            let mut tiles = vec![Cover::default(); nx * ny];
            let mut tile_y: Vec<Vec<f64>> = vec![Vec::new(); nx * ny];
            let mut stations: Vec<Vec<Cover>> = rings
                .iter()
                .map(|r| vec![Cover::default(); r.len()])
                .collect();
            for i in 0..fp.mask.len() {
                if fp.mask[i] == 0 {
                    continue;
                }
                let xy = [f64::from(fp.field_xy[i][0]), f64::from(fp.field_xy[i][1])];
                let add = |c: &mut Cover, sh: bool| {
                    c.n += 1;
                    c.player += u32::from(m[i] > 0);
                    c.reflection += u32::from(m[i] == 0 && r[i] > 0);
                    c.strong_reflection += u32::from(m[i] == 0 && r[i] >= STRONG_REFLECTION);
                    c.shadow += u32::from(m[i] == 0 && sh);
                };
                let in_tile = tile_of(xy);
                let hits = station_hit(xy);
                // Patch membership as drawn (fixed pose) for the actual patches.
                let pk = usize::from(drawn[0].patch[i]);
                if in_tile.is_none() && hits.is_empty() && pk == 0 {
                    continue;
                }
                let sh = shadowed(xy);
                if pk > 0 {
                    add(&mut patch_cover[pk - 1], sh);
                }
                if let Some(t) = in_tile {
                    add(&mut tiles[t], sh);
                    if tile_ok[t] {
                        tile_y[t].push(f64::from(frame.colour(i % w, i / w)[0]));
                    }
                }
                for (ri, k) in hits {
                    add(&mut stations[ri][k], sh);
                }
            }
            // Per admissible tile: truth class and the frame-vs-empty median Y.
            let mut tile_class = Vec::with_capacity(adm_tiles.len());
            let mut tile_dy = Vec::with_capacity(adm_tiles.len());
            for t in &adm_tiles {
                let c = tiles[*t];
                let class = if c.n < 16 {
                    -1
                } else if c.player > 0 {
                    1
                } else if c.reflection > 0 && c.shadow > 0 {
                    3
                } else if c.reflection > 0 {
                    2
                } else if c.shadow > 0 {
                    4
                } else {
                    0
                };
                tile_class.push(class);
                let v = &mut tile_y[*t];
                if c.n < 16 || v.is_empty() {
                    tile_dy.push(Value::Null);
                } else {
                    v.sort_by(f64::total_cmp);
                    tile_dy.push(json!(
                        ((v[v.len() / 2] - tile_empty_y[*t]) * 10.0).round() / 10.0
                    ));
                }
            }
            let patch_json: Vec<_> = d
                .patches
                .iter()
                .filter(|p| p.region == 0 && p.patch <= patches.len())
                .map(|p| {
                    let s = &patches[p.patch - 1];
                    let c = patch_cover[p.patch - 1];
                    let side = {
                        let (cx, cy) = (s.centre[0], s.centre[1]);
                        if cy < g[2] {
                            "camera_side"
                        } else if cy > g[3] {
                            "far_side"
                        } else if cx < g[0] {
                            "low_x_side"
                        } else if cx > g[1] {
                            "high_x_side"
                        } else {
                            "inside"
                        }
                    };
                    let class = if c.n == 0 {
                        "not_in_view"
                    } else if c.player > 0 {
                        "player"
                    } else if c.reflection > 0 && c.shadow > 0 {
                        "reflection_and_shadow"
                    } else if c.reflection > 0 {
                        "reflection"
                    } else if c.shadow > 0 {
                        "shadow"
                    } else {
                        "clean"
                    };
                    let nearest_foot = feet
                        .iter()
                        .map(|f| (f[0] - s.centre[0]).hypot(f[1] - s.centre[1]))
                        .fold(f64::INFINITY, f64::min);
                    json!({"patch": p.patch, "centre_m": s.centre, "side": side,
                           "outside_graphic_m": outside(g, s.centre), "nearest_foot_m": nearest_foot,
                           "fit_reason": p.reason, "truth_class": class, "cover": c.json(),
                           "residual_codes": p.residual_codes, "consensus_budget_codes": p.consensus_budget_codes,
                           "frame_minus_plate_median_codes": [p.frame_median[0]-p.plate_median[0], p.frame_median[1]-p.plate_median[1], p.frame_median[2]-p.plate_median[2]]})
                })
                .collect();
            // Bands: admissible in-view tiles and the clean ones.
            let mut band = vec![[0u32; 2]; BANDS_M.len()];
            for (t, c) in tiles.iter().enumerate() {
                if c.n < 16 || !tile_ok[t] {
                    continue;
                }
                let o = outside(g, tile_centre(t));
                let b = if o < 0.0 {
                    0
                } else {
                    BANDS_M
                        .iter()
                        .position(|e| o <= *e)
                        .unwrap_or(BANDS_M.len() - 1)
                };
                band[b][0] += 1;
                band[b][1] += u32::from(c.clean());
            }
            let ring_json: Vec<_> = RING_OFFSETS_M
                .iter()
                .enumerate()
                .map(|(ri, off)| {
                    let ch = &st_chosen[ri];
                    let in_view = ch.iter().filter(|k| stations[ri][**k].n >= 16).count();
                    let clean = ch
                        .iter()
                        .filter(|k| stations[ri][**k].n >= 16 && stations[ri][**k].clean())
                        .count();
                    let clean_any = (0..64)
                        .filter(|k| {
                            st_ok[ri][*k] && stations[ri][*k].n >= 16 && stations[ri][*k].clean()
                        })
                        .count();
                    json!({"offset_m": off, "chosen": ch.len(), "chosen_in_view": in_view,
                           "chosen_clean": clean, "admissible_clean_of_64": clean_any})
                })
                .collect();
            frames.push(json!({"frame": n, "reason": reason, "patches_seen": fit.patches_seen,
                "patches_used": fit.patches_used, "consensus_rejected": d.consensus_rejected,
                "feet": feet.len(), "patches": patch_json,
                "bands_m": BANDS_M, "band_admissible_clean": band, "rings": ring_json,
                "truth_light_gain": truth["light_gain"], "tile_class": tile_class, "tile_dy": tile_dy}));
        }
        let eval_stats: Value = std::fs::read_to_string(root.join(format!("eval/{id}.json")))
            .ok()
            .and_then(|s| serde_json::from_str::<Value>(&s).ok())
            .map(|j| j["clips"][0]["plate_stats"].clone())
            .unwrap_or(Value::Null);
        println!("R23_ATTRIBUTION {id} {}", json!(reasons));
        rows_out.push(json!({"row": id, "shot": shot, "graphic_m": g, "players": clip.clip["shot"]["occluders"].as_array().map(|a| a.len()),
            "gloss": clip.clip["shot"]["court"]["gloss"], "frame_reasons": reasons, "eval_plate_stats": eval_stats,
            "ring_admissible_of_64": st_ok.iter().map(|v| v.iter().filter(|b| **b).count()).collect::<Vec<_>>(),
            "ring_offsets_m": RING_OFFSETS_M,
            "tiles": adm_tiles.iter().map(|t| { let c = tile_centre(*t); json!([c[0], c[1], outside(g, c), tile_empty_y[*t]]) }).collect::<Vec<_>>(),
            "frames": frames}));
    }
    std::fs::write(
        out_path,
        serde_json::to_string_pretty(&json!({
            "scope": "R23 patch occlusion attribution on R22 tuning rows (rev3 presets, R22 plates); offline diagnostic, not acceptance or selection",
            "shadow_eps": SHADOW_EPS, "strong_reflection": STRONG_REFLECTION, "tile_m": TILE_M,
            "rows": rows_out,
        }))
        .unwrap()
            + "\n",
    )
    .unwrap();
}
