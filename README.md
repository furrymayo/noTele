# noTele

Real-time augmented-reality graphics and telestration engine for live sports, on Linux.
First deliverable: a broadcast-quality virtual down-and-distance line (first-down line and line of scrimmage).

Status: **Phase 0 (groundwork). Nothing works yet.** The crates are an empty skeleton; no feature is implemented. The project brief is in [`docs/BRIEF.md`](docs/BRIEF.md), current state in [`docs/STATUS.md`](docs/STATUS.md), decisions in [`docs/DECISIONS.md`](docs/DECISIONS.md).

## How to try it

There is nothing to run yet; you can build the skeleton and run its tests.

Needs: `git`, `rustup` (the compiler version is pinned by `rust-toolchain.toml` and installed on first use), and on Linux the tier-1 packages from `scripts/bootstrap.sh --list` (a draft, pending the Phase 0 gate).

```sh
git clone https://github.com/furrymayo/noTele.git
cd noTele
export CARGO_TARGET_DIR="$HOME/.cache/notele-target"   # one shared build cache
cargo build --workspace
cargo test --workspace
bash scripts/ci-local.sh     # the full CI gate: hygiene, fmt, clippy -D warnings, tests
```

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
| `scripts/` | `ci-local.sh` (CI gate), `check-hygiene.sh`, `bootstrap.sh` (draft) |
| `docs/` | brief, spec, plan, decisions, acceptance, research, status, runbook |
| `testdata/real/` | real footage lives here locally and is never committed; only `MANIFEST.md` and checksums are tracked |

## Licence

Licensed under either of

- Apache License, Version 2.0 ([LICENSE-APACHE](LICENSE-APACHE) or <https://www.apache.org/licenses/LICENSE-2.0>)
- MIT license ([LICENSE-MIT](LICENSE-MIT) or <https://opensource.org/licenses/MIT>)

at your option. Third-party components and their licences are listed in [`THIRD_PARTY.md`](THIRD_PARTY.md).

### Contribution

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion in the work by you, as defined in the Apache-2.0 license, shall be dual licensed as above, without any additional terms or conditions.
