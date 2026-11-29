#!/usr/bin/env bash
# Gate for the THROWAWAY spike crate (its own Cargo workspace, so the engine's
# scripts/ci-local.sh does not cover it). On Linux only Mesa lavapipe is made
# visible to Vulkan, so the GPU tests run on the CPU like the engine's CI.
#   bash spike/ci.sh [--gst]
set -euo pipefail
cd "$(dirname "$0")"
feat=()
[ "${1:-}" = "--gst" ] && feat=(--features gst)
if [ "$(uname -s)" = "Linux" ]; then
  for f in /usr/share/vulkan/icd.d/lvp_icd*.json /etc/vulkan/icd.d/lvp_icd*.json; do
    if [ -e "$f" ]; then export VK_DRIVER_FILES="$f" VK_ICD_FILENAMES="$f"; break; fi
  done
  [ -n "${VK_DRIVER_FILES:-}" ] || { echo "spike/ci.sh: lavapipe ICD not found" >&2; exit 1; }
  echo "lavapipe ICD: $VK_DRIVER_FILES"
fi
cargo fmt --check
cargo clippy --locked --all-targets "${feat[@]}" -- -D warnings
cargo test --locked "${feat[@]}"
echo "spike ci: PASS"
