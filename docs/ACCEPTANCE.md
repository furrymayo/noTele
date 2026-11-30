# Acceptance

Owned by card P0-D (brief §9.5). Status: **approved at the Phase 0 gate** (D-015). Each test is built by the card named in its "Built by" field (docs/PLAN.md); the tests that gate M1 exist (T-ONE-ENGINE in its static part only), and their measured values are in docs/STATUS.md ("M1 release"). The later tests do not exist yet. The brief §6 starting targets are kept as written. Where this document adds a target or a tighter definition it says so and why. Nothing is relaxed.

## 1. Rules for every test

- **Values, not verdicts** (brief §2.4). Every test writes a JSON report under `reports/<test-id>/<run>.json` (outside git) with: test id, commit, host, evidence class (SPEC §17.3), dataset id and checksum, every metric value, the threshold, and pass, fail or `not-run`. The pass line in CI is computed from the report, never typed by hand.
- **Evidence class is part of the result** (brief §2.5). A test whose threshold needs target or HIL evidence reports `not-run` on lower classes. It never passes on developer or CI evidence. A simulation result is never reported as working on hardware.
- **Datasets** (ids used below):
  - `SYN-P1`: the Phase 1 synthetic suite from `notele-tools synth` (M1-04/M1-05). Deterministic from a seed; exact camera, lens, surface and matte ground truth per frame. Sub-suites: `SYN-STATIC` (static camera, noise and turf variation only), `SYN-MOTION` (pans, zooms, whip pans), `SYN-OCCL` (moving occluders), `SYN-GATEOFF` (shots that must gate off: crowd, tight with no markings, whip pans, mount shift, extender), `SYN-AMBIG` (identity traps: tight shots where only repeated markings are visible).
  - `REAL-ANN`: Caleb's clean camera clips under `testdata/real/` (outside git; manifest and checksums in git), with frames annotated by `notele-tools annotate` (M2-02): field points and the true line positions. Split into a tuning set and a held-out set fixed before M3 tuning starts; held-out results are the ones reported.
  - `REAL-GATEOFF`: annotated real segments that must gate off (crowd, tight no-marking, whip pans).
  - `HIL`: the production machine with its SDI hardware, run by Caleb with one command (`scripts/hil/*.sh`), writing a report he hands back.
  - `NDI-LIVE`: a live NDI source selected at run time (SPEC §12.3), received on the Linux + NVIDIA machine. Results are target class, labelled "input: NDI, 8-bit source" when the sender is 8-bit (D-017), and say whether the picture was a field view (line-placement results count only on one, D-019).
- **Counting frames.** "Graphic-frame" = one field graphic on one output frame. Rates are per graphic-frame unless stated.
- **Repeatability.** Every target-class timing test runs at least 3 times; the report gives every run and the worst run decides.

## 2. Accuracy and stability

### T-SYNLINE: true camera draws the line onto the rendered field (M1 done-when)

- Metric: for every frame of `SYN-P1`, the distance in pixels between the centre line of a GPU-drawn stripe (projected with the ground-truth camera through `notele-core` projection) and the centre line of the same marking as rendered by the generator, sampled every 8 px along the stripe.
- Method (D-024): the generator side is its clean pass of the frame, proved to be the suite's own rendering by its hash in `truth.jsonl`; each rendering's centre is the midpoint of its two edges recovered by area accounting about a fully covered pixel, so edge midpoint is compared with edge midpoint (the perspective term between edge midpoint and projected centre line does not enter). Thin samples (either rendering has no fully covered pixel in the window) use the coverage centroid on both sides, are **included** in the max and counted separately. Cross-sections touched by any other paint, near a stripe end, off the raster or beyond the valid radius are left out and counted. Reported per sub-suite: max, RMS, sample and thin counts, the generator's `unusable_px` and `fallback_px`.
- Threshold: max <= **0.1 px** over all samples (brief §7 M1).
- Evidence: CI (lavapipe) on the reduced set (`synth suite SYN-P1 --set ci`); the full set at developer or target class. Built by M1-05 (`notele-tools eval synline`); M1-06's `T-SYNLINE.analytic` (drawn stripe against its analytic edges) stays as a supplementary check. Gates M1.

### T-CONV: one coordinate convention, one projection

- Checks (SPEC §4.7, §4.8): project then back-project then intersect with the surface returns the point within 1e-6 m; optical axis projects to the principal point within 1e-9 px; a level camera at pan 0 sees `+x` right and `+z` up; GPU projection agrees with the `f64` reference within 0.05 px on `SYN-P1` camera poses; distortion inverse converges inside `max_valid_radius`.
- Static check: no crate other than `notele-core` defines a camera, pose, point, lens or projection type (a `notele-tools lint-types` check over the workspace).
- Threshold: all pass. Evidence: CI. Built by M1-02 (maths), M1-06 (GPU), M1-01 (static check). Gates M1.

### T-ACC-SYN: solver accuracy on synthetic

- Metric: reprojection error at the line. For each frame where the solver publishes a measured pose, project sample points every 0.5 m along each visible field graphic with the solved camera and with the true camera; error = image distance. Report RMS, p95 and max per sub-suite.
- Threshold: RMS <= **1.0 px** on `SYN-STATIC` and `SYN-MOTION` (brief §6).
- Added (not in the brief): report the same error converted to the field along the graphic's sensitive axis (SPEC §8.2), in inches, p95 and max. No threshold of its own; it feeds T-WRONG and T-CONFCAL.
- Evidence: CI on a reduced clip set, target for the full set. Built by M3-06. Gates M3.

### T-ACC-REAL: solver accuracy on annotated real frames

- Metric: as T-ACC-SYN, against annotated field points and annotated line positions in `REAL-ANN` (held-out set).
- Threshold: RMS <= **2.5 px** (brief §6).
- M2 variant: in M2 the pose comes from hand calibration (annotated points, no tracker). The same threshold applies to show the field model, lens model and compositor are right before tracking is added.
- Evidence: developer or target (offline; timing does not matter). Built by M2-07 (hand calibration) and M3-06 (tracker). Gates M2 and M3. Needs Caleb's footage.

### T-JIT: jitter with a static camera

- Metric: on static-camera segments (`SYN-STATIC`, and `REAL-ANN` segments marked static), the frame-to-frame change of the projected position of each line sample point, RMS over the segment. Measured on the poses actually used for output (measured or predicted).
- Threshold: RMS < **0.25 px** (brief §6).
- Evidence: CI (reduced) and developer or target. Built by M3-06. Gates M3.

## 3. Never air a wrong line

### T-WRONG: zero wrong-line frames

- Definition (brief §6): a wrong-line frame is an output frame on which a visible field graphic (alpha above 1/255 anywhere) has any sample point more than **6 in (0.1524 m)** on the field from where it belongs. "On the field": the distance between the true field point under the drawn pixel and the graphic's true field position, along the graphic's sensitive axis (along `x` for a stripe across the field).
- Datasets: all of `SYN-P1` including `SYN-GATEOFF` and `SYN-AMBIG`; `REAL-ANN` and `REAL-GATEOFF`; plus `Offline`-mode fault injection (SPEC §3.5): analysis late by 1 to 20 frames, analysis killed mid-clip, a forced wrong identity hypothesis, a mount shifted by 0.1 to 1 degree.
- Threshold: **0** wrong-line frames, over at least **1 000 000** synthetic graphic-frames (full suite) and every annotated real frame. Also reported: the fraction of frames on `SYN-GATEOFF` and `REAL-GATEOFF` where graphics were visible (should be 0) and the availability on normal shots (fraction of usable frames with graphics on; no threshold, reported so that a gate that never shows anything is visible).
- Full suite (raised from 100 000 by review finding F4): at least 1 000 000 synthetic graphic-frames from at least 1 000 independently seeded clips, covering every sub-suite and every fault injection above. Frames are generated from their seeds and evaluated as a stream, never stored (a million 1080p 10-bit frames would be about 8 TB). It runs on demand (`cargo run -p notele-tools --release -- eval wrong --suite SYN-P1 --full`), on developer or target class, **not in CI**; CI runs the reduced set. M3 gates on a full-suite report at the reviewed commit; the real-time variant below uses its own clips.
- Statistical bound, stated in every full-suite report: zero wrong frames in `n` graphic-frames bounds the wrong-frame rate at `-ln(0.05) / n` (95 % one-sided). For `n` = 1 000 000 that is **3.0e-6 per graphic-frame**: for one graphic visible through a whole 3-hour game (about 647 000 frames at 59.94) that rate allows about 2 wrong frames, against about 19 for the old 100 000-frame minimum. Consecutive frames of a clip are correlated, so the report also gives the clip-level bound (zero clips with a wrong frame in `m` clips: `-ln(0.05) / m` per clip, 3.0e-3 for `m` = 1 000) and the actual `n` and `m`.
- Real-time variant: the same check on output files from a `RealTime` run on the target, where lateness is natural (built by M4-06).
- Evidence: CI (reduced), developer or target (full suite, on demand). Built by M3-05 and M3-06. Gates M3; real-time variant gates M4.

### T-CONFCAL: the confidence estimate is honest

- Metric: on `SYN-P1` and `REAL-ANN`, the fraction of graphic-frames where the true field error is at or below the published `e95_m` (SPEC §8.2).
- Threshold, calibration: >= **95 %** on every sub-suite. Added by this document: the gate relies on `e95_m`, so it must be shown to be calibrated.
- Threshold, tails (tightened by review finding F5 to match the gate's margin, SPEC §8.4):
  - full synthetic suite (the T-WRONG full suite, at least 1 000 000 graphic-frames): true error above `1.5 x e95_m` on at most **1e-5** of graphic-frames, and above `2 x e95_m` on **none**;
  - `REAL-ANN` (too few frames for a 1e-5 rate): above `2 x e95_m` on none; the count above `1.5 x e95_m` reported;
  - CI (reduced set): above `2 x e95_m` on none; the count above `1.5 x e95_m` reported. The pass line for the 1e-5 tail is the full suite.
- **Margin to the 6 in limit.** A visible graphic has `e95_m` at or below 3 in (`fade_e95_m`) on steady frames, and at most 4 in (`cut_e95_m`) on its fade-out frames. The 6 in limit is therefore at least 2 x `e95_m` on steady frames and at least 1.5 x `e95_m` on fade-out frames. T-CONFCAL bounds exactly those two tails: on the full synthetic suite (at least 1 000 000 graphic-frames), true error above 1.5 x `e95_m` on at most 1e-5 of graphic-frames, and never above 2 x `e95_m`.
- Also reported: the actual coverage (fraction at or below `e95_m`) per sub-suite and the safety factor in use (SPEC §8.2). Meeting the tails needs a deliberately conservative `e95_m`, so coverage well above 95 % is expected; the cost shows as availability in T-WRONG.
- Evidence: CI (reduced) and developer. Built by M3-05. Gates M3.

### T-FADE: gate behaviour

- Checks the SPEC §8.4 state machine frame by frame with scripted confidence sequences: each cut condition removes the graphic on the same frame; fade-out completes in 3 frames; re-show needs 15 good frames then a 10-frame fade-in; the identity-epoch change cuts; the operator fade multiplies with the gate.
- Threshold: all scripted sequences match exactly. Evidence: CI. Built by M3-05. Gates M3.

### T-REACQ: re-acquire

- Metric: on clips that leave a usable shot and return to one (whip pan away and back, crowd shot and back, tight no-marking and back), the time from the first usable frame (SPEC §8.5 definition, from ground truth) to the first frame with the graphic fully visible.
- Threshold: <= **1 s (60 frames)** (brief §6) on p95 of events, and no event over 2 s. Fade-in and hysteresis are included in the time.
- Evidence: CI (reduced synthetic), developer (real). Built by M3-06. Gates M3.

## 4. The output clock

### T-LAT: fixed latency, measured to the frame

- Method (HIL): `scripts/hil/latency.sh` loops SDI out to SDI in with a frame-numbered test pattern from the engine's own generator, and measures connector-to-connector latency per frame for 10 minutes. With house reference connected and without.
- Threshold: latency equals the configured `L` on **every** frame (constant, brief §6), and `L <= 5` frames. Report `L` and the measured device lead (which decides 4 or 5, SPEC §5.2).
- File variant (target): in `RealTime` file mode, the output frame index equals input index + `L` for every frame (T-RTFILE covers it).
- **NDI variant (target, timestamp; added by D-019):** `scripts/hil/ndi-latency.sh` receives a selected NDI source (`NDI-LIVE`) for 10 minutes and checks from the per-frame records that the output frame index equals input index + `L` on every frame, and reports the host latency (NDI receive timestamp to NDI send timestamp) per frame. Labelled "T-LAT (NDI, timestamp)": it is not connector-to-connector latency, and the sender's and receiver's own buffering and the network are outside it. It gates the initial live build (M4-08), never M4.
- Evidence: HIL (SDI). Built by M4-09 (SDI) and M4-08 (NDI variant). Gates M4 (SDI). Needs Caleb's hardware.

### T-RTFILE: file to file faster than real time on the target

- Method: `notele-tools bench rtfile` runs the full pipeline (video core, analysis, render, all processes) on a 10-minute `SYN-MOTION` clip and a 10-minute real clip in `RealTime` mode at 59.94, then in unthrottled mode.
- Thresholds: unthrottled throughput >= **1.25x** real time (added: margin so real time is not on the edge); in `RealTime` mode zero output frames missed and per-stage p99 within the SPEC §5.3 budgets; analysis rate reported (no threshold; if it is below 59.94 the prediction share is reported). Per-stage mean, p95, p99, max in the report.
- **Output codec (added by D-018).** The report names the output codec and how it is encoded (in-process or child process, encoder threads). The pass run writes a lossless or raw test output, so the check measures the engine and not a file encoder; the live output has no file encoder (SPEC §12.2). A ProRes output run is reported next to it, with no threshold. Reason: on the dev machine the spike's ProRes encode, not the GPU, kept file to file below real time (docs/STATUS.md, Framework 16).
- Evidence: **target only** (Linux x86_64 + NVIDIA). Built by M4-06. Gates M4. Needs the bench box or the dev machine.

### T-LAYER: layer deadline behaviour

- Method: inject render delays (0 to 40 ms, random, 1 % of frames) and analysis delays in `RealTime` mode. **Analysis is always active** (running at full rate on the same GPU, SPEC §5.5); a run with analysis stopped is a reference, never the pass run. Also a run with detection forced to overrun into the render window.
- Threshold: every frame whose layer missed the deadline goes out clean (bit-exact to input) and is counted; no late layer is ever applied to a later frame; output frame count and latency unchanged. Added (SPEC §5.5): without injected render delays, layer misses are counted and the render stage p99 with analysis loaded is reported next to the idle reference.
- Evidence: target. Built by M4-04. Gates M4.

### T-SOAK: zero dropped or repeated frames over 4 hours

- Method (HIL): `scripts/hil/soak.sh` runs SDI in to SDI out with tracking and graphics live on a looping real clip (from a playout source) for 4 hours, comparing the frame-numbered output against the input; logs device counters, layer misses and restarts. With house reference.
- Threshold: **0** dropped and **0** repeated frames in 4 h (brief §6); latency constant over the run. Layer misses reported (no threshold here; T-LAYER covers behaviour).
- NDI: not soaked for M4 (no reference, so slips against the sender's clock are expected and counted, SPEC §5.1); a soak over NDI may be run and reported, never as T-SOAK's pass.
- Evidence: HIL. Built by M4-11. Gates M4. Needs Caleb's hardware and about 4 hours.

## 5. Video survives a crash

### T-CRASH: kill anything except the video core

- Method: in `RealTime` mode (file I/O on target; NDI input on target, `NDI-LIVE`; SDI on HIL), kill each non-video-core process with `SIGKILL`, and separately freeze it (`SIGSTOP`), 20 times each at random points: analysis, render, control, operator app, supervisor; also kill both GPU processes together (GPU-loss stand-in). All of it runs under the SPEC §3.3 systemd units (user units on the bench box, the installed system units on HIL), so a supervisor kill goes through systemd's restart path.
- systemd cases, 20 times each: `systemctl restart notele-supervisor`; `systemctl stop notele-supervisor`, then `start` after 5 s; `SIGKILL` of the supervisor's main process.
- Thresholds: output frame count, cadence and latency unchanged through every event (zero missed frames); no frame shows a stale or frozen layer; graphics are back (fully visible) within **2 s** of the kill for analysis and render (brief §7 M4); for control, graphics are unchanged throughout. Report restart time per process.
- Added (SPEC §3.3, review finding F1): **`systemctl restart` of the supervisor leaves output ticking.** In every systemd case the video core's pid and `RunId` are unchanged (`systemctl show -p MainPID,NRestarts notele-video@<channel>` before and after) and the output thresholds above hold; graphics are back within 2 s of the supervisor's start (stop case) or of the event (restart and kill cases).
- Static part (CI): the shipped unit files pass the SPEC §3.3 lint: no `PartOf=`, `BindsTo=`, `Requires=` or `Requisite=` from a video unit to the supervisor unit, only `Wants=`/`After=` from the supervisor to video units, `StartLimitIntervalSec=0` on both, and none of `PrivateDevices=`, `RemoveIPC=yes`, `DynamicUser=`.
- Evidence: target (file; NDI input, M4-08), HIL (SDI); CI for the static part. Built by M4-05. Gates M4.

### T-VCORE: video-core failure

- Method (HIL): kill the video core; record what the output shows and for how many frames, and the time to clean output after restart; repeat in fill-and-key mode if that mode is chosen. NDI variant (target, `NDI-LIVE`): the same kill with an NDI input and output, recording what a downstream NDI receiver shows and the time until the restarted video core is receiving and sending again.
- Threshold: reported values (no pass threshold in Phase 1: this is the documented single point of failure, SPEC §3.2); restart time feeds the RUNBOOK bypass section. Evidence: HIL (SDI), target (NDI variant). Built by M4-09 (SDI) and M4-08 (NDI variant).

### T-INPUT: input loss and wrong format

- Method: remove and restore the input; feed a different format. NDI variant (added by D-019): stop and restart the sender; switch the sender to another format (for example 1080i59.94 or 720p59.94); re-select another source on the running video core (SPEC §12.3); start without the NDI runtime.
- Threshold: output keeps ticking (black frames) with no gap; graphics cut on the first bad frame; tracking re-acquires after restore (T-REACQ applies). NDI variant, also: the wrong format raises the alarm without a crash and recovers when the format returns; re-selection needs no video-core restart (pid and `RunId` unchanged); without the runtime the video core runs and reports "NDI unavailable". Evidence: target (simulated input loss in the file backend; NDI variant on `NDI-LIVE`) and HIL (SDI). Built by M4-02, M4-07 (NDI) and M4-09 (SDI).

### T-IPC: protocol and ring safety

- Checks: torn reads detected and discarded under a stress writer; version mismatch refuses to attach; no producer blocks on a slow consumer (writer timing unchanged with a stalled reader). Evidence: CI. Built by M4-01. Gates M4.

### T-CRATES: dependency direction

- Check (SPEC §16): `cargo metadata` graph has no path from `notele-engine` to `notele-vision`, `notele-matte`, `notele-render`, `wgpu` or `ort`; `notele-core` public items expose no third-party types. Evidence: CI. Built by M1-01. Gates M1 and every later milestone.

## 6. Picture, audio and data correctness

### T-PASS: passthrough is bit-exact

- Check: every sample under zero layer alpha equals the input sample, on every frame of every test run that writes output; with no graphics the whole output equals the input. Written samples stay within codes 4 to 1019.
- Both frame layouts (SPEC §6.3): `Planar16` and `V210`. Added (SPEC §11.3, review finding F3): a **V210 tile-edge case** with graphics that cross tile column edges and soft edges ending exactly on them; every sample of every 6-pixel group outside the layer, including groups that touch a tile edge, is bit-exact, and the mixed samples equal the `Planar16` result for the same frame.
- Threshold: 0 changed samples outside the layer (the spike's check, D-007, made permanent). Evidence: CI and every later class. Built by M2-05 (offline compositor), M4-02 (video core). Gates M2 and M4.

### T-FILEIO: frame-accurate file boundaries (D-012)

- Check: every output file written by the engine or tools has the expected frame count, 60000/1001 rate, 10-bit 4:2:2 format and BT.709 tags, verified by `ffprobe` and `framemd5` against the reference path. Includes a regression test for the end-of-stream frame loss seen on GStreamer 1.24.2.
- Threshold: exact match. Evidence: CI. Built by M2-06. Gates M2.

### T-AV: audio and ancillary data with the same delay

- Method: a test signal with a per-frame audio click and per-frame VANC and timecode packets; measure output offset relative to video.
- Threshold: audio offset **0 samples**; every ancillary packet present on the same frame and line with the same payload; timecode continuous. NDI variant: audio offset 0 samples; NDI carries no SMPTE ancillary data, so the report says "no ancillary data" instead of passing the ancillary checks (SPEC §6.4). Evidence: target (file, embedded in the frame ring; NDI variant on `NDI-LIVE`), HIL (SDI embedded audio and VANC). Built by M4-02, M4-07 (NDI) and M4-09 (SDI). Gates M4.

### T-NDI: NDI backend contract (added by D-019)

- Checks (SPEC §6.1, §12.3): discovery lists the senders the runtime finds, and a source given by hand (name or address) is received when discovery is blocked; an 8-bit 4:2:2 source is widened with `c10 = c8 * 4` (codes 16, 128, 235, 240 become 64, 512, 940, 960; every output sample under zero layer alpha equals the widened input, T-PASS); a 10-bit source passes unchanged; a frame-accurate loop through another NDI receiver or sender keeps frame count and order (T-FILEIO-style checks); the default build has no NDI dependency (feature off), and the `ndi` build without the runtime starts and reports "NDI unavailable".
- Threshold: all pass. Evidence: developer or CI (widening and no-runtime cases, unit-tested with synthetic frames), target (`NDI-LIVE`: discovery, manual source, loop). Built by M4-07. Gates the initial live build (M4-08).

### T-MATTE: occlusion matte

- Metric: on `SYN-OCCL` (exact mattes) and on annotated real frames with occluder masks (M2-02 annotator), per-pixel error of the matte inside the graphics footprint: the fraction of occluder pixels keyed paintable (painted over a player) and of field pixels keyed foreground (holes in the line).
- Definitions (clarified by D-026, card M2-04; the thresholds are unchanged). **Footprint**: the pixels whose centre ray, through the frame's truth camera (pose and lens from `truth.jsonl`, through `notele-core`'s projection, unprojection and surface intersection, occluders ignored), meets the surface inside the field model's extent (`clip.json`): everywhere a field graphic of the sport can be drawn; it is passed to the keyer as its footprint mask, so `MatteStats` are exercised too. Per pixel, `m` = truth matte value / 65535 = occluder weight (1 = occluder, D-022 c) and `k` = the GPU keyer's filtered matte / 65535. Summed over all footprint pixels of all frames (`F` = footprint pixel count), the **soft, weighted** metrics `occluder_painted = Σ m k / F` and `field_holes = Σ (1 - m)(1 - k) / F` are the gate; motion-blurred and anti-aliased edges count by their weight. Reported, not gated: `Σ m k / Σ m`, `Σ (1 - m)(1 - k) / Σ (1 - m)`, hard counts on pure pixels (`m` exactly 0 or 1) with `k >= 0.5` / `k < 0.5`, `occluder_px = Σ m`, the worst frame per clip, the share of `occluder_painted` by occluder colour, the keyer's rough GPU cost per frame, and the GPU `MatteStats` against a CPU recount (an integrity check: exact). Integrity failures fail the run whatever the numbers: a decoded frame whose hash differs from `truth.jsonl`, a missing truth or matte file, a size mismatch, an invalid preset, fewer than one footprint pixel in total. One committed preset (`data/keyer/syn-p1.toml`) serves all of `SYN-OCCL`; it is never tuned per clip.
- Thresholds (added; the brief has no number): occluder-painted <= **0.5 %** and field-holes <= **2 %** of footprint pixels on synthetic; on real frames reported per preset and lighting condition, with a provisional threshold of 2 % and 5 % to be fixed with M2 evidence. Plus Caleb's visual sign-off on an M2 contact sheet ("keeps players in front of the line", brief §7 M2).
- Evidence: CI (synthetic: the reduced set's `SYN-OCCL` clip on lavapipe, `notele-tools eval matte`; the full `SYN-OCCL` set at developer or target class), developer (real). Built by M2-04. Gates M2.

## 7. One engine, conventions, process

### T-ONE-ENGINE: a sport is data

- Check: load a toy non-football sport file (rectangular field, one repeated marking family, two rule graphics) and draw its graphics through the same pipeline on a synthetic clip, with no code change; the football graphics (first-down, scrimmage, goal-to-go, fourth-down colour, red-zone tint) are produced only by the football sport file.
- Threshold: the toy sport passes T-SYNLINE; a code search finds no sport-specific identifiers in engine crates (`notele-tools lint-sport`). Evidence: CI. Built by M1-03 and M5-02. Gates M1 and M5.

### T-SETTINGS, T-DIAG: hardening

- T-SETTINGS: settings and show files survive `SIGKILL` and power-cut simulation during writes (atomic replace), and old versions migrate; corrupt files fall back to the last good version. Built by M6-01.
- T-DIAG: the diagnostics bundle collects logs, versions, settings and the last reports, contains no credentials (checked by the hygiene patterns) and is written when the disk is nearly full without blocking the video core. Built by M6-02.
- Evidence: CI. Gate M6.

### T-UI-HALF: the recorded-half run (M5 done-when)

- Method: Caleb runs a recorded half from the operator app and a Stream Deck, through Companion, without editing a config file. The run is logged through the control API (every command, every gate state).
- Threshold: Caleb's sign-off, plus zero T-WRONG violations in the logged output and zero config-file edits. Evidence: target or HIL. Built by M5-09. Gates M5. Needs Caleb.

### T-REPORT, T-EVIDENCE, T-LICENCE, T-HYGIENE: process checks

- T-REPORT: every test above writes the report format of §1; CI fails a test that does not.
- T-EVIDENCE: a test requiring target or HIL evidence cannot report pass from a lower class (unit-tested in the report harness).
- T-LICENCE: every dependency in `Cargo.lock` and every model, dataset and asset has an entry in `THIRD_PARTY.md` with a licence allowed by the gate in docs/PLAN.md (`cargo deny`-style check plus a manifest check); none from the "do not use" list.
- T-HYGIENE: `scripts/check-hygiene.sh` passes on every push (AGENTS.md rule 9).
- Evidence: CI. Built by M1-01. Gate every milestone.

## 8. Where the brief's targets meet the wrong-line rule

This is arithmetic, not a measurement. Pixel targets do not bound field error by themselves, because one pixel covers more of the field in a wide shot. A stripe across the field seen in a wide shot that spans 80 yd of the field in 1920 px has about 24 px per yard, so 6 in is about 4 px and the gate's 3 in fade threshold about 2 px. A pose that meets the real-footage target of 2.5 px RMS can therefore put the line on the fade threshold in very wide shots. The design answer is rule 1: those frames fade (missing is fine, wrong is not), and T-WRONG and T-CONFCAL prove the fade happens. The T-CONFCAL tails (SPEC §8.2, §8.4) make `e95_m` deliberately conservative, by a safety factor of about 1.5 even for Gaussian errors; the 3 in fade threshold then corresponds to about 2 in of tight 95th-percentile error, about 1.3 px in the 80 yd shot above, so the availability cost in wide shots is larger than the raw pixel numbers suggest. The cost is availability in very wide shots. T-WRONG reports availability per shot width so the trade-off is visible, and docs/PLAN.md asks Caleb whether that is acceptable for the first live use.

## 9. Index: test -> milestone

| Test | Built by | Gates | Evidence needed for pass | Caleb input |
|---|---|---|---|---|
| T-SYNLINE | M1-05 (supplementary `T-SYNLINE.analytic`: M1-06) | M1 | CI | — |
| T-CONV | M1-02, M1-06, M1-01 | M1 | CI | — |
| T-CRATES | M1-01 | M1+ | CI | — |
| T-REPORT, T-EVIDENCE, T-LICENCE, T-HYGIENE | M1-01 | all | CI | — |
| T-ONE-ENGINE | M1-03, M5-02 | M1, M5 | CI | — |
| T-ACC-REAL (hand calibration) | M2-07 | M2 | developer | footage |
| T-MATTE | M2-04 | M2 | CI + developer + sign-off | footage, sign-off |
| T-PASS | M2-05, M4-02 | M2, M4 | CI | — |
| T-FILEIO | M2-06 | M2 | CI | — |
| T-ACC-SYN | M3-06 | M3 | CI / target | — |
| T-ACC-REAL (tracker) | M3-06 | M3 | developer | footage |
| T-JIT | M3-06 | M3 | CI / developer | footage |
| T-WRONG | M3-05, M3-06, M4-06 | M3, M4 | CI / developer / target | footage |
| T-CONFCAL | M3-05 | M3 | CI / developer | footage |
| T-FADE | M3-05 | M3 | CI | — |
| T-REACQ | M3-06 | M3 | CI / developer | footage |
| T-IPC | M4-01 | M4 | CI | — |
| T-LAYER | M4-04 | M4 | target | Linux + NVIDIA machine |
| T-CRASH | M4-05 | M4 | target, HIL (unit-file lint: CI) | machine, hardware |
| T-RTFILE | M4-06 | M4 | target (output codec named, D-018) | Linux + NVIDIA machine |
| T-NDI | M4-07 | initial live build (M4-08) | developer / CI / target | NDI source, NDI runtime |
| T-LAT (NDI, timestamp) | M4-08 | initial live build (M4-08) | target | NDI source |
| T-LAT | M4-09 | M4 | HIL | SDI hardware, run script |
| T-VCORE | M4-08 (NDI), M4-09 (SDI) | (reported) | target (NDI), HIL (SDI) | NDI source; SDI hardware |
| T-INPUT | M4-02, M4-07 (NDI), M4-09 (SDI) | M4 | target, HIL | NDI source; SDI hardware |
| T-AV | M4-02, M4-07 (NDI), M4-09 (SDI) | M4 | target, HIL | NDI source; SDI hardware |
| T-SOAK | M4-11 | M4 | HIL | 4 h run on hardware |
| T-UI-HALF | M5-09 | M5 | target or HIL | recorded half, Caleb's run |
| T-SETTINGS, T-DIAG | M6-01, M6-02 | M6 | CI | — |
