# Specification

Owned by card P0-D (brief §9.5). Status: **proposal, pending the Phase 0 gate.** Written before any domain code (brief §2.7, §8 "Interfaces first"). Nothing in it is implemented; the shared types it names compile in `crates/core`, `crates/io` and `crates/matte` as types and signatures only.

How to read it:

- **Must**, **never** and **always** are binding on every card. *Should* is the default unless a card records a reason in `docs/DECISIONS.md`.
- Section numbers are stable. Code doc comments cite them (`SPEC §4.6`); renumbering is a breaking change.
- The Rust types in `crates/core/src` are normative for names, fields and units. This document is normative for behaviour. A disagreement between the two is a bug: fix both in one pull request.
- Every number here is a design value unless it says "measured". Measured values name their host and evidence class (§17.3). None of the timing budgets has been measured on the target yet (docs/STATUS.md, "Stack spike").

Contents: 1 Scope · 2 Overview · 3 Processes and fault domains · 4 Coordinate convention · 5 Output clock and latency · 6 Video, colour, audio, ancillary · 7 Tracking contract · 8 Confidence and gating · 9 Scene and sport data · 10 Matte · 11 Compositor and layer · 12 I/O traits · 13 IPC · 14 Control API · 15 Failure behaviour · 16 Crates and dependency direction · 17 Observability and evidence · 18 Patent and licence awareness · 19 Traceability · 20 Left open on purpose

## 1. Scope

Phase 1 (docs/PLAN.md M1 to M6): American football, cameras on fixed tripods, 1080p59.94 SDR, one camera channel proven, designed for several channels sharing one game state. First graphics: a first-down line and a line of scrimmage, then the M5 rule graphics. All of it runs on one general engine (brief §1, §2.6).

Not in Phase 1: moving cameras, encoder (FreeD) input, telestration, player tracking, UHD/HDR, ST 2110 implementation. The interfaces below leave room for each of them without a new code path.

Platform: Linux x86_64 with an NVIDIA GPU is the only supported target (brief §3). Code stays portable where that costs nothing: the IPC in §13 uses POSIX shared memory and Unix sockets, which also run on the macOS worker host for development.

## 2. Overview

```text
             +-------------------------- video core (no GPU, no ML) ---------------------------+
live/file -> | capture -> frame ring ------------------------------- delay line -> mix -> out | -> live/file
  in         |               |  (shared memory, read-only to others)               ^         |   out
             +---------------|-----------------------------------------------------|---------+
                             |                                                     | layer ring
                  +----------+-----------+                                         | (fill + key, per frame)
                  v                      v                                         |
          +---------------+    PoseEstimate     +------------------------------------+
          | analysis      | ------------------> | render: scene + matte + verifier   |
          | detect, solve,|   (latest wins)     | + gate + layer (GPU)               |
          | identity,     |                     +------------------------------------+
          | filter (GPU)  |                                   ^ SceneSnapshot, presets, thresholds
          +---------------+                                   |
                                                    +-----------------+   HTTP + WebSocket
          supervisor: runs analysis, render and --> | control (show,  | <------------------- Companion,
          control; watches the video core (§3.3)    | game state, API)|                      operator app
                                                    +-----------------+
```

Per frame (brief §4): "live" in the diagram is NDI first, then SDI (§12.2). The video core captures the frame into shared memory. Analysis and render read it independently. Analysis estimates the camera pose and its uncertainty. Render takes the newest pose estimate, predicts it to this frame if it is older, draws this frame's graphics under the occlusion matte, checks them against the frame (verifier), applies the confidence gate and publishes a fill-and-key layer. The video core mixes the layer into the delayed frame if it arrived in time and outputs on the clock. Audio and ancillary data ride in the same ring slot as the picture, so they get the same delay.

## 3. Processes and fault domains (brief §2.3)

### 3.1 Processes

| Process | Binary (crate) | Does | GPU | Real-time priority |
|---|---|---|---|---|
| video core | `notele-video` (`notele-engine`) | owns the I/O devices, the output clock, the frame ring and delay line, the mixer, audio and ancillary passthrough; runs in its own systemd unit per channel, not under the supervisor (§3.3) | **never** | yes (§3.4) |
| analysis | `notele-analysis` (`notele-vision`) | marking detection, camera solve, line identity, temporal filter; publishes `PoseEstimate` | yes (wgpu, ort) | no |
| render | `notele-render` (`notele-render`) | applies scene snapshots, predicts the pose to each frame, matte, graphics, verifier, gate; publishes the layer | yes (wgpu) | no |
| control | `notele-control` (`notele-api`) | show, venue and game state; sport rule evaluation; HTTP and WebSocket API; persistence | no | no |
| supervisor | `notele-supervisor` (`notele-engine`) | spawns, watches and restarts analysis, render and control; watches the video core but never starts, stops or signals it (§3.3) | no | no |
| operator app | `notele-app` (`notele-app`) | UI client of the control API; preview video from shared memory | yes (egui on wgpu) | no |

Each runs as its own OS process. Analysis and render are separate processes so that the heavier, ML-carrying analysis can crash without taking the render down: graphics then fade on prediction instead of vanishing (§15). The price is that two processes share one GPU; §5.5 names that risk and how it is measured.

### 3.2 What keeps clean video on air

The video core is the only process in the program path. It is kept small on purpose: no GPU context, no ML runtime, no network listener except a local control socket (§13.4), no allocation on its real-time threads after start-up. It never waits on another process: a layer that is not complete at the layer deadline (§5.3) is skipped and that frame goes out clean. So any failure of analysis, render, control, the app, the supervisor or the GPU leaves the output ticking with clean video at the same fixed latency (§15).

The video core itself is the remaining single point of failure in composited mode. Its failure behaviour and the operational bypass are in §15 (row V1) and `docs/RUNBOOK.md`. In fill-and-key mode (§11.4) a video-core failure removes only the key, and the switcher shows the clean camera.

### 3.3 Supervisor and systemd units

- **Units.** systemd runs two kinds of unit, both pulled in by `notele.target`:
  - `notele-video@<channel>.service`, one per channel (templated): the video core of that channel and nothing else. `Restart=always`, `RestartSec=0`.
  - `notele-supervisor.service`: the supervisor, which spawns control and, per channel, render and analysis as its own children, inside its own cgroup. `Restart=always`.

  Both set `StartLimitIntervalSec=0`, so systemd never stops restarting them (its default start limit gives up after 5 starts in 10 s). On the production machine they are system units installed by M6-03, under a system user; on the bench box the same files run as user units (`systemctl --user`), which have the same cgroup behaviour.
- **Why the video core is not the supervisor's child.** With systemd's default `KillMode=control-group`, every process in a unit's cgroup is killed when the unit stops or restarts, including when its main process dies and `Restart=` brings it back. A separate process group or a missing parent-death signal does not take a process out of the cgroup. A video core spawned by the supervisor would therefore die on `systemctl restart notele-supervisor` and on every supervisor crash. `KillMode=process` on the supervisor unit was rejected: systemd would then leave every child, hung ones included, behind across supervisor restarts, and clean shutdown would depend on our code (D-013).
- **No dependency that carries a stop or restart across.** A video unit has no `PartOf=`, `BindsTo=`, `Requires=` or `Requisite=` on the supervisor unit, and the supervisor unit refers to video units only through `Wants=` and `After=`. Stopping, restarting or crashing either side therefore never stops the other. The installer (M6-03) ships the unit files; a CI check lints them for exactly these rules (T-CRASH, static part).
- **Shared memory outlives the processes.** The rings and status blocks (§13) are POSIX shared memory in the host's `/dev/shm`. No notele unit sets `PrivateDevices=` (a private `/dev` hides the GPU and SDI device nodes and replaces `/dev/shm`), `RemoveIPC=yes` or `DynamicUser=` (both delete the unit user's POSIX shared memory when the unit stops). The service user is a system user, because logind's default `RemoveIPC=yes` deletes a regular user's shared memory when its last session ends. M6-03 checks these settings against the installed systemd version.
- **The supervisor and the video core.** The supervisor never starts, stops or signals a video core; systemd restarts a video core that exits. The supervisor finds each video core through its status block (§13.3: pid, `RunId`, heartbeat), reports it, and raises an alarm when its heartbeat is older than 250 ms or a new `RunId` appears (a restart). It starts a channel's render and analysis once that channel's video-core status block is live, and re-attaches them to the new frame ring after a video-core restart. A hung video core (process alive, heartbeat stale) is an alarm only in Phase 1. Whether a systemd watchdog (`WatchdogSec=`) should kill it is decided in M4-05 from the T-VCORE values, because it trades a frozen output for a restart gap.
- **Supervisor crash or restart.** systemd kills the supervisor's cgroup (control, render and analysis) and starts the supervisor again, which spawns them again. The video core, in its own unit, keeps running: output keeps ticking with clean video at the same latency, graphics are cut (as row R1) and come back through warm start, hysteresis and fade-in inside the same 2 s target, and operator commands fail until control is back (§15 row S1, T-CRASH).
- Liveness: every process writes a heartbeat (counter, last `FrameId`, state, monotonic time) into its status block (§13.3) every frame, or every 100 ms if it is not frame-driven. Process exit is detected at once through `pidfd` (Linux) or `SIGCHLD`. A process is **hung** when its heartbeat is older than 250 ms (analysis, render) or 1 s (control). A hung child of the supervisor is killed with `SIGKILL` and treated as exited (for the video core, see above).
- Restart policy for the supervisor's children: restart at once; if it exits again within 10 s, back off 0.5 s, 1 s, 2 s, then 5 s repeatedly. The supervisor never stops restarting a process, and it raises an alarm (§17) after the third restart in 60 s.
- Warm start: analysis restores the last published `PoseEstimate` from the status blocks, which outlive the processes (§13.3), so after a crash it re-locks by continuity instead of a global search (§7.4). Model files and GPU kernels (for example TensorRT engine caches) are prepared at install time, never at restart, so that restart fits the 2 s recovery budget of M4 (§15, ACCEPTANCE T-CRASH).
- Hot standby (option, decided by measurement in M4-05): if a measured analysis restart is longer than 1.0 s, the supervisor keeps a second analysis process initialised and idle, and switches the pose channel to it on failure.

### 3.4 Real-time behaviour of the video core

- Threads: capture, output (driven by the output device's tick), and mix. Each runs `SCHED_FIFO` (through `rtkit` or `CAP_SYS_NICE`, set up by the installer, never by agents), pinned to cores kept free of the GPU processes. Memory is locked (`mlockall`) and pre-allocated at start-up.
- Real-time threads never block on I/O, locks held by non-real-time code, logging or allocation. Logs and metrics leave through bounded lock-free queues; when a queue is full, entries are dropped and the drop is counted.
- GPU processes run at normal priority. They are the ones that may be late; the clock does not wait for them.

### 3.5 Clock modes

| Mode | Used for | Rule |
|---|---|---|
| `RealTime` | NDI and SDI, and file I/O when measuring timing (T-RTFILE, T-LAYER) | Deadlines of §5.3 apply. Nothing waits for a late stage. |
| `Offline` | file to file in CI and accuracy work | Every stage waits for its input, so results are deterministic and independent of host speed. A test can inject lateness (for example "analysis result for frame N arrives after frame N+3 is rendered") to exercise the prediction and gate paths deterministically. |

Timing numbers are only ever taken in `RealTime` mode (§17.3). An `Offline` run proves correctness, never real time.

### 3.6 Channels

A channel is one camera feed: one video core, one analysis and one render process, all keyed by `ChannelId`. Channels share one control process and one game state; each channel gets its own `SceneSnapshot` (the same rule graphics, its own camera). Phase 1 proves one channel. Nothing in the design is per-machine singleton except control and the supervisor.

## 4. Coordinate convention (brief §2.7)

Defined once here; the types are in `crates/core/src/{geometry,field,camera}.rs`. Every crate uses them. No crate defines its own camera, pose, point or lens type (T-CONV).

Units: metres, radians, pixels, frames. CPU geometry is `f64`. Sport units (yards, feet) exist only in sport data (§9.3) and are converted to metres when the data is loaded.

### 4.1 Field frame

- Right-handed, metres.
- **Origin:** on the playing surface at the centre of the field: the intersection of the transverse centre line (the 50-yard line in football) and the longitudinal centre line halfway between the sidelines.
- **Reference sideline:** chosen once per venue and recorded in the venue file (§9.2); normally the sideline the main camera platform is on.
- **+x:** along the length of the field, toward the end that is on the right of an observer standing on the reference sideline and facing the field.
- **+y:** across the field, away from the reference sideline.
- **+z:** up.

Mapping from sport positions to `x` is data (§9.3). For football the sport file states that the goal line on the `-x` end is at `x = -45.72 m` (50 yd) and yard positions map linearly at 0.9144 m per yard.

### 4.2 Playing surface (crown)

The field is a 3D surface `z = h(x, y)` from day one (brief §4.3). Markings and field-anchored graphics are defined by their `(x, y)` only (`SurfacePoint`) and always take `z` from the surface, so they drape on it.

| Model | Definition | Use |
|---|---|---|
| `Flat` | `h = 0` | synthetic tests; fields known to be flat |
| `Crown` | `h(x, y) = -c * (y / w)^2`, `c` = crown height (centre above sideline), `w` = centre-to-sideline distance | the default for a crowned field; `c = 0` is the flat field |
| `Grid` | heights surveyed on a regular grid, bilinear interpolation | a survey shows the field is not a clean parabola |

The origin is on the surface (`h(0, 0) = 0`), so a crowned field has negative `z` toward the sidelines. Outside the model's `FieldExtent` the height is clamped to the nearest edge point. Crown values (docs/RESEARCH.md §5): none in the NCAA or NFL rules; NFHS recommends 1/4 in per foot on natural grass (about 20 in of rise); NFL guidance (non-binding) is a 0.25 to 1 % subgrade slope. So a crown is per venue and unknown until surveyed: it is measured by survey or fitted at venue calibration (M2-03), and `Flat` is never assumed for a real venue without evidence.

### 4.3 Camera frame

Origin at the projection centre (entrance pupil). `+x` right, `+y` down, `+z` forward along the optical axis. A point is in front of the camera when `z > 0`. This is the usual computer-vision convention and the spike's (spike/src/camera.rs).

### 4.4 Image frame

- Pixels of the full active raster (1920 x 1080), as seen through the lens (distorted).
- Origin at the **top-left corner of the top-left pixel**; `u` right, `v` down.
- Pixel `(column i, row j)` covers `[i, i+1) x [j, j+1)`; **its centre is `(i + 0.5, j + 0.5)`.** The raster spans `[0, 1920] x [0, 1080]`; its geometric centre is `(960.0, 540.0)`.
- 4:2:2 chroma: chroma sample `k` of a row is co-sited with luma sample `2k`, so its centre is at `u = 2k + 0.5` (§6.1).
- Normalised image coordinates (`NormalisedPoint`) are the undistorted `x = X/Z`, `y = Y/Z` of a camera-frame point.

### 4.5 Camera pose parameterisation

**Fixed per venue camera** (`CameraMount`), solved once at venue calibration (M2-03) and constant for the show:

- `rotation_centre`: the point the head pans and tilts about, field frame.
- `attitude` (`roll_rad`, `pitch_rad`): how the pan axis deviates from vertical. Brief §4.2's "roll". The head frame `H` is the field frame rotated by `M = R_y(roll) * R_x(pitch)`, with `R_a(t)` a right-handed rotation by `t` about field axis `a`. A level head has `M = I`.
- `nodal_offset_m`: distance from the rotation centre to the projection centre along the optical axis (positive forward). Constant over zoom in Phase 1. A zoom lens's entrance pupil moves with zoom; card M3-02 measures the residual this leaves, and if it exceeds 0.25 px on the synthetic or real suites it becomes a per-focal table in the lens profile (a recorded decision, not a silent change).

**Per frame** (`CameraPose`):

- `pan_rad`, `tilt_rad`, `focal_px` (`Ptz`), and the `RadialDistortion` used for that frame.
- Viewing direction in `H`: `f_H = (sin p * cos t, cos p * cos t, -sin t)`. Pan zero and tilt zero look along `+y`; positive pan turns toward `+x`; positive tilt looks down.
- Camera axes in `H`: right `r_H = (cos p, -sin p, 0)`; down `d_H = f_H x r_H`; forward `f_H`. There is no per-frame roll: roll is fixed (attitude).
- Field-to-camera rotation: `R = [r_H; d_H; f_H] * M^T` (rows), so `X_C = R * (X_F - C)`.
- Projection centre: `C = rotation_centre + nodal_offset_m * (M * f_H)`.

The focal length is in pixels of the active raster with square pixels. Zoom is filtered in `ln(focal_px)` (§7.5).

Encoder input (FreeD, Phase 4) supplies the same `Ptz` values from a different source behind the same `PoseEstimate` interface.

### 4.6 Lens model

- **Distortion:** Brown-Conrady radial polynomial on undistorted normalised coordinates, two terms, no tangential terms: `r^2 = x^2 + y^2`, `s = 1 + k1 * r^2 + k2 * r^4`, distorted normalised point `= s * (x, y)`. Negative `k1` is barrel. (The spike used `k1` only; `k2` is added for wide zoom ends.)
- **Pixels:** `u = c_u + focal_px * s * x`, `v = c_v + focal_px * s * y`, with `(c_u, c_v)` the principal point in image coordinates.
- **Fixed per lens** (`LensProfile`): raster, principal point (constant over zoom in Phase 1), the distortion-versus-focal table (`LensSample`s, interpolated linearly in `ln(focal_px)`), the focal range including any extender the profile covers, and `max_valid_radius`, checked at calibration to cover the raster corners with margin. It may not exceed any sample's conditioned radius: the largest `r` with `d(r * s(r))/dr >= 0.1` on `[0, r]` (`MIN_RADIAL_SLOPE`). That keeps the limit inside the turnover, where `r * s(r)` stops increasing: near it the inverse is ill-conditioned (an error `e` in the distorted radius becomes `e / g'` in `r`) and cannot meet the 1e-12 tolerance below. (M1-02 tightened this from "strictly increasing": its property test found the inverse failing to converge close to the turnover.)
- **Per frame:** the distortion actually used. Normally the profile value at that frame's focal length; the solver may refine `k1` when enough markings are visible (§7.3), and the refined value is what is published and drawn. The frame's valid radius is the smaller of `max_valid_radius` and the conditioned radius of that frame's distortion.
- Projections with `r` beyond the frame's valid radius are invalid (`None`), never extrapolated.
- **Inverse** (`undistort`): safeguarded Newton iteration on `r` (a step that leaves the bracket becomes a bisection step), converged when a step is at most 1e-12 in `r`, at most 20 iterations, else `None`.

### 4.7 Projection

One implementation of the `Projection` trait (`crates/core/src/camera.rs`), in `notele-core` (card M1-02). The vision, render and tools crates all call it. Field point -> camera frame (§4.5) -> normalised -> distorted pixels (§4.6). Required properties, tested in M1-02 (T-CONV):

- project then pixel ray then intersect with the surface returns the original surface point within 1e-6 m;
- the optical axis projects to the principal point within 1e-9 px;
- a level camera at pan 0 sees `+x` to the right and `+z` up in the image.

### 4.8 GPU precision

The GPU gets `f32` only. Before upload, field geometry is made camera-relative on the CPU in `f64` (subtract the projection centre), and the rotation and lens parameters are uploaded per frame. Graphic shapes are tessellated along their length so that the chord between vertices differs from the true distorted, draped projection by at most 0.02 px. The GPU projection must agree with the `f64` reference within 0.05 px over the synthetic suite (T-CONV). (The spike measured < 1.5 px between its GPU line and its CPU reference; that check measured rasterised line centres, not vertex positions, and had no tessellation, so it is not evidence against this bound.)

## 5. Output clock and latency (brief §2.2)

### 5.1 Clock and frame identity

- The output device's tick is the clock. On SDI the output is locked to house reference, and the camera is locked to the same reference, so input and output run at the same rate with a fixed phase. Without reference the device free-runs and frame slips can occur (§15 row V5).
- On NDI there is no house reference: the video core ticks on the host clock at 60000/1001 (`DeviceTiming.reference_locked` is `None`), and the sender runs on its own clock. When the two drift apart the input gains or loses a frame now and then; each slip is counted like row V5, and the output never stops ticking.
- `FrameId` counts input frames per run of the video core; `RunId` changes on every video-core start. Every message about a frame carries both. Timecode is carried and logged, never used as identity.
- All timing uses `CLOCK_MONOTONIC` (`MonoNs`); wall-clock jumps have no effect.

### 5.2 Fixed latency

**Input-to-output latency is fixed per channel at start-up, `L = 4` frames by default, and never changes while the channel runs. The hard limit is 5 frames (brief §6).** `OutputLatency` accepts 3 to 5.

Latency is measured connector to connector: from the first active line of a frame at the input to the first active line of the same frame at the output (T-LAT). Where the frames go at `L = 4`, 59.94 Hz (one frame = 1001/60 ms = 16.683 ms):

| Frame | Time after input start | Spent on |
|---|---|---|
| 1 | 0 to 16.68 ms | receiving the frame over SDI (inherent: a frame-based device delivers a frame only once it is complete) |
| 2 | 16.68 to 33.37 ms | host: publish, analysis and render in parallel, layer published by +19.0 ms after capture (§5.3) |
| 3 | 33.37 to 50.05 ms | host: layer deadline, mix, hand-off to the device by +24.0 ms after capture; the rest is margin (9.4 ms) |
| 4 | 50.05 to 66.73 ms | output device lead: the device holds the frame before it leaves (assumed 1 frame, `ASSUMED_DEVICE_LEAD_FRAMES`) |
| (5) | 66.73 to 83.42 ms | **not used by default.** Used only if HIL measurement (M4-09) shows the device needs 2 frames of lead. `L = 5` still meets the brief. |

The host window at `L = 4` is `(L - 1 - lead) * 16.683 ms = 33.37 ms`. Nothing in the system may raise `L` at run time to absorb lateness; lateness is absorbed by prediction (§7.5) and by skipping the layer (§5.4).

Over NDI (§12.3) there are no connectors: latency is measured from timestamps instead (T-LAT, NDI variant). The rule is the same: output frame index = input frame index + `L` on every frame. The NDI sender's and receiver's own buffering and the network are outside the host and outside `L`; results say so.

### 5.3 Per-stage time budget

Deadlines in milliseconds after the frame is completely received (`STAGE_DEADLINES_US` in `crates/core/src/time.rs`; a unit test checks the chains are ordered and leave at least 8 ms of the 33.37 ms window unallocated). Analysis and render run in parallel from the frame ring.

| Stage | Process | Budget (ms) | Deadline (ms) | Evidence so far |
|---|---|---|---|---|
| capture DMA complete, slot published | video core | 1.0 | 1.0 | unmeasured (SDI) |
| upload + downscale for detection | analysis | 1.5 | 2.5 | Mac upload of a full 8.3 MB frame 2.64 mean (developer evidence) |
| marking detection | analysis | 7.0 | 9.5 | 5.2 GFLOP model on CPU EP: 8.5 ms Mac, 19.3 ms container (developer evidence; GPU EP unmeasured) |
| solve + identity | analysis | 3.0 | 12.5 | unmeasured |
| filter + publish `PoseEstimate` | analysis | 0.5 | 13.0 | unmeasured |
| upload full frame | render | 1.5 | 2.5 | as above |
| **pose wait**: last moment to wait for this frame's measured pose | render | — | 13.5 | — |
| matte + graphics + verifier + gate | render | 4.0 | 17.5 | Mac render + key 0.98 mean (spike, no matte or verifier) |
| layer read back + published | render | 1.5 | 19.0 | Mac full-frame readback 2.43 mean; tiles only (§11.3) |
| **layer deadline**: video core stops waiting | video core | — | 20.0 | — |
| mix | video core | 2.0 | 22.0 | unmeasured (CPU, tiles only) |
| hand-off to output device | video core | 2.0 | 24.0 | unmeasured |
| unallocated margin | — | 9.37 | 33.37 | — |

The detection budget is the tightest and least known. The spike showed a 5 GFLOP model on the CPU cannot sit on the output path (D-008); the analysis process exists so that it never does. If the target GPU cannot meet 7 ms, analysis runs at a lower rate (it always takes the newest frame and skips stale ones) and render predicts in between; that costs accuracy during fast moves, which the gate accounts for (§8), never latency. The table also assumes that analysis and render run in parallel on one GPU; that is unproven (§5.5).

### 5.4 Frame-by-frame deadline handling

- **Analysis late for frame N:** at the pose-wait deadline render uses the newest estimate `k < N` and predicts it to N (`PoseSource::Predicted { horizon_frames: N - k }`). The gate sees the larger uncertainty (§8.2).
- **Render late for frame N:** at the layer deadline the video core outputs frame N clean. The miss is counted (T-LAYER). After three misses within one second the render enters "degraded": it keeps graphics off for 1 s and then re-shows them through the normal fade-in. A late layer is never applied to a later frame.
- **Mix or hand-off late:** a hard fault of the video core: counted, alarmed, and the frame is still handed over (late) rather than dropped; the device then repeats or slips one frame, which T-SOAK counts.
- No stage ever extends `L`.

### 5.5 Two processes on one GPU

Analysis and render are separate processes (§3.1), so each has its own GPU context: the render through wgpu (Vulkan), analysis through `ort` (CUDA or TensorRT) and wgpu. On NVIDIA, contexts from different processes are time-sliced, not run side by side: while one context holds the GPU the other waits. A detection dispatch of several milliseconds can therefore hold the GPU while the render's 4 ms drawing window is open and push the layer past its deadline. The §5.3 table treats the two as parallel. That is an assumption, not evidence.

The nominal schedule overlaps little. For frame N, detection runs from 2.5 to 9.5 ms and the render draws and reads back from 13.5 to 19.0 ms; detection of frame N+1 starts at about 19.2 ms (16.68 + 2.5). The two uploads overlap, but they are copies. The risk is the off-nominal case that §5.3 already allows for: analysis running late or below frame rate puts a detection dispatch anywhere in the render's window, so it bites exactly when the render is already relying on prediction.

Measured by M4-06 on target class: the render stage times (`RenderLayer`, and `RenderUpload` start to `LayerPublish`, from the §17.1 records), p99 and max, (a) with analysis idle, (b) with analysis running at full rate, and (c) with detection forced to overrun into the render window. Pass: in (b) and (c) the render chain meets its §5.3 deadlines at p99, and T-LAYER, which always runs with analysis active, passes. The report gives all three and the difference.

If it fails, these mitigations are evaluated in this order; the one adopted is a recorded decision:

1. **Phase analysis around the render window.** Analysis does not submit a detection dispatch whose expected end falls inside the render window of the frame being drawn; the frame-ring times tell it when that is. Needs no driver feature; costs analysis rate.
2. **Shorter dispatches.** Split detection into several short submissions (by image region or network stage), so a render submission waits at most for one of them.
3. **Priorities.** Vulkan queue global priority (`VK_KHR_global_priority`): high for the render's queue, low for analysis's wgpu work; a low-priority CUDA stream for inference. To check before relying on it: whether the pinned wgpu exposes queue priority, whether the driver honours it between processes, and what privilege a high priority needs (`CAP_SYS_NICE`). A CUDA stream priority orders work only inside one context, so on its own it does not help across processes.
4. **NVIDIA MPS.** It merges CUDA contexts only. With the render on Vulkan it does not remove the slice between render and analysis, so it helps only if both end up on CUDA.
5. **Last resort, needs Caleb:** analysis and render in one process with one device and two queues, which gives up the fault-domain split of §3.1 (an analysis crash would then cut graphics instead of letting them fade on prediction), or a second GPU for analysis.

## 6. Video, colour, audio and ancillary data

### 6.1 Video format

One format in Phase 1: `VideoFormat::HD_1080P59_94_10BIT_422`: 1920 x 1080 progressive, 60000/1001 Hz, Y'CbCr 4:2:2 with chroma co-sited with even luma samples, 10-bit, BT.709 primaries, transfer and matrix, limited range (Y' 64 to 940, Cb and Cr 64 to 960 around 512). Any other input is reported as `SignalStatus::WrongFormat` and never converted silently (§15 row V3).

One exception to "never converted", and only in bit depth: an 8-bit 4:2:2 NDI source at 1920 x 1080, 60000/1001 Hz (D-017) is accepted by widening each code to 10 bits at the input, `c10 = c8 * 4` (Y' 16 to 235 becomes 64 to 940, Cb and Cr 16 to 240 become 64 to 960, 128 becomes 512). The internal format stays `HD_1080P59_94_10BIT_422`; there is no 8-bit path. `CaptureInfo` records the source bit depth, and results measured with such an input are labelled "input: NDI, 8-bit source". Resolution, rate, scan and colour are never converted for NDI either.

### 6.2 Colour path (resolves the open item in D-011)

- Video stays 10-bit Y'CbCr 4:2:2 from capture to output. Nothing converts it to RGB and back.
- Graphics colours are specified as gamma-encoded BT.709 R'G'B' (`Rgb709`, 0 to 1 full scale), the way an operator picks colour. The render converts them once to limited-range Y'CbCr with the BT.709 matrix.
- **Blending happens in gamma-encoded Y'CbCr**, as broadcast keyers do. Linear-light blending is not used in Phase 1.
- Every sample the engine writes is clamped to codes 4 to 1019 (0 to 3 and 1020 to 1023 are SDI timing codes). Samples under a zero-alpha layer are passed through bit-exact (T-PASS).

### 6.3 Memory layouts

| Layout | Where | Definition |
|---|---|---|
| `V210` | SDI device buffers and the frame ring on SDI channels | three 10-bit samples per little-endian 32-bit word, Cb Y Cr Y order, 48 pixels per 128 bytes, rows padded to 128 bytes (5120 bytes per row at 1920) |
| `Planar16` | files, GPU textures, the frame ring on file and NDI channels | three planes Y', Cb, Cr; one little-endian `u16` per sample holding the 10-bit code in the low bits; Y' plane 1920 x 1080, each chroma plane 960 x 1080; rows unpadded |

The GPU unpacks `V210` to `Planar16`-equivalent textures and never packs back: the layer it produces has its own layout (§11.3). Layer tiles are 96 pixels wide (§11.3), a multiple of the 48-pixel v210 block, so every tile column starts on a 256-byte boundary of a v210 row and the mixer never splits a 6-pixel group at a tile edge. Any change of tile width must keep it a multiple of 48 (`LAYER_TILE_WIDTH_PX`, unit-tested in `crates/core/src/video.rs`).

### 6.4 Audio, ancillary data and timecode

- Embedded audio: 48 kHz, up to 16 channels, 24-bit, carried per frame (800 or 801 samples per channel at 59.94 Hz; exactly 4004 per five frames) in the same ring slot as the picture, so it leaves with exactly the video delay (T-AV: 0 samples offset).
- Ancillary packets (SMPTE ST 291-1: timecode, captions, other VANC) are carried per frame as `AncPacket`s and re-inserted on output at their original line, unchanged (T-AV).
- Timecode (ST 12) is carried in its packets and also decoded for logs.
- File I/O carries audio as a separate stream with the same per-frame grouping. Phase 1 files may have no audio; that is reported, not faked.
- NDI carries audio per frame (converted to the same 48 kHz, 24-bit grouping) but no SMPTE ancillary data or ST 12 timecode packets; an NDI channel reports "no ancillary data" and T-AV's ancillary checks apply to SDI only.

## 7. Tracking contract (vision; brief §4.2)

This section fixes inputs, outputs and invariants. Algorithms are chosen on their cards (M3-01 to M3-04), with the design references in docs/RESEARCH.md §1 and §2: the fixed-position tracker of BBC R&D WHP 168 is the reference design.

### 7.1 Inputs

The frame (from the frame ring), the venue's `FieldModel` (§9.2), the channel's `CameraMount` and `LensProfile`, the previous filter state, and optional operator seeds (§14).

### 7.2 Detection

Produces, per frame, image evidence for field-model markings by generic class (`MarkingClass`: line, short mark, glyph, region): line-centre samples with direction and strength, short-mark positions, glyph detections with a class score. Two detectors are planned behind one interface: a classical line detector searching near the predicted marking positions (WHP 168 style) and a learned keypoint/line heatmap model (ONNX, trained on synthetic data plus owned footage). Detection never sees sport semantics beyond `MarkingClass`, `label` and `ordinal`.

### 7.3 Solve

- Unknowns per frame: pan, tilt, `ln(focal)`, optionally `k1`. The mount is fixed (§4.5).
- Robust non-linear least squares (Huber or Cauchy loss) of the reprojection distance of detected evidence to the projected field-model markings. Initial value: the filter's prediction, or a global search after loss.
- Outputs: the pose, its covariance (from the Gauss-Newton normal matrix scaled by the residual), and `SolveQuality` (markings matched, inliers, RMS residual, iterations).
- Rejected (no measurement published, not a bad measurement): fewer than the configured minimum of independent line markings (default 3, as WHP 168), focal outside the lens profile's range, non-convergence, or an RMS residual above 1.5 px.

### 7.4 Line identity (repeated markings)

Yard lines repeat every 5 yards and look identical. Identity is the labelling of detected evidence to marking ordinals. It is decided by combining independent cues (`IdentityCues`), never from one cue alone:

- **geometry**: from the known camera position, the best labelling fits better than the next-best by a configured margin (perspective differs along the field from a fixed point);
- **continuity**: the labelling follows from the previous locked frame given the pose rate;
- **operator seed**: the operator pointed at a known marking since the last loss (§14);
- **glyphs**: a numeral classifier agrees with the pose hypothesis;
- **unique markings**: goal lines, end zones, boundary or logos in view agree.

`Identity.p_correct` combines them; any cue that disagrees with the accepted labelling collapses it below the gate threshold (§8.4). Every change of the accepted labelling increments `Identity.epoch`. A global re-initialisation after loss searches pan, tilt and focal from the known position over all labellings (WHP 168 style), and needs geometry plus at least one other cue before graphics may return. If only continuity holds (for example a long tight shot), continuity keeps the identity, but `p_correct` decays per frame without a second cue (decay rate set in M3-03).

### 7.5 Filter, prediction and the published estimate

- State per channel: `(pan, tilt, ln focal)` and their rates, with covariance; a constant-velocity Kalman filter with process noise tuned on synthetic and real motion (M3-04). Measurements arrive irregularly when analysis skips frames.
- Analysis always takes the newest complete frame from the ring and skips stale ones.
- After each analysed frame it publishes a `PoseEstimate` (`crates/core/src/tracking.rs`): frame, source, pose, rate, covariance, solve quality and identity.
- **Prediction** to a later frame is a pure function in `notele-core` (card M3-04) so the render process can run it without linking the vision stack: `pose(N) = pose(k) + (N - k) * rate`, covariance grown by the process noise for `N - k` frames. A prediction is always marked `Predicted { horizon_frames }`.

## 8. Confidence and gating (brief §2.1)

The goal is a property of the output, not of the solver: **no aired frame shows a field graphic more than 6 inches (0.1524 m, `WRONG_LINE_LIMIT_M`) from where it belongs** (T-WRONG). A missing graphic is acceptable; a wrong or swimming one is not.

### 8.1 Per-frame confidence

For every field-anchored graphic, on every frame, the render computes a `GraphicConfidence` from the pose it is about to use (measured or predicted): `e95_m`, `identity_p` and the `verifier` score. It is published with the layer (§13.2) and over the API (§14).

### 8.2 Expected error at the graphic (`e95_m`)

Propagate the pose covariance to the image positions of sample points along the graphic (Jacobian of the projection with respect to pan, tilt and `ln focal`), then map each image error back to the field through the local field-to-image Jacobian, along the direction that matters for the graphic (for a stripe across the field: along `x`). Add a floor for model error in quadrature (the venue calibration's residual, converted the same way). `e95_m` is the largest 95th-percentile value over the sample points. The calibration of this estimate is itself tested: on the synthetic suites the true error must be at or below `e95_m` on at least 95 % of graphic-frames, and its tails must stay inside the gate's margin (§8.4, T-CONFCAL). The tails are the binding part. For Gaussian errors a tight 95th percentile is exceeded by 1.5 times on about 0.3 % of frames and by 2 times on about 0.01 %, far above the T-CONFCAL limits (1e-5 and none in 1 000 000). So `e95_m` is published with a safety factor over the propagated value, fitted on the tuning set by M3-05 (about 1.5 or more even for Gaussian errors; more if the measured tails are heavier) and reported; 95 % coverage is a floor, not a target.

### 8.3 Verifier (independent check on the aired frame)

The verifier checks the pose being aired against the pixels being aired, independently of the solver's own residual. Render projects the field-model `Line` markings near each visible graphic with that pose, and samples the frame's luma along each projected centre line against two parallel lines just outside the stripe. A sample is valid when both outside samples are keyed paintable (turf, not a player). It **hits** when the centre is brighter than both sides by the configured contrast. The score is hits over valid samples. With fewer valid samples than the configured minimum the score is `None` and the gate requires the tighter `unverified_e95_m`.

The verifier catches drift, a stale prediction, whip pans and solves that diverged. It **cannot** catch a wrong identity, because a pose shifted by exactly one repeated marking still lands on painted lines. Identity is guarded by §7.4 and the identity gate, not by the verifier.

### 8.4 Gate

Per graphic and frame, a state machine (`GateState`, thresholds in `GateThresholds::DEFAULT`, `crates/core/src/gate.rs`). Defaults are provisional; they change only with evidence recorded in docs/ACCEPTANCE.md.

| Condition (checked every frame, in this order) | Effect on that same frame |
|---|---|
| operator or API emergency clean | **cut** (`Emergency`) |
| no pose estimate, or input frame missing | **cut** (`NoPose`, `InputLost`) |
| prediction horizon > 15 frames | **cut** (`PredictionTooLong`) |
| `identity_p < 0.999`, or identity epoch changed while visible | **cut** (`IdentityUncertain`) |
| verifier score < 0.8 | **cut** (`VerifierFailed`) |
| `e95_m > 0.1016` (4 in) | **cut** (`ErrorTooLarge`) |
| `e95_m > 0.0762` (3 in), or no verifier result and `e95_m > 0.0508` | **fade out** over 3 frames |
| otherwise, from `Off`: `e95_m <= 0.0508` (2 in) for 15 consecutive frames | **fade in** over 10 frames, then `On` |

- A cut sets the graphic's alpha to zero on the frame where the condition is seen.
- **Margin to the 6 in limit.** A visible graphic has `e95_m` at or below 3 in (`fade_e95_m`) on steady frames, and at most 4 in (`cut_e95_m`) on its fade-out frames. The 6 in limit is therefore at least 2 x `e95_m` on steady frames and at least 1.5 x `e95_m` on fade-out frames. T-CONFCAL bounds exactly those two tails: on the full synthetic suite (at least 1 000 000 graphic-frames), true error above 1.5 x `e95_m` on at most 1e-5 of graphic-frames, and never above 2 x `e95_m`.
- The thresholds and these two factors are tied in code: a unit test in `crates/core/src/gate.rs` fails if a default threshold moves so that the 6 in limit is less than `CONFCAL_STEADY_TAIL_FACTOR x fade_e95_m` or `CONFCAL_FADE_TAIL_FACTOR x cut_e95_m`. Moving a threshold therefore means changing this paragraph and T-CONFCAL in the same pull request.
- After a cut or a fade-out the graphic returns only through the 15-frame hysteresis and the 10-frame fade-in. With re-acquisition this has to fit the 1 s target (T-REACQ); the hysteresis and fade use 25 of the 60 frames.
- The gate multiplies into the operator's take/out fade (§9.1): a graphic is visible only when both the operator and the gate say so.
- Jitter is not a separate gate input: a swimming line shows up as filter covariance and verifier misses. T-JIT measures it directly on static shots.
- The gate runs in the render process, on the pose actually used for the frame, so it covers predicted frames and analysis outages too.

### 8.5 Re-acquire

After loss, analysis keeps running global initialisation on the newest frames (several frames per attempt if needed). Graphics return when the solve, the identity (geometry plus one more cue) and the hysteresis all pass. Target: within 1 s of the shot becoming usable (brief §6, T-REACQ). "Usable" is defined per test clip from ground truth: at least three line markings visible and unoccluded over 30 % of their visible length.

## 9. Scene and sport data (brief §2.6)

### 9.1 Scene

One scene per channel (`crates/core/src/scene.rs`). Every graphic is a `Graphic` with:

- an `Anchor`: `Field` (draped on the surface, local frame at an origin and heading), `Screen` (fractions of the raster) or `Tracked` (a tracked object plus an offset, Phase 3);
- a `Plane`: `UnderForeground` (multiplied by the occlusion matte; all field graphics in Phase 1) or `OverAll`;
- a `Shape`: `Stripe` (constant width on the surface) or `Area` (polygon on the surface) in Phase 1; Phase 2 adds shapes as new variants, not new paths;
- a `Style`: colour, opacity, texture-through, edge softness;
- the operator take state and take/out fade length.

The first-down line is a `Stripe` across the field at the first-down spot, anchored to the field. Nothing in the engine knows that.

### 9.2 Field model and venue file

- A **sport definition** gives the nominal layout from the rule book (dimensions as facts in our own words, cited by edition and rule number, no rule text or diagrams, docs/RESEARCH.md §5). Football has one preset per rule book (NCAA, NFL, NFHS, brief §7 M5); the differences are data (hash-mark distance, numeral position, goal-line width).
- A **venue file** (kept outside git, like footage: it describes a real place) holds: the reference sideline, the surface model, survey corrections to marking positions, logo regions and colours, camera mounts, lens profile references and keyer presets. It has a revision number that every `FieldModel` carries.
- `FieldModel` = sport layout + venue corrections. Vision solves against it; render drapes graphics on its surface.

Three football presets ship in `data/sports/` (card M1-03): `ncaa.toml`, `nfl.toml` and `nfhs.toml`. Their dimensions are restated from the rule books listed in docs/RESEARCH.md §5 and cited by edition and rule number in each constant's `source` and `rule`; nothing is copied from a rule book. Every literal constant carries a `basis` (§9.3): `documented` values are stated by the cited rule, `inferred` values were read from a diagram, derived by arithmetic or chosen where the rule is silent (which edge of a hash mark the distance is measured to, the numeral digit width in the NFL, the gap between a numeral's digits), and `choice` values are presentation. Inferred layout values, and the numeral boxes in particular, are placeholders for synthetic rendering: the venue survey (card M2-03) replaces them with measured positions. Numerals are modelled as one box per numeral, not as digit glyphs; nothing in a preset is a logo or a team, venue or league mark.

### 9.3 Sport as data

A sport is a data file (format TOML, schema versioned, loaded and validated by `notele-core`), never a code path. It contains:

| Part | Contents | Football example |
|---|---|---|
| units and frame | sport units, mapping of sport positions to field `x` and `y` | yard = 0.9144 m; goal line on the `-x` end at 50 yd from the centre |
| layout | marking families with generic class, label, ordinals and geometry rules | lines every 5 yd (one repeated family), hash marks per preset, numerals every 10 yd, goal lines, boundaries |
| game state | typed variables with ranges | ball spot, direction, distance to gain, down |
| derived values | pure expressions over state and constants | first-down spot = ball spot + direction x distance; goal to go = the first-down spot is at or beyond the goal line |
| rule graphics | graphic templates: shape, anchor, style, visibility, all as expressions | scrimmage stripe at the ball spot; first-down stripe at the first-down spot unless goal to go, in the fourth-down colour on fourth down; red-zone area tint |
| actions | named operator actions as state transitions | first down (reset distance and down), next down, nudge by a signed amount |

The expression language is small, typed and pure: numbers, booleans, enumerations, arithmetic, comparisons, `if then else`, `min`, `max`, `clamp`, references to state, derived values and constants. No loops, no I/O, no functions defined in data. The control process evaluates it on every state change and publishes a new `SceneSnapshot` (§9.4); the render never evaluates sport rules. A second sport proves the rule: test T-ONE-ENGINE loads a toy non-football sport file and draws its field graphics with no code change.

The format below is implemented by `notele_core::sport` (card M1-03): `SportDefinition::from_toml_str` loads and validates a file, generates the nominal markings, and evaluates state, actions and graphics. `notele-tools sport check <file>...` runs the loader from the command line.

#### 9.3.1 File layout (`schema_version = 1`)

A sport file is TOML with `format = "notele-sport"` and `schema_version = 1`; any other version is rejected with "unsupported schema_version N (this build reads 1)". Unknown keys anywhere are errors (typo safety). Wherever an expression is expected, a TOML string is parsed as one, a TOML integer or float is a `number` literal and a TOML boolean a `bool` literal; a bare number where a length is needed is an error, because a length always carries a unit (`4 in`).

| Section | Keys |
|---|---|
| top level | `format`, `schema_version`, `id` (`[a-z0-9-]+`), `name`, `description` (optional) |
| `[[source]]` | zero or more; `id` (unique), `edition`, `url` (optional): a rule book or other source that constants cite |
| `[units]` | unit name -> metres per unit (finite, > 0); names are identifiers |
| `[enums]` | enumeration type -> non-empty list of unique variant identifiers |
| `[constants]` | name -> expression string, or a table `{ value, basis, source, rule, note }` (see §9.3.6); constants may use units, enumerations and other constants in any order, never state or derived values; cycles are errors |
| `[frame]` | `extent = { x_min, x_max, y_min, y_max }`, length expressions over constants, min < max |
| `[[family]]` | a painted-marking family: `id` (unique, `[a-z0-9_]+`), `label` (opaque, becomes `Marking::label`), `class` (`line`, `short_mark`, `glyph`, `region`), optional `count` and `count_j` (1 to 1000; loop variables `i` and `j` run from 0), optional `when` (bool: the instance is kept when true), optional `ordinal` (number, integral, within `i32`; default `i` when `count` is set), `shape` = `stripe` (`a`, `b` points, `width` > 0), `rect` (`x_min`, `x_max`, `y_min`, `y_max`, min < max) or `polygon` (`vertices`, 3 to 64 points) |
| `[state.<name>]` | one table per variable, declaration order kept: `type` (`length`, `number`, `bool`, `enum` with `enum = <type name>`), optional `integer` (number only), optional `min` and `max` (constant expressions of the variable's type, min <= max), `initial` (constant expression that satisfies the declaration) |
| `[derived]` | name -> expression over constants, state and other derived values; cycles are errors |
| `[[graphic]]` | `id` (`GraphicId`, >= 1, unique), `name` (unique), `plane` (`under_foreground`, `over_all`), `visible` (bool), `take_fade_frames` (0 to 600), optional `anchor = { x, y, heading }` (lengths and a number in radians; default origin and heading 0; always `Anchor::Field`), `shape` = `stripe` (`a`, `b`, `width`) or `area` (`vertices`, 3 to 64 points), `colour` (three numbers, each 0 to 1), `opacity` (0 to 1), `texture_through` (0 to 1), `edge_px` (>= 0) |
| `[[action]]` | `name` (unique), optional `params` (name -> a declaration like a state variable without `initial`), optional `require` (bool), `set` (state variable -> expression of its type) |

Marking ids are `<family>` (no `count`), `<family>#<i>` or `<family>#<i>.<j>`, unique across the model. A file generates at most 10 000 markings. Every marking point lies inside the extent. Polygons are stored counter-clockwise seen from `+z` (a clockwise polygon is reversed; one with an area under 1e-9 m² is an error).

One namespace: units, enumeration types, constants, state variables, derived values, action parameters, the loop variables `i` and `j` and the keywords must not collide. Graphic names and action names are separate namespaces.

#### 9.3.2 Expression language

Types: `number` (dimensionless), `length` (metres), `bool`, and each declared enumeration. Grammar, lowest to highest precedence:

```text
expr   := 'if' expr 'then' expr 'else' expr | or
or     := and ('or' and)*
and    := not ('and' not)*
not    := 'not' not | cmp
cmp    := sum (('=='|'!='|'<'|'<='|'>'|'>=') sum)?        # not associative
sum    := prod (('+'|'-') prod)*
prod   := unary (('*'|'/') unary)*
unary  := '-' unary | atom
atom   := NUMBER UNIT? | 'true' | 'false' | IDENT | IDENT '.' IDENT
        | FUNC '(' expr (',' expr)* ')' | '(' expr ')'
FUNC   := 'min' | 'max' (two arguments) | 'clamp' (three)
IDENT  := [a-z_][a-z0-9_]*      NUMBER := [0-9]+ ('.' [0-9]+)? ([eE] [+-]? [0-9]+)?
```

`NUMBER UNIT` (whitespace optional, `UNIT` a declared unit) is a length literal in metres. `T.v` with `T` an enumeration type is an enumeration literal. Keywords: `if then else and or not true false min max clamp`.

| Operator | Operands | Result |
|---|---|---|
| `+` `-` | number, number / length, length | number / length |
| `*` | number, number / length, number / number, length | number / length / length |
| `/` | number, number / length, number / length, length | number / length / number |
| unary `-` | number or length | the same type |
| `< <= > >=` | two numbers or two lengths | bool |
| `== !=` | two values of one type (enumerations: the same enumeration) | bool |
| `and` `or` `not` | bools | bool |
| `if c then a else b` | `c` bool, `a` and `b` of one type | that type |
| `min` `max` `clamp` | all arguments of one numeric type | that type |

Anything else (`length * length`, `number + length`, arithmetic on bools, comparing an enumeration with `<`) is a type error reported at the operator's column.

#### 9.3.3 Evaluation

Evaluation is pure and total. Values are `f64`; `and` and `or` short-circuit; `if` evaluates only the taken branch; `clamp(x, lo, hi)` is `min(max(x, lo), hi)` by definition, so reversed bounds give `hi` and never a panic. Every arithmetic result is checked finite: a non-finite result (division by zero, overflow) is the single runtime error, `EvalError::NonFinite`, carrying the expression's TOML key and the operator's column. Names are resolved to slots when the file loads; nothing is looked up by string while evaluating.

Rule graphics fail closed (brief §2.1): a template whose `visible` is false is omitted; one whose expressions fail to evaluate, whose stripe width is not positive, whose area is degenerate, or whose style values fall outside their ranges is omitted and listed in `GraphicsBuild::failures`. Nothing is clamped into range.

An action checks its parameters against their declarations, evaluates `require` (false refuses the action), evaluates every `set` right-hand side against the old state, then checks each result against its variable's declaration and applies them together. Any failure leaves the state unchanged.

#### 9.3.4 Limits

An expression source is at most 1024 bytes and nests at most 32 levels: both the parser's recursion (parentheses, function arguments, `if` parts, prefix operators) and the height of the resulting tree, where each chained operator adds a level (`a + b + c` has height 2). The parser refuses deeper input before recursing further, so no input can exhaust the stack. A file is at most 1 MiB. Literals must be finite.

#### 9.3.5 Errors

The loader collects every independent problem and reports each as `origin:line:col: key: message`, with 1-based line and character column and `key` the dotted TOML path (`family[3].a.x`, `state.down.max`, `derived.goal_to_go`; `toml` for a syntax error). A TOML syntax error is located by the parser's span; a semantic error by the offending key or value; an error inside an expression by the token's column within the expression when the TOML value is a single-line quoted string without escapes, otherwise by the start of the string. An expression that failed to parse is not type-checked, and an item that depends on a failed item is not reported again. A file with errors is never partially accepted.

#### 9.3.6 Basis of a constant

A literal constant (one whose expression references no other constant) must use the table form with a `basis`: `documented` (the cited rule states the value) or `inferred` (read from a diagram, derived by arithmetic, or chosen where the rule is silent), both of which require `source` (a declared source id) and a non-empty `rule`; or `choice` (a presentation or engineering choice) with a non-empty `note`. A constant computed from other constants may be a plain string. `SportDefinition::constants()` reports the basis and citation of every constant, so a reader can tell a rule-book fact from a reading or a choice.

### 9.4 Scene snapshots

The control process owns the game state and publishes a complete `SceneSnapshot` per channel on every change, with a monotonic revision. The render applies the newest revision on a frame boundary and ignores older ones. If control is down, the render keeps the last snapshot (§15 row C1).

## 10. Matte (brief §4.4)

### 10.1 Replaceable stage

The matte decides per pixel whether field graphics may paint there (1.0: turf and field paint) or something is in front of the field (0.0: players, officials, ball). It is a stage behind the `MatteStage` trait (`crates/matte/src/lib.rs`), implemented inside the render process on the GPU. The trait does not name a GPU API: the render binds its own texture types. The stage receives the frame, the camera used for the frame (so it can limit work to the field area and to the tiles graphics cover) and the preset revision, and returns a matte plus `MatteStats`.

Phase 1 implementation: the colour keyer (§10.2). Phase 3: a segmentation model that assists it (green uniforms, snow, hard shadows), combined with the keyer per pixel (for example the minimum of the two), selected per preset. The compositor does not change when the stage changes.

### 10.2 Colour keyer and presets

Implemented by card M2-04 (D-026): the CPU reference in `notele-matte` (`palette`, `lut`, `frame`, `reference`, `preset`, `store`, `sampler`) and the GPU keyer in `notele-render` (`keyer.rs`, `keyer.wgsl`), tested against each other.

- **Palettes.** Include and exclude palettes in Y'CbCr: each entry (`PaletteEntry`: label, centre, inner and outer semi-axes in 10-bit codes) is an axis-aligned ellipsoid with a full-strength inner size and a taper to an outer size. Valid when every inner axis is finite and `> 0`, every outer axis finite and `>=` the matching inner, centre codes `0..=1023`. **Score** of a colour `c` against an entry with centre `m`, inner `a`, outer `b`: `d_i = ||(c - m) / a||`, `d_o = ||(c - m) / b||` (per-axis division, Euclidean norm); `d_i <= 1` gives 1, `d_o >= 1` gives 0, otherwise `d_i (1 - d_o) / (d_i - d_o)`, which is linear in distance along the ray from the centre between the inner and outer surfaces (identical ellipsoids give a hard edge). **Key** of a colour: `s_in (1 - s_ex)` with `s_in` the largest include score and `s_ex` the largest exclude score (0 for an empty list): exclude wins over include.
- **Lookup table.** The keyer bakes the key into a 3D table of **129 x 129 x 129** `f32` nodes, node `i` at code `8 i` on each axis (0 to 1024), index order `[y][cb][cr]` with `cr` fastest, held in a GPU storage buffer (not a texture: `f32` 3D textures are not filterable on every adapter, and a buffer keeps CPU and GPU arithmetic the same). The bake runs on the GPU from the entries whenever the preset revision changes; the CPU reference bakes the same table (`f32` nodes of the `f64` score) and the two agree within 1e-5 (tested). Lookup: `u = clamp(code, 0, 1023) / 8` per axis, trilinear interpolation of the eight surrounding nodes in the shader. The trilinear error against the exact score is measured and reported, not gated (docs/STATUS.md).
- **Blends** (D-026 l). At every paint edge (anti-aliasing) and across every 1 to 3 px far line the pixel colour is a mixture of two field colours, and with 4:2:2 sampling luma and chroma mix with different weights (chroma is smeared over two or more pixels), so such colours lie in neither ellipsoid. The preset declares which colour groups touch: every entry may carry `group` (a slug, or empty = in no group) and the preset a `blend` list of group pairs (a pair may name one group twice: mixtures inside the group, for example lit and shadowed turf). For every implied pair of include entries `(A, B)` the blend score of `c` is the ellipsoid score against a point interpolated between the entries with separate luma and chroma weights: `t_y = clamp((c_y - A_y) / (B_y - A_y), 0, 1)` (0 when the lumas are equal); `d = (B_cb - A_cb, B_cr - A_cr)`, `t_c = clamp(dot((c_cb - A_cb, c_cr - A_cr), d) / dot(d, d), 0, 1)` (0 when `d = 0`); reference point `p = (lerp(A_y, B_y, t_y), lerp(A_cb, B_cb, t_c), lerp(A_cr, B_cr, t_c))`, inner and outer axes lerped the same way (luma axis by `t_y`, chroma axes by `t_c`); the score is the entry score of `c` against `(p, inner, outer)`. So the blend region covers every combination of luma and chroma weight between the two entries, not only the 3D segment. `s_in` is the largest score over the include entries and the blend pairs; `key = s_in (1 - s_ex)` as before, exclude still wins; blends apply to include entries only. Validation: every group named in `blend` is the group of at least one include entry; the blends imply at most 2048 entry pairs. The CPU reference and the GPU bake (the pair list as an index storage buffer) both implement it and agree within 1e-5 (tested).
- **Per pixel.** Input frames are 10-bit 4:2:2 in either §6.3 layout (`Planar16`, `V210`). Chroma for pixel `x`: even `x` uses the co-sited sample `x / 2`; odd `x` uses the mean of samples `(x - 1) / 2` and `(x + 1) / 2` (the last odd pixel of a row uses `(x - 1) / 2` alone). The same rule on CPU and GPU; the two layouts give byte-identical mattes (tested). Raw key = trilinear lookup. **Clean-up** = the 3 x 3 median of the raw key, clamp-to-edge at the borders: it removes isolated single-pixel errors, and it also removes features thinner than 2 px (a far yard line of 1 to 2 px is lost from the paintable set). Output: one `u16` per pixel, `floor(key x 65535 + 0.5)`, two per `u32` in a storage buffer (`ceil(w h / 2)` words, pixel `2k` in the low half). GPU and CPU reference agree within 1e-3 of full scale per pixel (tested; measured 1.5e-5).
- **Footprint and `MatteStats`.** The caller passes an optional per-pixel footprint mask with the frame (render knows where its graphics are; from M2-05 the compositor passes the coverage of the drawn graphics); `None` means the whole frame. `paintable_in_graphics` = fraction of footprint pixels with filtered key `>= 0.9` (`u16 >= 58982`); `uncertain_in_graphics` = fraction with `0.1 < key < 0.9` (`6554..=58981`). Both are counted on the GPU (workgroup-reduced atomic counters) in the same submission as the median, and equal a CPU recount of the GPU's matte exactly (tested). An empty footprint gives zeros.
- **Presets** (`KeyerPreset`: name, revision, camera, lighting, include, exclude) are saved per venue, camera and lighting condition (`[a-z0-9-]+`; conventional values `day`, `night`, `shadow`), versioned, selectable and tunable live through the control API (§14), including "sample this rectangle into include or exclude". **File**: TOML, `schema_version = 1`, top-level `name`, `revision`, `camera`, `lighting`, then `[[include]]` and `[[exclude]]` tables with `label`, `centre = [y, cb, cr]`, `inner = [ay, acb, acr]`, `outer = [ay, acb, acr]`; unknown keys are errors; every problem is reported as `file:line:col: key: message`; the writer prints floats so they parse back to the same `f32` and writes atomically (temp file + rename). Comments are not preserved by a rewrite: the record of how a preset was sampled lives in docs/STATUS.md. **Store**: a directory per venue (outside git, for example `$NOTELE_DATA/venues/<venue>/keyer/`) holding `<camera>/<lighting>/v<NNNNNN>.toml`; `save` writes the next revision and never overwrites (the saved file's `revision` is its number); `latest`, `load(revision)` and `list` read back; a corrupt newest file is a located error, never a fallback or a panic. **Sampler**: over a rectangle's pixels (chroma by the rule above), per axis centre = median, inner semi-axis = `max((p98 - p2) / 2, 8)` codes (8 = the LUT node spacing: a smaller ellipsoid could not be represented by the table), outer = inner + `max(margin, 0.5 inner)`, default margin 24 codes; deterministic. The committed synthetic preset is `data/keyer/syn-p1.toml`, authored only with `notele-tools matte sample` on `SYN-OCCL` frames.
- **Known limitation** (§10.3, §15 row M2): a colour keyer cannot separate a jersey from field paint of the same colour; white bodies are painted over where white paint is included. T-MATTE reports how much of `occluder_painted` each occluder colour contributes.

### 10.3 Health

`MatteStats` (paintable and uncertain fractions inside the graphics footprint) go to the operator as alarms (§17): a sudden change usually means light changed under the preset. They do not feed the confidence gate. A keyer that paints over a player in a colour it was told is turf cannot detect that itself; that is the operator's preset, and §15 row M2 says so.

## 11. Compositor and layer

### 11.1 Where compositing happens

The render produces a **layer**: premultiplied fill and key for this frame, over the tiles that have any graphics. The video core mixes it into the delayed frame (§3.2). Mixing in the video core, not the GPU, keeps the program path free of the GPU and makes fill-and-key output the same data (§11.4).

### 11.2 Drawing a field graphic

- Shape tessellated and draped on the surface, projected with the frame's pose (§4.7, §4.8). Correct perspective width follows from drawing in field metres.
- Coverage: analytic anti-aliasing from the distance to the stripe edges in image space, ramp width `edge_px`.
- Alpha = coverage x opacity x matte x gate x operator fade.
- Texture-through: fill luma `Y'_g = Y'_colour + tau * (Y'_v - local mean of Y'_v)`, `tau = texture_through`, local mean over a 15 x 15 window; fill chroma is the colour's. Turf texture (mowing stripes, seams) shows in the line.
- The verifier (§8.3) and the gate (§8.4) run here, on the same pose and frame.

### 11.3 Layer format and mix

- Tiles of **96 x 72** pixels (`LAYER_TILE_WIDTH_PX`, `LAYER_TILE_HEIGHT_PX` in `crates/core/src/video.rs`): 20 x 15 = 300 tiles per 1080 frame, none partial. Only tiles with non-zero alpha are read back and published; a tile mask says which.
- Why this size: the width is two v210 blocks (2 x 48 px = 256 bytes per row, §6.3), so on SDI channels the mixer reads and writes whole 6-pixel groups at every tile edge and never unpacks or repacks a partial group; 72 divides 1080, so there is no partial bottom row. (A 64-pixel tile would split a v210 group at two of every three tile edges.) The cost against 64 x 64 is about 1.7 times the area per tile, so a thin stripe reads back up to that much more; the §5.3 readback budget is checked with this size in M2-05 and M4-06.
- Chroma alpha `A_c` (below) is computed on the GPU over the whole layer before it is cut into tiles, so a tile edge never changes it.
- If tiles are read back with texture-to-buffer copies, wgpu requires 256-byte-aligned rows (`COPY_BYTES_PER_ROW_ALIGNMENT`); packing tiles into the layer buffer with a compute pass avoids that constraint. M2-05 chooses and records which.
- Per pixel: alpha `A` (16-bit, 0 to 65535 for 0 to 1) at luma resolution; premultiplied luma excursion `P_Y = A * (Y'_g - 64)`; per chroma site, chroma alpha `A_c` = `[1 2 1] / 4` filter of luma alpha onto the co-sited position and `P_C = A_c * (C_g - 512)`.
- Mix in the video core: `Y'_out = clamp(round(64 + (Y'_v - 64) * (1 - A) + P_Y), 4, 1019)`; `C_out = clamp(round(512 + (C_v - 512) * (1 - A_c) + P_C), 4, 1019)`. Where `A = 0` the input sample is copied, never recomputed, so passthrough is bit-exact (T-PASS).

### 11.4 Output modes

| Mode | Outputs | On failure of the video core | Needs |
|---|---|---|---|
| composited (default, brief §3) | program with graphics | output interrupted until restart (§15 V1) | a documented bypass (RUNBOOK) |
| fill and key | fill = `64 + P_Y`, `512 + P_C` (shaped, premultiplied); key = `64 + A * 876` | key disappears; the switcher shows its own clean camera | the switcher's camera input delayed by exactly `L` frames downstream, or the key is early; a device that outputs fill and key (10-bit YUVA keying only on some cards, docs/RESEARCH.md §4) |
| both | composited on one output, fill and key on two more | as above per output | as above |

The choice was a gate question (docs/PLAN.md, Q5). On the **DeckLink Duo 2**, the SDI card chosen (D-017), the output is **composited**: that card keys at 8-bit only, so 10-bit fill and key is not enabled on it. Fill and key stays designed and tested (M4-09, against the mixer) so it can be switched on with a card that keys at 10-bit. Over NDI (§12.3) the output is composited too; an NDI alpha output is not in Phase 1.

## 12. I/O traits

### 12.1 Interface

`VideoInput` and `VideoOutput` in `crates/io/src/lib.rs`. An input captures one complete frame (picture, audio, ancillary packets) into a buffer, normally a frame-ring slot, and reports `CaptureInfo` (device sequence, receive time, timecode, signal status). An output exposes its device timing (lead frames, reference lock, real-time or virtual), waits for ticks and presents complete frames. Both report every error (`IoError`); none is swallowed. The engine depends only on these traits; a backend is chosen by configuration (for example `file:`, `decklink:`, `ndi:`), and backends that need vendor runtimes are behind Cargo features so the default build needs none of them.

### 12.2 Backends

Priority (D-017): file -> NDI -> SDI -> ST 2110. The initial build's live input is NDI; SDI on the DeckLink Duo 2 follows (docs/PLAN.md M4).

| Backend | Phase / card | Implementation (D-009) | Notes |
|---|---|---|---|
| file in and out | M2-06 | GStreamer through `gstreamer-rs`; the `ffmpeg` command-line tool only as a test reference, never linked | frame count, rate and colour tags checked at every file boundary (D-012); the GStreamer end-of-stream frame loss seen on 1.24.2 is reproduced and fixed or reported first (not reproduced on 1.28.9, D-018). Timing runs name their output codec (T-RTFILE, D-018) |
| image sequence in | M1-04 | the synthetic generator's own output | ground truth travels with it |
| NDI in and out | M4-07 (backend), M4-08 (live run) | NDI runtime loaded at run time; the program runs cleanly without it and reports "NDI unavailable" | the initial build's live input; any sender, chosen at run time (§12.3); 8-bit sources widened to 10 bits (§6.1); never commit the SDK |
| SDI | M4-09 | GStreamer `decklinkvideosrc`/`sink` on the **DeckLink Duo 2** first; a thin C++ shim over the vendor SDK as fallback (M4-10) | composited output on the Duo 2 (§11.4); vendor SDK fetched by `scripts/bootstrap.sh`, never committed |
| ST 2110 | later phase | GStreamer RTP raw + PTP, or Intel MTL | desk study only |

### 12.3 NDI input: any sender, chosen at run time

D-019. The NDI input is not tied to a fixed sender:

- **Discovery.** The backend lists the senders the NDI runtime finds (name and address). Because discovery may not cross subnets, a source can also be given by hand, by NDI name or by address.
- **Selection.** By command-line flag now (`--ndi-source <name or address>`; `--ndi-list` prints what discovery finds and exits), and through the control API (§14, `channels` area) and the operator UI later (M5-01, docs/design/UI.md). **Re-selection** goes to a running video core through its control socket (§13.4) and needs no restart: the input closes the old receiver and opens the new one; frames meanwhile are `NoSignal` (§15 V2: black out at the same timing, graphics cut), and graphics return through re-acquire.
- **Format.** The input accepts whatever the sender offers and reports it in `CaptureInfo`. 1080p59.94 4:2:2 (8 or 10-bit, §6.1) is the expected format and the only one accepted for on-air output; any other resolution, rate or scan is `SignalStatus::WrongFormat` (§15 V3: alarm, black output at the same timing, graphics cut, no crash), and the input recovers when the sender changes back or another source is selected.
- **Picture.** Any picture exercises the clock, delay and composite path. Line placement needs a field the solver can map (markings in view, or a hand-calibrated shot, M2-03); line-placement results only count when the source showed a field view, and reports say which it was.
- **Runtime optional.** Without the NDI runtime the video core starts, lists no sources and reports "NDI unavailable"; a configured NDI input stays `NoSignal`.
- **Clock.** NDI has no house reference: §5.1 (host-clock tick, counted slips).

## 13. IPC

All IPC is local to one machine. POSIX shared memory for frames and layers, Unix-domain `SOCK_SEQPACKET` sockets for messages. Every shared object and message starts with a magic number and `PROTOCOL_VERSION`; a mismatch means the process refuses to attach and exits with an error (§15 row S2). No producer ever waits for a consumer: rings overwrite, and message channels keep only the newest message where that is the contract. The one exception is `Offline` mode (§3.5).

### 13.1 Frame ring (video core writes, others read)

One per channel. 16 slots (at least `L + 8`). Each slot: a sequence lock (odd while being written), `RunId`, `FrameId`, `CaptureInfo`, the picture in the channel's layout, audio and ancillary packets. Readers copy or upload, then re-check the sequence; a torn read is discarded and counted. The video core's delay line is the same ring: output of frame N reads slot N after `L` frames.

### 13.2 Layer ring (render writes, video core reads)

One per channel, 8 slots, keyed by `FrameId`. Each slot: sequence lock, `RunId` of the video core it was rendered for, `FrameId`, scene revision, pose source, the `GraphicConfidence` of each visible graphic, the tile mask and the tiles (§11.3). At the layer deadline the video core uses the slot only if the sequence is even, the `RunId` and `FrameId` match and the slot was committed before the deadline; otherwise the frame goes out clean.

### 13.3 Messages and status blocks

| From -> to | Content | Rule |
|---|---|---|
| analysis -> render | `PoseEstimate` | newest wins |
| control -> render | `SceneSnapshot`, `GateThresholds`, `KeyerPreset` | newest revision wins; resent on reconnect |
| render -> control | gate states and `GraphicConfidence`, on change and at 10 Hz | newest wins |
| video core -> control | counters (dropped, repeated, late, layer misses), signal and reference status | at 10 Hz |
| every process -> supervisor | status block in shared memory: heartbeat, last `FrameId`, state | written every frame or 100 ms |

The serialisation format is chosen and pinned in M4-01.

### 13.4 Video-core local control socket

The video core listens on one local Unix socket only, owned by the service user, with exactly these commands: status, mix enable, mix disable (emergency clean), and, on a channel with an NDI input, list sources and select source (§12.3). The control API's emergency clean (§14) uses it, so taking graphics off air does not depend on the render.

## 14. Control API (outline for Companion; brief §3)

Everything an operator can do is reachable through a documented HTTP + WebSocket API on the control process; the operator app uses the same API. JSON, versioned under `/api/v1`, OpenAPI document served at `/api/v1/openapi.json`. Every mutating request returns the resulting state and its revision, may carry `if_revision` for optimistic concurrency, is applied on a frame boundary and is logged. Requests are idempotent where the meaning allows (take, out, select preset). Bind address and an optional bearer token are configured on the machine; the token lives in a file referenced by path, never in the repo.

| Area | Endpoints (outline) |
|---|---|
| health | `GET /health` (per process and channel: state, latency `L`, counters, alarms); `GET /metrics` |
| channels | `GET /channels`; `GET /channels/{ch}` (gate states, `e95_m`, identity, pose source, analysis rate); `GET /channels/{ch}/sources` and `PUT /channels/{ch}/source` (NDI discovery and selection, §12.3) |
| game state | `GET /game`; `PUT /game` (sport-defined variables, validated by the sport schema); `POST /game/actions/{action}` (sport-defined actions with parameters, for example nudge) |
| graphics | `GET /graphics`; `POST /graphics/{id}/take`; `POST /graphics/{id}/out`; `POST /graphics/{id}/cut`; `PUT /graphics/{id}/style` |
| output | `POST /output/clean` (emergency: all graphics cut, through the video core socket, §13.4); `POST /output/normal`; `GET /output` (mode and latency) |
| keyer | `GET /channels/{ch}/keyer`; `PUT /channels/{ch}/keyer` (select or edit preset); `POST /channels/{ch}/keyer/sample` (rectangle into include or exclude) |
| tracking | `POST /channels/{ch}/tracking/seed` (image point and marking id); `POST /channels/{ch}/tracking/reset` |
| show | `GET /shows`; `POST /shows/{name}/load`; `POST /shows/{name}/save` |
| setup | venue, camera and lens calibration resources for the M5 wizards (defined in M5-01 from the approved UI design) |
| events | `GET /events` (WebSocket): subscribe to `state` (on change), `gate` (on change), `metrics` (1 Hz), `alarms` |

Companion: each button is one HTTP request; feedback (tally of take state, gate state, alarms) comes from polling `GET` endpoints or the event socket. A Companion module or a documented generic-HTTP button set is card M5-08. The operator workflow and button layout come from the design lead's approved mockups (M5-00, docs/design/UI.md, D-020), not from this outline; UI.md §9 lists the API additions M5-01 assesses.

## 15. Failure behaviour

"On air" is what leaves the output connector in composited mode. Every row is tested where a test is named.

| Id | Component and failure | Detected by | On air | Recovery | Test |
|---|---|---|---|---|---|
| A1 | analysis crashes | supervisor (`pidfd`), render (no new estimates) | clean video continues; graphics continue on prediction while the gate allows, then fade or cut (at most 15 frames of prediction) | restart, warm start from the last estimate, re-lock, hysteresis, fade in; target: graphics back within 2 s | T-CRASH |
| A2 | analysis hangs | heartbeat older than 250 ms | as A1 | `SIGKILL`, then as A1 | T-CRASH |
| A3 | analysis late for one frame | pose-wait deadline | none if `e95_m` allows: predicted pose for that frame | automatic | T-LAYER, T-WRONG (lateness injected in `Offline`) |
| A4 | analysis slower than frame rate for a long time | analysis rate metric | more prediction; may fade during fast moves | alarm; fix the cause | T-RTFILE |
| R1 | render crashes or hangs (250 ms) | supervisor; video core (no layers) | clean video continues; graphics vanish on the next frame (a cut, never a frozen or stale layer) | restart; hysteresis; fade in | T-CRASH |
| R2 | render late for a frame | layer deadline | that frame clean (graphics absent one frame); counted | after 3 misses in 1 s: graphics off 1 s, then fade in | T-LAYER |
| G1 | GPU hang or driver reset | both GPU processes fail; kernel log | clean video continues (video core has no GPU context); graphics off | supervisor restarts both when the GPU is back; alarm until then | T-CRASH (GPU process kill; a real driver reset only on HIL) |
| V1 | video core crashes | systemd (unit exit), supervisor (status block, new `RunId`) | **composited: output interrupted** (what the device shows meanwhile, black or last frame, is measured in HIL); fill and key: key gone, switcher shows its clean camera | systemd restarts `notele-video@<channel>` at once (§3.3; device reopen time measured in HIL); render and analysis re-attach to the new frame ring; operator bypass per RUNBOOK | T-VCORE (HIL) |
| V2 | input signal lost | device `NoSignal` | output keeps ticking with black frames; graphics cut (`InputLost`) | automatic when the signal returns; re-acquire | T-INPUT |
| V3 | input in another format | device `WrongFormat` | as V2 | alarm; operator fixes the source | T-INPUT |
| V4 | output device error or late hand-off | `PresentReport` | the device repeats a frame; counted | alarm | T-SOAK |
| V5 | house reference lost | `DeviceTiming.reference_locked` | possible one-frame slips over time; each counted | alarm; restore reference | T-SOAK (with and without reference) |
| C1 | control crashes or hangs | supervisor | none: render keeps the last scene snapshot, graphics stay as they are; operator commands fail until restart | restart (state reloaded from the last atomic save) | T-CRASH |
| U1 | operator app crashes | — | none | restart the app | T-CRASH |
| S1 | supervisor crashes, or its unit is stopped or restarted (`systemctl restart notele-supervisor`) | systemd | clean video continues at the same latency (the video core is in its own unit, §3.3); systemd also ends control, render and analysis (same cgroup), so graphics are cut as in R1 and operator commands fail until control is back | systemd restarts the supervisor, which respawns control, render and analysis; warm start, hysteresis, fade in; target: graphics back within 2 s | T-CRASH |
| S2 | protocol version mismatch after a partial upgrade | attach check | the mismatched process does not attach; per its row above | install a consistent version (installer checks) | T-IPC |
| S3 | disk full | write errors | none: logs and metrics are dropped and counted, never block | alarm; free space | T-DIAG |
| S4 | settings or show file corrupt | load validation | none at runtime; on load the last good version is used | atomic writes (M6) | T-SETTINGS |
| T1 | shot unusable: crowd, tight with no markings, whip pan | gate (`e95_m`, verifier) | graphics fade or cut | automatic re-acquire within 1 s of a usable shot | T-WRONG, T-REACQ |
| T2 | identity ambiguous or changed | identity gate | graphics cut | cues re-establish identity, or the operator seeds it | T-WRONG |
| T3 | camera moved on its mount (tripod knocked) | solve residual, verifier | graphics cut and stay off | alarm "calibration invalid"; re-calibrate the mount | T-WRONG (synthetic mount shift) |
| T4 | lens extender engaged outside the profile | focal range check | graphics cut | alarm; profile with extender (M2-03) | T-WRONG |
| M1 | matte stage fails | render | graphics cut (never drawn without a matte) | render restart path | T-CRASH |
| M2 | keyer preset wrong for the light (paints over players, or vanishes into turf) | `MatteStats` alarm, operator eye | graphics over players or patchy: **not detectable as a wrong line by the system** | operator switches or re-tunes the preset | T-MATTE |

## 16. Crates and dependency direction (brief §8, "Interfaces first")

| Crate | Holds | May depend on |
|---|---|---|
| `notele-core` | the shared types of §4 to §9; projection, surface, prediction and sport-data evaluation (Phase 1 cards) | nothing in the workspace; **no third-party crates in its public types** |
| `notele-ipc` | shared-memory rings, status blocks, message channels (§13) | core |
| `notele-io` | I/O traits (§12) and backends (behind features) | core |
| `notele-engine` | video core and supervisor (lib + `notele-video`, `notele-supervisor`) | core, ipc, io |
| `notele-vision` | detection, solve, identity, filter (lib + `notele-analysis`) | core, ipc |
| `notele-matte` | matte trait and keyer (§10) | core |
| `notele-render` | scene drawing, verifier, gate, layer (lib + `notele-render`) | core, ipc, matte |
| `notele-api` | control process, API, sport rule evaluation calls (lib + `notele-control`) | core, ipc |
| `notele-app` | operator UI | core, api (client types), ipc (preview frames) |
| `notele-tools` | synthetic generator, annotator, evaluation, benchmarks, contact sheets | any |

Hard rules:

- **`notele-engine` never depends on `notele-vision`, `notele-matte` or `notele-render`, directly or through another crate, and never on a GPU or ML crate.** This is what keeps the program path GPU-free (§3.2). Card M1-01 adds a CI check that fails on a forbidden edge.
- `notele-core` has no third-party dependencies in its public interface. Maths libraries (for example `nalgebra` or `glam`, docs/RESEARCH.md §3) may be used inside a crate's implementation, pinned and recorded, never exposed in a shared type.
- `unsafe` stays denied workspace-wide. Two scoped, documented exceptions are foreseen: `notele-ipc` (for `mmap`) and a vendor-SDK FFI crate if the SDI fallback is needed (M4-10). Each needs its own `Cargo.toml` lint override, a comment saying why, and reviewer sign-off.
- `notele-ipc` is a new crate added by this card (P0-D); it was not in the brief's list. It exists so that the video core, analysis, render and control can share the transport without depending on each other.

## 17. Observability and evidence

### 17.1 Per-frame records

Every process stamps each stage of §5.3 with `MonoNs` per frame into a timing record (in its status block, collected by a non-real-time logger). Reports give mean, p95, p99 and max per stage per run, and the count of frames over budget.

### 17.2 Counters and alarms

Counters: input frames dropped by the device, output frames repeated or slipped, layer misses, torn reads, process restarts, gate cuts by reason, log entries dropped. Alarms go to the control API (`alarms` events) and the logs.

### 17.3 Evidence classes

Every reported number names its host and one evidence class, and test reports carry them in their header:

| Class | Host | Proves |
|---|---|---|
| developer | the macOS worker host or a container on it | correctness, rough cost |
| CI | GitHub `ubuntu-latest`, lavapipe | correctness on Linux x86_64 and Vulkan, never timing |
| target | Linux x86_64 + NVIDIA bench or production machine, file or NDI I/O | real-time and GPU timing; over NDI, host latency by timestamp (never connector latency) |
| HIL | the production machine with its SDI hardware | latency at the connectors, dropped frames, soak, device behaviour |

A test whose acceptance needs target or HIL evidence cannot pass on a lower class; it reports "not run" (brief §2.5, T-EVIDENCE).

## 18. Patent and licence awareness

**Engineering notes, not legal conclusions or advice.** Source: the P0-B patent scan (docs/RESEARCH.md §1.2; US only; Google Patents status, no maintenance-fee check; claim 1 read for the three in-force patents below, independent claims of the pending application not read). The notes record which design choice keeps each stage further from each claim as the research read it, so that later cards do not drift toward a claim by accident. Licence: the project is MIT OR Apache-2.0 (D-005). Apache-2.0's patent grant covers contributors' own patents only and gives no protection against third-party patents.

Off-patent and free to practise (expired): the classic recipe of a surveyed 3D field model, a projected line and an include/exclude colour key (Sportvision US 6,229,550 and 6,266,100, expired 2018; PVI US 7,015,978 on multi-colour turf occlusion, expired 2021; SMT US 7,116,342, expired 2024).

| Patent (status per research) | What the claims cover (research reading) | Stage | Design choice that stays further from it |
|---|---|---|---|
| US 8,599,317 (Disney, in force to 2031-05) | camera model from extracted features matched to a database of **dynamic** reference features, refined over frames, then a virtual insertion | tracking | Solve against the **fixed, surveyed field model** (static painted markings) from a calibrated fixed position (§7.3). Frame-to-frame motion (brief §4.2) is used only as the prediction prior for that solve, not stored as a database of reference features learned during the broadcast. The frame-to-frame motion component is the part closest to this claim; card M3-04 must re-read this note before it is built. |
| US 10,080,066 (Disney, in force to 2036-08) | project a 3D model of a mark, take a foreground mask, exclude foreground pixels, **re-allocate pixels by partitioning the region into segments**, render the mark | matte and compositor | A per-pixel key multiplied into the graphic's alpha (§11.2, §11.3), with **no segment partitioning or pixel re-allocation step**. M2-04 note (D-026): the keyer's clean-up is a 3 x 3 median of the per-pixel key, a per-pixel spatial filter; nothing partitions the region into segments or re-allocates pixels. The blend rule (§10.2, D-026 l) is still a per-pixel colour key from operator palettes: it widens what the palette covers, with no segmentation and no pixel re-allocation. |
| US 11,887,289 (Brandmagic, in force to 2043-05) | occlusion key from a pose-stabilised stream with NN foreground/background segmentation, a **per-pixel background colour history** and a smallest-enclosing-sphere test | matte | Keyer from operator-defined include/exclude palettes per preset (§10.2), **no learned per-pixel background colour history**. The Phase 3 segmentation stage must not add one without a recorded review against this note. M2-04 note (D-026): palettes come from operator-sampled rectangles (one ellipsoid per sample, from the rectangle's percentiles) and operator-declared blends between groups of them; the keyer keeps no per-pixel background colour history and no per-pixel state between frames. |
| US 2025/0095157 A1 (pending, filed 2023-09-19; watch) | American-football candidate field lines with NN hash-mark and numeral detection; line confidence raised when a line intercepts them; line identity from intercepted numerals (claims 18 and 20 as summarised) | line identity | Identity from the **whole-field solve against the fixed field model from the known position** (geometry), continuity and operator seed (§7.4); the numeral classifier is a consistency check of a pose hypothesis, **not per-line intercept scoring**. Re-check if it is granted. |

Other in-force patents in the scan (ITRI US 11,979,620 on advertisement placement; Disney US 11,606,512 and US 8,805,007; SMT and SAP multi-view and projection patents) were rated medium to low. Sponsor-branded field graphics (Phase 2 virtual ads) are closest to US 11,979,620 and get their own note when Phase 2 is specified.

Code that must not be read, ported or used (clean room, brief §2.8; docs/RESEARCH.md §2 and §6): BroadTrack code (non-commercial research only: do not read the code, cite the paper), PnLCalib and No Bells Just Whistles (GPL: papers only), Robust Video Matting, `ndi-sdk-sys`, AJA `ntv2-gst` and sn-gamestate (GPL), Ultralytics and FULBO (AGPL), sportsfield_release (non-commercial), Slint (licence conflict), and unlicensed repositories and datasets. Weights trained on non-commercial or NDA datasets are never shipped. The full gate list is in docs/PLAN.md, "Dependency and licence gate".

## 19. Traceability: brief §2 rules -> SPEC -> ACCEPTANCE

| Brief §2 rule | Encoded in | Acceptance tests |
|---|---|---|
| 1. Never air a wrong line | §8 (confidence, verifier, gate, cut vs fade), §7.4 (identity), §5.4 (prediction marked), §15 rows A1, A3, T1 to T4 | T-WRONG, T-CONFCAL, T-FADE, T-REACQ, T-JIT |
| 2. The output clock is sacred | §5 (fixed `L`, budget, deadline handling), §3.2 and §3.4 (video core never waits), §7.5 (prediction), §13 (no producer waits) | T-LAT, T-SOAK, T-LAYER, T-RTFILE |
| 3. Video survives a crash | §3 (processes, supervisor, GPU-free video core), §13.4, §15, §16 (engine dependency rule) | T-CRASH, T-VCORE, T-INPUT, T-IPC, T-CRATES |
| 4. Numbers, not "looks right" | §17 (per-frame records, counters, report format), docs/ACCEPTANCE.md | T-REPORT (every test writes values) |
| 5. No fake features | §17.3 (evidence classes), §3.5 (no timing from `Offline`), the "types only" status of `notele-core` | T-EVIDENCE |
| 6. One engine | §9 (anchors, planes, sport as data, snapshots), §10.1 (replaceable matte) | T-ONE-ENGINE, T-MATTE |
| 7. One coordinate convention | §4 and `crates/core` | T-CONV |
| 8. Clean room | §18, docs/PLAN.md dependency and licence gate, THIRD_PARTY.md | T-LICENCE |
| 9. Private (now: public repo, nothing private in git, D-001) | §9.2 (venue files outside git), AGENTS.md rule 9, `scripts/check-hygiene.sh` | T-HYGIENE |

## 20. Left open on purpose

These are implementation choices for Phase 1 cards, inside the contracts above; none changes an interface:

- detector architecture and training recipe (M3-01); solver library (M3-02; candidates in docs/RESEARCH.md §3);
- filter process-noise values and identity decay rate (M3-03, M3-04);
- keyer lookup-table size and spatial filter (M2-04): **decided** (D-026): 129 x 129 x 129 `f32` nodes at 8-code spacing in a storage buffer, trilinear lookup; a 3 x 3 median of the key (§10.2);
- IPC serialisation crate (M4-01);
- whether the nodal offset needs a per-focal table (M3-02 measures it, §4.5);
- whether hot-standby analysis is needed (M4-05 measures restart time, §3.3);
- which shared-GPU mitigation, if any, is needed (M4-06 measures it, §5.5; options 1 to 4 stay inside the contracts, option 5 would be a SPEC change);
- whether a systemd watchdog kills a hung video core (M4-05, from T-VCORE values, §3.3);
- the output device's lead, which decides `L = 4` or `L = 5` (M4-09 on SDI, §5.2).

Questions that need Caleb are in docs/PLAN.md, "Open questions for Caleb".
