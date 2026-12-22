#!/usr/bin/env bash
# scripts/hil/first-use-dryrun.sh: the operator dry run on the first-use
# workstation, in one command (docs/RUNBOOK.md §6, "Operator dry run";
# D-058). It starts, in order and with a line at each step:
#   1. the GPU keep-alive (scripts/hil/gpu-keepalive.sh), unless
#      --no-keepalive (the deliberate refusal run);
#   2. the picture source, the video core, the control process and the
#      render: NDI in, the fixed-pose render on the synthetic venue, NDI out;
#   3. the go-live gate (scripts/hil/gpu-preflight.sh), started with the
#      render so it watches through the driver's start-up fast clock;
#   4. the gate's verdict;
#   5. the settle window: it waits until control would accept TAKE
#      (`gpu_take_block` null in /health) and says how long that took;
#   6. the control API: it checks it answers, then prints the Companion
#      settings and the curl line of every key.
# Then it shows one status line every 5 s (memory clock, TAKE ready or why
# not, graphics on air, frames missed, alarms) until the session ends by
# itself after --minutes, stops everything it started, and prints the
# session's numbers (docs/RUNBOOK.md §6 lists them). With the test sender as
# the source it also receives its own NDI output for the whole session
# (scripts/hil/ndi-counter-latency.py) and prints the end-to-end latency, with
# the window it covers stated.
#
# Bench evidence, developer class, not an on-air claim: the hardwood keyer
# (M2-15) is not merged, so nothing keys under players, and there is no
# supervisor (M4-05), so a crash does not recover. Only the synthetic venue
# shows a graphic: a real camera is refused by the fixed-pose gate, and so is
# the first court delivery's venue (D-054). This script never sets a pose.
#
# Usage: scripts/hil/first-use-dryrun.sh [--minutes <n>] [--source syn|<NDI name>]
#                                        [--no-keepalive] [--lan] [--port <n>]
#                                        [--no-build] [--no-latency]
#        scripts/hil/first-use-dryrun.sh --restart-render
#        scripts/hil/first-use-dryrun.sh --stop
#   --minutes       session length (default 10); the video core stops by
#                   itself after it and the numbers are printed. Ctrl-C (or
#                   --stop) ends it early: everything is stopped, but the
#                   video core and render write their numbers only at a
#                   normal end, so an early stop has the clock and API logs only
#   --source        syn (default): the synthetic venue's clip, sent on this
#                   machine by scripts/hil/ndi-test-sender.py, the only
#                   picture on which the graphic can be drawn; or the name of
#                   another NDI sender (a real camera: the gate correctly
#                   refuses it and draws nothing)
#   --no-keepalive  do not start the keep-alive: the gate should say REFUSED
#                   and TAKE should be refused with the clock named; the
#                   session continues so the refusal can be seen
#   --lan           serve the API on every interface (Companion on another
#                   machine; the host firewall must allow the port), else on
#                   127.0.0.1 only
#   --port          API port (default 8750)
#   --no-build      use the release binaries as they are
#   --no-latency    do not receive the output to time it (the latency
#                   receiver is one more NDI receiver on this machine); it
#                   is off anyway for a --source other than syn, whose
#                   picture carries no frame counter
#   --restart-render  (from a second terminal, during a session) stop the
#                   render and start it again; control then holds TAKE for
#                   the settle window again (the gate re-arms)
#   --stop          (from a second terminal) end the running session early
#
# Environment: NOTELE_DATA (default ~/notele-data; the synthetic venue is
# read from $NOTELE_DATA/synvenue: venue/venue.toml, keyer.toml and
# <shot>/clip.mov), NOTELE_DRYRUN_SHOT (default med-a), NOTELE_TOKEN_FILE (the
# API's bearer token, default ~/.config/notele/control.token, made on first
# use, mode 600), CARGO_TARGET_DIR.
#
# Exit: 0 the session ran to its end; 2 usage, build or start error; 3 NOT RUN
# (no NDI runtime or plugin, no sender, no synthetic venue, not an NVIDIA
# host); 4 REFUSED (the keep-alive was started and the gate still refused,
# or could not read the clock: nothing is left running); 130 stopped early.
set -euo pipefail

minutes=10
source_arg=syn
keepalive=1
lan=0
port=8750
build=1
latency=1
action=run
while [ $# -gt 0 ]; do
  case "$1" in
    --minutes) minutes="$2"; shift 2 ;;
    --source) source_arg="$2"; shift 2 ;;
    --no-keepalive) keepalive=0; shift ;;
    --lan) lan=1; shift ;;
    --port) port="$2"; shift 2 ;;
    --no-build) build=0; shift ;;
    --no-latency) latency=0; shift ;;
    --restart-render) action=restart; shift ;;
    --stop) action=stop; shift ;;
    -h|--help) awk 'NR > 1 && /^set -euo/ { exit } NR > 1' "$0"; exit 0 ;;
    *) echo "first-use-dryrun: unknown argument: $1" >&2; exit 2 ;;
  esac
done
for v in "$minutes" "$port"; do
  if ! [[ "$v" =~ ^[0-9]+$ ]] || [ "$v" -lt 1 ]; then
    echo "first-use-dryrun: --minutes and --port take a whole number above 0" >&2
    exit 2
  fi
done

state="${XDG_RUNTIME_DIR:-${TMPDIR:-/tmp}}/notele-dryrun"
if [ "$action" != run ]; then
  if [ ! -f "$state/pid" ] || ! kill -0 "$(cat "$state/pid")" 2> /dev/null; then
    echo "first-use-dryrun: no session is running"
    exit 2
  fi
  if [ "$action" = restart ]; then
    kill -USR1 "$(cat "$state/pid")"
    echo "first-use-dryrun: render restart asked; watch the session's window"
  else
    kill -INT "$(cat "$state/pid")"
    echo "first-use-dryrun: stop asked"
  fi
  exit 0
fi

cd "$(dirname "$0")/../.."
repo=$PWD
data="${NOTELE_DATA:-$HOME/notele-data}"
syn="$data/synvenue"
shot="${NOTELE_DRYRUN_SHOT:-med-a}"
venue="$syn/venue/venue.toml"
keyer="$syn/keyer.toml"
clip="$syn/$shot/clip.mov"
token_file="${NOTELE_TOKEN_FILE:-$HOME/.config/notele/control.token}"
target="${CARGO_TARGET_DIR:-$repo/target}"
bin="$target/release"
run_id="$(date -u +%Y%m%dT%H%M%SZ)"
work="$data/dryrun/$run_id"
t0=$SECONDS
t0_ns=$(date +%s%N)
t0_epoch=${t0_ns:0:10}

say() { printf '%s\n' "$*" | tee -a "$work/session.txt"; }
step() { say ""; say "=== Step $1 of 6: $2   [$(date +%H:%M:%S), +$((SECONDS - t0)) s]"; }
die() { say "first-use-dryrun: $2"; exit "$1"; }

mkdir -p "$work/sock" "$work/report" "$work/gfx" "$work/shows"
say "first-use-dryrun: session $run_id, $(git rev-parse --short=12 HEAD), $minutes min, source $source_arg, keep-alive $([ "$keepalive" -eq 1 ] && echo on || echo "OFF (refusal run)")"
say "  work directory: $work"
say "  bench evidence, developer class, not an on-air claim: nothing keys under players (M2-15 not merged) and a crash does not recover (no supervisor, M4-05)"

# --- before anything starts: what this host needs ---------------------------
command -v nvidia-smi > /dev/null 2>&1 || die 3 "NOT RUN: no nvidia-smi (this is the first-use workstation's script)"
command -v jq > /dev/null 2>&1 || die 3 "NOT RUN: jq is needed to read the API"
if [ "$source_arg" = syn ]; then
  for f in "$venue" "$keyer" "$clip"; do
    [ -r "$f" ] || die 3 "NOT RUN: synthetic venue file missing: $f (docs/RUNBOOK.md §6)"
  done
else
  for f in "$venue" "$keyer"; do
    [ -r "$f" ] || die 3 "NOT RUN: synthetic venue file missing: $f (docs/RUNBOOK.md §6)"
  done
fi
if pgrep -u "$(id -u)" -x notele-video > /dev/null || pgrep -u "$(id -u)" -x notele-render > /dev/null; then
  die 2 "another notele-video or notele-render is running; stop it first (pgrep -a notele)"
fi
if [ ! -s "$token_file" ]; then
  mkdir -p "$(dirname "$token_file")"
  (umask 077; head -c 24 /dev/urandom | od -An -tx1 | tr -d ' \n' > "$token_file"; echo >> "$token_file")
  say "  made an API token in $token_file (Companion needs it once: see step 6)"
fi
if [ "$build" -eq 1 ]; then
  say "  building the release binaries (seconds when up to date; several minutes the first time)"
  cargo build -q --release -p notele-api --bin notele-control
  cargo build -q --release -p notele-render --features process --bin notele-render
  cargo build -q --release -p notele-engine --features ndi --bin notele-video
  cargo build -q --release -p notele-tools
fi
for b in notele-control notele-render notele-video notele-tools; do
  [ -x "$bin/$b" ] || die 2 "missing $bin/$b (run without --no-build)"
done

# --- everything this script starts is stopped on the way out ----------------
mkdir -p "$state"
echo $$ > "$state/pid"
ka_pid="" snd_pid="" vid_pid="" ctl_pid="" ren_pid="" gpu_pid="" mon_pid="" lat_pid=""
cleanup() {
  local rc=$?
  trap - EXIT INT TERM USR1
  for p in "$ren_pid" "$ctl_pid" "$vid_pid" "$snd_pid" "$mon_pid" "$lat_pid"; do
    [ -n "$p" ] && kill "$p" 2> /dev/null || true
  done
  sleep 1
  [ -n "$ka_pid" ] && kill "$ka_pid" 2> /dev/null || true
  # "After": 5 s past the keep-alive's stop, when the driver has let the
  # clock fall (it drops about 1.5 s after the last NVENC session closes).
  sleep 5
  [ -n "$gpu_pid" ] && kill "$gpu_pid" 2> /dev/null || true
  wait 2> /dev/null || true
  say "  memory clock after: $(nvidia-smi --query-gpu=pstate,clocks.mem --format=csv,noheader)"
  rm -f "$state/pid"
  exit "$rc"
}
trap cleanup EXIT
want_restart=0
trap 'want_restart=1' USR1
trap 'say ""; say "first-use-dryrun: stopping early (Ctrl-C or --stop): everything is being stopped; the video core and render write no numbers on an early stop"; exit 130' INT TERM

# GPU state every 0.5 s for the whole session, from before the keep-alive.
nvidia-smi --query-gpu=timestamp,pstate,clocks.mem,power.draw,utilization.gpu,encoder.stats.sessionCount \
  --format=csv,noheader -lms 500 > "$work/gpu.csv" 2>&1 &
gpu_pid=$!
say "  memory clock before: $(nvidia-smi --query-gpu=pstate,clocks.mem --format=csv,noheader)"

# --- 1. keep-alive -----------------------------------------------------------
step 1 "GPU keep-alive"
if [ "$keepalive" -eq 1 ]; then
  bash scripts/hil/gpu-keepalive.sh --check > /dev/null 2>&1 || die 3 "NOT RUN: $(bash scripts/hil/gpu-keepalive.sh --check 2>&1 | tail -n 1)"
  bash scripts/hil/gpu-keepalive.sh > "$work/keepalive.txt" 2>&1 &
  ka_pid=$!
  sleep 5
  kill -0 "$ka_pid" 2> /dev/null || die 2 "the keep-alive stopped at once: $(tail -n 3 "$work/keepalive.txt")"
  say "  running (pid $ka_pid); memory clock now $(nvidia-smi --query-gpu=pstate,clocks.mem --format=csv,noheader)"
else
  say "  NOT started, on purpose (--no-keepalive): the gate below should refuse and TAKE should be refused with the clock named"
fi

# --- 2. picture source, video core, control, render ---------------------------
step 2 "picture source, video core, control and render"
frames=$(( minutes * 60 * 60000 / 1001 ))
if [ "$source_arg" = syn ]; then
  out_name="noTele dryrun"
  snd_name="notele-syn-$run_id"
  python3 scripts/hil/ndi-test-sender.py "$clip" "$snd_name" 0 "$work/send.csv" > "$work/sender.txt" 2>&1 &
  snd_pid=$!
  say "  synthetic venue sender starting (decodes the clip first, about 10 s)"
  src=""
  for _ in $(seq 1 60); do
    kill -0 "$snd_pid" 2> /dev/null || die 3 "NOT RUN: the test sender stopped: $(tail -n 3 "$work/sender.txt")"
    if grep -q "sending as" "$work/sender.txt" 2> /dev/null; then
      list_rc=0
      list=$("$bin/notele-video" --ndi-list --wait-ms 2000 2>&1) || list_rc=$?
      [ "$list_rc" -eq 2 ] && die 3 "NOT RUN: $(echo "$list" | tail -n 1)"
      src=$(echo "$list" | grep -F "($snd_name)" | head -n 1 | cut -f1 || true)
      [ -n "$src" ] && break
    fi
    sleep 1
  done
  [ -n "$src" ] || die 3 "NOT RUN: the test sender never appeared in NDI discovery"
  say "  source: the synthetic venue clip ($shot), 1080p59.94, 8-bit (UYVY), looping"
else
  out_name="noTele dryrun"
  src="$source_arg"
  say "  source: the NDI sender you named (a real camera: the fixed-pose gate should refuse it and draw nothing)"
fi

"$bin/notele-tools" testimage --seed 1 --out "$work/gfx/test-1.png" > "$work/testimage.txt"
sha=$(sha256sum "$work/gfx/test-1.png" | cut -d' ' -f1)
cat > "$work/gfx/dryrun-graphics.toml" <<EOF
# written by scripts/hil/first-use-dryrun.sh: one test image on the floor,
# inside the synthetic $shot shot's evidenced region.
format = "notele-graphics"
schema_version = 1
sport = "basketball"

[[image]]
id = "test-1"
path = "test-1.png"
sha256 = "$sha"

[[graphic]]
id = 1301
name = "dryrun_logo"
plane = "under_foreground"
visible = true
take_fade_frames = 12
shape = "area"
vertices = [
  { x = "-court_half_length_inside + 8 ft", y = "-7 ft" },
  { x = "-court_half_length_inside + 14 ft", y = "-7 ft" },
  { x = "-court_half_length_inside + 14 ft", y = "-2 ft" },
  { x = "-court_half_length_inside + 8 ft", y = "-2 ft" },
]
image = { id = "test-1", x_min = "-court_half_length_inside + 8 ft", x_max = "-court_half_length_inside + 14 ft", y_min = "-7 ft", y_max = "-2 ft" }
colour = [0, 0, 0]
opacity = 1
texture_through = 0.2
edge_px = 1.5
EOF
cat > "$work/shows/dryrun.toml" <<EOF
format = "notele-show"
schema_version = 1
name = "Dry run (synthetic venue)"
sport = "$repo/data/sports/basketball.toml"
preset = "ncaa"
graphics = ["$work/gfx/dryrun-graphics.toml"]
images = "$work/gfx"
EOF
cat > "$work/video.toml" <<EOF
channel = 1
mode = "realtime"
latency_frames = 4
frames = $frames
shm_prefix = "dry"

[input]
kind = "ndi"
audio_channels = 2

[output]
kind = "ndi"
name = "$out_name"

[layers]
source = "ring"

[control]
socket = "$work/sock/video.sock"

[report]
dir = "$work/report"
EOF
if [ "$lan" -eq 1 ]; then bind="0.0.0.0:$port"; else bind="127.0.0.1:$port"; fi
cat > "$work/control.toml" <<EOF
format = "notele-control"
schema_version = 1

[api]
bind = "$bind"
token_file = "$token_file"

[video_core]
socket = "$work/sock/video.sock"

[render]
socket = "$work/sock/render.sock"

[shows]
dir = "$work/shows"
autoload = "dryrun"

# D-058: this host goes live only at the top memory-clock step (docs/control/COMPANION.md §1).
[gpu]
sampler = "nvidia-smi"
min_mem_clock_mhz = 6000
refuse_take = true
settle_ms = 10000
EOF

check_rc=0
"$bin/notele-control" --config "$work/control.toml" --check > "$work/control-check.txt" 2>&1 || check_rc=$?
[ "$check_rc" -eq 0 ] || die 2 "control config refused: $(tail -n 3 "$work/control-check.txt")"
"$bin/notele-video" --config "$work/video.toml" --ndi-source "$src" > "$work/video.out" 2> "$work/video.err" &
vid_pid=$!
vid_start_ns=$(date +%s%N)
sleep 1
"$bin/notele-control" --config "$work/control.toml" > "$work/control.out" 2> "$work/control.err" &
ctl_pid=$!
sleep 1
render_n=1
start_render() {
  "$bin/notele-render" --venue "$venue" --shot "$shot" --keyer "$keyer" --control "$work/sock/render.sock" \
    --graphics "$work/gfx/dryrun-graphics.toml" --prefix dry --channel 1 \
    --records "$work/render-records-$render_n.csv" > "$work/render-$render_n.out" 2> "$work/render-$render_n.err" &
  ren_pid=$!
}
start_render
say "  video core pid $vid_pid, control pid $ctl_pid, render pid $ren_pid; NDI output \"$out_name\"; $frames frames ($minutes min)"

# End-to-end latency: receive this session's own output for the whole
# session and read the test sender's burned-in counter. It starts as soon as
# NDI discovery shows the output; the report states when the first frame
# arrived, so the window is never silently shortened (scripts/hil/ndi-counter-latency.py).
if [ "$source_arg" = syn ] && [ "$latency" -eq 1 ]; then
  host_up=$(hostname -s | tr '[:lower:]' '[:upper:]')
  (
    o=""
    for _ in $(seq 1 60); do
      l=$("$bin/notele-video" --ndi-list --wait-ms 500 2> /dev/null | cut -f1 | grep -F "($out_name)" || true)
      o=$(grep -m 1 -F "$host_up ($out_name)" <<< "$l" || head -n 1 <<< "$l")
      [ -n "$o" ] && break
      sleep 0.5
    done
    [ -n "$o" ] || { echo "the output never appeared in NDI discovery"; exit 1; }
    exec python3 scripts/hil/ndi-counter-latency.py receive "$o" "$work/recv.csv"
  ) > "$work/latency-rx.txt" 2>&1 &
  lat_pid=$!
  say "  latency receiver on the output started (pid $lat_pid); --no-latency turns it off"
elif [ "$source_arg" != syn ]; then
  say "  latency not measured: only the test sender's picture carries the frame counter"
fi

base="http://127.0.0.1:$port"
auth="Authorization: Bearer $(head -n 1 "$token_file")"
api() { curl -s -m 2 -H "$auth" "$@"; }
# /health every second for the whole session (first accepted TAKE, alarms).
(
  while :; do
    h=$(api "$base/health" 2> /dev/null || true)
    [ -n "$h" ] && printf '%s %s\n' "$(date +%s.%N | cut -c1-14)" "$h"
    sleep 1
  done
) > "$work/health.log" &
mon_pid=$!

# --- 3. the go-live gate, started with the render ---------------------------
step 3 "go-live gate (gpu-preflight, 10 s watch through the driver's start-up)"
gate_rc=0
bash scripts/hil/gpu-preflight.sh --config "$work/control.toml" > "$work/preflight.txt" 2>&1 || gate_rc=$?
sed 's/^/  /' "$work/preflight.txt" | tee -a "$work/session.txt"

# --- 4. verdict --------------------------------------------------------------
step 4 "verdict"
case "$gate_rc" in
  0) say "  GATE: PASS. The memory clock held at the top step for the whole watch." ;;
  4|5)
    if [ "$keepalive" -eq 1 ]; then
      say "  GATE: REFUSED with the keep-alive running. Do not go live. Everything is being stopped."
      exit 4
    fi
    say "  GATE: REFUSED, as expected without the keep-alive. Going on so you can see TAKE refused; this is not a usable show." ;;
  *) die 2 "gpu-preflight failed (exit $gate_rc)" ;;
esac

# --- 5. settle window ---------------------------------------------------------
step 5 "settle window (control holds TAKE until the clock has held 10 s)"
ready=""
for _ in $(seq 1 60); do
  kill -0 "$vid_pid" 2> /dev/null || die 2 "the video core stopped: $(tail -n 3 "$work/video.err")"
  kill -0 "$ren_pid" 2> /dev/null || die 2 "the render stopped: $(tail -n 3 "$work/render-1.err")"
  h=$(api "$base/health" 2> /dev/null || true)
  blk=$(jq -r '.gpu_take_block // "none"' <<< "$h" 2> /dev/null || echo "?")
  if [ -n "$h" ] && [ "$blk" = none ] && [ "$(jq -r .render_connected <<< "$h")" = true ]; then
    ready=$((SECONDS - t0)); ready_epoch=$(date +%s); break
  fi
  # Without the keep-alive the point is the refusal: once control names the
  # slow clock there is nothing more to wait for.
  if [ "$keepalive" -eq 0 ] && [ "$blk" = gpu_slow ]; then break; fi
  sleep 1
done
if [ -n "$ready" ]; then
  say "  TAKE is ready: $ready s after the command started."
else
  say "  TAKE is NOT ready: control says \"$blk\" (memory clock $(jq -r .gpu_mem_clock_mhz <<< "$h") MHz). Press TAKE anyway to see the refusal."
fi

# --- 6. the API and the keys ----------------------------------------------------
step 6 "control API and Companion"
code=$(curl -s -m 2 -o /dev/null -w '%{http_code}' -H "$auth" "$base/health" || true)
[ "$code" = 200 ] || die 2 "the control API did not answer on $base (HTTP $code); see $work/control.err"
say "  API answering on $bind."
if [ "$lan" -eq 1 ]; then host_hint="<this machine's address>"; else host_hint="127.0.0.1"; fi
say "  Companion: Generic HTTP Requests, base URL http://$host_hint:$port/api/v1,"
say "    every key POST, body {}, content type application/json, header {\"Authorization\": \"Bearer <token>\"}"
say "    (token: cat $token_file)"
say "    key 8 TAKE  /take   key 16 OUT  /out   key 32 CLEAN  /output/clean   key 31 NORMAL  /output/normal   key 24 SEEN  /alarms/ack"
say "  Or from a shell on this machine:"
say "    T=\$(cat $token_file); curl -s -X POST -H \"Authorization: Bearer \$T\" -H 'Content-Type: application/json' -d '{}' $base/api/v1/take"
say "    (replace take with out, output/clean, output/normal, alarms/ack; GET $base/health for the state)"
say "  Restart the render (the gate re-arms): bash scripts/hil/first-use-dryrun.sh --restart-render (second terminal)"
say "  Stop early: Ctrl-C here, or bash scripts/hil/first-use-dryrun.sh --stop"
end_at=$(date -d "+$(( frames * 1001 / 60000 - (SECONDS - t0) + 3 )) seconds" +%H:%M:%S 2> /dev/null || echo "?")
say ""
say "=== Session running; it ends by itself at about $end_at. Status every 5 s:"

restart_render() {
  date +%s.%N | cut -c1-14 >> "$work/restarts.txt"
  say "$(date +%H:%M:%S) render restart: stopping render $ren_pid"
  kill "$ren_pid" 2> /dev/null || true
  wait "$ren_pid" 2> /dev/null || true
  render_n=$((render_n + 1))
  start_render
  say "$(date +%H:%M:%S) render restarted (pid $ren_pid); a new TAKE is held (gpu_settling) for about 10 s, then accepted (a graphic already on air stays on: press OUT before the restart to see the hold)"
}
while kill -0 "$vid_pid" 2> /dev/null; do
  if [ "$want_restart" -eq 1 ]; then want_restart=0; restart_render; fi
  h=$(api "$base/health" 2> /dev/null || true)
  al=$(api "$base/api/v1/alarms" 2> /dev/null | jq -r '[.alarms[]? | .code] | join(",")' 2> /dev/null || true)
  # The logo's own state: on air, taken but held by the render's gate (with
  # the gate's word, e.g. "cut: camera moved"), or out.
  logo=$(api "$base/api/v1/graphics" 2> /dev/null | jq -r '[.[]? | if .on_air then "ON AIR" elif .taken then "taken, held (" + (.gate.word // "no gate yet") + ")" else "out" end] | join(",")' 2> /dev/null || true)
  if [ -n "$h" ]; then
    say "$(date +%H:%M:%S) clock $(jq -r '.gpu_mem_clock_mhz // "?"' <<< "$h") MHz | TAKE $(jq -r 'if .gpu_take_block == null then "ready" else "held: " + .gpu_take_block end' <<< "$h") | logo ${logo:-?} | output $(jq -r .output <<< "$h") | missed $(jq -r '.render_missed_pct // "-"' <<< "$h") % | render $(jq -r 'if .render_connected then "up" else "DOWN" end' <<< "$h") | alarms: ${al:-none}"
  else
    say "$(date +%H:%M:%S) control API not answering"
  fi
  for _ in 1 2 3 4 5; do
    kill -0 "$vid_pid" 2> /dev/null || break
    [ "$want_restart" -eq 1 ] && break
    sleep 1
  done
done
vid_rc=0
wait "$vid_pid" || vid_rc=$?
vid_pid=""
# The output has ended: stop the latency receiver now, before it starts
# rebuilding on the silence.
if [ -n "$lat_pid" ]; then
  kill -TERM "$lat_pid" 2> /dev/null || true
  for _ in $(seq 1 25); do kill -0 "$lat_pid" 2> /dev/null || break; sleep 0.2; done
  kill -KILL "$lat_pid" 2> /dev/null || true
  wait "$lat_pid" 2> /dev/null || true
  lat_pid=""
  lat_ran=1
fi
for _ in $(seq 1 25); do kill -0 "$ren_pid" 2> /dev/null || break; sleep 0.2; done
kill "$ren_pid" 2> /dev/null || true
wait "$ren_pid" 2> /dev/null || true
ren_pid=""
# The test sender is no longer needed; stopping it closes its send log, which
# the latency report reads.
if [ -n "$snd_pid" ]; then
  kill "$snd_pid" 2> /dev/null || true
  for _ in $(seq 1 25); do kill -0 "$snd_pid" 2> /dev/null || break; sleep 0.2; done
  wait "$snd_pid" 2> /dev/null || true
  snd_pid=""
fi

# --- the session's numbers -------------------------------------------------------
say ""
say "=== Session numbers (bench evidence, developer class, not an on-air claim)"
sum="$work/report/summary.json"
if [ -f "$sum" ]; then
  nums=""
  for k in frames_in frames_output input_dropped device_slipped present_late mix_late input_no_signal input_wrong_format layer_used layer_missed output_errors; do
    v=$(grep -o "\"$k\": *[0-9]*" "$sum" | head -n 1 | grep -o '[0-9]*$' || true)
    nums="$nums $k ${v:-?},"
  done
  say "  video core exit $vid_rc:${nums%,}"
  used=$(grep -o '"layer_used": *[0-9]*' "$sum" | head -n 1 | grep -o '[0-9]*$' || true)
  missed=$(grep -o '"layer_missed": *[0-9]*' "$sum" | head -n 1 | grep -o '[0-9]*$' || true)
  if [ -n "$used" ] && [ -n "$missed" ] && [ $((used + missed)) -gt 0 ]; then
    say "  frames whose render layer missed the core's deadline: $missed of $((used + missed)) ($(awk -v m="$missed" -v t="$((used + missed))" 'BEGIN {printf "%.2f", 100 * m / t}') %, whole session including start-up)"
  fi
  depth=$(grep -o 'input: NDI[^"]*' "$sum" | head -n 1 || true)
  [ -n "$depth" ] && say "  $depth"
else
  say "  video core exit $vid_rc: no summary.json"
fi
for f in "$work"/render-records-*.csv; do
  [ -f "$f" ] || continue
  counts=$(awk -F, '
    NR == 1 { for (i = 1; i <= NF; i++) c[$i] = i; next }
    { n++; o = $c["outcome"]; if (o == "degraded") deg++
      if (o == "skipped_late" || o == "committed_late") late++
      if ($c["drawn"] + 0 > 0) d++ }
    END { if (n == 0) print "no records"; else printf "%d frames; degraded %.2f %%; late %d; drawn %d (%.1f %%)", n, 100 * deg / n, late + 0, d + 0, 100 * d / n }' "$f")
  # Drawn frames, capture to layer ready (ms), p99 by rank (no gawk needed).
  p99=$(awk -F, '
    NR == 1 { for (i = 1; i <= NF; i++) c[$i] = i; next }
    $c["drawn"] + 0 > 0 && $c["render_layer"] + 0 > 0 && $c["captured_at"] + 0 > 0 { printf "%.2f\n", ($c["render_layer"] - $c["captured_at"]) / 1e6 }' "$f" | sort -g | awk '{ v[NR] = $1 } END { if (NR == 0) print "-"; else { i = int(0.99 * NR); if (i < 1) i = 1; print v[i] } }')
  say "  $(basename "$f"): $counts; drawn capture-to-layer p99 $p99 ms"
done
for f in "$work"/render-*.out; do
  [ -f "$f" ] && say "  $(basename "$f"): $(grep -m 1 '^frames taken' "$f" || echo "no numbers (stopped by a render restart: a stopped render writes none)")"
done
say "  memory clock over the session (0.5 s samples): $(awk -F, '{gsub(/ /, "", $3); n[$3]++} END {for (k in n) printf "%s %d, ", k, n[k]}' "$work/gpu.csv" | sed 's/, $//')"
first=$(awk '{ s = substr($0, index($0, " ") + 1); if (s ~ /"taken":[1-9]/) { print $1; exit } }' "$work/health.log")
if [ -n "$first" ]; then
  say "  first TAKE accepted by control: $(awk -v a="$first" -v b="$t0_epoch" 'BEGIN {printf "%.0f", a - b}') s after the command started (TAKE was ready at ${ready:-never} s); whether the logo then drew is the render's gate: \"drawn\" above"
else
  say "  no TAKE was accepted in this session"
fi
# Control's missed share: frames out without the render's layer over the
# newest 10 s, so each value looks 10 s back. The worst value is reported
# per part of the session, split where the render started and where TAKE
# became ready: start-up (from the command to 10 s after TAKE was first
# ready), the run, and for every render restart its own start-up (from the
# restart to 10 s after TAKE was ready again) and the run after it. A
# render's start-up misses are then never reported as part of a run.
worst_of() { awk -v a="$1" -v b="$2" -F'\t' '$1 >= a && $1 < b && $4 != "-" { print $4 }' "$work/health.tsv" | sort -g | tail -n 1; }
rel() { awk -v a="$1" -v b="$t0_epoch" 'BEGIN { printf "%.0f", a - b }'; }
sed -E 's/^([0-9.]+) (.*)$/{"t":\1,"h":\2}/' "$work/health.log" \
  | jq -rR 'fromjson? // empty | [.t, (.h.gpu_take_block // "none"), (.h.render_connected | tostring), (.h.render_missed_pct // "-" | tostring)] | @tsv' \
    > "$work/health.tsv" 2> /dev/null || true
say "  worst missed share control saw (each value covers the 10 s before it; null until a render has reported 2 s):"
if [ -z "${ready_epoch:-}" ]; then
  say "    whole session (TAKE was never ready): $(worst_of 0 9999999999 || true) %"
else
  part_end=9999999999
  [ -s "$work/restarts.txt" ] && part_end=$(head -n 1 "$work/restarts.txt")
  say "    start-up, to 10 s after TAKE was first ready (+$(rel "$((ready_epoch + 10))") s): $(worst_of 0 "$((ready_epoch + 10))" || true) %"
  say "    from then to $([ "$part_end" = 9999999999 ] && echo "the end" || echo "render restart 1 (+$(rel "$part_end") s)"): $(worst_of "$((ready_epoch + 10))" "$part_end" || true) %"
  k=0
  while read -r r; do
    k=$((k + 1))
    nxt=$(sed -n "$((k + 1))p" "$work/restarts.txt"); nxt=${nxt:-9999999999}
    # TAKE ready again: the first second after the restart, once control has
    # seen the render go (TAKE held or render down), where it is ready again.
    rearm=$(awk -v r="$r" -v n="$nxt" -F'\t' '$1 >= r && $1 < n { if ($2 != "none" || $3 != "true") down = 1; else if (down) { print $1; exit } }' "$work/health.tsv")
    if [ -z "$rearm" ]; then
      say "    render restart $k (+$(rel "$r") s): TAKE was not ready again before $([ "$nxt" = 9999999999 ] && echo "the end" || echo "the next restart"); worst $(worst_of "$r" "$nxt" || true) %"
      continue
    fi
    cut=$(awk -v a="$rearm" -v n="$nxt" 'BEGIN { c = a + 10; if (c > n) c = n; printf "%.3f", c }')
    say "    render restart $k (+$(rel "$r") s), its start-up, to 10 s after TAKE was ready again (ready $(awk -v a="$rearm" -v b="$r" 'BEGIN { printf "%.0f", a - b }') s after the restart): $(worst_of "$r" "$cut" || true) %"
    say "    from then to $([ "$nxt" = 9999999999 ] && echo "the end" || echo "render restart $((k + 1))"): $(worst_of "$cut" "$nxt" || true) %"
  done < <(cat "$work/restarts.txt" 2> /dev/null || true)
fi
# End-to-end latency over this session's own output.
if [ -n "${lat_ran:-}" ]; then
  if [ -s "$work/recv.csv" ] && [ -s "$work/send.csv" ]; then
    say "  (the video core, and so its output, started $(awk -v a="$vid_start_ns" -v b="$t0_ns" 'BEGIN { printf "%.1f", (a - b) / 1e9 }') s after the command; its output frames before the receiver's first are not in the window)"
    python3 scripts/hil/ndi-counter-latency.py report "$work/send.csv" "$work/recv.csv" "$t0_ns" 3 > "$work/latency.txt" 2>&1 || true
    sed 's/^/  /' "$work/latency.txt" | tee -a "$work/session.txt"
    say "  receiver: $(tail -n 1 "$work/latency-rx.txt" 2> /dev/null | sed 's/^ndi-counter-latency: //')"
  else
    say "  latency: not measured ($(tail -n 1 "$work/latency-rx.txt" 2> /dev/null || echo "no receiver log"))"
  fi
fi
api "$base/api/v1/events" > "$work/events.json" 2> /dev/null || true
say "  everything is in $work"
exit 0
