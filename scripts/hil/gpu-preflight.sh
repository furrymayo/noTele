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
# Usage: scripts/hil/gpu-preflight.sh (--config <control.toml> | --min-mhz <n>)
#                                      [--for <s>] [--gpu <index>] [--report]
#   --for     seconds to watch (default 5)
#   --gpu     nvidia-smi GPU index (default: [gpu] device, else 0)
#   --report  print the readings and the verdict but always exit 0 or 3
#             (for scripts that only record the clock)
# Exit: 0 PASS; 4 REFUSED (clock below the threshold); 3 NOT RUN (no
# nvidia-smi, or the config has no [gpu] watch); 2 usage error.
set -euo pipefail

config=""
min=""
secs=5
gpu=""
report=0
while [ $# -gt 0 ]; do
  case "$1" in
    --config) config="$2"; shift 2 ;;
    --min-mhz) min="$2"; shift 2 ;;
    --for) secs="$2"; shift 2 ;;
    --gpu) gpu="$2"; shift 2 ;;
    --report) report=1; shift ;;
    -h|--help) sed -n '2,28p' "$0"; exit 0 ;;
    *) echo "gpu-preflight: unknown argument: $1" >&2; exit 2 ;;
  esac
done
for v in "$secs" ${min:+"$min"} ${gpu:+"$gpu"}; do
  if ! [[ "$v" =~ ^[0-9]+$ ]]; then
    echo "gpu-preflight: expected a whole number, got \`$v\`" >&2
    exit 2
  fi
done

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
fi
if [ -z "$min" ] || ! [[ "$min" =~ ^[0-9]+$ ]]; then
  echo "gpu-preflight: give --min-mhz, or --config with [gpu] min_mem_clock_mhz" >&2
  exit 2
fi
gpu="${gpu:-0}"
smi="${NVIDIA_SMI:-nvidia-smi}" # the selftest points this at a fake
if ! command -v "$smi" > /dev/null 2>&1; then
  echo "gpu-preflight: NOT RUN: no nvidia-smi on this host"
  exit 3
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
    echo "gpu-preflight: NOT RUN: nvidia-smi did not give a memory clock: $line"
    exit 3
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
echo "gpu-preflight: $n readings over ${secs} s on GPU $gpu; lowest memory clock ${worst} MHz (${pstate}, max ${maxmem} MHz); threshold ${min} MHz"
if [ "$low" -eq 0 ]; then
  echo "gpu-preflight: PASS"
  exit 0
fi
echo "gpu-preflight: REFUSED: the GPU memory clock was ${worst} MHz on ${low} of ${n} readings, below the ${min} MHz this host needs."
echo "  At that clock the render misses its deadline on about half of all frames and the graphic is off air most of the time."
echo "  Start the GPU keep-alive (bash scripts/hil/gpu-keepalive.sh, or its unit; docs/RUNBOOK.md 2.8a), wait 5 s, run this again."
if [ "$report" -eq 1 ]; then
  exit 0
fi
exit 4
