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

**Not checked.** The box is shared with another project's timing gates, and the rule for this card was: if its gate locks are held, do not use it and do not wait.

- First check (start of this card's second run, about 15:22 ET): that project's shared lock container was up and its main remote-gate lock was held. Per the rule, no probe was run.
- Second check (about 18:10 ET): ssh timed out; the box was unreachable (it is a desktop that sleeps and reboots).
- Third check: see "Blocked and what was tried" below.

Its OS, kernel, GPU, NVIDIA driver, Vulkan, RAM, disk and toolchains are therefore **unmeasured** here. `scripts/ci-local.sh` has not been run on it. `scripts/bootstrap.sh --check` is the read-only probe to run there when it is free.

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

- Workflow: `.github/workflows/ci.yml`, job "fmt + clippy + test (lavapipe)" on `ubuntu-latest`, triggered on every push (D-003).
- Off-Actions gate: `bash scripts/ci-local.sh` runs the identical steps on any Linux host; on macOS it runs the Rust steps and warns that it is not CI-equivalent.
- Outcome on PR #1: the first run (head 0f6dff4, 2026-11-28) **started and passed**: 7 steps, conclusion success, 24 s. The log shows Linux x86_64 (`7.0.0-1020-azure`), rustc 1.100.1, lavapipe as the only Vulkan device (`llvmpipe (LLVM 21.1.8, 256 bits)`), hygiene OK, 9 of 9 tests passed, `ci-local: PASS`. No billing block on the public repo (D-001, D-003).

## Blocked and what was tried

1. **Root `AGENTS.md` not created by the bootstrap worker.** The agent runtime protects agent-instruction files: writing `AGENTS.md` needs an interactive approval, and this headless worker had none (the approval prompt timed out, which counts as "no"). Tried: (a) the normal file write, refused; (b) the same write by any other route is forbidden by that refusal, so it was not attempted. What was done instead: the full proposed content is in `docs/AGENTS.draft.md` on this PR. Needed: approval to move it to the root as `AGENTS.md`, done by an interactive session or by hand. **Resolved 2026-11-28:** Caleb approved; Rayleigh placed it as the root `AGENTS.md` from an interactive session and removed the draft.
2. **Linux bench box environment report and `ci-local.sh` run.** Box busy, then unreachable (above). Alternatives used: CI on `ubuntu-latest` runs `scripts/ci-local.sh` on Linux x86_64 with lavapipe; the bench-box rows stay unmeasured until a later card finds it free.

## Open items for the Phase 0 gate (from this card)

- Approve or amend the draft `scripts/bootstrap.sh` (package lists per distro, tier 2 candidates, FFmpeg licence flag) before `--apply` is enabled.
- Bench-box environment report, when the box is free.
