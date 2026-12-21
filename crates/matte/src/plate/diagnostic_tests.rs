use super::*;

#[test]
fn diagnostic_fit_is_identical_and_reports_patch_eligibility() {
    let y: Vec<u16> = (0..64).map(|i| 300 + 4 * i).collect();
    let cb = vec![512; 32];
    let frame = FrameView::Planar16(PlanarFrame {
        width: 64,
        height: 1,
        y: &y,
        cb: &cb,
        cr: &cb,
    });
    let view = PlateView {
        width: 64,
        height: 1,
        y: y.iter().map(|v| f32::from(*v) - 4.0).collect(),
        cb: vec![512.0; 64],
        cr: vec![512.0; 64],
        valid: vec![1; 64],
        patch: (0..64).map(|i| (i / 16 + 1) as u8).collect(),
        support: None,
    };
    let raw = vec![1.0; 64];
    let ordinary = fit_correction_regions(&frame, &[&view], &raw).unwrap();
    let (fit, detail) = fit_correction_regions_diagnostic(&frame, &[&view], &raw).unwrap();
    assert_eq!(ordinary, fit);
    assert_eq!(detail.patches.len(), 16);
    assert_eq!(
        detail.patches.iter().filter(|p| p.reason == "used").count(),
        4
    );
    assert!(
        detail.patches[..4].iter().all(|p| p.pixels == 16
            && p.paintable_pixels == 16
            && p.residual_codes.unwrap() < 0.001)
    );
    assert!((fit.correction.unwrap().offset[0] - 4.0).abs() < 0.001);
    let mut bad = raw;
    bad[..16].fill(0.0);
    let (fit, detail) = fit_correction_regions_diagnostic(&frame, &[&view], &bad).unwrap();
    assert!(fit.correction.is_none());
    assert_eq!(detail.patches[0].reason, "colour_gate");
    assert_eq!(detail.patches[4].reason, "no_samples");
}
