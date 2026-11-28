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
