# Specification

Owned by card P0-D (brief §9.5). Status: **proposal, pending the Phase 0 gate.** Written before any domain code (brief §2.7, §8 "Interfaces first"). Nothing in it is implemented; the shared types it names compile in `crates/core`, `crates/io` and `crates/matte` as types and signatures only.

How to read it:

- **Must**, **never** and **always** are binding on every card. *Should* is the default unless a card records a reason in `docs/DECISIONS.md`.
- Section numbers are stable. Code doc comments cite them (`SPEC §4.6`); renumbering is a breaking change.
- The Rust types in `crates/core/src` are normative for names, fields and units. This document is normative for behaviour. A disagreement between the two is a bug: fix both in one pull request.
- Every number here is a design value unless it says "measured". Measured values name their host and evidence class (§17.3). None of the timing budgets has been measured on the target yet (docs/STATUS.md, "Stack spike").

Contents: 1 Scope · 2 Overview · 3 Processes and fault domains · 4 Coordinate convention · 5 Output clock and latency · 6 Video, colour, audio, ancillary · 7 Tracking contract · 8 Confidence and gating · 9 Scene and sport data · 10 Matte · 11 Compositor and layer · 12 I/O traits · 13 IPC · 14 Control API · 15 Failure behaviour · 16 Crates and dependency direction · 17 Observability and evidence · 18 Patent and licence awareness · 19 Traceability · 20 Left open on purpose

## 1. Scope

Phase 1 (docs/PLAN.md M1 to M6): cameras on fixed tripods, 1080p59.94 SDR, one camera channel proven, designed for several channels sharing one game state. Two sports, as data (D-030):

- **Basketball** is the real-footage sport and the first graphic target: a **static logo or ad on the court floor, under the players** (an image-filled field area, §9.1, §9.5). The first live use is one locked camera over NDI with a calibrated fixed pose (§7.6); tracking follows in M3.
- **American football** keeps its M1 presets, synthetic suite and graphics (a first-down line and a line of scrimmage, then the M5 rule graphics); its real-footage validation moves to the next season (docs/PLAN.md M2-16).

All of it runs on one general engine (brief §1, §2.6): nothing outside `data/sports/` and the show's graphics files knows which sport it is drawing.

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
- **The GPU keep-alive and the go-live gate are units too (D-068).** `notele-gpu-keepalive.service` runs `scripts/hil/gpu-keepalive.sh` (`Restart=always`); `notele-gpu-preflight.service` is the D-058 gate on the control config (`Type=oneshot`, `RemainAfterExit=yes`, ordered after the keep-alive). The supervisor has `Wants=` and `After=` on the keep-alive and on its channels' video units, never `Requires=`, and does not name the gate: the gate is pulled in by `notele.target` alone and watches the clock while the engine runs (D-058 a), so nothing waits for it and a supervisor restart never re-runs a failed gate (D-068 f). A refused gate leaves its own unit failed and visible (`systemctl --user status notele.target`) and does not stop the engine, and control's `[gpu]` watch keeps refusing TAKE at a slow clock (D-058 c). `notele.target` wants all of them. Every notele unit sets `StartLimitIntervalSec=0`. The templates are in `deploy/systemd/`, rendered with absolute paths by `scripts/install-units.sh` (which refuses when a binary, config or script the units name is missing) and linted by `scripts/check-units.sh` in CI.
- **Environment comes only from the unit files (D-068).** Every `ExecStart=` is an absolute path to a built binary, or a tracked script run by `/bin/bash` without `-l`; each unit sets `PATH` itself (`Environment=`) and, where the NDI runtime is used, `NDI_RUNTIME_DIR_V6` (rendered by the installer from `--ndi-dir`). Nothing runs `cargo` at service time, and no shell profile is read: a missing binary or runtime fails the installer, or the unit at start with its path named.
- **The supervisor's own liveness (D-068).** The supervisor unit is `Type=notify` with `WatchdogSec=3` and `WatchdogSignal=SIGKILL`: the supervisor sends `READY=1` once control is spawned and `WATCHDOG=1` from its main loop every 500 ms (to `$NOTIFY_SOCKET`). A frozen (`SIGSTOP`) or wedged supervisor is killed and restarted by systemd with its cgroup, as a crash (row S1). This watchdog is on the supervisor unit only; it is not the video-core watchdog below. The supervisor also beats into its own status block `/<prefix>-st-sup` every 100 ms and writes one JSON line per event (spawn, ready, exit, hung kill, back-off, alarm, core live, stale or restarted, each with `CLOCK_MONOTONIC` ns) to its journal and an optional events file.
- **Why the video core is not the supervisor's child.** With systemd's default `KillMode=control-group`, every process in a unit's cgroup is killed when the unit stops or restarts, including when its main process dies and `Restart=` brings it back. A separate process group or a missing parent-death signal does not take a process out of the cgroup. A video core spawned by the supervisor would therefore die on `systemctl restart notele-supervisor` and on every supervisor crash. `KillMode=process` on the supervisor unit was rejected: systemd would then leave every child, hung ones included, behind across supervisor restarts, and clean shutdown would depend on our code (D-013).
- **No dependency that carries a stop or restart across.** A video unit has no `PartOf=`, `BindsTo=`, `Requires=` or `Requisite=` on the supervisor unit, and the supervisor unit refers to video units only through `Wants=` and `After=`. Stopping, restarting or crashing either side therefore never stops the other. The installer (M6-03) ships the unit files; a CI check lints them for exactly these rules (T-CRASH, static part).
- **Shared memory outlives the processes.** The rings and status blocks (§13) are POSIX shared memory in the host's `/dev/shm`. No notele unit sets `PrivateDevices=` (a private `/dev` hides the GPU and SDI device nodes and replaces `/dev/shm`), `RemoveIPC=yes` or `DynamicUser=` (both delete the unit user's POSIX shared memory when the unit stops). The service user is a system user, because logind's default `RemoveIPC=yes` deletes a regular user's shared memory when its last session ends. M6-03 checks these settings against the installed systemd version.
- **The supervisor and the video core.** The supervisor never starts, stops or signals a video core; systemd restarts a video core that exits. The supervisor finds each video core through its status block (§13.3: pid, `RunId`, heartbeat), reports it, and raises an alarm when its heartbeat is older than 250 ms or a new `RunId` appears (a restart). It starts a channel's render and analysis once that channel's video-core status block is live, and re-attaches them to the new frame ring after a video-core restart. A hung video core (process alive, heartbeat stale) is an alarm only in Phase 1. Whether a systemd watchdog (`WatchdogSec=`) should kill it is decided in M4-05 from the T-VCORE values, because it trades a frozen output for a restart gap.
- **Supervisor crash or restart.** systemd kills the supervisor's cgroup (control, render and analysis) and starts the supervisor again, which spawns them again. The video core, in its own unit, keeps running: output keeps ticking with clean video at the same latency, graphics are cut (as row R1) and come back through warm start, hysteresis and fade-in inside the same 2 s target, and operator commands fail until control is back (§15 row S1, T-CRASH).
- Liveness: every process writes a heartbeat (counter, last `FrameId`, state, monotonic time, its own pid) into its status block (§13.3) every frame, or every 100 ms if it is not frame-driven. Process exit is detected by polling `waitpid` (`std::process::Child::try_wait`) every 5 ms, so at most 5 ms late; `pidfd` is not used because std's is unstable and `unsafe` is denied outside `notele-ipc::sys` (D-068). A process is **hung** when its heartbeat (with its own pid; a beat left by an earlier run does not count) is older than 250 ms (analysis, render) or 1 s (control). A hung child of the supervisor is killed with `SIGKILL` and treated as exited (for the video core, see above); a frozen child (`SIGSTOP`) is a hung child. **Start grace (D-068):** a child that writes no heartbeat within `start_grace_ms` of its spawn (default 20 s: the render opens the GPU and the venue before it attaches and beats) is treated the same way, so a child stuck in start-up is restarted, not waited on for ever.
- Restart policy for the supervisor's children: restart at once; if it exits again within 10 s, back off 0.5 s, 1 s, 2 s, then 5 s repeatedly; a run of 10 s or more resets the back-off. The supervisor never stops restarting a process, and it raises an alarm (§17; `restart_storm`) after the third restart in 60 s. A render that exits after its video core restarted (a new `RunId`) is started again without back-off once the new core's block is live: that is how it re-attaches, not a fault of the render (D-068).
- Warm start: analysis restores the last published `PoseEstimate` from the status blocks, which outlive the processes (§13.3), so after a crash it re-locks by continuity instead of a global search (§7.4). Model files and GPU kernels (for example TensorRT engine caches) are prepared at install time, never at restart, so that restart fits the 2 s recovery budget of M4 (§15, ACCEPTANCE T-CRASH).
- Hot standby (option, decided by measurement in M4-05): if a measured analysis restart is longer than 1.0 s, the supervisor keeps a second analysis process initialised and idle, and switches the pose channel to it on failure.

### 3.4 Real-time behaviour of the video core

- Threads: capture, output (driven by the output device's tick), and mix. Each runs `SCHED_FIFO` (through `rtkit` or `CAP_SYS_NICE`, set up by the installer, never by agents), pinned to cores kept free of the GPU processes. Memory is locked (`mlockall`) and pre-allocated at start-up. `SCHED_FIFO`, pinning and `mlockall` are applied by the video core from its `[rt]` configuration (D-035).
- **Without root (D-075).** `[rt] policy = "rtkit"` gives the same three threads `SCHED_RR` at `rt.priority`, granted by `rtkit` (`org.freedesktop.RealtimeKit1`, on the system bus) with no capability, no `limits.conf` and no installer step: rtkit caps the priority at its `MaxRealtimePriority` (20 on Ubuntu) and answers only a process of a user with a local session, which the user units (§3.3) are; a process reached over SSH alone is refused and runs as before. The process's `RLIMIT_RTTIME` is set to soft 100 ms, hard 200 ms (rtkit's `RTTimeUSecMax`, which rtkit compares with the hard limit) before every request and again on every RT monitor pass, because a `SIGXCPU` moves the soft limit 1 s up: a real-time thread that runs 100 ms without blocking gets `SIGXCPU`, which the process's handler logs (`notele-video: rt: SIGXCPU: …`) instead of dumping core, and at 200 ms the kernel kills the process (no thread here comes near it; there is no self-demotion: the kill is the watchdog, D-075 (j), (k)). Each thread reads its policy back, so the summary's `rt_setup` says what the thread actually runs. `[rt] input_threads` names threads the core does not create, and accepts only the NDI receiver's `ndir:video`, `ndisrc:src` and `ndir:conn` (the SDK's connection thread, which waited up to 218 ms a second for a CPU beside a ProRes HQ encode): threads measured with a small, bounded CPU use; adding one needs a measurement and a code change, and a `notele*` name is refused. They get `SCHED_RR` at `rt.priority - 1` from the RT monitor (`notele-rtw`, below). Pinning (`rt.cpus`) is left unset there: it cannot keep another job off those cores without a cpuset, which the user manager is not delegated.
- **The RT monitor and the go-live posture (D-075, review round 1).** One non-real-time thread per process (`notele-rtw` in the core, `notele-render-w` in the render) holds the process's RT report: its own real-time threads register their outcome in preallocated slots before their steady loop (no lock, no allocation after it); external threads are found by name in `/proc/self/task` every 500 ms (never the monitor's own thread, the main thread or a `notele*` name), asked from rtkit, asked again 20 s after a refusal while they exist, and a thread that ends during its request is `exited`; every grant is read back every pass and marked `lost` when it no longer holds and asked again 20 s later, like a refused one (rtkit's canary demotes on starvation and grants again afterwards); an own thread that exits while its process runs makes the process `incomplete`; a requested name not seen within 10 s of the start is `missing`; a name seen before whose threads are all gone (an NDI source outage removes `ndir:conn`) is `exited` and leaves the state alone, since no thread runs without its grant, and a new thread of it is asked at once. Only a thread positively gone (`ENOENT` or `ESRCH` from `/proc`) counts as ended: a thread listing or a read-back that fails for any other reason (`EMFILE`, `EIO`…) keeps every tracked thread and every refusal or loss, marks a grant `unverified` (never still `granted`) until a read proves it again, and is logged once. The report's state is `off`, `starting`, `complete` (every requested grant held) or `incomplete` (any missing, refused, lost or unverified), never `complete` while a requested thread lacks its grant; every transition is logged at once (`<process>: rt: thread …`, `… rt: state …`), with a reminder every 60 s while `incomplete`. The core serves it on its control socket (`RT_STATUS`), the render sends it to control (`RENDER_RT`). `[rt] require` (core) and `--rt-require` (render) make it required: control then refuses TAKE (409 `rt_incomplete`, or `rt_starting` while it settles) and takes out every taken graphic while it is `incomplete` (red alarm `rt_incomplete`; amber when not required, TAKE allowed). With `policy = "rtkit"` a refusal never stops the core (a session or rate-limit state a restart does not fix); with `policy = "fifo"`, `require` still refuses to start on a refused setting (D-035).
- Real-time threads never block on I/O, locks held by non-real-time code, logging or allocation. Logs and metrics leave through bounded lock-free queues; when a queue is full, entries are dropped and the drop is counted.
- GPU processes run at normal priority, except the render's frame thread and the driver threads it waits on (D-075): `notele-render --rt-priority <p>` asks rtkit for `SCHED_RR` at `p` for the thread that runs the frame loop, below the video core's threads (the first-use setting: core 20, NDI receive 19, render 10), so a CPU-heavy job beside the engine does not take the render's frame window; `--rt-thread <name>` (repeatable) gives threads the render does not create, by name, `SCHED_RR` at `p - 1` from the RT monitor, and accepts only the two NVIDIA Vulkan driver threads the frame loop waits on on the first-use workstation, `[vkps] Update` (every frame) and `[vkrt] Analysis` (now and then, under a millisecond each time). Without them the first 10 to 15 s of a CPU-heavy job leave those threads waiting for a CPU (`[vkrt] Analysis` up to 149 ms in one second) and the frame thread with them: the render enters degraded, and once its heartbeat went 250 ms stale and the supervisor restarted it. Refused, the render runs at normal priority, its RT monitor says so at once, and it never exits because of it; `--rt-require` makes its report required (above). The render's other threads (the driver's others, the image loader, which `--rt-thread` refuses because a long decode would trip rtkit's 200 ms limit) and analysis stay at normal priority. GPU processes are still the ones that may be late; the clock does not wait for them (§5.4).
- **What the first-use host installs (D-075).** Nothing more: `rtkit-daemon` (package `rtkit`, a dependency of `pipewire-bin`, so on every Ubuntu Desktop 26.04; 0.14 on the first-use workstation) and its polkit rule (`allow_active`, `allow_inactive`: a local session) are already there, and the real-time settings above are in the engine's configuration: `[rt] policy = "rtkit"`, `priority = 20`, `require = true`, `input_threads = ["ndir:video", "ndisrc:src", "ndir:conn"]` in `video-<channel>.toml`, and `"--rt-priority", "10", "--rt-require", "--rt-thread", "[vkps] Update", "--rt-thread", "[vkrt] Analysis"` in the render's argv in `supervisor.toml` (RUNBOOK §6, M4-05): the first-use host's shipped configuration is required (D-075 (f)). `SCHED_FIFO` through `CAP_SYS_NICE`, `LimitRTPRIO=`, `isolcpus` and cpuset delegation are root steps and are not used there.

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

**Frame convention (sport schema 2; card MB-01, D-074).** Handedness, units and `+z` up hold for every sport. Where the origin and `+x` are is the sport's `[frame] convention`: `"centre-lines"` (the default, and every schema-1 file) is the definition above; `"stated"` means the sport file fixes the origin and `+x` itself, with `origin_note` (prose) saying where, for a field with no centre lines. A venue of a stated sport records no sideline choice: its `reference_sideline` is `"sport-frame"` (venue schema 2, §9.2), and the two are checked where venue and sport meet (`VenueFile::check_frame`): `sport-frame` with a centre-lines sport, or the minus-y token with a stated sport, is an error naming `reference_sideline`.

### 4.2 Playing surface (crown)

The field is a 3D surface `z = h(x, y)` from day one (brief §4.3). Markings and field-anchored graphics are defined by their `(x, y)` only (`SurfacePoint`) and always take `z` from the surface, so they drape on it.

| Model | Definition | Use |
|---|---|---|
| `Flat` | `h = 0` | synthetic tests; fields known to be flat |
| `Crown` | `h(x, y) = -c * (y / w)^2`, `c` = crown height (centre above sideline), `w` = centre-to-sideline distance | the default for a crowned field; `c = 0` is the flat field |
| `Grid` | heights surveyed on a regular grid, bilinear interpolation | a survey shows the field is not a clean parabola |

The origin is on the surface (`h(0, 0) = 0`), so a crowned field has negative `z` toward the sidelines. Outside the model's `FieldExtent` the height is clamped to the nearest edge point. Crown values (docs/RESEARCH.md §5): none in the NCAA or NFL rules; NFHS recommends 1/4 in per foot on natural grass (about 20 in of rise); NFL guidance (non-binding) is a 0.25 to 1 % subgrade slope. So a crown is per venue and unknown until surveyed: it is measured by survey or fitted at venue calibration (M2-03), and `Flat` is never assumed for a real venue without evidence.

**Surface planes (card MB-01, D-074; `crates/core/src/field/plane.rs`).** Besides the ground, a field model carries bounded, flat, one-sided faces in the field frame (`SurfacePlane`): an id (`PlaneId`, `[a-z0-9_]+`, at most 32 characters, unique), a horizontal base `a -> b` at height `z0` (`|b - a|` at least 1 mm), a tilt from horizontal `0 <= tilt <= π/2` (0 a raised level face, π/2 a wall) and an extent up the face `v_min < v_max`. Local coordinates `(u, v)`, metres: `u` along the base from `a` (`0..|b - a|`), `v` up the face. With `e_u = (b - a) / |b - a|` and `l = z x e_u` (horizontal, to the left of `a -> b` seen from above), the face rises toward the left: `e_v = cos(tilt) l + sin(tilt) z`, and the point at `(u, v)` is `(a, z0) + u e_u + v e_v`. Its **visible side** is the normal `n = e_u x e_v = cos(tilt) z - sin(tilt) l` (upward below π/2; for a wall, toward the right of `a -> b`). Nothing is drawn on a face whose camera centre `C` has `n . (C - p)` at or below the side tolerance `1e-9 x max(1 m, |C - (a, z0)|)` (an eye in the face is refused, never classified by rounding; the endpoint tilts 0 and π/2 use exact sines and cosines) (§11.2). The direction of `a -> b` therefore chooses which way a slope falls. A plane is a separate surface, not a change to `h(x, y)`: the ground models above are unchanged. A marking or a field-anchored graphic says which surface it is on (`SurfaceRef`: `Ground`, the default, or `Plane(id)`); on a plane its `(x, y)` are the plane's `(u, v)` (§9.1). Ground markings and plane markings are kept in separate lists of the `FieldModel` (`markings`, `plane_markings`), so a consumer that assumes the ground (the synthetic generator, the line verifier, annotation and the calibration solve) can never read a plane marking as ground; each also filters explicitly.

Indoor courts (D-031 h): a court is built flat, so the court presets and `SYN-BB` use `Flat`. At a real court, M2-03 still fits the crown term from the annotated frames and reports it with its standard error; the venue file keeps `Flat` unless the fitted crown is significant (more than twice its standard error) and larger than 5 mm, in which case it keeps the fitted model. Either way the fit is the evidence this section asks for.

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
- **Fixed per lens** (`LensProfile`): raster, principal point (constant over zoom in Phase 1), the distortion-versus-focal table (`LensSample`s, interpolated linearly in `ln(focal_px)`), the focal range including any extender the profile covers (the fitted swept span widened to `[fmin / focal_end_ratio, fmax * focal_end_ratio]`, default ratio 1.01, D-049; the first/last sample's distortion is held in those ends), and `max_valid_radius`, checked at calibration to cover the raster corners with margin. It may not exceed any sample's conditioned radius: the largest `r` with `d(r * s(r))/dr >= 0.1` on `[0, r]` (`MIN_RADIAL_SLOPE`). That keeps the limit inside the turnover, where `r * s(r)` stops increasing: near it the inverse is ill-conditioned (an error `e` in the distorted radius becomes `e / g'` in `r`) and cannot meet the 1e-12 tolerance below. (M1-02 tightened this from "strictly increasing": its property test found the inverse failing to converge close to the turnover.)
- **Per frame:** the distortion actually used. Normally the profile value at that frame's focal length; the solver may refine `k1` when enough markings are visible (§7.3), and the refined value is what is published and drawn. The frame's valid radius is the smaller of `max_valid_radius` and the conditioned radius of that frame's distortion.
- Projections with `r` beyond the frame's valid radius are invalid (`None`), never extrapolated.
- **Inverse** (`undistort`): safeguarded Newton iteration on `r` (a step that leaves the bracket becomes a bisection step), converged when a step is at most 1e-12 in `r`, at most 20 updates, the last one's iterate checked too; when that has not converged (Newton can cycle inside a bracket it barely shrinks), the bracket it kept is bisected to a width of 1e-12 or to adjacent floats (at most 1 100 halvings, which always suffice). Every root the Newton phase found before card t_6f038794 is returned bit for bit (D-077). A missing root is a located failure, never a silent `None` to a check: `try_undistort` says why (`UndistortError`: bad input; `BeyondValidRadius { rd, limit }`; `NotConverged { rd, lo, hi }`, which the bisection bound makes unreachable), and the pixel form carries the pixel; `LensProfile::check` reports `CornerNotInverted` and the renderer's view region `DrawError::LensNotInverted` for a `NotConverged`, never "outside the valid radius". `undistort` is `try_undistort(..).ok()`.

### 4.7 Projection

One implementation of the `Projection` trait (`crates/core/src/camera.rs`), in `notele-core` (card M1-02). The vision, render and tools crates all call it. Field point -> camera frame (§4.5) -> normalised -> distorted pixels (§4.6). Required properties, tested in M1-02 (T-CONV):

- project then pixel ray then intersect with the surface returns the original surface point within 1e-6 m;
- the optical axis projects to the principal point within 1e-9 px;
- a level camera at pan 0 sees `+x` to the right and `+z` up in the image.

### 4.8 GPU precision

The GPU gets `f32` only. Before upload, field geometry is made camera-relative on the CPU in `f64` (subtract the projection centre), and the rotation and lens parameters are uploaded per frame. Graphic shapes are tessellated along their length so that the chord between vertices differs from the true distorted, draped projection by at most 0.02 px. This holds for arcs too (D-031 a): an arc is subdivided in angle until each chord meets the same 0.02 px bound against the projected arc (centre line and both edges), checked on the CPU in `f64` before upload; the tessellation reports its worst chord error per frame, and T-CONV includes arcs. An image fill (§11.2) adds no vertices: the image is sampled per pixel from the surface point under the pixel, so its placement error is the projection's, not a tessellation's. The GPU projection must agree with the `f64` reference within 0.05 px over the synthetic suite (T-CONV). (The spike measured < 1.5 px between its GPU line and its CPU reference; that check measured rasterised line centres, not vertex positions, and had no tessellation, so it is not evidence against this bound.)

## 5. Output clock and latency (brief §2.2)

### 5.1 Clock and frame identity

- The output device's tick is the clock. On SDI the output is locked to house reference, and the camera is locked to the same reference, so input and output run at the same rate with a fixed phase. Without reference the device free-runs and frame slips can occur (§15 row V5).
- On NDI there is no house reference: the video core ticks on the host clock at 60000/1001 (`DeviceTiming.reference_locked` is `None`), and the sender runs on its own clock. The NDI input is a frame synchroniser on that tick (D-039 a): the receiver queues what the sender delivers, `capture` takes the oldest frame at each tick once two are queued and keeps at most three, so a frame leaves two to three periods after it arrived and jitter up to a period moves nothing. When the two clocks drift apart the input gains or loses a frame now and then: a frame is discarded (sender fast) or the last picture repeated (sender slow); each slip is counted like row V5, and the output never stops ticking.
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
- **Render late for frame N:** at the layer deadline the video core outputs frame N clean. The miss is counted (T-LAYER). After three misses within one second the render enters "degraded": it keeps graphics off for 1 s and then re-shows them through the normal fade-in. Misses before the render's first frame committed by its deadline (a new render's start-up) still go out clean and are counted, but do not count toward entering degraded (D-068 k). A late layer is never applied to a later frame.
- **Mix late at the tick:** the output presents that frame clean from the delay line on its tick (counted, alarmed); a mix that finishes after its tick is discarded, never applied to a later frame. **Hand-off late** (the device call returns after the next tick): counted and alarmed; the device repeats or slips one frame, which T-SOAK counts.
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
- **Images** (D-031 b; the floor logo, §9.1, §9.5) are PNG files, 8 or 16 bits per channel, RGB or RGBA, read as gamma-encoded BT.709 R'G'B' with straight (not premultiplied) alpha; an embedded ICC profile, gamma or chromaticity chunk other than sRGB/BT.709 (and any HDR `mDCV`/`cLLI` chunk) is refused with a located error rather than converted. Each texel is converted once at load, in `f64`, off the frame path: premultiplied by its alpha and stored with its mipmaps (built in premultiplied `f64`) as a 16-bit-per-channel premultiplied R'G'B'A texture (`Rgba16Float`, D-037, which supersedes D-031 b's "filtered in premultiplied Y'CbCr" and gives the equivalence; the format and anisotropy measured are in STATUS). The image rides the compositor's layer unchanged (D-034): the shader samples the premultiplied R'G'B'A and the compositor converts every fill, flat colour or image, to limited-range Y'CbCr once per pixel with the one BT.709 matrix, then premultiplies the chroma per pixel (D-031 b). No step converts video to RGB. Fine colour detail in a logo is limited by 4:2:2 like everything else on the output: chroma is carried at half horizontal resolution (§11.3).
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

Courts have few repeated markings, but the two halves are mirror images and the lane and circle markings repeat once per half: a tight shot of one lane looks like the other. That is the court's identity trap (`SYN-BB-AMBIG`, M2-14, the court analogue of `SYN-AMBIG`), handled by the same cues. A fixed pose (§7.6) carries the identity confirmed by the operator at calibration: `p_correct = 1` and a constant epoch while the stillness check and the verifier pass.

### 7.5 Filter, prediction and the published estimate

- State per channel: `(pan, tilt, ln focal)` and their rates, with covariance; a constant-velocity Kalman filter with process noise tuned on synthetic and real motion (M3-04). Measurements arrive irregularly when analysis skips frames.
- Analysis always takes the newest complete frame from the ring and skips stale ones.
- After each analysed frame it publishes a `PoseEstimate` (`crates/core/src/tracking.rs`): frame, source, pose, rate, covariance, solve quality and identity.
- **Prediction** to a later frame is a pure function in `notele-core` (card M3-04) so the render process can run it without linking the vision stack: `pose(N) = pose(k) + (N - k) * rate`, covariance grown by the process noise for `N - k` frames. A prediction is always marked `Predicted { horizon_frames }`.

### 7.6 Fixed pose for a locked camera (D-031 e; the first-use path)

A camera that is locked off (pan, tilt and zoom do not move while graphics are on) needs no tracking: its pose is the one solved at venue calibration (M2-03). The render then uses a `PoseEstimate` with `source = PoseSource::Fixed { calibration_revision }`, zero rate, the calibration's covariance, `SolveQuality` from the calibration, and the identity confirmed at calibration (§7.4). No analysis process is needed. Rule 1 still holds because two live checks run on every frame in the render, against the pixels being aired:

- **Verifier** (§8.3): for a fixed pose it samples every verifiable `Line` marking in view, not only those near the graphic, so a pose that no longer matches the floor is seen anywhere in the picture.
- **Stillness check**: the image displacement of the floor between the calibrated view and the current frame, measured at up to 64 small patches of textured floor chosen at calibration (inside the field extent, away from the graphics), each patch used only on frames where the matte keys it paintable. Displacement per patch is found by normalised cross-correlation against the patch's reference crop, to 0.1 px; the frame's value is the median over usable patches. Thresholds (provisional, `notele-core` constants, tuned by M3-07 with evidence): above **0.5 px** the graphic fades out; above **1.5 px**, or with fewer than 8 usable patches for more than 15 frames, it is cut (`CutReason::CameraMoved`). It is a gate input only: it never moves the pose. A camera that was bumped therefore loses its graphics until it is put back or re-calibrated; it never carries them to a new place.

The fixed-pose covariance is the shot's marginal block of the joint calibration covariance, including mount, principal-point and profile uncertainty, not a pose-only conditional inverse. Reported mount, principal-point, sweep-step distortion and crown standard errors use the same two-component error model (D-049): independent row error plus a shared signed marking/component bias within an image group. Locked frames share their shot's image group; returning sweep holds share a knot only within `focal_end_ratio` of that knot's smallest focal (bounded span, not chained adjacent ratios); moving frames have separate groups. Exact linearised residual moment equations account for the shared offsets absorbed by the fit, using observation rows and the full information including radial priors; there is no additional `N/(N-p)` scaling. The between sigma used is at least `CalSettings::bias_floor_px` (default 0.05 px), from the snap's documented +/-0.086 px per-line pixel-phase bound (D-028; sigma 0.086/sqrt(3), rounded up). `calibrate venue` prints within sigma, estimated and used between sigmas, and cluster count without changing schema-1 files. The synthetic covariance test models snap bias as a shared signed curve-normal offset (and shared 2D point offsets), not an arbitrary whole-image translation of an arc; real clicks' correlation structure and real snap bias remain M2-13b evidence.

The reference crops are captured once at calibration and refreshed only by the operator's re-calibration, never updated from live frames (§18, US 8,599,317 and US 11,887,289 notes). A fixed pose is valid only for the camera, lens and zoom it was calibrated with; any operator action that changes them (a different lens, an extender, a moved zoom ring) requires re-calibration, which the operator app states (docs/RUNBOOK.md, M6-06).

### 7.7 Registered pose for an operated camera (card MB-04r, D-083; §21.4's design, built synthetic)

An operated camera (the baseball CF pitch camera, §21.4) has no fixed pose: each frame's pose is **registered** on that frame's own pixels against the venue's static reference framings (`[[reference]]`, venue schema 3, §9.2). The render computes it beside the stillness search, on the frame delay; no analysis process is involved. Generic: nothing in it names a sport.

- **Static references (§18, the US 8,599,317 row).** `notele_render::register::ReferenceSet::from_venue` prepares the references and their patches once from the venue file, opened read-only; the set has no mutating method and no interior mutability, and the source holds it behind an `Arc`. Nothing on the live path adds, refines, re-weights or replaces a reference or a patch. Every measurement is against the stored patches; the previous frame's result is only a **search seed** (where to look), never a reference and never stored as one. The stored patches are each the **mean of the reference's calibration hold** registered to the reference frame, computed offline by `calibrate venue` from the calibration recording only and written in the venue file (`[reference.patch_mean]`, §9.2; D-083 review round 2); the render loads them read-only like any patch. Tests: `register::tests::register_static_references_over_a_loss_and_a_reacquire` (the set's content digest unchanged over a run with a loss and a re-acquire) and `register::tests::no_api_takes_a_live_frame_into_a_reference`.
- **Motion** (`notele_core::pose::registered::ReferenceMotion`). A rotation vector about the reference camera's axes (right, down, forward) and `ln` of the focal ratio, applied in the reference's **undistorted** coordinates with its own `k1`, `k2` and the shared principal point (`warp`: undistort, rotate, re-project with focal `f_ref x ratio`). Not a pixel similarity.
- **Matching** (`notele_render::register`, CPU, 10-bit luma). The reference is chosen **by geometry** from the seed (`pose::registered::choose_reference`: the references whose validated focal range contains the frame, then the nearest optical axis, then the smallest `|ln ratio|`), never by a classifier. Coarse stage: the 20 most textured patches at the pyramid level where a patch is 16 px, warped by the seed's local affine map, NCC over ±12 px (1080p-equivalent), a parabola to sub-pixel. Fine stage: every patch at full resolution, usable only where the matte keys all of its predicted footprint paintable, integer NCC over ±3 raster px (a peak on the window's edge is not bracketed and never an inlier), then inverse-compositional Lucas-Kanade with a gain and an offset. A patch whose shift information is below 0.1 of its strong direction is an **edge patch** (the aperture problem): searched, bracketed and refined across its edge only, and its along-edge position carries no weight (its information shape). After a loss (2 refused frames whose reason says the matching lost the camera) each frame first tries the seed, then searches one reference coarse to fine (the 8 px level, a ±256 px shift grid at focal ratios 0.94, 1, 1.06, refined; an ambiguous best, within 0.1 of the best score more than 6 level px away, is refused so a repeated texture never locks a wrong period). A refused frame whose matching found the camera (at least 16 inliers in 3 quadrants, refused only for its residual, focal range or model check) seeds the next frame's search.
- **Fit.** Huber IRLS (Gauss-Newton) on the 2D residual in each match's information metric (`sqrt(rᵀ H r)`, `H` normalised to trace 2, its smaller eigenvalue floored at 0.02 of the larger), Huber constant 2.5 robust scales (the median residual length / 1.1774, floored at 0.05 px), outliers beyond `max(3 scales, 0.5 px)`. The covariance the gate uses is `s² (JᵀWJ)⁻¹` (`s²` from the weighted residuals, floored at (0.02 px)²) inflated to the sandwich under a spatially correlated matching error (`exp(-d²/(2 L²))`, `L` = 200 px, the top of the shimmer range) (`CovarianceKind::PlainInflatedToCorrelated`, D-083; `Fit::covariance`). The covariance the registered e95 uses (`Fit::covariance_used`, D-083 review round 2) adds a **reference term** for what the frame's residuals cannot see (`Fit::covariance_reference` = `Σ_motion + Σ_patch`): `Σ_motion` the reference's `motion_covariance` (the common-mode error of the reference's coordinates) and `Σ_patch = A⁻¹ Jᵀ W C W J A⁻¹` over the frame's inliers with the fit's `A`, whitened `J` and weights `W`, `C` the 2 x 2 blocks `σ² exp(-d²/(2 L²)) I₂` (`σ` the reference's `patch_sigma_px` times the focal ratio, `d` the two matches' frame distance, `L` = 200 px). A reference without `[reference.patch_mean]` has no covariance used: its registered e95 is infinite (fail-closed).
- **Gating on the registered e95** (`pose::registered::REGISTERED_E95_GATES`, D-083 review round 2): no graphic gates on a registered e95 until T-REG's accuracy row passes on the synthetic sweep; while the constant is false the registered graphic gate reads every registered e95 as infinite, so no registered graphic fades in (`RegisteredStep::note` says why). Built false and swept; **true** since T-REG passed with the reference term on every leg of the sweep (clean, 30 Mb/s and the 10 Mb/s set, the 0.5 px and 1.26 px calibrations: 99.2 to 100.0 % of the zone's corners covered, none above 2x; synthetic only). `eval reg` reports availability under the shipped value and, labelled a diagnostic, with the registered e95 trusted.
- **Refusal** (`pose::registered::judge`, SPEC §21.4's values as named constants, one reason per frame in this order): the reference uncertified (`LensUncertified`, naming it); no reference's range contains the frame (`NoReference`); lost, the search not yet successful (`SearchLost`); fewer than 16 usable patches (`PatchCount`); fewer than 16 bracketed (`SearchRange`); fewer than 16 at NCC >= 0.5 (`NccFloor`: a match under the floor never enters the fit, so "an inlier's NCC below 0.5" holds by construction); fewer than 16 inliers, or inliers fewer than 0.6 of the usable patches (`TooFewInliers`; the share is D-083's, narrower than §21.4, set on `SYN-BSB-OPCAM` after the robust fit kept self-consistent wrong subsets during reframes); inliers in fewer than 3 quadrants (`TooFewQuadrants`); information-weighted 2D RMS residual above 0.5 px, 1080p-equivalent (`Residual`); the focal ratio outside the reference's range (`FocalRange`); the 8-parameter homography on the same inliers and weights beating the 4-parameter fit by more than `MODEL_CHECK_MARGIN` = 1.5 in DOF-corrected RMS ratio (`ModelCheck`); the model check failing on 8 consecutive frames with otherwise good matches (`MountShift`).
- **Pose.** `pose::registered::compose`: a core `CameraModel` whose rotation is exactly the reference rotation after the motion, focal `f_ref x ratio`, the reference's distortion and principal point and the reference's projection centre (a roll about the optical axis is not a pan or tilt, so the mount attitude is re-expressed). `PoseEstimate::into_registered`, `PoseSource::Registered { calibration_revision, reference }`.
- **Raster.** References are calibrated at 1080p; a 960 x 540 frame uses them at half scale (focal and principal point halved, each 32 px patch box-averaged to 16 px); thresholds stay in 1080p-equivalent pixels.
- **What is drawn.** A registered pose draws only what a fixed pose may draw (`process::fixed::fixed_pose_draws`: ground graphics); plane graphics' gate decisions are computed (what `eval reg` judges) and not drawn by the live process (the zone on air is MB-07's); the live frame loop is not switched to a registered camera in card MB-04r (opt-in, default off; TODO in `process::registered`).
- **Evidence** (`notele-tools eval reg`, ACCEPTANCE §11.4 T-REG): docs/STATUS.md "MB-04r", D-083.

## 8. Confidence and gating (brief §2.1)

The goal is a property of the output, not of the solver: **no aired frame shows a field graphic farther from where it belongs than its sport's wrong-graphic limit** (T-WRONG). The limit is sport data (`wrong_limit`, §9.3.1; D-031 d): **6 inches (0.1524 m, `WRONG_LINE_LIMIT_M`) for football** (brief §6) and the default when a sport file sets none; **3 in (0.0762 m) for the court** (D-036 a; docs/ACCEPTANCE.md §10.2). The distance is measured along the graphic's sensitive axis for a stripe (along `x` for a stripe across the field) and as the 2D distance on the surface for an area or an arc. A missing graphic is acceptable; a wrong or swimming one is not.

### 8.1 Per-frame confidence

For every field-anchored graphic, on every frame, the render computes a `GraphicConfidence` from the pose it is about to use (measured or predicted): `e95_m`, `identity_p` and the `verifier` score. It is published with the layer (§13.2) and over the API (§14).

### 8.2 Expected error at the graphic (`e95_m`)

Propagate the pose covariance to the image positions of sample points along the graphic (Jacobian of the projection with respect to pan, tilt and `ln focal`), then map each image error back to the field through the local field-to-image Jacobian, along the direction that matters for the graphic (for a stripe across the field: along `x`; for an area or an arc, in 2D: the 2 x 2 field-error covariance at each sample point, taken as `sqrt(5.991) = 2.448` times the square root of its larger eigenvalue, the 95 % radius of a circular 2D Gaussian with that larger variance, which over-covers an elongated one). Sample points for an area: its outline every 0.1 m and an interior grid every 0.25 m. For a fixed pose (§7.6) the covariance is the calibration's. Add a floor for model error in quadrature (the venue calibration's residual, converted the same way). `e95_m` is the largest 95th-percentile value over the sample points. The calibration of this estimate is itself tested: on the synthetic suites the true error must be at or below `e95_m` on at least 95 % of graphic-frames, and its tails must stay inside the gate's margin (§8.4, T-CONFCAL). The tails are the binding part. For Gaussian errors a tight 95th percentile is exceeded by 1.5 times on about 0.3 % of frames and by 2 times on about 0.01 %, far above the T-CONFCAL limits (1e-5 and none in 1 000 000). So `e95_m` is published with a safety factor over the propagated value, fitted on the tuning set by M3-05 (about 1.5 or more even for Gaussian errors; more if the measured tails are heavier) and reported; 95 % coverage is a floor, not a target.

**Confidence of a calibrated reference framing, on the floor and on planes (`notele_core::confidence`, card MB-04, D-082).** Per reference: a floor map as D-054 (a) (0.25 m nodes over the ground hull of that reference's own accumulated observations, infinite outside it) and a map per plane in view (the plate's front plane, the pad, the back slope), node spacing `min(0.25 m, 1/8 of the plane's smaller extent)`, in the plane's `(u, v)`. At each node the full joint covariance of the reference solve (cameras, mount, principal point, distortion, nuisance offsets, the solved planes' own parameters, priors) is pushed through the node's image position by central differences and back into the surface through the local surface-to-image Jacobian: `R95 sqrt(largest eigenvalue)`, `R95 = sqrt(5.991)`; the floor's node arithmetic is D-054's, shared with the fixed pose's. A lookup takes the largest of the four surrounding nodes (the fixed pose's `FloorE95Map`). **Height rule** (`HeightRule::Footprint`, proposed in §21.4 and wider than a 3D hull): a plane node is evidenced only when its ground footprint lies inside the reference's ground hull (within 1 µm: a vertical face's footprint is its foot line, the hull's own edge where the foot was observed), its height above the ground is at most the plane's `v_max`, and its value comes from the full joint covariance; it ships on D-082's T-CONFCAL evidence (zone-height nodes pass in all 90 matrix cells), so no narrower rule replaces it. A graphic's `e95_m` on a plane is `FIXED_E95_SAFETY` (1.5) times the largest lookup over its samples (outline every `min(0.1 m, s/8)`, interior every `min(0.25 m, s/8)`, `s` its smaller side), infinite when any sample is outside. A solved vertical plane's yaw turns it about its foot's pivot on the nominal axis, so a yaw error does not slide its `u` origin. `eval confcal --pose registered` judges the maps against truth on synthetic recordings (ACCEPTANCE §11.3). No gate reads plane maps yet: plane graphics stay fail-closed until MB-05 (D-082).

**Registered pose (§7.7; card MB-04r, D-083).** A graphic's `e95_m` on an accepted registered frame is the largest over its §8.2 samples (in its surface: the ground's `(x, y)`, a plane's `(u, v)`) of `max(map x 1.5, sqrt(map² + reg²) x 1.5)`: `map` the reference's floor or plane map value there through the gating accessors (infinite when unverified or the lens uncertified, D-082 (j), (q)), `reg` the registration covariance used (§7.7: the fit's plus the reference term; infinite on a reference without `[reference.patch_mean]`) propagated to the sample (`pose::registered::registration_e95_m`: the image Jacobian of the drawn sample with respect to the motion, mapped into the surface through the local surface-to-image Jacobian, `R95 sqrt(largest eigenvalue)`); infinite when any sample is. On a refused frame there is no pose and no `e95_m`. Were `pose::registered::REGISTERED_E95_GATES` false (§7.7) the gate would read every registered `e95_m` as infinite; it is true since D-083 review round 2.

### 8.3 Verifier (independent check on the aired frame)

The verifier checks the pose being aired against the pixels being aired, independently of the solver's own residual. Render projects the field-model `Line` markings near each visible graphic with that pose (for a fixed pose, every verifiable `Line` marking in view, §7.6), and samples the frame's luma along each projected centre line against two parallel lines just outside the stripe. A sample is valid when both outside samples are keyed paintable (field surface, not a player). It **hits** when the centre differs from both sides **in the same direction** by at least the configured contrast (D-031 f: polarity-free, because courts have dark and coloured lines on light wood as well as light lines on dark paint; a pose shifted off the line puts one outside sample on the line and breaks the same-direction test). Markings whose luma contrast against both neighbours at calibration is below twice the configured contrast are flagged not verifiable in the venue file and never sampled. The score is hits over valid samples. With fewer valid samples than the configured minimum the score is `None` and the gate requires the tighter `unverified_e95_m`.

Sensitivity: a sample stops hitting once the pose moves the projected centre line by more than about half the line's width plus the outside offset; on a court with 2 in lines that is a shift of the order of the line width, below the court's 3 in limit (D-036 a). M3-07 measures the verifier's score against injected pose shifts on `SYN-BB` and reports the shift at which the score drops below `min_verifier`, per shot width; if that shift exceeds the cut threshold in some shot width, that shot width is reported and the stillness check (§7.6) is what covers it.

**Registered pose (§7.7; D-083).** The line verifier samples the verifiable ground `Line` markings the composed camera sees (for baseball the foul lines; the plate is a polygon and plane markings are not sampled; the boxes never verify) with the fixed pose's score (every direction seen, D-054 f). Where that coverage is missing the frame has **no verifier result**, so no graphic fades in on it (§8.4's verifier rows). The registration's **patch consensus** as the verifier of an uncovered frame (the accepted registration its own consensus, a verifier result of 1) is computed and reported, and **not adopted** (`process::registered::CONSENSUS_VERIFIES = false`, D-083 review round 2): its evidence was vacuous (the line verifier never had coverage in a CF framing, so it cut no injected wrong pose to compare with), and the consensus cannot see calibration error (on a 1.26 px calibration it passed injections whose true zone error was 1.09 to 1.20 in).

The verifier catches drift, a stale prediction, whip pans and solves that diverged. It **cannot** catch a wrong identity, because a pose shifted by exactly one repeated marking still lands on painted lines. Identity is guarded by §7.4 and the identity gate, not by the verifier.

### 8.4 Gate

Per graphic and frame, a state machine (`GateState`, thresholds in `GateThresholds`, `crates/core/src/gate.rs`). Defaults are provisional; they change only with evidence recorded in docs/ACCEPTANCE.md. The distance thresholds are fixed **fractions of the sport's wrong-graphic limit** `W` (D-031 d; `GateThresholds::for_limit(W)`, with `GateThresholds::DEFAULT = for_limit(WRONG_LINE_LIMIT_M)`): show `W/3`, fade `W/2`, cut `2W/3`, unverified `W/3`. For football (`W` = 6 in) that is exactly the 2, 3 and 4 in of the table; for the court (`W` = 3 in, D-036 a; `data/sports/basketball.toml`) it is 1, 1.5 and 2 in. The frame-count thresholds do not scale.

**Per-graphic limit (sport and graphics-file schema 2; card MB-01).** A rule graphic or a graphics-file entry may set its own `wrong_limit` `w` with `1 in <= w <= W` (a larger or smaller one is a located load error). Such a graphic is gated at the smaller of the two: `GateThresholds::for_graphic(W, w) = for_limit(min(w, W))`; the render applies it as the frame's thresholds made no looser than `for_limit(w)` (`process::fixed::graphic_thresholds`), so a stricter request from control still stands. A graphic without its own limit is gated exactly as before. A scene update that changes a graphic's own limit (added, removed, tighter or looser) gives it a fresh gate; only a graphic with the same placement and the same effective thresholds keeps its running gate (card MB-01 review B1).

| Condition (checked every frame, in this order) | Effect on that same frame |
|---|---|
| operator or API emergency clean | **cut** (`Emergency`) |
| no pose estimate, or input frame missing | **cut** (`NoPose`, `InputLost`) |
| prediction horizon > 15 frames | **cut** (`PredictionTooLong`) |
| registered pose (§7.7): the frame's registration refused | **cut** (`NotRegistered`; `CameraMoved` for a mount shift) |
| fixed pose (§7.6): stillness displacement > 1.5 px, or fewer than 8 usable stillness patches for more than 15 frames | **cut** (`CameraMoved`) |
| `identity_p < 0.999`, or identity epoch changed while visible | **cut** (`IdentityUncertain`) |
| verifier score < 0.8 | **cut** (`VerifierFailed`) |
| `e95_m > 2W/3` (football: 0.1016 m, 4 in) | **cut** (`ErrorTooLarge`) |
| `e95_m > W/2` (3 in), or no verifier result and `e95_m > W/3` (2 in); fixed pose: stillness displacement > 0.5 px; fixed or registered pose: no verifier result for 15 consecutive frames | **fade out** over 3 frames |
| otherwise, from `Off`: `e95_m <= W/3` (2 in) for 15 consecutive frames (fixed or registered pose: and a verifier result on the last of them) | **fade in** over 10 frames, then `On` |

- A cut sets the graphic's alpha to zero on the frame where the condition is seen.
- **Margin to the limit.** A visible graphic has `e95_m` at or below `W/2` (`fade_e95_m`; 3 in for football) on steady frames, and at most `2W/3` (`cut_e95_m`; 4 in) on its fade-out frames. The limit is therefore at least 2 x `e95_m` on steady frames and at least 1.5 x `e95_m` on fade-out frames, for every sport. T-CONFCAL bounds exactly those two tails: on the full synthetic suite (at least 1 000 000 graphic-frames), true error above 1.5 x `e95_m` on at most 1e-5 of graphic-frames, and never above 2 x `e95_m`.
- The thresholds and these two factors are tied in code: a unit test in `crates/core/src/gate.rs` fails if `for_limit` moves a threshold so that the limit is less than `CONFCAL_STEADY_TAIL_FACTOR x fade_e95_m` or `CONFCAL_FADE_TAIL_FACTOR x cut_e95_m`, for the football limit and for every limit in `[1 in, 12 in]` (the range a sport file may set). Moving a ratio therefore means changing this paragraph and T-CONFCAL in the same pull request.
- After a cut or a fade-out the graphic returns only through the 15-frame hysteresis and the 10-frame fade-in. With re-acquisition this has to fit the 1 s target (T-REACQ); the hysteresis and fade use 25 of the 60 frames.
- The gate multiplies into the operator's take/out fade (§9.1): a graphic is visible only when both the operator and the gate say so.
- Jitter is not a separate gate input for a tracked pose: a swimming line shows up as filter covariance and verifier misses. For a fixed pose the drawn graphic cannot jitter, but the floor can move under it (camera shake); the stillness check (§7.6) is that gate input. T-JIT measures both directly on static shots.
- The gate runs in the render process, on the pose actually used for the frame, so it covers predicted frames and analysis outages too.
- **Registered pose (§7.7).** A refused registration cuts on its frame (`GateInput::not_registered`), whatever the other inputs say: there is no coasting on prediction. The stillness rows do not apply to a registered pose (its stillness check is the registration); the verifier rows do. A unit test pins both (`gate::tests::stillness_thresholds_apply_to_a_fixed_pose_and_not_to_a_registered_one`).

### 8.5 Re-acquire

After loss, analysis keeps running global initialisation on the newest frames (several frames per attempt if needed). Graphics return when the solve, the identity (geometry plus one more cue) and the hysteresis all pass. Target: within 1 s of the shot becoming usable (brief §6, T-REACQ). "Usable" is defined per test clip from ground truth: at least three line markings visible and unoccluded over 30 % of their visible length.

## 9. Scene and sport data (brief §2.6)

### 9.1 Scene

One scene per channel (`crates/core/src/scene.rs`). Every graphic is a `Graphic` with:

- an `Anchor`: `Field` (on a field surface: draped on the ground, or flat on a surface plane, `surface: SurfaceRef`, §4.2; local frame at an origin and heading: on the ground field `(x, y)` and a turn about `+z`, on a plane the plane's `(u, v)` and a turn within the plane seen from its visible side), `Screen` (fractions of the raster) or `Tracked` (a tracked object plus an offset, Phase 3). A field-anchored graphic is never drawn as a screen graphic;
- a `Plane`: `UnderForeground` (multiplied by the occlusion matte; all field graphics in Phase 1) or `OverAll`;
- a `Shape`: `Stripe` (constant width on the surface), `Area` (polygon on the surface, optionally filled with an image), `Arc` (constant width along a circular arc on the surface: centre, radius of the centre line, start angle, signed sweep, width; angles in the local frame, counter-clockwise seen from `+z`, from local `+x`; `|sweep| <= 2π`, a full circle at `2π`; D-031 a) or `Outline` (card MB-01: a closed polygon drawn as a band of constant width centred on its edges; `OutlineBand`, `crates/core/src/field/outline.rs`). Every shape works on the ground and on a plane, in the anchor's local coordinates. New shapes arrive as new variants, not new paths;
- **the outline's band**: 3 to 64 vertices, either winding (stored counter-clockwise), no repeated consecutive vertex, simple (no two edges cross or touch except neighbours at their shared vertex), `width > 0`. Each edge is offset by half the width to both sides; at a vertex the two offset lines of a side meet in a **mitre**, except that on the outer side of the join (the side the corner points to) a mitre longer than **4 x the half width** (corner angle below about 29°) becomes a **bevel** (the two offset edge ends joined straight). The band is the region between the two offset loops and must stay a band (each offset edge keeps its edge's direction, both loops simple), else the width is too large for the polygon (a load error, or a failed rule graphic). It is anti-aliased like a stripe, and it is one graphic: gated as one, never drawn in part;
- **no matte on surface planes yet:** a graphic on a plane must be `OverAll`; one with `plane = "under_foreground"` is a located load error (matte on planes is SPEC §21.6, card MB-08, which lifts this);
- an optional **image fill** on an `Area` (`AreaImage`: the `ImageId` of an image listed in the scene snapshot, §9.4, and the local rectangle `x_min..x_max`, `y_min..y_max` in metres that the whole image covers; image column `u` runs along local `+x` and image row `v` toward local `-y`, so the image reads upright for a camera looking along local `+y`). The polygon clips the image; outside the rectangle the image is transparent. With an image the `Style` colour is ignored and the image's own colour and alpha are used (§11.2); opacity, texture-through and edge softness still apply;
- a `Style`: colour, opacity, texture-through, edge softness;
- the operator take state and take/out fade length;
- an optional own wrong-graphic limit (`wrong_limit_m`, never above the sport's; §8.4).

The scene travels to the render process in the IPC protocol 5 encoding (`crates/ipc/src/scene.rs`: the anchor's surface, the outline, the graphic's limit, card MB-01; protocol 5 adds `CutReason::NotRegistered`, tag 8, card MB-04r).

The first-down line is a `Stripe` across the field at the first-down spot, anchored to the field. The first court graphic, a floor logo, is an `Area` rectangle with an image fill, `UnderForeground`, anchored to the field inside one of the logo regions of docs/RESEARCH.md §7.3. Nothing in the engine knows either.

### 9.2 Field model and venue file

- A **sport definition** gives the nominal layout from the rule book (dimensions as facts in our own words, cited by edition and rule number, no rule text or diagrams, docs/RESEARCH.md §5 and §7). Football has one preset per rule book (NCAA, NFL, NFHS, brief §7 M5); the differences are data (hash-mark distance, numeral position, goal-line width). Basketball is one parametric file with three presets (NCAA, NFHS, NBA; D-031 a2); the differences are parameter values (lane width, three-point radius and corner offset, restricted-area arc, court length).
- A **venue file** (kept outside git, like footage: it describes a real place) records the sport binding, reference sideline, surface and calibration evidence, survey corrections, markings flagged not verifiable (§8.3), camera mounts, lens-file references and fixed poses with their stillness patches (§7.6). Its revision number is carried by every `FieldModel`. Schema 1 **does not include keyer presets, floor plates or logo regions**; M2-15 adds them with a schema bump.
- `FieldModel` = sport layout + venue corrections. Vision solves against it; render drapes graphics on its surface.

**Calibration files (D-047).** `notele_core::venue::file` parses all three TOML formats below. Each requires its exact `format` and integer `schema_version = 1`; unknown keys at every level, missing required keys, wrong TOML types and non-finite floats are errors naming the key. Float fields require TOML floats, integer counts are unsigned, and empty lists are explicit `[]` keys in their containing table (not missing keys). Writers use deterministic key order, sort `sport.params`, escape strings and print floats with Rust `{:?}` for exact round trips; they refuse invalid values before returning bytes. Arrays have the lengths stated below. Coordinates and units are §4's, not a file-specific convention.

**Venue file:** `format = "notele-venue"`; top-level `revision` (`u64`, >= 1), `written_by` and `reference_sideline = "reference-sideline-minus-y"`. That fixed schema-1 token names §4.1's **reference sideline**, on the `-y` side, with `+x` to an observer's right when facing the field. `[sport]` has `file` exactly as supplied on the command line, `id`, `preset`, `params` (inline table of resolved override strings, as in the annotation file) and `field_digest` (64 hex digits, D-043). `[surface]` has `model = "flat" | "crown"`; only crown has `crown_height_m` and positive `half_width_m`. `[surface.crown_fit]` always has signed `height_m`, non-negative `se_m` and boolean `adopted`, which agrees with the selected model; an adopted height equals `crown_height_m` (§4.2). `[[survey_correction]]` has `marking`, `dx_m`, `dy_m` (schema only, no survey fit in M2-03). `[[not_verifiable]]` has `camera`, `shot`, `marking`, `contrast_codes`, `required_codes`. `[[lens]]` has `id`, `file` (slash-separated path relative to the venue file's directory, including parent-relative paths) and `sha256` (64 hex digits of the lens file's bytes); the caller must verify that hash before using the profile. `[[camera]]` has `id`, `rotation_centre = [x, y, z]`, `roll_rad`, `pitch_rad`, `nodal_offset_m`, `se` (six non-negative standard errors in that order, §4.5).

**Venue schema 2 (card MB-01, D-074).** The codec reads schemas 1 and 2 and writes 1 whenever the content needs nothing of 2, so every schema-1 file writes back byte for byte. Schema 2 adds, each refused in a schema-1 file with an error naming the key and the schema: `reference_sideline = "sport-frame"` (§4.1; only with a stated sport); `[[plane]]` (a venue plane, or an override of the sport's plane with the same id), with `id`, `base_a = [x, y]`, `base_b`, `base_z_m`, `tilt_rad`, `v_min_m`, `v_max_m` (§4.2), `provenance = "image" | "entered" | "measured"`, `evidence` (prose), `covariance` (6 x 6 over `[a_x, a_y, b_x, b_y, z0, tilt]`, m and rad; symmetric within `1e-12` relative and positive semi-definite: a zero variance needs a zero row, and the rest, scaled to a unit diagonal, must pass Cholesky after a `1e-9` jitter) and `[[plane.net]]` (`vertices`, 3 to 64 `[u, v]`, inside the plane's extent); `[[venue_marking]]` with `id`, `class`, `surface = "ground" | <plane id>`, `verify` and a marking's geometry in metres (`shape = "stripe"` with `a`, `b`, `width_m`; `"polygon"` with `vertices`; `"arc"` with `centre`, `radius_m`, `start_rad`, `sweep_rad`, `width_m`). At schema 2 `plane` and `venue_marking` are required (explicit `[]` when empty). Plane and venue-marking ids are unique. `VenueFile::sport(sport)` is the venue's sport: the frame check, then the sport with every venue plane replacing the sport's of the same id or added, and every plane marking (its painted footprint) and plane rule graphic (the loader's state sampling) re-checked against the final planes; an item that leaves one is an error keyed `plane[i]` naming every offending item (card MB-01 review B3). Graphics files loaded against it, and its run-time graphics, use the final planes; so do the offline evaluation tools (`eval acc`, `eval confcal`, the calibration comparison: the binding is checked against the nominal sport, the evaluation uses the final one; review R2-S2). `VenueFile::field_model(sport)` is that sport's layout on the venue's surface with every venue marking added on its surface (inside that surface's extent, a plane stripe over its painted width; ids unique across the model); a schema-1 venue gives exactly the sport's nominal model. The covariance check divides each entry by both deviations before averaging the symmetric pair, so it holds at any finite scale. `[[reference]]` and its grids are not part of schema 2; they are schema 3, below (card MB-04).

**Venue schema 3 (card MB-04, D-082).** The codec reads schemas 1 to 3 and writes the lowest the content needs (1, then 2, then 3), so schema-1 and schema-2 files write back byte for byte. Schema 3 adds, each refused below 3 with an error naming the key and the schema, and both required at 3 (explicit `[]` when empty): `[[reference]]`, one per calibrated reference framing of a registered camera (§21.4), written only by `calibrate venue --recording` and read-only everywhere else: `id`, `camera`, `recording` (the calibration recording's path relative to the annotation set, a file name or a synthetic clip id), `recording_sha256` (64 hex, the recording's bytes), `frame`, `pan_rad`, `tilt_rad`, positive `focal_px`, `k1`, `k2`, `principal_point = [u, v]` (the camera's one principal point, on every reference), `focal_ratio_range = [lo, hi]` with `0 < lo < 1 < hi` (the validated range, default `[0.85, 1.15]`), `covariance` (3 x 3 over pan, tilt, ln focal, positive definite: the reference's block of the joint covariance, for reports), `residual_px_rms`, `frames` (the recording frames accumulated onto it, at least one), `lens_certified` and `lens_note` (the render's own ground and plane lens certificates, `draw::lens_certificate`, at the focal and at both ends of the range; a reference that fails any is named with the failing bound, reported unavailable for every graphic, and no uncertified inverse is used), `[[reference.patch]]` (at most 64, `[fixed_pose]`'s stillness-patch layout), `[[reference.patch_exclude]]` (`vertices`, 3 to 64 image `[u, v]`), the optional `[reference.patch_mean]` (card MB-04r, D-083 review round 2: the patches are the mean of the reference's calibration hold registered to the reference frame; `frames` >= 1 averaged, `dropped`, `patch_sigma_px` >= 0 the remaining per-axis displacement of a mean patch, `motion_covariance` 4 x 4 finite and symmetric over the motion parameters with a non-negative diagonal, `note`; absent in files written before it and for a reference whose hold gave fewer than 24 frames, which keeps its reference frame's own patches and has an infinite registered e95; written only by `calibrate venue`, omitted when absent, so older files write back byte for byte), the optional `[reference.floor_e95]` (the fixed pose's grid) and `[reference.plane_e95.<plane id>]` (the same grid in the plane's `(u, v)`: `x0_m`, `y0_m` are `u0`, `v0`; unique plane ids; each also carries boolean `verified` and `note`, required: a plane solved from the image by card MB-04, the pad or the back slope, is written `verified = false`, and every lookup or graphic e95 on an unverified map is infinite (fail-closed); the plate's front plane, a sport plane attached to the plate, is written `verified = true`; the marker goes by plane kind, and flipping a kind to verified is a later card's DECISIONS entry, D-082); `[[prior]]`, each optional prior a calibration used: `name`, `target`, `value`, positive `sigma`, `unit = "m" | "rad"`, `provenance = "entered" | "measured"`. Reference ids are unique. The calibrated planes (`[[plane]]`, schema 2's layout) carry `provenance = "image"` and their 6 x 6 covariance from the joint solve. MB-04r reads references and patches; nothing on the live path writes them (§18).

**Calibrating reference framings (`calibrate venue --recording`, card MB-04, D-082).** `calibrate venue --sport <file> --preset ncaa|nfhs|mlb --recording <clip> --references auto|<frame,...> --annotations <dir> --out <venue.toml> [--prior pad-distance=<len>±<len>] [--prior back-slope=<deg>±<deg>] [--prior pole=<len>±<len>:<annotation label>] [--calibration <file>] [--patch-exclude <file>] [--revision N] [--bias-floor-px PX]`: the annotations are image clicks on frames of the recording, bound to it by D-043's identity; holds come from the recording's coarse chain (MB-06a); `auto` clusters holds into framings by the measured 4-parameter motion between hold middles only (focal ratio within 5 %, aim within 10 % of the frame width; never a shot classifier, D-032 b) and takes each framing's longest hold's middle as its reference; every annotated frame of a framing's holds is registered directly to the reference (refused above 0.5 px residual or by the registration's refusals, reported by name) and its observations are mapped into the reference's undistorted coordinates through the rotation-and-zoom model (up to three re-solves); all references are solved jointly (`notele_core::venue::reference`: one mount with D-049's nodal parameter under N(0, 0.3 m), one principal point under N(raster centre, 100 px), per reference pan, tilt, focal and `k1`, `k2` under N(0, 0.5), D-049's clusters per `(label, component)` across all references of the camera, since a marking's bias is shared by every reference that sees it, and its bias floor), with targets on surface planes and fixed 3D lines, nuisance offsets, solved planes (a vertical face's distance and yaw; a face hinged on a known edge's tilt; a dependent plane, the pad, solved on the calibrated cameras so its observations move no camera) and optional priors. A nuisance may also turn its markings about a pivot (the plate as set: a translation and a turn about its back point), and a known plane may move with a nuisance (the plate's front plane, the zone's, with the plate), written as a venue override of that plane with the nuisance's covariance, so the zone follows the plate as set and its maps carry that uncertainty. The metadata per marking (calibrate with a nuisance sigma, or exclude) and the solved planes come from `data/calibration/<sport id>.toml` (`--calibration` overrides; a sport without one calibrates every ground marking as its file describes). The old path (`--annotations` with a plan, no `--recording`) is unchanged.

Each `[[fixed_pose]]` has `camera`, `shot`, `lens`, `pan_rad`, `tilt_rad`, positive `focal_px`, `k1`, `k2`, `covariance` (3 x 3 over pan, tilt, ln focal), `markings_matched`, `inliers`, `residual_px_rms`, `iterations`, `frames` (frame-id strings), optional `held_out_rms_px` (filled by eval), and `[[fixed_pose.patch]]` entries. Covariance must be symmetric within `1e-12 * max(abs(a_ij), abs(a_ji))`, have strictly positive diagonal and pass Cholesky (singular matrices are refused). A patch has `u`, `v` (centre in §4.4 image coordinates), positive even `size_px` (`u32`), `texture` and `luma`: exactly `size_px^2` row-major 10-bit samples, each three lowercase hex digits (`000` to `3ff`). `[calibration]` has `residual_px_rms`, `iterations`, `dropped_outside_extent`, `dropped_outliers`, `skipped_frames`, `reflection_points_used` (`u64`, annotated points inside reflection polygons, D-041) and `notes` (strings). `[[calibration.source]]` has `annotations` (file name only, no directories or `..`), `clip_sha256` (64 hex), `split = "tuning" | "held-out"`, `role = "sweep" | "locked" | "moving"`, `lens`, and optional `shot`. RMS residuals and standard errors are non-negative; iteration and fixed-pose quality counts are `u32`, other counts `u64`.

**Lens file:** `format = "notele-lens"`; `id`, finite `extender_factor >= 1.0` (1.0 means none), `raster = [w, h]` (`u32`), `principal_point = [u, v]`, `principal_point_se_px = [su, sv]`, `focal_range_px = [lo, hi]` (fitted swept extrema widened by `focal_end_ratio`, default `[fmin / 1.01, fmax * 1.01]`; end distortion held, with corner checks and distortion-vs-truth bounds over this written range, D-049), `max_valid_radius`, and `[[sample]]` entries with `focal_px`, `k1`, `k2`, `se_k1`, `se_k2`, `residual_px_rms`, `residuals` (`u64`). Standard errors and RMS are non-negative. `LensFile::profile()` constructs the shared `LensProfile` and runs its §4.6 `check()`; parsing also requires this check, including strictly increasing sample focal lengths. The lens profile belongs to the lens configuration, not the venue, and can carry to another sport or venue.

**Calibration plan:** `calibration.toml` inside the annotations directory, `format = "notele-calibration-plan"`; `camera`, `approx_centre = [x, y, z]` (operator's rough position in the field frame, metres), `[[optic]]` (`id`, finite `extender_factor >= 1.0`, optional `fixed_focal` boolean, default false, D-052) and `[[file]]` (`annotations`, `role = "sweep" | "locked" | "moving"`, `optic`, optional `shot`). Annotation names must be non-empty file names inside that directory, without either path separator or `..`; duplicate names, duplicate optic ids and unknown optic references are errors. A locked file requires a non-empty `shot`, a non-locked file must not have one, and all locked files sharing a shot must name the same optic (so tuning and held-out files can share that shot). A `fixed_focal` optic takes no sweep file and exactly one locked shot; all fixed-focal optics of a plan share one extender factor and are solved with one shared principal point; its lens file has one sample and the written range is that focal widened by `focal_end_ratio` (D-052). The plan groups input; the venue's source entries record provenance and permit an absent shot.

Three football presets ship in `data/sports/` (card M1-03): `ncaa.toml`, `nfl.toml` and `nfhs.toml`. Their dimensions are restated from the rule books listed in docs/RESEARCH.md §5 and cited by edition and rule number in each constant's `source` and `rule`; nothing is copied from a rule book. Every literal constant carries a `basis` (§9.3): `documented` values are stated by the cited rule, `inferred` values were read from a diagram, derived by arithmetic or chosen where the rule is silent (which edge of a hash mark the distance is measured to, the numeral digit width in the NFL, the gap between a numeral's digits), and `choice` values are presentation. Inferred layout values, and the numeral boxes in particular, are placeholders for synthetic rendering: the venue survey (card M2-03) replaces them with measured positions. Numerals are modelled as one box per numeral, not as digit glyphs; nothing in a preset is a logo or a team, venue or league mark.

The court ships as one file, `data/sports/basketball.toml` (card M2-10, D-031 a2), with presets `ncaa`, `nfhs` and `nba` (`bb-ncaa`, `bb-nfhs`, `bb-nba` on the command line) restated from docs/RESEARCH.md §7 with the same citation and basis rules. Distances are written in the units the books use (inches and feet); constants that are measured to a line edge say which in their name (`_outside`, `_inside`, `_centre`) and the families are built from centre lines derived from them; the three-point line is the arc from its radius plus two straights at the corner offset, and their junction is computed (`asin`, `leg`, §9.3.2). The court is flat (§4.2). The file also defines the default floor-logo regions of RESEARCH §7.3 as `choice` constants (two 10 x 10 ft boxes, one per half; the sideline and end-line ad strips), which the test graphics files and `SYN-BB` use. Line-space mark positions past the first block are `inferred` and low confidence (RESEARCH §7.2): they are placeholders for synthetic rendering, never calibration points, until a real court is measured (M2-03).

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

#### 9.3.1 File layout (`schema_version = 1` and `2`)

A sport file is TOML with `format = "notele-sport"` and `schema_version = 1` or `2` (card MB-01); any other version is rejected with "unsupported schema_version N (this build reads 1 and 2)". Schema 2 adds the keys marked **(2)** below; in a schema-1 file each is a located error naming the key and the file's schema ("needs schema_version 2 (this file is schema_version 1)"). A schema-1 file loads to the same model and graphics as before schema 2 existed (golden digests, `crates/core/src/sport/tests/golden.rs`). Unknown keys anywhere are errors (typo safety). Wherever an expression is expected, a TOML string is parsed as one, a TOML integer or float is a `number` literal and a TOML boolean a `bool` literal; a bare number where a length is needed is an error, because a length always carries a unit (`4 in`).

| Section | Keys |
|---|---|
| top level | `format`, `schema_version`, `id` (`[a-z0-9-]+`), `name`, `description` (optional) |
| `[[source]]` | zero or more; `id` (unique), `edition`, `url` (optional): a rule book or other source that constants cite |
| `[units]` | unit name -> metres per unit (finite, > 0); names are identifiers |
| `[enums]` | enumeration type -> non-empty list of unique variant identifiers |
| `[constants]` | name -> expression string, or a table `{ value, basis, source, rule, note }` (see §9.3.6); constants may use units, enumerations and other constants in any order, never state or derived values; cycles are errors |
| `[frame]` | `extent = { x_min, x_max, y_min, y_max }`, length expressions over constants, min < max; **(2)** `convention = "centre-lines"` (default) or `"stated"`, which requires `origin_note` (prose; §4.1); `origin_note` only with `stated` |
| `[[plane]]` **(2)** | zero or more surface planes (§4.2): `id` (`[a-z0-9_]+`, at most 32 characters, unique), `base_a`, `base_b` (points), `base_z` (length), `tilt` (number, radians, `0..=π/2`), `v_min`, `v_max` (lengths, min < max), all constant expressions; a base shorter than 1 mm is an error |
| `[[family]]` | a painted-marking family: `id` (unique, `[a-z0-9_]+`), `label` (opaque, becomes `Marking::label`), `class` (`line`, `short_mark`, `glyph`, `region`), optional `count` and `count_j` (1 to 1000; loop variables `i` and `j` run from 0), optional `when` (bool: the instance is kept when true), optional `ordinal` (number, integral, within `i32`; default `i` when `count` is set), `shape` = `stripe` (`a`, `b` points, `width` > 0), `rect` (`x_min`, `x_max`, `y_min`, `y_max`, min < max), `polygon` (`vertices`, 3 to 64 points) or `arc` (`centre` point, `radius` > `width / 2`, `start` and `sweep` numbers in radians, `0 < |sweep| <= 2π`, `width` > 0; D-031 a); **(2)** optional `surface` (a declared plane id: the shape is in the plane's `(u, v)` and must lie inside its extent) and `verify` (bool, default true: `false` for markings that wear during play, which calibrate and are never sampled by the live verifier, §8.3) |
| `[parameter.<name>]` | zero or more (D-031 a2); declaration order kept: `type` (`length`, `number`, `bool`, `enum` with `enum = <type name>`), optional `integer`, `min`, `max` (as for state), `default` (constant expression that satisfies the declaration), `basis`, `source`, `rule`, `note` as for a constant (§9.3.6). A parameter is a constant whose value a preset, a venue file or a command-line flag (`--param name=value`) may set within its declaration; constants may use parameters, parameters may not use constants |
| `[preset.<name>]` | zero or more; `name` `[a-z0-9-]+`; parameter name -> constant expression of its type. Loading with a preset applies its values over the defaults, then any venue or command-line overrides; every value is checked against its declaration. A file with presets is loaded with one (no preset is an error naming the choices) |
| `[gate]` | optional (D-031 d): `wrong_limit`, a length expression over constants and parameters, `1 in <= wrong_limit <= 12 in`; absent means 6 in (`WRONG_LINE_LIMIT_M`, brief §6). The gate thresholds follow it (§8.4) |
| `[state.<name>]` | one table per variable, declaration order kept: `type` (`length`, `number`, `bool`, `enum` with `enum = <type name>`), optional `integer` (number only), optional `min` and `max` (constant expressions of the variable's type, min <= max), `initial` (constant expression that satisfies the declaration) |
| `[derived]` | name -> expression over constants, state and other derived values; cycles are errors |
| `[[graphic]]` | `id` (`GraphicId`, >= 1, unique), `name` (unique), `plane` (`under_foreground`, `over_all`), `visible` (bool), `take_fade_frames` (0 to 600), optional `anchor = { x, y, heading }` (lengths and a number in radians; default origin and heading 0; always `Anchor::Field`), `shape` = `stripe` (`a`, `b`, `width`), `area` (`vertices`, 3 to 64 points), `arc` (as for a family) or **(2)** `outline` (`vertices`, 3 to 64 points, `width`; §9.1), `colour` (three numbers, each 0 to 1), `opacity` (0 to 1), `texture_through` (0 to 1), `edge_px` (>= 0); **(2)** optional `surface` (a declared plane id; anchor and shape in its `(u, v)`) and `wrong_limit` (a length constant expression, `1 in <= w <=` the sport's `[gate] wrong_limit`; §8.4) |
| `[[action]]` | `name` (unique), optional `params` (name -> a declaration like a state variable without `initial`), optional `require` (bool), `set` (state variable -> expression of its type) |

Marking ids are `<family>` (no `count`), `<family>#<i>` or `<family>#<i>.<j>`, unique across the model (ground and planes). A file generates at most 10 000 markings. Every marking point lies inside the extent (for an arc, its whole outer edge); a marking on a plane inside the plane's extent instead, over its whole painted footprint (a stripe's four width-offset corners; a zero-length stripe on a plane is an error). A rule graphic on a plane must lie inside the plane's extent (its footprint: a stripe's corners, an area's vertices, an arc band's bounds, an outline band's two loops): the loader evaluates it at the initial state and at the ends of the declared ranges of the state variables it depends on (directly or through derived values; every combination up to 1024, else each variable alone; min and max of a number or length, both values of a bool, every variant of an enumeration), and one that leaves its plane at any of them is a located error. **This samples states; it is not a proof over the ranges** (a non-monotonic expression can fit at every sample and leave its plane in between). At run time every evaluation is checked, and a graphic that leaves its plane in the current state is omitted with a named failure (fail closed, §9.3.3). Ground rule graphics have no extent check (the surface is clamped outside the extent, §4.2). Polygons are stored counter-clockwise seen from `+z` (a clockwise polygon is reversed; one with an area under 1e-9 m² is an error). An arc with a negative sweep is stored with its start moved to the other end and a positive sweep (the same painted set).

One namespace: units, enumeration types, constants, parameters, state variables, derived values, action parameters, the loop variables `i` and `j` and the keywords must not collide. Graphic names, action names and preset names are separate namespaces.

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
FUNC   := 'min' | 'max' | 'atan2' | 'leg' (two arguments) | 'clamp' (three)
        | 'sqrt' | 'sin' | 'cos' | 'asin' | 'acos' (one)
IDENT  := [a-z_][a-z0-9_]*      NUMBER := [0-9]+ ('.' [0-9]+)? ([eE] [+-]? [0-9]+)?
```

`NUMBER UNIT` (whitespace optional, `UNIT` a declared unit) is a length literal in metres. `T.v` with `T` an enumeration type is an enumeration literal. `pi` is the number π. Keywords: `if then else and or not true false min max clamp sqrt sin cos asin acos atan2 leg pi` (the functions and `pi` added by D-031 a; no shipped file used them as names).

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
| `sqrt` `sin` `cos` `asin` `acos` | number (angles in radians) | number |
| `atan2(y, x)` | two numbers or two lengths | number (radians, `-π..π`) |
| `leg(h, a)` | two lengths | length `sqrt(h² - a²)`: the other side of a right triangle with hypotenuse `h` (for example where an arc of radius `h` crosses a line at distance `a` from its centre) |

Anything else (`length * length`, `number + length`, arithmetic on bools, comparing an enumeration with `<`) is a type error reported at the operator's column. `sqrt` of a negative number, `asin` or `acos` outside `[-1, 1]` and `leg` with `|a| > h` are not finite and fail as below.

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

A snapshot lists the images its graphics use (`SceneImage`: `ImageId`, path on the render machine, SHA-256 of the file, width and height). The render loads and converts an image (§6.2) off the frame path when a snapshot first names it, checks the hash, and keeps it by id while any snapshot it holds uses it. Until an image is loaded, its graphic is not drawn (it is not blocked on, and not drawn with a placeholder); an image that fails to load, fails its hash or exceeds the limits (PNG, at most 4096 x 4096, at most 16 images and 256 MiB of textures per channel) leaves its graphic undrawn and raises an alarm. Nothing fails open.

### 9.5 Static graphics files (D-031 c)

Show graphics that are not rule graphics (the floor logo first) live in a **graphics file**: TOML, `format = "notele-graphics"`, `schema_version = 1` or `2` (card MB-01: schema 2 allows a graphic's `surface`, `shape = "outline"` and `wrong_limit` as in §9.3.1; an image area on a plane is placed in the plane's `(u, v)` and must lie inside its extent), unknown keys are errors, problems reported as in §9.3.5. It is loaded against a sport definition and preset (`GraphicsFile::from_toml_str(src, &sport)`), so positions may use the sport's units, constants and parameters (never state). Keys: `sport` (the sport file's `id` it was written for; a mismatch is an error), `[[image]]` (`id` `[a-z0-9-]+`, `path` relative to the graphics file, `sha256`), `[[graphic]]` with the keys of a sport `[[graphic]]` (§9.3.1) except that `visible` is a literal and `area` takes an optional `image = { id, x_min, x_max, y_min, y_max }`. Graphic ids must not collide with the sport's rule graphics. The control process merges the file's graphics into the scene; the operator takes them in and out like any graphic.

Real logos and their graphics files describe a show, not the project: they stay outside git with the venue file. The repository holds only test graphics files under `data/graphics/`, whose images are generated by `notele-tools testimage` from a seed (colour patches at the edges of the BT.709 gamut, 1-texel lines, alpha ramps, corner fiducials; no text, no marks) and never committed.

## 10. Matte (brief §4.4)

### 10.1 Replaceable stage

The matte decides per pixel whether field graphics may paint there (1.0: turf and field paint) or something is in front of the field (0.0: players, officials, ball). It is a stage behind the `MatteStage` trait (`crates/matte/src/lib.rs`), implemented inside the render process on the GPU. The trait does not name a GPU API: the render binds its own texture types. The stage receives the frame, the camera used for the frame (so it can limit work to the field area and to the tiles graphics cover) and the preset revision, and returns a matte plus `MatteStats`.

Phase 1 implementation: the colour keyer (§10.2), plus, for graphics on a court floor, the reference-plate difference key (§10.4) combined with it per pixel. Phase 3: a segmentation model that assists them (green uniforms, snow, hard shadows), combined per pixel (for example the minimum of the two), selected per preset. The compositor does not change when the stage changes.

### 10.2 Colour keyer and presets

Implemented by card M2-04 (D-027): the CPU reference in `notele-matte` (`palette`, `lut`, `frame`, `reference`, `preset`, `store`, `sampler`) and the GPU keyer in `notele-render` (`keyer.rs`, `keyer.wgsl`), tested against each other.

- **Palettes.** Include and exclude palettes in Y'CbCr: each entry (`PaletteEntry`: label, centre, inner and outer semi-axes in 10-bit codes) is an axis-aligned ellipsoid with a full-strength inner size and a taper to an outer size. Valid when every inner axis is finite and `> 0`, every outer axis finite and `>=` the matching inner, centre codes `0..=1023`. **Score** of a colour `c` against an entry with centre `m`, inner `a`, outer `b`: `d_i = ||(c - m) / a||`, `d_o = ||(c - m) / b||` (per-axis division, Euclidean norm); `d_i <= 1` gives 1, `d_o >= 1` gives 0, otherwise `d_i (1 - d_o) / (d_i - d_o)`, which is linear in distance along the ray from the centre between the inner and outer surfaces (identical ellipsoids give a hard edge). **Key** of a colour: `s_in (1 - s_ex)` with `s_in` the largest include score and `s_ex` the largest exclude score (0 for an empty list): exclude wins over include.
- **Lookup table.** The keyer bakes the key into a 3D table of **129 x 129 x 129** `f32` nodes, node `i` at code `8 i` on each axis (0 to 1024), index order `[y][cb][cr]` with `cr` fastest, held in a GPU storage buffer (not a texture: `f32` 3D textures are not filterable on every adapter, and a buffer keeps CPU and GPU arithmetic the same). The bake runs on the GPU from the entries whenever the preset revision changes; the CPU reference bakes the same table (`f32` nodes of the `f64` score) and the two agree within 1e-5 (tested). Lookup: `u = clamp(code, 0, 1023) / 8` per axis, trilinear interpolation of the eight surrounding nodes in the shader. The trilinear error against the exact score is measured and reported, not gated (docs/STATUS.md).
- **Blends** (D-027 l). At every paint edge (anti-aliasing) and across every 1 to 3 px far line the pixel colour is a mixture of two field colours, and with 4:2:2 sampling luma and chroma mix with different weights (chroma is smeared over two or more pixels), so such colours lie in neither ellipsoid. The preset declares which colour groups touch: every entry may carry `group` (a slug, or empty = in no group) and the preset a `blend` list of group pairs (a pair may name one group twice: mixtures inside the group, for example lit and shadowed turf). For every implied pair of include entries `(A, B)` the blend score of `c` is the ellipsoid score against a point interpolated between the entries with separate luma and chroma weights: `t_y = clamp((c_y - A_y) / (B_y - A_y), 0, 1)` (0 when the lumas are equal); `d = (B_cb - A_cb, B_cr - A_cr)`, `t_c = clamp(dot((c_cb - A_cb, c_cr - A_cr), d) / dot(d, d), 0, 1)` (0 when `d = 0`); reference point `p = (lerp(A_y, B_y, t_y), lerp(A_cb, B_cb, t_c), lerp(A_cr, B_cr, t_c))`, inner and outer axes lerped the same way (luma axis by `t_y`, chroma axes by `t_c`); the score is the entry score of `c` against `(p, inner, outer)`. So the blend region covers every combination of luma and chroma weight between the two entries, not only the 3D segment. `s_in` is the largest score over the include entries and the blend pairs; `key = s_in (1 - s_ex)` as before, exclude still wins; blends apply to include entries only. Validation: every group named in `blend` is the group of at least one include entry; the blends imply at most 2048 entry pairs. The CPU reference and the GPU bake (the pair list as an index storage buffer) both implement it and agree within 1e-5 (tested).
- **Per pixel.** Input frames are 10-bit 4:2:2 in either §6.3 layout (`Planar16`, `V210`). Chroma for pixel `x`: even `x` uses the co-sited sample `x / 2`; odd `x` uses the mean of samples `(x - 1) / 2` and `(x + 1) / 2` (the last odd pixel of a row uses `(x - 1) / 2` alone). The same rule on CPU and GPU; the two layouts give byte-identical mattes (tested). Raw key = trilinear lookup. **Clean-up** = the 3 x 3 median of the raw key, clamp-to-edge at the borders: it removes isolated single-pixel errors, and it also removes features thinner than 2 px (a far yard line of 1 to 2 px is lost from the paintable set). Output: one `u16` per pixel, `floor(key x 65535 + 0.5)`, two per `u32` in a storage buffer (`ceil(w h / 2)` words, pixel `2k` in the low half). GPU and CPU reference agree within 1e-3 of full scale per pixel (tested; measured 1.5e-5).
- **Footprint and `MatteStats`.** The caller passes an optional per-pixel footprint mask with the frame (render knows where its graphics are; from M2-05 the compositor passes the coverage of the drawn graphics); `None` means the whole frame. `paintable_in_graphics` = fraction of footprint pixels with filtered key `>= 0.9` (`u16 >= 58982`); `uncertain_in_graphics` = fraction with `0.1 < key < 0.9` (`6554..=58981`). Both are counted on the GPU (workgroup-reduced atomic counters) in the same submission as the median, and equal a CPU recount of the GPU's matte exactly (tested). An empty footprint gives zeros.
- **Presets** (`KeyerPreset`: name, revision, camera, lighting, include, exclude) are saved per venue, camera and lighting condition (`[a-z0-9-]+`; conventional values `day`, `night`, `shadow`), versioned, selectable and tunable live through the control API (§14), including "sample this rectangle into include or exclude". **File**: TOML, `schema_version = 1`, top-level `name`, `revision`, `camera`, `lighting`, then `[[include]]` and `[[exclude]]` tables with `label`, `centre = [y, cb, cr]`, `inner = [ay, acb, acr]`, `outer = [ay, acb, acr]`; unknown keys are errors; every problem is reported as `file:line:col: key: message`; the writer prints floats so they parse back to the same `f32` and writes atomically (temp file + rename). Comments are not preserved by a rewrite: the record of how a preset was sampled lives in docs/STATUS.md. **Store**: a directory per venue (outside git, for example `$NOTELE_DATA/venues/<venue>/keyer/`) holding `<camera>/<lighting>/v<NNNNNN>.toml`; `save` writes the next revision and never overwrites (the saved file's `revision` is its number); `latest`, `load(revision)` and `list` read back; a corrupt newest file is a located error, never a fallback or a panic. **Sampler**: over a rectangle's pixels (chroma by the rule above), per axis centre = median, inner semi-axis = `max((p98 - p2) / 2, 8)` codes (8 = the LUT node spacing: a smaller ellipsoid could not be represented by the table), outer = inner + `max(margin, 0.5 inner)`, default margin 24 codes; deterministic. The committed synthetic preset is `data/keyer/syn-p1.toml`, authored only with `notele-tools matte sample` on `SYN-OCCL` frames.
- **Known limitation** (§10.3, §15 row M2): a colour keyer cannot separate a jersey from field paint of the same colour; white bodies are painted over where white paint is included. T-MATTE reports how much of `occluder_painted` each occluder colour contributes.

### 10.3 Health

`MatteStats` (paintable and uncertain fractions inside the graphics footprint) go to the operator as alarms (§17): a sudden change usually means light changed under the preset. They do not feed the confidence gate. A keyer that paints over a player in a colour it was told is turf cannot detect that itself; that is the operator's preset, and §15 row M2 says so.

### 10.4 Reference-plate difference key for floor graphics (D-031 i, D-032 c)

A hardwood floor under a logo is several paint colours, wood grain and, under the clear finish, mirrored reflections of players and lights. A colour palette alone either includes jersey colours that match the paint or excludes paint. The court matte therefore adds a difference key against a plate of the empty floor, the off-patent recipe of US 5,953,076 (expired 2016) and docs/RESEARCH.md §7.4, combined with the colour keyer.

- **Plate.** Per graphic region (the graphic's footprint plus a 0.5 m margin), a plate of the empty floor in field coordinates, at 5 mm per texel, stored in the venue file's data directory with a revision, like keyer presets (§10.2). It is built by an explicit operator action ("capture floor plate") from frames with the region unoccluded: the frames are drawn back onto the field through the frame's pose, averaged, and low-pass filtered (5 x 5 texel Gaussian) so that small registration errors do not show as differences. Painted lines in the region stay in the plate (unlike the published recipe, which removes them): the verifier needs them, and the difference key treats them like any floor detail. A plate is never updated from live frames per pixel; a new plate is a new operator capture.
- **Lighting correction.** Per frame, a gain and offset per channel (Y', Cb, Cr) fitted by least squares between the plate and the frame over **sensor patches**: up to 16 small areas of the plate around the region chosen at capture, each used only when the colour keyer keys it paintable on that frame. With fewer than 4 usable patches the previous frame's correction is kept for up to 30 frames, then the correction is reset to identity and an alarm is raised.
- **Difference key.** For each pixel in the footprint: draw the corrected plate into the frame's pose (same projection as the graphic, §4.7), compute `d` = the Y'CbCr distance between frame and plate with chroma weighted by `w_c` (default 2), and map it to a key with soft thresholds: `d <= d_lo` gives 1 (floor), `d >= d_hi` gives 0 (foreground), linear between. A 3 x 3 median removes isolated pixels (the same filter as §10.2; no clustering into segments, no pixel re-allocation, §18).
- **Combination.** The matte inside a plate region is `min(colour key, difference key)` by default, or the difference key alone, selected per preset; outside plate regions the colour key alone. The preset records `d_lo`, `d_hi`, `w_c` and the combination.
- **Reflections** of players are floor (they are under the finish and move with the player, not the floor), so they must key paintable: they show in the logo only as the luma texture-through carries them (§11.2). They are the known hard case for this key, because a strong reflection differs from the plate. `d_hi` is tuned on `SYN-BB-GLOSS` and real clips; T-MATTE reports reflection holes separately (docs/ACCEPTANCE.md §10).
- **Stale plates.** Floors change over a season (painted areas crack along strip joints, finish wears); a plate is captured per event, and `MatteStats` alarm when the paintable fraction of an empty region drops.

The plate path needs a pose for every frame it draws into; with a fixed pose (§7.6) the plate's draw is the same every frame and is cached.

## 11. Compositor and layer

### 11.1 Where compositing happens

The render produces a **layer**: premultiplied fill and key for this frame, over the tiles that have any graphics. The video core mixes it into the delayed frame (§3.2). Mixing in the video core, not the GPU, keeps the program path free of the GPU and makes fill-and-key output the same data (§11.4).

### 11.2 Drawing a field graphic

- Shape tessellated and draped on the surface, projected with the frame's pose (§4.7, §4.8). Correct perspective width follows from drawing in field metres.
- **On a surface plane** (card MB-01; `crates/render/src/drape.rs` `Sheet::Plane`): the shape is tessellated in the plane's `(u, v)` and mapped to field points exactly (a plane needs no draping), with the same clipping and the same chord bound (§4.8). The plane comes from the surface the frame is drawn on (`Surface::plane`; a `FieldModel` carries its planes); without it the graphic is refused (`PlaneSkip::NoSuchPlane`). **Back-face refusal:** a camera centre `C` on the plane's back side or within its side tolerance (§4.2) refuses every graphic on it for that frame, like a point behind the camera (nothing drawn; `ItemStats::plane_skip = BackFace`); and per pixel, for every plane shape, flat colour and image fill alike, inside the polygon and in its edge ramp, a pixel is painted only where these conditions hold, under which the certified ray hits the face from its visible side (the tests' reference is the core's `f64` ray, completed by a test-only robust inverse where the core's Newton has no root; D-074 (i)): the pixel's ray comes from the plane path's own inverse lens (safeguarded Newton with bisection in a bracket the CPU computes over the frame's valid radius, at most 64 iterations) and carries a certificate (the forward residual and the `f32` rounding over a lower bound of the radial slope over that bracket, uploaded per frame); an uncertified ray is no hit; the ray, for every direction within its certified error, meets the face from its visible side, from a camera above it by more than the side tolerance, within `MAX_RAY_RANGE_M` (5 km, the range policy of every surface hit). The bounds and margins are in D-074 (i). A frame whose lens cannot be certified refuses its plane items (`PlaneSkip::LensUncertified`); a frame with no view region at all is refused earlier, for every item, with `DrawError::NoViewRegion`. Plane items are drawn only in frames the unchanged admission accepts (every item of a frame goes through the same `ViewRegion::for_frame`). The uploaded bracket endpoint is the `f32` at or below the analysed radius, never past the valid radius, and the slope bound is computed over exactly that interval (review R4-B1). A grazing, distant or poorly inverted pixel may go missing but never paints without a hit (the plane's rows are uploaded for every plane item; card MB-01 reviews B2, R2-B1, R2-S1, R3-B1). The ground path's inverse is certified (card t_6f038794, D-077): see the image fill below. Plane items have their own cover entry points; the ground ones are the pre-MB-01 code but for that certificate, and ground drawing admits a frame by the core's inverse, `LensProfile::check` and `ViewRegion::for_frame` (since D-077 they also admit the frames whose border `main`'s Newton left unsolved; review R5-B1). A plane graphic whose footprint leaves the plane it is drawn on is refused (`OffPlane`).
- Coverage: analytic anti-aliasing from the distance to the stripe edges in image space, ramp width `edge_px` (for an arc, the distance to its two circular edges and its end caps; for an area, to the polygon's edges).
- **Image fill** (§9.1): for each pixel, the surface point under the pixel centre is found by unprojecting through the frame's pose (§4.7) in the shader (undistortion by Newton iteration, certified on the ground path since card t_6f038794, D-077: the eight Newton steps' result is used only where the plane path's certificate (forward residual and `f32` rounding over the radial slope's lower bound) bounds its error within `GROUND_INVERSE_TOL_PX` = 0.02 px in undistorted pixels; elsewhere the plane path's safeguarded Newton is run and certified the same way, and a pixel neither certifies is not a hit, so an image fill is transparent there; a frame whose lens cannot be bounded within half of that over its raster refuses its ground image items, `ImageSkip::LensUncertified`; flat-colour ground items read no inverse; the surface quadric of §4.2), converted to the graphic's local frame and then to image texel coordinates (on a surface plane, card MB-01, the ray through the undistorted pixel centre is intersected with the plane instead: the paint uniform carries the plane's base point relative to the projection centre, made camera-relative on the CPU in `f64`, and `e_u`, `e_v`, `n`; a pixel is filled only where the plane-hit predicate above holds; plane items use their own cover entry points, so the ground path compiles as before); the image is sampled there with trilinear mipmap filtering and up to 16x anisotropic filtering (a floor seen from a low camera is foreshortened several times over), from the premultiplied R'G'B'A texture of §6.2 (D-037) with mipmaps built in premultiplied space. The texel footprint comes from the screen-space derivatives of the texel coordinates. Image alpha multiplies the coverage. Placement accuracy is the projection's (§4.8): T-LOGO tests it against a CPU `f64` reference (the draw pass can write the sampled texel coordinate per pixel to a debug target for exactly that).
- Alpha = coverage x image alpha (1 without an image) x opacity x matte x gate x operator fade.
- Texture-through: fill luma `Y'_g = Y'_fill + tau * (Y'_v - local mean of Y'_v)`, `tau = texture_through`, local mean over a 15 x 15 window; `Y'_fill` and the fill chroma are the colour's, or the image's un-premultiplied sample where the image has one. Turf texture (mowing stripes, seams), wood grain and the luma of floor reflections show through the graphic, as they would through paint under a clear finish.
- The verifier (§8.3) and the gate (§8.4) run here, on the same pose and frame.

### 11.3 Layer format and mix

- Tiles of **96 x 72** pixels (`LAYER_TILE_WIDTH_PX`, `LAYER_TILE_HEIGHT_PX` in `crates/core/src/video.rs`): 20 x 15 = 300 tiles per 1080 frame, none partial. Only tiles with non-zero alpha are read back and published; a tile mask says which.
- Why this size: the width is two v210 blocks (2 x 48 px = 256 bytes per row, §6.3), so on SDI channels the mixer reads and writes whole 6-pixel groups at every tile edge and never unpacks or repacks a partial group; 72 divides 1080, so there is no partial bottom row. (A 64-pixel tile would split a v210 group at two of every three tile edges.) The cost against 64 x 64 is about 1.7 times the area per tile, so a thin stripe reads back up to that much more; the §5.3 readback budget is checked with this size in M2-05 and M4-06.
- Chroma alpha `A_c` (below) is computed on the GPU over the whole layer before it is cut into tiles, so a tile edge never changes it. A consequence for the tile mask (M2-05): the first chroma site of a tile reads the last pixel of the tile to its left through the filter's `-1` tap, so a drawn pixel in the last column of a tile also marks the tile to its right active, even when nothing is drawn in it; the mixer then writes that site, and T-PASS's "changed outside the tiles" check holds.
- Tiles are packed into the layer buffer by a compute pass, not by texture-to-buffer copies (M2-05's choice, D-034): three passes (per-pixel terms and the active-tile marks; slot assignment; chroma filter and packing) write only the active tiles, contiguous by slot, so the readback copies `count x TILE_BYTES` with no 256-byte row padding (`COPY_BYTES_PER_ROW_ALIGNMENT` does not apply to buffer copies) and the tile count is decided on the GPU. The readback is two steps: the slot table (4 bytes per tile plus the count), then the active tiles.
- Per pixel: alpha `A` (16-bit, 0 to 65535 for 0 to 1) at luma resolution; premultiplied luma excursion `P_Y = A * (Y'_g - 64)`; per chroma site, chroma alpha `A_c` = `[1 2 1] / 4` filter of luma alpha onto the co-sited position, and `P_C` = the same `[1 2 1] / 4` filter of the per-pixel premultiplied chroma excursion `A * (C_g - 512)` (D-031 b). Where the fill chroma `C_g` is the same at the three pixels (every flat-colour graphic) this equals `A_c * (C_g - 512)`, the Phase 1 formula; with an image fill it keeps colour edges inside the logo from bleeding into neighbouring colours in proportion to the wrong alpha. `P_C` is clamped so that `|P_C| <= A_c * 448` (the chroma excursion range). In the layer the fill codes are held in 1/16 of a code (`FILL_SCALE`, D-034), the filter's `/ 4` is left undone (`A_c` runs 0 to 4 x 65535) and every term is an exact integer, so the mix needs no floating point and the CPU and GPU statements agree bit for bit.
- Mix in the video core: `Y'_out = clamp(round(64 + (Y'_v - 64) * (1 - A) + P_Y), 4, 1019)`; `C_out = clamp(round(512 + (C_v - 512) * (1 - A_c) + P_C), 4, 1019)`, with `round` = floor of the half-up quotient in integers. Where `A = 0` the input sample is copied, never recomputed, so passthrough is bit-exact (T-PASS).
- **The layer ring carries these tiles as published** (D-035 a): the ring's `tile_bytes` is the compositor's `TILE_BYTES = 82,944` (20,736 little-endian `u32` words in the D-034 d order: alpha `u16` pairs, `P_Y`, then `A_c`, `P_Cb`, `P_Cr` per chroma site). The video core's mixer (`crates/engine/src/video/{layer,mix}.rs`) decodes that layout and evaluates the formulas above with the same integer `round_div` as `crates/render/src/compositor/mix.rs` (`d = 65535 x 16` luma, `262140 x 16` chroma), so the real-time mix and the offline compositor agree sample for sample.

### 11.4 Output modes

| Mode | Outputs | On failure of the video core | Needs |
|---|---|---|---|
| composited (default, brief §3) | program with graphics | output interrupted until restart (§15 V1) | a documented bypass (RUNBOOK) |
| fill and key | fill = `64 + P_Y`, `512 + P_C` (shaped, premultiplied); key = `64 + A * 876` | key disappears; the switcher shows its own clean camera | the switcher's camera input delayed by exactly `L` frames downstream, or the key is early; a device that outputs fill and key (10-bit YUVA keying only on some cards, docs/RESEARCH.md §4) |
| both | composited on one output, fill and key on two more | as above per output | as above |

The choice was a gate question (docs/PLAN.md, Q5). On the **AJA Corvid 88**, the SDI card of the first-use workstation (D-057, which replaced D-017's DeckLink Duo 2), the output is **composited first** (M4-09, GStreamer `ajasink`), **then 10-bit fill and key** (M4-10): two v210 playback channels on two SDI outputs carrying the mixer's own fill and key, started on the same output interrupt, so no hardware keyer or YUVA format is needed. The full configuration is "both": one input and three outputs. Over NDI (§12.3) the output is composited too; an NDI alpha output is not in Phase 1.

## 12. I/O traits

### 12.1 Interface

`VideoInput` and `VideoOutput` in `crates/io/src/lib.rs`. An input captures one complete frame (picture, audio, ancillary packets) into a buffer, normally a frame-ring slot, and reports `CaptureInfo` (device sequence, receive time, timecode, signal status). An output exposes its device timing (lead frames, reference lock, real-time or virtual), waits for ticks and presents complete frames. Both report every error (`IoError`); none is swallowed. The engine depends only on these traits; a backend is chosen by configuration (for example `file:`, `decklink:`, `ndi:`), and backends that need vendor runtimes are behind Cargo features so the default build needs none of them.

### 12.2 Backends

Priority (D-017): file -> NDI -> SDI -> ST 2110. The initial build's live input is NDI; SDI on the AJA Corvid 88 follows (D-057, docs/PLAN.md M4).

| Backend | Phase / card | Implementation (D-009) | Notes |
|---|---|---|---|
| file in and out | M2-06 | GStreamer through `gstreamer-rs`; the `ffmpeg` command-line tool only as a test reference, never linked | frame count, rate and colour tags checked at every file boundary (D-012); the GStreamer end-of-stream frame loss seen on 1.24.2 is reproduced and fixed or reported first (not reproduced on 1.28.9, D-018). Timing runs name their output codec (T-RTFILE, D-018) |
| image sequence in | M1-04 | the synthetic generator's own output | ground truth travels with it |
| NDI in and out | M4-07 (backend), M4-08 (live run) | NDI runtime loaded at run time; the program runs cleanly without it and reports "NDI unavailable" | the initial build's live input; any sender, chosen at run time (§12.3); 8-bit sources widened to 10 bits (§6.1); never commit the SDK |
| SDI | M4-09, M4-10 | GStreamer `ajasrc`/`ajasink` (gst-plugins-bad, built from source against libajantv2 by `scripts/build-gst-aja.sh`) on the **AJA Corvid 88** first, composited; then a thin C shim over libajantv2 (MIT) for frame-locked 10-bit fill and key (M4-10). GStreamer's `decklink` elements stay an untested option (D-057 (f)) | v210; `queue-size` tuned from the default 16 (about 8 frames); `reference-source=external`; the AJA SDK is fetched at a pinned release, never committed; the driver is AJA's DKMS package (vendor runtime) |
| ST 2110 | later phase | GStreamer RTP raw + PTP, or Intel MTL | desk study only |

### 12.3 NDI input: any sender, chosen at run time

D-019. The NDI input is not tied to a fixed sender:

- **Discovery.** The backend lists the senders the NDI runtime finds (name and address). Because discovery may not cross subnets, a source can also be given by hand, by NDI name or by address.
- **Selection.** By command-line flag now (`--ndi-source <name or address>`; `--ndi-list` prints what discovery finds and exits), and through the control API (§14, `channels` area) and the operator UI later (M5-01, docs/design/UI.md). **Re-selection** goes to a running video core through its control socket (§13.4) and needs no restart: the input closes the old receiver and opens the new one; frames meanwhile are `NoSignal` (§15 V2: black out at the same timing, graphics cut), and graphics return through re-acquire.
- **Format.** The input accepts whatever the sender offers and reports it in `CaptureInfo`. 1080p59.94 4:2:2 (8 or 10-bit, §6.1) is the expected format and the only one accepted for on-air output; any other resolution, rate or scan is `SignalStatus::WrongFormat` (§15 V3: alarm, black output at the same timing, graphics cut, no crash), and the input recovers when the sender changes back or another source is selected.
- **Picture.** Any picture exercises the clock, delay and composite path. Line placement needs a field the solver can map (markings in view, or a hand-calibrated shot, M2-03); line-placement results only count when the source showed a field view, and reports say which it was.
- **Runtime optional.** Without the NDI runtime the video core starts, lists no sources and reports "NDI unavailable" (the socket's list and select answer `FAILED` with that reason); a configured NDI input stays `NoSignal`. An NDI output without the runtime is a start error (D-039 e).
- **Clock.** NDI has no house reference: §5.1 (host-clock tick, the input's frame synchroniser, counted slips; D-039 a).
- **Output.** The NDI output sends the composited frame 8-bit on the wire, `c8 = c10 >> 2`, the inverse of the input's widening (D-017, D-039 c), with the channel's audio on every frame and no ancillary data (§6.4). The sender's name is configuration (`output.name`).

## 13. IPC

All IPC is local to one machine. POSIX shared memory for frames and layers, Unix-domain stream sockets with explicit message framing for messages (D-033: macOS has no Unix `SOCK_SEQPACKET`; the framing restores message boundaries). Every shared object and message starts with a magic number and `PROTOCOL_VERSION`; a mismatch means the process refuses to attach and exits with an error (§15 row S2). No producer ever waits for a consumer: rings overwrite, and message channels keep only the newest message where that is the contract. The one exception is `Offline` mode (§3.5).

### 13.1 Frame ring (video core writes, others read)

One per channel. 16 slots (at least `L + 8`). Each slot: a sequence lock (odd while being written), `RunId`, `FrameId`, `CaptureInfo`, the picture in the channel's layout, audio and ancillary packets. Readers copy or upload, then re-check the sequence; a torn read is discarded and counted. The video core's delay line is the same ring: output of frame N reads slot N after `L` frames.

### 13.2 Layer ring (render writes, video core reads)

One per channel, 8 slots, keyed by `FrameId`. Each slot: sequence lock, `RunId` of the video core it was rendered for, `FrameId`, scene revision, pose source, the `GraphicConfidence` of each visible graphic, the tile mask and the tiles (§11.3). At the layer deadline the video core uses the slot only if the sequence is even, the `RunId` and `FrameId` match and the slot was committed before the deadline; otherwise the frame goes out clean.

### 13.3 Messages and status blocks

| From -> to | Content | Rule |
|---|---|---|
| analysis -> render | `PoseEstimate` | newest wins |
| control -> render | `SceneSnapshot`, `GateThresholds`, `KeyerPreset` | newest revision wins; resent on reconnect |
| render -> control | gate states, `GraphicConfidence` and each graphic's image load state (§9.4), on change and at 10 Hz | newest wins |
| video core -> control | counters (dropped, repeated, late, layer misses), signal and reference status | at 10 Hz |
| every process -> supervisor | status block in shared memory: heartbeat, last `FrameId`, state | written every frame or 100 ms |

The serialisation format is pinned in M4-01: `notele_ipc::wire`, little-endian and hand-written, with each message framed by magic, version, kind and length (D-033). Each shared type's encoding is added by the card that first sends it.

### 13.4 Video-core local control socket

The video core listens on one local Unix socket only, owned by the service user, with exactly these commands: status, mix enable, mix disable (emergency clean), and, on a channel with a live input that has selectable sources (NDI, §12.3), list sources and select source; on any other input those two answer "not available". A reply carries the result and one body: nothing, the status, the source list as (name, address) pairs, or the text of a refusal (D-039 d). Listing never waits on the control thread (it also serves emergency clean): discovery runs in the background from the first list, a list is answered once discovery has run 1.5 s, and other requests are answered meanwhile, so replies are matched by request id (D-039 d). The control API's emergency clean (§14) uses it, so taking graphics off air does not depend on the render. Messages on this socket are delivered in the order sent and never replaced by a newer one (a held list reply is sent after the replies to requests that came later); a sender whose queue is full gets an explicit refusal, never a silent drop or a wait (D-033).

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
| A1 | analysis crashes | supervisor (exit poll, §3.3), render (no new estimates) | clean video continues; graphics continue on prediction while the gate allows, then fade or cut (at most 15 frames of prediction) | restart, warm start from the last estimate, re-lock, hysteresis, fade in; target: graphics back within 2 s | T-CRASH |
| A2 | analysis hangs | heartbeat older than 250 ms | as A1 | `SIGKILL`, then as A1 | T-CRASH |
| A3 | analysis late for one frame | pose-wait deadline | none if `e95_m` allows: predicted pose for that frame | automatic | T-LAYER, T-WRONG (lateness injected in `Offline`) |
| A4 | analysis slower than frame rate for a long time | analysis rate metric | more prediction; may fade during fast moves | alarm; fix the cause | T-RTFILE |
| R1 | render crashes or hangs (250 ms) | supervisor; video core (no layers) | clean video continues; graphics vanish on the next frame (a cut, never a frozen or stale layer) | restart; hysteresis; fade in | T-CRASH |
| R2 | render late for a frame | layer deadline | that frame clean (graphics absent one frame); counted | after 3 misses in 1 s: graphics off 1 s, then fade in; misses before the render's first on-time commit do not count (D-068 k) | T-LAYER |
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
- `unsafe` stays denied workspace-wide. Two scoped, documented exceptions are foreseen: `notele-ipc` (for `mmap`) and a vendor-SDK FFI crate if the SDI fallback is needed (M4-10). Each needs a lint override no wider than the code that needs it, a comment saying why, and reviewer sign-off. `notele-ipc`'s (D-033) is one module: `#[allow(unsafe_code)]` on `mod sys` in `src/lib.rs`, documented in its `Cargo.toml`, with a test that fails if `unsafe` appears anywhere else in the crate.
- `notele-ipc` is a new crate added by this card (P0-D); it was not in the brief's list. It exists so that the video core, analysis, render and control can share the transport without depending on each other.

## 17. Observability and evidence

### 17.1 Per-frame records

Every process stamps each stage of §5.3 with `MonoNs` per frame into a timing record (in its status block, collected by a non-real-time logger). Reports give mean, p95, p99 and max per stage per run, and the count of frames over budget.

### 17.2 Counters and alarms

Counters: input frames dropped by the device, output frames repeated or slipped, layer misses, torn reads, process restarts, gate cuts by reason, log entries dropped. Alarms go to the control API (`alarms` events) and the logs.

Render health and GPU clock (D-058): the render reports its frame counters to control (`RENDER_HEALTH`: frames taken, not taken, committed by their deadline, late, degraded, degraded entries) and its status block carries frames degraded and, as counters 9 and 10, the frames committed by their deadline with every taken graphic drawn at full gain (no fade in progress, none gated off) and the newest such `FrameId` + 1, which the crash test reads to tell when graphics are back (D-068); control turns the share of captured frames (taken or not) that went out without graphics (not committed by their deadline) over the last 10 s into the alarm `render_degraded` at 5 %. With a `[gpu]` watch in its config, control reads the GPU memory clock every 2 s off every real-time path and raises `gpu_slow` (red; TAKE refused unless `refuse_take = false`) below the host's `min_mem_clock_mhz`, or `gpu_unread` (amber) when the reading fails; with `refuse_take`, TAKE is also refused (`gpu_settling`) until the clock has held at or above the threshold for `settle_ms` with the render connected.

Real-time protection (D-075): control asks the video core for its RT report (`RT_STATUS`) every second and keeps the render's newest (`RENDER_RT`); `channel.rt` (also on `/health`, `/metrics` and control's status-block counter 8: 0 unknown, 1 off, 2 starting, 3 complete, 4 incomplete) gives the channel's state, whether it is required, the 409 code TAKE would get (`rt_incomplete`, `rt_starting`) and both reports, thread by thread (`granted`, `refused`, `missing`, `lost`, `exited`, `pending`, `unverified`) with the `SIGXCPU` count. A report not received (an older peer, a render not connected, a core that is gone or restarting: its report is dropped at the first failed request) is `unknown` and gates nothing. Alarm `rt_incomplete`: red when a required report is incomplete (TAKE refused, every taken graphic taken out), amber when it is not required.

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
| US 8,599,317 (Disney, in force to 2031-05) | camera model from extracted features matched to a database of **dynamic** reference features, refined over frames, then a virtual insertion | tracking | Solve against the **fixed, surveyed field model** (static painted markings) from a calibrated fixed position (§7.3). Frame-to-frame motion (brief §4.2) is used only as the prediction prior for that solve, not stored as a database of reference features learned during the broadcast. The frame-to-frame motion component is the part closest to this claim; card M3-04 must re-read this note before it is built. **Registered pose (§21.4, D-072 l; the operated baseball CF camera).** Here the pose *is* computed from image patches matched against reference framings, so registration is the element of this design closest to the claim, closer than M3-04's prior. Its design-around: (1) the reference framings and their patches are made **only from a calibration recording made before the show** (normally the pre-game segment), offline by `calibrate venue`, as an explicit operator calibration action; (2) during the show they are **never added to, refined, re-weighted or replaced from broadcast frames**: the render process loads them read-only from the venue file, so the reference database is **static**, not the claim's dynamic one refined over frames; (3) every frame is measured against those fixed patches only; the previous frame's result is **only a search seed** (where to start looking), never a reference and never stored; (4) the markings that accumulate across registered frames in the calibration (§21.4, MB-04) come from that same calibration recording, offline, and the live path accumulates nothing. Any later change that would take references or patches from frames during the show (for example a re-capture between innings as a lighting-drift remedy, §21.4) re-reads this note and records its design-around in DECISIONS before it merges. Cards MB-04 and **MB-04r** re-read this note before they merge. |
| US 10,080,066 (Disney, in force to 2036-08) | project a 3D model of a mark, take a foreground mask, exclude foreground pixels, **re-allocate pixels by partitioning the region into segments**, render the mark | matte and compositor | A per-pixel key multiplied into the graphic's alpha (§11.2, §11.3), with **no segment partitioning or pixel re-allocation step**. M2-04 note (D-027): the keyer's clean-up is a 3 x 3 median of the per-pixel key, a per-pixel spatial filter; nothing partitions the region into segments or re-allocates pixels. The blend rule (§10.2, D-027 l) is still a per-pixel colour key from operator palettes: it widens what the palette covers, with no segmentation and no pixel re-allocation. |
| US 11,887,289 (Brandmagic, in force to 2043-05) | occlusion key from a pose-stabilised stream with NN foreground/background segmentation, a **per-pixel background colour history** and a smallest-enclosing-sphere test | matte | Keyer from operator-defined include/exclude palettes per preset (§10.2), **no learned per-pixel background colour history**. The Phase 3 segmentation stage must not add one without a recorded review against this note. M2-04 note (D-027): palettes come from operator-sampled rectangles (one ellipsoid per sample, from the rectangle's percentiles) and operator-declared blends between groups of them; the keyer keeps no per-pixel background colour history and no per-pixel state between frames. |
| US 2025/0095157 A1 (pending, filed 2023-09-19; watch) | American-football candidate field lines with NN hash-mark and numeral detection; line confidence raised when a line intercepts them; line identity from intercepted numerals (claims 18 and 20 as summarised) | line identity | Identity from the **whole-field solve against the fixed field model from the known position** (geometry), continuity and operator seed (§7.4); the numeral classifier is a consistency check of a pose hypothesis, **not per-line intercept scoring**. Re-check if it is granted. |
| US 11,979,620 (ITRI, in force to 2042-12; added by D-032 from the court research, docs/RESEARCH.md §7.4) | automatic virtual-ad placement as a **chain**: a shot-detection module using a trained model, background extraction giving a mask, a calibration module finding the frame-to-field-template transform with a second trained model, and placement of the transformed ad through the mask | tracking, gate, matte, compositor (the floor logo is an ad) | The floor-logo path has a mask and masked placement, so it keeps the other two out: **the camera solve is classical and geometric** (§7.3; on the first-use path no solve at all, a calibrated fixed pose, §7.6), and **no trained shot-type classifier gates or places a graphic** (the gate, §8.4, uses geometric confidence, the verifier, the stillness check and the operator). M3-01's learned detector, and any card that lets a trained model produce or refine the field transform, re-reads this note and records the design-around in DECISIONS before merging; until then it does not feed the pose of a frame that airs an image-filled graphic (D-032 b). The research recommends counsel look before the floor-ad work (docs/PLAN.md Q17). |

Floor keying (D-031 i): the reference-plate difference key of §10.4 follows the expired US 5,953,076 (2016) and the expired include/exclude colour key (US 6,229,550, 2018). Against US 11,887,289 it keeps an operator-captured plate, never updated per pixel from live frames, and no enclosing-sphere test; against US 10,080,066 it has no segment partitioning or pixel re-allocation (a per-pixel key and a 3 x 3 median only). For a **fixed pose**, the stillness check (§7.6) compares live frames with reference crops captured at calibration only as a gate input, never to compute or refine a pose. For a **registered pose** (§21.4) the reference patches do compute the pose, and that is covered by the registered-pose design-around in the US 8,599,317 row above (static references from a pre-show calibration recording, never refined from broadcast frames, the previous frame only a search seed); it is not a gate-only use. Cards M2-15, M3-07, MB-04 and MB-04r re-read these notes.

Other in-force patents in the scan (Disney US 11,606,512 and US 8,805,007; SMT and SAP multi-view and projection patents; a family on client-side interactive augmentations, docs/RESEARCH.md §7.4) were rated medium to low. US 11,979,620, rated medium in the Phase 0 scan, has its own row above since the first court graphic is an ad on the floor.

Code that must not be read, ported or used (clean room, brief §2.8; docs/RESEARCH.md §2, §6 and §7.5): BroadTrack code (non-commercial research only: do not read the code, cite the paper), PnLCalib and No Bells Just Whistles (GPL: papers only), Robust Video Matting, `ndi-sdk-sys`, AJA `ntv2-gst` and sn-gamestate (GPL), Ultralytics and FULBO (AGPL), sportsfield_release (non-commercial), Slint (licence conflict), KaliCalib (copyleft: paper only), the calib3d and deepsport libraries and the DeepSportradar calibration code (GPL, non-commercial or unlicensed), and unlicensed repositories and datasets. Weights trained on non-commercial or NDA datasets (the DeepSport family and SportsMOT included) are never shipped. The full gate list is in docs/PLAN.md, "Dependency and licence gate".

## 19. Traceability: brief §2 rules -> SPEC -> ACCEPTANCE

| Brief §2 rule | Encoded in | Acceptance tests |
|---|---|---|
| 1. Never air a wrong line | §8 (confidence, verifier, gate, cut vs fade, per-sport limit), §7.4 (identity), §7.6 (fixed pose, stillness check), §5.4 (prediction marked), §15 rows A1, A3, T1 to T4 | T-WRONG, T-CONFCAL, T-FADE, T-REACQ, T-JIT, T-LOGO, T-STILL |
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
- keyer lookup-table size and spatial filter (M2-04): **decided** (D-027): 129 x 129 x 129 `f32` nodes at 8-code spacing in a storage buffer, trilinear lookup; a 3 x 3 median of the key (§10.2);
- IPC serialisation crate (M4-01);
- whether the nodal offset needs a per-focal table (M3-02 measures it, §4.5);
- whether hot-standby analysis is needed (M4-05 measures restart time, §3.3);
- which shared-GPU mitigation, if any, is needed (M4-06 measures it, §5.5; options 1 to 4 stay inside the contracts, option 5 would be a SPEC change);
- whether a systemd watchdog kills a hung video core (M4-05, from T-VCORE values, §3.3);
- the output device's lead, which decides `L = 4` or `L = 5` (M4-09 on SDI, §5.2);
- the stillness-check thresholds and patch count (§7.6, provisional; M3-07 tunes them on `SYN-BB` and locked real clips);
- the floor-plate key's thresholds and its combination with the colour keyer (§10.4; M2-15), and whether player reflections need more in the logo than luma texture-through (decided on the M2-15 and M2-05 contact sheets; a change would add a `Style` term, a SPEC change);
- the image texture format and the anisotropy level actually available on the target adapter: M2-12 ships `Rgba16Float` with a 16x anisotropy clamp (STATUS "Image floor graphic"); the production adapter's actual anisotropy is still to be recorded there (the accuracy bounds of T-LOGO are what is fixed).

Questions that need Caleb are in docs/PLAN.md, "Open questions for Caleb".

## 21. Surfaces other than the ground, and baseball (D-072; approved design, partly built)

**Status: approved design, partly built** (Caleb approved the baseball milestone on 2026-12-30; revised for his answers by card MB-00r). Declared before any build (D-055 order) by card MB-00. The sections above stay the contract; an MB card (docs/PLAN.md, "Baseball") that lands a part of this section moves it into the section it changes and leaves a pointer here. **Card MB-01 built** the frame convention (now §4.1), surface planes, surface references and plane markings (§4.2), the per-graphic limit (§8.4), `SurfaceRef`, `Shape::Outline` and its join rule (§9.1), the venue schema 2 without references (§9.2), the sport and graphics-file schema 2 (§9.3.1, §9.5) and plane drawing, image fill and back-face refusal (§11.2); names fixed in D-074. Facts come from docs/RESEARCH.md §8. **Card MB-04 built (synthetic part)** the joint calibration of reference framings from a calibration recording with planes solved from the image and optional priors (`calibrate venue --recording`, §9.2), venue schema 3 (§9.2), and the confidence maps on planes with the height rule (§8.2); names and choices in D-082; the real part waits for the deployment clips. `StatePreset` is still a proposal (MB-05). The synthetic ballpark generator that renders these faces for testing is tools, not engine contract: docs/PLAN.md MB-03a and D-081 (card MB-03a).

**Why the engine changes at all.** Caleb's two baseball uses (D-072 a) put graphics where the current model cannot: a sponsor logo on the **backstop pad behind home plate** (a vertical wall), a logo on the **back of the mound** (a raised slope of about 9°, which a flat ground with a crown cannot represent: from the CF camera such a logo appears 2.3 to 5 times taller than a flat-ground model predicts, RESEARCH §8.6), and a **strike-zone box**, which stands in the air at the front of home plate and is therefore also a graphic on a vertical plane. One engine feature serves all three: **flat surface planes in the field frame, in addition to the ground**. No ground model changes, and no sport code enters the engine (rule 6).

### 21.1 Field frame for a field with no centre (§4.1)

§4.1's origin (the crossing of the two centre lines) and reference sideline do not exist on a ballpark. The mechanism (`[frame] convention = "stated"` with `origin_note`, the venue's `"sport-frame"` token and their cross-check) is built: §4.1 (MB-01). The frames per sport:

- football and the court: unchanged (centre of the field, reference sideline on `-y`);
- **baseball: origin at the back point of home plate, on the ground; `+x` from there through the centre of the pitcher's plate toward second base; `+y` toward the third-base side; `+z` up.** Home plate is flush with the ground (RESEARCH §8.2), so the origin is on the surface (`h(0, 0) = 0`), which a mound-centre origin (raised 10 in) would not be.

The venue's `"sport-frame"` token: built, §4.1 and §9.2 (MB-01).

### 21.2 Surface planes (§4.2, §9.1)

- **Definition, rising side and visible side:** built, §4.2 (MB-01). The direction of `a -> b` chooses which way a slope falls, so a slope falling toward home and one falling toward centre field are both expressible. In the baseball frame (§21.1):

| Face | Base `a -> b` | Tilt (nominal) | Rises toward | Visible from |
|---|---|---|---|---|
| plate's front plane | along the 17 in front edge, first-base corner to third-base corner (`+y`) | 90° | up | `+x` (the CF camera) |
| backstop pad face | along the pad's foot, first-base side to third-base side (`+y`) | 90° | up | `+x` (home and the CF camera) |
| mound table (10 in up) | its front edge, third-base side to first-base side (`-y`) | 0 | `+x` (its depth) | above |
| mound front slope | its foot on the home side, third-base to first-base side (`-y`) | about 4.8° (1 in per ft) | `+x`, up to the table | above and `-x` (home) |
| mound back slope | its foot at the circle's back edge, first-base to third-base side (`+y`) | about 9° (calibrated per venue, §21.4) | `-x`, up to the table | above and `+x` (the CF camera) |

MB-01 fixed this convention with a unit test per row, with generic names and invented coordinates (`crates/core/src/field/plane.rs`, including tilt 0 and tilt 90°); MB-02 derives the mound rows' positions from the rule values (RESEARCH §8.2).
- **Ground stays as it is.** `z = h(x, y)` with `Flat`, `Crown` or `Grid` (§4.2) is still the default surface. Answer to the card's question: **the ground-plus-crown model does not cover the mound** (crown is one quadric across the whole field; the mound is a local raised table with planar slopes and a blended skirt), and a surveyed `Grid` would not help a graphic either, because the image fill unprojects through the surface quadric (§11.2) and a grid has none. So the mound is **planes, not a new ground model**: the level table (10 in up), the front slope (1 in per ft for 6 ft) and the back slope (nominal about 9°, calibrated per venue from the image, §21.4), each a `SurfacePlane`. The skirt where the slopes blend into the ground carries no graphic and no calibration point.
- **Where planes come from.** Rule-defined planes live in the sport file (`[[plane]]`, §21.3): for baseball, the plate's front plane (vertical, through the 17 in front edge) and the nominal mound faces. Venue planes live in the venue file: the backstop pad face (or faces, for an angled backstop), and a calibrated override of a sport plane by the same id (the mound's actual back slope). **No survey is required (Caleb, Q25).** A venue plane's parameters are fitted in the calibration from the image: the pad from its foot line on the calibrated ground and its observed edges, the back slope from the rule-book table and its image edges. Each carries its covariance and its provenance (`image`, `entered` or `measured`). An entered or measured value, such as a plate-to-pad distance or an inclinometer reading, is an optional prior with its own sigma (§21.4).
- **Anchoring:** built, §9.1 and §9.3.1 (MB-01; a graphic off its plane is a located load error, so nothing straddles a crease between two faces).
- **Markings on planes:** built, §4.2, §9.2 and §9.3.1 (MB-01). For baseball: the pitcher's plate on the mound table 10 in up, the pad's edges on the pad face; venue markings for pad edges and seams, a wall cap, a padded corner.
- **`Shape::Outline`:** built, §9.1 (MB-01). The zone box is one outline, so it is gated as one graphic and can never show three sides of four.
- **Per-graphic wrong-graphic limit:** built, §8.4 (MB-01). Reason: the zone box is judged against the plate's 17 in front edge right under it, so it carries its own limit, which may be tighter than a logo's on a pad. Values: 3 in for the logos (Caleb, Q22) and **3 in for the zone** (Caleb's answer to revised Q22, 2026-12-30, D-078), reviewed on the deployment clips' numbers; the zone keeps its own entry so that review can change it alone.

### 21.3 Sport and venue formats (§9.2, §9.3)

Sport file schema 2: built, §9.3.1 (MB-01). `[state.*]` and `[[action]]` are unchanged by it; the zone's batter height and trims are ordinary state variables and actions (§21.7).

Venue file: schema 2 (`"sport-frame"`, `[[plane]]` with covariance and provenance, `[[venue_marking]]`, `[[plane.net]]`: net coverage is a venue item) is built, §9.2 (MB-01). Venue schema 3 (`[[reference]]` with its patches, `[[reference.patch_exclude]]`, `[reference.floor_e95]` and `[reference.plane_e95.<plane id>]`, and `[[prior]]`): built, §9.2 (card MB-04, D-082). A fixed pose (§7.6) keeps its D-047 layout.

### 21.4 Pose of an operated CF camera, calibration without a survey, confidence on planes (§7.6, §8.2, §8.3; D-054; D-072 k to n)

Caleb, 2026-12-30: the CF pitch camera **"is not a static hard locked camera"** (Q23), and the system **"needs to deploy in an array of venues"** (Q25). So no graphic may rest on one calibrated fixed pose per venue, and nothing may need a tape survey or a per-venue pad check that can fail. This section replaces the fixed-pose design of the earlier proposal.

**What the engine has today (main 9648268).** Only M3-07's fixed-pose path (SPEC §7.6, D-054): one calibrated pose per locked shot, a stillness check that fades above 0.5 px and cuts above 1.5 px, and the line verifier. Tracking (M3-01 to M3-05) is not built: `notele-vision` is a skeleton. M2-03's lens work calibrates a zoom sweep into a `LensProfile`, or one fixed-focal shot (D-052); a fixed-focal optic refuses a focal more than 1 % away. On a long lens 1 px is 18 to 39 µrad (focal 25 500 to 56 200 px, the table below). An operator's hand on a fluid head moves the shot by tens to hundreds of pixels between pitches, and by several pixels during one. The fixed-pose path would therefore cut on almost every frame. That is rule 1 working, and it is why a new pose source is needed.

**Three routes, compared.**

| Route | What it needs | What it can see on the pitch shot | Cost and verdict |
|---|---|---|---|
| (a) **Re-registration against calibrated reference framings** | A small set of reference framings per venue (the pitch shot for left- and right-handed batters, at the zooms the operator uses), calibrated once from recordings. Per frame, the 2D motion from the nearest reference, measured on fixed reference patches. No zoom lens profile: the zoom change is measured directly as a scale. | The whole frame: pad, wall, grass and dirt texture, the chalk and the plate when they are not covered. Occluded areas drop out of a robust fit. | About 7 eng-days (MB-04r) on top of M3-07's patches and NCC search. **Chosen.** |
| (b) Per-frame solve from ground markings | M3-01's detector and M3-02's solve on chalk: plate, boxes, foul lines, the pitcher's plate. | During the pitch the batter, catcher and umpire cover the plate and most of the box chalk, and box chalk is scuffed within an inning. What is left (the far ends of the foul lines, the pitcher's plate if the pitcher is off it) gives too few independent markings for §7.3's three-marking rule on most frames. | Not built (M3-01, M3-02). Not viable as the pose source. It stays as the **verifier** where the markings are visible. |
| (c) Full M3 tracking | M3-01 to M3-05 (a learned detector, solve, identity, filter, tracked-pose confidence) on baseball data. | As (b), plus prediction across occlusion. | Weeks of work and the M3 tag. It is football's path, not this season's. Not chosen. |

**Why (a) holds at this distance.** The camera rotates and zooms about a fixed head 400 to 440 ft from the plate. For such a camera, two framings are related by a pure image warp (a homography, rotation plus focal change), whatever the scene's depth, up to the parallax of the lens's entrance-pupil movement. Arithmetic, not a measurement, with assumed values to be checked by MB-06 on real clips:
- **Nodal offset.** 0.15 to 0.3 m of pupil offset over a 2° reframe moves the pupil 5 to 10 mm. Between the plate (about 128 m) and a pad 45 ft behind it (about 142 m) that gives 0.16 to 0.32 px of parallax at f = 40 000 px, and none between the zone and the plate, which are at the same depth.
- **Zoom.** A pupil shift of up to 0.5 m along the axis changes scale between the plate and the pad depths by about 0.04 %, under 0.2 px at 500 px from the centre.
- **Distortion.** The half-diagonal is 0.020 to 0.043 of the focal (normalised), so distortion with |k1| <= 0.1 is under about 0.2 px at the frame corners. Each reference's calibration fits it, and the warp model carries the reference's own distortion.

So per frame the measured unknowns are pan, tilt, roll and a focal ratio against one reference (four parameters). A full 8-parameter homography is fitted alongside as a diagnostic: if it fits much better, the scene has broken the model (translation, rolling shutter or heat shimmer), and the frame is refused.

**What moves, and when (synthetic motion models; Caleb's Q24 answer means no real CF clip exists until deployment, so these are configurable ranges, MB-06a, ACCEPTANCE §11.1).**
- Between batters: reframes for left- and right-handed batters, zoom changes, and returns to a pitch shot that are never exact.
- During the pitch: small operator corrections, long-lens shake (wind on the platform), and heat shimmer on day games (a local, time-varying wobble).
- Not followed: whip pans after contact, cuts to other cameras and extender changes. Registration loses lock, and the graphic cuts on that frame.

**What changes over a game: the light** (synthetic until deployment; a sweep axis of its own, ACCEPTANCE §11.1). The references are fixed before the show and never updated (§18), but a game runs about three hours. Sun shadows sweep across the pad, the wall and the grass; a day-to-dusk game ends under the towers; a cloud steps the light in seconds. Each patch's NCC absorbs a gain and an offset, **not a shadow edge moving across the patch**. Such a patch matches badly, or not at all. It drops out of the robust fit as an outlier or below the NCC floor, and when too few patches are left the frame is refused. So lighting drift should cost availability, not correctness. That holds only if a partly shadowed patch never matches *wrongly* with a high score, which T-REG has to show on the lighting axis and its `-GATEOFF` case (MB-04r). How to recover availability late in a game (an operator-triggered reference re-capture between innings as an explicit calibration action, D-032 style; more references captured at different times of day; patches chosen away from expected shadow paths; or nothing) is **not decided here**: MB-04r decides it on T-REG evidence, and any choice that takes references from frames during the show first re-reads the §18 note.

**Registration (`PoseSource::Registered`, generic, any sport).** Built (synthetic, card MB-04r, D-083): the contract is §7.7, the error §8.2, the verifier §8.3, the gate §8.4; what follows is the design it implements, with its refusal values unchanged.
- **References.** References and their patches are chosen at calibration (D-054 f's patches: up to 64 textured patches per reference, on surfaces the matte keys as paintable, outside the operator's excluded regions), only from a calibration recording made before the show, offline, by an operator action. They are stored in the venue file, loaded read-only by the render process, and **never added to, refined, re-weighted or replaced from broadcast frames** (the registered-pose design-around in the US 8,599,317 row, §18).
- **Matching.** A reference is chosen geometrically: the previous frame's registration, or after a loss a coarse-to-fine search over the reference set (low-resolution NCC first). It is never chosen by a trained shot classifier (D-032 b, the US 11,979,620 note). The previous frame's result is **only a search seed**: where to start looking, never a reference and never stored. **Every measurement is against the fixed reference patches**, never against the previous live frame, so error cannot accumulate frame to frame.
- **Fit.** Each patch is warped by the predicted motion, matched by NCC, and refined to sub-pixel. A robust four-parameter fit over the matched patches (Huber loss) gives the motion and its covariance. The frame's pose is the reference's calibrated pose composed with that motion; its focal is the reference's focal times the measured ratio.
- **Refusal (no pose published, so no graphic on that frame).** The frame is refused when any of these holds:
  - fewer than 16 inlier patches;
  - inliers in fewer than 3 of the 4 image quadrants;
  - an inlier's NCC below 0.5;
  - an RMS residual above 0.5 px;
  - the 8-parameter fit beats the 4-parameter fit by more than its diagnostic margin;
  - the focal ratio is outside the reference's validated range (default ±15 %; beyond it the next reference must take over).
- **Where it runs.** In the render process, beside M3-07's stillness search, on the frame delay (§5.2). Its time is measured on the first-use workstation against RenderLayer (the D-058 timing risk, where the single-threaded stillness search was already 6.2 ms). These thresholds are provisional and are tuned only on `SYN-BSB-OPCAM` (MB-04r), each tuning recorded in DECISIONS.

**Gate on a registered pose (rule 1 intact).** Built (card MB-04r): §8.2 to §8.4. A graphic shows only on frames whose pose is evidenced on that frame. A refused frame cuts at once. There is **no coasting on prediction** across a refused frame, and `CutReason::NotRegistered` is new. On an accepted frame:
- **Error.** `e95_m` is the larger of (i) the reference's plane or floor e95 map (D-054 a, carried into the current view by the measured motion) and (ii) that value combined with the registration covariance propagated to each sample point, both times `FIXED_E95_SAFETY` (1.5).
- **Verifier.** The §8.3 line verifier samples whatever verifiable markings are visible: the plate's edges, the pitcher's plate, foul lines and pad edges. A contradiction cuts. Where too few markings are visible for D-054 (f)'s coverage rule (8 samples in each of 12 directions), the frame is judged by the registration's own patch consensus. That is a **change for a registered pose, proposed and not assumed**: MB-04r has to show on `SYN-BSB-OPCAM` and `-GATEOFF` that the consensus cuts every injected wrong pose that the line verifier would have cut. Otherwise the line rule stands, and the zone's availability is reported against it. **Outcome (D-083 review round 2): the line rule stands.** The consensus is not adopted (`process::registered::CONSENSUS_VERIFIES = false`): the line verifier never had coverage in a CF framing, so the comparison was vacuous, and the consensus passed injections on a 1.26 px calibration whose true zone error was above the cut threshold; it stays computed and reported.
- **Stillness.** For a registered pose the stillness check is the registration itself, so the 0.5 px and 1.5 px thresholds do not apply. For a fixed pose they are unchanged.

**What the operators do.** The CF camera operator does nothing different: the system follows the normal pitch-shot framing. The graphics operator takes and clears the box per pitch as before. The gate hides it by itself while the camera reframes, whips or is off a known framing, and brings it back when registration holds again. The status says why (§21.7).

**Calibration per venue without a survey (Q25).** Built (synthetic part, card MB-04, D-082): `calibrate venue --recording` (§9.2) and the maps and height rule (§8.2); what follows is the design it implements. Everything comes from ordinary recordings of the CF camera, ideally a few minutes of the pitch framings before first pitch with fresh chalk, plus rule-book geometry:
- **Rule-book geometry** (RESEARCH §8.2): the plate (17 in front edge, its corners and sides), the batter's boxes (4 x 6 ft, 6 in from the plate; position along the axis `inferred`, with a geometric sigma of 1 to 3 in), the foul lines from the plate's back point, and the pitcher's plate (24 x 6 in, 10 in up, 60 ft 6 in) when it is in frame.
- **From many frames.** Frames of the calibration recording are registered to their reference, so the markings seen in many frames, each with different occlusion, accumulate on one reference. This happens **only inside `calibrate venue`, offline, on the calibration recording made before the show**; the result is the static venue file, and the live path accumulates nothing (§18, the US 8,599,317 row). The references of a venue are fitted **jointly**: one camera position and principal point, and per reference its rotation, focal and distortion. That is D-049's model with its marking-bias floor.
- **Venue values solved from the image, or entered.** Plate to pad: the pad's foot is a ground line, so its distance comes from the ground calibration. At these focals 1 px at the foot line is roughly 1.5 to 4 in of ground depth. Seen from CF at 2° to 7°, a depth error moves a pad graphic within the pad's plane by that error times the tangent of the viewing angle: about 0.1 to 0.5 in per pixel. An operator-entered distance is an optional prior. Pad top, corners and colour come from the image, and the net region is an operator polygon drawn on a reference image in the calibration tool. **The pad's height does not gate anything.** A pad logo has to fit between the pad's observed foot and top edges, and the zone does not use the pad at all.
- **Mound.** Its back slope comes from the rule-book table (10 in up, its back edge 22 in behind the pitcher's plate) and the image: the pitcher's plate, the table's back edge where visible, and the circle's back edge as a ground line. The result is a calibrated slope with its own sigma; the nominal 9° (`inferred`) is only the starting value. An inclinometer reading on a straightedge is an optional extra (under a minute, not a survey).
- **What happens without the optional extras.** Nothing is refused for lack of them; each is entered with its sigma, and the e95 maps show what it buys.

**Evidence for heights: the 3D-hull rule is replaced (a change from the earlier proposal, stated, not silent).** The old rule (a node evidenced only inside the 3D hull of the shot's observations) made the zone depend on a tall pad. With ground-only calibration it would show the zone at no park. Proposed rule for a node on a plane:
- it is evidenced only if its **ground footprint** lies inside the ground hull of the reference's observations (D-054's floor rule, unchanged);
- its height above the ground is at most the plane's declared `v_max` (the zone's plane: 2.0 m);
- its e95 comes from the full joint covariance as D-054 (a).

**This is wider than the 3D hull above the ground**, so it ships only with evidence (built as `HeightRule::Footprint`, §8.2; the T-CONFCAL evidence and the ruling are D-082's). T-CONFCAL on `SYN-BSB-VENUES` must pass at zone-height nodes, with model errors injected:
- marking bias at 0.5 and 1.26 px;
- box chalk off by up to 3 in;
- lens distortion;
- nodal offset;
- a plate set up to 1 in off square.

If it fails, MB-04 records a narrower rule in DECISIONS, never a wider one. On real footage, height honesty has no truth until deployment. The checks available are the pitcher's plate's 10 in and the pad's vertical edges, plus an optional known-length pole stood on the plate for a few seconds before the game.

**Zone-top error from ground-only calibration on the CF geometry** (linearised joint covariance as D-049 and D-054, planning arithmetic, not a measurement):
- **Camera.** 340 or 380 ft from the mound, 15, 25 or 40 ft up, 10 ft off the axis, 1080p, square pixels.
- **Unknowns.** Camera position, rotation, focal, and the principal point under a 100 px prior.
- **Observations.** The plate's front edge and corners; the box lines, with the occupied box's inner half hidden; the foul lines 7 to 40 ft out; and the pitcher's plate when in frame. Each marking carries one shared image bias, plus 0.16 px per-sample noise.
- **Zone.** Top for a 6 ft 4 in batter: 53.5 % of 76 in = 40.7 in. Ranges are over the camera positions, with and without the pitcher's plate in the calibration.

| Frame width at the plate | Focal (px) | px per in at the plate | Zone-top e95, marking bias 0.5 px | ... published (x 1.5) | Zone-top e95, marking bias 1.26 px (the court's measured level, D-054 b) | ... published (x 1.5) |
|---|---|---|---|---|---|---|
| 15 ft | 50 900 to 56 200 | 10.7 | 0.28 to 0.30 in | 0.42 to 0.45 in | 0.55 to 0.64 in | 0.82 to 0.96 in |
| 20 ft | 38 200 to 42 200 | 8.0 | 0.30 to 0.39 in | 0.44 to 0.58 in | 0.50 to 0.77 in | 0.75 to 1.15 in |
| 30 ft | 25 500 to 28 100 | 5.3 | 0.37 to 0.65 in | 0.56 to 0.97 in | 0.56 to 1.03 in | 0.85 to 1.54 in |

**What the table shows.**
- The box's bottom corners are about twice as good as its top: 0.16 to 0.59 in.
- The error is set by the per-marking image bias and by the plate (sensitivity at a 20 ft framing). Dropping the plate's corners adds about 20 to 40 %. A 30 to 300 px principal-point prior or doubled per-sample noise changes it by under 3 %. Box chalk 3 to 6 in off the book adds about 5 % at 0.5 px bias and 25 to 30 % at 1.26 px.
- Registration adds little at the zone: about 0.02 to 0.08 in for 0.2 to 0.4 px of matching error at 5 to 11 px per in. Shimmer's share is measured on the sweep, not assumed (`SYN-BSB-OPCAM`).

**Against the gate.** A graphic shows only while its published e95 is at most a third of its limit (§8.4).
- **1.5 in (Caleb's Q22, replaced by revised Q22).** The zone shows only on the tightest framing (about 15 ft wide) and only if the real marking bias is near 0.5 px. It is marginal at 20 ft, and never shows at 30 ft or at the court's bias level.
- **3 in.** It shows on every framing from 15 to 30 ft at 0.5 px bias. At 1.26 px it shows on 15 ft and most 20 ft framings, and on only some 30 ft ones.

So ground-only calibration does not support 1.5 in at a normal park. **The honest limit it supports is about 3 in**, the logos' and the court's. That went to Caleb as **revised Q22**, and **he answered "3 in" on 2026-12-30** (D-078): the zone's limit is 3 in, reviewed on the deployment clips' numbers, and the data file carries it. Until that review every availability report still shows both limits, 1.5 in and 3 in. The gate's ratios are unchanged.

- **Error metric on planes.** For a graphic on a plane, the error is the 2D distance **in the plane** at every §8.2 sample point: outline every 0.1 m, interior every 0.25 m, and at least every 1/8 of the graphic's smaller side, so a 17 in box gets real samples. Maps per reference and per plane in view (`[reference.plane_e95.<plane id>]`) use node spacing `min(0.25 m, 1/8 of the plane's smaller extent)`, the largest-of-four-neighbours lookup and the 1.5 safety factor (D-054 a).
- **Verifier families.** Box chalk is scuffed within an inning. Batter's box chalk calibrates with its stated sigma and never verifies; the catcher's box neither calibrates nor verifies (RESEARCH §8.2). Built: `data/calibration/baseball.toml` (card MB-04, D-082; there the plate calibrates with its set-up tolerance as a nuisance, and the zone's plane moves with it).

### 21.5 Render (§11.2)

- **Drawing on a plane, image fill on a plane, back-face refusal:** built, §11.2 (MB-01), checked by T-PLANE. On the grazing mound slope the anisotropic filter matters as much as on a floor seen from low.
- **Over-everything graphics stay gated.** `Plane::OverAll` (the compositing layer, not to be confused with a surface plane) already ignores the matte. The zone box is `Anchor::Field` on the plate's front plane with `Plane::OverAll`: matte ignored, gate, verifier and registration (or, for a fixed pose, stillness) applied as for every field-anchored graphic. **A field-anchored graphic is never drawn as a screen graphic** to dodge the gate: a box drawn in raster coordinates would not move off the plate when the camera does.

### 21.6 Matte on planes (§10.4)

Until this is built (card MB-08) a graphic on a plane must be drawn over everything: `plane = "under_foreground"` on a plane is a load error (§9.1; MB-01 review B5).

- **Plates on planes.** The reference plate of §10.4 is captured on the graphic's surface (plane coordinates for a plane graphic), with a texel size per plane (default 5 mm; finer where the face is seen at 7 to 12 px per inch, as the backstop is). Because the camera is operated, plates are stored in plane coordinates, so a plate captured at one registered framing serves every framing that sees the region. Capture is still an explicit operator action from frames with the region unoccluded; never per-pixel updates from live frames (D-032).
- **Backstop.** Target: solid padding, not live LED panels (D-072 f). Batter, catcher, umpire, bat and ball key as foreground through the difference key plus the colour keyer per preset. **Net:** no per-strand matte. Either re-add the measured residual against the low-passed plate (`out = logo + w(live - plate)`, R1/R2 of the reflection-transfer screen, inside D-032), with the soft thresholds set so that a thin net-level residual keys as surface and is re-added while a body keys as foreground, or draw a synthetic net texture over the logo inside the venue's net-coverage polygons. MB-08 chooses with evidence (`SYN-BSB-NET`, real frames).
- **Mound.** Plate on the back-slope plane; the sensor-patch lighting correction per frame as §10.4; and because wet and dry clay drift beyond what a gain and offset carry, the operator re-captures the plate between innings (an empty-mound moment) and `MatteStats` alarms when the empty fraction drops. Cast shadows (day games) and the rosin bag are known hard cases: a shadow differs from the plate and would cut a hole that real paint would not show; the R2 ratio form (`logo x live / plate` for dark residuals) can carry it onto the logo. MB-09 decides with evidence.

### 21.7 Control (§14)

- **State presets** (generic, any sport): a show-side file **outside git** (it carries roster data) lists named sets of game-state values, each validated against the sport's state declarations when loaded. `GET /game/presets`; `POST /game/presets/{name}/apply` applies one set atomically on a frame boundary, returns the new state and revision, is idempotent and logged. For baseball a preset is one batter: an opaque label (a jersey number, no names), the standing height an operator entered from the roster, and optional top and bottom trims.
- **The zone is ordinary sport data.** Its outline is a rule graphic whose top and bottom are expressions: bottom = 27 % and top = 53.5 % of `batter_height`, plus the trims; width = the plate's 17 in. Show or hide per pitch is the existing `POST /graphics/{id}/take` and `/out` (fade length from the file); trims are sport actions through `POST /game/actions/{action}`; a height can also be set directly with `PUT /game`. The show's default is per pitch, IN then OUT; leaving the box up for the whole at-bat is still supported (Caleb, MB-05d Q3). **Control remembers each preset's trims for the session** and does not write them to the presets file (Caleb, MB-05d Q4; D-078): applying a preset again restores the trims last used with it, where the first apply takes the file's. MB-05 builds and sizes this (the design's P4). Feedback (taken, shown, and why not: not registered (the camera is reframing or off a known framing), verifier, not evidenced at this framing) is the existing graphics status and event socket. A taken zone stays taken while the gate hides it, and returns by itself when registration holds again.
- **Companion.** The API above is fixed here. Which buttons exist, their layout, labels and feedback colours come from the design lead's approved mockup (card MB-05d, design lane), as for M5-00: **docs/design/ZONE-CONTROLS.md**, approved by Caleb on 2026-12-30 (D-078). Its API proposals P1 to P11 are MB-05 inputs; until MB-05 accepts one it is not part of this API.
- **Pitch-location dot (not in v1).** If its card opens (MB-10, behind Caleb's decision and a school's written permission), the feed listener lives in the control process, maps the feed's plate-crossing point onto the plate's front plane, and shows a dot as a timed over-everything graphic on that plane. No tracer, no trajectory, no ball/strike verdict (§21.8).

### 21.8 Patent design rules for baseball (§18; Rayleigh, 2026-12-30, binding; engineering notes, not legal advice)

1. The zone box is sized **only by operator presets**: per-batter roster height x the 27 % / 53.5 % convention plus an operator trim. No tool sizes it from images of the batter, stores an image-derived per-batter zone, or measures limbs or other body dimensions from images (the US 10,076,698 family to about 2036; US 12,616,891 to about 2043). The operator-preset box is the expired US 7,341,530's teaching.
2. noTele does **no ball tracking** with its own cameras and computes or displays **no ball or strike verdict**.
3. **No pitch tracer or trajectory** drawn from radar data (US 9,855,481 to about 2030-02). A plate-location dot from a feed is a separate later card, behind Caleb's decision and a school's written permission, optional and outside the February scope.
4. The baseball keyers keep D-032's guard-rails and the reflection-transfer screen's R1 to R10: operator-captured plates, no learned per-pixel colour history, no enclosing-sphere test, no segment re-allocation, no detector- or track-level pairing, no learned or rendered lighting.

Engineering note under these rules (franky, MB-00r): registration of the operated CF camera (§21.4) is the element closest to US 8,599,317, and its design-around is written in that patent's row in §18 (static references from a pre-show calibration recording, never refined from broadcast frames, the previous frame only a search seed). MB-04 and MB-04r re-read it before they merge.

### 21.9 Crates and T-ONE-ENGINE (§16)

No new crate and no new dependency edge. Engine work: `notele-core` (planes, surface references, the outline shape, per-graphic limits, plane e95 lookup, `PoseSource::Registered`, reference framings and `CutReason::NotRegistered`, state-preset types, sport and venue schemas), `notele-render` (plane drawing and image fill, plane plates, registration beside the stillness search, §21.4), `notele-matte` (plates per surface), `notele-api` (state presets; later the feed listener). Tools: `notele-tools` (ballpark generator with operated-camera motion models, the camera-motion report, annotation and calibration on planes from recordings, eval). Every engine name is generic. `lint-sport` gains the baseball words and phrases (for example `mound`, `backstop`, `pitcher`, `batter`, `catcher`, `umpire`, `inning`, `mlb`, and the phrases "home plate" and "strike zone"; not the bare words `plate` or `pitch`, which the engine already uses in their generic sense), so T-ONE-ENGINE fails if baseball leaks into an engine crate.
