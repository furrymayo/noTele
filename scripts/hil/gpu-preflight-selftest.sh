#!/usr/bin/env bash
# scripts/hil/gpu-preflight-selftest.sh: checks gpu-preflight.sh's verdicts
# against a fake nvidia-smi, so the PASS, REFUSED and NOT RUN paths and the
# [gpu] config reading are proven on any host (card t_18ac951a, D-058).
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
case_ "no nvidia-smi: NOT RUN"   3 "no nvidia-smi" "$p5"       "$work/nobin/nvidia-smi" -- --min-mhz 6000 --for 1
case_ "unreadable: NOT RUN"      3 "did not give a memory clock" "No devices were found" "$fake" -- --min-mhz 6000 --for 1
case_ "no threshold: usage"      2 "give --min-mhz" "$p0"      "$fake" -- --for 1
case_ "bad number: usage"        2 "whole number" "$p0"        "$fake" -- --min-mhz 6k

if [ "$fails" -ne 0 ]; then
  echo "gpu-preflight-selftest: $fails case(s) failed"
  exit 1
fi
echo "gpu-preflight-selftest: all cases pass"
