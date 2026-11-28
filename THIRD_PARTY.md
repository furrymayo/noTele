# Third-party components

Every dependency, model, dataset and tool that ships with, links into, or gates noTele is listed here with its licence (brief §2.8). noTele itself is `MIT OR Apache-2.0` (docs/DECISIONS.md D-005), so anything that would stop redistribution under those terms is **flagged** and not adopted without Caleb's approval.

Prefer MIT, Apache and BSD. Flag GPL, AGPL, non-commercial and "source-available" terms. Pin crate versions exactly (`=x.y.z`) and add the row in the same commit that adds the dependency.

## Rust crates (linked into the build)

None yet. The Phase 0 skeleton has no third-party crates: `Cargo.lock` lists only the nine `notele-*` workspace crates.

| Crate | Pinned version | Licence | Maintenance status (checked) | Why | Flag |
|---|---|---|---|---|---|

Candidates (wgpu, ort, gstreamer-rs and others) are evaluated in `docs/RESEARCH.md` (card P0-B) and the stack spike (card P0-C). They are added here only when a card adopts them.

## Models and datasets

None yet. No model weights are committed (docs/DECISIONS.md D-004); the only exception is a tiny (< 1 MiB) permissively licensed test fixture under `testdata/fixtures/models/`, which must be listed here.

| Model or dataset | Version / checksum | Licence | Source | Why | Flag |
|---|---|---|---|---|---|

## Build, CI and system tools (not linked)

| Component | Version | Licence | Maintenance status (checked 2026-11-28) | Why |
|---|---|---|---|---|
| Rust toolchain (rustc, cargo, rustfmt, clippy) | 1.100.1, pinned in `rust-toolchain.toml` | MIT OR Apache-2.0 | active, six-weekly releases | compiler and gate tools |
| `actions/checkout` | v7.0.1, pinned by commit SHA in `.github/workflows/ci.yml` | MIT | active (latest release on 2026-11-28) | CI checkout |
| Mesa lavapipe (software Vulkan) | distro package on the CI runner | MIT | active | GPU tests on CPU in CI (brief §6) |
| Vulkan loader, headers, `vulkaninfo` | distro packages | Apache-2.0 | active | wgpu's Vulkan backend; diagnostics |

The full system-dependency list, including candidates and vendor runtimes, is `scripts/bootstrap.sh --list` (draft, pending the Phase 0 gate).

## Flagged: not adopted without Caleb's approval

| Item | Terms | Why it is flagged |
|---|---|---|
| FFmpeg builds configured `--enable-gpl` / `--enable-version3` | GPL-2.0+ / GPL-3.0+ | Linking makes the binary GPL-encumbered. Both current worker hosts' ffmpeg builds are of this kind (docs/STATUS.md). An LGPL build linked dynamically is the only form compatible with our licence. |
| GStreamer and its plugins | LGPL-2.1+ (per plugin; some plugins GPL) | Compatible when linked dynamically, but the shipped binary carries LGPL obligations. Check each plugin's licence before use. |
| Vendor runtimes: NVIDIA driver, CUDA/TensorRT, Blackmagic Desktop Video (DeckLink), NDI | proprietary | Installed by hand on the host, never committed, never installed by `scripts/bootstrap.sh`. NDI is loaded dynamically and the app must run without it. |

Research flags from card P0-B (GPL, AGPL and non-commercial code, models and datasets) are carried into `docs/RESEARCH.md` when that card's report lands; none of them is adopted.
