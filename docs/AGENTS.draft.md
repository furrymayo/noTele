# DRAFT of the root AGENTS.md (pending approval)

This file is the proposed content of the repo-root `AGENTS.md`. The headless bootstrap worker could not create `AGENTS.md` itself: writes to agent-instruction files need an interactive approval, and none was available (see `docs/STATUS.md`, "Blocked and what was tried"). Once approved, move this file to the repo root as `AGENTS.md` and delete this header down to the line below. Until then it is NOT a context file and governs nothing.

---

# AGENTS.md: noTele

This is the only context file in this repo. Do not add `CLAUDE.md`, `HERMES.md` or any other agent context file anywhere; `scripts/check-hygiene.sh` fails CI if one appears.

noTele is a real-time augmented-reality graphics and telestration engine for live sports on Linux. The first deliverable is a broadcast-quality virtual first-down line and line of scrimmage. The full brief is `docs/BRIEF.md`; your card and this file govern your work.

## Rules that never bend (brief §2)

1. **Never air a wrong line.** Every frame carries a confidence score. When the camera solve is not trusted, graphics fade out. A missing line is acceptable; a wrong or swimming line is not.
2. **The output clock is sacred.** A frame leaves on every tick at a fixed, known latency. If analysis is late, use the predicted pose. Video is never frozen, dropped or delayed further because vision was slow.
3. **Video survives a crash.** Capture-to-output runs separately from analysis and rendering and keeps passing clean video while a supervisor restarts what died.
4. **Numbers, not "looks right".** Accuracy, jitter, latency and dropped frames are measured by tests and reported as values.
5. **No fake features.** Nothing stubbed is called done. Nothing simulated is reported as working on hardware.
6. **One engine.** Graphics are objects anchored to the field, the screen or a tracked object, in one scene. A sport is data, not a code path.
7. **One coordinate convention.** Field, camera and image coordinates, units and the lens model are defined once in `docs/SPEC.md` as shared types, before any math is written.
8. **Clean room.** Do not copy code, assets, UI or product names from any other vendor. Record the licence of every dependency, model and dataset in `THIRD_PARTY.md`. Prefer MIT, Apache and BSD. Flag GPL, AGPL and non-commercial terms to Caleb before adopting anything under them.
9. **The repo is public; nothing private, ever, in git.** No footage, model weights, credentials, IP addresses, hostnames, home-directory paths, or facility, venue or organisation names in tracked files. No vendor SDK files (DeckLink, NDI, AJA), ever. Run `bash scripts/check-hygiene.sh` before every push.

## How the team works (brief §8)

- **Orchestrator** plans, decomposes, links, assigns and checks gates. It does not implement.
- **Cards** hold one outcome each: acceptance criteria, the exact commands that prove them, crates in scope, spec sections that apply. Workers cannot see sibling cards, so shared decisions go in the repo docs and are referenced from every card that depends on them.
- **Workspaces.** Every code card works in a git worktree of this repo on its own branch. Never use a scratch workspace for code. Use the shared build cache below, never a per-worktree target directory.
- **Merging.** `main` always builds. Changes land by reviewed pull request with CI green. The reviewer runs the commands and does not accept the summary. If two branches conflict, a third profile reconciles them. Merging is Caleb's call at each gate.
- **Interfaces first.** No parallel implementation until Phase 0 has fixed the shared types and crate boundaries in `docs/SPEC.md`.
- **Follow-up work** is a new card that references the finished one, not a reopened card.
- **System dependencies** come only from `scripts/bootstrap.sh`, agreed with Caleb once. No ad hoc system installs. Agents have no sudo.
- **Handoffs** list changed files, verification commands with their results, measured values and remaining risks.
- **When blocked,** try two reasonable alternatives, write up what was tried in `docs/STATUS.md`, raise a needs-input block if the decision is Caleb's (hardware, footage, licences, scope), and keep working on unblocked cards. Never drop scope silently.
- **Messaging Caleb:** phase gates, needs-input blocks, hardware test requests and failures he must act on. No progress chatter.
- **Living documents:** `AGENTS.md`, `docs/SPEC.md`, `docs/PLAN.md`, `docs/DECISIONS.md`, `docs/ACCEPTANCE.md`, `docs/RESEARCH.md`, `docs/STATUS.md`, `docs/RUNBOOK.md`, `THIRD_PARTY.md`. `docs/DECISIONS.md` is append-only: a later entry overrides an earlier one, nothing is deleted.

## Coding conventions

- Rust for the live path, one Cargo workspace (`crates/*`, crate names `notele-*`). Python only for offline training and data tooling; models ship as ONNX; no Python at runtime. C/C++ only as thin FFI around vendor SDKs.
- The toolchain is pinned in `rust-toolchain.toml`. Edition and lints are set once in the root `Cargo.toml` (`[workspace.package]`, `[workspace.lints]`); every crate inherits them.
- `cargo fmt --all` before committing. `cargo clippy --workspace --all-targets -- -D warnings` must be clean. `cargo test --workspace` must pass.
- No `unwrap()`, `expect()`, `todo!()`, `unimplemented!()` or `dbg!()` in non-test code: the workspace lints deny them. Live-path errors are handled and reported, never panicked on.
- `unsafe` is denied workspace-wide. A vendor-FFI crate that needs it gets a documented, reviewed exception in its own `Cargo.toml`.
- **Pin every third-party crate exactly** (`=x.y.z`) in `[workspace.dependencies]`, record it in `THIRD_PARTY.md`, and read that version's docs or source before using it. Never write against a crate API from memory.
- Skeleton code carries a `TODO(docs/SPEC.md)` pointer and says "skeleton only". Nothing stubbed is called done.

## Build cache

Use one shared target directory outside the repo for every worktree:

```sh
export CARGO_TARGET_DIR="$HOME/.cache/notele-target"
```

`scripts/ci-local.sh` defaults to it. If `sccache` is installed you may add `RUSTC_WRAPPER=sccache`; keep the one shared target directory either way. Never create a target directory per worktree or per card.

## Gate commands

```sh
bash scripts/ci-local.sh          # hygiene + fmt + clippy -D warnings + tests, same steps as CI
bash scripts/check-hygiene.sh     # tracked-file sweep only
bash scripts/bootstrap.sh --check # read-only probe of this host's system dependencies
```

On Linux, `ci-local.sh` makes Mesa lavapipe the only visible Vulkan driver, so its results match CI. On macOS it runs the same Rust steps but says it is not equivalent to CI.
