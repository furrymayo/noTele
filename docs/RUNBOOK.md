# Runbook

Owned by card P0-D (outline); filled in from Phase 1 M4 to M6 (`docs/PLAN.md`). Status: **skeleton.** Nothing below is a working procedure yet; each section names the card that writes it. Machine names, addresses and venue details never go here (AGENTS.md rule 9); they live in the machine's local configuration.

## 1. Game-day bypass

Written by M6-04, rehearsed once before the first live use, with values from T-VCORE (docs/ACCEPTANCE.md). The first-use version (locked camera, floor logo over NDI) is written and rehearsed by M6-06.

- 1.1 What "bypass" means for each output mode (composited: route the clean camera to the switcher input; fill and key: drop the key on the switcher). SPEC §11.4, §15 row V1.
- 1.2 Emergency clean from the Stream Deck and the API (`POST /api/v1/output/clean`), and what it does not cover (a video-core failure).
- 1.3 Signs that call for a bypass, and who decides.
- 1.4 Returning from bypass.

## 2. Install

Written by M6-03. Packages through `scripts/bootstrap.sh`, systemd units, real-time limits, model and GPU-kernel caches, version check.

## 3. Venue setup

Written by M5-04 (M2-03 tools until then). Field preset, surface and crown, camera mounts, lens profiles, keyer presets per lighting condition. For the court first use (M6-06): calibrating the locked camera and its stillness patches, capturing the floor plates, loading the graphics file.

### Annotating frames (M2-02, `notele-tools annotate`)

Ground truth for real clips (`REAL-ANN`, `REAL-GATEOFF`). No config file needed.

```sh
cargo run -p notele-tools --release -- annotate testdata/real/<clip>.mov
```

- The page opens in the browser (`--no-browser` prints the address instead; `--port` picks the port). It listens on the loopback interface only.
- Defaults: sport `ncaa` (`--sport nfl|nfhs|<file.toml>`), eight evenly spaced frames (`--frames 0,120,240`), file `testdata/real/ann/<clip>.json` (outside git; `--out` to change). Opening the same clip again resumes the file.
- Tools (keys 1–4): **Crossing** (pick marking A and B, click where their centre lines cross), **Mark centre** (pick a hash or tick, click it), **Line** (pick a line, click several points along it), **Occluder** (click the outline, Enter closes it). Snap (key S) moves each click onto the paint; the status bar says how far. If it refuses, zoom in (wheel), click on the paint itself or away from other paint, or turn snap off and place by hand. Annotate sharp frames: snapping assumes the paint is not motion-blurred.
- Backspace undoes the last thing on this frame, `[` `]` change frame, F fits the frame, right-drag or space-drag pans, Ctrl+S saves. The note box takes free text (for example why a segment must gate off).
- Check a file: `notele-tools annotate check testdata/real/ann/<clip>.json`.

### Recording a clip from an NDI source (M2-01, `notele-tools record-ndi`)

NDI® is a registered trademark of Vizrt NDI AB (<https://ndi.video/>). Real clips for testing come from an NDI sender (a camera, converter or NDI Tools) and land in the footage directory, `$NOTELE_DATA/real/`, never in git (D-029).

One-time setup on the recording machine:

- GStreamer with its NDI plugin (`gst-inspect-1.0 ndisrc` must find it). macOS: Homebrew's `gstreamer` includes it. Linux: a distro package of gst-plugins-rs's `gst-plugin-ndi` where one exists, or build it from gst-plugins-rs. Plus `scripts/bootstrap.sh` tier 2 (FFmpeg CLI, gst-libav).
- The NDI runtime, installed by you from <https://ndi.video/> (macOS: the NDI runtime or NDI Tools installer; Linux: the NDI SDK). Installing it accepts NDI's licence; read THIRD_PARTY.md, "NDI runtime and SDK", first. If `libndi` is not on the loader's path, set `NDI_RUNTIME_DIR_V6` to its directory. Never copy it into the repo.
- Network: discovery is mDNS (UDP 5353), so the recorder and the sender share a VLAN, or use a discovery server, or name the sender by address. Video comes over TCP from port 5960 up on the sender. A full-bandwidth 1080p59.94 sender is about 125 to 250 Mb/s: use wired gigabit.
- A machine that encodes ProRes 422 HQ at 1080p59.94 faster than real time (any recent Mac; the recorder refuses a clip if frames are lost, and says why).

Record:

```sh
cargo build --release -p notele-tools --features ndi
B=target/release/notele-tools
mkdir -p "$NOTELE_DATA/real"
$B record-ndi --list                       # names and addresses on the network
$B record-ndi --source 'MACHINE (SOURCE)' --out "$NOTELE_DATA/real/cam1-wide-001.mov" --seconds 60
```

- The sender must be 1920x1080 progressive at 59.94 (exactly 60000/1001). Anything else is refused at the first frame with what it is; nothing is written.
- `--source` also takes `host:port`. `--clock timestamp` if a clean sender is refused for lost or repeated frames because its own timecode does not step frame by frame. `--overwrite` replaces an existing clip.
- On success it prints the `SHA256SUMS` line and a manifest row. Add both to `testdata/real/` (MANIFEST.md says how), fill in the camera, lens, lighting and shot columns, describe the shot and never the place, then run `bash scripts/check-testdata.sh` and commit only those two files.
- The clip is 8-bit NDI widened to 10 bits (`c10 = c8 * 4`) and labelled `NDI, 8-bit`; it is evidence for the keyer, annotation and solvers on real pictures, never for a 10-bit SDI input.
- Without the plugin or the runtime: `NDI unavailable: <why>`, exit 2.

### Shooting court footage (D-030; for M2-13, M2-03, M2-15, M3-07)

What the clips are for: calibration of the lens across its zoom range (M2-03), the hardwood keyer and its floor plates (M2-15), the stillness check (M3-07), annotation and accuracy (M2-13, `REAL-ANN-BB`), and segments that must gate off (`REAL-GATEOFF-BB`). The shot list, with how long and why, is in docs/STATUS.md, "Court footage". Record as in "Recording a clip from an NDI source" above, or on the camera as ProRes 422 HQ; either way 1080p59.94, clean (no graphics, no switcher), one file per item.

Before rolling:

- **Lock the exposure.** Manual iris, shutter, gain and white balance, unchanged for the whole session; note them. Changes during a take look like lighting changes to the keyer.
- **Shutter and LED lights.** Many gym LED fixtures flicker at a multiple of the mains frequency. At 59.94 a 1/60 shutter usually hides it; if the picture pulses, try 1/120 and note which one was used. Flicker that gets into the footage shows up as false alarms in the plate key and the stillness check.
- **Lock the head** for every "locked" item: pan and tilt locks on, drag off, nobody touching it. A locked shot is the first-use condition, so a locked clip that moved is useless as evidence of stillness (it is useful as a bump, if it is labelled).
- **Extender.** Do the zoom sweeps once without and once with the extender; the extender changes the lens model, so each is calibrated separately.
- **Zoom sweeps in steps.** Go wide to tight to wide in about 6 steps each way, holding about 2 s at each step, so every step has sharp, still frames for annotation; a smooth sweep is motion-blurred.
- **Empty court first.** Record every locked shot for at least 30 s with the floor empty (lights at game level) before people walk on: those frames make the floor plates and the stillness reference.
- **Label as you go**, in the manifest row or a note: camera number, lens, extender, zoom position (wide, medium, tight), locked or moving, empty or with players, anything that happened (a bump, a light change). Never the venue's name or the teams'.

After: run `bash scripts/check-testdata.sh` with the clips present (it needs the `indoor` lighting value from M2-13; until then, keep the rows in a local note). Annotation follows in M2-13.

## 4. Pre-show checks

Written by M6-04. Signal and reference status, latency `L`, calibration validity per camera, gate state on a known shot, keyer preset per light.

## 5. During the show

Written by M6-04. Alarms and what each means (SPEC §17.2), operator re-seed, preset switching, what a faded line means (the system is being careful, SPEC §8).

## 6. Hardware-in-the-loop scripts

Written by M4-07, M4-08, M4-09 and M4-11. `scripts/hil/ndi-loop.sh` (below) and `scripts/hil/ndi-latency.sh` (NDI, target class), `scripts/hil/latency.sh`, `scripts/hil/soak.sh` (SDI, HIL): how to run them, how long they take, which report file to hand back.

### The NDI loop (M4-07, `scripts/hil/ndi-loop.sh`)

The video core receives a live NDI sender, runs at house timing and sends its output as a new NDI sender, `MACHINE (noTele loop)`; `notele-tools record-ndi` receives that output for the same span and checks frame count and order. Setup is the one under "Recording a clip from an NDI source" (GStreamer's NDI plugin, the NDI runtime you install, wired gigabit on the sender's VLAN).

```sh
bash scripts/hil/ndi-loop.sh --list                       # what discovery finds
bash scripts/hil/ndi-loop.sh --minutes 10 --source 'MACHINE (SOURCE)'
```

- Takes `--minutes` plus about a minute of build and start-up. `--source` also takes `ndi://host:port`; without it the first sender found (not our own output) is used.
- Exit 0 PASS, 1 FAIL (the report lists the failed checks), 3 NOT RUN (no runtime, no plugin, or no sender; the text says which). The PASS checks: every frame went out (`frames_out`), no wrong-format tick, no-signal ticks at most 3 s worth, the summary labels the bit depth (`8-bit source` or `10-bit source`, D-017) and says "no ancillary data over NDI", and `record-ndi` exit 0 on the output sender.
- Hand back the directory it prints (`.../ndi-loop/<run>/`: `ndi-loop.txt`, `summary.json`, `frames.csv`, `record-ndi.txt`; the clip `loop.mov` can be deleted). Results are target class on the Linux + NVIDIA machine, developer class elsewhere.
- Re-selection without a restart: while the core runs, `notele-video`'s control socket (`[control] socket`, SPEC §13.4) takes `LIST_SOURCES` and `SELECT_SOURCE <name or ndi://host:port>`; the operator path for that is M5-10 / M5-01. During the switch the output is black at the same timing (`NoSignal`), then the new sender's picture.
- A sender that is not 1080p59.94 progressive shows as `WrongFormat` in the status and the run notes (`ndi last format refused: ...`), the output is black at house timing, nothing crashes; it recovers when the sender's format returns or another sender is selected.

## 7. Diagnostics

Written by M6-02. Producing the diagnostics bundle and what it contains.
