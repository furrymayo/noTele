#!/usr/bin/env bash
# Runs INSIDE a throwaway Linux container (Mesa lavapipe = CPU Vulkan).
# Developer evidence only: correctness of the Vulkan path, not target timing.
# Invoked by spike/container.sh. /src = repo (read-only), /data = scratch.
set -euo pipefail
export DEBIAN_FRONTEND=noninteractive
apt-get update -qq
apt-get install -y -qq --no-install-recommends ca-certificates curl build-essential pkg-config \
  libssl-dev ffmpeg mesa-vulkan-drivers libvulkan1 vulkan-tools \
  libgstreamer1.0-dev libgstreamer-plugins-base1.0-dev gstreamer1.0-plugins-base \
  gstreamer1.0-plugins-good gstreamer1.0-libav gstreamer1.0-tools python3 >/dev/null
export CARGO_HOME=/cargo RUSTUP_HOME=/rustup PATH=/cargo/bin:$PATH
if ! command -v rustup >/dev/null; then
  curl -sSf https://sh.rustup.rs | sh -s -- -y -q --profile minimal --default-toolchain none
fi
if ! command -v uv >/dev/null; then
  curl -LsSf https://astral.sh/uv/install.sh | env UV_INSTALL_DIR=/cargo/bin sh >/dev/null
fi
# Work on a copy so the container never writes into the repo.
rm -rf /work && mkdir -p /work && cp -a /src/rust-toolchain.toml /src/clippy.toml /src/rustfmt.toml /src/spike /work/
cd /work/spike
rustup show active-toolchain >/dev/null 2>&1 || rustup toolchain install "$(sed -n 's/^channel *= *"\(.*\)"/\1/p' rust-toolchain.toml)" --profile minimal -c rustfmt,clippy
echo "== host"; uname -srm; grep PRETTY /etc/os-release; nproc
echo "== vulkan"; vulkaninfo --summary 2>/dev/null | grep -E "deviceName|driverName|apiVersion" | head -6
gst-inspect-1.0 --version | head -1
ffmpeg -hide_banner -version | head -1
export CARGO_TARGET_DIR=/target SPIKE_VENV=/cargo/venv
bash ci.sh --gst
SPIKE_DATA=/data HOST="${HOST:-Linux container, Mesa lavapipe (CPU Vulkan)}" FRAMES="${FRAMES:-600}" bash bench.sh --gst
