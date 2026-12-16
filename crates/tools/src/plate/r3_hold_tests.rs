//! Explicit post-freeze hold tolerance measurement, not a runtime truth path.
use super::*;

fn forced_corrections() -> Vec<(String, Correction)> {
    let mut out = vec![("identity".into(), Correction::IDENTITY)];
    for magnitude in [0.005_f32, 0.01, 0.02, 0.03, 0.05, 0.08] {
        for sign in [-1.0, 1.0] {
            let gain = 1.0 + sign * magnitude;
            out.push((
                format!("gain_{:+.3}", sign * magnitude),
                Correction {
                    gain: [gain, 1.0, 1.0],
                    offset: [64.0 * (1.0 - gain), 0.0, 0.0],
                },
            ));
        }
    }
    for magnitude in [2.0_f32, 4.0, 8.0, 16.0] {
        for sign in [-1.0, 1.0] {
            let d = sign * magnitude;
            for (label, cb, cr) in [
                ("cb", d, 0.0),
                ("cr", 0.0, d),
                ("cb_cr", d, d),
                ("cb_minus_cr", d, -d),
            ] {
                out.push((
                    format!("{label}_{d:+}"),
                    Correction {
                        gain: [1.0; 3],
                        offset: [0.0, cb, cr],
                    },
                ));
            }
        }
    }
    out
}

#[test]
#[ignore = "post-rev3-freeze tolerance sweep on the frozen 15 tuning rows only"]
fn r3_hold_tolerance_rows() {
    let manifest = input();
    assert_eq!(manifest["rows"].as_array().unwrap().len(), 15);
    measure_tolerance_rows(manifest);
}

#[test]
#[ignore = "one explicit row of the same frozen-15 manifest per foreground batch"]
fn r3_hold_tolerance_single_row() {
    let manifest = input();
    let index = std::env::var("NOTELE_TOLERANCE_ROW")
        .unwrap()
        .parse()
        .unwrap();
    measure_tolerance_rows(select_tolerance_row(&manifest, index));
}

#[test]
fn r3_tolerance_batch_selects_exact_frozen_row_without_changing_input() {
    // Manifest-selection fixture only, not measured image evidence.
    let rows: Vec<_> = (0..15).map(|seed| json!({"seed": seed})).collect();
    let manifest = json!({"scope": "frozen15", "rows": rows});
    let selected = select_tolerance_row(&manifest, 7);
    assert_eq!(selected["scope"], "frozen15");
    assert_eq!(selected["rows"].as_array().unwrap().len(), 1);
    assert_eq!(selected["rows"][0]["seed"], 7);
    assert_eq!(manifest["rows"].as_array().unwrap().len(), 15);
}

fn select_tolerance_row(manifest: &serde_json::Value, index: usize) -> serde_json::Value {
    let rows = manifest["rows"].as_array().unwrap();
    assert_eq!(rows.len(), 15);
    assert!(index < 15, "tolerance batch must name a frozen row");
    let mut selected = manifest.clone();
    selected["rows"] = json!([rows[index].clone()]);
    selected
}

fn measure_tolerance_rows(manifest: serde_json::Value) {
    let cases = forced_corrections();
    let mut reports = Vec::new();
    for row in manifest["rows"].as_array().unwrap() {
        let preset =
            crate::matte::load_preset(Path::new(row["preset_path"].as_str().unwrap())).unwrap();
        assert_eq!(preset.revision, 3, "measure only the frozen rev3 preset");
        let params = preset.difference.unwrap();
        let mut keyer =
            crate::matte::GpuKeyer::new(notele_render::GpuContext::new().unwrap(), preset.clone());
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
        let mut totals = vec![Totals::default(); cases.len()];
        let mut max_gpu_error = 0;
        for n in 0..clip.frames {
            let truth = clip.truth(n).unwrap();
            super::super::diagnostic_run::identity_truth(&clip.clip, &truth).unwrap();
            let cam = clip.camera(&truth).unwrap();
            let (pic, ok) = clip.read_frame(n, &truth).unwrap();
            assert!(ok);
            let fitted = session.prepare(&pic, &cam, &clip.surface).unwrap();
            let views: Vec<_> = session
                .regions
                .iter()
                .map(|r| &r.cached.as_ref().unwrap().1)
                .collect();
            let frame = FrameView::Planar16(PlanarFrame {
                width: pic.width,
                height: pic.height,
                y: &pic.y,
                cb: &pic.cb,
                cr: &pic.cr,
            });
            let fp = footprint::footprint_regions(&cam, &clip.surface, &clip.extent, Some(&rs), 0);
            let m = clip.matte(n).unwrap();
            let r = clip.reflection(n).unwrap();
            for (ci, (_, correction)) in cases.iter().enumerate() {
                let mut forced = fitted.clone();
                forced.valid.fill(0);
                forced.y.fill(0.0);
                forced.cb.fill(0.0);
                forced.cr.fill(0.0);
                for view in &views {
                    correct_into(&mut forced, view, *correction).unwrap();
                }
                let keyed = keyer
                    .key_with_plate(&pic, Some(&fp.mask), u64::from(n), &forced, &params)
                    .unwrap();
                if n == 0 {
                    let cpu = plate::key_frame(
                        &frame,
                        &session.lut,
                        &forced,
                        Correction::IDENTITY,
                        &params,
                    )
                    .unwrap();
                    max_gpu_error = max_gpu_error.max(
                        cpu.iter()
                            .zip(&keyed.matte)
                            .map(|(a, b)| a.abs_diff(*b))
                            .max()
                            .unwrap(),
                    );
                }
                let t = &mut totals[ci];
                for (i, inside) in fp.mask.iter().enumerate() {
                    if *inside == 0 {
                        continue;
                    }
                    let k = f64::from(keyed.matte[i]) / 65535.0;
                    let player = f64::from(m[i]) / 65535.0;
                    let reflection = f64::from(r[i]) / 65535.0;
                    t.f += 1;
                    t.p += player * k;
                    t.hr += (1.0 - player) * (1.0 - k);
                    if r[i] == 0 {
                        t.h += (1.0 - player) * (1.0 - k);
                    }
                    if m[i] == 0 && r[i] > 0 {
                        t.rw += reflection;
                        t.rh += reflection * (1.0 - k);
                    }
                }
            }
        }
        assert!(
            max_gpu_error <= 1,
            "forced-correction CPU/GPU parity {max_gpu_error}"
        );
        let values: Vec<_> = cases.iter().zip(&totals).map(|((name,c),t)|json!({"name":name,"gain":c.gain,"offset":c.offset,"metrics":t.json()})).collect();
        reports.push(json!({"seed":clip.clip["seed"],"court":row["court"],"clip":row["clip"],"preset_sha256":crate::fileio::sha256(Path::new(row["preset_path"].as_str().unwrap())).unwrap(),"max_cpu_gpu_error_codes":max_gpu_error,"cases":values}));
        std::fs::write(
            std::env::var("NOTELE_TUNING_OUTPUT").unwrap(),
            serde_json::to_string_pretty(&reports).unwrap(),
        )
        .unwrap();
        eprintln!("HOLD_TOLERANCE_ROW {}", clip.dir.display());
    }
}

#[test]
fn r3_forced_corrections_preserve_black_anchor_and_separate_channels() {
    let cases = forced_corrections();
    assert_eq!(cases.len(), 45);
    assert_eq!(cases[0].1, Correction::IDENTITY);
    let mut names = std::collections::BTreeSet::new();
    for (name, c) in cases {
        assert!(names.insert(name.clone()));
        c.check().unwrap();
        assert_eq!(c.gain[1..], [1.0, 1.0]);
        assert_eq!(c.offset[0], 64.0 * (1.0 - c.gain[0]));
        if name.starts_with("gain") {
            assert_eq!(c.offset[1..], [0.0, 0.0]);
        } else {
            assert_eq!(c.gain[0], 1.0);
        }
    }
}
