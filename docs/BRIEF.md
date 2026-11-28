# noTele: project brief

## Read this first

You are the agent team building **noTele**. This is the standing brief for the whole project.

- If you are planning or decomposing from this brief: put **Phase 0 only** on the board. Nothing from Phase 1 onward becomes a card until Caleb approves the Phase 0 gate. Later phases live in `docs/PLAN.md`, not in the triage column, because anything parked in triage can be decomposed and started automatically.
- If you are a worker on a card: your card and the repo's `AGENTS.md` govern your work. This brief is background.

## 1. Mission

Build a real-time augmented-reality graphics and telestration system for live sports, comparable in function to Ross Video's PIERO. It runs on Linux. The code lives in a **private** GitHub repository named `noTele`.

The first deliverable is one feature at broadcast quality: a virtual **down-and-distance line** on a live football camera. A yellow first-down line and a blue line of scrimmage that look painted on the field, stay locked to it while the camera pans, tilts and zooms, and sit underneath the players.

Everything after that (field-tied telestration, player effects, 3D replays, data graphics, more sports) runs on the same engine. Treat the line as the first graphic of a general engine, never as a special case.

Owner, operator and acceptance tester: **Caleb**, a broadcast engineer in a university athletics department. He is technical (broadcast, Linux, networking). Write to him at that level.

## 2. Rules that never bend

1. **Never air a wrong line.** Every frame carries a confidence score. When the camera solve is not trusted, the graphics fade out. A missing line is acceptable. A wrong or swimming line is not.
2. **The output clock is sacred.** A frame leaves on every tick at a fixed, known latency. If analysis runs late, use the predicted camera pose. Video is never frozen, dropped or delayed further because vision was slow.
3. **Video survives a crash.** The capture-to-output path runs separately from analysis and rendering, and keeps passing clean video while a supervisor restarts whatever died.
4. **Numbers, not "looks right".** Accuracy, jitter, latency and dropped frames are measured by tests and reported as values.
5. **No fake features.** Nothing stubbed is called done. Nothing simulated is reported as working on hardware.
6. **One engine.** Graphics are objects anchored to the field, the screen or a tracked object, all in one scene. A sport is data (field model, markings, rule graphics), not a code path.
7. **One coordinate convention.** Field, camera and image coordinates, units and the lens model are defined once in the spec, as shared types, before any math is written.
8. **Clean room.** Do not copy code, assets, UI or product names from Ross, Sportvision or anyone else. Record the license of every dependency, model and dataset in `THIRD_PARTY.md`. Prefer MIT, Apache and BSD. Flag GPL, AGPL and non-commercial terms to Caleb before adopting anything under them.
9. **Private.** The repo stays private. No footage, model weights or credentials in git.

## 3. Environment

Facts:

- House format is **1080p59.94** over 3G-SDI. ST 2110 is arriving in the plant, so keep the I/O layer open to it.
- The switcher downstream is a Ross Carbonite. Control is Bitfocus Companion with Stream Decks, so everything an operator can do must also be reachable through a documented HTTP and WebSocket API.
- Cameras are broadcast cameras (Grass Valley LDX, Ikegami UHK-X700) on tripods at fixed positions. Assume **no pan, tilt or zoom encoder data**. Image-based tracking is the primary method. Encoder input (FreeD) is a later, optional pose source behind the same interface. Moving cameras (handheld, cart, cable) are out of scope until Phase 4.
- Input is a clean camera feed with no graphics and no cuts, one channel per camera. Design for several channels sharing one game state. Build one first.
- Linux x86_64 is the only supported platform for v1. Keep the code portable where that costs nothing, and spend no effort on other platforms yet.

Assumptions to confirm with Caleb at the Phase 0 gate:

- Dev and bench machine: Framework 16 laptop, NVIDIA RTX 5070, Linux (CachyOS or Fedora, Wayland session).
- Production machine, GPU and SDI card: not chosen. Assume a Blackmagic DeckLink card until told otherwise.
- I/O priority: (1) video files and image sequences, for development and CI; (2) SDI; (3) NDI; (4) ST 2110.
- Output: the camera with graphics composited in, at a fixed delay, is the default. Separate fill and key is an option, and it only lines up if the camera feed is delayed by the same amount downstream.

## 4. What the engine does on every frame

1. **Ingest** the frame to the GPU. Keep a 10-bit YUV 4:2:2 path with correct colour handling from input to output.
2. **Solve the camera.** The camera position and roll are fixed and calibrated once per venue. Each frame, estimate pan, tilt, focal length and lens distortion from the field markings (yard lines, sidelines, hash marks, yard numbers, logos), plus frame-to-frame motion for shots where few markings are visible. Yard lines repeat every five yards and look identical, so work out which is which from numbers, logos, hash geometry, tracking continuity or an operator seed. Filter over time. Output a pose and a confidence.
3. **Place graphics** in field coordinates on a 3D field model. Many fields are crowned, so the model is 3D from day one (a flat field is crown zero). Project through the camera and lens model.
4. **Build the occlusion matte.** For each pixel, decide whether it is paintable field (turf and field paint) or something in front of it (players, officials, ball). Start with a colour keyer using include and exclude palettes, tunable live and saved per venue and lighting condition. Keep the matte a replaceable stage so a segmentation model can assist later (green uniforms, snow, hard shadows).
5. **Composite** under the matte with soft edges, correct perspective width and a blend that lets turf texture show through. Output on the clock.
6. **Pass through** audio and ancillary data (timecode, captions) with the same delay.

Read these before designing, and verify them instead of trusting this list:

- G. A. Thomas, "Real-Time Camera Tracking using Sports Pitch Markings", BBC R&D White Paper 168. This is the research line behind PIERO's tracking.
- Public descriptions of how the Sportvision first-down line worked: a 3D field model per venue, colour palettes, operator-entered line position.
- Field-registration work with public code or data: Nie et al., WACV 2021 (includes American football); TVCalib; PnLCalib; "No Bells, Just Whistles"; BroadTrack. Most of it targets soccer.

## 5. Stack: defaults to prove, not orders

- **Rust** for everything in the live path, as one Cargo workspace with clean seams: core (math, field and camera models); vision (detect, solve, track); matte; render (scene and compositor); io (traits first, then file, SDI, NDI); engine (clock, pipeline, supervision); api; app (operator UI); tools (synthetic generator, annotator, benchmarks).
- **Python** only offline, for training and data tooling. Models ship as ONNX. No Python at runtime.
- **C and C++** only as thin FFI around vendor SDKs.
- GPU work goes through `wgpu` on Vulkan so it stays vendor-neutral. Inference goes through ONNX Runtime (`ort`) with a selectable execution provider and a CPU fallback.
- The operator UI needs low-latency video with overlays and, later, touch drawing. Prefer a native GPU toolkit over a webview. Decide in the spike.
- Known traps. The `decklink` crate has had a single release, in 2023, so treat it as unmaintained and compare GStreamer's DeckLink elements (through `gstreamer-rs`) against a thin shim over the DeckLink SDK. `ort` 2.0 has been shipping as release candidates, so pin exact versions. Load the NDI runtime dynamically and run cleanly without it.
- Never write against a crate API from memory. Pin the version, then read its docs or source.
- Rust is Caleb's assumption, not a requirement. If the Phase 0 spike shows Rust blocking something that matters, bring him the evidence and an alternative before changing course.

## 6. Proving it works

You have no camera, no SDI card and possibly no GPU. Verification is built in three layers, in this order:

1. **Synthetic ground truth.** A generator renders a football field (lines, hashes, numbers, logos, end zones, turf variation, shadows) from a parametric camera with lens distortion, adds moving occluders, motion blur and noise, and writes frames plus the exact camera parameters and exact mattes. Every vision and matte feature is scored against it in CI.
2. **Real footage.** Caleb supplies clean camera clips from his venue. They live outside git under `testdata/real/`, with a manifest and checksums in git. Build a small annotation tool early so a few frames per clip get ground-truth field points.
3. **Hardware in the loop.** One-command scripts that Caleb runs on the real machine (SDI loopback latency, dropped frames, soak) and that write a report file he can hand back.

Starting targets. Tighten or relax them with evidence in `docs/ACCEPTANCE.md`:

- Solver accuracy at the line: 1 px RMS or better on synthetic, 2.5 px RMS or better on annotated real frames, at 1080p.
- Jitter with a static camera: under 0.25 px RMS from frame to frame.
- **Wrong-line frames: zero.** That means any frame showing a line more than 6 inches on the field from truth. Test it with shots that should gate off: crowd, tight shots with no markings, whip pans.
- Re-acquire within 1 second of returning to a usable shot.
- Latency: constant, measured to the frame, 5 frames or fewer from input to output.
- Zero dropped or repeated frames in a 4-hour soak.

CI runs on Linux on every push: format, clippy with warnings as errors, and tests on CPU with a software rasterizer. Keep it lean and run heavy benchmarks on demand. Every card that changes the picture attaches a contact sheet of composited frames so a reviewer and Caleb can see the result.

## 7. Roadmap

Every milestone ends runnable, tagged in git, and with a "how to try it" section in the README.

**Phase 0: groundwork.** See section 9. Gate: Caleb approves.

**Phase 1: Down & Distance v1.** Scope: American football, fixed cameras, 1080p59.94 SDR, one camera channel proven.

- **M1** Field and camera math, synthetic generator. *Done when* one command produces the synthetic clip set with ground truth, and the true camera draws a line that matches the rendered field within 0.1 px.
- **M2** Line on real footage, calibrated by hand, offline. *Done when* annotated frames from Caleb's clips meet the accuracy target and the keyer keeps players in front of the line.
- **M3** Automatic tracking and confidence gating. Locking on with no operator input is the goal, and an operator seed is the fallback. *Done when* the section 6 targets pass on synthetic and real clips.
- **M4** Real-time engine and live I/O. File to file faster than real time first, then SDI and NDI once hardware is available. *Done when* it holds 1080p59.94 at fixed latency through SDI, video continues when analysis is killed and graphics recover within 2 seconds, and the soak passes.
- **M5** Operator app. Venue and camera setup wizards; field presets for NCAA, NFL and high school with dimensions taken from the rule books; live palette tuning; keypad and hotkey entry of ball position, direction and distance; first-down and scrimmage lines; goal-to-go (no first-down line); fourth-down colour; red-zone tint; nudge; take and out with fades; preview and program; show files; control API. *Done when* Caleb runs a recorded half from the UI and a Stream Deck without editing a config file.
- **M6** Hardening and packaging. Versioned settings with atomic writes, diagnostics bundle, installer, and a game-day runbook that includes how to bypass the system.

**Phase 2: field-tied toolkit and telestrator.** Arrows, zones, distance markers, logos, text, team line-ups and virtual ads on the field; freehand and shape telestration; clip workflow (import or rolling record, pause, scrub, keyframe, play out); effect presets and timeline; touchscreen and tablet control.

**Phase 3: player-aware effects.** Detection and tracking with field positions; spotlight, ring, trail and name tag that follow a player; speed and distance; virtual runs; formation lines; segmentation-assisted matte.

**Phase 4: 3D, data and reach.** Virtual stadium and tactical-board replays, fly between cameras, moveable and removable players, data-driven graphics from stat and tracking feeds, scoreboard-assisted down and distance, encoder input, moving cameras, more sports, ST 2110, UHD and HDR.

Each later phase gets its own spec and gate before any cards are created.

## 8. How the team works

- **Orchestrator** plans, decomposes, links, assigns and checks gates. It does not implement.
- **Lanes** to map onto the existing profile roster: architecture; vision and math; GPU render; video I/O and real-time; operator UI; ML and data; QA; review. If no profile fits a lane, raise a needs-input block instead of assigning a poor fit.
- **Cards** hold one outcome each. The body is the acceptance criteria, the exact commands that prove them, the crates in scope and the spec sections that apply. Workers cannot see sibling cards, so shared decisions go in the repo docs and are referenced from every card that depends on them.
- **Workspaces.** Every code card works in a git worktree of the repo on its own branch. Never use a scratch workspace for code, because scratch is deleted when the card completes. Use a shared compiler cache so each worktree does not rebuild everything.
- **Merging.** Main always builds. Changes land by reviewed pull request with CI green. The reviewer runs the commands and does not accept the summary. If two branches conflict, a third profile reconciles them.
- **Interfaces first.** No parallel implementation until Phase 0 has fixed the shared types and crate boundaries.
- **Follow-up work** is a new card that references the finished one, not a reopened card.
- **System dependencies** are installed by one bootstrap script in the repo, agreed with Caleb once. No ad hoc system installs.
- **Handoffs** list changed files, verification commands with their results, measured values and remaining risks.
- **When blocked,** try two reasonable alternatives, write up what was tried in `docs/STATUS.md`, raise a needs-input block if the decision is Caleb's (hardware, footage, licenses, scope), and keep working on unblocked cards. Never drop scope silently.
- **Messaging Caleb.** Phase gates, needs-input blocks, hardware test requests and failures he must act on. No progress chatter.
- **Living documents:** `AGENTS.md`, `docs/SPEC.md`, `docs/PLAN.md`, `docs/DECISIONS.md`, `docs/ACCEPTANCE.md`, `docs/RESEARCH.md`, `docs/STATUS.md`, `docs/RUNBOOK.md`, `THIRD_PARTY.md`.
- **Context file.** Keep exactly one, `AGENTS.md` at the repo root. Keep it short: sections 2 and 8 of this brief plus the coding conventions. Only one project context file is loaded per session and `HERMES.md` outranks `AGENTS.md`, so a stray one would replace it. Write it as plain markdown with no HTML comments, hidden elements or commands that read secret files, or the whole file is rejected.

## 9. Phase 0, in order

1. Report the environment you are running in (OS, CPU, GPU, toolchains, GitHub access, disk) in `docs/STATUS.md`. If it is not Linux or has no GPU, say what that limits.
2. Create the private repo, the workspace skeleton, CI, the bootstrap script and `AGENTS.md`. Confirm the repo is private.
3. Write `docs/RESEARCH.md`: prior art, candidate crates, models and datasets, each with its license and maintenance status.
4. Run a timeboxed stack spike: video file in, a projected line composited on the GPU, video file out, faster than real time at 1080p59.94, with one ONNX model in the loop, plus a comparison of the I/O options. Record the outcome in `docs/DECISIONS.md`.
5. Write `docs/SPEC.md` (architecture, conventions, shared types, per-stage time budgets, failure behaviour), `docs/PLAN.md` (milestones as a card graph) and `docs/ACCEPTANCE.md`.
6. Send Caleb the gate package: the decisions made, the open questions, and exactly what you need from him. Then stop until he approves.

## 10. What to ask Caleb at the gate

- The production machine, GPU and SDI card, and whether this team's workers have a GPU.
- Test footage: clean clips from each game camera covering wide and tight shots, pans, both ends of the field, the midfield logo, day, night and shadow.
- Camera positions and lenses, and whether any head or lens can supply encoder data.
- Field details: surface, crown if known, paint and logo layout, or permission to measure.
- Composited output, fill and key, or both.
- Which cameras need the line for the first live use, and the date he wants it on air.