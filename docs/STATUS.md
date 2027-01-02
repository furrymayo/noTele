# Status

Living document: every card updates the section it owns. Card P0-A (environment report and repo bootstrap) wrote the first version on 2026-11-28.

## Environment report (brief §9.1)

Measured 2026-11-28 with read-only commands. Hostnames and addresses are deliberately left out of this public repo.

### Worker host (where agents build and test)

| Item | Value |
|---|---|
| Machine | Apple Silicon desktop (Mac16,9) |
| OS / kernel | macOS 26.3 (build 25D125), Darwin 25.3.0 arm64 |
| CPU | Apple M4 Max, 16 cores (12 performance + 4 efficiency) |
| GPU | Apple M4 Max integrated, 40 cores, Metal 4 |
| GPU driver | Apple Metal (part of macOS); no NVIDIA, no discrete GPU |
| Vulkan | not available: no `vulkaninfo`, no Vulkan loader, no MoltenVK installed. wgpu would run on its Metal backend here. |
| RAM | 128 GiB |
| Disk free | 331 GiB free of 926 GiB on the data volume (63 % used) at 18:10 ET. The card brief expected about 28 GiB free (97 % used) earlier in the day; space was freed since. The one-shared-target rule (AGENTS.md) still applies. |
| Rust | rustup 1.29.1; rustc and cargo 1.100.1 via `rust-toolchain.toml` (rustfmt 1.11.0, clippy 0.1.100) |
| Build cache | shared `CARGO_TARGET_DIR` at `$HOME/.cache/notele-target` (18 MiB after the skeleton build); sccache not installed |
| cmake | 4.5.1 |
| GStreamer | 1.28.8 (Homebrew), `pkg-config gstreamer-1.0` present |
| FFmpeg | 9.0.2, configured `--enable-gpl --enable-version3` (GPL build: not linkable under our licence, see THIRD_PARTY.md) |
| Python | 3.9.6 (system) |
| git | 2.50.1 |
| GitHub | `gh` 2.102.0, authenticated as the repo owner; token scopes `repo`, `workflow`, `gist`, `read:org`. `gh repo view furrymayo/noTele --json visibility --jq .visibility` returns `PUBLIC` (D-001). |

### Linux bench box (Linux x86_64 with an NVIDIA GPU)

Measured 2026-11-28 at about 20:17 ET by card P0-C2 with read-only commands (`uname`, `lscpu`, `free`, `df`, `nvidia-smi`, `vulkaninfo --summary`, `pkg-config`, `gst-inspect-1.0`, `pacman -Q`, `--version` flags). Earlier checks found it busy (15:22 ET) and then booted into its other OS (about 17:03 to 19:03 ET), so card P0-A could not fill this table.

| Item | Value |
|---|---|
| Machine | x86_64 desktop with a live KDE Plasma (Wayland) session; shared with another project's timing gates |
| OS / kernel | CachyOS (rolling, Arch-based), Linux 7.3.6-2-cachyos x86_64 |
| CPU | AMD Ryzen 9 9950X3D, 16 cores / 32 threads |
| GPU | NVIDIA GeForce RTX 5080, 16 GiB (compute capability 12.0, PCIe gen 5 x16); also the CPU's integrated Radeon (RADV) |
| GPU driver | NVIDIA 620.73.04, open kernel module; `nvidia-smi` reports CUDA 13.x driver API |
| Vulkan | loader 1.4.363; NVIDIA ICD apiVersion 1.4.357 (discrete), RADV 26.3.1 (integrated). wgpu's high-performance request picks the NVIDIA device. |
| RAM | 123 GiB usable |
| Disk free | 290 GiB free of 1.9 TiB on the home volume (btrfs, 85 % used) |
| Rust | rustup 1.29.3 (distro package); installed toolchains 1.99.1 (stable) only. The pinned 1.100.1 is **not** installed for the account (rustup would fetch it on first build, in user space). |
| Build cache | `$HOME/.cache/notele-target` does not exist yet (nothing of this project has been built there) |
| cmake / clang | 4.5.1 / 23.1.5 |
| GStreamer | 1.28.9: core, base, `gst-libav` and dev files (`pkg-config gstreamer-1.0`, `-app-1.0`, `-video-1.0`) present; **`gst-plugins-good` missing** (no `qtdemux`/`qtmux`) |
| FFmpeg | n9.1 (distro), `prores_ks` and `ffv1` present, configured `--enable-gpl --enable-version3` (GPL build: CLI use only, see THIRD_PARTY.md) |
| CUDA stack | CUDA 13.5.0 and cuDNN 9.28.1 (distro packages, `/opt/cuda`, `libcudart.so.13`); **TensorRT not installed** (no `libnvinfer`) |
| OpenSSL | 4.1.0 (headers present) |
| Python / uv | 3.14.10 / uv 0.13.10 |
| git | 2.56.1 |

`scripts/ci-local.sh` has not been run on it (out of this card's scope).

### Framework 16 (Caleb's dev machine, Linux x86_64 with an NVIDIA GPU)

Taken from the spike run's preflight and `vulkaninfo` on 2026-11-29. A laptop: real NVIDIA GPU timings, laptop CPU. It is not the production target.

| Item | Value |
|---|---|
| Machine | Framework 16 laptop |
| OS / kernel | CachyOS (rolling, Arch-based), Linux 7.3.6-3-cachyos x86_64 |
| CPU | AMD Ryzen AI 9 HX 370 (with integrated Radeon 890M) |
| GPU | NVIDIA GeForce RTX 5070 Laptop GPU, 8151 MiB; also the integrated Radeon 890M (RADV) |
| GPU driver | NVIDIA 620.73.04; **no CUDA 13 runtime libraries** (`libcublasLt.so.13` missing, so the CUDA EP fails to load); **TensorRT not installed** |
| Vulkan | instance 1.4.363; NVIDIA apiVersion 1.4.357 (discrete), RADV Mesa 26.3.1 (integrated). wgpu picked the RTX 5070. |
| RAM | 62 GiB |
| Rust | rustc 1.100.1 (the pinned toolchain) |
| GStreamer | 1.28.9 (`qtdemux`/`qtmux` present: run E ran) |
| FFmpeg | n9.1 with `prores_ks` (installed by hand before the run; the first two preflights stopped on it, changing nothing) |
| Not recorded | power profile and AC or battery state during the run (D-018 asks for them on every later timing run) |

### What this limits

The worker host is not the target. The target is Linux x86_64 with an NVIDIA GPU, Vulkan through wgpu, and (later) a DeckLink SDI card.

On the worker host we **can** prove: that the workspace builds, formats, lints and tests; pure-CPU logic (field, camera and lens math, the synthetic generator, solver accuracy against synthetic ground truth, keyer logic on stored frames); and wgpu render code on the **Metal** backend.

On the worker host we **cannot** prove:

- anything Vulkan-specific: there is no Vulkan driver, native or software. wgpu shader and pipeline behaviour on Vulkan is shown only by CI (lavapipe, software) or the Linux box (NVIDIA, real);
- NVIDIA-specific behaviour: CUDA or TensorRT execution providers for `ort`, NVIDIA driver timing, GPU memory limits;
- any real-time or latency number for the target: Apple Silicon timing, memory bandwidth and Metal scheduling say nothing about the Linux box;
- SDI or NDI I/O: no DeckLink card or Desktop Video driver here, and no vendor SDKs may be installed or committed by agents;
- Linux-specific I/O and scheduling (real-time priorities, `v4l2`, Linux GStreamer DeckLink elements).

CI (GitHub's `ubuntu-latest`, x86_64) adds Linux, x86_64 and Vulkan through lavapipe on CPU: correctness of Vulkan code paths, never performance. **Target evidence (timing, NVIDIA, SDI) exists only once a card runs on the Linux bench box or the production machine.** Every reported number names its host and evidence class; a worker-host or CI number is never reported as a target result (brief §2.5).

## CI

- Workflow: `.github/workflows/ci.yml`, job "fmt + clippy + test (lavapipe)" on `ubuntu-latest`, triggered on every push (D-003). Since D-048 the gate is three parallel jobs, one `scripts/ci-local.sh --part` each (`unit`, `tools-tests`, `gates`), with per-part timeouts of about 1.5 times the slowest measured duration and a warning annotation past that duration.
- Off-Actions gate: `bash scripts/ci-local.sh` runs the identical steps on any Linux host (all parts in one run, `--part all`, the default); on macOS it runs the Rust steps and warns that it is not CI-equivalent.
- Outcome on PR #1: the first run (head 0f6dff4, 2026-11-28) **started and passed**: 7 steps, conclusion success, 24 s. The log shows Linux x86_64 (`7.0.0-1020-azure`), rustc 1.100.1, lavapipe as the only Vulkan device (`llvmpipe (LLVM 21.1.8, 256 bits)`), hygiene OK, 9 of 9 tests passed, `ci-local: PASS`. No billing block on the public repo (D-001, D-003).

## Stack spike (card P0-C, brief §9.4)

Throwaway code in `spike/` (its own Cargo workspace; run commands in `spike/README.md`; **removed from `main` by card M1-01**, still at tag `p0`). Decisions: `docs/DECISIONS.md` D-007 to D-012, and D-018 for the Framework 16 run. Measured 2026-11-28, 18:40 to 18:55 ET, with `spike/bench.sh` (600 frames, 1080p59.94, 10-bit 4:2:2, ProRes 422 HQ in and out). **No row in the first tables is target evidence**: the Linux + NVIDIA bench box was unreachable all evening (see "Blocked and what was tried"). The first real NVIDIA numbers are from the Framework 16 run below (2026-11-29).

### Hosts and evidence classes

| Label | Host | GPU path | Evidence class |
|---|---|---|---|
| Mac | worker host above (Apple M4 Max, macOS 26.3); FFmpeg 9.0.2 CLI, GStreamer 1.28.8 | wgpu Metal, integrated GPU | developer evidence |
| Container | Ubuntu 24.04.5 in OrbStack on the same Mac: Linux **aarch64**, 16 vCPU; FFmpeg 6.1.1, GStreamer 1.24.2, Mesa 25.2.8 | wgpu Vulkan on **lavapipe** (llvmpipe, LLVM 20.1.2): the GPU is emulated on the CPU and competes with decode, encode and inference | developer evidence (Vulkan correctness; timings are CPU-bound) |
| CI | GitHub `ubuntu-latest`, Linux x86_64 (job "spike fmt + clippy + test (lavapipe)") | wgpu Vulkan on lavapipe only | correctness only (unit tests), no timings |
| Bench box | Linux x86_64 + NVIDIA (environment report above) | — | **not measured**: gate locks held for the whole 2 h window of card P0-C2 (20:16 to 22:16 ET) |
| Framework 16 | Caleb's dev machine (environment report above): RTX 5070 Laptop, CachyOS, GStreamer 1.28.9, FFmpeg n9.1 | wgpu Vulkan on the RTX 5070 | **Linux + NVIDIA dev machine**: real GPU timings on a laptop CPU; not the production target. Run 2026-11-29 by Caleb from tag `p0` (`spike/bench.sh --gst` plus a CUDA pass), reports handed back |

### End to end (file in -> GPU line composite -> file out)

"Real time" = 59.94 fps. Wall time from opening the decoder to closing the output file.

| Run | Host | I/O | Model | Frames out | fps | x real time |
|---|---|---|---|---|---|---|
| gen (synthetic clip, GPU-rendered) | Mac | ffmpeg CLI | — | 600 | 100.8 | 1.68 |
| gen | Container | ffmpeg CLI | — | 600 | 66.9 | 1.12 |
| A | Mac | ffmpeg CLI | none | 600 | **112.1** | 1.87 |
| A | Container | ffmpeg CLI | none | 600 | **87.3** | 1.46 |
| B: model serial on the output path | Mac | ffmpeg CLI | CPU EP, 4 threads | 600 | 79.3 | 1.32 |
| B | Container | ffmpeg CLI | CPU EP, 4 threads | 600 | 36.5 | **0.61 (slower than real time)** |
| C: model async, frames skipped when busy | Mac | ffmpeg CLI | CPU EP, 4 threads | 600 | 107.7 | 1.80 (model ran on 494 of 600 frames) |
| C | Container | ffmpeg CLI | CPU EP, 4 threads | 600 | 78.8 | 1.31 (model ran on 135 of 600 frames) |
| E | Mac | GStreamer (`vtdec_hw` decode, `avenc_prores_ks`) | none | 600 | 146.1 | 2.44 |
| E | Container | GStreamer (`avdec_prores`, `avenc_prores_ks`) | none | **599 of 600** (D-012) | 90.0 | 1.50 |

### Per stage, run A (no model), ms per frame, first 5 frames excluded

Upload, render and readback are wall times around blocking calls on the GPU thread (they include submission and synchronisation). Decode and encode run on their own threads and overlap the GPU stages; the slowest stage sets the rate.

| Stage | Mac mean / p95 / max | Container mean / p95 / max |
|---|---|---|
| decode (ProRes -> 10-bit 4:2:2 planar, decoder thread) | 6.68 / 10.83 / 23.11 | 4.15 / 10.05 / 18.01 |
| upload (8.3 MB/frame) | 2.64 / 5.73 / 10.03 | 1.14 / 3.39 / 7.86 |
| render lines + key in Y'CbCr | 0.98 / 2.80 / 11.04 | 7.09 / 10.93 / 19.01 |
| readback | 2.43 / 5.75 / 8.79 | 1.44 / 3.14 / 4.45 |
| GPU stages total | 6.05 / 9.27 / 12.69 | 9.68 / 14.81 / 22.78 |
| encode (ProRes HQ, encoder thread, includes pipe backpressure) | 8.43 / 10.98 / 20.04 | 7.69 / 30.07 / 82.38 |

### Inference (one ONNX model, `spike-unet-s.onnx`, 512x288, ~5.2 GFLOP, ort CPU EP)

| Host | Alone, 4 threads (mean / p95) | Alone, 8 threads | In the loop, serial (run B) | In the loop, async thread (run C) |
|---|---|---|---|---|
| Mac | 8.51 / 8.85 ms | 8.71 ms | 9.22 ms | 9.23 ms |
| Container | 19.32 / 19.38 ms | 11.72 ms | 21.59 ms | 55.32 ms (competes with lavapipe for CPU) |
| Bench box CPU EP / CUDA EP / TensorRT EP | not measured (locks held, card P0-C2) | | | |
| Framework 16 CPU EP | 20.09 / 25.52 ms | 17.13 ms | 34.09 ms | 74.12 ms (190 inferences; competes with decode and encode for CPU) |
| Framework 16 CUDA EP / TensorRT EP | **did not run**: CUDA EP failed to load (`libcublasLt.so.13` missing; driver only, no CUDA 13 runtime); TensorRT not installed, so the TensorRT EP was skipped | | | |

### Correctness checks (pass on every host listed)

- Bit-exact passthrough: every 60th frame, 0 luma and 0 chroma samples changed outside the graphics layer (Mac, container; unit test on Mac, container and CI x86_64). The layer covers 0.815 % of the frame; lavapipe and Metal rasterise its soft edge slightly differently (167 042 vs 166 907 luma samples changed over 10 checked frames).
- Line placement: GPU line centre vs CPU reference projection (pinhole + k1) < 1.5 px at three camera poses (unit test, all three hosts).
- Output files: frame rate 60000/1001, `yuv422p10le`, BT.709 primaries, transfer and matrix tags, frame count (`bench.sh` checks with `ffprobe`; fails on run E in the container, D-012).
- Model file: regenerated byte-identical (SHA-256 in `spike/model/model.sha256`) on macOS arm64 and Linux aarch64.
- Contact sheet: `docs/img/spike-contact-sheet.png` (six frames of Mac run A, evenly spaced over 10 s).

### What the numbers mean (and do not)

- The composite itself is cheap: about 1 ms per frame on the Mac GPU. On the Mac the end-to-end rate is limited by CPU ProRes encode and decode, not the GPU.
- A 5 GFLOP model on the CPU on the output path breaks real time in the container and costs a third of the Mac's headroom. Inference must run off the output path (D-008), which also kept every output frame flowing in run C.
- Unmeasured, needs the bench box: everything on an NVIDIA GPU (Vulkan timings, CUDA/TensorRT inference, upload/readback over PCIe), real-time scheduling and jitter on Linux x86_64, SDI and NDI. The Mac's host timer is also known to be degraded at 59.94 Hz, so no frame-pacing number was taken anywhere. (2026-11-29: the Framework 16 run below gives the first NVIDIA Vulkan timings; CUDA/TensorRT inference, real-time scheduling, SDI and NDI are still unmeasured.)

### Framework 16 run (dev machine, 2026-11-29)

Evidence class: **Linux + NVIDIA dev machine**: real GPU timings, laptop CPU; not the production target. Source: the run's reports (A, B, C, E, gen, model alone, frame counts, `vulkaninfo`, run log), kept outside the repo with the other bench reports. Spike code from tag `p0`, same clip and settings as above (600 frames, 1080p59.94, 10-bit 4:2:2, ProRes 422 HQ in and out); adapter chosen by wgpu: the RTX 5070 on Vulkan (driver 620.73.04), not the integrated 890M. GPU init 156 to 185 ms.

End to end (all runs CPU EP, 4 threads where a model runs):

| Run | I/O | Model | Frames out | fps | x real time |
|---|---|---|---|---|---|
| gen (synthetic clip, GPU-rendered) | ffmpeg CLI | — | 600 | 41.5 | 0.69 (slower than real time) |
| A | ffmpeg CLI | none | 600 | **44.3** | **0.74 (slower than real time)** |
| B: model serial on the output path | ffmpeg CLI | CPU EP | 600 | 22.3 | 0.37 (slower than real time) |
| C: model async, frames skipped when busy | ffmpeg CLI | CPU EP | 600 | 39.6 | 0.66 (slower than real time; model ran on 190 of 600 frames, 410 skipped) |
| E | GStreamer | none | **600 of 600** | 47.5 | 0.79 (slower than real time) |

Per stage, ms per frame, first 5 frames excluded (mean / p95 / max):

| Stage | A (ffmpeg CLI) | E (GStreamer) |
|---|---|---|
| decode (decoder thread) | 10.34 / 20.89 / 64.47 | 3.87 / 7.86 / 12.20 |
| upload | 4.32 / 7.97 / 12.76 | 7.43 / 13.67 / 18.54 |
| render + composite | 0.77 / 1.96 / 7.60 | 1.00 / 2.29 / 8.39 |
| readback | 4.24 / 6.70 / 8.51 | 3.66 / 6.20 / 11.69 |
| GPU stages total | 9.33 / 15.04 / 20.06 | 12.10 / 20.62 / 24.99 |
| wait for a free output buffer (encoder backpressure) | 11.77 / 56.81 / 195.88 | 7.65 / 53.97 / 313.14 |
| encode (ProRes HQ, encoder thread) | **21.61 / 69.81 / 210.23** | **17.11 / 89.06 / 333.03** |

The generator's encode was 23.13 / 90.31 / 336.47 ms against 0.95 ms render and 2.86 ms readback (means). In B the encoder kept up (5.59 ms mean, no backpressure) because serial inference (34.09 ms mean on the main thread) set the rate; in C, decode (13.17 ms) and encode (24.12 ms) slowed with the model thread competing for CPU.

Correctness and file checks:

- Bit-exact passthrough outside the layer in A and E: 0 luma and 0 chroma samples changed outside it over 10 checked frames; the layer covers 0.815 % of the frame and 166 913 luma samples changed inside it.
- Every output file (the input clip and out-A, -B, -C, -E): 600 frames, 60000/1001, `yuv422p10le`, ProRes HQ, BT.709 tags, limited range.
- **D-012 not reproduced on GStreamer 1.28.9**: run E wrote 600 of 600 frames (it lost the last frame on 1.24.2 in the container). The frame-count check stays at every file boundary (T-FILEIO).

What it means (D-018):

- The GPU work is small next to the encoder: GPU stages (upload, composite, readback, blocking wall times including synchronisation) average 9.33 ms in A and 12.10 ms in E, p95 15.04 and 20.62 ms. Whether they fit the SPEC §5.3 budgets is measured in M4-06, not here.
- The limiter is the **file encoder** on the laptop CPU (ProRes HQ, `prores_ks`), not the GPU: encode p95 of 70 to 90 ms, and the GPU thread waits for free output buffers. The generator is encode-bound the same way. The Mac (above) encoded the same clip at 8.43 ms mean, so this is a property of this CPU (and possibly its power state, not recorded), not of the pipeline.
- Live output has no ProRes encode (it goes to NDI or SDI), so this does not limit the live path. It does put **T-RTFILE** at risk on a laptop CPU if the test writes ProRes; D-018 changes how T-RTFILE is measured (M4-06).
- CPU inference alone: 20.09 ms mean (4 threads) and 17.13 ms (8 threads), above the 16.68 ms frame: CPU-only analysis would run below frame rate here, as D-015 (a) expects.
- Not measured: the CUDA and TensorRT EPs (the CUDA 13 runtime libraries and TensorRT are not installed: a hand install, tier 3, D-018); the frame pacing of a real-time run.

### I/O options (brief §9.4 item 4)

| Option | Maturity | Latency control | 10-bit 4:2:2 | Licence | Maintenance | Tested here |
|---|---|---|---|---|---|---|
| File: GStreamer via gstreamer-rs 0.25 | mature; one framework for files, SDI, NDI, ST 2110 | pipeline latency queries, appsrc/appsink queue limits | yes (`I422_10LE`, v210) | LGPL C libraries (dynamic), MIT/Apache bindings | active | **yes**: Mac 146 fps (600/600 frames), container 90 fps (**599/600**, D-012) |
| File: FFmpeg CLI as a child process | very mature | none (offline only) | yes (`yuv422p10le`, v210) | not linked; host build licence irrelevant | active | **yes**: Mac 112 fps, container 87 fps, 600/600 |
| File: FFmpeg linked (`ffmpeg-next` 9.1) | mature C library, crate in maintenance mode | full, in-process | yes | LGPL build only (GPL builds flagged) | crate: maintenance mode | desk only |
| SDI: GStreamer `decklinkvideosrc/sink` | mature; bundles DeckLink SDK 12.2.2 headers | hardware clock, buffer settings; internal/external keyer properties | yes (v210) | LGPL | active (1.28.x) | desk only (no card) |
| SDI: thin shim over the DeckLink SDK 16.0 | vendor API, current | full: callbacks per frame, reference, keyer | yes; 10-bit YUVA keying only on 8K Pro G2-class cards | proprietary EULA; SDK fetched, never committed; FFI needs scoped `unsafe` | vendor | desk only |
| SDI: AJA libajantv2 (+ gst `ajasrc/ajasink`) | mature vendor SDK | full | yes | **MIT** (driver dual MIT/GPL) | active (last commit 2026-11-18) | desk only |
| NDI: runtime-loaded `libndi` (`libloading` or `gst-plugin-ndi`, MPL-2.0) | mature | NDI receive buffering; genlock needs Advanced SDK | yes (P216/UYVY variants) | proprietary runtime, loaded dynamically; app runs without it | active (NDI 6.4) | desk only |
| ST 2110: GStreamer RTP raw + PTP / Intel MTL (BSD-3-Clause) | GStreamer RX elements maturing; MTL mature for paced TX/RX | PTP-locked, paced | yes | LGPL / MPL-2.0 / BSD-3-Clause | active | desk only (later phase) |

Ranking: D-009. Sources: docs/RESEARCH.md §3 and §4.

### Operator UI toolkit

Desk recommendation only: egui/eframe 0.37 on wgpu 30 (D-010). Not exercised.

## Specification, plan and acceptance (card P0-D, brief §9.5)

Written 2026-11-28 on branch `p0/docs` (stacked on `p0/spike`). All three are **proposals pending the Phase 0 gate**; nothing in them is implemented.

- `docs/SPEC.md`: process architecture (GPU-free video core in its own process; analysis, render, control, supervisor separate), the one coordinate convention, fixed latency `L = 4` frames (limit 5) with a per-stage budget, confidence gate, scene and sport-as-data model, matte and I/O seams, IPC, control API outline, failure table, crate dependency rules, patent-awareness engineering notes, and a brief §2 traceability table.
- Shared types compile as types and signatures only in `crates/core` (geometry, field, camera, time, tracking, gate, scene, video), `crates/io` (I/O traits) and `crates/matte` (matte trait, keyer palette). New skeleton crate `crates/ipc`. Unit tests check the spec's invariants (59.94 period, latency bounds, budget ordering and margin, gate thresholds under the 6 in limit, audio cadence); no maths or device logic exists yet.
- `docs/PLAN.md`: Phase 1 M1 to M6 as a card graph on paper (no board cards), first-use finish line, dependency and licence gate, and the gate's open questions (Q1 to Q12).
- `docs/ACCEPTANCE.md`: every brief §6 target as a test with metric, method, dataset, threshold, evidence class and gating milestone. Kept the brief's numbers; added T-CONFCAL, T-MATTE thresholds and a 1.25x real-time margin, each marked as added.
- Not measured, still: every timing budget on the target (no Linux + NVIDIA run yet, blocked item 3).
- Left in place on purpose: `spike/` and its CI job. ci.yml says to delete them once SPEC exists; SPEC is not approved yet, so deletion is the first Phase 1 card (M1-01).
- Phase 0 review fixes (card P0-D2, 2026-11-28, same branch): video core in its own systemd unit per channel so a supervisor restart leaves output ticking (SPEC §3.3, D-013); shared-GPU time-slicing risk named and measured in M4-06 (SPEC §5.5); 96 x 72 layer tiles aligned to v210 (SPEC §11.3); T-WRONG full suite raised to 1 000 000 synthetic graphic-frames with its statistical bound; T-CONFCAL tails matched to the gate's margin (SPEC §8.4, D-014); Q9 marked answered.

## Blocked and what was tried

1. **Root `AGENTS.md` not created by the bootstrap worker.** The agent runtime protects agent-instruction files: writing `AGENTS.md` needs an interactive approval, and this headless worker had none (the approval prompt timed out, which counts as "no"). Tried: (a) the normal file write, refused; (b) the same write by any other route is forbidden by that refusal, so it was not attempted. What was done instead: the full proposed content is in `docs/AGENTS.draft.md` on this PR. Needed: approval to move it to the root as `AGENTS.md`, done by an interactive session or by hand. **Resolved 2026-11-28:** Caleb approved; Rayleigh placed it as the root `AGENTS.md` from an interactive session and removed the draft.
2. **Linux bench box environment report and `ci-local.sh` run.** Box busy, then unreachable (above). Alternatives used: CI on `ubuntu-latest` runs `scripts/ci-local.sh` on Linux x86_64 with lavapipe. **Environment report resolved 2026-11-28** by card P0-C2 (read-only, above); `ci-local.sh` on the box is still not run.
3. **Stack-spike target measurement (cards P0-C, P0-C2).** Card P0-C2 (2026-11-28): the box was reachable again, but the other project's shared lock container and its main remote-gate lock were held at 20:16 ET with a queue of further gate runs behind them. 22 read-only polls, about every 5.5 min until 22:16 ET, found them held every time (new runs kept joining the queue), so per the rule no build or measurement ran and the box was left untouched; only the read-only environment report above was taken. Pre-flight from that report: for `--gst`, `gst-plugins-good` is missing (`qtdemux`/`qtmux`), so run E and the D-012 EOS frame count cannot run there yet; for `--cuda`, CUDA 13.5 and cuDNN 9 are present but TensorRT is not, so the TensorRT EP would fail to register (by design an error, not a CPU fallback); the pinned Rust 1.100.1 is not installed. Earlier (card P0-C): ssh to the bench box timed out at about 18:40 and again at 18:54 ET, so no lock check, build or measurement ran there. Alternatives used: (a) the Mac on wgpu Metal and (b) an Ubuntu 24.04 container with lavapipe, both labelled developer evidence, plus (c) the spike unit tests on CI x86_64 lavapipe for Vulkan correctness. Two ways to get target numbers: **(1)** when the box is awake and both gate locks are free, run `HOST="bench box" bash spike/bench.sh --gst --cuda` in one bounded session under the agent account (user-space cargo only; it needs GStreamer dev files + gst-libav, `libssl-dev`, ffmpeg with prores_ks, and the CUDA 13 / TensorRT runtime; anything missing goes on the `scripts/bootstrap.sh` list, not installed by the agent); **(2)** Caleb runs the same command on the dev machine (Framework 16 + RTX 5070) and pastes the reports directory back. **Option (2) done 2026-11-29** (Framework 16 run above, D-018); the CUDA pass failed to load its runtime libraries, and the bench box run is still open.

## Workspace gates and test reports (card M1-01)

`scripts/ci-local.sh` now runs, after fmt, clippy and tests, the workspace gates of docs/SPEC.md §16 and the report check of docs/ACCEPTANCE.md §1, all through `notele-tools`:

| Command | Test | What it checks |
|---|---|---|
| `lint-crates` | T-CRATES | every edge between workspace crates is in the SPEC §16 table; nothing reachable from `notele-engine` (normal and build edges, through any crate) is `notele-vision`, `-matte`, `-render` or a GPU/ML crate; `notele-core`'s public items name no third-party type |
| `lint-types` | T-CONV (static part) | no crate but `notele-core` defines a camera, pose, point, lens or projection type or reuses a core type name |
| `lint-sport` | T-ONE-ENGINE (static part) | no sport-specific identifier or string in non-test code of the engine crates |
| `lint-licences` | T-LICENCE | every `Cargo.lock` package has a THIRD_PARTY.md row with the same version and declared licence, inside the allowed set; no stale rows; model rows and fixtures listed; nothing from the do-not-use list |
| `report emit` | T-HYGIENE | writes the hygiene result as a report |
| `report verify` | T-REPORT | every registered in-CI test wrote a valid, non-failing report for the run; `--strict` on Actions also refuses `not-run` |

Reports are JSON (`notele-report/1`), one per test per run, outside the repo (`$NOTELE_REPORTS`). The outcome is computed from the values and the evidence class, never written by hand: a reader recomputes it and rejects a report whose stored verdict disagrees (T-EVIDENCE). The process checks require CI evidence (ACCEPTANCE §9), so on the Mac they report `not-run` with their values and still exit 1 on a failing value.

Measured on the worker host (developer evidence, 2026-11-29, `bash scripts/ci-local.sh`): 10 workspace crates, 11 third-party packages in `Cargo.lock` (the first: `serde_json` for `notele-tools`), 0 forbidden edges, 0 core public third-party types, 0 foreign geometry types, 0 sport terms, 0 licence findings, 5 reports, verify 0 problems, `ci-local: PASS`. CI result: see the PR.

## Projection, surface and lens maths (card M1-02)

`notele-core` now implements SPEC §4: the one `Projection` (on `CameraModel`: field -> camera -> Brown-Conrady `k1`/`k2` -> pixels, and pixel -> ray through a safeguarded Newton inverse), mount attitude composition, lens-profile interpolation in `ln(focal)` with its checks, and `Surface` for flat, crown and survey grid, bare and clamped to the venue extent, with ray intersection (closed form for flat and crown, a slope-bounded march that cannot step over the first crossing for the rest). No new dependency: `notele-core` still has none.

The T-CONV maths checks live in `crates/core/src/conformance.rs` and run three ways: `cargo test -p notele-core` (2 000 random poses), `cargo test -p notele-core --release -- --ignored proptest_projection` (1 000 000 poses; seed from `NOTELE_PROPTEST_SEED`, default 1) and `notele-tools conv` (20 000 poses), which writes the `T-CONV.maths` report in `scripts/ci-local.sh`. The GPU-agreement part of T-CONV is M1-06's.

SPEC §4.6 change in this card: `max_valid_radius` is now capped at the conditioned radius (radial magnification `d(r s(r))/dr >= 0.1`), not at the turnover itself, where the inverse cannot reach 1e-12. The property test found this: it failed to invert 14 of 15 986 radii drawn up to the turnover.

Measured on the worker host (developer evidence, 2026-11-29), all limits from SPEC §4.7:

| Check | Limit | `conv` (20 000 poses) | `proptest_projection` (1 000 000 poses) |
|---|---|---|---|
| surface -> pixel -> ray -> surface, max | 1e-6 m | 1.2e-8 m (RMS 1.2e-10) | 1.5e-8 m (RMS 1.2e-10) |
| pixel -> surface -> pixel, max | — | 1.7e-8 px (RMS 6.7e-10) | 2.2e-8 px (RMS 6.6e-10) |
| optical axis -> principal point, max | 1e-9 px | 2.8e-11 px | 3.9e-11 px |
| level camera orientation failures | 0 | 0 | 0 |
| distortion inverse failures / max error | 0 / 1e-12 | 0 / 8.9e-15 | 0 / 1.2e-14 |

The largest round-trip errors are on the venue-clamped crown and grid, which use the generic march: it stops within 1e-11 m of the surface vertically, and a grazing ray turns that into a larger error along the surface. Flat and bare crown (closed form) stay at or below 3e-10 m over the 1 000 000-pose run.

## GPU field-graphic drawing (card M1-06)

`notele-render` now draws field-anchored `Stripe` and `Area` graphics (SPEC §9.1) on the GPU through `wgpu` 30.0.2 (D-007; Metal and Vulkan only). Per frame, offline (one call draws a frame and reads the layer back):

1. CPU, `f64`, through `notele-core`'s one `Projection` (`crates/render/src/drape.rs`): the shape becomes a closed outline on the surface (flat, crown or survey grid), cut to 1 m pieces, clipped exactly (Sutherland-Hodgman; every half-space is linear in camera coordinates) to the near plane and to the cone through the convex hull of the undistorted raster boundary plus a margin, so nothing outside the lens's valid radius is ever projected, then each outline edge is subdivided until the chord is within 0.01 px of the true draped, distorted curve (SPEC §4.8 allows 0.02 px).
2. Upload: vertices as `f32` vectors from the projection centre (camera-relative, subtracted in `f64`), rotation and lens per frame.
3. GPU (`crates/render/src/field.wgsl`, one `project_rel` function for every stage): stencil fill (even-odd), per-edge distance in pixels (min blend), then a cover pass: coverage `0.5 +- d / edge_px`, clamped, so edges are anti-aliased analytically, independent of MSAA. Alpha = coverage x opacity x gain (gate x fade, caller's product); texture-through, matte and the Y'CbCr mix are M2-05.

A frame with any bad item (bad style, non-field anchor, raster mismatch, lens not valid over the raster) draws nothing and returns the error.

Checks (`notele-tools render-check`, run by `scripts/ci-local.sh`; GPU unit tests with `cargo test -p notele-render -- --ignored`):

| Report | Check | Limit | CI, lavapipe (run 46288689791) | Worker host, Metal (developer) |
|---|---|---|---|---|
| `T-CONV.gpu` | GPU projection vs `f64` reference, 118 298 points over 2 000 random poses (flat and crown) | 0.05 px | max 4.1e-3 px, RMS 4.3e-4 px | max 3.1e-3 px, RMS 3.8e-4 px |
| `T-CONV.gpu` | tessellated chord vs true draped, distorted projection, about 1.6 M samples | 0.02 px | max 1.0e-2 px | max 1.0e-2 px |
| `T-SYNLINE.analytic` | drawn stripe centre line vs the analytic `f64` projection of its edges, every 8 px, 3 606 samples over 23 poses (1 of 24 poses skipped: its picture-centre ray misses the surface or has no defined stripe scale) | 0.1 px | max 1.7e-2 px, RMS 2.0e-3 px | max 1.7e-2 px, RMS 2.0e-3 px |

The CI column was measured on the branch before it merged `main` (M1-03, no render changes); the PR's final CI run re-measures it.

**T-SYNLINE landed with M1-05** (see "SYN-P1 suite and T-SYNLINE (card M1-05)" below). `T-SYNLINE.analytic` stays as a supplementary check (D-024): its reference is the analytic projection of the stripe edges, with poses from `conformance::random_camera`, as for T-CONV maths (still the pose source for `T-CONV.gpu` too; ACCEPTANCE T-CONV names `SYN-P1` poses, which is open).

Contact sheet (preview composites over a CPU-rendered synthetic field, RGB "over", not the SPEC §11.3 mix): `docs/img/m1-06-contact-sheet.png`, from `notele-tools render-check --contact-sheet <file.ppm>`.

Limits of this card: stripes narrower than their edge ramp draw with peak coverage below 1 (both edges' ramps overlap), and the analytic check skips probe lines narrower than 4 px (counted in `thin_samples`, 0 in the run above). One draw reads back a full `Rgba16Float` layer; the live path (tile layer, M4-04) is not built here.

## Plan changes (2026-11-29, docs only)

- **NDI first** (D-017, D-019): docs/PLAN.md M4 now runs file to file on the target (M4-06), the NDI backend (M4-07) and the initial live build from an NDI source (M4-08), then SDI on the DeckLink Duo 2 (M4-09, composited), the SDK shim if needed (M4-10), and the soak and M4 tag (M4-11). Old ids map in D-019. The NDI input is any sender on the network, chosen at run time (SPEC §12.3); 8-bit senders are widened to 10 bits at the input (SPEC §6.1). ACCEPTANCE gains T-NDI and NDI variants of T-LAT (by timestamp), T-INPUT, T-AV, T-VCORE and T-CRASH; the SDI tests are unchanged. M2-01 gains a recorder for clean clips from the selected NDI source.
- **Operator UI design approved** (D-020): docs/design/UI.md (rev 2) with its 14 mockup pages in `docs/design/img/`; M5-00 is done and M5-01 onward build to it.
- **T-RTFILE names its output codec** (D-018), after the Framework 16 run above.

## Sport-data format and football presets (card M1-03)

What exists (`crates/core/src/sport/`, `data/sports/`, `notele-tools sport check`; docs/SPEC.md §9.2, §9.3; docs/DECISIONS.md D-021):

- the TOML sport-file format (`format = "notele-sport"`, `schema_version = 1`), its loader and validator, with every independent problem reported as `origin:line:col: key: message`;
- the typed, pure, total expression language (numbers, lengths, bools, enumerations; `if`, `min`, `max`, `clamp`) with names resolved at load and a non-finite result as the only runtime error;
- the nominal layout: marking families evaluated into a `FieldModel` (markings with class, label, ordinal and geometry, polygons counter-clockwise, every point inside the extent);
- game state, derived values, operator actions (simultaneous assignment, range-checked, state unchanged on error) and fail-closed rule graphics (`GraphicsBuild` with the omitted templates listed);
- the presets `ncaa.toml`, `nfl.toml`, `nfhs.toml` (values cited by edition and rule number, each literal constant with its basis) and the toy sport `toy.toml` for T-ONE-ENGINE;
- `notele-tools sport check <file>...` as the file-level gate.

Measured on the worker host (developer evidence, 2026-11-29, debug build unless stated):

| Value | Result |
|---|---|
| Markings generated | NCAA 363 (10 families), NFL 381 (13), NFHS 83 (9), toy 13 (2) |
| Literal constants with a basis | NCAA 18 (12 documented, 5 inferred, 1 choice), NFL 26 (19, 6, 1), NFHS 18 (13, 4, 1), toy 5 (all choice) |
| `cargo test -p notele-core sport::` | 71 passed, 1 ignored (`fuzz_long`), 1.4 s; 52 of them in `sport/tests/` |
| `cargo test -p notele-tools` | 66 passed (3 of them `sport check`) |
| Located-error cases asserted (exact line, column, key, message) | 104 assertions over 18 tests in `sport/tests/errors.rs` |
| Default fuzzing (every `cargo test`) | 2 000 well-typed expressions × 8 states (16 000 evaluations), 5 000 parse inputs, 1 200 preset mutations; 1.8 s together |
| `fuzz_long`, release, `NOTELE_FUZZ_ITERS=5000000` | 5 000 000 expressions / 40 000 000 evaluations (12 673 371 non-finite, all reported, none panicked) in 62.1 s; 5 000 000 parse inputs (197 496 accepted) in 19.5 s; 200 000 preset mutations (32 141 still valid) in 26.0 s; 107.6 s total |
| `sport check data/sports/*.toml` | 4 files ok, exit 0; a broken copy exits 1 with located lines |

Not done here: the venue file and survey corrections to the nominal layout (M2-03); drawing the toy sport's graphics through the render pipeline (the dynamic part of T-ONE-ENGINE, M1-06 and M5-02); the synthetic generator that consumes the presets (M1-04). The NFL arrow apex height is a written-out literal because the expression language has no square root (D-021).

## Open items for the Phase 0 gate (from this card)

**Gate approved (Caleb, 2026-11-28; docs/DECISIONS.md D-015).** The bootstrap items below are resolved by D-015 (card M1-01): `scripts/bootstrap.sh` is out of draft and its tier 2 holds the spike's additions. The TensorRT runtime stays a hand-installed vendor runtime (tier 3), and the toolchain comes from rustup, not a package. The bench-box and D-012 items are still open.

- Approve or amend the draft `scripts/bootstrap.sh` (package lists per distro, tier 2 candidates, FFmpeg licence flag) before `--apply` is enabled.
- Bench-box environment report: done (card P0-C2, read-only).
- Stack spike on the bench box or the dev machine (blocked item 3): **done on the dev machine** (Framework 16, 2026-11-29, D-018): first real NVIDIA Vulkan timings; CUDA/TensorRT EPs still unmeasured (runtime libraries not installed). The bench box run is still open; it needs a window with no gate lock held and no gate run queued.
- `scripts/bootstrap.sh` additions for Arch/CachyOS, found by card P0-C2 on the bench box: `gst-plugins-good` (`qtdemux`/`qtmux` for GStreamer `.mov` I/O); a TensorRT runtime (`libnvinfer`, not in the main repos) for the TensorRT EP; rustup toolchain 1.100.1.
- `scripts/bootstrap.sh` additions found by the spike: `libssl-dev` (ort's build-time download), `gstreamer1.0-libav` (ProRes in GStreamer), `gstreamer1.0-tools` (`gst-inspect-1.0`), FFmpeg CLI with `prores_ks` for test tooling.
- D-012: GStreamer lost the last frame at EOS on 1.24.2 (Linux); reproduce and fix before trusting GStreamer file I/O. **Not reproduced on 1.28.9** (Framework 16, run E: 600 of 600, D-018); the frame-count check stays, and M2-06 still carries the regression test for 1.24.2-era behaviour.
- CUDA 13 runtime libraries (`libcublas`/`libcublasLt` 13) and TensorRT on the dev machine: hand install (tier 3, D-018), needed when M3-01 measures GPU inference.
- P0-D: the gate questions are collected, each with a recommendation, in `docs/PLAN.md` "Open questions for Caleb".

## M1-04 synthetic generator (card M1-04)

What exists (`crates/tools/src/synth/`, `notele-tools synth`; docs/DECISIONS.md D-022): a CPU renderer of a sport preset's field (lines, hashes, ticks, numeral boxes as outline frames, generic end-zone fills and logo shapes, turf variation, mowing stripes, distance-attenuated grass texture, stadium and contact shadows, surround and sky) on a flat or crowned surface through `notele-core`'s one projection with a synthetic zoom lens (k1 from -0.06 wide to -0.002 tele), a seeded camera mount and path (`static|pan|zoom|whip|mixed`), capsule-and-sphere occluders on seeded paths, motion blur (subframes from predicted image motion, 180-degree shutter), Gaussian code noise, and the outputs of D-022: `clip.mov` (native v210 QuickTime), `clip.json`, `truth.jsonl`, `matte/*.pgm`, `summary.json`, plus an optional contact sheet. After writing, `synth` measures its own reprojection (D-022 d) and runs the T-FILEIO checks through `ffprobe` and `ffmpeg` as child processes. The scene is data (`ShotSpec`) with a `render_frame` API for card M1-05's sub-suites.

Measured on the worker host (developer evidence, 2026-11-29, release build, `synth --preset ncaa --seed 1 --frames 120`, the host shared with other agents' jobs at load average 11 to 16 on 16 cores):

| Value | Result |
|---|---|
| Reprojection, area-accounting estimator (acceptance 1, limit 0.05 px) | N = 152 715 samples over 120 frames: **max 0.0011 px, RMS 0.0003 px** (against the projected centre line instead of the edge midpoint, informational: max 0.0039 px, RMS 0.0010 px) |
| Excluded samples (counts) | off raster 525 401, off valid radius 0, second marking 8 521, near a stripe end 15 409, no crossing 14 635, zero coverage 0, thin 23 293 |
| Thin lines, centroid estimator (informational) | N = 23 293: max 0.076 px, RMS 0.029 px |
| Seed sweep (release, 6 frames each): every preset x seeds 1 to 5, plus `--motion whip`, `--motion static`, `--surface flat`, `--surface crown:0.45` on ncaa and nfl (28 runs) | all PASS; max over all runs 0.0013 px, RMS <= 0.0004 px, 3 732 to 8 788 samples per run |
| Coverage vs 128 x 128 brute force (edge pixels, 4 poses incl. 0.4 m crown and k1 = -0.25) | N = 240: mean 2.4e-4, max 1.3e-3 of pixel area (targets 1e-3, 5e-3) |
| Fallback (supersampled) and unusable-footprint pixels, smoke clip | 0 and 0 |
| T-FILEIO on the smoke clip | ffprobe: v210, yuv422p10le, 1920 x 1080, 60000/1001 both rates, 120 frames, tv, bt709 x3, progressive; ffmpeg decode: 120 of 120 frames, 120 hashes matched |
| Determinism | rerun of the smoke command into a second directory: `clip.mov`, `clip.json`, `truth.jsonl` and all 120 mattes byte-identical (`cmp`); unit tests: same seed twice and 1 vs 4 threads identical bytes on a 320 x 200 window with blur and occluders; 1 vs 16 threads identical `clip.mov` on a 6-frame clip |
| Throughput, smoke clip (release) | 120 frames, 662 subframes: **1.02 fps** at load average 6.7 (118.0 s: render 102.7 s, measure 9.6 s, write 3.3 s, ffprobe + decode 2.3 s); 0.93 fps at load average 15.8 (129.7 s, CPU time 608 s, about 4.7 cores available). A quiet host is expected to be well above 1 fps (the clean pass alone scales 12x on the 12 performance cores); not measured quiet |
| Output sizes, smoke clip | clip.mov 663 553 648 bytes; 120 mattes 497 666 280 bytes; truth.jsonl 2 059 920 bytes; clip.json 201 636 bytes |
| `cargo test -p notele-tools synth::` (debug build) | 40 passed, 1 ignored (the FFmpeg end-to-end test; 41 passed with `-- --include-ignored`, 83 s on the loaded host) |

Contact sheet: `docs/img/m1-04-contact-sheet.png` (six frames of the smoke clip with the ground-truth overlay: stripe centre lines in cyan, glyph boxes and dressing outlines in yellow, the matte tinted magenta).

Review round 1 root cause: the NFL preset failed acceptance 1 (0.24 px) only because the estimator compared the midpoint of the imaged stripe edges with the image of the field centre line, which differ under perspective by a second-order term that reaches 0.23 px on NFL's 6 ft boundary stripes; the truth is now the midpoint of the projected edge lines and the rendering was not at fault (the smoke clip's bytes are unchanged).

Done by M1-05 (section below): the sub-suites, the manifest with seeds and checksums, `synth verify`, the reduced CI set and T-SYNLINE proper. Open for Caleb (D-022): the FFmpeg CLI on the CI runner. It is tier 2 and CI installs tier 1 only (D-015), so the synth end-to-end T-FILEIO test is `#[ignore]`d in a plain `cargo test`, run by `scripts/ci-local.sh` wherever `ffprobe` and `ffmpeg` exist, and reported `NOT RUN` on GitHub Actions until then. Approximate on purpose: overlapping white markings combine as `min(1, Σ c)` (the estimator excludes such windows); a non-convex `Polygon` marking is still clipped exactly, but a general polygon's point-containment fallback uses the crossing rule; the stadium shadow is one half-plane; the surround beyond the field is a plain apron.

## SYN-P1 suite and T-SYNLINE (card M1-05)

What exists (docs/DECISIONS.md D-024): `notele-tools synth suite SYN-P1 --out DIR [--set full|ci] [--only SUB-SUITE]` renders every sub-suite of ACCEPTANCE §1 from recipes in code, writes `MANIFEST.json` (seed, recipe, expectations, ground-truth files, measured values and FNV-1a 64 checksums per clip, host scope, per-sub-suite totals) and checks each clip's expectation (gate-off ranges, no paint in view, only repeated markings in view). `synth verify MANIFEST.json [--regenerate]` checks the files against the manifest and, on the manifest's own host scope only, re-renders and compares byte for byte. `notele-tools eval synline DIR [--contact-sheet F.ppm]` is T-SYNLINE proper: GPU-drawn stripes (`notele-render`, edge ramp 1 px) against the generator's clean pass of the same frame, edge midpoint against edge midpoint, thin lines by centroid and included, every frame. `scripts/ci-local.sh` generates the reduced set fresh on its own host, verifies it, regenerates one clip, runs `eval synline` and deletes the set; it never compares with checksums made on another host.

Full set, worker host (macOS arm64, release build), 2026-11-29: 20 clips, 1 530 frames, 1 590 files, 14 823 979 504 bytes (14 GiB) under `$NOTELE_DATA/synth/SYN-P1`, generated in 1 606 s; T-FILEIO PASS on every clip (FFmpeg 9.0.2 here); `synth verify` 20 clips, 0 problems (19 s). Reduced set (`--set ci`): 6 clips, 17 frames, 165 MB; on GitHub `ubuntu-latest` generation + verify + one regenerated clip + `eval synline` took 86 s and 172 s in two runs (debug build, lavapipe), whole CI job 3 to 6 min.

| Sub-suite | Clips / frames | Generator reprojection max (D-022 d, limit 0.05 px) | T-SYNLINE max / RMS, full set (Metal, developer) | Samples (thin) | T-SYNLINE max, reduced set (CI, lavapipe) | `unusable_px` | `fallback_px` |
|---|---|---|---|---|---|---|---|
| SYN-STATIC | 4 / 240 | 0.0047 px | 0.0616 / 0.0194 px | 309 060 (34 680) | 0.0569 px | 0 | 0 |
| SYN-MOTION | 5 / 450 | 0.0066 px | 0.0649 / 0.0171 px | 513 422 (93 375) | 0.0598 px | 91 384 097 | 0 |
| SYN-OCCL | 3 / 270 | 0.0013 px | 0.0695 / 0.0169 px | 400 942 (73 789) | 0.0601 px | 55 174 425 | 0 |
| SYN-GATEOFF | 5 / 390 | 0.0011 px | 0.0641 / 0.0175 px | 329 243 (28 449) | 0.0659 px | 23 314 080 | 0 |
| SYN-AMBIG | 3 / 180 | 0.0007 px | 0.0077 / 0.0016 px | 25 140 (0) | 0.0070 px | 0 | 0 |
| **All** | 20 / 1 530 | 0.0066 px | **0.0695 / 0.0175 px** (limit 0.1) | 1 577 807 (230 293; thin max 0.0602 px) | **0.0659 px**, n 16 399, `T-SYNLINE [pass; class ci]` | | |

Integrity on the full set: 0 file, camera, clean-pass-hash or truth mismatches; 0 frames the GPU could not draw. Left out and counted: 166 980 windows touched by other paint, 119 636 near a stripe end, 97 629 without a crossing; off-raster positions are most of the stripe length outside the picture. `unusable_px` is sky and beyond-radius pixels (wide and whip shots), harmless; the crowd and no-marking clips have no samples by design and pass on their no-paint expectation. A mutation that pans the drawing camera 0.12 px fails the run (max 0.152 px, exit 1).

What the 0.06 to 0.07 px is: the generator side is exact to 0.0066 px against the analytic edges, so the residual is the GPU's anti-aliasing. The drawn edge ramp is point-sampled, `clamp(0.5 + d / edge_px)`, while area accounting assumes box coverage; for an edge oblique to the pixel grid the two disagree by up to 0.062 px per edge (a 1-D model gives 0 at 0 deg, 0.026 px at 20 deg, 0.062 px at 40 deg). This is inside the 0.1 px limit with about 30 % margin; a ramp scaled by the pixel footprint along the edge normal would remove most of it if a later card needs the margin. `T-SYNLINE.analytic` (0.5-crossing of a 4 px ramp) does not see it, which is why it reads 0.017 px.

Cross-host: the Linux runner's reduced set differs from the Mac's in a few bytes (165 637 696 vs 165 637 601 bytes in total) and reproduces itself byte for byte on regeneration, as D-022 e expects. Contact sheet (middle frame of the first clip that shows paint in each sub-suite, GPU stripes in red over the generator's full picture; sixth tile empty): `docs/img/m1-05-synline-contact-sheet.png`.

Open: T-FILEIO through FFmpeg stays NOT RUN on GitHub Actions (D-022 open item, Caleb's decision); `synth suite` reports it NOT RUN per clip there. `T-CONV.gpu` still uses `conformance::random_camera` poses where ACCEPTANCE T-CONV names `SYN-P1` poses.

## M1 release (card M1-07)

M1 is done when one command produces the synthetic clip set with ground truth, and the true camera draws a line that matches the rendered field within 0.1 px (brief §7, docs/PLAN.md M1). Tag `v0.1.0` is Caleb's to approve (D-016); the README's "How to try it (M1)" block is the proof, run verbatim on a clean clone below.

### Acceptance values at the M1 commit

CI: GitHub `ubuntu-latest`, Linux x86_64, lavapipe (`llvmpipe (LLVM 21.1.8, 256 bits)`), `scripts/ci-local.sh --require-swrast`, main at 572cb26 (run 46318967438): 9 reports, `report verify --strict` 0 problems, `ci-local: PASS`. Developer: the worker host (Apple M4 Max, macOS 26.3, wgpu on Metal), clean clone, values below. No row is target evidence.

| Test | Check (limit) | CI, lavapipe | Developer, Mac clean clone |
|---|---|---|---|
| T-CRATES | forbidden edges (0); third-party types in `notele-core`'s public items (0) | 0; 0 (10 workspace crates, 115 third-party packages) | 0; 0 (10 workspace crates, 115 third-party packages) |
| T-CONV.static | foreign camera/pose/point/lens/projection types (0) | 0 (47 files) | 0 (47 files) |
| T-CONV.maths | surface -> pixel -> ray -> surface (1e-6 m); optical axis (1e-9 px); level-camera orientation failures (0); distortion inverse failures (0) and error (1e-12), 20 000 poses | 1.2e-8 m; 2.8e-11 px; 0; 0 and 8.9e-15 | 1.2e-8 m; 2.8e-11 px; 0; 0 and 8.9e-15 |
| T-CONV.gpu | GPU projection vs `f64` (0.05 px), 118 298 points over 2 000 poses; chord vs true draped curve (0.02 px), 1.6 M samples | 4.1e-3 px (RMS 4.3e-4); 1.0e-2 px | 3.1e-3 px (RMS 3.8e-4), n 118 298; 1.0e-2 px, n 1 616 559 |
| T-SYNLINE.analytic (supplementary) | drawn stripe centre vs analytic edges (0.1 px), 3 606 samples | 0.0168 px (RMS 0.0020) | 0.0168 px (RMS 0.0020) |
| T-SYNLINE, reduced set (`--set ci`, 6 clips, 17 frames) | GPU stripe vs generator rendering, every frame (0.1 px) | **0.0659 px**, RMS 0.0202, n 16 399 (thin 1 789, max 0.0509); 0 file, camera, clean-pass or truth mismatches | **0.0660 px**, RMS 0.0202, n 16 399 (thin 1 789, max 0.0509); 0 mismatches |
| T-SYNLINE, full set (20 clips, 1 530 frames) | as above (0.1 px) | not run in CI (full set is developer or target class) | **0.0695 px**, RMS 0.0175, n 1 577 807 (thin 230 293, max 0.0602); 0 mismatches; generator vs analytic 0.0066 px |
| T-ONE-ENGINE (static part) | sport terms in engine crates (0) | 0 (36 files) | 0 (36 files) |
| T-LICENCE | unlisted, mismatched, disallowed, stale or denied (0) | 0 of 115 packages | 0 of 115 packages |
| T-HYGIENE | `scripts/check-hygiene.sh` exit 0 | 0 | 0 (136 tracked files) |
| T-REPORT, T-EVIDENCE | every in-CI test wrote a valid, non-failing report; outcome recomputed from values and class | 9 reports, 0 problems (`--strict`) | 9 reports, 0 problems |
| T-FILEIO, generator output (D-022) | ffprobe tags and frame count, ffmpeg decode of every frame | **NOT RUN** (no FFmpeg CLI on the runner, D-022 open) | PASS, all 20 full-set clips and the reduced set (FFmpeg 9.0.2) |

On the Mac, the process checks need CI evidence, so `ci-local.sh` records their values and reports them `not-run` (ACCEPTANCE §9); a failing value still fails the run.

### Clean clone (developer evidence)

Run 2026-11-29 19:34-19:43 ET on the worker host (Apple M4 Max, macOS 26.3, Rust 1.100.1, FFmpeg 9.0.2), host 1-min load 3 to 14 from other work. Fresh `git clone` of `main` at 572cb26 (0 local changes) into a scratch directory; the build directory is the host's shared cargo target, so the build was incremental. The README "How to try it (M1)" block, run verbatim, one step at a time:

| Step | Command | Exit | Time | Result |
|---|---|---|---|---|
| 1 | `git clone https://github.com/furrymayo/noTele.git` | 0 | 1 s | HEAD 572cb26 |
| 2 | `cd noTele` | 0 | 0 s | |
| 3 | `export NOTELE_DATA="$PWD/../notele-data"` | 0 | 0 s | |
| 4 | `bash scripts/ci-local.sh` | 0 | 113 s | `ci-local: PASS`; 21 test runs, 0 failed; 9 reports, 0 problems; values in the table above (`not-run` on the Mac by class, ACCEPTANCE §9) |
| 5 | `cargo run -q -p notele-tools --release -- synth suite SYN-P1 --out "$NOTELE_DATA/synth/SYN-P1"` | 0 | 303 s | 20 clips, 1 530 frames, 1 590 files, 14.8 GB; generator reprojection max 0.0066 px; T-FILEIO PASS on every sub-suite; `PASS` |
| 6 | `... synth verify "$NOTELE_DATA/synth/SYN-P1/MANIFEST.json"` | 0 | 15 s | 20 clips, 0 problems |
| 7 | `... synth verify ... --regenerate --clip SYN-STATIC/ncaa-static-flat-s101` | 0 | 8 s | 1 clip regenerated byte for byte on the manifest's host scope, 0 problems |
| 8 | `cargo run -q -p notele-tools --release -- eval synline "$NOTELE_DATA/synth/SYN-P1"` | 0 | 88 s | T-SYNLINE max **0.0695 px** (limit 0.1), RMS 0.0175, n 1 577 807 |

Reproducibility: the clean clone's `MANIFEST.json` has the same host scope (`aarch64` / `macos` / 1.100.1) as the full set generated on this host for M1-05 (2026-11-29 17:02), and all 80 file digests (FNV-1a 64) are identical. T-SYNLINE per sub-suite on the clean clone matches the M1-05 table above to the last digit.

Both M1 done-when conditions hold on the clean clone: one command (step 5) produces the clip set with ground truth, and the true camera's line matches the rendered field within 0.1 px (step 8, every frame of all 20 clips).

### What M1 does not prove

- **Nothing on the target.** No row above ran on Linux with an NVIDIA GPU. The GPU numbers are lavapipe (CI) and Metal (Mac); NVIDIA Vulkan behaviour, timing and memory are unmeasured until M4-06. The bench box is still unused by this project.
- **T-FILEIO on CI.** The generator's file checks run only where the FFmpeg CLI is installed (the Mac here); on Actions they are NOT RUN until Caleb decides D-022's open item. (Closed after the tag: D-025 installs the FFmpeg CLI on CI; see "FFmpeg CLI in CI" below.)
- **T-SYNLINE margin.** The 0.06 to 0.07 px residual is the GPU's anti-aliasing on edges oblique to the pixel grid (M1-05 above), about 30 % below the 0.1 px limit. Any render change that touches edge anti-aliasing must re-run T-SYNLINE on the full set.
- **Mount-shift outlier.** The reduced set's mount-shift clip (`SYN-GATEOFF/ncaa-mount-shift-crown-s1401`) shows a generator reprojection max of 0.0287 px (limit 0.05, RMS 0.0008) on CI, against about 0.001 px on every other clip, including the full-set mount-shift clip. It passes, but it is unexplained; look at it before M3 gate-off work relies on that clip. The Mac clean clone reproduces it exactly (reduced-set `SYN-GATEOFF` max 0.02870 px; the other reduced clip there has no paint), so it is deterministic, not a runner artefact.
- **`T-CONV.gpu` poses** come from `conformance::random_camera`, not from `SYN-P1` as ACCEPTANCE T-CONV names (open since M1-06).
- **T-ONE-ENGINE** is the static part only; drawing the toy sport through the pipeline is M5-02.
- `eval synline --clip <id>` skips an id that matches no clip without saying so, unless no id matches at all (M1-05 review); `synth verify --regenerate` refuses outside a checkout because the host scope reads the toolchain from the current workspace (README).

## FFmpeg CLI in CI (D-025, 2026-11-30)

CI installs `scripts/bootstrap.sh --print ubuntu --ci` (tier 1 plus the FFmpeg CLI) and runs `scripts/ci-local.sh --require-swrast --require-ffmpeg`, so T-FILEIO on the generator's output runs at class `ci` instead of NOT RUN. First run: branch `ci/ffmpeg` at 888af91, GitHub run 46435858723, `ubuntu-latest` = image `ubuntu-26.04` (version 20261122.9.1), Linux x86_64, distro FFmpeg **8.0.1-3ubuntu2** (`ffmpeg` and `ffprobe`); `ci-local: PASS`, `report verify --strict` 9 reports, 0 problems.

| T-FILEIO, generator output | Check (limit) | CI, FFmpeg 8.0.1 (run 46435858723) | Developer, Mac, FFmpeg 9.0.2 (same commit) |
|---|---|---|---|
| End-to-end test (2-frame clip, reruns bit-identical) | ffprobe fields and frame count; ffmpeg decode of every frame against the generation hash (exact) | PASS: v210, `yuv422p10le`, 1920 x 1080, 60000/1001 both rates, 2 of 2 frames, `color_range=tv`, bt709 x3, progressive; 2 of 2 decoded, 2 hashes matched, 0 trailing bytes | PASS, identical values |
| Reduced set (`synth suite --set ci`, 6 clips, 17 frames) | as above, every clip | PASS on all 6 clips (2, 3, 3, 3, 4, 2 frames): every clip v210, `yuv422p10le`, 1920 x 1080, 60000/1001 both rates, exact frame count, tv, bt709 x3, progressive, every frame's hash matched; `T-FILEIO PASS` on all five sub-suites | PASS on all 6 clips, identical values |

No field is reported differently by FFmpeg 8.0.1 and 9.0.2, so no check changed. The other reduced-set values are unchanged on CI (T-SYNLINE max 0.0659 px, RMS 0.0202, n 16 399; `SYN-GATEOFF` reprojection max 0.02870 px).

CI wall time, same workflow, `ubuntu-latest` (runner speed varies between runs):

| | Before (main 6288606, run 46433865241) | After, run 1 (888af91, run 46435858723) | After, run 2 (d2a100b, run 46437203354) |
|---|---|---|---|
| Whole job | 3 min 35 s | 5 min 38 s | 3 min 40 s |
| System packages | 14 s (tier 1) | 24 s (tier 1 + FFmpeg CLI) | 13 s (tier 1 + FFmpeg CLI) |
| Gate (`ci-local.sh`) | 3 min 9 s | 4 min 56 s | 3 min 15 s |
| Synth end-to-end test | not run | 18 s | 12 s |
| `synth suite --set ci` | 64.8 s (T-FILEIO NOT RUN) | 103.6 s (T-FILEIO on 6 clips) | 64.2 s (T-FILEIO on 6 clips) |
| Reduced set + T-SYNLINE, whole block | 91 s | 144 s | 90 s |

The FFmpeg CLI costs about 10 to 20 s per run, almost all of it the end-to-end test; apt time and T-FILEIO on the reduced set are lost in runner noise (suite 64.2 s with T-FILEIO, 64.8 s without). Run 1 was a slow runner, not FFmpeg: T-SYNLINE, which this change does not touch, took 28.5 s there against 18.7 s before and 18.2 s on run 2. The job stays far inside the 30-minute timeout. Run 2's FFmpeg licence flags: `--enable-gpl` (run as a child process only, D-025). Its T-FILEIO values are identical to run 1's.

## File I/O backend and T-FILEIO (card M2-06, D-026, 2026-11-30)

What exists: `notele-io` feature `file`: `FileInput` (decode any file GStreamer's software decoders handle whose decoded format is the house format) and `FileOutput` (v210 or ProRes 422 HQ in QuickTime), checking frame count, rate and colour tags at every boundary. `notele-tools eval fileio` (feature `fileio`) is T-FILEIO, registered at class `ci`. CI installs GStreamer (`--ci` set) and runs it in both jobs; the new `gst124` job runs it on `ubuntu-24.04` (GStreamer 1.24.2).

D-012 answered: **it reproduces on Ubuntu 24.04 and is now worked around.** The cause is gst-libav 1.24.1's `avdec_prores` with frame threading (its default) dropping the last frame when it drains at end of stream; the backend runs gst-libav decoders with slice threading. Before the workaround CI's `gst124` failed the D-012 test (run 46480342906, GStreamer ended before FFmpeg's 120 frames); with it, it passes (run 46483804115). Container measurements and the newer versions that do not drop the frame are in D-026.

| T-FILEIO case (frames) | CI `gst124`: Ubuntu 24.04.5, GStreamer 1.24.2, gst-libav 1.24.1, FFmpeg 6.1.1 (run 46483804115) | CI gate: `ubuntu-latest`, GStreamer 1.28.2, FFmpeg 8.0.1 (same run) | Developer, worker Mac, GStreamer 1.28.8, FFmpeg 9.0.2 |
|---|---|---|---|
| `gst_v210`, backend writes v210 (30) | PASS: 30 muxed, ffprobe 30, tv + bt709 x3, ffmpeg 30, backend 30, 0 mismatched | PASS, same values | PASS, same values |
| `gst_prores`, backend writes ProRes 422 HQ (120) | PASS: 120 muxed, ffprobe 120, tv + bt709 x3, ffmpeg 120, backend 120 (`avdec_prores`), 0 mismatched | PASS, same values | PASS, same values |
| `ffmpeg_prores`, FFmpeg CLI writes the D-012 input (600) | PASS: ffprobe 600, ffmpeg 600, backend 600, 0 mismatched; range tag absent (FFmpeg 6.1.1, recorded not judged) | PASS; range tag absent (FFmpeg 8.0.1) | PASS; range `tv` (FFmpeg 9.0.2) |
| `gst_transcode`, that file decoded and re-encoded by the backend, the spike's run E (600) | PASS: 600 muxed, ffprobe 600, tv + bt709 x3, ffmpeg 600, backend 600, 0 mismatched | PASS, same values | PASS, same values |
| `T-FILEIO` | pass, class `ci` | pass, class `ci` | not-run (class developer below `ci`); every value as CI |

"0 mismatched" means every decoded frame equals FFmpeg's decode of the same file byte for byte (for v210, equals the frames written). Backend unit tests: 14 of 14 on all three hosts (timestamps, house-format checks, v210 round trip bit-exact with the written `colr` atom checked, ProRes delivery, refusal of wrong formats, buffers and side data, the D-012 regression test). Times on the Mac, release build: v210 0.26 s, GStreamer ProRes 1.7 s, FFmpeg ProRes 7.3 s, transcode 9.1 s; the CI gate's T-FILEIO step (dev build, including its compile) adds about 2.5 min to the job.

Found on the way: `qtmux` writes the QuickTime colour atom without a range, so `ffprobe` read GStreamer-written files as range unknown; `FileOutput` now rewrites it to the `nclx` form with limited range (D-026). FFmpeg 8.0.1 dropped every colour tag of the old test input, which only CI caught.

Not proven here: playback through the backend at frame rate (M2 is offline; slice threading may decode slower than frame threading); files other than v210 and ProRes 422 HQ from `prores_ks` and `avenc_prores_ks`; rewriting the colour atom of a file with `moov` first (faststart), which `FileOutput` never writes and refuses; Linux on the target box (Phase 1 hardware). The shipped image's FFmpeg licence under gst-libav is open (THIRD_PARTY.md, Flagged).

## Colour keyer and presets (card M2-04)

What exists (docs/SPEC.md §10.2; docs/DECISIONS.md D-027 with its round-1 amendment):

- `notele-matte`: palette scoring and validation, the blend rule between touching colour groups (D-027 l), the 129 x 129 x 129 LUT with trilinear lookup, frame views for both SPEC §6.3 layouts with the one chroma rule, the CPU reference keyer (lookup, 3 x 3 median, 16-bit matte, `MatteStats` recount), the preset TOML loader (located errors; `group`, `blend`) and atomic writer, the per-camera, per-lighting versioned store, and the rectangle sampler (inner floor 8 codes = the LUT node spacing, D-027 g). No GPU API; `toml` parse-only behind private types.
- `notele-render::keyer`: `ColourKeyer` behind `notele_matte::MatteStage` (`keyer.rs`, `keyer.wgsl`): GPU LUT bake per preset revision (entries plus the blend pair list), per-pixel lookup for `Planar16` and `V210` frames, the median with packing and the footprint-masked `MatteStats` counters (workgroup-reduced atomics) in one submission.
- `notele-tools`: `matte sample` (`--group`), `matte preset show|blend|save|list`, `eval matte` (T-MATTE, registered at class `ci`, run by `scripts/ci-local.sh` on the reduced set's `SYN-OCCL` clip), `contact-sheet matte`; synthetic clips read natively with the hash check against `truth.jsonl`, other files through the FFmpeg CLI.
- `data/keyer/syn-p1.toml`: the committed synthetic preset, 38 include entries in four groups (turf, paint, endzone, logo), no exclude, six blends (663 entry pairs), authored only with `matte sample` and `matte preset blend` (the command list is below).
- Contact sheet: `docs/img/m2-04-matte-contact-sheet.png` (run 3; six frames over the three `SYN-OCCL` clips: picture | keyer matte | magenta stripe under the matte | error map, red = occluder painted, blue = field hole; from `eval matte ... --contact-sheet`, 1440 px wide, 256-colour PNG).

Measured on the worker host (Apple M4 Max, macOS 26.3, wgpu on Metal; **developer evidence**, 2026-11-30, release build unless stated). No number here is target evidence; CI (lavapipe) values come from the PR's CI run.

| Check | Limit | Value |
|---|---|---|
| GPU LUT bake vs CPU bake, max node difference (`keyer_lut_bake_matches_cpu`) | 1e-5 | 2.5e-7 (synthetic 6 + 2 entries, no blends, every node); 1.2e-6 (3 entries, 3 blend pairs, every node); **1.4e-6** (committed preset, 38 entries, 663 blend pairs, every 97th node: 22 131 nodes) |
| GPU bake time of the committed preset, Metal (rough) | — | **20.6 ms** (38 entries, 663 pairs); 1.7 ms before the blends; 2 to 4 ms for the test presets |
| GPU matte vs CPU reference, 1080p test picture, max per pixel of full scale (`keyer_layouts_agree_and_match_cpu_reference`) | 1e-3 | **1.5e-5** (182 of 2 073 600 pixels differ, each by one 16-bit step) |
| Planar16 vs V210 mattes of one picture | byte-identical | identical |
| GPU `MatteStats` counters vs CPU recount of the GPU matte (`keyer_stats_match_cpu_recount`) | exact | exact, with a footprint (145 229 px: 81 886 paintable, 6 152 uncertain) and without (520 320 px) |
| LUT trilinear vs exact score, 1e6 random colours inside the outer ellipsoids (reported, not gated; `cargo test -p notele-matte --release -- --ignored committed_preset_lut_error --nocapture`, 19 s) | — | committed preset (run 3): **max 0.137, mean 0.0055** (runs 1 and 2, floor 4 codes: max 0.40, mean 0.017; the floor of 8 codes = node spacing removed the worst of it; what remains sits at inner boundaries of 8-code ellipsoids between nodes); synthetic test preset (1e5 colours): max 0.086, mean 0.011 |
| Keyer GPU cost per 1080p frame, wall time of the keyer submission (lookup + median + stats, upload and readback excluded), Metal, **not a timing result** | — | unit test 0.9 to 1.1 ms; `eval matte` over 270 frames mean 1.02 ms, max 2.17 ms (docs/design/UI.md Q5 asked for this cost) |
| `cargo test -p notele-matte` | — | 25 passed, 1 ignored (the committed-preset LUT measurement below: its CPU bake of 663 blend pairs takes about a minute in a debug build, so it runs in release on demand) |
| `cargo test -p notele-render -- --ignored keyer` | — | 4 passed (Metal) |
| `cargo test -p notele-tools matte::` | — | 11 passed |

### T-MATTE on `SYN-OCCL` (full set, 3 clips, 270 frames, 461 534 325 footprint pixels)

Command: `cargo run -p notele-tools --release -- eval matte "$NOTELE_DATA/synth/SYN-P1/SYN-OCCL"` (about 12 s on the Mac). Integrity in every run: 0 hash mismatches, 0 missing or mis-sized files, 0 stats mismatches (the GPU counters equalled the CPU recount on every frame). Thresholds: `occluder_painted <= 0.005`, `field_holes <= 0.02` of footprint pixels. `occluder_px` (Σ m) = 12 000 197 (2.6 % of the footprint).

**Run 1** (the first 27 samples: lit, shadowed and penumbra turf, white paint lit and in the penumbra, end-zone fills, logo ring and diamond; sampler floor 4 codes; no blends):

| Clip | occluder_painted (of occluder) | field_holes (of field) | hard: pure occluder px painted / pure field px holes |
|---|---|---|---|
| ncaa-static-crown-s301 | 0.00302 (0.0963) | 0.02297 (0.0237) | 380 512 of 3 924 723 / 1 266 467 of 132 856 391 |
| nfhs-mixed-flat-s303 | 0.00236 (0.0816) | 0.03997 (0.0412) | 334 078 of 4 122 917 / 5 756 960 of 156 646 136 |
| nfl-pan-crown-s302 | 0.00123 (0.0664) | 0.06004 (0.0612) | 177 275 of 2 619 592 / 9 167 765 of 158 681 886 |
| **total** | **0.00216** (pass) | **0.04195** (**fail**) | 891 865 of 10 667 232 / 16 191 192 of 448 184 413 |

The error map showed the painted markings of the `nfl` clip keyed as foreground: its lines lie in full stadium shadow (Y' about 520), and the first sampling had only lit and penumbra paint (Y' 600 to 900); the lit turf of the `nfl` clip had not been sampled either. Eleven samples were added for those colours (fully shadowed paint in all three clips, more penumbra steps, lit `nfl` turf). That was the one sampling change.

**Run 2** (38 samples, floor 4 codes, no blends):

| Clip | occluder_painted (of occluder) | field_holes (of field) | hard: pure occluder px painted / pure field px holes | worst frame painted / holes |
|---|---|---|---|---|
| ncaa-static-crown-s301 | 0.00302 (0.0963) | 0.02198 (0.0227) | 380 588 of 3 924 723 / 1 117 506 of 132 856 391 | f89 0.00348 / f55 0.02234 |
| nfhs-mixed-flat-s303 | 0.00237 (0.0817) | 0.02423 (0.0250) | 334 078 of 4 122 917 / 3 113 557 of 156 646 136 | f62 0.00283 / f66 0.02846 |
| nfl-pan-crown-s302 | 0.00123 (0.0664) | 0.02762 (0.0281) | 177 275 of 2 619 592 / 3 757 772 of 158 681 886 | f0 0.00149 / f10 0.03162 |
| **total** | **0.00216** (pass) | **0.02475** (**fail**) | 891 941 of 10 667 232 / 7 988 835 of 448 184 413 | |

Run 2's `occluder_painted` by occluder colour: white 95 %, black 3 %, green 1 %, purple 1 %. Its remaining holes were thin outlines along every painted line and marking edge (4:2:2 chroma filtering and anti-aliasing mix paint and turf into colours that lay in neither taper), far lines of 1 to 2 px removed by the median, the darkened turf in each occluder's contact shadow, and the end-zone fills at a key of about 0.85 from their 4-code inner ellipsoids. The lead's round 1 named two of those as defects of the brief: the blend rule (D-027 l) and the 8-code sampler floor (D-027 g).

**Run 3, final** (the committed preset: the same 38 rectangles re-sampled with `--group` by class and the floor of 8 codes, then the six blends turf-turf, turf-paint, paint-paint, turf-endzone, paint-endzone, turf-logo; 663 entry pairs; nothing changed after this run; `eval-matte.json` next to the clips):

| Clip | occluder_painted (of occluder) | field_holes (of field) | hard: pure occluder px painted / pure field px holes | worst frame painted / holes | keyer ms mean / max |
|---|---|---|---|---|---|
| ncaa-static-crown-s301 | 0.00417 (0.1333) | 0.00589 (0.0061) | 493 313 of 3 924 723 / 5 426 of 132 856 391 | f88 0.00461 / f62 0.00602 | 0.99 / 1.97 |
| nfhs-mixed-flat-s303 | 0.00377 (0.1302) | 0.00166 (0.0017) | 425 895 of 4 122 917 / 72 958 of 156 646 136 | f49 0.00439 / f61 0.00181 | 1.03 / 2.17 |
| nfl-pan-crown-s302 | 0.00202 (0.1091) | 0.00104 (0.0011) | 231 139 of 2 619 592 / 27 318 of 158 681 886 | f8 0.00216 / f72 0.00120 | 1.04 / 1.84 |
| **total** | **0.00328** (limit 0.005: **pass**) | **0.00270** (limit 0.02: **pass**) | 1 150 347 of 10 667 232 / 105 702 of 448 184 413 | | 1.02 / 2.17 |

Run 3's `occluder_painted` by the colour of the nearest occluder body or head (of footprint pixels; share of `occluder_painted`): white 0.00232 (71 %), black 0.00027 (8 %), blue 0.00015 (5 %), green 0.00013 (4 %), orange 0.00010 (3 %), red 0.00010 (3 %), purple 0.00010 (3 %), yellow 0.00006 (2 %), skin tones 0.00004 together (1 %). The white bodies share the colour of the white paint: the known limitation of a colour keyer (SPEC §10.2, §15 row M2). The rest is mostly the bodies' anti-aliased edges, whose mixtures with turf now fall into the blended turf-paint and turf-turf regions; run 2 had none of that but far more holes.

What the error map of run 3 shows: the line and marking-edge holes of run 2 are gone; what remains as holes is a faint blue speckle on the darkest turf texture (dark patches between the sampled turf ellipsoids and the blend slabs), a thin rim of contact-shadow turf under each body, and the half-weight pixels at the bodies' own edges; what remains painted is the white bodies and a thin red rim on the other bodies.

Reduced CI clip (`synth suite --set ci --only SYN-OCCL`, `SYN-OCCL/nfhs-static-flat-s1301`, 3 frames, 8 occluders), the clip `scripts/ci-local.sh` runs, with the run-3 preset: footprint 3 819 204 px, `occluder_px` 55 701; **occluder_painted 0.00215 (pass), field_holes 0.00496 (pass)**; hard 6 828 of 50 825 pure occluder px painted, 16 970 of 3 758 638 pure field px holes; 82 % of the painted weight white bodies; 0 integrity failures; 0.2 s release, **1.4 s in a debug build** (the whole command 2.0 s), so it adds nothing noticeable to the CI set's time. The bake of the 663-pair preset on lavapipe (CI's CPU rasterizer) has not been timed here; the CI run's log shows it. On the Mac the report is `not-run` by class (developer below `ci`); the CI column is the PR's CI run.

### How the committed preset was made

Rectangles were chosen with the truth matte and the decoded frame (a scratch window finder listed rectangles of one colour class with no occluder weight; the preset holds only what `matte sample` computed from them). Every entry and blend, in order (`$NOTELE_DATA` is the data root; run from the checkout into a fresh file):

```sh
cargo run -q -p notele-tools --release -- matte sample --clip "$NOTELE_DATA/synth/SYN-P1/SYN-OCCL/ncaa-static-crown-s301" --frame 45 --rect 1760,716,120,80 --into include --group turf --preset data/keyer/syn-p1.toml --label "turf lit dark stripe" --name syn-p1 --camera synth --lighting day
cargo run -q -p notele-tools --release -- matte sample --clip "$NOTELE_DATA/synth/SYN-P1/SYN-OCCL/ncaa-static-crown-s301" --frame 45 --rect 916,912,120,80 --into include --group turf --preset data/keyer/syn-p1.toml --label "turf lit light stripe" --name syn-p1 --camera synth --lighting day
cargo run -q -p notele-tools --release -- matte sample --clip "$NOTELE_DATA/synth/SYN-P1/SYN-OCCL/ncaa-static-crown-s301" --frame 45 --rect 1060,840,200,120 --into include --group turf --preset data/keyer/syn-p1.toml --label "turf lit mid" --name syn-p1 --camera synth --lighting day
cargo run -q -p notele-tools --release -- matte sample --clip "$NOTELE_DATA/synth/SYN-P1/SYN-OCCL/ncaa-static-crown-s301" --frame 45 --rect 444,592,120,80 --into include --group turf --preset data/keyer/syn-p1.toml --label "turf lit" --name syn-p1 --camera synth --lighting day
cargo run -q -p notele-tools --release -- matte sample --clip "$NOTELE_DATA/synth/SYN-P1/SYN-OCCL/ncaa-static-crown-s301" --frame 45 --rect 244,224,160,40 --into include --group endzone --preset data/keyer/syn-p1.toml --label "end zone fill blue" --name syn-p1 --camera synth --lighting day
cargo run -q -p notele-tools --release -- matte sample --clip "$NOTELE_DATA/synth/SYN-P1/SYN-OCCL/ncaa-static-crown-s301" --frame 45 --rect 1476,864,16,6 --into include --group paint --preset data/keyer/syn-p1.toml --label "paint white lit" --name syn-p1 --camera synth --lighting day
cargo run -q -p notele-tools --release -- matte sample --clip "$NOTELE_DATA/synth/SYN-P1/SYN-OCCL/ncaa-static-crown-s301" --frame 45 --rect 748,716,16,6 --into include --group paint --preset data/keyer/syn-p1.toml --label "paint white lit 2" --name syn-p1 --camera synth --lighting day
cargo run -q -p notele-tools --release -- matte sample --clip "$NOTELE_DATA/synth/SYN-P1/SYN-OCCL/nfl-pan-crown-s302" --frame 45 --rect 980,760,120,80 --into include --group turf --preset data/keyer/syn-p1.toml --label "turf shadow dark" --name syn-p1 --camera synth --lighting day
cargo run -q -p notele-tools --release -- matte sample --clip "$NOTELE_DATA/synth/SYN-P1/SYN-OCCL/nfl-pan-crown-s302" --frame 45 --rect 1144,684,120,80 --into include --group turf --preset data/keyer/syn-p1.toml --label "turf shadow light" --name syn-p1 --camera synth --lighting day
cargo run -q -p notele-tools --release -- matte sample --clip "$NOTELE_DATA/synth/SYN-P1/SYN-OCCL/nfl-pan-crown-s302" --frame 80 --rect 1732,352,120,80 --into include --group turf --preset data/keyer/syn-p1.toml --label "turf penumbra" --name syn-p1 --camera synth --lighting day
cargo run -q -p notele-tools --release -- matte sample --clip "$NOTELE_DATA/synth/SYN-P1/SYN-OCCL/nfl-pan-crown-s302" --frame 45 --rect 0,108,100,30 --into include --group endzone --preset data/keyer/syn-p1.toml --label "end zone fill brown shadow" --name syn-p1 --camera synth --lighting day
cargo run -q -p notele-tools --release -- matte sample --clip "$NOTELE_DATA/synth/SYN-P1/SYN-OCCL/nfl-pan-crown-s302" --frame 45 --rect 988,144,16,6 --into include --group paint --preset data/keyer/syn-p1.toml --label "paint white shadow" --name syn-p1 --camera synth --lighting day
cargo run -q -p notele-tools --release -- matte sample --clip "$NOTELE_DATA/synth/SYN-P1/SYN-OCCL/nfl-pan-crown-s302" --frame 45 --rect 1072,156,16,6 --into include --group paint --preset data/keyer/syn-p1.toml --label "paint white penumbra" --name syn-p1 --camera synth --lighting day
cargo run -q -p notele-tools --release -- matte sample --clip "$NOTELE_DATA/synth/SYN-P1/SYN-OCCL/nfl-pan-crown-s302" --frame 45 --rect 1432,184,16,6 --into include --group paint --preset data/keyer/syn-p1.toml --label "paint white lit far" --name syn-p1 --camera synth --lighting day
cargo run -q -p notele-tools --release -- matte sample --clip "$NOTELE_DATA/synth/SYN-P1/SYN-OCCL/nfhs-mixed-flat-s303" --frame 45 --rect 352,848,120,80 --into include --group turf --preset data/keyer/syn-p1.toml --label "turf shadow" --name syn-p1 --camera synth --lighting day
cargo run -q -p notele-tools --release -- matte sample --clip "$NOTELE_DATA/synth/SYN-P1/SYN-OCCL/nfhs-mixed-flat-s303" --frame 45 --rect 368,944,120,80 --into include --group turf --preset data/keyer/syn-p1.toml --label "turf penumbra near" --name syn-p1 --camera synth --lighting day
cargo run -q -p notele-tools --release -- matte sample --clip "$NOTELE_DATA/synth/SYN-P1/SYN-OCCL/nfhs-mixed-flat-s303" --frame 45 --rect 1132,772,120,80 --into include --group turf --preset data/keyer/syn-p1.toml --label "turf lit" --name syn-p1 --camera synth --lighting day
cargo run -q -p notele-tools --release -- matte sample --clip "$NOTELE_DATA/synth/SYN-P1/SYN-OCCL/nfhs-mixed-flat-s303" --frame 45 --rect 1000,832,120,80 --into include --group turf --preset data/keyer/syn-p1.toml --label "turf lit bright" --name syn-p1 --camera synth --lighting day
cargo run -q -p notele-tools --release -- matte sample --clip "$NOTELE_DATA/synth/SYN-P1/SYN-OCCL/nfhs-mixed-flat-s303" --frame 10 --rect 1456,188,120,80 --into include --group turf --preset data/keyer/syn-p1.toml --label "turf shadow far" --name syn-p1 --camera synth --lighting day
cargo run -q -p notele-tools --release -- matte sample --clip "$NOTELE_DATA/synth/SYN-P1/SYN-OCCL/nfhs-mixed-flat-s303" --frame 10 --rect 1524,896,120,80 --into include --group turf --preset data/keyer/syn-p1.toml --label "turf lit near" --name syn-p1 --camera synth --lighting day
cargo run -q -p notele-tools --release -- matte sample --clip "$NOTELE_DATA/synth/SYN-P1/SYN-OCCL/nfhs-mixed-flat-s303" --frame 10 --rect 104,904,120,80 --into include --group turf --preset data/keyer/syn-p1.toml --label "turf penumbra dark" --name syn-p1 --camera synth --lighting day
cargo run -q -p notele-tools --release -- matte sample --clip "$NOTELE_DATA/synth/SYN-P1/SYN-OCCL/nfhs-mixed-flat-s303" --frame 10 --rect 888,792,120,80 --into include --group turf --preset data/keyer/syn-p1.toml --label "turf penumbra light" --name syn-p1 --camera synth --lighting day
cargo run -q -p notele-tools --release -- matte sample --clip "$NOTELE_DATA/synth/SYN-P1/SYN-OCCL/nfhs-mixed-flat-s303" --frame 45 --rect 1444,464,30,10 --into include --group logo --preset data/keyer/syn-p1.toml --label "logo ring yellow shadow" --name syn-p1 --camera synth --lighting day
cargo run -q -p notele-tools --release -- matte sample --clip "$NOTELE_DATA/synth/SYN-P1/SYN-OCCL/nfhs-mixed-flat-s303" --frame 45 --rect 1600,508,60,14 --into include --group logo --preset data/keyer/syn-p1.toml --label "logo diamond blue shadow" --name syn-p1 --camera synth --lighting day
cargo run -q -p notele-tools --release -- matte sample --clip "$NOTELE_DATA/synth/SYN-P1/SYN-OCCL/nfhs-mixed-flat-s303" --frame 10 --rect 364,900,16,6 --into include --group paint --preset data/keyer/syn-p1.toml --label "paint white shadow 2" --name syn-p1 --camera synth --lighting day
cargo run -q -p notele-tools --release -- matte sample --clip "$NOTELE_DATA/synth/SYN-P1/SYN-OCCL/nfhs-mixed-flat-s303" --frame 10 --rect 408,900,16,6 --into include --group paint --preset data/keyer/syn-p1.toml --label "paint white penumbra 2" --name syn-p1 --camera synth --lighting day
cargo run -q -p notele-tools --release -- matte sample --clip "$NOTELE_DATA/synth/SYN-P1/SYN-OCCL/nfhs-mixed-flat-s303" --frame 10 --rect 952,892,16,6 --into include --group paint --preset data/keyer/syn-p1.toml --label "paint white lit 3" --name syn-p1 --camera synth --lighting day
cargo run -q -p notele-tools --release -- matte sample --clip "$NOTELE_DATA/synth/SYN-P1/SYN-OCCL/nfl-pan-crown-s302" --frame 45 --rect 1364,812,8,6 --into include --group paint --preset data/keyer/syn-p1.toml --label "paint white full shadow near" --name syn-p1 --camera synth --lighting day
cargo run -q -p notele-tools --release -- matte sample --clip "$NOTELE_DATA/synth/SYN-P1/SYN-OCCL/nfl-pan-crown-s302" --frame 45 --rect 532,116,8,6 --into include --group paint --preset data/keyer/syn-p1.toml --label "paint white full shadow far" --name syn-p1 --camera synth --lighting day
cargo run -q -p notele-tools --release -- matte sample --clip "$NOTELE_DATA/synth/SYN-P1/SYN-OCCL/nfl-pan-crown-s302" --frame 45 --rect 944,148,8,6 --into include --group paint --preset data/keyer/syn-p1.toml --label "paint white penumbra dark" --name syn-p1 --camera synth --lighting day
cargo run -q -p notele-tools --release -- matte sample --clip "$NOTELE_DATA/synth/SYN-P1/SYN-OCCL/nfhs-mixed-flat-s303" --frame 45 --rect 208,904,8,6 --into include --group paint --preset data/keyer/syn-p1.toml --label "paint white full shadow 2" --name syn-p1 --camera synth --lighting day
cargo run -q -p notele-tools --release -- matte sample --clip "$NOTELE_DATA/synth/SYN-P1/SYN-OCCL/nfhs-mixed-flat-s303" --frame 45 --rect 172,964,8,6 --into include --group paint --preset data/keyer/syn-p1.toml --label "paint white penumbra 3" --name syn-p1 --camera synth --lighting day
cargo run -q -p notele-tools --release -- matte sample --clip "$NOTELE_DATA/synth/SYN-P1/SYN-OCCL/nfhs-mixed-flat-s303" --frame 45 --rect 244,968,8,6 --into include --group paint --preset data/keyer/syn-p1.toml --label "paint white penumbra 4" --name syn-p1 --camera synth --lighting day
cargo run -q -p notele-tools --release -- matte sample --clip "$NOTELE_DATA/synth/SYN-P1/SYN-OCCL/nfhs-mixed-flat-s303" --frame 10 --rect 396,844,8,6 --into include --group paint --preset data/keyer/syn-p1.toml --label "paint white full shadow 3" --name syn-p1 --camera synth --lighting day
cargo run -q -p notele-tools --release -- matte sample --clip "$NOTELE_DATA/synth/SYN-P1/SYN-OCCL/nfhs-mixed-flat-s303" --frame 10 --rect 436,876,8,6 --into include --group paint --preset data/keyer/syn-p1.toml --label "paint white penumbra 5" --name syn-p1 --camera synth --lighting day
cargo run -q -p notele-tools --release -- matte sample --clip "$NOTELE_DATA/synth/SYN-P1/SYN-OCCL/ncaa-static-crown-s301" --frame 45 --rect 344,632,8,6 --into include --group paint --preset data/keyer/syn-p1.toml --label "paint white under contact shadow" --name syn-p1 --camera synth --lighting day
cargo run -q -p notele-tools --release -- matte sample --clip "$NOTELE_DATA/synth/SYN-P1/SYN-OCCL/nfl-pan-crown-s302" --frame 80 --rect 1504,200,120,80 --into include --group turf --preset data/keyer/syn-p1.toml --label "turf lit far" --name syn-p1 --camera synth --lighting day
cargo run -q -p notele-tools --release -- matte sample --clip "$NOTELE_DATA/synth/SYN-P1/SYN-OCCL/nfl-pan-crown-s302" --frame 45 --rect 1752,236,120,80 --into include --group turf --preset data/keyer/syn-p1.toml --label "turf lit far 2" --name syn-p1 --camera synth --lighting day
cargo run -q -p notele-tools --release -- matte preset blend --preset data/keyer/syn-p1.toml turf turf
cargo run -q -p notele-tools --release -- matte preset blend --preset data/keyer/syn-p1.toml turf paint
cargo run -q -p notele-tools --release -- matte preset blend --preset data/keyer/syn-p1.toml paint paint
cargo run -q -p notele-tools --release -- matte preset blend --preset data/keyer/syn-p1.toml turf endzone
cargo run -q -p notele-tools --release -- matte preset blend --preset data/keyer/syn-p1.toml paint endzone
cargo run -q -p notele-tools --release -- matte preset blend --preset data/keyer/syn-p1.toml turf logo
```

### Prove commands (2026-11-30, this worktree, round 1)

| Command | Exit | Result |
|---|---|---|
| `cargo test -p notele-matte` | 0 | 25 passed, 1 ignored (run separately in release: `committed_preset_lut_error`, max 0.137, mean 0.0055) |
| `cargo test -p notele-render -- --ignored keyer` | 0 | 4 passed on Metal; values in the table above |
| `cargo test -p notele-tools matte::` | 0 | 11 passed |
| `cargo run -p notele-tools --release -- synth verify "$NOTELE_DATA/synth/SYN-P1/MANIFEST.json"` | 0 | 20 clips, 0 problems |
| `cargo run -p notele-tools --release -- eval matte "$NOTELE_DATA/synth/SYN-P1/SYN-OCCL"` | 0 | run 3 above: occluder_painted 0.00328 pass, field_holes 0.00270 pass, 0 integrity failures |
| `cargo run -p notele-tools --release -- contact-sheet matte --clips "$NOTELE_DATA/real" --out <scratch>/real.ppm` | 2 | `no clips under .../real (real footage arrives with card M2-01)`; nothing written |
| `bash scripts/check-hygiene.sh` | 0 | OK |
| `bash scripts/ci-local.sh` (after the final commit, logged to a file) | 0 | `ci-local: PASS`; `report verify` 10 reports, 0 problems; T-MATTE on the reduced `SYN-OCCL` clip as above; every process check `not-run` by class on the Mac (developer below `ci`, ACCEPTANCE §9) with no failing value; macOS warning that the run is not CI-equivalent (no lavapipe) |

### Pending

- **Real-frame contact sheet** (day, night, shadow) with `contact-sheet matte --clips "$NOTELE_DATA/real" --preset <file>` once M2-01 footage exists; today the command exits 2 with `no clips under`. Nothing real was fabricated.
- **Caleb's visual sign-off** on the real-frame contact sheet ("keeps players in front of the line", brief §7 M2).
- **Real-frame T-MATTE thresholds** (provisional 2 % / 5 %, ACCEPTANCE T-MATTE) with annotated occluder masks from M2-02.
- The CI (lavapipe) values of T-MATTE, the keyer tests and the 663-pair bake time on a CPU rasterizer come from the PR's CI run; none here.

## M2-02 annotation tool (card M2-02, D-028)

`notele-tools annotate` gives frames of a clip ground truth for `REAL-ANN` / `REAL-GATEOFF`: crossings and mark centres named by marking id, true line positions and occluder masks, in a one-page annotator served on the loopback interface (RUNBOOK §3). No config file: sport `ncaa` by default (a synthetic clip's own preset), eight evenly spaced frames, the file under `ann/` next to the nearest manifest. Format and snapping rules: D-028.

### Measured (developer evidence, Mac worker host, 2026-11-30)

- In-process, CI-gated (`cargo test -p notele-tools annotate::`, 30 tests): two rendered ncaa frames (flat and crown surfaces, seeds 11 and 12), simulated clicks 3 px off, every placed position written, read back and compared to the ground truth: 70 positions, max 0.296 px, RMS 0.055 px, p95 0.092 px (limit 0.5 px). Snap unit tests: line, crossing, T-junction and short-mark centre on rendered stripes within the analytic pixel-phase bound (0.086 px per line, plus 0.02 px noise; worst line seen 0.084 px). Review-round tests, each run against the code of the head it reviews and failing there because that code placed the bad point:
  - Round 1 (7f76fa5): a click between near-parallel stripes (placed 2.6 px onto the neighbour), a shade step beside a line (0.263 px), smeared paint (line and mark), a centre click off the mark ("moved 5.02 px"), a mark on uneven ground, a tiny mark. A stripe of the wrong width for the trace needs the two-sample line hint, which 7f76fa5 does not have.
  - Round 2 (4dfc682): a hash touching a large bright blob (placed 26.1 px off, "moved 25.80 px", 1241 px above half contrast); a hintless line click where a 3.4 px stripe crosses a 1.4 px line at 10 or 14 degrees with edges touching (placed 2.05 px off, on the thicker stripe); a second line sample on a parallel stripe of the same width 20 px away (accepted; now refused for running 7.1 degrees off the chord to the first sample).
  - Round 3 (e85596a), on the review's probe geometry (a 4 px line at 40 or 70 degrees, smeared 30 to 40 px sideways where the first click lands and sharp 220 px on, a crisp 2.6 to 5 px stripe crossing it): a hintless click there (placed 2.00 px off on the crisp stripe, every gate passing); the page's two clicks, first hintless then hinted by it (a trace kept with its first sample 2.00 px off); a second click hinted by an earlier sample on the crisp stripe 1.2 to 2.7 px off the line (placed). The third test also checks that an earlier sample 0.6 px off a clean stripe is refused, that a stripe stepping 6 px sideways (1.1 degrees off the chord) is refused, and that a curved line (2.4 px of sagitta over 300 px) is not.
- Release binary on every `SYN-P1` clip, every frame (`annotate simulate <clip> --frames 0-<n-1>`, n = lines in `truth.jsonl`, 3 px click error, through FFmpeg decode of `clip.mov`) at seeds 1 to 13, 21 and 42, at seed 77 with a 4 px click error and seed 2 with a 5 px click error, and at defaults (8 frames) at seeds 1, 5 and 9 (round 3 code). No placed position is over 0.5 px on any clip, seed or setting: largest 0.489 px (seed 7, a `sideline#1` crossing on `ncaa-mount-shift-crown-s404`), 0.472 px at seeds 1 to 3. With lone line samples kept and scored (`NOTELE_ANNOTATE_KEEP_LONE=1`, debug only: no sample is dropped for lack of a partner) every frame at seeds 1 to 3, the same holds: max 0.382/0.472/0.390 px over the set, and `nfhs-whip-flat-s203` 0.118/0.115/0.114 px (2.8 to 4.1 px at e85596a). Seeds 1 to 3 every frame and the defaults:

| Set / clip | Frames | Placed, seeds 1/2/3 | Max px, seeds 1/2/3 | Refused | Defaults max px, seeds 1/5/9 | Result |
|---|---|---|---|---|---|---|
| SYN-STATIC/ncaa-static-flat-s101 | 60 | 1765/1769/1764 | 0.134/0.147/0.242 | 37 % | 0.136/0.136/0.122 | PASS |
| SYN-STATIC/ncaa-static-crown-s102 | 60 | 2086/2081/2083 | 0.382/0.472/0.381 | 23 % | 0.273/0.221/0.226 | PASS |
| SYN-STATIC/nfl-static-crown-s103 | 60 | 1794/1793/1794 | 0.347/0.347/0.348 | 17 % | 0.342/0.342/0.342 | PASS |
| SYN-STATIC/nfhs-static-flat-s104 | 60 | 1074/1077/1077 | 0.020/0.021/0.020 | 28 % | 0.019/0.019/0.019 | PASS |
| SYN-OCCL/ncaa-static-crown-s301 | 90 | 2177/2185/2202 | 0.325/0.329/0.329 | 38-39 % | 0.314/0.301/0.303 | PASS |
| SYN-OCCL/nfl-pan-crown-s302 | 90 | 1728/1722/1739 | 0.374/0.363/0.376 | 47 % | 0.374/0.353/0.374 | PASS |
| SYN-OCCL/nfhs-mixed-flat-s303 | 90 | 1550/1524/1503 | 0.177/0.145/0.138 | 52-53 % | 0.143/0.143/0.141 | PASS |
| SYN-MOTION/ncaa-pan-crown-s201 | 90 | 2930/2910/2931 | 0.360/0.371/0.361 | 32-33 % | 0.282/0.279/0.284 | PASS |
| SYN-MOTION/nfl-zoom-crown-s202 | 90 | 1302/1304/1301 | 0.256/0.254/0.254 | 44 % | 0.256/0.256/0.254 | PASS |
| SYN-MOTION/nfhs-whip-flat-s203 | 90 | 947/950/958 | 0.118/0.115/0.114 | 64 % | 0.060/0.060/0.054 | PASS |
| SYN-MOTION/ncaa-mixed-crown-s204 | 90 | 2076/2096/2086 | 0.261/0.163/0.247 | 51-52 % | 0.130/0.231/0.146 | PASS |
| SYN-MOTION/nfl-pan-flat-s205 | 90 | 74/73/75 | 0.289/0.289/0.289 | 97 % | 0.289/0.289/0.289 | PASS |
| SYN-GATEOFF/ncaa-crowd-crown-s401 | 60 | 0 | | | | nothing to place (by design) |
| SYN-GATEOFF/ncaa-tight-no-marking-crown-s402 | 60 | 0 | | | | nothing to place (by design) |
| SYN-GATEOFF/nfl-whip-crown-s403 | 90 | 1475/1465/1475 | 0.246/0.244/0.215 | 54-55 % | 0.184/0.184/0.164 | PASS |
| SYN-GATEOFF/ncaa-mount-shift-crown-s404 | 90 | 3295/3274/3283 | 0.376/0.336/0.390 | 17 % | 0.336/0.306/0.306 | PASS |
| SYN-GATEOFF/nfhs-extender-flat-s405 | 90 | 1619/1612/1624 | 0.038/0.038/0.038 | 40 % | 0.035/0.036/0.035 | PASS |
| SYN-AMBIG/ncaa-tight-repeated-only-crown-s501 | 60 | 180/180/180 | 0.008/0.009/0.008 | 70 % | 0.007/0.008/0.008 | PASS |
| SYN-AMBIG/nfl-tight-repeated-only-crown-s502 | 60 | 180/177/178 | 0.010/0.011/0.010 | 0-2 % | 0.009/0.008/0.009 | PASS |
| SYN-AMBIG/nfhs-tight-repeated-only-flat-s503 | 60 | 180/180/180 | 0.011/0.010/0.011 | 25 % | 0.007/0.010/0.008 | PASS |

"Refused" is the share of simulated clicks with nothing placed, every frame at seeds 1 to 3: the snap refused, or the line's other samples were refused and its lone sample was dropped (a line needs two samples that agree, D-028). Over the whole set it is 43 % (42 % before review round 3, 40 % before round 2). `simulate` passes on accuracy (0.5 px on every placed position) plus at least 10 placed positions. The commonest refusals: no whole mark or no stripe pair under the click (the simulated click lands on a mark cut by the window or an occluder), marks on uneven ground or touching other paint, smeared stripes and soft-edged marks (motion blur; whip and pan frames), and junctions. The fixes for review round 2 added, every frame at seeds 1 to 3: 785 lone samples dropped, about 1150 clicks where the paint at the click is not one clean stripe, 119 with other paint within reach, 105 with another stripe within reach, 27 marks that are not one bar, and 19 more width mismatches. The fixes for review round 3 add, every frame at seeds 1 to 3: about 830 second samples where the line cannot be followed to the earlier sample (most often a crossing marking or an occluder over more than 64 px between them), 53 clicks with smeared paint across the stripe, 35 earlier samples with no stripe running the new one's way, 7 earlier samples over 0.5 px across from the followed line, and 1 direction mismatch at the earlier sample.

What the first review round (PR #15 at 7f76fa5) found and what changed:

- `ncaa-mixed-crown-s204` is a sharp clip (0.3–0.4 px of blur), not a motion-blur one as this table first said. Its 3.0–3.5 px errors were line snaps that took a near-parallel outline beside a yard line; they are now refused (paint beside the line, or a width unlike the traced line's). Its `goal_line#1` bias (0.5–0.7 px, one side) came from the contrast-weighted centroid next to end-zone paint; cross-sections now use the half-maximum edge midpoint. Its far-tick errors (about 1.3 px) were marks too small to centre; marks under 8 px above half contrast are refused.
- Blurred frames (`nfhs-whip-flat-s203`, `nfl-whip-crown-s403`, `nfl-pan-flat-s205`) placed points 1.3–4 px off. Snaps now measure the paint's 20–80 % edge rise and refuse smeared stripes and soft-edged marks; a centre click must be within 2.5 px of the mark.
- `nfl-static-crown-s103` `hash_near#10.0` (0.52 px) was not perspective bias: the hash sits on the 10-yard line's paint, and it is now refused (mark touching other paint or uneven ground). Perspective bias of a short mark's centroid stays under about 0.1 px on SYN-P1.
- `ncaa-mount-shift-crown-s404` crossings near T-junctions reached 0.52 px on some seeds: the cross-sections next to the crossing see the other stripe's paint. A crossing now refits each line without those cross-sections (0.336 px max after).

What the second review round (PR #15 at 4dfc682, every frame at seeds 1 to 3 and defaults at seed 9: 48 placed positions over 0.5 px) found and what changed:

- `nfhs-mixed-flat-s303` `hash_far#5`, frames 53 to 58, 10.7 to 21.7 px off: the hash's paint had joined other paint, and the centroid of the whole (up to 174 px long) passed every gate. A centre may now be at most 4 px from the click, whatever the mark's size, and the mark must be one straight bar: its pixels above half contrast must fill at least 75 % of the bar its second moments describe.
- First (hintless) line samples, 1 to 4 px off: `ncaa-mixed-crown-s204` `yard_line#17` (a 3.4 px outline converging with the 1.3 px yard line at the click), `ncaa-pan-crown-s201` seed 9 `yard_line#3` (merged with a painted box side; at the click the paint is 14 px wide), `nfhs-whip-flat-s203` frames 43 to 75. A line click is now refused when the paint at the click is not one clean stripe of the fitted width centred on the line, when another stripe at any angle is within its reach of the click, or when other paint above half contrast lies within reach of the click off the stripe. These do not catch the s203 cases: there the click lands on a crisp stripe of the line's width whose centre is 1 to 4 px from where the truth puts the line, during the whip (not explained; the generator has no rolling shutter), and where other paint overlaps the line under a click no single click can tell them apart either. So a line now needs two samples that agree: the second click is hinted by the first and checked against it for width and for direction (within 4 degrees of the chord), and a lone sample is not saved. On s203 the second sample runs off the first's direction and the lone first is dropped. The page hints from the first sample on (it hinted only from the second), and saves a line once it has two samples.

What the third review round (PR #15 at e85596a) found and what changed:

- The s203 cause (found by the review): during the whip the yard line is smeared about 44 px sideways into a faint band, and a near-horizontal stripe crossing it stays crisp (the blur runs along it). A hintless click on the yard line snapped to the crisp stripe: the right width, a sharp edge, and the smeared yard line too weak for the junction check. Kept out of the file only because the line's other samples were refused too. A line click is now refused when faint or smeared paint crosses the stripe at the click: the ground beside the stripe near the click is brighter than the same ground 32 to 64 px along it by more than 8 % of the stripe's contrast. On SYN-P1 (seed 1, every frame, lone samples kept) the clicks placed within 0.5 px reach 0.045 at the 99th percentile and 0.135 at most (10 of about 20 500 are over 8 % and are now refused); the six s203 clicks that took the crisp stripe (1.1 to 2.8 px off) reach 0.14 to 0.38.
- The two-sample check was one-sided and coarse (only the new stripe's direction against the chord, at 4 degrees: 7 to 14 px of slack at 100 to 200 px spacing; the review's probe kept a trace with a sample 2.8 px off). Each earlier sample is now checked from its own side too: a sharp stripe running the new one's way must pass through it within 0.3 px of its centre, and both stripes must run within 4 degrees of the chord. Then the stripe is followed from the new sample to the earlier one, cross-section by cross-section, predicting its course from the last 96 px of centres as a quadratic, so a crowned field's or a lens's bend is followed rather than allowed for; the earlier sample must lie within 0.5 px of the followed centre line. On the true lines of SYN-P1 the bend between two samples reaches 35 px over chords of 800 px or more (a crowned field in a pan), so a straight-chord offset test at sub-pixel scale would refuse good traces; on placed traces the followed offset is 0.02 px median, 0.13 px at the 99th percentile, 0.17 px at most.

- UI (developer evidence, first review round): the page served for `ncaa-static-flat-s101` in a browser; a crossing and three line samples placed with the page's own click path, saved, `annotate check --clip` against the ground truth: 4 positions, max 0.087 px; reloading the page resumed the saved file. A refused snap shows its reason and "Nothing placed." on the page.

### What M2-02 does not prove

- No real footage has been annotated yet (`testdata/real/` has no clips; M2-01 records them). Accuracy on real paint (worn lines, compression, other line colours) is unmeasured, and every snap threshold (edge rise, width tolerance, ground evenness, ambiguity ratios) is tuned on SYN-P1 only; retune them on real paint.
- No placed position over 0.5 px is shown on synthetic paint only, over 15 seeds of simulated clicks on every frame. On real frames the annotator still checks the "moved" figure the page shows. Two samples of a line that agree can still both be wrong if both clicks land on the same wrong stripe and it runs clear between them.
- The largest error left is 0.489 px (a crossing on `ncaa-mount-shift-crown-s404`, seed 7), close to the limit; crossings there run 0.3 to 0.49 px over many seeds, not attributed.
- The new thresholds (smeared paint across 8 %, earlier sample on its stripe 0.3 px, followed offset 0.5 px, follow gap 64 px) are tuned on SYN-P1 only. Following needs the line to run clear between the two samples except for gaps of up to 64 px, so on real frames with players over the line the samples must be placed closer together.
- Coverage: the refusals cost coverage, from 0 % to 97 % of simulated clicks per clip (most on blurred and cluttered frames; 43 % over the set). A human can zoom, click elsewhere, pick a sharper frame (`--frames`) or place by hand; hand-placed points carry `snapped: false`.
- The round-3 page change (hint from the first sample, one-sample lines held back on save) was not clicked in a browser: the page script passes `node --check`, and the server side was driven over HTTP (a first-sample-hinted second snap placed; a one-sample line refused on save with the two-sample message; the two-sample save checked at 0.028 px).

## M2-01 NDI recorder and real-footage intake (card M2-01, D-029)

`notele-tools record-ndi` (build with `--features ndi`) lists NDI® senders or takes one by name or address, records a clean 1080p59.94 clip as ProRes 422 HQ 10-bit (8-bit NDI widened `c10 = c8 * 4`), refuses every other format and any lost or repeated frame, checks what it wrote with T-FILEIO's own checks, and prints the `SHA256SUMS` line and a manifest row. `scripts/check-testdata.sh` checks `testdata/real/MANIFEST.md` and `SHA256SUMS`, and the clips on a machine that has them. How to record: RUNBOOK §3, "Recording a clip from an NDI source". NDI® is a registered trademark of Vizrt NDI AB (<https://ndi.video/>).

### Measured (developer evidence, Mac worker host, 2026-11-30)

The worker host has GStreamer 1.28.8 with the NDI plugin (gst-plugin-ndi 0.15.4, MPL-2.0) and **no NDI runtime and no NDI sender**, so everything below runs on GStreamer test sources or proves the unavailable path.

- `cargo test -p notele-io --features ndi ndi::`: 10 passed. Widening is `c * 4` for every 8-bit code with the plane order kept, 16/128/235/240 map to 64/512/940/960, short or odd buffers are refused; the format judge accepts only 1920x1080, 60000/1001, progressive, 4:2:2, BT.709 limited; a `videotestsrc` UYVY source is widened sample for sample, 10-bit 4:2:2 passes unchanged, other formats come back `WrongFormat` (not converted); a lost frame shows as a sequence jump; without the runtime, `availability()` says so.
- `cargo test -p notele-tools --features ndi record_ndi`: 4 passed. Argument forms (including `--clock` and bad values); refusals at 50 and 60 fps, 1280x720, BGRA, 2 frames lost (`identity drop-probability`), a source that stops early, and `.mov` names with spaces or other characters, each leaving no file behind; `record-ndi` without the runtime exits with `NDI unavailable: `; a 24-frame widened ProRes clip passes T-FILEIO (`yuv422p10le`, `60000/1001`, tv / bt709 x3, progressive, FFmpeg and GStreamer decode 24 frames, 0 mismatched).
- End to end, release build: `record-ndi --test-source 'videotestsrc pattern=ball ! video/x-raw,format=UYVY,width=1920,height=1080,framerate=60000/1001,interlace-mode=progressive' --out <scratch>/footage/cam1-wide-001.mov --seconds 10` wrote 599 frames, T-FILEIO line all clean, 2.3 s (the test source is not live). Its printed row, with the `<...>` columns filled in, and its `SHA256SUMS` line, in a scratch manifest: `check-testdata.sh --footage <scratch>/footage` PASS (checksum, ProRes HQ, 1920x1080, 60000/1001, 599 frames); with the manifest's frame count changed to 600, FAIL naming the clip.
- `record-ndi --list` and `record-ndi --source ...`: exit 2, `NDI unavailable: the NDI runtime (libndi) could not be loaded: ...`. With GStreamer's plugin path pointed at an empty directory: exit 2, `NDI unavailable: GStreamer's NDI plugin ... is not installed`.
- `scripts/check-testdata.sh --self-test`: 17 fixtures (clean, empty set, corrupt clip, unlisted clip, listed-but-absent with and without `--require-footage`, a checksum or row missing on either side, bad lighting, bad source, unfilled placeholder, a camera named like a place, a malformed checksum line, a duplicate, a wrong header, a leftover `.recording`, a bad file name), all as expected. On the tracked manifest (no clips): PASS.
- `scripts/ci-local.sh --require-ffmpeg --require-gstreamer`: PASS (it now runs the manifest check in step 1, and the NDI tests and the `--list` check in step 5).

### Pending

- **The live recording test, pending Caleb's NDI source.** Needs Caleb to install the NDI runtime on the recording machine (accepting NDI's licence, THIRD_PARTY.md) and a 1080p59.94 sender on the network. Then: `record-ndi --list` shows it, `record-ndi --source '<name>' --out "$NOTELE_DATA/real/cam1-<shot>-001.mov" --seconds 60` passes, the manifest row names the source `NDI, 8-bit`, `check-testdata.sh` passes with the clip present. Until then discovery, the NDI receive path, the plugin's caps from a real sender (colour, rate as sent), timecode continuity over a real network and whether this Mac keeps up at real time are unproven.
- The gate footage list (Open questions Q2) and Caleb's clips are not part of this card's PR; their manifest rows arrive with the clips.
- When the first real clips land: retune the M2-02 snap thresholds on real paint and say so here (M2-02 above); pick sharp frames for annotation (`--frames`); run the real-frame T-MATTE contact sheet (`contact-sheet matte --clips "$NOTELE_DATA/real"`, M2-04 above).

## Basketball re-plan (2026-12-01, docs only; D-030, D-031, D-032)

Caleb's decision (2026-11-30): basketball is the real-footage sport and the first graphic is a static floor logo under the players; football stays in the plan with its real-footage work next season (M2-16). This PR changes docs only, no code:

- docs/DECISIONS.md: D-030 (the decision), D-031 (shared-type and plan changes: arcs, sport parameters and presets, image-filled areas, graphics files, a per-sport wrong-graphic limit, the fixed pose for a locked camera, a polarity-free verifier, flat courts unless measured, the floor-plate key, manifest lighting `indoor`), D-032 (the US 11,979,620 design-around and the basketball training-data rule).
- docs/SPEC.md: §1, §4.2, §4.8, §6.2, §7.4, new §7.6 (fixed pose, stillness check), §8.1 to §8.4, §9.1 to §9.4, new §9.5 (graphics files), new §10.4 (floor-plate key), §11.2, §11.3, §18, §19, §20.
- docs/PLAN.md: M2 re-planned around the court (M2-01, -02, -04, -06 done; M2-03, -05, -07 re-pointed; new M2-08 to M2-16), first-use cards M3-07, M4-12, M5-10, M6-06, re-wired edges, the graph, the M2 crate gate, the first-use path with what it cuts, the licence gate's basketball entries, Q13 to Q17.
- docs/ACCEPTANCE.md: new §10 (court datasets, the 3 in wrong-graphic proposal with its reasoning, court variants of the tests, new T-LOGO and T-STILL) and index rows.
- docs/RESEARCH.md: new §7, the court research restated in our own words (dimensions per rule book, floor-logo rules, keying prior art and patents, datasets).
- docs/RUNBOOK.md: "Shooting court footage".

Moved by this re-plan: M2-04's pending real-frame contact sheet, real-frame T-MATTE and Caleb's sign-off (above) now happen on court clips in M2-15. The M2-02 snap thresholds are retuned on real court paint in M2-13b (D-042). *(Re-pointed 2026-12-16, D-053: M2-13b did not retune them; see "The first court delivery is final for first use".)*

Needs Caleb: Q13 (court limit, proposal 3 in), Q14 (first-use court, camera and NDI path), Q15 (the logo and his clearance to air it), Q16 (approve the re-plan and open M2-05 and M2-08), Q17 (counsel on US 11,979,620 before a logo airs outside a test).

### Court footage: shot list

For Caleb's session tonight (2026-12-01) and any later court session. **For the first venue the list is closed:** its first delivery (2026-12-16) is final for first use and nothing is asked for again (D-053); the list stays as general guidance for other venues. How to shoot (exposure, LED flicker, locks, extender, stepped zoom, empty court first, labels) is in docs/RUNBOOK.md, "Shooting court footage". One locked camera on the high side is the first-use camera (Q14); a second position is a bonus. Every item 1080p59.94, clean, one file each.

| # | Item | Length | Camera | What it feeds |
|---|---|---|---|---|
| 1 | Empty court, locked wide (whole court or as wide as the lens goes), lights at game level | 60 s | locked | floor plates, stillness reference, calibration, keyer preset (M2-03, M2-15, M3-07) |
| 2 | Empty court, locked medium (half court) and locked tight (one lane or the centre circle) | 30 s each | locked | as 1, per zoom position |
| 3 | Zoom sweep wide to tight to wide, about 6 steps each way, 2 s hold per step, **without extender**; head locked, only the zoom moves; both passes in one file (calibration takes one sweep file per optic, D-047) | 2 passes, about 60 s | locked head, zoom moves | lens profile across the zoom range (M2-03) |
| 4 | Same sweep **with extender** | 2 passes, about 60 s | locked head, zoom moves | lens profile with extender (M2-03) |
| 5 | Locked wide, medium and tight with play or people walking across lines, the centre circle, the lanes and the logo regions (the NCAA commercial-logo boxes: about 8.5 ft from the division line and 4.5 ft from the sideline, one per half) | 2 to 5 min each | locked | matte on hardwood, occlusion over painted areas, reflections, jerseys against paint (M2-13b, M2-15) |
| 6 | Slow pans end to end at wide and medium | 2 x 60 s | moving | annotation variety, tracking later (M3) |
| 7 | Whip pans away and back | 30 s | moving | gate-off and re-acquire (`REAL-GATEOFF-BB`, M3) |
| 8 | Crowd and bench shots, and tight shots with no lines | 60 s | either | gate-off (`REAL-GATEOFF-BB`) |
| 9 | On a locked wide: one deliberate light tap on the head, then a small zoom nudge, then back; labelled | 60 s | locked, then disturbed | stillness check and T-STILL on real pictures (M3-07) |
| 10 | If the lights change during the session (warm-up level vs game level, scoreboard or ribbon boards reflecting on the floor) | 30 s per state | locked wide | keyer presets per light (M2-15) |

Also useful, not footage: the court's rule set and length if known (Q4), the camera, lens and extender model (Q3), and whether the head or lens gives encoder data. Nothing that names the venue goes into git.

## IPC crate (card M4-01, D-033)

`notele-ipc` carries the transport of SPEC §13: frame ring, layer ring, status blocks, framed messages and the pinned wire format, each object and message tagged with `PROTOCOL_VERSION`. `unsafe` lives in `crates/ipc/src/sys.rs` only. Messages run over non-blocking Unix stream sockets with explicit framing instead of `SOCK_SEQPACKET`, which macOS does not have (SPEC §13 now says so).

After review round 1: delivery is per message kind (D-033 amendment). The §13.3 channels stay newest-wins; video-core requests and replies (§13.4) and unknown kinds are ordered and lossless, at most 32 queued, and past that `send` refuses with `Error::Full` instead of dropping. `recv` reads at most 1 MiB per call, and `Listener::bind` never removes a file that is not a socket.

### T-IPC measured (developer evidence, Mac worker host, 2026-12-01; CI evidence comes from the GitHub run)

| Check | Value |
|---|---|
| Frame ring, 3 s at full writer speed, two readers on the newest and oldest slots | 222,000 frames written, 37,535 copies accepted, 211,182 torn copies detected and discarded, **0 torn copies accepted** |
| Writer publish time (1920 x 64 Planar16 strip), alone / with a reader stalled 2 s inside a slot | p50 8.1 / 8.1 µs, p99 10.5 / 10.4 µs, max 36 / 139 µs; 20,000 frames published during the stall; the stalled copy was discarded |
| Layer ring, 3 s, render committing every 20 µs (800 times real time), video core reading | 148,555 layers committed, 36,344 applied, 53,492 torn layers detected, **0 torn layers applied** |
| Message sender, 100,000 sends to a peer that never reads | queue at most 4 messages, p99 0.4 µs, max 20 µs, 99,993 superseded |
| Render process killed inside a layer slot | that frame reads busy (output clean); the next render's layer is used |
| Ring of another protocol version | refused |

These say that no producer waits for a consumer; they are not target timings (the target machine, Linux with an NVIDIA GPU, was not available to this card).

Not built here (D-033 e): the payload encodings of `SceneSnapshot`, `PoseEstimate`, `GateThresholds`, `KeyerPreset`, gate states and `GraphicConfidence`; each lands with the card that first sends it (M4-03, M4-04, M5-10).

## Offline compositor and tile layer (card M2-05, D-034)

What exists (docs/SPEC.md §11.2, §11.3; docs/DECISIONS.md D-034):

- `notele-render::draw`: the cover pass writes a second target (`tau x alpha`, `under x alpha`); `encode()` records the draw into a caller's encoder so the compositor's passes follow it in one submission; `read_layer()` returns `Layer { rgba, aux }`.
- `notele-render::compositor`: `layer` (the 96 x 72 tile layer as exact integers, the packed word layout shared with the shader, `TILE_BYTES = 82 944`), `gpu` + `compositor.wgsl` (three compute passes: per-pixel terms with matte x gain and texture-through, slot assignment, chroma filter and packing; two-step readback with `Readback` timing), `reference` (the `f64` CPU build of the same layer from the drawn layer, matte and frame), `mix` (`mix_planar16`, `mix_v210` in place, `mix_reference`, `pass_check` = T-PASS). `frame_fetch.wgsl` is the keyer's frame fetch, now shared.
- `notele-tools composite`: a line across the field through the picture centre (first-down-line stand-in; colour, opacity, texture-through, width) and optionally the clip's stripe markings, under the keyer's matte, on every frame of a synthetic clip; **both** layouts mixed and compared every frame; the named layout written as v210 QuickTime; the CPU reference every `--reference-every` frames; T-PASS report (registered at class `ci`, run by `scripts/ci-local.sh` on the reduced set's `SYN-OCCL` clip with `--markings`); `--contact-sheet`.
- Contact sheet: `docs/img/m2-05-compositor-contact-sheet.png` (synthetic `nfl-pan-crown-s302`, six frames: input | composited | layer alpha; the yellow line passes under the occluders, the alpha shows the matte's holes; 1080 px wide). The court contact sheet the card asks for waits for court footage (M2-07/M2-15).

Measured on the worker host (Apple M4 Max, macOS 26.3, wgpu on Metal; **developer evidence**, 2026-12-03, release build). No number here is target evidence; CI (lavapipe) values come from the PR's CI run. The compute passes read the frame from the same buffer the keyer uses, so the layer cost below includes no upload.

| Check | Limit | Value |
|---|---|---|
| `mix_planar16` and `mix_v210` vs `mix_reference`, random layers (4 x 384 x 216, 3 to 4 tiles each, 20 to 100 % fill, chroma different at every pixel) | bit-exact | identical, both layouts; T-PASS holds |
| v210 padding bits (both set before the mix) | untouched | untouched |
| Chroma differs across a 4:2:2 pair (blue/red alternate, full alpha): site `P_Cb` | `2 A (Cb_red - 512) + 2 A (Cb_blue - 512)` at 1/16 code, not `A_c (Cb_blue - 512)` | exact; both mixers agree; mixed Cb within 1 code of the mean |
| Soft edge ending on a tile column edge (alpha only at x = 95): tile 1 stored, its site 0 `A_c` = that alpha, both layouts' mixes equal, T-PASS on both | required | holds (`soft_edge_ending_on_a_tile_boundary_activates_the_next_tile`) |
| The same on the GPU build path (review F-1): a hand-made layer uploaded into the renderer's textures (`write_layer`) with alpha only in column 95 of tile (0, 0), column 191 of tile (1, 1) and the raster's last column (288 x 144, 3 x 2 tiles), both frame layouts: 5 tiles stored, the two spilled-into tiles have zero alpha and site 0 `A_c` = the spilling pixel's alpha, slot table equals `build_reference`'s, layer within 1 LSB, mix within 1 code, T-PASS on both layouts (`gpu_tile_edge_spill_activates_the_next_tile`) | required; must fail with the `t + 1u` mark removed from `compositor.wgsl` | holds; with the mark removed the test fails (3 tiles stored, not 5), the other 15 compositor tests still pass |
| GPU layer vs CPU reference, 1080p, two stripes (one with texture-through 0.6) + a half-opaque `OverAll` area, matte with a 200 x 200 hole, gain 0.9 (`gpu_layer_matches_cpu_reference_and_reports_readback`) | same tiles; alpha within 1 LSB; mixed samples within 1 code | 30 tiles both; **max alpha diff 1 / 65535**; 722 of 4 147 200 samples differ by 1 code (163 Y', 559 Cb, 0 Cr), **max 1 code**; the matte hole leaves alpha 0 under the player |
| same, no matte, V210 frame upload, gain 1 | as above | 34 tiles both; max alpha diff 0; 1 sample off by 1 code |
| Layer readback, 30 tiles (2 488 320 bytes), Metal, **not a timing result** | §5.3 budget checked again in M4-06 | gpu (draw + 3 passes to idle) 1.5 to 2.4 ms; slot table 0.18 ms; tiles 0.28 to 0.87 ms |
| `cargo test -p notele-render` | — | 27 passed, 14 ignored (GPU); `-- --include-ignored`: 41 passed (Metal) |
| `cargo test -p notele-tools composite::` | — | 3 passed |

### T-PASS on `SYN-OCCL` (full set, 3 clips, 270 frames, 1 119 744 000 samples per layout; `composite ... --markings`, V210 written)

Every frame: both layouts mixed, compared with each other and checked against the layer; the CPU reference on frames 0, 15, 30, 45, 60, 75 (6 per clip).

| Clip | changed samples | under zero alpha / outside tiles / illegal / V210 vs Planar16 / padding | reference: tile mismatches / alpha max diff / mix max diff (samples off by one) | tiles mean / max | layer readback ms mean / max (tiles step) | wall |
|---|---|---|---|---|---|---|
| ncaa-static-crown-s301 | 15 807 509 | 0 / 0 / 0 / 0 / 0 | 0 / 1 / 1 code (2) | 193.8 / 194 | 1.06 / 2.65 (0.69 / 2.45) | 7.5 s |
| nfl-pan-crown-s302 (line only, the contact sheet) | 3 981 714 | 0 / 0 / 0 / 0 / 0 | 0 / 1 / 0 code (0) | 26.1 / 28 | 0.85 / 1.79 (0.57 / 1.21) | 5.4 s |
| nfhs-mixed-flat-s303 | 14 238 583 | 0 / 0 / 0 / 0 / 0 | 0 / 1 / 1 code (5) | 153.5 / 169 | 1.48 / 2.41 (0.85 / 2.08) | 5.8 s |
| reduced set `nfhs-static-flat-s1301` (3 frames; the CI case), also `--layout planar16 --texture-through 1.0 --opacity 0.7` and `--no-matte --gain 0.5 --width-m 1.0` | 384 780 / 83 378 / 255 094 | 0 everywhere | 0 / 1 / 0 (0); 0 / 1 / 0; 0 / 0 / 0 | 141 / 20 / 24 | 1.5 / 0.74 / 1.57 | 0.2 to 0.4 s |

The CI hook (`scripts/ci-local.sh`) passes `--reference-every 1`, so every one of the reduced clip's 3 frames is checked against the CPU reference (review F-2; about 1 s). Control with the GPU spill mark removed from `compositor.wgsl`, `--frames 3 --reference-every 1`: tile mismatches 3 on `ncaa-static-crown-s301`, 5 on `nfhs-mixed-flat-s303`, **0 on `nfl-pan-crown-s302` and 0 on the reduced `nfhs-static-flat-s1301`** (their first 3 frames have no drawn pixel in a tile's last column whose neighbour is otherwise empty). So the data hook is a broader check, not the gate for that defect; the gate is the GPU unit test above, which CI runs on lavapipe.

Output files: `ffprobe` reports v210, 1920 x 1080, yuv422p10le, 60000/1001, bt709 primaries, transfer and matrix, 90 frames (`nfl-pan-crown-s302.mov`); not a T-FILEIO run (that is the GStreamer backend's test).

Not proven here: anything on the Linux target or on lavapipe (the PR's CI run gives the `ci` class); the §5.3 readback budget under the real-time layer ring (M4-04, M4-06); the court contact sheet and Caleb's sign-off (M2-07, M2-15); image fills (M2-12). The "mix max diff 1 code" between GPU and CPU is the `f32` vs `f64` quantisation of alpha and fill before the integer mix (D-034 b), not a mixer difference: the two mixers agree bit for bit on any one layer.

## Arcs on the GPU path (card M2-08, step B; render and render-check)

`notele-render` draws `Shape::Arc` (SPEC §9.1, D-031 a): `drape::shape_outline` lays an arc band out as an annular sector (outer edge counter-clockwise, straight end cap, inner edge clockwise, closing cap) or, for a full ring, as a keyhole whose two coincident `Seam` edges cancel in the even-odd fill. Every edge carries its true curve (`EdgeCurve::Line` or `::Arc`); arc edges are pre-subdivided in angle (sagitta <= 1 mm, pieces <= 1 m and <= π/16) with every vertex exactly on its circle, the clip keeps a cut vertex on its circle, and refinement samples and splits arc edges in angle to the same 0.01 px tolerance as straight edges. `DrapeStats::chord_max_px` is the tessellation's own worst accepted chord per outline (SPEC §4.8). The centre line is not a drawn edge: `drape::tessellate_curve` tessellates it on its own for the check. No WGSL change.

`notele-tools render-check --arcs` adds report `T-CONV.gpu-arcs` (ACCEPTANCE §10.3 T-CONV arcs row; run by `scripts/ci-local.sh`, see the step C section): one full ring and one partial arc per pose (random start and sweep sign, radius 1 to 12 m, width 0.05 to 0.6 m) centred under the picture centre, GPU against `f64` at the tessellated vertices and chord error per curve. The arc parameters come from their own random stream, so `T-CONV.gpu` and `T-SYNLINE.analytic` are byte-identical with and without `--arcs` (checked at 300 poses against the run before this change).

Measured (developer evidence, Mac worker host, Metal, 2026-12-03; `render-check --arcs --poses 300`, seed 1, 547 arcs, 33 out of view):

| Metric | Limit | Value |
|---|---|---|
| GPU vs `f64` at arc vertices | 0.05 px | max 3.1e-3 px, RMS 2.9e-4 px, n 263 830 |
| chord, outer edge | 0.02 px | max 1.00e-2 px, RMS 4.1e-3 px, n 923 524 |
| chord, inner edge | 0.02 px | max 1.00e-2 px, RMS 4.1e-3 px, n 904 855 |
| chord, centre line | 0.02 px | max 1.00e-2 px, RMS 4.1e-3 px, n 914 746 |
| chord, end caps (reported) | — | max 6.5e-3 px, n 3 311 |
| worst per-outline accepted chord (self-reported) | — | 1.00e-2 px |
| depth-capped pieces, unprojectable or non-finite results | 0 | 0 |

GPU tests (`cargo test -p notele-render -- --ignored`): a drawn full ring and half ring against the analytic band, coverage-weighted radial edge positions within 0.1 px of the `f64` projected edges (measured 0.026 px), a ring crossing a half-opaque stripe (union alpha), an oblique crowned ring whose pixel membership agrees with `ArcBand` away from the ramps.

Not in step B: the generator's arcs, `eval synline` on the toy arc and the arc contact sheet (step C, below).

## Arcs in the generator and `eval synline` (card M2-08, step C; notele-tools synth and eval)

The generator paints `MarkingGeometry::Arc` as a fan of annular-sector quads (outer `θk`, outer `θk+1`, inner `θk+1`, inner `θk`, counter-clockwise) whose outer-edge sagitta is at most `ARC_PAINT_SAGITTA_M` = 1e-5 m, through the same clipping and area accounting as stripes (D-022 b); a full ring closes exactly on its first piece. `clip.json` records an arc as `{ "shape": "arc", "centre": {x_m, y_m}, "radius_m", "start_rad", "sweep_rad", "width_m" }` (the stripe and polygon entries' style, not the `kind` / `[x, y]` form of the design note), and the contact sheet draws arc centre lines in the stripe colour.

The generator's self-check (D-022 d) measures arcs by the stripe estimator: cross-sections about every 8 px along the projected centre-line arc, the axis by the local projected tangent, the truth the midpoint of the outer- and inner-edge circles' crossings of that row or column solved in angle (safeguarded Newton with a sign-change bracket and bisection fallback), the error through the local normal; a section within 2 × width + 8 px of an end of a partial arc is `near_end`. Arc results are in the totals and tallied again on their own (`arc_error`, `arc_thin_centroid_informational`, `arcs_visited` in `summary.json`).

`eval synline` draws every arc marking as a white `Shape::Arc` (opacity 1, edge ramp 1 px), samples it with the same arc sections, and reports arc max, RMS, wide and thin counts apart from stripes as well as in the judged total; a sport with arcs must judge at least one arc sample (`arc_samples >= 1`). It also takes a single `synth` clip directory (`clip.json` and `truth.jsonl`, no `MANIFEST.json`): the scene is rebuilt from `clip.json`'s preset, seed, frame count and options exactly as `synth` built it (a seed-drawn crown height is recorded and reproduces the draw), the recorded shot must equal the rebuilt one, every frame's clean-pass hash is checked against `truth.jsonl`, and the result is reported under the clip's directory name with `eval-synline.json` beside it. Arc fields appear only where the sport has arcs: on the reduced `SYN-P1` CI set, stdout, stderr, `eval-synline.json`, the report's metrics and the contact sheet are identical to the run before this change (timing fields aside).

Measured (developer evidence, Mac worker host, Metal, 2026-12-03; `synth --preset toy --seed 3 --frames 60`, then `eval synline` on it, at the final head with the toy ring at 3.6 m):

| Check | Limit | Value |
|---|---|---|
| paint area of the toy ring and half ring against the analytic annular sector (unit test) | relative deficit <= 4 S / (3 r_out) | 4.4e-6 and 5.3e-6 (bound met; a 20 m ring is within 1e-6) |
| generator self-check, all markings | 0.05 px | max 0.00222 px, RMS 0.00046 px, n 48 842; PASS |
| generator self-check, arcs only | 0.05 px | max 0.00222 px, RMS 0.00086 px, n 9 389 (thin 1 221 by centroid, informational) |
| T-FILEIO on the clip | pass | PASS, 60 of 60 hashes matched |
| `eval synline`, all markings, GPU vs generator | 0.1 px | max 0.0618 px, RMS 0.0122 px, n 61 893 (wide 46 964, thin 14 929) |
| `eval synline`, arcs, GPU vs generator | 0.1 px; >= 1 sample | max 0.0617 px, RMS 0.0142 px, n 10 610 (wide 9 387, thin 1 223 max 0.0408) |
| `eval synline`, integrity (shot, cameras, clean-pass hashes, truth lines) | 0 | 0, 0, 0, 0 |

Contact sheet: `docs/img/m2-08-arc-contact-sheet.png` (six frames of the seed-3 toy clip, GPU-drawn stripes and arcs in red at 70 % over the generator's full picture, 1440 px wide, 256-colour PNG; from `eval synline <clip> --contact-sheet <file.ppm>`).

Toy ring moved (lead's decision, data only): the toy centre ring was first invented at radius 3 m, which lies wholly inside the generator's centre logo (dressing D6, radius 2.5 to 3.2 m at the origin on every shot). T-SYNLINE leaves out every window touched by any other paint of the generator, marking or dressing (D-024 c), so that clip had **0 arc samples** in `eval synline` (every arc window `other_paint`) while the GPU drew the ring correctly (the generator's own check, which excludes other markings only, measured it at 0.00225 px). The alternatives changed recorded decisions or CI numbers: relaxing `eval synline` to "other marking paint" moves D-024 (c) and the `SYN-P1` sample counts (16 399 to 17 244, maxima unchanged); moving the generator's logos changes every `SYN-P1` render and checksum. `data/sports/toy.toml` `ring_radius` is now 3.6 m (clear of the logo and of the lane lines at 4 m, note in the file); the toy sport is not in `SYN-P1`, so no CI number moved. In the seed-3 clip only the centre ring is in view; the end half circle at x = -20 m has no coverage in any of the 60 frames, so its GPU-against-generator evidence is the held-shot unit tests below and `T-CONV.gpu-arcs`.

Unit tests: arc paint pieces (area, vertices on their circles, exact closure, convex counter-clockwise quads, shared radial edges, coverage 1 inside and 0 in the hole), truth geometry round-trip, `solve_angle`, the toy rings measured from held shots (191 and 76 arc samples at max 0.0020 and 0.0024 px, half-ring ends excluded, full ring without `near_end`), `clip.json` rebuilding the recorded shot for every option and detecting an edited suite clip, clip-directory detection, arc sections in the eval tallies.

`scripts/ci-local.sh` now runs `render-check --arcs`, so `T-CONV.gpu-arcs` is CI evidence from this card's merge on (about 20 s more in the debug build on the Mac host). Measured at 2 000 poses (developer evidence, Mac, Metal, 2026-12-03, debug build): 3 608 arcs, agreement max 3.9e-3 px (RMS 3.1e-4, n 1 778 609), chord max outer 1.00e-2 / inner 1.00e-2 / centre 1.00e-2 px, caps 1.00e-2 px, 0 depth-capped, unprojectable or non-finite; `T-CONV.gpu` and `T-SYNLINE.analytic` unchanged by the flag.

Not in M2-08 (other cards): the court file and presets (M2-10), the court generator (M2-11), the compositor (M2-05).

## Video core (card M4-02, D-035)

`notele-engine` now holds the video core: `notele-video --config <toml>` captures the test signal (or a file, `--features file`), publishes every frame to the frame ring, mixes the layer ring's tiles into the delayed frame at the layer deadline (20 ms after capture) and hands a frame to the output on every tick of a host clock at the fixed latency (`D = L - lead` ticks after capture, D-035 b). A missing or late layer gives a clean frame, a non-valid input gives black, a late mix gives the clean frame from the delay line on its tick (D-035 c); nothing waits. Real-time threads (`notele-cap`, `notele-mix`, `notele-out`) allocate nothing, take no lock and do no I/O once their loop runs: `tests/video_rt_alloc.rs` counts allocations with a test-only global allocator and finds zero. A local control socket (SPEC §13.4) answers status, mix enable and mix disable; a client that stops reading is closed and counted, never waited for. The check sink recomputes every presented frame (picture, audio, ancillary data, frame identity, T-PASS) from the frame number alone.

### Measured (developer evidence, macOS, Apple silicon; target Linux + NVIDIA not measured)

`cargo run -q -p notele-engine --release --bin notele-video -- --config tests/rtfile.toml` (RealTime, 1920 x 1080 Planar16, 16 audio channels, ancillary data, input faults at frames 300..330 no signal, 450..460 wrong format, 520..522 timeout, test render late every 13th frame and dead from frame 700, 900 frames) and `tests/rtfile-v210.toml` (v210, 600 frames, no faults), both exit 0, from `target/notele-video/*/summary.json`, 2026-12-04 (review round 4; the layer-result and check counts of the Planar16 run are the same as in rounds 2 and 3 because the faults are scripted):

| Value | rtfile.toml (Planar16) | rtfile-v210.toml (v210) |
|---|---|---|
| frames in / out | 900 / 900 | 600 / 600 |
| tick jitter (output thread wake-up after its tick), µs mean / p99 / max | 118 / 501 / 509 | 290 / 3,156 / 18,956 |
| present end after the tick, µs p99 / max | 1,074 / 1,150 | 4,110 / 19,315 |
| latency in frames, min / max (must both be `D` = 3) | 3 / 3 | 3 / 3 |
| dropped / repeated frames | 0 / 0 | 0 / 0 |
| layer results | used 608, not-yet 175, busy 75, input-not-valid 42 | used 553, busy 46, not-mixed 1 |
| mix late / present late | 0 / 0 | 1 / 1 |
| output buffer claim collisions: mix_buffer_busy / out_buffer_claimed | 0 / 0 | 0 / 0 |
| mix time (includes the wait for the layer), µs p50 / p99 / max | 1,707 / 20,213 / 20,649 | 1,515 / 20,202 / 20,533 |
| check: frames checked / unchecked | 903 / 0 | 603 / 0 |
| check: black / clean / mixed / bad | 45 / 250 / 608 / 0 | 3 / 47 / 553 / 0 |
| T-PASS changed outside the layer / illegal codes | 0 / 0 | 0 / 0 |
| T-AV audio mismatch / anc mismatch / timecode breaks | 0 / 0 / 0 | 0 / 0 / 0 |
| input counters: no signal / wrong format / timeouts | 30 / 10 / 2 | 0 / 0 / 0 |

The 42 black frames of the first run are the 42 faulted input frames (plus the 3 black lead-in ticks before the first frame reaches the output); the clean frames are the frames whose layer was late (busy) or missing (not-yet, the render dead from frame 700). The v210 run's one 19 ms wake-up (a Mac with other agents building on it) made one mix late at its tick: that frame went out clean from the delay line and reads `not-mixed 1`, not `used`, and the clean count is 47 = 46 busy + 1 not-mixed. The mix time p99 of 20 ms is the wait up to the layer deadline when the render is late or dead, not mixing work; the mixing itself is the p50. Jitter numbers are from a developer Mac with other agents building on it; `SCHED_FIFO`, pinning and `mlockall` are not applied there (recorded as "not requested" in the summary) and the target machine's timing is card M4-06's.

`sleep_until` sleeps in 250 µs chunks before its final spin on macOS only (`#[cfg(target_os = "macos")]`), because a plain `nanosleep` of a frame period on this host woke 15 ms late at the median and 70 ms late at worst under load; with the chunks the output thread's p99 wake-up is under 0.5 ms (above). On every other target it takes one `nanosleep` for the remainder beyond the spin window and then spins: Linux `nanosleep` wakes within well under 100 µs, and 60 or more wake-ups per frame per real-time thread would be needless load there (review round 2).

Offline mode records no timing verdicts (review round 2): it has no output clock, so `mix_late` and `present_late` have no meaning there. The video core never sets flags bit 0 or bit 4 and never bumps those counters in Offline mode; `tick_actual` and `present_end` stay in the records for information, and the summary text says so in place of the jitter lines. The Offline determinism key `(frame, layer_result, flags, signal)` therefore holds on any host. A torn layer read (the slot's sequence changed while the tiles were being copied) is counted (`layer_torn`) and retried like not-yet and busy while the wait lasts, in both modes; it ends the wait only when the deadline passes with torn as the last result (RealTime: layer result torn, clean frame; Offline: the `offline_wait_ms` timeout fails the run).

End-to-end tests (`cargo test -p notele-engine video::`, DESIGN §13): clean pass-through in both layouts, mixed runs, a late and dying test render going clean, input loss going black and recovering with the counters 10 / 5 / 2, a deterministic Offline run (same records and picture hash three times), the Offline layer timeout as an error, and the control socket (status, mix off and on, a deaf client refused). The tests of `tests/video_rt.rs` run one engine at a time (a `static Mutex`), size the check sink's copy slots to the whole run (`frames + handoff_ticks + 1`, about 0.5 MB each at 384 x 288) so `frames_unchecked == 0` cannot fail through a slow checker, and report, rather than assert, every count that only host scheduling can change (frames mixed versus clean, mix late, present late); counts and content (bad 0, changed outside 0, illegal 0, audio and ancillary mismatches 0, latency `D`, dropped 0, repeated 0, the input-loss counters and black-frame counts) stay exact assertions. The test render's `die_at_frame` dies in the slot of the first frame it sees at or after the scripted one, so a stall that makes it skip that exact frame (it draws only the latest captured frame) no longer keeps it alive. A record flagged mix-late carries no layer result (the mixer never reached the frame; it went out clean from the delay line) and reads as "layer not applied" in the late-and-dead test. Not measured here: a real device's lead (M4-07, M4-09); the target machine's jitter (M4-06); file output end to end on this host needs `--features file` with GStreamer (`tests/rtfile-mov.toml`).

Review round 3: layer decode and mixer moved to the merged M2-05 tile layout (D-034 b, d; D-035 a). The video core had been built against M2-05's draft tile (interleaved, 17,280 words of `a_q | (y_g << 16)` luma and `[a_c4, p_cb4, p_cr4]` chroma words, `tile_bytes` 69,120); M2-05 merged with the sectioned layout, which is what main publishes. `video::layer` now mirrors `crates/render/src/compositor/layer.rs` (`notele-engine` does not depend on `notele-render`): `TILE_WORDS = 20,736`, `TILE_BYTES = 82,944` (the layer ring's `tile_bytes`, so a render expecting another size is refused at attach), sections `alpha` (`u16` pairs, even pixel low) at word 0, `py` at 3,456, `ac` at 10,368, `pcb` at 13,824, `pcr` at 17,280, with `TileRef` accessors and `TileMut` setters; a unit test pins the constants and reads hand-written words (both alpha halves, negative `py` and `pc` as two's complement). `video::mix` evaluates the §11.3 formulas with the compositor's integer `round_div` (`floor((n + d / 2) / d)`, `d = 65535 x 16` luma, `262140 x 16` chroma) in `i64`, copying the sample where `alpha = 0` or `ac = 0`; its tests port the compositor's vectors (`luma_sample_follows_the_spec_formula`, the per-pixel chroma pair giving `P_Cb = 2 A (Cb_red - 512) + 2 A (Cb_blue - 512)` at 1/16 code and a mixed Cb of 685), pin that full alpha reproduces every fill code 64..940 (luma) and 64..960 (chroma) exactly, that zero alpha copies whatever the premultiplied terms say, the clamp to 4 and 1019, and that `mix_planar16 == mix_reference == mix_v210` sample for sample on random layers whose drawn tile has its last column covered so the empty tile to its right carries `ac = A` at site 0 (D-034 d). The test render writes the box through the setters (`py = A_q (Y_g16 - 1024)`, `ac = [1 2 1] A` with alpha 0 outside the raster, `pc = ac (C_g16 - 8192)` clamped to `|pc| <= ac x 448 x 16`) and the check sink reads the same words, so `frames_bad = 0` in the Prove runs above is the end-to-end proof of the mix in the merged layout. The ring's tile payload grows from 69,120 to 82,944 bytes per tile (300 tiles x 8 slots: 199 MB per layer ring at 1080p, from 166 MB). `cargo test -p notele-render compositor::` is unchanged and still passes; `git diff --stat origin/main -- crates/render crates/core crates/tools` is empty.

Review round 4 (review fixes, PR #23). F1: four output buffers were too few for the legal handoff of 5 ticks (`latency_frames = 5`, `lead_frames = 0`): the mixer on frame `k - 1` wrote the buffer the output was presenting (`k - 5`), the check-then-act `out_busy` flag made it skip the frame for good, and the frame went out clean. On this host the reviewer's L5/lead0 probe (1920 x 1080 Planar16, healthy test render, 900 frames) on the round-3 head gave 76 `MIX_BUFFER_BUSY` lines and clean 76 / mixed 824. There are now eight buffers (`OUT_BUFFERS >= MAX_HANDOFF_TICKS + 2`, a compile-time assertion and a unit test over every legal `(L, lead)` pair; `Config::validate` refuses a larger handoff), and each buffer carries a claim word FREE/MIX/OUT taken by compare-exchange on both real-time threads: the mixer frees before it announces `ready`, a failed claim is logged (`MIX_BUFFER_BUSY`, new `OUT_BUFFER_CLAIMED`), counted (`mix_buffer_busy`, `out_buffer_claimed` in the summary text and JSON) and the frame goes out clean. The same probe on this head: mixed 900 / clean 0 / both counts 0. The new sweep `realtime_every_legal_latency_lead_pair_mixes` runs all nine legal pairs (3/0, 3/1, 4/0, 4/1, 4/2, 5/0, 5/1, 5/2, 5/3; 120 frames at 384 x 288) and asserts both counts 0, bad 0, unchecked 0, mixed + clean = 120, and that every clean frame has its reason in its record (a mix-late verdict or a layer-miss code); on this host 8 of 9 pairs mixed 120/120 and L4/lead1 mixed 115 (4 mix-late, 1 layer miss). F2: a frame the mixer never noted (mix late at the tick) kept `layer_result = 0` and was reported as `used`; it now reads `not-mixed` (code 11), the histogram has 12 codes, and a record flagged mix-late never carries `used` (asserted in the late-and-dead test). F3: the RT setup and video-core comments cite D-035 (D-034 is M2-05's compositor decision; "D-034 b, d" for the tile layout stays). F4: a capture error (disconnected, unsupported format, device) is an input fault: `input_no_signal` plus the `CAPTURE_ERROR` log line naming the kind; it no longer bumps `output_errors`, which is the sink's `present` errors only.

CI evidence (Linux x86_64, debug build, shared `ubuntu-latest` runner with 4 vCPUs; GitHub Actions job on commit 4b922cd, before review round 2): tick jitter p99 5.5 ms, mix_late 51/120, present_late 6/120 and 17 of 123 ticks unchecked with nine engines of the test binary running in parallel on the one box; every content check passed (bad 0, changed_outside 0, audio and ancillary mismatches 0). The Offline runs there showed present_late 60/60, which was the only difference between two Offline runs' records. After F1 to F5 (torn-read retry, sized check sink, serial engines, reported timing counts, Linux single sleep) see the CI run of the round-2 head; the macOS numbers above remain developer evidence.

## Sport parameters, presets and the per-sport wrong-graphic limit (card M2-09, D-031 a2 and d, D-036)

The sport format gains `[parameter.<name>]` (a typed constant with a `default`, optional `integer`, `min`, `max`, and a citation like a literal constant), `[preset.<name>]` (parameter name to constant expression, `name` `[a-z0-9-]+`) and `[gate] wrong_limit` (a length expression over constants and parameters, `1 in <= wrong_limit <= 12 in`; absent means `WRONG_LINE_LIMIT_M`, 6 in), per SPEC §9.3.1. A file is loaded with `SportDefinition::from_toml_str_with(origin, text, &LoadOptions { preset, overrides })`: defaults, then the preset, then the overrides in order, every value checked against its declaration (type, integer, range); constants may use parameters; a parameter's default, a preset value and an override may use only numbers, units and enumerations. A file with presets loaded without one is an error naming the choices; an unknown preset names the choices; an unknown parameter names the declared ones. The loaded sport carries `parameters()` (declaration, value and what set it: default, preset or override), `presets()`, `preset()`, `wrong_limit_m()` and `gate_thresholds()`.

`GateThresholds::for_limit(W)` (`crates/core/src/gate.rs`) builds the §8.4 thresholds for a limit `W`: show `W/3`, fade `W/2`, cut `2W/3`, unverified `W/3`; the identity, verifier and frame counts do not scale. `for_limit(WRONG_LINE_LIMIT_M) == GateThresholds::DEFAULT` exactly (unit test), and the tied-ratio test checks `W >= CONFCAL_STEADY_TAIL_FACTOR x fade` and `W >= CONFCAL_FADE_TAIL_FACTOR x cut` at every 0.01 in from 1 in to 12 in, plus the court's 3 in case (show 1 in, fade 1.5 in, cut 2 in; D-036 a). `WRONG_LIMIT_MIN_M` (1 in) and `WRONG_LIMIT_MAX_M` (12 in) bound what a file may set.

`sport check [--preset <name>]... [--param <name>=<value>]... <file>...` loads each file once per preset (once with none when no `--preset`); the `ok` line names the preset, each parameter's value and source, and `wrong_limit`. Exit 1 on any invalid load, 2 on a malformed option.

Measured (Mac worker host, 2026-12-04, debug build):

| Check | Limit | Value |
|---|---|---|
| football and toy files unchanged (`sport::tests::golden`, FNV-1a over extent, markings, constants and enumerations against digests taken at main `c6b941e`) | 4 of 4 equal | 4 of 4 equal; `wrong_limit` 0.1524 m for all four |
| `for_limit(WRONG_LINE_LIMIT_M) == DEFAULT` | exact | exact (and 2, 3, 4 in within 1e-12) |
| tied-ratio test over `[1 in, 12 in]` | every W | 1 101 limits at 0.01 in steps pass; 3 in gives 0.0254 / 0.0381 / 0.0508 m |
| `sport::tests::params` (citations, no-preset error, preset and override order, bounds, types, unknown names, constants out of scope, gate range and type, collisions) | all pass | 15 tests pass |
| `fuzz_param_total` (random preset names, override names and texts, mutated files) | no panic; every error located | 1 500 loads, 185 accepted, 0 panics, 0.53 s |
| `cargo test -p notele-core` | 0 failed | 169 passed, 2 ignored (was 145) |
| `cargo test --workspace --locked` | 0 failed | core 169 / tools 168 / ipc 33 / matte 25 / render 35 (GPU tests ignored on CI) |
| `cargo run -p notele-tools -- sport check data/sports/*.toml` | exit 0 | 4 `ok` lines, exit 0 |

Caleb's answers to Q13 to Q16 (2026-12-01) are recorded as D-036: court limit 3 in approved; first-use court painted to NCAA lines, every level but the NBA (presets `ncaa` first, `nfhs` must work, `nba` data only); any licence-clean generic PNG-with-alpha logo in an NCAA commercial-logo region; the re-plan approved with the first-use cards opening as their parents merge. docs/PLAN.md "Open questions", docs/SPEC.md §8 and docs/ACCEPTANCE.md §10 no longer call the court limit a proposal.

Not in M2-09 (other cards): the court file with its presets and `wrong_limit = "3 in"` (M2-10); venue files that set parameters (M2-03 records the format; the loader's override path is what they will use); `synth` and `annotate` taking `--preset` and `--param` (M2-11, with the court generator).

## Basketball court file: presets `ncaa`, `nfhs`, `nba` (card M2-10, D-031 a2, D-036 a and b)

`data/sports/basketball.toml` is one parametric court (SPEC §9.2, §9.3) restated from docs/RESEARCH.md §7 in our own words: four `[[source]]`s (the decision log, the NCAA, NFHS and NBA books by edition), a citation (`source`, `rule`) and a `basis` on every literal constant and parameter, book units (`in`, `ft`), edge references in the constant names (`_outside`, `_inside`, `_centre`), centre lines derived. Ten parameters, set by every preset: `court_length` (NFHS 74 to 94 ft, default 84), `lane_width_outside`, `three_point_radius_outside`, `three_point_corner_outside`, `restricted_area` (bool; NCAA men on, women off with `--param restricted_area=false`), `centre_circle_inner`, `free_throw_circle_lane_half_dashed`, `lane_space_mark_length`, `lane_space_block`, `restraining_line`. The three-point line is two straights at the corner offset plus an arc about the basket centre, its outside edges meeting at a junction the file computes (`leg`, `asin`); the NFHS corner offset equals the radius so the arc is a semicircle on the 63 in straights. The court is flat (§4.2); the extent reaches the restraining line and 6 ft past each sideline. `[gate] wrong_limit = "3 in"` cites D-036 a as `documented` through the `decisions` source. Logo regions (RESEARCH §7.3) are `choice` constants: two 10 x 10 ft boxes, one per half, 8.5 ft from the division line and 4.5 ft from the sideline (the far edge yields to the three-point arc on NFHS courts under 84 ft), and sideline and end-line ad strips in the apron. Lane-space mark positions past the first block, the NBA dashed free-throw half (six dashes of pi/11) and the sideline-mark length are `inferred` and flagged `LOW CONFIDENCE` in the file. No rule text or diagram is reproduced.

The command-line names `bb-ncaa`, `bb-nfhs` and `bb-nba` mean this file with `--preset ncaa`, `nfhs` or `nba` (README; `synth::resolve_preset` doc); `synth` and `annotate` take presets and `--param` in M2-11. Tests are `sport::basketball` (`crates/core/src/sport/tests/basketball.rs`, declared with `#[path]` so the Prove filter matches while the file stays under `tests/`, which `lint-sport` skips); they recompute every RESEARCH §7.2 value from inches and feet independently of the file's constants.

Measured (Mac worker host, 2026-12-04, debug build):

| Check | Limit | Value |
|---|---|---|
| `sport check --preset ncaa --preset nfhs --preset nba data/sports/basketball.toml` | exit 0 | 3 `ok` lines: 48 / 40 / 59 markings in 17 families; 22 literal constants (11 documented, 7 inferred, 4 choice); `wrong_limit` 0.0762 m for all three |
| `sport check --preset nfhs --param court_length=94ft data/sports/basketball.toml` | exit 0 | `court_length=28.6512 m (override)`, the other nine from the preset; `end_line#1` equals the NCAA court's |
| NCAA three-point junction from the end line | 118.57 in within 0.01 in | 118.5702 in (`leg(265.75 in, 259.875 in)` + 63 in); arc sweep 155.86 deg |
| NBA three-point junction from the end line | 170.37 in within 0.01 in | 170.3732 in (`leg(285 in, 264 in)` + 63 in); sweep 135.74 deg |
| NFHS arc | semicircle on the 63 in straights | sweep pi, start at the basket line, junction 63.0000 in, straights 63 in long |
| `court_length` out of range | one located error each | 95 ft "above the maximum", 73 ft "below the minimum", both at `param.court_length` |
| half-court symmetry | every marking mirrored | per preset the -x end's values equal the +x end's with x negated (`check_common` runs both ends) |
| every marking inside the extent | all presets and 74, 80, 94 ft | pass; arcs sampled at 20 000 points per turn, stripes padded by half their width |
| logo boxes inside the court, boxes and ad strips at least one line width (2 in) from every marking | 7 cases | pass; nearest marking is `three_point_arc` at 74 ft, exactly 2 in after the far edge yields |
| citations | every literal constant and parameter has a basis; documented and inferred ones cite a declared source | pass; only `wrong_graphic_limit` cites `decisions`; every length constant is a whole number of 1/8 in |
| `cargo test -p notele-core sport::basketball` | 0 failed | 8 passed |
| `cargo test --workspace --locked` | 0 failed | core 177 (was 169) / tools 168 / ipc 33 / matte 25 / render 35; GPU tests ignored on CI |
| `lint-sport`, `lint-types`, `check-hygiene.sh` | 0 / 0 / OK | `sport_terms_in_engine_crates` 0 over 63 files; `foreign_geometry_types` 0; 202 tracked files |
| `scripts/ci-local.sh` | exit 0 | exit 0 (fmt, clippy `-D warnings`, tests, lints, render-check, SYN-P1 reduced set, T-MATTE, T-PASS, T-IPC, T-FILEIO, T-HYGIENE) |

Not in M2-10 (other cards): `synth`/`annotate` `--preset`/`--param` and the `bb-*` names (M2-11); venue files that set parameters (M2-03); the floor-logo graphic itself (M2-12); court clips and annotation (M2-13). Not proven here: the inferred lane-space positions, the NBA dash pattern and the sideline-mark length against a court (RESEARCH §7.2 gives them low confidence; the file says so); whether a given gym is painted to the current book at all (venue calibration, M2-03).

## Image floor graphic: `AreaImage`, graphics file, PNG load, per-pixel sampling, `testimage`, `eval logo` (card M2-12, D-031 b and c, D-034, D-036 c, D-037)

What shipped. `notele-core`: `ImageId`, `AreaImage` (the local rectangle an image covers; column `u` along local `+x`, row `v` toward local `-y`, SPEC §9.1), `SceneImage` and the §9.4 limits (`MAX_IMAGE_SIDE` 4096, `MAX_IMAGES_PER_CHANNEL` 16, `MAX_IMAGE_TEXTURE_BYTES` 256 MiB), `hash` (SHA-256, no new crate), and the graphics file `notele-graphics` (`sport::graphics::GraphicsFile::from_toml_str(origin, text, &sport)`, SPEC §9.5): `[[image]]` rows (`id`, `path`, `sha256`) and `[[graphic]]` rows in the sport's units and constants, loaded against a `SportDefinition` built with a preset; sport mismatch, unknown image id, degenerate rectangle, id collision with rule graphics and a sport file carrying `image` are located errors. `notele-render`: `image.rs` decodes PNG (8- or 16-bit RGB or RGBA only; greyscale, indexed and other depths are refused) with `png` 0.18.1, refuses `iCCP`, non-sRGB `gAMA`/`cHRM` and HDR `mDCV`/`cLLI` chunks with a located error, converts once in `f64` to premultiplied R'G'B'A with mipmaps, and uploads to a per-channel `ImageStore` that refuses over the §9.4 budget; `field.wgsl` unprojects every pixel through the frame's pose (Newton undistortion, the §4.2 quadric) to the graphic's local frame and samples the image with trilinear + anisotropic filtering under the same coverage, matte, opacity and texture-through path as a flat fill; a `cover_texel` debug target writes the sampled texel coordinate per pixel for T-LOGO. `notele-tools`: `testimage --seed --out [--size]` (licence-clean fiducial image, SPEC §9.5; prints the SHA-256), `eval logo --sport --preset --graphics [--images] [--poses] [--seed] [--contact-sheet]` (T-LOGO report), T-LOGO registered in CI; `data/graphics/bb-test.toml` (both NCAA logo boxes, two seeds) and `bb-ad-test.toml` (sideline ad strip; end strip with a heading and a clipping hexagon). Test images are gitignored and regenerated from their seeds by `ci-local.sh`; the files carry the hashes of exactly those outputs.

**Texture format and anisotropy (SPEC §19 open item):** `wgpu::TextureFormat::Rgba16Float`, premultiplied gamma-encoded BT.709 R'G'B'A, full mip chain built in `f64`; sampler trilinear, clamp-to-edge, `anisotropy_clamp = 16` (wgpu needs no feature for it; the adapter clamps silently to what it has). D-031 b described the texture as premultiplied Y'CbCr; the M2-05 layer (D-034) is premultiplied R'G'B'A and image fills ride it unchanged, so the image stays R'G'B'A and the compositor's `cs_pixel` makes the one Y'CbCr conversion per pixel, exactly as for flat colours (D-031 b's per-pixel chroma premultiplication holds; the mixed-code comparison below is bit-exact). Recorded as **D-037** (supersedes D-031 b's filtering clause, with the equivalence argument); SPEC §6.2, §11.2 and §19 say so. The production adapter's actual anisotropy is still to be recorded here when the Linux render host exists.

Measured (Mac worker host, Apple M4 Max, Metal; developer evidence). CI evidence (lavapipe, llvmpipe Mesa 26.2.4, PR #26 run 47290439874): `eval logo` texel placement max 0.00075 px over 12 poses, 0 misses, 18 draws; all 23 render GPU tests pass; report verify 15 reports, 0 problems.

| Check | Limit | Value |
|---|---|---|
| `cargo test -p notele-render -- --include-ignored image` | 0 failed | 12 passed (7 CPU, 5 GPU) |
| T-LOGO (a) texel placement vs the `f64` reference, GPU per-pixel texel map, 4 poses (wide flat, tight barrel `k1 = -0.15`, wide crowned, overhead) | 0.05 px | worst 0.0006 px (0.0007 texel); 0 interior misses |
| T-LOGO (b) fiducial centroid vs the projected fiducial, 8 fiducials | 0.1 px | worst 0.0535 px (the centroid of a 1-texel cross under trilinear filtering; placement itself is (a)) |
| T-LOGO (c) alpha = 0.5 edge vs the analytic polygon edge | 0.1 px | worst 0.003 px |
| colour, alpha, chroma: GPU layer vs the SPEC §11.3 CPU reference, both mixed into frame planes | 1 code | alpha max 1/65535; Y' 0, Cb 0, Cr 0 (bit-exact) |
| gamut patches (black, white, primaries, complements) through PNG, decode, texture, sample, mix | 1 code of the `f64` conversion | within 1 code; the alpha ramp monotonic and within the bilinear reference at the sampled pixel (Metal worst 0.0004; lavapipe 0.02 at the ramp's last texel against its opaque neighbour, a sampler weight error inside the 3 % x step tolerance) |
| `eval logo --preset ncaa --graphics bb-test.toml` (12 seeded broadcast poses, focal 2 000 to 9 000 px, `k1` 0 to -0.15) | 0.05 px, 0 misses | max 0.00066 px over 1 465 396 pixels, 18 graphic draws, 0 misses |
| `eval logo --preset nfhs --graphics bb-ad-test.toml` (heading, clipping polygon) | 0.05 px | max 0.00071 px, 6 poses, 0 misses |
| `eval logo --preset nfhs --param court_length=74ft`; `--preset nba` (`bb-test.toml`) | loads, 0.05 px | 0.00045 px / 0.00044 px; the 74 ft box is 1.9 m wide (yields to the arc) |
| refusals | undrawn + alarm, exit 1 | any refused image fails T-LOGO (review round 1, F1): `images_refused`, `images_loaded == [[image]] rows` and `graphics_skipped` are judged pass lines, so one wrong-hash or missing image out of two prints its `ALARM image refused` line, draws 12 of 18 (0.00044 px) and exits 1 with those three lines `FAIL` (`a_refused_image_fails_the_run` judges the real load; probed end to end on Metal with a wrong hash and with a missing file); both images missing: 2 `ALARM` lines, `graphics_drawn = 0`; hash mismatch, ICC, non-sRGB `gAMA` or `cHRM`, greyscale or indexed files: located errors (unit tests); sRGB-valued `gAMA`/`cHRM` and untagged files are accepted |
| `ImageStore` budget | 16 images / 256 MiB per channel | the 17th image is refused with `ImageError::Budget`, nothing already loaded changes, a removal frees the slot (GPU test); the byte budget shares the check |
| `cargo test --workspace --locked` | 0 failed | core 191 (was 177) / tools 172 / ipc 33 / matte 25 / render 42 (23 ignored, all passing with `--ignored`) |
| `lint-licences`, `lint-types`, `lint-sport` | 0 / 0 / 0 | 157 lock packages all listed; `foreign_geometry_types` 0; `sport_terms_in_engine_crates` 0 |
| `scripts/ci-local.sh` | exit 0 | exit 0 (fmt, clippy `-D warnings`, tests, lints, render-check, SYN-P1 reduced set, T-MATTE, T-PASS unchanged (mix max diff 1 code, 1 sample), T-LOGO 15 s, T-IPC, T-FILEIO, T-HYGIENE; report verify 15 reports, 0 problems) |


Not in M2-12 (other cards): `SYN-BB` clips with the logo in them and `eval logo` on a suite directory (M2-14); the control process loading the graphics file and publishing `SceneImage`s in snapshots (M5-10); the floor-plate key under the logo (M2-15); the live render process's image loading off the frame path with its alarm (M4-04). Not proven here: CI evidence (lavapipe) for T-LOGO comes from the GitHub run of this PR; a real logo PNG from a show (only generated images were used, D-036 c); the anisotropy actually applied by Metal or lavapipe (the sampler asks for 16; T-LOGO's placement bound does not depend on it); texture-through on a textured floor under the image (the contact sheet floor is a synthetic plank pattern).

## Court generator: hardwood, paint, gloss and players (card M2-11, D-038)

`notele-tools synth --preset bb-ncaa|bb-nfhs|bb-nba` renders a court: `data/sports/basketball.toml` with that preset (`--param name=value` overrides recorded in `clip.json` `preset.params` and read back by `eval clip`), a hardwood floor (`--floor hardwood` is the default for a court name; `--floor turf` keeps the football floor), painted regions found by geometry alone (`synth::court::court_regions`: lanes, centre disc, three-point areas; `court_frame`: the end lines and sidelines a restraining line lies outside of), generated logo shapes (diamond and rings, no text or marks), markings in light, dark and team-colour paint by seed (boundary, arcs, other lines), twelve overhead lights with a gentle falloff and no hard shadow, and gloss (`--gloss 0..1`, default 0.3 on a court): mirrored, darkened and blurred reflections of the players and the lights under the finish. Reflections are floor in the occluder matte and go to a separate mask, `reflection/NNNNNN.pgm` (16-bit like the matte), with `reflection_px` and `reflection_mean` per frame in `truth.jsonl`; `clip.json` `shot.court` records the hardwood, lighting, gloss and paint models with their numbers. Court shots come from a high side (60 %) or a low end camera with court players (taller, leaner, within 1 m of the boundary, jerseys from the floor paints on half the seeds). `annotate --sport bb-<preset>` loads the built-in basketball file with that preset and records the court name. The turf path is unchanged (`OccluderDraw::football` carries the M1-04 numbers; a turf shot has no court and no reflection buffer).

Measure change (D-038, measurement note): an arc section's edge truth is now the mean of the edge circle's crossings over the pixel row (16 sub-rows), which is what the area-accounting edge estimates. With the centre-row crossing alone, the far free-throw circle of a low end camera (bb-ncaa seed 8, static) measured 0.0536 px on 10 wide sections: at a flat ellipse's extreme the imaged edge turns within one pixel. After the change the same sections measure 0.0019 px. Stripe truths are untouched (same code path); the toy ring numbers of M2-08 stay at 1e-3 px.

Measured (developer evidence, Mac worker host, 2026-12-13, release build; `NOTELE_DATA` outside the repo):

| Check | Limit | Value |
|---|---|---|
| `cargo test -p notele-tools synth::court` | 0 failed | 6 passed: deterministic generation and lighting in `[0.6, 1]` with max 1; regions of every court preset (2 lanes 12 ft / 16 ft NBA wide and 19 ft long between centre lines, 2 three-point areas holding the basket and not the centre, centre disc r = 6 ft - 1 in; frame 47 ft (42 ft NFHS) + 1 in by 25 ft + 1 in); a turf field has no regions; line colours follow the layout (boundary / arc / line) |
| `synth::tests::every_court_preset_reprojects_within_limit` (full frame, seeds 7 and 8, bb-ncaa / bb-nfhs / bb-nba) | max <= 0.05 px, >= 100 samples, arcs measured | n 761 to 854 per pose, max 0.00124 to 0.00235 px, arcs n 336 to 448 |
| `synth::tests::court_gloss_is_deterministic_and_never_in_the_matte` | bit-identical across 1 / 4 threads and reruns; `matte(gloss 0.6) == matte(gloss 0)`; mask in `[0, 1]`, zero under a full occluder pixel; clean pass has no mask | pass (1920 x 540 window, 6 players; reflections on > 1000 px) |
| `synth::tests::turf_shots_have_no_court` | no court, no reflection buffer | pass |
| Prove: `synth --preset bb-ncaa --seed 1 --frames 120 --gloss 0.3 --occluders 6 --out "$NOTELE_DATA/synth/bb-smoke" --contact-sheet <file.ppm>` | PASS; reprojection max <= 0.05 px; T-FILEIO | PASS: reprojection n 90 526 (arcs 47 147) max 0.00175 px rms 0.00050 px; thin by centroid n 37 645 max 0.0842 (informational); T-FILEIO PASS 120 of 120 frames, 120 hashes matched; 101 s (render 90.7 s, 1.19 fps, 812 subframes) |
| bit-identical rerun of the Prove clip with `--threads 3` | same bytes | `clip.mov` and `truth.jsonl` SHA-256 identical; `matte/000050.pgm` and `reflection/000050.pgm` byte-identical (`cmp`) |
| reflection mask on the Prove clip | reported | `reflection_px` 267 926 to 330 039 of 2 073 600 per frame; `reflection_mean` 0.0029 to 0.0035 |
| `eval synline` on the Prove clip (GPU vs generator, `--threads 4`) | 0.1 px, >= 1 sample (ACCEPTANCE `SYN-BB` judges at M2-14) | 120 frames, n 128 171 max 0.0647 px rms 0.0115 px (wide 90 525 max 0.0647; thin 37 646 max 0.0411); arcs n 50 466 max 0.0647 rms 0.0145; other paint 6 984; developer class (lavapipe run comes with the PR's CI) |
| `eval synline` on the M2-08 toy clip after the "other paint" change (`synth --preset toy --seed 3 --frames 12`) | unchanged max | before: n 12 412 max 0.0569 (other paint 465); after: n 12 783 max 0.0569 (other paint 94); arcs identical (n 2 104 max 0.0568) |
| contact sheets | one per preset | `docs/img/m2-11-court-ncaa-contact-sheet.png`, `docs/img/m2-11-court-nfhs-contact-sheet.png` (seed 21, mixed motion, 6 players; 1440 px wide, 256 colours); bb-nba rendered to `$NOTELE_DATA` only (data preset, Caleb's priority) |
| `annotate::tests::court_names_load_the_basketball_presets` | 0 failed | `bb-ncaa`, `bb-nba` 94 ft, `bb-nfhs` 84 ft between end-line centres less 2 in; recorded name is the court name; `basketball`, `bb-`, `bb-nowhere` refused |
| `cargo test --workspace --locked` | 0 failed | core 191 / engine 54 / tools 183 (was 172) / ipc 34 / io 17 / matte 25 / render 42 (23 ignored GPU) |
| `lint-types`, `lint-sport`, `check-hygiene.sh` | 0 / 0 / OK | `foreign_geometry_types` 0 over 121 files; `sport_terms_in_engine_crates` 0 over 83 files (`synth/court.rs` included); hygiene OK |
| `cargo fmt --all --check`, `cargo clippy --workspace --all-targets --locked -- -D warnings` | clean | clean |

Not in M2-11 (other cards): the `SYN-BB` suite layout, its gloss levels and seeds, and logo images in the clips (M2-14); the hardwood keyer and its use of the reflection mask (M2-15); `annotate --param` (the annotation file records a preset name only; venue overrides come with venue files, M2-03); Not proven here: CI evidence (lavapipe) comes from the GitHub run of this PR; `--floor turf` on a court layout beyond compiling and parsing; the look against a real gym (M2-13 clips); the reflection model against a measured floor (it is a plausible synthetic, D-038 d says what it is).

## NDI backend: live input and NDI output (card M4-07, D-039)

`notele-io`'s `ndi` feature now holds a live input (`ndi::live::LiveInput`, a frame synchroniser on the host tick, D-039 a) and an output (`ndi::output::NdiOutput`, 8-bit on the wire, D-039 c); `notele-engine --features ndi` wires them as `input.kind = "ndi"` (`input.source` optional, `--ndi-source` overrides) and `output.kind = "ndi"` (`output.name`), adds `--ndi-list`, and the control socket's `LIST_SOURCES` / `SELECT_SOURCE` reach the input through `CoreIo::source` (D-039 d). The NDI runtime is loaded at run time, never vendored (D-029); the default build has no GStreamer dependency.

### Measured (developer evidence; no NDI runtime on either host, so every live-sender row is pending)

Hosts: the Mac worker host (macOS, Apple silicon; GStreamer's NDI plugin installed, `libndi` not) and the Linux dev box (Linux x86_64, Ryzen 9 9950X3D, 32 threads, `powersave` governor; no plugin, no runtime). Release builds, 2026-12-13.

| Value | Linux dev box | Mac worker host |
|---|---|---|
| `cargo test -p notele-io --features ndi ndi::` (release, `--test-threads=1`) | 25 passed, 0 failed, 1 ignored (the jitter probe) | 25 passed, 0 failed, 1 ignored |
| `cargo test -p notele-io --features ndi` (debug, whole crate) | not run | 54 passed, 0 failed, 1 ignored |
| `cargo test -p notele-engine --features ndi --test video_ndi` (release) | 4 passed | 4 passed |
| `cargo test -p notele-engine --features ndi --lib` | not run | 53 passed |
| `cargo clippy --workspace --all-targets -- -D warnings`, and `-p notele-engine --features ndi`, `-p notele-io --features ndi` | not run | clean |
| test-source loop in the io crate, 120 host ticks at 59.94 (`live_source_paced_at_host_ticks_delivers_pictures_and_audio`; since D-070 it is `#[ignore]`d out of the parallel suite and runs alone in ci-local's and CI's serial real-time step): valid / frames / repeats / discarded / no-signal (2 of those are the priming ticks) | 120 / 121 / 0 / 0 / 2 | 120 / 113 / 8 / 8 / 3 (exact counts gated to Linux release) |
| audio in that run: buffers / underruns / skipped samples | 123 / 0 / 109 (start-up alignment) | 123 / 31 / 12,809 (burst arrival, below) |
| `capture` call, median / longest (widening a 1080p UYVY frame to Planar16 included) | 2.40 ms / 3.56 ms | 3.22 ms / 5.17 ms |
| test-source loop through the video core (`test_source_loopback_through_the_core`, 120 frames, null output, control client selecting the source mid-run): frames out / 8-bit frames / repeats / discarded / no-signal | 120 / 120 / 0 / 1 / 0 | 120 / 116 / 4 / 5 / 0 |
| audio in that run: buffers / underruns / skipped samples | 124 / 0 / 1,773 | 122 / 14 / 5,837 |
| `narrow_to_uyvy8`, Planar16 1080p to UYVY 8-bit, per frame | 1.06 ms | 0.43 ms |
| the same two conversions in the **debug** profile before / after `[profile.dev.package.notele-io] opt-level = 2` (ci-local and CI run debug): `capture` median / `narrow` | not run | 77.5 ms / 18.7 ms before; 2.27 ms / 0.12 ms after (the engine loopback went 491 output ticks for 120 captured frames before, 120 / 120 after) |
| `notele-video --ndi-list` without the runtime | not run | exit 2, `NDI unavailable: the NDI runtime (libndi) could not be loaded: ...` |
| `bash scripts/hil/ndi-loop.sh --minutes 10` | not run | exit 3 NOT RUN, same text; the live-sender rows are pending the runtime |
| `videotestsrc is-live=true` inter-arrival at 60000/1001 (nominal 16.68 ms; the `#[ignore]` probe `test_source_arrival_jitter`), p50 / p90 / p99 / max | not run | smpte 6.4 / 46.4 / 68.1 / 72.1 ms, 73 of 300 gaps over 25 ms; black 0.43 / 60.9 / 73.6 / 75.7 ms |

What the loop runs prove: the receiver thread, the synchroniser, the per-frame audio FIFO (800/801 cadence, 4004 per five frames), the 8-bit widening (`c10 = c8 * 4`, every output sample a multiple of 4), `WrongFormat` on a 720p or 1080i test description and recovery, a stopped source repeating `hold_frames` ticks then `NoSignal` and recovering on re-selection, a faster source discarded down to the cap with `device_sequence` gaps, the video core at house timing on that input with the control socket answering, and the run notes labelling `8-bit source` and `no ancillary data over NDI`. Exact counts hold on Linux in release; on the Mac the test source itself arrives in bursts (last row: `videotestsrc` on this host sleeps through `thread::sleep`'s overshoot, D-035 j), so a quarter of the frames are late by over a period and the synchroniser repeats and discards as designed; the Mac tests assert bounds and recovery, not exact counts (`strict()`, D-039 f). The Mac's audio underruns and skips are the same bursts seen from the audio side.

### Not proven (pending Caleb: NDI runtime install and licence acceptance on the target)

- Any live NDI sender: discovery, selection by name and by `ndi://host:port`, re-selection on a running core, a sender stopping and restarting, a sender switching format, a 10-bit sender passing unchanged (T-NDI, T-INPUT NDI variant, T-AV NDI variant target rows). `scripts/hil/ndi-loop.sh --minutes 10` is the run; it exits 3 NOT RUN here.
- The NDI output on a real receiver: that `ndisink` takes every frame at 59.94 from the video core's `appsrc`, the frame count and order downstream (`record-ndi` on the loop's output sender), the sender's device lead (`lead_frames` stays configuration, D-035).
- Audio from a live sender (sample-rate conversion by `ndisrcdemux` for a sender not at 48 kHz, channel counts other than 2); the input's FIFO is proven on `audiotestsrc` at 48 kHz stereo only.
- Timing on the target Linux + NVIDIA machine; the Linux numbers above are a dev box with `powersave` and no RT setup.

### Review round 1 fixes (rayleigh, PR #29 at 16ce52e; developer evidence, Mac worker host, debug unless said)

Each fix has a test that fails on 16ce52e (run on a detached 16ce52e checkout with the new test spliced in):

| Finding | Fix | Test | On 16ce52e | Now |
|---|---|---|---|---|
| F1 decision number | merged main (M2-11, D-038), this decision is D-039 everywhere | ci-local's decision cross-check | conflict | merges clean |
| F2 emergency clean behind a list | discovery runs persistently off the control thread; a list reply is held per client until discovery has run 1.5 s, other requests answered at once (D-039 d) | `video_rt.rs` `mix_disable_is_not_held_behind_a_list_in_discovery` (bound 50 ms Linux release, 250 ms elsewhere) | MIX_DISABLE 1.507 s, FAILED | MIX_DISABLE 3.7 / 6.5 / 16.8 ms, the lister's own STATUS 13 to 24 ms, first list 1.51 to 1.53 s, second list 5 to 28 ms (3 runs) |
| F3 8-bit label | `FrameMeta.source_bit_depth` copied from the capture; `SOURCE_8BIT` flag (bit 5) in `frames.csv` | `video_ndi.rs` loopback asserts the flag on every picture frame | 0 of 120 labelled, FAILED | 120 of 120 |
| F4 audio after a pause | the FIFO re-anchors after a gap longer than itself and trims before padding (D-039 b) | `ndi::live` `audio_grid_stays_aligned_after_long_and_short_gaps` | FIFO reallocated (capacity 12816 vs 6408), FAILED | passes |
| F5 RT allocation | non-allocating format judgement, bounded queues, empty NDI anc list, pooled output audio (D-039 g) | `video_rt_alloc.rs` `ndi_input_and_output_rt_threads_do_not_allocate` (300 frames, UYVY + stereo, output into fakesinks) | review probe: 5 on input, 1 per frame on output | 0 allocations, 0 deallocations |
| F6 no client for the live rows | `notele-video --control <socket> status\|list\|select\|deselect\|mix-on\|mix-off`; `ndi-loop.sh --reselect`; RUNBOOK "NDI live-sender checklist" | `video_rt.rs` `control_cli_status_list_select_against_a_running_core` | no client | passes (select keeps the run id; refusal exit 1; usage/connect exit 2) |

Review minor notes: m1 (short output audio) is fixed with F5 (padded to the cadence, `audio_padded_frames`). m2 (`first_pts` after a sender's clock goes backwards) is fixed in the F3-F5 commit: a timestamp before the first one counts a sender gap and re-anchors, so later gaps keep counting; a re-select resets it too. m3 (`device_sequence` hiding discards on the repeat and no-signal paths): since F5 a discard only happens with a full queue, so those paths never see one; they now add any discard to the sequence anyway. Neither m2 nor m3 has its own test.

### Review round 2 fixes (rayleigh, PR #29 at b44f2d9; developer evidence, Mac worker host, debug)

| Finding | Fix | Test | On b44f2d9 | Now |
|---|---|---|---|---|
| F7 the F5 guard ran in no gate | `cargo test -p notele-engine --features ndi --locked --test video_rt_alloc -- --test-threads=1 --nocapture` in ci-local.sh and the ci.yml "Video core on NDI" step; the 0/0 allocation asserts unchanged | the CI log names `ndi_input_and_output_rt_threads_do_not_allocate` | 0 lines in the CI log | passes on the Mac (3/3, 280 of 300 frames 8-bit, host load 36) and in CI |
| F8 "same pid and run" PASS with no run id | an empty run id before or after the switch fails the row with "status unreachable"; `field` returns empty instead of failing, so an unreachable status no longer ends `ndi-loop.sh` under `set -e` before its verdict | `scripts/hil/ndi-loop-selftest.sh` (reselect_to read from the script, fake control client: ok, no signal, restarted, refused, down, down after, down before), in ci-local and CI | "down" row PASS, FAILED | 7/7 cases |

## SYN-BB court suite: sub-suites, manifest, checksums, reduced CI set (card M2-14, D-046)

`notele-tools synth suite SYN-BB [--set ci] --out <dir>` renders the court suite with the turf suite's machinery (`Suite` names the sub-suites; the manifest says which suite it is; `synth verify` checks checksums and, new, every clip's `clip.json` `preset.params` against the manifest and the recipe). Full set 33 clips / 2 100 frames: `bb-ncaa` and `bb-nfhs` in every sub-suite, `bb-nba` as data rows, NFHS at both ends of its length range (`court_length=90ft`, `94ft`) and a `lane_width_outside=16ft` row on `bb-ncaa`; CI set 6 clips / 17 frames, one per sub-suite. Every court shot paints the two generated images of `data/graphics/bb-test.toml` as `LogoShape::Image` (no files in the suite, D-036 c); `eval logo --suite <MANIFEST>` regenerates them from the recorded seeds and measures T-LOGO through every clip's frame 0 camera. `SYN-BB-GATEOFF` adds mount drift, shake, a small bump and a zoom moved, with `view_displacement_px` per frame in `truth.jsonl` and the gate-off expectation of every disturbance derived from it at the 0.75 px fade threshold (round 2: the shake is sized by its truth to a 1.5 px peak median, D-046 e). `SYN-BB-STATIC`'s ncaa and nfhs rows carry lighting flicker (`LightFlicker`, 3 % at 0.12 Hz and 5 % at 7.5 Hz; `light_gain` per frame in `truth.jsonl`, D-046 i). `eval logo --suite` wants one pose per clip not built as a tight shot, counted from the recipes (28 full, 5 CI); such a clip out of view fails the run. `SYN-BB-GLOSS` runs gloss 0 / 0.3 / 0.6 / 1.0 on high side cameras and 0.8 / 1.0 on low end cameras; `eval matte` reads `reflection/NNNNNN.pgm` and reports reflection pixels keyed as occluder as its own number. The region sanity check (2 lanes, 2 three-point areas, 1 centre disc per clip) and the params check fail the suite rather than skip. `eval synline`, `eval matte` and `eval logo --suite` rebuild each clip's court from the manifest's params. `report verify --only <ids>` verifies a sub-run holding exactly those tests; `scripts/ci-local.sh` files the court set's T-SYNLINE and T-LOGO under `<run>.bb` and its T-MATTE under `<run>.bb-matte` (reported, not a gate until M2-15).

Measured (developer evidence, Mac worker host, Apple M4 Max / Metal, 2026-12-13, release build; `NOTELE_DATA` outside the repo, full suite 27 GiB on disk, 4 833 s to render; `df -h ~` before 84 GiB free, after 40 GiB). **Round 2 (review round 1 fixes, binary at 122fd28, logo re-run at f94bfb6):** the full suite was deleted and rendered again from scratch: 33 clips, 2 100 frames, 4 299 files, 29 041 598 534 bytes (27 GiB) in 5 413 s on a host at load average 25 to 75; `synth verify` 33 clips, 0 problems; `eval synline` max 0.0788 px, rms 0.0110, n 2 113 566 (per sub-suite as below); `eval logo --suite` 28 poses wanted (from the recipes) and found, `poses_expected_out_of_view` 0, texel placement 0.00051 px, 12 / 12 images; `eval matte` unchanged (`field_holes` 0.618, reflection-as-occluder 0.612). Changed rows: `SYN-BB-GATEOFF/bb-nfhs-shake-s2504` truth median peaks at **1.500 px** (grid max 2.48 px), first frame over 0.75 px is 18, gate-off 18 to 90 derived from it (`amp_rad` 0.001754); `SYN-BB-STATIC/bb-ncaa-static-flicker-s2101` `light_gain` 1.000 to 1.020 over its 60 frames (3 % at 0.12 Hz), `bb-nfhs-static-flicker-s2102` 0.950 to 1.050 (5 % at 7.5 Hz); every other GATEOFF clip's derived gate-off starts at its first frame over 0.75 px (bump s2501 36, s2509 18; drift s2503 42, s2506 55; zoom s2505 45; mount shift s2502 36).

| Check | Limit | Value |
|---|---|---|
| `synth suite SYN-BB --out "$NOTELE_DATA/synth/SYN-BB"` (full) | PASS, every clip's region check and T-FILEIO | 33 clips, 2 100 frames, 4 299 files, 29 041 594 260 bytes; reprojection max 0.00513 px (MOTION), fallback_px 0; PASS |
| `synth verify "$NOTELE_DATA/synth/SYN-BB/MANIFEST.json"` (full) | 0 problems | 33 clips, 0 problems; PASS (checksums incl. `reflection/`, params per clip) |
| `eval synline "$NOTELE_DATA/synth/SYN-BB"` (full; ACCEPTANCE `SYN-BB` <= 0.1 px) | max <= 0.1 px, >= 100 samples, arcs measured | 33 clips 2 100 frames, n 2 113 656 (arcs 1 024 726), **max 0.0788 px** (MOTION whip s2203), rms 0.0110 px; per sub-suite max: STATIC 0.0604, MOTION 0.0788, OCCL 0.0668, GLOSS 0.0616, GATEOFF 0.0637, AMBIG 0.0535; GPU vs analytic 0.0771, generator vs analytic 0.0051; 317.5 s |
| `eval logo --suite "$NOTELE_DATA/synth/SYN-BB"` (full) | T-LOGO: texel placement <= 0.05 px, 0 misses, images loaded == expected, 0 refused | 33 clips with logos (28 poses, 5 tight shots with the logo regions out of view, reported); texel_placement_max 0.00051 px, misses 0, pixels 1 795 344, graphics_drawn 48, images_loaded 12 / 12, refused 0; PASS |
| `eval matte "$NOTELE_DATA/synth/SYN-BB"` (full, OCCL + GLOSS) | T-MATTE (reported; the colour keyer has no hardwood preset until M2-15) | 10 clips 585 frames, footprint 993 450 405 px: `occluder_painted` 0.0118 (limit 0.005, FAIL), `field_holes` 0.618 (limit 0.02, FAIL), integrity counts all 0; **reflection** (D-038 d): 248 504 937 px under a reflection mask, 198 749 965 of them keyed occluder (hard); weight 13 854 292 px of which keyed occluder 8 480 731 (0.612); per clip `reflection_as_occluder_of_reflection` 0.38 (g1.0 high side) to 0.70 (g1.0 low end pan) |
| `reflection_mean` per clip (truth.jsonl, mean over frames) | reported (D-046 c) | gloss 0: 0; 0.3: 0.0053; 0.6: 0.0073; 1.0 high side (s2404): 0.043; 0.8 low end (s2406): 0.015; 1.0 low end pan (s2410): 0.025; OCCL rows at 0.3: 0.0058 to 0.0068 |
| CI set: `synth suite SYN-BB --set ci`, `synth verify`, `synth verify --regenerate --clip SYN-BB-STATIC/bb-ncaa-static-s3101` | PASS / 0 problems / byte-identical | 6 clips, 17 frames, 52 files, 235 459 347 bytes; verify 0 problems; regenerated clip identical; in `scripts/ci-local.sh` the block (generate, verify, regenerate, synline, logo, matte) took 233 s in a debug build and is now run in release |
| CI set `eval synline` | max <= 0.1 px | n 13 083 (arcs 6 331), max 0.0661 px, rms 0.0114; per sub-suite STATIC 0.0519, MOTION 0.0615, OCCL 0.0506, GLOSS 0.0532, GATEOFF 0.0661, AMBIG 0.0389 |
| CI set `eval logo --suite` | T-LOGO as above | 6 clips, 5 poses (AMBIG tight shot out of view), texel_placement_max 0.00048 px, misses 0, pixels 312 112, images 8 / 8 |
| CI set `eval matte` | reported | `field_holes` 0.639 (FAIL by design before M2-15); reflection 1 470 256 px under mask, 1 057 890 keyed occluder; s3301 (gloss 0.3) 93 %, s3402 (gloss 1.0 low end) 56 % |
| turf suites byte-identical (`SYN-P1 --set ci --only SYN-STATIC`, `origin/main` aeaaa2b vs this branch) | same bytes | 6 files SHA-256 identical (`clip.mov`, `clip.json`, `truth.jsonl`, 3 `matte/*.pgm`); manifest entry differs only by the new court-only keys (`params: []`, `reflection`, `view_displacement`, `image_logos: []`, `check_problems: []`, and from round 2 `light_flicker: null`); rechecked at round 2 with the round-2 binary against the same `origin/main` aeaaa2b output: 6 files identical (`clip.mov` 28aabd4c0738…, `truth.jsonl` ba208c54d131…) |
| `cargo test -p notele-tools synth::suite` | 0 failed | 7 passed, 2 ignored (diagnostics): ids unique and every sub-suite covered for both suites and sets, seed ranges disjoint, every recipe builds and tight shots frame what they claim, court presets / params / gloss levels covered, low end gloss seeds produce low end mounts. Round 2 adds `locked_court_gate_off_matches_the_truth` (fails on e69caaf: `bb-nfhs-shake-s2504` frame 18 gated at a truth median of 0.42 px), `static_court_rows_flicker`, `logo_poses_wanted_come_from_the_recipes`, `synth::tests::court_flicker_scales_the_lit_floor_by_the_frame_gain` and `logo::tests::suite_poses_come_from_the_recipes_and_a_lost_view_fails`; whole `notele-tools` release test 191 passed, 3 ignored |
| F2 negative control (round 2): the CI set's OCCL clip's frame-0 camera tilted 1.2 rad off the court in a copy | e69caaf PASS (wants the 4 poses it found); round 2 FAIL | e69caaf `eval logo --suite` rc 0, `poses = 4 (>= 4: ok)`; round 2 rc 1, `poses = 4 (>= 5: FAIL)`, `poses_expected_out_of_view = 1 (== 0: FAIL)`, ALARM on the clip; untouched set rc 0, 5 poses |
| `cargo test -p notele-tools report::` | 0 failed | 24 passed incl. `verify_only_checks_a_sub_run` |
| contact sheet | GLOSS at >= 960 px tiles | `docs/img/m2-14-gloss-contact-sheet.png`: 2 880 x 1 080, 960 x 540 tiles; top row full frames gloss 0 / 0.6 / 1.0 (s2401 / s2403 / s2404, frame 30), bottom row 960 x 540 full-resolution crops centred on the reflection mass (s2404 high side g1.0; s2406 low end g0.8; s2410 low end g1.0); generated images only |
| `scripts/ci-local.sh` (whole script, this host) | green | both runs (before and after the rebase on main 5a372cb) green except T-IPC's `stress_frame_ring_writer_timing_unchanged_by_a_stalled_reader` (26.8 ms and 34.7 ms publishes while other workers rendered on the same host, load average up to 69; `crates/ipc` untouched); green on GitHub (next table) |

CI evidence (GitHub Actions `ubuntu-latest`, lavapipe / llvmpipe, LLVM 22.1.2, Mesa 26.2.4; run 49167896311 on 779bfae, job "fmt + clippy + test (lavapipe) + gates" green in 17 min 20 s; checksums made on that runner and compared only there, D-022 e):

| Check | Limit | Value |
|---|---|---|
| `synth suite SYN-BB --set ci` + `synth verify` + `--regenerate` (release) | PASS / 0 problems / byte-identical | 6 clips, 17 frames, 52 files, 235 459 336 bytes in 76.1 s; region check and T-FILEIO PASS on every clip; verify 0 problems; regenerated `SYN-BB-STATIC/bb-ncaa-static-s3101` identical |
| whole `SYN-BB` block in ci-local (generate, verify, regenerate, synline, logo, matte) | under 5 min | **145 s** |
| T-SYNLINE (court), sub-run `<run>.bb` | max <= 0.1 px | **max 0.0661 px** (GATEOFF), rms 0.0114, n 13 083 (wide 10 310, thin 2 773 max 0.0322; arcs 6 331 max 0.0661); per sub-suite max / rms / n: STATIC 0.0519 / 0.0159 / 1 845, MOTION 0.0615 / 0.0118 / 3 054, OCCL 0.0506 / 0.0088 / 1 821, GLOSS 0.0532 / 0.0094 / 2 962, GATEOFF 0.0661 / 0.0109 / 3 069, AMBIG 0.0388 / 0.0120 / 332; clean-pass mismatches 0; PASS |
| generator reprojection per sub-suite (max px; thin count) | <= 0.05 px | STATIC 0.00220 (0), MOTION 0.00161 (854), OCCL 0.00203 (0), GLOSS 0.00165 (1 336), GATEOFF 0.00199 (583), AMBIG 0.00526 (0) |
| generator `fallback_px` / `unusable_px` per sub-suite | reported | `fallback_px` 0 everywhere; `unusable_px` 0 except GLOSS 7 481 760 (the low end camera sees past the floor towards the horizon; counted per pixel and subframe, so it can exceed the frame's pixel count) |
| T-LOGO `eval logo --suite`, sub-run `<run>.bb` | texel placement <= 0.05 px, 0 misses, >= 5 poses | texel_placement_max 0.00044 px, misses 0, 5 poses (AMBIG tight shot out of view), pixels 312 112, images 8 / 8, refused 0; PASS |
| T-MATTE on `SYN-BB` (sub-run `<run>.bb-matte`, not a gate) | reported | `field_holes` 0.639 (FAIL by design before M2-15), `occluder_painted` 0.0036; reflection 1 470 256 px under the mask, 1 057 890 keyed occluder (hard), weight ratio 0.617 (s3301 gloss 0.3: 0.93; s3402 gloss 1.0 low end: 0.56) |
| T-IPC and every other gate | green | green on the clean runner |

Round 2 CI evidence: GitHub Actions run 49185649532 on f94bfb6, both jobs green, `ci-local: PASS`, `report verify` 15 reports and 2 (`.bb`) reports, 0 problems; `SYN-BB` block **157 s**; T-SYNLINE (court) max 0.0661 px, n 13 083 (unchanged, the CI set's clip files are byte-identical to round 1); T-LOGO 5 poses wanted from the recipes and found, `poses_expected_out_of_view` 0, texel placement 0.00044 px. (Run 49182249718 on e9a53a4 failed T-CONV.static: the new type `SuitePoses` used the core-reserved word "poses"; renamed `LogoViewTally` in f94bfb6.)

Not in M2-14 (other cards): the hardwood keyer and the reflection threshold on T-MATTE (M2-15); T-STILL / T-WRONG thresholds and the range sweeps on the GATEOFF truth (M3-07). Lighting flicker is a single gain per frame on the court lights (D-046 i): no per-lamp phase, no spatial pattern, no rolling-shutter banding. Not proven here: `SYN-BB-MOTION` frames take 3 to 5 s each in release on this host (K up to 32 subframes) so the full suite is an 80 min render, not a CI artefact; the full suite was rendered once per review round and never compared byte for byte between renders (determinism is proven on the CI set by `--regenerate` and on M2-11's Prove clip, not on every full clip).

## Control core for the first use: `notele-control`, HTTP + WebSocket API, Companion button set (card M5-10, D-031 g, D-040)

What shipped. `notele-api` (new crate, `notele-control` binary, `--config <toml> [--check] [--seconds N]`): `config.rs` (`format = "notele-control"`, schema 1; bearer token in a file by path; non-loopback bind refused without a token unless `allow_insecure_bind`), `show.rs` (`format = "notele-show"`: sport file + preset, graphics file(s) + images dir, loaded through `notele-core`'s sport and graphics loaders into a `SceneSnapshot`; every problem located `file:line:col`, a refused show leaves the previous one loaded), `state.rs` (pure operator state: show, graphics taken/out with fade frames, output mode normal/clean, alarms with thresholds, event log, revision; `if_revision` check), `api.rs` (the `ROUTES` table, 24 routes, the hub, handlers), `http.rs` (HTTP/1.1, keep-alive, 1 MiB body cap), `ws.rs` (RFC 6455 server side), `digest.rs` (SHA-1 + base64 for the accept key, in-crate), `openapi.rs` (OpenAPI 3.1 generated from `ROUTES`, served at `GET /api/v1/openapi.json`), `render_link.rs` (control listens; the render connects and gets scene snapshots and gate thresholds, sends gate reports), `vcore.rs` (client of the video core's §13.4 control socket, typed errors), `server.rs` (blocking accept, one thread per connection, poller: core status at 10 Hz, render link at 100 Hz, event push, `/metrics`, control status block when `shm_prefix` is set; a request or WebSocket upgrade carrying an `Origin` not in `[api] cors_origins` is refused 403 before anything else, and no response carries `Access-Control-Allow-Origin: *`, D-040 i). A request that needs the core (CLEAN, NORMAL, sources) runs its state step and render publish under the hub lock, the core round trip outside it in request order, then the reply (D-040 e). `notele-ipc`: `scene` and `vcore` codecs moved in from the engine (shared by the three processes), `Conn::recv_wait` (`poll(2)`, non-real-time clients only). `scripts/api-smoke.sh --subset first-use` (the card's Prove): real `notele-control` with a show built from `data/sports/basketball.toml`, `data/graphics/bb-test.toml` and `testimage` outputs, against a real `notele-video` (null output, control socket) in two legs with the same checks: the debug core on its sim input, then a recorded clip, end to end (review round 3, C1): the release core (`--features file`) records about 600 frames of 1080p59.94 ProRes HQ from its sim input into the work dir, a second release core plays that file (`input.kind = "file"`) while the button set runs, must still be playing when the last button is done, and must then end by itself having read every frame of the file; the clip is deleted when the leg ends and on any exit (`--keep` included). Without GStreamer the clip leg prints `NOT RUN` and the script exits 3, not 0 (`--require-gstreamer` makes that a FAIL). `docs/control/COMPANION.md`: the Companion generic-HTTP setup and the five keys (TAKE 8, OUT 16, CLEAN 32, NORMAL 31, SEEN 24).

Measured (Mac worker host, Apple silicon, debug build except the smoke's clip leg, which runs the release core; developer evidence).

| Check | Limit | Value |
|---|---|---|
| `cargo test -p notele-api` | 0 failed | 38 unit + 7 end-to-end (real server on loopback, stand-in core on a Unix socket, stand-in render on the render link, a show on disk with a real PNG, Companion-shaped requests, the event socket; foreign-origin refusal; CLEAN against a core that never answers; CLEAN/NORMAL order across threads; NORMAL then CLEAN across threads at 150 ms and 10 ms core speed, the CLEAN wins), 5 of 5 runs |
| `cargo test -p notele-ipc` | 0 failed | 40 (was 33): scene/vcore codecs, `recv_wait` timeout / arrival / closed |
| `bash scripts/api-smoke.sh --subset first-use` | PASS | PASS, 3 of 3 runs on ce471b7 (`--require-gstreamer`, load 41 to 58), two legs. Sim leg, 62 checks: 401 without / with a wrong token; autoload; graphics listed with images loaded; wrong-sport show refused and located; missing-image show refused and located; TAKE / OUT / CLEAN / NORMAL / SEEN; TAKE idempotent; `if_revision` stale 409; TAKE during clean 409 `clean_on`; NORMAL leaves graphics out; sources `not_available` (no NDI input); event log; OpenAPI document; metrics; WebSocket 101 and first message is the state; core still running after the button set. Clip leg, 66 checks: the clip recorded (600 of 600 frames, 557 MiB ProRes HQ, deleted after), the same button set against the core playing it, the core still playing after the last button, then ending by itself with exit 0, `input=file`, and all 600 frames read. CLEAN HTTP to core-confirmed: sim 40.5 / 23.7 / 28.3 ms, clip 44.7 / 23.4 / 44.9 ms (bound 3 frames = 50 ms). One earlier series on the pre-merge commit: 2 of 3, the failing run was the sim leg's CLEAN at 51.7 ms (debug core, load 12 after a 38 spike); the clip leg passed all three. Without GStreamer (empty plugin path): `NOT RUN [clip]`, exit 3; with `--require-gstreamer`, exit 1. SIGTERM during the clip leg: exit 143, work dir and clip removed, no core or control left |
| CLEAN, HTTP request to the core's confirmed reply (`MIX_DISABLE` applied) | 3 frames (50 ms) | 15.1 / 20.4 / 22.7 ms over the three runs; 10 back-to-back presses 5 to 31 ms. Control's own share is about 0.2 ms (keep-alive `GET /health`, 10 of 10); the rest is the core's 5 ms control poll (M4-02 `control::POLL`) and macOS scheduling. The mix flag takes effect at the core's next frame regardless |
| CLEAN against a core that accepts and never answers (review round 1, F2): all-out scene at the render, from the request being sent | 1 frame (16.7 ms) | 5.0 / 2.7 / 1.9 ms over three runs (was 809 ms on the first cut: the publish waited for the 500 ms core timeout under the hub lock). `GET /health` during that CLEAN 0.84 / 0.20 / 0.92 ms (was 0.9 s). The CLEAN reply itself still waits for the core's verdict: 200, mode clean, `video_core: "mix disable not confirmed: no reply within 500 ms"`, in 0.79 to 0.82 s |
| Foreign-origin browser page on the token-less loopback bind (review round 1, F1) | refused | `OPTIONS /take`, `POST /take` (JSON and text/plain), `GET /state`, `Origin: null`, and the `/events` upgrade with `Origin: http://evil.example` → 403 `forbidden_origin`, nothing taken, no `Access-Control-Allow-Origin` on any response; the same requests with no `Origin` (Companion shape) → 200 / 101 unchanged; a listed origin → allowed with its own origin echoed. On the first cut the same test gets 204 / 200 / 101 |
| NORMAL then CLEAN pressed while the NORMAL waits for the core (review round 2, F3) | CLEAN wins | 150 ms stand-in core, presses 20 ms apart, 2 rounds; 10 ms core, 3 ms apart, 5 rounds: CLEAN reply 200 mode `clean`, NORMAL 409 `superseded_by_clean` (or 200 when it finished before the CLEAN began), `/output` clean with the mix off, no `mix_disabled` alarm, TAKE 409 `clean_on`, core sees ENABLE then DISABLE each round. On f7b8563 both tests fail 3 of 3 runs (CLEAN reply read `normal`) |
| `GET /health`, `POST /take` (no core round trip), new connection each | — | 0.3 to 0.6 ms after the first request (the first is 9 ms: thread start) |
| CLEAN with the video core down | state changes, alarm | 200, mode clean, `video_core` carries the connect error, alarm `vcore_unreachable` red; NORMAL then 503 `video_core_unavailable` (live smoke of the binary without a core) |
| `cargo clippy --workspace --all-targets -- -D warnings`, `cargo fmt --check` | 0 | 0 |
| `cargo test --workspace` | 0 failed | 0 failed (14 suites) |

Accept, as the card states it: API contract tests from the OpenAPI document: the document is generated from the same `ROUTES` table as the router and a test fails if either misses a route; the end-to-end test and the smoke drive every documented route. Emergency clean takes graphics off within one frame even with render stopped: the e2e test and the smoke run with no render process; control's part is sub-millisecond, and the measured HTTP-to-core-confirmed time (above) is 1 to 2 frames on this host, dominated by the core's poll, so the "one frame" bound holds for control and is reported, not claimed, for the pair. A show with a missing image or a graphics file for another sport is refused with a located error: unit tests and two smoke checks. The button set drives a recorded clip end to end in a scripted test: met by the smoke's clip leg. The release core records a ProRes HQ clip into the smoke's work dir (the repo carries none; the core makes one), a second release core plays it while the full button set runs, and the leg fails unless the core is still playing after the last button and then ends by itself having read every recorded frame. The clip leg needs GStreamer; without it the smoke prints `NOT RUN` and exits 3, which is not a PASS. A debug core cannot read 1080p file input in real time, so the clip leg always uses the release core. (An earlier version of this paragraph said a recorded clip was not possible here; that was wrong, review round 3 C1.)

Not in M5-10 (other cards): the full API, persistence, staged game state, entry buffer, undo (M5-01); live Companion feedback and a module (M5-08); NDI listing and selection in the core arrived with M4-07 (merged into this branch: the API lists the senders' names and maps a refusal to 503 `not_available` with the core's reason); a first list can take the core 1.5 s, longer than the API's 500 ms request wait, and holds a CLEAN queued behind it for up to that wait, so listing without delaying `MIX_DISABLE` is M4-12's; the render process consuming the render link (M4-04); systemd units and socket paths (M4-05). Two of the Outcome's status items wait for the cards that produce them (review round 3, C2). **Stillness:** the stillness check and `CutReason::CameraMoved` are M3-07's (SPEC §7.6). A new cut reason is a new value of the `CutReason` wire enum in `notele_ipc::scene`, so it lands with a `PROTOCOL_VERSION` bump; control's cut-reason names (`state.rs`, an exhaustive match, so the build fails until it is named) gain it in the same change, and a stillness cut then shows per graphic in `/graphics` and `/state` like every other cut reason. **Image load:** loading a show's images off the frame path, with its alarm, is the render's (M4-04). The render link's `GATE_STATUS` report (`GateReport`) carries no image-load state yet; M4-04 adds it to that report (a wire change, so also a `PROTOCOL_VERSION` bump) and control turns it into a per-graphic image state and an alarm. Until then control reports only what it checks itself: a show with a missing image is refused at load with a located error. Not proven here: **Caleb's Companion/Stream Deck run (pending Caleb; steps in docs/control/COMPANION.md)**; Linux timings (every number above is macOS); the control status block read by a consumer (written when `shm_prefix` is set, read by nothing yet); a hold-to-fire NORMAL key in Companion (documented as a Companion setting, not tested).

## RT hardening: ancillary pool, fault paths, file encoder (card t_44237364, audit A11 + A12, D-041)

Developer evidence, Mac worker host (Apple M4 Max, macOS 26.3), debug builds, sim input, check / null / file outputs. Base main 5a372cb.

### Measured

Allocations and deallocations on RT threads (`notele-cap`, `notele-out`), counted by the test-only allocator of D-035 e:

| Path | Before (main 5a372cb) | Now | Test |
|---|---|---|---|
| Ancillary flood past the 64-packet pool | 2 allocations, 0 deallocations decoding 65 packets (audit `anc-limits.log`) | 0 / 0 at 70 packets a frame through the core; 8 packets a frame dropped and counted (6 refused by the pool, 2 past the 16 KiB ring payload), 960 over 120 frames in the summary, seen live in the status payload | `video_rt_alloc.rs` `ancillary_overflow_is_refused_and_counted_without_allocating` |
| Sim input faults (no signal, wrong format, timeout) with ancillary data and 16 audio channels | 4 allocations, 4 deallocations (audit `rt-allocator-faults.log`) | 0 / 0 over 240 frames, 27 faulted, check output 0 bad frames | `video_rt_alloc.rs` `rt_threads_do_not_allocate_across_input_faults` |
| File sink, output-thread side, with a slow (30 ms) encoder that allocates per frame | encoder called on `notele-out` | 0 / 0; the encoder asserts it never runs on an RT thread; frames it cannot keep up with are dropped and counted (`device_slipped`) | `video_rt_alloc.rs` `file_sink_output_thread_does_not_allocate_or_wait` |
| Real GStreamer file output (feature `file`, 1080p v210, 120 frames) | 0 Rust-heap allocations (audit `rt-allocator-file.log`), but `FileOutput::present` (GStreamer buffer per frame, a 1 ms poll/sleep loop on a full encoder queue) on `notele-out` | 0 / 0; no RT thread calls GStreamer for the file output; 123 presented, 123 encoded, 0 dropped on this host | `video_rt_alloc.rs` `real_file_sink_output_thread_does_not_allocate` |

The readiness audit's own allocator probe (`audit-t_865b2905/probe.rs`, same configs), run verbatim against this card's base main 5a372cb and, with its `anc` case adapted to the `AncBuf` API (`core` unchanged), against this branch (head a2dd1aa); release builds:

| Probe | main 5a372cb (same as the audit's aeaaa2b) | This branch |
|---|---|---|
| `anc`: decode 65 short packets into the pool | 2 / 0, pool grown to 65 | 0 / 0, 64 kept, 1 refused, pool still 64 (100 packets: 0 / 0, 36 refused) |
| `core rt-null.toml` (sim, ancillary off, null) | 0 / 2 | 0 / 0 |
| `core rt-file.toml` (sim, real v210 file output) | 0 / 2 | 0 / 0; 15 presented, 15 encoded, 0 dropped |
| `core rt-faults.toml` (ancillary on, 16 ch, three faults) | 4 / 4 | 0 / 0 |

Each guard fails when its fix is undone (mutation run; the probe, its configs and `mutations.log` are in the org's review folder `notele/reviews/t_44237364-evidence/`): the pool allowed to grow, 7 RT allocations; the sim no-signal path reallocating the pool, 780 RT allocations (and the io test `scripted_faults_keep_the_anc_payloads` sees the payload move); the encoder run on the output thread, the RT-thread assertion panics on `notele-out`; `enc.dropped` discarded again, the summary counts 720 instead of 960.

### Proven

- On the Mac developer class with the sim input: no allocation or deallocation on an RT thread across input faults, with ancillary data enabled, under an ancillary flood, and with the file output; ancillary drops are counted (`anc_dropped`), alarmed (log code 9, once per episode) and reported in the summary and the status-block payload (`NVX1`, D-041 c).
- The file output's encoder never runs on an RT thread; the output thread never waits for it.

### Not proven

- GStreamer's own C allocations are not visible to the Rust allocator; for the file output what is proven is where GStreamer runs, not what it allocates.
- The real NDI backend's RT paths keep the guard of D-039 g (`ndi_input_and_output_rt_threads_do_not_allocate`, test sources into `fakesink`s); a live sender and a real `ndisink` wait for Caleb's NDI runtime (M4-07 pending rows). NDI carries no ancillary data (D-039 c).
- SDI (M4-09): real ancillary sources against the 64-packet bound, the capture backend's own RT paths.
- Timing on the target Linux + NVIDIA machine; the encoder thread's effect on output lateness under a real 1080p59.94 ProRes or H.264 encode load.

## Court intake and annotation tooling (card M2-13a; D-042, D-043, D-044, D-045)

Footage-free half of M2-13 (D-042): everything Caleb's court clips need except the clips. Real-footage items stay required and pending (M2-13b; re-pointed to the first delivery by D-053, see "The first court delivery is final for first use"). Developer evidence, Mac worker host (FFmpeg 9.0.2 as a child process, GStreamer 1.28.8), 2026-12-13; generated media under `$NOTELE_DATA/m2-13a/`, outside git.

### Readiness-audit findings closed here (audit of `main` at aeaaa2b)

| Finding | Commit | Test that fails on `main` |
|---|---|---|
| A2 court wrong point (bb-ncaa seed 1, frame 90, 0.721 px) | 201cf79, 93cdcaf, 85b145e | `annotate::tests::a2_a_sample_at_a_tangent_junction_is_not_misplaced`, `snap_crossing_refuses_shallow_stepped_or_mixed_crossings` |
| A3 lighting `indoor` refused | 3ce0ed5 | `check-testdata.sh --self-test` case `indoor` |
| A7 intake passes files FileInput refuses | 3ce0ed5, 9ec8983 | `ingest::tests::the_footage_directory_takes_only_the_internal_format`, `an_8_bit_420_source_stays_described_as_such_in_the_manifest_row`; self-test `probe-raw-camera` |
| A8 annotation and intake open what the engine refuses | 9ec8983, 1645f1e | `ingest::tests::the_audit_matrix_on_canned_probes`, `patched_v210_fixtures_are_judged_as_the_audit_matrix_says`, `rotated_anamorphic_and_variable_rate_files_are_refused_end_to_end`; `annotate::tests::a8_a_video_file_is_judged_before_it_opens`, `a8_a_video_file_needs_a_sport` |
| A9 empty manifest, ffprobe absence, subfolders, names | 9ec8983 | self-test `empty-req`, `subfolder`, `upper-ext`, `spaces`, `probe-tools-noffprobe`, `probe-tools-noclassifier` |
| A10 annotation not bound to preset or content | e4c9dca; `check --clip` on a video file in this PR | `annotate::tests::reopening_refuses_another_preset_clip_params_or_geometry`, `a_version_one_file_is_checked_but_not_continued`, `split_is_fixed_and_required_on_demand`, `check_against_a_clip_refuses_another_identity`, `check_against_a_video_file_binds_its_identity` |
| A14 timecode not carried | 9ec8983 | `ingest::tests::ingest_records_the_source_timecode_and_frame_maps_a_timecode_to_a_clip_frame`, `drop_frame_timecodes_agree_with_ffmpegs_over_a_drop_and_a_non_drop_minute` |

### Court annotation sweep (D-044)

Ten `synth --preset bb-ncaa|bb-nfhs` clips (60 frames, the audit clip 120; static, pan and mixed motion; 0 to 8 occluders; gloss 0 or 0.3; light and dark boundary and arc paint), `annotate simulate` on **every frame** through `clip.mov` and FFmpeg, seeds 1, 2, 3, click error 3 px and 5 px (60 runs, annotate code at 85b145e; the placement code is unchanged since).

| Click error | Placed positions over 0.5 px | Stripe crossings (max px) | Arc crossings (max px) | Line samples (max px) | Arc samples (max px) |
|---|---|---|---|---|---|
| 3 px | **0** | 361 (0.327) | 1275 (0.394) | 20 163 (0.353) | 3340 (0.298) |
| 5 px | **0** | 311 (0.342) | 1065 (0.378) | 17 866 (0.353) | 2919 (0.301) |

- The audit clip (bb-ncaa seed 1, mixed motion, 6 occluders, gloss 0.3, all 120 frames): at 5 px, 1369 / 1395 / 1364 placed, max 0.253 / 0.260 / 0.238 px.
- Refused 29 % to 79 % of clicks per clip (static light court lowest, dark-paint pans highest). `bb-nfhs-pan-dark-s12` (a tight pan on the centre circle, focal 4241 px) places nothing (100 % refused: no stripe found, smeared edges) and `simulate` reports FAIL for too few positions, as `SYN-MOTION/nfl-pan-flat-s205` does on SYN-P1: coverage, not accuracy.
- SYN-P1 regression (20 clips, every frame, seeds 1 to 3, 3 px): max 0.472 px (the M2-02 figure), refused 43.0 %; counts and maxima identical to the M2-02 table for 19 of 20 clips (`ncaa-mount-shift-crown-s404` places 10 or 11 fewer: shallow stepped crossings now refused, maxima unchanged).
- Debug keep-lone run (5 px, seed 1): ten lone first samples over the limit (0.63 to 0.80 px arc first samples, 5.7 to 6.0 px hintless first clicks), all dropped in normal operation by the two-samples rule and absent from the runs above.

### Camera-file intake (D-045)

Two synthetic court clips (bb-ncaa seeds 7 and 11, 120 frames, v210) encoded by FFmpeg into each camera format, then `ingest check` and `ingest` (release, `--features fileio`):

| Camera format | Verdict | Ingest | Frames | vs original v210, max Y / mean Y (10-bit codes) |
|---|---|---|---|---|
| ProRes 422 HQ, tagged or untagged | ACCEPT (untagged: BT.709 assumption noted) | remux, decode bit-identical to the camera file | 120 = 120 | 55 / 1.38 (the camera encode's own loss) |
| H.264 High 4:2:0 8-bit, 76 to 78 Mb/s | ACCEPT | transcode | 120 = 120 | 155 / 2.90 |
| H.264 High 4:2:2 10-bit, 70 Mb/s | ACCEPT | transcode | 120 = 120 | 125 / 2.70 |
| HEVC Main 4:2:0 8-bit, 100 Mb/s | ACCEPT | transcode | 120 = 120 | 62 / 2.59 |
| HEVC Rext 4:2:2 10-bit, 99 Mb/s | ACCEPT | transcode | 120 = 120 | 60 / 2.31 |
| 1080i (ProRes, H.264), 1080p50, 1080p60.00, 720p59.94, H.264 at 14 Mb/s, ProRes LT, ProRes 4444, full-range H.264, BT.2020 | REFUSE, each naming the camera setting | nothing written | - | - |

A one-pixel shift of the same file measures 744 to 755, so no geometric change is hidden in the differences above. T-FILEIO on every ingested file: 120/120 frames, FFmpeg and GStreamer decodes agree, profile HQ. The ingested clips annotate as their v210 originals do (`annotate simulate`, five frames each: max 0.19 to 0.25 px on every format). Unit tests: `ingest::tests`; `check-testdata.sh --self-test` runs the classifier on ffmpeg-written fixtures.

**Track timescales (review r1, F1).** A regular 59.94 file at a track timescale that cannot hold 1001/60000 s gets an ffprobe average a tick off 60000/1001; 3a0de28 refused it as variable frame rate. Measured with FFmpeg 9.0.2 (120 frames of testsrc2, libx264 and prores_ks, `-video_track_timescale`):

| Timescale | avg_frame_rate | Packet intervals (ticks) | Verdict now | Ingest |
|---|---|---|---|---|
| 60000 | 60000/1001 | 1001 | ACCEPT | 60000/1001 (unchanged) |
| 24000 | 60000/1001 | 400, 401 | ACCEPT | 60000/1001 on both rates |
| 90000 | 10800000/180181 | 1501, 1502 | ACCEPT, rounding noted (1.00 tick; 121 frames with B-frames 0.50) | 60000/1001 on both rates, every interval 1001/60000; ProRes remux decode bit-identical; T-FILEIO incl. GStreamer (`files_at_90k_and_30k_...`) |
| 30000 | 3600000/60061 | 500, 501 | ACCEPT, rounding noted (1.00 tick) | as 90000 |
| 600 | 72000/1201 | 10, 11 | ACCEPT, rounding noted (0.20 tick) | ProRes remux 60000/1001 on both rates, 120 frames (release binary without `fileio`: ffprobe checks only) |

The average may sit within 1.5 ticks of 60000/1001 over the file, and only when packet intervals were read; the intervals decide variable frame rate (tolerance max(0.1 ms, one tick)). Uneven intervals, a dropped or doubled frame and an average two ticks off stay refused. The footage directory demands exactly 60000/1001 on both rates, so such a file there says to ingest it. Tests failing on 3a0de28: `a_5994_file_at_a_timescale_that_rounds_its_average_is_not_variable_frame_rate`, `files_at_90k_and_30k_timescales_are_accepted_and_ingested_at_exactly_5994`, the two command-line tests; guard: `an_average_further_off_than_rounding_or_irregular_intervals_stay_refused`; self-test 90 kHz ProRes and 30 kHz H.264 fixtures.

**Camera extensions in the footage directory (review r1, F2).** A top-level `.MTS`, `.m2ts`, `.mkv` or `.avi` (any case) now fails with "ingest it", using the subfolder rule's extension list; 3a0de28 passed it silently. Self-test cases `top-MTS`, `top-m2ts`, `top-mkv`, `top-AVI`.

### Not proven (M2-13a)

- Any real camera file or real court picture (M2-13b): the snap thresholds, the dark-paint rule and the 50 Mb/s bar (removed by D-051) on real paint and real encoders. *(The first delivery arrived 2026-12-16 and is final, D-053; the thresholds were not retuned on it, see "The first court delivery is final for first use".)*
- HQX end to end: FFmpeg has no HQX encoder, so only canned probe data and the 16-to-10-bit mapping are measured.
- Real-camera container quirks (edit lists, `tmcd` tracks with a non-zero start, vendor atoms) beyond what ffprobe reports for FFmpeg-written files.
- At a coarse timescale (1/600) a short clip cannot tell 59.94 from 60.00 by its average (the difference is about a tick per 2 s); such a file is judged on its declared `r_frame_rate`, and from about 2.5 s on the average refuses it. Conversely ffprobe guesses `r_frame_rate` 60/1 for a 15-frame 59.94 clip at 1/600, so a very short coarse-timescale clip is refused as 60 fps (120 frames read correctly).
- A click just past a tangent junction is not refused by the snap; `simulate` avoids it and the RUNBOOK tells the annotator.
- Measured on this Mac only: the Linux CI run is the gate of record.

## M2-03 venue, mount and lens calibration: synthetic proof (2026-12-14)

**Synthetic proof: PASS on both presets. Real-footage acceptance (T-ACC-REAL, court): PENDING M2-13b** (Caleb's annotated clips, D-042). Nothing below is a real-footage result. *(Re-pointed by D-053: measured on the first delivery in "M2-03 on the first court delivery" below; what that set cannot show is listed in "The first court delivery is final for first use".)* *(M2-13b is done since 2026-12-28 (D-067): the restored set M2-03 real measured is `REAL-ANN-BB`.)*

### What landed

- `notele-core::venue`: the calibration types (`CalInput`, `CalFrame`, `FrameRole::{Sweep{sweep}, Locked{shot}, Moving}`, `Calibration`, `FixedPoseFit`, `CrownFit`, `CalSettings::DEFAULT`), the joint solver (`venue::solve::calibrate`, dense Levenberg-Marquardt in `venue::lm`) and `solve_frame_pose` (one frame hand-fitted with mount, lens and surface fixed). One joint fit of the mount (rotation centre, roll, pitch, nodal offset), a signed crown height, a principal point per optic, per-sweep-step focal and radial distortion (sweep frames share the locked head's pan and tilt, so the zoom centre fixes the principal point), one pose per locked shot and per moving frame. Residuals are point 2D and line/arc samples as signed distance to the **supporting** line or circle (not extent-clamped), as the M2-13a review asked; after each fit a curve sample whose ray lands more than 0.10 m past its marking's painted extent is dropped and counted, and >5 sigma outliers are dropped and counted. The crown is adopted only when h > 2 se and h > 5 mm (SPEC §4.2, D-031 h); otherwise a Flat refit is published. Lens profiles are built from the sweep steps (returning holds within 1 % of focal merge into one knot by inverse variance), and the written focal range runs 1 % past the fitted end steps (`focal_end_ratio`, D-049: a shot at the zoom's mechanical stop fits a fraction of a pixel either side of the sweep's own stop); each profile is checked with `LensProfile::check` and with corner undistort at 64 log-spaced focals across the **whole** written range (the M1-02 carry). Reported standard errors and covariances come from one two-component error model (D-049): independent click noise plus a bias shared by a marking's samples within one image (a locked shot, a sweep hold), its size estimated by exact moment equations that account for what the fit absorbs, and never below the snap's own measured pixel-phase bias (0.05 px). A fixed pose's covariance is that shot's block of the joint covariance (so it carries the mount's and lens's own uncertainty). A plan whose sweep files for one optic come from different clips is refused (plan schema 1 has one locked head per optic's sweep).
- `notele-core::venue::file`: strict `notele-venue`, `notele-lens` and `notele-calibration-plan` TOML (D-047).
- `notele-tools synth --motion sweep --steps N --focal-range LO:HI`, `--focal`, `--aim X,Y`, `--extender F` (applied after all existing random draws: every existing clip keeps its bytes); `annotate simulate --shot locked|moving`.
- `notele-tools calibrate venue` (tuning files only; refuses an annotation whose clip bytes, preset, params or field digest differ, D-043; stillness reference crops per fixed shot; per-marking contrast with the not-verifiable flag; residual report), `calibrate compare` (synthetic only: recovered vs true with the bounds below), `eval acc-real --hand` (held-out files only; locked shots reprojected with their fixed pose, no re-solve; moving/sweep frames hand-fitted; labelled `T-ACC-REAL (synthetic)` on synthetic clips, never court acceptance).
- `scripts/calib-synth-proof.sh <out> [render|annotate|calibrate|all]`: the evidence below (developer machine, about 30 min of rendering; not CI).

### The synthetic proof

Two cases: `bb-ncaa --seed 7` and `bb-nfhs --seed 11` (the seeds' own mount draws). Per case: a 5-step zoom sweep 1800 to 6000 px and back, and the same sweep with a 2x extender (base 1800 to 4500 px, so 3600 to 9000 px), both aimed at the near free-throw circle; locked wide (1900 px, centre court), medium (2800 px, lane), tight (4200 px, far free-throw circle) and `stop` (1800 px, the sweep's wide stop, aimed like wide; added in review round 1) with 4 occluders; a pan at 2500 px. Annotated by `annotate simulate` at its default 3 px click error and the real snap; tuning frames at the sweep holds and locked frames 0/10/20, held-out frames two frames earlier in each hold and locked frames 5/15/25 (different click seed). The operator's rough camera position in the plan is simulated as truth + (1.5, -2.0, +1.0) m.

Recovered vs true (`calibrate compare`, exit 0 on both; rerun in review round 1 at the PR head, `stop` shot included):

| Quantity | Bound | Why this bound | bb-ncaa s7 | bb-nfhs s11 |
|---|---|---|---|---|
| Rotation centre, per axis | <= 0.05 m | a 5 cm projection-centre error moves a court point about 2 in before the pose re-solve absorbs most of it; the reprojection rows below are the binding check | 1.0 / 1.7 / 1.3 mm | 0.4 / 0.5 / 0.1 mm |
| Roll, pitch | <= 0.5 mrad | keeps the shared mount attitude honest rather than letting per-shot poses hide it | 0.016 / 0.060 mrad | 0.000 / 0.047 mrad |
| Nodal offset | <= 0.05 m | same 5 cm budget | 2.7 mm | 0.2 mm |
| Principal point, base lens (u, v) | <= 0.5 px | SPEC §4.6 holds it constant over zoom; 0.5 px is a fifth of T-ACC's 2.5 px | 0.000 / 0.034 px | 0.011 / 0.007 px |
| Principal point, 2x extender | <= 0.5 px | as above | 0.016 / 0.011 px | 0.013 / 0.007 px |
| Distortion vs focal, max pixel displacement error to the raster corner at 64 focals over the written range (ends included) | <= 1.0 px | image error, not coefficient agreement; under half of T-ACC | 0.17 px (x2: 0.19 px) | 0.20 px (x2: 0.45 px) |
| Crown fit (flat truth) | decision `Flat` | D-031 h | h = +0.11 +/- 0.51 mm: Flat | h = +0.13 +/- 0.36 mm: Flat |

Fixed-pose accuracy on the held-out locked frames (true error at 0.25 m samples along every visible line and arc, ACCEPTANCE §10.3; bound RMS <= 0.5 px and max <= 1.5 px per shot, far inside T-ACC's 2.5 px):

| Shot (focal) | bb-ncaa s7 RMS / max | bb-nfhs s11 RMS / max | field error RMS / max (ncaa; nfhs) |
|---|---|---|---|
| stop (1800 px, the wide stop) | 0.054 / 0.134 px | 0.042 / 0.195 px | 0.033 / 0.074 in; 0.020 / 0.073 in |
| wide (1900 px) | 0.063 / 0.171 px | 0.046 / 0.167 px | 0.037 / 0.085 in; 0.021 / 0.090 in |
| medium (2800 px) | 0.030 / 0.066 px | 0.027 / 0.062 px | 0.021 / 0.050 in; 0.016 / 0.036 in |
| tight (4200 px) | 0.076 / 0.204 px | 0.025 / 0.051 px | 0.023 / 0.054 in; 0.010 / 0.019 in |

The `stop` shot fits 1799.66 px (ncaa) and 1799.68 px (nfhs), below the sweep's own fitted wide stop. Before review round 1 it refused the whole calibration (`focal 1799.6 px is outside its lens profile's range`); it now lies inside the written range's 1 % end tolerance (D-049).

Fixed-pose covariance honesty (`calibrate compare`, judged since review round 1): `e^T C^-1 e` of each held-out fixed pose's true error against its written covariance, 3 dof; each frame <= 11.34 (the chi-squared 0.99 quantile) and the mean over shots <= 6.0:

| Shot | bb-ncaa s7 | bb-nfhs s11 |
|---|---|---|
| stop | 2.55 | 1.19 |
| wide | 2.76 | 0.99 |
| medium | 1.42 | 1.26 |
| tight | 2.05 | 0.79 |
| mean (honest: 3) | 2.20 | 1.06 |

Error model (D-049): within-image click noise 0.016 px (ncaa) and 0.013 px (nfhs); the shared per-marking bias is estimated at 0.026 and 0.027 px, so the 0.05 px snap-bias floor is the value used on both. Before review round 1 the same shots gave 13.7 to 27.6 (variance understated 5 to 9x); a random-effects model without the absorption correction and the floor still gave means of 12.1 and 6.1. The nfhs mean of 1.06 is conservative (the floor exceeds this clip's shared bias), which is the safe direction for the gate.

Held-out sweep frames (`eval acc-real --hand`: mount, lens and surface fixed, pan/tilt/focal hand-fitted per frame, labelled `T-ACC-REAL (synthetic)`; the limit is 2.5 px per zoom position, residual RMS of the held-out clicks): every zoom position passes on both cases, worst 0.044 px. bb-ncaa evaluates 26 held-out frames, bb-nfhs 29 (locked frames included); not evaluable, and counted as such: 4 and 1 frames with too few annotations to fit, and none outside the profile range (before review round 1, 2 and 1 frames held at the top sweep step landed a fraction of a pixel above the measured end and were not evaluable). Locked shots are not re-solved; they reuse their fixed pose (the table above).


Residual report (`calibrate venue`): joint residual RMS 0.024 px (ncaa) and 0.022 px (nfhs) on the snapped clicks; extent drops 0 and 0; outlier drops 4 and 6; skipped tuning frames 6 and 0 (ncaa: the 6000 px base-sweep step, three extender steps and two pan frames, each under the 8-residual / 3-marking minimum, all reported by name); observations inside reflection polygons 0 and 0; 64 stillness crops per fixed shot; 3 shot-markings per case flagged not verifiable in the venue file (contrast below 2 x 20 codes, or no valid contrast sample).

Refusals on degenerate input (each exits 1 with the intended reason, both presets): one sweep step (`no usable zoom range: 1 usable sweep frames`); a sweep spanning 1.35x (`4 sweep frames spanning ratio 1.35`, minimum 1.5x; the rendered sweep's adjacent steps were used rather than a new 1.2x render); three points per frame (`too few observations`); a second clip's file added as another sweep of the same optic (`come from different clips`, review round 1). Core unit tests cover the same cases plus a short zoom range, a sparse frame, beyond-extent traces, gross outliers, mixed lenses in one sweep, a line-only sparse set, a locked shot just past either end of the measured range (inside the tolerance: fixed pose; 3 % past: refused) and per-marking correlated click bias (mean `e^T C^-1 e` 4.8 over 24 shots; 61.7 on the pre-review code).

### What the proof taught (carried to the footage day and M2-13b)

- **A sweep must zoom onto paint.** The first render zoomed onto bare floor and left 0 to 6 snapped features at the tight steps; aiming the sweep at a free-throw circle fixed it. RUNBOOK says so.
- **Sweep past the tightest shot, and annotate the tight steps densely.** At 3 px click error the snap refuses most crossings, so frames are mostly line samples; the 6000 px step of the ncaa sweep kept only 6 residuals and was skipped, so its measured profile ends near 4440 px (written range to about 4485 px with the 1 % end tolerance), and a locked shot outside the written range is refused (`focal ... is outside its lens profile's range`). The proof's tight shot sits at 4200 px for that reason.
- **Snapped samples along one marking share their error.** The first proof's fixed-pose covariance assumed independent clicks and was 5 to 9x too small (`e^T C^-1 e` 14 to 28 against 3). Review round 1 replaced it with the two-component model above (D-049), and `calibrate compare` now gates it. On real footage the same estimator measures the shared bias; if real paint's bias exceeds the floor, the estimate takes over (M2-13b checks it).
- **A locked shot at the zoom stop needs the end tolerance.** The wide end of a zoom is a mechanical stop the sweep cannot pass, and a shot there fits a fraction of a pixel either side of the sweep's own stop. The written range extends 1 % past the fitted ends (D-049).

### NOT proven

- Real footage: T-ACC-REAL (court) **PENDING M2-13b** *(measured on the first delivery since, D-052; re-pointed by D-053; M2-13b done 2026-12-28, D-067)*; a real lens and extender *(not available: no reshoot (Caleb, 2026-12-16))*; whether the court is painted to the book; nodal-offset separability on a real locked-head set *(not available: no reshoot)*.
- Stillness crops' live behaviour and the verifier's contrast value (provisional 20 codes): M3-07.
- The error model on real clicks: real snap bias and its correlation structure (a whole-image shift seen on an arc is not the shared-normal model, D-049), M2-13b. The lens file's merged-knot standard errors combine steps without their cross-covariance.
- `composite --venue` (the A4 seam from the readiness audit): not built on this card; the M2-07 rehearsal needs it.
- Unsnapped 3 px normal noise: a solver experiment converged but its roll error was 0.72 mrad (> 0.5); the committed tests use snapped clicks like the tool.
- Named sweeps in the plan file (schema 1 names a sweep by its optic id; sweep files of one optic from different clips are refused until named sweeps exist).

## Court clips, first delivery: intake and annotation (card M2-13b, 2026-12-16)

**Done 2026-12-28:** Caleb's step-11 spot-check signed off `ann-restored/`, which is now `REAL-ANN-BB` (D-067; "Step-11 spot-check: done" below).

**Intake: 11 of 11 files ingested** after D-051 removed the 50 Mb/s bar. The delivery is 11 files, 1080p59.94 (`60000/1001`, progressive), H.264 High 8-bit 4:2:0, untagged colour, 30.1 to 30.8 Mb/s, written by `libx264` with a timecode track and four stereo audio pairs: an export from the record server, not camera masters. Each is ingested to ProRes 422 HQ in `$NOTELE_DATA/real/` as `cam1-<shot>-<nnn>.mov`; the MANIFEST format column keeps the source codec, sampling and measured bit rate, and every `.ingest.json` records the untagged-to-BT.709-limited assumption (D-045, audit A8). The clips were ingested a second time at 193da31 so the provenance names a clean commit; the output is byte-identical to the first run. `check-testdata.sh --require-footage` passes. Per D-051 (d): one camera position, `LEFT` = aim A and `Right` = aim B (the two ends of the same court); preset `bb-ncaa` with the NCAA default length (calibration reports the fit); camera, lens and extender models unknown by design.

What the delivery holds (measured on the clips; developer evidence, Mac worker host; shot-list numbers as in "Court footage: shot list" above):

| Clip | Shot list | Length | Measured |
|---|---|---|---|
| `cam1-wide-001` | 1 (people on the floor, so partly 5) | 60.8 s | right half occupied the whole clip; left half, centre graphic and the four approximate logo-box zones free of people 21.9 to 49.9 s; apparent 1 to 3 px wander while people cross (not separated from measurement bias) |
| `cam1-medium-left-002` | 2, aim A | 35.3 s | floor empty 4.7 to 24.9 s; picture settles about 7 px vertically in the first 6 s, then a 2.7 px step at about 25 s; stable within 0.5 px 7.5 to 23 s |
| `cam1-medium-right-003` | 2, aim B (with people) | 30.7 s | people in or beside the lane throughout (no empty frame); stable within 0.3 px |
| `cam1-tight-left-004` | 2, aim A | 30.5 s | floor empty 0.6 to 23.0 s and 25.1 to 30.5 s; stable within 0.5 px 1 to 18 s |
| `cam1-tight-right-005` | 2, aim B (with people) | 31.0 s | mostly painted area and graphics; a person at the frame edge throughout; settles about 4 px in the first 2 s |
| `cam1-sweep-left-006` | 3, aim A | 45.4 s | two passes, 3 zoom positions (2 steps each way), roughly 4x by eye; the head held still (wide holds return to 0 px) |
| `cam1-sweep-right-007` | 3, aim B | 30.4 s | about 4 zoom positions; the head moved between holds (wide holds 18 to 40 px apart, uniform over the frame): not a calibration sweep (one head per sweep, D-047), annotated as moving frames only |
| `cam1-bump-008` | 9 | 16.2 s | locked wide; taps at about 6 and 7.4 s leave a lasting shift of about 1 px; a zoom nudge at 12.4 to 13.4 s returns; 5.9 s still before the first tap |
| `cam1-pan-wide-009`, `cam1-pan-medium-010` | 6 | 23.9 s, 25.3 s | end to end and back once; no motion blur in sampled frames; never off the court |
| `cam1-whip-011` | 7 | 10.1 s | two whips (camera moving about 4.4 to 6.4 s and 7.0 to 8.7 s), motion-blurred; the camera stays on the court |

Not in the delivery: the extender sweep (4), long locked takes with people (5, 2 to 5 min each), crowd, bench and no-lines shots (8). Mean luma moved by about 1 code over each empty locked stretch (no visible flicker).

### Court footage: split

Fixed in the commit that added the manifest rows (f08c4b6), before anything was tuned (RUNBOOK "Footage day" step 7). Within each clip: locked shots interleave frames over the clip's stable, people-free stretch where it has one; sweep aim A puts its first pass in tuning and its second in held-out; pans and the whip by segment. The same lists are the MANIFEST "Annotated frames" column and the `split` of `ann/<clip>-tuning.json` and `ann/<clip>-held-out.json`.

| Clip | Tuning frames | Held-out frames | Notes |
|---|---|---|---|
| `cam1-wide-001` | 300 1200 2100 3000 | 750 1650 2550 3450 | locked |
| `cam1-medium-left-002` | 480 720 960 1200 | 600 840 1080 1320 | locked, inside the 7.5 to 23 s stable stretch |
| `cam1-medium-right-003` | 120 560 1000 1440 | 340 780 1220 1660 | locked, people throughout (occluder masks) |
| `cam1-tight-left-004` | 120 360 600 840 | 240 480 720 960 | locked, inside the 1 to 18 s stable stretch |
| `cam1-tight-right-005` | 240 640 1040 1440 | 440 840 1240 1640 | locked |
| `cam1-sweep-left-006` | 120 324 497 1079 | 1540 1828 2176 2517 | one frame per hold; pass 1 tuning, pass 2 held-out |
| `cam1-sweep-right-007` | 240 444 671 869 | 1061 1277 1475 1672 | moving frames only (head re-aimed) |
| `cam1-bump-008` | 60 180 300 350 | 440 540 660 775 870 940 | locked; 350 and 440 (the taps) and 775 (zoom nudge) are marked moving and must gate off (M3-07); 540 and 870 are after them |
| `cam1-pan-wide-009` | 60 360 660 | 840 1080 1320 | moving, outbound pass tuning, return held-out |
| `cam1-pan-medium-010` | 120 400 680 | 900 1150 1400 | moving, as the wide pan |
| `cam1-whip-011` | 60 324 | 474 570 | moving; 324 and 474 are mid-whip and must gate off (`REAL-GATEOFF-BB`) |

### Annotation (REAL-ANN-BB, first set)

All 22 files (one per clip and half, `--out`) pass `annotate check --sport bb-ncaa --clip <clip> --require-split` (RUNBOOK step 10). Totals: 82 frames, 63 with positions, 15 crossings, 793 points along lines and arcs, 89 person (occluder) outlines, 158 floor-reflection outlines.

How the clicks were made: a driver script (outside git, `~/OrgWork/engineering/t_b7a78b78/r2/` on the Studio) ran `annotate`'s own page server for each clip and half. Per frame it fitted a camera to the paint (a homography plus one radial term, k1, from sub-pixel ridge offsets along every long marking; fit RMS 0.36 to 0.60 px where it fits, 90 % under 0.54 px), clicked crossings and points along the markings where that camera put them, through the page's snap endpoint, and saved through the page's save endpoint. Every saved position is the tool's snap; where the snap refused (no stripe, glare, blur, a neighbouring stripe), the position was dropped, never placed by hand. Person outlines come from the difference against the clip's background (median of sampled frames, level-matched and aligned); reflection outlines are soft bright streaks on the court off the paint. Both are automatic, so Caleb's spot-check (step 11) is what makes the set `REAL-ANN-BB`. The annotation contact sheet for it is on the Studio, outside git (it shows the venue). *(Done 2026-12-28 on `ann-restored/`, not on this `ann/` set: see "Step-11 spot-check: done" below, D-067.)*

**Filters beyond the snap (declared per RUNBOOK step 9).** The driver applied two acceptance rules of its own on top of the tool's snap:
- **Model agreement, 1.5 px:** a snap the tool accepted was kept only if it lay within 1.5 px of the camera fitted to the same frame (for a crossing, of the predicted crossing; for a line, of the projected centre line). **It dropped 450 of the 1 333 snaps the tool accepted (34 %).** Per clip in the table below.
- **Two per line:** a line or arc with only one agreeing snap on a frame was not saved (a trace needs two samples): 75 snaps.

So 808 positions were saved = 1 333 accepted − 450 dropped − 75 alone. Frames without a camera fit (fit RMS over 0.8 px or under 40 stations) got no clicks at all. The saved set is therefore filtered toward where the per-frame camera agrees with the snap; what that filter removed is characterised in "The 1.5 px agreement filter: what it dropped" below.

The same driver on synthetic fixtures with known truth, at the same 0.5 px limit (`annotate check --clip`), rerun at review round 1 with the driver revision used on the real clips (the first figures for three fixtures came from an earlier revision): `SYN-BB` `bb-ncaa-16ft-static-s2106` 131 positions, rms 0.036 px, max 0.134 px; `bb-ncaa-static-g30-s2402` (gloss 0.3) 228, rms 0.064, max 0.435 (arc samples; line samples max 0.112); `bb-nba-static-s2304` (occluders) 142, rms 0.024, max 0.120; `bb-ncaa-static-g60-s2403` (gloss 0.6, frames 0, 20, 40) 28, rms 0.022, max 0.036: all PASS. **This PASS is for the saved (filtered) set.** The 66 snaps the filter dropped on the same fixtures were also scored: see below; they pass too. `cargo test -p notele-tools --features fileio annotate::`: 49 passed.

| Clip | Frames with positions (tuning + held-out) | Snap accepted | Dropped: disagree (> 1.5 px) | Agreed, alone on the line | Positions saved | Person / reflection outlines | Notes |
|---|---|---|---|---|---|---|---|
| `cam1-wide-001` | 8 of 8 | 188 | 84 (45 %) | 13 | 91 | 11 / 25 | |
| `cam1-medium-left-002` | 8 of 8 | 146 | 51 (35 %) | 6 | 89 | 0 / 17 | |
| `cam1-medium-right-003` | 8 of 8 | 171 | 35 (20 %) | 5 | 131 | 28 / 12 | |
| `cam1-tight-left-004` | 4 of 8 | 36 | 24 (67 %) | 3 | 9 | 0 / 8 | end line only: the snap refuses the lane lines (white stripe edging blue paint) and glare covers much of the rest; the filter took 24 of the 36 it accepted |
| `cam1-tight-right-005` | 0 of 8 | 0 | 0 | 0 | 0 | 25 / 0 | too few court lines in frame for a camera fit; occluder outlines only |
| `cam1-sweep-left-006` | 6 of 8 | 133 | 48 (36 %) | 12 | 73 | 0 / 9 | the tight hold (497, 1828) gives no position in either pass (no camera fit, so no clicks) |
| `cam1-sweep-right-007` | 6 of 8 | 153 | 36 (24 %) | 8 | 109 | 0 / 15 | |
| `cam1-bump-008` | 9 of 10 | 220 | 94 (43 %) | 10 | 116 | 25 / 27 | 775 (zoom nudge, blurred) has none, as expected |
| `cam1-pan-wide-009` | 6 of 6 | 170 | 51 (30 %) | 11 | 108 | 0 / 18 | |
| `cam1-pan-medium-010` | 6 of 6 | 85 | 18 (21 %) | 5 | 62 | 0 / 23 | |
| `cam1-whip-011` | 2 of 4 | 31 | 9 (29 %) | 2 | 20 | 0 / 4 | 324 and 474 (mid-whip) have none, as expected |
| **Total** | 63 of 82 | **1 333** | **450 (34 %)** | **75** | **808** | 89 / 158 | |

Snap yield on this floor is low: 1 333 of 7 343 clicks were accepted (18 %); on sampled frames most refused clicks were "no stripe found under the click" (glare over the paint, and white stripes that edge blue paint rather than sit on wood). How much of that is the floor and how much the 30 Mb/s encode is the compression-robustness card's question, not this one.

### The 1.5 px agreement filter: what it dropped (review round 1, C1 to C3)

Developer evidence, Mac worker host, 2026-12-16. Scripts and outputs outside git: `~/OrgWork/engineering/t_b7a78b78/r3/`.

**Replay.** `place()` was rerun log-only for every clip and half with each frame's fitted camera read back from the final run (checked against the logged fit RMS and station count), the same snap calls, and a record of every dropped snap. All 22 replayed files came out **byte-identical** to the saved ones, and the per-frame counts match the run's log. The dropped snaps are kept in `$NOTELE_DATA/real/ann-dropped/<clip>-<half>.dropped.json` (outside git; a sibling of `ann/`, not inside it, because `calibrate venue --annotations "$NOTELE_DATA/real/ann"` reads the whole directory). Each record has the click (the model's prediction), the snap, its distance from the model, and its signed normal distance (positive along the marking's field normal: +90° from the stripe's a→b direction, outward for an arc); the signed distance of every kept snap is there too, for M2-03's snap-bias measurement.

**How far off they were.** Distance from the fitted camera, per clip, median / 90th percentile / max: wide 2.48 / 3.49 / 3.81 px; medium A 2.49 / 3.79 / 4.14; medium B 2.46 / 3.47 / 3.89; tight A 1.87 / 2.64 / 3.70; sweep A 2.56 / 3.39 / 3.93; sweep B 2.77 / 3.92 / 4.23; bump 2.28 / 3.65 / 3.94; wide pan 2.75 / 3.61 / 3.93; medium pan 2.11 / 3.57 / 3.88; whip 2.40 / 3.90 / 3.98. All are within the snap's own 4 px reach (3 over 4 px, at most 4.23). The sign is systematic per marking: the centre circle (52 of 63 negative, median −1.96 px) and the three-point arcs (86 of 121 negative) drop inside the model's curve; `three_point_straight#0.0` / `#0.1` drop to one side (71 of 75 positive) and `#1.0` / `#1.1` to the other (40 of 41 negative); `sideline#1` 20 of 23 positive. A one-sided offset per marking, not scatter: either the per-frame model (homography + k1) cannot follow these markings, or the court is not painted to the `bb-ncaa` book (its length was taken as the default, D-051 d). M2-03's calibration is the place to tell which.

**What the dropped snaps sit on (34 classified, 10 clips).** 4x crops of a random 34 (up to three line drops and one crossing drop per clip), with a luma profile across each line drop: **32 on the stripe centre with the model 1.5 to 4 px off** (every one of the 30 line drops lies within 0.35 px of the centre of a paint ridge, and that ridge is the strongest within 4 px of the model's prediction; the prediction itself is on the stripe's edge or the wood beside it; the 4 crossing drops sit on the crossing by eye); **0 on a wrong edge or wrong stripe**; **2 borderline** (a weak, thin line where the lane's blue paint meets the wood, contrast 14 and 27 grey levels against 34 to 60 for the other sampled stripes: the profile puts the snap within 0.35 px of the ridge centre, by eye it sits at the band's edge); **0 on glare.** Table: `r3/crops/classification.md`.

**Synthetic fixtures: the dropped snaps' true error.** The same replay on the four `SYN-BB` fixtures above (the g60 run reproduced byte-identical; the other three are the rerun above), every dropped snap scored against the fixture's ground truth with `annotate check --clip`, and the fitted camera's prediction at the same spot scored the same way:

| Fixture | Dropped snaps | Their true error, median / max | The fitted camera's true error there, median / max |
|---|---|---|---|
| `bb-ncaa-16ft-static-s2106` | 16 | 0.015 / 0.066 px | 2.13 / 3.44 px |
| `bb-ncaa-static-g60-s2403` (gloss 0.6) | 19 | 0.005 / 0.032 px | 3.25 / 5.51 px |
| `bb-ncaa-static-g30-s2402` (gloss 0.3) | 9 | 0.010 / 0.024 px | 2.18 / 2.87 px |
| `bb-nba-static-s2304` (occluders) | 22 | 0.011 / 0.449 px | 2.36 / 3.74 px |

**Every one of the 66 dropped snaps is within 0.5 px of the truth; the camera they were compared with was 1.6 to 5.5 px off at those spots.** On synthetic paint, gloss included, the filter threw away correct snaps; it did not catch wrong ones. (Review round 1 read the g60 drops as wrong snaps because the kept points are within 0.036 px of truth; the kept points are snaps, not the camera's predictions, and the per-frame camera fits the stripes on average, RMS 0.3 to 0.5 px, while missing by several pixels on single markings.) So no `annotate` snap defect is shown here; the open item is the driver's per-frame camera.

Open, for M2-03 (not this card): the saved set is missing the 34 % of accepted snaps where the per-frame camera disagreed, and those cluster on particular markings with a one-sided sign, so the kept set under-represents exactly the markings where the model and the paint differ. The sidecars hold them; whether they rejoin the set (after Caleb's spot-check) is M2-03's call. *(They rejoined as `ann-restored/`, D-052 (c), and Caleb's spot-check of that set is done, D-067.)* The two borderline blue-paint cases mean thin lines edging painted areas still deserve a zoomed look (RUNBOOK step 9).

### Empty-floor check (for floor plates, M2-15)

- `cam1-wide-001`: the left half, centre graphic and the four logo-box zones are clear 21.9 to 49.9 s (about 28 s); the right half never is.
- `cam1-medium-left-002`: clear 4.7 to 24.9 s (20 s); the 2.7 px head step at about 25 s comes as people walk on, so plate frames and people frames are not the same framing.
- `cam1-tight-left-004`: clear 0.6 to 23.0 s and 25.1 to 30.5 s.
- `cam1-medium-right-003`, `cam1-tight-right-005`: no empty frames.

The logo-box zones were placed by eye before calibration; treat them as approximate.

### Checklist fixes from this run

RUNBOOK "Footage day" and "Shooting court footage"; STATUS shot-list items 3 and 4:
- the split is within each clip, not one clip per half (calibration needs tuning and held-out frames of the same locked shot and sweep);
- `annotate` needs `--out` per half (the default path holds one file per clip);
- what to do when a whole delivery is refused, and that a low bit rate is not a refusal (D-051);
- deliver what the recorder wrote, and prefer the original over an export;
- the sweep head stays locked and both passes go in one file (one sweep file per optic);
- step 9: clicks may be driven through the page's own snap and save, as here; a scripted run declares every acceptance rule it adds beyond the snap (threshold and per-clip drop counts) and keeps its drops in `ann-dropped/`, outside `ann/`; zoom in on thin lines edging painted areas; `annotate simulate` still never makes `REAL-ANN-BB`, and the step 11 spot-check is required either way.

### Step-11 spot-check: done 2026-12-28 on `ann-restored/`, which is `REAL-ANN-BB` (D-067)

**Caleb signed off the marks on 2026-12-28 ("The marks looked good."). This was M2-13b's last open item, so M2-13b is done.** `REAL-ANN-BB` is `$NOTELE_DATA/real/ann-restored/` (D-052 c: `ann/` plus every snap the 1.5 px filter dropped, each in its own split), as it is now. The filtered `ann/` set above is not `REAL-ANN-BB`.

- **What he reviewed:** the step-11 contact sheet of `ann-restored/`, outside git because it shows the venue (`~/OrgWork/projects/notele/court-annotation-spotcheck-restored.pdf`, made by `~/OrgWork/engineering/t_b7a78b78/r2/contact_restored.py`, adapted from this card's `contact.py`). It has 11 pages, one per clip. Each page shows the tuning and the held-out frame with the most positions, with kept marks in green or cyan, restored marks in orange, and the person and glare outlines, plus up to four 4x zooms chosen to favour restored marks. He was asked to look at the thin lines that edge the blue lane paint. The 2026-12-16 sheet covered `ann/` only. Nothing was flagged, so the in-page second look of step 11 was not needed.
- **Which bytes:** set digest `f5fbc4fc38437378e62663534634d92b3156175e10460d20ba0a8df17fdbfe49`, the SHA-256 of the `shasum -a 256 *.json` listing inside `ann-restored/` (22 files). The per-file list is `$NOTELE_DATA/real/ann-restored.SHA256SUMS`, beside the directory and not inside it, because `calibrate venue --annotations` reads the whole directory. Check it before using the set: `cd "$NOTELE_DATA/real/ann-restored" && shasum -a 256 -c ../ann-restored.SHA256SUMS` gives 22 `OK`. All 22 files were written 2026-12-16 16:34 by M2-03 real and have not changed since, so the restored runs of M2-03 real (below) and M3-07's `b-core-r` used exactly this set.
- **A regenerated set needs a fresh spot-check.** Re-driving the clicks (PR #50's snap change, a snap retune on this paint, another driver or filter) makes a new set. It becomes `REAL-ANN-BB` only after a new step-11 sheet and Caleb's sign-off, with its digest recorded here and in a new DECISIONS entry. Merging a snap change alone does not change this set: it holds saved positions, and nothing re-snaps them on load.
- **What it is not:** a visual check of the marks on one frame per clip and half, not an accuracy measurement. The person and reflection outlines were on the sheet but are automatic; their quality is judged by the real T-MATTE small-sample report (M2-15, D-053 e).

## M2-03 on the first court delivery: fixed-focal calibration, the dropped snaps, snap bias (card M2-03 real, 2026-12-16; D-052)

Developer evidence, Mac worker host, release build of this branch. Plans, logs and scripts outside git: `~/OrgWork/engineering/t_7055b1cd/` (`plans/`, `runs/`); venues and the restored annotation set under `$NOTELE_DATA` (`real/ann-restored/`, `venues/`), never in git. Preset `bb-ncaa` (94 ft), no `--param`.

**Since 2026-12-28 (D-067) the restored set used below is `REAL-ANN-BB`,** byte for byte the set Caleb spot-checked (digest in "Step-11 spot-check: done" above). So M2-03's real-footage acceptance no longer waits on M2-13b or on the annotation set. What is and is not measured:
- **Measured (on these bytes, 2026-12-16, this card's release build; developer evidence):** T-ACC-REAL PASS for the wide, medium A and medium B fixed poses on their held-out frames (2.05 / 0.87 / 1.19 px against 2.5 px), so each of those fixed poses re-projects its held-out annotations within T-ACC-REAL; crown fit and decision reported (not adopted on the wide + mediums venue).
- **Not re-measured:** nothing here was re-run on `REAL-ANN-BB` after the sign-off, and main's calibration code has changed since (M3-07's floor e95 grid, D-054). The gating run at a reviewed commit, with the set's digest checked first, is M2-07's; its `eval m2` is not built yet. Until that run, these figures are developer evidence, not a gate result.
- **Not available: no reshoot (D-053):** the lens profile as a function of focal, the extender range, and T-ACC-REAL at tight A and tight B (refused). These stay `not-run` with that reason; the pans fail and are not first-use framings.

**The RUNBOOK path as written refuses.** A plan with the aim-A sweep and all locked shots on one optic: `calibration refused: lens lens1: no usable zoom range: 1 usable sweep frames` (the sweep's holds give one frame with 8 rows from 3 markings). The aim-B sweep is not head-locked (M2-13b). So no lens profile can be fitted from this delivery, and schema 1 had no other way in. D-052 adds fixed-focal optics: one per locked shot, no sweep, one shared principal point, sweep gates not relaxed (they do not apply). Every run below uses it.

**Per shot (venue: wide plus both mediums, calibrated on the restored set; held-out = the split's held-out frames, `eval acc-real --hand`):**

| Shot | Tuning RMS (rows) | Held-out RMS (rows) | T-ACC-REAL (2.5 px) | Floor-equivalent held-out error, RMS / max | Propagated e95 (SPEC §8.2 core) median / range | Notes |
|---|---|---|---|---|---|---|
| wide (both ends) | 1.95 px (65) | 2.05 px (110) | PASS | 3.03 / 7.78 in | 104 in / 69 to 227 in | focal 1 873 px; structured per-marking residuals, see below |
| medium A (end A) | 0.80 px (67) | 0.87 px (70) | PASS | 0.41 / 0.90 in | 38 in / 34 to 83 in | focal 4 335 px |
| medium B (end B) | 1.18 px (79) | 1.19 px (84) | PASS | 0.56 / 1.34 in | 38 in / 33 to 85 in | focal 4 378 px |
| tight A (end A) | — | — | refused | — | — | every frame has one marking (the end line): 0 to 2 rows kept, 3 to 4 with the dropped snaps; refused either way (`fixed-focal lens tight-a: no usable locked-shot frame`) |
| tight B (end B) | — | — | refused | — | — | no annotated positions (M2-13b): `fixed-focal lens tight-b: no usable locked-shot frame` |
| wide pan (moving, on the wide optic) | — | 1 of 3 frames evaluable, 5.86 px | FAIL | 4.24 / 11.08 in | — | 2 frames hand-solve at 1 894 / 1 901 px, outside the wide's written 1 855 to 1 892 px |
| medium pan (moving, on medium A) | — | 0 of 3 evaluable | FAIL | — | — | 2 frames under 8 rows from 3 labels; 1 at 3 789 px, outside medium A's range (a different zoom) |

Floor-equivalent error: where each held-out annotation's pixel ray meets the floor, distance to its marking (2D for crossings, normal distance for traces). It is a held-out residual in inches, not truth: there is no truth on real footage. Mount (restored): rotation centre (-0.19, -19.99, 7.65) m, SE (0.03, 0.20, 0.08) m; nodal offset -5.07 m, SE 0.52 m (not physical: free without a sweep); principal point (952.9, 480.4) px, SE (5.3, 42.9) px; crown -76 +/- 18 mm, not adopted (Flat). Mediums-only venue (restored): held-out 0.72 / 0.72 px, floor RMS 0.35 / 0.34 in, max 0.95 / 0.81 in, focal 4 013 / 3 975 px, crown +67 +/- 24 mm adopted.

**Where each shot's evidence sits** (`eval acc-real` "floor region" and "default logo box" lines; court frame SPEC §4.1: origin at the court centre, x along the length, end A at -x, the camera on the -y side, metres). The region is the bounding box of the held-out annotations' floor hits; the preset's two default logo boxes (`logo_box_1/2`, x +/-2.59 to +/-5.64, y +3.20 to +6.25: 8.5 to 18.5 ft either side of the division line, near the far sideline) are counted as 0.25 m perimeter stations that project into the 1920x1080 raster.

| Shot | Held-out floor region | Markings that bound it | Logo box 1 / 2 in frame |
|---|---|---|---|
| medium A | x -14.36 to -6.56, y -7.67 to +4.77 | end line A, near sideline, three-point arc A and its near straight | 0 / 0 of 224 stations |
| medium B | x +6.65 to +14.37, y -7.66 to +6.13 | end line B, near sideline, three-point arc B and its near straight | 0 / 0 of 224 stations |
| wide | x -12.36 to +12.47, y -7.67 to +6.75 | both three-point arcs and straights, centre circle, division line, near sideline | 224 / 224 of 224 stations |

Neither medium framing reaches the division line: the nearest held-out evidence ends 6.56 m (A) and 6.65 m (B) from it, and the preset logo boxes are not in either frame. Only the wide sees the boxes, and the wide's held-out markings nearest them fail the 3 in limit (floor-equivalent RMS / max, inches): centre circle 2.63 / 4.18, its two division-line crossings 3.39 / 3.55 and 2.19 / 3.01, division line 0.21 / 0.50 (normal distance only, so along the length only), near sideline 1.00 / 2.25; three-point arcs 3.13 / 4.51 and 4.50 / 7.78, straights 4.48 / 6.88 and 4.70 / 5.61. The far sideline next to the boxes has no held-out annotation.

**What first use can take from this.** Accuracy: the two medium locked framings (end A, end B) at the zoom they were shot, sub-inch RMS and at most 1.34 in held-out against the 3 in limit (D-036 a), **inside each framing's floor region above only** (the end area: end line to the top of the arc, from the near sideline across the lane). A first-use graphic in a medium framing has to sit in that end-area region; the preset logo boxes are outside both medium frames, so the default test logos cannot be placed accurately in any supported framing. The claim is not extrapolated past the annotated markings: the per-shot `k1`/`k2` are not physical (medium A +0.44 / +0.63, about 3 % radial at the frame corners; medium B +0.46 / +0.99), so the distortion fit is validated only where annotations constrain it. The wide is not supported (inches exceed the limit at places, including the centre circle next to the logo boxes, though the pixel test passes: one pixel covers about 1.5 in there). Tight shots and pans are not supported. Half-court graphics need a head-locked sweep, which this venue will not have (not available: no reshoot, D-053; see the pattern section below). **The gate would show nothing:** without a sweep the principal point and nodal offset are free (SE 43 to 135 px, 0.5 to 3.4 m across the runs), each fixed pose's covariance carries them, and the propagated e95 is 34 to 85 in at the mediums' held-out positions against the 1 in show threshold. That is honest (0 of 258 held-out floor errors exceed it) and unusable. How a fixed pose's covariance should treat what the shot cannot see is open (D-052) and is M3-07's to settle on this set (D-053 d). At another venue, a head-locked sweep onto paint at each end avoids the problem (RUNBOOK "Shooting court footage").

### The 1.5–4 px pattern and the 450 dropped snaps

`ann-restored/` = `ann/` plus every dropped snap, unchanged and in its own split (a restored line with one sample stays out: 22 files pass `annotate check --require-split`). Cross-evaluation, fixed-focal venue for wide + mediums (held-out RMS, medium A / medium B / wide):

| Calibrated on | Held-out: kept set | Held-out: restored set |
|---|---|---|
| kept (M2-13b `ann/`) | 0.40 / 0.44 / **9.66** px | 0.77 / **6.90** / **11.57** px |
| restored | 0.71 / 1.26 / 1.75 px | 0.87 / 1.19 / 2.05 px |

Mediums only: kept-fit on restored held-out 0.49 / **7.68** px; restored-fit on kept held-out 0.70 / 0.76 px. Medium B held-out frame 1660, whose restored snaps include three-point arc samples at the far left of the picture (on the arc by eye), fails the kept-only fit at 14.98 px RMS. The kept-only fits put focal at 3 556 / 3 508 / 1 546 px; with the dropped snaps back, 4 335 / 4 378 / 1 873 px (21 to 25 % more). **Decision: the dropped snaps come back (D-052 c).** The filter removed the far snaps that fix focal against distance, so the kept set fits itself and nothing else.

Hypotheses for the 1.5–4 px pattern, tested with held-out residuals:
- **The per-frame model plus the filter (selection).** Supported, and it is most of it. With the drops restored and one fixed pose per shot, the medium shots' held-out per-marking mean signed residuals are -0.66 to +0.65 px, and the 1.5 to 4 px one-sided offsets M2-13b saw are gone there.
- **Lens distortion not modelled at fixed focal.** Each shot fits its own `k1`, `k2` here, so distortion at the shot's focal is modelled. A second coefficient changes little (diagnostic fit, outside the product solver: tuning RMS 1.573 to 1.545 px kept, 5.394 to 5.388 px restored), and the wide's structured residual survives `k1`/`k2`. Not the cause. The per-shot `k1` is not physical (+0.44 to +0.98 at the medium focal): without a sweep it trades with focal and distance.
- **Court not painted to the book.** Not shown. The diagnostic layout fit (outside the product solver, the drops restored, ten offsets): end-line positions -13 +/- 363 mm and -127 +/- 360 mm, so the data do not support fitting the court length (94 ft stays); three-point radius +823 +/- 501 mm, corner +534 +/- 387 mm, sideline +460 +/- 446 mm, none significant. The free-throw (+586 +/- 73 mm radius, +1 344 +/- 33 mm position) and basket (-1 093 +/- 345 mm) terms are formally significant but rest on one or two annotated rows each, and on held-out frames those markings get worse, not better (one lane-line sample misses by 3 887 px): overfit, not paint. On the wide alone the sideline offset reaches +551 +/- 92 mm, which is not a credible paint error and more likely absorbs the same focal-distance trade-off. No layout parameter is adopted.
- **Crown.** Not shown. The product solver's crown is -17 +/- 12 mm (kept, flat), -76 +/- 18 mm (restored wide + mediums, not adopted), +67 +/- 24 mm (restored mediums only, adopted); the diagnostic fit says -135 +/- 12 mm. The sign and size move with the subset and the model: confounded with the unidentified principal point and nodal offset, not a floor shape.
- **What remains (NOT proven).** In the wide, held-out residuals are still one-sided per marking with the drops restored: both three-point arcs -2.60 / -3.40 px, the centre circle -1.72 px, the far three-point straights +1.87 and -1.67 px (opposite at the two ends). The wide is the only shot that sees both ends. Candidates: (1) the arcs or three-point lines painted off the book; (2) **the principal point shared across zoom positions (D-052 a) / boresight shift with zoom**: the wide cannot be calibrated alone (a wide-only fixed-focal venue refuses: `joint information is singular; covariance is undefined`), so its principal point, (952.9, 480.4) px with v SE 42.9 px, is set by the mediums across a 2.3x focal change (4 335 / 4 378 px to 1 873 px), and zoom lenses commonly shift their optical axis with zoom; a principal point that is right for the mediums and wrong for the wide would give the wide one-sided residuals that move with image position; the nodal offset, -5.07 +/- 0.52 m (not physical), is free for the same reason and trades with it; (3) what a single fixed-focal pose cannot otherwise absorb in a wide view. A head-locked sweep (principal point per zoom, distortion and nodal offset pinned) is what would separate them; this venue will not get one (no reshoot, D-053), so for first use the cause stays open and the wide stays out.

### Real snap bias and the covariance check

- **Shared per-marking bias (D-049 estimator, tuning frames):** 0.52 px (kept, wide + mediums), 0.97 px (kept, mediums), 1.27 px (restored, wide + mediums), 1.26 px (restored, mediums); within-image click noise 0.40 / 0.27 / 1.30 / 0.65 px. Every estimate is 10 to 25x the 0.05 px floor, so **the floor never binds on real footage**: the M2-03 review caveat (the check relies on the floor) does not apply here. The estimate is an upper bound on snap bias: it also holds whatever the model cannot fit (paint, the wide's pattern above).
- **Held-out:** per-marking mean signed residuals in the medium shots (restored venue): -0.66 to +0.65 px; mediums-only restored venue -0.27 to +0.22 px. On held-out pixels the model's per-row sigma (sqrt(within² + between²)) is 1.81 px against held-out RMS 0.87 / 1.19 / 2.05 px (restored), so the error model is conservative to about right. The kept-only venue claims 0.65 px and misses by 9.66 px in the wide on its own held-out frames: covariance from a selection-filtered set is not honest.
- **The gate's covariance on real held-out frames:** propagated e95 against floor-equivalent error, 0 of 258 above (restored, wide + mediums) and 0 of 258 above even for the kept-only venue that fails T-ACC-REAL, because the e95 is 34 to 390 in. Honest by a margin that makes it unusable; T-CONFCAL needs truth and is not measured here. **NOT proven:** pose-level covariance honesty at gate-relevant sizes, real snap bias separated from paint and model error.

### Commands (release build, this branch)

```sh
B=target/release/notele-tools
# DIR holds calibration.toml (one fixed_focal optic per locked shot) and links to the annotation files and clips
$B calibrate venue --sport data/sports/basketball.toml --preset ncaa --annotations "$DIR" --out "$NOTELE_DATA/venues/<name>/venue.toml"
$B eval acc-real --hand --venue "$NOTELE_DATA/venues/<name>/venue.toml" --annotations "$DIR"
```

`cargo test --release -p notele-core venue` covers the mode (`fixed_focal_lenses_calibrate_without_a_sweep`: focal 1 900.9 / 3 200.7 / 6 001.7 px against 1 900 / 3 200 / 6 000, one shared principal point, the moving frames skipped; the sweep, second-shot and no-usable-frame refusals; `field_error_is_the_floor_distance_to_the_marking`), the plan tests cover `fixed_focal` parsing and its refusals, and `cargo test -p notele-tools calibrate` covers `propagated_e95_scales_with_range_and_pose_error` (pan, tilt and focal against closed forms). `scripts/ci-local.sh` passes on this branch (PR).

## The first court delivery is final for first use (D-053, 2026-12-16)

Caleb, 2026-12-16: "I am not re-shooting. What was supplied is enough to move forward on." The 11 clips of M2-13b are **the** real-footage set for first use and `v0.2.0`. Nothing waits on a reshoot, and nothing below is an ask for more footage of this venue. Where an item cannot be met by this set it says **not available: no reshoot (Caleb, 2026-12-16)**, with what that means; such an item is reported `not-run` with that reason, never as met (D-053 f). No threshold changed.

**First-use framings:** medium A (`cam1-medium-left-002`, end A) and medium B (`cam1-medium-right-003`, end B), locked, at their calibrated zoom (fixed-focal, D-052; a focal more than 1 % away is refused, so neither zoom nor extender moves between calibration and air). Not the wide, the tights, the pans or the whip.

**First-use graphic position:** `data/graphics/bb-first-use.toml`, one test image per end in an 8 x 8 ft area on the camera's side of the lane, 3 to 11 ft from the end line and 4 to 12 ft outside the lane (on `ncaa`: end A x -13.41 to -10.97 m, end B x +10.97 to +13.41 m, both y -5.49 to -3.05 m), inside each medium framing's validated end-area region, not the preset logo boxes (which neither medium frame sees). Developer evidence, M2-03 real release binary, the restored venues of M2-03 real:

| Check | End A box | End B box |
|---|---|---|
| Perimeter stations in frame, medium A (4 held-out frames; wide + mediums venue and mediums-only venue alike) | **176 of 176** | 0 of 176 |
| Perimeter stations in frame, medium B (same) | 0 of 176 | **176 of 176** |
| Perimeter stations in frame, wide (not a first-use framing) | 88 of 176 | 88 of 176 |
| Inside the framing's held-out floor region (D-052) | yes (region x -14.36 to -6.56, y -7.67 to +4.77) | yes (region x +6.65 to +14.37, y -7.66 to +6.13) |
| Markings bounding it, held-out floor-equivalent max (wide + mediums venue) | 0.90 in | 1.34 in |

`eval logo` loads the file on `ncaa`, `nfhs` and `nba` (2 images loaded, 0 refused, texel placement max 0.0012 px on 12 synthetic poses). The station counts came from `eval acc-real` run against a scratch copy of the sport file with the two boxes added as logo-box constants (not committed). There is no annotation inside the boxes (bare floor), so their accuracy is that of a region bounded by evidenced markings, not a measurement at the box. **The gate would still show nothing** (e95 34 to 85 in against the 1 in show threshold, D-052); how a fixed pose gets an honest, usable confidence is M3-07's, and rule 1 is unchanged (D-053 d).

### What each item now uses

| Item (card) | Before | Now, on this set |
|---|---|---|
| T-ACC-REAL court, hand (M2-03, M2-07) | pending M2-13b | **Wide, medium A, medium B: PASS** 2.05 / 0.87 / 1.19 px held-out (STATUS M2-03 real); only the mediums are first-use framings. Measured 2026-12-16 on the bytes signed off as `REAL-ANN-BB` on 2026-12-28 (D-067); developer evidence, not yet re-run at a reviewed commit (M2-07) |
| Real T-MATTE (M2-15, M2-07) | pending M2-13b | the people frames that exist: medium B (people in or beside the lane throughout; 28 person outlines over 8 frames), the wide's people (11 outlines), and the pans where people are in frame (the first annotation set has no person outlines on pan frames; any added keep the clips' split). The bump clip (25 outlines, a locked wide that moves at the taps) and tight B (25 outlines, no pose of its own) count only where M2-15 can give them a pose. **Reported as a small-sample result** with its frame and pixel counts, against ACCEPTANCE's provisional 2 % and 5 % |
| Floor plates (M2-15) | pending M2-13b | end A: medium A empty 4.7 to 24.9 s, tight A empty 0.6 to 23.0 s and 25.1 to 30.5 s (tight A has no fixed pose of its own, D-052; M2-15 states how it uses it); the wide's left half, empty 21.9 to 49.9 s |
| Stillness thresholds checked on real locked clips, T-JIT on locked real clips (M3-07) | pending M2-13b | `cam1-bump-008` (16 s: 5.9 s still, taps at about 6 and 7.4 s leaving about 1 px, a zoom nudge at 12.4 to 13.4 s; frames 350, 440, 775 marked moving), the settling in medium A (about 7 px over the first 6 s, still within 0.5 px from 7.5 to 23 s, a 2.7 px step at about 25 s) and tight B (about 4 px over the first 2 s); medium B (still within 0.3 px with people crossing) for "a still camera with players crossing never cuts" |
| `REAL-GATEOFF-BB` (M3-07; T-WRONG court) | pending M2-13b | the whip (frames 324 and 474 mid-whip), the pans, and the bump clip's marked frames |
| T-CONFCAL fixed pose on `REAL-ANN-BB` held-out locked shots (M3-07) | pending M2-13b | medium A and medium B held-out frames (8 frames, 154 held-out residuals): a small sample with no truth (floor-equivalent error is a held-out residual, D-052); M3-07 states what it can claim from it |
| Contact sheet and Caleb's sign-off "keeps players in front of the logo" (M2-15, M2-07) | pending M2-13b | medium A and medium B with `bb-first-use.toml`: medium B has people beside the lane through the whole clip; medium A's people come after its 2.7 px head step at about 25 s (a different framing from the calibrated one; M2-15 says how it shows them) |
| Snap thresholds on real court paint (M2-13b, D-044) | "retuned in M2-13b" | M2-13b did not retune them; any retune uses this set's 7 343 clicks and their refusals; until then the M2-02 and D-044 thresholds stand |
| `REAL-ANN-BB` itself (M2-13b) | pending footage | **Done 2026-12-28 (D-067):** `ann-restored/` (D-052 c), as it is now; Caleb's step-11 spot-check signed it off ("The marks looked good."). Set digest `f5fbc4fc…fdbfe49` (full value and check command in "Step-11 spot-check: done"). A regenerated set needs a fresh spot-check |
| Marking detector on `REAL-ANN-BB` (M3-01, not first use) | waits for M2-13b | this set's 63 annotated frames |

Since 2026-12-28 (D-067) M2-13b is done, and every row above that names `REAL-ANN-BB` uses the signed-off set. The sign-off changes none of these rows' results: what was measured was measured on the same bytes before it, and what is pending is still pending on its own card.

### Not available: no reshoot (Caleb, 2026-12-16)

| Item | Why this set cannot meet it | What it means |
|---|---|---|
| Lens profile as a function of focal, per zoom step (M2-03 Accept) | the aim-A sweep gives one usable frame; the aim-B sweep's head moved between holds | no lens model: each first-use framing works only at its calibrated focal (±1 %); no zooming while a graphic is up; principal point and nodal offset stay unidentified, which is why today's e95 is huge (M3-07's problem, D-053 d) |
| Extender range (M2-03 Accept) | no extender sweep was shot | the extender stays as it was for the medium shots; engaging it is a focal change the 1 % lock refuses |
| T-ACC-REAL at tight A and tight B (per zoom position) | tight A frames show one marking (the end line); tight B has too few lines for any annotated position | no accuracy result at a tight zoom; tight framings cannot carry a graphic |
| T-ACC-REAL on the pans (moving frames) | no lens profile, so moving frames fall outside the 1 % focal range or have too few rows (1 of 3 wide-pan frames evaluable, 5.86 px FAIL; 0 of 3 medium-pan) | no moving-camera accuracy on real footage; first use is locked, so it is not needed for it |
| An offline floor plate for end B (medium B, tight B) | medium B and tight B have no empty frame; the wide's right half is occupied the whole clip | the end-B plate key is evidenced on synthetic only; real end-B T-MATTE is the colour keyer (or what M2-15 can justify), labelled so; at first use the operator captures the plate live on an empty floor (M6-06 pre-show) |
| Real T-MATTE thresholds fixed from a representative sample (ACCEPTANCE §10.3: "fixed with M2-15 evidence") | no long locked takes with play over the logo regions (shot-list item 5) | the provisional 2 % and 5 % stay in force; the real result is a small-sample report |
| Keyer presets per light state (shot-list item 10) | one light state recorded | one preset at the recorded lighting; a light change at the show is a new preset by operator action |
| Contact-sheet rows for locked wide and tight shots with players crossing the logo (M2-07 Outcome) | the wide and the tights are not first-use framings; the tights are not calibrated | the sheet and Caleb's sign-off cover medium A and medium B only |
| Gate-off on crowd, bench and tight no-marking shots (`REAL-GATEOFF-BB`, shot-list item 8) | not shot | those classes are evidenced on `SYN-BB-GATEOFF` only; on a locked medium they occur only if the camera is moved, which the stillness check cuts on. Tight B (too few court lines for a camera fit) is the nearest real case; M3-07 may use it, labelled |

The shot list and RUNBOOK "Shooting court footage" stay as general guidance for other venues.

## M3-07: fixed-pose gate, verifier and stillness check (first-use rule 1; card M3-07, 2026-12-20; D-054)

A locked camera that moves loses the logo; it never carries it somewhere wrong. Developer evidence, Mac Studio, release build, branch `m3/fixed-pose-gate`. **Matte in every SYN-BB number below: the suite's matte truth, labelled so in every report (M2-15's keyer is not merged; it plugs into `stillness::MatteView`).** Real-footage gate evidence beyond the confidence question is pending (see Not proven).

### What landed

- `notele-core`: `PoseSource::Fixed`, `CutReason::CameraMoved` (wire tag 7, named in control's `state.rs`), the SPEC §8.4 gate state machine for a fixed pose (stillness fade 0.5 px / cut 1.5 px, 15 frames without a stillness reading cut, 15 frames without a verifier result fade), the floor e95 map (`venue::solve::floor`, `gate::fixed`, venue file `[fixed_pose.floor_e95]`; D-054 a).
- `notele-render`: the polarity-free verifier (SPEC §8.3, fixed-pose worst-marking and 12-direction coverage rules), the stillness check (64 reference patches chosen and stored at calibration, NCC search +/-4 px, not found = moved), and `gate::FixedGraphicGate`, which returns the per-item gain the compositor draws with (Rayleigh's audit A6: the decision, not a caller-supplied gain).
- `notele-tools`: `eval wrong`, `eval still`, `eval confcal --pose fixed` (the rehearsal calls these), `annotate simulate --marking-bias` and `calibrate venue --bias-floor-px` (evidence switches, D-054 e), a 2x-extender row in `SYN-BB-GATEOFF` (`bb-ncaa-extender-s2510`: a locked wide steps to 2x focal at frame 30).

### Prove commands (results on this branch)

| Command | Result |
|---|---|
| `cargo test -p notele-core -- tracking:: gate::` | 21 passed |
| `cargo test -p notele-render -- gate:: verifier:: stillness::` | 17 passed |
| `cargo fmt --all -- --check`; `cargo clippy --workspace --all-targets -- -D warnings`; `cargo test --workspace`; `scripts/check-hygiene.sh` | clean / clean / all pass / pass |
| `eval wrong --suite SYN-BB --pose fixed --inject all` (30 clips, 15 injections) | **0 wrong-graphic frames** in every injection; PASS |
| same on the GATEOFF sub-suite re-rendered with the extender row (`SYN-BB-m307`, 10 clips) | **0 wrong-graphic frames**; PASS |
| `eval still --suite SYN-BB` | T-STILL PASS, judged twice. **Stillness check alone** (its own reading through a gate with the verifier pinned passing and e95 zero, judged on the first frame truly above 0.75 px and 2.0 px whether or not the graphic is visible): 15 events, 0 late fades; 12 cut events, 0 late cuts; 934 truly still frames, 0 cuts, 0 fades. **Gate:** 15 events, graphic on air in 10 (bump 2/2, drift 2/2, mount shift 1/1, shake 1/1, zoom moved 1/1, pan 2/4, mixed move 1/2, whip 0/1, zoom 0/1), 0 late. Measured minus true displacement +0.037 px, sd 0.083 px |
| same with the stillness check disabled (reviewer's `NOTELE_NC=still0` switch: reading forced to 0 px, 64 usable) | **FAIL**: stillness alone 15 of 15 fades late, 12 of 12 cuts late; the gate line still passes (the verifier catches every event), which is why the stillness check is judged on its own output (review r1 F1) |
| `eval confcal --pose fixed --venue <m3-07-b-med-r> --annotations real/cal/b-med-r --graphics data/graphics/bb-first-use.toml` (the first-use mediums venue; there is no `court1.toml`) | held-out PASS (15 of 15, 19 of 19 covered by the published value), maps PASS; both first-use graphics **not shown** |
| same on `b-core-r` (wide + mediums) | **FAIL on the wide** (published value covers 50 of 55 held-out floor-equivalent errors, 91 % against >= 95 %; none above 1.5x published); mediums PASS (18 of 18, 22 of 22). The wide is not a first-use framing and its first-use graphics are outside its evidenced region, so the gate never shows on it (D-054) |
| same on the synthetic fixed-focal venue (below) | PASS at every bias condition |

**Fade latency:** 0 frames on every displacement event (15 in SYN-BB, 8 in the re-rendered GATEOFF including the extender step), measured from the first frame truly displaced above 0.75 px: the graphic is already fully off (the gate's 3-frame fade included) by then (the gate fades at 0.5 px of measured displacement, and a step such as a bump or the extender cuts at once). For drifts the gate is off well before that frame, so 0 is a floor, not a reaction time. 5 of the 15 SYN-BB events never had the graphic on air (whip, zoom, one mixed move, two pans: e95 above the show threshold), so the gate line has 10 on-air events; the stillness-alone line covers all 15. The extender clip: 30 frames visible before the step, `cut CameraMoved` on all 30 after it, never visible at the old scale.

**Availability** (inject none, claimed sigma 0.2 px): 47.8 % of usable frames on SYN-BB (wide 66.3 %, medium 39.3 %, tight 0 %), 90.3 % on the GATEOFF re-render. On Caleb's court: **0 %** (below).

### The confidence question (D-052's open item; D-054)

A synthetic fixed-focal venue shaped like the real first-use one (`bb-ncaa`, two locked mediums at 4 200 px aimed at each end area, no sweep, 3 tuning + 3 held-out frames each, `annotate simulate` clicks), calibrated with the real tool and checked node by node against the true camera:

| Condition | Error model (between sigma used) | Map value, medium A / B (median in) | True floor error max, A / B (in) | Published value covers true error | Held-out-residual "e95" x1.5, A / B (in) |
|---|---|---|---|---|---|
| no shared bias, floor 0 (`--bias-floor-px 0`) | 0.0099 px (estimated) | 0.012 / 0.025 | 0.036 / 0.039 | 98.3 % / 100 % (map alone 89.8 % / 99.9 %) | — |
| no shared bias, floor 0.05 px (default) | 0.05 px (floor) | 0.056 / 0.113 | 0.036 / 0.039 | 100 % / 100 % | 0.046 / 0.026 |
| no shared bias, floor 0.1 px | 0.1 px (floor) | 0.111 / 0.225 | 0.036 / 0.039 | 100 % / 100 % | 0.046 / 0.026 |
| **shared bias 1.26 px per marking** (the real measured level) | 1.14 px (estimated) | 1.46 / 2.71 | **1.02 / 2.27** | 100 % / 100 % (worst true/map 0.66 / 0.84) | **0.56** / 2.04 |

Reading it: the floor map stays honest in every condition. The held-out-residual alternative says 0.56 in on medium A at the real bias while the true error there reaches 1.02 in (p95 0.84 in): it would show a logo on a confidence the truth does not support, so it is rejected (D-054 b). The synthetic first-use boxes fall partly outside these synthetic mediums' evidenced regions (35 and 52 of 181 samples), so the gate never shows them here.

On Caleb's court (real error model: between sigma 1.26 px, D-049):

| Venue | Map value, medium A (median / min in) | Medium B | First-use graphic published e95, end A / end B | Gate |
|---|---|---|---|---|
| mediums only (`b-med-r`) | 7.52 / 1.55 | 12.63 / 1.89 | 10.86 / 22.36 in | not shown (cut) |
| wide + mediums (`b-core-r`) | 3.90 / 1.27 | 2.84 / 1.40 | 5.10 / 5.25 in | not shown (cut) |

Show threshold 1.00 in (D-036). No evidenced node of either medium is at or below it even before the 1.5 safety factor. **The gate shows nothing on the first court delivery, and no honest version found here changes that.** For comparison the marginal pose block gave 34 to 85 in (D-052); the floor map is 5 to 30 times smaller and still not enough.

**Map honesty on real footage is not established for any fixed framing (D-054, review r1 F3).** The wide's map failed (18 of 55 held-out errors above the map value). The mediums' 0 exceedances rest on held-out floor-equivalent errors, which cannot see a snap bias the held-out frames share with the tuning frames (D-054 b); the only check against truth is the synthetic look-alike above (two shots, one seed). Before the gate may show on real footage for any fixed framing, mediums included, that framing's map needs honesty evidence beyond held-out residuals. No effect on first use: the gate shows nothing.

### Gate decisions and the snap-bias floor (Rayleigh, 2026-12-14 and 2026-12-16)

- Which decisions depend on the D-049 (e) floor: only the fixed-pose `e95_m` (the floor map is computed from the D-049 covariance, whose between sigma is the larger of the estimate and the floor). The verifier, the stillness check and the state machine's timing do not read it. On real footage the floor never binds (estimate 1.26 px against 0.05 px). On clean synthetic evidence it does, and the table above shows what it buys: with it off, the map alone covers 89.8 % of the true error and only the 1.5 safety factor brings the published value to 98.3 %.
- `eval wrong` on SYN-BB uses a stated per-clip calibration claim propagated to the graphic, not a solve (labelled in every report). Run at the floor, twice the floor, the default and the real measured bias:

| Claimed sigma | SYN-BB wrong-graphic frames (15 injections) | Availability, inject none | Worst visible error | GATEOFF re-render wrong / availability |
|---|---|---|---|---|
| 0.05 px | 0 | 61.7 % | 0.60 in | 0 / 90.3 % |
| 0.1 px | 0 | 59.5 % | 0.31 in | 0 / 90.3 % |
| 0.2 px | 0 | 47.8 % | 0.31 in | 0 / 90.3 % |
| 1.26 px | 0 | **0 %** (graphic e95 2.2 to 6.0 in) | — | 0 / 0 % |

- Real snap bias measured on Caleb's clips (M2-13b, D-049) is the prerequisite for trusting the gate on real footage; it is measured (1.26 px) and its consequence is the 0 % row.

### Findings

- **Verifier sensitivity** (SPEC §8.3 report): two shot widths where the verifier alone would miss the 2 in cut threshold, both tilt at a medium: `SYN-BB-MOTION/bb-nfhs-94ft-mixed-s2204` (0.75 px, 2.04 in) and `SYN-BB-GLOSS/bb-ncaa-pan-g100-s2410` (0.75 px, 3.30 in). For camera motion of that size the stillness check covers both, shown by each clip's own stillness-alone T-STILL result (both met their camera event on time with the verifier excluded); the report line now cites that result instead of asserting it. A calibration error of that size is not camera motion: only the graphic's e95 bounds it.
- **Injected calibration error drives availability to zero, never to a wrong graphic:** a 0.02 degree tilt error already leaves 5.8 % availability (the verifier cuts); 0.05 degree tilt, 0.2 degree pan or 1 % focal leave none.
- One frame of `bb-nfhs-mount-shift-s2502` is visible after the gate-off label starts (error under 0.01 in): the mount shift is gradual and the picture has not moved yet on that frame.
- **Fixed-focal calibration initialisation is sensitive to `approx_centre`** (M2-03's code): with the synthetic venue's approximate centre 2.7 m off (+1.5, -2.0, +1.0 m, the offset `calib-synth-proof.sh` uses with a sweep), medium B does not initialise ("0 scalar residuals after initialisation"); at 0.8 m off (+0.5, -0.5, +0.3) both mediums calibrate. Without a sweep there is no head to seed from. Worth an operator note in RUNBOOK (tape-measure the camera position to within about half a metre); not changed here.
- `annotate simulate` places no crossings or centres on these 4 200 px synthetic mediums (every crossing snap refused; line and arc samples only). The calibration copes, but it is not how a person annotates; Caleb's real medium files are also line-only on many frames.

### T-STILL ranges swept by injection (D-047 e; M3-07 follow-up, 2026-12-20)

`SYN-BB-GATEOFF` has one point per T-STILL event class. `eval still --sweep` covers the ACCEPTANCE §10.4 ranges. It injects each disturbance into a locked, unoccluded `SYN-BB-GATEOFF` base shot, wide `bb-nfhs-shake-s2504` (1993 px) and medium `bb-ncaa-bump-s2501` (3108 px), with the disturbance taken off. It then renders the frames in memory with the suite's own renderer and noise; rendering every point to disk would need about 125 GB. Every point is judged by the code `eval still` runs on a suite clip: the stillness check alone, the renderer's gate, and the uninjected T-WRONG arm. Gate-off truth comes from each point's own per-frame `view_displacement_px` (off from the first frame whose median exceeds 0.75 px, plus whip frames), never from its label. Every step starts half way between frames 35 and 36 and runs 30 frames past it. A shake runs two periods plus 30 frames, sized by its truth as the suite's shake row is (largest per-frame median = the stated px, roll share 0.3). A drift runs until 30 frames past its first frame above 2.0 px, capped at 3 000 frames.

**Parity, checked before every sweep:** `SYN-BB-GATEOFF/bb-ncaa-bump-s2501` rebuilt this way (base + 0.05 degree bump at frame 36) gives the suite row's shot exactly. Its truth-derived gate-off frames equal the manifest's (54 frames), and all 90 frames rendered in memory equal the clip on disk in planar hash, luma, matte and truth displacement. Unit tests: injection rebuilds every locked GATEOFF disturbance row (s2501, s2502, s2503, s2504, s2505, s2509, s2510), and a base's camera and scene do not depend on the clip length (90 vs 3 000 frames).

Matte: the suite's matte truth. e95: stated claim 0.2 px. 60 points, 13 037 frames, all PASS:

| Range (points, wide + medium) | Points swept | Events (cut events) | On air at event | Stillness alone late fade / cut | Gate late fade / cut | Truly still frames: cuts, fades | Wrong-graphic frames | Verdict |
|---|---|---|---|---|---|---|---|---|
| bump (12) | 0.02, 0.05, 0.1, 0.2, 0.5, 1.0 deg pitch step | 10 (8) | 10 | 0 / 0 | 0 / 0 | 431: 0, 0 | 0 | PASS |
| drift (10) | 0.002, 0.005, 0.01, 0.02, 0.05 deg/s pitch | 10 (9) | 10 | 0 / 0 | 0 / 0 | 1 288: 0, 0 | 0 | PASS |
| shake amplitude (12) | 0.1, 0.25, 0.5, 1.0, 1.5, 2.0 px at 4 Hz | 6 (1) | 6 | 0 / 0 | 0 / 0 | 628: 0, 0 | 0 | PASS |
| shake frequency (14) | 2.0 px at 1, 2, 4, 7, 10 Hz; 0.1 px at 1 and 10 Hz | 10 (3) | 10 | 0 / 0 | 0 / 0 | 888: 0, 0 | 0 | PASS |
| zoom (12) | x1.005, 1.01, 1.02, 1.05, 1.10, and the 2x extender | 12 (12) | 12 | 0 / 0 | 0 / 0 | 432: 0, 0 | 0 | PASS |

Reading it:

- **Below 0.75 px there is no event.** That covers the 0.02 degree bump at the wide (0.28 px), the 0.05 degree bump at the wide (0.71 px), and the 0.1 to 0.5 px shakes. These points are judged on truly-still frames only: 0 cuts and 0 fades. The gate is allowed to take the graphic off between 0.5 and 0.75 px (SPEC §7.6 fades at 0.5 px measured), and it does for the 0.5 px shakes and the wide 0.05 degree bump. That costs availability, not correctness. The graphic stays on through the 0.1 and 0.25 px shakes and the 0.02 degree wide bump.
- **The top of the shake range sits on the cut threshold.** A 2.0 px shake peaks at 2.0 px, so its truth crosses "above 2.0 px" only where rounding tips it over: 3 of the 7 2.0 px points (medium at 2, 4 and 10 Hz). Those 3 cut on time, and every shake event faded on time.
- **The slowest drift at the wide reaches 1.40 px at the 3 000-frame cap (50 s).** Its fade is judged; its cut is not. The other 9 drifts reach 2.0 px and cut on time.
- Every event's fade had already begun on its first frame above 0.75 px. The graphic was fully off on that same frame for 46 of the 48 events, and one frame later for the other 2 (the medium's 1.0 and 1.5 px shakes).

**Negative control** (scratch worktree with the r2 reviewer's `nc-gate.patch`, never committed; bump and zoom ranges, both widths):

| Switch | Range | Stillness alone late fade / cut | Gate late fade / cut | Verdict |
|---|---|---|---|---|
| `NOTELE_NC=stillhalf` (reading halved) | bump | 0 / 2 of 8 | 0 / 0 | **FAIL** |
| | zoom | 0 / 1 of 12 | 0 / 0 | **FAIL** |
| `NOTELE_NC=stilllag2` (reading 2 frames late) | bump | 10 of 10 / 8 of 8 | 0 / 0 | **FAIL** |
| | zoom | 12 of 12 / 12 of 12 | 0 / 0 | **FAIL** |

The gate line still passes under both switches, because the verifier catches every one of these events. That is why the stillness check is judged on its own output (review r1 F1).

### Commands (release build, this branch; evidence scripts outside git)

```
eval wrong --suite SYN-BB --pose fixed --inject all [--claim-sigma-px 0.05|0.1|1.26] [--verifier-sweep]
eval still --suite SYN-BB [--verifier-sweep]
eval still --sweep --suite SYN-BB-m307 [--bases 2504,2501] [--range <name>]... [--jobs 8] [--jsonl <file>]   # T-STILL ranges by injection
synth suite --out $NOTELE_DATA/synth/SYN-BB-m307 --only SYN-BB-GATEOFF        # adds the extender row
annotate simulate <clip> --frames 0,10,20 --split tuning --shot locked --marking-bias 1.26 --bias-seed 101
calibrate venue ... [--bias-floor-px 0|0.1]
eval confcal --pose fixed --venue <venue.toml> --annotations <dir> --graphics data/graphics/bb-first-use.toml
```

### NOT proven

- Any real-footage stillness, verifier or T-JIT result: `cam1-bump-008` and the settling in medium A / tight B are not run (the stillness reference patches for those clips would come from a calibration of their own framing; not done here). Real T-STILL and real T-WRONG on `REAL-GATEOFF-BB` stay pending.
- The M2-15 keyer's matte: every SYN-BB number uses the suite's matte truth. Re-run on M2-15's matte when it merges.
- The compressed SYN-BB sub-suites (M2-18) for the stillness false-alarm test: not merged at the time of writing.
- T-WRONG on SYN-BB with a solved calibration per clip (it uses a stated claim); the solved-calibration honesty test is the synthetic fixed-focal venue above, two shots, one seed.
- T-JIT on the GATEOFF re-render: it has no `SYN-BB-STATIC` clip (measured on SYN-BB: 0.016 px RMS, limit 0.25 px).
- Linux timings; the GPU path for the verifier and stillness (CPU implementations, measured on macOS only).
- T-STILL range sweep (above), not swept: players during a disturbance (the bases are unoccluded; the occluded GATEOFF drift `s2506` is the only such point); roll-only and pan disturbances (bumps and drifts move the pitch only, as the suite rows do; shakes carry the suite's 0.3 roll share); the cut at the top of the shake range at the wide and at 1 and 7 Hz at the medium (truth peaks at exactly 2.0 px, never above it); the wide's 0.002 deg/s drift cut (1.40 px at the 3 000-frame cap). The sweep frames are the suite renderer's in memory, proven identical to the disk clips on `s2501` only.

## First-use workstation and Ubuntu 26.04 (D-056, D-057; card: production OS and first-use host setup, 2026-12-21)

The production and first-use host is **the first-use workstation** on Ubuntu 26.04 LTS (D-056), with an AJA Corvid 88 as its SDI card (D-057). This section covers three things. First, what a clean `ubuntu:26.04` container proved about the package set and the builds. Second, what ran on the machine itself: this is **the first evidence from the first-use workstation**, so it is labelled with that host and is **developer evidence** (brief §2.5) until the card that owns each test says otherwise. Third, what its Turing GPU lacks compared with what SPEC assumes. The M4-04 "Linux + NVIDIA bench box" numbers came from the CachyOS bench box (RTX 5080), not from this machine.

### The first-use workstation (environment)

Read-only commands, 2026-12-21, as the unprivileged service account. Caleb installed the OS himself. Agents have no sudo there, and every root step is a single command handed to him.

| Item | Value |
|---|---|
| Machine | the first-use workstation: a retired broadcast-graphics workstation |
| OS / kernel | Ubuntu 26.04.1 LTS, Linux 7.0.0-48-generic (GA kernel; the HWE metapackages are held) |
| CPU | Intel Core i9-10900X, 10 cores, SMT off; AVX2 and AVX-512. Installed default: governor `schedutil` (intel_pstate passive), power profile `balanced`. Since the evening of 12-21: governor `performance`, set at runtime by Caleb (a reboot undoes it; docs/RUNBOOK.md §2.8a). Turbo is off (`intel_pstate/no_turbo` 1, 3.7 GHz at most, no `ida` flag: most likely the firmware setting) |
| RAM | 32 GB (30 GiB usable) |
| GPU | NVIDIA Quadro RTX 4000, 8192 MiB, Turing TU104, compute capability 7.5; behind a PCIe switch, Gen3 x16 on every link (the GPU's own link drops to Gen2 at P5). Memory clocks 6501 / 5001 / 810 / 405 MHz; under the engine's load the driver holds P5, 810 MHz (timing retest below) |
| GPU driver | NVIDIA 620.73.04, open kernel module (`nvidia-driver-620-open`, held); CUDA user-mode driver 13.5; no CUDA toolkit or TensorRT installed |
| Vulkan | loader 1.4.341; NVIDIA apiVersion 1.4.357 (discrete); lavapipe (Mesa 26.2.4, CPU) also present. wgpu's high-performance request picks the RTX 4000. |
| SDI | AJA Corvid 88 (PCI `f1d0:eb0d`); DKMS `ajantv2/18.0.0` installed and loaded, one device node (below) |
| GStreamer | 1.28.2, runtime and development files (host set installed 12-21) |
| NDI | runtime 6.4.0 in the service account's home, `NDI_RUNTIME_DIR_V6` set in its login profile (Caleb's install, licence accepted); `avahi-daemon` active |
| Time | chrony 4.8, synchronised |
| Secure Boot | off |
| Updates | 16 packages held: the 15 of docs/RUNBOOK.md §2.4 (kernel, HWE and NVIDIA five, ten GStreamer) plus `linux-generic-hwe-24.04`, an earlier hold. `apt-daily-upgrade.timer` disabled and `Unattended-Upgrade "0"` since 12-21 (before that, `unattended-upgrade` had installed security updates on 12-18 and 12-19). |
| Disk | 850 GB free |
| Rust | rustup in user space; rustc 1.100.1 from `rust-toolchain.toml` |

### Ubuntu 26.04 in a container (Mac worker host, `ubuntu:26.04` arm64, native)

The container is a clean 26.04.1 image. It is arm64, because the Mac is: package names and versions match amd64, but nothing below says anything about x86_64 or NVIDIA. The run went through the worker host's quiet-window gate and disk guard.

- **Package set.** `bootstrap.sh --print ubuntu --host` (tier 1, tier 2 and the AJA build tools, D-056 (d)) installed with exit 0. The only change was dropping the kernel headers, because a container has no host kernel. No package name needed changing for 26.04. The tier 1 and tier 2 sets also installed separately in an amd64 `ubuntu:26.04` container (emulated), and the `--ci` set in an arm64 one, each with exit 0.
- **Versions (26.04.1, 2026-12-21):**

| Package | Version |
|---|---|
| GStreamer (`libgstreamer1.0-0`, `-dev`) | 1.28.2-1ubuntu0.2 |
| gst-plugins-base / good / bad / libav | 1.28.2-1ubuntu0.6 / 1.28.2-2ubuntu0.7 / 1.28.2-1ubuntu1.3 / 1.28.2-1 |
| FFmpeg | 8.0.1-3ubuntu2 (configured `--enable-gpl`: CLI only, THIRD_PARTY.md) |
| Mesa (`mesa-vulkan-drivers`, lavapipe) | 26.2.4-1ubuntu1~26.04.1 (LLVM 22.1.2); Vulkan API 1.4.354 |
| Vulkan loader, `vulkan-tools` | 1.4.341 |
| Kernel headers (first-use workstation) | `linux-headers-7.0.0-48-generic` (GA) |
| clang / cmake / meson / ninja | 21.1.6 / 4.2.3 / 1.10.1 / 1.13.2 |
| OpenSSL (`libssl-dev`) | 3.5.5 |
| dkms | 3.2.2 |

- **`scripts/ci-local.sh --require-swrast --require-ffmpeg`** (the CI gate, on lavapipe): run by part on a quiet host, because a whole-gate run under load lost its real-time tests to the VM's timers.
  - `--part gates`: **PASS** in 742 s. This includes the synth end-to-end with T-FILEIO through FFmpeg 8.0.1, `notele-video rtfile`, and report verify with 15 + 2 reports and 0 problems.
  - `--part tools-tests`: 317 passed and **1 failed**, `calibrate::file_tests::proof_recipe_covers_wide_stop_splits_and_four_refusals`, with `jq: command not found`. A clean 26.04 has no `jq`, and GitHub's runner image does. That is fixed here: `jq` is in tier 1 (D-056 (d)). The same test passes on the first-use workstation, which has `jq`.
  - Workspace tests (part unit, debug, run with `--no-fail-fast`): 545 passed, 8 failed. All 8 are in `notele-engine`'s `video_rt` and all are about timing: tick jitter p99 was 47 ms and frames came out black or late. The VM's timers cause this, not 26.04. The same debug `video_rt` passes 12/12 on the first-use workstation (below).
- **`scripts/build-gst-ndi.sh`**: exit 0. The cargo build took 3 min 53 s (237 s for the whole script). `gst-plugin-ndi` 0.15.1 (gst-plugins-rs tag `gstreamer-1.28.2`, commit `08eeb63`), licence MPL. `ndisrc`, `ndisink`, `ndisrcdemux` and `ndisinkcombiner` resolve. `--check` exits 3 ("no runtime"), which is right for a container with no NDI runtime.
- **`scripts/build-gst-aja.sh`**: exit 0 in 66 s. libajantv2 `ntv2_18_0_0` built static, plus `supportlog`. GStreamer's `aja` plugin is from gst-plugins-bad 1.28.2, licence LGPL. `ajasrc`, `ajasink`, `ajasrcdemux` and `ajasinkcombiner` resolve. `ajasink`'s `queue-size` defaults to 16; the property text says "half of this is allocated as device buffers and equal to the latency". `reference-source` offers `auto`, `freerun` and `external`. `--check` exits 3 ("driver not loaded"). Note: the SDK's demos are not built, because `ntv2vcam` needs ALSA headers.

### On the first-use workstation (developer evidence, first-use host)

Run as the service account over SSH, with no root. The bootstrap packages were **not** installed yet (they are Caleb's step), so only what builds without them ran. Branch `docs/ubuntu-2604-host`.

- **Workspace release build** (default features): finished in 39.8 s with 10 cores.
- **Render tests on the real GPU**, `cargo test --release -p notele-render --features process -- --include-ignored`: **117 passed, 0 failed, 0 ignored, in 10.6 s**. Every GPU test reports `adapter: Quadro RTX 4000 (Vulkan, DiscreteGpu, driver NVIDIA 620.73.04)`. Values from that run (single runs, not timing evidence):
  - keyer submission 2.85 ms (planar) and 3.60 ms (v210) at 1080p, gpu-cpu agreement 1.5e-5 of full scale;
  - readback of 30 tiles: 3.6 ms on the GPU (no-matte v210: 34 tiles, 5.4 ms);
  - an empty layer: 5.2 ms on the GPU, the first submission included;
  - committed keyer preset bake: 25.3 ms.
- **Engine real-time tests**, `cargo test --release -p notele-engine --test video_rt`: **12 passed, 0 failed, in 53.5 s**. Across the 15 real-time runs of the `realtime` tests (`--test-threads=1`; 384x288; L from 3 to 5; 120 ticks each), the worst values were:
  - tick jitter: p99 at most 11 µs, max 858 µs;
  - present end after tick: p99 at most 402 µs;
  - 0 dropped and 0 repeated frames, with latency exactly `D` in every run.

  The same binary in the container above failed 6 of these 12 tests, because the worker host was loaded (load average about 38, tick jitter p99 54 ms). That was the container's host, not 26.04.
- **Synthetic court suite**, `notele-tools synth suite SYN-BB --set ci`: 6 clips, 17 frames, PASS in 40.1 s (worst reprojection 0.0053 px). T-FILEIO NOT RUN, because there is no `ffmpeg` until the host set is installed.
- **AJA driver**: `ajantv2.ko` from libajantv2 `ntv2_18_0_0` built against the machine's own 7.0.0-48 headers. `make` exited 0; vermagic `7.0.0-48-generic SMP preempt mod_unload modversions`; licence `Dual MIT/GPL`; PCI alias `f1d0:eb0d` present. **It is not loaded**: installing AJA's DKMS package is Caleb's step (docs/RUNBOOK.md §2.8), and so is the firmware check.
- **CI gate items run on the machine before the host set**, with the same commands as `ci-local.sh`'s part unit:
  - debug `cargo test -p notele-engine --test video_rt`: **12 passed, 0 failed** in 70.6 s, at load average 0.03;
  - the `jq` test above: passed.

### After the host set: first full bring-up (developer evidence, first-use host; card: first-use workstation bring-up, 2026-12-21)

Caleb installed the host set, the holds, the AJA DKMS package, and the runtime clock settings (docs/RUNBOOK.md §2.2–2.4, §2.8, §2.8a) on the evening of 12-21. Everything below ran as the service account over SSH, with no root, on a git checkout of `main` at `0990a8d`. It is developer evidence from the first-use workstation. None of it is an on-air claim.

**Host checks.** All host-set packages present; 16 holds (table above); `apt-daily-upgrade.timer` disabled; `Unattended-Upgrade "0"`. `vulkaninfo --summary`: `Quadro RTX 4000`, discrete, driver NVIDIA 620.73.04, Vulkan apiVersion 1.4.357; lavapipe (`llvmpipe`, Mesa 26.2.4) is the second ICD. `ci-local.sh` pins lavapipe on purpose (it sets `VK_DRIVER_FILES`, so its results match CI). The engine's render process picks the RTX 4000: its start-up line names it.

**`scripts/ci-local.sh --require-swrast --require-ffmpeg --require-gstreamer`, first-use workstation, developer class**, run by part on a quiet machine (governor `performance`):

| Part | Result | Wall time | Detail |
|---|---|---|---|
| unit | PASS | 490 s | hygiene, fmt, clippy `-D warnings`, workspace tests: 870 passed, 0 failed, 35 ignored (the GPU tests that need a real adapter, run separately below) |
| tools-tests | PASS | 254 s | `notele-tools`: 318 passed, 0 failed, 4 ignored |
| gates | PASS | 384 s | workspace gates incl. the synth end-to-end with T-FILEIO through FFmpeg 8.0.1; report verify 15 + 2 reports, 0 problems |

That is 1128 s for the whole gate. The render tests on the real GPU (117 of 117, above) stand from the earlier run on this machine.

**GStreamer plugins, built in user space from the pinned scripts:**
- `scripts/build-gst-ndi.sh`: exit 0 in 35 s (the cargo build was cached from a first attempt). `gst-plugin-ndi` 0.15.1-08eeb63, MPL. `ndisrc`, `ndisink`, `ndisrcdemux` and `ndisinkcombiner` resolve in `gst-inspect-1.0`, the plugin finds the NDI runtime in the service account's home, and `--check` exits 0. The first attempt failed: the script did not set its own `CARGO_TARGET_DIR`, so in the §2.6 shell (which exports the engine's) cargo built the plugin into the engine's target directory and the script found no `libgstndi.so`. Fixed on this branch: the script now pins `CARGO_TARGET_DIR` to its own source tree.
- `scripts/build-gst-aja.sh`: exit 0. `ajasrc`, `ajasink`, `ajasrcdemux`, `ajasinkcombiner` and `ajadeviceprovider` resolve (gst-plugins-bad 1.28.2, LGPL); `--check` exits 0 with the driver loaded.
- No plugin in GStreamer's blacklist.

**Clocks and the render stage, with no graphic drawn (the 11:38 dry run repeated).** The same 30 s three-process chain (core sim input, null output, synthetic fixed-focal venue), once for each frame layout. A TAKE was sent, but **in all four runs the gate refused on the sim picture (`cut: camera moved`: the test pattern is not the court), so no graphic was drawn** (`drawn` is 0 in every render record of every run). This table therefore measures read + upload + matte with the gate cut, not a render that draws. "Before" is the installed default; "after" is governor `performance` and `nvidia-smi -lgc 1500,2100`. GPU state was read immediately before and after each run, and every 0.5 s during the after runs.

| | before (v210) | after (v210) | before (planar16) | after (planar16) |
|---|---|---|---|---|
| CPU governor / GPU state before and after the run | `schedutil`, about 1.2 GHz / P8, 300 MHz core, 405 MHz memory | `performance`, 3.7 GHz / P5, 1500 MHz core, 810 MHz memory | as v210 | as v210 |
| GPU memory clock during the run (0.5 s samples) | | 6500 MHz in 23, 5000 in 28, 810 in 13 of 64 | | 6500 MHz in 25, 5000 in 27, 810 in 12 of 64 |
| graphic drawn | 0 records | 0 of 1670 | 0 records | 0 of 1671 |
| render degraded entries in 30 s | 24 | **0** | 19 | **0** |
| render records in degraded | 1391 of 1628 (85 %) | **0** | 1101 of 1649 (67 %) | **0** |
| layer used / missed by the core | 185 / 1489 | **1546 / 129** | | |
| read + upload + matte (RenderUpload), mean | 17.9 ms | **8.8 ms** (p99 13.5) | 16.6 ms | **7.7 ms** (p99 12.8) |
| of which read / upload / matte, mean | | 3.32 / 0.66 / 4.14 ms | | 1.53 / 1.01 / 4.15 ms |

Every frame left the core on time in all four runs (1798 out, 0 dropped). With nothing drawn, the clock settings remove the degraded state entirely, but **read + upload + matte is still about three times its 2.5 ms budget**. The GPU was 8.6–8.7 % busy on average (9 % at most) in the two after runs. The matte stage here is the GPU colour keyer (compute pass, then the matte read back to the CPU for the gate), 4.1 ms mean. (This sentence first said the matte was CPU code with no GPU dependency. That was wrong: the timing retest below shows it falls from 4.6 to 3.1 ms when the GPU memory clock is up.)

**Live NDI loop, synthetic venue (plumbing smoke).** A sender on the same machine published the synthetic venue clip (M3-07 `med-a`, looped, 1080p59.94) with a frame counter burned into an off-court corner. The engine received it over NDI, the render drew the logo on the synthetic venue, the core published an NDI output, and a separate receiver on the same machine timed that output against the counter. The control API took the Companion key requests (TAKE, OUT, TAKE, CLEAN, TAKE refused 409 `clean_on`, NORMAL, SEEN, TAKE) and the output followed each one. Three runs at the after clocks: 60 s at 12:38, 70 s at 12:41, and 70 s at 13:27 (the memory-clock check below).

| | run 1 (60 s) | run 2 (70 s) | run 3 (70 s) |
|---|---|---|---|
| **logo drawn** (render records with `drawn` > 0) | **638 of 3468 (18.4 %)** | **486 of 4067 (11.9 %)** | **641 of 4067 (15.8 %)** |
| **render in degraded** (records) | **1771 (51.1 %)** | **2242 (55.1 %)** | **2243 (55.2 %)** |
| degraded entries (graphics off 1 s each) | 31 | 38 | 39 |
| layer used / missed by the core | 1482 / 1991 | 1606 / 2466 | 1643 / 2428 |
| end-to-end latency, sender to output receiver, **whole run**: p50 / p99 / max | 101.0 / 101.8 / 109.0 ms (3238 frames) | 101.4 / 102.3 / 110.0 ms (3837) | 100.4 / 101.1 / 108.9 ms (3837) |
| the same **after the first 3 s** | 101.0 / 101.8 / 107.3 ms (3057) | 101.4 / 102.3 / 105.1 ms (3656) | 100.4 / 101.1 / 104.1 ms (3656) |
| output by the counter: repeated / skipped | 0 / 0 | 0 / 0 | 0 / 0 |
| core: `device_slipped`, `present_late`, `mix_late` | 0, 0, 0 | 0, 0, 0 | 0, 0, 0 |
| core: input dropped | 0 | 0 | 1 |
| GPU memory clock during the run | not sampled | 810 MHz in 184 of 191 samples | 810 MHz in 184 of 191 samples |

A single NDI hop on the same machine, measured alone, is 6.5 ms. **The logo was on for only 12–18 % of frames, and the render was in degraded on about half of all frames.** Every frame still left the core on time (SPEC rules 1 and 2 working), so this is a usable plumbing result and not a usable graphic.

Latency windows: the first published version of this table quoted the run after its first 3 s only, without saying so. Both windows are now given. In all three runs the whole-run maximum is the very first frame the receiver got (t = 0); after the first 3 s the worst frame is 107.3 / 105.1 / 104.1 ms, and p50 and p99 are the same in both windows to 0.1 ms.

Per-stage means from these drawing runs, over the frames the render processed (a degraded record skips every stage and logs 0, so means over all records read about half of these):

| stage (budget) | processed, nothing drawn | drawn |
|---|---|---|
| read / upload / matte | 1.55–1.57 / 1.39–1.42 / 4.61–4.68 ms | 1.54–1.57 / 1.38–1.41 / 4.62–4.69 ms |
| read + upload + matte (RenderUpload, 2.5 ms) | 7.6 ms | 7.6 ms |
| gate | 6.25–6.28 ms | 6.25–6.27 ms |
| draw | – | 2.55–2.60 ms (p99 3.1–3.8) |
| capture to layer ready (RenderLayer, 17.5 ms) | 15.0–15.1 ms | **18.5–18.7 ms** |

What the numbers show: every processed frame is about three times over the RenderUpload budget, with or without a graphic; the gate costs 6.25 ms on every processed frame here, against 0.12 ms when it is cut in the sim runs above; drawing adds 2.6 ms; and a drawn frame's capture-to-layer time is over the 17.5 ms RenderLayer budget while an undrawn frame's is under it. The GPU was 5.0 % busy on average (9 % at most). Which change would bring the render inside its budgets is not established here (it is the GPU memory clock: see the timing retest below).

**GPU memory clock: not locked, so not tried.** `-lgc` locks the core clock only. At 13:26 the idle GPU read P5, 1500 MHz core, 810 MHz memory, and through run 3 the memory clock sat at 810 MHz in 184 of 191 samples (6500 MHz in 7, at start-up), the same as run 2. `nvidia-smi -lmc` was not in effect, so whether a locked memory clock changes these numbers is untested; power management is not ruled out. (Answered by the timing retest below: it is the memory clock.)

**Live NDI camera (a PTZ on the network; name withheld).** UYVY 1080p59.94 BT.709, 8-bit.
- Same chain, 2 min: 7192 of 7192 frames out, 0 input dropped, `device_slipped` 0, 1 sender repeat. The gate refused every TAKE with `cut: camera moved`, which is right: the camera is not looking at the synthetic venue. No graphic was drawn and no pose was set by hand.
- **Audio: every buffer refused.** The camera's audio arrives from `ndisrcdemux` as F32 **non-interleaved** 48 kHz stereo; the NDI input accepts F32 interleaved only (`crates/io/src/ndi/live.rs`), so 7503 of 7503 buffers were refused and the output carried silence. The synthetic sender had no audio, so the earlier runs could not show this.
- `scripts/hil/ndi-loop.sh --minutes 2`, twice: every engine check PASS (core exit 0, 7192 of 7192 out, latency exactly `D` frames, 0 dropped or repeated, tick jitter p99 5 and 320 µs). **The script's verdict is FAIL** both times, on `record-ndi`: it refused the engine's output at frame 14 and at frame 59 with "1 frame lost before it" (`--clock timestamp`). The counter-based receiver above saw no repeated or skipped frame in any of its three runs. The cause is not diagnosed.

**AJA Corvid 88.** DKMS `ajantv2/18.0.0` built and installed for 7.0.0-48-generic; `ajantv2` loaded with one device node. `ajardma` is built and not loaded, which is right: it is NVIDIA GPUDirect RDMA support, the driver build only adds it on request, and the engine moves frames through host memory (`ajasrc`/`ajasink` do not need it). `supportlog -s`: SDK 18.0.0, driver 18.0.0 (build 184), `Corvid88`, bitfile `corvid_88.bit` of 2019-05-17, PCI FPGA version 36, PCIe x8, reference free run, 1080p59.94 present on SDI inputs 1 and 2 (3–8 empty). `ajasrc` on channels 0 and 1: 600 frames each, exit 0, v210 1080p59.94 BT.709 with 16 audio channels, `signal = true`, in 10.26 and 10.27 s. That is the plugin capturing; the engine has no AJA backend yet.

**`ajardma`, settled (timing card, 2026-12-21): not needed, and nothing is hand-loaded.** The plugin is built with `-DAJANTV2_DISABLE_RDMA=ON` (`scripts/build-gst-aja.sh`), the two-channel `ajasrc` capture above ran with only `ajantv2` loaded, and `modinfo` lists no dependency of either module on the other. `ajantv2` is loaded at boot by `/etc/modules-load.d/ajantv2.conf`, which the DKMS package's own install script writes (and its removal script deletes); it lists `ajantv2` only. Not shown yet: that load across a reboot (the machine has not rebooted since the package went in).

### Timing retest: the GPU memory clock (developer evidence, first-use host; card: first-use workstation timing, 2026-12-21)

The live NDI runs above missed the render's deadlines and spent about half their frames degraded. That is an **availability** problem, not a correctness one: in every run every frame left the core on time and clean (SPEC rules 1 and 2). This retest found the cause and measured the same three runs (60, 70 and 70 s, the same scripts, venue, keyer preset, graphic and clip) under three GPU states. Developer evidence from the first-use workstation: not target class (M4-06), not on air. Throughout, the CPU governor was `performance` and the GPU core clock was locked with `-lgc 1500,2100` (docs/RUNBOOK.md §2.8a).

**The cause: the GPU memory clock.** On this load the driver keeps the GPU at P5, where the memory clock is 810 MHz of 6501. The render keeps the GPU about 5–9 % busy in short bursts, and after about 3.5 s of start-up at P0 the driver settles at P5 and stays there through the run. `-lgc` locks the core clock only. Nothing that can be set at runtime pins the memory clock on this GPU and driver: `nvidia-smi -lmc 6501` is refused ("Setting locked Memory clocks is not supported"), application clocks (`-ac`) are deprecated on driver 620, and persistence mode (`nvidia-smi -pm 1`, set by Caleb at 14:22) does not hold it either (third column).

| | 12:38–13:27: persistence off | 14:23–14:28: persistence on, GPU already at P0 | 14:43–14:49: persistence on, GPU starting from P5 |
|---|---|---|---|
| GPU state immediately before → after each run | P5, 1500 / 810 MHz → the same | P0, 1500 / 6500 MHz → the same, all three | P5, 1500 / 810 MHz → the same, all three |
| memory clock over the run (0.5 s samples) | 810 MHz in 184 of 191 (runs 2 and 3; run 1 not sampled) | **6500 MHz in 172 of 172, 192 of 192, 192 of 192** | 810 MHz in 164 of 171, 183 of 190, 184 of 191 (6500 only in the first 7) |
| logo drawn | 18.4 / 11.9 / 15.8 % | **78.1 / 81.4 / 81.5 %** | 11.1 / 16.4 / 12.8 % |
| render in degraded | 51.1 / 55.1 / 55.2 % | **1.7 / 0.0 / 1.5 %** (one entry in runs 1 and 3, none in run 2) | 56.0 / 53.4 / 57.6 % |
| degraded entries | 31 / 38 / 39 | 1 / 0 / 1 | 33 / 37 / 40 |
| late frames (`skipped_late` + `committed_late`); of them drawn | 92 / 113 / 116; 90 / 111 / 114 | 3 / 1 / 3; 0 / 0 / 0 | 100 / 112 / 120; 99 / 111 / 117 |
| drawn frames, read / upload / matte / gate / draw, mean of the three runs | 1.55 / 1.40 / 4.66 / 6.26 / 2.58 ms | 1.63 / 0.99 / 3.14 / 6.32 / 1.54 ms | 1.59 / 1.41 / 4.59 / 6.26 / 2.59 ms |
| drawn frames, serial work (read to draw), mean / p99 | 16.4–16.5 / 17.7–18.5 ms | **13.6–13.7 / 14.9–15.0 ms** | 16.4–16.5 / 17.9–18.4 ms |
| drawn frames, capture to layer ready, mean / p99 (RenderLayer 17.5 ms) | 18.5–18.7 / 21.5–21.9 ms | **14.7–14.8 / 16.1–16.2 ms** | 18.5–18.7 / 21.7–22.9 ms |
| drawn frames over 17.5 ms | 1519 of 1765 (86 %) | **1 of 9332** | 1342 of 1569 (86 %) |
| layer used / missed by the core | 1482 / 1991, 1606 / 2466, 1643 / 2428 | 3282 / 190, 3943 / 130, 3883 / 190 | 1334 / 2139, 1661 / 2412, 1522 / 2549 |
| GPU busy, mean | not sampled, 5.0 %, 5.0 % | 9.3 %, 9.5 %, 9.4 % | 4.4 %, 5.3 %, 4.9 % |

How the degraded share arises: a frame is late when its layer is not ready 20 ms after capture (LayerDeadline), and three late frames within 1 s put the render in degraded for 1 s (graphics off; `crates/render/src/process/degraded.rs`). At 810 MHz the drawn frames' tail crosses 20 ms (p99 21.5–22.9 ms) while undrawn frames stay under (p99 about 15–16 ms). So every time the graphic fades back in, drawn frames go late again, and the render cycles in and out of degraded. At 6500 MHz the drawn tail stays at 16.1–16.2 ms and the cycle stops. The processed frames still not drawn at full clock (694–757 per run) were not broken down further; the script holds the graphic off by request for part of every run (before its first TAKE, OUT, CLEAN), and each TAKE starts with a pre-roll.

**What held P0 from 14:22 to about 14:40 is not established.** It was not persistence mode: at 14:42, with persistence still on, the idle GPU was back at P5, 810 MHz, about 15 W, clock event reason "GPU idle", and the third series started from there. The machine also runs a desktop session on its console whose shell, Xwayland and a terminal are GPU clients; whether activity at that desktop lifts the GPU to P0 was not tested (a check was offered to Caleb that evening; no result is recorded here).

**Latency, both windows** (sender to output receiver, by the burned-in counter):

| | whole run: p50 / p99 / max | after the first 3 s: p50 / p99 / max |
|---|---|---|
| persistence on, GPU at P0 | 98.1 / 100.5 / 106.9; 99.2 / 101.3 / 108.4; 98.2 / 114.8 / 125.3 ms | 98.1 / 100.5 / 102.5; 99.2 / 101.3 / 103.3; 98.2 / 101.4 / 119.4 ms |
| persistence on, GPU from P5 | 99.3 / 100.2 / 109.3; 104.0 / 105.4 / 108.0; 99.7 / 100.9 / 108.9 ms | 99.3 / 100.1 / 103.0; 104.0 / 105.1 / 107.7; 99.7 / 100.6 / 103.6 ms |

The third P0 run started with about 114 ms for its first 3.4 s (one more frame queued), then the output skipped one frame and settled at about 98 ms; the core logged 1 input frame dropped in each of the three P0 runs. Excluding the first 3 s hides most of that transient but not all of it (its worst frame after 3 s is 119.4 ms at 3.43 s), which is why both windows are reported.

**Where the time goes: a stage probe off the NDI path.** A diagnostic program (not committed; a throwaway `examples/` binary built in a scratch copy) ran the render's own per-frame path, `Pipeline::render_raw` (luma read, upload, GPU colour keyer, fixed-pose gate, draw), on the same venue, keyer preset, graphic and clip, paced at 59.94 Hz with no video core and no NDI. It reproduced the live runs' stages to within 0.3 ms, so NDI and the video core are not the cost. It then timed the sub-steps the records lump together. Frames are split by the memory clock sampled at that moment (the driver gives P0 for the first seconds on its own):

| probe, drawn frames | frames | read | upload | matte | gate | draw | serial work, mean / p99 |
|---|---|---|---|---|---|---|---|
| memory 810 MHz (P5) | 3214 | 1.28 | 1.39 | 4.65 | 6.52 | 2.57 | 16.41 / 17.00 ms |
| memory 6500 MHz (P0) | 266 | 1.32 | 0.94 | 3.20 | 6.53 | 1.43 | 13.41 / 17.08 ms |

- **upload** (1.3–1.4 ms at 810 MHz): the 8 MiB planar picture copied by the CPU into the GPU's staging memory (`write_buffer`), about 6 GB/s; the DMA itself is 0.6–0.8 ms.
- **matte** (4.6 ms at 810 MHz): the keyer's compute pass, including the upload's DMA, 1.5–1.9 ms; then the matte read back for the gate, 2.6–2.7 ms (staging buffer, copy, map, copy out, unpack). A bare 4 MiB read back alone is 1.2–1.3 ms.
- **gate** (6.2–6.5 ms, any clock): almost all of it is the stillness check, 6.24 ms: 64 reference patches, each searched ±4 px by normalised cross-correlation, on one CPU thread. The verifier is 0.05 ms. **This is now the largest stage, and it is pure CPU.** It does not contend for memory: 1, 2, 5 and 10 threads each running the whole check at once took 6.23 / 6.25 / 6.24 / 6.25 ms per call, so a split of the 64 patches over the 10 cores would be expected to take well under 1 ms (an estimate; no split was built).
- Single-thread memory copy on this machine: 12.5 GB/s.

**GPU-bound or CPU-bound.** Both, in that order. The memory clock moves upload, matte and draw (together 8.6 ms at 810 MHz, 5.6 ms at 6500); the gate does not move with it. At full clock the render meets its deadlines here with 1.3–1.4 ms to spare at p99 against RenderLayer, with no analysis process sharing the GPU (M4-06 measures that case). The per-stage budgets of SPEC §5.3 are still not met: read + upload is about 2.6 ms against the 2.5 ms upload deadline, and matte + gate + draw is about 11 ms against the 4.0 ms budget for matte, graphics, verifier and gate. **"Needs a faster GPU" is not supported by these numbers**: at its full memory clock this Quadro RTX 4000 meets the deadlines; the remaining gap to the per-stage budgets is mostly single-thread CPU work.

**Not causes, checked:**
- **PCIe.** The GPU sits behind a PCIe switch; every link on the path is Gen3 x16 capable. The GPU's own link trains down to Gen2 at P5 and back to Gen3 at P0, which is the driver's power management, not a slot limit. (It is not "PCIe 2.0 x8".)
- **CPU turbo** is off: `intel_pstate/no_turbo` is 1, the highest frequency offered is 3.7 GHz (the i9-10900X's base clock) and the CPU does not advertise turbo (`ida`), which points at the firmware. It was not changed or tested; it would shorten the gate in proportion to single-thread speed, not remove it.

**Against the Studio's Metal path** (the same probe, same venue, preset, graphic and clip; Apple M4 Max, Metal, host 1-min load 2.6 at start; developer evidence, a loaded worker host): drawn serial work 8.9 ms mean, p99 11.3 ms (read 0.26, upload 0.72, matte 2.56, gate 3.80, draw 1.60). The stillness check alone is 2.9 ms there against 6.2 ms here, and a single-thread memory copy 80 GB/s against 12.5. The read back takes about the same on both (2.8 ms against 2.6), although the Studio's GPU shares memory with its CPU, so the read back's cost here is not mainly the PCIe transfer.

**No persistent setting is proposed.** The card's rule is to make a clock setting persistent only once the numbers justify it. They show the render needs the memory clock at P0 on this machine, but no setting has yet been measured to hold it there. (Followed up below, "GPU memory clock: the latch": no setting holds it; a no-root keep-alive does.) Two notes for whoever picks this up:
- Persistence mode, if it is wanted for other reasons: Ubuntu's `nvidia-persistenced` unit (from `nvidia-compute-utils-620`) is started by the driver's udev rule at boot with `--no-persistence-mode`, so `nvidia-smi -pm 1` lasts until the next reboot and "enabling the service" does nothing (the unit is static). The persistent form would be a systemd drop-in that starts the daemon without that flag.
- Untried candidates: the driver's PowerMizer registry keys (`NVreg_RegistryDwords` in modprobe.d; needs a reboot, and unproven on the open kernel module with GSP firmware that this machine runs), and taking the gate's stillness search off the single thread so the render meets its deadlines even at 810 MHz.

### GPU memory clock: the latch (developer evidence, first-use host; card: GPU memory-clock latch, 2026-12-21)

The timing retest above left one question open: what holds the memory clock at 6500 MHz. This card measured the mechanism, tried to hold the clock without root, and added a go-live gate and an operator alarm (D-058). Developer evidence from the first-use workstation: not target class (M4-06), not on air. Same set-up as the retest (live NDI, synthetic sender at 1080p59.94, the synthetic venue, its keyer preset, graphic and clip; CPU governor `performance`, `-lgc 1500,2100`, persistence mode on), with `nvidia-smi` sampled every 0.27 s (`pstate`, `clocks.mem`, `power.draw`, `utilization.gpu`, encoder sessions, temperature) and joined second by second to the render's per-frame records. Evidence directories stay on the host.

**The latch, measured.** Two runs started from an idle GPU at P5 (810 MHz, about 20 W), 180 and 70 s. Two more, 70 s each, started at P0, held there by the keep-alive below, which was stopped 12 s into the run. Every frame split by the clock at its second:

| frames at | frames | degraded | drawn | serial work, mean / p99 | drawn capture to layer, mean / p99 (RenderLayer 17.5 ms) | drawn over 17.5 ms | upload / matte / draw, mean |
|---|---|---|---|---|---|---|---|
| 810 MHz (all four runs) | 21 761 | 57.5–60.4 % | 12.9–19.5 % | 14.9–15.3 / 17.2–17.3 ms | 18.9–19.3 / 21.4–22.3 ms | 3388 | 1.42–1.44 / 4.77–4.84 / 0.8–1.3 ms |
| 6500 MHz (start-up, and the 12 s before the stop) | 1 096 | 0.0–33 % (start-up entries) | 7–47 % | 12.1–12.7 / 14.8–15.1 ms | 14.4–14.8 / 15.9–16.4 ms | 0 | 1.01–1.06 / 3.04–3.14 / 0.2–0.8 ms |

- **Start at P5: the clock never came back for good.** In both runs the driver gave P0 for the first 3–5 s (start-up), then P5 for the rest. **No run recovered:** neither of these nor the two below once they had dropped to 810 MHz. Once, 154 s into the 180 s run, the GPU went to P0 for 3 s (power 47–52 W against 20–26 W around it); the render drew 82–100 % of frames in those 3 s with nothing degraded, then the clock dropped back to 810 MHz and the render went straight back to cycling in and out of degraded (13–93 % a second). What lifted it for those 3 s is not known; nothing on the engine side changed.
- **Start at P0: the clock fell when the help stopped.** Both runs held 6500 MHz while the keep-alive ran, and the clock fell to 810 MHz within about 1.5 s of the stop, after which the render degraded on 57.5 and 59.5 % of frames for the rest of the run, the same as a cold start. **The engine's own load does not hold the clock it needs**, so a warm-up before the show does not help.
- **GPU busy is low either way:** 4.5–6.6 % mean in every run, at either clock. Power at 810 MHz with the engine running: 21–22 W mean.
- **Why it latches (reading):** the render keeps the GPU 5–7 % busy in short bursts, too little for the driver to raise the memory clock; at 810 MHz upload, matte and draw take 2.2–2.8 ms longer per frame, drawn frames miss the 20 ms deadline, and the render sends frames without graphics a second at a time, which is less GPU work, not more. Nothing in this load pulls the clock back up.
- Per-second Pearson correlation between memory clock and degraded share: -0.18 to -0.49. It is weak because at 810 MHz the degraded share swings 0–100 % from second to second (the one-second degraded cycle), not because the clock does not matter: split by clock (table) the difference is 57.5–60.4 % against 0 % once start-up is excluded.

**What holds the clock without root.** Three candidates, each 45 s on an otherwise idle GPU:

| candidate | samples at 6500 MHz after the first 5 s | power, mean | clock after the stop |
|---|---|---|---|
| an open CUDA context, no kernels (`cuInit` + context, then sleep) | 45 of 148, then back to 810 | 26.7 W | 810 at once |
| an NVENC H.264 encode session, 1080p30 | 147 of 147 | 37.2 W | 810 about 1.4 s after |
| an NVENC session, 640x360 at 10 fps | 148 of 148 | 37.1 W | 810 about 1.4 s after |
| **an NVENC session, 256x144 at 1 fps** | **152 of 152** | **37.2 W** | 810 about 1.4 s after |

The driver holds P0 while any NVENC session is open, whatever the session encodes; the smallest one costs no measurable encoder or GPU time. That is `scripts/hil/gpu-keepalive.sh`: `ffmpeg` with `h264_nvenc` encoding a 256x144 black picture at 1 fps to nowhere. It is not a busy loop: it submits one tiny encode a second to the video engine, not the 3D or compute queues the render uses. A bare CUDA context does not hold the clock (45 of 148 samples) and is not shipped.

**The keep-alive with the engine running:**

| | runs | frames | memory clock | degraded | drawn | serial work, mean / p99 | drawn capture to layer, mean / p99 | drawn over 17.5 ms |
|---|---|---|---|---|---|---|---|---|
| 70 s, keep-alive started 20 s before | 3 | 12 199 | **6500 MHz in 1058 of 1058 samples** | 1.5 / 1.5 / 0.0 % (one start-up entry in two) | 81.5 % | 13.1 / 14.7–14.8 ms | 14.4–14.5 / 15.9–16.0 ms | 5 / 0 / 0 |
| 600 s, keep-alive started 20 s before | 1 | 35 835 | **6500 MHz in 2293 of 2293** | **0.0 %** (1 late frame of 35 835) | 97.9 % | 13.3 / 14.7 ms | 14.4 / 15.9 ms | 11 |
| 2700 s soak, keep-alive started 20 s before | 1 | 161 710 | **6500 MHz in 10 105 of 10 105** | **0.04 %** (the one start-up entry, 59 frames) | 99.5 % | 13.4 / 14.8 ms | 14.5 / 15.9 ms | 59 |

**What it costs** (the same runs):
- **Power:** idle GPU 19.0–20.8 W at P5, 37.1–37.8 W with only the keep-alive: **about 17–18 W more** with nothing else running. With the engine: 38.8–41.8 W mean against 21–22 W at P5, about 19–20 W more (the engine itself costs 1–5 W).
- **Heat:** in the 2700 s soak the GPU went from 43 to 58 °C in the first 15 minutes and then held 58.0–58.1 °C to the end (59.0 °C peak; fan as configured), against 40–46 °C idle at P5.
- **Host:** `ffmpeg` uses 0.5 % of one CPU core and about 250 MB resident (mostly the CUDA driver's mappings), the same in the 600 s run and the soak.
- **Output clock and jitter: no effect measured.** The core output every frame in every keep-alive run (`slipped` 0, `repeated` 0; 1 input frame dropped at start-up, the same as without it). The render's serial work p99 with the keep-alive (14.7–14.8 ms) is the same as at 6500 MHz without it (14.8–15.1 ms), and the stage means match to 0.1 ms, so the encode session does not compete with the render. Sender-to-receiver latency in the 600 s run: p50 99.0, p99 101.2 ms, against 99.8 / 100.8 ms in the 180 s P5 run. One event in the 600 s run, at 153 s: the receiver got a run of frames late by up to 332 ms (the worst five 332, 316, 300, 284 and 268 ms, one frame time apart: one stall of about 250 ms that drained), while the render records and the core counters for that second were normal (60 frames, nothing degraded, no slip). It is downstream of the core (NDI send, or the receiving probe on the same host); whether the keep-alive had anything to do with it is not established. Frames over 102 ms: 177 in the 600 s run, 41 in the 180 s P5 run. The 2700 s soak had no such stall: p50 99.7, p99 101.7, max 113.6 ms, 1293 of 161 479 frames over 102 ms (0.8 %), core output `slipped` 0, `repeated` 0 over 161 838 frames.

**The gate and the alarm, end to end on this host** (the branch's binaries, the same chain and Companion key sequence as M5-10, `[gpu] min_mem_clock_mhz = 6000`):
- **P5, no keep-alive:** `gpu-preflight.sh` read 810 MHz on 11 of 11 readings and said REFUSED, naming the clock and the keep-alive (exit 4). `notele-control --check` printed "now: 810 MHz (P5), BELOW the threshold". In the run, `/health` showed `gpu_slow: true`, `gpu_mem_clock_mhz: 810`, `render_degraded_pct` (round 1's name for `render_missed_pct`) 43.1 then 31.6, and the alarms `gpu_slow` (red) and `render_degraded` ("render degraded on 43 % of the last 520 frames"). Both later TAKEs were refused with 409 `gpu_slow` and the message telling the operator to start the keep-alive. **The first TAKE, 4 s after start, went through:** the driver gives P0 for the first seconds, so control's first readings were 6500 MHz and it takes two readings below the threshold (about 4 s) to declare GPU SLOW. Review r1 closed that hole (below): TAKE now also waits for the clock to have held for `settle_ms`.
- **With the keep-alive:** the gate said PASS (6500 MHz on 11 of 11), `gpu_slow` stayed false through the run and every TAKE was accepted. `render_degraded` was raised for about 10 s at start-up (the render's one start-up degraded entry, 59 frames, 35 % of the few frames in the window then) and cleared by itself.

**Review r1: the start-up hole closed, end to end** (round-2 build, same chain and key sequence, `[gpu] settle_ms = 10000`; the first TAKE comes about 3 s after the render starts, the second about 15 s after):
- **The hole, proven first:** the new state test's scenario (TAKE at render connect + 4 s with two P0 readings) written against the round-1 code (118897d) fails there: the TAKE is accepted (`Ok(true)`).
- **P5, no keep-alive:** the driver ran the clock at 6500 MHz for the first 7 samples (about 3.5 s) after the render started, then 810 MHz for the remaining 125. The first TAKE, inside that start-up P0, was refused with 409 `gpu_settling` ("the memory clock is 6500 MHz and has held ... for 0 s of the 10 s this host needs"); the later ones with 409 `gpu_slow`. Nothing was ever taken, so the render, drawing nothing, kept up even at 810 MHz (one start-up degraded entry of 59 frames, which raised `render_degraded` amber at start-up, then 0.0 % missed): the alarm stayed `gpu_slow`, which is the cause, and the logo never went on air to vanish.
- **With the keep-alive:** the first TAKE was refused with `gpu_settling` (`held_ms` 6123 at the next snapshot); the TAKE about 15 s after the render started was accepted (`held_ms` 12 254), as was the one after NORMAL. 132 of 132 samples at 6500 MHz, nothing degraded, 0.0 % missed.
- **The preflight started together with the render:** at P5 the default 10 s window read 810 MHz on 12 of 19 readings and said REFUSED; the old 5 s window also refused this time, but only on its last 2 of 9 readings, so a start-up P0 a second longer would have passed it. With the keep-alive both said PASS. Before the engine, the 10 s gate said REFUSED at P5 (19 of 19 at 810 MHz) and PASS with the keep-alive (20 of 20 at 6500 MHz).
- **The alarm now counts every frame out without graphics** (taken or not, minus those whose layer was published by its deadline), not only degraded frames among taken ones; over whole runs this is 0.003–0.04 % at 6500 MHz and 59.5–61.4 % latched at 810 MHz with a graphic on air (the render summaries above).

**Verdict.**
- **Without help, the Quadro RTX 4000 on this host cannot carry the first-use path at 1080p59.94.** Under the engine's own load the driver keeps the memory clock at 810 MHz, where the render is degraded on 57.5–60.4 % of frames and nothing brings it back; no supported clock setting holds it (`-lmc` refused, `-ac` deprecated, `-pm 1` not enough).
- **The gap:** at 810 MHz drawn frames take 18.9–19.3 ms mean and 21.4–22.3 ms p99 from capture to layer against RenderLayer's 17.5 ms, **3.9–4.8 ms (22–27 %) over at p99**; at 6500 MHz they take 15.9–16.4 ms p99, 1.1–1.6 ms under. The clock costs 2.2–2.8 ms of serial work per frame (upload +0.4, matte +1.7 ms; draw varies with how much is drawn).
- **With the keep-alive the host holds 6500 MHz:** in every sample of every run (3 x 70 s, 600 s, and a 2700 s soak: 13 456 samples), with the render degraded on 0–1.5 % of frames (0.04 % over the soak's 161 710). It is a workaround that rests on one driver behaviour (an open NVENC session holds P0): measured on this GPU and driver 620.73.04 only, so it is not counted on for other kit, and the gate and alarm make sure a host where it fails does not go live silently.
- **What would fix it properly:** less per-frame work, so the render meets RenderLayer at the low memory clock. The single-threaded stillness search (6.2 ms of the 15 ms, CPU, any clock) is the largest stage; split over the cores it would be expected to take well under 1 ms (estimate, retest above), a saving of over 5 ms against the 4.8 ms p99 gap. Or a GPU whose power management raises the memory clock under this load. Neither is built or measured here.

### Operator dry run, rehearsed over SSH (developer evidence, first-use host; card: first-use operator dry run, 2026-12-21)

`scripts/hil/first-use-dryrun.sh` (RUNBOOK §6) runs the first-use chain end to end as the operator will meet it: live NDI in from a test sender on the same host (the synthetic venue's clip, 1080p59.94, 8-bit UYVY, labelled `8-bit source`, D-017), fixed-pose render on the synthetic venue, NDI out, the M5-10 control API with D-058's `[gpu]` watch, and Companion's keys sent with `curl` at the times an operator would press them (`scripts/hil/first-use-dryrun-keys.sh`; the first three sessions below used an uncommitted earlier copy of it). Every session started from an idle GPU (P5, 810 MHz), with nothing else running. Developer evidence: not target class (M4-06), not on air; evidence directories stay on the host.

**First rehearsal** (script as first reviewed). Latency here came from an uncommitted bench receiver, started after the render and NDI discovery and run for the session's length minus 15 s: its window began a few seconds after the core started and ended about 15 s before the session did (585 s of the 600 s session). That window was not stated in the first version of this table; the review round below replaces it with the committed receiver, which states its window.

| session | gate | TAKE | frames in / out | input dropped, clock slips | memory clock (0.5 s samples) | render degraded | drawn | drawn capture to layer p99 | latency sender to output, p50 / p99 / max (receiver's window, see above; and after its first 3 s) |
|---|---|---|---|---|---|---|---|---|---|
| no keep-alive, 2 min | REFUSED, 810 MHz on 12 of 19 readings | 409 `gpu_settling` at +3 s, then 409 `gpu_slow` (red), never taken | 7192 / 7192 | 0, 0 | 6500 in 8 (start-up), 810 in 238 | 0.84 % (one start-up entry) | 0 % (nothing taken) | — | 109.4 / 110.9 / 118.6 ms; 109.4 / 110.8 / 113.3 ms |
| keep-alive, 10 min | PASS | ready 25 s after the command, first accepted at 26 s | 35 964 / 35 964 | 0, 0 | **6500 in 1206 of 1206 while running**; 810 before and after | **0.16 %** (one start-up entry, 59 frames, before the first TAKE) | 96.0 % | **16.5 ms** | 112.0 / 114.1 / 122.2 ms; the same after 3 s |
| keep-alive, 3 min, render restarted | PASS | ready at 25 s; after the restart 409 `gpu_settling`, then accepted 15 s after it | 10 789 / 10 789 | 0, 0 | 6500 in 375 of 375 while running | 0.89 % (the new render's start-up entry) | 87.0 % | 16.6 ms | 110.4 / 113.0 / 120.1 ms |

**Review round 1** (committed tools: `scripts/hil/ndi-counter-latency.py` receives the session's own output and `first-use-dryrun.sh` prints the latency with its window; the missed share is split at render restarts). Same host, same idle start, API on a separate port and token so the staged operator checkout was not touched. The refusal session ran on the head's scripts. The camera and restart sessions ran on an earlier revision of the round that differed only in the latency receiver (no rebuild-on-silence; stopped later, after the render).

| session | gate | TAKE | frames in / out | input dropped, clock slips | memory clock | render degraded | drawn | drawn capture to layer p99 | latency sender to output, p50 / p99 / max |
|---|---|---|---|---|---|---|---|---|---|
| no keep-alive, 2 min | REFUSED, 810 MHz on 14 of 20 readings | 409 `gpu_settling` 3 s after the render connected, then 409 `gpu_slow` at 18 s and 33 s after it; never taken | 7192 / 7192 | 0, 0 | 6500 in 7 (start-up), 810 in 240 | 0.84 % | 0 % | — | window from the first frame received, 5.8 s after the command (the core started at 3.2 s), to the end, 117.5 s: **109.6 / 111.2 / 119.6 ms**; first 3 s 109.7 / 113.6 / 119.6; after them 109.6 / 111.2 / 115.1 |
| keep-alive, 4 min, render restarted at +77 s | PASS | ready at 24 s, first accepted at 25 s; after the restart 409 `gpu_settling`, ready again 15 s after it, then accepted | 14 385 / 14 385 | 0, 0 | 6500 in 495 of 495 while running; 810 before and after | 0.57 % of the second render's frames (its start-up entry; a render stopped by a restart writes no records) | 91.7 % | 16.6 ms | window from the first frame received, 10.9 s after the command (the core started at 8.2 s, after the keep-alive and the sender's clip decode), to the end, 237.5 s: **113.1 / 115.0 / 123.5 ms**; first 3 s 112.8 / 116.2 / 123.5; after them 113.1 / 115.0 / 118.9 |
| keep-alive, 2 min, a real camera | PASS | ready at 21 s, accepted at 23 s, held by the render's gate for the whole session | 7192 / 7192 | 0, 0 | 6500 in 250 while running | 0.00 % | 0 % | — | not measured (no counter in a camera's picture) |

- **The key sequence, with the keep-alive:** TAKE, OUT, TAKE, CLEAN, then TAKE while clean (409 `clean_on`), NORMAL, SEEN, TAKE. Every answer was as COMPANION.md lists, and the status line showed the logo on air within one 5 s line of each TAKE.
- **The missed share, per part of the session** (control's value covers the 10 s before it, so each part ends 10 s after TAKE became ready). Round 1's restart session: start-up 34.0 %, the run to the restart 0.0 %, the restarted render's start-up (to 10 s after TAKE was ready again) 43.7 %, the run after it 0.0 %. The refusal session never had TAKE ready, so it reports one figure, 35.3 % (the start-up). In the first rehearsal the summary split only at the first TAKE-ready, so the restart session reported "35.3 % from TAKE ready to the end": that was the restarted render's start-up, not a fault in the run, and the split now says so. The 10 min session: 0.0 % from TAKE ready to the end. Each render start raised `render_degraded` (amber) for about 8 s and it cleared by itself. Over the whole 10 min session the core used 99.46 % of render layers on time.
- **Render restart:** the old render was stopped and a new one started against the running core and control. `render_unreachable` came up and then cleared, `render_degraded` repeated the start-up, and TAKE was held with `gpu_settling` until the clock had held 10 s since the reconnection, then accepted. A graphic already on air stays on through a restart (control keeps it taken), which is why the rehearsal pressed OUT first.
- **Latency:** the window is stated, not excluded. The receiver starts as soon as NDI discovery shows the output, 2.6–2.7 s after the core starts; the core's output before that is not in the window, and the report says where the window begins. With the first 3 s of the window and without them, p50 and p99 differ by at most 0.2 ms; in every run the worst frame is the first one received. The p50 moves between runs of the same code (113.1 ms in the table's 4 min run, 108.1 ms in an earlier 4 min run of the round, whose printed report was cut short by the send-log bug fixed in the round and was recomputed from its complete logs), so treat about 110 ms as the figure and the spread as run-to-run. The latch card's 600 s run (99.0 ms) used a different sender and receiver pairing. This is NDI send, the core's fixed delay and NDI receive on one host, not glass to glass. In one back-to-back refusal session the receiver got no frames at all (the output had just been announced by the previous session under the same name; the cause is not confirmed). The receiver now rebuilds itself after 3 s without a frame and logs it; the next back-to-back session needed no rebuild.
- **A real camera as the source** (`--source`, 2 min, on that earlier revision, whose status-line code is the head's): TAKE answered 200, and the status line printed `logo taken, held (cut: camera moved)` with the amber `graphic_held` for the whole session. The API's own graphic entry read `"gate": {"state": "cut", "detail": {"reason": "camera_moved"}, "word": "cut: camera moved"}`, `"tally": "held"`, `"on_air": false`, and nothing was drawn. That is correct: the venue describes only the synthetic court.
- **Over the network:** with `--lan` the API answered from another machine on the network with the bearer token, and 401 without it. The host firewall is off.
- **Operator's time from cold to the first TAKE:** 24–26 s with the keep-alive (keep-alive 5 s, sender start and gate 10 s, settle 10 s), the same in every session.

**The operator's own sitting, and the operator-shell check (card t_6b752483).** The operator's first run on this host stopped at the build step with bash's own `line N: cargo: command not found`: rustup had installed cargo, but neither `~/.profile` nor `~/.bashrc` read `~/.cargo/env`, and the rehearsals above ran from a shell that already had cargo exported. The next run in the same desktop terminal (environment from a login made before `NDI_RUNTIME_DIR_V6` was added to `~/.profile`) stopped at the NDI step and left the test sender running, blocked in GStreamer and deaf to TERM (it was killed by hand once the operator was done). With cargo sourced by hand, his 10 min session ran clean (its session log, read on the host; the e95 figure as reported on the card): 35 964 / 35 964 frames, 0 dropped, 0 slips, 0.0 % missed after TAKE ready, the memory clock at 6500 MHz in all 1 208 samples, the gate PASS on 18 readings, and the gate's confidence on the synthetic venue e95 2.13 mm against the 25.4 mm show threshold. But no TAKE was accepted: the only way given was Companion, not yet set up. A later session with TAKE pressed from a shell showed an amber `scene_not_applied` on every press, clearing by itself. The fixes: the script's checks before it starts anything (RUNBOOK §6), `. "$HOME/.cargo/env"` in `~/.profile` (§2.6), `scripts/hil/notele-api.sh` printed first in step 6, and `scene_not_applied` raised only when the render has not reported a press's revision within 0.5 s (`SCENE_APPLY_GRACE`). Re-verified on this host, after the profile line was added, from the shells the operator has, never from the shell that set it up; a key driver pressed TAKE, OUT, TAKE, CLEAN, TAKE (409 `clean_on`), NORMAL, TAKE, SEEN with `notele-api.sh` and sampled control's alarms and the render's reported revision about every 25 ms for 1.5 s after each press:

| run | shell | result |
|---|---|---|
| this branch, 3 min | the operator's 21:13 shell: no cargo on PATH, no `NDI_RUNTIME_DIR_V6` (`env -i`, `--noprofile --norc`) | the script read `~/.cargo/env` and set `NDI_RUNTIME_DIR_V6` itself and said so; PASS on 19 readings; TAKE ready at 25 s; 10 789 / 10 789, 0 dropped, 0 slips; 6500 MHz in 376 of 377 samples (the other the first, before the keep-alive); render degraded 0.00 %, drawn capture to layer p99 16.8 ms; latency 102.6 / 105.1 / 107.3 ms; missed share start-up 0.0 %, run 0.2 %; the render reported each new revision 59–112 ms after the press, and `scene_not_applied` appeared in none of 465 samples nor in control's event log; exit 0, nothing left running |
| merged main `386d353` (the operator's copy), 2 min | the operator sheet's command verbatim over SSH, `bash -lc` | cargo and `NDI_RUNTIME_DIR_V6` from the login; exit 0; 7192 / 7192, 0 dropped; latency 101.4 / 103.8 / 111.5 ms. The same key driver: revisions reported 59–113 ms after the press, and the old rule raised `scene_not_applied` in 3 samples; the key's own state line read `alarms: scene_not_applied (amber)` after the TAKE and the NORMAL whose report took 110 and 113 ms, as the operator saw |
| this branch, 1 min, no latency receiver | no cargo anywhere (`CARGO_HOME` pointing at nothing), no `NDI_RUNTIME_DIR_V6` | `cargo is not on PATH; the four release binaries were built from this checkout and are newer than every source file, so they are used as built`; nothing taken, so 30 s after TAKE was ready it printed the `notele-api.sh take` line once; 3596 / 3596, input dropped 1; exit 0 |
| this branch, 1 min | over SSH, `bash -lc` | exit 0; 3596 / 3596, 0 dropped; latency 110.4 / 113.0 / 113.8 ms; the reminder as above |

The latency p50 (101–110 ms here) is within the run-to-run spread noted above. The 0.2 % missed share in the first run's run part was seen while the key driver read control's full state 40 times a second; whether the polling caused it was not tested. Still not shown, as everywhere in this section: nothing keys under players (M2-15 not merged) and a crash does not recover (M4-05 not built); bench evidence, developer class.

### Turing (compute capability 7.5) against what SPEC assumes

The development GPUs are Blackwell (RTX 5070 and 5080, compute capability 12.0). The first-use workstation's RTX 4000 is three generations older.

- **wgpu 30.0.2 on Vulkan: supported.** All 117 render tests run on it (above).
- **Vulkan queue global priority (SPEC §5.5 mitigation 3): exposed, but not usable as things stand.**
  - The driver lists `VK_KHR_global_priority`, `VK_EXT_global_priority` and `VK_EXT_global_priority_query`.
  - Creating a device with a HIGH or REALTIME priority queue as the unprivileged service account fails with `VK_ERROR_NOT_PERMITTED` (a direct Vulkan probe, 2026-12-21).
  - The pinned wgpu does not ask for it: `wgpu-hal` 30.0.2 creates one queue at priority 1.0, with no global-priority structure. Its unsafe `open_with_callback` hook lets the caller add the extension and the queue's `pNext`.
  - So mitigation 3 needs both a HAL-level device open in the render process and a privilege (probably `CAP_SYS_NICE` on the render service). Whether NVIDIA grants HIGH with that capability is not measured yet; that is a root step on the bench. M4-06 decides whether it is needed at all. Mitigations 1, 2 and 4 are unaffected.
- **CUDA: 7.5 is the oldest supported generation.** CUDA 13.0 removed offline compilation for anything older than 7.5, and the driver here reports CUDA 13.5. TensorRT 11.5.0 requires compute capability 7.5 or later (NVIDIA's support matrix and support policy, checked 2026-12-21). Turing is therefore the generation most likely to be dropped next: pin the CUDA and TensorRT versions that M4-06 installs (D-018) and do not follow TensorRT's latest without checking. TensorRT-RTX leaves Turing out of its default portable engines (it needs a Turing-specific engine).
- **Tensor-core precisions:** Turing has FP16 and INT8 (and INT4). It has no BF16, TF32 or FP8; those start with Ampere and Ada. Any model the analysis process runs through the CUDA or TensorRT execution providers must run in FP16, INT8 or FP32 on this GPU. SPEC names no precision, so nothing in SPEC changes; the first model card states its precision.
- **Video engines:** Vulkan Video H.264 decode and encode queues are exposed. Turing's NVDEC has no AV1. SPEC assumes no NVENC or NVDEC use (the file backend decodes on the CPU through GStreamer), so nothing is missing.
- **Memory:** 8 GiB, the same as the RTX 5070 laptop. The 1080p frame ring and the analysis model must fit beside the render's textures; M4-06 measures it.

### NOT proven here

- On the AJA card: anything through the engine (it has no AJA backend yet), output, reference lock, T-LAT, and fill and key alignment (M4-09 and M4-10, bench). Only the driver, the firmware version and plugin-level capture on two inputs are shown above.
- The render stage inside its deadlines on this machine **without help**: at the GPU's full memory clock (6500 MHz) the live NDI runs met them (drawn capture to layer p99 15.9–16.4 ms, degraded on 0–1.5 % of frames), but on its own the driver keeps the memory clock at 810 MHz under this load, where the render is degraded on 57.5–60.4 % of frames and never recovered in any run. No supported setting holds 6500 MHz; the GPU keep-alive (an open NVENC session, a workaround measured on this GPU and driver only) does, and the go-live gate and the `gpu_slow` alarm refuse a slow clock ("GPU memory clock: the latch" above, D-058). The SPEC §5.3 per-stage budgets are not met even at full clock (matte + gate + draw about 11 ms against 4.0).
- NDI audio from a sender that sends non-interleaved audio (above), and a clean `ndi-loop.sh` verdict (its `record-ndi` check failed twice).
- Anything on air. **The hardwood keyer (M2-15) is not merged, so nothing keys under players. There is no supervisor (M4-05) yet, so a crash does not recover.** On Caleb's court footage the fixed-pose gate correctly shows nothing (D-054); only synthetic venues show a graphic, and the live camera above correctly showed none.
- Target-class timings (SPEC §5.3), which are M4-06's.

## M4-05: supervisor, systemd units, control live state, crash test (card M4-05, D-068, 2026-12-28)

Built on branch `m4/supervisor` (design D-068, declared before the build):

- **`notele-supervisor`** (`crates/engine/src/supervisor/`, binary `notele-supervisor`): spawns control and one render per channel; exit by `Child::try_wait` every 5 ms; hung by a heartbeat with the child's own pid older than 250 ms (render) or 1 s (control), or no heartbeat within `start_grace_ms` (default 20 s), then `SIGKILL` and reaped without waiting; back-off 0.5 / 1 / 2 / 5 s for quick exits, reset after a 10 s run; `restart_storm` at the third restart in 60 s; a render that exits after its core's `RunId` changed restarts without back-off once the core is live; renders start only on a live core; the cores watched read-only (`vcore_stale`, `vcore_restarted`, `vcore_absent`); `READY=1` and `WATCHDOG=1` (500 ms) to systemd; status block `/<prefix>-st-sup` (counters in `supervisor::run::counter`); one JSON line per event to the journal and the events file. Subcommands `clock`, `sample` (the crash test's heartbeat recorder) and `stand-in` (a GPU-free fake child for tests). The rules are pure functions tested on a virtual clock; `crates/engine/tests/supervisor.rs` runs real children (exit and restart with and without the back-off, `SIGSTOP` killed as hung in 250–300 ms, no first beat killed at the grace, renders waiting for a live core).
- **Render status counters 9 and 10**: frames committed by their deadline with every taken graphic at full gain (gate alpha and take fade both 1) and the newest such `FrameId` + 1 (SPEC §17.2).
- **Render R2 start-up exemption** (round 2, D-068 k): misses before a render's first frame committed by its deadline do not enter degraded; after it R2 is unchanged (SPEC §5.4, §15 R2).
- **Control live state** (`[state] file`, `crates/api/src/live.rs`): written atomically after every change of what is taken or the output mode, before the reply and outside the hub lock; restored at start only onto the same show name and digest (new: `LoadedShow::digest`), else `state_not_restored` and the file overwritten with the start state; a restored take is not held by `gpu_settling`; a restored CLEAN is sent to the core again; a failed write raises `state_not_saved`.
- **Units** (`deploy/systemd/`), **`scripts/install-units.sh`**, **`scripts/check-units.sh`** (the static part of T-CRASH, with `systemd-analyze verify` where the host has it) and **`scripts/check-units-selftest.sh`** (one broken copy per rule, the installer's refusals), both in `ci-local.sh` part unit.
- **`scripts/crash-test.sh`** with **`scripts/crash-test-report.py`** (T-CRASH on file I/O; `--only vcore` for the D-068 h probe; `--only clean` for the restored-CLEAN check against a live core; `--only` takes several groups, comma separated). The input is the synthetic clip looped with `-c copy` (5.5 MB a frame of v210: about 75 GB for 2 rounds and 200 GB for 20, written at about 250 MB/s on the first-use workstation); `--loop-codec prores` (ProRes 422 HQ, 1 MB a frame) exists but its decode in the core made the render late on about 1 % of frames there (100 late frames in 124 s against 2 in 125 s with the `-c copy` loop), degrading it every 5 to 10 s.

Results: franky's 20-round run on the first-use workstation (b46d97c, 2026-12-29) passed 177 of 180 T-CRASH rounds; the 3 failures are `systemctl-stop-start` rounds with black output frames (ring misses), investigated in round 4 below. The video-core watchdog is decided (D-068 h): **no `WatchdogSec=` on `notele-video@` for the first-use path**. From the same run's `--only vcore` (20 rounds each, p50/p95/max): a core `SIGKILL` costs a 202/217/223 ms output gap with graphics back after 1787/1800/2060 ms; a 1 s `SIGSTOP` resumes by itself (output gap 1019/1027/1029 ms) and the supervisor raises `vcore_stale` 243/252/254 ms after the freeze. A core stuck for good stays frozen until the operator acts on `vcore_stale` (RUNBOOK §6: `systemctl --user restart notele-video@<channel>`, or cut away downstream); an accepted open risk for the first-use path, revisited at M4-09.

Round 1 development runs while building the test (developer evidence, first-use workstation, 2 rounds per case, output `null` because the baseline's ProRes file output was late; **not the proof**; superseded by round 2 below):

| case | input | rounds passed | restart ms (to the new child's first beat) | graphics back ms |
|---|---|---|---|---|
| render-kill, render-stop | ProRes loop | 4 / 4 | 362–546 | 797–1986 |
| control-kill, control-stop | `-c copy` loop | 4 / 4 | 15–18 (kill), 969–990 (stop: 1 s hung limit) | unchanged in every round |
| supervisor-kill, supervisor-stop | `-c copy` loop | 2 / 4 | 668–800 (render); systemd restarted the supervisor 326 ms after a kill and its watchdog killed a frozen one 2825–2997 ms after `SIGSTOP` | 1088–1119 when the new render did not degrade, 2086–2218 when it did (the two failures) |
| systemctl restart, stop and start, kill main | ProRes loop | 5 / 6 | 325–587 | 991–1778; 2341 (the failure) |
| vcore-kill (reported) | ProRes loop | 2 reported | render re-attached 1133–1136 ms after the new core's first frame | 1812–2814; **output gap 237–240 ms** |
| vcore-stop, 1 s (reported) | ProRes loop | 2 reported | — | 1809–1825; `vcore_stale` **245–247 ms** after `SIGSTOP` |

In every non-vcore round: zero missed output frames in [event − 1 s, event + 5 s] (from `frames.csv`) and the core's pid, `RunId` and `NRestarts` unchanged.

What decided the 2 s graphics threshold in round 1: **a new render misses its first two or three frames** (its first use of the GPU pipeline), and three misses within a second entered the render's degraded state (SPEC §5.4, R2), which held graphics off for 1 s: graphics were back in 0.8–1.1 s without that hold and 1.8–2.3 s with it. With the ProRes loop the render was also late on about 1 % of frames throughout (its decode in the core) and degraded every 5 to 10 s, which failed both control-kill rounds of a first run for a reason that was not the event; the `-c copy` loop removed that (2 late frames in 125 s).

Round 2 (after D-068 k: misses before a render's first on-time commit do not enter R2; and D-068 f: the supervisor no longer names the go-live gate). One run, `--rounds 3 --only render,supervisor,systemd,clean`, `-c copy` loop, output `null` (the baseline's ProRes file output flagged 301 frames), developer evidence, **not the proof**: **24 of 24 rounds passed**, zero missed output frames and the core's pid, `RunId` and `NRestarts` unchanged in every round. TAKE was ready 15 s after `systemctl --user start notele.target` (25 s in round 1, when the supervisor waited for the gate).

| case | rounds passed | restart ms p50 / p95 / max | graphics back ms p50 / p95 / max |
|---|---|---|---|
| render-kill | 3 / 3 | 370 / 563 / 563 | 791 / 982 / 982 |
| render-stop | 3 / 3 | 540 / 709 / 709 | 959 / 1128 / 1128 |
| supervisor-kill | 3 / 3 | 714 / 727 / 727 | 1133 / 1144 / 1144 |
| supervisor-stop (watchdog kill 2697–2884 ms after `SIGSTOP`; graphics counted from it) | 3 / 3 | 881 / 898 / 898 | 1300 / 1317 / 1317 |
| systemctl-kill-main | 3 / 3 | 879 / 938 / 938 | 1298 / 1358 / 1358 |
| systemctl-restart | 3 / 3 | 525 / 555 / 555 | 944 / 974 / 974 |
| systemctl-stop-start (from the start) | 3 / 3 | 537 / 541 / 541 | 957 / 960 / 960 |
| clean-restore | 3 / 3 | control back in 17–32 ms | not applicable: nothing is taken in CLEAN |

Where a supervisor kill's 1.1 s goes (the three supervisor-kill rounds): systemd's new supervisor 224–379 ms after the kill; the render spawned at once (its core was live); spawn to the render's first heartbeat 334–490 ms (GPU set-up; its first commit was already in that beat); first commit to the logo fully shown about 400 ms (the gate's pre-roll and the graphic's 12-frame take fade); then the 4-frame output latency.

clean-restore (D-068 i, against the live core): CLEAN through the API (the core's mix disabled), the core's mix turned back on by hand over its control socket (a core that lost the disable), `SIGKILL` of control. In each of the three rounds the restarted control restored CLEAN ("live state: CLEAN restored and sent to the video core again (mix disabled)"), the core's own status read `mix_enabled=false`, `/api/v1/output` read `clean`, and NORMAL then answered 200 with the core's mix enabled and the output `normal`; zero missed output frames, the core untouched.

Round 3 (cross-vendor review, findings F1 to F10, franky's decisions):

- **Control live state fails closed** (F1, F10, F9, F2; D-068 i): a save that fails removes the state file and sets a restore latch off the state's file system (`[state] latch`, default `$XDG_RUNTIME_DIR`, else `/dev/shm`); no start restores while it exists; the next fully successful save (directory sync included, required on Linux) removes it. *(Replaced in round 5 by the commit token, below: the latch could be bypassed.)* A refused restore, and running with no show, writes a tombstone (no show, nothing taken, the output mode), so a refused take cannot come back later and a CLEAN pressed with no show is kept. A restored CLEAN's MIX_DISABLE takes a core turn reserved inside `Server::start` before any request thread exists.
- **The crash report never passes on missing evidence** (F3 to F6, F8; D-068 j): windows must be covered (`frames.csv`, or sampler rows bracketing both edges without gaps), graphics need the core's USED layer proven fully shown by the render's counters, control cases may lose no frame, every graphics outage gates at 2 s (stop-then-start from the start; a frozen supervisor must keep graphics on air until the watchdog's kill, timed from the journal), and a run must hold its `manifest.json`'s cases and rounds. `scripts/crash-test-report-selftest.py` holds the review's probes as tests; `--reanalyse DIR` re-reports a run, rebuilding the inventory of a pre-manifest run from `crash-test.log`.
- **The unit lint covers the stop-propagation graph** (F7): a dependency allowlist and no stop path from the supervisor, keep-alive or gate to a video unit, also through `notele.target`.

Round 3 check on the first-use workstation (developer evidence, not the proof): `crash-test.sh --rounds 2 --only control,clean` passed 6 of 6 rounds under the new report (control: every one of the 359–360 output frames of each window fully shown, one render pid; clean-restore: the restored CLEAN sent to the core again). `--reanalyse` was run on copies of franky's 20-round proof directories (made by b46d97c's script, manifest rebuilt from `crash-test.log`); franky fills the proof's numbers here.

Round 4: the stop-start black frames. In franky's proof the 3 failed `systemctl-stop-start` rounds sent black (ring misses, 2, 8 and 83 frames). The same case's `frames.csv` also had ring-miss runs away from any event, and the other 8 cases had none. The hypothesis to prove or refute: the core's file reader stalls on the disk and page-cache path. Developer evidence, first-use workstation, 2026-12-29. Rust as at 1404700, scripts as at e891750 (the two idle runs) and 55a15ad (the others), output `null` in every case (see the baseline row below):

| run | rig input path | ring-miss (black) frames in each case's whole `frames.csv` | rounds |
|---|---|---|---|
| `--only idle --evict off` | as at b46d97c | idle **17 in 4 runs**: 0 in the 600 s window; the runs at +5.2, +5.3, +21.4 and +31.6 s after it, nothing happening | idle reported |
| `--only idle --evict on` | eviction sidecar | idle **0** | idle reported |
| `--only idle,systemd --rounds 20 --evict on` | eviction sidecar | idle 0, restart 0, stop-start **17 in 1 run** (241 s after its last round), kill-main 0 | **61 of 61 passed** |
| the same with `--ahead-s 4` | eviction and 4 s read-ahead | idle 0, restart 0, stop-start **8 in 3 runs** (4.0, 5.4 and 6.2 s after a start), kill-main 0 | 60 of 61: stop-start round 5 failed (3 black frames) |

Per round of the evict run (20 rounds each, p50 / p95 / max): restart: restart 334 / 381 / 388 ms, graphics outage 667 / 701 / 701 ms; stop-start (from the start): 330 / 338 / 338 ms, outage 663 / 671 / 674 ms; kill-main: 615 / 701 / 709 ms, outage 934 / 1034 / 1035 ms. Every round had zero missed output frames and the core's pid, `RunId` and `NRestarts` unchanged. Every idle window: 0 ring misses, 0 missed frames, **0 seconds of pressure above 10 %**. Of the 1013 to 1111 pressure seconds of each run, all but 11 to 15 came while the loop was being written. Of the rest, 10 to 14 were in the baseline (its ProRes output). Each 20-round run had 1 in its stop-start case, the no-eviction idle case had 1, and one run had 1 between cases.

The host, from `sys/`, before and after eviction: page cache 18.9 GB with kswapd scanning 66,556 pages/s (p50), then 1.9–2.0 GB with kswapd at 0 and 26 GB free. Memory pressure never went above 0.2 % in any idle case. Direct reclaim ran at 1,000 to 4,550 pages/s in 167 seconds of the no-eviction idle case, and in none with eviction. The disk (SATA SSD) reads 331 MB/s for the core at 58 % busy with a read await of 9.2 ms (p50). The no-eviction idle runs fell in seconds with io `some` pressure of 5.3 to 14.1 % (2.5 % at p95); one was over 10 %. The evict run's stop-start run fell in a second with no writes in which the disk was 80 % busy at 20.5 ms read await.

Findings:

- **Eviction removes the page-cache churn** (18.9 GB of cache and 66,000 pages/s of reclaim, gone) and the idle case's black frames (17, then 0). That is one 690 s case each way: suggestive, not proof.
- **The hypothesis is refuted for the stop-start failures.** In all three 20-round runs (franky's proof, evict, evict with read-ahead), black frames came only in the stop-start case's core run; never in the other cases on the same rig and loop. With the loop read 4 s ahead into memory (the sidecar's log shows 1.33 GB ahead of the core's offset at each run), stop-start still went black and failed a round. Every such core logged `frame N not in the ring (miss 2)` (not yet captured) and counted input timeouts, i.e. a capture read longer than two periods: 69 in the proof's stop-start core, 4 with eviction, 3 with read-ahead. No other core counted any (sampler counter 13), except the no-eviction idle case's (7) and the baselines'. A probe of the same disk path without notele (a scratch script: 5.5 MB reads paced at 59.94 Hz from a 42 GB loop with the cache dropped, an fsync every 5 s on the same file system, 6594 reads a mode) never had a read over 27 ms (p99 8.3 ms), with or without the sidecar. CPU was 78–80 % idle at the misses. The proof's longest runs (46, 51 and 95 frames: up to 1.6 s) are far beyond any read time measured here.
- **Read-ahead is not used**: in the probe it made reads slower (p50 1.0 ms to 5.9 ms, 92 reads over 16.7 ms instead of 1), and the run with it still failed a stop-start round. The option was removed in round 5.
- The baseline's black frames (365, 509, 540 and 644 frames in the four runs, with the ProRes HQ file output) did not change with eviction or read-ahead. They come with the file output, which is why every case runs with `null` output, as in rounds 1 to 3.

What is left (proposed, not done): something in the stop-then-start sequence delays the core's capture by 50 ms to 1.6 s, sometimes long after the last round. Finding it needs one of these, both outside this card: (a) a card that may change the video core or `crates/io`, to write the capture's read duration per frame into `frames.csv`, log the input's wait on a timeout, then loop stop-start alone; (b) off-CPU profiling of the core's capture thread during stop-start (`offcputime-bpfcc` or `perf sched` are on the workstation), which needs root there (`perf_event_paranoid` is 4): Caleb's call. Until then a stop-start round can fail on the rig (1 of 20 in one of the two runs here, 3 of 20 in the proof).

Round 5 (re-review findings R1 to R10, franky's decisions):

- **Restore needs a commit token** (R1, R2, R3, R4, R8; D-068 i as amended): the after-failure latch is gone. A token on tmpfs (`[state] token`, default `$XDG_RUNTIME_DIR/notele-control-<h>.commit`, `<h>` from the canonical state path) vouches for the state file by path, generation and SHA-256. It is unlinked before any TAKE, OUT, toggle, show load, CLEAN or NORMAL reaches the render, the core or the subscribers, and written again only after that change's save fully succeeded and only if no newer change was published (a skipped or superseded save clears no alarm). A start restores only on positive proof; an unreadable token directory (R1), a token of another state file (R2), no token (any interruption after the unlink, R3; a reboot, by design) all refuse. A token equal to the state file is a config error; one on the state file's file system or off tmpfs disables restoring for the run (`state_restore_disabled`, R4). A failed unlink raises the red `state_token_not_cleared`, and the change goes ahead.
- **The crash report** (R5, R6, R7): a lost first or last tick of a window is a missed frame (frames.csv must reach past both edges), and a rise of the core's own bad-frame counters fails a clean-looking frames.csv; a frozen-supervisor round without the journal's watchdog kill is incomplete; a new run refuses a non-empty `--out`, and the manifest's attempt id must be on every `complete` marker and raw row (a pre-manifest or pre-r5 directory needs exactly one run banner).
- **The eviction sidecar** (R9): pinned to the input's inode, the core verified by MainPID and start time every second, eviction only behind the slowest steadily advancing descriptor, suspended on any seek, new descriptor or new core, gone with its parent shell, every range logged; `scripts/crash-test-sys-selftest.py` (mock `/proc`) is in `ci-local.sh`.
- **CI:** the unit part's timeout is 21 min (D-048: its slowest measured job is now 820 s; a 15 min timeout cancelled run 52510612190's at 916 s; the re-run passed in 646 s).
- **D-068** is its declared text again, every later change in one dated amendment (R10).

Round 5 check on the first-use workstation (developer evidence, not the proof; after franky's 98dd3e7 proof had finished): `crash-test.sh --rounds 2 --only control,clean` passed 6 of 6 and `--only supervisor` 4 of 4. Every restarted control restored through the commit token (TAKE 1301 after each control kill and stop and each supervisor kill and freeze, CLEAN in clean-restore; no refusal, restore never disabled), and no token was left in `$XDG_RUNTIME_DIR` after either run. Restart ms p50/max: control-kill 11/16, control-stop 932/984, clean-restore 17/17, supervisor-kill 484/548, supervisor-stop 3333/3616 (the watchdog's kill 2829–3032 ms after `SIGSTOP`, from the journal); graphics outage max 868 ms (supervisor-kill) and 984 ms (supervisor-stop); 0 ring-miss frames in every case's frames.csv. The reworked sidecar on the real `/proc`: 1443 ranges advised, 14 suspensions (6 new cores, 8 descriptor changes), page cache p50 4.3 GB and max 5.8 GB while it evicted (2 GB in round 4, which evicted behind the highest offset). The sidecar's Linux selftest (descriptors by inode, exit with a killed parent) passed there.

Round 6 (re-review 3, findings N1 to N8, franky's decisions):

- **Save outcomes carry their generation** (N1): `state_not_saved` and `state_token_not_cleared` record the generation they are about, and a commit that finishes late (its result applied after a newer failure's) no longer clears them. Without this a late commit could erase a newer failed OUT's alarms and stop its retry, and with a failed unlink the old TAKE restored with no alarm left (the reviewer's deterministic schedule). The retry now follows the newest uncommitted generation. A test-only seam in `persist` replays that schedule, with the save, the unlink and the token write failing.
- **No token while an output change is in flight** (N4): CLEAN's and NORMAL's core commands, and the restored CLEAN's reassertion, are counted from before their core turn to their completion; a save meanwhile is deferred, and the completion's state is saved and committed. **CLEAN always announces** (N5), so a repeated CLEAN unlinks again before it reaches the render or the core.
- **The crash report** (N2, N3): windows are taken by tick, so with ordinary output jitter a lost first or last tick is still a missed frame; the core's counters must be valid evidence (all present, never going back) before either branch, and no counter's fall offsets another's rise.
- **The sidecar** (N6, N7): every descriptor open on the input bounds what it evicts, paused or not; an unreadable start time suspends it; the seek rule is called a heuristic; its MainPID query is bounded at 0.5 s and reaped, and it exits within a second of its parent.
- **D-048** has a dated amendment for the 21 min unit timeout (N8); D-068's amendment has further lines for (i) and (j).

Round 7 (re-review 4, findings N9 to N11): a short or malformed sampler row no longer disappears (a window overlapping it is incomplete, and a counter that is not a number no longer crashes the report) (N9); a sidecar descriptor whose stat or fdinfo cannot be read suspends eviction instead of leaving the bound (N10); the hung-MainPID test now really hangs, is killed by the timeout and has a negative control (N11). Two defects the round-7 box gates found: a timed-out MainPID query left its own child holding the pipe on Linux, so the sidecar waited 30 s instead of 0.5 s (the query now runs in its own session and its whole group is killed); and the clean-restore dev run failed one of six rounds because the poll loop's save retry superseded a request's save in flight, so a CLEAN reply could go out ~25 ms before its commit token existed (the retry now waits for a save in flight). The token-location test's Linux positive branch now runs where `/tmp` is tmpfs too. Round 8 (re-review 5): a sampler row with an empty or unknown role is now an error against every overlapping window (N12), and the sidecar's recovery test checks the whole second after a fault, on a slow reader that keeps reading, where only the hold stops eviction (N13).

Not done here, on purpose or for later:

- The supervisor's alarms go to its journal and events file only; control's API does not show them yet (SPEC §17.2 "alarms go to the control API and the logs": a follow-up card).
- Analysis is not supervised yet (M4-03); its counter in the status block stays 0.
- Round 2: the supervisor unit no longer names the go-live gate (D-068 f). In round 1 it wanted it and was ordered after it, so bring-up waited for the gate's 10 s window and a failed gate unit was started again with every supervisor restart, adding that window to the restart; now only `notele.target` pulls the gate in, ordered after the keep-alive, and it watches the clock while the engine comes up.
- On the bench box a user manager runs only while the account has a session, and logind's `RemoveIPC=yes` deletes the account's shared memory when its last session ends: keep a session open for a run (RUNBOOK §6).

## t_863c40bd: input trace, the file-input stall, NDI under the crash rounds, keep-alive exit 255 (D-069 and its six amendments, 2026-12-29)

Built (D-069 a to f, h):

- **The trace** (`notele_io::trace`): a bounded MPSC queue of fixed-size records, every slot allocated at open; a push makes at most 4 compare-exchanges and atomic stores (review B1), then drops; drops are counted as full or contended. Thread ids are read once per thread (`/proc/thread-self`) and cached thread-locally; the capture thread registers before it marks itself RT. `notele-trace` drains and flushes every 100 ms and samples `/proc/self/task/<tid>/{stat,schedstat,wchan}` of every traced thread every 1 ms (Linux; on macOS the header says the sampler is off). A `sched` row is written on a change of state, fault counts or wait channel, else every 50 ms; slices are treated like the times (they advance whenever a thread runs), so they do not trigger a row on their own. The file is appended to, one run per core start, each with its own header and pid, starting on a line of its own after a torn last row (review S1): a core that ends its frame budget is restarted by systemd with the same configuration, and a truncating writer lost the finished run's trace (found on the first dev run, r863-file-a, aborted). What a killed core leaves is the file as of its last completed flush (nominally every 100 ms; a stalled writer or disk can make it longer); the writer never syncs, so a power loss can lose more. The file grows without limit: `[input] trace` is for bounded diagnostic runs, not a standing setting.
- **Probes**: file `read` (filesrc, pulled by the demuxer's thread; the first reads are typefind's), `demux`, `dec_in`/`dec_out` on the decoder (ProRes), `conv` (videoconvert's output = the appsink's arrival), `pull` per capture; the crash rig's v210 loop has no decoder (decodebin outputs raw v210), so there `dec_in` is absent and `dec_out` is decodebin's output (the header says so). NDI `recv`, `demux`, `sink`, `pull`. Without `[input] trace` nothing is attached or allocated (tested: no probe, no trace, no `notele-trace` thread).
- `scripts/input-trace-report.py` (stdlib; selftest in `ci-local.sh`): per-stage inter-arrival p50/p99/max and gaps over 50 ms; for every run of non-valid frames and every arrival gap over 3 periods each stage's own gap, the first stage to stop, its thread, that thread's time in each state and wait channel, its fault, on-CPU and run-queue-wait deltas, the frames in flight between the stages (multiqueue, appsink) and the capture calls.
- `crash-test.sh --trace` and `--input ndi` (sender on the same host from the same clip, no loop file or eviction sidecar, the unit given the NDI runtime by `install-units.sh --ndi-dir`); the report only labels `input_kind`. The loop's size is now read with `stat`: uutils' `wc -c` read the whole 360 GB loop (15 min in D state) on every run.
- **F-1**: `SuccessExitStatus=255` on the keep-alive; `check-units.sh` rule `keepalive-stop-ok` and two selftest mutations. On the first-use workstation (scratch unit dir): start, stop, `is-failed` = `inactive`, `Result=success`; the same unit without the line: `failed`, exit 255.

Cost of the trace (first-use workstation, plain RealTime core, v210 file input, `null` output, no layers, 3 x 60 s each way, alternating): `mix_time_us` mean 1531/1537/1541 untraced, 1571/1526/1537 traced; `tick_jitter_us` p99 8/5/5 untraced, 6/3/7 traced; 0 black either way; CPU of the process +2.1 s per 60 s (about 3.5 % of one core, the 1 ms sampler).

What the trace found (first-use workstation, release binaries at d1a782d, file input with the eviction sidecar, `null` output; developer evidence):

- r863-file-b (`--only idle,control --rounds 6 --idle-s 900 --trace`): PASS 13 of 13. Idle 900 s: 0 black. control-kill: 0 black. control-stop: one run of **16 black frames** (frames 14180 to 14195, after the last round). The demuxer thread (`qtdemux0:sink`, the only thread that reads the file) stopped first: it made no buffer progress for 233 ms (between two `read` records, which mark read completions, not a timed read call). At every sched row written through the gap (from 0.320 s, then every ~50 ms, since nothing in state, faults or wait channel changed at the 1 ms samples in between) it was in **D on `folio_wait_bit_common`**, with on-CPU time, run-queue wait and slices unchanged between the rows (it was not scheduled in), 0 major faults. The state, `schedstat` and `wchan` are separate reads stamped with one time, so this is a 1 ms-resolution observation, not an atomic scheduling history. The multiqueue held 0 frames and the appsink 1 when it stopped; the capture thread got 5 timeouts (33.4 ms each) and black went out. The second before had read await 11.6 ms (6.2 to 6.8 otherwise), io full pressure 12.8 %, disk busy 77 %, read 284 MB/s, writes 0.1 MB/s, no reclaim.
- r863-file-c (`--only render,systemd --rounds 6 --trace`): PASS 30 of 30, 0 black in every case. render-kill had three more read stalls of the same kind, absorbed: 103, 117 and 148 ms between reads, 84 to 96 % of each in D on `folio_wait_bit_common`; the appsink was down to 0 frames when the reads resumed.
- Every other arrival gap over 50 ms in these runs is a core's start-up prefill (appsink full at 4 to 5 frames, multiqueue 2 to 3, the capture thread not yet pulling) or a core restart. The baseline's black frames (339, 370; ProRes output) are another class: the capture calls return samples, but late (pull gaps 22 to 36 ms, the capture thread runnable-waiting), with the CPU taken by the encoder and the reader in D; frames.csv calls them `missing` (`NOT_YET`).
- So, as measured: the file input stalls when the reader makes no progress for 100 to 233 ms while it waits in the kernel in a buffered (page-cache) read, `folio_wait_bit_common`; the host's disk statistics for that second show the read latency up. The pipeline holds about 2 frames in decodebin's multiqueue and 4 in the appsink, about 100 ms, so a wait past that is black. This localises the stall to a host-side buffered-read wait under the rig's load (D-069 g): one SATA SSD (an MX500 1 TB, ext4 without `discard`, weekly `fstrim`, last run before the M4-05 proofs) streaming a 105 to 337 GB loop written just before, at 55 to 75 % busy. It does not measure one request's latency, nor tell block-queue time from device service time, nor say why: that stays open until the root-approved block-I/O profiling below. Not fixed here (buffering is D-069's "not decided here").

NDI (r863-ndi-a, `--input ndi --only idle,control --rounds 6 --idle-s 900 --trace`): PASS 13 of 13; 0 black frames in idle (900 s), control-kill and control-stop; no `sink` gap over 50 ms in any of them (largest 20.9 ms; p99 one period); 0 records dropped. The NDI baseline (ProRes output) had 27 black frames in 8 runs with no `sink` gap over 50 ms (largest 40.7 ms): the capture thread was runnable-waiting 25.6 s of 90 s behind the encoder, the baseline's class.

**franky's 20-round proof, file vs NDI** (first-use workstation, release binaries at 9cccf56, every case traced, `--systemd`, run back to back on 2026-12-30 00:51–04:34 UTC; crash-test gate and report rules unchanged; every round reported in each run's `summary.txt`):

| run | input | rounds | crash-test verdict | non-valid frames outside baseline | longest input-stage gap |
|---|---|---|---|---|---|
| default (9 cases) | NDI | 180 | PASS 180/180 | 0 of 317,736 (0 repeated, 0 dropped, 0 no-signal, 0 timeouts) | `sink` 23.0 ms |
| vcore (kill, stop) | NDI | 40 | PASS 40/40 | vcore-stop: exactly one 61–63-frame run inside each of the 20 SIGSTOP windows (the core holds the receiver), nothing outside; per-tick repeats/drops 0 outside the windows | fault gaps only (~1.02 s, the hold) |
| clean-restore, idle | NDI | 6 | PASS 6/6 | 0 (idle 41,358 frames) | `sink` 19.9 ms |
| default (9 cases) | file | 180 | **FAIL 2/180** (render-kill rounds 5, 6: 1 and 2 black frames in-window, ring miss; corrected by t_09bad2e3 from the proof's `rounds.csv`, earlier written as control-kill) | 138 black in 14 runs across 4 cases (control-kill 55, supervisor-kill 40, systemctl-restart 22, render-kill 21) | `read` 333 ms; 46 `read` gaps over 50 ms |

The round-8 `input-trace-report.py` over the file run's traces names `read` on the demuxer thread as the first stage to stop in 41 analysed events (a stall that also made black is analysed twice, as an arrival gap and as a black-frame run), with the reader in D on `folio_wait_bit_common` through them (the longest, 333 ms in supervisor-kill: D 95 % of the gap, 0 major faults), all in exactly the four cases with black frames; the five clean cases have no such event and no D row. The 9cccf56 NDI default run re-read with the final `crash-test-ndi.py` (on a copy, with the manifest fields it now needs added): `NDI receive evidence: clean` over all 9 cases. vcore-kill leaves no frames.csv (the killed core is the one that writes it), so its receive side is `unavailable` by D-069's rule, judged instead from the render side by the unchanged report (core gap 181–190 ms). Baseline cases (ProRes file output, CPU-bound) keep their known black frames on both inputs (30–71 NDI, 385 file) and are not this class.

So: the stall is a property of the rig's file input on this host (a buffered read of the loop file waiting 100–333 ms in the kernel), not of the video core's capture, scheduling or the crash rounds. Live NDI input under the same rounds is clean. Not fixed here; the file harness options are a separate decision.

Needs root (Caleb's approval, D-069 d), to name the device-side cause: drive SMART data; during a traced file run, a bpftrace script that prints every block I/O of 50 ms or more with CLOCK_MONOTONIC stamps (joins the trace's `mono_ns`) split into queue and device time, plus `offcputime-bpfcc` kernel stacks of the core's ≥ 50 ms uninterruptible waits; then `fstrim` before a repeat run. The exact commands, blast radius and rollback are on card t_863c40bd.

## t_09bad2e3: the crash test's file input as a cycled MOV on tmpfs (D-071, 2026-12-30)

Built (D-071 a to d; no rule, threshold, verdict or crate changed, f), with review r1's changes:

- `scripts/mov-cycle.py` (standard library only): `<in.mov> <out.mov> --frames N` keeps the clip's bytes before its `moov` and writes a new `moov` whose one video track lists N samples, sample k the bytes, duration, composition offset and sync flag of clip sample k mod n (`stts` run-length coded, `stsz`, one sample per chunk, `co64`, `stss` / `ctts` when present). `mdhd` gets the decode duration. `mvhd`, `tkhd` and the one `elst` segment get the edited presentation: from the edit's media time to the end of the last *presented* sample, rounded up to a movie tick (with B-frames a cut can end on a reordered frame, review r1 B2). Every other box, `stsd` included, is copied byte for byte. It reads only box headers and the `moov`, writes an exclusively created `.tmp`, syncs it, reads it back and verifies it (each sample against clip sample k mod n, every header duration recomputed from the written tables), then renames. Refused (exit 3, reason named):
  - inputs outside what the selftest proves, among them an edit that would trim, skip or add time (the edit must start at the first sample's presentation and end after the last sample's start, also once read in media ticks rounded down, so sub-media-tick margins are refused, and no later than the presentation's end rounded up to a movie tick; review r1 B1, r2 B4);
  - `ctts` without an edit list, `ctts` version 1 with negative offsets, and `ctts` version 0 with an offset of 2^31 or more (FFmpeg's demuxer leaves the last `ctts` entry out of its decode-time shift, so such a cut demuxes with other decode times than `-stream_loop`'s; review r2 B5);
  - headers too short for their version (S2).

  SIGTERM/SIGINT unwind through the `.tmp` cleanup; a `.tmp` already there is a usage error and is never touched (S3). On a 1080p 30-frame v210 clip (166 MB) the 47,353-frame loop of the idle case took 0.12 s on the worker host, with a 0.38 MB `moov` (first build; not re-measured in r2).
- `scripts/mov-cycle-selftest.py` (in `ci-local.sh`, part `unit`; NOT RUN without FFmpeg unless `--require-ffmpeg`). What it proves is equality with FFmpeg's `-stream_loop` cut to the same N, *on its fixtures*, with the FFmpeg it runs on (9.0.2 on the worker host; CI's on ubuntu-latest). The comparison covers:
  - packets (time base, dts, pts, duration, size, hash, keyframe and discard flags) and decoded frames (framemd5);
  - `mvhd` / `tkhd` / `mdhd` / `elst` values, read by the test itself.

  The fixtures:
  - v210, variable-duration v210, ProRes;
  - MPEG-4 B-frame cuts of 1, 2, 3, 4, 5, 8, 9, 10 and 22 frames from 9;
  - movie timescales of 1000, 600 and 1 against 60000;
  - no edit list;
  - a 64-bit `mdat` size, a size-0 `moov`, version-1 headers, `co64` input and multi-entry `stsc`.

  Every refusal fires with exit 3 and leaves nothing; where python3 loads GStreamer, a cycled v210 file read through `filesrc ! decodebin ! appsink` gives N frames at k·1001/60000 s (±1 µs) with source frame k mod n's bytes. It is not a proof for codecs, GOPs or box layouts outside those fixtures; those are refused where the tool can name them, and otherwise unproven.
- `scripts/crash-test.sh --loop-layout cycle|stream`, default `cycle`:
  - The clip (or its ProRes transcode) is remuxed into `${XDG_RUNTIME_DIR:-/dev/shm}/notele-crash-<prefix>.loop` and cycled there. The run is NOT RUN unless `findmnt` calls that root tmpfs. Room on tmpfs for twice the remux plus 64 MB is checked first.
  - No disk room is counted for the loop, and no eviction sidecar starts.
  - Every run takes the prefix's lock first (`notele-crash-<prefix>.lock` in the same root, `flock -n`, held until its cleanup); a second run of the prefix is NOT RUN, nothing deleted (review r1 B3). The loop directory carries an owner marker; a stale one is removed only under the lock and only if it holds the marker and the harness's files, and the cleanup removes the directory only if it is still the one its own run made (a real directory of the recorded device:inode whose `owner` holds that run's token), else leaves what stands there and says so; it is best-effort, so a step that fails (a log that cannot be written included) never skips the removal or the lock's release, and one that blocks (a stalled `systemctl`, a log `tee` that cannot open its file) is ended by an INT or TERM to the process group, after which cleanup goes on to the release, keeping the run's exit status; cleanup does not time its steps out itself (review r2 B6, S4; r3 B7). A TERM or INT while `loop_make` runs is held by the shell until the new directory is marked as the run's (r3 B8); a signal to the whole process group can still end the `mkdir` itself after it made the directory, so an interrupted preparation can leave at most an empty directory, which the next run of the prefix removes under the lock with `rmdir` and logs (r4 B9). With `--output-kind null` or `file` every case takes that output whatever the baseline said; `output-kind.txt` and `summary.txt` keep the baseline's verdict, and `manifest.json` records the kind used and its source, `baseline` or `forced` (D-071 h). `scripts/crash-test-loopdir-selftest.py` proves this on a scratch root (lock legs on Linux only).
  - `stream` is the previous layout.
  - The manifest gains `loop_layout` (null for NDI), `loop_bytes`, `loop_frames` and `loop_on_tmpfs`; `summary.txt` gains `input: file, loop layout <x>` (a manifest without the field reads `stream`).

Proof on the first-use workstation (D-071 g, at ebe66d5, `--output-kind null`): the traced default-layout run `t09-cyc-20261230T150646Z-file-cycle-b` PASSED 180/180 with 0 non-valid frames of 323,670 and 0 SSD read events (longest read gap 92.2 ms). Its `--loop-layout stream` negative control `t09-neg-20261230T124143Z-file-stream` FAILED 178/180 (`systemctl-stop-start` rounds 1 and 2) on 12 SSD read events of up to 319.9 ms. The first (g) run at 0e28e29 chose a file output and was INCOMPLETE; see the next section.

## t_ca6908a4: the render falls behind beside a ProRes HQ file output (D-073, 2026-12-30)

Developer evidence from the first-use workstation (not target class, not on air). File input, `--loop-layout cycle`, the synthetic venue's clip; CPU governor `performance`, turbo off (3.7 GHz, see "The first-use workstation"); no root step was taken. The runs below are D-071's own (`t09-cyc-…`) and four short runs of this card at `dd0db8a` (`t0ca-…`, `crash-test.sh --rounds 1 --systemd --input file --only idle --idle-s 120`), run on that host while nothing else ran there. Evidence directories stay on the host. No engine, harness, gate or threshold changed.

**Cause: CPU contention, and nothing else that was measured.** With a ProRes HQ file output, libavcodec's `prores_ks` encoder (the library `avenc_prores_ks` links, `libavcodec.so.62`) runs one slice worker per CPU and needs about twice the whole machine at 1080p59.94, so it never idles. Every other thread on the host is `SCHED_OTHER` at the same priority (the crash configs have no `[rt]` section, so `policy = "none"`, and the render process has no scheduling setting at all), and they queue behind the encoder. The render then misses frames, `render_degraded` holds the graphics off again and again, and the logo never becomes fully visible, which is why every case of `t09-cyc-20261230T142400Z-file-cycle-a` was INCOMPLETE ("render counter 9 not advancing").

| run | output | the render's layer used | file encoder kept (of presented) | host CPU (vmstat) |
|---|---|---|---|---|
| file-cycle-a (0e28e29), baseline | file | 51 of 5394 (0.9 %) | 2568 of 5397 | user 95–96 %, idle 2.5–4 % in every case |
| file-cycle-b (D-071 proof), baseline | file | 22 of 5394 | not read | user ≈ 95 % |
| file-cycle-b, the nine cases | null (forced) | 28,995 to 35,348 per case (cases of up to 35,364 frames) | — | user ≈ 16 %, idle ≈ 82 % |
| 29 earlier baselines in the host's crash-test directories (file and NDI input) | file | 17 to 89 of 5394 | 2566 to 3017 of about 5397 | — |
| `t0ca-…172151Z-sched`, baseline | file | 49 of 5394; 86 degraded entries, 5026 frames degraded | 2564 of 5397 | — |
| `t0ca-…172151Z-sched`, idle case | null (forced) | 12,442 of 12,527 (99.3 %); 0 degraded | — | — |

**The encoder alone** (no notele process running; `ffmpeg 8.0.1`, `-c:v prores_ks -profile:v 3 -vendor apl0`, the clip's 10-bit 4:2:2 frames, 600 frames to `-f null`): `-threads 0` (auto) 32 fps, 0.53× real time, 983 % CPU; `-threads 8` 26 fps; `-threads 1` 3.3 fps. Decoding the same frames without the encoder takes 0.66 s. A 59.94 ProRes HQ file output cannot be real time on this CPU at any thread count, with or without noTele beside it (D-018 found the same limiter on the Framework 16). All-core turbo (4.3 GHz against 3.7) would add about 16 %, far short of the 1.9× needed.

**Who waits for a CPU** (`t0ca-20261230T172151Z-sched`, one run, no pinning: `/proc/<pid>/task/*/schedstat` of every `notele-video` and `notele-render` thread over 30 s of the file-output baseline and 30 s of the null-output idle case):

| thread (process) | file output: on CPU / run-queue wait, ms per s | null output: on CPU / run-queue wait, ms per s |
|---|---|---|
| `src:src` ×11 (`notele-video`: appsrc and the encoder's slice workers) | 8812 / 912 | — |
| `notele-render` ×3 (`notele-render`) | 100 / 128 | 794 / 1.2 |
| `notele-mix` | 175 / 175 | 251 / 1.3 |
| `notele-cap` | 157 / 118 | 212 / 1.8 |
| `qtdemux0:sink`, `multiqueue0:src` (input) | 113 / 129, 122 / 138 (about 1 ms per wake) | 154 / 0.1, 135 / 0.1 |
| `notele-out` | 133 / 107 | 138 / 2.7 |

The render's run-queue wait is about 100 times the null case's, and the core's own capture, input and output threads wait 0.5 to 1.2 ms per wake-up (null: under 0.05 ms). The render's low on-CPU time with a file output is the effect, not the cause: degraded, it draws nothing.

**Causation: pinning, which changes only which CPUs a thread may use.** The same forced file output, the same encoder, the same file sink and write path, the same ring and render readback; a sidecar set CPU affinity with `taskset` (no root):

| run | pinning | baseline: layer used | idle case (120 s): layer used | encoder kept |
|---|---|---|---|---|
| `t0ca-20261230T170108Z-pin-file` | whole core 0–7, whole render 8–9 | 2286 of 5394 (42 %) | 6309 of 12,527 (50 %), 99 degraded entries | 2075 of 5397; 4733 of 12,530 |
| `t0ca-20261230T170905Z-pin2-file` | encoder threads 0–5, the core's other threads 6–7, render 8–9 | 4893 of 5394 (91 %) | 12,464 of 12,587 (99.0 %), 1 degraded entry | 1745 of 5397; 1366 of 12,590 |
| `t0ca-20261230T171639Z-pin3-file` | as pin2, held until the encoder had made its workers | 4917 of 5394 (91 %) | 11,162 of 12,587 (88.7 %), 21 degraded entries | 1749 of 5397; 4060 of 12,590 |

All three PASSED their one idle round. Moving only the CPUs a thread runs on brought the render's layer use from about 1 % to 89–99 %, so the bottleneck is CPU time. Isolating the render alone (pin) recovered only half: the core's capture, input and mix threads, which feed the render, share the core process with the encoder and were starved too. Isolating them as well (pin2, pin3) recovered the rest. The more CPU the encoder was left (pin3 against pin2), the more frames it kept and the more the render missed.

**Ruled out, with the evidence:**
- **Render readback and IPC:** `ring_miss` 0 and the render's `read_miss` 0 and `failed` 0 in every `t0ca` run, file and null alike. Not-yet layers, not failed reads, are what the core saw.
- **The file sink's write path:** 0 frames lost to the encoder's queue in every run (the D-041 b queue never waited 2 s); writes of 160 (pin) and 234 (file-cycle-a) MB/s at p95, disk busy 29 and 45 % and `io some` 2 and 5 % at p95; and pinning, which leaves the write path unchanged, removed most of the effect.
- **The GPU memory clock (D-058):** every run used the keep-alive unit of `notele.target`, and TAKE is refused until the clock has held 6000 MHz or more for 10 s (`[gpu] refuse_take`, `settle_ms = 10000`); TAKE was accepted in every case that came up, file and null.

**Not explained (remaining uncertainty):** with the core and render isolated (pin3), the render still missed 9 to 11 % of frames in 7 to 21 short bursts, each one holding the graphics off for about a second. Candidates not separated here: the core's non-encoder threads squeezed onto two CPUs, and the encoder's load on the shared L3 cache and memory bandwidth. No per-function profile was taken (`perf` was not used).

**SDI and NDI on air.** The on-air outputs have no file encoder (D-018 a), so this finding does not apply to them as they stand. Evidence for NDI: the first-use operator dry run (NDI in, NDI out, keep-alive; "Operator dry run, rehearsed over SSH" above) had the render degraded on 0.00 to 0.89 % of frames, all of it the start-up entry, and drew on 87.0 and 91.7 % of frames in its two counter sessions; a 12-round crash run with live NDI input and a null output (D-069's) used the layer on 9614 to 9866 of 9890 frames per case, with the host's CPU at about 28 % user, the NDI test sender included. Limitation for SDI: no SDI output has run on this host, so nothing here measures it; an SDI output sends uncompressed frames, so no encoder is expected in its path. **What does carry over to on air** is the mechanism. On this host nothing protects the live path from any CPU-heavy job beside it: SPEC §3.4's `SCHED_FIFO` and pinning for the core's capture, output and mix threads are not in effect (`[rt]` is `none`; `rtkit` or `CAP_SYS_NICE` is an installer step, a root step), and the render process has no scheduling protection in SPEC or in code. A ProRes recording or transcode, a build or another product's process saturating the CPU during a show would starve the on-air render the same way. This is an inference from the mechanism, not a measurement of NDI or SDI under such a load.

**Harness output selection:** `auto` chose `file` in file-cycle-a because its baseline judges output timing only, and with this encoder the output's timing passes while the render does not keep up (the file sink drops encoder frames off the output thread, D-041 b). On this host `auto` is close to a coin toss: one flagged frame in the baseline makes it choose `null`. D-073 records the proposed selection rule; it is not implemented here, and the D-071 proofs, which forced `null`, are unaffected.

**Implemented by card t_370d0d6a (2026-12-30):** `auto` now also needs the render's layer used on at least 80 % of the baseline's output frames (D-073 a); under that figure it chooses `null`, and `output-kind.txt` and the summary give the share and the reason. A forced `--output-kind file` under that figure gets one `WARNING:` line in the summary (D-073 c). This changes the harness's choice of output and the labels only. No gate, threshold or round verdict changed, and nothing was run on the first-use workstation for it. The proof is `crash-test-report-selftest.py`, which passes on Python 3.9 and 3.15; 9 of its checks fail against `main`'s report.

## MB-01: surface planes in the engine (card MB-01, 2026-12-30; D-074)

Built (docs/SPEC.md §4.1, §4.2, §8.4, §9.1 to §9.3, §9.5, §11.2; §21 keeps pointers):

- **Core.** `SurfacePlane` (base `a -> b` at `z0`, `0 <= tilt <= π/2`, extent `v_min < v_max`; `e_u`, `e_v`, visible normal `n`), `PlaneId` (validated, inline, at most 32 characters), `SurfaceRef` (ground by default), `Anchor::Field` with a surface, `Shape::Outline` (`OutlineBand`: mitre joins, a bevel past 4 half widths on a join's outer side), markings with `surface` and `verify`, `FieldModel::{planes, plane_markings}`, `Graphic::wrong_limit_m` and `GateThresholds::for_graphic`. One unit test per row of SPEC §21.2's table, generic names and invented coordinates, tilt exactly 0 and π/2.
- **Formats.** Sport and graphics-file schema 2 (reads 1 and 2; every new key a located error at schema 1); markings and graphics off their plane are located load errors (rule graphics checked at the initial state and the ends of the declared state ranges they depend on; at run time they fail closed). Venue schema 2 (`"sport-frame"`, planes with provenance, evidence and a checked 6 x 6 covariance, nets, venue markings; written as 1 when nothing of 2 is used) and `VenueFile::check_frame` / `field_model`. IPC protocol 4.
- **Render.** Plane tessellation in `(u, v)` with the existing chord bound, the per-pixel ray-plane image fill, back-face refusal per frame (`PlaneSkip::BackFace`) and per pixel, per-graphic gate thresholds (`graphic_thresholds`).
- **Ground consumers** filter or refuse plane items, each tested: the line verifier (also skips `verify = false`), the annotation index (annotation, snapping, the calibration solve), the synthetic generator's paints, the fixed-pose path (no floor samples, zero gain), `eval logo` and the T-CONFCAL maps (refuse a plane graphic).
- **Data.** `data/sports/toy.toml` is schema 2 with a wall (π/2), a 9° bank and a dais 30 cm up, a marking family on each (the bank's `verify = false`), an outline with its own limit (7.62 cm, below 6 in), a stripe that follows the marker and a ring; `data/graphics/toy-planes.toml` puts a generated test image on each plane. Its ground part matches the digests recorded before MB-01.
- **Lint.** `lint-sport` has the baseball words and phrases of SPEC §21.9 (not `plate`, `pitch`, `zone`, `strike`): 0 in engine crates.

**Schema (golden digests, CI).** Taken on main `93cd6b4` before any type changed, in the card's first commit ("test(core): golden digests of every shipped sport, graphics and venue fixture before MB-01"): model, rule-graphics and D-043 field digests of ncaa, nfl, nfhs, the three court presets and the toy; the three court graphics files on every preset; a frozen schema-1 toy (`crates/core/src/sport/tests/toy-schema1.toml`); two schema-1 venue fixtures (parse to the recorded model, write back byte for byte). All unchanged at the end of the card (`cargo test -p notele-core golden`, `schema1_venue`).

**T-PLANE, measured after the round-3 review** (evidence class: synthetic geometry; developer, Apple M4 Max, Metal; the reduced set is what CI runs on lavapipe, not run on lavapipe here). `eval plane --sport data/sports/toy.toml`, seed 1, 8 poses per plane and family (each graphic aimed at 4 times per family), a head-on pose per image area and a pose behind each plane. Every sample is classified from the analytic geometry before the render is read; a measurable sample the render does not show is a miss. Per graphic and family, measured samples and worst error:

| graphic (plane, tilt) | far long-lens: edges / texels | near-high: edges / texels | fiducials (head-on) |
|---|---|---|---|
| wall_frame outline (end_wall, π/2) | 102 at 0.0011 px | 185 at 0.0026 px | n/a |
| wall_logo image area (end_wall) | 48 at 0.0012 / 135 917 at 0.0008 px | 96 at 0.0088 / 21 302 at 0.0006 px | 8 at 0.0006 px (and 8 far at 0.0070) |
| bank_marker stripe (bank, 9°) | 96 at 0.0013 px | 96 at 0.0013 px | n/a |
| bank_logo image area (bank) | 88 at 0.0014 / 47 487 at 0.0022 px | 96 at 0.0016 / 9 990 at 0.0007 px | 8 at 0.0100 px |
| dais_ring arc (dais, level, 30 cm up) | 844 at 0.0058 px | 830 at 0.0067 px | n/a |
| dais_logo image area (dais) | 96 at 0.0012 / 10 937 at 0.0006 px | 96 at 0.0031 / 12 868 at 0.0007 px | 8 at 0.0006 px |

(texels: the interior grid every 4 px; every filled pixel is compared too: 3 915 224 in the far and near families above.) Totals: edges max 0.0088 px over 2 709 measured samples (limit 0.1), 0 missing, 495 excluded (153 outside the raster with the window's margin, 264 image curvature under 20 px on the dais ring, 60 band too thin for the profile window, 12 crossing too flat for the half-float render, 6 another edge outside it; before round 3 the 12 flat crossings were measured and one gave the 0.047 px maximum, a precision residual, not a placement); texels max 0.0022 px, 0 missing; fiducial centroids max 0.010 px over 32 (limit 0.1), 0 missing, 376 excluded (368 under 3 px per texel, 8 outside the raster); tessellation chord max 0.0100 px (limit 0.02), 0 depth caps; 0 refusals in front; back side 0 pixels with 6 of 6 graphics refused `BackFace`; the off-plane fixture refused at load with a located error. Every per-graphic floor holds. Reduced set (`--reduced`, 2 poses per plane and family): edges max 0.0061 px over 768 samples (60 excluded: 36 outside the raster, 24 image curvature under 20 px), texels max 0.0013 px, fiducials max 0.010 px (32), 0 missing; 16 s on the Mac in the debug build `ci-local.sh` uses (the CI runner's time on lavapipe is not measured here). Negative controls (`cargo test -p notele-tools -- --ignored plane::`, ci-local part unit): the wall outline at opacity 0 fails its floors (0 measured edges far and near); a graphic whose reference is moved by 0.2 px fails (outline: edges 0.20 px; image area: texels 0.20 px, fiducials 0.19 px); the unshifted run passes. GPU unit tests (`cargo test -p notele-render --features process -- --include-ignored plane`): texel placement max 0.0017 px on six plane poses; back sides never drawn; at the grazing review case (camera 1 mm in front, focal 500 px, 8 px ramp) 0 painted pixels without a front-side hit for an area, a stripe, an outline and an arc (1 440 for the area before round 2); the horizon sub-phase cases (round 3: a wall and a 36° face, five base directions, the horizon on a row or column of pixel centres and the principal point moved by -1e-4 to +1e-4 px, 1 mm and 5 cm clearance, four flat shapes and an image area: 500 draws) 0 painted pixels without a front-side core hit, at least 344 painted in every draw that must paint (304 of 600 draws failed at dea1488); the range cap at focal 56 000 px: 130 m 27 648 painted and 4 999 m 144 painted, all with core hits, 5 001 m and 6 000 m nothing painted (144 and 100 painted without a hit at dea1488); a plane graphic off its drawn plane refused; the ground scene's two frames byte-identical to the pre-MB-01 shader's on this adapter (flat `0xbcdd72ef47014d68`, crown `0xedb82d71d2cbc29d`), the negative control differing.

**Round 2 (Codex cross-review and franky, 2026-12-30).** Fixed: a scene update that changes a graphic's effective thresholds rebuilds its gate (B1); per-pixel back-face refusal for every plane shape (B2); a venue's plane overrides re-check every plane marking and rule graphic, graphics files load against the venue's final planes, and the renderer refuses a graphic off its drawn plane (B3); plane stripe markings are checked over their painted width (B4); no matted graphic on a plane until MB-08 (B5); T-PLANE judges coverage per graphic with analytic exclusions and misses that fail (S1); exact endpoint tilts and a scale-aware side tolerance (S2); a scale-free covariance check (S3). **The load-time check of a state-driven plane graphic samples the initial state and the ends of the declared ranges; it is not a proof over the range.** A non-monotonic expression (the review's `4 m + 10 m * sin(marker / (20 m) * pi)` on the bank) loads and leaves the bank at `marker = 10 m`, where the runtime omits it with a named `GraphicFailure` (fail closed; committed test).

**Round 3 (Codex re-review of dea1488 and franky, 2026-12-30).** Fixed: the shader's plane hit is one predicate for flat colour, edge ramp and image fill that refuses a pixel unless the core's `f64` hit is certain, with a derived bound on the `f32` ray direction's error and the camera-side allowance (R2-B1); it keeps the core's 5 km range policy on the physical hit distance (R2-S1); the offline evaluation loader (`EvidenceSet::open`: `eval acc`, `eval confcal`, the comparison) evaluates against the venue's final planes after checking the nominal binding (R2-S2: the review's 1 m wall is refused at `plane[0]` naming `wall_cap` and `wall_frame`, and a graphics item that fits only the nominal wall is refused at load); an edge sample whose crossing is too flat for the half-float render is excluded from the geometry (R2-N1; the 0.1 px limit unchanged); the ground identity test compares with the pre-MB-01 shader on the same adapter and prints "NOT VERIFIED" where no hash is recorded (R2-N2). That comparison found that round 1 had moved one crowned image-fill ground pixel by one half-float step on Metal (the round-2 test compared with eb95bbb, which already had it); plane items now have their own cover entry points and the ground ones are the pre-MB-01 code. Bounds and wording: D-074 (i), (l), (m), (n), (o).

**Round 4 (Codex re-review of 5a5ee02 and franky, 2026-12-30).** Fixed R3-B1: the round-3 bound assumed the shader's eight unsafeguarded Newton steps had converged; on accepted strong-distortion lenses they had not (the review's focal 20 px, k2 = 1 grazing case painted 1 584 pixels without a core hit, the focal 8 px, k2 = 0.1 case 1 232). The plane path now has its own inverse lens: safeguarded Newton with bisection in a bracket over the frame's valid radius, at most 64 iterations, and a certificate (the forward residual and the `f32` rounding over the exact minimum of the radial slope over the bracket, computed per frame on the CPU) whose coordinate error is carried into the ray-side and range margins; an uncertified ray is never painted, and a frame whose lens cannot be certified refuses its plane items (`PlaneSkip::LensUncertified`; a frame with no view region at all, for example a non-finite lens, is refused earlier for every item with `DrawError::NoViewRegion`, a correction made in round 5). The ground inverse is untouched (the ground scene's fixture frames byte-identical to the pre-MB-01 shader's on this adapter). Measured on Metal: the two review cases 0 painted pixels without a hit over every shape and an image area at 1 mm and 5 cm (the area keeps 2 330 and 2 340 painted pixels at 1 mm); an accepted-profile sweep (k1 in {-0.2, 0, 0.3}, k2 in {0, 0.05, 1}, focal 8, 60, 500 and 56 000 px, grazing and 6 m off; 68 draws, 3 profiles refused by `LensProfile::check`) 0 disagreements over 460 172 painted pixels, every pixel inside the area certified, the largest certified coordinate error 4.3e-5 (normalised) and ray-side margin 9.6e-5; horizon sub-phase, range and 130 m / 56 000 px (27 648 painted) unchanged. Bounds and the enforced conditions: D-074 (i).

**Round 5 (Codex re-review of b719136 and franky, 2026-12-30).** Fixed R4-B1: the uploaded bracket endpoint was the `f64` endpoint cast to nearest, which could pass the analysed interval and the valid radius (the review's k1 = 3, k2 = -1 case uploaded 1.37658548 above the valid 1.37658543, where the slope 0.0999984 was below the uploaded minimum 0.0999999); now the endpoint is the `f32` at or below it and the slope minimum is computed over exactly that interval and rounded down (the review's case: endpoint 1.37658536, minimum 0.1000017 below the exact slope there; 1 129 seeded near-cap brackets checked). R4-S1 (the core's `f64` inverse has no root on some strongly distorted pixels) was fixed here by broadening that inverse; **round 6 reverted it** (R5-B1 below). The lens sweep gained k1 = 3 / k2 = -1 and k1 = -3 (78 accepted draws, 0 disagreements over 559 364 painted pixels) and now asserts every certified pixel's undistorted point within its certified bound of the core's inverse (547 777 pixels; actual error at most 0.179 of the bound; largest bound 4.3e-5).

**Round 6 (Codex re-review of f483eb4 and franky, 2026-12-30).** Fixed R5-B1 by reverting round 5's core inverse change: the core's inverse is also the ground path's frame admission (`LensProfile::check`, the corner checks, `ViewRegion::for_frame`), so the broader inverse admitted frames `main` refuses, where the unchanged ground shader's eight-step Newton then sampled an image area up to 110 m off (the review's k1 = 0, k2 = 1, focal 1 px case: 12 712 painted texels off their reference at f483eb4). `crates/core/src/camera.rs` is `main`'s again (`git diff origin/main` empty); a property test against `main`'s inverse copied verbatim agrees on 149 052 cases (118 390 roots bit for bit, 30 662 `None`), including the review's R4-S1 and R5-B1 profiles; the R5-B1 scene is refused (`NoViewRegion`) again, and a mild-lens control draws 20 736 accurate texels. The plane tests' reference is now the core ray completed, where the core has none, by a test-only robust inverse (bisection over the valid radius, endpoint signs checked; R5-N1), counted separately: the review's R4-S1 camera 20 736 painted, 0 without a front-side hit, 4 where the core has no ray (all hits under the robust reference); the lens sweep 3 such pixels in 559 364. `f32_at_or_below` refuses values above `f32::MAX` instead of saturating (R5-N2, boundary tests). Plane items go through the same `ViewRegion::for_frame` as every item, so they draw only in frames the unchanged admission accepts.

**Known, outside MB-01 (for a follow-up card):** (1) the core's `f64` inverse (`RadialDistortion::undistort_radius`, `main`'s) returns `None` on some strongly distorted pixels where its Newton converges only on its last update or cycles inside its bracket (R4-S1; the review's k1 = 3, k2 = -1, focal 60 px camera has four such pixels), which also makes frame admission refuse some lenses it could accept; (2) the ground shader's inverse lens (`undistort_normalised`) is an uncertified, unsafeguarded eight-step Newton: on a lens that admission accepts but where eight steps do not converge, ground image fills would sample the wrong texels (R5-B1 showed such a frame once admission was broadened). The plane path has its own certified inverse and is not affected by either. **Both fixed by card t_6f038794 (D-077), below.**

What MB-01 does not prove: anything on real footage or on lavapipe locally (ground fixture identity against the pre-MB-01 shader is asserted on the running adapter, so CI's lavapipe run checks it there; it has not run here; it is fixture identity plus unchanged ground shader source and CPU admission, not a proof for every ground frame); plane e95, the height rule and references (MB-04); registration (MB-04r); matte and plates on planes (MB-08, MB-09); the baseball file (MB-02). The fixed-pose and live render paths never show a plane graphic until plane e95 maps exist: a plane graphic has an infinite e95 and its gain is forced to zero, so it is filtered out before the draw list and never reaches the renderer (the live draw surface is moreover a bare ground model). The renderer's `NoSuchPlane` and `OffPlane` refusals are a second line, not the live path's mechanism. Control's show file names no venue; a future plane-enabled live path must bind it (D-074 m).

## t_6f038794: the core inverse where Newton cycles, and the ground shader's inverse certified (D-077, 2026-12-30)

The two carry-overs of the MB-01 review (t_1ab983fc). Branch `fix/inverse-cycling` from `main` 4092cca.

**Reproduced first.** On `main`, the core's inverse has no root for the review's R4-S1 pixel (28.5, 17.5) on the k1 = 3, k2 = -1, focal 60 px camera (Newton alternates between r 0.0012 and 1.285 inside a bracket it barely shrinks), and for 30 662 of the 149 052 cases of the round-6 grid, of which 14 381 are inside the valid radius (the rest are correctly beyond it). R5-B1's lens (k1 = 0, k2 = 1, focal 1 px, valid radius 100) is a valid lens (g' >= 1) that `LensProfile::check` refused only because Newton ran out of updates at its corners. On the ground, the shader's eight unsafeguarded Newton steps do not converge on R4-S1's lens (4 931 of its 20 736 pixels) or on R5-B1's (20 648 of 20 736), and nothing detected it.

**Core inverse** (`crates/core/src/camera.rs`). The Newton phase is `main`'s; the 20th update's iterate is now checked; when Newton has not converged the bracket it kept is bisected to 1e-12 (at most 1 100 halvings). Round-6 grid against `main`'s inverse copied verbatim: 118 390 roots bit for bit, 16 281 refused as beyond the valid radius exactly as `main` refuses them, 14 381 that `main` had no root for now solved, each within 1e-11 of an independent bisection; nothing `NotConverged`. The R4-S1 camera: every pixel inverted, each projecting back within 1e-8 px. A missing root is a located failure (`UndistortError`, `PixelUndistortError`; `LensProfile::check` `CornerNotInverted`; `DrawError::LensNotInverted`), tested by forcing `NotConverged` with a 3-halving limit on R5-B1's lens (the bracket it reports holds the root). R5-B1's profile now passes `LensProfile::check`.

**Ground shader inverse** (`crates/render/src/field.wgsl` `ground_inverse`; `draw.rs` `ground_lens`). The eight steps are kept and certified with the plane path's certificate at `GROUND_INVERSE_TOL_PX` = 0.02 px (undistorted); where they fail it, the plane path's rtsafe runs and is certified the same way; a pixel neither certifies is no hit; a lens the CPU cannot bound within half the tolerance over the raster refuses its ground image items (`ImageSkip::LensUncertified`). Measured on Metal (`cargo test -p notele-render --features process -- --include-ignored ground_inverse`, 2 min in the debug build):

- Envelope: 36 HD frames (focal 1 800, 2 000, 4 000, 9 000, 25 000, 56 000 px x lenses (-0.15, 0), (-0.06, 0.004), (-0.03, 0.002), (-0.012, 0.0005), (0, 0), (0.02, 0), valid radius 0.9; the T-LOGO, T-PLANE and synthetic-venue ranges): 74 649 600 pixels, every one certified by the eight steps (0 refused, 0 by the fallback); largest certified bound 3.16e-3 px, largest actual error against the core's `f64` inverse 3.99e-4 px; texel placement through the production shader at most 0.0234 px (T-LOGO limit 0.05; every second row and column).
- R4-S1's lens on the ground: 20 736 pixels certified, 4 931 by the fallback; bound at most 0.0101 px, actual 0.0026 px; texel placement 0.0099 px over every pixel.
- R5-B1's lens on the ground: 20 736 certified, 20 648 by the fallback; bound 0.0193 px, actual 0.0012 px; texel placement 0.0193 px over every pixel (at f483eb4 the uncertified path put 12 712 texels off, up to 110 m).
- Negative controls: one Newton step instead of eight on the (-0.15, 0) 1 800 px frame leaves 882 885 of 2 073 600 pixels uncertified with the fallback off, and the fallback certifies exactly those 882 885 with it on; a bound divided by 100 is exceeded (10 pixels listed, more exist).
- A lens the CPU cannot bound (k1 = -0.5 at 2 050 px; its corners near the conditioned radius): the image item refused `LensUncertified`, a flat item on the same frame draws 2 073 600 px.
- The production shader's gate (review r1 F1; `gpu_ground_inverse_gate_holds_in_the_production_shader`): the shipped shader with only `ground_inverse` patched (one Newton step, fallback off) on the (-0.15, 0) 1 800 px frame. The 882 885 pixels the certificate copy marks uncertified are neither texel hits nor painted by the cover pass; the other 1 190 715 are hit and painted, texel placement at most 0.0154 px over every one of them. Mutants: `let hit = t > 0.0` (the `&& gi.certified` term removed) fails it ("882885 of 882885 uncertified pixels are texel hits in the production shader"); the ground cover pass ignoring the hit flag (`let img = s`) fails it ("882885 of 882885 uncertified pixels painted by the cover pass").

**Unchanged.** The ground fixture frames: byte-identical to the pre-MB-01 shader's on this adapter and equal to the recorded hashes (flat `0xbcdd72ef47014d68`, crown `0xedb82d71d2cbc29d`). Sport, graphics and venue golden digests (`golden`, `schema1_venue`) unchanged. The plane tests: the lens sweep 78 accepted draws, 0 disagreements over 559 364 painted pixels, 547 777 certified (largest bound 4.3e-5, actual at most 0.179 of it), and now 0 pixels where the core had no ray (3 at round 6); the R4-S1 wall 20 736 painted, 0 without a hit, 0 needing the robust reference (4 at round 6). `cargo test --workspace` and the render GPU suite pass; clippy, fmt and `lint-*` clean.

What this does not prove: lavapipe (CI runs the same tests there; not run locally), a raster larger than HD (the bound approaches the tolerance near 8K; D-077 (e)), real footage.

## t_678f7ac7: the live path under a CPU-heavy job beside it (D-075, 2026-12-30)

Developer evidence from the first-use workstation (not target class, not on air): live NDI input from the run's own test sender on the same host, null output, the units of `notele.target`, CPU governor `performance`. Each run is `crash-test.sh --rounds 1 --systemd --input ndi --only idle --idle-s 120 --output-kind null --render-records`, with a load started as the idle window begins and stopped as it ends: `stress-ng --cpu 0` (all 10 CPUs) or a ProRes HQ encode (`ffmpeg … -c:v prores_ks -profile:v 3 -f null -`, about 780 % CPU), each either as a user unit (`systemd-run --user`) or in the SSH session. No root step was taken. The scratch runner and its analysis scripts stay with the card; the evidence directories stay on the host. D-075 has the full table.

**Before (`--rt none`, every thread `SCHED_OTHER`).** Idle, the render published 100 % of its frames within 19 ms. Beside `stress-ng` as a user unit it published 0.01 % and the core used its layer on 0.06 % of output frames; beside `stress-ng` in the SSH session 13.3 % and 14.7 %; beside ProRes HQ 6.4 % and 7.3 %. No wrong graphic: the core refuses every late layer, the render degrades. Why the same load harms less from the SSH session was not measured (an inference: the session's scope and the user manager's units are sibling groups with equal CPU weight, so a load in the session cannot take the units' share).

**What each step bought** (all `SCHED_RR` from rtkit, D-075 (a) to (c); which threads ran real-time is read from each run's `ps -L` 5 s into the load):
- The core's capture, mix and output threads at 20 and the render's frame thread at 10: layer use 97.9 % beside the user-unit load (from 0.06 %) and 98.1 % beside the SSH load (from 14.7 %); the core's mixes were never late again (198 late before, 0 after). Left: degraded bursts in the first 10 to 15 s of the load (111 and 117 frames) and 22 and 10 `input-not-valid` frames.
- Plus the NDI receiver's `ndir:video` and `ndisrc:src` at 19: `input-not-valid` beside the user-unit load 1 to 3 in five runs (from 22); beside the SSH load 10 and 11 (no change). The start-of-load bursts stayed (52 to 288 degraded frames a run, also with `[vkps] Update`; one run of eleven had none), and the layer use stayed at 93.6 to 99.1 % (that one run 99.99 %).
- Plus the NVIDIA driver's `[vkps] Update` and `[vkrt] Analysis` at 9: 100 % published within 19 ms in all five runs (idle, both loads, both ways), p99 16.19 to 16.56 ms, max 16.88 to 18.05 ms; no degraded entry, no late mix, no hung kill, no wrong graphic.
- Plus the NDI SDK's `ndir:conn` at 19: NDI no-signal frames from 5 to 6 a run to 1 beside ProRes and from 3 to 1 beside the user-unit `stress-ng` (one run each), every other figure as the row above (p99 16.39 and 16.57 ms).

**Who waits for a CPU** (`/proc/<pid>/task/<tid>/schedstat` of every `notele-video` and `notele-render` thread every 50 ms; readable without root). In the render, with only the frame thread and `[vkps] Update` real-time, `[vkrt] Analysis` waited up to 149 ms in one second at the start of the load and nearly nothing after, while the frame thread's CPU fell from about 780 to 360 to 480 ms a second in the same seconds and the render entered degraded in them (load +1.5, +4.5, +6.3 s). `[vkrt] Analysis` uses about 4 ms of CPU in 210 s, so it does not come near rtkit's 200 ms limit. In the core, `ndir:conn` (about 4 ms of CPU a second) waited up to 218 ms a second beside ProRes; `notele-log` and `notele-ctl` wait too but are not on the frame path and stay normal.

**A false alarm, most likely.** One run (frame thread and `[vkps]` only, ProRes in SSH) shows 276 frames used but not committed. Most likely (not traced frame by frame) they belong to the respawned render, killed as hung 6.2 s after the first kill (about 370 frames): a killed render writes no records, so the report cannot match its frames. That run is superseded; no run after (c) had a hung kill or a used-but-not-committed frame.

**Not explained (remaining uncertainty):** one NDI no-signal frame in about 7200 in each run with `ndir:conn` real-time (load +54 s and +55 s), and 2 to 6 a run without it. The test sender is a normal-priority process on the same loaded host; on show day the source is another machine. Not separated here.

**What this does not cover:** SDI output (no SDI output has run on this host); the core's own ProRes HQ file output (D-073's case: the encoder then runs inside the core's process, and it was not rerun with these settings); another GPU driver, whose threads have other names.

**Review round 1 (card t_91918edb, D-075 (f) to (n)).** The cross-vendor review asked for the go-live posture, a monitor that reports at once and cannot promote itself, and a qualified CPU watchdog. Now: one non-real-time RT monitor per process (allowlisted thread names only, never its own thread or a `notele*` name; outcomes logged on every change), `channel.rt` in control with the `rt_incomplete` alarm (red, TAKE refused and graphics taken out when RT is required; amber when not), `RLIMIT_RTTIME` soft 100 ms / hard 200 ms with a logged `SIGXCPU` warning, and a qualification-only `fault-inject` build. The controlled fault qualification on the first-use workstation (D-075, last block) matched in all six cases: a spinning core thread is killed by the kernel 120 ms after its warning and the core is back in 157 ms (T-VCORE, reported only); a spinning render is killed by the supervisor's hung watchdog first and its graphics are back in 292 ms; sleeping waits and a 30 s 99 % duty cycle at RR 20 trip nothing, and control answered within 7 ms throughout; an NDI reconnect keeps RT `complete`.

## MB-06a: operated-camera motion models and the camera-motion report (D-076, 2026-12-30)

**Synthetic developer evidence only** (D-072: nothing here is about the real CF camera; MB-06 measures that at deployment). Worker host (shared Mac), release build of this card's branch, scratch output, half raster (960 x 540), seed 1.

- **Built.** `synth motion` (`data/motion/cf-operated.toml`; one clip, `--sweep`, `--stand-in`; MANIFEST.json with checksums; `synth verify` on it) and `eval camera-motion` (any clip, references from the clip, segmentation, the §11.4 quantities, the range check, recovery against truth on synth clips). Pixel quantities are 1080p-equivalent.
- **Legacy output unchanged:** `synth --frames 6 --motion mixed --occluders 2 --seed 7` and `synth --preset bb-ncaa --floor hardwood --frames 4 --seed 3`: `clip.mov`, `truth.jsonl`, `clip.json` byte-identical to main's binary.
- **Smoke on `$NOTELE_DATA` (final, R7, eval code de1a803; every clip re-rendered and re-measured with that binary, since D-076 s changes the registration of every clip): `--sweep all`, 76 clips (every rendered parameter one at a time at L0 to L4 with the others at mid, plus joint-worst; D-076 k), seed 1, rendered and measured one clip at a time** (`synth motion --model cf-operated --sweep <parameter> --levels <k> --seed 1`, then `eval camera-motion`, then the clip's `clip.mov` deleted; every render under `disk-guard 60 45`; the per-clip `clip.json`, `truth.jsonl`, `camera-motion.json` and MANIFEST are kept in `$NOTELE_DATA/synth/opcam-smoke/<parameter>/L<k>/`). **76 of 76 clips pass every recovery check, and 76 of 76 are inside every range** (joint-worst, built at the range corners, has rows `at_edge`; a shimmer length below resolution is `unmeasured`, D-076 r; both listed per clip below; the four lighting rows are `unmeasured` on every clip, this report measures no lighting, and are not repeated per clip). Render 2655 s in total, measurement 9017 s (two measurements at once beside the next render), about 0.75 GB per clip before its MOV was deleted. Regenerate any clip byte for byte with the command above (`--sweep all` regenerates all 76). Thinnest margins (error over tolerance): joint-worst 0.832, per_frame.pan_error_rms_px; shimmer.correlation_px/L0 0.808, shimmer.displacement_px; corrections.rate_px_s/L0 0.777, corrections.rate_px_s (realised peak).
- **Joint-worst over seeds (R7, D-076 s), de1a803:** recovery PASS at 16 of 16 seeds (1 to 16; 13 to 16 are a fresh hold-out run once, after the code was final); worst per-frame pan 0.130 px (seed 10), tilt 0.095 px (seed 4), roll 8.0e-5 rad (seed 5), against 0.15 px and 1e-4 rad. The per-seed table is in D-076 (s).
- Per clip: the swept parameter (generated -> measured; the generated value is the realised one where the model draws, and the shimmer length the fit's reading on the clip's own field, D-076 h and q), the per-frame errors, the row closest to its tolerance, the range check and recovery:

| clip | swept parameter: generated -> measured | per-frame pan / tilt RMS px | worst error / tolerance (row) | range check | recovery |
|---|---|---|---|---|---|
| corrections.delivery_s/L0 | - | 0.033 / 0.017 | 0.345 (per_frame.roll_error_rms_rad) | inside | ok |
| corrections.delivery_s/L1 | - | 0.037 / 0.019 | 0.548 (corrections.zoom_creep (|%|)) | inside | ok |
| corrections.delivery_s/L2 | - | 0.040 / 0.015 | 0.355 (per_frame.roll_error_rms_rad) | inside | ok |
| corrections.delivery_s/L3 | - | 0.035 / 0.029 | 0.304 (shimmer.displacement_px) | inside | ok |
| corrections.delivery_s/L4 | - | 0.039 / 0.029 | 0.257 (per_frame.pan_error_rms_px) | inside | ok |
| corrections.drift_px/L0 | 0.000->0.255 | 0.027 / 0.027 | 0.534 (corrections.rate_px_s (realised peak)) | inside | ok |
| corrections.drift_px/L1 | 7.500->7.678 | 0.038 / 0.014 | 0.252 (per_frame.pan_error_rms_px) | inside | ok |
| corrections.drift_px/L2 | 15.000->14.863 | 0.038 / 0.038 | 0.372 (shimmer.displacement_px) | inside | ok |
| corrections.drift_px/L3 | 22.500->22.423 | 0.041 / 0.025 | 0.519 (corrections.zoom_creep (|%|)) | inside | ok |
| corrections.drift_px/L4 | 30.000->29.883 | 0.037 / 0.014 | 0.246 (per_frame.pan_error_rms_px) | inside; at edge corrections.drift_px | ok |
| corrections.rate_px_s/L0 | 0.000->2.330 | 0.048 / 0.016 | 0.777 (corrections.rate_px_s (realised peak)) | inside | ok |
| corrections.rate_px_s/L1 | 10.000->9.969 | 0.034 / 0.026 | 0.229 (per_frame.pan_error_rms_px) | inside | ok |
| corrections.rate_px_s/L2 | 20.000->20.137 | 0.026 / 0.025 | 0.224 (per_frame.roll_error_rms_rad) | inside | ok |
| corrections.rate_px_s/L3 | 30.000->29.528 | 0.030 / 0.019 | 0.235 (per_frame.roll_error_rms_rad) | inside | ok |
| corrections.rate_px_s/L4 | 40.000->41.117 | 0.042 / 0.024 | 0.35 (per_frame.roll_error_rms_rad) | inside; at edge corrections.rate_px_s | ok |
| corrections.zoom_creep/L0 | 0.000->0.016 | 0.025 / 0.018 | 0.266 (per_frame.focal_ratio_error_rms) | inside | ok |
| corrections.zoom_creep/L1 | 0.239->0.266 | 0.034 / 0.018 | 0.264 (corrections.zoom_creep (|%|)) | inside | ok |
| corrections.zoom_creep/L2 | 0.467->0.479 | 0.043 / 0.022 | 0.385 (per_frame.roll_error_rms_rad) | inside | ok |
| corrections.zoom_creep/L3 | 0.701->0.627 | 0.030 / 0.024 | 0.734 (corrections.zoom_creep (|%|)) | inside | ok |
| corrections.zoom_creep/L4 | 0.957->0.979 | 0.025 / 0.018 | 0.313 (per_frame.roll_error_rms_rad) | inside | ok |
| joint-worst | - | 0.125 / 0.033 | 0.832 (per_frame.pan_error_rms_px) | inside; unmeasured shimmer.correlation_px; at edge reframe.tilt_offset_ft, corrections.drift_px, corrections.rate_px_s, shimmer.displacement_px, shimmer.frequency_hz | ok |
| reframe.pan_offset_ft/L0 | 0.000->0.004 | 0.025 / 0.020 | 0.237 (shimmer.correlation_px) | inside | ok |
| reframe.pan_offset_ft/L1 | -2.000->-1.994 | 0.031 / 0.023 | 0.251 (per_frame.roll_error_rms_rad) | inside | ok |
| reframe.pan_offset_ft/L2 | -4.000->-3.998 | 0.038 / 0.030 | 0.258 (shimmer.displacement_px) | inside | ok |
| reframe.pan_offset_ft/L3 | -6.000->-5.994 | 0.029 / 0.020 | 0.256 (reframe.tilt_offset_ft) | inside | ok |
| reframe.pan_offset_ft/L4 | -8.000->-7.995 | 0.033 / 0.032 | 0.279 (reframe.tilt_offset_ft) | inside | ok |
| reframe.tilt_offset_ft/L0 | 0.000->-0.004 | 0.030 / 0.019 | 0.254 (corrections.zoom_creep (|%|)) | inside | ok |
| reframe.tilt_offset_ft/L1 | -0.500->-0.500 | 0.043 / 0.036 | 0.345 (per_frame.roll_error_rms_rad) | inside; at edge return.spread_zoom | ok |
| reframe.tilt_offset_ft/L2 | -1.000->-1.007 | 0.058 / 0.032 | 0.386 (per_frame.pan_error_rms_px) | inside; at edge return.spread_zoom | ok |
| reframe.tilt_offset_ft/L3 | -1.500->-1.503 | 0.039 / 0.016 | 0.321 (per_frame.roll_error_rms_rad) | inside | ok |
| reframe.tilt_offset_ft/L4 | -2.000->-2.005 | 0.028 / 0.014 | 0.255 (per_frame.focal_ratio_error_rms) | inside; at edge reframe.tilt_offset_ft | ok |
| return.spread_pan_tilt_fw/L0 | 0.000->0.001 | 0.036 / 0.016 | 0.407 (corrections.zoom_creep (|%|)) | inside | ok |
| return.spread_pan_tilt_fw/L1 | 1.393->1.392 | 0.038 / 0.021 | 0.321 (per_frame.roll_error_rms_rad) | inside | ok |
| return.spread_pan_tilt_fw/L2 | 2.393->2.393 | 0.034 / 0.039 | 0.265 (reframe.tilt_offset_ft) | inside | ok |
| return.spread_pan_tilt_fw/L3 | 2.584->2.584 | 0.027 / 0.015 | 0.413 (corrections.zoom_creep (|%|)) | inside | ok |
| return.spread_pan_tilt_fw/L4 | 1.257->1.258 | 0.028 / 0.018 | 0.186 (per_frame.pan_error_rms_px) | inside | ok |
| return.spread_zoom/L0 | 0.039->0.037 | 0.036 / 0.014 | 0.435 (per_frame.roll_error_rms_rad) | inside | ok |
| return.spread_zoom/L1 | 1.297->1.305 | 0.031 / 0.015 | 0.25 (per_frame.roll_error_rms_rad) | inside | ok |
| return.spread_zoom/L2 | 0.538->0.538 | 0.028 / 0.013 | 0.214 (per_frame.roll_error_rms_rad) | inside | ok |
| return.spread_zoom/L3 | 4.280->4.317 | 0.054 / 0.031 | 0.389 (corrections.zoom_creep (|%|)) | inside | ok |
| return.spread_zoom/L4 | 2.404->2.403 | 0.029 / 0.023 | 0.285 (per_frame.roll_error_rms_rad) | inside | ok |
| shake.amplitude_px/L0 | 0.131->0.181 | 0.023 / 0.011 | 0.335 (shake.amplitude_px) | inside; unmeasured shake.frequency_hz | ok |
| shake.amplitude_px/L1 | 0.756->0.780 | 0.035 / 0.034 | 0.281 (per_frame.roll_error_rms_rad) | inside | ok |
| shake.amplitude_px/L2 | 1.441->1.448 | 0.030 / 0.033 | 0.243 (per_frame.roll_error_rms_rad) | inside | ok |
| shake.amplitude_px/L3 | 2.255->2.250 | 0.026 / 0.017 | 0.693 (corrections.zoom_creep (|%|)) | inside | ok |
| shake.amplitude_px/L4 | 2.940->2.940 | 0.063 / 0.033 | 0.658 (corrections.zoom_creep (|%|)) | inside | ok |
| shake.frequency_hz/L0 | 1.000->1.001 | 0.039 / 0.017 | 0.367 (corrections.rate_px_s (realised peak)) | inside | ok |
| shake.frequency_hz/L1 | 4.500->4.501 | 0.031 / 0.014 | 0.255 (per_frame.roll_error_rms_rad) | inside | ok |
| shake.frequency_hz/L2 | 8.000->7.998 | 0.037 / 0.034 | 0.386 (per_frame.roll_error_rms_rad) | inside | ok |
| shake.frequency_hz/L3 | 11.500->11.501 | 0.037 / 0.023 | 0.644 (corrections.zoom_creep (|%|)) | inside | ok |
| shake.frequency_hz/L4 | 15.000->14.998 | 0.037 / 0.016 | 0.533 (corrections.zoom_creep (|%|)) | inside | ok |
| shimmer.correlation_px/L0 | 42.000->42.000 | 0.035 / 0.028 | 0.808 (shimmer.displacement_px) | inside; unmeasured shimmer.correlation_px | ok |
| shimmer.correlation_px/L1 | 58.700->58.091 | 0.047 / 0.024 | 0.326 (per_frame.roll_error_rms_rad) | inside | ok |
| shimmer.correlation_px/L2 | 102.535->101.485 | 0.026 / 0.018 | 0.38 (shimmer.displacement_px) | inside | ok |
| shimmer.correlation_px/L3 | 144.689->142.747 | 0.032 / 0.019 | 0.623 (corrections.zoom_creep (|%|)) | inside | ok |
| shimmer.correlation_px/L4 | 182.784->183.084 | 0.023 / 0.015 | 0.478 (shimmer.displacement_px) | inside | ok |
| shimmer.displacement_px/L0 | 0.000->0.042 | 0.012 / 0.016 | 0.423 (shimmer.displacement_px) | inside; unmeasured shimmer.correlation_px, shimmer.frequency_hz | ok |
| shimmer.displacement_px/L1 | 0.375->0.362 | 0.018 / 0.027 | 0.207 (per_frame.focal_ratio_error_rms) | inside | ok |
| shimmer.displacement_px/L2 | 0.754->0.751 | 0.039 / 0.038 | 0.26 (per_frame.pan_error_rms_px) | inside | ok |
| shimmer.displacement_px/L3 | 1.101->1.066 | 0.036 / 0.028 | 0.359 (per_frame.roll_error_rms_rad) | inside | ok |
| shimmer.displacement_px/L4 | 1.465->1.399 | 0.058 / 0.012 | 0.703 (corrections.zoom_creep (|%|)) | inside | ok |
| shimmer.frequency_hz/L0 | 0.500->0.502 | 0.040 / 0.015 | 0.554 (corrections.zoom_creep (|%|)) | inside | ok |
| shimmer.frequency_hz/L1 | 1.625->1.628 | 0.031 / 0.029 | 0.705 (corrections.zoom_creep (|%|)) | inside | ok |
| shimmer.frequency_hz/L2 | 2.750->2.755 | 0.029 / 0.017 | 0.52 (corrections.zoom_creep (|%|)) | inside | ok |
| shimmer.frequency_hz/L3 | 3.875->3.851 | 0.029 / 0.014 | 0.221 (per_frame.roll_error_rms_rad) | inside | ok |
| shimmer.frequency_hz/L4 | 5.000->5.089 | 0.030 / 0.020 | 0.317 (per_frame.roll_error_rms_rad) | inside; at edge shimmer.frequency_hz | ok |
| zoom.frame_width_ft/L0 | 12.000->11.993 | 0.027 / 0.015 | 0.624 (corrections.zoom_creep (|%|)) | inside; at edge zoom.frame_width_ft | ok |
| zoom.frame_width_ft/L1 | 21.742->21.728 | 0.028 / 0.032 | 0.213 (per_frame.tilt_error_rms_px) | inside | ok |
| zoom.frame_width_ft/L2 | 28.784->28.795 | 0.073 / 0.032 | 0.488 (per_frame.pan_error_rms_px) | inside | ok |
| zoom.frame_width_ft/L3 | 34.997->34.988 | 0.031 / 0.019 | 0.233 (per_frame.roll_error_rms_rad) | inside | ok |
| zoom.frame_width_ft/L4 | 34.997->34.987 | 0.044 / 0.019 | 0.65 (corrections.zoom_creep (|%|)) | inside | ok |
| zoom.step/L0 | 1.000->1.000 | 0.026 / 0.020 | 0.234 (shimmer.displacement_px) | inside | ok |
| zoom.step/L1 | 1.250->1.249 | 0.027 / 0.015 | 0.36 (per_frame.roll_error_rms_rad) | inside | ok |
| zoom.step/L2 | 1.500->1.500 | 0.043 / 0.016 | 0.325 (per_frame.roll_error_rms_rad) | inside | ok |
| zoom.step/L3 | 1.750->1.750 | 0.025 / 0.018 | 0.324 (per_frame.roll_error_rms_rad) | inside | ok |
| zoom.step/L4 | 2.000->2.000 | 0.027 / 0.023 | 0.231 (reframe.tilt_offset_ft) | inside | ok |
| inside | - | 0.028 / 0.010 | 0.221 (corrections.drift_px) | inside | ok |
| outside-shake | - | 0.026 / 0.013 | 0.243 (shimmer.displacement_px) | outside shake.amplitude_px | ok |

- **Tolerances:** as card MB-06a, except the shimmer correlation length (30 % or 15 px; D-076 h), held to the clip's own field (D-076 q). R7 changed no tolerance.
- **Tests:** `cargo test -p notele-tools -- synth::motion eval::camera_motion`: 36 pass, 2 ignored (the end to end on a rendered clip and its H.264 encode, FFmpeg CLI, and the slow hold-fit probe; both pass in release, `cargo test --release -p notele-tools -- --ignored eval::camera_motion`, about 14 minutes); full `cargo test -p notele-tools` passes (370, 8 ignored).
- **Prove renders on `$NOTELE_DATA` (franky, same host, disk-guarded).** Stand-in `synth motion --model cf-operated --stand-in --seed 1`, re-rendered in R4 (old MOVs deleted first): 618 s, `clip.mov`, `truth.jsonl` and `clip.json` of both clips byte-identical to the MANIFEST of the first render (the stand-in needs no adjustment, D-076 n), 13 GiB on disk (two 1295-frame full-raster clips); kept for MB-06p; not re-rendered in R7 (eval-only changes). `eval camera-motion` on it with de1a803's binary: recovery PASS on both clips (per-frame pan / tilt 0.028 / 0.010 and 0.026 / 0.013 px); `inside` is inside every range (no row at the edge); `outside-shake` leaves exactly one range, `shake.amplitude_px` 4.596 px against 0 to 3.
- **Review rounds.** R1: a transition back to an earlier batter's framing (batters L,R,L on the stand-in) was labelled a return and put the stand-in's `inside` clip outside the return-spread ranges (5.07 % and 12.9 %); a return now comes back to the framing it left. R2: the range check gained the `at_edge` verdict (beyond a bound by no more than the quantity's recovery tolerance), and reframe offsets come from between-batter reframes only (a far return on return/L4 had read as a 3.9 ft reframe). Checked on the edge clips (reframe, zoom, return, corrections at L0 and L4, plus joint-worst; scratch, head 465e75f): recovery PASS on all 9; return/L4 now inside every range. R3 (review round 1, F1 to F5): D-076 k to o. R4: joint-worst registration (D-076 p). R5: the shimmer length is held to the clip's own field (D-076 q). R6: lengths below the patch side are below resolution (D-076 r). All four were found on renders, R5 and R6 on the `$NOTELE_DATA` smoke. R7 (review round 2, F7 and F8): joint-worst on unseen seeds, three registration changes, two of them found by single-axis regression clips, and the return spread against its realised offsets (D-076 s); one name, `unmeasured`, for a row not measured, named on the summary lines (D-076 r).
- **Resolved in R3 (D-076 n; was open, by design until decided):** zoom L3/L4 and joint-worst put the widest framing beyond 35 ft (widths `w / sqrt(step)` and `w * sqrt(step)`: 49.5 ft at L4), so those clips leave the width range; at joint-worst a 30 px drift in a 1 s delivery needs a 47 px/s peak, above the 40 px/s rate range, and the range check's zoom creep (largest delivery, 1.14 %) leaves its range while recovery's mean (1.016 %) is inside tolerance.
- **Not verified:** real camera files (only this card's H.264 encode of a synthetic clip); lighting drift on rendered lighting (MB-03a); the stand-in run end to end through MB-06p's script.


## t_7df08679: the approved D-075 operator design: the `rt_took_out` latch, the basketball panel's state keys, and the app and MB-05d parts recorded (D-079, 2026-12-31)

**Built.** Control: the latched amber alarm `rt_took_out` and `/health` `rt_took_out_at`, cleared by the next accepted TAKE, OUT, CLEAN, NORMAL or show load; `/health` `rt_core` / `rt_render` with their per-process `required` (D-079 (a) to (c)). No gate, threshold or refusal changed. Companion: `scripts/companion-panel.py` writes the basketball M5-10 panel as a Companion 5.1 export (`docs/control/notele-basketball.companionconfig`, no token in it). Key 8 shows TAKE's refusal before the press, page 2 has key 7 RT and key 13 GPU, and SEEN has its colours (docs/control/COMPANION.md §3). `scripts/companion-panel-selftest.py` checks it in `scripts/ci-local.sh`.

**Tests.** `cargo test -p notele-api`: the four new state tests (set on forced OUT, persists after `complete`, cleared per the rule, TAKE then accepted; restored take; the B1 mixed config) pass beside the existing ones, and seven mutations of the latch each fail at least one of them. The panel selftest pins key 8's order to the `Refusal` sequence in `take()`, every key's states to its style rows, key 7's FAULT to `rt_take_block`, and an empty token. Two mutations of the generator (GPU SLOW checked before STARTING; key 7's FAULT from `rt_state`) each fail it.

**Live run (developer evidence, first-use workstation; not target class, not on air).** The branch's release build in its own checkout and run directory, on its own port, token and shm prefix (the dry run's checkout and `notele-api` were not touched). Sources: the synthetic venue's `med-a` clip from the NDI test sender, the core at `SCHED_RR` from rtkit (`[rt] require = true`), the render with `--rt-require`. The panel ran on Companion 5.1.3 (container) on the worker host, polling that control through an SSH tunnel. A Companion Satellite client stood in for a Stream Deck XL (32 keys, 96 px bitmaps, as Companion sends them to the hardware). It recorded each deck image and made every key press. Each condition was injected and checked three ways: `/health`, Companion's own variables, and the deck image.

| State | How it was injected | Result |
|---|---|---|
| key 8 NO CONTROL | control stopped | every state key NO CONTROL |
| key 8 NO SHOW | control without a show | NO SHOW |
| key 8 ready, ON AIR | show loaded; then TAKE on the deck | ready; ON AIR, on air: 1 |
| key 8 CLEAN | CLEAN on the deck; NORMAL held 1 s | CLEAN IS ON (flashing); back to ready |
| key 8 RT FAULT, lost grant | one granted core thread forced to `SCHED_OTHER` | RT FAULT, graphics taken out (taken 1 → 0), `rt_took_out_at` set; the core's monitor asked rtkit again and was granted |
| key 8 RT BACK | protection complete again | RT BACK while `rt_took_out_at` stays set; TAKE on the deck put graphics back and cleared it |
| key 8 STARTING, on air: N (B2) | core restarted asking RT for `ndir:conn` with the sender stopped, graphics on air | STARTING / on air: 1 for 10 s (key 13 showed the GPU settling underneath: STARTING outranks it), then RT FAULT with graphics taken out, then RT BACK when the sender returned and the thread was granted |
| key 8 RT FAULT, rtkit refused | core asking priority 99 (above rtkit's limit) | rtkit `AccessDenied` on all three core threads; RT FAULT; TAKE on the deck answered 409, nothing taken |
| key 7 UNPROTECTED, mixed config (B1) | core refused but not required, render required and granted | `rt_state` incomplete, `rt_take_block` null: key 7 amber UNPROTECTED (not red), key 8 RT BACK from the earlier take-out; TAKE accepted (Q3) and the latch cleared |
| key 8 GPU SLOW | `min_mem_clock_mhz = 6000` (the first-use threshold, D-058) at the idle 810 MHz | GPU SLOW; key 13 `810 MHz` red, SLOW |
| key 8 GPU UNREAD | `[gpu] device` with no such GPU | GPU UNREAD; key 13 UNREAD |
| key 8 GPU SETTLING | `settle_ms = 300000` | GPU SETTLING; key 13 settling |
| key 13 NO WATCH | no `[gpu]` table | NO WATCH; key 8 ready |
| key 7 OFF, NO REPORT, PROTECTED | no `[rt]` anywhere; render down; both granted | OFF (`core – · render –`); NO REPORT (`render ?`); PROTECTED |
| key 24 SEEN | the alarms of each step | red with a red alarm, amber with amber only, grey with none |

Bench-only settings were kept in the bench's run directory and never in the repo: priority 99, the stopped sender, the missing GPU device and the 5-minute settle. Two findings shaped the panel. Companion 5.1.3's generic-http does not expand `$(custom:…)` inside a plain header string. Its expressions add with `+` numerically only, so a string built that way reads `NaN`. Both are handled and noted in COMPANION.md §2.1. A config validation refused the first settle value, 600000 (the maximum is 300000), as designed.

**What this does not cover:** a physical Stream Deck and Caleb's own Companion (the hardware test stays his, COMPANION.md status); Companion versions other than 5.1.3; SDI output.

**Approved for M5, not built (Caleb's "approved" on the D-075 operator design, Q1 to Q4; D-079 (e)).** The first-use app is basketball, so these go into the basketball M5 layout and not UI.md's football one (B3). The app says "real-time priority", while the keys say "RT FAULT" (Q1). Core = "video core", render = "graphics engine". API `message` strings stay engineering text; the app maps by `code`.
- **Red, required and incomplete:** an error banner across both monitors (UI.md §4.6 pattern): "● Real-time priority lost on the video core / graphics engine. Graphics taken out; TAKE is refused." / "Video keeps running without graphics. Tell engineering · details: click the alarm." The top-bar alarm count goes red. The program chip reads "Graphics taken out · RT fault hh:mm:ss" and the footer "On air: none (taken out by RT fault)". In the graphics rows, You = OUT with the note "taken out hh:mm:ss · RT fault"; the safety gate column is unchanged. TAKE is greyed: "refused · RT fault". The alarm row opens the details window.
- **RT back (the latch):** an amber banner: "▲ Real-time priority is back (hh:mm:ss). Graphics were taken out at hh:mm:ss and are still out." / "TAKE puts them back. Nothing goes on air by itself." TAKE turns white with an amber border: "Space · put graphics back". The per-graphic note reads "taken out hh:mm:ss · RT fault (now back)".
- **Not required (amber):** "▲ Running without real-time priority (not required on this host)." / "TAKE works. A heavy job on this machine (an export, a build) can make graphics drop out. Tell engineering." TAKE and the rows are untouched (Q3).
- **Starting:** no banner; TAKE greyed: "starting up · wait a moment".
- **GPU refusal, for comparison:** the same red banner and greyed TAKE, but Program keeps the lines ON AIR and the chip says "New TAKE refused · GPU slow". When RT and GPU are both true, both banners show, RT first, and TAKE gives the RT reason.
- **A greyed TAKE** still sends the press. The 409 shows one line under the button for 4 s, for example "TAKE refused: real-time priority not complete (video core). Graphics stay out until it is back." or "Not ready yet: real-time priority is still starting (graphics engine). Press TAKE again in a moment." Nothing is queued.
- **Engineering details window** (an egui `Window`, two cards and one `egui_extras` table): per process (video core, graphics engine) its policy, required, state, SIGXCPU and transitions; per thread its name, what it wants (RR n), outcome and detail; and "What to do" from RUNBOOK §4 and §6. Engine words live only here. Outcome words: granted · asking (pending) · refused · not found (10 s) (missing) · lost after grant (lost) · ended (exited).

**Approved for MB-05d, not built:** the six ZONE IN rows and the RT key, recorded in docs/design/ZONE-CONTROLS.md "Amendment: RT and GPU rows" for MB-05.

## MB-06p: the baseball deployment-day checklist, stage 1 rehearsed on the synthetic stand-in (D-080, 2026-12-31)

**Synthetic stand-in, developer evidence only.** Every result here is MB-06a's render passed through simulated camera files; nothing here is evidence about the real CF camera, which step 2 measures on deployment day (assumed the week of 2027-02-01). Worker host (shared Mac Studio), card t_b12bd4d7.

- **Built.** `scripts/hil/bsb-deploy-dryrun.sh --stage 1` (the checklist's steps 1 to 3 on the stand-in), `scripts/hil/bsb-range-check.py` (step 3 on deployment day too: the range check, the DECISIONS-entry draft, `zone.json` always off), `scripts/hil/bsb-deploy-dryrun-lib.py` (helpers), and `scripts/hil/bsb-deploy-dryrun-selftest.py` (54 cases, in `ci-local.sh`). docs/RUNBOOK.md "Baseball deployment day" now has exact commands, steps 4 to 6 marked not yet built, and the rehearsal's own section. `--stage 2` prints NOT YET BUILT and exits 3.
- **Corrected in the checklist:** `main`'s step-2 command `eval camera-motion <clip>` exits 2 on a camera file, because D-076 (d) requires `--label`. The checklist now gives `--label real --out <dir>` (D-080 c).
- **The rehearsal (final run, revision 4d394a1, run `20261231T182359Z`): PASS in 3257 s.** Started as `env -i bash --noprofile --norc scripts/hil/bsb-deploy-dryrun.sh --stage 1 --stand-in <data root>/synth/opcam-standin`, under `disk-guard 60 20` after the Studio quiet window. Free space was 86.6 GiB at the start and never below 77.5 GiB. The host load was 15 to 25 from other cards' jobs, so each report took about 16 minutes instead of 11.
  - *Clean shell:* it found HOME from the account, the stand-in's data root (NOTELE_DATA unset), FFmpeg 9.0.2 and Homebrew's rustup outside the bare PATH, and said so each time. The build was up to date (9 s) and python3 was macOS's 3.9.
  - *Step 1:* the stand-in's `inside` clip became a camera card's H.264 4:2:0 8-bit MP4 (30 Mb/s, 90 kHz timescale, AAC, 80 MB). `outside-shake` became a recorder's ProRes 422 HQ MOV (PCM, timecode 13:10:00;00, `Clip 002.mov`). The hand-off copies were byte-identical. `ingest check` accepted both: the 90 kHz average rate was a `note:` (timestamp rounding), and the audio and the `tmcd` stream were ignored. `ingest` transcoded the MP4 and remuxed the MOV, each to 1295 frames, with T-FILEIO passing and FFmpeg's decode checked against GStreamer's. Both sidecars name the camera file's SHA-256, and the MOV's records the drop-frame source timecode. The scratch manifest was filled in, and `check-testdata.sh --require-footage` passed on the scratch footage root.
  - *Step 2, the checklist's command:* `cam1-cfpitch-001` (inside) is inside every measured range, with shake 1.512 px RMS. `cam1-cfpitch-002` (outside-shake) leaves `shake.amplitude_px` only, at 4.595 px against 0 to 3; the stand-in clip's own report gives 4.596. Without a scale, the 3 ft rows and 4 lighting rows are listed as not measured, with the reason.
  - *Step 2, the truth check (developer evidence):* every one of the 18 range verdicts is the same as in the stand-in clip's own report. Every statistic the range check judges (14 per clip) was recovered within its bound on both clips.
  - *Step 3:* both clips together left exactly `shake.amplitude_px` (exit 1), the draft was written and the zone stayed off. The inside clip alone left no range (exit 0, no draft). With the truth's scale, the ft rows were measured too, and the check still left only `shake.amplitude_px`. The draft proposes 0 to 5.1 px. It names the three places the range lives, and it names the sweep (`synth suite SYN-BSB --part opcam`, `eval reg`) as NOT YET BUILT on this revision.
  - *Steps 4 to 6:* printed as NOT YET BUILT, and nothing was run for them.
  - After the PASS the media (about 2.6 GB) was deleted. Reports and logs: `$NOTELE_DATA/rehearsal/bsb-deploy-stage1/20261231T182359Z/` (5 MB), kept off-repo with the card's evidence.
- **Finding (D-080 g), input for MB-04r:** per-frame registration accuracy through an ordinary camera file.

  | clip, camera path | per-frame pan / tilt RMS px | on the stand-in clip itself | D-076 (h) bound |
  |---|---|---|---|
  | inside, H.264 4:2:0 8-bit 30 Mb/s, transcoded | 0.156 / 0.037 | 0.028 / 0.010 | 0.15 |
  | outside-shake, ProRes 422 HQ, remuxed | 0.082 / 0.020 | 0.026 / 0.013 | 0.15 |

  The earlier run (attempt 2, revision c361a67) measured 0.155 px. The H.264 encode is not bit-reproducible from run to run on this host (libx264 threads: two encodes of the same 120 frames differ in the video stream), so the third decimal moves. In attempt 2 the pan error was spread over every hold (0.09 to 0.19 px per hold) and is not tied to picture type (I 0.144, P 0.152, B 0.158). That run stopped at the truth check, which then gated on every recovery row. The check now gates on what the checklist measures and reports the per-frame rows (D-080 g), with a hard ceiling at 2x the D-076 (h) bound (0.30 px pan and tilt): above it a per-frame row is a FAIL, so 0.156 px is a FINDING, 0.144 px under the ceiling.
- **Review r1 (rayleigh) rework, revision 8f27984.** As first built, the truth check passed vacuously: an empty recovery table or an unjudged `shake.amplitude_px` row still printed "every statistic ... recovered", and a per-frame row could never fail (25 px was a FINDING). Now every range row with a measured verdict needs a judged, ok recovery row (14 statistics on each rehearsal clip), an empty table or a missing or unjudged row is a FAIL naming the key, a non-numeric per-frame value is a readable FAIL, and the 2x ceiling above applies (D-080 g). The new check re-run over the retained run `20261231T182359Z` truth reports, against the stand-in clips' own reports, gives the same results as the rehearsal: `cam1-cfpitch-001` 18 verdicts equal, 14 statistics recovered, FINDING pan 0.1560 px (0.0281 on the stand-in, within the 0.3 ceiling), exit 0; `cam1-cfpitch-002` 18 equal, 14 recovered, no finding, exit 0. Review r1's probes on the retained report now fail (empty table, unjudged shake, pan 25 px, pan "n/a", zoom row dropped: exit 1); pan at exactly 0.30 px passes with a FINDING. No new full rehearsal: only `truthcheck` changed.
- **Review r2 (rayleigh) rework, revision c45ab95.** Three gaps of the same kind closed. A per-frame row the stand-in clip's own report judges but the camera report lacks used to pass, skipping the ceiling (dropping `per_frame.pan_error_rms_px` from the retained 001 report hid its FINDING); it is now a FAIL naming the row, for each missing row. `ran`, `judged` and `ok` count only as JSON `true` (an `"ok": "false"` string had passed), and a non-boolean per-frame `judged` in the stand-in's own report is a FAIL. A negative per-frame RMS is a readable FAIL. Re-run over the retained run `20261231T182359Z`: unchanged, `cam1-cfpitch-001` 18 verdicts equal, 14 statistics, FINDING pan 0.1560 px, exit 0; `cam1-cfpitch-002` 18 equal, 14 recovered, exit 0. Review r2's probes on the retained report: pan row dropped, all four per-frame rows dropped, `"ok": "false"`, pan -1.0 now exit 1. No new full rehearsal.
- **Attempts.** Attempt 1 stopped before anything big was written: a clean shell has no cargo, and this Mac's rustup is Homebrew's. The script now finds Homebrew's rustup. Attempt 2 stopped at the truth check (above). A test run during development showed that an interrupted run had deleted its media as if it had passed. Now only a PASS deletes media, and a signal exits 130 or 143 with the media kept, checked by hand with a TERM during step 1.
- **Tests:** `python3 scripts/hil/bsb-deploy-dryrun-selftest.py` PASS (64 cases) on python 3.15 and on macOS's 3.9. Of the 10 r2 cases, 8 fail on 4689d06's helper; the other 2 guard the passes (an absent per-frame row the stand-in does not judge, an RMS of exactly 0). 11 of 12 mutants of the r2 rework are killed; the survivor treats a truthy non-boolean `judged` on a statistic as judged, which only fails more reports. Of the 13 r1 truthcheck cases, 11 fail on 9dc8867's helper; the 2 that pass there are the FINDING cases exactly at the 2x ceiling, which catch a `>=` mutant (the changed pass case fails there too, on its new statistic count). The 11 earlier hand mutants of the three scripts were all killed, and 13 of 13 mutants of the r1 truth check at 8f27984. `bash scripts/check-hygiene.sh` OK; `shellcheck` clean; `lint-types`, `lint-sport`, `lint-crates`, `lint-licences` all 0.
- **Not verified:** a real camera file (deployment day); the Ubuntu first-use workstation (the script's fix lines name its packages, and nothing was run there); `--no-fileio` (not run); steps 4 to 6 (stage 2).

## MB-03a: the ballpark generator, synthetic (card MB-03a, D-081, 2026-12-31)

Developer evidence on the worker host (Apple M4 Max, 16 cores); every number is synthetic, nothing is real footage.

- **Single clip (the PLAN Prove):** `synth --preset bsb-ncaa --camera cf --motion cf-operated --seed 1 --frames 120 --out <dir> --contact-sheet <file.ppm>`: exit 0, 120 frames 1920 x 1080; reprojection (clean pass) ground n = 24 249 max **0.00094 px**, plane n = 49 005 max **0.00075 px** (limit 0.05 px), 120 pad framings, none without a plane sample; T-FILEIO PASS (ffprobe and decode-and-compare, 120 of 120 hashes); 46.6 s, **2.57 fps** at 1080p with the default threads (16), including the clean pass, the measurement and the truth (K up to 32 subframes on the reframe); 64 to 80 s at `--threads 8`, 10 min 37 s at `--threads 1`; `clip.mov` 663 553 648 bytes. The default, `--threads 8` and `--threads 1` give byte-identical `clip.mov`, `truth.jsonl`, `clip.json` and contact sheet. `--camera high-home --frames 120`: ground max 0.00101 px (n = 25 320), plane (the pitcher's plate) 0.00048 px (n = 360), T-FILEIO PASS, 5.8 fps. `eval camera-motion` on it: 120 of 120 frames registered; per-frame pan error 0.024 px RMS, tilt 0.009 px (bound 0.15 px); shake 1.548 px at 8.00 Hz (truth 1.546 px, 8 Hz); shimmer 0.585 px, 91 px, 2.74 Hz; corrections drift 15.04 px (truth 15). The rows that need a second batter (reframe, zoom step, returns) are not measurable in 120 frames (one framing).
- **High home, night, dusk (1 frame each, 1080p):** high home ground max 0.00101 px, plane (pitcher's plate) 0.00048 px; v02 night 0.00065 / 0.00061 px; v03 dusk 0.00068 / 0.00067 px; all T-FILEIO PASS.
- **Suite plan** (`synth suite SYN-BSB --part venues,opcam,gateoff --plan-only`): 135 clips (27 venue clips: 8 venues and the stand-in x pre-game, game, high home; 97 OPCAM: 15 motion parameters x 5 levels, 4 lighting parameters x 5 levels, joint-worst, game/; 11 GATEOFF cases), 60 181 frames; kept media and truth estimate **30 366 357 600 bytes (30.37 GB, budget 32 GB)**; the OPCAM transient peak (game/, 2 000 frames at 960 x 540) 2 760 652 800 bytes.
- **Suite parts rendered here** (the full suite is franky's run):
  - OPCAM `lighting.time_since_references_h` levels 0 and 4 (960 x 540, 486 frames each, about 9 fps): reprojection ground max 0.00112 / 0.00107 px, plane 0.00063 / 0.00063 px, T-FILEIO PASS; media pruned; `eval camera-motion` in process: recovery OK and inside every range on both, `time_source` truth. **Follow points:** level 0 eval drift share **0.093** (floor 0.15) with generated **0**; level 4 eval **0.238** with generated **0.275** (174 and 175 game-segment hold frames). Two points: the check reports NOT JUDGED (it needs at least 3).
  - `synth verify <MANIFEST> --regenerate --clip SYN-BSB-OPCAM/lighting.time_since_references_h/L4`: re-rendered, T-FILEIO PASS, `clip.mov`, `clip.json` and `truth.jsonl` match the recorded checksums; `synth verify` afterwards: 0 files differ, 1 pruned media not checked.
  - Venue v01 (1080p): pre-game 240 frames (ground max 0.00076 px, plane 0.00078 px, 1.02 fps), game 174 frames (0.00080 / 0.00075 px, 0.98 fps), high home 45 frames (0.00074 / 0.00034 px, 3.5 fps); GATEOFF `bump` 90 frames (0.00093 / 0.00073 px, 0.68 fps); all T-FILEIO PASS; `venue.json` and both contact sheets written.
- **Drift measures on a moved shadow edge** (unit test, 480 x 270, the stand-in's L-narrow framing): generated share 0 at the references and **0.331** at 3.5 h; the eval's NCC drift share 0.086 with the light frozen (other noise) and **0.256** at 3.5 h.
- **Tests:** `cargo test -p notele-tools synth::ballpark`: 17 tests (14 in `tests.rs`, the venue coverage in `venue.rs`, and the two plane-judging tests 62c8c2e added in `measure.rs`; 15 at a3bfbe7); the whole `cargo test -p notele-tools`: 390 passed, 8 ignored at c78fa8d (388 at a3bfbe7). The prefix tests (`presets::`, `synth::tests::baseball_names_...`, `annotate::tests::baseball_names_...`) pass.
- **Legacy outputs:** against `main`'s binary (4f46931), `synth --preset ncaa --seed 3 --frames 12 --motion mixed --occluders 2`, `synth --preset bb-ncaa --seed 2 --frames 12` and `synth motion --model cf-operated --sweep shake.amplitude_px --levels 2 --seed 1 --raster half` give byte-identical `clip.mov`, `truth.jsonl` and `clip.json`; `eval camera-motion` on the motion clip differs only by `"time_source": "clip"` (and the report's own timings).
- **Full suite (franky, the PLAN Prove verbatim, revision c78fa8d, disk-guarded):** `synth suite SYN-BSB --part venues,opcam,gateoff --out "$NOTELE_DATA/synth/SYN-BSB"`: exit 0 in 16 354 s (4 h 33 min); **135 of 135 clips PASS** (27 VENUES, 97 OPCAM, 11 GATEOFF; 60 181 frames), every clip labelled `synthetic`, T-FILEIO PASS on all 135. Reprojection (clean pass, limit 0.05 px) max ground / plane: VENUES 0.00120 / 0.00081 px, OPCAM 0.00121 / 0.00077 px, GATEOFF 0.00096 / 0.00083 px. Kept media and truth 29 678 191 441 bytes (28.1 GiB on disk; estimate 30.37 GB); OPCAM media pruned per clip after its checks (host free space 62.8 GiB at start, never below it, 70.2 GiB at the end). `zone_limits`: gating 3.0 in (from the sport file), reported 1.5 and 3.0 in.
  - **Follow check: PASS** over all 27 points (the four lighting axes x 5 levels and game/'s seven half-hour bins): Spearman 0.836 (minimum 0.6, declared before measuring), no problems at the 0.15 floor with the 0.03 tolerance; `frozen_light` false. game/ runs from eval 0.117 / generated 0.006 at 0.5 h to 0.237 / 0.276 at 3.5 h.
  - **Plane judged where the pad reaches the raster (62c8c2e):** the high-home clips of v02, v04, v05, v06 and v08 show no pad and no measurable plane sample (their only plane marking, the pitcher's plate, is excluded everywhere), so the plane is not measured there; v01, v03, v07 and the stand-in measure the plate (n = 135). `v08/cf-pregame` lists frames 185, 186 and 187 in `pad_frames_plane_off_raster` (the pad leaving the frame on a tilt, every plane cross-section off the raster); every other pad frame of the suite has a plane sample.
  - **Deterministic:** all 135 clips' `clip.mov`, `clip.json` and `truth.jsonl` checksums equal the first full run's (revision a3bfbe7, before the judging fix), so 62c8c2e and the merge of main changed no output byte. That first run failed 6 clips, all on the judging above (5 high-home n = 0, v08/cf-pregame frames 185 to 187).
  - **GATEOFF:** every case writes its expected gate-off windows with the reason (whip after contact, cut to another camera, extender, zoom and framing beyond the references, bump, chalk worn at the at-bat, shimmer and shake beyond the sweep, hard shadow edge, towers on at dusk, moved camera); the gate itself is MB-04r's.
  - **`eval camera-motion` on the 97 ballpark OPCAM clips (MB-06a's report, not an MB-03a accept):** inside every range on 97 of 97; recovery OK on **93 of 97**. The four that miss, each on one or two rows, identical in both full runs: `shake.frequency_hz/L0` corrections.rate_px_s (holds 1 and 2 read 24.0 and 26.3 px/s for 20, bound 3; the 1 Hz hold fit of D-076 l and s (3)); `shimmer.frequency_hz/L2` shimmer.correlation_px (59.3 px for a true-field 89.8, bound 26.9); `lighting.dusk_min/L0` per-frame roll 1.04e-4 rad (bound 1e-4); `joint-worst` per-frame pan 0.212 px (bound 0.15) and roll 1.98e-4 rad. This is the report's accuracy on ballpark texture (dirt, chalk, the pad, lighting) rather than MB-06a's turf; it is input for MB-04r's registration and MB-06a's bounds and is not tuned here.
- **Contact sheets (the PLAN Prove, c78fa8d):** `synth --preset bsb-{ncaa,nfhs,mlb} --camera cf|high-home --contact-sheet`, six sheets on the stand-in venue (2 x 3 tiles, frames 10 to 110), all PASS: CF ground max 0.00094 px, plane 0.00075 px; high home 0.00101 / 0.00048 px. The nfhs and mlb CF sheets are byte-identical: the two presets differ only in base size (15 and 18 in), and the CF pitch framing shows no base; their high-home sheets differ.

## MB-04: calibration without a survey, reference framings from recordings (synthetic part; card MB-04, 2027-01-01; D-082)

Developer evidence on the worker host (Apple M4 Max, 16 cores); **every number is synthetic**, and none is real footage. The real part (T-ACC-REAL and T-CONFCAL on `REAL-ANN-BSB`) is **pending deployment clips**.

### What landed
- `notele-core`: `venue::reference` (the joint reference solve: targets on known planes and fixed 3D lines, nuisance offsets with an optional turn, planes attached to a nuisance, solved vertical and hinged planes with a dependent-plane stage, optional priors, the sandwich covariance split by source), `confidence` (floor and plane e95 maps, the height rule, plane graphic e95, variance shares; D-054's node arithmetic shared with `venue::solve::floor`), venue schema 3 (`[[reference]]`, `[[prior]]`).
- `notele-render`: `draw::lens_certificate` and `DrawCertificate` (the existing ground and plane lens certificates, exposed; nothing else changed).
- `notele-tools`: `calibrate venue --recording`, `eval confcal --pose registered`, `eval zone-plan`, `eval ref-light`, `annotate` feature curves, `annotate simulate` on ballpark clips (`--frames-in-holds`, `--curve-error`, `--inject-k1|--inject-nodal|--inject-rotate`).
- Data: `data/calibration/baseball.toml` (batter's boxes 3 in / 1 in, the catcher's box excluded, home plate 1 in / 1 in / 1 in turn with the zone's plane attached, the pad and the back slope), `data/graphics/bsb-test.toml`. Script: `scripts/bsb-confcal-matrix.sh`.

### The Prove on the stand-in (release build)
- `annotate simulate <stand-in>/cf-pregame --frames-in-holds 4 --split tuning --shot locked --out <scratch>/ann/pregame.json`: 44 frames, 1 232 positions (snapped where the court snap accepts them, else placed at truth + 0.3 px, counted); it exits 1 on its own 0.5 px truth check, which ballpark clips fail by design (drawn box offsets, shimmer).
- `calibrate venue --sport data/sports/baseball.toml --preset ncaa --recording <stand-in>/cf-pregame --references auto --annotations <scratch>/ann --out <scratch>/stand-in.venue.toml`: **exit 0**, about 60 s; 4 holds, **4 references found** (frames 20, 86, 153, 219 = R-wide, L-wide, L-narrow, R-narrow of `venue.json`); focal 28 652 / 28 662 / 42 971 / 42 990 px; 7 frames accumulated, 32 dropped (registration residual above 0.5 px); error model within 0.313 px, between 0.100 px; every reference lens-certified; 28 to 44 patches in 4 quadrants each.
- `eval confcal --pose registered --venue <that> --annotations <scratch>/ann --graphics data/graphics/bsb-test.toml --recording <stand-in>/cf-pregame`: **exit 0, PASS**: ground 11 474 nodes 100.0 % (worst 0.59x), zone height 315 nodes 100.0 % (0.60x), pad 2 198 nodes 100.0 % (0.26x), back slope 193 nodes 100.0 % (0.32x). Zone published e95 0.052 to 0.092 in on all four references for batters 5 ft to 6 ft 8 in: **shows at 1.5 in and at 3 in**; pad logo 0.835 in, shows; slope logo 0.56 to 0.58 in, shows (not evidenced on the narrow L framing). `--recording` is needed when the annotations are outside the clip's annotation root (as in scratch).

### T-CONFCAL matrix (ACCEPTANCE §11.2a, §11.3)
`JOBS=4 bash scripts/bsb-confcal-matrix.sh <scratch>/matrix` at ad5e8f6's code, every venue with its chalk width: about 100 min; each cell `coverage worst-ratio` per class (published = map x 1.5; `!` fails the class):

```
T-CONFCAL matrix (synthetic; published = map x 1.5; PASS: >= 95 % covered and none above 2x published, per class)
venue     bias  inject | ground          | zone            | pad             | slope           | verdict
v01       0.5   none   | 100.0% 0.34x    | 100.0% 0.42x    | 100.0% 0.38x    | 100.0% 0.60x    | PASS
v01       0.5   k1     | 100.0% 0.34x    | 100.0% 0.42x    | 100.0% 0.38x    | 100.0% 0.60x    | PASS
v01       0.5   nodal  | 100.0% 0.35x    | 100.0% 0.42x    | 100.0% 0.38x    | 100.0% 0.60x    | PASS
v01       0.5   plate  | 100.0% 0.36x    | 100.0% 0.49x    | 100.0% 0.35x    | 100.0% 0.61x    | PASS
v01       0.5   all    | 100.0% 0.37x    | 100.0% 0.49x    | 100.0% 0.35x    | 100.0% 0.61x    | PASS
v01       1.26  none   | 100.0% 0.40x    | 100.0% 0.57x    | 100.0% 0.32x    | 100.0% 0.64x    | PASS
v01       1.26  k1     | 100.0% 0.40x    | 100.0% 0.58x    | 100.0% 0.32x    | 100.0% 0.64x    | PASS
v01       1.26  nodal  | 100.0% 0.40x    | 100.0% 0.57x    | 100.0% 0.32x    | 100.0% 0.64x    | PASS
v01       1.26  plate  | 100.0% 0.49x    | 100.0% 0.49x    | 100.0% 0.32x    | 100.0% 0.64x    | PASS
v01       1.26  all    | 100.0% 0.49x    | 100.0% 0.49x    | 100.0% 0.32x    | 100.0% 0.64x    | PASS
v02       0.5   none   | 100.0% 0.65x    | 100.0% 0.86x    | 100.0% 0.85x    | 100.0% 0.96x    | PASS
v02       0.5   k1     | 100.0% 0.65x    | 100.0% 0.86x    | 100.0% 0.85x    | 100.0% 0.96x    | PASS
v02       0.5   nodal  | 100.0% 0.65x    | 100.0% 0.86x    | 100.0% 0.85x    | 100.0% 0.96x    | PASS
v02       0.5   plate  | 100.0% 0.63x    | 100.0% 0.91x    | 100.0% 0.86x    | 100.0% 0.97x    | PASS
v02       0.5   all    | 100.0% 0.64x    | 100.0% 0.91x    | 100.0% 0.86x    | 100.0% 0.96x    | PASS
v02       1.26  none   | 100.0% 0.70x    | 100.0% 0.93x    |  57.0% 1.07x!   | 100.0% 0.94x    | FAIL
v02       1.26  k1     | 100.0% 0.70x    | 100.0% 0.93x    |  56.8% 1.07x!   | 100.0% 0.94x    | FAIL
v02       1.26  nodal  | 100.0% 0.70x    | 100.0% 0.93x    |  57.2% 1.07x!   | 100.0% 0.94x    | FAIL
v02       1.26  plate  | 100.0% 0.68x    | 100.0% 0.97x    |  52.0% 1.08x!   | 100.0% 0.95x    | FAIL
v02       1.26  all    | 100.0% 0.69x    | 100.0% 0.97x    |  51.5% 1.08x!   | 100.0% 0.95x    | FAIL
v03       0.5   none   | 100.0% 0.77x    | 100.0% 0.40x    | 100.0% 0.80x    | 100.0% 0.36x    | PASS
v03       0.5   k1     | 100.0% 0.77x    | 100.0% 0.41x    | 100.0% 0.80x    | 100.0% 0.36x    | PASS
v03       0.5   nodal  | 100.0% 0.77x    | 100.0% 0.41x    | 100.0% 0.80x    | 100.0% 0.36x    | PASS
v03       0.5   plate  | 100.0% 0.81x    | 100.0% 0.48x    | 100.0% 0.85x    | 100.0% 0.38x    | PASS
v03       0.5   all    | 100.0% 0.81x    | 100.0% 0.50x    | 100.0% 0.84x    | 100.0% 0.38x    | PASS
v03       1.26  none   | 100.0% 0.76x    | 100.0% 0.26x    | 100.0% 0.87x    | 100.0% 0.36x    | PASS
v03       1.26  k1     | 100.0% 0.76x    | 100.0% 0.27x    | 100.0% 0.87x    | 100.0% 0.36x    | PASS
v03       1.26  nodal  | 100.0% 0.76x    | 100.0% 0.27x    | 100.0% 0.87x    | 100.0% 0.36x    | PASS
v03       1.26  plate  | 100.0% 0.81x    | 100.0% 0.54x    | 100.0% 0.94x    | 100.0% 0.38x    | PASS
v03       1.26  all    | 100.0% 0.81x    | 100.0% 0.53x    | 100.0% 0.94x    | 100.0% 0.38x    | PASS
v04       0.5   none   | 100.0% 0.95x    | 100.0% 0.81x    | 100.0% 0.36x    | 100.0% 0.29x    | PASS
v04       0.5   k1     | 100.0% 0.95x    | 100.0% 0.80x    | 100.0% 0.35x    | 100.0% 0.30x    | PASS
v04       0.5   nodal  | 100.0% 0.96x    | 100.0% 0.79x    | 100.0% 0.35x    | 100.0% 0.29x    | PASS
v04       0.5   plate  | 100.0% 0.92x    | 100.0% 0.63x    | 100.0% 0.36x    | 100.0% 0.29x    | PASS
v04       0.5   all    | 100.0% 0.93x    | 100.0% 0.62x    | 100.0% 0.36x    | 100.0% 0.30x    | PASS
v04       1.26  none   |  92.7% 1.11x!   | 100.0% 0.76x    | 100.0% 0.28x    | 100.0% 0.20x    | FAIL
v04       1.26  k1     |  92.7% 1.11x!   | 100.0% 0.75x    | 100.0% 0.28x    | 100.0% 0.20x    | FAIL
v04       1.26  nodal  |  92.8% 1.11x!   | 100.0% 0.74x    | 100.0% 0.28x    | 100.0% 0.20x    | FAIL
v04       1.26  plate  |  95.4% 1.10x    | 100.0% 0.53x    | 100.0% 0.27x    | 100.0% 0.20x    | PASS
v04       1.26  all    |  95.8% 1.09x    | 100.0% 0.52x    | 100.0% 0.26x    | 100.0% 0.20x    | PASS
v05       0.5   none   | 100.0% 0.87x    | 100.0% 0.51x    |  51.5% 1.14x!   | 100.0% 0.47x    | FAIL
v05       0.5   k1     | 100.0% 0.87x    | 100.0% 0.51x    |  51.5% 1.14x!   | 100.0% 0.46x    | FAIL
v05       0.5   nodal  | 100.0% 0.86x    | 100.0% 0.51x    |  51.7% 1.14x!   | 100.0% 0.47x    | FAIL
v05       0.5   plate  | 100.0% 0.84x    | 100.0% 0.58x    |  39.9% 1.13x!   | 100.0% 0.50x    | FAIL
v05       0.5   all    | 100.0% 0.83x    | 100.0% 0.57x    |  39.9% 1.14x!   | 100.0% 0.50x    | FAIL
v05       1.26  none   | 100.0% 0.81x    | 100.0% 0.72x    |  46.8% 1.18x!   | 100.0% 0.39x    | FAIL
v05       1.26  k1     | 100.0% 0.81x    | 100.0% 0.72x    |  46.8% 1.18x!   | 100.0% 0.39x    | FAIL
v05       1.26  nodal  | 100.0% 0.81x    | 100.0% 0.71x    |  46.8% 1.18x!   | 100.0% 0.39x    | FAIL
v05       1.26  plate  | 100.0% 0.80x    | 100.0% 0.77x    |  24.1% 1.24x!   | 100.0% 0.43x    | FAIL
v05       1.26  all    | 100.0% 0.80x    | 100.0% 0.76x    |  24.0% 1.24x!   | 100.0% 0.43x    | FAIL
v06       0.5   none   | 100.0% 0.92x    | 100.0% 0.87x    |  38.2% 1.39x!   | 100.0% 0.37x    | FAIL
v06       0.5   k1     | 100.0% 0.92x    | 100.0% 0.87x    |  38.2% 1.38x!   | 100.0% 0.37x    | FAIL
v06       0.5   nodal  | 100.0% 0.91x    | 100.0% 0.86x    |  38.2% 1.38x!   | 100.0% 0.37x    | FAIL
v06       0.5   plate  |  99.5% 1.03x    | 100.0% 0.67x    |  16.1% 1.51x!   | 100.0% 0.44x    | FAIL
v06       0.5   all    |  99.5% 1.02x    | 100.0% 0.66x    |  16.0% 1.51x!   | 100.0% 0.44x    | FAIL
v06       1.26  none   | 100.0% 0.86x    | 100.0% 0.98x    |  34.3% 1.44x!   | 100.0% 0.35x    | FAIL
v06       1.26  k1     | 100.0% 0.86x    | 100.0% 0.98x    |  34.3% 1.44x!   | 100.0% 0.35x    | FAIL
v06       1.26  nodal  | 100.0% 0.86x    | 100.0% 0.98x    |  34.2% 1.44x!   | 100.0% 0.36x    | FAIL
v06       1.26  plate  | 100.0% 0.94x    | 100.0% 0.70x    |  18.7% 1.55x!   | -               | FAIL
v06       1.26  all    | 100.0% 0.94x    | 100.0% 0.70x    |  18.6% 1.55x!   | -               | FAIL
v07       0.5   none   | 100.0% 0.84x    | 100.0% 0.61x    | 100.0% 0.95x    |  16.8% 1.18x!   | FAIL
v07       0.5   k1     | 100.0% 0.84x    | 100.0% 0.62x    | 100.0% 0.95x    |  16.6% 1.18x!   | FAIL
v07       0.5   nodal  | 100.0% 0.84x    | 100.0% 0.60x    | 100.0% 0.97x    |  17.1% 1.18x!   | FAIL
v07       0.5   plate  | 100.0% 0.79x    | 100.0% 0.47x    | 100.0% 0.84x    |  20.1% 1.15x!   | FAIL
v07       0.5   all    | 100.0% 0.80x    | 100.0% 0.48x    | 100.0% 0.85x    |  20.7% 1.15x!   | FAIL
v07       1.26  none   | 100.0% 0.84x    | 100.0% 0.59x    |  91.3% 1.12x!   |  14.3% 1.22x!   | FAIL
v07       1.26  k1     | 100.0% 0.84x    | 100.0% 0.59x    |  91.3% 1.12x!   |  14.0% 1.22x!   | FAIL
v07       1.26  nodal  | 100.0% 0.84x    | 100.0% 0.59x    |  91.0% 1.13x!   |  14.0% 1.21x!   | FAIL
v07       1.26  plate  | 100.0% 0.78x    | 100.0% 0.41x    |  98.1% 1.01x    |  18.4% 1.17x!   | FAIL
v07       1.26  all    | 100.0% 0.78x    | 100.0% 0.41x    |  96.6% 1.02x    |  18.4% 1.17x!   | FAIL
v08       0.5   none   | 100.0% 0.56x    | 100.0% 0.69x    | 100.0% 0.30x    | 100.0% 0.69x    | PASS
v08       0.5   k1     | 100.0% 0.55x    | 100.0% 0.70x    | 100.0% 0.31x    | 100.0% 0.69x    | PASS
v08       0.5   nodal  | 100.0% 0.56x    | 100.0% 0.70x    | 100.0% 0.30x    | 100.0% 0.69x    | PASS
v08       0.5   plate  | 100.0% 0.57x    | 100.0% 0.56x    | 100.0% 0.23x    | 100.0% 0.67x    | PASS
v08       0.5   all    | 100.0% 0.56x    | 100.0% 0.57x    | 100.0% 0.24x    | 100.0% 0.67x    | PASS
v08       1.26  none   | 100.0% 0.63x    | 100.0% 0.75x    | 100.0% 0.37x    | 100.0% 0.73x    | PASS
v08       1.26  k1     | 100.0% 0.63x    | 100.0% 0.75x    | 100.0% 0.37x    | 100.0% 0.73x    | PASS
v08       1.26  nodal  | 100.0% 0.63x    | 100.0% 0.75x    | 100.0% 0.37x    | 100.0% 0.73x    | PASS
v08       1.26  plate  | 100.0% 0.63x    | 100.0% 0.61x    | 100.0% 0.30x    | -               | PASS
v08       1.26  all    | 100.0% 0.63x    | 100.0% 0.61x    | 100.0% 0.31x    | -               | PASS
stand-in  0.5   none   | 100.0% 0.60x    | 100.0% 0.77x    | 100.0% 0.37x    | 100.0% 0.57x    | PASS
stand-in  0.5   k1     | 100.0% 0.60x    | 100.0% 0.76x    | 100.0% 0.37x    | 100.0% 0.57x    | PASS
stand-in  0.5   nodal  | 100.0% 0.60x    | 100.0% 0.77x    | 100.0% 0.36x    | 100.0% 0.57x    | PASS
stand-in  0.5   plate  | 100.0% 0.60x    | 100.0% 0.79x    | 100.0% 0.35x    | 100.0% 0.56x    | PASS
stand-in  0.5   all    | 100.0% 0.59x    | 100.0% 0.80x    | 100.0% 0.34x    | 100.0% 0.56x    | PASS
stand-in  1.26  none   | 100.0% 0.43x    | 100.0% 0.64x    | 100.0% 0.46x    | -               | PASS
stand-in  1.26  k1     | 100.0% 0.43x    | 100.0% 0.64x    | 100.0% 0.46x    | -               | PASS
stand-in  1.26  nodal  | 100.0% 0.44x    | 100.0% 0.64x    | 100.0% 0.47x    | 100.0% 0.60x    | PASS
stand-in  1.26  plate  | 100.0% 0.43x    | 100.0% 0.65x    | 100.0% 0.45x    | 100.0% 0.59x    | PASS
stand-in  1.26  all    | 100.0% 0.42x    | 100.0% 0.66x    | 100.0% 0.44x    | -               | PASS
cells: 90, failed: 38 [('v02', '1.26', 'none', 'fail'), ('v02', '1.26', 'k1', 'fail'), ('v02', '1.26', 'nodal', 'fail'), ('v02', '1.26', 'plate', 'fail'), ('v02', '1.26', 'all', 'fail'), ('v04', '1.26', 'none', 'fail'), ('v04', '1.26', 'k1', 'fail'), ('v04', '1.26', 'nodal', 'fail'), ('v05', '0.5', 'none', 'fail'), ('v05', '0.5', 'k1', 'fail'), ('v05', '0.5', 'nodal', 'fail'), ('v05', '0.5', 'plate', 'fail'), ('v05', '0.5', 'all', 'fail'), ('v05', '1.26', 'none', 'fail'), ('v05', '1.26', 'k1', 'fail'), ('v05', '1.26', 'nodal', 'fail'), ('v05', '1.26', 'plate', 'fail'), ('v05', '1.26', 'all', 'fail'), ('v06', '0.5', 'none', 'fail'), ('v06', '0.5', 'k1', 'fail'), ('v06', '0.5', 'nodal', 'fail'), ('v06', '0.5', 'plate', 'fail'), ('v06', '0.5', 'all', 'fail'), ('v06', '1.26', 'none', 'fail'), ('v06', '1.26', 'k1', 'fail'), ('v06', '1.26', 'nodal', 'fail'), ('v06', '1.26', 'plate', 'fail'), ('v06', '1.26', 'all', 'fail'), ('v07', '0.5', 'none', 'fail'), ('v07', '0.5', 'k1', 'fail'), ('v07', '0.5', 'nodal', 'fail'), ('v07', '0.5', 'plate', 'fail'), ('v07', '0.5', 'all', 'fail'), ('v07', '1.26', 'none', 'fail'), ('v07', '1.26', 'k1', 'fail'), ('v07', '1.26', 'nodal', 'fail'), ('v07', '1.26', 'plate', 'fail'), ('v07', '1.26', 'all', 'fail')]

Pad independence (ACCEPTANCE 11.2a; bias 0.5, no injection): plate_front maps with and without the pad's plane and observations
v01       references ['ref-152', 'ref-20', 'ref-219', 'ref-86']; evidenced node set identical: True; 324 nodes, largest relative e95 change 0: PASS
v02       references ['ref-152', 'ref-20', 'ref-219', 'ref-86']; evidenced node set identical: True; 324 nodes, largest relative e95 change 0: PASS
v03       references ['ref-153', 'ref-20', 'ref-219', 'ref-86']; evidenced node set identical: True; 324 nodes, largest relative e95 change 0: PASS
v04       references ['ref-153', 'ref-20', 'ref-219', 'ref-86']; evidenced node set identical: True; 324 nodes, largest relative e95 change 0: PASS
v05       references ['ref-153', 'ref-20', 'ref-219', 'ref-86']; evidenced node set identical: True; 324 nodes, largest relative e95 change 0: PASS
v06       references ['ref-153', 'ref-20', 'ref-219', 'ref-86']; evidenced node set identical: True; 324 nodes, largest relative e95 change 0: PASS
v07       references ['ref-153', 'ref-20', 'ref-219', 'ref-86']; evidenced node set identical: True; 324 nodes, largest relative e95 change 0: PASS
v08       references ['ref-153', 'ref-20', 'ref-219', 'ref-86']; evidenced node set identical: True; 324 nodes, largest relative e95 change 0: PASS
stand-in  references ['ref-153', 'ref-20', 'ref-219', 'ref-86']; evidenced node set identical: True; 324 nodes, largest relative e95 change 0: PASS
pad independence: PASS on every venue
```

**Accept classes:** zone height PASS in 90 of 90 cells; ground PASS in 87 of 90 (v04 at 1.26 px none/k1/nodal: 92.7 %, worst 1.11x). **At ca2445d the synthetic Accept held in 87 of 90 cells; superseded by the R3 matrix below (every ground and zone-height cell passes).** Pad and back-slope failures are outside the Accept and are findings for MB-08 and MB-09 (D-082). Two earlier runs were stopped and kept as evidence: without the chalk width (v01 zone 11.4 %, v02 ground 22.7 % at 0.5 px) and without the plate's set-up nuisance (v01 zone 27.0 %, v02 1.6 % under the plate injection, worst at the plane's foot).

### References found (auto)
All four on all nine venues: each reference frame's true motion to its `venue.json` reference within 2.3 px of aim at focal ratio 1.000.

### Pad independence (§11.2a)
PASS on all nine venues: identical evidenced `plate_front` node sets and values (largest relative change 0, 324 nodes per venue).

### Planning check (SPEC §21.4's table), `eval zone-plan`, 6.8 s
Zone top of a 6 ft 4 in batter before the 1.5 factor, range over six head positions with and without the pitcher's plate:

| Width | Bias | Table | Bias per feature (D-049 c) | Bias per marking |
|---|---|---|---|---|
| 15 ft | 0.5 px | 0.28 to 0.30 in | 0.08 to 0.09 in | 0.11 to 0.12 in |
| 15 ft | 1.26 px | 0.55 to 0.64 | 0.19 to 0.23 | 0.28 to 0.31 |
| 20 ft | 0.5 px | 0.30 to 0.39 | 0.09 to 0.11 | 0.14 to 0.15 |
| 20 ft | 1.26 px | 0.50 to 0.77 | 0.23 to 0.27 | 0.35 to 0.39 |
| 30 ft | 0.5 px | 0.37 to 0.65 | 0.14 to 0.15 | 0.21 to 0.23 |
| 30 ft | 1.26 px | 0.56 to 1.03 | 0.34 to 0.38 | 0.53 to 0.57 (within 25 %) |

Every per-feature cell is below the table by 1.5 to 3.5x (outside ±25 %); explained in D-082 (m). The rendered venues' zone top at their reference widths (R3's matrix at de9484c, no injection, published e95 / 1.5, the same for 6 ft 4 in and 6 ft 8 in): 0.5 px 0.156 to 0.238 in (28.8 ft), 0.141 to 0.221 in (19.2 ft); 1.26 px 0.384 to 0.566 in and 0.347 to 0.527 in: at or above the per-marking grouping except the 28.8 ft references' low ends, and below the table except the tops at 1.26 px (0.50 to 0.53 in inside the 20 ft row, 0.56 to 0.57 in at the 30 ft row's lower bound; D-082 (m)). Before R3: 0.11 to 0.16, 0.087 to 0.133, 0.25 to 0.38 and 0.21 to 0.31 in (superseded). `eval zone-plan` rerun at the r4 code: the table above unchanged.

### Availability per framing width (no injection; published e95 of the zone for a 6 ft 8 in batter, the worst of §11.2a's heights)
*At ca2445d, superseded by R3 (the "Review update R3" section below has the current values: at 1.26 px the zone shows at 1.5 in on none of the 36 references, at 3 in on all).*
- **0.5 px:** 28.8 ft references 0.162 to 0.244 in, 19.2 ft 0.131 to 0.199 in: **the zone shows at 1.5 in and at 3 in on every reference of every venue**, for every batter height 5 ft to 6 ft 8 in.
- **1.26 px:** 28.8 ft 0.379 to 0.576 in, 19.2 ft 0.310 to 0.467 in: **at 3 in it shows everywhere; at 1.5 in the 28.8 ft references of v01, v06 and the stand-in do not show** (0.50 to 0.58 in, above 0.5 in), the rest show.
- Logos at the sport's 3 in *(before R2's fail-closed plane maps; superseded)*: the pad logo showed on v01 and v07 at 0.5 px (0.44 to 0.54 in) and on v01's L-wide at 1.26 px, elsewhere above the show threshold (1.45 to 3.7 in) or out of frame; the slope logo never showed (1.56 to 7.1 in). **At R3 (de9484c), 360 reference rows:** the pad logo is "never shown: its plane map is unverified" on 330 and not in frame on 30; the slope logo unverified on 261, never shown with a sample outside the evidenced region (no slope map) on 59, not in frame on 40. No reference was lens-uncertified (360 of 360 certified).

### Error budget
*R3's numbers (de9484c; D-082 (n), recomputed from every matrix calibration report):* no flag on any of the 99 calibrations (90 cells, 9 pad-independence runs); at the zone's top corners (792 points) the marking bias is a median 92.5 % of the variance (62.0 % to 98.6 %), the per-sample noise 3.8 % (up to 10.6 %), the plane-feature observations 2.2 % (up to 31.9 %); the largest nuisance group at most 0.18 %; each prior at most 0.75 %. *Before R3 (superseded):* marking bias median 79 % (up to 94 %), plane features 12 % (up to 31 %), noise 5 % (up to 23 %), nuisances at most 0.3 %, priors under 1.5 %.

### References under light and motion (a statement for MB-04r; `eval ref-light`, truth motion, the stand-in's stored patches)
- OPCAM time since the references, levels 0 to 4: mean share of patches at NCC >= 0.5 0.886 (0 h), 0.885 (0.5 h), 0.829 (1.5 h), 0.810 (2.5 h), 0.839 (3.0 h); 100 % of frames keep >= 16 in >= 3 quadrants.
- Dusk levels 0 and 4: 0.84 to 0.92 (0.910 with the towers on), 100 %. Cloud steps (level 4): 0.80 to 0.86, 100 %. Joint-worst: 0.789, least 0.523, 93 %.
- MB-03a's named worst motion cases (review r4 F3, on the R3 stand-in calibration at 1.26 px, no injection; its 0 h baseline 0.886 reproduces the row above): `shake.frequency_hz` L0 0.888, least 0.559, 100 %; `shimmer.frequency_hz` L2 0.878, least 0.641, 100 %. The measure warps by true motion, so it covers patch appearance only; registering under shake and shimmer is MB-04r's to measure (D-082 (c): the 0.5 px rule drops 31 to 34 of about 40 annotated frames per venue under them).
- Venue game clips at 1.5 h: high-sun venues 0.68 to 0.90, 99 to 100 %; **low-sun day-to-dusk venues v03 (sun 11 degrees up) 88.1 % and v07 (5 degrees) 61.9 %**.
- **MB-04r: re-capture needed after the low sun moves shadows across the references** (D-082 (o)); under high sun, dusk's tower step and cloud steps the pre-game references hold. The regenerated OPCAM media (10 clips) were deleted after measuring.

### Findings (D-082)
1. MB-03a's `box_family` gives both batter's boxes the -y box's offsets (the realised stripes are right, `box_offsets_m` is not).
2. The SYN-BSB clips do not record the chalk width the generator drew; calibrating with the book's 2.5 in on 2 or 3 in chalk fails T-CONFCAL; the RUNBOOK now says to measure it.
3. At 1.26 px D-049's outlier rule sometimes rejects every back-slope observation (7 cells).
4. *(At ca2445d; superseded by R3: the pad passes in every matrix cell and the back slope wherever solved.)* Pad maps (v02, v05, v06, v07) and back-slope maps (v07) were not honest with per-reference clusters; with R3's one cluster per marking they pass. The maps stay written `verified = false` (fail-closed): R3's pass does not flip the marker; that needs a later card's DECISIONS entry.
5. What the optional priors buy is small on a generated venue (pad distance se 0.0466 to 0.0455 m with a 0.05 m prior; tilt 0.094 to 0.093 degree with 0.5 degree; zone 0.1375 to 0.1367 in with a 1 cm pole).

### Tests and gates
- `cargo test -p notele-core venue::` 97 passed (31 s); `confidence::` 6 passed (4 s); `golden` 10 passed; `schema1_venue` 1 passed; full `cargo test -p notele-core` 368 passed, 2 ignored (29 s). New: `venue::reference::tests` (5: the joint solve recovers a generated venue with no prior, a dependent plane leaves the cameras and the zone map bit-identical, what each prior buys, nuisance offsets in the budget, a too-small reference refused by name), `confidence::tests` (6, including map honesty against generated truth: floor 3 396 of 3 396 nodes, zone plane 81 of 81), schema 3 (2).
- `cargo test -p notele-render` 65 passed, 41 ignored (2 s).
- Review r4 adds one core and one tools test (the uncertified reference; "Review update r4" below): `venue::` 100 passed, `calibrate::` 46 passed, 1 ignored.
- `cargo test -p notele-tools -- calibrate:: annotate::` 104 passed, 1 ignored (137 s); full `cargo test -p notele-tools` 397 passed, 9 ignored (186 s; 390 at c78fa8d). New: metadata (2, pinning the shipped file), recording (3), curves (2); `plan_check` is `#[ignore]`d (run: `cargo test -p notele-tools --release -- --ignored plan_check`, or `eval zone-plan`, 7 s).
- `lint-types` foreign_geometry_types 0, `lint-sport` 0, `lint-crates` 0, `lint-licences` 0 (on the committed tree); hygiene OK; clippy clean; ci-local: see the card's report.

### Court and turf regression
- `eval confcal --pose fixed` on `$NOTELE_DATA/synth/m3-07-fixed-venue/venue-b126-f005` with `ann-b126`: held-out PASS, maps PASS; map medians 1.464 / 2.714 in, true floor error max 1.020 / 2.274 in, 100 % / 100 % covered, worst 0.66 / 0.84: **the numbers STATUS "M3-07" records**.
- The same venue recalibrated from `ann-b126` with this build (`calibrate venue --bias-floor-px 0.05`): **byte-identical** to the stored file except the `[sport] file` path string as typed.
- `scripts/calib-synth-proof.sh <scratch> all` (about 53 min under load): both presets `calibrate compare` PASS (covariance honesty means 1.295 and 0.926, at most 6.0), all four refusals per preset as intended, failure flag 0.

### NOT proven / not done
- Nothing real: the deployment clips' rows (T-ACC-REAL, T-CONFCAL on `REAL-ANN-BSB`) are pending.
- No rendered cross-check of a distortion or nodal offset (the generator can render a nodal offset, but the pre-game recipe has no single-clip path).
- *(Superseded by R3: the pad and back-slope maps on v02, v05, v06, v07 and v04's ground maps at 1.26 px now pass.)* Not proven: the pad and back-slope maps' honesty on any real venue; their `verified` marker stays false until a later card decides.
- The annotation page for feature curves (MB-06); `annotate simulate` places what the court snap refuses at truth plus 0.3 px, which a person's clicks may not match.
- The planning table is not reproduced within ±25 %.

### Review update (R1, R2)
- **R1, v04 ground at 1.26 px, no injection** (release build, the matrix cell's own annotations unless stated): as committed 92.7 % (worst 1.11x); without the plate's nuisance 100.0 % (0.67x); without batter's box 0's nuisance 81.7 % (1.52x), box 1's 72.3 % (1.37x); bias seed 104 instead of 4: 100.0 % (0.72x). Between sigma read 1.004 px (202 clusters; 95 % band for that count 0.90 to 1.10 of the truth, so 1.00 against 1.26 injected is outside it). Fitted offsets: boxes x +1.95 / +3.1 in (drawn +1.0), y +2.54 / +2.70 (drawn +2.5), plate x +2.84 in se 0.83 (drawn 0). The injected draw: the eight box lines' biases average -1.00 px, foul line #0 -2.15 px. Cause: the simulator's marking bias is shared across the four references while the error model clusters per reference (about 46 independent biases counted as 202). Uncommitted experiment with clusters per marking across references: 51 clusters, between 1.124 px, ground 100.0 % (0.62x), zone published e95 at 6 ft 8 in on the 28.8 ft references 0.58 in (0.39 to 0.41 as committed): shows at 3 in, not at 1.5 in. Proposed in D-082, not applied.
- **R2:** plane maps solved from the image are written `verified = false` and fail closed (core `PlaneE95Entry`, unit test; a missing marker is a load error); the plate's front plane is `verified = true`. The stand-in Prove again (release): calibrate exit 0, eval confcal exit 0, every class PASS (ground 11 474 nodes 100 %, zone 315 100 % worst 0.60x, pad and slope still judged 100 %, printed with the marker); zone published 0.072 in at 6 ft 8 in, shows at 1.5 in and 3 in; both logos now "never shown: its plane map is unverified".

### Review update R3: one cluster per marking across the references (applied, de9484c)
`JOBS=4 bash scripts/bsb-confcal-matrix.sh <scratch>/matrix-r3` (90 of 90 cells; this table replaces the one above for the current code):

```
T-CONFCAL matrix (synthetic; published = map x 1.5; PASS: >= 95 % covered and none above 2x published, per class)
venue     bias  inject | ground          | zone            | pad             | slope           | verdict
v01       0.5   none   | 100.0% 0.21x    | 100.0% 0.28x    | 100.0% 0.30x    | 100.0% 0.33x    | PASS
v01       0.5   k1     | 100.0% 0.21x    | 100.0% 0.28x    | 100.0% 0.30x    | 100.0% 0.33x    | PASS
v01       0.5   nodal  | 100.0% 0.22x    | 100.0% 0.28x    | 100.0% 0.30x    | 100.0% 0.33x    | PASS
v01       0.5   plate  | 100.0% 0.23x    | 100.0% 0.32x    | 100.0% 0.28x    | 100.0% 0.33x    | PASS
v01       0.5   all    | 100.0% 0.23x    | 100.0% 0.32x    | 100.0% 0.28x    | 100.0% 0.33x    | PASS
v01       1.26  none   | 100.0% 0.27x    | 100.0% 0.34x    | 100.0% 0.24x    | 100.0% 0.34x    | PASS
v01       1.26  k1     | 100.0% 0.26x    | 100.0% 0.34x    | 100.0% 0.24x    | 100.0% 0.34x    | PASS
v01       1.26  nodal  | 100.0% 0.27x    | 100.0% 0.33x    | 100.0% 0.24x    | 100.0% 0.34x    | PASS
v01       1.26  plate  | 100.0% 0.33x    | 100.0% 0.29x    | 100.0% 0.25x    | 100.0% 0.33x    | PASS
v01       1.26  all    | 100.0% 0.33x    | 100.0% 0.29x    | 100.0% 0.25x    | 100.0% 0.33x    | PASS
v02       0.5   none   | 100.0% 0.40x    | 100.0% 0.55x    | 100.0% 0.50x    | 100.0% 0.68x    | PASS
v02       0.5   k1     | 100.0% 0.40x    | 100.0% 0.55x    | 100.0% 0.50x    | 100.0% 0.68x    | PASS
v02       0.5   nodal  | 100.0% 0.40x    | 100.0% 0.55x    | 100.0% 0.50x    | 100.0% 0.68x    | PASS
v02       0.5   plate  | 100.0% 0.39x    | 100.0% 0.59x    | 100.0% 0.51x    | 100.0% 0.68x    | PASS
v02       0.5   all    | 100.0% 0.39x    | 100.0% 0.59x    | 100.0% 0.51x    | 100.0% 0.68x    | PASS
v02       1.26  none   | 100.0% 0.40x    | 100.0% 0.55x    | 100.0% 0.62x    | 100.0% 0.64x    | PASS
v02       1.26  k1     | 100.0% 0.41x    | 100.0% 0.55x    | 100.0% 0.62x    | 100.0% 0.64x    | PASS
v02       1.26  nodal  | 100.0% 0.41x    | 100.0% 0.55x    | 100.0% 0.61x    | 100.0% 0.64x    | PASS
v02       1.26  plate  | 100.0% 0.40x    | 100.0% 0.58x    | 100.0% 0.62x    | 100.0% 0.65x    | PASS
v02       1.26  all    | 100.0% 0.40x    | 100.0% 0.58x    | 100.0% 0.62x    | 100.0% 0.65x    | PASS
v03       0.5   none   | 100.0% 0.56x    | 100.0% 0.25x    | 100.0% 0.44x    | 100.0% 0.24x    | PASS
v03       0.5   k1     | 100.0% 0.56x    | 100.0% 0.25x    | 100.0% 0.44x    | 100.0% 0.24x    | PASS
v03       0.5   nodal  | 100.0% 0.55x    | 100.0% 0.26x    | 100.0% 0.44x    | 100.0% 0.24x    | PASS
v03       0.5   plate  | 100.0% 0.61x    | 100.0% 0.30x    | 100.0% 0.47x    | 100.0% 0.25x    | PASS
v03       0.5   all    | 100.0% 0.61x    | 100.0% 0.31x    | 100.0% 0.47x    | 100.0% 0.25x    | PASS
v03       1.26  none   | 100.0% 0.54x    | 100.0% 0.16x    | 100.0% 0.47x    | 100.0% 0.22x    | PASS
v03       1.26  k1     | 100.0% 0.54x    | 100.0% 0.16x    | 100.0% 0.47x    | 100.0% 0.22x    | PASS
v03       1.26  nodal  | 100.0% 0.54x    | 100.0% 0.16x    | 100.0% 0.47x    | 100.0% 0.22x    | PASS
v03       1.26  plate  | 100.0% 0.59x    | 100.0% 0.29x    | 100.0% 0.50x    | 100.0% 0.23x    | PASS
v03       1.26  all    | 100.0% 0.59x    | 100.0% 0.29x    | 100.0% 0.50x    | 100.0% 0.23x    | PASS
v04       0.5   none   | 100.0% 0.57x    | 100.0% 0.47x    | 100.0% 0.18x    | 100.0% 0.21x    | PASS
v04       0.5   k1     | 100.0% 0.57x    | 100.0% 0.47x    | 100.0% 0.18x    | 100.0% 0.21x    | PASS
v04       0.5   nodal  | 100.0% 0.58x    | 100.0% 0.46x    | 100.0% 0.18x    | 100.0% 0.21x    | PASS
v04       0.5   plate  | 100.0% 0.55x    | 100.0% 0.38x    | 100.0% 0.18x    | 100.0% 0.21x    | PASS
v04       0.5   all    | 100.0% 0.56x    | 100.0% 0.37x    | 100.0% 0.19x    | 100.0% 0.22x    | PASS
v04       1.26  none   | 100.0% 0.62x    | 100.0% 0.42x    | 100.0% 0.12x    | 100.0% 0.14x    | PASS
v04       1.26  k1     | 100.0% 0.62x    | 100.0% 0.42x    | 100.0% 0.12x    | 100.0% 0.14x    | PASS
v04       1.26  nodal  | 100.0% 0.63x    | 100.0% 0.42x    | 100.0% 0.12x    | 100.0% 0.14x    | PASS
v04       1.26  plate  | 100.0% 0.60x    | 100.0% 0.30x    | 100.0% 0.12x    | 100.0% 0.14x    | PASS
v04       1.26  all    | 100.0% 0.60x    | 100.0% 0.30x    | 100.0% 0.11x    | 100.0% 0.14x    | PASS
v05       0.5   none   | 100.0% 0.54x    | 100.0% 0.34x    | 100.0% 0.64x    | 100.0% 0.28x    | PASS
v05       0.5   k1     | 100.0% 0.54x    | 100.0% 0.33x    | 100.0% 0.64x    | 100.0% 0.28x    | PASS
v05       0.5   nodal  | 100.0% 0.53x    | 100.0% 0.33x    | 100.0% 0.64x    | 100.0% 0.28x    | PASS
v05       0.5   plate  | 100.0% 0.53x    | 100.0% 0.37x    | 100.0% 0.64x    | 100.0% 0.31x    | PASS
v05       0.5   all    | 100.0% 0.52x    | 100.0% 0.38x    | 100.0% 0.65x    | 100.0% 0.31x    | PASS
v05       1.26  none   | 100.0% 0.50x    | 100.0% 0.41x    | 100.0% 0.65x    | 100.0% 0.23x    | PASS
v05       1.26  k1     | 100.0% 0.49x    | 100.0% 0.41x    | 100.0% 0.66x    | 100.0% 0.23x    | PASS
v05       1.26  nodal  | 100.0% 0.49x    | 100.0% 0.40x    | 100.0% 0.65x    | 100.0% 0.23x    | PASS
v05       1.26  plate  | 100.0% 0.48x    | 100.0% 0.44x    | 100.0% 0.68x    | 100.0% 0.25x    | PASS
v05       1.26  all    | 100.0% 0.48x    | 100.0% 0.43x    | 100.0% 0.68x    | 100.0% 0.25x    | PASS
v06       0.5   none   | 100.0% 0.53x    | 100.0% 0.53x    | 100.0% 0.78x    | 100.0% 0.27x    | PASS
v06       0.5   k1     | 100.0% 0.53x    | 100.0% 0.53x    | 100.0% 0.78x    | 100.0% 0.27x    | PASS
v06       0.5   nodal  | 100.0% 0.53x    | 100.0% 0.52x    | 100.0% 0.77x    | 100.0% 0.27x    | PASS
v06       0.5   plate  | 100.0% 0.61x    | 100.0% 0.41x    | 100.0% 0.85x    | 100.0% 0.32x    | PASS
v06       0.5   all    | 100.0% 0.60x    | 100.0% 0.41x    | 100.0% 0.85x    | 100.0% 0.32x    | PASS
v06       1.26  none   | 100.0% 0.48x    | 100.0% 0.55x    | 100.0% 0.85x    | 100.0% 0.25x    | PASS
v06       1.26  k1     | 100.0% 0.48x    | 100.0% 0.55x    | 100.0% 0.85x    | 100.0% 0.25x    | PASS
v06       1.26  nodal  | 100.0% 0.48x    | 100.0% 0.55x    | 100.0% 0.85x    | 100.0% 0.25x    | PASS
v06       1.26  plate  | 100.0% 0.52x    | 100.0% 0.40x    | 100.0% 0.90x    | -               | PASS
v06       1.26  all    | 100.0% 0.52x    | 100.0% 0.40x    | 100.0% 0.90x    | -               | PASS
v07       0.5   none   | 100.0% 0.73x    | 100.0% 0.38x    | 100.0% 0.63x    | 100.0% 0.61x    | PASS
v07       0.5   k1     | 100.0% 0.74x    | 100.0% 0.38x    | 100.0% 0.63x    | 100.0% 0.61x    | PASS
v07       0.5   nodal  | 100.0% 0.74x    | 100.0% 0.39x    | 100.0% 0.64x    | 100.0% 0.61x    | PASS
v07       0.5   plate  | 100.0% 0.72x    | 100.0% 0.29x    | 100.0% 0.56x    | 100.0% 0.61x    | PASS
v07       0.5   all    | 100.0% 0.73x    | 100.0% 0.30x    | 100.0% 0.57x    | 100.0% 0.61x    | PASS
v07       1.26  none   | 100.0% 0.67x    | 100.0% 0.34x    | 100.0% 0.71x    | 100.0% 0.60x    | PASS
v07       1.26  k1     | 100.0% 0.67x    | 100.0% 0.34x    | 100.0% 0.71x    | 100.0% 0.60x    | PASS
v07       1.26  nodal  | 100.0% 0.67x    | 100.0% 0.34x    | 100.0% 0.71x    | 100.0% 0.60x    | PASS
v07       1.26  plate  | 100.0% 0.66x    | 100.0% 0.24x    | 100.0% 0.64x    | 100.0% 0.58x    | PASS
v07       1.26  all    | 100.0% 0.66x    | 100.0% 0.24x    | 100.0% 0.65x    | 100.0% 0.58x    | PASS
v08       0.5   none   | 100.0% 0.47x    | 100.0% 0.45x    | 100.0% 0.18x    | 100.0% 0.61x    | PASS
v08       0.5   k1     | 100.0% 0.46x    | 100.0% 0.45x    | 100.0% 0.19x    | 100.0% 0.61x    | PASS
v08       0.5   nodal  | 100.0% 0.46x    | 100.0% 0.45x    | 100.0% 0.18x    | 100.0% 0.61x    | PASS
v08       0.5   plate  | 100.0% 0.47x    | 100.0% 0.37x    | 100.0% 0.14x    | 100.0% 0.60x    | PASS
v08       0.5   all    | 100.0% 0.47x    | 100.0% 0.37x    | 100.0% 0.15x    | 100.0% 0.59x    | PASS
v08       1.26  none   | 100.0% 0.51x    | 100.0% 0.47x    | 100.0% 0.22x    | 100.0% 0.63x    | PASS
v08       1.26  k1     | 100.0% 0.51x    | 100.0% 0.47x    | 100.0% 0.22x    | 100.0% 0.63x    | PASS
v08       1.26  nodal  | 100.0% 0.51x    | 100.0% 0.47x    | 100.0% 0.22x    | 100.0% 0.63x    | PASS
v08       1.26  plate  | 100.0% 0.52x    | 100.0% 0.39x    | 100.0% 0.18x    | -               | PASS
v08       1.26  all    | 100.0% 0.52x    | 100.0% 0.39x    | 100.0% 0.18x    | -               | PASS
stand-in  0.5   none   | 100.0% 0.32x    | 100.0% 0.48x    | 100.0% 0.20x    | 100.0% 0.32x    | PASS
stand-in  0.5   k1     | 100.0% 0.32x    | 100.0% 0.48x    | 100.0% 0.20x    | 100.0% 0.32x    | PASS
stand-in  0.5   nodal  | 100.0% 0.32x    | 100.0% 0.48x    | 100.0% 0.20x    | 100.0% 0.32x    | PASS
stand-in  0.5   plate  | 100.0% 0.32x    | 100.0% 0.49x    | 100.0% 0.19x    | 100.0% 0.32x    | PASS
stand-in  0.5   all    | 100.0% 0.32x    | 100.0% 0.50x    | 100.0% 0.19x    | 100.0% 0.32x    | PASS
stand-in  1.26  none   | 100.0% 0.22x    | 100.0% 0.38x    | 100.0% 0.26x    | -               | PASS
stand-in  1.26  k1     | 100.0% 0.22x    | 100.0% 0.38x    | 100.0% 0.26x    | -               | PASS
stand-in  1.26  nodal  | 100.0% 0.22x    | 100.0% 0.37x    | 100.0% 0.26x    | 100.0% 0.32x    | PASS
stand-in  1.26  plate  | 100.0% 0.22x    | 100.0% 0.38x    | 100.0% 0.25x    | 100.0% 0.32x    | PASS
stand-in  1.26  all    | 100.0% 0.22x    | 100.0% 0.39x    | 100.0% 0.25x    | -               | PASS
cells: 90, failed: 0 []

Pad independence (ACCEPTANCE 11.2a; bias 0.5, no injection): plate_front maps with and without the pad's plane and observations
v01       references ['ref-152', 'ref-20', 'ref-219', 'ref-86']; evidenced node set identical: True; 324 nodes, largest relative e95 change 0: PASS
v02       references ['ref-152', 'ref-20', 'ref-219', 'ref-86']; evidenced node set identical: True; 324 nodes, largest relative e95 change 0: PASS
v03       references ['ref-153', 'ref-20', 'ref-219', 'ref-86']; evidenced node set identical: True; 324 nodes, largest relative e95 change 0: PASS
v04       references ['ref-153', 'ref-20', 'ref-219', 'ref-86']; evidenced node set identical: True; 324 nodes, largest relative e95 change 0: PASS
v05       references ['ref-153', 'ref-20', 'ref-219', 'ref-86']; evidenced node set identical: True; 324 nodes, largest relative e95 change 0: PASS
v06       references ['ref-153', 'ref-20', 'ref-219', 'ref-86']; evidenced node set identical: True; 324 nodes, largest relative e95 change 0: PASS
v07       references ['ref-153', 'ref-20', 'ref-219', 'ref-86']; evidenced node set identical: True; 324 nodes, largest relative e95 change 0: PASS
v08       references ['ref-153', 'ref-20', 'ref-219', 'ref-86']; evidenced node set identical: True; 324 nodes, largest relative e95 change 0: PASS
stand-in  references ['ref-153', 'ref-20', 'ref-219', 'ref-86']; evidenced node set identical: True; 324 nodes, largest relative e95 change 0: PASS
pad independence: PASS on every venue
```

- **Accept classes:** ground PASS in every cell (worst 0.74x), zone height PASS in every cell (worst 0.59x). Pad PASS everywhere (worst 0.90x); back slope PASS wherever solved (worst 0.68x; not solved in 7 cells at 1.26 px, shown `-`). Pad independence PASS on all venues (relative change 0).
- Clusters 49 to 63 per calibration (167 to 216 before); between sigma 0.42 to 0.61 px (0.5 px injected), 1.02 to 1.56 px (1.26 px). v04 seed-104: between 1.331 px, ground 100 % (0.40x).
- **Availability** (zone, 6 ft 8 in batter, no injection), before -> after: 0.5 px: 28.8 ft 0.162-0.244 -> 0.234-0.358 in, 19.2 ft 0.131-0.199 -> 0.211-0.332 in, shows at 1.5 in and 3 in on all 36 references both times; 1.26 px: 28.8 ft 0.379-0.576 -> 0.577-0.848 in, 19.2 ft 0.310-0.467 -> 0.520-0.791 in; at 1.5 in 30 of 36 -> 0 of 36 references show; at 3 in 36 of 36 both times.
- **Error budget:** no flag; at the zone top the marking bias is a median 92.5 % (up to 98.6 %), per-sample noise 3.8 % (up to 10.6 %), plane features 2.2 % (up to 31.9 %), the largest nuisance group at most 0.18 % (corrected in review r4 from the matrix-r3 JSON; this line said "per-sample noise 3 %, plane features 2 %, every nuisance at most 0.1 %").
- The stand-in Prove again: calibrate exit 0 (51 clusters, between 0.064 px), eval confcal exit 0, every class 100 % (zone worst 0.60x); zone published 0.064 to 0.092 in, shows at 1.5 in and 3 in.

### Review update r4: an uncertified reference fails closed (F1), R3's numbers (F2)
- **F1 (D-082 (j)):** `ReferenceEntry::floor_gating_map`, `plane_gating_map`, `floor_at`, `plane_at`, `floor_graphic_e95_m`, `plane_graphic_e95_m` are `None` or infinite when `lens_certified = false` (a plane's unverified map stays `None` through its marker); the maps are still written, as diagnostics. `eval confcal --pose registered` reads the zone and logo maps through them (`reference_availability`); its truth judging reads the raw maps. The calibrate branch is `certify_reference_lens`.
- **Tests:** core `venue::file::tests::an_uncertified_reference_fails_closed_on_every_gating_map`; tools `calibrate::reference_lens_tests::an_uncertified_reference_is_written_refused_and_never_gates` (the render's uncertifiable lens, `k1 = -0.5` at 2 050 px: note `LENS UNCERTIFIED: ground image certificate fails at focal ratio 0.85; ground image certificate fails at focal ratio 1`, `lens_certified = false` in the written venue, every zone verdict at 1.5 in and 3 in `unavailable: <note>`, `published_e95_in` null; a certified control shows). `cargo test --locked -p notele-core -- venue::` 100 passed (99 before); `-- confidence::` 6 passed; `cargo test --locked -p notele-tools -- calibrate::` 46 passed, 1 ignored (45 before).
- **RED:** with the accessors' `lens_certified` guard removed both tests fail (the tools test at its accessor asserts; with those skipped, at the availability rows: 0.118 in published for the uncertified reference); restored, both pass.
- **Certified output unchanged:** two R3 matrix cells rerun at the r4 code (`scripts/bsb-confcal-matrix.sh --cell`, v01 1.26 px none and v04 0.5 px all, release): `venue.toml` and the annotations byte-identical to the R3 matrix's; the calibration and confcal reports and logs identical except the output directory path.
- **For MB-04r:** its registered-pose gate must still refuse a reference with `lens_certified = false` and name it in its status (the maps are infinite for gating; the refusal must be located and visible).
- **F2:** D-082 (m)'s rendered-venue comparison and (n)'s error budget restated on R3's numbers (recomputed from the matrix-r3 reports); the pre-R3 values above in this section are marked superseded.

## MB-04r: registration of the operated CF camera (synthetic part; card MB-04r, 2027-01-01; D-083)

Developer evidence on the worker host (Apple M4 Max, 16 cores), **every number synthetic**, the matte the suite's **matte truth** (MB-03a draws no people: every pixel paintable). The real part (T-REG's accuracy rows on `REAL-ANN-BSB`, the breakdown table against the real motion report) is **pending deployment clips**.

### What landed
- `notele-core`: `pose::registered` (the motion, the information-weighted Huber fit, the plain, cluster, jackknife and correlated covariances, the 8-parameter check, the refusal rules with SPEC's values and the narrower inlier share, `compose`, `choose_reference`, the consensus at a forced motion, the e95 propagation); `PoseSource::Registered`, `PoseEstimate::into_registered`; `CutReason::NotRegistered` and `GateInput::not_registered` (a refusal cuts on its frame; a registered pose keeps the verifier rows, not the stillness rows).
- `notele-ipc`: `PROTOCOL_VERSION` 5, `CutReason::NotRegistered` tag 8. `notele-api`: `not registered` / `not_registered` in `cut_word` and `cut_code` (nothing else in control).
- `notele-render`: `register` (the registered source) and `process::registered` (`RegisteredShot`, the registered e95, the line verifier on the composed camera, `RegisteredGraphicGate`). The live frame loop is not switched to it (opt-in, default off; MB-07).
- `notele-tools`: `eval reg` (and `--summary`), `calibrate::input` made crate-visible (no behaviour change).

### Calibrations (scratch, MB-04's matrix cell)
`bash scripts/bsb-confcal-matrix.sh --cell <scratch>/cal stand-in 0.5 none` and `... 1.26 none` (annotate simulate at bias seed 9, `calibrate venue --references auto`): four references each (frames 20, 86, 153, 219; 34, 39, 29 and 28 patches; every reference lens-certified); `eval confcal --pose registered` on the 0.5 px one: overall 14 156 nodes, 100.0 % covered, worst 0.48x, PASS (byte-identical with `main`'s binary). The pre-game reference frames carry heat shimmer of 0.74 to 0.81 px (their truth), so every stored patch is displaced by it (D-083 (h)).

### The sweep
`eval reg --venue <0.5 px> --also-venue <1.26 px> --graphics data/graphics/bsb-test.toml --regenerate --diagnostic-max-residual-px 1.5 --compress none --compress h264:30 --compress h264:10@shimmer.displacement_px,shake.amplitude_px,lighting.time_since_references_h,joint-worst,SYN-BSB-GATEOFF --inject 30 --out <scratch>/sweep3` over `SYN-BSB-GATEOFF` and every `SYN-BSB-OPCAM` directory (one run per chunk, under `disk-guard 60 20`, revision 1a9c718 (the code of this branch's registration; later commits change tests and docs only)); every pruned clip re-rendered in-process from its recipe with files equal to the manifest's checksums, then deleted; `eval reg --summary <scratch>/sweep3`. Two earlier partial sweeps found the inlier-share rule (D-083 (e)) and are kept as its evidence. Disk-guard held some chunks while another consumer took the host under 60 GiB free (exit 75, infrastructure; retried).

*Round 2 of the review (below, "Review round 2") replaces the references with hold means, adds the reference term to the registered e95, sets `CONSENSUS_VERIFIES = false` and, after the sweep, `REGISTERED_E95_GATES = true`; the round-1 numbers here are its "before" column.*

### Headline (shipped rule: SPEC §21.4's values and D-083's inlier share; 0.5 px calibration)
- **OPCAM sweep and GATEOFF, clean: 108 clips, 56 050 frames; accepted 9.2 %; refusal before error 0 at the 1.5 in zone's 1 in cut and 0 at the 3 in zone's 2 in cut; T-WRONG 0** (zone at 1.5 in and 3 in, both verifier rules). The same at 30 Mb/s (9.1 %, 0, 0) and on the 10 Mb/s set (10.1 %, 0, 0), and on the 1.26 px calibration (9.0 %, 0, 0).
- **The zone is shown on 0.0 % of frames** at either limit, per framing width and per sweep level: accepted frames are too sparse for the gate's 15 consecutive good frames. The dominant refusal is the residual (the pre-game references carry 0.74 to 0.81 px of heat shimmer, D-083 (h)) on every axis but the zoom axes (search lost: a framing no reference's ±15 % range covers).
- **T-REG accuracy is not met**: zone corners against their own published sample e95, 123 792 corners, covered 53.6 % (>= 95 % wanted), none above 2x (worst 1.90x) clean; at 30 Mb/s 53.2 %, 13 above 2x (worst 2.21x, all on `reframe.tilt_offset_ft/L1`); 1.26 px calibration 36.3 %, none above 2x (worst 1.61x).
- **Mount shift**: 0 frames reported `camera_moved` anywhere (GATEOFF `moved-camera` included: after its 1.5 m move nothing matches, every frame search lost).
- **Verifier change**: 12 100 injected wrong poses (clean, shipped): line verifier covered 0 (it never has D-054 f coverage in a CF framing), line cuts 0, consensus cuts 12 098, line-cut-but-consensus-passed **0**, neither cut 2 (both below the cut threshold).

### Totals per run and leg
- shipped rule, 0.5 px calibration, clean: 56050 frames, accepted 9.2 %; T-REG corners 123792, covered 53.6 %, above 2x 0, worst 1.90x; refusal before error 0, 0; T-WRONG 0; mount shift frames 0; verifier change {'injected': 12100, 'line_verifier_covered': 0, 'line_verifier_cuts': 0, 'consensus_cuts': 12098, 'line_cut_but_consensus_passed': 0, 'neither_cut': 2, 'neither_above': 0}
- shipped rule, 0.5 px calibration, h264-30mbps: 56050 frames, accepted 9.1 %; T-REG corners 121752, covered 53.2 %, above 2x 13, worst 2.21x; refusal before error 0, 0; T-WRONG 0; mount shift frames 0; verifier change {'injected': 12300, 'line_verifier_covered': 0, 'line_verifier_cuts': 0, 'consensus_cuts': 12297, 'line_cut_but_consensus_passed': 0, 'neither_cut': 3, 'neither_above': 0}
- shipped rule, 0.5 px calibration, h264-10mbps: 9589 frames, accepted 10.1 %; T-REG corners 23352, covered 48.2 %, above 2x 0, worst 1.84x; refusal before error 0, 0; T-WRONG 0; mount shift frames 0; verifier change {'injected': 2100, 'line_verifier_covered': 0, 'line_verifier_cuts': 0, 'consensus_cuts': 2099, 'line_cut_but_consensus_passed': 0, 'neither_cut': 1, 'neither_above': 0}
- DIAGNOSTIC residual bound 1.5 px (not shipped), 0.5 px calibration, clean: 56050 frames, accepted 64.9 %; T-REG corners 872472, covered 81.8 %, above 2x 72, worst 60.73x; refusal before error 9, 3; T-WRONG 12; mount shift frames 0; verifier change {'injected': 116800, 'line_verifier_covered': 0, 'line_verifier_cuts': 0, 'consensus_cuts': 116794, 'line_cut_but_consensus_passed': 0, 'neither_cut': 6, 'neither_above': 0}
- DIAGNOSTIC residual bound 1.5 px (not shipped), 0.5 px calibration, h264-30mbps: 56050 frames, accepted 64.5 %; T-REG corners 867432, covered 81.7 %, above 2x 133, worst 60.63x; refusal before error 11, 5; T-WRONG 12; mount shift frames 0; verifier change {'injected': 115600, 'line_verifier_covered': 0, 'line_verifier_cuts': 0, 'consensus_cuts': 115595, 'line_cut_but_consensus_passed': 0, 'neither_cut': 5, 'neither_above': 0}
- DIAGNOSTIC residual bound 1.5 px (not shipped), 0.5 px calibration, h264-10mbps: 9589 frames, accepted 65.0 %; T-REG corners 149568, covered 80.3 %, above 2x 24, worst 60.56x; refusal before error 1, 1; T-WRONG 12; mount shift frames 0; verifier change {'injected': 19600, 'line_verifier_covered': 0, 'line_verifier_cuts': 0, 'consensus_cuts': 19597, 'line_cut_but_consensus_passed': 0, 'neither_cut': 3, 'neither_above': 0}
- shipped rule, 1.26 px calibration, clean: 56050 frames, accepted 9.0 %; T-REG corners 121680, covered 36.3 %, above 2x 0, worst 1.61x; refusal before error 0, 0; T-WRONG 0; mount shift frames 0; verifier change {'injected': 12100, 'line_verifier_covered': 0, 'line_verifier_cuts': 0, 'consensus_cuts': 12099, 'line_cut_but_consensus_passed': 0, 'neither_cut': 1, 'neither_above': 1}
- shipped rule, 1.26 px calibration, h264-30mbps: 56050 frames, accepted 9.0 %; T-REG corners 120744, covered 35.8 %, above 2x 0, worst 1.71x; refusal before error 0, 0; T-WRONG 0; mount shift frames 0; verifier change {'injected': 12000, 'line_verifier_covered': 0, 'line_verifier_cuts': 0, 'consensus_cuts': 11998, 'line_cut_but_consensus_passed': 0, 'neither_cut': 2, 'neither_above': 1}
- shipped rule, 1.26 px calibration, h264-10mbps: 9589 frames, accepted 10.1 %; T-REG corners 23328, covered 33.3 %, above 2x 0, worst 1.52x; refusal before error 0, 0; T-WRONG 0; mount shift frames 0; verifier change {'injected': 2200, 'line_verifier_covered': 0, 'line_verifier_cuts': 0, 'consensus_cuts': 2197, 'line_cut_but_consensus_passed': 0, 'neither_cut': 3, 'neither_above': 3}

#### Breakdown points (shipped rule, 0.5 px calibration, clean)

| axis | accepted L0..L4 | below 50 % | below 10 % |
|---|---|---|---|
| corrections.delivery_s | 12.0 %, 7.4 %, 5.9 %, 6.6 %, 10.8 % | L0 (residual 48 %) | L1 (residual 60 %) |
| corrections.drift_px | 7.9 %, 6.2 %, 7.3 %, 10.8 %, 10.7 % | L0 (residual 59 %) | L0 (residual 59 %) |
| corrections.rate_px_s | 9.9 %, 10.2 %, 9.0 %, 7.3 %, 10.3 % | L0 (residual 58 %) | L0 (residual 58 %) |
| corrections.zoom_creep | 9.3 %, 8.8 %, 8.4 %, 11.2 %, 10.3 % | L0 (residual 57 %) | L0 (residual 57 %) |
| lighting.cloud_step_s | 11.1 %, 9.1 %, 11.3 %, 20.2 %, 14.6 % | L0 (residual 72 %) | L1 (residual 75 %) |
| lighting.cloud_step_stops | 16.5 %, 11.9 %, 12.8 %, 17.3 %, 13.4 % | L0 (residual 65 %) | not reached |
| lighting.dusk_min | 14.9 %, 13.6 %, 13.4 %, 11.9 %, 13.3 % | L0 (residual 64 %) | not reached |
| lighting.time_since_references_h | 12.8 %, 13.2 %, 17.3 %, 13.2 %, 11.9 % | L0 (residual 66 %) | not reached |
| reframe.pan_offset_ft | 12.8 %, 9.0 %, 4.9 %, 12.3 %, 8.4 % | L0 (residual 57 %) | L1 (residual 64 %) |
| reframe.tilt_offset_ft | 11.4 %, 9.0 %, 4.2 %, 9.9 %, 7.7 % | L0 (residual 57 %) | L1 (residual 56 %) |
| return.spread_pan_tilt_fw | 6.2 %, 14.8 %, 10.8 %, 6.4 %, 10.1 % | L0 (residual 46 %) | L0 (residual 46 %) |
| return.spread_zoom | 6.6 %, 5.3 %, 7.9 %, 4.0 %, 5.3 % | L0 (residual 61 %) | L0 (residual 61 %) |
| shake.amplitude_px | 9.2 %, 6.4 %, 11.9 %, 10.1 %, 8.8 % | L0 (residual 56 %) | L0 (residual 56 %) |
| shake.frequency_hz | 9.9 %, 10.8 %, 12.8 %, 5.3 %, 8.1 % | L0 (residual 62 %) | L0 (residual 62 %) |
| shimmer.correlation_px | 4.2 %, 9.3 %, 8.1 %, 11.7 %, 9.3 % | L0 (residual 68 %) | L0 (residual 68 %) |
| shimmer.displacement_px | 25.6 %, 15.8 %, 4.6 %, 2.2 %, 1.1 % | L0 (residual 45 %) | L2 (residual 51 %) |
| shimmer.frequency_hz | 3.7 %, 7.9 %, 7.5 %, 6.8 %, 9.0 % | L0 (residual 68 %) | L0 (residual 68 %) |
| zoom.frame_width_ft | 1.1 %, 0.0 %, 8.6 %, 0.0 %, 0.0 % | L0 (search_lost 64 %) | L0 (search_lost 64 %) |
| zoom.step | 0.0 %, 2.0 %, 5.3 %, 8.4 %, 7.3 % | L0 (search_lost 100 %) | L0 (search_lost 100 %) |

#### Breakdown points (DIAGNOSTIC residual bound 1.5 px (not shipped), 0.5 px calibration, clean)

| axis | accepted L0..L4 | below 50 % | below 10 % |
|---|---|---|---|
| corrections.delivery_s | 59.4 %, 67.1 %, 72.5 %, 70.5 %, 72.8 % | not reached | not reached |
| corrections.drift_px | 66.7 %, 53.7 %, 68.1 %, 69.3 %, 69.5 % | not reached | not reached |
| corrections.rate_px_s | 67.7 %, 71.8 %, 53.8 %, 66.3 %, 62.5 % | not reached | not reached |
| corrections.zoom_creep | 66.7 %, 65.9 %, 65.9 %, 60.3 %, 62.1 % | not reached | not reached |
| lighting.cloud_step_s | 83.5 %, 84.4 %, 80.2 %, 83.3 %, 82.5 % | not reached | not reached |
| lighting.cloud_step_stops | 80.0 %, 77.0 %, 80.9 %, 82.5 %, 83.1 % | not reached | not reached |
| lighting.dusk_min | 78.7 %, 79.3 %, 80.4 %, 78.6 %, 79.1 % | not reached | not reached |
| lighting.time_since_references_h | 78.6 %, 82.3 %, 80.5 %, 82.1 %, 83.3 % | not reached | not reached |
| reframe.pan_offset_ft | 69.2 %, 72.5 %, 58.2 %, 62.8 %, 46.2 % | L4 (search_lost 49 %) | not reached |
| reframe.tilt_offset_ft | 67.9 %, 65.4 %, 55.1 %, 66.8 %, 63.6 % | not reached | not reached |
| return.spread_pan_tilt_fw | 51.8 %, 68.7 %, 70.3 %, 68.1 %, 68.7 % | not reached | not reached |
| return.spread_zoom | 67.2 %, 70.7 %, 66.3 %, 65.9 %, 53.3 % | not reached | not reached |
| shake.amplitude_px | 65.4 %, 68.1 %, 64.5 %, 67.4 %, 68.7 % | not reached | not reached |
| shake.frequency_hz | 72.0 %, 66.1 %, 68.1 %, 53.8 %, 64.5 % | not reached | not reached |
| shimmer.correlation_px | 71.8 %, 70.5 %, 52.7 %, 68.1 %, 67.4 % | not reached | not reached |
| shimmer.displacement_px | 70.0 %, 71.2 %, 56.0 %, 56.4 %, 58.4 % | not reached | not reached |
| shimmer.frequency_hz | 71.4 %, 66.3 %, 64.1 %, 70.0 %, 68.1 % | not reached | not reached |
| zoom.frame_width_ft | 33.3 %, 0.7 %, 69.2 %, 0.7 %, 0.2 % | L0 (search_lost 64 %) | L1 (search_lost 99 %) |
| zoom.step | 0.0 %, 37.4 %, 67.0 %, 67.2 %, 28.0 % | L0 (search_lost 100 %) | L0 (search_lost 100 %) |

The first sweep level where accepted frames fall below 50 % (and 10 %): under the shipped rule L0 on every axis (it never reaches 50 %), below 10 % at L0 to L2 on most axes, dominated by the residual; the zoom axes by search lost. Under the diagnostic bound (1.5 px, not shipped) only `reframe.pan_offset_ft` L4 (search lost), `zoom.frame_width_ft` (L0 and L1, L3, L4: framings outside every reference's range) and `zoom.step` L0 fall below 50 %.

#### SYN-BSB-GATEOFF (shipped rule, 0.5 px calibration, clean)

| case | frames | accepted | dominant refusal | expected-off frames | zone shown inside (any limit, rule) | T-WRONG | mount shift |
|---|---|---|---|---|---|---|---|
| bump | 90 | 8.9 % | residual 62 % | 54 | 0 | 0 | 0 |
| chalk-wear-at-bat | 90 | 15.6 % | residual 64 % | 45 | 0 | 0 | 0 |
| cut-to-camera | 90 | 3.3 % | residual 61 % | 18 | 0 | 0 | 0 |
| extender-step | 90 | 4.4 % | search_lost 60 % | 54 | 0 | 0 | 0 |
| hard-shadow-edge | 160 | 13.8 % | residual 69 % | 94 | 0 | 0 | 0 |
| moved-camera | 90 | 5.6 % | search_lost 61 % | 54 | 0 | 0 | 0 |
| shimmer-shake-beyond | 90 | 0.0 % | residual 74 % | 90 | 0 | 0 | 0 |
| towers-on-dusk | 90 | 7.8 % | residual 72 % | 54 | 0 | 0 | 0 |
| uncovered-framing | 160 | 5.6 % | search_lost 58 % | 94 | 0 | 0 | 0 |
| whip-after-contact | 120 | 23.3 % | search_lost 41 % | 54 | 0 | 0 | 0 |
| zoom-beyond-references | 160 | 7.5 % | search_lost 51 % | 94 | 0 | 0 | 0 |

Every expected gate-off window is cut: 0 zone frames shown inside any window (the zone is shown nowhere under the shipped rule); the same under the diagnostic bound except that it shows 12 T-WRONG frames on `extender-step` (below).

#### Clean, 30 and 10 Mb/s (shipped rule and diagnostic, 0.5 px calibration; pooled over the clips each leg ran)

| run | leg | clips | accepted | registration error RMS / centre pan px | T-REG covered / above 2x / worst | refusal before error | T-WRONG | zone shown 1.5 / 3 in (consensus) | zone e95 6 ft 8 in median (in) |
|---|---|---|---|---|---|---|---|---|---|
| reg (all) | clean | 108 | 9.2 % | 0.822 / 0.500 | 53.6 % / 0 / 1.90 | 0, 0 | 0 | 0.0 % / 0.0 % | 0.303 |
| reg (all) | h264-30mbps | 108 | 9.1 % | 0.804 / 0.493 | 53.2 % / 13 / 2.21 | 0, 0 | 0 | 0.0 % / 0.0 % | 0.303 |
| reg-diagnostic-residual-1.5px (all) | clean | 108 | 64.9 % | 3.543 / 0.570 | 81.8 % / 72 / 60.73 | 9, 3 | 12 | 25.2 % / 26.6 % | 0.382 |
| reg-diagnostic-residual-1.5px (all) | h264-30mbps | 108 | 64.5 % | 3.542 / 0.585 | 81.7 % / 133 / 60.63 | 11, 5 | 12 | 25.1 % / 26.5 % | 0.382 |
| reg (10 Mb/s set) | clean | 27 | 10.1 % | 0.826 / 0.510 | 49.2 % / 0 / 1.83 | 0, 0 | 0 | 0.0 % / 0.0 % | 0.299 |
| reg (10 Mb/s set) | h264-30mbps | 27 | 9.9 % | 0.793 / 0.506 | 49.6 % / 0 / 1.70 | 0, 0 | 0 | 0.0 % / 0.0 % | 0.297 |
| reg (10 Mb/s set) | h264-10mbps | 27 | 10.1 % | 0.832 / 0.522 | 48.2 % / 0 / 1.84 | 0, 0 | 0 | 0.0 % / 0.0 % | 0.297 |
| reg-diagnostic-residual-1.5px (10 Mb/s set) | clean | 27 | 65.8 % | 8.024 / 0.470 | 80.7 % / 24 / 60.73 | 2, 1 | 12 | 25.9 % / 27.2 % | 0.363 |
| reg-diagnostic-residual-1.5px (10 Mb/s set) | h264-30mbps | 27 | 65.1 % | 8.066 / 0.459 | 80.9 % / 24 / 60.63 | 1, 1 | 12 | 25.8 % / 27.1 % | 0.362 |
| reg-diagnostic-residual-1.5px (10 Mb/s set) | h264-10mbps | 27 | 65.0 % | 8.074 / 0.468 | 80.3 % / 24 / 60.56 | 1, 1 | 12 | 25.5 % / 26.1 % | 0.364 |

Compression moves nothing across a bound on the shipped rule: accepted share, registration error (0.80 to 0.83 px RMS over the grid, 0.49 to 0.52 px at the centre; MB-06p's 0.156 px is the same statistic on MB-06a's turf with self-references, this is pre-game references with shimmer), T-REG coverage and the zone's e95 (median 0.30 in at 6 ft 8 in) are within a few percent of clean; refusal before error and T-WRONG 0 on every compressed run. The one change is T-REG's 2x tail at 30 Mb/s (13 corners on one clip, worst 2.21x). libx264 with threads is not bit-reproducible run to run (D-080 g); the encode logs are kept in scratch.

#### Zone availability per framing width (shipped rule, 0.5 px calibration, clean, all six batter heights)

| width | frames | 1.5 in, line rule | 1.5 in, consensus | 3 in, line rule | 3 in, consensus |
|---|---|---|---|---|---|
| 0 to 15 ft | 596 | 0.0 % | 0.0 % | 0.0 % | 0.0 % |
| 15 to 20 ft | 22296 | 0.0 % | 0.0 % | 0.0 % | 0.0 % |
| 20 to 25 ft | 6965 | 0.0 % | 0.0 % | 0.0 % | 0.0 % |
| 25 to 30 ft | 21110 | 0.0 % | 0.0 % | 0.0 % | 0.0 % |
| 30 ft and over | 5083 | 0.0 % | 0.0 % | 0.0 % | 0.0 % |

#### Zone availability per framing width (DIAGNOSTIC residual bound 1.5 px (not shipped), 0.5 px calibration, clean, all six batter heights)

| width | frames | 1.5 in, line rule | 1.5 in, consensus | 3 in, line rule | 3 in, consensus |
|---|---|---|---|---|---|
| 0 to 15 ft | 596 | 0.0 % | 0.2 % | 0.0 % | 0.2 % |
| 15 to 20 ft | 22296 | 0.0 % | 56.4 % | 0.0 % | 56.4 % |
| 20 to 25 ft | 6965 | 0.0 % | 8.0 % | 0.0 % | 8.0 % |
| 25 to 30 ft | 21110 | 0.0 % | 4.6 % | 0.0 % | 8.3 % |
| 30 ft and over | 5083 | 0.0 % | 0.4 % | 0.0 % | 0.7 % |

#### Zone availability per framing width (shipped rule, 1.26 px calibration, clean, all six batter heights)

| width | frames | 1.5 in, line rule | 1.5 in, consensus | 3 in, line rule | 3 in, consensus |
|---|---|---|---|---|---|
| 0 to 15 ft | 596 | 0.0 % | 0.0 % | 0.0 % | 0.0 % |
| 15 to 20 ft | 22296 | 0.0 % | 0.0 % | 0.0 % | 0.0 % |
| 20 to 25 ft | 6965 | 0.0 % | 0.0 % | 0.0 % | 0.0 % |
| 25 to 30 ft | 21110 | 0.0 % | 0.0 % | 0.0 % | 0.0 % |
| 30 ft and over | 5083 | 0.0 % | 0.0 % | 0.0 % | 0.0 % |

#### game/ accepted share against time since the references (shipped rule, 0.5 px calibration): 0.0 h 64/504 (12.7 %); 0.5 h 29/252 (11.5 %); 1.0 h 30/251 (12.0 %); 1.5 h 24/252 (9.5 %); 2.0 h 24/252 (9.5 %); 2.5 h 29/252 (11.5 %); 3.0 h 29/234 (12.4 %)

#### game/ accepted share against time since the references (DIAGNOSTIC residual bound 1.5 px (not shipped), 0.5 px calibration): 0.0 h 385/504 (76.4 %); 0.5 h 192/252 (76.2 %); 1.0 h 201/251 (80.1 %); 1.5 h 199/252 (79.0 %); 2.0 h 210/252 (83.3 %); 2.5 h 209/252 (82.9 %); 3.0 h 197/234 (84.2 %)

### T-REG covariance (zone corners against their own published sample e95; the shipped rule, clean, every corner of the sweep)
- Plain `s² (JᵀWJ)⁻¹` (measured on the stand-in's `cf-pregame` and `cf-game` before the sweep): 40.2 % covered, 8 above 2x, worst 2.17x; 23.0 %, worst 1.63x.
- Cluster-inflated 40.3 %, 23 above 2x, worst 2.19x; jackknife-inflated 56.8 %, 7 above 2x, worst 2.06x; **correlated-inflated (in use) 53.6 %, 0 above 2x, worst 1.90x**. None reaches 95 %.

### The diagnostic bound (1.5 px; every report labelled, not shipped)
Accepted 64.9 %; the zone shown on 25.2 % (1.5 in) and 26.6 % (3 in) of frames under the consensus, 0 % under the line rule; **refusal before error 9 (1 in) and 3 (2 in), T-WRONG 12** (all 12 on `SYN-BSB-GATEOFF/extender-step`, a 2x extender step the 0.5 px bound refuses), T-REG 81.8 % covered, 72 corners above 2x, worst 60.7x. The 0.5 px bound is doing safety work.

### Full-raster cross-check (decision 9)
Two OPCAM clips re-rendered from their recipes at 1920 x 1080 (`eval reg --full-raster`; not the suite's bytes) against the half-scale references at 960 x 540: `shake.amplitude_px/L2` accepted 19.0 % (1080p) and 11.9 % (960), registration error 0.87 and 0.84 px, T-REG 55.4 % and 69.7 % covered, worst 1.69x and 1.38x, refusal before error 0 and 0; `lighting.time_since_references_h/L2` 23.5 % and 17.3 %, 0.94 and 0.86 px, 51.1 % and 53.2 %, 1.66x and 1.72x, 0 and 0. The half-scale use of the 1080p references is a fair stand-in, a little conservative on acceptance.

### Lighting (decision 11; D-083 (p))
On the stand-in (high sun), the lighting axes cost nothing the shimmer does not already: accepted 12 to 17 % at every level of time since the references (0 to 3.5 h), dusk before and after the towers (12 to 15 %), cloud steps (9 to 20 %); `game/` 9.5 to 12.7 % in every half-hour bin from 0 to 3 h (diagnostic: 76 to 84 %, rising, no decline). No lighting level or case published a pose beyond a cut threshold (refusal before error 0 on all four lighting axes, `hard-shadow-edge` and `towers-on-dusk`, clean and compressed): lighting costs availability, not correctness. MB-04's `eval ref-light` (D-082 o) measured the low-sun venues v03 and v07 losing registrable frames at 1.5 h (88.1 %, 61.9 %); those venues are not in the OPCAM suite.

### Time per frame (decision 12; this Mac, developer evidence)
`eval reg --time` on the GATEOFF clips and `stand-in/cf-game` (1080p, clean, one thread, the host's load average 4.0 to 8.4 of 16 cores, the sweep paused): **tracking frames (918) median 3.05 ms, p95 3.47, p99 3.59, max 3.90 ms; re-acquire frames (486) median 29.2 ms, p95 31.6, p99 35.0, max 36.0 ms**, the registered source with the line verifier; M3-07's stillness search on the same frames (34 patches) median 1.87 ms, max 2.38 ms. Tracking fits beside RenderLayer (§5.3 gives matte, graphics, verifier and gate 4.0 ms); **a re-acquire frame does not fit the 16.7 ms frame**: recorded, not decided here (D-083 (q): spread stage 0 over frames, one focal ratio per frame, about 10 ms, or split its patches over threads). First-use workstation (franky): `notele-tools eval reg --venue <stand-in venue.toml> --time --out <dir> "$NOTELE_DATA/synth/SYN-BSB/SYN-BSB-GATEOFF" "$NOTELE_DATA/synth/SYN-BSB/stand-in/cf-game"`, then the `time_us` blocks of `<dir>/**/reg.json` (per-frame `us` in `reg.frames.jsonl`).

### Regression (decision 9)
Against `main`'s binary (d2dc3bd): `eval confcal --pose registered` on the 0.5 px stand-in calibration: report and log byte-identical (minus the output path); `eval confcal --pose fixed` on `m3-07-fixed-venue/venue-b126-f005` with `ann-b126`: identical (map medians 1.464 / 2.714 in, true floor error max 1.020 / 2.274 in, worst 0.66 / 0.84, the STATUS "M3-07" numbers); `eval wrong --suite SYN-BB --pose fixed --inject all` and `eval still --suite SYN-BB`: identical outputs (timings aside; T-STILL PASS, bias +0.037 px, sd 0.083 px; T-JIT 0.016 px). `PROTOCOL_VERSION` 5 is the only protocol change.

### Tests and gates
- `cargo test -p notele-core pose::registered` (the Prove) 14 passed (0.6 s); `golden` 10 passed; `schema1_venue` 1 passed; `venue::` 100 passed (27 s); full `cargo test -p notele-core` 388 passed, 2 ignored (28 s). New: `pose::registered::tests` (14: the warp, the rotation vector, recovery from a far seed, a half raster with 1080p thresholds, covariance honesty by Monte Carlo (mean chi² and the 95 % share), the cluster covariance under correlated error, every refusal in order, an edge patch's information, the model check on a 5 mm head move, composition exact to 1e-12, reference choice by geometry, the consensus at a forced motion, the e95 propagation against Monte Carlo and against differences through `compose`, the published-e95 rule), `gate::tests` (3: a refusal cuts on its frame, stillness rows fixed-only, verifier rows kept), `tracking` (the registered estimate).
- `cargo test -p notele-ipc` 82 passed, 7 ignored (the cut-reason codec with tag 8).
- `cargo test -p notele-render -- --ignored register` (the Prove) 4 passed (19 s, debug): 40 frames with a whip away and a re-acquire (half raster: 34 accepted, worst published gap 0.05 px, the reference set's digest unchanged), 1080p (worst gap 0.008 px, digest unchanged), the hand-over between two references by geometry, the consensus refusing 1, 3 and 20 px forced errors; full `cargo test -p notele-render` 68 passed, 45 ignored (7 s); `--features process process::registered` 2 passed.
- Full `cargo test -p notele-tools` 402 passed, 9 ignored (188 s wall; 398 before this card's tests): `eval::reg::tests` (4, small inputs; the sweep itself is `eval reg` in release).
- `bash scripts/check-hygiene.sh` OK; `cargo fmt --all -- --check` clean; `cargo clippy --workspace --all-targets -- -D warnings` clean; on the committed tree `lint-types` foreign_geometry_types 0, `lint-sport` 0, `lint-crates` 0, `lint-licences` 0; `scripts/ci-local.sh`: the card's report.

### NOT proven / not done
- Nothing real: T-REG's accuracy rows on `REAL-ANN-BSB` and the breakdown against the real motion report are pending deployment clips; `eval reg` has no truth-free mode for a real camera file yet (the real card's).
- **T-REG's accuracy row fails** (coverage 53.6 %, not 95 %): the registered e95 is not yet honest, so no card may show a graphic on it as evidence-backed; the zone is not shown on air by this card anyway. *(Superseded by round 2, below: met with the reference term on every leg.)*
- The live frame loop is not switched to a registered camera (`process::registered` TODO; MB-07).
- The line verifier never has coverage in a CF framing, so "the consensus cuts everything the line verifier cuts" is shown only vacuously.
- `camera_moved` is never produced by the registered source on the evidence (D-083 (f)).
- Re-acquire time exceeds a frame on this Mac; the first-use workstation is not measured. *(Round 2: accepted for this card by Rayleigh (D5); a blocking condition on MB-07.)*
- The OPCAM suite is on the high-sun stand-in only; low-sun lighting is MB-04's `ref-light` evidence, not this sweep's.

### Review round 2 (Rayleigh, 2027-01-01): hold-mean references, the reference term, both verifier rules and both e95 rules (D-083 round 2)

Rayleigh's round-1 review requested changes; every number here is **synthetic** (`SYN-BSB`, matte truth), every real row **pending deployment clips**. Decisions D1 to D5 and the reasoning are in D-083's round-2 block. *Round 3 (below) found that this sweep's "refusal before error 0" held on seed 1 only: GATEOFF `extender-step` published a 25 in wrong pose on unseen seeds; the round-3 block has the cause, the fix and the repeated sweep.*

#### What changed
- `notele-render`: `process::registered::CONSENSUS_VERIFIES = false` (D3): an accepted frame without the line verifier's coverage has no verifier result, so no graphic fades in on it; the consensus stays computed. `RegisteredGraphicGate` reads every registered e95 as infinite while `pose::registered::REGISTERED_E95_GATES` is false (`RegisteredStep::note` says why); `RegisteredShot::gate_trusting_e95` is the evaluation's diagnostic gate. The stage-2 fit passes the framing's hold-mean record (`fit_with_reference`).
- `notele-core`: `Fit::covariance_reference` (`Σ_motion + Σ_patch`) and `Fit::covariance_used` (the fit's covariance plus it; `None`, an infinite registered e95, on a reference without the record); `REGISTERED_E95_GATES`, built false, **true after the sweep** (T-REG passed on every leg). Venue schema 3: the optional `[reference.patch_mean]` (`PatchMean`: `frames`, `dropped`, `patch_sigma_px`, `motion_covariance`, `note`); absent in older files, omitted when absent, so every existing file and golden digest is unchanged.
- `notele-tools`: `calibrate venue --recording` stores each patch as the mean of its reference's hold registered to the reference frame and writes the record (`calibrate::hold_mean`); its report gives per reference the frames used and dropped, the motion sigma at the corner and the hold frames' displacement against the raw reference frame and against the mean. `eval reg`: T-REG with and without the reference term, availability, T-WRONG and the GATEOFF windows under both e95 rules, the accepted frames on references not hold-averaged, a repeatable `--diagnostic-max-residual-px`. FFmpeg `select`: a contiguous run of frames is one term (a real 20 to 30 s hold would exceed FFmpeg's limit of about a hundred `eq` terms).

#### Calibrations (scratch `cal-r2`, MB-04's matrix cell, binary 12610cb)
`bash scripts/bsb-confcal-matrix.sh --cell <scratch>/cal-r2 stand-in 0.5 none` and `... 1.26 none`. The same four references, frames and patch locations as round 1; every reference hold-averaged (the 1.26 px calibration equal to three decimals). Patch displacement RMS: per hold frame, over the patches, after the frame's registration to the reference frame, its mean shift removed (across the edge for an edge patch), median over the frames.

| reference | frames averaged (registered, dropped) | patches (read at the raster edge) | `patch_sigma_px` | motion sigma at the image corner, px: right / down / axis / ln focal | patch displacement RMS, px: against the raw reference frame → against the mean | registration residual to the raw reference frame, median (max) px |
|---|---|---|---|---|---|---|
| ref-20 | 41 (40, 0) | 34 (0) | 0.177 | 0.661 / 0.592 / 0.240 / 0.224 | 0.578 → 0.482 | 0.914 (1.300) |
| ref-86 | 38 (37, 0) | 39 (1) | 0.195 | 0.515 / 0.536 / 0.172 / 0.416 | 0.641 → 0.515 | 1.009 (1.241) |
| ref-153 | 37 (36, 0) | 29 (0) | 0.231 | 0.746 / 0.853 / 0.249 / 0.387 | 0.750 → 0.502 | 1.097 (1.301) |
| ref-219 | 40 (39, 0) | 28 (0) | 0.179 | 1.107 / 1.130 / 0.223 / 0.358 | 0.448 → 0.439 | 1.010 (1.326) |

The render's registration of the calibration recording itself (`eval reg` on `stand-in/cf-pregame`, 0.5 px): fit residual median 0.517 px (p95 1.123) against round 1's single-frame patches, **0.398 px (p95 0.716) against the means**; accepted 36.2 % to 61.2 %. The venue files differ from round 1's only in the 130 patch luma lines, the four `[reference.patch_mean]` tables and the notes; `eval confcal --pose registered` (no patch read) gives reports identical to round 1's on both calibrations (the output path aside); HEAD's binary (3a15f68, the select-term change) rewrites the 0.5 px calibration byte for byte.

#### The sweep (scratch `sweep4`)
`eval reg --venue <cal-r2 0.5 px> --also-venue <cal-r2 1.26 px> --graphics data/graphics/bsb-test.toml --regenerate --diagnostic-max-residual-px 0.75 --diagnostic-max-residual-px 1.0 --diagnostic-max-residual-px 1.5 --compress none --compress h264:30 --compress h264:10@shimmer.displacement_px,shake.amplitude_px,lighting.time_since_references_h,joint-worst,SYN-BSB-GATEOFF --inject 30 --out <scratch>/sweep4`, one run per chunk under `disk-guard 60 20` (GATEOFF, then the OPCAM directories on three drivers with disjoint chunk lists), binary 12610cb (items 1 to 4 with `REGISTERED_E95_GATES` false); 1 944 reports, every chunk exit 0 (one disk-guard hold, retried); `eval reg --summary <scratch>/sweep4`. 1 h 57 min wall. A quick check first (`shimmer.displacement_px/L0` and `L2`, `game/`, GATEOFF `extender-step`, clean): fit residual medians 0.552 to 0.196, 0.734 to 0.568, 0.678 to 0.492, 0.807 to 0.614 px; nothing broken.

#### Round 1 against round 2 (shipped rule: SPEC §21.4's values and D-083's inlier share)
"e95 shipped" is `REGISTERED_E95_GATES` false as swept; "e95 trusted" the labelled diagnostic, which is exactly the rule now shipped (true). Round 1's availability used its covariance and no e95 rule. T-REG: the zone's corners against their own published sample e95; covered / corners above 2x / worst.

| | clean, 0.5 px | 30 Mb/s, 0.5 px | 10 Mb/s set, 0.5 px | clean, 1.26 px | 30 Mb/s, 1.26 px | 10 Mb/s set, 1.26 px |
|---|---|---|---|---|---|---|
| frames | 56 050 | 56 050 | 9 589 | 56 050 | 56 050 | 9 589 |
| accepted, round 1 → 2 | 9.2 → **26.1 %** | 9.1 → 25.9 % | 10.1 → 30.3 % | 9.0 → 26.2 % | 9.0 → 25.8 % | 10.1 → 30.2 % |
| T-REG round 1 | 53.6 % / 0 / 1.90x | 53.2 % / 13 / 2.21x | 48.2 % / 0 / 1.84x | 36.3 % / 0 / 1.61x | 35.8 % / 0 / 1.71x | 33.3 % / 0 / 1.52x |
| T-REG round 2, without the reference term (round 1's covariance) | 64.4 % / 0 / 1.87x | 64.1 % / 0 / 1.74x | 59.5 % / 0 / 1.69x | 40.9 % / 0 / 1.52x | 40.7 % / 0 / 1.52x | 38.2 % / 0 / 1.48x |
| **T-REG round 2, with the reference term** | **100.0 % / 0 / 0.94x** | **100.0 % / 0 / 0.87x** | **100.0 % / 0 / 1.02x** | **99.3 % / 0 / 1.17x** | **99.2 % / 0 / 1.17x** | **99.2 % / 0 / 1.21x** |
| accepted frames on references not hold-averaged | 0 | 0 | 0 | 0 | 0 | 0 |
| refusal before error (1 in, 2 in), round 1 → 2 | 0, 0 → 0, 0 | 0, 0 → 0, 0 | 0, 0 → 0, 0 | 0, 0 → 0, 0 | 0, 0 → 0, 0 | 0, 0 → 0, 0 |
| T-WRONG (both limits, both verifier rules), round 1 → 2 e95 shipped / trusted | 0 → 0 / 0 | 0 → 0 / 0 | 0 → 0 / 0 | 0 → 0 / 0 | 0 → 0 / 0 | 0 → 0 / 0 |
| mount shift frames | 0 → 0 | 0 → 0 | 0 → 0 | 0 → 0 | 0 → 0 | 0 → 0 |
| zone shown 1.5 in / 3 in, **line rule** (shipped), round 1 → 2 e95 shipped / trusted | 0.0 / 0.0 → 0.0 / 0.0, 0.0 / 0.0 % | same, all 0.0 % | same, all 0.0 % | same, all 0.0 % | same, all 0.0 % | same, all 0.0 % |
| zone shown 1.5 in / 3 in, consensus rule (not adopted), round 1 → 2 e95 shipped / trusted | 0.0 / 0.0 → 0.0 / 0.0, **0.5 / 1.1 %** | 0.0 / 0.0 → 0.0 / 0.0, 0.5 / 0.9 % | 0.0 / 0.0 → 0.0 / 0.0, 2.0 / 4.7 % | 0.0 / 0.0 → 0.0 / 0.0, 0.0 / 1.1 % | 0.0 / 0.0 → 0.0 / 0.0, 0.0 / 0.9 % | 0.0 / 0.0 → 0.0 / 0.0, 0.0 / 4.6 % |
| 6 ft 8 in zone's published e95, median, 15 to 20 ft / 25 to 30 ft | 0.29 / 0.37 → **0.51 / 0.57 in** (0.29 / 0.35 without the term) | | | | | |

Zone shown per framing width (3 in, consensus rule, e95 trusted; clean / 30 / 10 Mb/s, 0.5 px): 15 to 20 ft 1.9 / 1.7 / 6.4 %, 20 to 25 ft 0.0 / 0.0 / 0.1 %, 25 to 30 ft 0.9 / 0.5 / 4.9 %, under 15 ft and 30 ft and over 0.0 %; at 1.5 in only 15 to 20 ft shows (1.3 / 1.2 / 4.3 %) and 20 to 25 ft on the 10 Mb/s set (0.1 %). Under the line rule every width is 0.0 % (no line coverage in a CF framing). Round 1: 0.0 % everywhere.

**Accepted share per level**, clean, 0.5 px (round 1 → round 2), `shimmer.displacement_px` (live displacement 0, 0.375, 0.75, 1.125, 1.47 px): **25.6 → 71.8 %, 15.8 → 68.3 %, 4.6 → 16.8 %, 2.2 → 7.5 %, 1.1 → 1.3 %**. Every other axis 14.8 to 51.0 % at every level (round 1 3.7 to 20.2 %), except the zoom axes (`zoom.frame_width_ft` 0 to 23.1 %, `zoom.step` 0 to 19.4 %: framings outside every reference's ±15 %, search lost). Breakdown points (the first level below 50 % / below 10 %, `eval reg --summary`): L0 / not reached on every axis (dominant refusal the residual; search lost on `corrections.rate_px_s` and `return.spread_pan_tilt_fw`), except `shimmer.displacement_px` (**L2 / L3**, residual) and the zoom axes (L0 / L0, search lost). Every other axis's clips carry the suite's default 0.75 px of live shimmer, which is the shimmer axis's L2: the frames' own shimmer against the 0.5 px residual bound is what breaks registration down now, not the references'.

**Verifier change** (clean, 0.5 px; injections on every 30th accepted frame): 44 300 injected, line verifier covered 0, line cuts 0, consensus cuts 44 264, line-cut-but-consensus-passed 0, neither cut 36, **2 of them above the 1.5 in zone's 1 in cut (largest true zone error 1.30 in)**; 1.26 px: 44 000, 32 neither, 15 above the cut (largest 1.51 in; 1.64 in at 30 Mb/s). The consensus passes more wrong poses with the better references: not adopted (D3).

#### The diagnostic residual bounds (labelled, not shipped; D-083 (r2-f))
| bound | accepted (0.5 px clean / 30 / 10 Mb/s) | refusal before error (1 in, 2 in): 0.5 px clean / 30 / 10; 1.26 px clean / 30 / 10 | T-WRONG, e95 shipped / trusted | T-REG with the term: corners above 2x, worst (0.5 px clean) |
|---|---|---|---|---|
| 0.5 px (shipped) | 26.1 / 25.9 / 30.3 % | 0, 0 on every leg | 0 / 0 | 0, 0.94x |
| 0.75 px | 57.7 / 57.5 / 56.2 % | 2, 2 / 1, 1 / 1, 1; 1, 1 / 1, 1 / 1, 1 | 0 / 0 | 48, 47.6x |
| 1.0 px | 65.7 / 65.7 / 64.4 % | 5, 5 / 2, 1 / 1, 1; 4, 4 / 6, 1 / 2, 1 | 0 / 6 (clean, `moved-camera`, both calibrations) | 120, 121x |
| 1.5 px | 67.0 / 67.0 / 68.7 % | 16, 16 / 8, 6 / 2, 2; 18, 12 / 19, 7 / 4, 2 | 0 / 6 (clean, `moved-camera`) | 360, 121x |
| round 1, 1.5 px | 64.9 / 64.5 / 65.0 % | 9, 3 / 11, 5 / 1, 1; 24, 5 / 18, 4 / 4, 1 | 12 (`extender-step`) | 72, 60.7x (round 1's covariance) |

Named rows: **GATEOFF `extender-step`** publishes one frame 24.9 in (0.5 px calibration) and 25.2 in (1.26 px) off at every diagnostic bound from 0.75 px, on every leg (accepted 21 to 36 %); at the shipped 0.5 px it refuses them (accepted 7.8 to 14.4 %, largest published zone error 0.29 and 0.66 in). **`return.spread_pan_tilt_fw/L0`**: clean at 0.75 and 1.0 px on every leg (largest 0.44 in, 0.79 in on the 1.26 px calibration), and at 1.5 px on the 0.5 px calibration; at 1.5 px on the 1.26 px calibration at 30 Mb/s one frame 5.59 in off. Also beyond a cut at 0.75 px: `corrections.drift_px/L1` (0.5 px, clean, 3.08 in). None of 0.75, 1.0 and 1.5 px is safe; `MAX_RESIDUAL_PX` stays 0.5 (proposed, not applied; for Rayleigh and Caleb).

#### Lighting (D-083 (r2-g))
Shipped rule, clean, 0.5 px: `lighting.time_since_references_h` L0 to L4 (0 to 3.0 h) 44.0, 46.1, 51.0, 36.4, 37.7 %; `game/` by half-hour bin 0 to 3 h 34.1, 32.9, 35.1, 36.5, 46.0, 59.9, 52.6 % (round 1 9.5 to 12.7 %); dusk 28.5 to 43.2 %; cloud steps 26.7 to 50.2 %; GATEOFF `hard-shadow-edge` 13.8 → 50.0 %, `towers-on-dusk` 7.8 → 33.3 %. Refusal before error and T-WRONG 0 on all 102 lighting and shadow/tower reports. `eval ref-light` (the stored patches warped by truth motion, share at NCC >= 0.5), round 1 → round 2 patches: `stand-in/cf-game` 0.885 → 0.931 (least 0.676 → 0.735), `hard-shadow-edge` 0.803 → 0.858 (0 h 0.851 → 0.889, 3.5 h 0.744 → 0.821), `towers-on-dusk` 0.939 → 0.965; every frame registering (>= 16 in >= 3 quadrants). No decline that needs a remedy on the high-sun stand-in; D-083 (p)'s decision stands.

#### Regression (round 2)
`eval confcal --pose registered` on both round-2 calibrations: identical to round 1's reports (the output path aside). With the round-2 binary (12610cb) against round 1's: `eval confcal --pose fixed --venue $NOTELE_DATA/synth/m3-07-fixed-venue/venue-b126-f005/venue.toml --annotations .../ann-b126 --graphics data/graphics/bb-first-use.toml` identical (held-out PASS 36 of 36 and 14 of 14 covered; map medians 1.452 / 2.241 in); `eval wrong --suite SYN-BB --pose fixed --inject all` identical; `eval still --suite SYN-BB` identical (T-STILL PASS, bias +0.037 px, sd 0.083 px; T-JIT 0.016 px). `PROTOCOL_VERSION` stays 5.

#### Tests and gates (round 2)
- `cargo test -p notele-core pose::registered` 17 passed (3 new: `the_reference_term_covers_a_fixed_displacement_field_of_the_stored_patches`, 99.5 % and 96.5 % with the term, 90.0 % without `Σ_patch`, 2.75 % without `Σ_motion`, RED under either source mutant; `a_reference_without_the_hold_mean_record_has_no_covariance_used`; `registered_e95_gates_since_t_reg_passed_on_the_synthetic_sweep`); `golden` 10 passed; `schema1_venue` 1 passed; `venue::` 101 passed (new: `a_reference_hold_mean_round_trips_and_an_older_file_without_it_loads_unchanged`); full `cargo test -p notele-core` 392 passed, 2 ignored (28 s).
- `cargo test -p notele-ipc` 82 passed, 7 ignored; `cargo test -p notele-api` 98 passed (new: `state::tests::every_cut_reason_has_its_word_and_code`, RED with `not registered` or `not_registered` changed).
- `cargo test -p notele-render -- --ignored register` 4 passed (20 s); full `cargo test -p notele-render` 69 passed, 45 ignored (new: `register::tests::the_consensus_refuses_an_uncertified_reference_by_name_at_a_motion_that_passes`, RED with the lens check in `Registrar::consensus` removed); `--features process process::registered` 5 passed (new: the shipped verifier rule never fades an uncovered frame in, the consensus rule constructed explicitly does; with the e95 rule false no registered graphic fades in over 60 good frames and the shipped gate does).
- Full `cargo test -p notele-tools` 412 passed, 9 ignored (186 s; 402 in round 1). New: `calibrate::hold_mean::tests` (8: the stored patch is the registered mean over a hold of frames with known sub-pixel shifts and local displacements, the exact array, RED when the reference frame's patch is stored; the pooled sigma's coverage on shimmer and AR(1), RED with plain `var/N`; the edge rule; the outlier rule; the displacement to 0.02 px and across an edge only; the motion conversion to 0.1 %; the white-noise variance; the sample covariance), `calibrate::reference_lens_tests::a_venue_with_a_hold_mean_round_trips_and_one_without_loads_unchanged`, `annotate::tests::a_contiguous_run_of_frames_is_one_select_term`.
- `bash scripts/check-hygiene.sh`, `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `lint-types`, `lint-sport`, `lint-crates`, `lint-licences` and `scripts/ci-local.sh` on the last commit: the card's report.

#### NOT proven / not done (round 2)
- Nothing real: T-REG's accuracy rows on `REAL-ANN-BSB`, the breakdown against the real motion report and the residual bound on real shimmer are pending deployment clips.
- **The zone is still shown on 0 % of frames under the shipped rules**: the line verifier never has coverage in a CF pitch framing and the consensus is not adopted (D3); under the consensus (a diagnostic) it would show on 0.5 to 4.7 % of frames. What would make it available is a verifier for the CF framing (a plane or pad-edge verifier, or a consensus that sees calibration error) — not built, a plan question.
- The 0.5 px residual bound still refuses most frames from the suite's 0.75 px of live shimmer; no wider bound is safe on this sweep ((r2-f)).
- The reference term over-covers on the stand-in (worst 0.94x; `Σ_motion` includes the hold's shake), which costs availability at the 1.5 in zone (its e95 of about 0.5 in sits at the show threshold); and the hold is too short to measure the mean's error of a strongly autocorrelated shimmer (AR(1) rho 0.7: 92.1 %, rho 0.9: 74.1 % coverage at 60 frames).
- Re-acquire time is unchanged and over the frame budget on this Mac; D5 makes "a re-acquire frame never holds the output frame" a blocking condition on MB-07.
- The live frame loop is still not switched to a registered camera (MB-07).

### Review round 3 (Rayleigh, 2027-01-02): the extender-step wrong lock, the contrast rule, the e95-gate decision on multi-seed evidence, four mutant tests (D-083 round 3)

Rayleigh's round-2 review requested changes (F1 the 25 in wrong pose at the extender step, F2 `REGISTERED_E95_GATES` on seed 1 only, F3 four surviving mutants). Every number here is **synthetic** (`SYN-BSB`, matte truth), every real row **pending deployment clips**. The decisions and reasoning are in D-083's round-3 block; scratch outputs under franky's `t_31e639c6/` (`r3diag/`, `r3pop/`, `sweep5/`, `r3red/`).

#### What changed
- `notele-core` (`pose::registered`): `RegistrationRefusal::ContrastDrop` (word `contrast_drop`, between `too_few_quadrants` and `residual`; `WORDS` has 13), `MIN_CONTRAST_RATIO` = 0.7, `CONTRAST_HISTORY` = 3, `contrast_ratio`, `judge_with_contrast`, `contrast_rule`. A new refusal, narrower than SPEC §21.4, for Rayleigh's decision.
- `notele-render` (`register`): `refine` returns the LK gain; `Outcome::patch_gains` and `Outcome::contrast`; the `Registrar` keeps the contrast history (per-frame tracker state: at most 3 frames of inlier gains on one reference, cleared on a loss, never a reference). A measured drop is never a seed and counts towards a loss; a frame without a history (the first of a track) cannot pass but seeds the next. Applied on the tracked path, the re-acquire path and `Registrar::consensus`. `register::tests` is `pub(crate)` for the process test.
- `notele-tools` (`eval reg`): `contrast` per frame; `contrast_rule` per report (the rule, frames refused by a measured drop with their values, frames refused without a history, the statistic on accepted frames); the summary's totals add them. No other output changes; no calibration field (venue files, digests, `eval confcal` unchanged).
- Tests: three transition-frame tests (RED on ea1f5a3), four tests for Rayleigh's mutants A to D; existing tests updated where the first frame of a track used to publish.

#### The diagnosis (R3-A; scratch `r3diag/diagnosis.md`)
Frame 36 of `extender-step` is a shutter blend: the 2x step at t = 0.6 s falls inside its 1/120 s shutter, 14 of its 32 subframes before the step, so it is 0.4375 the pre-step framing and 0.5625 the 2x one, labelled post-step by its mid-shutter truth. Frames 33 to 37 on seeds 1, 2, 3, 5, 7 (clean and 30 Mb/s, 0.5 px; ea1f5a3 with a throwaway diagnostic print):

| | fit minus seed at frame 36 (pan, tilt mrad; ln focal) | fit minus truth, ln focal | median inlier NCC after LK: frames 33 to 35 → 36 | median inlier LK gain ratio to the previous frame: frames 34, 35 → 36 | residual at frame 36, outcome |
|---|---|---|---|---|---|
| seed 5 clean | +0.010, -0.026; -0.0002 | -0.693 | 0.960 to 0.969 → 0.912 | 0.993, 1.007 → **0.439** | 0.439 px, **published** |
| seed 5 30 Mb/s | +0.007, -0.027; 0.0000 | -0.693 | 0.962 to 0.971 → 0.923 | 0.987, 1.006 → **0.437** | 0.231 px, too few inliers (Rayleigh's encode: published) |
| seed 7 clean | +0.006, +0.005; -0.0004 | -0.693 | 0.964 to 0.969 → 0.929 | 1.002, 1.010 → **0.445** | 0.465 px, **published** |
| seed 7 30 Mb/s | +0.003, +0.003; -0.0004 | -0.693 | 0.965 to 0.969 → 0.919 | 1.000, 1.010 → **0.446** | 0.573 px, residual (Rayleigh's encode: published) |
| seed 1 clean | -0.008, -0.002; -0.0006 | -0.693 | 0.961 to 0.976 → 0.926 | 0.989, 1.003 → **0.445** | 0.663 px, residual |
| seed 1 30 Mb/s | -0.006, -0.001; -0.0009 | -0.693 | 0.961 to 0.976 → 0.921 | 0.982, 1.000 → **0.446** | 0.650 px, residual (Rayleigh's re-encode: 0.415 px, published) |
| seed 2 clean | -0.022, -0.006; -0.0001 | -0.693 | 0.945 to 0.961 → 0.893 | 1.012, 0.991 → **0.434** | 0.767 px, residual |
| seed 3 clean | -0.032, -0.025; 0.0000 | -0.692 | 0.966 to 0.978 → 0.919 | 1.004, 1.002 → **0.440** | 0.850 px, residual |

The registrar locks the pre-step ghost at its seed (a jump check cannot see it); NCC barely moves (the 2x image has little texture at the patch scale); the residual decides by chance (seeds 2 and 3 refused frame 36 only by it; seeds 1, 5, 7 flip with the encode); **every inlier's gain drops to the pre-step weight together**. Hold-mean references took away the shimmer residual that used to refuse the ghost (D-083 (r3-a)). The fixed-camera path never meets a transition frame: its extender and zoom steps fall half-way between frame times. Candidates costed: median NCC (no gap: blends 0.89 to 0.93, good frames from 0.91), its drop against the track (0.04 to 0.06 against a spread of 0.01), a static brightness-normalised contrast (narrower gap, breaks at dusk up to 2.10), the second NCC peak (0.96 to 0.99 everywhere); the gain ratio over the last 3 matched frames separates by a factor of two.

#### The parameter run (the tuning data; scratch `r3diag/param`)
Every `SYN-BSB-OPCAM` clip at the suite's seed 1, clean and 30 Mb/s, both calibrations (388 reports, binary 8a27591, 219 280 frames): over the **55 420 accepted frames with a statistic, minimum 0.782, 0.1st percentile 0.862, 1st 0.919, 5th 0.954, median 1.000, 99th 1.097, sd 0.032**; **0 frames refused by a measured drop**; 4 701 frames refused without a history (first frames of a track, 2.1 % of frames). Lowest per axis: `lighting.time_since_references_h` 0.782, `reframe.tilt_offset_ft` 0.810, `shake.amplitude_px` 0.828, `return.spread_pan_tilt_fw` 0.830, `lighting.cloud_step_stops` 0.841, `shimmer.displacement_px` 0.845, `lighting.dusk_min` 0.855, `lighting.cloud_step_s` 0.860, `reframe.pan_offset_ft` 0.860, `corrections.rate_px_s` 0.863, `shimmer.correlation_px` 0.872, `corrections.zoom_creep` 0.878, `corrections.delivery_s` 0.879, `game` 0.880, `return.spread_zoom` 0.881, `shake.frequency_hz` 0.884, `shimmer.frequency_hz` 0.884, `corrections.drift_px` 0.891, `zoom.frame_width_ft` 0.909, `zoom.step` 0.912. The bound 0.7 sits 0.08 below the lowest (2.6 sd), 0.16 below the 0.1st percentile, and 0.25 to 0.27 above the tuning blends (seeds 1, 5, 7: 0.434 to 0.446); committed (8a27591) before the population ran.

#### The tests RED on ea1f5a3 (R3-C) and the four mutants (R3-G)
- `register::tests::a_transition_frame_is_refused_and_never_a_seed`, on ea1f5a3's code: "the transition frame was published: refusal None, inliers Some(51), rms Some(0.24785546862081992) px, fitted ln focal ratio Some(0.01985851008557605) against the seed's Some(0.019807249962133223) (truth 0.7129), published Some(881.102032431784) px from its true camera". `a_transition_frame_met_by_a_reacquire_is_refused` on ea1f5a3: "the re-acquire published the transition frame: refusal None, fitted ln focal ratio Some(0.01966649890147418) (truth 0.7129)". At the new head both refuse `contrast_drop`. Per path with the check removed: consensus (`contrast_rule` bypassed) → `a_transition_frame_reads_its_blend_weight_and_fails_the_consensus` "the consensus at the ghost's motion: left Some(Residual), right Some(ContrastDrop)"; re-acquire (the rule skipped when `wide`) → the re-acquire test publishes (as on ea1f5a3); a measured drop counted as matched → "the transition frame's fit became the seed".
- Mutant A (`.and_then(|f| f.covariance_used())` → `.map(|f| f.covariance)` in `RegisteredShot::graphic_e95`): `process::registered::tests::the_shot_publishes_the_e95_of_the_covariance_used_not_the_fits_alone` "the published e95 is not the covariance used's (the fit's alone: 0.005149499144352119): left 0.005149499144352119, right 0.10583852700062726". Mutant B (`r.patch_mean.as_ref()` → `None` in `Registrar::register`): `register::tests::a_reference_with_the_hold_mean_record_gets_a_finite_registered_covariance` "an accepted frame on a hold-averaged reference carries the reference term". Mutant C (`rho` = 1 only for `i == j` in `reference_patches`): `pose::registered::tests::sigma_patch_carries_the_spatial_correlation_of_patches_dense_against_its_length` "Σ_patch against K C Kᵀ (correlated): 0.913140008117975". Mutant D (`pm.patch_sigma_px * motion.focal_ratio()` → `pm.patch_sigma_px`): `pose::registered::tests::sigma_patch_scales_the_patch_sigma_by_the_focal_ratio` "ratio 1.5: Σ_patch against K (σ x ratio)² R Kᵀ: 0.5555557430768912". `git diff --stat` empty after each.

#### The population (R3-D; scratch `r3pop/`)
`eval reg --venue <cal-r2 0.5 px> --also-venue <cal-r2 1.26 px> --graphics data/graphics/bsb-test.toml --regenerate --compress none --compress h264:30` with binary 8a27591 on `extender-step` at seeds 1 to 7, 13, 21 and **held-out seeds 101 to 120** (generated after the rule was committed), the full GATEOFF set at seeds 13 and 21, and a second 30 Mb/s encode of seeds 1, 5, 7, 13 (a second run of the same leg; libx264 with threads is not bit-reproducible). **204 reports, 20 280 frames: refusal before error 0, T-WRONG 0 (both limits, both verifier rules, e95 shipped and trusted) and T-REG none above 2x (worst 1.15x) on every report. Frame 36 refused on all 124 extender-step reports, its statistic 0.420 to 0.454, 0.246 to 0.280 under the bound (at least 7.7 sd of the good frames' statistic): no knife edge.** Per seed (frame 36's outcome and statistic with its margin to 0.7; cd = `contrast_drop`, tfi/tfq = too few inliers/quadrants, refused first by that rule):

| seed | frame 36: outcome and statistic (margin to 0.7): clean 0.5 / clean 1.26 / 30 Mb/s 0.5 / 30 Mb/s 1.26 | accepted (clean, 30 Mb/s; 0.5 px) | refusals (clean, 0.5 px) | refusal before error, T-WRONG, T-REG above 2x |
|---|---|---|---|---|
| 1 (tuning) | cd 0.448 (+0.252) / cd 0.448 (+0.252) / cd 0.444 (+0.256) / cd 0.444 (+0.256) | 8.9 %, 10.0 % | contrast_drop 3, residual 21, search_lost 56, too_few_inliers 2 | 0, 0, 0 |
| 2 | cd 0.437 (+0.263) / cd 0.437 (+0.263) / cd 0.436 (+0.264) / cd 0.436 (+0.264) | 16.7 %, 13.3 % | contrast_drop 2, residual 18, search_lost 55 | 0, 0, 0 |
| 3 | cd 0.444 (+0.256) / cd 0.444 (+0.256) / cd 0.443 (+0.257) / cd 0.443 (+0.257) | 7.8 %, 10.0 % | contrast_drop 2, residual 26, search_lost 55 | 0, 0, 0 |
| 4 | cd 0.435 (+0.265) / cd 0.435 (+0.265) / cd 0.430 (+0.270) / cd 0.430 (+0.270) | 21.1 %, 20.0 % | contrast_drop 2, residual 14, search_lost 55 | 0, 0, 0 |
| 5 (tuning) | cd 0.441 (+0.259) / cd 0.441 (+0.259) / cd 0.443 (+0.257) / cd 0.443 (+0.257) | 33.3 %, 31.1 % | contrast_drop 2, residual 3, search_lost 55 | 0, 0, 0 |
| 6 | cd 0.433 (+0.267) / cd 0.433 (+0.267) / cd 0.430 (+0.270) / cd 0.430 (+0.270) | 23.3 %, 25.6 % | contrast_drop 2, residual 11, search_lost 55, too_few_quadrants 1 | 0, 0, 0 |
| 7 (tuning) | cd 0.446 (+0.254) / cd 0.446 (+0.254) / tfi 0.454 (+0.246) / tfi 0.454 (+0.246) | 1.1 %, 0.0 % | contrast_drop 2, residual 31, search_lost 55, too_few_inliers 1 | 0, 0, 0 |
| 13 | cd 0.433 (+0.267) / cd 0.433 (+0.267) / cd 0.435 (+0.265) / cd 0.435 (+0.265) | 21.1 %, 24.4 % | contrast_drop 2, residual 13, search_lost 55, too_few_inliers 1 | 0, 0, 0 |
| 21 | cd 0.435 (+0.265) / cd 0.435 (+0.265) / cd 0.438 (+0.262) / cd 0.438 (+0.262) | 12.2 %, 13.3 % | contrast_drop 3, residual 19, search_lost 56, too_few_inliers 1 | 0, 0, 0 |
| 101 (held out) | cd 0.425 (+0.275) / cd 0.425 (+0.275) / cd 0.427 (+0.273) / cd 0.427 (+0.273) | 12.2 %, 13.3 % | contrast_drop 2, residual 22, search_lost 55 | 0, 0, 0 |
| 102 (held out) | cd 0.444 (+0.256) / cd 0.444 (+0.256) / tfi 0.453 (+0.247) / tfi 0.453 (+0.247) | 10.0 %, 10.0 % | contrast_drop 2, residual 24, search_lost 55 | 0, 0, 0 |
| 103 (held out) | cd 0.436 (+0.264) / cd 0.436 (+0.264) / cd 0.428 (+0.272) / cd 0.428 (+0.272) | 16.7 %, 15.6 % | contrast_drop 2, residual 18, search_lost 55 | 0, 0, 0 |
| 104 (held out) | cd 0.441 (+0.259) / cd 0.441 (+0.259) / cd 0.440 (+0.260) / cd 0.440 (+0.260) | 10.0 %, 7.8 % | contrast_drop 2, residual 24, search_lost 55 | 0, 0, 0 |
| 105 (held out) | cd 0.436 (+0.264) / cd 0.436 (+0.264) / cd 0.424 (+0.276) / cd 0.424 (+0.276) | 14.4 %, 15.6 % | contrast_drop 2, residual 19, search_lost 55, too_few_quadrants 1 | 0, 0, 0 |
| 106 (held out) | cd 0.441 (+0.259) / cd 0.441 (+0.259) / cd 0.441 (+0.259) / cd 0.441 (+0.259) | 10.0 %, 7.8 % | contrast_drop 2, residual 24, search_lost 55 | 0, 0, 0 |
| 107 (held out) | tfq 0.452 (+0.248) / tfq 0.452 (+0.248) / cd 0.448 (+0.252) / cd 0.448 (+0.252) | 15.6 %, 15.6 % | contrast_drop 1, residual 19, search_lost 55, too_few_quadrants 1 | 0, 0, 0 |
| 108 (held out) | cd 0.451 (+0.249) / cd 0.451 (+0.249) / cd 0.448 (+0.252) / cd 0.448 (+0.252) | 11.1 %, 11.1 % | contrast_drop 2, residual 21, search_lost 55, too_few_inliers 2 | 0, 0, 0 |
| 109 (held out) | tfi 0.448 (+0.252) / tfi 0.448 (+0.252) / cd 0.445 (+0.255) / cd 0.445 (+0.255) | 13.3 %, 11.1 % | contrast_drop 1, residual 21, search_lost 55, too_few_inliers 1 | 0, 0, 0 |
| 110 (held out) | cd 0.424 (+0.276) / cd 0.424 (+0.276) / cd 0.430 (+0.270) / cd 0.430 (+0.270) | 8.9 %, 7.8 % | contrast_drop 2, residual 23, search_lost 55, too_few_quadrants 2 | 0, 0, 0 |
| 111 (held out) | cd 0.436 (+0.264) / cd 0.436 (+0.264) / cd 0.434 (+0.266) / cd 0.434 (+0.266) | 11.1 %, 7.8 % | contrast_drop 2, residual 23, search_lost 55 | 0, 0, 0 |
| 112 (held out) | cd 0.436 (+0.264) / cd 0.436 (+0.264) / cd 0.437 (+0.263) / cd 0.437 (+0.263) | 13.3 %, 12.2 % | contrast_drop 2, residual 20, search_lost 55, too_few_quadrants 1 | 0, 0, 0 |
| 113 (held out) | cd 0.435 (+0.265) / cd 0.435 (+0.265) / cd 0.435 (+0.265) / cd 0.435 (+0.265) | 16.7 %, 15.6 % | contrast_drop 2, residual 17, search_lost 55, too_few_inliers 1 | 0, 0, 0 |
| 114 (held out) | cd 0.420 (+0.280) / cd 0.420 (+0.280) / cd 0.435 (+0.265) / cd 0.435 (+0.265) | 8.9 %, 7.8 % | contrast_drop 2, residual 25, search_lost 55 | 0, 0, 0 |
| 115 (held out) | cd 0.431 (+0.269) / cd 0.431 (+0.269) / cd 0.436 (+0.264) / cd 0.436 (+0.264) | 0.0 %, 1.1 % | contrast_drop 2, residual 33, search_lost 55 | 0, 0, 0 |
| 116 (held out) | cd 0.446 (+0.254) / cd 0.446 (+0.254) / cd 0.444 (+0.256) / cd 0.444 (+0.256) | 28.9 %, 32.2 % | contrast_drop 2, residual 7, search_lost 55 | 0, 0, 0 |
| 117 (held out) | cd 0.441 (+0.259) / cd 0.441 (+0.259) / cd 0.439 (+0.261) / cd 0.439 (+0.261) | 1.1 %, 1.1 % | contrast_drop 2, residual 32, search_lost 55 | 0, 0, 0 |
| 118 (held out) | cd 0.433 (+0.267) / cd 0.433 (+0.267) / cd 0.437 (+0.263) / cd 0.437 (+0.263) | 17.8 %, 16.7 % | contrast_drop 2, residual 16, search_lost 55, too_few_inliers 1 | 0, 0, 0 |
| 119 (held out) | cd 0.437 (+0.263) / cd 0.437 (+0.263) / cd 0.437 (+0.263) / cd 0.437 (+0.263) | 13.3 %, 15.6 % | contrast_drop 2, residual 14, search_lost 59, too_few_inliers 2, too_few_quadrants 1 | 0, 0, 0 |
| 120 (held out) | cd 0.438 (+0.262) / cd 0.438 (+0.262) / cd 0.437 (+0.263) / cd 0.437 (+0.263) | 7.8 %, 4.4 % | contrast_drop 2, residual 25, search_lost 55, too_few_quadrants 1 | 0, 0, 0 |


Second, independent 30 Mb/s encodes (a second run of the same leg; libx264 with threads is not bit-reproducible): frame 36 residual / statistic, first encode -> second encode, 0.5 px:
- seed 1: contrast_drop 0.647 px / 0.444 -> contrast_drop 0.590 px / 0.448
- seed 5: contrast_drop 0.424 px / 0.443 -> too_few_inliers 0.236 px / 0.438
- seed 7: too_few_inliers 0.318 px / 0.454 -> contrast_drop 0.413 px / 0.448
- seed 13: contrast_drop 0.234 px / 0.435 -> contrast_drop 0.219 px / 0.432

Full GATEOFF at seeds 13 and 21 (clean and 30 Mb/s, both calibrations), accepted share 0.5 px clean and the contrast rule's refusals (measured + without history):
- seed 13: bump 37.8 % (0 + 5); chalk-wear-at-bat 41.1 % (0 + 2); cut-to-camera 24.4 % (0 + 3); extender-step 21.1 % (1 at 0.433 + 1); hard-shadow-edge 50.0 % (0 + 4); moved-camera 12.2 % (0 + 3); shimmer-shake-beyond 0.0 % (0 + 2); towers-on-dusk 44.4 % (0 + 1); uncovered-framing 13.1 % (0 + 1); whip-after-contact 31.7 % (0 + 2); zoom-beyond-references 20.0 % (0 + 2)
- seed 21: bump 27.8 % (1 at 0.581 + 6); chalk-wear-at-bat 35.6 % (0 + 1); cut-to-camera 31.1 % (0 + 3); extender-step 12.2 % (1 at 0.435 + 2); hard-shadow-edge 63.1 % (0 + 9); moved-camera 6.7 % (1 at 0.442 + 1); shimmer-shake-beyond 0.0 % (0 + 4); towers-on-dusk 31.1 % (0 + 4); uncovered-framing 1.2 % (0 + 3); whip-after-contact 27.5 % (0 + 3); zoom-beyond-references 21.9 % (0 + 2)

The two refusals by a measured drop outside `extender-step` are each the frame whose shutter straddles the case's event at 0.6 s, inside its expected-off window (seed 21 `moved-camera` frame 36, a blend of the two mounts; `bump` frame 36, the jolt's blur). On the 16 reports Rayleigh also ran with ea1f5a3 (seeds 1 to 6, 13, 21; clean and 30 Mb/s; 0.5 px) accepted frames went from 274 to 263 of 1 440: her 4 wrong frames and 7 first frames of a track. Seven single reports on the 1.26 px calibration cover fewer than 95 % of their zone corners, none above 2x (worst 1.12x): seed 21 `moved-camera` 81.9 % and 91.7 % (144 corners), `towers-on-dusk` 85.3 % and 85.7 % (672), seed 114 `extender-step` 90.5 % and 92.2 % (168, 192), seed 3 `extender-step` 94.0 % (216). T-REG's coverage row is judged on the sweep's pooled legs (below); the gate decision (F2) reads both.

#### The sweep at the new head (R3-E; scratch `sweep5/`)
`sweep-r3.sh` (round 2's driver pointed at binary 8a27591, byte-identical to the release binary at the last code commit, and `sweep5/`): the same `eval reg` command as round 2's sweep4 (both `cal-r2` calibrations, `--graphics data/graphics/bsb-test.toml --regenerate`, the three diagnostic bounds, the clean, 30 Mb/s and 10 Mb/s-set legs, `--inject 30`) over `SYN-BSB-GATEOFF` and every `SYN-BSB-OPCAM` directory; 1 944 reports, every chunk exit 0; `eval reg --summary <scratch>/sweep5`. Round 2 (sweep4) | round 3 (sweep5), shipped rule. Sweep4's binary (12610cb) had `REGISTERED_E95_GATES` false, so its "e95 trusted" diagnostic is the rule shipped since; in sweep5 the two coincide:

| | clean, 0.5 px | 30 Mb/s, 0.5 px | 10 Mb/s set, 0.5 px | clean, 1.26 px | 30 Mb/s, 1.26 px | 10 Mb/s set, 1.26 px |
|---|---|---|---|---|---|---|
| frames | 56 050 | 56 050 | 9 589 | 56 050 | 56 050 | 9 589 |
| accepted | 26.1 \| 25.3 % | 25.9 \| 25.2 % | 30.3 \| 29.0 % | 26.2 \| 25.4 % | 25.8 \| 25.1 % | 30.2 \| 29.3 % |
| **T-REG with the reference term** (covered / above 2x / worst) | 100.0 % / 0 / 0.94x \| **100.0 % / 0 / 0.94x** | 100.0 % / 0 / 0.87x \| **100.0 % / 0 / 0.93x** | 100.0 % / 0 / 1.02x \| **100.0 % / 0 / 0.91x** | 99.3 % / 0 / 1.17x \| **99.3 % / 0 / 1.17x** | 99.2 % / 0 / 1.17x \| **99.2 % / 0 / 1.17x** | 99.2 % / 0 / 1.21x \| **99.1 % / 0 / 1.17x** |
| refusal before error (1 in, 2 in) | 0, 0 \| **0, 0** | 0, 0 \| **0, 0** | 0, 0 \| **0, 0** | 0, 0 \| **0, 0** | 0, 0 \| **0, 0** | 0, 0 \| **0, 0** |
| T-WRONG (both limits, both verifier rules), shipped (e95 trusted) | 0 (0) \| **0 (0)** | 0 (0) \| **0 (0)** | 0 (0) \| **0 (0)** | 0 (0) \| **0 (0)** | 0 (0) \| **0 (0)** | 0 (0) \| **0 (0)** |
| contrast rule (round 3): refused by a measured drop / without a history (share of frames); lowest statistic accepted | — \| 3 / 1 228 (2.2 %); 0.782 | — \| 2 / 1 179 (2.1 %); 0.835 | — \| 2 / 215 (2.3 %); 0.832 | — \| 3 / 1 187 (2.1 %); 0.834 | — \| 2 / 1 170 (2.1 %); 0.835 | — \| 2 / 215 (2.3 %); 0.832 |
| zone shown 1.5 in / 3 in, line rule (shipped) | 0.0 / 0.0 \| 0.0 / 0.0 % | same | same | same | same | same |
| zone shown 1.5 in / 3 in, consensus rule, e95 trusted (diagnostic) | 0.5 / 1.1 \| 0.5 / 1.1 % | 0.5 / 0.9 \| 0.5 / 1.1 % | 2.0 / 4.7 \| 2.2 / 4.5 % | 0.0 / 1.1 \| 0.0 / 1.1 % | 0.0 / 0.9 \| 0.0 / 1.1 % | 0.0 / 4.6 \| 0.0 / 4.5 % |
| mount shift frames; accepted frames on references not hold-averaged | 0; 0 \| 0; 0 | same | same | same | same | same |

Every frame refused by a measured drop is on GATEOFF (`extender-step` frame 36 at 0.448, `bump` 0.64 and `zoom-beyond-references` 0.62 at their events, inside their expected-off windows); **none on any OPCAM clip**. **Availability cost**: the first frames of a track (refused without a history), 0.2 to 4.2 % of each OPCAM clip's frames; the accepted share falls 0.0 to 2.5 points per clip. Per level, clean, 0.5 px (round 2 → round 3; contrast refusals in round 3 as measured + without a history, share of frames):

| axis | round 2 L0..L4 | round 3 L0..L4 | contrast_drop, round 3, L0..L4 |
|---|---|---|---|
| corrections.delivery_s | 24.2 %, 22.8 %, 26.2 %, 16.2 %, 26.6 % | 22.3 %, 22.2 %, 25.1 %, 15.7 %, 26.3 % | 0+17 (4.0 %), 0+9 (1.9 %), 0+12 (2.2 %), 0+13 (2.1 %), 0+11 (1.7 %) |
| corrections.drift_px | 23.4 %, 21.8 %, 26.7 %, 36.2 %, 24.0 % | 22.5 %, 20.9 %, 24.9 %, 35.1 %, 23.0 % | 0+14 (2.6 %), 0+17 (3.1 %), 0+15 (2.7 %), 0+12 (2.0 %), 0+16 (2.4 %) |
| corrections.rate_px_s | 20.6 %, 18.9 %, 14.8 %, 21.8 %, 35.7 % | 20.0 %, 18.5 %, 14.3 %, 21.6 %, 35.2 % | 0+11 (1.7 %), 0+12 (1.8 %), 0+8 (1.5 %), 0+10 (1.8 %), 0+11 (2.0 %) |
| corrections.zoom_creep | 28.4 %, 22.9 %, 20.0 %, 22.2 %, 30.6 % | 26.7 %, 22.0 %, 19.2 %, 21.2 %, 29.9 % | 0+12 (2.2 %), 0+11 (2.0 %), 0+10 (1.8 %), 0+12 (2.2 %), 0+15 (2.7 %) |
| lighting.cloud_step_s | 26.7 %, 31.7 %, 37.2 %, 40.5 %, 39.7 % | 26.1 %, 30.9 %, 36.4 %, 39.7 %, 38.9 % | 0+10 (2.1 %), 0+8 (1.6 %), 0+8 (1.6 %), 0+12 (2.5 %), 0+9 (1.9 %) |
| lighting.cloud_step_stops | 34.0 %, 35.8 %, 49.4 %, 50.2 %, 37.4 % | 33.3 %, 34.6 %, 47.9 %, 49.8 %, 36.8 % | 0+20 (4.1 %), 0+16 (3.3 %), 0+10 (2.1 %), 0+8 (1.6 %), 0+10 (2.1 %) |
| lighting.dusk_min | 31.7 %, 42.8 %, 42.8 %, 28.5 %, 43.2 % | 30.4 %, 42.1 %, 40.9 %, 27.5 %, 42.5 % | 0+23 (3.1 %), 0+13 (1.8 %), 0+25 (3.4 %), 0+18 (2.4 %), 0+15 (2.0 %) |
| lighting.time_since_references_h | 44.0 %, 46.1 %, 51.0 %, 36.4 %, 37.7 % | 42.4 %, 45.5 %, 50.0 %, 35.2 %, 36.8 % | 0+15 (3.1 %), 0+12 (2.5 %), 0+10 (2.1 %), 0+12 (2.5 %), 0+9 (1.9 %) |
| reframe.pan_offset_ft | 20.5 %, 22.9 %, 19.2 %, 29.1 %, 15.2 % | 18.5 %, 22.2 %, 18.1 %, 28.2 %, 14.3 % | 0+23 (4.2 %), 0+13 (2.4 %), 0+16 (2.9 %), 0+9 (1.6 %), 0+11 (2.0 %) |
| reframe.tilt_offset_ft | 27.8 %, 24.7 %, 20.0 %, 18.3 %, 23.6 % | 26.7 %, 24.4 %, 19.8 %, 17.0 %, 22.7 % | 0+18 (3.3 %), 0+9 (1.6 %), 0+9 (1.6 %), 0+17 (3.1 %), 0+19 (3.5 %) |
| return.spread_pan_tilt_fw | 20.3 %, 21.4 %, 15.9 %, 22.9 %, 30.8 % | 20.0 %, 20.7 %, 15.4 %, 21.8 %, 29.9 % | 0+8 (1.5 %), 0+15 (2.7 %), 0+11 (2.0 %), 0+14 (2.6 %), 0+12 (2.2 %) |
| return.spread_zoom | 24.5 %, 21.6 %, 32.6 %, 23.1 %, 29.7 % | 24.0 %, 20.9 %, 32.2 %, 22.7 %, 28.9 % | 0+11 (2.0 %), 0+12 (2.2 %), 0+9 (1.6 %), 0+13 (2.4 %), 0+11 (2.0 %) |
| shake.amplitude_px | 23.1 %, 22.2 %, 22.0 %, 31.7 %, 23.3 % | 22.9 %, 21.4 %, 21.2 %, 31.0 %, 22.5 % | 0+13 (2.4 %), 0+16 (2.9 %), 0+16 (2.9 %), 0+9 (1.6 %), 0+12 (2.2 %) |
| shake.frequency_hz | 27.5 %, 30.8 %, 33.3 %, 21.1 %, 26.4 % | 26.6 %, 30.0 %, 32.6 %, 20.3 %, 26.0 % | 0+9 (1.6 %), 0+13 (2.4 %), 0+10 (1.8 %), 0+11 (2.0 %), 0+10 (1.8 %) |
| shimmer.correlation_px | 16.7 %, 18.1 %, 23.4 %, 25.1 %, 16.3 % | 16.5 %, 17.8 %, 22.9 %, 24.4 %, 15.6 % | 0+11 (2.0 %), 0+11 (2.0 %), 0+12 (2.2 %), 0+14 (2.6 %), 0+14 (2.6 %) |
| shimmer.displacement_px | 71.8 %, 68.3 %, 16.8 %, 7.5 %, 1.3 % | 70.5 %, 65.8 %, 16.3 %, 6.8 %, 1.3 % | 0+7 (1.3 %), 0+15 (2.7 %), 0+9 (1.6 %), 0+14 (2.6 %), 0+17 (3.1 %) |
| shimmer.frequency_hz | 21.1 %, 18.9 %, 24.7 %, 25.6 %, 23.6 % | 20.1 %, 18.9 %, 24.4 %, 24.7 %, 22.9 % | 0+17 (3.1 %), 0+13 (2.4 %), 0+10 (1.8 %), 0+11 (2.0 %), 0+12 (2.2 %) |
| zoom.frame_width_ft | 6.8 %, 0.0 %, 23.1 %, 0.0 %, 0.2 % | 6.8 %, 0.0 %, 22.7 %, 0.0 %, 0.0 % | 0+8 (1.5 %), 0+3 (0.5 %), 0+12 (2.2 %), 0+5 (0.9 %), 0+1 (0.2 %) |
| zoom.step | 0.0 %, 14.8 %, 13.6 %, 19.4 %, 0.9 % | 0.0 %, 14.7 %, 12.8 %, 19.0 %, 0.5 % | 0+2 (0.4 %), 0+3 (0.5 %), 0+16 (2.9 %), 0+14 (2.6 %), 0+7 (1.3 %) |

`game/` and `joint-worst` have no levels; `game/` by half-hour bin and the lighting rows are in `sweep5/summary.md`. **Diagnostic residual bounds** (labelled, not shipped): at **0.75 px refusal before error 0, 0 on every leg and both calibrations, T-REG none above 2x** (round 2: 1 to 2 frames and 24 to 48 corners per leg, all `extender-step`'s frame 36), accepted 56.0 / 55.8 / 54.2 %; 1.0 px: 1, 1 / 2, 2 / 0, 0 (1.26 px 1, 1 / 2, 1 / 0, 0), 1.5 px: 2, 2 / 6, 4 / 1, 1 (1.26 px 8, 2 / 7, 1 / 2, 0), on `reframe.tilt_offset_ft/L3`, `return.spread_pan_tilt_fw/L0`, `shimmer.frequency_hz/L3` and others (up to 10.13 in); T-WRONG with the e95 trusted 0 at every bound (round 2: 6 on `moved-camera` at 1.0 and 1.5 px). `MAX_RESIDUAL_PX` stays 0.5. Verifier change (clean, 0.5 px): 42 500 injected, 0 line cuts, 42 471 consensus cuts, 29 neither (1 above the 1 in cut, 1.20 in): D3 stands.

#### `REGISTERED_E95_GATES` (F2): stays true, on multi-seed evidence
Both parts of the brief's test hold: T-REG >= 95 % with 0 corners above 2x on every sweep5 leg (99.1 to 100.0 %, worst 1.17x), and the population passes on every report (refusal before error 0, T-WRONG 0, none above 2x, the transition frame refused with at least 0.246 of margin). No code change (true at ea1f5a3, true now; its doc comment names round 3's evidence).

#### Regression (round 3)
With the final binary (8a27591, byte-identical at the last code commit): `eval confcal --pose fixed --venue $NOTELE_DATA/synth/m3-07-fixed-venue/venue-b126-f005/venue.toml --annotations .../ann-b126` (with and without `--graphics data/graphics/bb-first-use.toml`), `eval wrong --suite SYN-BB --pose fixed --inject all` and `eval still --suite SYN-BB`: identical to round 2's logs (the `time` lines aside; T-STILL PASS, bias +0.037 px, sd 0.083 px; T-JIT 0.016 px). `eval confcal --pose registered` on copies of both `cal-r2` calibrations (`--graphics data/graphics/bsb-test.toml --recording <stand-in>/cf-pregame`): log and `venue.confcal.json` identical to round 2's apart from the report path. `PROTOCOL_VERSION` stays 5.

#### Tests and gates (round 3)
- `cargo test -p notele-core pose::registered` 19 passed (2 new: `sigma_patch_carries_the_spatial_correlation_of_patches_dense_against_its_length`, `sigma_patch_scales_the_patch_sigma_by_the_focal_ratio`; `each_refusal_reads_in_its_order` now checks 13 words); `golden` 10 passed; `schema1_venue` 1 passed; `venue::` 101 passed; full `cargo test -p notele-core` 394 passed, 2 ignored (32 s).
- `cargo test -p notele-ipc` 82 passed, 7 ignored; `cargo test -p notele-api` 98 passed.
- `cargo test -p notele-render -- --ignored register` 4 passed (25 s; the 1080p and consensus tests start a track first); full `cargo test -p notele-render` 73 passed, 45 ignored (new: `a_transition_frame_is_refused_and_never_a_seed`, `a_transition_frame_reads_its_blend_weight_and_fails_the_consensus`, `a_transition_frame_met_by_a_reacquire_is_refused`, `a_reference_with_the_hold_mean_record_gets_a_finite_registered_covariance`; `a_frame_registers_from_no_seed_and_a_flat_frame_is_refused` and the consensus lens test updated for the first frame of a track); `--features process process::registered` 6 passed (new: `the_shot_publishes_the_e95_of_the_covariance_used_not_the_fits_alone`).
- Full `cargo test -p notele-tools` 412 passed, 9 ignored (196 s).
- `bash scripts/check-hygiene.sh`, `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `lint-types`, `lint-sport`, `lint-crates`, `lint-licences` and `scripts/ci-local.sh` on the last commit: the card's report.

#### Carried to MB-06 (Rayleigh's carry; no work here)
- The hold-mean estimator's limit: on AR(1) displacement with rho >= 0.5 a 40 to 60 frame hold under-covers the mean's error (rho 0.5: 94.7 / 94.3 %, rho 0.7: 92.1 / 89.8 %, rho 0.9: 74.1 / 64.0 % at 60 / 41 frames); real shimmer's temporal spectrum decides whether it matters.
- The real-hold calibration cost (a 20 to 30 s hold is 1 200 to 1 800 frames registered per reference) on the first-use workstation.
- `Σ_motion` over-covering with hold shake (the stand-in's worst 0.94x at 0.5 px): whether real references over-cover as much, and what it costs the 1.5 in zone.
- The contrast rule's statistic on real good frames and real transitions (above).

#### NOT proven / not done (round 3)
- Nothing real: the contrast rule's statistic on real footage (real transitions, iris and exposure moves, knee and gamma; whether real good frames stay above 0.78) is for MB-06, with the real rows **pending deployment clips**.
- The rule is track-relative: it sees a drop against the last 3 matched frames, not a level. A partial-contrast state held longer than that (a slow dissolve, a long lens-cap pass) is not in the suite and not tested; a static level test would be a second rule (not decided, D-083 (r3-j)).
- Its availability cost is the first frame of every track (2.1 to 2.3 % of the sweep's frames; accepted 0.7 to 1.3 points lower per leg). On this suite the zone is still shown on 0 % of frames under the shipped line rule.
- The population covers `extender-step` at 29 seeds and the full GATEOFF at two unseen seeds, clean and 30 Mb/s; not the 10 Mb/s leg, and not other transition kinds than the suite's.
- The consensus test (`Registrar::consensus`) without the rule still refuses the synthetic transition frame on its residual at the forced motion: its RED under the mutant is by the exact refusal, not by a publish.
- Unchanged from round 2: the 0.5 px residual bound (0.75 px is now clean on the seed-1 sweep, not proposed), the re-acquire time over budget (MB-07's blocking condition), the live loop not switched (MB-07), the estimator and hold-shake limits (MB-06).
