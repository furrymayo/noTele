//! R25: per-patch fit reasons on tuning-row empty twins (and their played
//! clips) whose lighting fit holds with fewer than four usable patches.
//! Offline diagnostic, never acceptance or selection.
//!
//! Per row and frame it runs the checked fit exactly as `eval matte` draws it
//! for a tuning row (the venue's fixed pose for the row's shot, the venue
//! preset, the row's own plate) with its diagnostic twin, and records per
//! sensor patch: ring, station, centre, drawn pixels (all labels and the
//! valid-plate ones), paintable pixels, the fit's reason, plate and frame
//! medians, difference MAD and spread limit.
use super::*;
use crate::matte::{clip::SynthClip, eval};
use notele_matte::plate::FitDiagnostics;

fn reason(fit: &plate::Fit, d: &FitDiagnostics) -> &'static str {
    if fit.correction.is_some() {
        "applied"
    } else if !fit.no_fit_reason.is_empty() {
        fit.no_fit_reason
    } else if !fit.unsupported_reason.is_empty() {
        fit.unsupported_reason
    } else {
        d.failure_reason
    }
}

#[test]
#[ignore = "explicit R25 per-patch reasons on tuning-row empty twins; not acceptance or selection"]
fn r25_twin_patch_reasons() {
    let root = PathBuf::from(std::env::var("NOTELE_R25_ROOT").unwrap());
    let out_path = PathBuf::from(std::env::var("NOTELE_R25_OUT").unwrap());
    let mut rows_out = Vec::new();
    for spec in std::env::var("NOTELE_R25_ROWS").unwrap().split(':') {
        // `<id>` (empty twin) or `<id>@played`.
        let (id, which) = spec.split_once('@').unwrap_or((spec, "empty"));
        let status: Value = serde_json::from_str(
            &std::fs::read_to_string(root.join(format!("status/{id}.json"))).unwrap(),
        )
        .unwrap();
        let shot = status["shot"].as_str().unwrap().to_owned();
        let venue = root.join(format!("venues/{id}/court.toml"));
        let graphics = root.join(format!("graphics/{id}.toml"));
        let mut clip = SynthClip::open(&root.join(format!("{which}/{id}"))).unwrap();
        let evidence = EvidenceSet::open(&venue, Path::new(".")).unwrap();
        let fixed = evidence.fixed_camera_for_shot(&shot).unwrap();
        let vsurface = evidence.venue.surface.clone();
        let preset =
            crate::matte::load_preset(&live::venue_preset(&venue, &evidence).unwrap()).unwrap();
        let params = preset.difference.unwrap();
        let regions = eval::clip_regions(&clip.clip, &graphics).unwrap().unwrap();
        let session = Session::from_venue(&venue, &evidence, &shot, &preset).unwrap();
        assert!(session.matches_regions(&regions));
        let plate_list: Vec<&Plate> = session.regions.iter().map(|r| &r.plate).collect();
        let drawn: Vec<PlateView> = plate_list
            .iter()
            .map(|p| plate::draw(p, &fixed, &vsurface, 0))
            .collect();
        let views: Vec<&PlateView> = drawn.iter().collect();
        // Drawn pixels per label: all, and on valid plate texels.
        let mut label_px: Vec<Vec<[u64; 2]>> = Vec::new();
        for (v, p) in drawn.iter().zip(&plate_list) {
            let mut c = vec![[0u64; 2]; p.patches().len()];
            for (label, valid) in v.patch.iter().zip(&v.valid) {
                if *label != 0 {
                    let e = &mut c[usize::from(*label) - 1];
                    e[0] += 1;
                    e[1] += u64::from(*valid != 0);
                }
            }
            label_px.push(c);
        }
        let mut frames = Vec::new();
        let mut counts: std::collections::BTreeMap<String, u32> = Default::default();
        let mut patch_reasons: std::collections::BTreeMap<String, u32> = Default::default();
        for n in 0..clip.frames {
            let line = clip.truth(n).unwrap();
            let (pic, ok) = clip.read_frame(n, &line).unwrap();
            assert!(ok, "{id} frame {n}: hash mismatch");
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
            let why = reason(&fit, &d);
            *counts.entry(why.to_owned()).or_default() += 1;
            let patches: Vec<Value> = d
                .patches
                .iter()
                .filter(|p| p.patch <= plate_list[p.region].patches().len())
                .map(|p| {
                    let s = &plate_list[p.region].patches()[p.patch - 1];
                    *patch_reasons
                        .entry(format!("ring{} {}", s.ring, p.reason))
                        .or_default() += 1;
                    json!({"region": p.region, "patch": p.patch, "ring": s.ring,
                           "station": s.station, "centre_m": s.centre,
                           "drawn_px": label_px[p.region][p.patch - 1][0],
                           "drawn_valid_px": label_px[p.region][p.patch - 1][1],
                           "pixels": p.pixels, "paintable": p.paintable_pixels,
                           "reason": p.reason, "plate_median": p.plate_median,
                           "frame_median": p.frame_median, "plate_mad": p.plate_mad,
                           "difference_mad": p.difference_mad,
                           "spread_limit_codes": p.spread_limit_codes})
                })
                .collect();
            frames.push(
                json!({"frame": n, "reason": why, "patches_seen": fit.patches_seen,
                "patches_used": fit.patches_used, "ring2_evidence": fit.ring2_evidence,
                "truth_light_gain": line["light_gain"], "patches": patches}),
            );
        }
        println!(
            "R25_TWIN {id}@{which} {} {}",
            json!(counts),
            json!(patch_reasons)
        );
        rows_out.push(json!({"row": id, "clip": which, "shot": shot,
            "graphic_m": plate_list.iter().map(|p| p.region().graphic).collect::<Vec<_>>(),
            "frame_reasons": counts, "patch_reasons": patch_reasons, "frames": frames}));
    }
    std::fs::write(
        out_path,
        serde_json::to_string_pretty(&json!({
            "scope": "R25 per-patch fit reasons on tuning-row twins (offline diagnostic, not acceptance or selection)",
            "rows": rows_out,
        }))
        .unwrap()
            + "\n",
    )
    .unwrap();
}
