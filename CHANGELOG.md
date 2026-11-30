# Changelog

Milestone releases of noTele. Each tag is approved by Caleb (D-016). Measured values, their host and evidence class are in `docs/STATUS.md`; decisions in `docs/DECISIONS.md`.

## v0.1.0: M1, field and camera maths, synthetic generator

Phase 1, milestone M1 (docs/PLAN.md, cards M1-01 to M1-07). Done when one command produces the synthetic clip set with ground truth, and the true camera draws a line that matches the rendered field within 0.1 px (brief §7).

Added:

- Workspace gates and test reports (M1-01): crate-dependency, type-ownership, sport-term and licence lints; JSON test reports with evidence classes, verified by `notele-tools report verify`; `scripts/ci-local.sh` as the one CI gate. The Phase 0 spike was removed from `main` (it stays at tag `p0`).
- Projection, surface and lens maths in `notele-core` (M1-02): the one `Projection` (pinhole, Brown-Conrady `k1`/`k2`, safeguarded inverse), mount attitude, lens profiles over focal length, and flat, crowned and survey-grid surfaces, with the T-CONV maths checks.
- Sport-data format and the NCAA, NFL and NFHS presets (M1-03), plus a toy sport for the one-engine rule; `notele-tools sport check`.
- Synthetic generator (M1-04): `notele-tools synth` renders a preset's field through the one projection with camera paths, occluders, motion blur and noise, and writes v210 QuickTime with per-frame ground truth and exact mattes (D-022).
- GPU drawing of field-anchored stripes and areas in `notele-render` on `wgpu` (M1-06), checked against the `f64` projection (T-CONV GPU part).
- The `SYN-P1` suite, its manifest and checksums, `synth verify`, and T-SYNLINE (`notele-tools eval synline`) on every frame (M1-05, D-024).

Not in this release: live video input or output, tracking, the matte keyer, the operator application. Nothing has run on the target machine yet (Linux with an NVIDIA GPU).
