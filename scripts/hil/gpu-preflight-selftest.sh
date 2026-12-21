#!/usr/bin/env bash
# scripts/hil/gpu-preflight-selftest.sh: checks gpu-preflight.sh's verdicts
# against a fake nvidia-smi, so the PASS, REFUSED, INCONCLUSIVE and NOT RUN
# paths, the window and the [gpu] config reading are proven on any host, and
# ndi-loop.sh's --gpu-gate decision on each verdict (card t_18ac951a, D-058).
# Exit 0 when every case gives the expected exit code and words, 1 otherwise.
set -euo pipefail

here=$(cd "$(dirname "$0")" && pwd)
gate="$here/gpu-preflight.sh"
work=$(mktemp -d "${TMPDIR:-/tmp}/gpu-preflight-selftest.XXXXXX")
trap 'rm -rf "$work"' EXIT
mkdir -p "$work/bin" "$work/nobin"

# The fake answers with the lines in $FAKE_SMI_LINES, one per call (the last
# repeats), as `--format=csv,noheader,nounits` would.
cat > "$work/bin/nvidia-smi" <<'EOF'
#!/usr/bin/env bash
n=$(cat "$FAKE_SMI_COUNT" 2>/dev/null || echo 0)
echo $((n + 1)) > "$FAKE_SMI_COUNT"
i=0
last=""
while IFS= read -r l; do
  last=$l
  if [ "$i" -eq "$n" ]; then
    echo "$l"
    exit 0
  fi
  i=$((i + 1))
done < "$FAKE_SMI_LINES"
echo "$last"
EOF
chmod +x "$work/bin/nvidia-smi"

cat > "$work/control.toml" <<'EOF'
format = "notele-control"
schema_version = 1

[gpu]
sampler = "nvidia-smi"   # the only reader
min_mem_clock_mhz = 6000 # first-use workstation: steps 405/810/5001/6501
device = 0

[status]
shm_prefix = "ntl"
EOF
cat > "$work/none.toml" <<'EOF'
format = "notele-control"
schema_version = 1
[gpu]
sampler = "none"
EOF
cat > "$work/settle.toml" <<'EOF'
format = "notele-control"
schema_version = 1
[gpu]
sampler = "nvidia-smi"
min_mem_clock_mhz = 6000
settle_ms = 1500 # a short window keeps the selftest quick: 2 s
EOF

fails=0
# case <name> <want exit> <want text> <smi lines (\n-separated)> <nvidia-smi> -- <gate args...>
case_() {
  local name="$1" want="$2" text="$3" lines="$4" smi="$5"
  shift 6
  printf '%b\n' "$lines" > "$work/lines"
  rm -f "$work/count"
  local out rc=0
  out=$(FAKE_SMI_LINES="$work/lines" FAKE_SMI_COUNT="$work/count" \
    NVIDIA_SMI="$smi" bash "$gate" "$@" 2>&1) || rc=$?
  if [ "$rc" -eq "$want" ] && [[ "$out" == *"$text"* ]]; then
    echo "ok   $name (exit $rc)"
  else
    echo "FAIL $name: exit $rc (want $want), output:"
    # shellcheck disable=SC2001  # indent every line
    echo "$out" | sed 's/^/     /'
    fails=$((fails + 1))
  fi
}

fake="$work/bin/nvidia-smi"
p0="6500, 6501, P0, 37.18, 3"
p5="810, 6501, P5, 20.03, 2"
case_ "fast clock passes"        0 "PASS"     "$p0"        "$fake" -- --min-mhz 6000 --for 1
case_ "slow clock is refused"    4 "REFUSED: the GPU memory clock was 810 MHz" "$p5" "$fake" -- --min-mhz 6000 --for 1
case_ "refusal says what to do"  4 "gpu-keepalive.sh" "$p5"     "$fake" -- --min-mhz 6000 --for 1
case_ "one slow reading refuses" 4 "on 1 of"  "$p0\n$p5\n$p0" "$fake" -- --min-mhz 6000 --for 2
case_ "threshold from config"    4 "threshold 6000 MHz" "$p5"  "$fake" -- --config "$work/control.toml" --for 1
case_ "config, fast clock"       0 "PASS"     "$p0"        "$fake" -- --config "$work/control.toml" --for 1
case_ "--min-mhz beats config"   0 "threshold 800 MHz" "$p5"   "$fake" -- --config "$work/control.toml" --min-mhz 800 --for 1
case_ "--report never refuses"   0 "REFUSED"  "$p5"        "$fake" -- --min-mhz 6000 --for 1 --report
case_ "sampler none: NOT RUN"    3 "no [gpu] watch" "$p5"      "$fake" -- --config "$work/none.toml"
case_ "no nvidia-smi: INCONCLUSIVE" 5 "INCONCLUSIVE: no nvidia-smi" "$p5" "$work/nobin/nvidia-smi" -- --min-mhz 6000 --for 1
case_ "unreadable: INCONCLUSIVE" 5 "did not give a memory clock" "No devices were found" "$fake" -- --min-mhz 6000 --for 1
case_ "--report: still INCONCLUSIVE" 5 "INCONCLUSIVE" "No devices were found" "$fake" -- --min-mhz 6000 --for 1 --report
case_ "no threshold: usage"      2 "give --min-mhz" "$p0"      "$fake" -- --for 1
case_ "bad number: usage"        2 "whole number" "$p0"        "$fake" -- --min-mhz 6k
case_ "zero window: usage"       2 "at least 1 s" "$p0"        "$fake" -- --min-mhz 6000 --for 0
# The window (review r1 of card t_18ac951a): long enough to see through the
# driver's start-up P0. The fake answers once per call; the gate reads every
# 0.5 s, so a start-up P0 of 3 s is six fast readings, then 810 MHz.
startup="$p0\n$p0\n$p0\n$p0\n$p0\n$p0\n$p5"
case_ "default window is 10 s"   4 "over 10 s on" "$startup"   "$fake" -- --min-mhz 6000
case_ "window from settle_ms"    0 "over 2 s on" "$p0"         "$fake" -- --config "$work/settle.toml"
case_ "start-up P0 is seen through" 4 "REFUSED" "$startup"      "$fake" -- --config "$work/control.toml"
case_ "short --for says so"      0 "shorter than the 10 s" "$p0" "$fake" -- --min-mhz 6000 --for 1
case_ "short --for passes start-up P0 (why the default is long)" 0 "PASS" "$startup" "$fake" -- --min-mhz 6000 --for 2

# ndi-loop.sh --gpu-gate: its own gpu_gate_check, read from ndi-loop.sh, on
# each preflight verdict. Only a config without a [gpu] watch goes on; an
# unreadable clock refuses like a slow one (review r1 of card t_18ac951a).
fn=$(awk '/^gpu_gate_check\(\) \{/{f=1} f{print} f&&/^}/{exit}' "$here/ndi-loop.sh")
case "$fn" in
  *"gpu_gate_check()"*) ;;
  *) echo "gpu-preflight-selftest: gpu_gate_check not found in ndi-loop.sh" >&2; exit 1 ;;
esac
eval "$fn"
# shellcheck disable=SC2329  # used by the eval'd gpu_gate_check
say() { echo "$*"; }
export GPU_PREFLIGHT="$gate"
gate_case() {
  local name="$1" want="$2" text="$3" lines="$4" smi="$5" cfg="$6"
  printf '%b\n' "$lines" > "$work/lines"
  rm -f "$work/count"
  local out rc=0
  out=$(FAKE_SMI_LINES="$work/lines" FAKE_SMI_COUNT="$work/count" \
    NVIDIA_SMI="$smi" gpu_gate_check "$cfg" 2>&1) || rc=$?
  if [ "$rc" -eq "$want" ] && [[ "$out" == *"$text"* ]]; then
    echo "ok   ndi-loop gate: $name (exit $rc)"
  else
    echo "FAIL ndi-loop gate: $name: exit $rc (want $want), output:"
    # shellcheck disable=SC2001  # indent every line
    echo "$out" | sed 's/^/     /'
    fails=$((fails + 1))
  fi
}
gate_case "fast clock goes on"      0 "PASS" "$p0" "$fake" "$work/settle.toml"
gate_case "slow clock refuses"      4 "ndi-loop: REFUSED: GPU memory clock below" "$p5" "$fake" "$work/settle.toml"
gate_case "no nvidia-smi refuses"   4 "could not be read" "$p5" "$work/nobin/nvidia-smi" "$work/settle.toml"
gate_case "unreadable refuses"      4 "could not be read" "No devices were found" "$fake" "$work/settle.toml"
gate_case "no [gpu] watch goes on"  0 "no GPU gate" "$p5" "$work/nobin/nvidia-smi" "$work/none.toml"
gate_case "broken config: error"    2 "failed with exit 2" "$p0" "$fake" "$work/missing.toml"

if [ "$fails" -ne 0 ]; then
  echo "gpu-preflight-selftest: $fails case(s) failed"
  exit 1
fi
echo "gpu-preflight-selftest: all cases pass"
