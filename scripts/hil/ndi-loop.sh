#!/usr/bin/env bash
# scripts/hil/ndi-loop.sh: the NDI loop (card M4-07, T-NDI target rows,
# docs/ACCEPTANCE.md). The video core receives a live NDI sender, runs at
# house timing (1080p59.94) and sends its output as a new NDI sender; a
# second receiver (notele-tools record-ndi) records that output for the
# same span and checks frame count and order. Without the NDI runtime the
# script reports NOT RUN (exit 3) and names what is missing: the live-sender
# rows stay pending until the runtime is installed on the target (installing
# it means accepting NDI's licence; that is Caleb's).
#
# Usage: scripts/hil/ndi-loop.sh --minutes <n> [--source <name|ndi://host:port>]
#                                [--out-name <name>] [--report-dir <dir>]
#                                [--no-record] [--list] [--gpu-gate <control.toml>]
#                                [--reselect <name|ndi://host:port>] [--reselect-at <s>]
#   --minutes     how long the core runs (frames = minutes * 60 * 60000/1001)
#   --source      the sender to receive; default $NOTELE_NDI_SOURCE, else the
#                 first sender discovery finds that is not our own output
#   --out-name    the NDI name of the core's output sender (default
#                 "noTele loop"); the runtime prefixes the machine name
#   --report-dir  where summary.json, frames.csv, the recorded clip and this
#                 script's ndi-loop.txt go (default $NOTELE_REPORTS/ndi-loop/<run>,
#                 else target/notele-reports/ndi-loop/<run>)
#   --no-record   run the core only (no second receiver, no clip)
#   --list        print what discovery finds and exit
#   --reselect    mid-run, re-select the input to this second sender over the
#                 control socket (notele-video --control), then back to the
#                 first; each time the core must keep its pid and run id and
#                 pictures must return (T-NDI re-select row)
#   --reselect-at seconds into the run of the first re-select (default 60,
#                 or a third of the run if shorter); the switch back comes
#                 30 s later
#   --gpu-gate    a notele-control config with a [gpu] table (default
#                 $NOTELE_CONTROL_CONFIG): run scripts/hil/gpu-preflight.sh
#                 against its min_mem_clock_mhz first and refuse (exit 4)
#                 below it or when the clock cannot be read; a config
#                 without a [gpu] watch, or no --gpu-gate, only records it
#
# Exit: 0 PASS (the core ran its frames, the output was received for the same
# span with frame count and order intact, no wrong-format ticks); 1 FAIL (a
# check failed; the report says which); 2 usage or build error; 3 NOT RUN
# (NDI runtime or plugin missing, or no sender to receive); 4 REFUSED (the
# GPU memory clock is below the --gpu-gate threshold or cannot be read,
# D-058).
#
# Checks (T-NDI, T-INPUT NDI variant, T-AV NDI variant; developer evidence
# until run on NDI-LIVE):
#   frames_out == frames requested            the core kept house timing
#   input_wrong_format == 0                   the sender was 1080p59.94 throughout
#   input_no_signal <= 3 * 60 (3 s)            start-up and the odd slip only
#   notes name the bit depth                  "8-bit source" or "10-bit source" (D-017)
#   notes say "no ancillary data over NDI"    SPEC §6.4, reported not faked
#   record-ndi exit 0 on the output sender    frame count and order intact
#                                            downstream (lost frames are its exit 1)
# With --reselect, also (per switch, to the second sender and back):
#   select accepted                           notele-video --control ... select exit 0
#   same pid, same run id                     the core was not restarted (D-019)
#   pictures return within 10 s               input_signal=valid with no new
#                                            no-signal or wrong-format ticks over 1 s
#   ndi input selects >= 3                    the report counts both switches
# The stop/restart and format-change rows are manual: docs/RUNBOOK.md
# "NDI live-sender checklist".
set -euo pipefail

minutes=""
source_arg="${NOTELE_NDI_SOURCE:-}"
out_name="noTele loop"
report_dir=""
record=1
list_only=0
reselect=""
reselect_at=""
gpu_gate="${NOTELE_CONTROL_CONFIG:-}"
while [ $# -gt 0 ]; do
  case "$1" in
    --minutes) minutes="$2"; shift 2 ;;
    --source) source_arg="$2"; shift 2 ;;
    --out-name) out_name="$2"; shift 2 ;;
    --report-dir) report_dir="$2"; shift 2 ;;
    --no-record) record=0; shift ;;
    --list) list_only=1; shift ;;
    --reselect) reselect="$2"; shift 2 ;;
    --reselect-at) reselect_at="$2"; shift 2 ;;
    --gpu-gate) gpu_gate="$2"; shift 2 ;;
    -h|--help) sed -n '2,61p' "$0"; exit 0 ;;
    *) echo "ndi-loop: unknown argument: $1" >&2; exit 2 ;;
  esac
done
if [ "$list_only" -eq 0 ] && [ -z "$minutes" ]; then
  echo "ndi-loop: --minutes is required" >&2
  exit 2
fi

cd "$(dirname "$0")/../.."
run="${NOTELE_RUN:-$(date -u +%Y%m%dT%H%M%SZ)-$(git rev-parse --short=12 HEAD)}"
if [ -z "$report_dir" ]; then
  base="${NOTELE_REPORTS:-${NOTELE_DATA:+$NOTELE_DATA/reports}}"
  base="${base:-${CARGO_TARGET_DIR:-$PWD/target}/notele-reports}"
  report_dir="$base/ndi-loop/$run"
fi
mkdir -p "$report_dir"
log="$report_dir/ndi-loop.txt"
say() { echo "$*" | tee -a "$log"; }
say "ndi-loop: run $run, host $(uname -s) $(uname -m), $(date -u +%FT%TZ)"

say "--- build (notele-engine and notele-tools, --features ndi, release)"
cargo build -q --release -p notele-engine --features ndi --bin notele-video
cargo build -q --release -p notele-tools --features ndi
video="${CARGO_TARGET_DIR:-target}/release/notele-video"
tools="${CARGO_TARGET_DIR:-target}/release/notele-tools"

say "--- discovery (notele-video --ndi-list)"
list_rc=0
list_out=$("$video" --ndi-list --wait-ms 3000 2>&1) || list_rc=$?
say "$list_out"
case "$list_rc" in
  0) ;;
  2) say "ndi-loop: NOT RUN: $(echo "$list_out" | tail -1)"
     say "ndi-loop: the live-sender rows of T-NDI are pending the NDI runtime on this host (licence acceptance is Caleb's)."
     exit 3 ;;
  *) say "ndi-loop: --ndi-list failed with exit $list_rc"; exit 2 ;;
esac
if [ "$list_only" -eq 1 ]; then
  exit 0
fi

if [ -z "$source_arg" ]; then
  # First sender that is not our own output (a previous run's sender may
  # still be announced for a while).
  source_arg=$(echo "$list_out" | grep -v "^NDI available" | grep -v "($out_name)" | head -1 | cut -f1 || true)
fi
if [ -z "$source_arg" ]; then
  say "ndi-loop: NOT RUN: no NDI sender to receive (give --source <name|ndi://host:port>)"
  exit 3
fi
say "source: $source_arg"
say "output sender: $out_name"

# GPU memory-clock gate (card t_18ac951a, D-058): this loop runs the video
# core only, but its numbers are read as "the host keeps time", and on the
# first-use workstation a slow GPU memory clock is the difference between a
# show and a logo that keeps vanishing. With a threshold (--gpu-gate or
# NOTELE_CONTROL_CONFIG naming a control config with [gpu]) a slow clock
# refuses the run (exit 4); without one the clock is recorded.
#
# gpu_gate_check <control.toml>: runs the preflight and returns this
# script's exit for it, 0 to go on. A config without a [gpu] watch (preflight
# NOT RUN) goes on; a clock below the threshold (REFUSED) or one that cannot
# be read (INCONCLUSIVE: no nvidia-smi, no memory clock) refuses, since the
# operator asked for a gate (review r1 of card t_18ac951a). The selftest
# (gpu-preflight-selftest.sh) runs this function from this file.
gpu_gate_check() {
  local rc=0 out
  out=$(bash "${GPU_PREFLIGHT:-scripts/hil/gpu-preflight.sh}" --config "$1" 2>&1) || rc=$?
  say "$out"
  case "$rc" in
    0) return 0 ;;
    3) say "ndi-loop: no GPU gate: $1 has no [gpu] watch, so the clock is only recorded"; return 0 ;;
    4) say "ndi-loop: REFUSED: GPU memory clock below the host threshold (above)"; return 4 ;;
    5) say "ndi-loop: REFUSED: the GPU memory clock could not be read, so the gate cannot pass (above)"; return 4 ;;
    *) say "ndi-loop: gpu-preflight failed with exit $rc"; return 2 ;;
  esac
}
if [ -n "$gpu_gate" ]; then
  gate_rc=0
  gpu_gate_check "$gpu_gate" || gate_rc=$?
  if [ "$gate_rc" -ne 0 ]; then
    exit "$gate_rc"
  fi
elif command -v nvidia-smi > /dev/null 2>&1; then
  say "gpu (no threshold; give --gpu-gate <control.toml>): $(nvidia-smi --query-gpu=pstate,clocks.mem,clocks.max.mem --format=csv,noheader 2>&1 | head -1)"
fi

frames=$(( minutes * 60 * 60000 / 1001 ))
say "frames: $frames ($minutes min at 59.94)"
sock="${TMPDIR:-/tmp}/notele-ndi-loop-$$.sock"
cfg="$report_dir/notele-video.toml"
cat > "$cfg" <<EOF
# written by scripts/hil/ndi-loop.sh for run $run
mode = "realtime"
frames = $frames
shm_prefix = "ndiloop"

[input]
kind = "ndi"
audio_channels = 2

[output]
kind = "ndi"
name = "$out_name"

[layers]
source = "none"

[control]
socket = "$sock"

[report]
dir = "$report_dir"
EOF

rec_pid=""
rec_log="$report_dir/record-ndi.txt"
clip="$report_dir/loop.mov"
if [ "$record" -eq 1 ]; then
  # The output sender appears once the core starts; record-ndi waits for
  # it (connect timeout) and records the same span less the start-up.
  rec_frames=$(( frames - 10 * 60 ))
  if [ "$rec_frames" -lt 600 ]; then rec_frames=600; fi
  host=$(hostname -s | tr '[:lower:]' '[:upper:]')
  (
    sleep 5
    "$tools" record-ndi --source "$host ($out_name)" --out "$clip" --frames "$rec_frames" \
      --connect-timeout 60 --clock timestamp --overwrite --keep-failed
  ) > "$rec_log" 2>&1 &
  rec_pid=$!
  say "record-ndi: receiving \"$host ($out_name)\" for $rec_frames frames (pid $rec_pid)"
fi

say "--- video core"
core_log="$report_dir/notele-video.txt"
"$video" --config "$cfg" --ndi-source "$source_arg" > "$core_log" 2>&1 &
core_pid=$!
say "notele-video pid $core_pid, control socket $sock"

# --reselect: the T-NDI re-select row, driven over the control socket.
reselect_log=()
ctl() { "$video" --control "$sock" "$@"; }
# A missing field is empty, never a failure: under `set -e -o pipefail` a
# grep with no match in `x=$(field ...)` would end the script before the
# verdict (status unreachable).
field() { { grep "^$1=" || true; } | head -1 | cut -d= -f2-; }
note() { reselect_log+=("$1|$2|$3"); }  # name|0 pass, 1 fail|detail
reselect_to() { # target, run id before
  local target="$1" run0="$2" out st1="" st2="" ok=1
  if out=$(ctl select "$target" 2>&1); then
    note "select \"$target\" accepted" 0 "exit 0"
  else
    note "select \"$target\" accepted" 1 "$(echo "$out" | tail -1)"
    return
  fi
  echo "$out" >> "$log"
  # Pictures return: valid input with no new no-signal or wrong-format
  # ticks over one second, within 10 s of the select.
  sleep 2
  for _ in $(seq 1 8); do
    st1=$(ctl status 2>/dev/null || true)
    sleep 1
    st2=$(ctl status 2>/dev/null || true)
    if [ "$(field input_signal <<<"$st2")" = "valid" ] \
      && [ "$(field input_no_signal <<<"$st1")" = "$(field input_no_signal <<<"$st2")" ] \
      && [ "$(field input_wrong_format <<<"$st1")" = "$(field input_wrong_format <<<"$st2")" ]; then
      ok=0
      break
    fi
  done
  note "pictures return after \"$target\"" "$ok" "input_signal=$(field input_signal <<<"$st2"), no_signal=$(field input_no_signal <<<"$st2")"
  # An empty run id (status unreachable before or after the switch) is a
  # FAIL: two empty ids compare equal, and the row must not claim a check
  # it never made.
  local same=1 run1 detail
  run1=$(field run <<<"$st2")
  if [ -z "$run0" ] || [ -z "$run1" ]; then
    detail="status unreachable (run before '${run0}', after '${run1}')"
  else
    detail="pid $core_pid, run $run1 (was $run0)"
    if kill -0 "$core_pid" 2>/dev/null && [ "$run1" = "$run0" ]; then same=0; fi
  fi
  note "same pid and run after \"$target\"" "$same" "$detail"
}
if [ -n "$reselect" ]; then
  run_s=$(( minutes * 60 ))
  at="${reselect_at:-60}"
  if [ "$at" -gt $(( run_s / 3 )) ] && [ -z "$reselect_at" ]; then at=$(( run_s / 3 )); fi
  if [ $(( at + 50 )) -gt "$run_s" ]; then
    say "ndi-loop: --reselect needs the run to last --reselect-at + 50 s (give more --minutes)"
    kill "$core_pid" 2>/dev/null || true
    exit 2
  fi
  for _ in $(seq 1 300); do [ -S "$sock" ] && break; sleep 0.1; done
  sleep "$at"
  st0=$(ctl status 2>&1) || true
  run0=$(field run <<<"$st0")
  say "--- re-select at ${at}s: run $run0, to \"$reselect\" and back to \"$source_arg\""
  reselect_to "$reselect" "$run0"
  sleep 30
  reselect_to "$source_arg" "$run0"
fi

core_rc=0
wait "$core_pid" || core_rc=$?
tee -a "$log" < "$core_log"
say "notele-video exit $core_rc"

rec_rc=0
if [ -n "$rec_pid" ]; then
  wait "$rec_pid" || rec_rc=$?
  say "--- record-ndi exit $rec_rc"
  tee -a "$log" < "$rec_log" >/dev/null
  tail -5 "$rec_log" | tee -a "$log"
fi

say "--- checks"
summary="$report_dir/summary.json"
fail=0
check() { # name, condition (0 = pass), detail
  if [ "$2" -eq 0 ]; then say "PASS  $1  $3"; else say "FAIL  $1  $3"; fi
  [ "$2" -eq 0 ] || fail=1
}
rc() { "$@" && echo 0 || echo 1; }
num() { grep -o "\"$1\": *[0-9]*" "$summary" | head -1 | grep -o '[0-9]*$' || echo ""; }
if [ ! -f "$summary" ]; then
  say "FAIL  summary.json missing (core exit $core_rc)"
  exit 1
fi
frames_out=$(num frames_out)
wrong=$(num input_wrong_format)
nosig=$(num input_no_signal)
# Each re-select may hold no signal while the new receiver connects.
nosig_max=180
if [ -n "$reselect" ]; then nosig_max=$(( 180 * 3 )); fi
check "core exit"          "$core_rc" "exit $core_rc"
check "frames_out"         "$(rc [ "$frames_out" = "$frames" ])" "$frames_out of $frames"
check "input_wrong_format" "$(rc [ "${wrong:-1}" = "0" ])" "$wrong"
check "input_no_signal"    "$(rc [ "${nosig:-999999}" -le "$nosig_max" ])" "$nosig (<= $nosig_max)"
depth=$(grep -o '"input: NDI[^"]*' "$summary" | head -1 || true)
check "bit depth labelled" "$(rc grep -q -e '8-bit source' -e '10-bit source' <<<"$depth")" "$depth"
check "ancillary reported" "$(rc grep -q 'no ancillary data over NDI' "$summary")" "SPEC §6.4"
if [ -n "$reselect" ]; then
  for r in "${reselect_log[@]}"; do
    check "reselect: ${r%%|*}" "$(echo "$r" | cut -d'|' -f2)" "$(echo "$r" | cut -d'|' -f3-)"
  done
  selects=$(grep -o '[0-9]* selects' "$summary" | head -1 | grep -o '^[0-9]*' || echo 0)
  check "reselect: ndi input selects >= 3" "$(rc [ "${selects:-0}" -ge 3 ])" "$selects selects"
fi
if [ "$record" -eq 1 ]; then
  check "record-ndi (output received, count and order)" "$rec_rc" "exit $rec_rc, clip $clip"
fi
say "evidence: $( [ -n "${NOTELE_EVIDENCE:-}" ] && echo "$NOTELE_EVIDENCE" || echo developer ); report $report_dir"
if [ "$fail" -eq 0 ]; then say "ndi-loop: PASS"; exit 0; fi
say "ndi-loop: FAIL"
exit 1
