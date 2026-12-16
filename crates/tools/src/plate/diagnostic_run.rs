//! Frozen-row D3 observations. Compiled only into the test binary; never runtime.
use super::*;
use crate::matte::{clip::SynthClip, eval, footprint};
use notele_matte::plate::fit_correction_regions_diagnostic;
use serde_json::{Value, json};

pub(super) fn identity_truth(clip: &Value, line: &Value) -> Result<(), String> {
    if !clip["shot"].is_object()
        || !clip["shot"]["light_flicker"].is_null()
        || line["frame"].as_u64().is_none()
        || (!line["light_gain"].is_null() && line["light_gain"].as_f64() != Some(1.0))
    {
        return Err("identity oracle requires explicit synthetic no-flicker truth".into());
    }
    Ok(())
}
pub(super) fn key_bin(k: u16) -> usize {
    (usize::from(k) * 10) / 65535
}
pub(super) fn reflection_bin(r: f64) -> usize {
    [0.1, 0.25, 0.5, 0.75]
        .iter()
        .filter(|edge| r >= **edge)
        .count()
}
pub(super) fn contact_shadow(d: f64, radius: f64, darkening: f64) -> f64 {
    if d < 3.0 * radius {
        darkening * (-(d * d) / (radius * radius)).exp()
    } else {
        0.0
    }
}
fn blank(view: &PlateView) -> PlateView {
    let mut out = view.clone();
    out.valid.fill(0);
    out.patch.fill(0);
    out.y.fill(0.0);
    out.cb.fill(0.0);
    out.cr.fill(0.0);
    out
}
fn correction(c: Correction) -> Value {
    json!({"gain":c.gain,"offset":c.offset})
}
#[derive(Default)]
struct Metrics {
    f: u64,
    p: f64,
    h: f64,
    hr: f64,
    rw: f64,
    rh: f64,
}
impl Metrics {
    fn add(&mut self, k: u16, m: u16, r: u16) {
        let k = f64::from(k) / 65535.0;
        let m = f64::from(m) / 65535.0;
        self.f += 1;
        self.p += m * k;
        self.hr += (1.0 - m) * (1.0 - k);
        if r == 0 {
            self.h += (1.0 - m) * (1.0 - k);
        }
        if m == 0.0 && r > 0 {
            let r = f64::from(r) / 65535.0;
            self.rw += r;
            self.rh += r * (1.0 - k);
        }
    }
    fn json(&self) -> Value {
        let f = self.f.max(1) as f64;
        json!({"F":self.f,"P":self.p/f,"H":self.h/f,"H_R":self.hr/f,"sum_r":self.rw,"R":if self.rw>0.0 {self.rh/self.rw}else{0.0},"P_mass":self.p,"H_mass":self.h,"R_hole_mass":self.rh})
    }
}
fn summarize(mut values: Vec<f32>) -> Value {
    if values.is_empty() {
        return Value::Null;
    }
    values.sort_unstable_by(f32::total_cmp);
    let n = values.len();
    json!({"n":n,"mean":values.iter().map(|v|f64::from(*v)).sum::<f64>()/n as f64,"p99":values[(n*99).div_ceil(100).saturating_sub(1)],"max":values[n-1]})
}

#[test]
#[ignore = "explicit frozen 15-row tuning manifest only; offline oracle, never acceptance/runtime"]
fn diagnostic_frozen_tuning_rows() {
    diagnostic_rows(false);
}

#[test]
#[ignore = "explicit three fresh flicker tuning rows, never acceptance/runtime"]
fn diagnostic_flicker_tuning_rows() {
    diagnostic_rows(true);
}

fn diagnostic_rows(flicker: bool) {
    let input: Value = serde_json::from_str(
        &std::fs::read_to_string(std::env::var("NOTELE_DIAG_INPUT").unwrap()).unwrap(),
    )
    .unwrap();
    let root = Path::new(input["data_root"].as_str().unwrap())
        .canonicalize()
        .unwrap();
    let out = PathBuf::from(std::env::var("NOTELE_DIAG_OUTPUT").unwrap());
    std::fs::create_dir_all(&out).unwrap();
    let expected = if flicker {
        vec![4301, 4302, 4303]
    } else {
        vec![
            4204, 4205, 4206, 4208, 4213, 4214, 4216, 4218, 4219, 4223, 4227, 4231, 4239, 4240,
            4241,
        ]
    };
    let rows = input["rows"].as_array().unwrap();
    assert_eq!(rows.len(), expected.len());
    let mut seeds = Vec::new();
    for row in rows {
        let seed = row["seed"].as_u64().unwrap();
        seeds.push(seed);
        assert!(expected.contains(&seed));
        let dir = Path::new(row["clip"].as_str().unwrap())
            .canonicalize()
            .unwrap();
        let empty_dir = Path::new(row["empty"].as_str().unwrap())
            .canonicalize()
            .unwrap();
        let plates = Path::new(row["plates"].as_str().unwrap())
            .canonicalize()
            .unwrap();
        assert!(
            dir.starts_with(root.join("played"))
                && empty_dir.starts_with(root.join("empty"))
                && plates.starts_with(root.join("plates"))
        );
        let mut clip = SynthClip::open(&dir).unwrap();
        let mut twin = SynthClip::open(&empty_dir).unwrap();
        assert_eq!(clip.clip["seed"], seed);
        assert_eq!(twin.clip["seed"], seed);
        assert_eq!(clip.frames, twin.frames);
        let preset_path = Path::new(row["preset_path"].as_str().unwrap());
        assert_eq!(
            crate::fileio::sha256(preset_path).unwrap(),
            row["preset_sha256"].as_str().unwrap()
        );
        let preset = crate::matte::load_preset(preset_path).unwrap();
        let params = preset.difference.unwrap();
        assert_eq!(preset.revision, 2);
        let regions = eval::clip_regions(
            &clip.clip,
            &crate::workspace::root()
                .unwrap()
                .join("data/graphics/bb-test.toml"),
        )
        .unwrap()
        .unwrap();
        let mut session = Session::from_dir(&plates, &regions, &preset).unwrap();
        let mut independent_hold = LightingHold::default();
        let mut totals = [Metrics::default(), Metrics::default()];
        let mut frames = Vec::new();
        let mut deltas: [Vec<f32>; 3] = std::array::from_fn(|_| Vec::new());
        let mut empty_key_total = Metrics::default();
        let mut played_twin_deltas: [Vec<f32>; 3] = std::array::from_fn(|_| Vec::new());
        let mut worst_h = -1.0;
        let mut worst_frame = 0;
        let mut worst_rgb = Vec::new();
        let mut hist = [[[0u64; 11]; 5]; 2];
        let mut hist_r = [[[0.0f64; 11]; 5]; 2];
        let mut shape = [[0.0f64; 5]; 2]; // count, sum k, sum (1-r), abs error, extreme count
        let mut breakdown = [0.0f64; 6];
        let mut hard = [0u64; 6]; // all, graphic, margin, foot<=.5, shadow support, far from shadow
        let gpu = notele_render::GpuContext::new().unwrap();
        let mut keyer = crate::matte::GpuKeyer::new(gpu, preset.clone());
        let mut max_gpu_error = 0;
        for n in 0..clip.frames {
            let truth = clip.truth(n).unwrap();
            let twin_truth = twin.truth(n).unwrap();
            if flicker {
                assert!(clip.clip["shot"]["light_flicker"].is_object());
                assert!(
                    truth["light_gain"]
                        .as_f64()
                        .is_some_and(|g| g.is_finite() && g > 0.0)
                );
            } else {
                identity_truth(&clip.clip, &truth).unwrap();
            }
            identity_truth(&twin.clip, &twin_truth).unwrap();
            let cam = clip.camera(&truth).unwrap();
            assert_eq!(Some(cam.clone()), twin.camera(&twin_truth));
            let (pic, ok) = clip.read_frame(n, &truth).unwrap();
            assert!(ok);
            let (empty, ok) = twin.read_frame(n, &twin_truth).unwrap();
            assert!(ok);
            let frame = FrameView::Planar16(PlanarFrame {
                width: pic.width,
                height: pic.height,
                y: &pic.y,
                cb: &pic.cb,
                cr: &pic.cr,
            });
            let ef = FrameView::Planar16(PlanarFrame {
                width: empty.width,
                height: empty.height,
                y: &empty.y,
                cb: &empty.cb,
                cr: &empty.cr,
            });
            let fitted = session.prepare(&pic, &cam, &clip.surface).unwrap();
            let views: Vec<_> = session
                .regions
                .iter()
                .map(|r| &r.cached.as_ref().unwrap().1)
                .collect();
            let colour = notele_matte::reference::raw_key(&frame, &session.lut);
            let (fit, detail) = fit_correction_regions_diagnostic(&frame, &views, &colour).unwrap();
            assert_eq!(
                fit,
                plate::fit_correction_regions(&frame, &views, &colour).unwrap()
            );
            let lighting = independent_hold.update(fit.correction);
            let mut reproduced = blank(&fitted);
            let mut oracle = blank(&fitted);
            for view in &views {
                correct_into(&mut reproduced, view, lighting.correction).unwrap();
                correct_into(&mut oracle, view, Correction::IDENTITY).unwrap();
            }
            assert_eq!(reproduced, fitted); // exactly the live prepare, no duplicated fit decisions
            let kf = plate::key_frame(&frame, &session.lut, &fitted, Correction::IDENTITY, &params)
                .unwrap();
            let ko = plate::key_frame(&frame, &session.lut, &oracle, Correction::IDENTITY, &params)
                .unwrap();
            let ke = plate::key_frame(&ef, &session.lut, &oracle, Correction::IDENTITY, &params)
                .unwrap();
            let fp =
                footprint::footprint_regions(&cam, &clip.surface, &clip.extent, Some(&regions), 0);
            let m = clip.matte(n).unwrap();
            let r = clip.reflection(n).unwrap();
            if n == 0 {
                let actual = keyer
                    .key_with_plate(&pic, Some(&fp.mask), u64::from(n), &fitted, &params)
                    .unwrap();
                max_gpu_error = kf
                    .iter()
                    .zip(actual.matte)
                    .map(|(a, b)| a.abs_diff(b))
                    .max()
                    .unwrap();
                assert!(
                    max_gpu_error <= 1,
                    "D4 first-frame CPU/GPU parity exceeds one code"
                );
            }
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
            let shadow = &clip.clip["shadow"];
            let enabled = shadow["enabled"].as_bool().unwrap();
            assert!(shadow["stadium"].is_null());
            let radius = shadow["contact_radius_m"].as_f64().unwrap();
            let darkening = shadow["contact_darkening"].as_f64().unwrap();
            let mut metrics = [Metrics::default(), Metrics::default()];
            let mut rgb = vec![0u8; kf.len() * 3];
            for i in 0..kf.len() {
                if fp.mask[i] == 0 {
                    continue;
                }
                for (j, keys) in [&kf, &ko].iter().enumerate() {
                    totals[j].add(keys[i], m[i], r[i]);
                    metrics[j].add(keys[i], m[i], r[i]);
                }
                empty_key_total.add(ke[i], 0, 0);
                let x = i % pic.width as usize;
                let y = i / pic.width as usize;
                let [fx, fy] = fp.field_xy[i].map(f64::from);
                let distance = feet
                    .iter()
                    .map(|p| (fx - p[0]).hypot(fy - p[1]))
                    .fold(f64::INFINITY, f64::min);
                let under_shadow = enabled
                    && feet.iter().any(|p| {
                        contact_shadow((fx - p[0]).hypot(fy - p[1]), radius, darkening) > 0.0
                    });
                if oracle.valid[i] == 1 {
                    let p = [oracle.y[i], oracle.cb[i], oracle.cr[i]];
                    let e = ef.colour(x, y);
                    let f = frame.colour(x, y);
                    for ch in 0..3 {
                        deltas[ch].push((p[ch] - e[ch]).abs());
                        if m[i] == 0 && r[i] == 0 && !under_shadow {
                            played_twin_deltas[ch].push((f[ch] - e[ch]).abs());
                        }
                    }
                }
                if r[i] == 0 && m[i] < 65535 {
                    let hole =
                        (1.0 - f64::from(m[i]) / 65535.0) * (1.0 - f64::from(kf[i]) / 65535.0);
                    let graphic = regions.iter().any(|reg| {
                        (reg.graphic[0]..=reg.graphic[1]).contains(&fx)
                            && (reg.graphic[2]..=reg.graphic[3]).contains(&fy)
                    });
                    let flags = [
                        true,
                        graphic,
                        !graphic,
                        distance <= 0.5,
                        under_shadow,
                        !under_shadow,
                    ];
                    for j in 0..6 {
                        if flags[j] {
                            breakdown[j] += hole;
                            hard[j] += u64::from(kf[i] < 58982);
                        }
                    }
                    rgb[i * 3] = (hole * 255.0).round() as u8;
                }
                if m[i] > 0 {
                    let w = pic.width as usize;
                    let h = pic.height as usize;
                    let edge = [
                        (x.saturating_sub(1), y),
                        ((x + 1).min(w - 1), y),
                        (x, y.saturating_sub(1)),
                        (x, (y + 1).min(h - 1)),
                    ]
                    .iter()
                    .any(|(a, b)| m[b * w + a] == 0);
                    if edge {
                        rgb[i * 3..i * 3 + 3].copy_from_slice(&[0, 255, 0]);
                    }
                }
                if m[i] == 0 && r[i] > 0 {
                    let rv = f64::from(r[i]) / 65535.0;
                    let rb = reflection_bin(rv);
                    for (j, keys) in [&kf, &ko].iter().enumerate() {
                        let k = keys[i];
                        let kv = f64::from(k) / 65535.0;
                        let kb = key_bin(k);
                        hist[j][rb][kb] += 1;
                        hist_r[j][rb][kb] += rv;
                        shape[j][0] += 1.0;
                        shape[j][1] += kv;
                        shape[j][2] += 1.0 - rv;
                        shape[j][3] += (kv - (1.0 - rv)).abs();
                        shape[j][4] += f64::from(k <= 655 || k >= 64880);
                    }
                }
            }
            let frame_h = metrics[0].h / metrics[0].f.max(1) as f64;
            if frame_h > worst_h {
                worst_h = frame_h;
                worst_frame = n;
                worst_rgb = rgb;
            }
            let mut patch_report:Vec<_>=detail.patches.iter().map(|p|{
                let view=views[p.region];let mut players=0u64;let mut reflections=0u64;
                for (i,id) in view.patch.iter().enumerate(){if usize::from(*id)==p.patch&&view.valid[i]==1{players+=u64::from(m[i]>0);reflections+=u64::from(r[i]>0);}}
                json!({"graphic_id":session.regions[p.region].plate.region().graphic_id,"patch":p.patch,"pixels":p.pixels,"colour_paintable_pixels":p.paintable_pixels,"reason":p.reason,"initial_patch_median_residual_codes":p.residual_codes,"plate_median":p.plate_median,"plate_mad":p.plate_mad,"frame_median":p.frame_median,"difference_mad":p.difference_mad,"spread_limit_codes":p.spread_limit_codes,"truth_player_pixels":players,"truth_reflection_pixels":reflections})
            }).collect();
            for (value, patch) in patch_report.iter_mut().zip(&detail.patches) {
                value["consensus_budget_codes"] = json!(patch.consensus_budget_codes);
            }
            let brightest_logo_y = (0..oracle.y.len())
                .filter(|i| {
                    oracle.valid[*i] == 1
                        && regions.iter().any(|reg| {
                            let [x, y] = fp.field_xy[*i].map(f64::from);
                            (reg.graphic[0]..=reg.graphic[1]).contains(&x)
                                && (reg.graphic[2]..=reg.graphic[3]).contains(&y)
                        })
                })
                .map(|i| oracle.y[i])
                .fold(64.0_f32, f32::max);
            let gain_bias = detail
                .patches
                .iter()
                .filter(|p| {
                    matches!(p.reason, "used" | "consensus_outlier") && p.plate_median[0] > 64.0
                })
                .map(|p| p.consensus_budget_codes[0] / (p.plate_median[0] - 64.0))
                .fold(0.0_f64, f64::max);
            let health:Vec<_>=session.regions.iter().zip(&views).map(|(reg,view)|{let count=view.valid.iter().filter(|v|**v==1).count();let paint=view.valid.iter().zip(&kf).filter(|(v,k)|**v==1&&**k>=58982).count();json!({"graphic_id":reg.plate.region().graphic_id,"valid_px":count,"region_paintable":paint as f64/count.max(1) as f64})}).collect();
            let state = if lighting.alarm {
                "alarm"
            } else if lighting.held_frames > 0 {
                "hold"
            } else {
                "fit"
            };
            let support_reason = if fit.unsupported_reason.is_empty() {
                lighting.unsupported_reason
            } else {
                fit.unsupported_reason
            };
            frames.push(json!({"frame":n,"truth_light_gain":truth["light_gain"],"fitted":metrics[0].json(),"identity":metrics[1].json(),"lighting":{"state":state,"offset_only_y_cb_cr":fit.offset_only,"models":detail.models,"conditioned_span_codes":detail.conditioned_span_codes,"backstop_triggered":detail.backstop_triggered,"candidate":fit.correction.map(correction),"applied":correction(lighting.correction),"held_frames":lighting.held_frames,"patches_seen":fit.patches_seen,"patches_used":fit.patches_used,"failure_reason":detail.failure_reason,"initial":detail.initial.map(correction),"consensus_floor_codes":detail.rejection_limit_codes,"final_patch_median_vector_rms_codes":detail.final_rms_codes,"patches":patch_report},"regions":health}));
            if let Some(last) = frames.last_mut() {
                last["lighting"]["unsupported_reason"] = json!(support_reason);
                last["lighting"]["alternative"] = json!(detail.alternative.map(correction));
                last["lighting"]["alternative_inliers"] = json!(detail.alternative_inliers);
                last["lighting"]["consensus_rejected"] = json!(detail.consensus_rejected);
                last["lighting"]["residual_budget_codes"] = json!(detail.residual_budget_codes);
                last["lighting"]["brightest_logo_plate_y_code"] = json!(brightest_logo_y);
                last["lighting"]["budget_gain_error_equivalent"] = json!(gain_bias);
                last["lighting"]["budget_logo_bias_codes"] =
                    json!(gain_bias * f64::from(brightest_logo_y - 64.0));
            }
        }
        let name = dir.file_name().unwrap().to_str().unwrap();
        let mut ppm = format!("P6\n{} {}\n255\n", clip.width(), clip.height()).into_bytes();
        ppm.extend_from_slice(&worst_rgb);
        std::fs::write(out.join(format!("{name}-worst-H.ppm")), ppm).unwrap();
        let errors: Vec<_> = deltas.into_iter().map(summarize).collect();
        let twin_errors: Vec<_> = played_twin_deltas.into_iter().map(summarize).collect();
        let report = json!({"seed":seed,"court":row["court"],"camera":row["camera"],"gloss":row["gloss"],"preset_sha256":row["preset_sha256"],"flicker":flicker,"no_flicker_verified_frames":if flicker {0}else{clip.frames},"no_flicker_empty_verified_frames":clip.frames,"max_cpu_gpu_error_codes_first_frame":max_gpu_error,"fitted":totals[0].json(),"identity":totals[1].json(),"empty_identity":empty_key_total.json(),"empty_plate_abs_codes_y_cb_cr":errors,"played_empty_unshadowed_nonreflection_floor_abs_codes_y_cb_cr":twin_errors,"frames":frames,"worst_H_frame":worst_frame,"worst_H":worst_h,"H_breakdown_labels":["all","inside_graphic","margin","within_half_m_foot","truth_contact_shadow_support","outside_shadow_support"],"H_breakdown_mass":breakdown,"H_breakdown_hard_px_k_below_0_9":hard,"histogram_k_bin_edges":[0.0,0.1,0.2,0.3,0.4,0.5,0.6,0.7,0.8,0.9,1.0],"histogram_r_bin_edges":[0.0,0.1,0.25,0.5,0.75,1.0],"histogram_counts_fitted_identity":hist,"histogram_sum_r_fitted_identity":hist_r,"reflection_shape_labels":["count","sum_k","sum_1_minus_r","sum_abs_k_minus_1_minus_r","extreme_count_k_le_0_01_or_ge_0_99"],"reflection_shape_fitted_identity":shape});
        std::fs::write(
            out.join(format!("{name}.json")),
            serde_json::to_string_pretty(&report).unwrap(),
        )
        .unwrap();
        eprintln!(
            "D3_ROW {name} fitted={} identity={}",
            totals[0].json(),
            totals[1].json()
        );
    }
    seeds.sort();
    assert_eq!(seeds, expected);
}
