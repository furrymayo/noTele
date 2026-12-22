#!/usr/bin/env bash
# scripts/hil/gpu-keepalive.sh: hold an NVIDIA GPU at its full memory clock
# by keeping one tiny hardware-encode session open (card t_18ac951a,
# docs/DECISIONS.md D-058, docs/RUNBOOK.md §2.8a).
#
# Why: on the first-use workstation (Quadro RTX 4000, driver 620) the
# render's per-frame GPU work is too small for the driver to raise the
# memory clock, so after start-up it sits at P5 (810 MHz) and the render
# misses its deadline on about half of all frames. The driver holds P0
# (6500 MHz) for as long as an NVENC session is open. This opens one: a
# 256x144 black picture at 1 frame per second, encoded and thrown away. It
# does no work on the render's 3D/compute queue. Measured cost on that host:
# docs/STATUS.md, "GPU memory clock: the latch".
#
# This is a workaround for one driver's power policy, not a fix: the
# preflight (scripts/hil/gpu-preflight.sh) and the control process's
# `gpu_slow` alarm stay on whether or not it runs.
#
# Usage: scripts/hil/gpu-keepalive.sh [--seconds <n>] [--check]
#   --seconds  stop after n seconds (default: run until stopped)
#   --check    only report whether this host can run it (exit 0 yes, 3 no)
# Exit: 0 stopped normally (or --check ok); 2 usage; 3 not available here
# (no ffmpeg with h264_nvenc, or no NVIDIA GPU).
set -euo pipefail

seconds=""
check=0
while [ $# -gt 0 ]; do
  case "$1" in
    --seconds) seconds="$2"; shift 2 ;;
    --check) check=1; shift ;;
    -h|--help) sed -n '2,26p' "$0"; exit 0 ;;
    *) echo "gpu-keepalive: unknown argument: $1" >&2; exit 2 ;;
  esac
done
if [ -n "$seconds" ] && ! [[ "$seconds" =~ ^[0-9]+$ ]]; then
  echo "gpu-keepalive: --seconds needs a whole number" >&2
  exit 2
fi

if ! command -v nvidia-smi > /dev/null 2>&1; then
  echo "gpu-keepalive: not available: no nvidia-smi (not an NVIDIA host)" >&2
  exit 3
fi
if ! command -v ffmpeg > /dev/null 2>&1; then
  echo "gpu-keepalive: not available: no ffmpeg on PATH" >&2
  exit 3
fi
# Read the whole list first: `grep -q` on a pipe ends it early, and under
# pipefail ffmpeg's SIGPIPE would read as "no encoder".
encoders=$(ffmpeg -hide_banner -encoders 2> /dev/null || true)
if ! grep -q ' h264_nvenc ' <<< "$encoders"; then
  echo "gpu-keepalive: not available: this ffmpeg has no h264_nvenc encoder" >&2
  exit 3
fi
if [ "$check" -eq 1 ]; then
  echo "gpu-keepalive: available (ffmpeg with h264_nvenc, nvidia-smi present)"
  exit 0
fi

args=(-hide_banner -loglevel error -nostdin -re
  -f lavfi -i "color=c=black:size=256x144:rate=1"
  -c:v h264_nvenc -f null -)
if [ -n "$seconds" ]; then
  args=(-t "$seconds" "${args[@]}")
fi
echo "gpu-keepalive: holding one NVENC session open (256x144, 1 fps)${seconds:+ for ${seconds} s}; pid $$"
# exec: a stop signal reaches ffmpeg itself, which closes the session.
exec ffmpeg "${args[@]}"
