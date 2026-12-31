#!/usr/bin/env bash
# scripts/hil/fault-inject-probe.sh: do the release binaries take the RT
# fault settings (D-075 qualification; scripts/crash-test.sh --rt-fault,
# scripts/hil/rt-fault-qual.sh)? Measurement tooling only.
#
# A build without `--features fault-inject` refuses `[fault]` in the core's
# config and `--fault-rt` on the render's command line at start-up ("needs a
# build with --features fault-inject"); a build from before the fault
# settings existed does not know them. This asks both binaries without
# starting either: the core gets a config that also holds an unknown key
# (so no build runs it; every problem of the file is reported at once), the
# render a venue that does not exist (so it stops before its GPU).
#
# Only a refusal is conclusive. A binary that does not refuse here has not
# been shown to have fault-inject (its start-up check may sit after what
# stops the probe): crash-test.sh's baseline starts both with a neutral
# fault setting and stops NOT RUN if either refuses it then.
#
# Usage: scripts/hil/fault-inject-probe.sh --bin-dir <dir>
# Exit: 0 neither binary refused; 2 usage; 3 a binary refused or does not
# know the settings (the line says which); 4 a binary is missing or the
# probe could not run.
set -euo pipefail

bin_dir=""
while [ $# -gt 0 ]; do
  case "$1" in
    --bin-dir) bin_dir="$2"; shift 2 ;;
    -h|--help) sed -n '2,24p' "$0"; exit 0 ;;
    *) echo "fault-inject-probe: unknown argument: $1" >&2; exit 2 ;;
  esac
done
[ -n "$bin_dir" ] || { echo "fault-inject-probe: --bin-dir is required" >&2; exit 2; }
for b in notele-video notele-render; do
  [ -x "$bin_dir/$b" ] || { echo "fault-inject-probe: $bin_dir/$b missing"; exit 4; }
done
command -v timeout > /dev/null 2>&1 || { echo "fault-inject-probe: timeout is not on PATH"; exit 4; }
work=$(mktemp -d "${TMPDIR:-/tmp}/notele-fault-probe.XXXXXX")
trap 'rm -rf "${work:?}"' EXIT
refusal="needs a build with --features fault-inject"
rc=0

cat > "$work/video-probe.toml" <<EOF
# scripts/hil/fault-inject-probe.sh: never a working config (the key below
# is unknown to every build), so no core starts from it.
fault_inject_probe_never_valid = true

[fault]
rt = "mix:sleep:1"
trigger = "$work/never-made"
EOF
out=$(timeout 10 "$bin_dir/notele-video" --config "$work/video-probe.toml" 2>&1 || true)
if grep -qF "$refusal" <<< "$out"; then
  echo "notele-video: refused: $(grep -m 1 -F "$refusal" <<< "$out")"
  rc=3
elif grep -qE "(^|[ :])fault(\.[a-z_]+)?: unknown key" <<< "$out"; then
  echo "notele-video: does not know [fault] (a build from before the fault settings): $(grep -m 1 -E "fault(\.[a-z_]+)?: unknown key" <<< "$out")"
  rc=3
elif grep -qF "fault_inject_probe_never_valid" <<< "$out"; then
  echo "notele-video: took [fault] (only the probe's own unknown key reported); its start checks again"
else
  echo "notele-video: no refusal, but not the answer the probe expects: $(head -n 3 <<< "$out" | tr '\n' ' ')"
fi

out=$(timeout 10 "$bin_dir/notele-render" --venue "$work/no-venue.toml" --shot probe --keyer "$work/no-keyer.toml" \
  --rt-priority 10 --fault-rt sleep:1 --fault-trigger "$work/never-made" 2>&1 || true)
if grep -qF "$refusal" <<< "$out"; then
  echo "notele-render: refused: $(grep -m 1 -F "$refusal" <<< "$out")"
  rc=3
elif grep -qE "unknown argument --fault-(rt|trigger)" <<< "$out"; then
  echo "notele-render: does not know --fault-rt (a build from before the fault settings)"
  rc=3
else
  echo "notele-render: no refusal on the command line ($(head -n 1 <<< "$out" | cut -c1-160)); its start checks again"
fi
exit "$rc"
