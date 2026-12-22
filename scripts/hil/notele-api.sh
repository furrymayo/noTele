#!/usr/bin/env bash
# scripts/hil/notele-api.sh: the operator's keys from a shell on the
# workstation, for when Companion is not set up yet (card t_6b752483). The
# operator dry run (first-use-dryrun.sh) prints this as its first way to take
# the logo; Companion's keys (docs/control/COMPANION.md) send the same
# requests.
#
#   bash scripts/hil/notele-api.sh take      TAKE    POST /api/v1/take
#   bash scripts/hil/notele-api.sh out       OUT     POST /api/v1/out
#   bash scripts/hil/notele-api.sh clean     CLEAN   POST /api/v1/output/clean
#   bash scripts/hil/notele-api.sh normal    NORMAL  POST /api/v1/output/normal
#   bash scripts/hil/notele-api.sh seen      SEEN    POST /api/v1/alarms/ack
#   bash scripts/hil/notele-api.sh health    the state in one line (below)
#   bash scripts/hil/notele-api.sh alarms    one line per alarm
#   bash scripts/hil/notele-api.sh state     GET /api/v1/state, as JSON
#
# A key prints what control answered (`accepted`, or `REFUSED <code>: <why>`,
# e.g. `REFUSED clean_on` for TAKE while CLEAN is on), then the one-line
# state: output mode, the logo (ON AIR, taken but held by the render's gate
# with the gate's word, or out), TAKE ready or held and why, the memory
# clock, render up or DOWN, and the alarm codes. Without an NDI monitor on
# another machine that line is the only view of what the output carries.
#
# The token is read from the file control uses (`NOTELE_TOKEN_FILE`, default
# ~/.config/notele/control.token) at each call and handed to curl on its
# standard input, so it is never in a process's arguments and never printed.
# Port: --port N or NOTELE_API_PORT (default 8750, the dry run's).
#
# Exit: 0 answered and accepted (or read); 1 control refused the key (409,
# 404 ...); 2 usage, no token or no curl/jq; 3 control not answering.
set -euo pipefail

port="${NOTELE_API_PORT:-8750}"
token_file="${NOTELE_TOKEN_FILE:-$HOME/.config/notele/control.token}"
cmd=""
while [ $# -gt 0 ]; do
  case "$1" in
    --port)
      [ $# -ge 2 ] || { echo "notele-api: --port needs a number" >&2; exit 2; }
      port="$2"; shift 2 ;;
    -h|--help) sed -n '2,30p' "$0" | sed 's/^# \{0,1\}//'; exit 0 ;;
    -*) echo "notele-api: unknown option $1" >&2; exit 2 ;;
    *) [ -z "$cmd" ] || { echo "notele-api: one key at a time" >&2; exit 2; }; cmd="$1"; shift ;;
  esac
done
case "$port" in ''|*[!0-9]*) echo "notele-api: --port needs a number, not \"$port\"" >&2; exit 2 ;; esac

case "$cmd" in
  take) path=/api/v1/take ;;
  out) path=/api/v1/out ;;
  clean) path=/api/v1/output/clean ;;
  normal) path=/api/v1/output/normal ;;
  seen) path=/api/v1/alarms/ack ;;
  health|alarms|state) path="" ;;
  *)
    echo "usage: bash scripts/hil/notele-api.sh take|out|clean|normal|seen|health|alarms|state [--port N]" >&2
    exit 2 ;;
esac

for t in curl jq; do
  command -v "$t" > /dev/null 2>&1 || { echo "notele-api: $t is not on PATH (docs/RUNBOOK.md §2.3)" >&2; exit 2; }
done
if [ ! -s "$token_file" ]; then
  echo "notele-api: no API token in $token_file (control makes none; the dry run makes one on first use)" >&2
  exit 2
fi
base="http://127.0.0.1:$port"

# call METHOD PATH: prints the body, then the HTTP code on its own last line.
# The token goes to curl as a config line on stdin, never on the command line.
call() {
  local tok
  tok=$(head -n 1 "$token_file" | tr -d '\r\n')
  if [ "$1" = POST ]; then
    printf 'header = "Authorization: Bearer %s"\n' "$tok" \
      | curl -s -m 3 --config - -X POST -H 'Content-Type: application/json' -d '{}' -w '\n%{http_code}' "$base$2"
  else
    printf 'header = "Authorization: Bearer %s"\n' "$tok" \
      | curl -s -m 3 --config - -w '\n%{http_code}' "$base$2"
  fi
}
# get PATH: the body of a 200, or nothing.
get() {
  local r
  r=$(call GET "$1" 2> /dev/null) || return 0
  [ "${r##*$'\n'}" = 200 ] && printf '%s\n' "${r%$'\n'*}"
  return 0
}

health_line() {
  local h g a
  h=$(get /api/v1/health)
  if [ -z "$h" ]; then
    echo "control API not answering on $base"
    return 3
  fi
  g=$(get /api/v1/graphics | jq -r '[.[]? | .name + " " + (if .on_air then "ON AIR" elif .taken then "taken, held (" + (.gate.word // "no gate yet") + ")" else "out" end)] | join(", ")' 2> /dev/null || true)
  a=$(get /api/v1/alarms | jq -r '[.alarms[]? | .code + " (" + .severity + ")"] | join(", ")' 2> /dev/null || true)
  jq -r --arg g "${g:-no show}" --arg a "${a:-none}" \
    '"output \(.output) | \($g) | TAKE \(if .gpu_take_block == null then "ready" else "held: " + .gpu_take_block end) | clock \(.gpu_mem_clock_mhz // "?") MHz | render \(if .render_connected then "up" else "DOWN" end) | alarms: \($a)"' <<< "$h"
}

case "$cmd" in
  health) health_line; exit $? ;;
  alarms)
    a=$(get /api/v1/alarms)
    [ -n "$a" ] || { echo "control API not answering on $base"; exit 3; }
    jq -r 'if (.alarms | length) == 0 then "no alarms" else .alarms[] | "\(.severity) \(.code): \(.message)" end' <<< "$a"
    exit 0 ;;
  state)
    s=$(get /api/v1/state)
    [ -n "$s" ] || { echo "control API not answering on $base"; exit 3; }
    jq . <<< "$s"
    exit 0 ;;
esac

r=$(call POST "$path" 2> /dev/null) || r=""
code="${r##*$'\n'}"
body="${r%$'\n'*}"
case "$code" in
  2??)
    echo "$cmd: accepted"
    health_line || true
    exit 0 ;;
  ''|000)
    echo "$cmd: control API not answering on $base"
    exit 3 ;;
  *)
    why=$(jq -r '.error | "\(.code): \(.message)"' <<< "$body" 2> /dev/null || echo "HTTP $code")
    echo "$cmd: REFUSED $why (HTTP $code)"
    health_line || true
    exit 1 ;;
esac
