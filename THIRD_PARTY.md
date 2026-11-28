# Third-party components

Every dependency, model, dataset and tool that ships with, links into, or gates noTele is listed here with its licence (brief §2.8). noTele itself is `MIT OR Apache-2.0` (docs/DECISIONS.md D-005), so anything that would stop redistribution under those terms is **flagged** and not adopted without Caleb's approval.

Prefer MIT, Apache and BSD. Flag GPL, AGPL, non-commercial and "source-available" terms. Pin crate versions exactly (`=x.y.z`) and add the row in the same commit that adds the dependency.

## Rust crates (linked into the build)

The engine workspace (`crates/*`) has no third-party crates yet: its `Cargo.lock` lists only the nine `notele-*` crates.

### Stack spike only (`spike/`, card P0-C — throwaway, its own Cargo workspace)

These are linked only into the throwaway `notele-spike` binary. They are candidates for the engine, not adopted: the engine adds its own rows when a Phase 1 card adopts a crate.

| Crate | Pinned version | Licence | Maintenance status (checked 2026-11-28) | Why | Flag |
|---|---|---|---|---|---|
| `wgpu` | =30.0.2 | MIT OR Apache-2.0 | active (gfx-rs; 30.x current major) | GPU upload, render, composite, readback; Metal + Vulkan backends only | — |
| `ort` | =2.0.0-rc.15 | MIT OR Apache-2.0 | active (pyke); **release candidate** | ONNX Runtime bindings, CPU EP (+ CUDA/TensorRT EP behind feature `cuda`, not exercised) | RC pinned exactly; see ONNX Runtime row below |
| `gstreamer` | =0.25.4 | MIT OR Apache-2.0 (bindings) | active (gtk-rs / GStreamer project) | file I/O backend B (feature `gst`) | links LGPL GStreamer C libraries (see Flagged) |
| `gstreamer-app` | =0.25.2 | MIT OR Apache-2.0 | active | appsrc / appsink | as above |
| `gstreamer-video` | =0.25.4 | MIT OR Apache-2.0 | active | video frame mapping, colorimetry caps | as above |
| `glam` | =0.34.3 | MIT OR Apache-2.0 | active | camera maths (Vec3/Mat3) | — |
| `bytemuck` | =1.25.2 | Zlib OR Apache-2.0 OR MIT | active | Pod casts for GPU uniforms | — |
| `pollster` | =1.0.3 | MIT OR Apache-2.0 | stable, small | block on wgpu futures | — |
| `anyhow` | =1.0.105 | MIT OR Apache-2.0 | active | spike error handling | — |

Transitive closure: 174 crates with `--all-features` (`cargo deny list -l license` in `spike/`, cargo-deny 0.20.2). Every one is under, or offers a choice of, MIT, Apache-2.0 (incl. LLVM exception), BSD-2-Clause, ISC, Zlib, Unicode-3.0 or Unlicense, except `webpki-root-certs` (CDLA-Permissive-2.0, a permissive data licence for the CA list; pulled in by `ort`'s binary download over TLS). `r-efi` lists LGPL-2.1-or-later only as one of three alternatives (MIT OR Apache-2.0 OR LGPL). Nothing GPL, AGPL or non-commercial.

## Native libraries and runtimes used by the spike

| Component | Version | Licence | How it is obtained | Flag |
|---|---|---|---|---|
| ONNX Runtime (CPU build) | 1.31.0 | MIT | prebuilt by `ort-sys` at build time from pyke's CDN (`cdn.pyke.io`), SHA-256-checked against `ort-sys`'s `dist.tsv`; copied next to the binary | Microsoft's GitHub repo has been unavailable since about 2026-11-17 (docs/RESEARCH.md); the CDN mirror is the working source. A production build must vendor the artefact with its hash. |
| `ffmpeg` command-line tool | host build (Mac: 9.0.2 GPL build; container: Ubuntu 24.04 package) | LGPL-2.1+ / GPL depending on build | run as a **child process** over pipes, never linked | Not linked, so the binary carries no FFmpeg licence; a linked `ffmpeg-next` path would need an LGPL build (see Flagged). |
| GStreamer core, base, good, libav | host (Mac: 1.28.8; container: Ubuntu 24.04 1.24.x) | LGPL-2.1+ | system packages, linked dynamically | see Flagged |

## Models and datasets

No model weights are committed (docs/DECISIONS.md D-004).

| Model or dataset | Version / checksum | Licence | Source | Why | Flag |
|---|---|---|---|---|---|
| `spike-unet-s.onnx` (spike only) | SHA-256 `df193a901af3eea54c9a88229c8206cfa565c85d34ecbf4754a65eada401f7c4`, 779 355 bytes, ONNX opset 17 | MIT OR Apache-2.0 (self-made, this repo) | generated deterministically by `spike/model/make_model.py` (seed 20261128) via `spike/model/fetch-model.sh`, which checks the hash; never committed | per-frame inference cost of a small UNet-shaped segmentation graph (~5.2 GFLOP at 512x288). **Random weights, not trained**: measures cost, not accuracy | — |
| `onnx` 1.20.0, `numpy` 2.3.5 (Python, model generator only) | pinned in `spike/model/requirements.txt` | Apache-2.0; BSD-3-Clause | PyPI | build the spike model | not linked or shipped |

The one permitted committed model is a tiny (< 1 MiB) permissively licensed test fixture under `testdata/fixtures/models/`, which must be listed here; there is none yet.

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
