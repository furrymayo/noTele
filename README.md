# noTele

Real-time augmented-reality graphics and telestration engine for live sports, on Linux.
First deliverable: a broadcast-quality virtual down-and-distance line (first-down line and line of scrimmage).

Status: **Phase 1, milestone M1 (`v0.1.0`): field and camera maths and the synthetic generator.** What works: the field, camera and lens models and the one projection (`notele-core`), the sport presets (NCAA, NFL, NFHS), a synthetic clip generator with exact ground truth, and GPU drawing of field graphics checked against it. There is no live video, no tracking and no operator application yet. The project brief is in [`docs/BRIEF.md`](docs/BRIEF.md), the plan in [`docs/PLAN.md`](docs/PLAN.md), current state and measured values in [`docs/STATUS.md`](docs/STATUS.md), decisions in [`docs/DECISIONS.md`](docs/DECISIONS.md).

## How to try it (M1)

M1 is done when one command produces the synthetic clip set with ground truth, and the true camera draws a line that matches the rendered field within 0.1 px (docs/PLAN.md, M1). These commands show both.

Needs:

- `git` and `rustup`. The compiler version is pinned by `rust-toolchain.toml` and installed on first use.
- A GPU adapter for `wgpu`: Metal on macOS, Vulkan on Linux. On Linux, `scripts/ci-local.sh` selects Mesa lavapipe (software Vulkan, as in CI). Install the tier-1 packages from `bash scripts/bootstrap.sh --list`.
- Optional: the FFmpeg command-line tools (`ffprobe`, `ffmpeg`; bootstrap tier 2, and in CI's `--ci` set). With them, every clip is also checked as a file (T-FILEIO). Without them that check prints `NOT RUN` and everything else still runs. CI installs them and fails without them (D-025).
- Optional: GStreamer 1.24 or later with its development files and the base, good and libav plugins (bootstrap tier 2, and in CI's `--ci` set), for the file backend (`notele-io` feature `file`) and T-FILEIO (`cargo run -p notele-tools --features fileio -- eval fileio`). Without them `ci-local.sh` prints `NOT RUN` for both; CI installs them and fails without them (`--require-gstreamer`, D-026).
- About 15 GB of free disk outside the checkout for the full clip set.

Run every command from inside the checkout. `synth verify --regenerate` reads the pinned toolchain from the checkout's `rust-toolchain.toml` to decide whether this host may re-render the clips; outside a checkout it reports the toolchain as unknown and refuses.

```sh
git clone https://github.com/furrymayo/noTele.git
cd noTele
export NOTELE_DATA="$PWD/../notele-data"
bash scripts/ci-local.sh
cargo run -q -p notele-tools --release -- synth suite SYN-P1 --out "$NOTELE_DATA/synth/SYN-P1"
cargo run -q -p notele-tools --release -- synth verify "$NOTELE_DATA/synth/SYN-P1/MANIFEST.json"
cargo run -q -p notele-tools --release -- synth verify "$NOTELE_DATA/synth/SYN-P1/MANIFEST.json" --regenerate --clip SYN-STATIC/ncaa-static-flat-s101
cargo run -q -p notele-tools --release -- eval synline "$NOTELE_DATA/synth/SYN-P1"
```

What each step does:

1. `NOTELE_DATA` is where clips and test reports go. Use any directory outside the checkout.
2. `scripts/ci-local.sh` is the full CI gate: hygiene, fmt, clippy `-D warnings`, the tests, the GPU tests, and the workspace gates. It also generates the reduced clip set, verifies it, re-renders one clip, runs T-SYNLINE on it and deletes it. Each gate writes a JSON report under `$NOTELE_DATA/reports`. On macOS it warns that the run is not equivalent to CI, because there is no lavapipe there. CI runs the same script as three parallel parts (`--part unit`, `--part tools-tests`, `--part gates`; D-048); a plain run does all of them.
3. `synth suite` is the one command that produces the clip set: all 20 clips of `SYN-P1` (1 530 frames over the five sub-suites), each with `clip.mov` (v210), `clip.json`, `truth.jsonl` (per-frame camera, lens and occluder ground truth), exact mattes, and a `MANIFEST.json` with seeds and checksums. It took 303 s (about 5 minutes) on the clean clone run on the worker host, an Apple M4 Max with 16 cores and FFmpeg installed (docs/STATUS.md, "M1 release"); expect longer on fewer cores.
4. `synth verify` checks every file against the manifest. With `--regenerate` it re-renders a clip and compares it byte for byte. It does this only on the host scope (OS, architecture, toolchain) that wrote the manifest, because checksums are not portable between hosts (D-022).
5. `eval synline` is T-SYNLINE: the GPU draws each stripe and arc with the ground-truth camera, and the result is compared with the generator's rendering of the same marking, on every frame. It prints max and RMS per sub-suite (arcs also on their own) and passes at max 0.1 px or less. Add `--contact-sheet sheet.ppm` for a picture. It also takes a single `synth` clip directory (`clip.json` and `truth.jsonl`, no manifest), rebuilds the scene from `clip.json` and reports under the clip's directory name; for example the toy sport's arcs: `synth --preset toy --seed 3 --frames 60 --out "$NOTELE_DATA/synth/toy-arc"` then `eval synline "$NOTELE_DATA/synth/toy-arc"`.

Results on a clean clone, and what each number proves, are in [`docs/STATUS.md`](docs/STATUS.md) under "M1 release". Numbers from a Mac are developer evidence; CI (lavapipe) numbers are CI evidence; neither says anything about the target machine (Linux with an NVIDIA GPU).

The basketball court (Phase 1 M2, card M2-10) is one parametric file, `data/sports/basketball.toml`, with presets `ncaa`, `nfhs` and `nba`; a file with presets must be loaded with one, and an NFHS court's measured length is a parameter: `cargo run -q -p notele-tools -- sport check --preset ncaa --preset nfhs --preset nba data/sports/basketball.toml` and `... sport check --preset nfhs --param court_length=90ft data/sports/basketball.toml`. The command-line preset names `bb-ncaa`, `bb-nfhs` and `bb-nba` mean this file with `--preset ncaa`, `nfhs` or `nba`; `synth` and `annotate --sport` take them (card M2-11). A court name renders a hardwood court (card M2-11, D-038): strips and grain, lanes, centre disc and three-point areas painted in colours drawn by the seed, generated logo shapes, twelve overhead lights, and gloss reflections of the players and lights that stay floor in the matte and go to a separate `reflection/NNNNNN.pgm` mask; for example `cargo run -p notele-tools --release -- synth --preset bb-ncaa --seed 1 --frames 120 --gloss 0.3 --occluders 6 --out "$NOTELE_DATA/synth/bb-smoke" --contact-sheet sheet.ppm`. `--param name=value` (repeatable) overrides a court parameter and is recorded in `clip.json`; `--floor turf|hardwood` and `--gloss 0..1` override the court's defaults (a hardwood floor is flat; a crown is refused).

`cargo run -p notele-app` prints "skeleton only" and exits with status 2 on purpose.

## Layout

| Path | What |
|---|---|
| `crates/core` | field, camera and lens models; shared types (spec first) |
| `crates/ipc` | shared-memory rings and messages between processes (docs/SPEC.md §13) |
| `crates/vision` | marking detection, camera solve, tracking |
| `crates/matte` | occlusion matte (colour keyer first, model-assisted later) |
| `crates/render` | scene and GPU compositor (`wgpu` on Vulkan) |
| `crates/io` | I/O traits, then file, SDI, NDI |
| `crates/engine` | output clock, pipeline, supervision |
| `crates/api` | HTTP and WebSocket control API |
| `crates/app` | operator application |
| `crates/tools` | synthetic generator, annotator, benchmarks |
| `scripts/` | `ci-local.sh` (CI gate), `check-hygiene.sh`, `bootstrap.sh` (system packages, D-015) |
| `docs/` | brief, spec, plan, decisions, acceptance, research, status, runbook |
| `testdata/real/` | real footage lives here locally and is never committed; only `MANIFEST.md` and checksums are tracked |

## Licence

Licensed under either of

- Apache License, Version 2.0 ([LICENSE-APACHE](LICENSE-APACHE) or <https://www.apache.org/licenses/LICENSE-2.0>)
- MIT license ([LICENSE-MIT](LICENSE-MIT) or <https://opensource.org/licenses/MIT>)

at your option. Third-party components and their licences are listed in [`THIRD_PARTY.md`](THIRD_PARTY.md).

### Contribution

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion in the work by you, as defined in the Apache-2.0 license, shall be dual licensed as above, without any additional terms or conditions.
