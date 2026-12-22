//! R21 (rayleigh's R20 item 3): attribute the checked fit's per-frame time to
//! the sensor-patch set. Same measurement as the R17 timing test, plus per
//! frame the patches in view, admitted (passed draw-time admission), used
//! after the final refit, and the four-subset enumeration size C(admitted, 4)
//! that the feasibility and plate-range checks walk. Compiles unchanged on
//! c7b29f3 (pre-D-060) and on the D-060 head, so the same file runs on both
//! sides of the interleaved comparison. Offline diagnostic; not acceptance.
use super::*;
use std::path::PathBuf;
use std::time::Instant;

fn choose4(n: u64) -> u64 {
    if n < 4 {
        0
    } else {
        n * (n - 1) * (n - 2) * (n - 3) / 24
    }
}

#[test]
#[ignore = "explicit R21 timing attribution on already-opened clips; not acceptance"]
fn r21_checked_fit_timing_attribution() {
    let clip_root = PathBuf::from(std::env::var("NOTELE_R21_TIMING_CLIP_ROOT").unwrap());
    let plate_root = PathBuf::from(std::env::var("NOTELE_R21_TIMING_PLATES").unwrap());
    let label = std::env::var("NOTELE_R21_TIMING_LABEL").unwrap();
    let root = crate::workspace::root().unwrap();
    let mut out = Vec::new();
    for rel in std::env::var("NOTELE_R21_TIMING_CLIPS").unwrap().split(':') {
        let dir = clip_root.join(rel);
        let mut clip = crate::matte::clip::SynthClip::open(&dir).unwrap();
        let court = clip.clip["preset"]["name"].as_str().unwrap().to_owned();
        let rs =
            crate::matte::eval::clip_regions(&clip.clip, &root.join("data/graphics/bb-test.toml"))
                .unwrap()
                .unwrap();
        let preset =
            crate::matte::load_preset(&root.join(format!("data/keyer/syn-{court}.toml"))).unwrap();
        let params = preset.difference.unwrap();
        let session = Session::from_dir(&plate_root.join(rel), &rs, &preset).unwrap();
        let frames = clip.clip["frames"].as_u64().unwrap() as u32;
        let mut per_frame = Vec::new();
        for n in 0..frames {
            let truth = clip.truth(n).unwrap();
            let cam = clip.camera(&truth).unwrap();
            let (pic, _) = clip.read_frame(n, &truth).unwrap();
            let drawn: Vec<_> = session
                .regions
                .iter()
                .map(|r| plate::draw(&r.plate, &cam, &clip.surface, 0))
                .collect();
            let views: Vec<_> = drawn.iter().collect();
            let frame = FrameView::Planar16(PlanarFrame {
                width: pic.width,
                height: pic.height,
                y: &pic.y,
                cb: &pic.cb,
                cr: &pic.cr,
            });
            let raw = notele_matte::reference::raw_key(&frame, &session.lut);
            let start = Instant::now();
            let fit = plate::fit_correction_regions_checked(&frame, &views, &raw, &params).unwrap();
            let ms = start.elapsed().as_secs_f64() * 1e3;
            // Counts from the diagnostic twin of the same fit, untimed.
            let (dfit, d) =
                plate::fit_correction_regions_checked_diagnostic(&frame, &views, &raw, &params)
                    .unwrap();
            assert_eq!(dfit.correction, fit.correction);
            let admitted = d
                .patches
                .iter()
                .filter(|p| p.reason == "used" || p.reason == "consensus_outlier")
                .count() as u64;
            per_frame.push(json!({
                "frame": n,
                "checked_fit_ms": ms,
                "in_view": d.patches.iter().filter(|p| p.reason != "no_samples").count(),
                "admitted": admitted,
                "used": fit.patches_used,
                "subsets": choose4(admitted),
                "applied": fit.correction.is_some(),
                "reason": if fit.unsupported_reason.is_empty() { d.failure_reason } else { fit.unsupported_reason },
            }));
        }
        let row = json!({"label": label, "clip": rel, "court": court, "frames": per_frame});
        println!(
            "R21_TIMING {}",
            json!({"label": label, "clip": rel, "frames": frames})
        );
        out.push(row);
    }
    std::fs::write(
        std::env::var("NOTELE_RESET_DIAG_OUT").unwrap(),
        serde_json::to_string_pretty(&json!({
            "scope": "R21 timing attribution on already-opened clips; release build, one thread; not acceptance",
            "label": label,
            "clips": out,
        }))
        .unwrap()
            + "\n",
    )
    .unwrap();
}
