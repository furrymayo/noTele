#!/usr/bin/env bash
# scripts/bootstrap.sh: system dependencies for noTele on Linux.
#
# STATUS: DRAFT, for Caleb to agree at the Phase 0 gate (brief §8: one
# bootstrap script, agreed once, no ad hoc installs). Until then --apply
# refuses to run. Agents never run this with sudo.
#
# Usage:
#   scripts/bootstrap.sh            same as --list
#   scripts/bootstrap.sh --list     every dependency, per tier, with why and licence
#   scripts/bootstrap.sh --check    probe this host (read-only, no sudo)
#   scripts/bootstrap.sh --print [fedora|arch|ubuntu]
#                                   print the install commands for a distro
#                                   (default: detected from /etc/os-release)
#   scripts/bootstrap.sh --apply    install tier 1 (refused while DRAFT)
#
# Tiers:
#   1  needed now: build, CI gate, software rasterizer.
#   2  candidates for the media path: installed only after the Phase 0 spike
#      (card P0-C) and the gate pick them. Licences flagged where they matter.
#   3  vendor runtimes: proprietary, installed by hand by Caleb from the
#      vendor, never by this script and never committed. --check only.
#
# Package names are per distro release current on 2026-11-28; re-verify each
# name on the target release before the gate approves --apply.
set -euo pipefail

DRAFT=1   # set to 0 only by the commit that records Caleb's approval in docs/DECISIONS.md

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
    fedora) echo "git curl gcc pkgconf-pkg-config clang mesa-vulkan-drivers vulkan-loader vulkan-loader-devel vulkan-tools" ;;
    arch)   echo "git curl base-devel pkgconf clang rustup vulkan-icd-loader vulkan-headers vulkan-tools vulkan-swrast" ;;
    ubuntu) echo "git curl build-essential pkg-config clang mesa-vulkan-drivers libvulkan1 libvulkan-dev vulkan-tools" ;;
  esac
}

# --- Tier 2 (candidates, pending P0-C spike + gate) --------------------------
tier2() {
  case "$1" in
    fedora) echo "gstreamer1-devel gstreamer1-plugins-base-devel gstreamer1-plugins-good gstreamer1-plugins-bad-free ffmpeg-free-devel" ;;
    arch)   echo "gstreamer gst-plugins-base gst-plugins-good gst-plugins-bad ffmpeg" ;;
    ubuntu) echo "libgstreamer1.0-dev libgstreamer-plugins-base1.0-dev gstreamer1.0-plugins-good gstreamer1.0-plugins-bad libavcodec-dev libavformat-dev libavutil-dev libswscale-dev" ;;
  esac
}

list() {
  cat <<'EOF'
noTele system dependencies (DRAFT, pending Phase 0 gate)

TIER 1: needed now (build + CI gate)
  dependency                 why                                                   licence
  git, curl                  source control; rustup download                       GPL-2.0 / curl (tools, not linked)
  C toolchain, pkg-config    linkers and build scripts of -sys crates              GPL (tools, not linked)
  clang / libclang           bindgen for future thin FFI shims (brief §5)           Apache-2.0 WITH LLVM-exception
  rustup                     installs the toolchain pinned in rust-toolchain.toml  MIT / Apache-2.0
  Vulkan loader + headers    wgpu's Vulkan backend (brief §5)                       Apache-2.0
  vulkan-tools (vulkaninfo)  environment report and diagnostics                     Apache-2.0
  Mesa lavapipe              software Vulkan for CI on CPU (brief §6)               MIT
                             (Fedora/Ubuntu: in mesa-vulkan-drivers; Arch: vulkan-swrast)

TIER 2: candidates for the media path. NOT installed until P0-C + gate decide.
  GStreamer core + base      file/SDI/NDI pipelines via gstreamer-rs (candidate)    LGPL-2.1+
  gst-plugins-good/bad       demux/parse; decklinkvideosrc/sink live in -bad        LGPL-2.1+ (per plugin; check each)
  FFmpeg libs (libav*)       file decode/encode via ffmpeg bindings (candidate)     LGPL-2.1+ or GPL, BUILD-DEPENDENT
      FLAG: distro FFmpeg builds are often configured --enable-gpl
      --enable-version3 (both current worker hosts' builds are). Linking those
      makes the binary GPLv3-encumbered. Fedora's ffmpeg-free is the LGPL-leaning
      build. Caleb decides at the gate; no GPL build is adopted before that.

TIER 3: vendor runtimes. Proprietary. Installed by hand from the vendor. Never
        committed, never installed by this script. --check reports them.
  NVIDIA driver              GPU on the bench/production box                        proprietary (NVIDIA)
  CUDA / TensorRT runtime    optional ort execution providers (brief §5)            proprietary (NVIDIA), FLAG
  Blackmagic Desktop Video   DeckLink driver + libDeckLinkAPI.so for SDI            proprietary (Blackmagic), FLAG
  NDI runtime (libndi)       loaded dynamically at runtime; app runs without it      proprietary (NDI), FLAG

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
  echo "tier 2 (candidates):"
  probe gstreamer-1.0 pkg-config --modversion gstreamer-1.0
  probe gstreamer-video-1.0 pkg-config --modversion gstreamer-video-1.0
  probe "gst decklink elements" sh -c 'gst-inspect-1.0 decklinkvideosrc >/dev/null && echo present'
  probe libavcodec pkg-config --modversion libavcodec
  if have ffmpeg; then
    local cfg; cfg=$(ffmpeg -hide_banner -version 2>/dev/null | grep -oE 'enable-(gpl|nonfree|version3)' | sort -u | tr '\n' ' ')
    printf '  %-26s %s\n' "ffmpeg licence flags" "${cfg:-none (LGPL build)}"
  fi
  echo "tier 3 (vendor, report only):"
  probe nvidia-smi sh -c 'nvidia-smi --query-gpu=name,driver_version --format=csv,noheader'
  probe "DeckLink API lib" sh -c 'ls /usr/lib/libDeckLinkAPI.so /usr/lib64/libDeckLinkAPI.so 2>/dev/null'
  probe "NDI runtime" sh -c 'ls /usr/lib/libndi.so* /usr/lib64/libndi.so* /usr/local/lib/libndi.so* 2>/dev/null'
}

print_cmds() {
  local distro=${1:-$(detect)}
  case "$distro" in
    fedora) echo "sudo dnf install -y $(tier1 fedora)"
            echo "# tier 2, only after the gate: sudo dnf install -y $(tier2 fedora)" ;;
    arch)   echo "sudo pacman -S --needed $(tier1 arch)"
            echo "# tier 2, only after the gate: sudo pacman -S --needed $(tier2 arch)" ;;
    ubuntu) echo "sudo apt-get update && sudo apt-get install -y $(tier1 ubuntu)"
            echo "# tier 2, only after the gate: sudo apt-get install -y $(tier2 ubuntu)" ;;
    *) echo "bootstrap: unsupported distro '$distro' (Fedora, Arch/CachyOS, Ubuntu)" >&2; return 1 ;;
  esac
  [ "$distro" = arch ] || echo "# then, as your user: curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y --default-toolchain none"
}

case "${1:---list}" in
  --list) list ;;
  --check) check ;;
  --print) print_cmds "${2:-}" ;;
  --apply)
    if [ "$DRAFT" -eq 1 ]; then
      echo "bootstrap: DRAFT, not yet agreed at the Phase 0 gate; refusing to install." >&2
      echo "bootstrap: review '$0 --list' and '$0 --print', then record approval in docs/DECISIONS.md." >&2
      exit 3
    fi
    distro=$(detect)
    eval "$(print_cmds "$distro" | grep -v '^#')" ;;
  -h|--help) sed -n '2,27p' "$0" ;;
  *) echo "bootstrap: unknown argument: $1" >&2; exit 64 ;;
esac
