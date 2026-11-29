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

## 4. Pre-show checks

Written by M6-04. Signal and reference status, latency `L`, calibration validity per camera, gate state on a known shot, keyer preset per light.

## 5. During the show

Written by M6-04. Alarms and what each means (SPEC §17.2), operator re-seed, preset switching, what a faded line means (the system is being careful, SPEC §8).

## 6. Hardware-in-the-loop scripts

Written by M4-08, M4-09 and M4-11. `scripts/hil/ndi-loop.sh` and `scripts/hil/ndi-latency.sh` (NDI, target class), `scripts/hil/latency.sh`, `scripts/hil/soak.sh` (SDI, HIL): how to run them, how long they take, which report file to hand back.

## 7. Diagnostics

Written by M6-02. Producing the diagnostics bundle and what it contains.
