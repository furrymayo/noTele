# Plan

Owned by card P0-D (brief §9.5). Status: **proposal, pending the Phase 0 gate.** Phase 1 below is a card graph **on paper only** (D-002): no card exists on the board until Caleb approves the gate, and then each block below becomes one card with the same id, body and dependencies.

## How to read a card block

Each card has one outcome. Fields:

- **Outcome**: what exists when it is done.
- **Accept**: acceptance criteria; test ids are in docs/ACCEPTANCE.md.
- **Prove**: the exact commands the reviewer runs (they are part of the contract; the card creates them if they do not exist yet). All commands run from the card's worktree, with `CARGO_TARGET_DIR` unset (AGENTS.md, "Host builds"; D-023). `$NOTELE_DATA` is the data root outside git (footage, synthetic sets, models, reports).
- **Crates / SPEC**: the crates the card may change and the SPEC sections it implements. Changing a shared type in `notele-core` outside the card's SPEC sections needs a SPEC change in the same PR.
- **After**: cards that must be merged first.
- **Lane**: who does it. `eng` = the engineering profile (franky) with the model tier chosen per card; `design` = usopp (UI/UX); `review` = a cross-vendor cold review of the PR, arranged by the orchestrator. Every card is reviewed by a reviewer who runs the Prove commands (AGENTS.md "Merging").
- **Caleb**: what the card needs from Caleb (hardware, footage, a run, a sign-off). Empty = nothing.

Every card: its own worktree and branch, CI green, hygiene check before push, contact sheet attached if it changes the picture (brief §6), `docs/STATUS.md` and `THIRD_PARTY.md` updated when relevant, no new system dependency outside `scripts/bootstrap.sh`.

## Graph at a glance

```text
M1  M1-01 ─┬─ M1-02 ─┬─ M1-04 ─ M1-05 ─┐
           │         ├─ M1-06 ─────────┼─ M1-07 (M1 tag)
           └─ M1-03 ─┘                 │
M2  M2-01 (footage) ─ M2-02 ─ M2-03 ─┬─ M2-07 (M2 tag)
    M1-06 ─ M2-04 ─ M2-05 ───────────┤
    M1-01 ─ M2-06 ───────────────────┘
M3  M1-05 ─ M3-01 ─ M3-02 ─ M3-03 ─┐
             M1-02 ─ M3-04 ─────────┼─ M3-05 ─ M3-06 (M3 tag)
                                    │
M4  M1-01 ─ M4-01 ─ M4-02 ─┬─ M4-03 (needs M3-04) ─────────┬─ M4-05 ─ M4-06 (bench) ─┐
                           ├─ M4-04 (needs M2-05, M3-05) ──┘                         │
                           └─ M4-07 (NDI backend) ───────────────────────────────────┴─┬─ M4-08 (NDI live) ───┬─ M4-11 (soak, M4 tag)
                                                                                       └─ M4-09 (SDI, Duo 2) ─┘   M4-10 (only if needed, after M4-09)
M5  M5-00 (design, done) ─ M5-01 ─ M5-02 ─ M5-03 ─ M5-04..M5-08 ─ M5-09 (M5 tag)
M6  M6-01 ─ M6-02 ─ M6-03 ─ M6-04 ─ M6-05 (v1.0 tag)
```

Parallelism: M1-02 and M1-03 run in parallel after M1-01; M2 offline work (M2-04 to M2-06) runs alongside M2-01 to M2-03; M4-01 and M4-02 can start once M1 is tagged, alongside M3; M4-07 (NDI backend) can start once M4-02 is merged, alongside M4-03 to M4-06; M5-00 (design) is done (D-020). The engineering lane is one profile, so serial throughput is the main schedule risk (org plan); the graph is ordered so that the hardware-dependent cards (M4-06 onward) are reached early enough to surface hardware gaps.

## Phase 1: Down & Distance v1 (brief §7)

### M1: Field and camera math, synthetic generator

*Done when* one command produces the synthetic clip set with ground truth, and the true camera draws a line that matches the rendered field within 0.1 px (brief §7). Tag `v0.1.0`.

**M1-01 Workspace gates and test-report harness**
- Outcome: CI checks for dependency direction, type ownership and sport-free engine crates; the JSON test-report harness with evidence classes; licence check of `Cargo.lock` against `THIRD_PARTY.md`; the throwaway `spike/` crate and its CI job removed (ci.yml says so once SPEC exists; the spike's evidence stays in DECISIONS and STATUS).
- Accept: T-CRATES, T-REPORT, T-EVIDENCE, T-LICENCE, T-HYGIENE; a deliberately forbidden edge (`notele-engine` -> `notele-vision`) fails CI in a test branch.
- Prove: `bash scripts/ci-local.sh`; `cargo run -p notele-tools -- lint-crates`; `cargo run -p notele-tools -- lint-types`; `cargo run -p notele-tools -- lint-licences`; `cargo test -p notele-tools report::`.
- Crates / SPEC: tools, CI, scripts / §16, §17.3, §19.
- After: gate approval. Lane: eng. Caleb: —

**M1-02 Projection, surface and lens maths in `notele-core`**
- Outcome: `Projection` implemented once (field -> camera -> distorted pixels and back), `Surface` for flat, crown and grid, lens profile interpolation in `ln(focal)`, distortion inverse, mount attitude composition.
- Accept: T-CONV (maths part); property tests over random poses; no third-party type in public signatures.
- Prove: `cargo test -p notele-core`; `cargo test -p notele-core --release -- --ignored proptest_projection`.
- Crates / SPEC: core / §4.
- After: M1-01. Lane: eng. Caleb: —

**M1-03 Sport-data format and football presets**
- Outcome: TOML sport format with schema version, loader and validator, the typed pure expression language (SPEC §9.3), football presets for NCAA, NFL and NFHS layouts (values from docs/RESEARCH.md §5, cited by edition and rule, no rule text), and the toy non-football sport for T-ONE-ENGINE.
- Accept: every preset loads, generates a `FieldModel` whose marking positions match the cited dimensions in unit tests; expression evaluation is total (no panic on any valid input, fuzzed); invalid files give located errors.
- Prove: `cargo test -p notele-core sport::`; `cargo run -p notele-tools -- sport check data/sports/*.toml`.
- Crates / SPEC: core, data/sports / §9.2, §9.3.
- After: M1-01. Lane: eng. Caleb: —

**M1-04 Synthetic generator**
- Outcome: `notele-tools synth` renders a football field from a sport preset and a surface model (lines, hashes, numerals, logos as generic shapes, end zones, turf variation and mowing stripes, shadows) through a parametric camera with lens distortion, adds moving occluders, motion blur and noise, and writes 10-bit 4:2:2 frames plus per-frame ground truth (camera, lens, surface, exact matte, marking visibility).
- Accept: ground-truth camera reprojects rendered marking centres within 0.05 px on noise-free frames; deterministic for a seed (bit-identical rerun); output passes T-FILEIO checks.
- Prove: `cargo run -p notele-tools --release -- synth --preset ncaa --seed 1 --frames 120 --out "$NOTELE_DATA/synth/smoke"`; `cargo test -p notele-tools synth::`.
- Crates / SPEC: tools (uses core, render's GPU helpers if needed) / §4, §6, §9.
- After: M1-02, M1-03. Lane: eng. Caleb: —

**M1-05 The Phase 1 synthetic suite `SYN-P1`**
- Outcome: one command produces every sub-suite of docs/ACCEPTANCE.md §1 (`SYN-STATIC`, `SYN-MOTION`, `SYN-OCCL`, `SYN-GATEOFF`, `SYN-AMBIG`) with a manifest and checksums; a reduced CI set. Also lands T-SYNLINE proper (`eval synline`), deferred here by M1-06 (D-024).
- Accept: manifest lists every clip with its seed and ground truth; rerun reproduces checksums (on the generating host scope, D-022 e); CI set runs in under 5 min on `ubuntu-latest`; T-SYNLINE <= 0.1 px, CI evidence on the reduced set.
- Prove: `cargo run -p notele-tools --release -- synth suite SYN-P1 --out "$NOTELE_DATA/synth/SYN-P1"`; `cargo run -p notele-tools -- synth verify "$NOTELE_DATA/synth/SYN-P1/MANIFEST.json"`; `cargo run -p notele-tools --release -- eval synline "$NOTELE_DATA/synth/SYN-P1"`.
- Crates / SPEC: tools / ACCEPTANCE §1.
- After: M1-04. Lane: eng. Caleb: —

**M1-06 GPU field-graphic drawing with the shared projection**
- Outcome: render crate draws a `Stripe` and an `Area` (SPEC §9.1) draped on the surface with analytic anti-aliasing, camera-relative `f32` upload and tessellation within 0.02 px (SPEC §4.8), in an offline (file) context.
- Accept: T-SYNLINE (<= 0.1 px against the generator's rendered field), T-CONV GPU part (0.05 px), contact sheet.
- Prove: `cargo test -p notele-render -- --include-ignored synline` (lavapipe in CI); `cargo run -p notele-tools --release -- eval synline "$NOTELE_DATA/synth/SYN-P1"`.
- Crates / SPEC: render / §4.7, §4.8, §9.1, §11.2.
- After: M1-02. Lane: eng. Caleb: —

**M1-07 M1 release**
- Outcome: README "how to try it" for M1, tag `v0.1.0`, STATUS updated with T-SYNLINE and T-CONV values.
- Prove: the README commands, verbatim, on a clean clone.
- After: M1-05, M1-06. Lane: eng + review. Caleb: approve tag.

### M2: Line on real footage, calibrated by hand, offline

*Done when* annotated frames from Caleb's clips meet the accuracy target and the keyer keeps players in front of the line (brief §7). Tag `v0.2.0`.

**M2-01 Real footage intake**
- Outcome: Caleb's clips placed under `testdata/real/` (outside git), `MANIFEST.md` and checksums in git, each clip described by camera, lens, shot types, lighting and source (camera recording or NDI), no venue or organisation names (AGENTS.md rule 9). Plus a recorder for Caleb's live source (D-019): `notele-tools record-ndi` lists the NDI senders on the network (or takes a source name or address by hand), records a clean clip from the selected source as 1080p59.94 10-bit 4:2:2 ProRes 422 HQ (8-bit NDI codes widened to 10 bits, SPEC §12.3), refuses any other source format, and checks frame count, rate and colour tags of what it wrote (T-FILEIO checks). It uses the NDI path of D-009 (NDI runtime loaded at run time) and reports "NDI unavailable" without the runtime. Clips recorded this way feed `REAL-ANN` and are marked "source: NDI, 8-bit" in the manifest (D-017).
- Accept: `sha256sum -c` passes; manifest covers the gate footage list (Open questions Q2); a clip recorded from an NDI source passes the T-FILEIO checks and its manifest entry names the source type; without the runtime the recorder exits cleanly with "NDI unavailable".
- Prove: `bash scripts/check-testdata.sh` (and `--self-test`); `bash scripts/check-hygiene.sh`; `cargo test -p notele-io --features ndi ndi::`; `cargo test -p notele-tools --features ndi record_ndi`; `cargo run -p notele-tools --release --features ndi -- record-ndi --list`; with Caleb's source, `record-ndi --source ... --out "$NOTELE_DATA/real/<clip>.mov" --seconds 60` (docs/RUNBOOK.md).
- Crates / SPEC: tools, testdata / §6.1, §12.3.
- After: gate approval. Lane: eng. **Caleb: footage**; for the recorder, an NDI source on the network and the NDI runtime on the recording machine.

**M2-02 Annotation tool**
- Outcome: `notele-tools annotate`: click field points (marking intersections by marking id), true line positions and occluder masks on chosen frames; saves annotations as JSON next to the manifest (outside git).
- Accept: round-trip tests; annotation of a synthetic frame reproduces ground truth within 0.5 px; usable without a config file.
- Prove: `cargo test -p notele-tools annotate::`; `cargo run -p notele-tools --release -- annotate "$NOTELE_DATA/synth/SYN-P1/SYN-STATIC/<clip>"` (for example `ncaa-static-flat-s101`).
- Crates / SPEC: tools / §4.4, §9.2.
- After: M1-03. Lane: eng. Caleb: annotate a few frames per clip if he wants to; otherwise agents annotate and Caleb spot-checks.

**M2-03 Venue, mount and lens calibration (offline)**
- Outcome: solve `CameraMount` (rotation centre, attitude, nodal offset) and `LensProfile` (principal point, distortion versus focal) from annotated frames across the zoom range, fit the crown, write the venue file (outside git).
- Accept: residual on calibration frames reported; hand-calibrated per-frame poses meet T-ACC-REAL (2.5 px RMS) on held-out annotated frames; extender range handled if the lens has one.
- Prove: `cargo run -p notele-tools --release -- calibrate venue --annotations "$NOTELE_DATA/real/ann" --out "$NOTELE_DATA/venues/v1.toml"`; `cargo run -p notele-tools --release -- eval acc-real --hand`.
- Crates / SPEC: core, tools / §4.2, §4.5, §4.6, §9.2.
- After: M2-01, M2-02. Lane: eng. Caleb: camera positions and lenses (Q3), field details (Q4).

**M2-04 Colour keyer and presets**
- Outcome: `MatteStage` colour keyer on the GPU (SPEC §10.2) with include/exclude palettes, LUT, spatial clean-up, `MatteStats`; presets saved per venue, camera and lighting; a sampling tool.
- Accept: T-MATTE synthetic thresholds; contact sheet on real frames (day, night, shadow); Caleb's visual sign-off.
- Prove: `cargo test -p notele-matte`; `cargo test -p notele-render -- --ignored keyer`; `cargo run -p notele-tools --release -- eval matte "$NOTELE_DATA/synth/SYN-P1/SYN-OCCL"`; `cargo run -p notele-tools --release -- contact-sheet matte --clips "$NOTELE_DATA/real" --out <file.ppm>` (exits 2 with "no clips under" until M2-01 footage exists).
- Crates / SPEC: matte, render / §10, §18 (US 10,080,066 and US 11,887,289 notes).
- After: M1-06. Lane: eng. Caleb: sign-off on the contact sheet.

**M2-05 Offline compositor and layer**
- Outcome: texture-through fill, matte x gate x fade alpha, 96 x 72 tile layer (SPEC §11.3), Y'CbCr mix exactly as SPEC §11.3, in an offline file-to-file tool, on both frame layouts (`Planar16` and `V210`).
- Accept: T-PASS on both layouts, including the V210 tile-edge case; mix matches a CPU reference bit-exactly; layer readback time at this tile size reported; contact sheet.
- Prove: `cargo test -p notele-render compositor::`; `cargo run -p notele-tools --release -- composite --venue "$NOTELE_DATA/venues/v1.toml" --in <clip> --out <file>`.
- Crates / SPEC: render / §6.2, §11.
- After: M2-04. Lane: eng. Caleb: —

**M2-06 File I/O backend (GStreamer)**
- Outcome: `VideoInput`/`VideoOutput` for files in `notele-io` (D-009), with frame count, rate and colour-tag checks at every boundary; the D-012 end-of-stream frame loss reproduced on GStreamer 1.24 and fixed or reported upstream with a workaround.
- Accept: T-FILEIO including the EOS regression test, on CI (Ubuntu 24.04 GStreamer) and the Mac.
- Prove: `cargo test -p notele-io --features file`; `bash scripts/ci-local.sh`.
- Crates / SPEC: io / §6, §12.
- After: M1-01. Lane: eng. Caleb: approve `bootstrap.sh` tier-2 packages (Q8).

**M2-07 M2 evaluation and release**
- Outcome: offline line on real footage with hand-calibrated poses: T-ACC-REAL (hand) and T-MATTE reports, contact sheet, README, tag `v0.2.0`.
- Prove: `cargo run -p notele-tools --release -- eval m2 --out reports/m2`.
- After: M2-03, M2-05, M2-06. Lane: eng + review. Caleb: approve tag.

### M3: Automatic tracking and confidence gating

*Done when* the section 6 targets pass on synthetic and real clips (brief §7). Locking on with no operator input is the goal; an operator seed is the fallback. Tag `v0.3.0`.

**M3-01 Marking detector**
- Outcome: detection to SPEC §7.2: a classical line detector near predicted positions, and a learned keypoint/line heatmap model trained offline (Python, `tools/train/`, outside the runtime) on `SYN-P1`-style data plus Caleb's footage, exported to ONNX, run through `ort` in the analysis path; weights stay outside git with their hash and training-data manifest recorded.
- Accept: detection precision and recall per marking class on `SYN-P1` and `REAL-ANN` reported; inference time on CPU EP and (target) GPU EP reported against the 7 ms budget; only allowed datasets used (licence gate below).
- Prove: `cargo test -p notele-vision detect::`; `cargo run -p notele-tools --release -- eval detect --suite SYN-P1`; `python tools/train/train.py --config tools/train/m3-01.toml` (offline).
- Crates / SPEC: vision, tools / §5.3, §7.2.
- After: M1-05, M2-02. Lane: eng (ML). Caleb: footage (Q2).

**M3-02 Camera solve**
- Outcome: robust per-frame solve of pan, tilt, `ln focal` (optionally `k1`) against the fixed field model with covariance and `SolveQuality` (SPEC §7.3); nodal-offset residual measured (SPEC §4.5).
- Accept: T-ACC-SYN on frames where detection is given from ground truth, then with M3-01's detector; rejection rules of §7.3 unit-tested.
- Prove: `cargo test -p notele-vision solve::`; `cargo run -p notele-tools --release -- eval solve --suite SYN-P1`.
- Crates / SPEC: vision / §7.3, §18 (US 8,599,317 note).
- After: M3-01. Lane: eng. Caleb: —

**M3-03 Line identity and global initialisation**
- Outcome: identity cues and `p_correct` (SPEC §7.4), global initialisation from the known position, operator seed path, identity epoch.
- Accept: on `SYN-AMBIG` no accepted wrong identity; with seeds disabled, unaided lock rate reported per sub-suite; T-WRONG fault injection "forced wrong hypothesis" cut on the same frame.
- Prove: `cargo test -p notele-vision identity::`; `cargo run -p notele-tools --release -- eval identity --suite SYN-AMBIG`.
- Crates / SPEC: vision / §7.4, §18 (US 2025/0095157 note).
- After: M3-02. Lane: eng. Caleb: —

**M3-04 Temporal filter and prediction**
- Outcome: constant-velocity filter in `ln focal` space; the pure prediction function in `notele-core` used by render; `PoseEstimate` published.
- Accept: T-JIT on `SYN-STATIC`; prediction error versus horizon reported on `SYN-MOTION`; covariance growth matches observed error (input to T-CONFCAL).
- Prove: `cargo test -p notele-core predict::`; `cargo test -p notele-vision filter::`.
- Crates / SPEC: core, vision / §7.5, §18 (re-read the US 8,599,317 note first).
- After: M1-02, M3-02. Lane: eng. Caleb: —

**M3-05 Confidence, verifier and gate**
- Outcome: `e95_m` propagation with its safety factor fitted on the tuning set (SPEC §8.2), the verifier, the gate state machine (SPEC §8), in render.
- Accept: T-FADE, T-CONFCAL (coverage and both tails, SPEC §8.4 margin), T-WRONG (synthetic, fault injection).
- Prove: `cargo test -p notele-render gate::`; `cargo run -p notele-tools --release -- eval wrong --suite SYN-P1 --inject all`.
- Crates / SPEC: render, core / §8.
- After: M3-03, M3-04, M2-05. Lane: eng. Caleb: —

**M3-06 M3 evaluation and release**
- Outcome: all brief §6 accuracy and gating targets reported on `SYN-P1` and the `REAL-ANN` held-out set: T-ACC-SYN, T-ACC-REAL, T-JIT, T-WRONG (full suite, >= 1 000 000 synthetic graphic-frames, with its statistical bound), T-CONFCAL, T-REACQ; availability per shot width (ACCEPTANCE §8); README; tag `v0.3.0`.
- Prove: `cargo run -p notele-tools --release -- eval m3 --out reports/m3`; `cargo run -p notele-tools --release -- eval wrong --suite SYN-P1 --full` (on demand, not CI).
- After: M3-05. Lane: eng + review. Caleb: approve tag; decide Q12 with the availability numbers.

### M4: Real-time engine and live I/O

*Done when* it holds 1080p59.94 at fixed latency through SDI, video continues when analysis is killed and graphics recover within 2 s, and the soak passes (brief §7). Order (D-017, D-019): file to file faster than real time first (M4-06); then **NDI**, the live input of the initial build (M4-07, M4-08); then **SDI** on the DeckLink Duo 2 (M4-09); then the soak. The tag keeps the brief's done-when, so it needs the SDI card. Card ids were renumbered with this order (D-019); no M4 card existed on the board. Tag `v0.4.0`.

**M4-01 IPC crate**
- Outcome: frame ring, layer ring, status blocks, message channels, protocol versioning (SPEC §13), with the scoped `unsafe` exception documented.
- Accept: T-IPC.
- Prove: `cargo test -p notele-ipc`; `cargo test -p notele-ipc --release -- --ignored stress`.
- Crates / SPEC: ipc / §13, §16.
- After: M1-01. Lane: eng. Caleb: —

**M4-02 Video core**
- Outcome: `notele-video`: capture, delay line, output clock, mixer, audio and ancillary passthrough, real-time threads (SPEC §3.4), local control socket, `RealTime` and `Offline` modes, file backend.
- Accept: T-PASS, T-AV (file), T-INPUT (file simulation), no allocation on real-time threads after start (allocation-counting test), never depends on GPU crates (T-CRATES).
- Prove: `cargo test -p notele-engine video::`; `cargo run -p notele-engine --release --bin notele-video -- --config tests/rtfile.toml`.
- Crates / SPEC: engine, io / §3.2, §3.4, §3.5, §5, §6, §13.4.
- After: M4-01, M2-06. Lane: eng. Caleb: —

**M4-03 Analysis process**
- Outcome: `notele-analysis` wraps M3 detection, solve, identity and filter around the frame ring; newest-frame policy; warm start.
- Accept: in `Offline` mode results identical to M3-06's evaluation; in `RealTime` mode analysis rate reported.
- Prove: `cargo test -p notele-vision --features process`; `cargo run -p notele-tools --release -- eval m3 --via-processes`.
- After: M4-02, M3-04. Lane: eng. Caleb: —

**M4-04 Render process**
- Outcome: `notele-render` applies scene snapshots, predicts the pose, draws, gates and publishes layers by the deadlines of SPEC §5.3.
- Accept: T-LAYER; per-stage timing records (SPEC §17.1).
- Prove: `cargo test -p notele-render --features process`; `cargo run -p notele-tools --release -- bench layer --inject-delays`.
- After: M4-02, M2-05, M3-05. Lane: eng. Caleb: —

**M4-05 Supervisor and crash behaviour**
- Outcome: `notele-supervisor` with the SPEC §3.3 policies; the systemd units of SPEC §3.3 (`notele-video@.service` per channel, `notele-supervisor.service`, `notele.target`) and their lint; discovery of running video cores through their status blocks (never as children); hot-standby analysis only if measured restart > 1.0 s; the video-core watchdog decision.
- Accept: T-CRASH on file I/O (target class) including the systemd cases (`systemctl restart` of the supervisor leaves output ticking) and the unit-file lint in CI; restart times reported; hot-standby and watchdog decisions recorded in DECISIONS.
- Prove: `bash scripts/check-units.sh`; `bash scripts/crash-test.sh --rounds 20 --systemd`.
- After: M4-03, M4-04. Lane: eng. Caleb: —

**M4-06 Target timing on the Linux + NVIDIA machine**
- Outcome: the first target-class numbers: T-RTFILE, T-LAYER, T-CRASH and T-WRONG real-time variant on the bench or dev machine; per-stage budget table of SPEC §5.3 filled with measured values; CUDA/TensorRT EP measured; the shared-GPU measurement of SPEC §5.5: render stage p99 and max (`RenderLayer`, and `RenderUpload` to `LayerPublish`) with analysis idle vs loaded at full rate vs detection forced to overrun into the render window; budgets changed only through a SPEC PR with this evidence. Before the T-RTFILE pass run, the file-output encoder options are measured on the machine (D-018: the spike on the dev machine was limited by the ProRes encode, not the GPU): in-process encode (GStreamer element) against a child process, encoder thread count, and a lossless or raw test output for the real-time check; the report names the output codec of every run. The host's power profile and AC state are recorded with every timing run.
- Accept: the listed tests pass on target class; with analysis loaded the render chain meets its SPEC §5.3 deadlines at p99; if not, the SPEC §5.5 mitigations are evaluated in order and the chosen one is recorded in DECISIONS; any budget miss becomes a recorded decision and a follow-up card, never a silent change.
- Prove: `bash scripts/bench/target.sh` (one command, writes `reports/target/<run>`).
- After: M4-05. Lane: eng (runs on the machine through the agreed access, or Caleb runs the one command). **Caleb: Linux + NVIDIA machine access (Q1); the CUDA 13 runtime libraries and TensorRT installed by hand on it (tier 3, D-018).**

**M4-07 NDI backend: the initial build's live input, and NDI output**
- Outcome: `ndi:` `VideoInput` and `VideoOutput` in `notele-io` behind the `ndi` Cargo feature, with the NDI runtime loaded at run time (D-009); without the runtime the video core runs and reports "NDI unavailable". Per SPEC §12.3 (D-019): the input is **any NDI sender on the network, chosen at run time**: discovery lists the senders the runtime finds, and a source can be given by name or address by hand for networks where discovery does not cross subnets; selection by command-line flag now (`notele-video --ndi-source <name or address>`, `--ndi-list`) and through the control API and the operator UI later (M5-01; docs/design/UI.md §5.2); re-selection on a running video core through its control socket (SPEC §13.4), without a restart. The input takes whatever the sender offers and reports it: 1080p59.94 is the expected format and the only one accepted for on-air output; anything else goes the wrong-format path (SPEC §6.1, §15 V3: alarm, black output at the same timing, graphics cut, no crash) and recovers when the format returns or another source is selected. 8-bit sources feed the 10-bit internal path unchanged: codes are widened to 10 bits at the input (D-017). NDI audio is carried per frame; NDI has no SMPTE ancillary data, which is reported, not faked.
- Accept: T-NDI; T-INPUT and T-AV, NDI variants; a frame-accurate loop through another NDI receiver or sender (T-FILEIO-style frame-count checks); the default build has no NDI dependency (feature off).
- Prove: `cargo test -p notele-io --features ndi`; `cargo run -p notele-engine --release --features ndi --bin notele-video -- --ndi-list`; `bash scripts/hil/ndi-loop.sh --minutes 10`.
- Crates / SPEC: io, engine / §5.1, §6.1, §12, §13.4, §15 (V2, V3).
- After: M4-02. Lane: eng. Caleb: an NDI source on the network and the NDI runtime installed on the machine (by hand).

**M4-08 NDI live run: the initial live build**
- Outcome: the whole engine (M4-02 to M4-05) running live from a selected NDI source on the Linux + NVIDIA machine, output over NDI (or to file); `scripts/hil/ndi-latency.sh`; the initial live overlay test. The source must show a field the solver can map: a camera on a field with markings, or a hand-calibrated shot (M2-03). Any picture exercises the clock and composite path, but line-placement results count only on a field view, and the report says which it had (D-019).
- Accept: T-LAT (NDI, timestamp): output frame index = input index + `L` on every frame, with the host latency reported and labelled as not connector to connector; T-CRASH and T-INPUT with NDI input; T-VCORE, NDI variant (reported); a contact sheet from the live run; every result labelled "input: NDI, 8-bit source" (D-017).
- Prove: `bash scripts/hil/ndi-latency.sh --minutes 10`; `bash scripts/crash-test.sh --rounds 20 --systemd --input ndi`.
- After: M4-06, M4-07. Lane: eng. **Caleb: an NDI camera source showing a marked field (or a hand-calibrated shot) and the Linux + NVIDIA machine; runs the scripts.**

**M4-09 SDI backend and HIL latency on the DeckLink Duo 2**
- Outcome: SDI `VideoInput`/`VideoOutput` through GStreamer's DeckLink elements on the **Blackmagic DeckLink Duo 2** (D-017), reference lock reporting, measured device lead; `scripts/hil/latency.sh`. Output is **composited**: the Duo 2 keys at 8-bit only, so 10-bit fill and key is not enabled on it; fill and key stays designed and tested against the mixer so it can be switched on with a card that keys at 10-bit (D-017, SPEC §11.4). The live-input behaviour built in M4-07 (signal status, format checks, input re-selection) is reused. Map connectors by sub-device index and duplex mode, not by the number in the device name (on a Duo 2 with Desktop Video 16.4, "DeckLink Duo (n)" was sub-device n-1 and did not follow the SDI connector label).
- Accept: T-LAT, T-INPUT, T-AV and T-VCORE on SDI; `L` fixed at 4 or 5 from the measured lead.
- Prove: `bash scripts/hil/latency.sh --minutes 10` (Caleb runs it, report returned).
- After: M4-06, M4-07. Lane: eng; started after M4-08 in the lane's order (NDI first). **Caleb: the production machine with the Duo 2 and Desktop Video installed, loopback cable, house reference; runs the script.**

**M4-10 SDK shim fallback (only if M4-09 shows the GStreamer element cannot meet the contract)**
- Outcome: thin C++ shim over the vendor SDK in its own FFI crate (scoped `unsafe`), SDK fetched by `bootstrap.sh`, never committed.
- Accept: same as M4-09. After: M4-09. Lane: eng. Caleb: approve the SDK download in `bootstrap.sh`.

**M4-11 Soak and M4 release**
- Outcome: `scripts/hil/soak.sh`; T-SOAK passed on SDI; README; tag `v0.4.0`.
- Prove: `bash scripts/hil/soak.sh --hours 4` (Caleb runs it).
- After: M4-08, M4-09. Lane: eng + review. **Caleb: a 4-hour run on the hardware.**

### M5: Operator app

*Done when* Caleb runs a recorded half from the UI and a Stream Deck without editing a config file (brief §7). Tag `v0.5.0`.

**M5-00 Operator UI/UX design** (**done**: Caleb approved rev 2, 2026-11-29, D-020)
- Outcome: Caleb-approved mockups and flows for setup wizards (venue, camera, lens, keyer), live operation (game-state entry, take/out, preview and program, alarms, gate state), show files, and the Stream Deck button layout. The engineering side supplies SPEC §14 and the toolkit constraint (egui, D-010).
- Delivered: **`docs/design/UI.md`** (rev 2, final) with the 14 mockup pages in `docs/design/img/`. It is the design M5-01 onward build to; its §9 lists the API needs M5-01 assesses, and its "Decided" section holds Caleb's ten answers.
- Accept: Caleb approves the mockups (done).
- After: gate approval. Lane: **design (usopp)**. Caleb: review and approve the design (done).

**M5-01 Control process and API v1**
- Outcome: `notele-control` with the SPEC §14 surface, OpenAPI document, event socket, persistence, emergency clean through the video-core socket; the additions docs/design/UI.md §9 asks for (staged game state with TAKE/OUT, shared entry buffer, undo, per-graphic toggle, rule overrides, UI hints, alarm acknowledge, keyer trial, setup resources, key-feedback events), each accepted or answered with a recorded reason; NDI source listing and selection for the video core (SPEC §12.3).
- Accept: API contract tests from the OpenAPI document; emergency clean takes graphics off within one frame even with render stopped.
- Prove: `cargo test -p notele-api`; `bash scripts/api-smoke.sh`.
- After: M4-02, M5-00. Lane: eng. Caleb: —

**M5-02 Football rule graphics as data**
- Outcome: game state, actions and rule graphics for football in the sport file: first-down line, line of scrimmage, goal-to-go (no first-down line), fourth-down colour, red-zone tint, nudge; snapshot publication. The state holds the line to gain as a variable and derives the distance (docs/design/UI.md §4.2 data-model note), so NEXT DOWN keeps the line to gain while the ball moves.
- Accept: T-ONE-ENGINE (football part); state-transition tests for every action.
- Prove: `cargo test -p notele-api rules::`; `cargo test -p notele-core sport::football`.
- After: M5-01, M1-03. Lane: eng. Caleb: —

**M5-03 Operator app shell**
- Outcome: `notele-app` (egui/eframe on wgpu) per docs/design/UI.md (§3, §4, §7, §10, §11): preview and program from shared memory, take and out with fades, alarms and gate state, show load and save.
- Accept: matches the approved design; preview latency reported; app crash leaves output untouched (T-CRASH row U1).
- Prove: `cargo test -p notele-app`; `cargo run -p notele-app --release -- --demo`.
- After: M5-01. Lane: eng. Caleb: —

**M5-04 Setup wizards** (venue, camera, lens, field preset; wraps M2-03; docs/design/UI.md §5.1 to §5.3). **M5-05 Live keyer tuning** (§5.4; preview-only trial if it fits the render budget, else live edits with a one-key revert: Decided item 5). **M5-06 Game-state entry** (keypad and hotkeys for ball position, direction, distance, down; §4.2, §7). **M5-07 Show files** (§6). **M5-08 Companion integration** (module or documented HTTP button set; feedback from the event socket; the 32-key layout of §8 with TAKE, OUT and CLEAN on the same keys on both pages).
- Each: Outcome per docs/design/UI.md; Accept: flows from the design run end to end in a scripted UI test plus API tests; Prove: `cargo test -p notele-app <area>::` and the README steps. After: M5-03 (M5-08 after M5-01). Lane: eng. Caleb: M5-08 needs a Companion host and Stream Deck to try.

**M5-09 Recorded-half acceptance run and release**
- Outcome: T-UI-HALF passed; README; tag `v0.5.0`.
- Prove: Caleb's run, logged through the API; `cargo run -p notele-tools -- eval wrong --from-log <run>`.
- After: M5-04 to M5-08, M4-11. Lane: eng + review. **Caleb: runs a recorded half.**

### M6: Hardening and packaging

Tag `v1.0.0` when done.

- **M6-01 Versioned settings with atomic writes and migration** (T-SETTINGS). After: M5-07.
- **M6-02 Diagnostics bundle** (T-DIAG). After: M6-01.
- **M6-03 Installer**: packages, systemd units, real-time limits (`rtkit` or `CAP_SYS_NICE`), model and GPU-kernel caches prepared at install, version-consistency check (SPEC §15 S2). Prove: install on a clean machine from the README, then `bash scripts/hil/latency.sh --minutes 2`. After: M6-02. Caleb: a clean install target.
- **M6-04 Game-day runbook** including the bypass (docs/RUNBOOK.md), rehearsed once with T-VCORE values. After: M6-03, M4-09. Caleb: rehearses it.
- **M6-05 v1.0.0 release**: full ACCEPTANCE index rerun on target and HIL, contact sheets, tag. After: M6-04. Lane: eng + review. Caleb: approve release.

Lanes for M6: eng, except deployment onto the production machine, which is handed to whoever operates that machine (to be named at the gate, Q1).

## First-use finish line

The first live use needs less than all of Phase 1. Minimum, in this order:

1. M1 to M3 complete: tracking, identity and the gate proven on synthetic and on Caleb's real footage (T-WRONG = 0, T-CONFCAL, T-REACQ).
2. M4-01 to M4-09 and M4-11: the real-time engine live from an NDI source first (M4-08, the initial build), then on the production machine through SDI on the DeckLink Duo 2, composited (D-017), with T-LAT, T-CRASH and T-SOAK passed on that machine.
3. From M5: M5-01 (API with emergency clean), M5-02 limited to the **first-down line and line of scrimmage**, and M5-08 (Stream Deck control through Companion). The full operator app (M5-03 to M5-07) can follow; setup can be done with the M2-03 tools and an agent's help for the first venue.
4. From M6: M6-04, the game-day runbook with a rehearsed bypass. On air, the engine output goes to a switcher input whose fallback is the clean camera (composited mode; fill and key needs a card that keys at 10-bit, which the Duo 2 does not, D-017).
5. Cameras: only the cameras Caleb names for the first use (Q6), each calibrated (M2-03) and soaked.

Not needed for the first use: the SDK shim unless required (M4-10), goal-to-go, fourth-down colour, red-zone tint and nudge (useful, low risk to add next), the M6 installer (a manual install is acceptable once, with the runbook). NDI is no longer on this list: it is the initial build's live input (D-017, D-019).

## Dependency and licence gate (brief §2.8, D-005)

Applies to every crate, library, model, dataset and asset, recorded in `THIRD_PARTY.md` before the PR that adds it, and checked by T-LICENCE.

- Licence of the repo: **MIT OR Apache-2.0** (D-005). Dependencies must be compatible: MIT, Apache-2.0, BSD, ISC, Zlib, Unicode, MPL-2.0 as a separate library, LGPL only dynamically linked (GStreamer, an LGPL FFmpeg build). Anything else needs Caleb.
- Proprietary runtimes (DeckLink, NDI, CUDA, TensorRT): loaded at run time, installed by `scripts/bootstrap.sh` or by hand, **never committed**, never required for the default build.
- Pin exact versions for anything pre-1.0 or release-candidate (`ort` =2.0.0-rc.15, `wgpu` =30.0.2, `gstreamer` =0.25.4; D-007, D-008). Read the pinned version's docs or source; never write against an API from memory (brief §5).
- ONNX Runtime binaries: vendored with their hash or built from a pinned mirror before anything ships (D-008).
- Models: our own weights only, trained on allowed data. Training-data manifest and weight hash recorded; weights stored outside git (brief rule 9).
- **Do not use, port or read** (docs/RESEARCH.md §2, §6; SPEC §18): Slint (licence conflict); BroadTrack code (non-commercial; cite the paper only, do not read the code); PnLCalib, No Bells Just Whistles, sn-gamestate (GPL: papers only); Ultralytics YOLO and FULBO (AGPL); Robust Video Matting, `ndi-sdk-sys`, AJA `ntv2-gst` (GPL); sportsfield_release (non-commercial); unlicensed repositories and datasets; NFL Kaggle data (competition terms); any weights trained on non-commercial or NDA datasets (SoccerNet-trained weights included).
- Datasets with non-commercial or no-derivatives licences (for example SportsMOT, DeepSportRadar, Cityscapes) may not be used to train shipped weights. Research use for comparison only, if at all, with a recorded decision.
- Rule books: cite edition and rule number, restate dimensions in our own words, never copy text or diagrams (docs/RESEARCH.md §5).
- Clean room: no code, assets, UI or names copied from Ross, Sportvision or other vendors (brief §2.8). Patent engineering notes in SPEC §18 are re-read by the cards named there.

## Phase 2: field-tied toolkit and telestrator

Headings only; specified after Phase 1 (brief §7).

## Phase 3: player-aware effects

Headings only.

## Phase 4: 3D, data and reach

Headings only.

## Open questions for Caleb

Each has a recommendation, except Q9, which Caleb has already answered. Q1 to Q6 are the brief §10 list; Q7 onward came out of Phase 0.

**Q1. Production machine, GPU and SDI card; Linux dev and bench machine; GPU for workers.** Partly answered: the SDI card is a **DeckLink Duo 2**, and the initial build's live input is NDI (D-017); the dev machine (Framework 16, RTX 5070) ran the spike on 2026-11-29 (D-018).
The workers' host has no NVIDIA GPU and no Linux (docs/STATUS.md). The Linux + NVIDIA bench box was unreachable during Phase 0, so there are **no target numbers** for any timing in SPEC §5.3; everything measured so far is developer evidence. Recommendation: (a) confirm the dev and bench machine (brief assumption: Framework 16 with RTX 5070, Linux) and give the engineering lane a bounded way to run `scripts/bench/target.sh` on it, or agree that Caleb runs it and returns the report; this is needed before M4-06 and is useful as early as M3-01 (GPU inference time). (b) Production machine: a desktop Linux x86_64 box with a current NVIDIA GPU, CPU cores to spare for the real-time threads, and one SDI card. The GPU class is not yet evidenced: recommend deciding it from the M4-06 numbers on the dev machine's GPU, not before. (c) SDI card: if separate fill and key is wanted at 10-bit, the card must support 10-bit YUVA keying (in the research, DeckLink 8K Pro G2-class; Duo 2, Quad 2 and 4K Extreme 12G do not). If composited output only, a DeckLink card is fine; AJA (libajantv2, MIT, MIT/GPL driver) is the licence-cleanest alternative. Recommendation: DeckLink 8K Pro G2-class unless Caleb already has a card.

**Q2. Test footage.**
Clean, ungraded camera clips (no graphics, no cuts), 1080p59.94 10-bit, from each game camera: wide and tight shots, slow and fast pans, whip pans, both ends of the field, the midfield logo, day, night and shadow, plus segments that must gate off (crowd, tight with no markings). Recommendation: start with 10 to 20 minutes per camera from one game, delivered as ProRes 422 HQ or the camera's native recording; a list per shot type follows from M2-01. Footage stays outside git.

**Q3. Camera positions and lenses; encoder data.**
For each camera: position (rough is fine, calibration refines it), head type, lens model and whether it has an extender, and whether any head or lens can output encoder data (FreeD or similar). Recommendation: image-only tracking as planned; encoder input stays Phase 4 unless a head already supplies it, in which case it becomes an optional pose source and a test reference.

**Q4. Field details.**
Surface (grass or synthetic), crown if known, paint and logo layout, or permission to measure. Recommendation: measure the crown and a few marking positions once (a survey or a laser level along a few cross-field lines); without it M2-03 fits the crown from footage, with less certainty, and the gate pays for it in wide shots.

**Q5. Composited output, fill and key, or both.** Answered for the Duo 2: composited (D-017; the card keys at 8-bit only).
Composited is the brief default and the simplest to cable. Fill and key keeps the clean camera on air in the switcher if the engine fails (SPEC §11.4, §15 V1), but needs the camera input delayed by exactly `L` frames on the switcher side and a card that keys at 10-bit. Recommendation: **composited for the first use**, with the runbook bypass routing the clean camera; design and test fill and key in M4 so it can be switched on later.

**Q6. Cameras for the first live use, and the date.**
Recommendation: one camera (the main wide camera) for the first use; the date sets which of the "not needed for first use" items are dropped from the first-use path.

**Q7. Confirm the stack (D-007) and the spike's departures from the brief.**
The spike found nothing that argues against Rust, wgpu, `ort` and GStreamer. Departures from the brief, stated plainly: (a) the brief asks for a CPU fallback for inference; the spike showed a 5 GFLOP model on the CPU cannot run on the output path in real time (D-008), so the design runs inference in a separate process off the output path (SPEC §3, §5.3) and a CPU-only machine would run analysis below frame rate, relying on prediction and the gate. CPU fallback still exists for development and CI; it is not a production configuration. (b) `ort` is a release candidate and ONNX Runtime's upstream GitHub repository was unavailable from about 2026-11-17, so binaries come from pyke's CDN with hashes until vendored (D-008). Recommendation: approve D-007 to D-012 as written, accept (a) and (b).

**Q8. Approve `scripts/bootstrap.sh`.**
The draft lists tier-1 packages (build and CI) and tier-2 candidates (GStreamer dev files and `gstreamer1.0-libav`, `gstreamer1.0-tools`, `libssl-dev`, an FFmpeg CLI with `prores_ks` for tests). `--apply` is refused while it is a draft. Recommendation: approve tier 1 and the spike's tier-2 additions now; vendor runtimes (DeckLink, NDI, CUDA/TensorRT) stay "installed by hand" until the machine is chosen.

**Q9. Repository visibility and CI.** **Answered: public** (Caleb, 2026-11-28; D-001).
The repo is public so GitHub Actions runs on free public-repo minutes; the hygiene rules (AGENTS.md rule 9, `scripts/check-hygiene.sh`) treat it as public. Going private later would be a new DECISIONS entry and needs paid Actions minutes or a self-hosted runner. No action needed at the gate.

**Q10. Operator UI toolkit.**
Recommendation: egui/eframe on wgpu (D-010): same GPU stack as the engine, MIT OR Apache-2.0, video as a texture without a CPU copy. Touch is basic; if the operator surface must be touch-first, that is a design question for M5-00.

**Q11. Default latency.**
SPEC §5.2 fixes `L = 4` frames (about 67 ms) by default, inside the brief's limit of 5, with one frame of measured margin kept in reserve; `L = 5` only if the SDI device needs two frames of lead. Recommendation: approve 4 as the default target, final value from the M4-09 measurement (SDI on the Duo 2; this card was M4-07 before D-019).

**Q12. Availability in very wide shots.**
The brief's pixel accuracy targets do not by themselves keep the line within 6 in on very wide shots (docs/ACCEPTANCE.md §8): at the real-footage target of 2.5 px RMS, the gate will fade the line on the widest shots rather than risk a wrong one. The conservative `e95_m` that T-CONFCAL now requires (SPEC §8.2, about 1.5 times the propagated value) widens that loss. Recommendation: accept that (rule 1 wins), and decide at M3-06 with measured availability per shot width, using the shot widths actually in Caleb's footage, whether to invest in more accuracy for wide shots.
