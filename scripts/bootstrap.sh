#!/usr/bin/env bash
# scripts/bootstrap.sh: system dependencies for noTele on Linux.
#
# STATUS: AGREED at the Phase 0 gate (Caleb, 2026-11-28; docs/DECISIONS.md
# D-015): tier 1 and the approved tier 2 below (brief §8: one bootstrap
# script, agreed once, no ad hoc installs). Changing a package list is a
# DECISIONS entry. Agents never run --apply or anything else with sudo; the
# human on the host does.
#
# Usage:
#   scripts/bootstrap.sh            same as --list
#   scripts/bootstrap.sh --list     every dependency, per tier, with why and licence
#   scripts/bootstrap.sh --check    probe this host (read-only, no sudo)
#   scripts/bootstrap.sh --print [fedora|arch|ubuntu] [--tier2|--ci|--host]
#                                   print the install commands for a distro
#                                   (default: detected from /etc/os-release);
#                                   tier 2 is a comment unless --tier2; --ci
#                                   is tier 1 plus the FFmpeg CLI and the
#                                   file backend's GStreamer (D-025, D-026);
#                                   --host is the first-use workstation's set
#                                   (Ubuntu 26.04 only, D-056)
#   scripts/bootstrap.sh --apply [--tier2|--ci]
#                                   install tier 1 (and tier 2, or the CI
#                                   set), via sudo
#
# Tiers:
#   1  build, CI gate, software rasterizer.
#   2  the media path and test tooling, as approved at the gate (D-015):
#      GStreamer, its libav and tools, OpenSSL headers, the FFmpeg CLI.
#      Licences flagged where they matter.
#  ci  the set GitHub Actions installs (--ci): tier 1 plus, from tier 2, the
#      FFmpeg CLI (D-025) and the GStreamer packages of the file backend
#      (D-026), so T-FILEIO runs in CI. Not plugins-bad, not OpenSSL.
# host the production / first-use host (--host, Ubuntu 26.04, D-056): tier 1,
#      tier 2 and the build tools for the AJA driver, libajantv2 and
#      GStreamer's aja plugin (D-057). Printed with --no-upgrade, so nothing
#      already installed is upgraded because it is named; the kernel and
#      NVIDIA packages are held on that host and are never named here.
#      docs/RUNBOOK.md "First-use host setup (Ubuntu 26.04)" runs it.
#   3  vendor runtimes: proprietary or vendor-built, installed by hand by
#      Caleb from the vendor, never by this script and never committed.
#      --check only.
#
# Package names are per distro release current on 2026-11-28. A name that a
# release does not have makes the package manager fail; it never installs
# something else. Run --check afterwards.
set -euo pipefail

detect() {
  local id="" like=""
  if [ -r /etc/os-release ]; then
    # shellcheck disable=SC1091
    . /etc/os-release
    id=${ID:-}; like=${ID_LIKE:-}
  fi
  case " $id $like " in
    *" fedora "*|*" rhel "*) echo fedora ;;
    *" arch "*|*" cachyos "*) echo arch ;;
    *" ubuntu "*|*" debian "*) echo ubuntu ;;
    *) echo unknown ;;
  esac
}

# --- Tier 1 package sets ---------------------------------------------------
# rustup itself is installed per user (https://rustup.rs) on Fedora and
# Ubuntu; Arch packages it. rust-toolchain.toml then pins the compiler.
tier1() {
  case "$1" in
    fedora) echo "git curl jq gcc pkgconf-pkg-config clang mesa-vulkan-drivers vulkan-loader vulkan-loader-devel vulkan-tools" ;;
    arch)   echo "git curl jq base-devel pkgconf clang rustup vulkan-icd-loader vulkan-headers vulkan-tools vulkan-swrast" ;;
    ubuntu) echo "git curl jq build-essential pkg-config clang mesa-vulkan-drivers libvulkan1 libvulkan-dev vulkan-tools" ;;
  esac
}

# --- Tier 2 (approved at the Phase 0 gate, D-015) ----------------------------
# FFmpeg is the command-line tool only (tests and offline tools run it as a
# child process, D-009); its link libraries (libav*-dev) are not installed.
# The FFmpeg CLI package is named once, here: tier 2 and the CI set use it.
ffmpeg_cli() {
  case "$1" in
    fedora) echo "ffmpeg-free" ;;
    arch)   echo "ffmpeg" ;;
    ubuntu) echo "ffmpeg" ;;
  esac
}

# The GStreamer packages the file backend needs (notele-io feature `file`,
# card M2-06): core and base with development files, good (qtdemux, qtmux),
# libav (ProRes) and the tools (gst-inspect-1.0). Named once, here: tier 2
# and the CI set use them (D-026).
gst_file() {
  case "$1" in
    fedora) echo "gstreamer1-devel gstreamer1-plugins-base-devel gstreamer1-plugins-good gstreamer1-plugin-libav" ;;
    arch)   echo "gstreamer gst-plugins-base gst-plugins-good gst-libav" ;;
    ubuntu) echo "libgstreamer1.0-dev libgstreamer-plugins-base1.0-dev gstreamer1.0-plugins-good gstreamer1.0-libav gstreamer1.0-tools" ;;
  esac
}

# Tier 2 without the FFmpeg CLI and the file backend's GStreamer packages.
tier2_other() {
  case "$1" in
    fedora) echo "gstreamer1-plugins-bad-free openssl-devel" ;;
    arch)   echo "gst-plugins-bad openssl" ;;
    ubuntu) echo "gstreamer1.0-plugins-bad libssl-dev" ;;
  esac
}

# Tier 2 without the FFmpeg CLI.
tier2_rest() { echo "$(gst_file "$1") $(tier2_other "$1")"; }

tier2() { echo "$(tier2_rest "$1") $(ffmpeg_cli "$1")"; }

# --- Host set (D-056, D-057) ------------------------------------------------
# Build tools for the SDI path on the first-use workstation: cmake builds
# libajantv2 (the AJA SDK, MIT); meson and ninja build GStreamer's aja plugin
# from source (Ubuntu does not package libgstaja.so); dkms and the running
# kernel's headers build AJA's driver module. Ubuntu only: the production OS.
aja_build() {
  case "$1" in
    ubuntu) echo "cmake meson ninja-build dkms linux-headers-\$(uname -r)" ;;
  esac
}

list() {
  cat <<'EOF'
noTele system dependencies (agreed at the Phase 0 gate, docs/DECISIONS.md D-015)

TIER 1: needed now (build + CI gate)
  dependency                 why                                                   licence
  git, curl                  source control; rustup download                       GPL-2.0 / curl (tools, not linked)
  jq                         JSON in test scripts (calib-synth-proof.sh, D-056)    MIT (tool, not linked)
  C toolchain, pkg-config    linkers and build scripts of -sys crates              GPL (tools, not linked)
  clang / libclang           bindgen for future thin FFI shims (brief §5)           Apache-2.0 WITH LLVM-exception
  rustup                     installs the toolchain pinned in rust-toolchain.toml  MIT / Apache-2.0
  Vulkan loader + headers    wgpu's Vulkan backend (brief §5)                       Apache-2.0
  vulkan-tools (vulkaninfo)  environment report and diagnostics                     Apache-2.0
  Mesa lavapipe              software Vulkan for CI on CPU (brief §6)               MIT
                             (Fedora/Ubuntu: in mesa-vulkan-drivers; Arch: vulkan-swrast)

TIER 2: media path and test tooling (approved, D-015). CI installs the FFmpeg
        CLI and the file backend's GStreamer (core, base, good, libav, tools)
        from this tier (the --ci set, D-025, D-026); not plugins-bad, not OpenSSL.
  GStreamer core + base      file/SDI/NDI pipelines via gstreamer-rs (D-009)       LGPL-2.1+
  gst-plugins-good/bad       demux/parse; decklinkvideosrc/sink live in -bad        LGPL-2.1+ (per plugin; check each)
  gst-libav                  ProRes and other decoders inside GStreamer             LGPL-2.1+ (wraps the distro FFmpeg libs)
  gstreamer tools            gst-launch-1.0 / gst-inspect-1.0 diagnostics           LGPL-2.1+ (tools, not linked)
                             (Fedora: in gstreamer1; Arch: in gstreamer)
  OpenSSL headers            TLS for build-time downloads of -sys crates           Apache-2.0
  FFmpeg CLI (ffmpeg)        test and offline tools, prores_ks encoder; run as a    LGPL-2.1+ or GPL, BUILD-DEPENDENT
                             child process, NEVER linked (D-009)
      FLAG: distro FFmpeg builds are often configured --enable-gpl
      --enable-version3. That does not matter for a child process; it would
      if linked, which is why the link libraries (libav*-dev) are not in
      this tier. Fedora's ffmpeg-free may lack prores_ks: --check reports it.

HOST: the first-use workstation, Ubuntu 26.04 (--host, D-056): tier 1 + tier 2 +
  cmake                      builds libajantv2, the AJA SDK (M4-10 shim, aja plugin) BSD-3-Clause (tool, not linked)
  meson, ninja-build         build GStreamer's aja plugin from gst-plugins-bad      Apache-2.0 (tools, not linked)
  dkms, kernel headers       build AJA's ajantv2 module for the running kernel      GPL-2.0 (tools)

TIER 3: vendor runtimes. Installed by hand by Caleb from the vendor. Never
        committed, never installed by this script. --check reports them.
  NVIDIA driver              GPU on the bench/production box (open kernel module)   proprietary userspace (NVIDIA)
  CUDA / TensorRT runtime    optional ort execution providers (brief §5)            proprietary (NVIDIA), FLAG
  AJA driver (ajantv2-dkms)  SDI on the AJA Corvid 88 (D-057), AJA's DKMS package    Dual MIT/GPL (open source)
  NDI runtime (libndi)       loaded dynamically at runtime; app runs without it      proprietary (NDI), FLAG
  Blackmagic Desktop Video   DeckLink driver; untested option since D-057            proprietary (Blackmagic), FLAG

Built from source in user space (scripts, pinned): GStreamer's NDI plugin
(scripts/build-gst-ndi.sh, gst-plugins-rs, MPL-2.0) and aja plugin
(scripts/build-gst-aja.sh, gst-plugins-bad, LGPL-2.1+, with libajantv2, MIT).

Not system packages (pinned in Cargo.lock / downloaded by build, recorded in
THIRD_PARTY.md when adopted): wgpu, ort + ONNX Runtime binaries, gstreamer-rs.
EOF
}

have() { command -v "$1" >/dev/null 2>&1; }
probe() { # label, command...
  local label=$1; shift
  local out
  if out=$("$@" 2>/dev/null | head -1) && [ -n "$out" ]; then
    printf '  %-26s %s\n' "$label" "$out"
  else
    printf '  %-26s %s\n' "$label" "MISSING"
  fi
}

check() {
  local distro; distro=$(detect)
  echo "host: $(uname -srm), distro family: $distro (read-only probe, no sudo)"
  echo "tier 1:"
  probe git git --version
  probe cc cc --version
  probe pkg-config pkg-config --version
  probe clang clang --version
  probe rustup rustup --version
  probe "vulkan (pkg-config)" pkg-config --modversion vulkan
  probe vulkaninfo sh -c 'vulkaninfo --summary | grep -m1 "Vulkan Instance Version"'
  local lvp=""
  for d in /usr/share/vulkan/icd.d /etc/vulkan/icd.d; do
    for f in "$d"/lvp_icd*.json; do [ -e "$f" ] && lvp=$f; done
  done
  printf '  %-26s %s\n' "lavapipe ICD" "${lvp:-MISSING}"
  echo "tier 2 (approved, D-015):"
  probe gstreamer-1.0 pkg-config --modversion gstreamer-1.0
  probe gstreamer-video-1.0 pkg-config --modversion gstreamer-video-1.0
  probe gst-inspect-1.0 gst-inspect-1.0 --version
  probe "gst libav (avdec_prores)" sh -c 'gst-inspect-1.0 avdec_prores >/dev/null && echo present'
  probe "gst decklink elements" sh -c 'gst-inspect-1.0 decklinkvideosrc >/dev/null && echo present'
  probe openssl pkg-config --modversion openssl
  probe ffmpeg sh -c 'ffmpeg -hide_banner -version | head -1'
  probe "ffmpeg prores_ks" sh -c 'ffmpeg -hide_banner -encoders 2>/dev/null | grep -q prores_ks && echo present'
  if have ffmpeg; then
    local cfg; cfg=$(ffmpeg -hide_banner -version 2>/dev/null | grep -oE 'enable-(gpl|nonfree|version3)' | sort -u | tr '\n' ' ')
    printf '  %-26s %s\n' "ffmpeg licence flags" "${cfg:-none (LGPL build)}"
  fi
  echo "tier 3 (vendor, report only):"
  probe nvidia-smi sh -c 'nvidia-smi --query-gpu=name,driver_version,compute_cap --format=csv,noheader'
  probe "AJA driver (ajantv2)" sh -c 'cat /sys/module/ajantv2/version 2>/dev/null || { [ -d /sys/module/ajantv2 ] && echo loaded; }'
  probe "AJA device node" sh -c 'ls /dev/ajantv2* 2>/dev/null'
  probe "DeckLink API lib" sh -c 'ls /usr/lib/libDeckLinkAPI.so /usr/lib64/libDeckLinkAPI.so 2>/dev/null'
  # shellcheck disable=SC2016 # expanded by the inner sh, on purpose
  probe "NDI runtime" sh -c 'ls "${NDI_RUNTIME_DIR_V6:-/nonexistent}"/libndi.so.6 /usr/lib/libndi.so* /usr/lib64/libndi.so* /usr/local/lib/libndi.so* 2>/dev/null'
  echo "built from source (user space):"
  probe "gst ndi (ndisrc)" sh -c 'gst-inspect-1.0 ndisrc >/dev/null && echo present'
  probe "gst aja (ajasink)" sh -c 'gst-inspect-1.0 ajasink >/dev/null && echo present'
}

print_cmds() { # distro, package set (tier1 | tier2 | ci | host)
  local distro=${1:-$(detect)} pkgs=${2:-tier1} c="" first rest
  case "$distro" in
    fedora|arch|ubuntu) ;;
    *) echo "bootstrap: unsupported distro '$distro' (Fedora, Arch/CachyOS, Ubuntu)" >&2; return 1 ;;
  esac
  if [ "$pkgs" = host ]; then
    # One command per line, so each can be pasted and checked on its own.
    [ "$distro" = ubuntu ] || { echo "bootstrap: --host is the Ubuntu 26.04 production set (D-056)" >&2; return 1; }
    echo "sudo apt-get update"
    echo "sudo DEBIAN_FRONTEND=noninteractive apt-get install -y --no-upgrade $(tier1 ubuntu) $(tier2 ubuntu) $(aja_build ubuntu)"
    echo "apt-mark showhold"
    echo "# then, as your user: curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y --default-toolchain none"
    return 0
  fi
  case "$pkgs" in
    tier1) first=$(tier1 "$distro"); rest=$(tier2 "$distro")
           c="# tier 2 (approved, D-015; add --tier2 to include): " ;;
    tier2) first=$(tier1 "$distro"); rest=$(tier2 "$distro") ;;
    ci)    first="$(tier1 "$distro") $(ffmpeg_cli "$distro") $(gst_file "$distro")"; rest=$(tier2_other "$distro")
           c="# rest of tier 2 (not in the CI set, D-025, D-026; --tier2 installs all of it): " ;;
    *) echo "bootstrap: unknown package set '$pkgs'" >&2; return 1 ;;
  esac
  case "$distro" in
    fedora) echo "sudo dnf install -y $first"
            echo "${c}sudo dnf install -y $rest" ;;
    arch)   echo "sudo pacman -S --needed $first"
            echo "${c}sudo pacman -S --needed $rest" ;;
    ubuntu) echo "sudo apt-get update && sudo apt-get install -y $first"
            echo "${c}sudo apt-get install -y $rest" ;;
  esac
  [ "$distro" = arch ] || echo "# then, as your user: curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y --default-toolchain none"
}

case "${1:---list}" in
  --list) list ;;
  --check) check ;;
  --print)
    distro="" pkgs=tier1
    for a in "${@:2}"; do
      case "$a" in
        --tier2|--ci|--host)
          [ "$pkgs" = tier1 ] || { echo "bootstrap: give at most one of --tier2, --ci, --host" >&2; exit 64; }
          pkgs=${a#--} ;;
        -*) echo "bootstrap: --print takes a distro and --tier2, --ci or --host" >&2; exit 64 ;;
        *) distro=$a ;;
      esac
    done
    print_cmds "$distro" "$pkgs" ;;
  --apply)
    pkgs=tier1
    case "${2:-}" in
      "") ;;
      --tier2|--ci) pkgs=${2#--} ;;
      *) echo "bootstrap: --apply takes only --tier2 or --ci" >&2; exit 64 ;;
    esac
    distro=$(detect)
    eval "$(print_cmds "$distro" "$pkgs" | grep -v '^#')" ;;
  -h|--help) sed -n '2,46p' "$0" ;;
  *) echo "bootstrap: unknown argument: $1" >&2; exit 64 ;;
esac
