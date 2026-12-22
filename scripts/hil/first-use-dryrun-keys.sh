#!/usr/bin/env bash
# scripts/hil/first-use-dryrun-keys.sh: press the operator's keys against a
# running scripts/hil/first-use-dryrun.sh session from a second terminal, at
# the times an operator would, with curl in place of the Stream Deck, and log
# each answer (docs/RUNBOOK.md §6). Used to rehearse the dry run without an
# operator; the keys are Companion's (docs/control/COMPANION.md).
#
# Usage: scripts/hil/first-use-dryrun-keys.sh refuse|show|restart [--port <n>]
#   refuse   (a --no-keepalive session) TAKE 3 s after the render connects,
#            again 15 s and 30 s later, then SEEN: every TAKE is refused
#   show     TAKE once control says TAKE is ready, then OUT, TAKE, CLEAN,
#            TAKE while clean (refused: clean_on), NORMAL, SEEN, TAKE
#   restart  show, then OUT, a render restart (--restart-render), TAKE 3 s
#            later (held: gpu_settling) and TAKE again once it is ready
# Environment: NOTELE_TOKEN_FILE (default ~/.config/notele/control.token).
# Exit: 0 the sequence was sent (the answers are in the log, not judged here);
# 2 usage, or the session's API never answered.
set -euo pipefail

seq_name="${1:-}"
shift || true
port=8750
while [ $# -gt 0 ]; do
  case "$1" in
    --port) port="$2"; shift 2 ;;
    *) echo "first-use-dryrun-keys: unknown argument: $1" >&2; exit 2 ;;
  esac
done
case "$seq_name" in refuse|show|restart) ;; *) awk 'NR > 1 && /^set -euo/ { exit } NR > 1' "$0" >&2; exit 2 ;; esac
cd "$(dirname "$0")/../.."
token_file="${NOTELE_TOKEN_FILE:-$HOME/.config/notele/control.token}"
base="http://127.0.0.1:$port"

mark() { printf '%s %s\n' "$(date +%H:%M:%S.%3N)" "$*"; }
health() { curl -s -m 2 -H "Authorization: Bearer $(head -n 1 "$token_file" 2> /dev/null)" "$base/health" 2> /dev/null || true; }
key() { # <label> <path>
  local body code
  body=$(mktemp)
  code=$(curl -s -m 3 -o "$body" -w '%{http_code}' -X POST \
    -H "Authorization: Bearer $(head -n 1 "$token_file")" -H 'Content-Type: application/json' -d '{}' \
    "$base/api/v1/$2" || true)
  mark "$1 -> $code $(jq -c 'if .error then .error.code // .error else (.code // "ok") end' "$body" 2> /dev/null | cut -c1-120)"
  rm -f "$body"
}
wait_ready() { # TAKE ready: control answers, render connected, no take block
  local h
  for _ in $(seq 1 "$1"); do
    h=$(health)
    if [ -n "$h" ] && [ "$(jq -r '.render_connected' <<< "$h")" = true ] && [ "$(jq -r '.gpu_take_block // "none"' <<< "$h")" = none ]; then
      return 0
    fi
    sleep 0.5
  done
  return 1
}

# The render connects a few seconds into the session.
for _ in $(seq 1 240); do
  [ "$(health | jq -r '.render_connected' 2> /dev/null)" = true ] && break
  sleep 0.5
done
[ -n "$(health)" ] || { mark "the session's API never answered on $base"; exit 2; }
mark "render connected"
sleep 3
key "TAKE (3 s after the render connected)" take
if [ "$seq_name" = refuse ]; then
  sleep 15; key "TAKE (+18 s)" take
  sleep 15; key "TAKE (+33 s)" take
  key "SEEN" alarms/ack
  exit 0
fi
wait_ready 240 && mark "TAKE ready" || mark "TAKE never became ready"
key "TAKE" take; sleep 10
key "OUT" out; sleep 5
key "TAKE" take; sleep 10
key "CLEAN" output/clean; sleep 3
key "TAKE while clean" take
key "NORMAL" output/normal; sleep 2
key "SEEN" alarms/ack
key "TAKE" take; sleep 20
[ "$seq_name" = show ] && exit 0
key "OUT (before the render restart)" out; sleep 2
mark "render restart"; bash scripts/hil/first-use-dryrun.sh --restart-render
sleep 3; key "TAKE (3 s after the render restart)" take
sleep 2
wait_ready 120 && mark "TAKE ready again" || mark "TAKE never became ready again"
key "TAKE (after the re-arm)" take
exit 0
