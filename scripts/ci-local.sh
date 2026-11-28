#!/usr/bin/env bash
# scripts/ci-local.sh: the CI gate, runnable on any Linux host without GitHub
# Actions. .github/workflows/ci.yml calls this same script, so a pass here is
# the same gate as a green CI run (on Linux, with the software rasterizer).
#
# Steps, in order:
#   1. repository hygiene         (scripts/check-hygiene.sh)
#   2. GPU: select Mesa lavapipe  (software Vulkan, CPU only), never a real GPU
#   3. cargo fmt --all --check
#   4. cargo clippy --workspace --all-targets --locked -- -D warnings
#   5. cargo test --workspace --locked
#
# Usage: scripts/ci-local.sh [--require-swrast]
#   --require-swrast  fail if the lavapipe Vulkan driver is not installed
#                     (CI passes this; on a dev box it is a warning).
#
# Build cache: CARGO_TARGET_DIR defaults to one shared directory outside the
# repo (AGENTS.md, "Build cache"). Override it by exporting CARGO_TARGET_DIR.
# Needs: git, a rustup-managed cargo on PATH (rust-toolchain.toml pins the
# toolchain), and on Linux the packages from scripts/bootstrap.sh --list.
set -euo pipefail

require_swrast=0
for a in "$@"; do
  case "$a" in
    --require-swrast) require_swrast=1 ;;
    -h|--help) sed -n '2,22p' "$0"; exit 0 ;;
    *) echo "ci-local: unknown argument: $a" >&2; exit 64 ;;
  esac
done

cd "$(dirname "$0")/.."
: "${CARGO_TARGET_DIR:=$HOME/.cache/notele-target}"
export CARGO_TARGET_DIR
export CARGO_TERM_COLOR="${CARGO_TERM_COLOR:-always}"

step() { printf '\n==> %s\n' "$*"; }

step "host"
echo "os: $(uname -srm)"
echo "CARGO_TARGET_DIR=$CARGO_TARGET_DIR"

step "1/5 repository hygiene"
bash scripts/check-hygiene.sh

step "2/5 software rasterizer (Mesa lavapipe)"
if [ "$(uname -s)" = "Linux" ]; then
  icd=""
  for d in /usr/share/vulkan/icd.d /etc/vulkan/icd.d /usr/local/share/vulkan/icd.d; do
    for f in "$d"/lvp_icd*.json; do
      [ -e "$f" ] && { icd=$f; break 2; }
    done
  done
  if [ -n "$icd" ]; then
    # Only lavapipe is visible to Vulkan, so a host GPU cannot make CI pass.
    export VK_DRIVER_FILES="$icd" VK_ICD_FILENAMES="$icd"
    export LIBGL_ALWAYS_SOFTWARE=1
    echo "lavapipe ICD: $icd"
    if command -v vulkaninfo >/dev/null 2>&1; then
      vulkaninfo --summary 2>/dev/null | grep -E 'deviceName|driverName|driverInfo' || true
    fi
  elif [ "$require_swrast" -eq 1 ]; then
    echo "ci-local: lavapipe ICD not found; install the software rasterizer (scripts/bootstrap.sh --list)" >&2
    exit 1
  else
    echo "WARNING: lavapipe not installed; GPU tests (when they exist) would use the host GPU." >&2
    echo "WARNING: this run is NOT equivalent to CI." >&2
  fi
else
  echo "WARNING: $(uname -s) is not Linux; no software rasterizer. This run is NOT equivalent to CI." >&2
fi

step "toolchain (pinned by rust-toolchain.toml)"
rustc --version
cargo --version

step "3/5 cargo fmt --all --check"
cargo fmt --all --check

step "4/5 cargo clippy --workspace --all-targets --locked -- -D warnings"
cargo clippy --workspace --all-targets --locked -- -D warnings

step "5/5 cargo test --workspace --locked"
cargo test --workspace --locked

printf '\nci-local: PASS\n'
