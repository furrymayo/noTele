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

### First-use host setup (Ubuntu 26.04) (D-056, D-057)

The first-use workstation runs Ubuntu 26.04 LTS on its GA kernel (D-056). This section takes a fresh install to a built, checked engine. **Root steps are Caleb's**: one command per block, nothing interactive except where it says so. Everything else runs as the unprivileged service account, which needs no sudo. The account must be in the `video` and `render` groups. The machine's name, addresses and accounts never go in this file (AGENTS.md rule 9).

What has been proven where is in docs/STATUS.md, "First-use workstation and Ubuntu 26.04". In short: the package set and both plugin builds were proven in a clean `ubuntu:26.04` container. The render and engine real-time tests ran on the machine's GPU. Loading the AJA driver, the card's firmware, and any SDI or live NDI measurement are bench steps.

#### 2.1 NVIDIA driver (Caleb, root)

The open kernel driver, version 570 or later. The RTX 4000 (Turing) is supported by the open module.

List the packaged drivers (the `-open` ones are the open kernel module):
```sh
ubuntu-drivers list
```
Install the newest `-open` one from that list:
```sh
sudo apt-get install -y nvidia-driver-620-open
```
**Secure Boot.** Check its state:
```sh
mokutil --sb-state
```
If it is enabled, DKMS signs the NVIDIA and AJA modules with the machine's key (MOK). Enrolling the key is a one-time step: Ubuntu asks for a password during the driver install, and at the next boot MokManager asks for it again under "Enroll MOK". A module that is not enrolled does not load (`nvidia-smi` then fails). With Secure Boot off, nothing is needed.

Reboot, then check (as any user):
```sh
nvidia-smi --query-gpu=name,driver_version,compute_cap,memory.total --format=csv
```
Expect `Quadro RTX 4000, 620.xx, 7.5, 8192 MiB`.

#### 2.2 SSH, time, and no automatic updates (Caleb, root)

SSH (on 26.04 it is socket-activated):
```sh
sudo apt-get install -y openssh-server
```
```sh
sudo systemctl enable --now ssh.socket
```
Time: 26.04 ships chrony. Check that it is synchronised (expect `Leap status : Normal` and a system time offset well under 1 ms):
```sh
chronyc tracking
```
If chrony is missing: `sudo apt-get install -y chrony`.

**Automatic updates off.** The show machine changes only when someone decides to change it (D-056 (b)). Disabling `unattended-upgrades.service` is not enough: that unit is only the shutdown hook. The daily upgrade runs from `apt-daily-upgrade.timer`.
```sh
sudo systemctl disable --now apt-daily-upgrade.timer
```
```sh
sudo sed -i 's/Unattended-Upgrade "1"/Unattended-Upgrade "0"/' /etc/apt/apt.conf.d/20auto-upgrades
```
Check (expect `disabled` and `APT::Periodic::Unattended-Upgrade "0";`):
```sh
systemctl is-enabled apt-daily-upgrade.timer; apt-config dump APT::Periodic::Unattended-Upgrade
```

#### 2.3 Packages (Caleb, root)

`scripts/bootstrap.sh --print ubuntu --host` prints exactly these (D-056 (d)). Tier 1 and tier 2 are listed with their reasons in `bootstrap.sh --list`. The extra build tools are for the AJA path: cmake builds libajantv2, meson and ninja-build build GStreamer's `aja` plugin, and dkms with the running kernel's headers builds the driver. `--no-upgrade` means nothing already installed is upgraded just because it is named. Some `-dev` packages still pull newer libraries they depend on (on the first-use workstation: systemd/udev, Mesa and libdrm point releases). The held kernel and NVIDIA packages are never touched: if apt would have to change one, it stops with an error.
```sh
sudo apt-get update
```
```sh
sudo DEBIAN_FRONTEND=noninteractive apt-get install -y --no-upgrade git curl jq build-essential pkg-config clang mesa-vulkan-drivers libvulkan1 libvulkan-dev vulkan-tools libgstreamer1.0-dev libgstreamer-plugins-base1.0-dev gstreamer1.0-plugins-good gstreamer1.0-libav gstreamer1.0-tools gstreamer1.0-plugins-bad libssl-dev ffmpeg cmake meson ninja-build dkms linux-headers-$(uname -r)
```

#### 2.4 Hold the versions (Caleb, root)

After 2.1 to 2.3, hold the kernel, the NVIDIA driver and GStreamer. The HWE metapackages are held so the machine stays on the GA kernel: the AJA driver release breaks on kernel 7.2 (D-057 (e)). GStreamer is held because the NDI and AJA plugins are built against its exact version.
```sh
sudo apt-mark hold linux-generic-hwe-26.04 linux-image-generic-hwe-26.04 linux-headers-generic-hwe-26.04 nvidia-driver-620-open libnvidia-gl-620
```
```sh
sudo apt-mark hold libgstreamer1.0-0 libgstreamer1.0-dev gstreamer1.0-plugins-base libgstreamer-plugins-base1.0-0 libgstreamer-plugins-base1.0-dev gstreamer1.0-plugins-good gstreamer1.0-plugins-bad libgstreamer-plugins-bad1.0-0 gstreamer1.0-libav gstreamer1.0-tools
```
Check:
```sh
apt-mark showhold
```
To change a held version later: unhold, upgrade, rebuild the NDI and AJA plugins (2.7, 2.8), re-run the smoke test (2.9), hold again. That is planned maintenance, never a game-day step.

#### 2.5 NDI runtime (Caleb, as the service account)

NDI's runtime is proprietary. Installing it means accepting NDI's licence, which is Caleb's to do. It is never copied into the repo or redistributed. It goes in the service account's home, with no root.
```sh
curl -fLO https://downloads.ndi.tv/SDK/NDI_SDK_Linux/Install_NDI_SDK_v6_Linux.tar.gz
```
```sh
tar xzf Install_NDI_SDK_v6_Linux.tar.gz
```
Interactive: it shows the licence and asks you to accept it.
```sh
sh Install_NDI_SDK_v6_Linux.sh
```
```sh
mkdir -p ~/ndi && cp -a "NDI SDK for Linux/lib/x86_64-linux-gnu/." ~/ndi/
```
```sh
echo 'export NDI_RUNTIME_DIR_V6="$HOME/ndi"' >> ~/.profile
```
Log in again (or `. ~/.profile`), then check that nothing is missing (expect no `not found` lines):
```sh
ldd ~/ndi/libndi.so.6 | grep 'not found'
```
Discovery needs `avahi-daemon` running (`systemctl is-active avahi-daemon`), which a desktop install has. A systemd unit does not read `~/.profile`: the engine's units (M6-03) set `NDI_RUNTIME_DIR_V6` themselves.

A shell that has not read `~/.profile` since the line was added has no `NDI_RUNTIME_DIR_V6`. That includes every terminal window of a desktop session that started before it: they keep the session's old environment until you log out and back in. On the first-use workstation the operator's terminal was such a window (card t_6b752483). Check from the shell you will work in (expect the `ndi` directory):
```sh
echo "$NDI_RUNTIME_DIR_V6"
```
`scripts/hil/first-use-dryrun.sh` sets it itself when it is unset and `~/ndi` holds the runtime (§6).

#### 2.6 Rust and the engine (service account, no root)

```sh
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y --default-toolchain none
```
rustup puts `cargo` in `~/.cargo/bin` and puts that directory on PATH only through `~/.cargo/env`, so every shell of the account must read that file: logins (SSH, the desktop session, `bash -l`) read `~/.profile`, terminal windows read `~/.bashrc`. The installer normally adds the line to both, but check: on the first-use workstation neither had it, and the operator's shell had no cargo (card t_6b752483). Add it where it is missing (each command adds it only once):
```sh
grep -qxF '. "$HOME/.cargo/env"' ~/.profile || echo '. "$HOME/.cargo/env"' >> ~/.profile
```
```sh
grep -qxF '. "$HOME/.cargo/env"' ~/.bashrc || echo '. "$HOME/.cargo/env"' >> ~/.bashrc
```
Check from clean shells that inherit nothing from the one you installed from (that one already has cargo, and a child of it would inherit its PATH and pass whatever the profile says). Each must print a path ending in `.cargo/bin/cargo`; the second starts a terminal window's kind of shell and may also print a note about job control:
```sh
env -i HOME="$HOME" bash -lc 'command -v cargo'
```
```sh
env -i HOME="$HOME" bash -ic 'command -v cargo'
```
As with `NDI_RUNTIME_DIR_V6` (2.5), terminal windows of a desktop session that started before the line was added keep the old PATH until you log out and back in. In the shell you are in now:
```sh
. ~/.cargo/env
```
```sh
git clone https://github.com/furrymayo/noTele.git && cd noTele
```
The repo's `rust-toolchain.toml` installs the pinned compiler on first use. The build goes to one target directory outside the clone:
```sh
export CARGO_TARGET_DIR="$HOME/.cache/notele-target"
```
```sh
cargo build --workspace --release
```
```sh
bash scripts/bootstrap.sh --check
```

#### 2.7 GStreamer's NDI plugin (service account, no root)

Ubuntu ships no NDI plugin. `scripts/build-gst-ndi.sh` builds `gst-plugin-ndi` from gst-plugins-rs at a pinned tag and commit (the release that matches GStreamer 1.28.2). It installs `libgstndi.so` to `~/.local/share/gstreamer-1.0/plugins`, which GStreamer scans without any environment variable. The first build takes a few minutes.
```sh
bash scripts/build-gst-ndi.sh
```
Check: the elements resolve and the runtime is found (exit 0; exit 3 means no runtime, see 2.5):
```sh
bash scripts/build-gst-ndi.sh --check
```

#### 2.8 AJA Corvid 88 driver and GStreamer's aja plugin

The SDI card (D-057). There are three parts: the SDK and plugin (service account), the kernel driver (Caleb, root), and a firmware and version check (service account).

**Kernel pin.** The driver release `ntv2_18_0_0` builds on the GA kernel 7.0, but not on kernel 7.2 or later (it still calls `strncpy`). Keep the HWE metapackages held (2.4). Before any kernel upgrade, rebuild the driver from a libajantv2 commit that has the fix, and record it in DECISIONS.

SDK, plugin and AJA's `supportlog` tool, built from the pinned sources (libajantv2 `ntv2_18_0_0`, gst-plugins-bad 1.28.2). The plugin is installed to the same per-user plugin directory:
```sh
bash scripts/build-gst-aja.sh
```
The driver: AJA's DKMS package from the same release. Download it as the service account:
```sh
mkdir -p ~/.cache/notele-src/aja && cd ~/.cache/notele-src/aja && curl -fLO https://github.com/aja-video/libajantv2/releases/download/ntv2_18_0_0/ajantv2-dkms_18.0.0-2232-99b4289f0_all.deb
```
Check its checksum (expect `76a4d1f121c8327b5485c8e941a53b27b941538734472c2096bb09bbc4295a66`):
```sh
sha256sum ~/.cache/notele-src/aja/ajantv2-dkms_18.0.0-2232-99b4289f0_all.deb
```
Install it (Caleb, root). DKMS builds `ajantv2` for the running kernel, the package adds it to `/etc/modules-load.d/` and loads it. With Secure Boot on, DKMS signs it with the MOK (2.1). apt may print a note that it could not read the file as user `_apt`; that note is harmless.
```sh
sudo apt-get install -y ~/.cache/notele-src/aja/ajantv2-dkms_18.0.0-2232-99b4289f0_all.deb
```
Check the driver (expect `ajantv2/18.0.0 ... installed`, the module loaded, and a device node `/dev/ajantv20`, readable and writable by every user):
```sh
dkms status ajantv2
```
```sh
lsmod | grep ajantv2; ls -l /dev/ajantv2*
```
Only `ajantv2` is loaded. `ajardma` (GPU RDMA) is built by the package but not used, and it is not loaded.

**Firmware and version check (service account).** `build-gst-aja.sh` prints where `supportlog` is. Its report names each card the driver sees, the SDK and driver versions (expect 18.0.0), the firmware (bitfile) date, and the format each SDI input detects. `-s` is required: without it `supportlog` prints nothing and writes its report to a file in the current directory whose name contains the card's serial number. Hand the report back with the bench report, never commit it.
```sh
~/.cache/notele-src/aja/libajantv2-build/tools/supportlog/supportlog -s > ~/aja-supportlog.txt
```
```sh
grep -i -E '^(NTV2 SDK Version|Driver Version|Device:|Video Bitfile|PCI FPGA Version|Input [0-9] (Geometry|Frame Rate)|Reference Source)' ~/aja-supportlog.txt
```
On the first-use workstation (2026-12-21) that showed SDK 18.0.0, driver 18.0.0 (build 184), `Corvid88`, bitfile `corvid_88.bit` of 2019-05-17, PCI FPGA version 36, and 1080p59.94 detected on SDI inputs 1 and 2.
```sh
bash scripts/build-gst-aja.sh --check
```
Not proven anywhere yet: output on the card, reference lock, T-LAT, fill and key alignment, and any input through the engine. Those are M4-09 and M4-10 on the bench.

#### 2.8a Clocks before timing runs (Caleb, root; runtime only for now)

The installed defaults (CPU governor `schedutil` with intel_pstate passive, GPU idling at P8) starve the render stage: on the first-use workstation the render dropped to its degraded state about once a second. With the two commands below it did not drop at all in the same 30 s run (docs/STATUS.md, first-use workstation), but that run drew no graphic (the gate refused on its sim input). **With a logo actually drawn, on the live NDI loop at these clocks, the render was still degraded on about half of all frames** (docs/STATUS.md), so these settings are needed but are not the cure. **The cure is the GPU memory clock** (docs/STATUS.md, section "Timing retest: the GPU memory clock"): with it at 6500 MHz the same runs were degraded on 0–1.7 % of frames, and at 810 MHz on 51–58 %. No setting that holds it there has been found yet (below). Both commands are runtime settings: a reboot undoes them, so run them after every boot until a persistent form is chosen and tested.
```sh
echo performance | sudo tee /sys/devices/system/cpu/cpufreq/policy*/scaling_governor
```
```sh
sudo nvidia-smi -lgc 1500,2100
```
`-lgc` locks the GPU core clock only; the memory clock still follows load, and on the engine's load the driver keeps it at P5, 810 MHz, after the first few seconds. On this GPU (Quadro RTX 4000, driver 620) it cannot be locked: `nvidia-smi -lmc` is refused as not supported, application clocks (`-ac`) are deprecated, and persistence mode (`nvidia-smi -pm 1`) was measured not to hold it (docs/STATUS.md). Do not add any of those as a step. Instead the host uses the GPU keep-alive and the clock gate below (no root needed). Read `nvidia-smi --query-gpu=pstate,clocks.gr,clocks.mem --format=csv` right before and after any timed run, sample it during the run (`-lms 500`), and report it with the numbers: a run at 810 MHz and a run at 6500 MHz are different results. Note for persistence mode: Ubuntu's `nvidia-persistenced` unit is started by the driver's udev rule with `--no-persistence-mode`, so `-pm 1` lasts only until the next reboot. To undo without a reboot:
```sh
echo schedutil | sudo tee /sys/devices/system/cpu/cpufreq/policy*/scaling_governor
```
```sh
sudo nvidia-smi -rgc
```

**GPU memory clock: keep-alive and gate (service account, no root; D-058).** The engine cannot raise the memory clock itself (docs/STATUS.md, "GPU memory clock: the latch"), so on this host:

1. Start the keep-alive before the engine and leave it running for the whole show. It keeps one tiny NVENC encode session open (256x144 black, 1 frame per second, thrown away); the driver holds P0 while any encode session is open. It needs `ffmpeg` with `h264_nvenc` (Ubuntu's `ffmpeg` has it); `--check` says whether this host can run it.
   ```sh
   bash scripts/hil/gpu-keepalive.sh --check
   ```
   ```sh
   nohup bash scripts/hil/gpu-keepalive.sh > ~/gpu-keepalive.log 2>&1 &
   ```
   Stop it with `kill` on the pid it prints; the clock falls back to 810 MHz within about 1.5 s. Until M6-03 ships the units, it is a manual step like the clocks above. What it costs is in docs/STATUS.md (about 18 W more at idle, no measured effect on the output's timing).
2. Give the control process its `[gpu]` table (docs/control/COMPANION.md §2): with it, `notele-control` reads the clock every 2 s, raises the red alarm `gpu_slow` below `min_mem_clock_mhz` and refuses TAKE (409 `gpu_slow`) until it clears, and `--check` prints the clock it reads. After the render starts or reconnects, TAKE is also refused (409 `gpu_settling`) until the clock has held at or above the threshold for `settle_ms` (10 s here): for the first seconds the driver runs the clock fast whatever it will do next, so an early reading proves nothing. Wait for `gpu_take_block` in `/health` to read `null`.
3. Before going live, the gate (exit 0 PASS, 4 REFUSED with the clock named, 5 INCONCLUSIVE: the clock could not be read, do not go live; 3 NOT RUN: the config has no `[gpu]` watch). It watches for `settle_ms` (10 s here), longer than the driver's start-up P0, so it can run as soon as the engine is up:
   ```sh
   bash scripts/hil/gpu-preflight.sh --config /path/to/control.toml
   ```
   `scripts/hil/ndi-loop.sh --gpu-gate /path/to/control.toml` runs the same gate first and refuses its run (exit 4) on a slow or unreadable clock.

The threshold lives in the control config, not in code: `min_mem_clock_mhz = 6000` on this host, because its memory clock has only the steps 405, 810, 5001 and 6501 MHz and the render meets its deadlines only at the top one. Another GPU needs its own number, measured the same way (STATUS has the method).

#### 2.9 Smoke test (service account)

This checks the machine and the build, not the show. Every result is labelled as coming from the first-use workstation and is developer evidence until the card that owns the test says otherwise (docs/STATUS.md).

1. The GPU Vulkan picks. Expect `Quadro RTX 4000` with `PHYSICAL_DEVICE_TYPE_DISCRETE_GPU` and `driverName = NVIDIA`, alongside lavapipe (`llvmpipe`, CPU):
   ```sh
   vulkaninfo --summary
   ```
2. The workspace gate, as CI runs it (lavapipe only, so the results match CI):
   ```sh
   bash scripts/ci-local.sh --require-swrast --require-ffmpeg
   ```
3. The render tests on the real GPU (outside `ci-local.sh`, which hides it). The tests print the adapter they used, which must be the RTX 4000:
   ```sh
   cargo test --release -p notele-render --features process -- --include-ignored
   ```
4. The NDI loop. First its selftest, which needs no runtime or sender (exit 0):
   ```sh
   bash scripts/hil/ndi-loop-selftest.sh
   ```
   Then, with a sender on the network: discovery, then a 2-minute loop (exit 0 PASS, 3 NOT RUN names what is missing; §6 "The NDI loop"):
   ```sh
   bash scripts/hil/ndi-loop.sh --list
   ```
   ```sh
   bash scripts/hil/ndi-loop.sh --minutes 2 --source 'MACHINE (SOURCE)'
   ```
   On the first-use workstation (2026-12-21) every engine check passed but the verdict was FAIL twice, because `record-ndi` refused the output with "1 frame lost" early in the recording; that is not diagnosed yet (docs/STATUS.md). Read the per-check lines, not only the verdict.
5. The offline compositor on a synthetic court clip, on the real GPU (M2-05). First the reduced synthetic court suite (about 40 s, 225 MB), then one clip through the compositor (it needs the host set's GStreamer to write the `.mov`):
   ```sh
   "$CARGO_TARGET_DIR"/release/notele-tools synth suite SYN-BB --set ci --out ~/notele-data/synth/SYN-BB-ci
   ```
   ```sh
   "$CARGO_TARGET_DIR"/release/notele-tools composite "$(ls -d ~/notele-data/synth/SYN-BB-ci/SYN-BB-OCCL/*/ | head -1)" --out ~/notele-data/smoke-composite.mov --contact-sheet ~/notele-data/smoke-composite.ppm
   ```

What a pass here does not mean: nothing has been on air. The keyer (M2-15) and the supervisor (M4-05) are not merged. On Caleb's court footage the gate correctly shows nothing (D-054).

## 3. Venue setup

Written by M5-04 (M2-03 tools until then). Field preset, surface and crown, camera mounts, lens profiles, keyer presets per lighting condition. For the court first use (M6-06): calibrating the locked camera and its stillness patches, capturing the floor plates, loading the graphics file.

### Annotating frames (M2-02, `notele-tools annotate`)

Ground truth for real clips (`REAL-ANN`, `REAL-GATEOFF`). No config file needed.

```sh
cargo run -p notele-tools --release -- annotate testdata/real/<clip>.mov --sport bb-ncaa
```

- The page opens in the browser (`--no-browser` prints the address instead; `--port` picks the port). It listens on the loopback interface only.
- `--sport` is required for a video file (a court preset `bb-ncaa`, `bb-nfhs`, `bb-nba`; the football presets `ncaa`, `nfl`, `nfhs`; or a `.toml`); a `synth` clip directory defaults to its own preset. `--param <name>=<value>` overrides a preset value as `synth --param` does. Default frames: eight evenly spaced ones (`--frames 0,120,240-300:30`, zero-based decoded frames of the file, not timecode). Default file: `ann/<clip>.json` beside the clip (outside git; `--out` to change). `--split tuning|held-out` sets the file's half of the footage once (ACCEPTANCE §10.1).
- Opening the same clip again resumes the file only if the clip's bytes (SHA-256), the preset, the parameters and the field geometry all match what the file recorded (D-043); otherwise it says what differs and stops. A video file the engine would refuse (interlaced, not 59.94, full range, HDR, a camera file not yet ingested) is refused here with the same reasons; an untagged clip opens with the BT.709 assumption printed and shown on the page.
- Tools (keys 1–5): **Crossing** (pick marking A and B, click where their centre lines cross; where an arc meets a line or another arc twice, pick which crossing on the field map first), **Mark centre** (pick a hash or tick, click it; not on arcs), **Line** (pick a line or an arc, click several points along it), **Occluder** (click the outline, Enter closes it), **Reflection** (the same, for strong floor reflections; never draw a reflection as an occluder). Per frame, set **Shot** to `locked` or `moving`. Snap (key S) moves each click onto the paint, lighter or darker than the floor; the status bar says how far. If it refuses, zoom in (wheel), click on the paint itself or away from other paint, or turn snap off and place by hand. Annotate sharp frames: snapping assumes the paint is not motion-blurred.
- Courts: arcs meet their straights tangentially (the three-point and restricted-area straights at their arcs, the free-throw circle at the lane lines). Those junctions are not crossings and are never offered; do not put line points within a few pixels of one, where the paint runs on without a break and a point may land on the other marking.
- Backspace undoes the last thing on this frame, `[` `]` change frame, F fits the frame, right-drag or space-drag pans, Ctrl+S saves. The note box takes free text (for example why a segment must gate off).
- Check a file: `notele-tools annotate check ann/<clip>.json --clip <clip>.mov --require-split` (the clip's identity, the preset, every point's marking and feature, the split).

### Calibrating a venue camera (M2-03)

Keep clips, annotations, venue files and lens files outside git. Fix tuning and held-out splits before fitting; annotate the same resolved sport/preset/parameters on every file. Capture sharp held steps spanning at least 1.5x zoom, with and without the extender, and enough distinct paint visible at each step. A usable frame needs at least eight scalar residuals from three labels (a known field point supplies two residuals; a line/arc sample supplies one). Every optic needs at least three usable sweep frames, not merely three frames listed in a plan. Tight views with too little visible court are not calibration evidence.

Create `DIR/calibration.toml` (complete schema: SPEC §9.2 / D-047). Example for one optic and a locked wide shot; add a second `[[optic]]` and its sweep files for an extender, plus the other locked shots:

```toml
format = "notele-calibration-plan"
schema_version = 1
camera = "cam1"
approx_centre = [0.0, -15.0, 7.0]

[[optic]]
id = "lens1"
extender_factor = 1.0

[[file]]
annotations = "sweep-tuning.json"
role = "sweep"
optic = "lens1"

[[file]]
annotations = "sweep-held-out.json"
role = "sweep"
optic = "lens1"

[[file]]
annotations = "wide-tuning.json"
role = "locked"
optic = "lens1"
shot = "wide"

[[file]]
annotations = "wide-held-out.json"
role = "locked"
optic = "lens1"
shot = "wide"
```

`approx_centre` is the operator's rough rotation centre, metres in SPEC §4's field frame, not a truth camera. The plan names annotation files, roles and optics; each annotation file supplies its pre-fixed split. Schema 1 permits `shot` only on locked files; sweep groups are named by optic id. Every sweep file of one optic must have the same `clip.sha256`: tuning and held-out files from one clip are valid, but a second clip is refused before solving because it could describe a different locked head. Optional named sweeps need a schema decision, not an ignored TOML key.

**No usable sweep (D-052).** If the sweep cannot give three usable steps (`no usable zoom range`), give each locked shot its own optic with `fixed_focal = true` and no sweep file (one shot per such optic, same `extender_factor` on all of them). Each shot is then calibrated at its own focal with a one-sample lens file; there is no lens profile, so the zoom must stay where each shot was calibrated (1 % either way) and moving files on these optics are evaluable only at that zoom. The fixed poses' covariance then also carries the unidentified principal point and nodal offset, which can be large enough that the gate never shows (STATUS M2-03 real). When planning a shoot at a new venue, shoot a head-locked sweep onto paint so this mode is not needed (the first venue's delivery is final and runs in this mode, D-053).

Annotation filenames and optic ids must be safe names. Calibration resolves each annotation's `clip.path` relative to DIR (absolute paths also work). The annotator records paths relative to its dataset root: when those roots differ, use a relocated copy with paths rebased to DIR; never relabel coordinates or change splits. The developer proof script makes that copy automatically, preserving the original `ann` directory.

```sh
cargo build --release -p notele-tools
B=target/release/notele-tools
$B calibrate venue --sport data/sports/basketball.toml --preset ncaa \
  --annotations "$NOTELE_DATA/real/ann" --out "$NOTELE_DATA/venues/court1.toml"
$B eval acc-real --hand --venue "$NOTELE_DATA/venues/court1.toml" \
  --annotations "$NOTELE_DATA/real/ann"
# Synthetic directories only; never a real-footage acceptance command:
$B calibrate compare --venue "$NOTELE_DATA/venues/court1.toml" \
  --annotations "$NOTELE_DATA/real/ann"
```

Use the same `--param name=value` overrides as annotation. The venue records the sport file exactly as supplied; run consumers where that path resolves. `--revision N` overrides the default revision increment. `--verify-contrast CODES` overrides the provisional 20-code verifier setting; markings below twice it are flagged not verifiable. Lens files go in `lenses/` beside the venue and are bound by SHA-256; keep them with the venue.

Read the whole report, not just its exit status: per-frame RMS/residual counts/drops, per-step distortion and standard errors, principal point and mount errors, crown `h +/- se` and the significance/5 mm decision, fixed poses with covariance, stillness reference counts, contrast and notes. Fewer than eight stillness crops is not a successful stillness configuration: the live gate will cut (SPEC §7.6; M3-07 validates real behaviour). A locked shot uses its calibrated pose on held-out frames with no re-solve. Moving/sweep frames are hand-solved individually with mount/lens/surface fixed; their RMS is grouped by focal position (+/-5%). Synthetic truth additionally gives 0.25 m reprojection and 2D field-inch errors, explicitly labelled `T-ACC-REAL (synthetic)`, never court acceptance.

A refusal exits 1 and explains the missing identity, changed clip/lens bytes, sparse observations, zoom range or numerical failure; usage errors exit 2. Do not loosen a gate or feed held-out points into tuning. Improve the tuning evidence, capture a sweep that actually shows enough court, or correct the named binding. What the synthetic proof taught about capture: zoom the sweep onto paint (a free-throw circle or the lane), not bare floor; take the sweep past the tightest shot you will use, because a sweep step with fewer than eight snapped residuals from three markings is skipped and the lens profile then ends 1 % past the last usable step (a locked or tracked focal outside that is refused; the 1 % lets a shot at the zoom's mechanical stop calibrate, D-049); annotate tight steps densely, with arcs and the lane. STATUS M2-03 has the results. Real-footage acceptance on the first court delivery is in STATUS "M2-03 on the first court delivery" (D-052); that delivery is final (D-053), so for that venue there is no recapture: what it cannot show is listed in STATUS "The first court delivery is final for first use". The capture advice here is for other venues.

### Synthetic calibration proof (developer evidence)

Run `bash scripts/calib-synth-proof.sh "$NOTELE_DATA/synthetic/m2-03-proof" all` after building the release tools. It covers both court presets, sweep/extender inputs, and locked wide, medium, tight and `stop` shots; `stop` is exactly at the sweep's mechanical wide stop (1800 px, D-049). Existing clips and annotations are reused, but plans and relocated working copies are regenerated. Four refusals per preset (eight total) check single-step, short-zoom, three-points and two-sweep-clips input; the last reclassifies the pan tuning file as a sweep on the first optic and requires the different-clips reason. Both `all` and `calibrate` attempt both presets before returning the accumulated failure flag. In `all`, a failed render or annotation stage skips that preset's dependent stages, not the second preset. The final `done (...), failure flag N` line and exit status must both indicate success; this proof never establishes real-footage acceptance.

### Large synthetic suites and disk space (developer evidence)

The full court suite writes about 29 GB (`synth suite SYN-BB`, STATUS M2-14) and its plate set about 8 GB. On a shared host that has a disk-space guard, build the release tools first, then run the generator under the guard rather than under `cargo run`, so the guard watches the render and not the compile:

```sh
cargo build --release -p notele-tools
<disk guard> -- target/release/notele-tools synth suite SYN-BB --out "$NOTELE_DATA/synth/SYN-BB"
```

When the guard refuses to start or stops the render (on the shared Mac, exit 75 and 74), that is an infrastructure result, never a suite FAIL.

How the latest attempt ended is told by the guard's exit status (and its status file, if you gave it one), not by what is in the folder. A `MANIFEST.json` there is not proof that the latest render finished. The generator writes the manifest last, but it does not remove an earlier one when it starts. A render stopped in a fresh folder leaves no manifest. A render stopped while rendering again into a folder that already holds a finished suite leaves the earlier `MANIFEST.json` in place, unchanged, beside a mix of earlier and partly rewritten files. Count a suite as complete only when the latest attempt exited 0 and `notele-tools synth verify <folder>/MANIFEST.json` then passes. A fresh output folder for each attempt (for example with the date in its name) keeps this unambiguous.

The guard never deletes anything: a stopped attempt's partial files stay where they are, and an earlier manifest stays too. Freeing space is a separate, deliberate step under the host's disk rules; this runbook sets no deletion policy. Keep one copy of each full suite, under `$NOTELE_DATA`. A suite is rendered from the seeds and recipes in its manifest, and `synth verify --regenerate` checks that a clip renders again byte-identical.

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

General guidance for any venue. The first venue's delivery (2026-12-16) is final and is not reshot (D-053); nothing here is an outstanding ask for it.

What the clips are for: calibration of the lens across its zoom range (M2-03), the hardwood keyer and its floor plates (M2-15), the stillness check (M3-07), annotation and accuracy (M2-13, `REAL-ANN-BB`), and segments that must gate off (`REAL-GATEOFF-BB`). The shot list, with how long and why, is in docs/STATUS.md, "Court footage". Record as in "Recording a clip from an NDI source" above, or on the camera as ProRes 422 HQ; either way 1080p59.94, clean (no graphics, no switcher), one file per item.

Before rolling:

- **Lock the exposure.** Manual iris, shutter, gain and white balance, unchanged for the whole session; note them. Changes during a take look like lighting changes to the keyer.
- **Shutter and LED lights.** Many gym LED fixtures flicker at a multiple of the mains frequency. At 59.94 a 1/60 shutter usually hides it; if the picture pulses, try 1/120 and note which one was used. Flicker that gets into the footage shows up as false alarms in the plate key and the stillness check.
- **Lock the head** for every "locked" item: pan and tilt locks on, drag off, nobody touching it. A locked shot is the first-use condition, so a locked clip that moved is useless as evidence of stillness (it is useful as a bump, if it is labelled).
- **Extender.** Do the zoom sweeps once without and once with the extender; the extender changes the lens model, so each is calibrated separately.
- **What comes off the recorder.** Deliver the files the camera or recorder wrote: ProRes 422 HQ if the camera offers it, else H.264/HEVC at the highest rate it records. Any bit rate is accepted (D-051: typical school recordings at about 30 Mb/s are supported input); `ingest check` measures the rate, records it in the manifest, and prints a note under 20 Mb/s. A higher rate gives cleaner paint edges and mattes, so prefer the original over an export when both exist (the first court delivery, 2026-12-16, was a 30 Mb/s export from the record server). Never re-encode a file to change its rate: that does not bring back what the first encode dropped.
- **Zoom sweeps in steps.** Go wide to tight to wide in about 6 steps each way, holding about 2 s at each step, so every step has sharp, still frames for annotation; a smooth sweep is motion-blurred.
- **During a sweep the head stays locked; only the zoom moves.** Calibration fits one head attitude per sweep file (M2-03, D-047), so a sweep where the head was re-aimed between holds cannot calibrate the lens. Quick check: every return to the wide end shows exactly the same framing. Calibration uses one sweep file per optic, so record both passes (wide to tight to wide, twice) in one file, aimed at paint.
- **Empty court first.** Record every locked shot for at least 30 s with the floor empty (lights at game level) before people walk on: those frames make the floor plates and the stillness reference.
- **Label as you go**, in the manifest row or a note: camera number, lens, extender, zoom position (wide, medium, tight), locked or moving, empty or with players, anything that happened (a bump, a light change). Never the venue's name or the teams'.

After: camera files come in through `ingest` and are checked and annotated as in "Footage day" below.

### Shooting baseball footage (D-072; for MB-04, MB-04r, MB-05, MB-06, MB-08, MB-09)

The milestone is approved (Caleb, 2026-12-30). Until the CF camera is deployed (about the start of February 2027), there is no real baseball footage (Caleb, Q24), and every baseball result is synthetic. Everything in "Shooting court footage" above applies (exposure locked, files as the camera wrote them, any bit rate, labels without venue or team names). Below is what differs at a ballpark. **No tape-measure survey is needed at any venue** (Caleb, Q25): calibration comes from these recordings and the rule-book geometry (docs/SPEC.md §21.4).

- **The CF pitch camera is the one that matters.** v1 uses the operated CF camera for the zone box and both logos (D-072 h, k).
  - Record it clean, from its game position, operated as in a real game, for at least two full innings.
  - Note the lens and whether an extender was used.
  - The camera operator works normally. Nothing has to be locked.
- **Pre-game, the reference framings (about 5 minutes, fresh chalk, nobody on the field if possible).**
  - Have the operator go through the framings used in the game: the pitch shot for a right-handed and for a left-handed batter, at each zoom normally used, holding each for 20 to 30 s.
  - Then sweep slowly once across the infield at the widest pitch zoom.
  - These frames calibrate the venue's reference framings and make the plates for the pad and the mound.
  - If possible, record another 30 s at the pitch framings between innings after the infield is dragged (for the mound plate's re-capture and the lighting-drift measurement; the references are made from the pre-game part).
- **Day and night.** A day game shows the hard sun shadows and heat shimmer; a night game the light-tower lighting. Record both if the schedule allows, and label which.
- **Late in the game as well as early.** The references come from the pre-game recording and are never updated during the show, so the light's drift over a game matters (sun shadows moving across the pad and grass, dusk and the towers coming on, clouds). Keep the two innings spread out (one early, one late), or record 30 s of the pitch framings every few innings, and keep recording through dusk if the game crosses it.
- **What to note (no measuring needed).**
  - Whether the pad behind the plate is solid padding (not LED panels), and its colour.
  - Whether a net hangs in front of it, and roughly where.
  - Anything unusual about the plate area: an off-colour plate, a painted logo on the dirt.
- **Optional extras, only if someone has them to hand.** None is required, and each just tightens the calibration, with its own uncertainty:
  - a plate-to-pad distance from the venue's drawings;
  - an inclinometer reading on a straightedge laid down the back of the mound;
  - a pole of known length stood on the plate for a few seconds in the pre-game recording.
- **Not needed for v1:** the high-home camera (batter's eye is a later card), a lens zoom-sweep calibration (each reference framing is calibrated where it is, and registration measures zoom directly), any site survey, or any pitch-tracking data.

### Baseball deployment day: from the first CF clips to a calibrated venue (MB-06p; rehearsed on a synthetic stand-in before deployment)

"Ready to go" at deployment (Caleb, Q24) means this checklist exists and has been rehearsed end to end on a synthetic stand-in venue, as the first-use runbook was rehearsed with the operator dry run (M6-06, D-058). Steps 1 to 3 are built and rehearsed (stage 1, below and docs/STATUS.md "MB-06p"); step 4 is built (MB-04, D-082) and not yet rehearsed; step 5's registration is built for synthetic clips only (MB-04r, D-083), and steps 5 and 6 on real clips are **not yet built** and are marked so where they stand: their commands land with MB-04r, MB-05 and MB-06, and stage 2 rehearses steps 4 to 6 then. Recording on deployment day never waits for them.

**The honest limit:** synthetic motion cannot prove how the real camera behaves, so the zone's go-live depends on step 2's measurement on deployment day.

Every command runs from a checkout of `main` in a clean login shell, with `CARGO_TARGET_DIR` unset and `$NOTELE_DATA` the data root outside git. `D` below is the day's working folder; `<date>` is the recording date, never the place.

```sh
cargo build --release -p notele-tools --features fileio     # once; seconds when nothing changed
B=target/release/notele-tools
D="$NOTELE_DATA/deploy/<date>"
mkdir -p "$NOTELE_DATA/incoming" "$NOTELE_DATA/real" "$D"
```

1. **Record the first clips.**
   - Record the pre-game reference framings and at least two innings, as in "Shooting baseball footage" above, through the recorder or the camera's own files. Any bit rate the camera or recorder writes is valid input (D-051): never ask for an upconvert or a higher bit rate.
   - The hand-off: copy the card or recorder folders as they are into `$NOTELE_DATA/incoming/` (on a Mac `cp -cR`, an APFS clone that takes no extra space). The originals stay with whoever recorded them until step 1 passes.
   - Bring them in as in "Bringing camera files in" below, one `--out` name per clip, by camera position and shot, never by venue:
     ```sh
     $B ingest check "$NOTELE_DATA/incoming/<card folder>/<file>"...
     $B ingest "$NOTELE_DATA/incoming/<card folder>/<file>" --out "$NOTELE_DATA/real/cam1-cfpitch-001.mov"
     ```
   - Paste the `SHA256SUMS` line and the `MANIFEST.md` row that `ingest` prints into `testdata/real/` (camera `cam1`, the lens, `day` or `night`, the shot described, never the place), then:
     ```sh
     bash scripts/check-testdata.sh --require-footage
     ```
2. **Measure how the CF camera moves (MB-06's first real measurement).**
   - Run, per clip (it needs no calibration; a camera file always needs `--label`, and on deployment day it is `real`, D-076 d):
     ```sh
     $B eval camera-motion "$NOTELE_DATA/real/cam1-cfpitch-001.mov" --label real --out "$D/motion/cam1-cfpitch-001"
     ```
     About 15 minutes per 22 s of 1080p59.94 on the Mac Studio (it decodes every frame at full raster). Without a scale the rows in ft (the zoom's frame width) are listed as not measured; once step 4 has calibrated the venue, run it again with `--frame-width-ft <ft>`.
   - It reports the reframes, the zoom steps, the return-to-pitch-shot spread, the corrections during the pitch, the shake and the shimmer, and where each falls on the `SYN-BSB-OPCAM` ranges (docs/ACCEPTANCE.md §11.1).
   - It also reports how fast the light drifts against the first pitch framings over the recording (sun shadows moving, dusk, clouds), which says how fast the pre-game references go stale.
   - This is the first real number of the baseball milestone. Before it, every baseball result is labelled synthetic.
3. **The range check, and if the real motion or lighting drift falls outside a synthetic range.**
   - Judge every clip's report together:
     ```sh
     python3 scripts/hil/bsb-range-check.py --tools "$B" --out "$D/decision" "$D/motion/"*
     ```
     It prints, per clip, each `SYN-BSB-OPCAM` row inside, at the edge (beyond the range by no more than the measurement margin, which is not a range left, D-076 j) or outside, and the rows not measured with the reason. It always writes `zone.json` saying the zone is off: this tool never turns the zone on. Exit 0: no range left. Exit 1: a range left.
   - **When a range is left** (exit 1), it writes `$D/decision/decisions-draft.md`, the draft of the DECISIONS entry: each row left, the clip, the measured value and by how much it is beyond, a proposed new range (the measured value and its margin, rounded outward), the sweep to re-run, and `<...>` for what a person fills in. Then:
     - widen the range in `data/motion/cf-operated.toml`, the docs/ACCEPTANCE.md §11.1 row and the table restated in `crates/tools/src/synth/motion/tests.rs`, together (that test pins the model file to the table);
     - re-run the sweep on the new range: `synth suite SYN-BSB --part opcam` (MB-03a) and `eval reg` (MB-04r). **Not yet built:** the draft says which of the two this revision has;
     - fill in the draft, take the next free D-number on `main`, and land it in docs/DECISIONS.md with the new ranges and where registration now breaks down.

   Until that entry lands, the zone does not go live.
4. **Calibrate the venue from the same clips.** Built (MB-04, D-082); stage 2 rehearses it. The references come from the pre-game segment (or an earlier calibration recording at the same venue), never from, or updated with, frames of the show they serve (docs/SPEC.md §18, the US 8,599,317 row).
   - **Measure the chalk width first** (a tape across a foul line; NCAA allows 2 to 3 in) and pass it as `--param line_width=<width>` to `annotate` and to `calibrate venue` alike: the centre lines move by half the difference, and on the synthetic venues calibrating 2 or 3 in chalk as the book's 2.5 in broke T-CONFCAL (D-082).
   - Annotate the pre-game clip's holds (image clicks, snapped; the baseball page's feature curves for the plate's corners and edges, the pitcher's plate, the pad's foot, top and seams, the back slope's foot and hinge are MB-06's page; `annotate check` checks them):
     ```sh
     $B annotate --sport bsb-ncaa --param "line_width=2.5 in" "$NOTELE_DATA/real/cam1-cfpitch-001.mov" --split tuning --out "$D/ann/pregame.json"
     $B annotate check "$D/ann/pregame.json" --clip "$NOTELE_DATA/real/cam1-cfpitch-001.mov" --require-split
     ```
   - Calibrate (no survey file; the priors are optional and each says what it buys in the venue notes):
     ```sh
     $B calibrate venue --sport data/sports/baseball.toml --preset ncaa --param "line_width=2.5 in" \
        --recording "$NOTELE_DATA/real/cam1-cfpitch-001.mov" --references auto \
        --annotations "$D/ann" --out "$D/venue.toml" \
        [--prior pad-distance=52ft±3in] [--prior back-slope=9.2±0.3] [--prior pole=8ft±0.25in:pole:one]
     ```
     It prints each reference (frame, holds, focal, frames accumulated and dropped with the reason, the registration residuals, patches, maps), a LENS UNCERTIFIED line for any reference the render cannot certify, and error-budget flags, and writes `$D/venue.toml` (schema 3) and `$D/venue.calibration.json`.
   - **Read each reference's hold-mean line** (MB-04r, D-083 round 2). Every reference prints one of two lines:
     - `reference ref-<frame>: hold mean over N frames (R registered, D dropped; ...): patch sigma S px, motion sigma at the corner a / b / c / d px (right, down, axis, ln focal); hold frames' patch displacement RMS against the raw reference frame ..., against the mean ...`. Good: the stored patches are the mean of the reference's hold registered to the reference frame, and the file carries the `[reference.patch_mean]` record the registered e95 needs. Check that N is well above 24 (a 20 to 30 s hold gives about 1 200 to 1 800 frames), that D is a small share of R (a frame far off the hold's residual median is dropped; many drops mean the hold moved or was occluded), that the RMS against the mean is below the RMS against the raw frame (the averaging removed shimmer), and that S is a few tenths of a pixel (the synthetic stand-in: 0.18 to 0.23 px). A large motion sigma means the head moved during the hold; the registered e95 carries it, so it costs availability, not correctness.
     - `reference ref-<frame>: NO HOLD MEAN (<reason>): the reference frame's own patches are stored and its registered e95 is infinite (fail-closed)`. The reference still registers (it can cut and hand over), but **no registered graphic can ever fade in on it**: its e95 is infinite. Reasons: fewer than 24 frames averaged (the hold is too short, or most of its frames failed to register: re-record the framing held still for 20 to 30 s), a patch whose footprint left the raster on too many frames (a patch at the image edge under head shake: re-record with the framing centred, or accept that reference as registration-only), no displacement measured, or fewer than two registrations. Re-record the hold and re-run `calibrate venue`; do not edit the venue file. `eval reg` counts accepted frames on such a reference as "reference patches not hold-averaged".
   - Read the per-reference residuals and e95 maps, and the zone's availability per framing at 1.5 in and at 3 in (revised Q22: the limit is 3 in, D-078, reviewed on these numbers). On real footage there is no truth, so `eval confcal --pose registered` prints availability and the maps, and its T-CONFCAL lines say NOT JUDGED:
     ```sh
     $B eval confcal --pose registered --venue "$D/venue.toml" --annotations "$D/ann" --graphics data/graphics/bsb-test.toml --recording "$NOTELE_DATA/real/cam1-cfpitch-001.mov"
     ```
   - The venue file stays outside git.
5. **Registration and the zone, offline, on the real clips.** The registration's synthetic part is built (MB-04r, D-083); **the real part is not yet built** and lands with MB-04r's real card (pending deployment clips), then MB-05's zone; stage 2 rehearses it:
   - **Registration report (real part).** `eval reg` as built judges synthetic clips against their truth (`notele-tools eval reg --venue "$D/venue.toml" --graphics data/graphics/bsb-test.toml --out <dir> <clip dir>`, with `--compress h264:30` for the camera-file leg); on a real camera file it needs the truth-free mode (accepted share, refusals by reason, availability per framing) and T-REG's accuracy rows against the re-annotated `REAL-ANN-BSB` held-out frames, which the real card adds. Until then nothing here is run on real clips, and no real row is reported.
   - Run `composite` with the zone on the game segments, the T-REG report, and T-WRONG (zone) on a re-annotated sample.
   - The share of pitches with the box shown, per framing, is the go-live number for Caleb (MB-05's real rows, then MB-07).
6. **Annotate for `REAL-ANN-BSB`** (MB-06) and fix the tuning and held-out split before anything is tuned on real frames. **Not yet built** for baseball (annotation with the baseball preset lands with MB-06; stage 2 rehearses it).

#### The rehearsal (`scripts/hil/bsb-deploy-dryrun.sh`, MB-06p, D-080)

The rehearsal runs these same commands on a synthetic stand-in, with its clips passed through the intake as if they were camera files, in two stages:
- **Stage 1, before the camera is deployed (built):** the stand-in is MB-06a's operated-motion render over the existing synthetic generator (`$NOTELE_DATA/synth/opcam-standin`: one clip inside every range, one outside a stated range). It rehearses steps 1 to 3: the hand-off of the recording, `ingest`, `check-testdata.sh --require-footage` on a scratch footage root, `eval camera-motion`, the range check, and the out-of-range path (the DECISIONS-entry draft, the zone kept off). It needs nothing that lands after MB-06a.
- **Stage 2, once MB-03a, MB-04 and MB-05 exist (the script's stage 2 not yet built; MB-04's step 4 can now be called: `annotate simulate <stand-in>/cf-pregame --frames-in-holds 4 --split tuning --out <scratch>/ann/pregame.json`, then step 4's `calibrate venue --recording <stand-in>/cf-pregame --references auto --annotations <scratch>/ann` and `eval confcal --pose registered ... --recording <stand-in>/cf-pregame`, which on the stand-in also judges T-CONFCAL against truth; D-082):** the stand-in is MB-03a's `SYN-BSB-VENUES` stand-in venue (`$NOTELE_DATA/synth/SYN-BSB/stand-in`), and it rehearses steps 4 to 6 (calibration, the zone offline, annotation) before they touch the real clips. `--stage 2` says so today and exits 3 with nothing run. The stand-in venue itself is built (MB-03a, D-081): the full `synth suite SYN-BSB --part venues,opcam,gateoff --out "$NOTELE_DATA/synth/SYN-BSB"` writes `stand-in/` with `venue.json` (its four pre-game references as true cameras), `cf-pregame/` (the references held), `cf-game/` and `high-home/`. To make the stand-in alone, run `synth suite SYN-BSB --part venues --venue stand-in --out <scratch>` and use `<scratch>/stand-in` (a suite run replaces its `--out` directory, so never point a subset run at the full suite's).

Until stage 2, the real clips wait for steps 4 to 6, so recording on deployment day never waits for the build.

```sh
bash scripts/hil/bsb-deploy-dryrun.sh --stage 1 --stand-in "$NOTELE_DATA/synth/opcam-standin"
```

What stage 1 does, in the checklist's order, all of it labelled `synthetic stand-in`:
- **Before anything big is written** it checks the host and stops at the first gap with exit 3 and a line naming what is missing and the fix, never bash's bare `command not found`: the base tools, `python3`, `ffmpeg` and `ffprobe` (looked for in Homebrew's directories when a clean shell's PATH lacks them, and said so) with FFmpeg's `libx264` and `prores_ks` encoders, the stand-in (its MANIFEST, labels and file sizes), about 5 GiB free, and a build: cargo on PATH, else rustup's `~/.cargo/env`, else Homebrew's rustup, else the binary already built only if it was built from this checkout and is newer than every source file. With `--features fileio` (the default) GStreamer's development files must be found by `pkg-config`; `--no-fileio` rehearses without `ingest`'s GStreamer decode check and says so. No step needs root; where a fix does, the line says it is Caleb's.
- **Step 1.** Each stand-in clip is written as a camera writes it: the first as a camera card's H.264 4:2:0 8-bit MP4 at 30 Mb/s with a 90 kHz track timescale and AAC audio under `PRIVATE/M4ROOT/CLIP/`, the second as a recorder's ProRes 422 HQ MOV with PCM audio and timecode, named with a space. The folders are copied into `incoming/` as on the day and checked byte for byte; `ingest check` must accept both (the 90 kHz rate is a `note:`, the audio is ignored); `ingest` brings each in under `cam1-cfpitch-<nnn>.mov`, and its `<clip>.ingest.json` must name the camera file by its SHA-256; the printed manifest rows are filled in for a scratch manifest; `check-testdata.sh --require-footage --footage <scratch> --manifest-dir <scratch>` must pass.
- **Step 2.** The checklist's `eval camera-motion` on each ingested clip (`--label synthetic`). Then, as developer evidence and not a checklist step, the same report on each ingested clip beside the stand-in's truth. Every range verdict must equal the stand-in clip's own report, and every range row with a measured verdict must have a judged recovery row within its bound: the camera file and the ingest did not change what the checklist measures. Per-frame accuracy above its clean-render bound prints as a FINDING, not a FAIL, up to 2x that bound; above 2x it is a FAIL (D-080 g). `--no-truth-check` skips this, about half the time.
- **Step 3.** `bsb-range-check.py` on every clip's report: the inside clip must leave no range, the outside clip exactly the range it was made outside; the draft must be written and the zone off. The inside clip is then checked alone (no draft, exit 0), and with the truth's scale the ft rows are measured too and must still leave only the intended range.
- **Steps 4 to 6** are printed as NOT YET BUILT; nothing is run or simulated for them.

Results go to `$NOTELE_DATA/rehearsal/bsb-deploy-stage1/<UTC time>/` (`--work` elsewhere; it must be new): `rehearsal.log`, `logs/` per command, `motion/` (the reports), `decision/` (`range-check.txt`, `range-check.json`, `zone.json`, `decisions-draft.md`), `summary.json`. The camera files and ingested clips (about 2.6 GB) are deleted after a PASS unless `--keep-media` is given, and kept after anything else. It takes about 70 minutes on the Mac Studio (four 15-minute reports) and does not need the camera, the network or a GPU. On a shared host, start it like any long render (the Studio's quiet window and `disk-guard`, docs/STATUS.md "MB-06p"). Exit: 0 PASS; 1 FAIL (a step's result is not what the stand-in was made to show); 2 usage, build or step error; 3 NOT RUN (a tool, the stand-in, the space or stage 2 is missing). `scripts/hil/bsb-deploy-dryrun-selftest.py` checks the range check, the draft, the helpers and the checks before anything is written, in seconds, and runs in `ci-local.sh`.

### Bringing camera files in (M2-13a, `notele-tools ingest`)

Camera recordings (a card or SSD from the camera, a recorder, a server export) come into the footage set through `ingest`, so every clip the tools see is in one internal format: 1920x1080p59.94 (exactly 60000/1001), ProRes 422 HQ 10-bit 4:2:2, BT.709 limited range. Clips from `record-ndi` are already in it and skip this section.

```sh
cargo build --release -p notele-tools --features fileio    # once; fileio adds the GStreamer decode check
B=target/release/notele-tools
mkdir -p "$NOTELE_DATA/incoming" "$NOTELE_DATA/real"
$B ingest check "$NOTELE_DATA/incoming/"*                   # ACCEPT or REFUSE per file, with what to change at the camera
$B ingest "$NOTELE_DATA/incoming/<camera file>" --out "$NOTELE_DATA/real/cam1-wide-001.mov"
```

What the camera must record (anything else is refused, and the message names the setting to change):

| Setting | Accepted | Refused (examples) |
|---|---|---|
| Raster and rate | 1920x1080, 59.94 progressive (exactly 60000/1001) | 1080i59.94, 1080p50, 1080p60.00, 1080p29.97, 720p, variable frame rate |
| Codec | ProRes 422 HQ; HQX 4:2:2; H.264 or HEVC at any bit rate (measured, recorded in the manifest; a note under 20 Mb/s, D-051) | other ProRes profiles (422, LT, Proxy, 4444), other codecs |
| Samples | Y'CbCr 4:2:2 or 4:2:0, 8- or 10-bit (ProRes and HQX 4:2:2) | 4:4:4, RGB, alpha, 12-bit, monochrome |
| Range | legal/video (64 to 940), or untagged | full/data range |
| Colour | Rec.709 SDR, or untagged (assumed Rec.709, said so) | BT.2020, HLG, PQ, Rec.601, log curves |
| Audio | ignored | never a reason to refuse |

- ProRes 422 HQ is remuxed: the pictures are not re-encoded (decoded frames are bit-identical to the original), only the BT.709 tags are set. Everything else is transcoded to ProRes 422 HQ; 8-bit codes become exactly `c10 = c8 * 4` and 4:2:0 chroma lines are doubled.
- Either way every frame is timed at exactly 1001/60000 s. Many cameras write MP4/MOV at a 90 kHz or 30 kHz track timescale, which cannot hold 1001/60000 s, so ffprobe shows an average rate a hair off 59.94 (for example `10800000/180181`). `ingest check` treats that as timestamp rounding (it prints a `note:` saying so) and judges the frame intervals instead; only uneven intervals are refused as variable frame rate.
- `ingest` writes `<out>.ingesting`, checks it (frame count equal to the original's, T-FILEIO's stream checks, and with `--features fileio` FFmpeg's decode against GStreamer's, frame by frame), and renames it into place only if every check passes. A leftover `*.ingesting` file is an interrupted ingest: delete it and run again.
- On success it prints the `SHA256SUMS` line and a `MANIFEST.md` row (source `camera recording`; format column = the internal format, then the original's format, remux or transcode, source SHA-256 and ingest commit in brackets) and writes `<out>.ingest.json` beside the clip. Fill in the lighting (`indoor` for a gym), lens and shot columns; describe the shot, never the place.
- Keep the camera originals yourself, outside `$NOTELE_DATA/real/`: only ingested clips belong in the footage directory, and `check-testdata.sh` fails on any file there that is not in the manifest, on any subfolder, on a camera file copied in as recorded (`.MTS`, `.m2ts`, `.mkv`, `.avi`: it says to ingest it), and on any clip not in the internal format (it says to run `ingest` on it).
- **Names.** Camera files often have uppercase extensions (`.MOV`, `.MXF`, `.MP4`), spaces, or sit in card folders (`PRIVATE/M4ROOT/CLIP/...`, `CONTENTS/CLIPS001/...`). Leave them as they are in `incoming/` (subfolders are fine there: point `ingest` at the file inside its folder); the name that matters is the one you give with `--out`, a generic lowercase `cam<n>-<shot>-<nnn>.mov` with no place names. If you do rename an original, `mv` it: SHA-256 hashes the bytes, not the name, so the source hash that `ingest` records in `<out>.ingest.json` still identifies it. Never "rename" by re-exporting from an editor; that changes the bytes.
- **Timecode and audio are not carried.** The ingested clip's frames are numbered from 0 by every tool; camera timecode and audio are dropped (SPEC §6.4). `ingest` records the source's start timecode in `<out>.ingest.json`, and `$B ingest frame "$NOTELE_DATA/real/<clip>.mov" 01:02:03;04` turns a camera timecode into the clip frame number (59.94 drop-frame handled).

### Footage day: from files on disk to annotated `REAL-ANN-BB` (M2-13a)

The exact sequence for the day Caleb's court clips arrive (card M2-13b runs it). Every command runs from a checkout of `main` with `CARGO_TARGET_DIR` unset; `$NOTELE_DATA` is the data root outside git.

1. Build once: `cargo build --release -p notele-tools --features fileio`, then `B=target/release/notele-tools`.
2. Copy the camera files to `$NOTELE_DATA/incoming/` (not to `real/`; on a Mac, `cp -c` makes an APFS clone that takes no extra space and leaves the originals untouched). Keep the cards until step 6 passes.
3. Check every file: `$B ingest check "$NOTELE_DATA/incoming/"*`. A refusal names the camera setting to change; such a file cannot be used, so note it and, if it matters, reshoot that item with the setting fixed. Never transcode a refused file to make it pass. Nothing below runs on a refused file: if every file is refused, stop here and take the refusal to Caleb with what each option would cost. A low bit rate is not a refusal (D-051): it is recorded in the manifest's format column, with a note under 20 Mb/s.
4. Ingest each accepted file under a generic name: `cam<n>-<shot>-<nnn>.mov`, where the shot is one word from the shot list (docs/STATUS.md, "Court footage"; for example `cam1-empty-wide-001.mov`, `cam1-sweep-ext-003.mov`):
   `$B ingest "$NOTELE_DATA/incoming/<camera file>" --out "$NOTELE_DATA/real/cam1-empty-wide-001.mov"`
5. Append each printed line to `testdata/real/SHA256SUMS` and each printed row to the table in `testdata/real/MANIFEST.md`; fill in lens, lighting `indoor`, shot content (shot-list item number, zoom position, locked or moving, empty or with players, extender or not, anything that happened), and leave "Annotated frames" as `-` for now.
6. `bash scripts/check-testdata.sh --require-footage` must print `check-testdata: PASS` (it fails on an empty manifest, without ffprobe or the classifier, on subfolders and on any clip not ingested). Then `bash scripts/check-hygiene.sh`, and commit only `testdata/real/MANIFEST.md` and `testdata/real/SHA256SUMS` on the M2-13b branch.
7. Fix the tuning / held-out split **before anything is tuned** (ACCEPTANCE §10.1): add a table to docs/STATUS.md ("Court footage: split"), one row per clip with its tuning frames and its held-out frames, and commit it in the same commit as step 6. **Split within each clip, not clip by clip.** Calibration solves one fixed pose per locked shot and checks it on held-out frames of that same shot, and fits one head per sweep file (M2-03, D-047; `scripts/calib-synth-proof.sh` splits this way). A locked shot whose only clip is held-out therefore has no pose to check, and one whose clip is all tuning has nothing held out. Locked shots: interleave frames spread over the whole clip (for example tuning 0, 600, 1200, ... and held-out 300, 900, ...). A sweep recorded as two passes: the first pass tuning, the second held-out (each pass covers the whole zoom range). Moving and gate-off clips: by segment. Each clip then gets two annotation files (step 9), and each file records its split; `annotate` refuses to change it later.
8. Turn Caleb's notes into frame numbers. Notes in camera timecode: `$B ingest frame "$NOTELE_DATA/real/<clip>.mov" <HH:MM:SS;FF>` prints the zero-based clip frame. Notes in elapsed time ("about 2:10 in"): frame ≈ seconds × 59.94; confirm on the page before annotating. Write the frame lists per clip into the STATUS table's notes column.
9. Annotate each clip, once per half, with `--out` naming the half (the default `ann/<clip>.json` holds only one file per clip). Court preset as painted: `bb-ncaa` or `bb-nfhs` (Caleb confirms which, Q4, before the first click: a wrong preset makes every point wrong):
   `$B annotate --sport bb-ncaa --split tuning --frames <tuning list> --out "$NOTELE_DATA/real/ann/cam1-empty-wide-001-tuning.json" "$NOTELE_DATA/real/cam1-empty-wide-001.mov"`
   `$B annotate --sport bb-ncaa --split held-out --frames <held-out list> --out "$NOTELE_DATA/real/ann/cam1-empty-wide-001-held-out.json" "$NOTELE_DATA/real/cam1-empty-wide-001.mov"`
   Clicks are made in the page, half by half. A script may drive the same page instead (its snap, then its save), as M2-13b did with a camera fitted to the paint per frame: every saved position is still the tool's snap, and a refused snap is dropped, never placed by hand. **A scripted run declares every acceptance rule it adds beyond the snap** (for example "keep a snap only within 1.5 px of the fitted camera"): the rule, its threshold, and per clip how many accepted snaps it dropped, in STATUS next to the results; and it keeps what it dropped, with each one's distance from its model, in `$NOTELE_DATA/real/ann-dropped/` (a sibling of `ann/`, never inside it: calibration reads every file in `ann/`). Such a rule can drop correct snaps (M2-13b's did, see STATUS), so the drops stay available to M2-03. `annotate simulate` is for synthetic clips only and never makes `REAL-ANN-BB`. Either way, step 11's spot-check comes before anything uses the set.
   By hand or by script, zoom in on positions on thin, low-contrast lines where a white stripe edges a painted area (blue lane paint against wood): on M2-13b's floor the snap there sometimes sat at the band's edge rather than its centre, and on that floor it refused most such lines outright. On glossy synthetic courts the snap's accepted positions were all within 0.5 px of the truth (STATUS, M2-13b).
   `annotate` refuses a clip the engine would refuse (interlaced, wrong rate, full range, HDR) and prints the BT.709 assumption for an untagged clip; it refuses to continue a saved file made with a different preset, parameters or clip bytes. Frames: locked shots, 4 to 8 spread over the clip, each marked **locked**; zoom sweeps, one sharp frame per hold step; moving shots, sharp frames only (snap refuses motion blur), marked **moving**. Mark crossings (lines and arcs; where an arc crosses a line twice, pick 0 or 1 on the field map), points along lines and arcs, **occluder** outlines for players over painted areas and logo regions, and **reflection** outlines for strong floor reflections (a separate tool; never draw a reflection as an occluder). For `REAL-GATEOFF-BB` segments, a note on the frame saying why it must gate off.
10. Check every file: `$B annotate check "$NOTELE_DATA/real/ann/<clip>-<half>.json" --sport bb-ncaa --clip "$NOTELE_DATA/real/<clip>.mov" --require-split`. Then fill in the "Annotated frames" column of each manifest row and rerun step 6's checks.
11. Caleb spot-checks a few frames per clip before M2-03 uses the set: first on the annotation contact sheet (per clip and half, the frame with the most positions, with its person and reflection outlines, plus 4x zooms on single positions; it shows the venue, so it stays outside git), then in the page for anything that looks wrong (rerunning step 9's command reopens the file).

## 4. Pre-show checks

Written by M6-04. Signal and reference status, latency `L`, calibration validity per camera, gate state on a known shot, keyer preset per light.

On the first-use workstation, before anything else: the GPU keep-alive is running and `bash scripts/hil/gpu-preflight.sh --config <control.toml>` says PASS (§2.8a, D-058; it watches 10 s, longer than the driver's start-up P0, so it can run as soon as the engine is up). A REFUSED here means the render would be degraded on about half of all frames, and an INCONCLUSIVE means the clock could not be read: do not go live on either.

Real-time protection (D-075): before the first TAKE, `channel.rt.state` (or `rt_state` in `/health`) reads `complete` and `rt_take_block` reads `null` (§6, "Bring-up under the systemd units", step 2). `incomplete` means a requested thread lacks its grant: the alarm `rt_incomplete` names the process and the thread; TAKE is refused and nothing stays on air. The usual causes: the engine was started from an SSH login and not from the local session (restart the units from the local desktop session), rtkit is not running (`systemctl status rtkit-daemon`), or a GPU driver or NDI plugin update renamed a thread (`missing`; compare `ps -L` with the names in §6 and report it, a new name needs a measurement and a code change). `starting` clears by itself within 10 s of a start; `unknown` means an older build that sends no report.

## 5. During the show

Button panel (first use, M5-10): docs/control/COMPANION.md has the `notele-control` config, the Companion generic-HTTP connection and the five keys (TAKE 8, OUT 16, CLEAN 32, NORMAL 31, SEEN 24). CLEAN works with the render down; NORMAL leaves every graphic out until TAKE.

GPU SLOW: the red alarm `gpu_slow` (memory clock below the host threshold; TAKE refused) or `render_degraded` (more than 5 % of the frames over the last 10 s went out without graphics: not taken, late or degraded) means the logo will keep vanishing. Check the keep-alive is still running (§2.8a), restart it if not, and wait for the alarm to clear and `gpu_take_block` in `/health` to read `null` (the clock has held for `settle_ms`) before TAKE. A TAKE refused with `gpu_settling` just means "not held long enough yet": wait the seconds its message gives and press again.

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
- Re-selection without a restart: while the core runs, `notele-video --control <socket> list` prints what discovery finds and `notele-video --control <socket> select '<name or ndi://host:port>'` switches the input (the socket is `[control] socket`, SPEC §13.4; ndi-loop.sh prints its path). `status` prints `run=`, `input_signal=` and the counters; `deselect` closes the receiver; `mix-off` is emergency clean. During the switch the output is black at the same timing (`NoSignal`), then the new sender's picture. `--reselect '<second sender>'` makes ndi-loop.sh do this itself (see the checklist).
- A sender that is not 1080p59.94 progressive shows as `WrongFormat` in the status and the run notes (`ndi last format refused: ...`), the output is black at house timing, nothing crashes; it recovers when the sender's format returns or another sender is selected.

#### NDI live-sender checklist (the T-NDI rows pending the runtime)

Run each on the target with two senders on the network (a camera or converter, and NDI Tools' Test Patterns or Screen Capture as the second). Each row passes on the numbers named; hand back the run directory.

1. **Discovery and select by name and by address.** `bash scripts/hil/ndi-loop.sh --list` shows both senders. Run `--minutes 2 --source 'MACHINE (SOURCE)'`, then `--minutes 2 --source ndi://host:port` (the address from the list). Both PASS.
2. **Re-select on a running core.** `bash scripts/hil/ndi-loop.sh --minutes 3 --source '<first>' --reselect '<second>'`. PASS needs, in `ndi-loop.txt`: `reselect: select ... accepted`, `reselect: pictures return ...` and `reselect: same pid and run ...` for both switches (to the second sender and back), and `ndi input selects >= 3`. `record-ndi` exit 0 means the output kept count and order through both switches.
3. **Sender stop and restart.** `bash scripts/hil/ndi-loop.sh --minutes 3 --source '<sender>' --no-record`; about a minute in, stop the sender (close Test Patterns, or unplug the converter's network) for 20 s, then start it again. Read in `summary.json`: `frames_out` equals the frames asked (house timing never stopped); `notes` line `ndi input: ...` shows `repeats` small (one held frame per stall) and `no-signal` about 20 s worth (1200 at 59.94, plus start-up); `reconnects` or a fresh run of valid frames after the gap; `frames.csv` column `signal` goes 0 → 1 → 0 once, and the output is black during the gap, never frozen on an old frame for more than one frame. The script's `input_no_signal` check fails by design on this row (the stop is longer than 3 s): read the numbers, not the verdict.
4. **Format change.** As row 3, but instead of stopping the sender, switch its format for 20 s to 1080p29.97 or 720p59.94 (Test Patterns' format menu), then back to 1080p59.94. Read: `input_wrong_format` about 20 s worth (counter and `frames.csv` `signal` = 2 for that span), the output black at house timing, no crash, `frames_out` complete; during the wrong span `notele-video --control <socket> status` shows `input_signal=wrong-format`. The `input_wrong_format` check fails by design here.
5. **10-bit sender** (only if one exists: a sender sending P216/PA16, which few do; most NDI is 8-bit UYVY): a 2-minute run; the `input: NDI, 10-bit source` note and no `SOURCE_8BIT` flag (bit 5, value 32) in `frames.csv` `flags`. Every 8-bit run has that flag on every picture frame.
6. **Live audio.** With an audio-carrying sender, `record-ndi`'s clip of the output has continuous audio; `summary.json` notes for the NDI sender show `with silence for missing audio` and `audio dropped` near 0.

### Operator dry run on the first-use workstation (`scripts/hil/first-use-dryrun.sh`, D-058)

One command brings up the whole first-use chain the way the operator meets it: the GPU keep-alive, a picture source, the video core (NDI in, NDI out `MACHINE (noTele dryrun)`), the control process (the M5-10 API with the `[gpu]` watch of D-058), the render (fixed pose on the synthetic venue), then the go-live gate and its verdict, the settle window, and the API check. It prints one line per step and then a status line every 5 s: memory clock, whether TAKE is ready or why not, the logo's own state (`ON AIR`, `taken, held (<gate word>)` or `out`), clean or normal, the share of frames missed over the last 10 s, and the alarms. At the end it prints the session's numbers. It sets no pose and changes no gate. It is bench evidence of developer class, not an on-air claim: the hardwood keyer (M2-15) is not merged, so nothing keys under players, and there is no supervisor (M4-05), so a crash does not recover.

Setup (once, service account, no root):
- `cargo` on PATH in a clean login (§2.6, with its check). The script builds the release binaries (`notele-control`, `notele-render --features process`, `notele-video --features ndi`, `notele-tools`) unless `--no-build` is given; when cargo takes seconds it is because nothing changed.
- The synthetic venue under `$NOTELE_DATA/synvenue`: `venue/venue.toml` (the M3-07 fixed-focal synthetic venue), `keyer.toml` (its keyer preset) and `<shot>/clip.mov` (its clip, `med-a` by default; `NOTELE_DRYRUN_SHOT` picks another).
- `curl`, `jq`, `git`, and `python3` with GStreamer's Python bindings for the test sender.
- The NDI runtime (§2.5) and GStreamer's NDI plugin (§2.7).
- The API token is made on first use in `~/.config/notele/control.token` (mode 600; `NOTELE_TOKEN_FILE` overrides). Companion needs it once (docs/control/COMPANION.md §2).

**Before it starts anything** (keep-alive, sender, engine), the script checks the host and stops at the first gap with its own exit code and a line naming what is missing and the fix, never with bash's bare `line N: command not found` (card t_6b752483; `scripts/hil/first-use-dryrun-selftest.sh` proves each case and runs in `ci-local.sh`):
- every tool it calls (exit 3, naming each one missing);
- cargo: when it is not on PATH the script reads rustup's `~/.cargo/env` itself and says so. With still no cargo it runs the binaries already built only if they were built from this checkout (cargo's dep-info file beside each names it) and no file the build reads (`Cargo.toml`, `Cargo.lock`, `rust-toolchain.toml`, `crates/`, `data/`) is newer than them; otherwise exit 3, naming the newer file or the missing binary, the install command, and `--no-build`. A failed build is exit 2 and names `--no-build`;
- the NDI runtime: when `NDI_RUNTIME_DIR_V6` is unset and `~/ndi` holds the runtime, the script sets it and says so; then `notele-video --ndi-list` must find the runtime (exit 3 otherwise, naming §2.5).

Why the operator's first run stopped although all four binaries were built and current: the build step ran `cargo` unconditionally, and the shell had no cargo on PATH, so bash stopped on `cargo: command not found` with nothing of the script's own. `--no-build` would have run. The next run in that terminal stopped at the NDI step for the same reason, the terminal's environment (§2.5), after the keep-alive and the test sender had started, and left the sender running: it was blocked inside GStreamer, where TERM was never acted on. The script now finds both before anything starts, stops what it started with SIGKILL when TERM has not worked within 3 s, and the sender itself exits on a pipeline error.

Run it from the checkout, in a clean login shell (an SSH login, or a terminal window opened after §2.5 and §2.6 were done). This was verified that way, over SSH as the service account with `bash -lc` and with a shell that has no cargo on PATH and no `NDI_RUNTIME_DIR_V6` (docs/STATUS.md, section "Operator dry run, rehearsed over SSH"):
```sh
bash scripts/hil/first-use-dryrun.sh --lan                              # the show: keep-alive on, 10 min
bash scripts/hil/first-use-dryrun.sh --lan --no-keepalive --minutes 2   # the refusal
bash scripts/hil/first-use-dryrun.sh --restart-render                   # second terminal, during a session
bash scripts/hil/first-use-dryrun.sh --lan --minutes 2 --source '<camera NDI name>'
bash scripts/hil/first-use-dryrun.sh --stop                             # end a session early
```

**Take the logo first, without Companion** (card t_6b752483). The operator's first full session ran ten minutes clean with nothing taken, because the only way given was Companion and Companion was not set up yet. Once the session prints `TAKE is ready`, from a second terminal in the same checkout:
```sh
bash scripts/hil/notele-api.sh take
```
```sh
bash scripts/hil/notele-api.sh health
```
`take`, `out`, `clean`, `normal` and `seen` send the same requests as Companion's keys 8, 16, 32, 31 and 24 and print what control answered (`take: accepted`, or `take: REFUSED clean_on: ...` for TAKE while CLEAN is on), then the state in one line. `health` prints that line alone (output mode, the logo `ON AIR` / `taken, held (<gate word>)` / `out`, TAKE ready or held and why, memory clock, render up or DOWN, alarm codes); `alarms` lists the alarms. Add `--port <n>` when the session was given one. It reads the token from the file control uses at each call and never prints it or puts it in a process's arguments. Exit 0 accepted, 1 refused, 2 usage or no token, 3 control not answering. If nothing is taken 30 s after TAKE is ready, the session says so once. Set up Companion afterwards (docs/control/COMPANION.md §2).

**What shows the picture.** The output is NDI only: an NDI monitor on another machine (NDI Studio Monitor or any NDI receiver) shows the logo. Without one, the status line every 5 s and `notele-api.sh health` are the only view of what the output carries.

- **Source.** The default is a test sender on the same machine (`scripts/hil/ndi-test-sender.py`). It sends the synthetic venue's clip at 1080p59.94, 8-bit UYVY, looping, with a frame counter burned into its top-left corner, so a receiver can time latency frame by frame. **It is the only picture on which the logo can be drawn**, because the fixed-pose gate passes only the picture its venue describes. A real camera named with `--source` is accepted by control (TAKE answers 200) and refused by the render's gate. The logo stays off, the status line shows `taken, held (cut: camera moved)` (the gate's word exactly as the API's `gate.word` gives it), the key's tally is `held`, and the amber alarm `graphic_held` is raised. The court venue of D-054 would likewise show nothing. Any sender must be 1080p59.94; an 8-bit sender is labelled `8-bit source` in the summary (D-017).
- **`--lan`** binds the API on every interface so Companion on another machine can reach it. Without it the API listens on 127.0.0.1 only. The host firewall must allow the port; on the first-use workstation it is off.
- **What each session shows.**
  - *With the keep-alive:* the gate says PASS, and TAKE is held (`gpu_settling`) until the clock has held for `settle_ms`, about 24 s after the command.
  - *Without it (`--no-keepalive`):* the gate says REFUSED and names the clock. The session goes on so the refusal can be seen: TAKE answers 409 `gpu_settling` in the driver's first fast seconds, then 409 `gpu_slow` with the red alarm. With the keep-alive running, a REFUSED stops everything (exit 4).
  - *Render restart:* the gate re-arms. A new TAKE is held (`gpu_settling`) for about 10 s, then accepted. A graphic that was already on air stays on through the restart, so press OUT first to see the hold.
  - *Alarms on a press:* an ordinary TAKE, OUT, CLEAN or NORMAL raises none. The render reports the new scene up to about 0.13 s after a press (its 100 ms report beat), and control waits 0.5 s before it calls that lag `scene_not_applied` (amber): seen, it means the render has stopped applying presses. Before card t_6b752483 it was raised for that ordinary lag on every press.
- **Ending.** A session ends by itself after `--minutes` (default 10). Ctrl-C or `--stop` ends it early. Either way everything the script started is stopped, the keep-alive included. The video core and the render write their numbers only at a normal end, and a render stopped by `--restart-render` writes none.
- **Numbers at the end**, all in `$NOTELE_DATA/dryrun/<run>/`:
  - The core's `frames_in` / `frames_output`, input dropped, clock slips (`device_slipped`), late, no-signal and wrong-format ticks, and layer used / missed, with the missed share over the whole session including start-up.
  - The bit-depth note.
  - Per render: frames, degraded %, late, drawn %, and drawn capture-to-layer p99.
  - The memory clock over the session in 0.5 s samples (`gpu.csv`, sampled from before the keep-alive starts to the end).
  - How long after the command TAKE was first ready and first accepted.
  - The worst missed share control reported, per part of the session. Each value covers the 10 s before it, so the parts are: start-up (from the command to 10 s after TAKE was first ready), the run after it, and for every render restart its own start-up (from the restart to 10 s after TAKE was ready again) and the run after that. A restarted render's start-up is never reported as part of a run.
  - The end-to-end latency, sender to output, when the source is the test sender (`--no-latency` turns it off; a camera carries no counter). `scripts/hil/ndi-counter-latency.py` receives the session's own NDI output from the moment discovery shows it to the end of the session, reads the burned-in counter and joins it with the sender's log. The report states the window: when the video core started and when the first frame was received, both counted from the command, then p50 / p99 / max for the whole window, for its first 3 s and for the rest. Nothing is left out silently. It is NDI send, the core's fixed delay and NDI receive on one host, not glass to glass, and the receiver is one more NDI receiver on the host.
  - Also kept: `health.log` (`/health` every second), `health.tsv` (the same, one line per second), `restarts.txt`, `events.json` (control's event log), `send.csv` and `recv.csv` (the counter logs) and `latency.txt`.
- **Rehearsing without an operator.** `scripts/hil/first-use-dryrun-keys.sh refuse|show|restart [--port <n>]` presses Companion's keys with `curl` against a running session, from a second terminal, at the times an operator would, and logs each answer. `restart` ends with OUT, `--restart-render`, a TAKE 3 s later (held) and a TAKE once TAKE is ready again. `scripts/hil/notele-api.sh` (above) is the operator's own single key press.
- Exit: 0 the session ran to its end; 2 usage, build or start error; 3 NOT RUN (a tool it calls not on PATH, no cargo and no binaries that can run without a build, no NDI runtime or plugin, no sender, no synthetic venue, no `nvidia-smi`); 4 REFUSED (the gate refused with the keep-alive running, or the clock could not be read); 130 stopped early.

### Bring-up under the systemd units (M4-05, D-068)

The engine runs as user units on the bench box (system units on the production machine are M6-03's): `notele-video@<channel>` (the video core, restarted by systemd, never by the supervisor), `notele-supervisor` (control and the renders as its children, with a 3 s systemd watchdog), `notele-gpu-keepalive` and `notele-gpu-preflight` (the D-058 keep-alive and go-live gate), all wanted by `notele.target`. Start order: the keep-alive first, then the gate after it; the video cores at once; the supervisor after the cores and the keep-alive, never waiting for the gate, which watches the clock while the engine comes up (D-058 a, D-068 f). A supervisor restart does not run the gate again. Nothing runs from a shell profile: each unit sets its own `PATH` and NDI directory.

1. Build the release binaries (the units never build): `cargo build --release -p notele-engine --features ndi --bin notele-video --bin notele-supervisor` (`--features file` for a file input), `cargo build --release -p notele-render --features process --bin notele-render`, `cargo build --release -p notele-api --bin notele-control`.
2. Put the configs in one directory: `video-1.toml` (one per channel), `control.toml` (with `[status] shm_prefix` set to the supervisor's `shm_prefix`: without it control writes no heartbeat and the supervisor kills it at the end of every start grace; and `[state] file`, so a restarted control keeps what is taken; its commit token, `[state] token`, must be on tmpfs and off the state file's file system, the default under `$XDG_RUNTIME_DIR` is; after a machine restart nothing is restored, by design), `supervisor.toml` (`format = "notele-supervisor"`; the control and render argv, absolute programs, `{prefix}` and `{channel}` substituted; see `crates/engine/src/supervisor/config.rs`). `notele-supervisor --config supervisor.toml --check` checks it.
   **Real-time protection (SPEC §3.4, D-075; no root).** In `video-<channel>.toml` put `[rt]` with `policy = "rtkit"`, `priority = 20`, `require = true` and, for an NDI input, `input_threads = ["ndir:video", "ndisrc:src", "ndir:conn"]` (no other name is accepted); in `supervisor.toml` end the render's argv with `"--rt-priority", "10", "--rt-require", "--rt-thread", "[vkps] Update", "--rt-thread", "[vkrt] Analysis"` (the NVIDIA Vulkan driver threads the frame loop waits on; no other name is accepted). This is the first-use host's shipped configuration, and it is required (D-075 (f)): while the core's or the render's real-time protection is not `complete`, control refuses TAKE and takes every graphic out. rtkit grants it only to a process of a local session, which the user units are: started from an SSH login alone (`first-use-dryrun.sh`, a hand run) every request is refused, both processes run at normal priority, and their logs say so at once (`notele-video: rt: thread notele-cap tid … refused - …`, `notele-video: rt: state incomplete - …`, likewise `notele-render: rt: …`, repeated every 60 s); the core and the render never stop because of it. Read the state in control: `curl -s -H "Authorization: Bearer $TOKEN" http://HOST:8750/api/v1/channels/1 | jq .rt` gives `state` (`complete` is the only state to go live on; `starting` for up to 10 s after a start; `unknown` when a process sends no report: an older build, a render not connected, or a core that is gone or restarting), `take_block` (`null`, `rt_incomplete` or `rt_starting`), and per process (`core`, `render`) each thread with `outcome` (`granted`, `refused`, `missing`: not seen, for example a driver that names its threads differently; `lost`: demoted after the grant; `unverified`: the monitor could not read `/proc` for it, for example out of file descriptors (`EMFILE`), and holds TAKE like a loss until a read works again, with one `rt: thread listing failed: …` or `rt: scheduling read-back failed: …` line; `exited`: the thread ended, or every thread of a name is gone, as `ndir:conn` is while an NDI sender is away, which does not hold TAKE; `pending`) and `detail`, plus `xcpu`, the `SIGXCPU` count (a real-time thread ran 100 ms without blocking; at 200 ms the kernel kills the process and the supervisor or systemd restarts it). `/health` has `rt_state`, `rt_take_block`; the alarm is `rt_incomplete`. The core alone: `notele-video --control <socket> rt`. The kernel's view: `ps -L -o comm,cls,rtprio -p $(pgrep -x notele-video),$(pgrep -x notele-render)`: `notele-cap`, `notele-mix`, `notele-out` RR 20, `ndir:video`, `ndisrc:src`, `ndir:conn` RR 19, the render's `notele-render` frame thread RR 10 and its `[vkps] Update`, `[vkrt] Analysis` RR 9. Without them a CPU-heavy job on the same host (a ProRes export, a build) takes the render's frame window: on the first-use workstation an all-core `stress-ng` beside the engine left the render's layer used on 0.06 % of frames.
3. Install: `bash scripts/install-units.sh --bin-dir target/release --config-dir <dir> [--ndi-dir ~/ndi] [--channels 1]`. It writes the units with absolute paths to `~/.config/systemd/user` and reloads the user manager; it stops with exit 3 and the path when a binary, config or script is missing. `bash scripts/check-units.sh --dir ~/.config/systemd/user` lints what it wrote.
4. Start and stop: `systemctl --user start notele.target`, `systemctl --user stop notele.target`; `systemctl --user status notele.target` shows every unit (a failed `notele-gpu-preflight` means the gate refused: do not go live, §4).
5. Logs: `journalctl --user -u notele-supervisor` (one JSON line per supervisor event: spawn, ready, exit, hung kill, back-off, alarm `restart_storm`, `vcore_stale`, `vcore_restarted`, `vcore_absent`), `journalctl --user -u notele-video@1`, `-u notele-gpu-preflight`, `-u notele-gpu-keepalive`.
6. Remove: `bash scripts/install-units.sh --uninstall`.

**Alarm `vcore_stale` (D-068 h).** The supervisor raises it when a channel's video core has not beaten for 250 ms: the core is alive but stuck, so that channel's output is frozen (a crashed core is restarted by systemd by itself in about 0.2 s and raises `vcore_restarted` instead). Nothing restarts a stuck core on its own on the first-use path. A stall of about a second clears by itself; if the alarm stays, cut away downstream (the switcher's clean source) and restart the core: `systemctl --user restart notele-video@<channel>`. Expect about 0.2 s without output and graphics back about 2 s later; the supervisor re-attaches the render. `journalctl --user -u notele-video@<channel>` says what the core was doing.

A user manager runs only while the account has a session, and logind's default `RemoveIPC=yes` deletes the account's shared memory when its last session ends (SPEC §3.3): on the bench box keep a session open for the whole run.

The crash test (T-CRASH on file I/O, ACCEPTANCE): `bash scripts/crash-test.sh --rounds 20 --systemd` with the release binaries in `target/release` (the core built with `--features file`), no other notele process or unit of the account, and the room it asks for. The default input layout, `--loop-layout cycle` (D-071), is the synthetic clip remuxed once onto tmpfs (`$XDG_RUNTIME_DIR`, else `/dev/shm`; on any other file system the run is NOT RUN) and given a new sample table by `scripts/mov-cycle.py` that plays its 30 frames over and over as one long file: it needs tmpfs room for twice the clip plus 64 MB (about 400 MB for the synthetic clip), takes seconds to make, reads nothing from the disk while the core runs, and starts no eviction sidecar (`--evict` does not apply). The disk under `target/crash-test` then needs room only for one case's output file. `--loop-layout stream` is the layout before D-071, for a storage test run on purpose: the clip looped with `ffmpeg -stream_loop` into the run directory, about 75 GB for 2 rounds and 200 GB for 20, written at the start at about 250 MB/s on the first-use workstation, with the eviction sidecar; `--loop-codec prores` makes either a fifth of the size, but its decode makes the render late there. `manifest.json` records `loop_layout`, `loop_bytes`, `loop_frames` and `loop_on_tmpfs`, and `summary.txt` says `input: file, loop layout <cycle|stream>`. Keep the SSH session open for the whole run (`$XDG_RUNTIME_DIR` is removed when the account's last session ends, and the cycled loop and control's commit token live there). It installs its own units into a scratch directory and removes them, the looped input (and with `cycle` its tmpfs directory) and the output files on exit. `--output-kind auto|null|file` sets every case's output: `auto` (the default) lets the baseline decide: a file output only when the 60 s baseline beside a ProRes HQ file output had no late or missed output frame and used the render's layer on at least 80 % of them (D-073 a), else `null`; `null` or `file` forces it, and a forced `file` whose baseline used the layer on under 80 % gets one WARNING line in `summary.txt` (D-073 c); `output-kind.txt` and `summary.txt` keep the baseline's verdict, and `manifest.json` records the kind used and its source (`output_kind`, `output_kind_source`: `baseline` or `forced`); on the first-use workstation the proofs run with `--output-kind null`, the output every earlier proof there used, because the render does not keep up beside a ProRes HQ file output there (a separate finding, D-071 h), so a proof and its negative control differ in the loop layout only. One run per `--prefix` at a time: each run holds `notele-crash-<prefix>.lock` in `$XDG_RUNTIME_DIR` (else `/dev/shm`) with `flock` until it exits, and a second run of the same prefix is NOT RUN naming the holder, with nothing deleted; a tmpfs loop directory the harness did not make (no regular `owner` marker, or files that are not the harness's) is refused, never removed, and on exit a run removes its loop directory only if it is still the one it made (same device:inode, its own token in `owner`). `--only render|control|supervisor|systemd|vcore|clean` runs one group (or several, comma separated; `clean` checks a restored CLEAN against the live core). It writes `manifest.json` (the cases and rounds asked for, the commit, the binaries' SHA-256) before the first case, a `complete` marker per case, and `rounds.csv` and `summary.txt` into its run directory; exit 0 every round passed, 1 a round failed a threshold or lacked the evidence to show it passed, 3 NOT RUN, 4 the engine did not come up or the run does not hold every round of its manifest (INCOMPLETE). `bash scripts/crash-test.sh --reanalyse <run dir>` makes the report again on any host (a run from before `manifest.json` gets its inventory rebuilt from `crash-test.log`, flagged in `summary.txt`). The real-time options (D-075) are measurement only: no round's rule, gate or verdict reads them. `--rt rtkit` runs the first-use shipped scheduling (the core's `[rt] policy = "rtkit"`, priority 20, `require = true`, the NDI receiver's threads with `--input ndi`; the render's `--rt-priority 10 --rt-require` and its two driver threads), `--rt rtkit-optional` the same without `require` or `--rt-require`; `manifest.json` (`rt`, `rt_required`) and `summary.txt` say which, and a TAKE answered 409 `rt_starting` while a required report starts is retried for up to 20 s (logged), any other refusal failing as before. With either, the idle window is sampled without root by `scripts/hil/rt-sampler.py`: `rt-threads.csv` (every thread's class and RT priority each second), `rt-state.jsonl` (control's `channel.rt` each second), `control-latency.csv` (the `GET /health` round trip every 100 ms), `rt-sched.csv` (each thread's run time, switches and longest run at the window's ends), `supervisor-watchdog.txt` and `journal-rt.json`. `--rt-fault <core|render>:<spec>` (with `--only idle` and binaries built with `--features fault-inject`; for example `core:mix:spin:300`, `render:sleep:150`, `core:mix:duty:90:30000`) sets the core's `[fault]` or the render's `--fault-rt`, and `--rt-fault-at-s <s>` (default 20) makes the trigger file that many seconds into the idle window and records its time in `<case>/fault.txt`; a build without fault-inject is NOT RUN (exit 3, "binaries lack fault-inject": `scripts/hil/fault-inject-probe.sh` asks before anything starts and the baseline's neutral fault setting asks again), never a pass. `--ndi-reconnect-at-s <s>` and `--ndi-reconnect-gap-s <s>` (default 5; `--input ndi --only idle`) stop the run's own NDI test sender and start it again after the gap, times in `<case>/ndi-reconnect.txt`; no sender check falls inside the planned gap, the checks just before and after it are ordinary ones (a sender that does not come back fails), and `summary.txt` notes the gap. `python3 scripts/hil/rt-fault-report.py <run dir> [--json <out>]` reads such a run (the fault's lines and SIGXCPU times, the death and who killed it: for the render the supervisor's 250 ms heartbeat watchdog or the kernel's 200 ms hard limit, whichever came first, either matching a spin over 200 ms; the render's respawn, its RT `complete` again and its graphics back, in ms after the kill, or the core's T-VCORE recovery, never T-CRASH, control latency before and during, `channel.rt` transitions, the reconnect's threads) and says `expected:` and `matches: yes|no`; `bash scripts/hil/rt-fault-qual.sh --bin-dir <dir> --port <n> --prefix <p> --out <dir> [--only <case,...>]` runs the qualification matrix (`render-spin`, `core-spin`, `core-sleep`, `render-sleep`, `core-duty`, `ndi-reconnect`) into `<out>/qual-summary.txt` and `.json`, from a local session (rtkit answers only those).

The input trace (D-069, card t_863c40bd), for finding which input thread stopped when black goes out: `[input] trace = "<path>"` in a video core's configuration (file or NDI input only; omit it and nothing is added) makes the core write one record per buffer at every input stage (file: `read`, `demux`, `dec_in`, `dec_out`, `conv`, `pull`; NDI: `recv`, `demux`, `sink`, `pull`) and, on Linux, the scheduling state of the threads that carry them, sampled every 1 ms from `/proc/self/task` (state, faults, run-queue wait, wait channel; no root), into that CSV; the file is flushed about every 100 ms, so a killed core leaves it as of its last completed flush (the writer does not sync: a power loss can lose more), and a core restarted on the same path appends a run of its own (the report keeps runs apart). A probe takes no lock, allocates nothing per buffer and has no unbounded loop; each traced thread reads its kernel id once, from procfs (`/proc/thread-self/stat`, no disk), on its first traced record, which is allowed on GStreamer's streaming threads (not RT) and never happens in the RT capture thread's steady loop, which registers before it marks itself RT (D-069, second amendment a). The file grows without limit (a few MB a minute): set `[input] trace` for bounded diagnostic runs only, and move or remove the file between them. Every row has a last column `stream` (added after `text`, older columns keep their places): a file input's `demux`, `dec_in` and `dec_out` records carry the stream slot of the demuxer pad or decoder that made them (0 to 7; slot 8 is decodebin's output, the raw-video `dec_out`), `stream` and `stream_id` rows name each slot and its stream id, `slot` rows list the stages each slot carries probes for, and a `selected` row says which stream reached videoconvert (by stream id, by pad ancestry, or unknown) and whether a decoder carries it; a ninth stream is not traced and the file says so. A stage with one stream declares its probe in a `probe` row (`text` the stage, `a` = 1 attached, 0 refused by GStreamer; a file input's `read` and `conv`, and its `pull`, the capture call itself; NDI's `recv`, `demux`, `sink` and its capture `pull` too), as `slot` rows declare the tagged stages: in a file trace, a stage neither declares is not traced, and in an NDI trace (one stream) a stage declared refused, or not declared in a trace that carries declarations (an NDI trace from round 7 declares no `pull`), is not traced either, so a first stop that needs it reads `unknown (stage not traced)`; a trace with no `probe` or `slot` row at all (made before round 7) is read from its records as before, and the report says its stage availability is undeclared. Read it with `python3 scripts/input-trace-report.py <trace.csv> --frames <report dir>/frames.csv`: per-stage arrival statistics for the whole run (the delivered stream only; other streams are listed apart), then for every run of non-valid frames and every arrival gap over 3 frame periods the stage that stopped first, its thread and that thread's state through the gap; with the delivered stream unknown (no `selected` row, or any `selected` row saying unknown in that run, whatever its other rows say; a trace with a `selected` row is a file trace, and only a trace without the `stream` column is read as one legacy stream), or a stage it needs without a probe (`unknown (stage not traced)`), every depth and first stop that needs it reads unknown, never zero: a first stop needs every stage the delivered stream passes (one not traced, upstream or down, may have stopped first; `read` included), the multiqueue depth `demux`, `dec_out` and the decoder decision, the appsink depth `conv` and `pull`; a stage the stream does not pass (`dec_in` for raw video) affects none, and a file trace written before `probe` rows existed reads its first stops and appsink depths unknown. A first stop is also named only among closed gaps: each stage it compares must have a record in the 250 ms before the event's window (the report's `LEAD_IN_NS`, about the pipeline's 100 ms of buffering with margin) and one after it, else it reads `unknown (stage not observed around the event)` with the stage named, and the gaps, frames in flight and thread states that were observed are still listed (a stage gone silent before the window, never resuming, may be the one that stopped). `crash-test.sh --trace` does both for every case (`<case>/input-trace.csv`, `<case>/input-trace-report.txt`), and `--input ndi` runs the same cases on live NDI from `scripts/hil/ndi-test-sender.py` on the same host (the NDI runtime from `NDI_RUNTIME_DIR_V6` or `~/ndi`, the core built with `--features ndi`; no loop file); its summary says `input_kind = ndi`. NDI is called clean only from the receiving side: each case's `input-signal.txt` has `frames.csv`'s non-valid records by signal code, `summary.json`'s `repeated`, `dropped` and `input_no_signal`, and with `--trace` the `sink` gaps over 50 ms, over the case's span, which the trace must cover (a `sink` record within 50 ms of the first and of the last tick, and at least one inside the span; each gap is formed from consecutive `sink` records whose interval meets the span, the records just outside it included, and clipped to the span, so a gap across either edge counts like any other; a missing, empty, header-only or short trace is `unavailable`, never clean; without `--trace` the line says the sink gaps were not measured), and `summary.txt` has one line `NDI receive evidence: clean`, `NOT clean (...)` or `unavailable (...)` naming the case (evidence, not a verdict: the rounds stand as reported). A case whose target is the video core (`vcore-kill`, `vcore-stop`: the manifest's `case_targets`, from the case definitions in `crash-test.sh`) stops the receiver with the core, so it is judged outside each round's fault window, from its `t_event_ns` to its `t_ref_ns` plus 500 ms (`rounds-raw.csv`, the same `CLOCK_MONOTONIC` as `frames.csv` and the trace). The windows are checked, never stretched or clamped: every row must be the case's and the run's attempt, the rounds exactly 1 to N as the manifest asks, in order, `t_event_ns ≤ t_ref_ns ≤ t_event_ns` plus the case's programmed hold plus 500 ms (the manifest's `case_holds_ms`, which `crash-test.sh` writes from the same value its round uses: 0 for `vcore-kill`, `vcore_stop_hold_ms`, today 1000, for `vcore-stop`), and no window may reach the next round's `t_event_ns`; a case whose rows fail, or whose manifest has no `case_holds_ms` (a run made before it), is `unavailable` with the reason. Inside the windows: the non-valid runs that begin in a window, and the `sink` gaps that overlap one (the last `sink` record before a fault can land just before `t_event_ns`), are that round's own fault gap, listed per round in `input-signal.txt` with their length, start offset (negative when the gap began before `t_event_ns`) and codes (two separate runs in one window are listed as such) and never counted, except the frames of such a run past its window's end, which count as non-valid frames outside the windows (the run owns only its window; a window is never widened to follow it); of a `sink` gap that overlaps a window, its part before `t_event_ns` and its part past the window's end each count as a gap when over 50 ms, the case's `summary.json` counters include the faults and are reported, not judged, and its repeats and drops are judged per tick outside the windows instead, from `frames.csv` by the summary's own definitions (`crates/engine/src/video/report.rs`: a tick whose `frame` is not `tick` minus D repeats; an input frame, 0 to `frames_in` minus 1, that no tick presented is dropped, and it is placed in time at the tick that would have presented it, `frame` plus D, by that tick's `tick_ideal`; D, the mode and `frames_in` come from `summary.json`, and without them the case is `unavailable`), each round's own repeats and drops listed with it, and a core-targeted case without `rounds-raw.csv` or without `frames.csv` (a killed core leaves none) is `unavailable`. The sender is checked as well, alive and its send log growing, at each case's bring-up, before each round, through the idle window, at each case's end and before the report (`ndi-source.csv`); any failed or unrecorded check is sticky, and a run without a passed end-of-case check for every case ends INCOMPLETE (summary.txt's last line). The send log holds each frame's scheduled timestamp `base + pts` as it is handed to `ndisink`, not a measured transmission time. The report reads unknown (records lost) wherever the trace's queue dropped records next to a stall.

## 7. Diagnostics

Written by M6-02. Producing the diagnostics bundle and what it contains.
