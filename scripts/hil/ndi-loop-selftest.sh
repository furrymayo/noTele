#!/usr/bin/env bash
# scripts/hil/ndi-loop-selftest.sh: checks ndi-loop.sh's --reselect verdict
# rows (reselect_to) against a fake control client, so the pass and fail
# paths are proven without an NDI runtime or sender (card M4-07, review F8).
# The functions under test are read from ndi-loop.sh itself, from the
# `reselect_log=()` line to the end of `reselect_to`. Exit 0 when every
# case gives the expected rows, 1 otherwise.
set -euo pipefail

here=$(cd "$(dirname "$0")" && pwd)
script="$here/ndi-loop.sh"
fn=$(awk '/^reselect_log=\(\)/{f=1} f{print} f&&/^}/{exit}' "$script")
case "$fn" in
  *"reselect_to()"*) ;;
  *) echo "ndi-loop-selftest: reselect_to not found in $script" >&2; exit 1 ;;
esac
eval "$fn"

# The stubs and globals below are used by the eval'd reselect_to.
# shellcheck disable=SC2329
sleep() { :; }   # no waiting
# shellcheck disable=SC2034
log=/dev/null
# shellcheck disable=SC2034
core_pid=$$      # a live pid: this shell
mode=""
n=0
# shellcheck disable=SC2329
ctl() {
  case "$1" in
    select)
      [ "$mode" = refuse ] && { echo "refused: no such sender"; return 1; }
      echo "run=R1"; return 0 ;;
    status)
      n=$((n + 1))
      case "$mode" in
        ok|down-before) printf 'run=R1\ninput_signal=valid\ninput_no_signal=5\ninput_wrong_format=0\n' ;;
        nosig) printf 'run=R1\ninput_signal=no-signal\ninput_no_signal=%d\ninput_wrong_format=0\n' "$n" ;;
        restarted) printf 'run=R2\ninput_signal=valid\ninput_no_signal=5\ninput_wrong_format=0\n' ;;
        down|down-after) return 1 ;;
      esac ;;
  esac
}

fail=0
# mode | run id before | expected rows as "name-prefix=0|1" (0 pass, 1 fail)
expect() {
  local m="$1" r0="$2"; shift 2
  mode="$m"; n=0; reselect_log=()
  reselect_to "CAM 2" "$r0"
  local want row name got ok=1
  for want in "$@"; do
    name="${want%=*}"; got=""
    for row in "${reselect_log[@]}"; do
      case "$row" in "$name"*) got=$(cut -d'|' -f2 <<<"$row") ;; esac
    done
    if [ "$got" != "${want##*=}" ]; then ok=0; fi
  done
  if [ "${#reselect_log[@]}" -ne "$#" ]; then ok=0; fi
  if [ "$ok" -eq 1 ]; then echo "PASS  $m"; else echo "FAIL  $m"; fail=1; fi
  printf '        %s\n' "${reselect_log[@]}"
}

expect ok R1 'select=0' 'pictures=0' 'same pid=0'
expect nosig R1 'select=0' 'pictures=1' 'same pid=0'
expect restarted R1 'select=0' 'pictures=0' 'same pid=1'
expect refuse R1 'select=1'
# Status unreachable: an empty run id before or after the switch is a FAIL
# on the same-pid-and-run row, never a match of two empty strings.
expect down "" 'select=0' 'pictures=1' 'same pid=1'
expect down-after R1 'select=0' 'pictures=1' 'same pid=1'
expect down-before "" 'select=0' 'pictures=0' 'same pid=1'
for row in "${reselect_log[@]}"; do
  case "$row" in "same pid"*"status unreachable"*) ;; "same pid"*) echo "FAIL  detail does not say status unreachable: $row"; fail=1 ;; esac
done

if [ "$fail" -eq 0 ]; then echo "ndi-loop-selftest: PASS"; else echo "ndi-loop-selftest: FAIL"; fi
exit "$fail"
