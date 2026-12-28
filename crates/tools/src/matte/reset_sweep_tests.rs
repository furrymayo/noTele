//! D-061 offline tuning tools for the M2-15 reset protocol: the truth-only
//! support probe (D-061 (d)) and the per-row sweep over the protocol's search
//! grid (D-061 (e)). Explicitly ignored tests with environment inputs, never
//! called by `eval matte` or the live path. The sweep reuses this module's
//! own frame reading, footprint, plate session, `accumulate` and
//! `accumulate_output`, so every tuple's sums are computed exactly as
//! `eval matte` computes them for that preset; the lighting fit (which reads
//! only `d_lo` and `w_c`) runs once per (`d_lo`, `w_c`) pair per frame.
use super::*;
use notele_matte::plate::{Combine, DifferenceParams};

fn env(name: &str) -> String {
    std::env::var(name).unwrap_or_else(|_| panic!("set {name}"))
}

/// The seeds these tools may open before the freeze: the D-061 first-use
/// tuning rows and the D-066 (b) regression-shaped tuning rows, whose seeds
/// all lie in 640000-649999. D-061 (k): anything else (the hold-out, seed
/// base 71001, among them) needs the freeze.
fn reset_seed_open(seed: u64, holdout_frozen: bool) -> bool {
    let first_use = (61001..=63106).contains(&seed);
    let repair = (suite::REPAIR_TUNING_BASE..suite::REPAIR_TUNING_BASE + 10_000).contains(&seed);
    first_use || repair || holdout_frozen
}

fn hold_out_guard(clip: &SynthClip) {
    // The run script sets the variable only after the freeze.
    let seed = clip.clip["seed"].as_u64().unwrap_or(0);
    let holdout_open = std::env::var("NOTELE_RESET_HOLDOUT_FROZEN").is_ok_and(|v| v == "1");
    assert!(
        reset_seed_open(seed, holdout_open),
        "seed {seed}: not a tuning row and the hold-out is not frozen"
    );
}

#[test]
fn reset_tools_open_tuning_and_repair_seeds_only_before_the_freeze() {
    for seed in [61001, 61105, 63106, 640_000, 649_999] {
        assert!(reset_seed_open(seed, false), "{seed}");
    }
    // The hold-out, the regression clips' own seeds and the neighbours of
    // each range stay closed.
    for seed in [0, 2403, 61000, 63107, 71001, 72105, 73106, 639_999, 650_000] {
        assert!(!reset_seed_open(seed, false), "{seed}");
    }
    assert!(reset_seed_open(71001, true));
    let repair = suite::clip_defs(suite::Suite::Court, suite::Set::RepairTuning);
    assert_eq!(repair.len(), 30);
    assert!(repair.iter().all(|d| reset_seed_open(d.seed, false)));
}

/// The `eval matte` arguments for one sweep manifest row. A first-use row is
/// drawn from its venue's fixed pose (D-061); a D-066 (b) regression-shaped
/// row names a plate directory instead and is drawn with the truth camera on
/// the CLI's default graphics, exactly as `eval matte <sub-suite> --plates`
/// draws a regression row.
fn sweep_row_args(row: &Value, root: &Path) -> Vec<String> {
    let clip = row["clip"].as_str().unwrap().to_owned();
    let s = |k: &str| row[k].as_str().unwrap().to_owned();
    match row.get("plates").and_then(Value::as_str) {
        Some(plates) => vec![
            clip,
            "--plates".into(),
            plates.to_owned(),
            "--graphics".into(),
            root.join(regions::DEFAULT_GRAPHICS)
                .to_string_lossy()
                .into_owned(),
        ],
        None => vec![
            clip,
            "--venue".into(),
            s("venue"),
            "--shot".into(),
            s("shot"),
            "--graphics".into(),
            s("graphics"),
        ],
    }
}

#[test]
fn sweep_rows_draw_first_use_rows_from_the_venue_and_repair_rows_from_plates() {
    let root = Path::new("/repo");
    let first = json!({"id": "ncaa-A-r1", "clip": "o/played/ncaa-A-r1",
        "venue": "o/venues/ncaa-A-r1/court.toml", "shot": "medium-a",
        "graphics": "o/graphics/ncaa-A-r1.toml"});
    let a = parse(&sweep_row_args(&first, root)).unwrap();
    assert_eq!(
        a.venue,
        Some(PathBuf::from("o/venues/ncaa-A-r1/court.toml"))
    );
    assert_eq!(a.shot.as_deref(), Some("medium-a"));
    assert_eq!(a.plates, None);
    assert_eq!(a.graphics, Some(PathBuf::from("o/graphics/ncaa-A-r1.toml")));
    let repair = json!({"id": "ncaa-gloss-646001", "clip": "o/played/ncaa-gloss-646001",
        "plates": "o/plates"});
    let a = parse(&sweep_row_args(&repair, root)).unwrap();
    assert_eq!(a.plates, Some(PathBuf::from("o/plates")));
    assert_eq!(a.venue, None);
    assert_eq!(a.shot, None);
    assert_eq!(a.graphics, Some(root.join(regions::DEFAULT_GRAPHICS)));
    assert_eq!(a.path, PathBuf::from("o/played/ncaa-gloss-646001"));
}

#[test]
#[ignore = "explicit D-061 support probe on one reset row; truth only, no keyer"]
fn reset_row_support_probe() {
    let dir = PathBuf::from(env("NOTELE_PROBE_CLIP"));
    let graphics = PathBuf::from(env("NOTELE_PROBE_GRAPHICS"));
    let clip = SynthClip::open(&dir).unwrap();
    hold_out_guard(&clip);
    let regions = clip_regions(&clip.clip, &graphics).unwrap().unwrap();
    let (mut footprint, mut player, mut ordinary, mut reflection) = (0u64, 0.0, 0.0, 0.0);
    let mut reflection_px = 0u64;
    for n in 0..clip.frames {
        let line = clip.truth(n).unwrap();
        let cam = clip.camera(&line).unwrap();
        let fp = footprint::footprint_regions(
            &cam,
            &clip.surface,
            &clip.extent,
            Some(regions.as_slice()),
            0,
        );
        let truth = clip.matte(n).unwrap();
        let r = clip.reflection(n).unwrap();
        for (i, inside) in fp.mask.iter().enumerate() {
            if *inside == 0 {
                continue;
            }
            footprint += 1;
            let m = f64::from(truth[i]) / 65535.0;
            player += m;
            if r[i] == 0 {
                ordinary += 1.0 - m;
            } else if truth[i] == 0 {
                reflection += f64::from(r[i]) / 65535.0;
                reflection_px += 1;
            }
        }
    }
    let report = json!({
        "clip": dir,
        "seed": clip.clip["seed"],
        "frames": clip.frames,
        "footprint_px": footprint,
        "player_weight": player,
        "player_fraction": ratio(player, footprint as f64),
        "ordinary_floor_weight": ordinary,
        "ordinary_floor_fraction": ratio(ordinary, footprint as f64),
        "reflection_weight": reflection,
        "reflection_px": reflection_px,
    });
    std::fs::write(env("NOTELE_PROBE_OUT"), report.to_string() + "\n").unwrap();
    eprintln!("RESET_PROBE {report}");
}

#[derive(Clone, Copy)]
struct Tuple {
    mode: Combine,
    d_lo: f32,
    d_hi: f32,
    w_c: f32,
}
impl Tuple {
    fn params(self) -> DifferenceParams {
        DifferenceParams {
            mode: self.mode,
            d_lo: self.d_lo,
            d_hi: self.d_hi,
            w_c: self.w_c,
        }
    }
    fn json(self) -> Value {
        json!({
            "mode": if self.mode == Combine::Difference { "Difference" } else { "Min" },
            "d_lo": self.d_lo, "d_hi": self.d_hi, "w_c": self.w_c,
        })
    }
}

/// The protocol's search grid in its stable tuple order (mode, d_lo, d_hi,
/// w_c), `d_hi > d_lo`, read from the declared protocol file itself.
fn grid(protocol: &Value) -> Vec<Tuple> {
    let s = &protocol["search"];
    let list = |k: &str| -> Vec<f32> {
        s[k].as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_f64().unwrap() as f32)
            .collect()
    };
    assert_eq!(s["d_hi_rule"], "strictly-greater-than-d_lo");
    let mut out = Vec::new();
    for mode in s["mode"].as_array().unwrap() {
        let mode = match mode.as_str().unwrap() {
            "Difference" => Combine::Difference,
            "Min" => Combine::Min,
            other => panic!("protocol mode {other}"),
        };
        for d_lo in list("d_lo_codes") {
            for d_hi in list("d_hi_codes").into_iter().filter(|h| *h > d_lo) {
                for w_c in list("w_c") {
                    out.push(Tuple {
                        mode,
                        d_lo,
                        d_hi,
                        w_c,
                    });
                }
            }
        }
    }
    out
}

fn raw_sums(s: &Sums) -> Value {
    json!({
        "frames": s.frames,
        "footprint": s.footprint,
        "painted": s.painted,
        "holes": s.holes,
        "holes_incl_reflections": s.holes_incl_reflections,
        "occluder": s.occluder,
        "pure_occluder": s.pure_occluder,
        "pure_occluder_painted": s.pure_occluder_painted,
        "pure_field": s.pure_field,
        "pure_field_holes": s.pure_field_holes,
        "reflection_px_as_occluder_hard": s.reflection_px_as_occluder_hard,
        "output_painted": s.output_painted,
        "output_holes": s.output_holes,
        "ordinary_floor": s.ordinary_floor,
        "suppressed_frames": s.suppressed_frames,
        "suppressed_footprint": s.suppressed_footprint,
        "on_air_footprint": s.on_air_footprint,
        "on_air_painted": s.on_air_painted,
        "on_air_holes": s.on_air_holes,
        "unplated_footprint_px": s.unplated_footprint_px,
        "reflection": s.reflection,
        "reflection_as_occluder": s.reflection_as_occluder,
        "reflection_px": s.reflection_px,
        "painted_by_colour": s.painted_by_colour,
    })
}

#[test]
fn reset_grid_is_the_declared_192_tuples_in_stable_order() {
    let root = crate::workspace::root().unwrap();
    let protocol: Value = serde_json::from_str(
        &std::fs::read_to_string(root.join("data/keyer/m2-15-reset-protocol.json")).unwrap(),
    )
    .unwrap();
    let g = grid(&protocol);
    assert_eq!(g.len(), 192);
    assert!(g.iter().all(|t| t.d_hi > t.d_lo));
    assert_eq!(
        g[0].json(),
        json!({"mode":"Difference","d_lo":8.0,"d_hi":32.0,"w_c":0.5})
    );
    assert_eq!(
        g[191].json(),
        json!({"mode":"Min","d_lo":64.0,"d_hi":128.0,"w_c":4.0})
    );
    // Every court's revision-3 tuple is in the grid (D-061 (e) cross-check).
    for court in ["ncaa", "nfhs", "nba"] {
        let p = crate::matte::load_preset(&root.join(format!("data/keyer/syn-bb-{court}.toml")))
            .unwrap()
            .difference
            .unwrap();
        assert!(
            g.iter().any(|t| t.params() == p),
            "{court} rev3 not in grid"
        );
    }
}

#[test]
#[ignore = "explicit D-061 tuning sweep on support-eligible reset rows only"]
fn reset_tuning_sweep() {
    let root = crate::workspace::root().unwrap();
    let protocol: Value = serde_json::from_str(
        &std::fs::read_to_string(root.join("data/keyer/m2-15-reset-protocol.json")).unwrap(),
    )
    .unwrap();
    let tuples = grid(&protocol);
    let mut groups: Vec<((f32, f32), Vec<usize>)> = Vec::new();
    for (i, t) in tuples.iter().enumerate() {
        match groups.iter_mut().find(|(k, _)| *k == (t.d_lo, t.w_c)) {
            Some((_, v)) => v.push(i),
            None => groups.push(((t.d_lo, t.w_c), vec![i])),
        }
    }
    let manifest: Value =
        serde_json::from_str(&std::fs::read_to_string(env("NOTELE_SWEEP_MANIFEST")).unwrap())
            .unwrap();
    let out_dir = PathBuf::from(env("NOTELE_SWEEP_OUT_DIR"));
    std::fs::create_dir_all(&out_dir).unwrap();
    let mut keyer: Option<GpuKeyer> = None;
    for row in manifest["rows"].as_array().unwrap() {
        let id = row["id"].as_str().unwrap();
        let out = out_dir.join(format!("{id}.json"));
        if out.exists() {
            eprintln!("RESET_SWEEP have {id}");
            continue;
        }
        let start = std::time::Instant::now();
        let dir = PathBuf::from(row["clip"].as_str().unwrap());
        let args = parse(&sweep_row_args(row, &root)).unwrap();
        let mut clip = SynthClip::open(&dir).unwrap();
        hold_out_guard(&clip);
        let regions = clip_regions(&clip.clip, args.graphics.as_ref().unwrap())
            .unwrap()
            .unwrap();
        let base = crate::matte::load_preset(&selected_preset(&dir, &args).unwrap()).unwrap();
        let mut prepared: Vec<Prepared> = groups
            .iter()
            .map(|(_, idx)| {
                let mut p = base.clone();
                p.difference = Some(tuples[idx[0]].params());
                prepare_plates(&dir, Some(regions.as_slice()), &p, &args).unwrap()
            })
            .collect();
        if keyer.is_none() {
            keyer = Some(GpuKeyer::new(GpuContext::new().unwrap(), base.clone()));
        }
        let keyer = keyer.as_mut().unwrap();
        keyer.set_preset(base.clone()).unwrap();
        let mut sums = vec![Sums::default(); tuples.len()];
        let mut stats_mismatches = vec![0u64; tuples.len()];
        let mut integrity = Integrity::default();
        let mut group_integrity = vec![Integrity::default(); groups.len()];
        for n in 0..clip.frames {
            let line = clip.truth(n).unwrap();
            let (planar, hash_ok) = clip.read_frame(n, &line).unwrap();
            if !hash_ok {
                integrity.hash_mismatches += 1;
                continue;
            }
            let truth = clip.matte(n).unwrap();
            let cam = clip.camera(&line).unwrap();
            assert_eq!(
                (cam.raster.width, cam.raster.height),
                (planar.width, planar.height)
            );
            let fp = footprint::footprint_regions(
                &cam,
                &clip.surface,
                &clip.extent,
                Some(regions.as_slice()),
                args.threads,
            );
            let occs = project_occluders(&cam, &clip.occluders, &line["occluders"]);
            let reflection = clip.reflection(n).unwrap();
            for (g, (_, idx)) in groups.iter().enumerate() {
                let prep = &mut prepared[g];
                let session = prep.session.as_mut().unwrap();
                check_plate_coverage(&fp, &regions, &session.regions(), &mut group_integrity[g]);
                let draw_view = prep.fixed.as_ref().unwrap_or(&cam).clone();
                let surface = prep.surface.as_ref().unwrap_or(&clip.surface);
                let (combined, confidence) = session
                    .prepare_checked(&planar, &draw_view, surface, &tuples[idx[0]].params())
                    .unwrap();
                let valid = session.drawn_validity();
                let unplated = fp
                    .mask
                    .iter()
                    .enumerate()
                    .filter(|(i, m)| **m != 0 && valid.get(*i).copied().unwrap_or(0) == 0)
                    .count() as u64;
                for &t in idx {
                    let mut keyed = keyer
                        .key_with_plate(
                            &planar,
                            Some(&fp.mask),
                            u64::from(n),
                            &combined,
                            &tuples[t].params(),
                        )
                        .unwrap();
                    keyed.lighting_confidence = confidence;
                    if recount(&keyed.matte, Some(&fp.mask)) != keyed.counts {
                        stats_mismatches[t] += 1;
                    }
                    sums[t].unplated_footprint_px += unplated;
                    accumulate(
                        &mut sums[t],
                        &fp,
                        &truth,
                        &keyed.matte,
                        &cam,
                        &occs,
                        Some(&reflection),
                    );
                    accumulate_output(
                        &mut sums[t],
                        &fp,
                        &truth,
                        &keyed.matte,
                        Some(&reflection),
                        keyed.lighting_confidence,
                    );
                }
            }
        }
        let result = json!({
            "id": id,
            "clip": dir,
            "venue": row.get("venue"),
            "shot": row.get("shot"),
            "plates": row.get("plates"),
            "seed": clip.clip["seed"],
            "court": court_league(&clip.clip),
            "frames": clip.frames,
            "integrity": integrity.total(),
            "groups": groups.iter().zip(&prepared).zip(&group_integrity).map(|((((d_lo, w_c), _), p), gi)| json!({
                "d_lo": d_lo, "w_c": w_c,
                "plate_missing_in_view": gi.plate_missing_in_view,
                "plate_stats": p.session.as_ref().map(|s| s.stats.json()),
            })).collect::<Vec<_>>(),
            "tuples": tuples.iter().enumerate().map(|(i, t)| json!({
                "tuple": t.json(),
                "stats_mismatches": stats_mismatches[i],
                "sums": raw_sums(&sums[i]),
            })).collect::<Vec<_>>(),
            "wall_s": start.elapsed().as_secs_f64(),
        });
        let tmp = out.with_extension("json.tmp");
        std::fs::write(&tmp, result.to_string() + "\n").unwrap();
        std::fs::rename(&tmp, &out).unwrap();
        eprintln!("RESET_SWEEP {id} {:.1} s", start.elapsed().as_secs_f64());
    }
}
