# Acceptance

Owned by card P0-D (brief §9.5). Status: **approved at the Phase 0 gate** (D-015); §10 (the court, D-030) **approved by Caleb** (docs/PLAN.md Q13, Q16; D-036). Each test is built by the card named in its "Built by" field (docs/PLAN.md); the tests that gate M1 exist (T-ONE-ENGINE in its static part only), and their measured values are in docs/STATUS.md ("M1 release"). The later tests do not exist yet. The brief §6 starting targets are kept as written. Where this document adds a target or a tighter definition it says so and why. Nothing is relaxed.

## 1. Rules for every test

- **Values, not verdicts** (brief §2.4). Every test writes a JSON report under `reports/<test-id>/<run>.json` (outside git) with: test id, commit, host, evidence class (SPEC §17.3), dataset id and checksum, every metric value, the threshold, and pass, fail or `not-run`. The pass line in CI is computed from the report, never typed by hand.
- **Evidence class is part of the result** (brief §2.5). A test whose threshold needs target or HIL evidence reports `not-run` on lower classes. It never passes on developer or CI evidence. A simulation result is never reported as working on hardware.
- **Datasets** (ids used below):
  - `SYN-P1`: the Phase 1 synthetic suite from `notele-tools synth` (M1-04/M1-05). Deterministic from a seed; exact camera, lens, surface and matte ground truth per frame. Sub-suites: `SYN-STATIC` (static camera, noise and turf variation only), `SYN-MOTION` (pans, zooms, whip pans), `SYN-OCCL` (moving occluders), `SYN-GATEOFF` (shots that must gate off: crowd, tight with no markings, whip pans, mount shift, extender), `SYN-AMBIG` (identity traps: tight shots where only repeated markings are visible).
  - `REAL-ANN`: Caleb's clean camera clips under `testdata/real/` (outside git; manifest and checksums in git), with frames annotated by `notele-tools annotate` (M2-02): field points and the true line positions. Split into a tuning set and a held-out set fixed before M3 tuning starts; held-out results are the ones reported.
  - `REAL-GATEOFF`: annotated real segments that must gate off (crowd, tight no-marking, whip pans).
  - Since D-030 (g), `REAL-ANN` and `REAL-GATEOFF` are football footage that arrives next season (M2-16). Where an M2 or M3 test below names them, the gating run uses the court sets `REAL-ANN-BB` and `REAL-GATEOFF-BB` (§10.1); the football runs are reported by M2-16 and gate neither `v0.2.0` nor `v0.3.0`.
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
- Evidence: developer or target (offline; timing does not matter). Built by M2-07 (hand calibration) and M3-06 (tracker). Gates M2 and M3. Needs Caleb's footage. Since D-030, both gate on the court variant (§10.3, `REAL-ANN-BB` held-out): M2 with hand calibration, M3 with the tracker (D-030 g). The football variants, hand and tracker, move to M2-16 and gate neither tag.

### T-JIT: jitter with a static camera

- Metric: on static-camera segments (`SYN-STATIC`, and `REAL-ANN` segments marked static), the frame-to-frame change of the projected position of each line sample point, RMS over the segment. Measured on the poses actually used for output (measured or predicted).
- Threshold: RMS < **0.25 px** (brief §6).
- Evidence: CI (reduced) and developer or target. Built by M3-06. Gates M3.

## 3. Never air a wrong line

### T-WRONG: zero wrong-line frames

- Definition (brief §6): a wrong-line frame is an output frame on which a visible field graphic (alpha above 1/255 anywhere) has any sample point more than **6 in (0.1524 m)** on the field from where it belongs. "On the field": the distance between the true field point under the drawn pixel and the graphic's true field position, along the graphic's sensitive axis (along `x` for a stripe across the field). The limit is the sport's `wrong_limit` (D-031 d; 6 in for football and by default); for an area or an arc the distance is 2D on the surface. The court variant is in §10.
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
- Method details (D-068 j; file I/O, card M4-05): `bash scripts/crash-test.sh --rounds 20 --systemd` installs the units into a scratch unit directory with its own shared-memory prefix, port, token and socket directory, and brings everything up with `systemctl --user start notele.target` (the GPU keep-alive and the go-live gate as units). The input is the synthetic venue's clip looped as it is (`ffmpeg -stream_loop`, `-c copy`) to the length of the longest case (`--loop-codec prores` transcodes it to ProRes 422 HQ first: a fifth of the disk, but on the first-use workstation the core's decode of it made the render late on about 1 % of frames, which degrades it every few seconds and confounds the graphics thresholds); the output is a ProRes HQ file when a 60 s baseline with no event shows zero late or missed output frames, otherwise `null`, and the report says which. Each case: TAKE the floor logo through the API, wait until it is fully visible, sample every status block every 10 ms (`notele-supervisor sample`), then each event stamped with `notele-supervisor clock` just before the signal; the next event comes a random 2 to 4 s after recovery and, in the render and control cases, only once the child has run 11 s, so each event meets the SPEC §3.3 back-off reset and the test measures recovery, not the back-off. Per round: missed output frames in [event − 1 s, event + 5 s] from the core's `frames.csv` (a missing tick, a frame flagged ring miss, output error or present late, or a change of tick − frame), or from the sampler's core counters only when its rows bracket both window edges with no gap over 50 ms, one run and counters that never go back; the core's pid, `RunId` and `NRestarts` from the samples bracketing the window and the unit's `MainPID` and `NRestarts` before and after; restart time from the supervisor's events (the event to the new child's first heartbeat). An output frame is **fully shown** when `frames.csv` says the core used its layer and the render's status counters 9 and 10 prove that layer committed with every taken graphic at full gain. "Within 2 s of the kill" is read as (D-068 j): the **graphics outage**, from the first output frame not fully shown to the first fully shown again (both from `frames.csv`), is at most 2 s in every case; in the stop-then-start case it counts from the start, as the threshold above says; in a frozen-supervisor (`SIGSTOP`) round every output frame from the `SIGSTOP` to the outage's start must be fully shown, i.e. the graphics stay on air until systemd's watchdog kills the supervisor's cgroup, which is when the outage starts. Reported per round besides: the outage, event to outage start, `SIGSTOP` to the watchdog's kill (from the journal's "Watchdog timeout" entry and its monotonic stamp), and event to graphics back. Control cases pass on "unchanged": every output frame of the window fully shown and one render pid throughout. Evidence that does not cover a window makes the round incomplete, which fails it; the run must hold exactly the cases and rounds of its `manifest.json`, each case closed, or it is INCOMPLETE. Every round is reported in `rounds.csv`, failures included; `summary.txt` gives per case n, failures, and restart, outage and graphics-back times p50, p95 and max; `--reanalyse DIR` reports an existing run again. `--only vcore` measures the file-path values of D-068 h (output gap of a core `SIGKILL`, render re-attach time, time to `vcore_stale` for a 1 s `SIGSTOP`) as reported values.
- Rig input path (D-068 j, M4-05 round 4): the looped input (5.5 MB a frame of v210, about 250 GB for 20 rounds) is far larger than memory and is read once, front to back, at 331 MB/s. Left to the kernel, it filled the page cache (on the first-use workstation 18.9 GB cached and kswapd scanning about 66,000 pages a second through the whole case). So `crash-test.sh` (`--evict on`, the default) drops the written loop from the page cache before the first case and runs an eviction sidecar beside the core (`scripts/crash-test-sys.py evict`, Python standard library only). It pins the loop by device and inode, not path. Every second it reads the unit's MainPID again and checks it against the process's start time. Every 250 ms it reads the offsets of the core's descriptors on that inode from `/proc/<pid>/fdinfo`, and calls `posix_fadvise(DONTNEED)` only up to 2 s of frames behind the lowest offset among all of them, moving or paused (a descriptor leaves that bound only by closing or turning to another inode, verified; one whose stat or offset cannot be read is never taken for closed), once one of them has read steadily for a second. A move backwards, a new or closed descriptor, an unreadable descriptor, a new core or an unreadable start time suspends it until a second of steady progress; so does an advance of more than four times the core's read rate, which is a heuristic for a seek, not proof that every advance was a read (a smaller seek is not seen). It logs every range it advises; its MainPID query is bounded at 0.5 s and reaped, and it exits within a second of the shell that started it going away (review r5 R9, r6 N6, N7, r7 N10, N11; `scripts/crash-test-sys-selftest.py` checks this against a mock `/proc`, and on Linux the real one). The loop then holds about 2 GB of cache and nothing else is reclaimed to make room for it. `--evict off` is the rig as it was before round 4. Host evidence goes once a second into `sys/`: `sys.csv` (memory and io pressure from `/proc/pressure`, reclaim, disk read and write rates, the disk's busy share and read await), `vmstat.log` and `evict.csv`. The summary names any second with memory or io `some` pressure above 10 % beside the rounds it overlaps. For every case it counts the ring-miss (black) frames in the whole `frames.csv`, each run with its pressure, and gives the disk figures over the case. `--only idle` (not in the default set) is a no-event control: `--idle-s` seconds (default 600) of the engine running with the logo taken, reported as output, ring-miss and missed frames and pressure seconds. A read-ahead in the sidecar was measured in round 4, made reads slower and was removed (STATUS, M4-05 round 4).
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
- State (M4-07, 2026-12-13, D-039): developer rows pass on the Mac worker host and the Linux dev box, neither with the NDI runtime: widening (`c10 = c8 * 4`, every code) and its exact inverse on the output, the no-runtime start and "NDI unavailable" report (core, socket, `--ndi-list`, `scripts/hil/ndi-loop.sh` exit 3), the default build free of GStreamer, and the whole live path on GStreamer test sources (`crates/io/src/ndi/live.rs` tests, `crates/engine/tests/video_ndi.rs`; numbers in STATUS). **Pending Caleb (runtime install, licence acceptance):** the `NDI-LIVE` rows (discovery, manual source, re-selection on a running core, the 10-bit source, the frame-accurate loop through `scripts/hil/ndi-loop.sh --minutes 10`), and with them the NDI variants of T-INPUT (sender stops, restarts, changes format: proven on test sources only) and T-AV (audio from a live sender). How to run each: docs/RUNBOOK.md, "NDI live-sender checklist" (re-selection is scripted: `ndi-loop.sh --reselect`; stop/restart and format change are manual with the numbers to read; `notele-video --control <socket> status|list|select` is the client).

### T-MATTE: occlusion matte

- Metric: on `SYN-OCCL` (exact mattes) and on annotated real frames with occluder masks (M2-02 annotator), per-pixel error of the matte inside the graphics footprint: the fraction of occluder pixels keyed paintable (painted over a player) and of field pixels keyed foreground (holes in the line).
- Definitions (clarified by D-027, card M2-04; the thresholds are unchanged). **Footprint**: the pixels whose centre ray, through the frame's truth camera (pose and lens from `truth.jsonl`, through `notele-core`'s projection, unprojection and surface intersection, occluders ignored), meets the surface inside the field model's extent (`clip.json`): everywhere a field graphic of the sport can be drawn; it is passed to the keyer as its footprint mask, so `MatteStats` are exercised too. Per pixel, `m` = truth matte value / 65535 = occluder weight (1 = occluder, D-022 c) and `k` = the GPU keyer's filtered matte / 65535. Summed over all footprint pixels of all frames (`F` = footprint pixel count), the **soft, weighted** metrics `occluder_painted = Σ m k / F` and `field_holes = Σ (1 - m)(1 - k) / F` are the gate; motion-blurred and anti-aliased edges count by their weight. Reported, not gated: `Σ m k / Σ m`, `Σ (1 - m)(1 - k) / Σ (1 - m)`, hard counts on pure pixels (`m` exactly 0 or 1) with `k >= 0.5` / `k < 0.5`, `occluder_px = Σ m`, the worst frame per clip, the share of `occluder_painted` by occluder colour, the keyer's rough GPU cost per frame, and the GPU `MatteStats` against a CPU recount (an integrity check: exact). Integrity failures fail the run whatever the numbers: a decoded frame whose hash differs from `truth.jsonl`, a missing truth or matte file, a size mismatch, an invalid preset, fewer than one footprint pixel in total. One committed preset (`data/keyer/syn-p1.toml`) serves all of `SYN-OCCL`; it is never tuned per clip.
- Thresholds (added; the brief has no number): occluder-painted <= **0.5 %** and field-holes <= **2 %** of footprint pixels on synthetic; on real frames reported per preset and lighting condition, with a provisional threshold of 2 % and 5 % to be fixed with M2 evidence. Plus Caleb's visual sign-off on an M2 contact sheet ("keeps players in front of the line", brief §7 M2).
- Evidence: CI (synthetic: the reduced set's `SYN-OCCL` clip on lavapipe, `notele-tools eval matte`; the full `SYN-OCCL` set at developer or target class), developer (real). Built by M2-04. Gates M2. Since D-030 the real-frame part and the sign-off gate M2 on the court (§10.3, M2-15); the turf real-frame part moves to M2-16.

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

This is arithmetic, not a measurement. Pixel targets do not bound field error by themselves, because one pixel covers more of the field in a wide shot. A stripe across the field seen in a wide shot that spans 80 yd of the field in 1920 px has about 24 px per yard, so 6 in is about 4 px and the gate's 3 in fade threshold about 2 px. A pose that meets the real-footage target of 2.5 px RMS can therefore put the line on the fade threshold in very wide shots. The design answer is rule 1: those frames fade (missing is fine, wrong is not), and T-WRONG and T-CONFCAL prove the fade happens. The T-CONFCAL tails (SPEC §8.2, §8.4) make `e95_m` deliberately conservative, by a safety factor of about 1.5 even for Gaussian errors; the 3 in fade threshold then corresponds to about 2 in of tight 95th-percentile error, about 1.3 px in the 80 yd shot above, so the availability cost in wide shots is larger than the raw pixel numbers suggest. The cost is availability in very wide shots. T-WRONG reports availability per shot width so the trade-off is visible, and docs/PLAN.md asks Caleb whether that is acceptable for the first live use. The court's version of this arithmetic, and its 3 in limit (D-036 a), are in §10.2.

## 9. Index: test -> milestone

| Test | Built by | Gates | Evidence needed for pass | Caleb input |
|---|---|---|---|---|
| T-SYNLINE | M1-05 (supplementary `T-SYNLINE.analytic`: M1-06) | M1 | CI | — |
| T-CONV | M1-02, M1-06, M1-01 | M1 | CI | — |
| T-CRATES | M1-01 | M1+ | CI | — |
| T-REPORT, T-EVIDENCE, T-LICENCE, T-HYGIENE | M1-01 | all | CI | — |
| T-ONE-ENGINE | M1-03, M5-02 | M1, M5 | CI | — |
| T-ACC-REAL (hand calibration, football) | M2-16 | — (next season) | developer | football footage |
| T-MATTE | M2-04 | M2 | CI + developer + sign-off | footage, sign-off |
| T-PASS | M2-05, M4-02 | M2, M4 | CI | — |
| T-FILEIO | M2-06 | M2 | CI | — |
| T-ACC-SYN | M3-06 | M3 | CI / target | — |
| T-ACC-REAL (tracker; court `REAL-ANN-BB` held-out, D-030 g; football at M2-16) | M3-06 | M3 | developer | court footage |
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
| T-SYNLINE, T-CONV (court, arcs; §10.3) | M2-08, M2-14 | M2 | CI | — |
| T-ACC-REAL (court, hand; §10.3) | M2-03, M2-07 | M2 | developer | court footage |
| T-MATTE (court, hardwood and reflections; §10.3) | M2-15 | M2 | CI + developer + sign-off | court footage, sign-off |
| T-LOGO (§10.4) | M2-12 | M2 | CI / developer | — |
| T-WRONG, T-CONFCAL, T-FADE, T-JIT (court, fixed pose; §10.3) | M3-07 (live sample: M4-12) | first use | CI / developer / target | court footage |
| T-STILL (§10.4) | M3-07, M4-12 | first use | CI / developer / target | locked camera, staged bumps |
| T-LAT (NDI), T-CRASH, T-INPUT, T-LAYER (first-use variants) | M4-12 | first use | target | court, NDI path, Linux + NVIDIA machine |

"First use" (D-030): the live floor-logo run on one locked camera (docs/PLAN.md, "First-use path"). It is not a milestone tag; it is the set of results Caleb sees before the logo airs.

## 10. The court (basketball; D-030, D-031, D-032)

Approved by Caleb (docs/PLAN.md Q13, Q16; D-036). Basketball is the real-footage sport and the first graphic is a static floor logo under the players. This section gives the court datasets, the wrong-graphic limit for a floor logo, the court variants of the tests above, and two new tests. Football's tests and thresholds above are unchanged; football real-footage evidence moves to M2-16.

### 10.1 Court datasets

- `SYN-BB`: the court synthetic suite from `notele-tools synth` (M2-11, M2-14), over the `bb-ncaa`, `bb-nfhs` (84, 90 and 94 ft) and `bb-nba` presets, with test images from `notele-tools testimage` in the default logo regions (docs/RESEARCH.md §7.3). Sub-suites: `SYN-BB-STATIC` (locked camera, noise, lighting flicker), `SYN-BB-MOTION` (pans, zooms, whips; for M3), `SYN-BB-OCCL` (players over painted areas and logo regions, jerseys in floor-paint colours on some seeds), `SYN-BB-GLOSS` (mirrored reflections of players and lights at several gloss levels, with a separate reflection mask), `SYN-BB-GATEOFF` (locked camera bumped, drifting, shaking, zoomed; crowd and bench shots; tight shots with no markings), `SYN-BB-AMBIG` (tight shots of one lane or one half, mirror-image traps). Ground truth as `SYN-P1` (D-022), plus per frame the true camera displacement against the calibrated view for the locked clips.
- `REAL-ANN-BB`: Caleb's court clips (M2-13b with the M2-13a tools, D-042; manifest lighting `indoor`), annotated with marking points, points along lines and arcs, occluder masks over painted areas and logo regions, and outlines of strong floor reflections. Tuning and held-out split fixed before M2-03 tunes anything; held-out results are reported. Locked shots are marked as such.
- `REAL-GATEOFF-BB`: annotated real court segments that must gate off: the camera touched, zoomed or whipped, crowd and bench shots.
- Note (D-053, Caleb 2026-12-16: no reshoot): for the first venue, `REAL-ANN-BB` and `REAL-GATEOFF-BB` are built from the first court delivery (M2-13b, 11 clips, one camera position) and nothing more. Gating runs use the first-use framings, medium A and medium B locked at their calibrated zoom, with the test graphics of `data/graphics/bb-first-use.toml` in each end area. `REAL-GATEOFF-BB` is the whip, the pans and the bump clip's moving frames; it has no crowd or bench shots. A row below that this set cannot feed (per zoom position beyond the locked shots, extender, moving frames, wide and tight contact-sheet rows, crowd and bench gate-off) is reported `not-run` with the reason `not available: no reshoot (Caleb, 2026-12-16)`; it is never a pass, and no threshold changes. Real T-MATTE on this set is a small-sample result, reported with its frame and pixel counts; its provisional thresholds stay provisional. The list is in docs/STATUS.md, "The first court delivery is final for first use".

### 10.2 The wrong-graphic limit for a floor logo (3 in, D-036 a)

Football's limit is 6 in on the field (brief §6), for a line across the field. A logo is a different object in a different place, so the court gets its own number, carried as sport data (`[gate] wrong_limit`, D-031 d; `GateThresholds::for_limit`, M2-09) with the gate thresholds at the same ratios as football (SPEC §8.4): **limit 3 in (0.0762 m); show at `e95_m` <= 1 in, fade above 1.5 in, cut above 2 in** (approved by Caleb 2026-12-01, D-036 a). For a logo, the error is the 2D distance on the floor at every sample point of the outline and interior, so a rotation or scale error counts at the logo's far corner, not only at its centre.

Arithmetic, not a measurement (the camera geometry is assumed; M2-07 reports the real figures per shot from Caleb's footage):

| Shot | Field across the frame | Pixels per inch (about) | Court limit 3 in | Football limit 6 in |
|---|---|---|---|---|
| Football wide (§8) | 80 yd in 1920 px | 0.67 | — | 4 px |
| Court full-court wide | 94 ft in about 1700 px | 1.5 | 4.5 px | — |
| Court half-court medium | 47 ft in 1920 px | 3.4 | 10 px | — |
| Court tight | about 20 ft in 1920 px | 8 | 24 px | — |

Why 3 in:

- **Scale.** The court is about a quarter the length of a football field with its end zones, and the cameras are correspondingly closer. The same field error is about twice the pixels in the widest shot each sport uses. At 3 in the court's widest shot has about the same on-screen tolerance (4.5 px) as football's widest (4 px), so the accuracy the camera model must deliver in pixels is the same as already planned.
- **What a viewer notices.** A static logo that is a few inches off is invisible on its own: there is no true position to compare it with. Two things give it away: (a) **motion against the floor** (swimming), which this limit does not cover and T-JIT and T-STILL do; (b) **its relation to painted lines nearby.** The NCAA commercial-logo box sits 4.5 ft from a sideline and 8.5 ft from the division line, logos are framed against 2 in lines, and a centre logo sits inside the centre circle. An error of one or two line widths reads as paint applied slightly off; three line widths (6 in) reads as a logo that does not belong to the floor, and in a medium shot 6 in is about 20 px.
- **Why not tighter.** At 1.5 in the show threshold would be 0.5 in, under 1 px of `e95_m` in the full-court wide shot. The hand-calibration target (T-ACC-REAL, 2.5 px RMS) cannot support that, and the logo would rarely be shown. A locked camera calibrated from many annotated frames should do much better than a single frame's 2.5 px, which is what M2-03 and M3-07 measure.

The cost is the same kind as football's (§8): in the widest shots the gate holds the logo back more often. Availability per shot width is reported (T-WRONG, court). If Caleb prefers a different number, only the sport file's `wrong_limit` changes; T-CONFCAL's margins hold at any limit in `[1 in, 12 in]` (SPEC §8.4).

### 10.3 Court variants of the tests above

Same metric, method, report and evidence rules as the football test unless the row says otherwise. Limits use the court's `wrong_limit` (§10.2).

| Test | Court variant | Dataset | Threshold | Built by | Gates |
|---|---|---|---|---|---|
| T-SYNLINE | lines **and arcs** of every preset; arcs sampled every 8 px along the arc | `SYN-BB` (CI: reduced set) | max <= 0.1 px | M2-08 (toy arc), M2-14 | M2 |
| T-CONV | arcs: chord error against centre line and both edges; GPU against `f64` | `SYN-BB` poses | chord <= 0.02 px; GPU <= 0.05 px | M2-08 | M2 |
| T-ACC-REAL | sample points every 0.25 m along every visible line and arc, and around each test logo's outline, hand-calibrated poses (fixed poses for locked shots), and in M3 the tracker's poses; field error in 2D inches reported | `REAL-ANN-BB` held-out | RMS <= 2.5 px, per zoom position | M2-03, M2-07 (hand); M3-06 (tracker) | M2, M3 |
| T-MATTE | footprint = the logo regions plus 0.5 m (and the whole court, reported); reflection holes = field holes inside the reflection mask, reported separately; by jersey colour against floor colour | `SYN-BB-OCCL`, `SYN-BB-GLOSS`; `REAL-ANN-BB` masks | synthetic: occluder-painted <= 0.5 %, field holes <= 2 %, reflection holes <= 5 % (provisional); real: reported per preset and light, provisional 2 % and 5 %, fixed with M2-15 evidence; plus **Caleb's sign-off** on the court contact sheet ("keeps players in front of the logo") | M2-15 | M2 |
| T-WRONG | 2D error on the floor against `wrong_limit`; fixed-pose fault injection: calibration error (rotation up to 0.5°, focal up to 2 %), step bumps 0.02° to 1°, slow drift, shake, zoom moved, stillness patches covered | `SYN-BB` all sub-suites (full suite >= 1 000 000 graphic-frames on demand), `REAL-ANN-BB`, `REAL-GATEOFF-BB` | **0** wrong-graphic frames; availability per shot width reported | M3-07 (fixed pose), M3-05 and M3-06 (tracked), M4-12 (live sample) | M3, first use |
| T-CONFCAL | fixed pose: `e95_m` from the calibration covariance, 2D rule (SPEC §8.2) | `REAL-ANN-BB` held-out locked shots; `SYN-BB-STATIC` with injected calibration error | coverage >= 95 %; above 2 x `e95_m` on none; above 1.5 x `e95_m` counted (the 1e-5 tail on the full synthetic suite) | M3-07 | first use |
| T-FADE | scripted sequences with `for_limit(3 in)` and the fixed-pose rows (stillness fade and cut, 15 frames without a verifier result) | scripted | all match exactly | M3-07 | first use |
| T-JIT | for a fixed pose the drawn logo cannot move, so jitter is the floor moving under it: RMS of the stillness displacement over frames with the logo visible | `SYN-BB-STATIC`, locked `REAL-ANN-BB` clips | RMS < 0.25 px | M3-07 | first use |
| T-ONE-ENGINE | the basketball file draws arcs, presets and an image area with no code change; `lint-sport` finds no court words in engine crates | CI | pass | M2-08, M2-10, M2-12 | M2 |

T-LAT, T-CRASH, T-INPUT and T-LAYER run on the first-use live path in their NDI and fixed-pose variants (M4-12), labelled "input: NDI, 8-bit source" and "no analysis". They do not replace the SDI and loaded-analysis runs that gate M4.

### 10.4 New tests

#### T-LOGO: the image is where it belongs, in the right colour

- Placement: draw a fiducial test image (corner and edge fiducials, 1-texel lines; `notele-tools testimage`) as an image area on court poses. (a) For every pixel inside the area, the texel coordinate the GPU sampled (written to a debug target) against the CPU `f64` reference (unproject through `notele-core`, surface, local frame, texel), converted back to image pixels: max <= **0.05 px** (as T-CONV GPU). (b) Fiducial centroids in the drawn output against their `f64` projections: max <= **0.1 px** on noise-free frames. (c) Area edges against the analytic polygon edges: max <= 0.1 px (as T-SYNLINE.analytic).
- Colour: with texture-through 0 and opacity 1, flat patches at the edges of the BT.709 gamut come out within **1 code** of the `f64` conversion (SPEC §6.2) on Y', Cb and Cr; alpha ramps give monotonic output alpha; at an alpha edge between two flat colours, chroma matches the SPEC §11.3 CPU reference bit-exactly (no wider fringe than the `[1 2 1] / 4` filter).
- Refusals: a PNG with an ICC profile or non-sRGB colour chunk is refused with a located error; a missing, oversized or hash-mismatched image leaves its graphic undrawn, raises an alarm and never blocks a frame.
- T-PASS holds outside the logo.
- **Ground inverse certificate (card t_6f038794, D-077).** The ground shader's undistortion is certified: `cargo test -p notele-render --features process -- --include-ignored ground_inverse` draws a ground image area over every pixel of 36 HD frames spanning the T-LOGO, T-PLANE and synthetic-venue lens envelope (focal 1 800 to 56 000 px, k1 -0.15 to 0.02, k2 0 to 0.004, valid radius 0.9) and the two MB-01 review lenses (R4-S1: k1 = 3, k2 = -1, focal 60 px; R5-B1: k1 = 0, k2 = 1, focal 1 px), with a test copy of the shader that writes each pixel's certified bound and undistorted point. Required: at every certified pixel the point is within its bound of the core's `f64` inverse and the bound within `GROUND_INVERSE_TOL_PX` = **0.02 px** (undistorted); on the envelope every pixel certified by the eight Newton steps (none refused, none by the fallback); on the review lenses every pixel certified, the fallback used; through the production shader texel placement within 0.05 px (envelope: every second row and column; review lenses: every pixel); negative controls must be seen (one Newton step with the fallback off leaves pixels uncertified, with it on the same pixels are certified by the fallback; a bound shrunk 100-fold is exceeded); the production shader's per-pixel gate (review r1 F1): with only `ground_inverse` patched (one Newton step, fallback off) and drawn through the production cover and texel entry points, none of the pixels the certificate copy marks uncertified is a texel hit or painted, every texel hit is within 0.05 px of the `f64` reference (every pixel), and at least 500 000 pixels are hit and painted; a lens the CPU cannot bound refuses its ground image items (`ImageSkip::LensUncertified`) while its flat items draw. The core inverse (SPEC §4.6): `cargo test -p notele-core camera::` keeps every root of `main`'s inverse bit for bit on the round-6 grid and solves the rest inside the valid radius within 1e-11 of an independent bisection; a missing root is a located `UndistortError`. Measured values: docs/STATUS.md, "t_6f038794". CI (lavapipe) and developer (Metal).
- Evidence: CI (lavapipe) on the reduced `SYN-BB` poses; developer on the full set. Built by M2-12. Gates M2.

#### T-STILL: a locked camera that moves loses its graphics

- Method: `SYN-BB-GATEOFF` locked clips with ground-truth displacement against the calibrated view: step bumps (0.02° to 1°), slow drifts (0.002° to 0.05° per second), sinusoidal shake (0.1 to 2 px amplitude, 1 to 10 Hz), zoom moved by 0.5 % to 10 %, and stillness patches covered by players (up to all of them); and the same events, staged by Caleb, in M4-12's live run, judged from the recorded output and his notes.
- Thresholds: the graphic starts its fade no later than the first frame on which the true median patch displacement exceeds **0.75 px**, and is cut no later than the first frame on which it exceeds **2.0 px** (the SPEC §7.6 thresholds of 0.5 and 1.5 px plus measurement margin); with fewer than 8 usable patches for more than 15 frames it is cut; with the camera truly still (displacement below 0.2 px) and players crossing the patches, **0 cuts**, and fade frames reported (target under 0.1 % of frames). Every event also counts in T-WRONG (0 wrong-graphic frames).
- Reported: measured against true displacement per frame (bias and spread), and the share of frames each patch was usable.
- Evidence: CI (reduced synthetic), developer (full synthetic), target (M4-12 live). Built by M3-07; live part M4-12. Gates the first use.

## 11. Baseball (D-072; milestone approved by Caleb 2026-12-30; not built)

**Status:** the milestone is approved (Caleb, 2026-12-30). Each MB card lands its rows with the thresholds below, or with a DECISIONS entry that changes them on evidence. Football's and the court's tests and thresholds above are unchanged. Design: docs/SPEC.md §21. Facts: docs/RESEARCH.md §8.

**Until the CF camera is deployed (about the start of February 2027), every result is synthetic.** Caleb, Q24: "I don't have footage so we can create a test synthesized footage for testing and then when we deploy the camera in about a month, we will be ready to go." Every report before then is labelled `synthetic` and is never presented as real-footage evidence. Synthetic motion cannot prove how the real camera behaves, so the zone's go-live depends on the deployment-day measurement (MB-06).

### 11.1 Baseball datasets

- **`SYN-BSB`**: the ballpark synthetic suite (MB-03a, MB-03b), over `bsb-ncaa`, `bsb-nfhs` and `bsb-mlb`, from an **operated** CF camera and a high-home camera. Ground truth as `SYN-BB`, plus, per frame, the true pose, the true motion against each reference framing, and the true 3D position of every plane graphic. Sub-suites:
  - **`SYN-BSB-VENUES`**: at least eight synthetic venues, so that nothing is tuned to one park:
    - CF camera 340 to 400 ft from the mound, 15 to 40 ft up, 0 to 20 ft off the axis;
    - plate to pad 40 to 65 ft, pad 3 to 10 ft tall, in several plain colours, with and without a net and a wall above;
    - dirt and grass colours, a few plate-circle and cut-line shapes, chalk 2 to 3 in wide with box lines up to 3 in off the book;
    - mound back slope 7° to 11°;
    - day with hard sun shadows, and night under several light towers; on some venues a game that starts in daylight and ends under the towers (the lighting-drift axis below).

    Each venue has a pre-game segment (fresh chalk, nobody on the field) and game segments.
  - **`SYN-BSB-OPCAM`**: the operated CF camera as **ranges of motion models** (MB-06a), every parameter configurable and its values written in the suite manifest. Starting ranges (assumed, not measured; MB-06 re-tunes them on real clips at deployment):

    | Motion or light | Parameter | Range swept |
    |---|---|---|
    | Reframe between batters (left- and right-handed) | pan offset at the plate | 0 to 8 ft |
    | | tilt offset at the plate | 0 to 2 ft |
    | Zoom between batters and at-bats | frame width at the plate | 12 to 35 ft |
    | | step | up to 2x |
    | Return to the pitch shot | spread of pan and tilt about the last framing (sigma) | 0 to 5 % of frame width |
    | | spread of zoom (sigma) | 0 to 5 % |
    | Corrections during the pitch | drift over a 1 to 2 s delivery | 0 to 30 px |
    | | rate | up to 40 px/s |
    | | zoom creep | up to 1 % |
    | Long-lens shake | amplitude | 0 to 3 px RMS |
    | | frequency | 1 to 15 Hz |
    | Heat shimmer (day) | local displacement | 0 to 1.5 px RMS |
    | | correlation length | 20 to 200 px |
    | | frequency | 0.5 to 5 Hz |
    | Lighting drift against the pre-game references (MB-03a renders it) | time since the references were captured, with the sun moving about 15° an hour: shadow edges of the stands, the wall and the light towers sweeping across the pad, the wall and the grass | 0 to 3.5 h |
    | | dusk: sky light falling, then the towers switched on (a step in level and colour temperature) | over 20 to 60 min, towers on in one step |
    | | cloud step: the sun covered or uncovered, shadow contrast collapsing or returning | up to 2 stops either way, over 0.5 to 5 s |

    Each axis is swept at five levels with the others at mid-range, plus a joint worst-case corner. Motion blur follows from the motion at a stated shutter. The lighting axis is swept like the motion axes, with the references always taken from the venue's pre-game segment (they are never updated, SPEC §18).
  - **`SYN-BSB-GATEOFF`**, things that must cut:
    - a whip pan after contact, and a cut to another camera;
    - an extender step;
    - a zoom beyond every reference's validated range;
    - a framing no reference covers;
    - a bump, and box chalk wearing away over an at-bat;
    - shimmer and shake beyond the sweep's upper end;
    - lighting beyond the sweep's upper end: a hard shadow edge lying across most of a reference's patches, and the towers coming on at dusk with a colour step; no frame may publish a wrong pose, and frames left with too few patches cut;
    - a scene change that breaks the warp model (a moved camera position).
  - **`SYN-BSB-OCCL`**: batter, catcher, umpire, pitcher and fielders in front of the pad and the mound, with uniforms in pad and dirt colours.
  - **`SYN-BSB-NET`**: net coverage, twine width and sag in front of the pad.
  - **`SYN-BSB-DIRT`**: wet and dry clay, cleat marks, raking between innings, the rosin bag and cast shadows.
  - **Built (card MB-03a, 2026-12-31; D-081): `SYN-BSB-VENUES`, `SYN-BSB-OPCAM` and `SYN-BSB-GATEOFF`.** `notele-tools synth suite SYN-BSB --part venues,opcam,gateoff --out <dir>` (`--plan-only` writes `PLAN.json` with every clip and the byte estimate; `occl`, `net`, `dirt` are refused as MB-03b's) writes `MANIFEST.json` (label `synthetic`, every clip's recipe, seed, venue, camera, light, expected gate, measured values, FNV-1a 64 checksums, `zone_limits`, host scope, the follow check), `SYN-BSB-VENUES/<v01..v08>/` and `stand-in/` (each `venue.json`, `cf-pregame/`, `cf-game/`, `high-home/`, `contact-cf.ppm`, `contact-hh.ppm`), `SYN-BSB-OPCAM/<axis>/L<k>/`, `joint-worst/`, `game/` and `SYN-BSB-GATEOFF/<case>/`. A single clip: `synth --preset bsb-ncaa --camera cf --motion cf-operated --seed 1 --frames 120 --out <dir> --contact-sheet <file.ppm>`. Decisions in D-081: **game time is compressed** (a clip's light timeline jumps only in the middle of a reframe; truth records the game time since the references per frame); **OPCAM media is pruned** after T-FILEIO, the checksums and the in-process `eval camera-motion` (regenerable with `synth verify <MANIFEST> --regenerate --clip <id>`); **the net is declared, not drawn** (`net_rendered: false`, MB-03b). The follow check of the lighting axis (eval drift against `light.shadow_changed_share`: floor 0.15 at level 0, tolerance 0.03, Spearman at least 0.6, "no drift" under `--frozen-light`) is in the manifest. Players, bat, ball, umpire, the drawn net and dirt behaviour are MB-03b's.
- **`REAL-ANN-BSB`**: Caleb's CF recordings from the deployed camera (from about the start of February 2027; MB-06, with the M2-13a tools; ordinary school recordings, no bit-rate floor, D-051). They are annotated with ground markings, pad edges, occluder masks over the pad and mound regions, and net-covered areas. The tuning and held-out split is fixed before MB-04's real part tunes anything. **No site survey is part of the set** (Caleb, Q25). Optional extras, when someone has them: an entered plate-to-pad distance, an inclinometer reading on the back slope, a pole of known length stood on the plate for a few seconds before the game.

### 11.2 Wrong-graphic limits (Caleb, Q22; the zone's limit re-checked, revised Q22 answered: 3 in)

Caleb accepted the defaults on 2026-12-30: sport `wrong_limit = 3 in` (as the court, D-036 a) for the pad and mound logos, and **1.5 in** for the zone box (per-graphic limit, SPEC §21.2). Gate ratios are unchanged (§8.4): for 1.5 in, the box shows at `e95_m` <= 0.5 in, fades above 0.75 in and cuts above 1 in.

On the mound's back slope the CF camera looks along the slope at about 11° to 16° (2.3° to 6.7° ground grazing, plus the 9° slope), so an image error maps to about 3.7 to 5.1 times as much distance along the slope as across it. Availability there is reported per shot, and the metric is not changed without evidence and Caleb.

**The re-check (SPEC §21.4).** With ground-only calibration on the CF geometry, the zone top's published e95 is about 0.42 to 0.97 in at a 0.5 px marking bias, and 0.75 to 1.54 in at the court's measured 1.26 px, depending on framing. So 1.5 in shows the box only on the tightest framings, and only at the lower bias. About 3 in is the honest limit this calibration supports. That is **revised Q22** (docs/PLAN.md). **Caleb answered "3 in" on 2026-12-30** (D-078): the zone's limit is 3 in, reviewed on the deployment clips' numbers. With the same ratios the box shows at `e95_m` <= 1 in, fades above 1.5 in and cuts above 2 in. Until that review every zone availability report gives the share of frames shown at 1.5 in **and** at 3 in, per framing width.

### 11.2a Zone evidence without a survey (replaces the pad-height go/no-go; SPEC §21.4)

There is no per-venue pad go/no-go. The zone's evidence comes from ground-only calibration plus the height rule of SPEC §21.4: the node's ground footprint lies inside the ground hull, its height is at most the plane's `v_max`, and its e95 comes from the full joint covariance. That rule is wider than the old 3D hull, so it must earn its place on synthetic venues first.

On `SYN-BSB-VENUES`, every pad height from 3 to 10 ft and every pad distance from 40 to 65 ft has to give:
- the zone's evidenced region independent of the pad;
- T-CONFCAL coverage >= 95 % at the zone-height nodes, none above 2x, under every injected model error;
- the box shown wherever its published e95 allows, for every batter height from 5 ft to 6 ft 8 in.

If T-CONFCAL fails at height, MB-04 records a narrower rule in DECISIONS, with the venues and errors that broke it, never a wider one. On real footage (after deployment), the same report goes per framing in the venue's calibration notes.

**Built (synthetic, card MB-04, D-082):** `scripts/bsb-confcal-matrix.sh <out dir>` runs, per `SYN-BSB-VENUES` venue and the stand-in, `annotate simulate --frames-in-holds 4 --marking-bias 0.5|1.26 [--inject-k1 | --inject-nodal 0.3m | --inject-rotate home_plate=1in:plate_front]` -> `calibrate venue --recording <cf-pregame> --references auto` -> `eval confcal --pose registered --graphics data/graphics/bsb-test.toml`, and the pad independence (the same calibration without the pad's plane: identical evidenced zone nodes, e95 within 1e-9 relative). The injections move the simulated clicks; the images are not re-rendered (D-082). Results (docs/STATUS.md "MB-04", D-082): over the matrix (nine venues x 0.5 and 1.26 px x five injection sets; 90 of 90 cells at de9484c, with one D-049 cluster per marking across the references) the ground and zone-height nodes pass in every cell, the pad and back-slope nodes wherever solved; the pad independence holds exactly on all nine venues; the pad and back-slope maps are still written unverified (fail-closed) until a later card decides. The height rule ships as proposed. The real rows stay **pending deployment clips**.

### 11.3 Baseball variants of the tests above

| Test | Baseball variant | Dataset | Threshold | Built by |
|---|---|---|---|---|
| T-ONE-ENGINE | the baseball file draws planes, an outline and image areas on planes with no code change; `lint-sport` with the baseball words finds none in engine crates; registration is generic | CI | pass | MB-01, MB-02, MB-04r (MB-01's part built: the toy sport's planes, outline and plane image areas are data, drawn by T-PLANE; `lint-sport` has the baseball words, 0 in engine crates) |
| T-ACC-REAL | ground markings, pad venue markings and the zone's plane corners; error in 2D inches in each surface | `REAL-ANN-BSB` held-out (after deployment) | RMS <= 2.5 px | MB-04 |
| T-CONFCAL | registered poses on reference e95 maps, the height rule (§11.2a), planes calibrated from the image | `SYN-BSB-VENUES` and `-OPCAM` with injected marking bias (0.5 and 1.26 px), box chalk off by up to 3 in, lens distortion, nodal offset, plate off square by up to 1 in; `REAL-ANN-BSB` held-out after deployment | coverage >= 95 %; above 2 x `e95_m` on none | MB-04, MB-04r |
| T-WRONG | in-plane 2D error against each graphic's limit; fault injection as the court row, plus the whole `SYN-BSB-OPCAM` sweep and `-GATEOFF` | `SYN-BSB` all sub-suites; `REAL-ANN-BSB` after deployment | **0** wrong-graphic frames; availability per framing and per sweep level reported | MB-04r, MB-05, MB-08, MB-09 |
| T-STILL | for a fixed pose only, as §10.4; a registered pose is judged by T-REG instead | `SYN-BSB-GATEOFF` | as §10.4 | MB-04r |
| T-MATTE | footprint = the pad graphic or mound graphic plus 0.5 m; net-covered pixels and cast shadows reported separately; plates in plane coordinates reused across registered framings | `SYN-BSB-OCCL`, `-NET`, `-DIRT`; `REAL-ANN-BSB` masks | provisional as the court's (0.5 % occluder-painted, 2 % field holes), fixed with MB-08 and MB-09 evidence; **Caleb's sign-off** on each contact sheet | MB-08, MB-09 |

**T-WRONG and T-STILL, baseball rows: built for the registered pose (synthetic part, card MB-04r, D-083).** `eval reg` (T-REG's command above) counts T-WRONG for the zone at 1.5 in and 3 in on every frame the gate shows it (gain above 1/255) under both verifier rules: 0 wrong-graphic frames on the OPCAM sweep and `-GATEOFF`, clean and compressed; availability per framing and per sweep level in docs/STATUS.md "MB-04r". T-STILL does not apply to a registered pose (its stillness check is the registration; `gate::tests::stillness_thresholds_apply_to_a_fixed_pose_and_not_to_a_registered_one`); the fixed pose's T-STILL and T-WRONG runs (`eval still`, `eval wrong`) give byte-identical reports to `main`'s binary. T-CONFCAL's registered-pose row over later frames is T-REG's accuracy row (not met, D-083 (g); met in review round 2 with the reference term, D-083 (r2-c)). The `REAL-ANN-BSB` rows stay **pending deployment clips**.

**T-CONFCAL, baseball row: built (synthetic part, card MB-04, D-082).** `eval confcal --pose registered --venue <venue.toml> --annotations <dir> --graphics data/graphics/bsb-test.toml [--recording <clip>]` judges every evidenced node of each reference's floor, `plate_front` (zone height), pad and back-slope maps at the reference's own frame against the true camera (M3-07's rule: published = map x 1.5 covers at least 95 %, none above 2x, per node class and overall) and prints the zone's published e95 and verdict at 1.5 in and 3 in for batter heights 5 ft to 6 ft 8 in per framing width, and each logo region at the sport's limit. The registered-pose rows over `SYN-BSB-OPCAM` (the registration covariance, later frames) are MB-04r's; the `REAL-ANN-BSB` rows (T-ACC-REAL, T-CONFCAL) are **pending deployment clips**.

### 11.4 New tests

#### T-PLANE: graphics on a surface plane are where they belong

- Placement: as T-LOGO (a) to (c) and T-CONV, for stripes, outlines, arcs and image areas on vertical, tilted and raised level planes (tilt 0 to 90°), from `SYN-BSB` CF and high-home poses. GPU texel coordinate against the CPU `f64` ray-plane reference: max <= 0.05 px. Fiducial centroids and edges: max <= 0.1 px on noise-free frames. A graphic on the back side of a plane is never drawn. The rising-side and visible-side convention of SPEC §21.2 holds for each face in its table (a unit test per row). A graphic that leaves its plane's extent is refused at load.
- Schema: every schema-1 sport and venue file loads to bit-identical models and graphics (golden hashes from before MB-01).
- Evidence: CI (reduced set), developer (full). Built by MB-01.
- **Built (card MB-01, 2026-12-30).** Placement, back side and extent: `notele-tools eval plane --sport data/sports/toy.toml` (developer, full: 8 seeded poses per plane and pose family, far-elevated long-lens and near-high, plus a head-on fiducial pose per image area and a pose behind every plane) and `eval plane --sport data/sports/toy.toml --reduced` (CI, `scripts/ci-local.sh` next to T-LOGO: 2 per plane and family), on the toy sport's wall, 9 degree bank and raised dais and the image areas of `data/graphics/toy-planes.toml`; every measure is judged (texels, edges, fiducials, chords and depth caps, refusals in front, back-side pixels and refusals, the off-plane load refusal, the poses wanted). Coverage (review S1): every sample is classified from the analytic geometry before the render is read (excluded with a reason, or measurable), a measurable sample the render does not show is a miss (judged 0), and every promised graphic has its own floor per pose family (at least 6 measured edge samples; an image area at least 100 interior texel samples per family and 8 fiducials); exclusions are reported by reason. An edge sample whose modelled crossing is too flat for the render's half floats (their error could move it by more than 0.01 px) is excluded from the geometry, "crossing too flat for the half-float render" (review R2-N1; the 0.1 px limit unchanged). Negative controls that must fail it: `cargo test -p notele-tools -- --ignored plane::` (a promised graphic at opacity 0; a graphic whose reference is moved by 0.2 px), in ci-local's part unit. Rising and visible side: one unit test per row of SPEC §21.2's table with generic names (`cargo test -p notele-core field::plane`). Schema: `cargo test -p notele-core golden` and `schema1_venue` (digests taken on main `93cd6b4` before any type changed). The GPU unit tests (`cargo test -p notele-render --features process -- --include-ignored plane`) repeat the placement and back-side checks; require 0 painted pixels without a front-side core `f64` hit at the grazing review case and at the horizon sub-phase cases (a wall and a tilted face, the horizon on pixel centres, the principal point moved below an `f32` ulp; every flat shape and an image area, with a floor of painted pixels so nothing-drawn cannot pass; review R2-B1) and at accepted strong-distortion grazing cases and a sweep of accepted lens profiles (k1, k2 grid, focal 8 to 56 000 px, grazing and off-axis), where the plane path's inverse lens is certified and its error carried into the margins (review R3-B1), the certified bound covering the actual error against the core's inverse at every certified pixel, and the uploaded bracket being the analysed one (review R4-B1); the contract: the plane shader paints only where a certified ray hits the face from its visible side; the reference is the core inverse (since card t_6f038794 it has a root wherever the radius is inside the valid one, D-077), completed by a test-only robust inverse where the core gives no ray (counted separately, now 0; review R5-B1); and a ground image on the review's R5-B1 lens draws accurate texels or nothing (since D-077 it draws, certified, within 0.05 px); a frame whose lens cannot be certified refuses its plane items; keep the core's 5 km range (4 999 m drawn, 5 001 m and 6 000 m not, 130 m at 56 000 px drawn; review R2-S1); and require the ground scene byte-identical to the pre-MB-01 shader's on the running adapter (fixture identity, review R2-N2; a recorded hash is a second check where one exists, else the test prints "NOT VERIFIED"). Measured values: docs/STATUS.md, "MB-01".

#### T-REG: a registered pose is right, or there is none

- **Accuracy.** On `SYN-BSB-OPCAM`, the projected error of the registered pose at the zone's corners and the pad graphic's samples, against truth, is covered by its `e95_m`: >= 95 % coverage, none above 2x.
- **Refusal before error.** On every sweep level and on `SYN-BSB-GATEOFF`, no frame publishes a pose whose error at any graphic sample exceeds that graphic's cut threshold (so T-WRONG = 0 by construction, and that is what is checked).
- **Breakdown points.** Per motion axis and per lighting-drift axis (time since the references, dusk, cloud step), the report names the sweep level where accepted frames fall below 50 % and 10 %, and the reason: search range, patch count, residual, NCC floor or model check. On the lighting axis it also reports the accepted share against time since the references were captured, over a whole synthetic game.
- **Lighting is availability, not error.** On the lighting axis and its `SYN-BSB-GATEOFF` case, no partly shadowed patch makes a frame publish a pose beyond any graphic's cut threshold (checked as "refusal before error" above).
- **Static references (SPEC §18, US 8,599,317 row).** A test that the render process opens the venue's references and patches read-only and that no live-path code adds, refines, re-weights or replaces one; plus a review check of MB-04r against the §18 note.
- **Verifier change.** Every injected wrong pose that the line verifier would cut is also cut by the registration's patch consensus (SPEC §21.4).
- **Time.** Time per frame on the first-use workstation against RenderLayer (D-058).
- **Evidence:** developer, synthetic. Built by MB-04r.
- **Built (synthetic part, card MB-04r, 2027-01-01; D-083).** `cargo test -p notele-core pose::registered` (the fit, its covariance by Monte Carlo, each refusal, the model check on a translated camera, the composition, the e95 propagation); `cargo test -p notele-render -- --ignored register` (registration from no seed, tracking, a loss and a re-acquire, the static-reference digest, the 1080p path, the hand-over between references, the consensus at forced wrong motions); `notele-tools eval reg --venue <venue.toml> --graphics data/graphics/bsb-test.toml --regenerate --compress none --compress h264:30 --out <dir> "$NOTELE_DATA/synth/SYN-BSB/SYN-BSB-OPCAM" "$NOTELE_DATA/synth/SYN-BSB/SYN-BSB-GATEOFF"` and `eval reg --summary <dir>`; every report labelled `synthetic`, the matte `matte truth`. Results (docs/STATUS.md "MB-04r"): **refusal before error 0 (at the 1.5 in zone's 1 in and the 3 in zone's 2 in cut) and T-WRONG 0 wrong-graphic frames** on the whole sweep and every GATEOFF case, clean and at 30 and 10 Mb/s; **accuracy not met**: zone corners 53.6 % covered by their published e95 (>= 95 % wanted), none above 2x clean (worst 1.90x), 13 above 2x at 30 Mb/s (worst 2.21x); the pad's map is unverified, so its e95 is infinite (its registration-only part reported as information); breakdown points per axis in STATUS and D-083; lighting costs availability, not correctness (refusal before error 0 on every lighting level and case; `game/` accepted 9.5 to 12.7 % in every half-hour bin); static references: the two tests and the review check named in D-083 (k); verifier change: 12 100 injected wrong poses, the line verifier without coverage on every CF frame (0 line cuts), the consensus cut 12 098, line-cut-but-consensus-passed 0; the consensus is adopted (D-083 (i)) *(superseded by review round 2: not adopted, below)*; time on this Mac (developer evidence): tracking 3.05 ms median (max 3.90), re-acquire 29.2 ms median (max 36.0) per 1080p frame, one thread; the first-use workstation's run is franky's (the command in STATUS). The shipped rules (SPEC §21.4's values, plus D-083's narrower inlier share) refuse almost every synthetic frame, because the pre-game references were captured in heat shimmer (D-083 (h)). **The real rows (T-REG's accuracy on `REAL-ANN-BSB`, the breakdown against the real motion report) are pending deployment clips.**
- **Review round 2 (D-083 round 2; docs/STATUS.md "MB-04r", "Review round 2").** The stored patches are each the mean of the reference's calibration hold registered to the reference frame (offline, `calibrate venue`; `[reference.patch_mean]`), and the registered e95 adds a reference term for what the frame's residuals cannot see (`Fit::covariance_used`; infinite on a reference without the record). On the same sweep (clean, 30 Mb/s, the 10 Mb/s set; 0.5 px and 1.26 px calibrations) **T-REG's accuracy row is met**: the zone's corners covered by their published sample e95 on 100.0 / 100.0 / 100.0 % and 99.3 / 99.2 / 99.2 %, **none above 2x** (worst 1.21x); without the term 38.2 to 64.4 %. **Refusal before error 0 and T-WRONG 0** on every leg *(on seed 1; superseded by round 3: not on unseen seeds, below)*; accepted 9.2 % to 26.1 % (clean, 0.5 px); `shimmer.displacement_px` L0 to L4 71.8, 68.3, 16.8, 7.5, 1.3 %. `pose::registered::REGISTERED_E95_GATES`, built false and swept, is **true** on that pass. **The patch consensus is not adopted** (`CONSENSUS_VERIFIES = false`: its evidence was vacuous, and it passes wrong poses a calibration error or the better references leave below its residual rule, up to 1.64 in true zone error); with the line rule the zone is shown on 0.0 % of frames (no line coverage in a CF framing), under the consensus as a diagnostic 0.5 to 4.7 %. No diagnostic residual bound (0.75, 1.0, 1.5 px) keeps refusal before error at 0 (GATEOFF `extender-step` publishes a frame 24.9 in off from 0.75 px): the 0.5 px bound stays (D-083 (r2-f), proposed, not applied). Synthetic only; the real rows stay pending deployment clips.
- **Review round 3 (D-083 round 3; docs/STATUS.md "MB-04r", "Review round 3").** Rayleigh's round-2 review found **refusal before error broken on unseen seeds**: GATEOFF `extender-step` published a 25 in wrong pose on 4 of 9 seeds (14 of 36 reports), the frame whose shutter straddles the 2x step, where the registrar locks the pre-step framing as a 44 % ghost that every SPEC rule accepts once the hold-mean references removed the shimmer margin. **A new refusal, narrower than SPEC §21.4 (for Rayleigh's decision): `contrast_drop`**: the median over the inliers of each patch's LK gain against its gain on the track's last 3 matched frames below 0.7 refuses the frame, and the first frame of a track cannot pass; on the tracked path, the re-acquire path and the consensus. Bound fixed on the tuning data only (OPCAM at seed 1: 55 420 accepted frames, statistic minimum 0.782, sd 0.032; blends 0.434 to 0.446) and committed before the population ran. **Population (204 reports: `extender-step` at 29 seeds including 20 held out, the full GATEOFF at seeds 13 and 21, second encodes; clean and 30 Mb/s; both calibrations): refusal before error 0, T-WRONG 0, T-REG none above 2x on every report; the transition frame refused on every report, its statistic 0.420 to 0.454 (at least 0.246 under the bound, 7.7 sd: no knife edge).** **The sweep repeated at the new head:** T-REG with the reference term 99.1 to 100.0 % covered, none above 2x (worst 1.17x), on every leg and both calibrations; refusal before error 0 and T-WRONG 0; accepted 25.3 % (26.1 % in round 2; the cost is the first frame of each track, 2.1 to 2.3 % of frames); the rule refused no OPCAM frame by a measured drop. **`REGISTERED_E95_GATES` stays true, decided on that multi-seed evidence.** Four tests now go RED under the four mutants Rayleigh found surviving on the e95 path (the shot's e95 from the covariance used, the hold-mean record through stage 2, `Σ_patch`'s spatial correlation and its focal-ratio scaling). Synthetic only; the real rows stay pending deployment clips.

#### T-ZONE: the strike-zone box is the operator's box, on the plate

- **Sizing.** For every preset in a test show file and every trim, the drawn outline's bottom and top in the plate's front plane equal 27 % and 53.5 % of the preset height plus the trims, and its width equals the plate's front edge, within 0.01 in (CPU `f64` against the sport expressions).
- **Placement.** On `SYN-BSB` registered CF poses, the drawn outline against its true projection: max <= 0.1 px on noise-free frames.
- **Behaviour.**
  - Drawn over everything (no matte term; tested with an occluder over the box).
  - Never shown without an applied preset.
  - Never shown on a frame without a registered pose (0 frames on `SYN-BSB-GATEOFF`, with the reason in the graphics status).
  - A taken box returns by itself when registration holds again.
  - Take, out and preset apply land on the next frame boundary.
  - Gate behaviour as T-FADE with the zone's limit.
  - Availability reported at 1.5 in and 3 in (§11.2).
- **Guard-rails (SPEC §21.8).** No code path writes a preset or a zone value from an image. A review check, plus a test that the preset file is the only source of `batter_height` on the live path.
- **Evidence:** CI and developer, synthetic; real CF clips reported after deployment. Built by MB-05.

#### Camera-motion report (MB-06a; a report, not a pass/fail test)

`eval camera-motion` measures, on any clip and with no calibration, each frame's motion against reference frames chosen from the clip:
- the per-frame pan, tilt, roll, focal ratio and residual;
- segments: hold, reframe, return, whip and cut;
- spreads per segment type, the shake and shimmer spectra, and where the clip falls on the `SYN-BSB-OPCAM` ranges;
- the lighting drift over the recording: for frames that return to a pitch framing, the share of patch-sized regions whose NCC against the clip's first such frame falls below 0.5, against time (a measure of how fast fixed references would go stale; still no calibration needed).

On `SYN-BSB-OPCAM` it must recover the generated parameters within stated tolerances (developer, synthetic; D-076). Pixel quantities are 1080p-equivalent pixels; each bound is the larger of the absolute and the relative one:

| Quantity (on a `synth motion` clip) | Tolerance |
|---|---|
| per-frame pan, tilt on registered hold frames (RMS error against the true image motion) | 0.15 px |
| per-frame focal ratio; roll (RMS error) | 3e-4; 1e-4 rad |
| reframe offsets | 0.05 ft or 2 % |
| framing widths; zoom step | 1 % |
| return spread (pan/tilt, zoom), against the realised offsets through the same estimator | 0.1 % of frame width or 10 % |
| correction drift; peak rate; zoom creep, each delivery against its own truth (creep over the hold's frames) | 1 px or 10 %; 3 px/s or 15 %; 0.1 percentage point |
| shake amplitude; frequency (from 0.3 px) | 0.15 px or 15 %; 0.5 Hz or 15 % |
| shimmer displacement; correlation length (against the length the same fit reads on the clip's own field) and frequency (from 0.2 px) | 0.1 px or 25 %; 30 % or 15 px (D-076), 0.3 Hz or 25 % |
| segment labels on unambiguous frames | >= 95 % agreement |

Recovery validates exactly the statistic each range-check row reports: a row taken over a set (deliveries, reframes between batters, framings) passes only when every element is within the tolerance (D-076 m). Shimmer correlation lengths below the patch side (about 42 px 1080p-equivalent) are reported as below resolution, so the 20 to 42 px part of the 20 to 200 px range is not resolved by this report (D-076 r).

**Label rule.** The report on the generator's output is labelled `synthetic` (`--label real` is refused); any other input, a camera file, needs `--label synthetic|real` and is never assumed real (D-076). On the first real clips it is the **first real measurement** of the milestone (MB-06). If real motion or lighting drift falls outside a range, the range is widened, the sweep is re-run, and the result is recorded in DECISIONS. The range check reports each row `inside`, `at_edge` (beyond the range by no more than that quantity's tolerance above, measurement noise, which does not count as leaving the range), `outside` or `unmeasured`; only `outside` starts that protocol (D-076).
