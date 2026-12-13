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
#                                [--no-record] [--list]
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
#
# Exit: 0 PASS (the core ran its frames, the output was received for the same
# span with frame count and order intact, no wrong-format ticks); 1 FAIL (a
# check failed; the report says which); 2 usage or build error; 3 NOT RUN
# (NDI runtime or plugin missing, or no sender to receive).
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
set -euo pipefail

minutes=""
source_arg="${NOTELE_NDI_SOURCE:-}"
out_name="noTele loop"
report_dir=""
record=1
list_only=0
while [ $# -gt 0 ]; do
  case "$1" in
    --minutes) minutes="$2"; shift 2 ;;
    --source) source_arg="$2"; shift 2 ;;
    --out-name) out_name="$2"; shift 2 ;;
    --report-dir) report_dir="$2"; shift 2 ;;
    --no-record) record=0; shift ;;
    --list) list_only=1; shift ;;
    -h|--help) sed -n '2,38p' "$0"; exit 0 ;;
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
core_rc=0
"$video" --config "$cfg" --ndi-source "$source_arg" 2>&1 | tee -a "$log" || core_rc=${PIPESTATUS[0]}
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
check "core exit"          "$core_rc" "exit $core_rc"
check "frames_out"         "$(rc [ "$frames_out" = "$frames" ])" "$frames_out of $frames"
check "input_wrong_format" "$(rc [ "${wrong:-1}" = "0" ])" "$wrong"
check "input_no_signal"    "$(rc [ "${nosig:-999999}" -le 180 ])" "$nosig (<= 180)"
depth=$(grep -o '"input: NDI[^"]*' "$summary" | head -1 || true)
check "bit depth labelled" "$(rc grep -q -e '8-bit source' -e '10-bit source' <<<"$depth")" "$depth"
check "ancillary reported" "$(rc grep -q 'no ancillary data over NDI' "$summary")" "SPEC §6.4"
if [ "$record" -eq 1 ]; then
  check "record-ndi (output received, count and order)" "$rec_rc" "exit $rec_rc, clip $clip"
fi
say "evidence: $( [ -n "${NOTELE_EVIDENCE:-}" ] && echo "$NOTELE_EVIDENCE" || echo developer ); report $report_dir"
if [ "$fail" -eq 0 ]; then say "ndi-loop: PASS"; exit 0; fi
say "ndi-loop: FAIL"
exit 1
