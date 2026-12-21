#!/usr/bin/env bash
# scripts/hil/gpu-preflight.sh: the GPU memory-clock gate before going live
# (card t_18ac951a, docs/DECISIONS.md D-058, docs/RUNBOOK.md §2.8a and §4).
#
# Reads the NVIDIA GPU's memory clock every half second for --for seconds
# and refuses (exit 4) unless every reading is at or above the host's
# threshold. The threshold is host data: --config reads `[gpu]
# min_mem_clock_mhz` from the control process's config (the same number the
# running control process alarms on and refuses TAKE below), or --min-mhz
# gives it directly.
#
# Why: on the first-use workstation the render misses its deadline on about
# half of all frames when the memory clock is at 810 MHz, and nothing in the
# engine can raise it again (docs/STATUS.md, "GPU memory clock: the latch").
# A show that would be degraded half the time must not start silently.
#
# Run it with the engine (and the keep-alive, if the host uses one) already
# running, so the clock is the one the show will get: a GPU whose driver
# ramps under load may idle low and still pass here once the render runs.
#
# The window is long enough to see through the driver's start-up P0: for the
# first seconds of any new GPU work the driver runs the memory clock fast
# (measured 2.6 to 3.3 s on the first-use workstation, then 810 MHz), so a
# short window started together with the engine could see only that and
# PASS. The default window is the host's `[gpu] settle_ms` (the hold the
# control process needs before TAKE), else 10 s, twice the longest start-up
# P0 control saw; a window started at engine start then always reaches past
# it. Give a shorter --for only when the engine has already been running for
# longer than that; the output then says the window is short.
#
# Usage: scripts/hil/gpu-preflight.sh (--config <control.toml> | --min-mhz <n>)
#                                      [--for <s>] [--gpu <index>] [--report]
#   --for     seconds to watch (default: [gpu] settle_ms rounded up, else 10)
#   --gpu     nvidia-smi GPU index (default: [gpu] device, else 0)
#   --report  print the readings and the verdict but exit 0 instead of 4
#             (for scripts that only record the clock)
# Exit: 0 PASS; 4 REFUSED (clock below the threshold); 5 INCONCLUSIVE (a
# threshold is set but the clock cannot be read: no nvidia-smi, or it gave
# no memory clock; a gate must treat this as a refusal); 3 NOT RUN (the
# config has no [gpu] watch: this host does not gate on the clock); 2 usage
# error.
set -euo pipefail

config=""
min=""
secs=""
gpu=""
report=0
while [ $# -gt 0 ]; do
  case "$1" in
    --config) config="$2"; shift 2 ;;
    --min-mhz) min="$2"; shift 2 ;;
    --for) secs="$2"; shift 2 ;;
    --gpu) gpu="$2"; shift 2 ;;
    --report) report=1; shift ;;
    -h|--help) sed -n '2,42p' "$0"; exit 0 ;;
    *) echo "gpu-preflight: unknown argument: $1" >&2; exit 2 ;;
  esac
done
for v in ${secs:+"$secs"} ${min:+"$min"} ${gpu:+"$gpu"}; do
  if ! [[ "$v" =~ ^[0-9]+$ ]]; then
    echo "gpu-preflight: expected a whole number, got \`$v\`" >&2
    exit 2
  fi
done
if [ -n "$secs" ] && [ "$secs" -lt 1 ]; then
  echo "gpu-preflight: --for must be at least 1 s" >&2
  exit 2
fi

# The [gpu] table's keys, read without a TOML library: `key = value` lines
# between `[gpu]` and the next table, comments stripped.
gpu_key() {
  awk -v want="$1" '
    /^[[:space:]]*\[/ { in_gpu = ($0 ~ /^[[:space:]]*\[gpu\][[:space:]]*(#.*)?$/); next }
    in_gpu {
      line = $0; sub(/#.*/, "", line)
      n = split(line, kv, "=")
      if (n >= 2) {
        k = kv[1]; gsub(/[[:space:]]/, "", k)
        v = kv[2]; gsub(/[[:space:]"]/, "", v)
        if (k == want) { print v; exit }
      }
    }' "$config"
}

if [ -n "$config" ]; then
  if [ ! -r "$config" ]; then
    echo "gpu-preflight: cannot read $config" >&2
    exit 2
  fi
  sampler=$(gpu_key sampler)
  if [ -z "$sampler" ] || [ "$sampler" = none ]; then
    echo "gpu-preflight: NOT RUN: $config has no [gpu] watch (sampler = \"nvidia-smi\")"
    exit 3
  fi
  if [ -z "$min" ]; then
    min=$(gpu_key min_mem_clock_mhz)
  fi
  if [ -z "$gpu" ]; then
    gpu=$(gpu_key device)
  fi
  settle_ms=$(gpu_key settle_ms)
fi
if [ -z "$min" ] || ! [[ "$min" =~ ^[0-9]+$ ]]; then
  echo "gpu-preflight: give --min-mhz, or --config with [gpu] min_mem_clock_mhz" >&2
  exit 2
fi
# The window: the host's settle time (rounded up to whole seconds), else 10 s
# (header).
window=10
if [[ "${settle_ms:-}" =~ ^[0-9]+$ ]] && [ "$settle_ms" -gt 0 ]; then
  window=$(( (settle_ms + 999) / 1000 ))
fi
short=""
if [ -z "$secs" ]; then
  secs=$window
elif [ "$secs" -lt "$window" ]; then
  short=" (shorter than the ${window} s start-up window: valid only if the engine has run longer than that)"
fi
gpu="${gpu:-0}"
smi="${NVIDIA_SMI:-nvidia-smi}" # the selftest points this at a fake
if ! command -v "$smi" > /dev/null 2>&1; then
  echo "gpu-preflight: INCONCLUSIVE: no nvidia-smi on this host, so the ${min} MHz memory-clock threshold cannot be checked. Do not go live on this result: install the NVIDIA driver tools, or remove [gpu] from the control config if this host is not to be gated."
  exit 5
fi

q=clocks.mem,clocks.max.mem,pstate,power.draw,utilization.gpu
low=0
n=0
worst=""
end=$((SECONDS + secs))
while :; do
  line=$("$smi" --id="$gpu" --query-gpu="$q" --format=csv,noheader,nounits 2>&1 | head -1) || true
  mem=$(echo "$line" | cut -d, -f1 | tr -d ' ')
  if ! [[ "$mem" =~ ^[0-9]+$ ]]; then
    echo "gpu-preflight: INCONCLUSIVE: nvidia-smi did not give a memory clock for GPU $gpu (\"$line\"), so the ${min} MHz threshold cannot be checked. Do not go live on this result: check the driver (nvidia-smi on its own) and the [gpu] device."
    exit 5
  fi
  n=$((n + 1))
  if [ "$mem" -lt "$min" ]; then
    low=$((low + 1))
  fi
  if [ -z "$worst" ] || [ "$mem" -lt "$worst" ]; then
    worst=$mem
    worst_line=$line
  fi
  [ "$SECONDS" -ge "$end" ] && break
  sleep 0.5
done

pstate=$(echo "$worst_line" | cut -d, -f3 | tr -d ' ')
maxmem=$(echo "$worst_line" | cut -d, -f2 | tr -d ' ')
echo "gpu-preflight: $n readings over ${secs} s${short} on GPU $gpu; lowest memory clock ${worst} MHz (${pstate}, max ${maxmem} MHz); threshold ${min} MHz"
if [ "$low" -eq 0 ]; then
  echo "gpu-preflight: PASS"
  exit 0
fi
echo "gpu-preflight: REFUSED: the GPU memory clock was ${worst} MHz on ${low} of ${n} readings, below the ${min} MHz this host needs."
echo "  At that clock the render misses its deadline on about half of all frames and the graphic is off air most of the time."
echo "  Start the GPU keep-alive (bash scripts/hil/gpu-keepalive.sh; docs/RUNBOOK.md 2.8a), wait 5 s, run this again."
if [ "$report" -eq 1 ]; then
  exit 0
fi
exit 4
