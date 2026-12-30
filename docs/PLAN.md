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
M1  done (v0.1.0): M1-01 … M1-07
M2  done: M2-01 M2-02 M2-04 M2-06            (court re-plan, D-030; * = first-use path)
    M2-08* arcs ─ M2-09* params, limit ─ M2-10* court presets ─┬─ M2-13a* intake, annotation tools ─ M2-03* calibration ──┐
                                                               └─ M2-11* court synth ─┬─ M2-14* SYN-BB ───────────────────┴─ M2-15* hardwood keyer ─ M2-07* (v0.2.0)
    M2-04 ─ M2-05* compositor ─ M2-12* image floor graphic ───────────────────────────┘
    M2-13a ─ M2-13b* Caleb's court clips (first delivery 2026-12-16, final: no reshoot, D-053; done 2026-12-28, D-067) ─ real-footage acceptance of M2-03, M2-15, M3-07 (D-042)
    (edges not drawn: M2-11, M2-13a after M2-08; M2-12 after M2-09; M2-15 after M2-05, M2-12; M2-07 after M2-03, M2-05, M2-12, M2-13b, M2-14)
                                  M2-16 football real footage (next season, after M2-07; not in v0.2.0)
M3  M1-05, M2-13b, M2-14 ─ M3-01 ─ M3-02 ─ M3-03 ──┐
                          M1-02 ─ M3-04 ──────────┼─ M3-05 ─ M3-06 (M3 tag, on SYN-P1 + SYN-BB + REAL-ANN-BB held-out; D-030 g)
    M2-03, M2-14, M2-15 ─ M3-07* fixed-pose gate ─┘
M4  M1-01 ─ M4-01* ─ M4-02* ─┬─ M4-04* (needs M2-12, M3-07) ─ M4-05* ─ M4-03 (needs M3-04, M3-05) ─ M4-06 (bench) ─┐
                             └─ M4-07* (NDI backend) ──────────────────────────────────────────────────────────────┴─┬─ M4-08 (NDI live) ───┬─ M4-11 (soak, M4 tag)
                                                                                                                     └─ M4-09 (SDI, AJA) ───┘   M4-10 (libajantv2 shim: fill+key, after M4-09)
    M2-07, M4-05, M4-07, M5-10 ─ M4-12* (locked camera live over NDI: the first live floor logo)
M5  M4-02, M2-12 ─ M5-10* control core ─ M5-01 ─ M5-02 ─ M5-03 ─ M5-04..M5-08 ─ M5-09 (M5 tag);  M5-00 (design, done)
M6  M6-01 ─ M6-02 ─ M6-03 ─ M6-04 ─ M6-05 (v1.0 tag);  M4-12 ─ M6-06* first-use runbook ─ M6-04
MB  baseball (proposal, D-072, Caleb gate): MB-01 planes ─ MB-02 presets ─ MB-03a synth ─ MB-04 calibration ─ MB-05 zone box (+ MB-05d design) ─ MB-07 zone live (needs M4-12)
    MB-06 CF footage, stillness report first;  MB-03b ─ MB-08 backstop logo (needs M2-15) ─ MB-09 mound logo;  MB-10 pitch dot (optional, not February)
```

Parallelism: M2 runs in three lanes after M2-08 (the M2 section's crate gate gives the order inside each crate): the preset and synthetic lane (M2-09, M2-10, M2-11, M2-14), the picture lane (M2-05, which can start now, then M2-12), and the footage lane (M2-13a, M2-03), whose tooling and synthetic proof run now and whose real-footage acceptance waits for Caleb's clips (M2-13b, D-042). M4-01 and M4-02 do not depend on M2 or M3 and can run alongside the M2 lanes; M4-07 (NDI backend) can start once M4-02 is merged; M5-10 once M4-02 and M2-12 are merged. M3-01 to M3-04 (tracking) are off the first-use path and can run after it or between its cards; M3-01 waits for the court data (M2-13b, M2-14). M5-00 (design) is done (D-020). The engineering lane is one profile, so serial throughput is the main schedule risk (org plan); the first-use path below is the order to work in.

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

### M2: The court, offline: a floor logo on real basketball footage, calibrated by hand

*Re-planned around basketball (D-030, D-031, D-032; 2026-12-01).* *Done when* a static image logo is placed on the court floor under the players in Caleb's own basketball clips with hand-calibrated poses: annotated court frames meet the accuracy target (T-ACC-REAL, court), the hardwood matte keeps players and their reflections right (T-MATTE, court; Caleb's sign-off on the contact sheet), and the logo is where it belongs (T-LOGO). Tag `v0.2.0`. Football's real-footage evidence (the brief's M2 wording) moves to M2-16, next season, and does not gate this tag.

Done (merged before the re-plan, kept as they are): **M2-01** (NDI recorder and footage intake, D-029), **M2-02** (annotation tool, D-028), **M2-04** (colour keyer and presets, D-027; its real-frame contact sheet and Caleb's sign-off move to M2-15), **M2-06** (file I/O backend, D-026). Their card blocks below are unchanged except for a **Done** marker.

**Crate gate for M2 (cards that touch the same crate are ordered by `After:`, except where a pair is marked as disjoint modules; the second of such a pair to merge rebases).**

| Crate / area | Cards, in merge order |
|---|---|
| `notele-core` field, scene, sport format | M2-08 -> M2-09 -> M2-12 |
| `notele-core` camera, venue, lens fit | M2-03 (disjoint from M2-12's scene and graphics modules) |
| `notele-core` tracking, gate | M2-09 (`GateThresholds::for_limit`) -> M3-07 |
| `notele-render` | M2-05 (compositor) and M2-08 (`drape`) disjoint, in parallel; then M2-12 (draw, image) -> M2-15 (keyer plate) -> M3-07 (gate, verifier) |
| `notele-matte` | M2-15 |
| `notele-tools` synth | M2-08 -> M2-11 -> M2-14 |
| `notele-tools` annotate, calibrate, testdata, ingest | M2-13a -> M2-03 (M2-13b adds data and threshold values, after both) |
| `notele-tools` image tools, plate tools, eval | M2-12 (`testimage`, `eval logo`); M2-15 (`plate`, `eval matte` court) |
| `data/sports` | M2-08 (arc in the toy sport only) -> M2-09 -> M2-10 |

Parallel lanes once M2-08 is merged: **(a)** M2-09 -> M2-10 -> M2-11 -> M2-14; **(b)** M2-05 (can start now; it needs nothing new) -> M2-12 (also after M2-09); **(c)** M2-13a (after M2-10, so after lane a's second step), then M2-03's tooling and synthetic proof; M2-13b and the real-footage acceptance of M2-03, M2-15 and M3-07 follow when Caleb's clips arrive (D-042). M2-15 waits for M2-05, M2-12, M2-03 and M2-14. One engineering profile works the lanes, so parallel here means no ordering constraint, not simultaneous people.

**M2-01 Real footage intake** (**Done**, D-029)
- Outcome: Caleb's clips placed under `testdata/real/` (outside git), `MANIFEST.md` and checksums in git, each clip described by camera, lens, shot types, lighting and source (camera recording or NDI), no venue or organisation names (AGENTS.md rule 9). Plus a recorder for Caleb's live source (D-019): `notele-tools record-ndi` lists the NDI senders on the network (or takes a source name or address by hand), records a clean clip from the selected source as 1080p59.94 10-bit 4:2:2 ProRes 422 HQ (8-bit NDI codes widened to 10 bits, SPEC §12.3), refuses any other source format, and checks frame count, rate and colour tags of what it wrote (T-FILEIO checks). It uses the NDI path of D-009 (NDI runtime loaded at run time) and reports "NDI unavailable" without the runtime. Clips recorded this way feed `REAL-ANN` and are marked "source: NDI, 8-bit" in the manifest (D-017).
- Accept: `sha256sum -c` passes; manifest covers the gate footage list (Open questions Q2); a clip recorded from an NDI source passes the T-FILEIO checks and its manifest entry names the source type; without the runtime the recorder exits cleanly with "NDI unavailable".
- Prove: `bash scripts/check-testdata.sh` (and `--self-test`); `bash scripts/check-hygiene.sh`; `cargo test -p notele-io --features ndi ndi::`; `cargo test -p notele-tools --features ndi record_ndi`; `cargo run -p notele-tools --release --features ndi -- record-ndi --list`; with Caleb's source, `record-ndi --source ... --out "$NOTELE_DATA/real/<clip>.mov" --seconds 60` (docs/RUNBOOK.md).
- Crates / SPEC: tools, testdata / §6.1, §12.3.
- After: gate approval. Lane: eng. **Caleb: footage**; for the recorder, an NDI source on the network and the NDI runtime on the recording machine.

**M2-02 Annotation tool** (**Done**, D-028)
- Outcome: `notele-tools annotate`: click field points (marking intersections by marking id), true line positions and occluder masks on chosen frames; saves annotations as JSON next to the manifest (outside git).
- Accept: round-trip tests; annotation of a synthetic frame reproduces ground truth within 0.5 px; usable without a config file.
- Prove: `cargo test -p notele-tools annotate::`; `cargo run -p notele-tools --release -- annotate "$NOTELE_DATA/synth/SYN-P1/SYN-STATIC/<clip>"` (for example `ncaa-static-flat-s101`).
- Crates / SPEC: tools / §4.4, §9.2.
- After: M1-03. Lane: eng. Caleb: annotate a few frames per clip if he wants to; otherwise agents annotate and Caleb spot-checks.

**M2-03 Venue, mount and lens calibration on the court (offline)** (re-scoped by D-030, D-031)
- Outcome: from Caleb's annotated court clips (M2-13b; synthetic court clips first, D-042), solve `CameraMount` (rotation centre, attitude, nodal offset) and `LensProfile` (principal point, distortion versus focal) across the zoom range, with and without the extender, from the zoom sweeps; fit the crown term and keep `Flat` unless the fit is significant (SPEC §4.2, D-031 h), reporting the fit either way; solve a **fixed pose** with its covariance for each locked shot and choose its stillness patches (SPEC §7.6); flag markings whose contrast is too low to verify (SPEC §8.3); write the venue file (outside git), whose format this card records in SPEC §9.2 and DECISIONS. A lens profile belongs to the lens, not the venue, and carries to football next season.
- Accept: residual on calibration frames reported; hand-calibrated poses meet T-ACC-REAL (court, 2.5 px RMS) on held-out annotated frames, per zoom position; the extender range handled; lens profile reported as a function of focal with its residual per zoom step; crown fit and decision reported; every fixed pose re-projects its held-out annotations within T-ACC-REAL.
- Prove: `cargo test -p notele-core venue::`; `cargo run -p notele-tools --release -- calibrate venue --sport data/sports/basketball.toml --preset <ncaa|nfhs|nba> --annotations "$NOTELE_DATA/real/ann" --out "$NOTELE_DATA/venues/court1.toml"`; `cargo run -p notele-tools --release -- eval acc-real --hand --venue "$NOTELE_DATA/venues/court1.toml" --annotations "$NOTELE_DATA/real/ann"`; `bash scripts/calib-synth-proof.sh "$NOTELE_DATA/synthetic/m2-03-proof" all`.
- Crates / SPEC: core (camera, venue), tools / §4.2, §4.5, §4.6, §7.6, §8.3, §9.2.
- After: M2-13a for the tool and its synthetic proof; M2-13b for the real-footage acceptance (D-042). Lane: eng. Caleb: camera, lens and extender model (Q3), which rule set the court is painted to and its length if it is a short court (Q4).
- Split (D-042): the card lands in two steps. **Synthetic proof** (after M2-13a), on court clips from `synth --preset bb-ncaa`/`bb-nfhs` (or `SYN-BB` once M2-14 is merged) where the true mount and lens are known, zoom sweeps with and without an extender-like focal range and locked wide, medium and tight shots, annotated by `annotate simulate` with realistic click error: recovered mount, principal point and distortion versus focal match the truth within bounds the card states and justifies from SPEC §4 (lens-profile corner undistort checked across the whole focal range); fixed-pose accuracy on held-out synthetic frames far inside 2.5 px; crown fit stays `Flat` on a flat court; residual report; refusal on degenerate input (too few points, no zoom range). **Real-footage acceptance** (after M2-13b): the Accept line above, unchanged, on Caleb's annotated clips; STATUS shows it as pending until then.
- Delivered (synthetic proof, 2026-12-14): the venue solver and `solve_frame_pose` (core), the venue, lens and plan files (D-047), sweep/extender/aim in `synth`, `calibrate venue`, synthetic-only `calibrate compare`, held-out-only `eval acc-real --hand`, and `scripts/calib-synth-proof.sh`. The synthetic proof passes on `bb-ncaa` seed 7 and `bb-nfhs` seed 11 (STATUS M2-03 has the recovered-vs-true table and what is not proven). Not on this card: `composite --venue` (needed by the M2-07 rehearsal) and named sweeps in the plan file. Real-footage acceptance remains pending M2-13b. *(Since 2026-12-28 (D-067) M2-13b is done and the restored set M2-03 real measured (D-052) is `REAL-ANN-BB`, so the real-footage acceptance no longer waits on the annotation set. Its figures, T-ACC-REAL PASS for the wide, medium A and medium B, are developer evidence from 2026-12-16 and are not re-measured; the gating run at a reviewed commit is M2-07's. Lens profile, extender and the tights stay "not available: no reshoot" (D-053). STATUS "M2-03 on the first court delivery".)*

**M2-04 Colour keyer and presets** (**Done**, D-027; real-frame contact sheet and sign-off moved to M2-15)
- Outcome: `MatteStage` colour keyer on the GPU (SPEC §10.2) with include/exclude palettes, LUT, spatial clean-up, `MatteStats`; presets saved per venue, camera and lighting; a sampling tool.
- Accept: T-MATTE synthetic thresholds; contact sheet on real frames (day, night, shadow); Caleb's visual sign-off.
- Prove: `cargo test -p notele-matte`; `cargo test -p notele-render -- --ignored keyer`; `cargo run -p notele-tools --release -- eval matte "$NOTELE_DATA/synth/SYN-P1/SYN-OCCL"`; `cargo run -p notele-tools --release -- contact-sheet matte --clips "$NOTELE_DATA/real" --out <file.ppm>` (exits 2 with "no clips under" until M2-01 footage exists).
- Crates / SPEC: matte, render / §10, §18 (US 10,080,066 and US 11,887,289 notes).
- After: M1-06. Lane: eng. Caleb: sign-off on the contact sheet (now in M2-15).

**M2-05 Offline compositor and layer** (re-pointed at the court by D-030; **Done** on synthetic, D-034; the court contact sheet is pending M2-07/M2-15)
- Outcome: texture-through fill, matte x gate x fade alpha, 96 x 72 tile layer (SPEC §11.3), Y'CbCr mix exactly as SPEC §11.3, including the chroma premultiplication of D-031 b (filter of the per-pixel premultiplied chroma), in an offline file-to-file tool, on both frame layouts (`Planar16` and `V210`). Graphics come from the sport file and, once M2-12 lands, a graphics file; the contact sheet uses a flat-colour floor `Area` on Caleb's court clips (the image fill is M2-12's).
- Accept: T-PASS on both layouts, including the V210 tile-edge case; mix matches a CPU reference bit-exactly, with a test where chroma differs across a chroma pair; layer readback time at this tile size reported; contact sheet on a court clip.
- Prove: `cargo test -p notele-render compositor::` (and `-- --include-ignored compositor::` on a GPU); `cargo run -p notele-tools --release -- composite "$NOTELE_DATA/synth/SYN-P1/SYN-OCCL/nfl-pan-crown-s302" --out <file.mov> --contact-sheet <file.ppm>` (a synthetic clip's ground-truth camera; `--sport`/`--venue` on a court clip once M2-03 is merged).
- Delivered (2026-12-03): `notele-render::compositor` (`layer`, `gpu` + `compositor.wgsl`, `reference`, `mix`), the draw pass's aux target, `notele-tools composite` with the T-PASS report (registered, in CI on the reduced `SYN-OCCL` clip), `docs/img/m2-05-compositor-contact-sheet.png` (synthetic). Not delivered: the court contact sheet (no court footage yet; M2-07/M2-15), `--sport`/`--venue` inputs (M2-03's venue file).
- Crates / SPEC: render (compositor module), tools / §6.2, §11.
- After: M2-04. Lane: eng. Caleb: —

**M2-06 File I/O backend (GStreamer)** (**Done**, D-026)
- Outcome: `VideoInput`/`VideoOutput` for files in `notele-io` (D-009), with frame count, rate and colour-tag checks at every boundary; the D-012 end-of-stream frame loss reproduced on GStreamer 1.24 and fixed or reported upstream with a workaround.
- Accept: T-FILEIO including the EOS regression test, on CI (Ubuntu 24.04 GStreamer) and the Mac.
- Prove: `cargo test -p notele-io --features file`; `bash scripts/ci-local.sh`.
- Crates / SPEC: io / §6, §12.
- After: M1-01. Lane: eng. Caleb: approve `bootstrap.sh` tier-2 packages (Q8).

**M2-07 M2 evaluation and release (court)** (re-pointed by D-030)
- Outcome: the static floor logo, offline, on Caleb's court clips with hand-calibrated fixed poses and the hardwood matte: T-ACC-REAL (court, hand), T-MATTE (court, with the reflection figures), T-LOGO, T-PASS reports; a contact sheet of locked wide, medium and tight shots with players crossing the logo; README "how to try it" for M2; tag `v0.2.0`.
- Accept: every listed test passes on its dataset at the reviewed commit; the README commands run on a clean clone with the footage directory present.
- Prove: `cargo run -p notele-tools --release -- eval m2 --sport data/sports/basketball.toml --venue "$NOTELE_DATA/venues/court1.toml" --out reports/m2`.
- After: M2-03, M2-05, M2-12, M2-13b, M2-14, M2-15. Lane: eng + review. Caleb: approve tag.
- Re-pointed (D-053): the court clips are the first delivery, final. First-use framings are medium A and medium B, locked at their calibrated zoom, with the graphic in each end area (`data/graphics/bb-first-use.toml`), not the preset logo boxes; the contact sheet covers those two framings. Items this set cannot meet (lens profile and extender, tight and moving accuracy, the wide and tight contact-sheet rows, end-B offline plate, gate-off crowd and bench shots) are reported `not-run` with "not available: no reshoot (Caleb, 2026-12-16)", never as passes; whether the tag goes ahead with them is Caleb's call here (STATUS "The first court delivery is final for first use").

**M2-08 Curved markings: arcs in the sport format, the generator and the GPU** (new, D-031 a)
- Outcome: core first: `MarkingGeometry::Arc` and `Shape::Arc` in `notele-core` (SPEC §9.1), with the arc's point, edge and inside tests in `f64`; the sport format's `shape = "arc"` for families and rule graphics and the new expression functions (`sqrt`, `sin`, `cos`, `asin`, `acos`, `atan2`, `leg`, `pi`; SPEC §9.3.1, §9.3.2); the toy sport gains one arc family and one arc graphic (T-ONE-ENGINE); the generator renders arcs by the same area accounting as stripes; the GPU path tessellates arcs in `f64` before upload to the 0.02 px chord bound against the centre line and both edges, reporting the worst chord error per frame (SPEC §4.8).
- Accept: unit tests of arc geometry (full circle, half circle, negative sweep normalised, arc crossing a stripe); football presets load to bit-identical `FieldModel`s (golden hashes from before the change); invalid arcs give located errors; T-CONV extended to arcs (GPU against `f64`, 0.05 px), chord error <= 0.02 px on every frame; T-SYNLINE on the toy sport's arc (<= 0.1 px against the generator); `lint-sport` clean.
- Prove: `cargo test -p notele-core field:: sport::`; `cargo run -p notele-tools -- sport check data/sports/*.toml`; `cargo run -p notele-tools --release -- render-check --arcs`; `cargo run -p notele-tools --release -- synth --preset toy --seed 3 --frames 60 --out "$NOTELE_DATA/synth/toy-arc"`; `cargo run -p notele-tools --release -- eval synline "$NOTELE_DATA/synth/toy-arc"`; `cargo run -p notele-tools -- lint-sport`.
- Crates / SPEC: core (field, scene, sport), tools (synth), render (drape), data/sports (toy only) / §4.8, §9.1, §9.3.
- After: M1-07. Lane: eng. Caleb: —

**M2-09 Sport parameters, presets and the per-sport wrong-graphic limit** (new, D-031 a2, d)
- Outcome: the sport format's `[parameter.<name>]`, `[preset.<name>]` and `[gate] wrong_limit` (SPEC §9.3.1), loading with a preset plus venue and `--param` overrides, every value checked against its declaration; `GateThresholds::for_limit(W)` in `notele-core` with the SPEC §8.4 ratios and the tied-ratio unit test over the 1 to 12 in range; the limit carried on the loaded sport for the gate; `sport check --preset`.
- Accept: football files unchanged in output (golden hashes) and their limit is 6 in by default; `for_limit(WRONG_LINE_LIMIT_M) == GateThresholds::DEFAULT` exactly; a file with presets loaded without one is an error naming the choices; out-of-range values, unknown parameters and parameters that use constants give located errors; fuzzed parameter values never panic.
- Prove: `cargo test -p notele-core sport:: gate::`; `cargo run -p notele-tools -- sport check data/sports/*.toml`.
- Crates / SPEC: core (sport, gate), tools / §8.4, §9.3.
- After: M2-08. Lane: eng. Caleb: —

**M2-10 Basketball presets: NCAA, NFHS, NBA** (new, D-031 a2; from the court research)
- Outcome: `data/sports/basketball.toml`, one parametric court with presets `ncaa`, `nfhs` and `nba` restated from docs/RESEARCH.md §7 in our own words (edition and rule cited per constant, `basis` per constant, no rule text or diagram): book units (inches and feet), edge references explicit in constant names, centre lines derived, the three-point line built from radius and corner offset with the junction computed, the NFHS court length a parameter (default 84 ft, at most 94 ft), the NCAA restricted-area arc a boolean parameter (men's rules: on; women's: off), the court flat; the default logo regions of RESEARCH §7.3 as `choice` constants; `wrong_limit = "3 in"` (D-036 a, Caleb's Q13; cite this decision, not a `choice`); presets in the order the first use needs them (D-036 b): `ncaa` first and fully tested, `nfhs` must work, `nba` as data only if cheap, with no NBA-specific acceptance work; command-line names `bb-ncaa`, `bb-nfhs`, `bb-nba`; `THIRD_PARTY.md` unchanged (no assets).
- Accept: unit tests check every RESEARCH §7.2 value per preset, including the computed junctions (NCAA 118.57 in and NBA 170.37 in from the end line, within 0.01 in) and the NFHS arc as a true semicircle at the 63 in straights; every marking lies inside the extent at 84 and 94 ft; the logo regions lie inside the court and clear of every line by at least the line width; `lint-sport` clean; low-confidence lane-space positions are `inferred` and flagged in a comment.
- Prove: `cargo test -p notele-core sport::basketball`; `cargo run -p notele-tools -- sport check --preset ncaa --preset nfhs --preset nba data/sports/basketball.toml`; `cargo run -p notele-tools -- sport check --preset nfhs --param court_length=94ft data/sports/basketball.toml`.
- Crates / SPEC: data/sports, core (tests only) / §9.2, §9.3; docs/RESEARCH.md §7.
- After: M2-09 (and the court research, card "basketball court dimensions", done 2026-12-01). Lane: eng. Caleb: —

**M2-11 Court generator: hardwood, paint, gloss and players** (new, D-038)
- Outcome: `notele-tools synth` renders a court from a preset: hardwood strips with grain and per-strip tone, painted regions in several colours (lane, centre circle, three-point area, generated logo shapes with no text or marks), lines in light, dark and coloured paint, the restraining line; indoor lighting (several overhead sources, no hard shadows, gentle falloff); **gloss**: mirrored, darkened and blurred reflections of the players and of the lights on the floor, which the ground-truth matte counts as floor (they are under the finish, SPEC §10.4), with a separate reflection mask; players as occluders with jerseys drawn from floor-paint colours on some seeds; the same parametric camera and lens as football, from high side and low end positions.
- Accept: ground-truth camera reprojects rendered marking centres (arcs included) within 0.05 px on noise-free frames; deterministic for a seed (bit-identical rerun); output passes T-FILEIO; the reflection mask is never part of the occluder matte; a contact sheet of every preset.
- Prove: `cargo test -p notele-tools synth::court`; `cargo run -p notele-tools --release -- synth --preset bb-ncaa --seed 1 --frames 120 --gloss 0.3 --occluders 6 --out "$NOTELE_DATA/synth/bb-smoke" --contact-sheet <file.ppm>`.
- Crates / SPEC: tools (synth) / §4, §6, §9, §10.4.
- After: M2-08, M2-10. Lane: eng. Caleb: —

**M2-12 Image-textured floor graphic (logo or ad)** (new, D-031 b, c; pulls brief Phase 2's logo item forward for the image graphic only)
- Outcome: `AreaImage`, `ImageId` and `SceneImage` in `notele-core` (SPEC §9.1, §9.4); the graphics file (`notele-graphics`, SPEC §9.5) and its loader against a sport and preset; PNG load and the one-time conversion to the premultiplied 16-bit texture with its mipmaps in `f64` with colour-metadata refusal (SPEC §6.2; the texture stays R'G'B'A and rides the M2-05 layer, D-034, the compositor converting every fill to Y'CbCr per pixel: D-037), off the frame path; render samples the image per pixel through the frame's pose with trilinear and anisotropic filtering, under the matte, with texture-through (SPEC §11.2); `notele-tools testimage` writes licence-clean test images from a seed; test graphics files under `data/graphics/` place test images in the default logo regions of each basketball preset; image crate dependency (for example `png`, MIT OR Apache-2.0) recorded in `THIRD_PARTY.md`.
- Accept: T-LOGO (ACCEPTANCE §10.4): placement of image texels against a CPU `f64` reference within 0.1 px on court poses from SYN-BB-style cameras, colour of flat patches within 1 code of the `f64` conversion, alpha ramps monotonic, no colour fringes at alpha edges beyond the chroma-filter bound; a PNG with an ICC profile or non-sRGB chunk is refused with a located error; a missing, oversized or hash-mismatched image leaves the graphic undrawn and raises an alarm; T-PASS unchanged; `lint-sport` clean; contact sheet on synthetic court frames.
- Prove: `cargo test -p notele-core scene:: graphics::`; `cargo test -p notele-render -- --include-ignored image`; `cargo run -p notele-tools --release -- testimage --seed 1 --out "$NOTELE_DATA/images/test-1.png"`; `cargo run -p notele-tools --release -- eval logo --sport data/sports/basketball.toml --preset ncaa --graphics data/graphics/bb-test.toml`.
- Crates / SPEC: core (scene, graphics), render (draw, image), tools / §4.8, §6.2, §9.1, §9.4, §9.5, §11.2, §11.3.
- After: M2-05, M2-09. Lane: eng. Caleb: —

**M2-13a Court intake and annotation tooling** (split from M2-13 by D-042; no real clips needed)
- Outcome: everything the court-footage path needs before the clips exist. Intake: `scripts/check-testdata.sh` and the manifest take camera recordings as well as `record-ndi` clips, lighting value `indoor` added (D-031 j); one format classifier, `notele-tools ingest check`, accepts the camera formats the pipeline can use (ProRes 422 HQ, HQX, high-bitrate H.264 and HEVC, 8- or 10-bit, 4:2:0 or 4:2:2; 1920 x 1080, exactly 59.94 progressive, BT.709 or untagged, legal range) and refuses everything else with what to change at the camera; `notele-tools ingest` brings an accepted file to the pipeline's internal format (ProRes 422 HQ 10-bit 4:2:2, BT.709 tags; ProRes 422 HQ is remuxed, not re-encoded) and checks it with T-FILEIO's checks. Annotation: the tool picks arcs (points along an arc, crossings of an arc with a line or another arc) and works with the court presets (`--sport bb-ncaa`, `bb-nfhs`); the snap handles dark paint as well as light and keeps M2-02's rule (refuse rather than place a wrong point) for arcs. RUNBOOK: "Bringing camera files in" and the "Footage day" checklist (files on disk to annotated `REAL-ANN-BB`).
- Accept: the M2-02-style sweep on synthetic court clips (`SYN-BB-STATIC` if M2-14 is merged, else `synth --preset bb-ncaa`/`bb-nfhs`): every frame, several click seeds, a 5 px click error, placed positions over 0.5 px = 0, with arc crossings and arc samples placed in useful numbers; the SYN-P1 sweep of M2-02 unchanged in its result; synthetic court clips transcoded to each accepted camera format ingest with exact frame counts, passing T-FILEIO's checks, with no geometric shift, and every refused format refused with its camera message; `check-testdata.sh --self-test` covers `indoor` and the format refusals. From the readiness audit of aeaaa2b (D-043), each with a test that fails on aeaaa2b: the court point the audit saw placed wrong (`bb-ncaa` seed 1, gloss 0.3, 6 occluders, frame 90, `restricted_area_straight#0.1`) is refused or placed within 0.5 px, and the sweep includes gloss and occluder clips at 3 and 5 px click error; arcs are first-class in the annotation index; annotation files carry the clip digest, preset, parameters and field digest and are refused on any mismatch, with `split`, per-frame `reflections` (separate from occluders) and per-frame `shot`; `annotate` and `check-testdata.sh` apply the one classifier (interlaced, 29.97, full range, BT.2020/PQ, variable rate, non-square pixels and rotation refused; nothing bobbed or frame-doubled; the untagged BT.709 assumption printed), and the footage directory takes only ingested clips; `--require-footage` fails on an empty manifest, without ffprobe or the classifier, and on subfolders; `ingest` records source provenance and start timecode and `ingest frame` converts a camera timecode to a clip frame.
- Prove: `bash scripts/check-testdata.sh --self-test`; `bash scripts/check-testdata.sh`; `cargo test -p notele-tools -- annotate:: ingest::`; `cargo test -p notele-tools --features fileio ingest::`; `cargo run -p notele-tools --release -- synth --preset bb-ncaa --seed 1 --frames 120 --out "$NOTELE_DATA/synth/bb-ann-1"`; `cargo run -p notele-tools --release -- annotate simulate "$NOTELE_DATA/synth/bb-ann-1" --frames 0-119 --click-error 5 --seed 1`; `cargo run -p notele-tools --release --features fileio -- ingest <camera file> --out "$NOTELE_DATA/real/<clip>.mov"`.
- Crates / SPEC: tools (annotate, ingest), scripts, testdata / §4.4, §6.1, §9.2, §12.3.
- After: M2-08, M2-10. Lane: eng. Caleb: —

**M2-13b Caleb's court clips: intake and annotation** (split from M2-13 by D-042; first delivery 2026-12-16, final for first use: no reshoot, D-053; **Done** 2026-12-28, D-067)
- Outcome: Caleb's court clips from the shot list (docs/STATUS.md, "Court footage") ingested with M2-13a's tools and in the manifest with checksums; annotated frames for `REAL-ANN-BB` (tuning and held-out split fixed before tuning) and `REAL-GATEOFF-BB`, including occluder masks for players over painted areas and, separately, outlines of strong floor reflections (ACCEPTANCE §10.1); the M2-02 snap thresholds retuned on real court paint (dark and coloured lines on wood) and the values recorded in STATUS and DECISIONS.
- Accept: `check-testdata.sh --require-footage` passes with the clips present; the split is recorded in the annotation directory before M2-03 tunes anything; annotation of a synthetic court frame still reproduces ground truth within 0.5 px with the retuned thresholds; Caleb's spot-check of the annotations. This is where M2-03, M2-15 and M3-07 get their real-footage acceptance (D-042); none of their real-footage criteria is relaxed, and `v0.2.0` still needs them.
- Prove: `bash scripts/check-testdata.sh --require-footage`; `cargo test -p notele-tools annotate::`; `cargo run -p notele-tools --release -- annotate --sport bb-ncaa "$NOTELE_DATA/real/<clip>.mov"`; the RUNBOOK "Footage day" checklist, verbatim.
- Crates / SPEC: tools (annotate thresholds), testdata / §4.4, §9.2.
- After: M2-13a. Lane: eng. **Caleb: the court footage (shot list); spot-checks the annotations.**
- Delivered (2026-12-16): 11 clips, one camera position, ingested and annotated (STATUS "Court clips, first delivery"); the snap thresholds were not retuned. **Final (D-053):** this delivery is the real-footage set for first use and `v0.2.0`; nothing waits on a reshoot. What each real-footage item of M2-03, M2-15, M3-07 and M2-07 now uses, and which items are "not available: no reshoot (Caleb, 2026-12-16)", is in STATUS "The first court delivery is final for first use". The last open item on this card is done: **Caleb's step-11 spot-check (2026-12-28, D-067)** signed off `ann-restored/` (D-052 c), which is `REAL-ANN-BB` exactly as it is now (digest in STATUS "Step-11 spot-check: done"). A regenerated set (a snap change such as PR #50's, a retune, another driver) needs a fresh spot-check before it replaces it. The snap thresholds were not retuned; D-053 re-pointed that item (STATUS row "Snap thresholds on real court paint"), and the M2-02 and D-044 values stand.

**M2-14 Synthetic court suite `SYN-BB`** (new, D-046; status in `docs/STATUS.md` "SYN-BB court suite")
- Outcome: one command produces the court sub-suites of ACCEPTANCE §10.1 (`SYN-BB-STATIC`, `SYN-BB-MOTION`, `SYN-BB-OCCL`, `SYN-BB-GATEOFF`, `SYN-BB-GLOSS`, `SYN-BB-AMBIG`) across the three presets and the NFHS length range, with test logos in the default logo regions, a manifest, checksums and a reduced CI set; `eval synline`, `eval matte` and `eval logo` accept the suite.
- Accept: manifest lists every clip with seed and ground truth; rerun reproduces checksums (generating host scope, D-022 e); CI set runs in under 5 min on `ubuntu-latest`; T-SYNLINE (court) <= 0.1 px on the reduced set; the locked-camera clips include bumps and slow drifts with their ground truth for M3-07.
- Prove: `cargo run -p notele-tools --release -- synth suite SYN-BB --out "$NOTELE_DATA/synth/SYN-BB"`; `cargo run -p notele-tools -- synth verify "$NOTELE_DATA/synth/SYN-BB/MANIFEST.json"`; `cargo run -p notele-tools --release -- eval synline "$NOTELE_DATA/synth/SYN-BB"`.
- Crates / SPEC: tools (synth, eval) / ACCEPTANCE §10.1.
- After: M2-11, M2-12. Lane: eng. Caleb: —

**M2-15 Keyer on hardwood: floor plate key, presets per venue and light** (new, D-031 i, D-032 c; takes over M2-04's pending real-frame work)
- Outcome: the reference-plate difference key of SPEC §10.4 in `notele-matte` and render: plate capture from unoccluded frames through the fixed pose (`notele-tools plate capture`), sensor-patch lighting correction, soft difference key, the combination with the colour keyer per preset; colour-keyer presets for hardwood (several paint colours, wood, jerseys that match paint) per venue, camera and lighting; the real-frame contact sheet on court clips (players over the logo regions, reflections, jerseys in floor colours) and **Caleb's visual sign-off** ("keeps players in front of the logo"), which M2-04 left pending; SPEC §18 notes re-read and the design-around recorded in this card's DECISIONS entry.
- Accept: T-MATTE (court) on `SYN-BB-OCCL` and `SYN-BB-GLOSS` within ACCEPTANCE §10.3's thresholds, with reflection holes reported separately; real-frame T-MATTE on `REAL-ANN-BB` occluder masks reported per preset (thresholds fixed with this evidence); `MatteStats` alarm when an empty plate region's paintable fraction drops; no per-pixel state carried between frames (unit test); the plate never changes without an operator capture (unit test).
- Prove: `cargo test -p notele-matte`; `cargo test -p notele-render -- --ignored keyer plate`; `cargo run -p notele-tools --release -- eval matte "$NOTELE_DATA/synth/SYN-BB/SYN-BB-OCCL"`; `cargo run -p notele-tools --release -- eval matte "$NOTELE_DATA/synth/SYN-BB/SYN-BB-GLOSS"`; `cargo run -p notele-tools --release -- contact-sheet matte --clips "$NOTELE_DATA/real" --venue "$NOTELE_DATA/venues/court1.toml" --out <file.ppm>`.
- Crates / SPEC: matte, render (keyer, plate), tools / §10, §18.
- After: M2-03, M2-05, M2-12, M2-14 for the synthetic proof (T-MATTE court on `SYN-BB-OCCL` and `SYN-BB-GLOSS`, the plate and keyer unit tests); M2-13b for the real-frame contact sheet, real-frame T-MATTE on `REAL-ANN-BB` and Caleb's sign-off (D-042; M2-13b done 2026-12-28, D-067, so these wait only on this card's own work). Lane: eng. **Caleb: sign-off on the court contact sheet.**

**M2-16 Football on real footage (deferred to next season)** (new, D-030 c)
- Outcome: what M2 meant for football before the re-plan, on Caleb's football clips when he has them: football footage intake, annotation on turf, M2-03's calibration at a football venue (lenses carry over), the turf keyer contact sheet and Caleb's sign-off, T-ACC-REAL and T-MATTE on turf, the first-down line offline on real football frames; and, once M3-06 is merged, the tracked football results on real footage that `v0.3.0` no longer gates on (T-ACC-REAL tracker, T-WRONG and T-CONFCAL on `REAL-ANN` and `REAL-GATEOFF`, D-030 g).
- Accept: T-ACC-REAL (hand, football) and T-MATTE (turf) as ACCEPTANCE §2 and §6 define them; contact sheet; sign-off; when M3-06 is merged, the M3 football real-footage results reported with `eval m3 --sport data/sports/ncaa.toml`. Gates neither `v0.2.0` nor `v0.3.0`.
- Prove: `cargo run -p notele-tools --release -- eval m2 --sport data/sports/ncaa.toml --venue <football venue> --out reports/m2-football`.
- Crates / SPEC: tools, data / as M2-03, M2-05, M2-15.
- After: M2-07. Lane: eng. **Caleb: football footage (next season).**

### M3: Automatic tracking and confidence gating

*Done when* the section 6 targets pass on synthetic and real clips (brief §7). Since D-030 (g) that means `SYN-P1`, `SYN-BB` and the `REAL-ANN-BB` held-out set: the real clips are court clips, and the tracked football results on real footage join M2-16 next season instead of gating this tag. Locking on with no operator input is the goal; an operator seed is the fallback. Tag `v0.3.0`.

**M3-01 Marking detector**
- Outcome: detection to SPEC §7.2: a classical line detector near predicted positions, and a learned keypoint/line heatmap model trained offline (Python, `tools/train/`, outside the runtime) on `SYN-P1`-style and `SYN-BB`-style data plus Caleb's footage only (no third-party court dataset is usable, D-032 d), exported to ONNX, run through `ort` in the analysis path; weights stay outside git with their hash and training-data manifest recorded. Before merging, the card re-reads the SPEC §18 note on US 11,979,620 and records in DECISIONS how the learned detector stays outside that chain (D-032 b); until then its output does not feed the pose of a frame that airs an image-filled graphic.
- Accept: detection precision and recall per marking class on `SYN-P1`, `SYN-BB` and `REAL-ANN-BB` reported (football `REAL-ANN` reported when it exists, M2-16; not required); inference time on CPU EP and (target) GPU EP reported against the 7 ms budget; only allowed datasets used (licence gate below); the D-032 b DECISIONS entry exists.
- Prove: `cargo test -p notele-vision detect::`; `cargo run -p notele-tools --release -- eval detect --suite SYN-P1`; `python tools/train/train.py --config tools/train/m3-01.toml` (offline).
- Crates / SPEC: vision, tools / §5.3, §7.2.
- After: M1-05, M2-02, M2-13b, M2-14. Lane: eng (ML). Caleb: footage (Q2).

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

**M3-05 Confidence for tracked poses**
- Outcome: `e95_m` propagation for measured and predicted poses with its safety factor fitted on the tuning set (SPEC §8.2), feeding the verifier and gate that M3-07 built; tracked-pose cut conditions (prediction horizon, identity) exercised end to end in render.
- Accept: T-FADE (tracked-pose sequences), T-CONFCAL (coverage and both tails, SPEC §8.4 margin) on `SYN-P1` and `SYN-BB`, T-WRONG (synthetic, fault injection).
- Prove: `cargo test -p notele-render gate::`; `cargo run -p notele-tools --release -- eval wrong --suite SYN-P1 --inject all`; `cargo run -p notele-tools --release -- eval wrong --suite SYN-BB --inject all`.
- Crates / SPEC: render, core / §8.
- After: M3-03, M3-04, M3-07. Lane: eng. Caleb: —

**M3-06 M3 evaluation and release**
- Outcome: all brief §6 accuracy and gating targets reported on `SYN-P1`, `SYN-BB` and the `REAL-ANN-BB` held-out set (D-030 g): T-ACC-SYN, T-ACC-REAL (tracker, court), T-JIT, T-WRONG (full suite, >= 1 000 000 synthetic graphic-frames, with its statistical bound), T-CONFCAL, T-REACQ; availability per shot width (ACCEPTANCE §8 and §10.2); README; tag `v0.3.0`. Football `REAL-ANN` and `REAL-GATEOFF` are not required: the tracked football results on real footage are M2-16's, next season.
- Prove: `cargo run -p notele-tools --release -- eval m3 --out reports/m3`; `cargo run -p notele-tools --release -- eval wrong --suite SYN-P1 --full` (on demand, not CI).
- After: M3-05. Lane: eng + review. Caleb: approve tag; decide Q12 with the availability numbers.

**M3-07 Fixed-pose gate, verifier and stillness check** (new, D-031 e, f; on the first-use path, needs no tracking)
- Outcome: `PoseSource::Fixed` and `CutReason::CameraMoved` in `notele-core` (SPEC §7.6); in render: the polarity-free verifier (SPEC §8.3, every verifiable line in view for a fixed pose), the stillness check against the reference crops chosen at calibration, the gate state machine of SPEC §8.4 with `GateThresholds::for_limit` and the fixed-pose rows, and `e95_m` for a fixed pose from the calibration covariance with the 2D area rule (SPEC §8.2). This card builds the verifier and gate that M3-05 then feeds with tracked poses. Re-reads the SPEC §18 notes (US 8,599,317 for the stillness reference crops, US 11,979,620: no trained classifier in the gate).
- Accept: T-FADE (fixed-pose sequences: stillness fade and cut, 15 frames without a verifier result, operator fade); T-STILL (ACCEPTANCE §10.4): bumps, drifts and shakes on `SYN-BB` locked clips cut or fade on the frames ACCEPTANCE gives, and a still camera with players crossing every patch never cuts; verifier sensitivity: injected pose shifts against score per shot width, reported, with every shot width where the verifier alone would miss the cut threshold named (SPEC §8.3); T-WRONG (court, fixed pose) on `SYN-BB` with injected calibration error, bumps and a moved zoom: 0 wrong-graphic frames; T-CONFCAL (fixed pose) on `REAL-ANN-BB` held-out locked shots and on `SYN-BB` with injected calibration error; stillness thresholds tuned on `SYN-BB` and Caleb's locked clips, with the values and evidence recorded in DECISIONS.
- Prove: `cargo test -p notele-core -- tracking:: gate::`; `cargo test -p notele-render -- gate:: verifier:: stillness::`; `cargo run -p notele-tools --release -- eval wrong --suite SYN-BB --pose fixed --inject all`; `cargo run -p notele-tools --release -- eval still --suite SYN-BB`; `cargo run -p notele-tools --release -- eval confcal --pose fixed --venue "$NOTELE_DATA/venues/<first-use venue>/venue.toml" --annotations "$NOTELE_DATA/real/cal/<plan>" --graphics data/graphics/bb-first-use.toml` (held-out errors against each fixed pose's floor e95 map; on synthetic annotations also every evidenced node against the true camera; D-054).
- Crates / SPEC: core (tracking, gate), render (gate, verifier, stillness), tools (eval) / §7.6, §8, §18.
- After: M2-03, M2-14, M2-15 for everything on `SYN-BB` (T-FADE, T-STILL, verifier sensitivity, T-WRONG, T-CONFCAL with injected error, stillness thresholds on `SYN-BB`); M2-13b for T-CONFCAL on `REAL-ANN-BB` and the stillness thresholds checked on Caleb's locked clips (D-042; M2-13b done 2026-12-28, D-067). Lane: eng. Caleb: —

### M4: Real-time engine and live I/O

*Done when* it holds 1080p59.94 at fixed latency through SDI, video continues when analysis is killed and graphics recover within 2 s, and the soak passes (brief §7). Order (D-017, D-019): file to file faster than real time first (M4-06); then **NDI**, the live input of the initial build (M4-07, M4-08); then **SDI** on the DeckLink Duo 2 (M4-09); then the soak. The tag keeps the brief's done-when, so it needs the SDI card. Card ids were renumbered with this order (D-019); no M4 card existed on the board. Tag `v0.4.0`.

**M4-01 IPC crate**
- Outcome: frame ring, layer ring, status blocks, message channels, protocol versioning (SPEC §13), with the scoped `unsafe` exception documented.
- Accept: T-IPC.
- Prove: `cargo test -p notele-ipc`; `cargo test -p notele-ipc --release -- --ignored --test-threads=1 stress` (ci-local.sh emits the T-IPC report from it, D-033).
- Crates / SPEC: ipc / §13, §16.
- After: M1-01. Lane: eng. Caleb: —

**M4-02 Video core**
- Outcome: `notele-video`: capture, delay line, output clock, mixer, audio and ancillary passthrough, real-time threads (SPEC §3.4), local control socket, `RealTime` and `Offline` modes, file backend.
- Accept: T-PASS, T-AV (file), T-INPUT (file simulation), no allocation on real-time threads after start (allocation-counting test), never depends on GPU crates (T-CRATES).
- Prove: `cargo test -p notele-engine video::`; `cargo run -p notele-engine --release --bin notele-video -- --config tests/rtfile.toml`.
- Crates / SPEC: engine, io / §3.2, §3.4, §3.5, §5, §6, §13.4.
- After: M4-01, M2-06. Lane: eng. Caleb: —

**M4-03 Analysis process**
- Outcome: `notele-analysis` wraps M3 detection, solve, identity and filter around the frame ring; newest-frame policy; warm start. Also (moved here from M4-04 by D-031 g): the render's predicted-pose path (SPEC §5.4, §7.5) wired to analysis output, and the supervisor's analysis policy and hot-standby decision (SPEC §3.3).
- Accept: in `Offline` mode results identical to the in-process evaluation at the merged head (M3-05's `eval wrong` on `SYN-P1` and `SYN-BB`, and `eval m3`); in `RealTime` mode analysis rate reported; T-LAYER with analysis loaded; T-CRASH analysis cases; hot-standby decision recorded in DECISIONS.
- Prove: `cargo test -p notele-vision --features process`; `cargo run -p notele-tools --release -- eval m3 --via-processes`; `bash scripts/crash-test.sh --rounds 20 --systemd --only analysis`.
- After: M4-02, M3-04, M3-05, M4-05. Lane: eng. Caleb: —

**M4-04 Render process**
- Outcome: `notele-render` applies scene snapshots (with images, SPEC §9.4), draws, gates and publishes layers by the deadlines of SPEC §5.3. Ships the **fixed-pose path** (SPEC §7.6, D-031 e): the pose comes from the venue file, not from analysis. The predicted-pose path is M4-03's.
- Accept: T-LAYER (with analysis absent, labelled so; the loaded run is M4-03's); per-stage timing records (SPEC §17.1); image load never blocks a frame (a scripted slow load leaves the graphic undrawn and the layer on time).
- Prove: `cargo test -p notele-render --features process`; `cargo run -p notele-tools --release -- bench layer --inject-delays --pose fixed`.
- After: M4-02, M2-12, M3-07. Lane: eng. Caleb: —

**M4-05 Supervisor and crash behaviour**
- Outcome: `notele-supervisor` with the SPEC §3.3 policies; the systemd units of SPEC §3.3 (`notele-video@.service` per channel, `notele-supervisor.service`, `notele.target`) and their lint; discovery of running video cores through their status blocks (never as children); the video-core watchdog decision. It supervises render and control first; analysis joins in M4-03 (with the hot-standby decision, D-031 g).
- Accept: T-CRASH on file I/O (target class) for render, control and supervisor, including the systemd cases (`systemctl restart` of the supervisor leaves output ticking) and the unit-file lint in CI; restart times reported; watchdog decision recorded in DECISIONS.
- Prove: `bash scripts/check-units.sh`; `bash scripts/crash-test.sh --rounds 20 --systemd`.
- After: M4-04. Lane: eng. Caleb: —

**M4-06 Target timing on the Linux + NVIDIA machine**
- Outcome: the first target-class numbers: T-RTFILE, T-LAYER, T-CRASH and T-WRONG real-time variant on the bench or dev machine; per-stage budget table of SPEC §5.3 filled with measured values; CUDA/TensorRT EP measured; the shared-GPU measurement of SPEC §5.5: render stage p99 and max (`RenderLayer`, and `RenderUpload` to `LayerPublish`) with analysis idle vs loaded at full rate vs detection forced to overrun into the render window; budgets changed only through a SPEC PR with this evidence. Before the T-RTFILE pass run, the file-output encoder options are measured on the machine (D-018: the spike on the dev machine was limited by the ProRes encode, not the GPU): in-process encode (GStreamer element) against a child process, encoder thread count, and a lossless or raw test output for the real-time check; the report names the output codec of every run. The host's power profile and AC state are recorded with every timing run.
- Accept: the listed tests pass on target class; with analysis loaded the render chain meets its SPEC §5.3 deadlines at p99; if not, the SPEC §5.5 mitigations are evaluated in order and the chosen one is recorded in DECISIONS; any budget miss becomes a recorded decision and a follow-up card, never a silent change.
- Prove: `bash scripts/bench/target.sh` (one command, writes `reports/target/<run>`).
- After: M4-03. Lane: eng (runs on the machine through the agreed access, or Caleb runs the one command). **Caleb: Linux + NVIDIA machine access (Q1: the first-use workstation, Ubuntu 26.04, D-056; agents have unprivileged SSH); the CUDA 13 runtime libraries and TensorRT installed by hand on it (tier 3, D-018), in versions that still support its Turing GPU (compute capability 7.5; docs/STATUS.md "First-use workstation").**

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

**M4-09 SDI backend and HIL latency on the AJA Corvid 88** (D-057; was the DeckLink Duo 2, D-017)
- Outcome: SDI `VideoInput`/`VideoOutput` through GStreamer's `ajasrc`/`ajasink` (gst-plugins-bad, built from source by `scripts/build-gst-aja.sh`) on the first-use workstation's **AJA Corvid 88** (D-057), v210, `reference-source=external` on both elements (the reference is card-wide), the sink's `queue-size` tuned from the default 16 (about 8 frames) down to 2 and raised only if T-LAT shows underruns; reference lock reporting, measured device lead; `scripts/hil/latency.sh`. Output is **composited** first; in GStreamer 1.28 the AJA elements carry v210 only, with no alpha, so 10-bit fill and key comes with M4-10. The live-input behaviour built in M4-07 (signal status, format checks, input re-selection) is reused. Map channels by the card's channel and SDI connector numbers, and say in the report which connector carried which signal.
- Accept: T-LAT, T-INPUT, T-AV and T-VCORE on SDI; `L` fixed at 4 or 5 from the measured lead.
- Prove: `bash scripts/hil/latency.sh --minutes 10` (Caleb runs it, report returned).
- After: M4-06, M4-07. Lane: eng; started after M4-08 in the lane's order (NDI first). **Caleb: the AJA driver installed on the first-use workstation (docs/RUNBOOK.md §2.8) and its firmware check, loopback cable, house reference; runs the script.**

**M4-10 Thin C shim over libajantv2: frame-locked 10-bit fill and key** (D-057 (d); was the "only if needed" DeckLink SDK shim)
- Outcome: a thin C shim over libajantv2 (MIT, so it lives in this repo; the SDK itself is fetched at a pinned release by the build and never committed) in its own FFI crate (scoped `unsafe`): fill and key as two v210 playback channels on two SDI outputs, started on the same output interrupt so they stay frame-locked, carrying the mixer's own fill and key (SPEC §11.4); SPEC §11.4 "both" on the card (one input, composited plus fill plus key on three outputs). It also replaces the GStreamer path for composited output if T-LAT needs fewer frames than `ajasink` gives. Reference pattern: AJA's `ntv2llburn` demo (MIT, readable).
- Accept: same as M4-09, plus fill and key alignment: the key and fill outputs sampled on the same frame index on every frame of a 10-minute run (checked on a loop back into the card's inputs), and the switcher's downstream key with the clean camera delayed by `L`.
- After: M4-09. Lane: eng. Caleb: two more SDI outputs cabled to the switcher (fill, key), and the switcher's key set up.

**M4-11 Soak and M4 release**
- Outcome: `scripts/hil/soak.sh`; T-SOAK passed on SDI; README; tag `v0.4.0`.
- Prove: `bash scripts/hil/soak.sh --hours 4` (Caleb runs it).
- After: M4-08, M4-09. Lane: eng + review. **Caleb: a 4-hour run on the hardware.**

**M4-12 Locked-camera live run over NDI: the first live floor logo** (new, D-031 e, g; the first-use path's live card)
- Outcome: the engine live from one locked camera's NDI source on the first-use workstation (Ubuntu 26.04, Quadro RTX 4000, D-056): video core, render (fixed pose), control (M5-10) and supervisor under systemd, output over NDI to the switcher's NDI input (or an NDI-to-SDI converter); the static floor logo taken and cleared from Companion buttons; the stillness check and verifier live; `scripts/hil/fixed-live.sh` (one command: preflight, run, report). Measures on that machine what the first use needs from M4-06: render stage p95, p99 and max with the logo up, layer misses, and the image-load path. **Not** a tracking run: the camera must not pan, tilt or zoom while the logo is up.
- Accept: T-LAT (NDI, timestamp); T-CRASH with NDI input for render, control and supervisor; T-INPUT (NDI variant); T-LAYER on that machine (logo up, no analysis, labelled so); a 1-hour NDI run with 0 frames missed by the engine (slips against the sender's clock counted and reported, SPEC §5.1); live fault injection: bump the camera, move the zoom and cover the stillness patches with people, each giving a cut or fade on the frames ACCEPTANCE §10.4 gives and **0 wrong-graphic frames** in the recorded output (T-WRONG, court, live, checked offline against a re-annotated sample); a contact sheet from the run; every result labelled "input: NDI, 8-bit source".
- Prove: `bash scripts/hil/fixed-live.sh --venue <venue.toml> --graphics <show graphics.toml> --minutes 60` (Caleb runs it, or the engineering lane through agreed access; report returned).
- Crates / SPEC: engine, render, api, scripts / §3.3, §5, §7.6, §8.4, §12.3.
- After: M2-07, M4-05, M4-07, M5-10. Lane: eng. **Caleb: the court with the locked camera on an NDI path, the first-use workstation set up per docs/RUNBOOK.md §2 "First-use host setup (Ubuntu 26.04)" (Q1, D-056), the logo image he is cleared to use, and the run.**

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
- After: M4-02, M5-00, M5-10. Lane: eng. Caleb: —

**M5-10 Control core for the first use** (new, D-031 g; the first-use subset of M5-01, which then extends it)
- Outcome: `notele-control` with the part of SPEC §14 the first use needs: load a show (sport file and preset, venue file, graphics file with its images), publish scene snapshots, take and out per graphic with fades, emergency clean through the video-core socket, NDI source listing and selection, status and alarms (gate state and cut reason per graphic, stillness, image load, input); the OpenAPI document for that subset; a documented Companion button set over Companion's generic HTTP actions (TAKE, OUT, CLEAN, with the gate state as feedback by polling), no Companion module. The full API, persistence and the operator app's needs stay in M5-01.
- Accept: API contract tests from the OpenAPI document; emergency clean takes graphics off within one frame even with render stopped; a show with a missing image or a graphics file for another sport is refused with a located error; the button set drives a recorded clip end to end in a scripted test.
- Prove: `cargo test -p notele-api`; `bash scripts/api-smoke.sh --subset first-use`.
- Crates / SPEC: api, tools / §9.4, §9.5, §14, §12.3.
- After: M4-02, M2-12. Lane: eng. Caleb: a Companion host and Stream Deck to try the buttons.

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
- **M6-03 Installer**: packages, systemd units, real-time limits (`rtkit` or `CAP_SYS_NICE`), model and GPU-kernel caches prepared at install, version-consistency check (SPEC §15 S2). Target: Ubuntu 26.04 LTS on the first-use workstation class (D-056); it automates docs/RUNBOOK.md §2 "First-use host setup", keeps the version holds, sets `NDI_RUNTIME_DIR_V6` in every unit that loads NDI, and checks the AJA driver and both built plugins. Prove: install on a clean machine from the README, then `bash scripts/hil/latency.sh --minutes 2`. After: M6-02. Caleb: a clean install target.
- **M6-04 Game-day runbook** including the bypass (docs/RUNBOOK.md), rehearsed once with T-VCORE values; extends M6-06's first-use runbook to the full system. After: M6-03, M4-09, M6-06. Caleb: rehearses it.
- **M6-05 v1.0.0 release**: full ACCEPTANCE index rerun on target and HIL, contact sheets, tag. After: M6-04. Lane: eng + review. Caleb: approve release.
- **M6-06 First-use runbook (locked camera, floor logo)** (new, D-031 g): docs/RUNBOOK.md sections for the first use: install by hand on the one machine, calibrating the locked camera and choosing its stillness patches (M2-03 tools), capturing the floor plate and keyer preset per light (M2-15), loading the show, pre-show checks (input, `L`, calibration valid, verifier and stillness green on the empty court, a test take), the bypass (the switcher's clean camera input), what the operator must not do (touch the camera, lens or zoom with the logo up), what a cut means (the camera moved: re-calibrate before the logo returns), and returning from bypass; rehearsed once with Caleb on the court. Prove: the rehearsal log and Caleb's sign-off. After: M4-12. Caleb: rehearses it.

Lanes for M6: eng, except deployment onto the production machine, which is handed to whoever operates that machine (to be named at the gate, Q1).

## First-use path: a static floor logo live on one locked camera (D-030 e)

No hard date: Caleb wants it "soon". This is the shortest card set from here to a live static floor logo, under the players, on one locked camera over NDI, with rule 1 intact. Cards marked `*` in the graph; in working order:

1. **Court data and the logo, offline:** M2-08 (arcs), M2-09 (parameters, presets, per-sport limit), M2-10 (court presets), M2-05 (compositor), M2-12 (image floor graphic).
2. **Evidence on synthetic and on Caleb's court:** M2-11 and M2-14 (court generator and `SYN-BB`), M2-13a (intake and annotation tools), M2-03 (calibration and fixed poses), M2-15 (hardwood keyer), each proven on synthetic first; then M2-13b (his clips and annotation) and the real-footage acceptance of M2-03 and M2-15 (his sign-off) (D-042); M2-07 (offline logo on his clips, `v0.2.0`).
3. **Rule 1 without tracking:** M3-07 (fixed-pose gate, polarity-free verifier, stillness check). A camera that moves loses the logo; it never carries it somewhere wrong.
4. **Live:** M4-01, M4-02 (IPC, video core), M4-04 (render, fixed-pose path), M4-05 (supervisor), M4-07 (NDI backend), M5-10 (control core and Companion buttons), M4-12 (the live run on the Linux + NVIDIA machine, 1 hour, with live fault injection).
5. **Runbook:** M6-06, rehearsed once on the court with Caleb.

**Cut from the first use, plainly:**

- **No tracking.** The camera is locked off: no pan, tilt or zoom while the logo is up. Touching the camera cuts the logo until it is re-calibrated. Operated cameras wait for M3 (M3-01 to M3-06) and M4-03.
- **One camera.** Multi-camera and switching between calibrated cameras are later. Graphics are whatever the show's graphics file places in that camera's view (for an NCAA court, at most the two commercial logo regions plus the ad strips).
- **NDI only.** No SDI, no DeckLink Duo 2 (M4-09, M4-10), no SDI soak (M4-11); M4-12's 1-hour NDI run stands in for it and is labelled so. No connector-to-connector latency figure: NDI latency is host timestamps only. The switcher takes the engine's NDI output (or a converter's SDI), with the clean camera as the bypass.
- **No target benchmark** (M4-06) and no analysis process (M4-03); M4-12 measures the render on the one machine it runs on.
- **No operator app.** Control is Companion buttons over HTTP and the API (M5-10); setup uses the M2-03 and M2-15 tools with an agent's help. M5-01 to M5-09 follow.
- **No installer, settings migration or diagnostics bundle** (M6-01 to M6-03): a manual install on one machine with the runbook.
- **No football graphics live**, no shot-clock floor graphic (needs a data feed, D-030 d), no other Phase 2 graphics.
- **No fill and key**: composited output only (D-017).
- **Court wrong-graphic limit**: 3 in (D-036 a; Caleb, Q13).

The football first use keeps its own path, after tracking: M1 to M3 complete (T-WRONG = 0, T-CONFCAL, T-REACQ on football footage, including M2-16); M4-01 to M4-09 and M4-11 (NDI first, then SDI on the Duo 2, composited, D-017, with T-LAT, T-CRASH and T-SOAK on the production machine); M5-01, M5-02 limited to the **first-down line and line of scrimmage**, and M5-08 (Stream Deck through Companion); M6-04 with a rehearsed bypass; only the cameras Caleb names (Q6), each calibrated and soaked. Not needed for it: the SDK shim unless required (M4-10), goal-to-go, fourth-down colour, red-zone tint and nudge, and the M6 installer.

## Dependency and licence gate (brief §2.8, D-005)

Applies to every crate, library, model, dataset and asset, recorded in `THIRD_PARTY.md` before the PR that adds it, and checked by T-LICENCE.

- Licence of the repo: **MIT OR Apache-2.0** (D-005). Dependencies must be compatible: MIT, Apache-2.0, BSD, ISC, Zlib, Unicode, MPL-2.0 as a separate library, LGPL only dynamically linked (GStreamer, an LGPL FFmpeg build). Anything else needs Caleb.
- Proprietary runtimes (DeckLink, NDI, CUDA, TensorRT): loaded at run time, installed by `scripts/bootstrap.sh` or by hand, **never committed**, never required for the default build.
- Pin exact versions for anything pre-1.0 or release-candidate (`ort` =2.0.0-rc.15, `wgpu` =30.0.2, `gstreamer` =0.25.4; D-007, D-008). Read the pinned version's docs or source; never write against an API from memory (brief §5).
- ONNX Runtime binaries: vendored with their hash or built from a pinned mirror before anything ships (D-008).
- Models: our own weights only, trained on allowed data. Training-data manifest and weight hash recorded; weights stored outside git (brief rule 9).
- **Do not use, port or read** (docs/RESEARCH.md §2, §6; SPEC §18): Slint (licence conflict); BroadTrack code (non-commercial; cite the paper only, do not read the code); PnLCalib, No Bells Just Whistles, sn-gamestate (GPL: papers only); Ultralytics YOLO and FULBO (AGPL); Robust Video Matting, `ndi-sdk-sys`, AJA `ntv2-gst` (GPL); sportsfield_release (non-commercial); unlicensed repositories and datasets; NFL Kaggle data (competition terms); any weights trained on non-commercial or NDA datasets (SoccerNet-trained weights included). Basketball (D-032 d, docs/RESEARCH.md §7.5): the DeepSport and DeepSportradar datasets and the DeepSportradar calibration code, the calib3d and deepsport libraries, KaliCalib (paper only), SportsMOT; community-labelled court sets only after a per-set licence check recorded in `THIRD_PARTY.md`. Court models train on `SYN-BB` and Caleb's own footage only.
- Datasets with non-commercial or no-derivatives licences (for example SportsMOT, DeepSportRadar, Cityscapes) may not be used to train shipped weights. Research use for comparison only, if at all, with a recorded decision.
- Rule books: cite edition and rule number, restate dimensions in our own words, never copy text or diagrams (docs/RESEARCH.md §5).
- Clean room: no code, assets, UI or names copied from Ross, Sportvision or other vendors (brief §2.8). Patent engineering notes in SPEC §18 are re-read by the cards named there.
- Images: only images generated by `notele-tools testimage` are used in tests; a real logo or ad is a show asset, kept outside git with the venue file, and Caleb confirms he is cleared to air it (Q15). No team, league, venue or sponsor mark is ever committed.

## Phase 2: field-tied toolkit and telestrator

Headings only; specified after Phase 1 (brief §7). One item is pulled forward by D-030: an image-filled field area (the floor logo, M2-12). The rest of "logos ... and virtual ads on the field" (animated or video fills, ads that track sponsors' schedules, perspective-correct ads on non-floor surfaces) stays here, except flat non-floor surfaces (walls, slopes), which the baseball proposal pulls forward (D-072, "Baseball (MB)" below).

## Phase 3: player-aware effects

Headings only.

## Phase 4: 3D, data and reach

Headings only.

## Baseball (MB): the strike-zone box, then sponsor logos on the backstop and the mound (D-072; proposal, pending Caleb's approval)

*Card MB-00 (this plan, docs only).* Caleb's ask (2026-12-30, D-072 a): baseball is the next sport, for the coming college season (NCAA Division I openers mid-February 2027), with two uses: **sponsor logos on the pitcher's mound and/or the backstop behind home plate**, and **a strike-zone box**. Facts: docs/RESEARCH.md §8. Design: docs/SPEC.md §21 (proposal). Tests: docs/ACCEPTANCE.md §11 (proposal). **These blocks are on paper only** (D-002): no MB card opens until Caleb approves the milestone (Q18 to Q26 below carry the defaults this plan assumes, each pending Caleb). Basketball keeps priority (M2-15, M2-07, M4-12 and the first-use path); no MB card takes the build lock ahead of them.

*Done when* (first graphic): the strike-zone box is live on one locked CF camera over NDI with 0 wrong-graphic frames in a 1-hour run (MB-07). *Then* a sponsor logo on the backstop pad (MB-08) and on the back of the mound (MB-09), each with Caleb's contact-sheet sign-off. A pitch-location dot (MB-10) is optional and outside the February scope.

**What changed from the card's suggested shape, and why:**

- **One camera, the CF pitch camera, for all three graphics in v1** (the card's default put the mound on high home). The back of the mound faces the CF camera, and the physical back-of-mound logo that NCAA allows is placed for that camera (RESEARCH §8.4, §8.6). One locked camera means one calibration, one venue survey and one live path. High home (batter's eye) is a later card.
- **The strike-zone box is itself a vertical-plane graphic** (it stands on the plate's front plane), so the shared engine work (surface planes, MB-01) comes first and the box is its cheap proving ground: no keyer, a small, well-evidenced area.
- **The logos' order is changed too: the backstop before the mound** (the card's default had the mound second). The backstop is a solid pad, so it reuses M2-15's plate key on a solid surface; the mound needs a keyer on dirt that drifts with moisture, cleats and raking and is rarely empty for a plate refresh, the hardest keyer in this plan (MB-09; see the build order below). The research report recommends the same order.
- **The zone needs the backstop calibrated** as evidence, even before any backstop logo exists: the zone's top (about 3.4 ft above the plate for a 6 ft 4 in batter) is only evidenced when the shot's calibration includes observations at height, which in the CF shot are the pad's top edge behind the batter. By the hull arithmetic of SPEC §21.4 the pad top must be about **6.4 ft or higher at 45 ft behind the plate (about 7.4 ft at 60 ft)** and visible in the locked shot; a 4 ft pad never evidences the zone. That is a venue go/no-go (Q25), measured on the survey day.
- **The generator splits in two** (MB-03a geometry and light, MB-03b occluders, net and dirt), so the zone path does not wait for the keyer-only parts.
- **A stillness check on real CF footage comes first** (MB-06's early report), because the riskiest assumption of the milestone is that a CF camera on a long lens outdoors stays still enough for a fixed pose (below).

**Shared engine work vs sport data (T-ONE-ENGINE holds).** Engine, generic, sport-free: surface planes (vertical, tilted and raised level faces) and markings and graphics on them, the outline shape, per-graphic wrong-graphic limits, plane e95 maps and the 3D evidence rule, plates and keying on planes, state presets and their API, the sport and venue schema bumps (MB-01, MB-04, MB-05, MB-08, MB-09). Sport data: `data/sports/baseball.toml` (presets, planes, markings, the zone as a rule graphic, its state and actions; MB-02). Venue data, outside git: the pad face, net coverage, the measured mound slope, survey points, plates. Tools: the ballpark generator, annotation, calibration and evaluation (MB-03a, MB-03b, MB-04, MB-06). `lint-sport` gains the baseball words, so a leak into an engine crate fails CI.

**Crate gate (cards that touch the same crate are ordered by `After:`).**

| Crate / area | Cards, in merge order |
|---|---|
| `notele-core` scene, field, sport, venue | MB-01 -> MB-02 (data and tests) -> MB-04 (plane e95, evidence) -> MB-05 (state presets) |
| `notele-render` | MB-01 (plane draw, image fill) -> MB-08 (plane plates) -> MB-09; rebases on M2-15 (keyer, plate) whichever merges first |
| `notele-matte` | M2-15 -> MB-08 -> MB-09 |
| `notele-api` | MB-05 (state presets) -> MB-10 (feed listener, optional) |
| `notele-tools` synth | MB-03a -> MB-03b |
| `notele-tools` annotate, calibrate, ingest, eval | MB-06 (annotation with the baseball preset) and MB-04 (survey input, calibration on planes): MB-04 after MB-06's tool part |
| `data/sports` | MB-02 |

**MB-00 Baseball plan and design (docs)** (this card; D-072)
- Outcome: docs/RESEARCH.md §8, this section, docs/SPEC.md §21 and docs/ACCEPTANCE.md §11 as proposals, DECISIONS D-072, a RUNBOOK shooting list; no code.
- Accept: Rayleigh's review; Caleb approves the milestone (phase plans are his gate) and answers Q18 to Q26 or accepts their defaults.
- Prove: `bash scripts/check-hygiene.sh`; the docs-only diff (`git diff --stat origin/main`).
- After: the baseball research report (2026-12-30). Lane: eng. **Caleb: approve the milestone; Q18 to Q26.**

**MB-01 Surface planes in the engine: vertical, tilted and raised level faces, the outline shape, per-graphic limits** (shared engine work; SPEC §21.1 to §21.5)
- Outcome: `SurfacePlane` and `SurfaceRef` in `notele-core` (SPEC §21.2); `Anchor::Field` with a surface; every shape on a plane in plane coordinates; `Shape::Outline`; markings on planes; per-graphic `wrong_limit` (never above the sport's); the sport format's `[[plane]]`, `surface`, `verify`, `[frame] convention` (sport schema 2) and the venue file's planes, venue markings, net polygons and `"sport-frame"` token (next venue schema); render: plane tessellation and the per-pixel ray-plane image fill, back-face refusal; the toy sport gains a vertical plane with an image area and an outline (T-ONE-ENGINE); `lint-sport` gains the baseball words (SPEC §21.9).
- Accept: T-PLANE (ACCEPTANCE §11.4); every schema-1 sport and venue file loads to bit-identical models and graphics (golden hashes); graphics leaving a plane's extent and per-graphic limits above the sport's are located load errors; T-LOGO, T-CONV and T-PASS unchanged on `SYN-BB`; `lint-types`, `lint-sport`, `lint-crates`, `lint-licences` all 0.
- Prove: `cargo test -p notele-core scene:: field:: sport:: venue::`; `cargo test -p notele-render -- --include-ignored plane`; `cargo run -p notele-tools -- sport check data/sports/*.toml`; `cargo run -p notele-tools --release -- eval plane --sport data/sports/toy.toml`; `cargo run -p notele-tools -- lint-sport`.
- Crates / SPEC: core, render, tools (eval), data/sports (toy only) / §4.1, §4.2, §8.4, §9.1 to §9.3, §11.2, §21.
- After: MB-00 approved. Lane: eng. Effort: about 6 eng-days. Caleb: —

**MB-02 Baseball presets: NCAA, NFHS, MLB** (sport data; RESEARCH §8.2, §8.3)
- Outcome: `data/sports/baseball.toml`, one parametric file with presets `ncaa` (first, fully tested), `nfhs` (must work) and `mlb` (data only, no MLB-specific acceptance work), restated from RESEARCH §8 in our own words with edition, rule and basis per constant (`documented`, `inferred`, `choice`); command-line names `bsb-ncaa`, `bsb-nfhs`, `bsb-mlb`; the stated frame of SPEC §21.1; markings: home plate (front edge, sides, the two back edges), the pitcher's plate on the mound-table plane, batter's boxes and the catcher's box (`verify = false`: chalk wears during play), foul lines, bases; planes: the plate's front plane, the mound table, front slope and nominal back slope (about 9°, `inferred`), each with the base direction, tilt and visible side of the SPEC §21.2 table (the table at tilt 0, 10 in up, carrying the pitcher's plate; the front slope falling toward home and the back slope toward centre field); the NCAA mound centre `inferred` and flagged; the NCAA catcher's box a parameter with no default borrowed from another book; the zone as an outline rule graphic on the plate's front plane, `over_all`, bottom and top at 27 % and 53.5 % of state `batter_height` plus trims, width the plate's front edge plus a `choice` edge margin (default 0), visible only once a batter is set; trim and reset actions; `[gate] wrong_limit = 3 in` and the zone's `wrong_limit = 1.5 in`, **both pending Caleb (Q22)** and commented so; nothing that is a venue value (backstop distance, pad height, net, cut lines) as sport data.
- Accept: unit tests check every RESEARCH §8.2 value per preset, including the computed plate depth (17 in, within 0.01 in) and the table and slope positions; every marking inside the extent; the zone's corners equal the percentage expressions for a sweep of heights and trims; `lint-sport` clean.
- Prove: `cargo test -p notele-core sport::baseball`; `cargo run -p notele-tools -- sport check --preset ncaa --preset nfhs --preset mlb data/sports/baseball.toml`.
- Crates / SPEC: data/sports, core (tests only) / §9.3, §21.3; RESEARCH §8.
- After: MB-01. Lane: eng. Effort: about 2 to 3 eng-days. Caleb: Q22.

**MB-03a Ballpark generator: geometry and light** (tools)
- Outcome: `notele-tools synth` renders a ballpark from a baseball preset and a synthetic venue (backstop distance, pad faces and height, cut lines): dirt, grass with mowing stripes, the mound with its table, slopes and skirt, chalk lines with wear, the pad; a CF camera (about 340 to 380 ft from the mound, 15 to 40 ft up, long lens, offset from dead centre) and a high-home camera; day (hard sun shadows) and night (several light towers); long-lens shake and heat shimmer at stated amplitudes; venues with a short pad (4 ft) and a tall pad (8 ft) at 45 ft and 60 ft, and a shot that does not see the pitcher's plate, for the zone's evidence go/no-go (SPEC §21.4); `SYN-BSB-STATIC` and `SYN-BSB-GATEOFF` (ACCEPTANCE §11.1) with a manifest and checksums.
- Accept: ground-truth camera re-projects rendered marking and plane-marking centres within 0.05 px on noise-free frames; deterministic per seed; T-FILEIO on the output; contact sheet of each preset from both cameras.
- Prove: `cargo test -p notele-tools synth::ballpark`; `cargo run -p notele-tools --release -- synth --preset bsb-ncaa --camera cf --seed 1 --frames 120 --out "$NOTELE_DATA/synth/bsb-smoke" --contact-sheet <file.ppm>`; `cargo run -p notele-tools --release -- synth suite SYN-BSB --part static,gateoff --out "$NOTELE_DATA/synth/SYN-BSB"` (wrapped in the host's disk guard, as every suite run).
- Crates / SPEC: tools (synth) / §4, §6, §21.
- After: MB-02. Lane: eng. Effort: about 3 to 4 eng-days. Caleb: —

**MB-03b Ballpark generator: players, net and dirt** (tools; only the keyed logos need it)
- Outcome: batter, catcher, umpire, pitcher and fielders as occluders (uniforms in pad and dirt colours on some seeds), bat and ball; the net in front of the pad (coverage, twine width, sag); wet and dry clay, cleat marks, raking between innings, the rosin bag, cast shadows; `SYN-BSB-OCCL`, `SYN-BSB-NET`, `SYN-BSB-DIRT` with masks (net and shadow masks separate from the occluder matte).
- Accept: as MB-03a; the net and shadow masks are never part of the occluder matte; contact sheet.
- Prove: `cargo test -p notele-tools synth::ballpark`; `cargo run -p notele-tools --release -- synth suite SYN-BSB --part occl,net,dirt --out "$NOTELE_DATA/synth/SYN-BSB"`.
- Crates / SPEC: tools (synth) / §10, §21.6.
- After: MB-03a. Lane: eng. Effort: about 4 eng-days. Caleb: —

**MB-04 Calibration and confidence for the locked CF camera** (synthetic proof, then real; SPEC §21.4)
- Outcome: `calibrate venue` with the baseball preset and a survey file (pad face and corners, mound points) on the long-lens CF geometry, fixed-focal per locked shot (D-052): residuals per ground, plane and venue marking; plane e95 grids per fixed pose and the 3D evidence rule; the verifier without wearing markings; stillness patches on planes and the operator's exclusion regions; `eval confcal --pose fixed` and `eval acc-real` on planes; the zone's evidenced height per fixed pose and the tallest batter it covers (SPEC §21.4 go/no-go); an availability report for the zone and the logo regions at the limits pending Caleb.
- Accept: synthetic: recovered pose and e95 against truth on `SYN-BSB-STATIC` (T-CONFCAL coverage >= 95 %, none above 2x); the evidenced height on the short-pad, tall-pad and no-mound venues within the hull arithmetic of SPEC §21.4 (the short pad and the no-mound shot report the zone unevidenced and show it on 0 frames: a reported result, not a failure); the verifier's coverage on a tight CF shot reported, any shortfall decided in DECISIONS with evidence; real (after MB-06): T-ACC-REAL and T-CONFCAL on `REAL-ANN-BSB` held-out, and the first venue's go/no-go against its roster (a fail is a DECISIONS entry with the evidence and options for Caleb, SPEC §21.4).
- Prove: `cargo test -p notele-core venue:: confidence::`; `cargo run -p notele-tools --release -- calibrate venue --sport data/sports/baseball.toml --preset ncaa --annotations <dir> --survey <survey.toml> --out <venue.toml>`; `cargo run -p notele-tools --release -- eval confcal --pose fixed --venue <venue.toml> --annotations <dir> --graphics data/graphics/bsb-test.toml`.
- Crates / SPEC: core (venue, confidence), render (verifier, stillness), tools (calibrate, eval), data/graphics / §7.6, §8.2, §8.3, §21.4.
- After: MB-01, MB-02, MB-03a; MB-06 for the real-footage part. Lane: eng. Effort: about 5 eng-days for the synthetic part, about 1.5 more for the real part. Caleb: —

**MB-05d Zone operator controls: Companion button set and flow** (design)
- Outcome: the design lead's approved layout for the zone: show and hide per pitch, batter preset select (by an opaque label), top and bottom trims, reset, and feedback (taken, shown, why not), built on the API of SPEC §21.7.
- Accept: Caleb approves the mockup.
- After: MB-00 approved. Lane: **design (usopp)**. Caleb: review and approve.

**MB-05 Strike-zone box, offline** (the first baseball graphic; SPEC §21.5, §21.7)
- Outcome: state presets in core and control (`GET /game/presets`, `POST /game/presets/{name}/apply`) loaded from a show-side file outside git; the zone taken and cleared, trimmed and re-sized through the API and the MB-05d button set; `composite` of the zone on `SYN-BSB` and on Caleb's CF clips with the calibrated fixed pose; contact sheet; the RUNBOOK steps for loading a lineup.
- Accept: synthetic rows first: T-ZONE (ACCEPTANCE §11.4), T-WRONG (zone, 0 wrong frames) and T-STILL on `SYN-BSB-STATIC`/`-GATEOFF`; the button set drives a recorded clip end to end in a scripted test; the SPEC §21.8 rules hold (review check). Real rows, after MB-06's annotation and MB-04's real part: T-WRONG and T-STILL on real CF clips, availability per shot reported, and **Caleb's sign-off on the contact sheet**. The card closes on both.
- Prove: `cargo test -p notele-api presets::`; `cargo test -p notele-core sport::baseball`; `bash scripts/api-smoke.sh --subset zone`; `cargo run -p notele-tools --release -- composite <CF clip> --sport data/sports/baseball.toml --preset ncaa --venue <venue.toml> --graphics <show graphics.toml> --presets <lineup.toml> --out <file.mov> --contact-sheet <file.ppm>`.
- Crates / SPEC: core (state presets), api, tools / §9.4, §14, §21.7.
- After: MB-04 (synthetic part), MB-05d; MB-06 and MB-04's real part for the real rows. Lane: eng. Effort: about 4 eng-days. **Caleb: sign-off on the zone contact sheet.**

**MB-06 Baseball footage: intake, survey and annotation; real stillness report first**
- Outcome: Caleb's CF clips (and high home if he has them) ingested with the M2-13a tools and in the manifest (ordinary school recordings are supported input, no bit-rate floor, D-051); **first deliverable: a stillness report on the real CF clips** (frame-to-frame and drift displacement over an at-bat and an inning, measured with M3-07's patch correlation against a frame of the clip; no calibration needed) so the locked-camera assumption is tested before MB-05 finishes; then annotation with the baseball preset (ground markings, pad edges, occluder masks over the pad and mound, net areas) into `REAL-ANN-BSB` with its split; a RUNBOOK "Shooting baseball footage" checklist (proposed in MB-00; MB-06 adds the survey file format).
- Accept: `check-testdata.sh --require-footage` passes; the stillness report states, per clip, the share of frames under 0.5 px and 1.5 px from the reference; split fixed before MB-04 tunes; Caleb's spot-check of the annotations.
- Prove: `bash scripts/check-testdata.sh --require-footage`; `cargo run -p notele-tools --release -- eval still --reference-frame <n> <CF clip>` (MB-06 adds the reference-frame mode: patches from one frame of the clip, no venue file); `cargo run -p notele-tools --release -- annotate --sport bsb-ncaa <clip>`.
- Crates / SPEC: tools (annotate, eval), testdata, docs/RUNBOOK.md / §6.1, §7.6, §21.
- After: MB-02 for the annotation part (the stillness report needs only that small reference-frame mode and can run as soon as clips exist). Lane: eng. Effort: about 2 to 3 eng-days. **Caleb: CF footage (any recorded school game or scrimmage from the CF camera position), the site survey, the annotation spot-check.**

**MB-07 Strike-zone box live on the locked CF camera over NDI**
- Outcome: the zone on the first-use live path (M4-12's engine, render, control and supervisor) with the baseball show: CF camera's NDI source in, NDI out to the switcher; Companion buttons; a 1-hour run with fault injection (bump, zoom, people across the stillness patches).
- Accept: as M4-12 (T-LAT NDI, T-CRASH, T-INPUT, T-LAYER on the first-use workstation), and **0 wrong-graphic frames** in the recorded output (T-WRONG, zone, live, checked offline against a re-annotated sample); labelled "input: NDI, 8-bit source".
- Prove: `bash scripts/hil/fixed-live.sh --venue <venue.toml> --graphics <show graphics.toml> --presets <lineup.toml> --minutes 60`.
- Crates / SPEC: engine, render, api, scripts / §7.6, §8.4, §12.3, §21.
- After: MB-05, M4-12. Lane: eng. Effort: about 2 to 3 eng-days plus Caleb's run. **Caleb: the locked CF camera on an NDI path at the park, the run.**

**MB-08 Backstop logo: the first keyed vertical-plane graphic** (SPEC §21.6)
- Outcome: an image logo on the pad face, keyed under batter, catcher and umpire: plate capture on the plane, the difference key plus the colour keyer per pad colour, the net handled by residual re-add or a synthetic net texture inside the venue's net polygons (chosen with evidence; no per-strand matte), solid pad only (no LED panels); contact sheet on synthetic and real CF frames.
- Accept: T-MATTE (backstop) on `SYN-BSB-OCCL` and `SYN-BSB-NET` with net-covered pixels reported separately; real T-MATTE on `REAL-ANN-BSB` masks; T-PLANE and T-WRONG (logo) unchanged; the D-032 and R1 to R10 rules re-read and the choice recorded in this card's DECISIONS entry; **Caleb's sign-off** ("keeps the batter, catcher and umpire in front of the logo; the net reads in front of it").
- Prove: `cargo test -p notele-matte`; `cargo test -p notele-render -- --ignored keyer plate plane`; `cargo run -p notele-tools --release -- eval matte "$NOTELE_DATA/synth/SYN-BSB/SYN-BSB-NET"`; `cargo run -p notele-tools --release -- contact-sheet matte --clips "$NOTELE_DATA/real" --venue <venue.toml> --out <file.ppm>`.
- Crates / SPEC: matte, render, tools / §10, §18, §21.6, §21.8.
- After: MB-04, MB-03b, **M2-15 merged** (its plate key is the base). Lane: eng. Effort: about 6 to 8 eng-days. **Caleb: sign-off; a pad logo he is cleared to air (Q15's rule).**

**MB-09 Mound logo: a tilted plane and a keyer on dirt** (SPEC §21.6)
- Outcome: an image logo on the back slope, from the measured plane (four or more survey points) or the nominal 9°; plate on the slope, re-captured between innings, with the lighting correction; cast shadows and the rosin bag handled as decided with evidence (R2 ratio form or a reported hole); availability on the grazing view reported against the surface-distance limit.
- Accept: T-MATTE (mound) on `SYN-BSB-DIRT` and `SYN-BSB-OCCL` (pitcher over the logo), cast-shadow pixels reported separately; real T-MATTE; `MatteStats` alarm on a drifted plate; **Caleb's sign-off**.
- Prove: `cargo run -p notele-tools --release -- eval matte "$NOTELE_DATA/synth/SYN-BSB/SYN-BSB-DIRT"`; `contact-sheet matte` on real mound frames.
- Crates / SPEC: matte, render, tools / §10, §21.6.
- After: MB-08. Lane: eng. Effort: about 6 to 8 eng-days. **Caleb: sign-off; the mound logo.**

**MB-10 Plate-location dot from a licensed pitch-tracking feed** (optional; **not in the February scope**)
- Outcome: a listener in the control process for the in-stadium broadcast feed (JSON over UDP, RESEARCH §8.3), the feed's plate-crossing point mapped onto the plate's front plane (axis signs and origin confirmed in a live test), a timed over-everything dot; video stamped in UTC for alignment; parser tests on the CC BY table. No tracer, no trajectory, no ball/strike verdict (SPEC §21.8).
- Accept: parser tests; dot placement against the feed's point on synthetic poses; a live test session's sign check.
- After: MB-05, Caleb's decision (Q20) and a school's written permission. Lane: eng. Effort: about 4 to 6 eng-days. **Caleb: the decision; the permission.**

### Baseball build order and what is realistic by mid-February

From 2027-01-04 to the openers (about 2027-02-12) is six working weeks (30 working days). The engineering lane is one profile and basketball keeps priority (M2-15, M2-07, M4-12), so the plan's base case is that baseball gets **half of the lane**. The dates below are computed, not estimated: effort (the middle of each range) is added up in order, divided by baseball's share of the lane, and counted in working days (Monday to Friday, no holidays) from Monday 2027-01-04; each date is the day that card finishes. A second column shows baseball at 80 % of the lane, which leaves basketball one day in five; it is an upper bound to show the sensitivity, not a recommendation. Any slip moves every later date by about two working days per eng-day at half the lane.

| Order | Card | Effort (eng-days) | Needs | Cumulative | Finishes, half the lane | Finishes, 80 % of the lane |
|---|---|---|---|---|---|---|
| 0 | MB-06 stillness report on real CF clips | 1 | Caleb's CF clips | 1 | 01-05 (or 2 working days after clips arrive) | 01-05 |
| 1 | MB-01 surface planes | 6 | approval | 7 | 01-21 | 01-14 |
| 2 | MB-02 baseball presets | 2.5 (2 to 3) | MB-01 | 9.5 | 01-28 | 01-19 |
| 3 | MB-03a generator, geometry and light | 3.5 (3 to 4) | MB-02 | 13 | 02-08 | 01-26 |
| 4 | MB-04 calibration and confidence, synthetic part | 5 | MB-03a | 18 | 02-22 | 02-03 |
| 5 | MB-05 zone box on synthetic ballparks (MB-05d runs in the design lane alongside) | 4 | MB-04, MB-05d | 22 | **03-04** | 02-10 |
| 6 | MB-06 annotation (about 1.5) + MB-04 real part (about 1.5) + MB-05's real rows | 3 | footage, survey | 25 | **03-12** | 02-16 |
| 7 | MB-07 zone live | 2.5 (2 to 3) + Caleb's run | MB-05, **M4-12 merged** | 27.5 | **03-19**, only if M4-12 has merged | 02-19 on paper; M4-12 would not be done with a fifth of the lane |
| 8 | MB-03b generator, players, net and dirt | 4 | MB-03a | 31.5 | 03-31 | 02-26 |
| 9 | MB-08 backstop logo | 7 (6 to 8) | **M2-15 merged**, MB-03b | 38.5 | **04-20** | 03-11 |
| 10 | MB-09 mound logo | 7 (6 to 8) | MB-08 | 45.5 | **05-10** | 03-23 |
| — | MB-10 pitch dot | 4 to 6 | Q20, permission | — | not before Caleb's decision | — |

The zone path to a proven box on synthetic ballparks is MB-06's stillness day plus MB-01 to MB-05: 22 eng-days (21 without the stillness day), 44 working days at half the lane.

**Plainly:** at half the lane, **nothing is proven by the mid-February openers**: by 02-12 the generator is done and the synthetic calibration (MB-04) is about a third of the way through. The zone box is proven offline on synthetic ballparks about **03-04** and on Caleb's CF footage about **03-12** (if the footage and the survey are in by then), and it can be on air about **03-19 at the earliest, and only once M4-12 has merged**: that is conference play, not opening weekend. The backstop logo follows about **04-20**, and the mound logo about **05-10**, in the last weeks of the regular season; it may slip to next season. Only if baseball takes about 80 % of the lane in January does the zone get proven on synthetic ballparks by about 02-10 and on footage by about 02-16, and that would stall M2-15, M2-07 and M4-12, which keep priority; it is Caleb's call, and this plan does not recommend it. **On air for opening weekend is not realistic at either share.** If the basketball cards land early and baseball's share rises, the later dates pull in by the same arithmetic.

**Riskiest item: the locked CF camera.** Every graphic here rides a fixed pose, and the gate fades it as soon as the floor moves more than 0.5 px against the calibrated view (cut at 1.5 px). A CF camera on a long lens, 400 ft out, on an outdoor platform (wind, heat shimmer on day games) may never be that still, and an operated CF camera that reframes between batters never returns to within 0.5 px: the zone would then almost never show. That is rule 1 working, not a bug to tune away. The fix for an operated camera is re-registering a returning camera, which is tracking work (M3) and would not land this season. Hence MB-06's stillness report on real CF clips comes first, before MB-05 is built out. The riskiest **engineering** item is the mound keyer (MB-09): dirt changes with moisture, cleats and raking, the mound is rarely empty for a plate refresh, and day-game shadows fall on it.

**Second risk: the pad at the first venue.** The zone is evidenced only up to the hull that the pad's top edge makes with the pitcher's plate (SPEC §21.4): for a 6 ft 4 in batter that needs about 6.4 ft of visible pad at 45 ft behind the plate, about 7.4 ft at 60 ft. A lower pad, or a pad top hidden in the locked shot, means the zone never shows at that venue. It is checked on the survey day (Q25, RUNBOOK) before the zone path depends on the venue; a fail goes to DECISIONS with the evidence and options for Caleb.

## Open questions for Caleb

Each has a recommendation, except Q9, which Caleb has already answered. Q1 to Q6 are the brief §10 list; Q7 onward came out of Phase 0.

**Q1. Production machine, GPU and SDI card; Linux dev and bench machine; GPU for workers.** Answered for the first use: the production machine is **the first-use workstation** (a retired broadcast-graphics workstation: 10-core Intel Core i9, 32 GB, NVIDIA Quadro RTX 4000 8 GB, Turing) on **Ubuntu 26.04 LTS** (D-056), and the SDI card is its **AJA Corvid 88** (D-057, which replaced D-017's DeckLink Duo 2); the initial build's live input is NDI (D-017); the dev machine (Framework 16, RTX 5070) ran the spike on 2026-11-29 (D-018). Still open: whether a later season's machine needs a newer GPU class, decided from the M4-06 numbers on the first-use workstation.
The workers' host has no NVIDIA GPU and no Linux (docs/STATUS.md). The Linux + NVIDIA bench box was unreachable during Phase 0, so there are **no target numbers** for any timing in SPEC §5.3; everything measured so far is developer evidence. Recommendation: (a) confirm the dev and bench machine (brief assumption: Framework 16 with RTX 5070, Linux) and give the engineering lane a bounded way to run `scripts/bench/target.sh` on it, or agree that Caleb runs it and returns the report; this is needed before M4-06 and is useful as early as M3-01 (GPU inference time). (b) Production machine: a desktop Linux x86_64 box with a current NVIDIA GPU, CPU cores to spare for the real-time threads, and one SDI card. The GPU class is not yet evidenced: recommend deciding it from the M4-06 numbers on the dev machine's GPU, not before. (c) SDI card: if separate fill and key is wanted at 10-bit, the card must support 10-bit YUVA keying (in the research, DeckLink 8K Pro G2-class; Duo 2, Quad 2 and 4K Extreme 12G do not). If composited output only, a DeckLink card is fine; AJA (libajantv2, MIT, MIT/GPL driver) is the licence-cleanest alternative. Recommendation: DeckLink 8K Pro G2-class unless Caleb already has a card.

**Q2. Test footage.**
Clean, ungraded camera clips (no graphics, no cuts), 1080p59.94 10-bit, from each game camera: wide and tight shots, slow and fast pans, whip pans, both ends of the field, the midfield logo, day, night and shadow, plus segments that must gate off (crowd, tight with no markings). Recommendation: start with 10 to 20 minutes per camera from one game, delivered as ProRes 422 HQ or the camera's native recording; a list per shot type follows from M2-01. Footage stays outside git.

**Q3. Camera positions and lenses; encoder data.**
For each camera: position (rough is fine, calibration refines it), head type, lens model and whether it has an extender, and whether any head or lens can output encoder data (FreeD or similar). Recommendation: image-only tracking as planned; encoder input stays Phase 4 unless a head already supplies it, in which case it becomes an optional pose source and a test reference.

**Q4. Field details.**
Surface (grass or synthetic), crown if known, paint and logo layout, or permission to measure. Recommendation: measure the crown and a few marking positions once (a survey or a laser level along a few cross-field lines); without it M2-03 fits the crown from footage, with less certainty, and the gate pays for it in wide shots.

**Q5. Composited output, fill and key, or both.** Answered: composited first, then 10-bit fill and key on the AJA Corvid 88 (D-057, M4-09 then M4-10; D-017's "composited only on the Duo 2" is superseded).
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

Q13 to Q17 come from the basketball re-plan (D-030, D-031, D-032; 2026-12-01). **Q13, Q15 and Q16 are answered and Q14 in part (Caleb, 2026-12-01; recorded as D-036 by M2-09).** Each answer is under its question; Q14's remainder and Q17 stay open.

**Q13. The court's wrong-graphic limit.** — **Answered: 3 in approved (D-036 a).**
Football's is 6 in (brief §6). For a floor logo the proposal is **3 in** (0.0762 m), with the gate at 1 in show, 1.5 in fade, 2 in cut (SPEC §8.4 ratios). Reasoning, docs/ACCEPTANCE.md §10.2: a court is a quarter the length of a football field, so the camera is closer and the same field error is about twice the pixels; 3 in on the court in a full-court wide shot is about the same on-screen size as football's 6 in in an 80 yd wide shot; logos sit next to 2 in painted lines, so a 6 in error would read as a logo sitting over or off a line it should frame. Cost: less availability in the widest shots. Recommendation: approve 3 in for the first use; revisit with M2-07 and M4-12 numbers.

**Q14. The first-use court, camera and path.** — **Answered in part (D-036 b): the first-use court is painted to NCAA lines; the system may be used at every level except the NBA (presets: `ncaa` first, `nfhs` must work, `nba` data only).** Still open: camera and lens, the NDI in and out path, the machine.
Which court (and which rule set it is painted to: NCAA, NFHS or NBA lines, and its length if it is a short high-school court); which camera and lens stays locked for the first use (and whether its zoom can be taped or locked); where the NDI comes from (camera with native NDI, or an SDI-to-NDI converter) and where the engine's output goes (an NDI input on the switcher or an NDI-to-SDI converter); which machine runs it (the Framework 16 or the bench box, Q1). Recommendation: the high-side wide camera, locked on a full-court or half-court wide, through the same NDI path Caleb records with tonight.

**Q15. The logo itself.** — **Answered (D-036 c): any logo for now, a PNG with alpha; the test and first-use logo is a licence-clean generic image the project makes itself, outside git when it is a show asset, in an NCAA commercial-logo region.**
The first logo is a show asset: a PNG with alpha, outside git, that Caleb is cleared to air (venue, team or sponsor permission is his to secure, not the project's). Recommendation: start with a plain house graphic Caleb owns, placed in one of the NCAA commercial-logo regions (docs/RESEARCH.md §7.3) whatever the court's rule set, so a real painted logo is never covered; confirm placement with whoever books the floor.

**Q16. Approve the re-plan and open the M2 cards.** — **Answered (D-036 d): approved; the first-use cards in M3 to M6 open as their parents merge.**
D-002 keeps later phases off the board until Caleb approves. Recommendation: approve D-030 to D-032 and this M2 re-plan, and open M2-05 and M2-08 now (they need nothing else), then the rest of the first-use path as each card's `After:` clears. M3 to M6 cards stay on paper except the first-use cards (M3-07, M4-01, M4-02, M4-04, M4-05, M4-07, M5-10, M4-12, M6-06), which open when their parents merge.

**Q17. Counsel on US 11,979,620 before the floor logo airs.**
The research rates this patent high for floor ads and recommends a counsel look before the floor-ad work (docs/RESEARCH.md §7.4). The design-around (D-032: geometric camera solve, no trained shot classifier gating the ad) is an engineering note, not a legal opinion. Recommendation: the engineering work goes ahead (it is offline and does not air anything); before M4-12's live run airs a logo outside a test, Caleb decides whether counsel looks at it.

Q18 to Q26 come from the baseball plan (card MB-00, D-072; 2026-12-30). **All pending Caleb.** Each states the default this plan is written on; the card's Q1 to Q5 are Q18 to Q22 here.

**Q18. The first baseball graphic.** — **Pending Caleb.** Default: **the strike-zone box first** (an over-everything overlay, no keyer, least risk), then the backstop logo, then the mound logo. **The logo order is changed from the card's default** (zone, then mound, then backstop): the backstop reuses M2-15's plate key on a solid pad, while the mound needs a keyer on dirt, the hardest in the plan (see the list of changes and the build order in the baseball section above). The research report recommends the same order.

**Q19. Cameras.** — **Pending Caleb.** Default, changed from the card's: **the CF pitch camera, locked, for all three graphics in v1** (the card had high home for the mound). The back of the mound faces the CF camera, and NCAA's physical back-of-mound logo is placed for it, so one calibrated camera serves the zone, the backstop and the mound. High home (batter's eye) is a later card.

**Q20. Pitch data.** — **Pending Caleb.** Default: **no live pitch-tracking feed in v1**; the box is static per batter. A plate-location dot from the in-stadium tracking feed is MB-10, outside the February scope, and needs Caleb's decision plus a school's written permission (the feed's licence is the school's and limited to coaching use unless amended, RESEARCH §8.3).

**Q21. Level.** — **Pending Caleb.** Default: **NCAA first, NFHS must work, MLB data only** (mirrors D-036 b); softball out of scope.

**Q22. Wrong-graphic limits.** — **Pending Caleb.** Proposal: **3 in** for the backstop and mound logos (as the court, D-036 a) and **1.5 in** for the zone box, which is judged against the plate's 17 in edge right under it (ACCEPTANCE §11.2: about 10 to 18 px and 21 to 36 px in a tight CF shot). Cost: a tighter limit shows the box less often on a shot that is not well evidenced.

**Q23. The CF pitch camera: locked or operated?** — **Pending Caleb; the riskiest assumption of the milestone.** v1 shows graphics only while the CF camera has not moved since calibration (more than 0.5 px fades, 1.5 px cuts). Is the CF pitch camera hard-locked (pan, tilt and zoom) for the whole game at the first venue, on what lens, and about how far from the plate? If it is operated and reframes between batters, v1 will rarely show the box, and the fix (re-registering a returning camera) is tracking work that would not land this season.

**Q24. Footage.** — **Pending Caleb.** Which CF recordings exist or can be made in January (a recorded school game or scrimmage from the CF position is enough to start; any bit rate, D-051), and can an empty-field locked segment be recorded (RUNBOOK "Shooting baseball footage")? The first use of the footage is MB-06's stillness report, before most of the build.

**Q25. The backstop and the mound at the first venue; a go/no-go for the zone.** — **Pending Caleb.** Is the pad behind the plate solid padding (not LED panels), what colour, and does a net hang in front of it? Can someone tape-measure the pad (distance from the plate, height, corners) and four points on the back of the mound on a survey day? **Go/no-go for the zone:** the pad's top edge must be about **6.4 ft or higher if the pad is 45 ft behind the plate (about 7.4 ft at 60 ft)** and visible on both sides of the batter, catcher and umpire in the locked CF shot, with the pitcher's plate in the shot too (SPEC §21.4: those figures cover a 6 ft 4 in batter; the roster's tallest sets the real number). Below that, the zone box is unevidenced at its top and never shows; a 4 ft pad never evidences it. If the first venue fails, MB-04 brings the evidence and the options (another venue, surveyed points at height, a temporary calibration target, or the box for shorter batters only) to Caleb in a DECISIONS entry.

**Q26. Baseball's share of the engineering lane in January.** — **Pending Caleb.** Default: **half**, with basketball (M2-15, M2-07, M4-12) keeping priority. At half, the zone box is proven offline about 2027-03-04 and can go live about 03-19 once M4-12 has merged; at about 80 % it would be proven by about 02-10, but basketball would stall (build order table above). Recommendation: keep half; opening weekend is not reachable at either share.
