# Third-party components

Every dependency, model, dataset and tool that ships with, links into, or gates noTele is listed here with its licence (brief §2.8). noTele itself is `MIT OR Apache-2.0` (docs/DECISIONS.md D-005), so anything that would stop redistribution under those terms is **flagged** and not adopted without Caleb's approval.

Prefer MIT, Apache and BSD. Flag GPL, AGPL, non-commercial and "source-available" terms. Pin crate versions exactly (`=x.y.z`) and add the row in the same commit that adds the dependency.

**Checked by CI** (T-LICENCE, `cargo run -p notele-tools -- lint-licences`, docs/SPEC.md §16): every third-party package in `Cargo.lock` needs a row in a `## Rust crates` table below with its exact version and the licence the crate declares, satisfiable with the allowed set of docs/PLAN.md ("Dependency and licence gate"); rows for packages no longer in `Cargo.lock` fail too; `## Models and datasets` rows need an allowed SPDX licence in the Licence column; every tracked file under `testdata/fixtures/` or `assets/` must be named here; nothing on the "do not use" list may appear outside the Flagged and Historical sections. `lint-licences --print-rows` prints the rows for unlisted crates. Licence cells hold an SPDX expression only; notes go in the other columns.

## Rust crates (linked into the build)

Direct dependencies are pinned in the root `Cargo.toml` (`[workspace.dependencies]`). `Cargo.lock` also lists packages that are never compiled: `serde_json` declares `serde` under `[target."cfg(any())".dependencies]`, a target that never matches, so `serde`, `serde_derive`, `proc-macro2`, `quote`, `syn` and `unicode-ident` are locked but not built (`cargo tree -p notele-tools -e normal,build` shows only `serde_json`, `itoa`, `memchr`, `serde_core`, `zmij`); `toml` is built with `default-features = false, features = ["std", "parse"]`, so its optional `indexmap` (with `equivalent`, `hashbrown`) and `toml_writer` are locked but not built (`cargo tree -p notele-core -e normal,build` shows `toml`, `serde_spanned`, `toml_datetime`, `toml_parser`, `winnow`). They are listed because T-LICENCE checks the whole lockfile.

`gstreamer`, `gstreamer-app` and `gstreamer-video` (card M2-06, `notele-io`) are optional: they and their dependencies are compiled only with the `file` feature of `notele-io` (and the `fileio` feature of `notele-tools`, which turns it on), so the default build needs no GStreamer. Their rows say "built only with the `file` feature" (from `cargo tree --workspace --all-features -e normal,build --target <triple>` for both triples).

`wgpu` (card M1-06, `notele-render`) is built with `default-features = false` and only the `std`, `metal`, `vulkan` and `wgsl` features: Metal for macOS development, Vulkan for Linux (Mesa lavapipe in CI, NVIDIA on the target). Its `Cargo.lock` entries for other targets (Windows, Android, web) and disabled features are flagged "not compiled on Linux or macOS"; the Flag column says where the rest are built, from `cargo tree --workspace -e normal,build --target <triple>` for `x86_64-unknown-linux-gnu` and `aarch64-apple-darwin`.

| Crate | Version | Licence | Maintenance status (checked 2026-11-29) | Why | Flag |
|---|---|---|---|---|---|
| `serde_json` | =1.0.154 | MIT OR Apache-2.0 | active (serde-rs) | `notele-tools`: test reports (ACCEPTANCE §1), `cargo metadata` parsing and the synthetic generator's ground truth (D-022); used through `serde_json::Value` only, no derive; the `float_roundtrip` feature is on in `crates/tools` so every `f64` parses back to the exact value written (no extra crates) | — |
| `serde_core` | 1.0.229 | MIT OR Apache-2.0 | active (serde-rs) | transitive (`serde_json`) | — |
| `itoa` | 1.0.19 | MIT OR Apache-2.0 | active (dtolnay) | transitive (`serde_json`): integer formatting | — |
| `memchr` | 2.8.3 | Unlicense OR MIT | active (BurntSushi) | transitive (`serde_json`): byte search | used under MIT |
| `zmij` | 1.0.23 | MIT | active (dtolnay) | transitive (`serde_json`): float formatting | — |
| `serde` | 1.0.229 | MIT OR Apache-2.0 | active (serde-rs) | in `Cargo.lock` only (never-matching `cfg(any())` target of `serde_json`) | not compiled |
| `serde_derive` | 1.0.229 | MIT OR Apache-2.0 | active (serde-rs) | in `Cargo.lock` only (via `serde`) | not compiled |
| `proc-macro2` | 1.0.107 | MIT OR Apache-2.0 | active (dtolnay) | build-time proc macro (via `bytemuck_derive` from `wgpu`; `serde_derive` stays lock only) | — |
| `quote` | 1.0.47 | MIT OR Apache-2.0 | active (dtolnay) | build-time proc macro (via `bytemuck_derive` from `wgpu`; `serde_derive` stays lock only) | — |
| `syn` | 3.0.10 | MIT OR Apache-2.0 | active (dtolnay) | build-time proc macro (via `bytemuck_derive` from `wgpu`; `serde_derive` stays lock only) | — |
| `unicode-ident` | 1.0.27 | (MIT OR Apache-2.0) AND Unicode-3.0 | active (dtolnay) | build-time (via `proc-macro2`) | — |
| `allocator-api2` | 0.2.22 | MIT OR Apache-2.0 | transitive, not assessed | transitive (`wgpu`) | built on Linux only |
| `android_system_properties` | 0.1.6 | MIT OR Apache-2.0 | transitive, not assessed | in `Cargo.lock` only (a `wgpu` dependency for another target or a disabled feature) | not compiled on Linux or macOS |
| `arrayvec` | 0.7.9 | MIT OR Apache-2.0 | transitive, not assessed | transitive (`wgpu`) | — |
| `ash` | 0.38.0+1.3.281 | MIT OR Apache-2.0 | transitive, not assessed | transitive (`wgpu-hal`): Vulkan bindings (lavapipe in CI) | built on Linux only |
| `autocfg` | 1.5.1 | Apache-2.0 OR MIT | transitive, not assessed | transitive (`wgpu`) | — |
| `bit-set` | 0.10.0 | Apache-2.0 OR MIT | transitive, not assessed | transitive (`wgpu`) | — |
| `bit-vec` | 0.9.1 | Apache-2.0 OR MIT | transitive, not assessed | transitive (`wgpu`) | — |
| `bitflags` | 2.13.2 | MIT OR Apache-2.0 | transitive, not assessed | transitive (`wgpu`) | — |
| `block2` | 0.6.2 | MIT | transitive, not assessed | transitive (`wgpu`) | built on macOS only |
| `bumpalo` | 3.20.4 | MIT OR Apache-2.0 | transitive, not assessed | in `Cargo.lock` only (a `wgpu` dependency for another target or a disabled feature) | not compiled on Linux or macOS |
| `bytemuck` | 1.25.2 | Zlib OR Apache-2.0 OR MIT | transitive, not assessed | transitive (`wgpu`) | — |
| `bytemuck_derive` | 1.12.1 | Zlib OR Apache-2.0 OR MIT | transitive, not assessed | transitive (`wgpu`) | — |
| `cfg-if` | 1.0.5 | MIT OR Apache-2.0 | transitive, not assessed | transitive (`wgpu`) | — |
| `cfg_aliases` | 0.2.2 | MIT | transitive, not assessed | transitive (`wgpu`) | — |
| `codespan-reporting` | 0.13.1 | Apache-2.0 | transitive, not assessed | transitive (`wgpu`) | — |
| `crunchy` | 0.2.4 | MIT | transitive, not assessed | in `Cargo.lock` only (a `wgpu` dependency for another target or a disabled feature) | not compiled on Linux or macOS |
| `dispatch2` | 0.3.1 | Zlib OR Apache-2.0 OR MIT | transitive, not assessed | in `Cargo.lock` only (a `wgpu` dependency for another target or a disabled feature) | not compiled on Linux or macOS |
| `document-features` | 0.2.12 | MIT OR Apache-2.0 | transitive, not assessed | transitive (`wgpu`) | — |
| `equivalent` | 1.0.3 | Apache-2.0 OR MIT | active (indexmap-rs) | transitive (`wgpu`, via `indexmap`) | — |
| `foldhash` | 0.2.0 | Zlib | transitive, not assessed | transitive (`wgpu`) | — |
| `futures-core` | 0.3.34 | MIT OR Apache-2.0 | transitive, not assessed | transitive (`glib`, with the `file` feature); also a `wgpu` dependency for another target or a disabled feature | built only with the `file` feature |
| `futures-task` | 0.3.34 | MIT OR Apache-2.0 | transitive, not assessed | transitive (`glib`, with the `file` feature); also a `wgpu` dependency for another target or a disabled feature | built only with the `file` feature |
| `futures-util` | 0.3.34 | MIT OR Apache-2.0 | transitive, not assessed | transitive (`glib`, with the `file` feature); also a `wgpu` dependency for another target or a disabled feature | built only with the `file` feature |
| `gpu-allocator` | 0.28.0 | MIT OR Apache-2.0 | transitive, not assessed | transitive (`wgpu-hal`): GPU memory allocation | built on Linux only |
| `half` | 2.7.1 | MIT OR Apache-2.0 | transitive, not assessed | transitive (`wgpu-types`, `naga`): f16 | — |
| `png` | =0.18.1 | MIT OR Apache-2.0 | active (image-rs) | `notele-render`: PNG decode for image graphics and the `testimage` encoder (SPEC §6.2, §9.5, card M2-12); `default-features = false`; the decoder's colour-metadata chunks are read by `crates/render/src/image.rs` and never applied: `iCCP` and any `gAMA`/`cHRM` other than the sRGB values are refused, an `sRGB` chunk (any rendering intent) is accepted, a non-sRGB `cICP` and the HDR `mDCV`/`cLLI` chunks are refused | — |
| `fdeflate` | 0.3.7 | MIT OR Apache-2.0 | active (image-rs) | transitive (`png`): fast inflate for the common case | — |
| `flate2` | 1.1.11 | MIT OR Apache-2.0 | active (rust-lang) | transitive (`png`): inflate fallback and the encoder's deflate (`miniz_oxide` backend; the `zlib-rs` backend is lock only) | — |
| `miniz_oxide` | 0.8.9 | MIT OR Zlib OR Apache-2.0 | active (Frommi) | transitive (`png`) | — |
| `miniz_oxide` | 0.9.1 | MIT OR Zlib OR Apache-2.0 | active (Frommi) | transitive (`flate2`) | — |
| `crc32fast` | 1.5.6 | MIT OR Apache-2.0 | active (srijs) | transitive (`png`, `flate2`): PNG chunk CRCs | — |
| `simd-adler32` | 0.3.10 | MIT | transitive, not assessed | transitive (`fdeflate`, `miniz_oxide`): zlib Adler-32 | — |
| `adler2` | 2.0.1 | 0BSD OR MIT OR Apache-2.0 | transitive, not assessed | transitive (`miniz_oxide`) | used under MIT |
| `zlib-rs` | 0.6.9 | Zlib | transitive, not assessed | in `Cargo.lock` only (an optional `flate2` backend `png` does not enable) | not compiled |
| `hashbrown` | 0.16.1 | MIT OR Apache-2.0 | transitive, not assessed | transitive (`wgpu`) | built on Linux only |
| `hashbrown` | 0.17.2 | MIT OR Apache-2.0 | active (rust-lang) | transitive (`wgpu`, via `indexmap`) | — |
| `indexmap` | 2.14.2 | Apache-2.0 OR MIT | active (indexmap-rs) | transitive (`wgpu`; also `toml`'s `preserve_order` feature, off) | — |
| `js-sys` | 0.3.107 | MIT OR Apache-2.0 | transitive, not assessed | in `Cargo.lock` only (a `wgpu` dependency for another target or a disabled feature) | not compiled on Linux or macOS |
| `libc` | =0.2.191 | MIT OR Apache-2.0 | active (rust-lang) | direct (`notele-ipc`, only in `src/sys.rs`: POSIX shared memory and the monotonic clock, D-033); also transitive (`wgpu`) | — |
| `libloading` | 0.8.9 | ISC | transitive, not assessed | transitive (`wgpu`) | — |
| `libm` | 0.2.16 | MIT | transitive, not assessed | transitive (`wgpu`) | — |
| `litrs` | 1.1.0 | MIT OR Apache-2.0 | transitive, not assessed | transitive (`wgpu`) | — |
| `lock_api` | 0.4.14 | MIT OR Apache-2.0 | transitive, not assessed | transitive (`wgpu`) | — |
| `log` | 0.4.35 | MIT OR Apache-2.0 | transitive, not assessed | transitive (`wgpu`) | — |
| `naga` | 30.0.2 | MIT OR Apache-2.0 | active (gfx-rs) | transitive (`wgpu`): WGSL front end and shader translation | — |
| `naga-types` | 30.0.2 | MIT OR Apache-2.0 | active (gfx-rs) | transitive (`naga`) | — |
| `num-traits` | 0.2.19 | MIT OR Apache-2.0 | transitive, not assessed | transitive (`wgpu`) | — |
| `objc2` | 0.6.5 | MIT | transitive, not assessed | transitive (`wgpu`) | built on macOS only |
| `objc2-core-foundation` | 0.3.2 | Zlib OR Apache-2.0 OR MIT | transitive, not assessed | transitive (`wgpu`) | built on macOS only |
| `objc2-core-graphics` | 0.3.2 | Zlib OR Apache-2.0 OR MIT | transitive, not assessed | transitive (`wgpu`) | built on macOS only |
| `objc2-encode` | 4.1.0 | MIT | transitive, not assessed | transitive (`wgpu`) | built on macOS only |
| `objc2-foundation` | 0.3.2 | MIT | transitive, not assessed | transitive (`wgpu`) | built on macOS only |
| `objc2-io-surface` | 0.3.2 | Zlib OR Apache-2.0 OR MIT | transitive, not assessed | in `Cargo.lock` only (a `wgpu` dependency for another target or a disabled feature) | not compiled on Linux or macOS |
| `objc2-metal` | 0.3.2 | Zlib OR Apache-2.0 OR MIT | transitive, not assessed | transitive (`wgpu-hal`): Metal bindings (macOS development) | built on macOS only |
| `objc2-quartz-core` | 0.3.2 | Zlib OR Apache-2.0 OR MIT | transitive, not assessed | transitive (`wgpu`) | built on macOS only |
| `once_cell` | 1.21.4 | MIT OR Apache-2.0 | transitive, not assessed | transitive (`wgpu`) | — |
| `ordered-float` | 5.5.1 | MIT | transitive, not assessed | transitive (`wgpu`) | built on Linux only |
| `parking_lot` | 0.12.5 | MIT OR Apache-2.0 | transitive, not assessed | transitive (`wgpu`) | — |
| `parking_lot_core` | 0.9.12 | MIT OR Apache-2.0 | transitive, not assessed | transitive (`wgpu`) | — |
| `pin-project-lite` | 0.2.18 | Apache-2.0 OR MIT | transitive, not assessed | transitive (`glib`, with the `file` feature); also a `wgpu` dependency for another target or a disabled feature | built only with the `file` feature |
| `pollster` | =1.0.3 | MIT OR Apache-2.0 | active (zesterer) | `notele-render`: blocks on wgpu's adapter/device futures (headless, no async runtime) | — |
| `portable-atomic` | 1.15.0 | Apache-2.0 OR MIT | transitive, not assessed | in `Cargo.lock` only (a `wgpu` dependency for another target or a disabled feature) | not compiled on Linux or macOS |
| `portable-atomic-util` | 0.2.8 | Apache-2.0 OR MIT | transitive, not assessed | in `Cargo.lock` only (a `wgpu` dependency for another target or a disabled feature) | not compiled on Linux or macOS |
| `presser` | 0.3.1 | MIT OR Apache-2.0 | transitive, not assessed | transitive (`wgpu`) | built on Linux only |
| `profiling` | 1.0.18 | MIT OR Apache-2.0 | transitive, not assessed | transitive (`wgpu`) | — |
| `raw-window-handle` | 0.6.2 | MIT OR Apache-2.0 OR Zlib | transitive, not assessed | transitive (`wgpu`) | — |
| `raw-window-metal` | 1.1.0 | MIT OR Apache-2.0 | transitive, not assessed | transitive (`wgpu`) | built on macOS only |
| `redox_syscall` | 0.5.18 | MIT | transitive, not assessed | in `Cargo.lock` only (a `wgpu` dependency for another target or a disabled feature) | not compiled on Linux or macOS |
| `renderdoc-sys` | 1.1.0 | MIT OR Apache-2.0 | transitive, not assessed | transitive (`wgpu`) | built on Linux only |
| `rustc-hash` | 1.1.0 | Apache-2.0/MIT | transitive, not assessed | transitive (`wgpu`) | — |
| `rustversion` | 1.0.23 | MIT OR Apache-2.0 | transitive, not assessed | in `Cargo.lock` only (a `wgpu` dependency for another target or a disabled feature) | not compiled on Linux or macOS |
| `scopeguard` | 1.2.0 | MIT OR Apache-2.0 | transitive, not assessed | transitive (`wgpu`) | — |
| `slab` | 0.4.12 | MIT | transitive, not assessed | transitive (`glib`, with the `file` feature); also a `wgpu` dependency for another target or a disabled feature | built only with the `file` feature |
| `smallvec` | 1.16.6 | MIT OR Apache-2.0 | transitive, not assessed | transitive (`wgpu`) | — |
| `spirv` | 0.4.0+sdk-1.4.341.0 | Apache-2.0 | transitive, not assessed | transitive (`wgpu`) | built on Linux only |
| `static_assertions` | 1.1.0 | MIT OR Apache-2.0 | transitive, not assessed | transitive (`wgpu`) | — |
| `syn` | 2.0.119 | MIT OR Apache-2.0 | transitive, not assessed | transitive (`wgpu`) | — |
| `thiserror` | 2.0.21 | MIT OR Apache-2.0 | transitive, not assessed | transitive (`wgpu`) | — |
| `thiserror-impl` | 2.0.21 | MIT OR Apache-2.0 | transitive, not assessed | transitive (`wgpu`) | — |
| `tokio` | 1.54.1 | MIT | transitive, not assessed | in `Cargo.lock` only (a `wgpu` dependency for another target or a disabled feature) | not compiled on Linux or macOS |
| `unicode-width` | 0.2.3 | MIT OR Apache-2.0 | transitive, not assessed | transitive (`wgpu`) | — |
| `wasm-bindgen` | 0.2.130 | MIT OR Apache-2.0 | transitive, not assessed | in `Cargo.lock` only (a `wgpu` dependency for another target or a disabled feature) | not compiled on Linux or macOS |
| `wasm-bindgen-futures` | 0.4.80 | MIT OR Apache-2.0 | transitive, not assessed | in `Cargo.lock` only (a `wgpu` dependency for another target or a disabled feature) | not compiled on Linux or macOS |
| `wasm-bindgen-macro` | 0.2.130 | MIT OR Apache-2.0 | transitive, not assessed | in `Cargo.lock` only (a `wgpu` dependency for another target or a disabled feature) | not compiled on Linux or macOS |
| `wasm-bindgen-macro-support` | 0.2.130 | MIT OR Apache-2.0 | transitive, not assessed | in `Cargo.lock` only (a `wgpu` dependency for another target or a disabled feature) | not compiled on Linux or macOS |
| `wasm-bindgen-shared` | 0.2.130 | MIT OR Apache-2.0 | transitive, not assessed | in `Cargo.lock` only (a `wgpu` dependency for another target or a disabled feature) | not compiled on Linux or macOS |
| `web-sys` | 0.3.107 | MIT OR Apache-2.0 | transitive, not assessed | in `Cargo.lock` only (a `wgpu` dependency for another target or a disabled feature) | not compiled on Linux or macOS |
| `wgpu` | =30.0.2 | MIT OR Apache-2.0 | active (gfx-rs) | `notele-render`: GPU API (D-007); features `std`, `metal`, `vulkan`, `wgsl` only | — |
| `wgpu-core` | 30.0.2 | MIT OR Apache-2.0 | active (gfx-rs) | transitive (`wgpu`): validation and resource tracking | — |
| `wgpu-core-deps-apple` | 30.0.2 | MIT OR Apache-2.0 | active (gfx-rs) | transitive (`wgpu`) | built on macOS only |
| `wgpu-core-deps-windows-linux-android` | 30.0.2 | MIT OR Apache-2.0 | active (gfx-rs) | transitive (`wgpu`) | built on Linux only |
| `wgpu-hal` | 30.0.2 | MIT OR Apache-2.0 | active (gfx-rs) | transitive (`wgpu`): Metal and Vulkan backends | — |
| `wgpu-naga-bridge` | 30.0.2 | MIT OR Apache-2.0 | active (gfx-rs) | transitive (`wgpu`) | — |
| `wgpu-types` | 30.0.2 | MIT OR Apache-2.0 | active (gfx-rs) | transitive (`wgpu`): shared types | — |
| `windows` | 0.62.2 | MIT OR Apache-2.0 | transitive, not assessed | in `Cargo.lock` only (a `wgpu` dependency for another target or a disabled feature) | not compiled on Linux or macOS |
| `windows-collections` | 0.3.2 | MIT OR Apache-2.0 | transitive, not assessed | in `Cargo.lock` only (a `wgpu` dependency for another target or a disabled feature) | not compiled on Linux or macOS |
| `windows-core` | 0.62.2 | MIT OR Apache-2.0 | transitive, not assessed | in `Cargo.lock` only (a `wgpu` dependency for another target or a disabled feature) | not compiled on Linux or macOS |
| `windows-future` | 0.3.2 | MIT OR Apache-2.0 | transitive, not assessed | in `Cargo.lock` only (a `wgpu` dependency for another target or a disabled feature) | not compiled on Linux or macOS |
| `windows-implement` | 0.60.2 | MIT OR Apache-2.0 | transitive, not assessed | in `Cargo.lock` only (a `wgpu` dependency for another target or a disabled feature) | not compiled on Linux or macOS |
| `windows-interface` | 0.59.3 | MIT OR Apache-2.0 | transitive, not assessed | in `Cargo.lock` only (a `wgpu` dependency for another target or a disabled feature) | not compiled on Linux or macOS |
| `windows-link` | 0.2.1 | MIT OR Apache-2.0 | transitive, not assessed | in `Cargo.lock` only (a `wgpu` dependency for another target or a disabled feature) | not compiled on Linux or macOS |
| `windows-numerics` | 0.3.1 | MIT OR Apache-2.0 | transitive, not assessed | in `Cargo.lock` only (a `wgpu` dependency for another target or a disabled feature) | not compiled on Linux or macOS |
| `windows-result` | 0.4.1 | MIT OR Apache-2.0 | transitive, not assessed | in `Cargo.lock` only (a `wgpu` dependency for another target or a disabled feature) | not compiled on Linux or macOS |
| `windows-strings` | 0.5.1 | MIT OR Apache-2.0 | transitive, not assessed | in `Cargo.lock` only (a `wgpu` dependency for another target or a disabled feature) | not compiled on Linux or macOS |
| `windows-threading` | 0.2.1 | MIT OR Apache-2.0 | transitive, not assessed | in `Cargo.lock` only (a `wgpu` dependency for another target or a disabled feature) | not compiled on Linux or macOS |
| `zerocopy` | 0.8.66 | BSD-2-Clause OR Apache-2.0 OR MIT | transitive, not assessed | transitive (`wgpu`) | — |
| `zerocopy-derive` | 0.8.66 | BSD-2-Clause OR Apache-2.0 OR MIT | transitive, not assessed | transitive (`wgpu`) | — |
| `toml` | =1.2.3+spec-1.1.0 | MIT OR Apache-2.0 | active (toml-rs) | `notele-core`: parses sport-data files (docs/SPEC.md §9.3, card M1-03); `notele-matte`: parses keyer preset files (SPEC §10.2, card M2-04, D-027); `notele-tools`: parses the operated-camera motion model files (`data/motion/*.toml`, card MB-06a, D-073); parse-only, no serde, used behind private types in the library crates (SPEC §16) | — |
| `toml_parser` | 1.1.7+spec-1.1.0 | MIT OR Apache-2.0 | active (toml-rs) | transitive (`toml`): the TOML lexer and parser | — |
| `toml_datetime` | 1.1.3+spec-1.1.0 | MIT OR Apache-2.0 | active (toml-rs) | transitive (`toml`): date-time values (the sport format rejects them) | — |
| `serde_spanned` | 1.1.3 | MIT OR Apache-2.0 | active (toml-rs) | transitive (`toml`): byte spans of values, used for error positions; its serde feature is off | — |
| `winnow` | 1.0.5 | MIT | active (winnow-rs) | transitive (`toml_parser`): parser combinators | — |
| `toml_writer` | 1.2.0+spec-1.1.0 | MIT OR Apache-2.0 | active (toml-rs) | in `Cargo.lock` only (`toml`'s optional `display` feature, off) | not compiled |
| `gstreamer` | =0.25.4 | MIT OR Apache-2.0 | active (GStreamer project) | `notele-io` feature `file` (card M2-06, D-009): the file backend; links the LGPL GStreamer C libraries dynamically (see Native libraries) | built only with the `file` feature |
| `gstreamer-app` | =0.25.2 | MIT OR Apache-2.0 | active (GStreamer project) | `notele-io` feature `file`: `appsrc` / `appsink`, the frame hand-over to and from GStreamer | built only with the `file` feature |
| `gstreamer-video` | =0.25.4 | MIT OR Apache-2.0 | active (GStreamer project) | `notele-io` feature `file`: video caps, colorimetry and frame mapping | built only with the `file` feature |
| `atomic_refcell` | 0.1.14 | Apache-2.0 OR MIT | transitive, not assessed | transitive (`gstreamer`) | built only with the `file` feature |
| `cfg-expr` | 0.20.11 | MIT OR Apache-2.0 | transitive, not assessed | transitive (`system-deps`, build time) | built only with the `file` feature |
| `either` | 1.19.0 | MIT OR Apache-2.0 | transitive, not assessed | transitive (`itertools`) | built only with the `file` feature |
| `futures-channel` | 0.3.34 | MIT OR Apache-2.0 | transitive, not assessed | transitive (`gstreamer`, `glib`) | built only with the `file` feature |
| `futures-executor` | 0.3.34 | MIT OR Apache-2.0 | transitive, not assessed | transitive (`glib`) | built only with the `file` feature |
| `futures-macro` | 0.3.34 | MIT OR Apache-2.0 | transitive, not assessed | transitive (`futures-util`, build-time proc macro) | built only with the `file` feature |
| `futures-sink` | 0.3.34 | MIT OR Apache-2.0 | transitive, not assessed | transitive (`futures-channel`) | built only with the `file` feature |
| `gio-sys` | 0.22.11 | MIT | transitive, not assessed | transitive (`glib`: GIO C bindings) | built only with the `file` feature |
| `glib` | 0.22.11 | MIT | transitive, not assessed | transitive (`gstreamer`: GLib/GObject bindings) | built only with the `file` feature |
| `glib-macros` | 0.22.11 | MIT | transitive, not assessed | transitive (`glib`, build-time proc macro) | built only with the `file` feature |
| `glib-sys` | 0.22.11 | MIT | transitive, not assessed | transitive (`glib`: GLib C bindings) | built only with the `file` feature |
| `gobject-sys` | 0.22.9 | MIT | transitive, not assessed | transitive (`glib`: GObject C bindings) | built only with the `file` feature |
| `gstreamer-app-sys` | 0.25.4 | MIT | transitive, not assessed | transitive (`gstreamer-app`: C bindings) | built only with the `file` feature |
| `gstreamer-base` | 0.25.4 | MIT OR Apache-2.0 | transitive, not assessed | transitive (`gstreamer-app`, `gstreamer-video`) | built only with the `file` feature |
| `gstreamer-base-sys` | 0.25.4 | MIT | transitive, not assessed | transitive (`gstreamer-base`: C bindings) | built only with the `file` feature |
| `gstreamer-sys` | 0.25.4 | MIT | transitive, not assessed | transitive (`gstreamer`: C bindings) | built only with the `file` feature |
| `gstreamer-video-sys` | 0.25.4 | MIT | transitive, not assessed | transitive (`gstreamer-video`: C bindings) | built only with the `file` feature |
| `heck` | 0.5.0 | MIT OR Apache-2.0 | transitive, not assessed | transitive (`system-deps`, `glib-macros`, build time) | built only with the `file` feature |
| `itertools` | 0.15.0 | MIT OR Apache-2.0 | transitive, not assessed | transitive (`gstreamer`) | built only with the `file` feature |
| `kstring` | 2.0.5 | MIT OR Apache-2.0 | transitive, not assessed | transitive (`system-deps`, build time) | built only with the `file` feature |
| `muldiv` | 1.0.1 | MIT | transitive, not assessed | transitive (`gstreamer`: clock-time arithmetic) | built only with the `file` feature |
| `num-integer` | 0.1.47 | MIT OR Apache-2.0 | transitive, not assessed | transitive (`num-rational`) | built only with the `file` feature |
| `num-rational` | 0.4.2 | MIT OR Apache-2.0 | transitive, not assessed | transitive (`gstreamer`: fractions (frame rates)) | built only with the `file` feature |
| `option-operations` | 0.6.1 | MIT OR Apache-2.0 | transitive, not assessed | transitive (`gstreamer` (declares `MIT/Apache-2.0`, the old form of this expression)) | built only with the `file` feature |
| `pastey` | 0.2.3 | MIT OR Apache-2.0 | transitive, not assessed | transitive (`gstreamer`, build-time proc macro) | built only with the `file` feature |
| `pkg-config` | 0.3.34 | MIT OR Apache-2.0 | transitive, not assessed | transitive (`system-deps`, build time: finds the GStreamer development files) | built only with the `file` feature |
| `system-deps` | 9.0.1 | MIT OR Apache-2.0 | transitive, not assessed | transitive (the `-sys` crates, build time: checks the system library versions (GStreamer >= 1.24 with feature `v1_24`)) | built only with the `file` feature |
| `target-lexicon` | 0.13.5 | Apache-2.0 WITH LLVM-exception | transitive, not assessed | transitive (`cfg-expr`, build time) | built only with the `file` feature |
| `version-compare` | 0.2.1 | MIT | transitive, not assessed | transitive (`system-deps`, build time) | built only with the `file` feature |
| `windows-sys` | 0.61.2 | MIT OR Apache-2.0 | transitive, not assessed | in `Cargo.lock` only (a `glib`/`gstreamer` dependency for Windows) | not compiled on Linux or macOS |

## Native libraries and runtimes (system packages)

Approved for `scripts/bootstrap.sh` tier 2 at the Phase 0 gate (D-015). GStreamer is linked dynamically by `notele-io` with the `file` feature (card M2-06, D-026); the `ndi` feature (card M2-01, D-029) links nothing more and loads the NDI plugin and runtime at run time. Nothing else here is linked by the engine yet. Linking any other is a later card's decision and gets its own row update.

| Component | Version | Licence | How it is obtained | Flag |
|---|---|---|---|---|
| ONNX Runtime (CPU build) | 1.31.0 (spike) | MIT | the spike's `ort-sys` fetched it from pyke's CDN (`cdn.pyke.io`), SHA-256-checked against `ort-sys`'s `dist.tsv` | Microsoft's GitHub repo has been unavailable since about 2026-11-17 (docs/RESEARCH.md). Production binaries are pinned by hash or built from a pinned mirror (D-008, D-015). |
| `ffmpeg` command-line tool | host build | LGPL-2.1+ / GPL depending on build | `scripts/bootstrap.sh` tier 2 (test tooling: `prores_ks`), run as a **child process** over pipes, never linked; on the first-use workstation also the GPU keep-alive (`scripts/hil/gpu-keepalive.sh`, `h264_nvenc`, D-058), a separate process the engine never talks to | Not linked, so the binary carries no FFmpeg licence; a linked FFmpeg path would need an LGPL build (see Flagged). |
| GStreamer core, base, good, libav, tools | host packages, 1.24 or later (Ubuntu 24.04 ships 1.24.2) | LGPL-2.1+ | `scripts/bootstrap.sh` tier 2 (on CI the `--ci` set, D-026). `notele-io` feature `file` links `libgstreamer-1.0`, `libgstapp-1.0`, `libgstvideo-1.0` and `libgstbase-1.0` dynamically; the elements it uses (`filesrc`, `decodebin`, `videoconvert`, `capsfilter`, `qtmux`, `qtdemux`, `filesink`, from core, base and good, all LGPL; `avdec_prores` and `avenc_prores_ks` from gst-libav, LGPL) are loaded as plugins at run time | see Flagged: gst-libav loads the host's FFmpeg libraries |
| GStreamer NDI plugin `gst-plugin-ndi` (`ndisrc`, `ndisrcdemux`, `ndideviceprovider`), from gst-plugins-rs | 0.15.4 on the Mac worker host (part of Homebrew's `gstreamer` formula); on the Ubuntu 26.04 production host built from gst-plugins-rs at the tag and commit pinned in `scripts/build-gst-ndi.sh` (D-056 (e)) | MPL-2.0 | Present on macOS with Homebrew's `gstreamer`; on Linux built from source in user space by `scripts/build-gst-ndi.sh` (Ubuntu packages none) and installed to the user's GStreamer plugin directory; not in `scripts/bootstrap.sh`, not on CI. Loaded by GStreamer as a plugin at run time by `notele-io` feature `ndi` (card M2-01, D-029); nothing of it is linked or committed | MPL-2.0 is file-level copyleft: fine to load unmodified; a modified copy we ship would have to publish those files. Not a GPL licence, so D-009's GPL objection to `ndi-sdk-sys` does not apply |
| GStreamer AJA plugin (`ajasrc`, `ajasink`, `ajasrcdemux`, `ajasinkcombiner`), from gst-plugins-bad | the gst-plugins-bad release equal to the host's GStreamer (1.28.2 on the first-use workstation), pinned with its SHA-256 in `scripts/build-gst-aja.sh` (D-057 (c)) | LGPL-2.1+ | Built from source in user space by `scripts/build-gst-aja.sh` (Ubuntu does not package `libgstaja.so`), only that plugin, statically linked against libajantv2; installed to the user's GStreamer plugin directory; loaded as a plugin at run time (M4-09); nothing committed | LGPL: loaded dynamically, unmodified; a modified copy we ship would publish its source |
| libajantv2 (AJA NTV2 SDK) | release `ntv2_18_0_0`, commit pinned in `scripts/build-gst-aja.sh` | MIT | Fetched at the pinned release by `scripts/build-gst-aja.sh` (and by the M4-10 shim's build later); never committed (AGENTS.md rule 9) | none: MIT. Its two AJA tools (`ntv2enumerateboards`, `supportlog`) are built for the bench check only |
| NDI® runtime (`libndi`, from the NDI SDK or NDI Tools) | 6.x (the plugin loads `libndi.so.6` / `libndi.dylib`; the licence text read is SDK 6.3.2's) | proprietary (NDI SDK licence agreement) | Installed by hand on the recording host by whoever accepts NDI's licence (see Flagged); never committed, never fetched by a script. The plugin finds it through `NDI_RUNTIME_DIR_V6`, `NDI_RUNTIME_DIR_V5` or the loader's path; without it `record-ndi` exits 2 with "NDI unavailable" | see Flagged: NDI runtime |

## Models and datasets

No model weights are committed (docs/DECISIONS.md D-004), and no model or dataset is used by the engine yet. Rows go in a table here with columns Model or dataset, Version / checksum, Licence (SPDX only), Source, Why, Flag.

The one permitted committed model is a tiny (< 1 MiB) permissively licensed test fixture under `testdata/fixtures/models/`, which must be listed here; there is none yet.

## Build, CI and system tools (not linked)

| Component | Version | Licence | Maintenance status (checked 2026-11-28) | Why |
|---|---|---|---|---|
| Rust toolchain (rustc, cargo, rustfmt, clippy) | 1.100.1, pinned in `rust-toolchain.toml` | MIT OR Apache-2.0 | active, six-weekly releases | compiler and gate tools |
| `actions/checkout` | v7.0.1, pinned by commit SHA in `.github/workflows/ci.yml` | MIT | active (latest release on 2026-11-28) | CI checkout |
| Mesa lavapipe (software Vulkan) | distro package on the CI runner | MIT | active | GPU tests on CPU in CI (brief §6) |
| Vulkan loader, headers, `vulkaninfo` | distro packages | Apache-2.0 | active | wgpu's Vulkan backend; diagnostics |
| `nvidia-smi` | part of the NVIDIA driver package on the host | NVIDIA driver licence (proprietary utility) | ships with the driver | run as a child process by `notele-control`'s optional `[gpu]` watch and `scripts/hil/gpu-preflight.sh` to read the GPU memory clock (D-058); never linked, nothing of it committed |

The full system-dependency list, including candidates and vendor runtimes, is `scripts/bootstrap.sh --list` (tier 1 and the approved tier 2, D-015).

## Flagged: not adopted without Caleb's approval

| Item | Terms | Why it is flagged |
|---|---|---|
| FFmpeg builds configured `--enable-gpl` / `--enable-version3` | GPL-2.0+ / GPL-3.0+ | Linking makes the binary GPL-encumbered. Both current worker hosts' ffmpeg builds are of this kind (docs/STATUS.md). An LGPL build linked dynamically is the only form compatible with our licence. |
| GStreamer and its plugins | LGPL-2.1+ (per plugin; some plugins GPL) | Compatible when linked dynamically, but the shipped binary carries LGPL obligations. Check each plugin's licence before use. |
| gst-libav on distro builds (ProRes in the file backend) | LGPL-2.1+ plugin over the host's FFmpeg libraries, which Ubuntu, Fedora (`ffmpeg-free` aside) and Homebrew configure with `--enable-gpl` | The engine binary links only the GStreamer core libraries; `avdec_prores` / `avenc_prores_ks` reach FFmpeg's `libavcodec` through a plugin loaded at run time. Fine for development and CI. A shipped image (Phase 1 target box) must decide: an LGPL FFmpeg build under gst-libav, or v210-only file I/O (core, base and good need no FFmpeg). Raised to Caleb with card M2-06. |
| Vendor runtimes: NVIDIA driver, CUDA/TensorRT, Blackmagic Desktop Video (DeckLink), NDI | proprietary | Installed by hand on the host, never committed, never installed by `scripts/bootstrap.sh`. NDI is loaded dynamically and the app must run without it. Not flagged: the AJA driver (`ajantv2`, Dual MIT/GPL, from AJA's DKMS package `ajantv2-dkms`, MIT packaging), installed by Caleb as a tier-3 vendor runtime like the others (D-057 (e)). |
| NDI® runtime and SDK (for `record-ndi`, card M2-01, D-029) | NDI SDK licence agreement (6.3.2 text, read in the org's NDI licence research of 2026-10-30): free, royalty-free, no time limit; accepting it is part of installing it; Swedish law; NDI may end it on 30 days' notice | **Caleb accepts NDI's licence when he installs the runtime on the recording host** (macOS: NDI's runtime or NDI Tools installer; Linux: the full NDI SDK, which has no separate runtime package), and decides at download who the licensee is; no agent installs it or answers its prompt. Bench use for development is covered by the standard licence. Obligations that apply now: never commit or redistribute the SDK, `libndi` or NDI's documents (this repo is public); write "NDI®" and "NDI® is a registered trademark of Vizrt NDI AB" where NDI is first named in user-facing docs, with a link to https://ndi.video/ (done in docs/RUNBOOK.md and the `notele-io` NDI module). One clause to note at download: §3j limits use to "the precise purposes as expressly identified to NDI in writing". Not decided here, needed before anything ships with NDI (M4-07 and later): bundling `libndi` (EULA flow-down terms, NDI's licence file beside it, app-private folder), the NDI terms next to this repo's MIT/Apache licence (an open counsel question), the appliance exclusion if the target box is a locked appliance, and H.264/HEVC patent terms if an NDI HX source is ever received (this recorder takes only full-bandwidth NDI as delivered by the runtime). |

Research flags from card P0-B (GPL, AGPL and non-commercial code, models and datasets) are in `docs/RESEARCH.md`; none of them is adopted.

## Historical: Phase 0 stack spike (removed in M1-01)

The throwaway `spike/` workspace (card P0-C) was deleted by card M1-01; its code is in git history at tag `p0`, and its findings stay in docs/DECISIONS.md D-007 to D-012 and docs/STATUS.md. These rows record what it linked; none is in the engine's `Cargo.lock`, and an engine card that adopts one adds its own row above.

| Crate or item | Pinned version | Licence | Why (in the spike) |
|---|---|---|---|
| `wgpu` | =30.0.2 | MIT OR Apache-2.0 | GPU upload, render, composite, readback; Metal + Vulkan backends |
| `ort` | =2.0.0-rc.15 | MIT OR Apache-2.0 | ONNX Runtime bindings, CPU EP (release candidate, pinned exactly) |
| `gstreamer` | =0.25.4 | MIT OR Apache-2.0 | file I/O backend B; links LGPL GStreamer C libraries |
| `gstreamer-app` | =0.25.2 | MIT OR Apache-2.0 | appsrc / appsink |
| `gstreamer-video` | =0.25.4 | MIT OR Apache-2.0 | video frame mapping, colorimetry caps |
| `glam` | =0.34.3 | MIT OR Apache-2.0 | camera maths |
| `bytemuck` | =1.25.2 | Zlib OR Apache-2.0 OR MIT | Pod casts for GPU uniforms |
| `pollster` | =1.0.3 | MIT OR Apache-2.0 | block on wgpu futures |
| `anyhow` | =1.0.105 | MIT OR Apache-2.0 | spike error handling |
| `spike-unet-s.onnx` | SHA-256 `df193a901af3eea54c9a88229c8206cfa565c85d34ecbf4754a65eada401f7c4` | MIT OR Apache-2.0 | self-made, generated by the spike's `make_model.py` (seed 20261128), random weights, never committed |
| `onnx` 1.20.0, `numpy` 2.3.5 (Python) | pinned in the spike's `requirements.txt` | Apache-2.0; BSD-3-Clause | built the spike model; not linked or shipped |

The spike's transitive closure was 174 crates with `--all-features` (cargo-deny 0.20.2), all under or offering MIT, Apache-2.0 (incl. LLVM exception), BSD-2-Clause, ISC, Zlib, Unicode-3.0 or Unlicense, except `webpki-root-certs` (CDLA-Permissive-2.0, pulled in by `ort`'s TLS download). Nothing GPL, AGPL or non-commercial.
