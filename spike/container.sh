#!/usr/bin/env bash
# Run the spike's gates + bench in a throwaway Ubuntu 24.04 container with
# Mesa lavapipe (CPU Vulkan). Named volumes keep the toolchain and build cache
# between runs; nothing is written into the repo.
#   SPIKE_DATA=/scratch/dir bash spike/container.sh
set -euo pipefail
repo=$(cd "$(dirname "$0")/.." && pwd)
: "${SPIKE_DATA:?set SPIKE_DATA to a scratch directory outside the repo}"
mkdir -p "$SPIKE_DATA"
docker run --rm \
  -e HOST -e FRAMES \
  -v "$repo":/src:ro \
  -v "$SPIKE_DATA":/data \
  -v notele-spike-cargo:/cargo -v notele-spike-rustup:/rustup \
  -v notele-spike-target:/target -v notele-spike-apt:/var/cache/apt/archives \
  ubuntu:24.04 bash /src/spike/container-inner.sh
