# Runbook

Owned by card P0-D (outline); filled in from Phase 1 M4 to M6 (`docs/PLAN.md`). Status: **skeleton.** Nothing below is a working procedure yet; each section names the card that writes it. Machine names, addresses and venue details never go here (AGENTS.md rule 9); they live in the machine's local configuration.

## 1. Game-day bypass

Written by M6-04, rehearsed once before the first live use, with values from T-VCORE (docs/ACCEPTANCE.md).

- 1.1 What "bypass" means for each output mode (composited: route the clean camera to the switcher input; fill and key: drop the key on the switcher). SPEC §11.4, §15 row V1.
- 1.2 Emergency clean from the Stream Deck and the API (`POST /api/v1/output/clean`), and what it does not cover (a video-core failure).
- 1.3 Signs that call for a bypass, and who decides.
- 1.4 Returning from bypass.

## 2. Install

Written by M6-03. Packages through `scripts/bootstrap.sh`, systemd units, real-time limits, model and GPU-kernel caches, version check.

## 3. Venue setup

Written by M5-04 (M2-03 tools until then). Field preset, surface and crown, camera mounts, lens profiles, keyer presets per lighting condition.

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

## 4. Pre-show checks

Written by M6-04. Signal and reference status, latency `L`, calibration validity per camera, gate state on a known shot, keyer preset per light.

## 5. During the show

Written by M6-04. Alarms and what each means (SPEC §17.2), operator re-seed, preset switching, what a faded line means (the system is being careful, SPEC §8).

## 6. Hardware-in-the-loop scripts

Written by M4-08, M4-09 and M4-11. `scripts/hil/ndi-loop.sh` and `scripts/hil/ndi-latency.sh` (NDI, target class), `scripts/hil/latency.sh`, `scripts/hil/soak.sh` (SDI, HIL): how to run them, how long they take, which report file to hand back.

## 7. Diagnostics

Written by M6-02. Producing the diagnostics bundle and what it contains.
