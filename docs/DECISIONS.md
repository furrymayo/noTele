# Decisions

Append-only log. Each entry has a date, a decider and a reason. A later entry may override an earlier one by saying so; nothing is deleted or rewritten. Entries marked "pending gate" are proposals until Caleb approves the Phase 0 gate.

## D-001: Repository name and visibility

- Date: 2026-11-28
- Decider: Caleb
- Decision: the repository is `furrymayo/noTele` on GitHub. It was created private, as the brief (§1, §2.9) planned, and Caleb made it **public** the same day so CI runs on GitHub's free public-repo Actions minutes. It may go private later; that would be a new entry.
- Why: CI on a private repo was refused at the billing gate (see D-003). Public visibility costs nothing and keeps the CI gate of brief §6.
- Consequence: everything else in brief §2.9 binds harder. No footage, model weights, credentials, IP addresses, hostnames, home paths, or facility, venue or organisation names in tracked files; no vendor SDK files. `scripts/check-hygiene.sh` enforces what it can on every CI run. This entry supersedes brief §2.9's "private" for visibility only.

## D-002: Only Phase 0 is on the board

- Date: 2026-11-28
- Decider: Caleb (brief, "Read this first"; §7; §9)
- Decision: only Phase 0 work (brief §9) exists as cards. Nothing from Phase 1 onward becomes a card, and no later-phase work is parked in a triage column, until Caleb approves the Phase 0 gate. Later phases live in `docs/PLAN.md`.
- Why: anything parked on the board can be decomposed and started automatically; the gate is where Caleb fixes scope, hardware and footage.

## D-003: CI runs on GitHub Actions; `scripts/ci-local.sh` is the same gate off Actions

- Date: 2026-11-28
- Decider: franky (CI design); Caleb (visibility, D-001)
- Finding: on 2026-11-26 and again on 2026-11-28, Actions jobs on another private repo in this account were refused at the billing/spending-limit gate (job with zero steps and a billing annotation, not a code failure). This is why D-001 made noTele public.
- Decision: `.github/workflows/ci.yml` runs on every push on `ubuntu-latest`: tier-1 system packages from `scripts/bootstrap.sh --print ubuntu` (on GitHub's throwaway runner VM), the toolchain pinned by `rust-toolchain.toml`, then `scripts/ci-local.sh --require-swrast` (hygiene, `cargo fmt --check`, `cargo clippy -D warnings`, `cargo test`, with Mesa lavapipe as the only Vulkan driver). The same script runs on any Linux host without Actions. Heavy benchmarks get a separate on-demand workflow when they exist.
- Outcome on PR #1: recorded in `docs/STATUS.md` ("CI").

## D-004: What may be tracked under testdata and models

- Date: 2026-11-28
- Decider: franky (pending gate)
- Decision: `.gitignore` excludes all of `testdata/real/` except `MANIFEST.md`, `SHA256SUMS` and `*.sha256`; all common footage, raw-video and audio extensions anywhere in the tree; all model-weight formats (`*.onnx`, `*.pt`, `*.safetensors`, `*.engine` and others); vendor SDK paths; `.env` and key files. One exception: a tiny test-fixture ONNX model under `testdata/fixtures/models/` may be committed if it is under 1 MiB, permissively licensed and listed in `THIRD_PARTY.md`. `scripts/check-hygiene.sh` enforces the size and listing rule in CI. Real model weights are fetched by a script with a pinned checksum, never committed.
- Why: brief §2.9 (no footage or weights in git) and D-001 (public repo). A fixture of a few kilobytes lets CI exercise the inference path without shipping a real model.

## D-005: Licence is MIT OR Apache-2.0

- Date: 2026-11-28
- Decider: Caleb
- Decision: noTele is dual-licensed `MIT OR Apache-2.0`, the Rust ecosystem convention. `LICENSE-MIT` and `LICENSE-APACHE` hold the standard texts (copyright "noTele contributors"); `[workspace.package] license` is inherited by every crate; the README carries the standard dual-licence contribution clause.
- Why: permissive, with Apache-2.0's explicit patent grant, and it keeps commercial use open. Every dependency, model and dataset must allow redistribution under these terms; `THIRD_PARTY.md` flags anything that does not.

## D-006: Toolchain pin and shared build cache

- Date: 2026-11-28
- Decider: franky (pending gate)
- Decision: `rust-toolchain.toml` pins Rust 1.100.1 (the current stable point release, 2026-11-25) with rustfmt and clippy; edition 2024 and `rust-version = "1.100"` are set once in `[workspace.package]`; workspace lints deny `unsafe_code`, `unwrap_used`, `expect_used`, `todo`, `unimplemented` and `dbg_macro` outside tests. Every worktree builds into one shared `CARGO_TARGET_DIR` outside the repo (`$HOME/.cache/notele-target`); sccache is not installed on the worker host and is optional.
- Why: reproducible gates across worker hosts and CI; per-worktree target directories have filled a worker disk before.

## D-007: Stack confirmed for Phase 1: Rust, wgpu, ort, GStreamer (spike outcome)

- Date: 2026-11-28
- Decider: franky, spike (card P0-C); pending Caleb gate
- Decision: keep the brief §5 stack. Rust for the whole live path; `wgpu` =30.0.2 for upload, render, composite and readback; `ort` for inference (D-008); GStreamer through `gstreamer-rs` =0.25.4 for I/O (D-009). No part of the spike argues for C++ or another GPU API.
- Evidence (`spike/`, numbers in `docs/STATUS.md` "Stack spike"): one code path ran unchanged on wgpu Metal (Mac) and wgpu Vulkan (Mesa lavapipe, Linux aarch64 container and GitHub's x86_64 runner). File in -> GPU line composite -> file out at 1080p59.94, 10-bit 4:2:2, ProRes 422 HQ, 600 frames: 112 fps on the Mac (developer evidence), 87 fps in the container with the GPU emulated on the CPU (developer evidence). Passthrough is bit-exact outside the graphics layer (0 changed samples outside it, checked every 60th frame and in a unit test); the GPU line agrees with the CPU reference projection to < 1.5 px (unit test, also passing on CI x86_64 lavapipe).
- Rust verdict: nothing in the spike shows Rust blocking anything that matters. wgpu, ort and gstreamer-rs needed **zero** `unsafe` in our code and no workarounds; clippy `-D warnings` with the workspace's deny lints passes. The one place Rust will cost effort is a vendor SDI SDK (DeckLink is a C++ COM-style API): that needs a small FFI crate with a scoped `unsafe` allowance, or GStreamer's element in front of it (D-009). That is an FFI cost, not a language blocker.
- Not shown (unmeasured, needs the Linux + NVIDIA bench box): real GPU numbers on the target, CUDA/TensorRT EPs, real-time scheduling and jitter, SDI. Mac and container numbers are developer evidence, not target evidence. Target attempt (card P0-C2, 2026-11-28, 20:16 to 22:16 ET): not run, the bench box's gate locks were held throughout; still no target evidence.

## D-008: ort pin and how ONNX Runtime is obtained

- Date: 2026-11-28
- Decider: franky, spike (card P0-C); pending Caleb gate
- Decision: pin `ort` =2.0.0-rc.15 (ONNX Runtime 1.31.0, `api-31`) exactly; it is a release candidate, so any bump is its own card with re-measurement. ONNX Runtime binaries come from `ort-sys`'s download (pyke's CDN, SHA-256-checked against `ort-sys`'s `dist.tsv`), because Microsoft's GitHub repository has been unavailable since about 2026-11-17 (docs/RESEARCH.md). Before anything ships, the engine vendors the exact artefact with its hash (or builds ONNX Runtime from a pinned source mirror) instead of fetching at build time. A requested accelerator EP that fails to register is an error, never a silent CPU fallback (spike `Model::load`).
- Evidence: a self-made UNet-shaped segmentation net (512x288 input, about 5.2 GFLOP/frame, random weights; THIRD_PARTY.md) on the CPU EP, 4 threads: 8.5 ms/frame alone and 9.2 ms in the loop on the Mac; 19.3 ms alone (4 threads) and 11.7 ms (8 threads) in the container. Serial on the output path it costs the Mac 112 -> 79 fps and pushes the container below real time (36.5 fps). On its own thread with frame skipping the output stays faster than real time on both (108 and 79 fps) while the model analyses 494 and 135 of 600 frames. The model file regenerated byte-identical on macOS arm64 and Linux aarch64 (same SHA-256).
- Consequence for SPEC: inference runs off the output path, on its own thread or GPU queue, and its results are applied to whichever frame they are ready for (brief §2.2). CUDA/TensorRT EP numbers are unmeasured: card P0-C2 found the bench box locked for its whole window. That box has CUDA 13.5 and cuDNN 9 but no TensorRT, so its TensorRT EP needs `libnvinfer` installed before it can be measured there.

## D-009: I/O ranking (spike outcome)

- Date: 2026-11-28
- Decider: franky, spike (card P0-C); pending Caleb gate (the SDI card choice is a gate question)
- Decision, file I/O: **GStreamer via gstreamer-rs** for the engine (one framework for files, SDI, NDI and ST 2110 later; LGPL linked dynamically). Keep the `ffmpeg` command-line tool for tests and offline tools only, as a child process (never linked, so the host's GPL build does not matter). Do not link FFmpeg (`ffmpeg-next`) unless a gate decision needs a codec GStreamer lacks; then only an LGPL build.
- Decision, SDI: put SDI behind the `notele-io` seam and bring it up first with GStreamer `decklinkvideosrc`/`decklinkvideosink` if the card is a DeckLink, testing against the installed Desktop Video 16.x (the element bundles SDK 12.2.2 headers; docs/RESEARCH.md). Fallback for DeckLink: a thin C++ shim over the SDK (fetched by `bootstrap.sh`, never committed), which gives direct control of the keyer, the reference input and frame timing. If the gate picks AJA: libajantv2 (MIT) through a thin shim or gst-plugins-bad `ajasrc`/`ajasink`; not ntv2-gst (GPL).
- Decision, NDI: load the NDI runtime dynamically at run time (`libloading` or the MPL-2.0 `gst-plugin-ndi` element, which loads `libndi` itself); the app runs cleanly without it. Never commit the SDK. `ndi-sdk-sys` is rejected (GPL-3.0).
- Decision, ST 2110: later phase. Candidates: GStreamer RTP raw + PTP elements (receive) and Intel Media Transport Library (BSD-3-Clause, paced TX/RX). Desk only.
- Evidence: see the table in `docs/STATUS.md` ("I/O options"). Only file I/O was exercised; SDI, NDI and ST 2110 are desk study (no hardware on any reachable host).

## D-010: Operator UI toolkit: egui/eframe (recommendation for SPEC, not decided)

- Date: 2026-11-28
- Decider: franky, desk study (card P0-C); for SPEC and Usopp's UI design, pending Caleb gate
- Recommendation: `egui`/`eframe` 0.37 with its wgpu renderer. It is native and GPU-drawn, it is on the same wgpu major (30) as the engine, so the program video can be shown as a wgpu texture with overlays painted on top without a copy through the CPU, and it is MIT OR Apache-2.0. Touch input works in egui but is basic; a touch-first operator surface would need design work (Usopp's spec decides layout and flow). Rejected: webview stacks (extra video copy and a browser in the live box), Slint (GPL-3.0 or its own licences; conflicts with D-005), iced (still on wgpu 27).
- Not exercised in the spike (no UI code was written, per card scope).

## D-011: Colour path for the engine (spike outcome)

- Date: 2026-11-28
- Decider: franky, spike (card P0-C); pending Caleb gate
- What the spike did: video stays 10-bit Y'CbCr 4:2:2, BT.709, limited range from decode to encode (planar `yuv422p10le` / `I422_10LE`, 16-bit words). Graphics are drawn in gamma-encoded R'G'B' with premultiplied alpha into an RGBA16F layer, converted with the BT.709 matrix and keyed in Y'CbCr (`out = video x (1 - a) + gfx`), layer chroma filtered [1 2 1]/4 onto the co-sited 4:2:2 positions, keyed codes clamped to 4..1019. Untouched samples pass bit-exact. Output files are tagged BT.709 primaries, transfer and matrix (FFmpeg needed the `prores_metadata` bitstream filter to write primaries and transfer; `-color_trc` alone left them "unknown").
- Proposal for SPEC: keep video in its native Y'CbCr 4:2:2 10-bit on the GPU and key there, as the spike did; for SDI the GPU unpacks and packs v210 instead of planar. Decide once in SPEC whether soft edges mix in gamma space (what keyers do; the spike) or linear light. Pass audio, ancillary data and timecode through untouched (the spike does not handle them at all).

## D-012: Spike frame-accuracy finding: count frames at every file boundary

- Date: 2026-11-28
- Decider: franky, spike (card P0-C)
- Finding: in the Linux container (Ubuntu 24.04, GStreamer 1.24.2, `avdec_prores`), the GStreamer file path delivered **599 of 600** frames: the final frame was lost at end of stream. Frames 0 to 598 were bit-identical to the FFmpeg path (`framemd5`). appsink's own debug log shows 599 buffers rendered before EOS. On the Mac (GStreamer 1.28.8, VideoToolbox decoder) the same code delivered 600 of 600. A first spike build also wrote wrong GStreamer timestamps (a nanosecond unit slip; 60000/1 instead of 60000/1001) that only the `ffprobe` check caught. Root cause of the lost frame not isolated within the timebox.
- Decision: frame count, frame rate and colour tags are checked on every output file (`spike/bench.sh` fails on a mismatch), and the engine's file I/O gets the same check as a test from its first card. The GStreamer EOS behaviour is a Phase 1 item to reproduce and fix or report upstream before GStreamer file I/O is trusted.

## D-013: The video core runs in its own systemd unit, not under the supervisor

- Date: 2026-11-28
- Decider: franky, P0 review fixes; pending Caleb gate
- Finding (Phase 0 review, F1): the first SPEC draft had the supervisor spawn the video core in its own process group and adopt it after a supervisor restart. Under systemd's default `KillMode=control-group` that cannot work: stopping or restarting the supervisor unit, or the supervisor dying and being restarted by `Restart=always`, kills every process in the unit's cgroup, the video core included. A process group does not leave the cgroup.
- Decision: one templated unit per channel, `notele-video@<channel>.service`, runs the video core alone (`Restart=always`, `RestartSec=0`, `StartLimitIntervalSec=0`). `notele-supervisor.service` runs the supervisor, which spawns and restarts control, render and analysis inside its own cgroup and only watches video cores through their status blocks. No dependency directive carries a stop or restart from one unit to the other (SPEC §3.3). A supervisor restart therefore takes graphics off (as a render crash would, then back within the 2 s target) and never touches the program output.
- Rejected: `KillMode=process` on the supervisor unit. It keeps children alive across a supervisor restart, but systemd then leaves every child behind, hung ones included, and clean shutdown depends on our own code. Rejected for now: each of analysis, render and control as its own unit as well; it would keep graphics up across a supervisor restart, at the cost of splitting the supervisor's policies (hang detection, back-off, hot standby) between it and systemd. Revisit if T-CRASH shows supervisor restarts are common.
- Test: ACCEPTANCE T-CRASH, systemd cases and the unit-file lint.

## D-014: The confidence test carries the gate's margin; the gate thresholds stay

- Date: 2026-11-28
- Decider: franky, P0 review fixes; pending Caleb gate
- Finding (Phase 0 review, F5): the first ACCEPTANCE draft allowed true error above 2 x `e95_m` on 0.1 % of graphic-frames. A visible graphic can sit at `e95_m` = 3 in (4 in while fading out), where 2 x `e95_m` is already the 6 in wrong-line limit, so that tail allowed roughly one wrong frame every 17 s for a graphic at the edge of the visible band.
- Decision: keep the gate thresholds (show 2 in, fade 3 in, cut 4 in) and tighten T-CONFCAL to the margin they leave: true error above 1.5 x `e95_m` on at most 1e-5 of graphic-frames and never above 2 x `e95_m`, on the full 1 000 000-frame synthetic suite. The margin paragraph in SPEC §8.4 and ACCEPTANCE T-CONFCAL is the same text, and a unit test in `crates/core/src/gate.rs` ties the factors to the default thresholds.
- Rejected: moving the fade threshold to 2 in so that 6 in is 3 x `e95_m`. Keeping the cut inside the same margin would push show and cut down too, costing availability in every wide shot whether or not the real error tails need it.
- Consequence: `e95_m` must carry a safety factor over the propagated value (about 1.5 even for Gaussian errors, more for heavier tails; fitted by M3-05). That costs availability in wide shots too, but by an amount the data sets; it feeds Q12 at M3-06.

## D-015: Phase 0 gate approved

- Date: 2026-11-28
- Decider: Caleb (recorded by franky, card M1-01)
- Decision: the Phase 0 gate is approved with every recommendation in docs/PLAN.md "Open questions for Caleb" accepted as written for Q7, Q8, Q10, Q11 and Q12 (Q9 was already answered: public, D-001). In detail:
  - **Q7, stack:** D-007 to D-012 are accepted as written, including both departures from the brief: (a) **no production CPU inference**: inference runs in its own process off the output path, and a CPU-only machine runs analysis below frame rate and relies on prediction and the gate; the CPU path exists for development and CI only; (b) **ONNX Runtime binaries pinned by hash** (from pyke's CDN while Microsoft's repository is unavailable), vendored or built from a pinned mirror before anything ships (D-008). D-007 to D-012 lose their "pending Caleb gate" status.
  - **Q8, bootstrap:** `scripts/bootstrap.sh` tier 1 and the spike's tier-2 additions are approved: GStreamer core, base, good and bad plugins with development files, `gst-libav`, the GStreamer command-line tools, OpenSSL headers, and the FFmpeg command-line tool (test tooling, `prores_ks`). Vendor runtimes (NVIDIA driver, CUDA/TensorRT, Blackmagic Desktop Video, NDI) stay installed by hand until the machine is chosen. The script leaves draft status in the same commit as this entry: `--apply` installs tier 1, `--apply --tier2` adds tier 2; CI installs tier 1 only. Agents still never run it with sudo. The draft's FFmpeg link libraries (`libav*-dev`) are dropped from tier 2: D-009 keeps FFmpeg as a child process, never linked, so nothing needs them; linking FFmpeg would be a new entry.
  - **Q10, UI toolkit:** egui/eframe on wgpu, as recommended in D-010; D-010 becomes a decision, not a recommendation. Touch-first layout remains a design question for M5-00 (Usopp).
  - **Q11, latency:** `L = 4` frames is the default target (SPEC §5.2), final value from the M4-07 measurement.
  - **Q12, wide shots:** accepted: on the widest shots the gate fades the line rather than risk a wrong one (rule 1 wins); whether to invest in more wide-shot accuracy is decided at M3-06 from measured availability per shot width.
- Still pending from Caleb: the information asked for in Q1 to Q6 (machines, footage, camera positions and lenses, field details, output mode, first-use cameras and date). None of it is needed for M1. D-017 answers part of Q1 and Q5.
- Not named in the approval: D-013 and D-014 (review fixes F1 and F5, merged in PR #3 with SPEC and ACCEPTANCE). They stand as written in the merged documents; their "pending Caleb gate" marks are left for Caleb to confirm or overturn with a later entry.
- Consequence: Phase 1 cards M1-01 to M1-03 and M5-00 are on the board (docs/PLAN.md). Card M1-01 removes the throwaway `spike/` workspace and its CI job; its code stays at tag `p0`.

## D-016: Merge authority within noTele

- Date: 2026-11-29
- Decider: Caleb (relayed by Rayleigh; recorded by franky, card M1-01)
- Decision: within noTele, the reviewer (Rayleigh) merges a pull request when its review is a PASS and CI is green. Caleb approves milestone tags (`v0.x.0`).
- Supersedes: the AGENTS.md "Merging" line ("Merging is Caleb's call at each gate"). Card M1-01's session could not write AGENTS.md, so the line is updated separately (Rayleigh); until then this entry governs.
- Consequence: an implementer never merges its own PR; a review card runs the PR's Prove commands itself before a PASS.

## D-017: Live input: NDI first, SDI on a DeckLink Duo 2 later

- Date: 2026-11-29
- Decider: Caleb (relayed by Rayleigh; recorded by franky, card M1-01). Answers part of Q1 (SDI card) and agrees with Q5's recommendation.
- Decision: long term, cameras arrive over SDI on a **Blackmagic DeckLink Duo 2**. Short term, the initial build takes an **NDI** source as its live input.
- Consequences:
  - (a) **I/O priority** is file -> NDI -> SDI -> ST 2110 (D-009 and SPEC §12.2 ordered it file -> SDI -> NDI). This entry does not restructure the docs/PLAN.md milestones: a separate docs card reorders M4 (today M4-07/M4-08 are SDI and M4-09 is NDI).
  - (b) **Output on the Duo 2 is composited.** The DeckLink Duo 2 does not key at 10-bit: per docs/RESEARCH.md (Blackmagic SDK row), 10-bit YUVA keying is only on 8K Pro G2-class cards, and the Duo 2 keys at 8-bit only. 10-bit fill and key is therefore off the table on that card; composited output is the path, as Q5 recommends for the first use. Fill and key stays designed and tested in M4 so it can be enabled on a card that supports it.
  - (c) **8-bit NDI sources.** NDI's common formats are 8-bit (UYVY, and SpeedHQ, its compressed transport, decoded to 8-bit). The pipeline stays 10-bit Y'CbCr 4:2:2 inside (D-011, SPEC §6): an 8-bit NDI source is accepted by widening each code to 10 bits at the input, never by changing the internal format or adding an 8-bit path. Every result measured with an NDI input is labelled as such in docs/STATUS.md (input: NDI, 8-bit source), so it is never read as evidence about a 10-bit SDI input.
- Not changed: NDI is still loaded at run time and never committed (D-009); `ndi-sdk-sys` stays rejected (GPL-3.0).

## D-018: Framework 16 spike results: the file encoder limits file to file; T-RTFILE names its output codec

- Date: 2026-11-29
- Decider: franky (docs card for the Framework 16 run; Rayleigh reviews)
- Finding: Caleb ran the Phase 0 spike (tag `p0`, `spike/bench.sh --gst` plus a CUDA pass) on his Framework 16 (Ryzen AI 9 HX 370, RTX 5070 Laptop 8 GB, NVIDIA 620.73.04, CachyOS, GStreamer 1.28.9, FFmpeg n9.1). Evidence class: Linux + NVIDIA dev machine (real GPU timings, laptop CPU; not the production target). Numbers in docs/STATUS.md, "Framework 16 run". In short: wgpu picked the RTX 5070 on Vulkan; every run was **slower than real time** end to end (A 44.3 fps, E 47.5, B 22.3, C 39.6 with 190 inferences and 410 frames skipped; generator 41.5); the GPU stages were small (A: upload 4.32 + composite 0.77 + readback 4.24 = 9.33 ms mean); the limiter was the **ProRes file encoder** on the laptop CPU (A encode 21.61 ms mean, p95 69.81, max 210.23; encoder backpressure p95 56.81). Passthrough stayed bit-exact outside the layer (A, E); all five output files had 600 of 600 frames, so the D-012 last-frame loss seen on GStreamer 1.24.2 did not reproduce on 1.28.9. CPU EP inference alone: 20.09 ms (4 threads), 17.13 ms (8). The CUDA EP did not load (`libcublasLt.so.13` missing: driver only, no CUDA 13 runtime libraries); TensorRT is not installed.
- Decision:
  - (a) **T-RTFILE names its output codec**, and its pass run writes a lossless or raw test output, so the real-time check measures the engine rather than a file encoder; a ProRes output run is reported alongside without a threshold (docs/ACCEPTANCE.md T-RTFILE). The live output has no file encoder, so this changes no live-path requirement.
  - (b) **M4-06 measures the encoder options on the machine** before the T-RTFILE pass run: in-process encode (GStreamer element) against a child process, encoder thread count, and the lossless or raw test output; and records the host's power profile and AC state with every timing run (not recorded on 2026-11-29).
  - (c) **D-012 stays open in its narrower form**: not reproduced on 1.28.9, so the frame-count check at every file boundary and T-FILEIO's regression test stay; GStreamer file I/O is not declared safe on 1.24.2.
  - (d) **CUDA 13 runtime libraries and TensorRT are a hand install** (tier 3 vendor runtimes, as D-015 Q8 keeps them) on the dev machine, needed when M3-01 measures GPU inference; until then no CUDA or TensorRT number exists.
- Not changed: the SPEC §5.3 budgets (no real-time run yet; M4-06 fills them); D-008 (inference off the output path; the CPU number above, slower than a frame, is one more reason).

## D-019: M4 reordered NDI first; NDI input is any sender, chosen at run time

- Date: 2026-11-29
- Decider: Caleb (relayed by Rayleigh: NDI first, D-017; NDI input any source, binding addition on the docs card); M4 card renumbering by franky
- Decision:
  - (a) **M4 order** (implements D-017 (a), the "separate docs card"): file to file on the target (M4-06), then NDI, the initial build's live input (**M4-07** NDI backend, **M4-08** NDI live run), then SDI on the DeckLink Duo 2 (**M4-09**, composited output, 8-bit key on that card), the SDK shim only if needed (**M4-10**), and the soak and M4 tag (**M4-11**). The M4 done-when is unchanged (it needs SDI). Card ids were renumbered rather than kept out of order because no M4 card exists on the board yet; the old ids map as: SDI M4-07 -> M4-09, SDK shim M4-08 -> M4-10, NDI M4-09 -> M4-07 (and M4-08, new), soak M4-10 -> M4-11. Earlier entries (D-015 Q11's "M4-07 measurement") mean the SDI measurement, now M4-09.
  - (b) **NDI input = any NDI sender on the network, chosen at run time** (SPEC §12.3): discovery lists the senders the runtime finds, plus manual name or address entry for when discovery does not cross subnets; selection by command-line flag now and through the control API and UI later; re-selection without restarting the video core.
  - (c) The input takes whatever format the sender offers: 1080p59.94 is the expected format and the only one accepted for on-air output; anything else goes the existing wrong-format path (SPEC §6.1, §15 V3: clean alarm, no crash). 8-bit sources feed the 10-bit internal path unchanged, by widening at the input (D-017 (c), SPEC §6.1).
  - (d) The source only has to show a field the solver can map. For the initial live overlay test that is a camera on a field with markings, or a hand-calibrated shot (M2-03). Any picture exercises the clock and composite path; line-placement results count only on a field view.
  - (e) M2-01 gains a tool item: record a clean clip from the selected NDI source, so Caleb's live source can feed `REAL-ANN` clips (marked as NDI, 8-bit in the manifest).
  - (f) The NDI runtime stays optional: loaded at run time; without it the app runs and reports "NDI unavailable" (D-009).
- Test: ACCEPTANCE T-NDI (new); NDI variants of T-LAT (by timestamp, labelled as not connector latency), T-INPUT, T-AV, T-VCORE and T-CRASH; the SDI tests stay as they were, now built by M4-09.

## D-020: M5-00 operator UI design approved

- Date: 2026-11-29
- Decider: Caleb (design by Usopp, rev 2 final; relayed by Rayleigh; recorded by franky)
- Decision: the operator UI/UX design in **docs/design/UI.md** (rev 2, with the 14 mockup pages in `docs/design/img/`) is approved with its ten recommendations as written in its "Decided (Caleb, 2026-11-29)" section: (1) staged entry only, airing on TAKE; (2) on-air line moves out, move, in on TAKE, and glide for nudges; (3) auto-take after an action off by default, per-show switch; (4) nudge steps 1 ft fine, 1 yd coarse; (5) keyer tuning on air as a preview-only trial with "Apply to program" if it fits the render budget, otherwise live edits with a one-key revert; (6) the default line looks as drawn, all per-show settings; (7) spot entry by field half (left or right as the main camera sees it); (8) lines stay on through the play unless taken out, the gate handles the rest; (9) more cameras: shared game state and TAKE, per-channel Preview/Program and tracking; (10) rule-set names "College / Pro / High school". Also: **TAKE, OUT and CLEAN are on the same keys on both Stream Deck pages** (TAKE key 8, OUT key 16, CLEAN key 32).
- Consequence: M5-00 is done; M5-01 onward build to docs/design/UI.md. Its §9 API needs are proposals that M5-01 accepts or answers with a recorded reason; its data-model note (hold the line to gain as the state variable, derive the distance) goes into M5-02. The NDI source selection of D-019 is covered by the camera-mount wizard's first step (UI.md §5.2: "NDI first, SDI later"); a source picker in the live screens is not designed yet.

## D-021: Sport-data format decisions (card M1-03)

- Date: 2026-11-29
- Decider: franky (lead), implemented by card M1-03
- Decisions:
  - (a) **`toml` =1.2.3, parse-only, inside `notele-core`.** The sport-file loader uses the `toml` crate with `default-features = false, features = ["std", "parse"]` (no serde, no display): `toml::de::DeTable` gives a spanned value tree, which the loader converts into its own private tree. No `toml` or `serde_spanned` type appears in a public item of `notele-core` (SPEC §16, T-CRATES rule 3). The optional `indexmap`, `equivalent`, `hashbrown` and `toml_writer` are locked but not compiled and are listed in THIRD_PARTY.md as such.
  - (b) **Deterministic generative fuzzing instead of `cargo-fuzz`.** `cargo-fuzz` needs a nightly toolchain and the toolchain is pinned to stable (D-006). The totality tests generate random well-typed expression trees, token soups and preset mutations from a SplitMix64 generator with fixed seeds (no new dependency), run them through the real parser, checker, evaluator and loader, and assert no panic, finite `Ok` values of the checked type, and located errors inside the input. An ignored `fuzz_long` test runs the same for `NOTELE_FUZZ_ITERS` iterations.
  - (c) **The state stores the line to gain; the distance is derived.** Football state is `ball_spot`, `line_to_gain`, `down` and `attack` (direction); `distance`, `goal_to_go`, `red_zone` and the rest are derived values. Moving the ball does not move the line, which matches how the operator works a down.
  - (d) **Fail-closed graphic evaluation.** A rule graphic whose expressions cannot be evaluated, or whose style values are out of range, is omitted from the scene and listed as a failure; nothing is clamped (brief §2.1).
  - (e) **Numeral boxes, not digit glyphs; `numeral_gap` is an inferred placeholder.** Each field numeral is one `glyph` marking, a rectangle around both digits, with a 1 ft gap between the digits that no rule states. Real numeral positions and glyph shapes come from the venue survey (M2-03, SPEC §9.2).
  - (f) **Nesting limit covers tree height.** An expression nests at most 32 levels, counting both the parser's recursion and the height of the tree (each chained operator adds a level), so every accepted expression has bounded height and no input can exhaust the stack in the parser, checker or evaluator (found when a 250-term chain overflowed a debug test thread).
- Consequences: sport files are the only place sport words appear (lint-sport); `notele-tools sport check` is the file-level gate; the NFL arrow apex height is written out as a literal constant (34.856850115867 in, inferred) because the expression language has no square root.

## D-022: Synthetic generator output, coverage method, matte, reprojection estimator and determinism (card M1-04)

- Date: 2026-11-29
- Decider: franky (lead), implemented by card M1-04 (`notele-tools synth`)
- Decisions:
  - (a) **Output directory format.** `--out DIR` holds `clip.mov` (QuickTime, one video track, codec `v210`, 1920 x 1080, timescale 60000, every sample 1001 ticks, `fiel` progressive, `pasp` 1:1, `colr` of type `nclx` with primaries 1, transfer 1, matrix 1 and full-range flag 0, 64-bit `mdat` size and `co64` chunk offsets, header times zero; written natively in Rust), `clip.json` (clip-level truth: `format = "notele-synth"`, `format_version = 1`, seed, preset name and sport id, the full shot specification, video format, frame count and rate as a rational, the lens profile, mount, surface, every marking of the field model plus the generator's dressing regions as `region` markings with ids under `dressing/`, occluders, shadow, noise and shutter settings), `truth.jsonl` (one object per frame: index, `t_s = n * 1001 / 60000`, the pose used, its distortion, the derived projection centre and field-to-camera rotation, subframe count and shutter interval, occluder states, the FNV-1a 64 hash of the frame's `Planar16` bytes, and per-marking `coverage_px`, `visible_px`, `visible_fraction`), `matte/NNNNNN.pgm` (binary PGM `P5`, maxval 65535, big-endian) and `summary.json` (the run's measured values; the only file with timings). An existing output with a `clip.json` is replaced; any other non-empty directory is refused (exit 2). Frames stream to disk; nothing holds the clip in memory.
  - (b) **Paint coverage is exact area coverage by footprint clipping, never point sampling.** The pixel-corner rays are cast once per subframe through `notele-core`'s projection and surface intersection; a pixel's footprint is the quad of its four corner hits in surface `(x, y)`; coverage of a marking is `area(quad ∩ polygon) / area(quad)` by Sutherland-Hodgman clipping (markings are stripes as rectangles, numeral boxes as outline frames, dressing as signed unions of convex parts). Where a quad is unusable (a corner misses the surface or the valid radius, non-convex, degenerate, or a side longer than 1 m near the horizon) and a marking is nearby, the pixel falls back to 16 x 16 exact ray casts, and the count is reported. Measured against a 128 x 128 ray-cast reference on edge pixels at four poses (flat, 0.4 m crown, strong barrel k1 = -0.25 on a crown, k1 = -0.2 flat): mean 2.4e-4, max 1.3e-3 of pixel area (targets 1e-3 and 5e-3). One coverage function serves the full render and the clean measurement render; a test shows the two passes give identical pixels when every other shading input is neutral. The bare surface model (crown or flat) is evaluated everywhere when casting rays; markings all lie inside the extent, where it agrees with the venue surface.
  - (c) **The matte is exact because it is the compositing weight.** Per subframe, pixels inside an occluder's conservative image box get 4 x 4 stratified jittered rays (jitter from the counter hash); the occluder term is `(1/N) Σ` hits and is exactly 0 elsewhere. The matte is `(1/K) Σ_s m_s`, the same weight the compositor used, quantised once as `round(m * 65535)`. Shadows (a soft-edged stadium half-plane and a contact shadow under each occluder) darken turf and paint and never enter the matte.
  - (d) **Reprojection estimator (acceptance 1).** A clean pass per frame (uniform turf of Y' code 152, white paint of code 940, nothing else, one subframe at `t_s`) uses the same coverage code; coverage is recovered from the 10-bit Y' plane. Along every stripe about every 8 px, a cross-section along the image row (lines within 45 degrees of vertical) or column gives, in a window with two zero-coverage pixels at each end and a boundary `M` inside the fully covered interior, the row-averaged edges `a = M - Σ_{L<=i<M} c_i`, `b = M + Σ_{M<=i<R} c_i` and the centre `(a + b) / 2`; the truth is the midpoint of the two projected stripe **edge** lines' crossings of that row, each solved for its segment parameter (review round 1: the first version compared with the projected centre line, which differs from the edge midpoint by a second-order perspective term of about `h * (w / 2) / D`, 0.23 px on the NFL preset's 6 ft boundary stripes seen 50 px wide, and failed acceptance 1 there; the centre-line comparison is kept as an informational number, `centre_line_px`). Excluded and counted: windows leaving the raster or the valid radius, windows touched by a second marking, rows within (projected half width + 2 px) of a stripe end, samples without a fully covered pixel (thin lines, measured by centroid as information only). Acceptance: max perpendicular error <= 0.05 px; `synth` exits 1 otherwise. The expected budget (coverage method, 10-bit quantisation of `c`, the second-order perspective difference between the imaged centre line and the midpoint of the imaged edges) is derived in `crates/tools/src/synth/measure.rs` and comes to about 0.005 to 0.01 px; the smoke clip measures 0.0011 px max, 0.0003 px RMS over 152 715 samples (against the centre line: 0.0039 px max); a sweep of every preset over seeds 1 to 5 plus whip, static, flat and 0.45 m crown variants stays at or below 0.0013 px max.
  - (e) **Determinism is per host and toolchain.** Every random value is a pure function of `(seed, stream, coordinates)` through a SplitMix64-finaliser counter hash; rows render in fixed bands and the touch list is sorted, so the thread count changes no byte. A rerun with the same seed, preset and flags reproduces every file except `summary.json`'s timings. Libm results differ between macOS and Linux, so bit-identity is promised on one host and toolchain, not across them.
  - (f) **FFmpeg is a verification subprocess only.** `ffprobe` (stream fields, frame count) and `ffmpeg` (decode to raw `yuv422p10le` over a pipe, every frame's hash compared with the recorded one, exactly N frames, the D-012 regression) are run as child processes after writing; nothing links FFmpeg (D-009). A missing tool is an error (exit 2, "ffprobe not found: see scripts/bootstrap.sh"), never a skip, in the command and in the end-to-end test (which is `#[ignore]`d where FFmpeg is absent; see Open below). The QuickTime `colr` of type `nclx` with full-range flag 0 yields `color_range=tv` and `bt709` x3 in FFmpeg 9.0.2 (verified on the worker host), so no other atom combination was needed.
  - (g) **Dressing is generic and generator-owned.** End-zone fills lie between the outermost and second-outermost full-width transverse lines of the field model (none without such a pair); logos are a ring and a diamond at the field centre; numeral boxes are painted as outline frames (stroke 1/6 of the short side). No letters, no marks.
- Open (for Caleb): the T-FILEIO checks need `ffprobe`/`ffmpeg`, a bootstrap **tier 2** package, and D-015 has CI install tier 1 only. So the synth end-to-end test (every output file, T-FILEIO through FFmpeg, reruns bit-identical) is `#[ignore]`d in a plain `cargo test` and `scripts/ci-local.sh` runs it whenever both tools are on PATH (the worker Mac has them), printing `NOT RUN` otherwise, which is the case on GitHub Actions today. Everything else in `synth::` (coverage, determinism across threads, reprojection, v210 and QuickTime structure) runs in CI. Installing the FFmpeg CLI on the CI runner would give the T-FILEIO checks CI evidence, which ACCEPTANCE asks for (and M2-06 needs anyway); it changes what D-015 approved, so it is Caleb's decision, not made here.

## D-023: Host builds use the agents' cargo shim, not one shared CARGO_TARGET_DIR

- Date: 2026-11-29
- Decider: Caleb (approved "shared targets" for the org's Rust repos, 2026-11-29); recorded by franky
- Decision: overrides D-006's build-cache half (the toolchain pin stands). Nobody sets `CARGO_TARGET_DIR` for routine builds, and `scripts/ci-local.sh` no longer defaults it. On the shared Mac the agents' cargo shim (first on their `PATH`) sets cargo's `build.build-dir` to a per-repo lane outside the repo, under a per-slot lock, so dependencies build once per repo while each worktree's `./target` holds only its final artifacts. Elsewhere (CI, Linux hosts) each worktree builds into its own `./target`. `CARGO_TARGET_DIR` is set only on purpose, for isolation, and the card says so.
- Why: one `CARGO_TARGET_DIR` shared by several worktrees of one repo is unsafe. Cargo names path-crate artifacts by workspace-relative path and decides freshness by mtime, so worktree B can link, or run, worktree A's compiled code. A spike reproduced it with both a shared target dir and a bare shared build-dir. The shim's lock plus a touch of the incoming worktree's `.rs` files when a lane changes hands prevents it.
- Consequence: AGENTS.md "Build cache" becomes "Host builds"; README and PLAN "Prove" drop the export; ci-local.sh's fallback report dir is `${CARGO_TARGET_DIR:-./target}/notele-reports` (git-ignored). An old `$HOME/.cache/notele-target` is no longer used and can be removed.

## D-024: SYN-P1 suite, manifest and checksums; T-SYNLINE method (card M1-05)

- Date: 2026-11-29
- Decider: franky (lead), implemented by card M1-05 (`notele-tools synth suite`, `synth verify`, `eval synline`)
- Decisions:
  - (a) **The suite is code.** `synth suite SYN-P1` renders every sub-suite of ACCEPTANCE §1 from recipes in `crates/tools/src/synth/suite.rs` (`clip_defs`): a recipe is sub-suite, preset, seed, frame count, motion, occluder count, surface and kind (plain, crowd, tight with no marking, whip, mount shift, extender, repeated-markings-only). Each clip is an ordinary `synth` directory (D-022 a) under `<out>/<sub-suite>/<clip>/`; `clip.json` gains the recipe's mount shift, extender and crowd, `truth.jsonl` gains each frame's true mount and the clean pass's planar hash (`clean_planar16_fnv1a64`). Both are additive, so `format_version` stays 1. Every recipe states what it must show (gate-off frame ranges with a reason, identity trap, no paint in view) and `synth suite` checks that on the rendered truth. A clip built to show no paint passes on that expectation, not on reprojection (it has no samples). `--set full` is 20 clips, 1 530 frames; `--set ci` is 6 clips of 2 to 4 frames, one per sub-suite plus a second gate-off clip.
  - (b) **Manifest and checksums.** `MANIFEST.json` (`notele-synth-suite-manifest`, version 1) lists every clip with seed, recipe, expectations, ground-truth files, measured values (reprojection, thin count, `unusable_px`, `fallback_px`, T-FILEIO status) and a checksum per file, plus per-sub-suite totals. Checksums are FNV-1a 64 over each file's bytes with its length (the `matte/` directory is one digest over name and file hash in name order); `summary.json` (timings) is not checksummed. The manifest records its host scope (OS, architecture, pinned toolchain). `synth verify` checks files against the manifest anywhere; `synth verify --regenerate` re-renders and compares only on the manifest's host scope and refuses otherwise (D-022 e: Linux byte identity with a Mac is not promised). CI never compares with a checksum made elsewhere: `scripts/ci-local.sh` generates the reduced set on its own host each run, verifies it against its own manifest, regenerates one clip and compares byte for byte.
  - (c) **T-SYNLINE method.** For every frame, the ground-truth camera of `truth.jsonl` (checked equal to the recipe's) draws every stripe marking with `notele-render` (white, opacity 1, edge ramp 1 px). The generator side is its clean pass, re-rendered and proved identical to the suite's by the hash in `truth.jsonl`. Cross-sections come from the generator's own estimator (D-022 d): about every 8 px along each stripe, one window holding both renderings' coverage plus two empty pixels at each end. Each side's centre is the midpoint of its two area-accounted edges about a fully covered pixel, so edge midpoint is compared with edge midpoint and the perspective term against the projected centre line (0.13 to 0.23 px on wide NFL stripes) does not enter. **Thin lines are included:** where either side has no fully covered pixel, both centres are coverage centroids; such samples count toward the max and are reported separately (count and max per sub-suite), with the number of samples where only one side was thin. Left out and counted: windows touched by any other paint of the generator (marking or dressing), samples near a stripe end, off the raster or beyond the valid radius. Integrity failures fail the run whatever the numbers: a file differing from the manifest, a truth camera differing from the recipe, a clean pass differing from the recorded hash, a missing truth line, a frame with samples the GPU cannot draw. Limit max <= 0.1 px; at least 100 samples.
  - (d) **Evidence.** CI runs T-SYNLINE on the reduced set with lavapipe (CI class needs a software adapter, as for `render-check`). The full set runs on demand at developer or target class. `T-SYNLINE.analytic` (M1-06: drawn stripe against its analytic edges) stays registered as a supplementary check: it isolates the GPU drawing from the generator.
- Open (unchanged from D-022): T-FILEIO through the FFmpeg CLI is NOT RUN on GitHub Actions (tier 2 package; Caleb's decision). `synth suite` reports it NOT RUN per clip and in the manifest there; the reduced set needs no FFmpeg otherwise.
