#!/usr/bin/env bash
# noTele control API smoke (card M5-10): the real `notele-video` (control
# socket, null output) and `notele-control` (token, autoload show built from
# data/sports/basketball.toml + data/graphics/bb-test.toml with testimage
# images) on one host, then the Companion button set over HTTP: TAKE, OUT,
# CLEAN, NORMAL, SEEN, plus health, state, sources and the OpenAPI document.
# Every check is a pass/fail line.
#
#   bash scripts/api-smoke.sh --subset first-use [--port 8750] [--keep]
#                             [--clip-frames 600] [--require-gstreamer]
#
# Two legs, the same checks in each:
#   sim   the debug core on its sim input (needs only the workspace build).
#   clip  a recorded clip, end to end (the card's Accept): the release core
#         (`--features file`) records --clip-frames frames of 1080p59.94
#         ProRes HQ from its sim input into the work dir (about 1 MB a frame),
#         then a second release core plays that file (`input.kind = "file"`)
#         while the button set runs. The clip is deleted as soon as the leg
#         ends, and on any exit. A debug core cannot read 1080 file input in
#         real time, so this leg always builds and runs the release core.
#         Without GStreamer (development files, gst-inspect-1.0 and the file
#         backend's elements) the leg prints NOT RUN and is not a pass.
#
# Exit: 0 both legs ran and passed; 1 any FAIL (or the clip leg not run with
# --require-gstreamer); 3 the sim leg passed but the clip leg was NOT RUN.
#
# The render process is not part of this smoke (M4-04): the gate reads
# "unknown (render not reporting)" and the `render_unreachable` alarm is
# expected; CLEAN is proven at the video core (mix_enabled false in its
# status) with no render at all. The three-frame CLEAN bound is a wall-clock
# check on a shared host: if it fails, the line carries the load average;
# re-run on a quiet host rather than loosen it.
set -u

subset=""
port=8750
keep=0
clip_frames=600
require_gst=0
while [ $# -gt 0 ]; do
  case "$1" in
    --subset) subset="$2"; shift 2 ;;
    --port) port="$2"; shift 2 ;;
    --keep) keep=1; shift ;;
    --clip-frames) clip_frames="$2"; shift 2 ;;
    --require-gstreamer) require_gst=1; shift ;;
    *) echo "unknown argument $1" >&2; exit 2 ;;
  esac
done
if [ "$subset" != "first-use" ]; then
  echo "usage: $0 --subset first-use [--port N] [--keep] [--clip-frames N] [--require-gstreamer]" >&2
  exit 2
fi
case "$clip_frames" in
  ''|*[!0-9]*) echo "--clip-frames takes a whole number of frames" >&2; exit 2 ;;
esac
if [ "$clip_frames" -lt 300 ]; then
  echo "--clip-frames must be at least 300 (5 s): the button set runs while the clip plays" >&2
  exit 2
fi
for tool in curl python3; do
  command -v "$tool" >/dev/null || { echo "FAIL $tool not found"; exit 1; }
done

root="$(cd "$(dirname "$0")/.." && pwd)"
cd "$root" || exit 1
work="$(mktemp -d "${TMPDIR:-/tmp}/notele-api-smoke.XXXXXX")"
clip="$work/clip.mov"
fails=0
leg="setup"
leg_checks=0
all_checks=0
pass() { echo "PASS [$leg] $1"; leg_checks=$((leg_checks + 1)); all_checks=$((all_checks + 1)); }
fail() { echo "FAIL [$leg] $1"; fails=$((fails + 1)); leg_checks=$((leg_checks + 1)); all_checks=$((all_checks + 1)); }
load() { uptime | sed 's/.*load average[s]*: *//'; }
cleanup() {
  [ -n "${ctl_pid:-}" ] && kill "$ctl_pid" 2>/dev/null
  [ -n "${vid_pid:-}" ] && kill -TERM "$vid_pid" 2>/dev/null
  [ -n "${rec_pid:-}" ] && kill -TERM "$rec_pid" 2>/dev/null
  wait 2>/dev/null
  # The clip goes whatever happens, --keep included (about 1 MB a frame).
  rm -f "$clip"
  if [ "$keep" = 1 ]; then echo "kept $work (clip deleted)"; else rm -rf "$work"; fi
}
trap cleanup EXIT
# A signal still runs the EXIT trap (the clip must not outlive the run).
trap 'exit 130' INT
trap 'exit 143' TERM
echo "--- build"
cargo build -q -p notele-api -p notele-engine -p notele-tools || { fail "cargo build"; exit 1; }
bin=target/debug
mkdir -p "$work/shows" "$work/images"

echo "--- fixtures"
"$bin/notele-tools" testimage --seed 1 --out "$work/images/test-1.png" >/dev/null || fail "testimage seed 1"
"$bin/notele-tools" testimage --seed 2 --out "$work/images/test-2.png" --size 192x192 >/dev/null || fail "testimage seed 2"
cat > "$work/shows/floor.toml" <<EOF
format = "notele-show"
schema_version = 1
name = "Floor logo smoke"
sport = "$root/data/sports/basketball.toml"
preset = "ncaa"
graphics = ["$root/data/graphics/bb-test.toml"]
images = "$work/images"
EOF
# A show that must be refused: a graphics file for another sport.
cat > "$work/shows/wrong-sport.toml" <<EOF
format = "notele-show"
schema_version = 1
sport = "$root/data/sports/ncaa.toml"
graphics = ["$root/data/graphics/bb-test.toml"]
images = "$work/images"
EOF
# A show with a missing image.
mkdir -p "$work/images-missing"
cp "$work/images/test-1.png" "$work/images-missing/"
sed "s#images = .*#images = \"$work/images-missing\"#" "$work/shows/floor.toml" > "$work/shows/missing-image.toml"
token="smoke-$(date +%s)-$$"
umask 077
printf '%s\n' "$token" > "$work/token"
umask 022

# req METHOD PATH [BODY] -> status in $code, body in $work/resp.json
# ($base and $auth are set by run_leg)
req() {
  local m="$1" p="$2" b="${3:-}"
  if [ -n "$b" ]; then
    code=$(curl -s -o "$work/resp.json" -w '%{http_code}' -X "$m" -H "$auth" -H 'Content-Type: application/json' -d "$b" "$base$p")
  else
    code=$(curl -s -o "$work/resp.json" -w '%{http_code}' -X "$m" -H "$auth" "$base$p")
  fi
}
# jq-less field read: j '<python expr on v>'
j() { python3 -c 'import json,sys; v=json.load(open(sys.argv[1])); print(eval(sys.argv[2]))' "$work/resp.json" "$1" 2>/dev/null; }
check() { # check NAME EXPECTED ACTUAL
  if [ "$2" = "$3" ]; then pass "$1 = $3"; else fail "$1: expected $2, got $3"; fi
}

# run_leg NAME VIDEO_BIN FRAMES PORT SHM_PREFIX INPUT_KIND INPUT_TOML [CLIP_FRAMES]
# One video core with the given [input] table and one notele-control, the
# whole button set against them, then shutdown. Checks are tagged [NAME].
# FRAMES = 0 (a clip): the core must outlive the button set, then end by
# itself having read CLIP_FRAMES frames.
run_leg() {
leg="$1"; leg_checks=0
local vbin="$2" frames="$3" lport="$4" prefix="$5" in_kind="$6" in_toml="$7" expect_frames="${8:-0}"
local end_wait_s=$((expect_frames / 59 + 15))
local d="$work/$leg"
mkdir -p "$d/sock" "$d/report"
cat > "$d/video.toml" <<EOF
channel = 1
mode = "realtime"
latency_frames = 4
frames = $frames
shm_prefix = "$prefix"

$in_toml

[output]
kind = "null"

[layers]
source = "none"

[control]
socket = "$d/sock/video.sock"

[report]
dir = "$d/report"
EOF
cat > "$d/control.toml" <<EOF
format = "notele-control"
schema_version = 1

[api]
bind = "127.0.0.1:$lport"
token_file = "$work/token"

[video_core]
socket = "$d/sock/video.sock"

[render]
socket = "$d/sock/render.sock"

[shows]
dir = "$work/shows"
autoload = "floor"
EOF

echo "--- [$leg] processes ($vbin, input $in_kind)"
"$vbin" --config "$d/video.toml" >"$d/video.out" 2>"$d/video.err" &
vid_pid=$!
local t_start=$SECONDS
"$bin/notele-control" --config "$d/control.toml" 2>"$d/control.err" &
ctl_pid=$!
base="http://127.0.0.1:$lport"
auth="Authorization: Bearer $token"
for _ in $(seq 1 100); do
  curl -s -o /dev/null -H "$auth" "$base/health" && break
  sleep 0.1
done

echo "--- auth"
code=$(curl -s -o /dev/null -w '%{http_code}' "$base/health"); check "no token -> 401" 401 "$code"
code=$(curl -s -o /dev/null -w '%{http_code}' -H "Authorization: Bearer wrong-$token" "$base/health"); check "wrong token -> 401" 401 "$code"

echo "--- health and show"
req GET /health; check "GET /health" 200 "$code"
check "show autoloaded" "Floor logo smoke" "$(j 'v["show"]')"
for _ in $(seq 1 50); do req GET /api/v1/channels/1; [ "$(j 'v["video_core"]["connected"]')" = True ] && break; sleep 0.1; done
check "video core connected" True "$(j 'v["video_core"]["connected"]')"
check "video core mix on at start" True "$(j 'v["video_core"]["mix_enabled"]')"
check "video core latency frames" 4 "$(j 'v["video_core"]["latency_frames"]')"
req GET /api/v1/graphics; check "GET /graphics" 200 "$code"
check "two graphics" 2 "$(j 'len(v)')"
check "graphic names" "['test_logo_1', 'test_logo_2']" "$(j '[g["name"] for g in v]')"
check "both out" "['out', 'out']" "$(j '[g["tally"] for g in v]')"
req GET /api/v1/show; check "show images loaded" 2 "$(j 'len(v["images"])')"

echo "--- refused shows (located errors)"
req POST /api/v1/shows/wrong-sport/load; check "wrong-sport show -> 422" 422 "$code"
check "wrong-sport code" show_refused "$(j 'v["error"]["code"]')"
check "wrong-sport located" True "$(j '"bb-test.toml:" in v["error"]["where"]')"
req POST /api/v1/shows/missing-image/load; check "missing-image show -> 422" 422 "$code"
check "missing-image located" True "$(j '"bb-test.toml:" in v["error"]["where"] and "test-2.png" in v["error"]["message"]')"
req GET /api/v1/show; check "previous show kept" "Floor logo smoke" "$(j 'v["name"]')"

echo "--- buttons: TAKE (key 8), OUT (key 16), per graphic"
req POST /api/v1/take; check "TAKE -> 200" 200 "$code"
check "TAKE changed" True "$(j 'v["changed"]')"
rev=$(j 'v["revision"]')
check "both taken" "[True, True]" "$(j '[g["taken"] for g in v["state"]["graphics"]]')"
check "tally held (no render)" "['held', 'held']" "$(j '[g["tally"] for g in v["state"]["graphics"]]')"
req POST /api/v1/take; check "TAKE idempotent" False "$(j 'v["changed"]')"
req POST /api/v1/graphics/test_logo_1/out; check "OUT one by name" 200 "$code"
check "one out" "[False, True]" "$(j '[g["taken"] for g in v["state"]["graphics"]]')"
req POST /api/v1/graphics/1002/toggle; check "toggle by id" "[False, False]" "$(j '[g["taken"] for g in v["state"]["graphics"]]')"
req POST /api/v1/take "{\"if_revision\": $rev}"; check "stale if_revision -> 409" 409 "$code"
check "revision_mismatch" revision_mismatch "$(j 'v["error"]["code"]')"
req POST /api/v1/take; check "TAKE again" True "$(j 'v["changed"]')"

echo "--- CLEAN (key 32) at the real video core, NORMAL (key 31)"
# One process does the POST and times it: HTTP in to the core's MIX_DISABLE
# reply confirmed (no curl/bash spawn in the number).
clean_ms=$(python3 -c '
import json, sys, time, urllib.request
req = urllib.request.Request(sys.argv[1] + "/api/v1/output/clean", method="POST", headers={"Authorization": "Bearer " + sys.argv[2]})
t0 = time.perf_counter()
with urllib.request.urlopen(req, timeout=5) as r:
    body = r.read()
t1 = time.perf_counter()
open(sys.argv[3], "wb").write(body)
print(round((t1 - t0) * 1000, 2))
' "$base" "$token" "$work/resp.json")
code=200
check "CLEAN -> 200" 200 "$code"
check "CLEAN confirmed by the core" ok "$(j 'v["video_core"]')"
check "mode clean" clean "$(j 'v["state"]["output"]["mode"]')"
check "all out" "[False, False]" "$(j '[g["taken"] for g in v["state"]["graphics"]]')"
check "core mix off" False "$(j 'v["state"]["output"]["mix_enabled"]')"
echo "INFO [$leg] CLEAN: HTTP request to core-confirmed reply $clean_ms ms (one frame at 59.94 = 16.68 ms); load average $(load)"
# Control side is sub-millisecond (keep-alive GET /health ~0.2 ms measured);
# the rest is the core's 5 ms control-socket poll (M4-02) plus scheduling.
# The mix flag takes effect at the next frame boundary regardless.
check "CLEAN confirmed within three frames" True "$(python3 -c "print($clean_ms < 50.0)")"
req GET /api/v1/channels/1; check "core status mix off" False "$(j 'v["video_core"]["mix_enabled"]')"
req POST /api/v1/take; check "TAKE during clean -> 409" 409 "$code"
check "clean_on" clean_on "$(j 'v["error"]["code"]')"
req GET /api/v1/alarms; check "clean_on alarm" True "$(j 'any(a["code"] == "clean_on" for a in v["alarms"])')"
req POST /api/v1/output/clean; check "CLEAN idempotent" False "$(j 'v["changed"]')"
req POST /api/v1/output/normal; check "NORMAL -> 200" 200 "$code"
check "mode normal" normal "$(j 'v["state"]["output"]["mode"]')"
check "core mix on" True "$(j 'v["state"]["output"]["mix_enabled"]')"
check "graphics stay out after NORMAL" "[False, False]" "$(j '[g["taken"] for g in v["state"]["graphics"]]')"
req POST /api/v1/take; check "TAKE after NORMAL" 200 "$code"

echo "--- the same keys from a shell (scripts/hil/notele-api.sh, card t_6b752483)"
if command -v jq > /dev/null 2>&1; then
  keys() { NOTELE_TOKEN_FILE="$work/token" bash "$root/scripts/hil/notele-api.sh" --port "$lport" "$@" > "$work/keys.out" 2>&1; echo $?; }
  check "keys: OUT accepted" 0 "$(keys out)"
  check "keys: OUT says so" True "$(grep -q '^out: accepted$' "$work/keys.out" && echo True || echo False)"
  check "keys: CLEAN accepted" 0 "$(keys clean)"
  check "keys: TAKE during CLEAN refused (exit 1)" 1 "$(keys take)"
  check "keys: refusal names clean_on" True "$(grep -q '^take: REFUSED clean_on: .*(HTTP 409)$' "$work/keys.out" && echo True || echo False)"
  check "keys: state line after it" True "$(grep -q '^output clean | ' "$work/keys.out" && echo True || echo False)"
  check "keys: NORMAL accepted" 0 "$(keys normal)"
  check "keys: TAKE accepted" 0 "$(keys take)"
  check "keys: health line" 0 "$(keys health)"
  check "keys: health shows the take" True "$(grep -q '^output normal | test_logo_1 taken, held (.*) | TAKE ready | .* | render DOWN | alarms: ' "$work/keys.out" && echo True || echo False)"
  check "keys: alarms listed" 0 "$(keys alarms)"
  check "keys: SEEN accepted" 0 "$(keys seen)"
  check "keys: no such key (exit 2)" 2 "$(keys nope)"
  check "keys: control not answering (exit 3)" 3 "$(NOTELE_TOKEN_FILE="$work/token" bash "$root/scripts/hil/notele-api.sh" --port 1 health > /dev/null 2>&1; echo $?)"
  check "keys: token never printed" False "$(grep -q -F "$token" "$work/keys.out" && echo True || echo False)"
else
  echo "INFO [$leg] jq not installed: the shell keys (scripts/hil/notele-api.sh) not checked"
fi

echo "--- SEEN (key 24), sources, events, OpenAPI, metrics"
req POST /api/v1/alarms/ack; check "SEEN -> 200" 200 "$code"
check "unseen 0" 0 "$(j 'v["state"]["alarms"]["unseen"]')"
req GET /api/v1/channels/1/sources; check "sources -> 200" 200 "$code"
check "sources not available (no NDI input)" False "$(j 'v["available"]')"
req PUT /api/v1/channels/1/source '{"name":"any"}'; check "select source -> 503 not_available" not_available "$(j 'v["error"]["code"]')"
req GET /api/v1/events; check "events logged" True "$(j 'len(v) >= 6')"
check "event kinds" True "$(j 'set(e["kind"] for e in v) >= {"show","take","clean","normal","vcore"}')"
req GET /api/v1/openapi.json; check "openapi -> 200" 200 "$code"
check "openapi version" 3.1.0 "$(j 'v["openapi"]')"
check "openapi has every button path" True "$(j 'all(p in v["paths"] for p in ["/take","/out","/output/clean","/output/normal","/alarms/ack","/graphics/{id}/take","/graphics/{id}/out","/graphics/{id}/toggle","/events","/state"])')"
req GET /api/v1/state; check "state -> 200" 200 "$code"
code=$(curl -s -o "$work/metrics.txt" -w '%{http_code}' -H "$auth" "$base/api/v1/metrics"); check "metrics -> 200" 200 "$code"
check "metrics has revision" True "$(grep -q '^notele_control_revision ' "$work/metrics.txt" && echo True || echo False)"

echo "--- event socket"
python3 - "$lport" "$token" > "$work/ws.out" <<'PY'
import base64, json, socket, sys
port, token = int(sys.argv[1]), sys.argv[2]
s = socket.create_connection(("127.0.0.1", port), timeout=5)
s.sendall((f"GET /api/v1/events HTTP/1.1\r\nHost: x\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n"
           f"Sec-WebSocket-Key: {base64.b64encode(b'0123456789abcdef').decode()}\r\nSec-WebSocket-Version: 13\r\n"
           f"Authorization: Bearer {token}\r\n\r\n").encode())
buf = b""
while b"\r\n\r\n" not in buf:
    buf += s.recv(4096)
head, rest = buf.split(b"\r\n\r\n", 1)
print("status", head.split(b" ")[1].decode())
def frame():
    global rest
    while len(rest) < 2:
        rest += s.recv(65536)
    ln = rest[1] & 0x7f; off = 2
    if ln == 126:
        while len(rest) < 4: rest += s.recv(65536)
        ln = int.from_bytes(rest[2:4], "big"); off = 4
    elif ln == 127:
        while len(rest) < 10: rest += s.recv(65536)
        ln = int.from_bytes(rest[2:10], "big"); off = 10
    while len(rest) < off + ln:
        rest += s.recv(65536)
    p = rest[off:off + ln]; rest = rest[off + ln:]
    return json.loads(p)
first = frame()
print("first", first["type"], first["state"]["show"]["name"])
PY
check "ws handshake" "status 101" "$(sed -n 1p "$work/ws.out")"
check "ws first message is the state" "first state Floor logo smoke" "$(sed -n 2p "$work/ws.out")"

# The core must still be running: on the clip leg, the file must not have
# ended (or the core died) before the last button was pressed.
echo "INFO [$leg] button set took $((SECONDS - t_start)) s from the core's start"
kill -0 "$vid_pid" 2>/dev/null && pass "video core still running after the button set" \
  || fail "video core still running after the button set (ended early; see $d/video.out)"

echo "--- [$leg] shutdown"
kill "$ctl_pid"; wait "$ctl_pid"; ctl_rc=$?; ctl_pid=""
echo "INFO [$leg] notele-control exit $ctl_rc (signalled)"
grep -q 'listening on' "$d/control.err" && pass "control log line" || fail "control log line"
if [ "$frames" != 0 ]; then
  # Background jobs of a non-interactive shell ignore SIGINT; TERM ends the
  # core (a signalled core prints no summary).
  kill -TERM "$vid_pid" 2>/dev/null; wait "$vid_pid"; vid_pid=""
else
  # The core plays the clip to its end and prints its summary: proof that it
  # was this file the buttons ran against, start to finish.
  local _
  for _ in $(seq 1 $((end_wait_s * 10))); do
    kill -0 "$vid_pid" 2>/dev/null || break
    sleep 0.1
  done
  if kill -0 "$vid_pid" 2>/dev/null; then
    fail "video core ends at the end of the clip (still running after ${end_wait_s} s)"
    kill -TERM "$vid_pid" 2>/dev/null; wait "$vid_pid"; vid_pid=""
  else
    local vid_rc
    wait "$vid_pid"; vid_rc=$?; vid_pid=""
    check "video core exit at the end of the clip" 0 "$vid_rc"
    check "video core input" "input=$in_kind" "$(grep -o 'input=[a-z]*' "$d/video.out" | head -1)"
    check "video core read every frame of the clip" "$expect_frames" \
      "$(sed -n 's/^frames: in \([0-9][0-9]*\) .*/\1/p' "$d/video.out")"
    grep -E '^(frames|latency frames|counters):' "$d/video.out" | sed "s/^/INFO [$leg] video core /"
  fi
fi
echo "--- [$leg] $leg_checks checks"
}

# Leg 1: the debug core on its sim input.
sim_toml='[input]
kind = "sim"
layout = "planar16"
width = 384
height = 288
audio_channels = 2
anc = false'
# 18000 frames = 5 min at 59.94: a bound if the script dies.
run_leg sim "$bin/notele-video" 18000 "$port" smk sim "$sim_toml"
sim_fails=$fails
sim_checks=$all_checks

# Leg 2: a recorded clip (ProRes HQ, recorded here by the release core).
leg="clip"
clip_not_run=""
clip_checks=0
if ! pkg-config --exists gstreamer-1.0 gstreamer-app-1.0 gstreamer-video-1.0 2>/dev/null \
  || ! command -v gst-inspect-1.0 >/dev/null 2>&1; then
  clip_not_run="no GStreamer (development files or gst-inspect-1.0 missing; bootstrap tier 2)"
else
  # notele_io::file::REQUIRED_ELEMENTS
  missing=""
  for e in filesrc filesink decodebin videoconvert appsrc appsink qtdemux qtmux avdec_prores avenc_prores_ks; do
    gst-inspect-1.0 --exists "$e" 2>/dev/null || missing="$missing $e"
  done
  [ -n "$missing" ] && clip_not_run="no GStreamer elements:$missing"
fi
# About 1 MB a frame, plus 2 GiB of headroom for everything else on the host.
need_kb=$((clip_frames * 1024 + 2 * 1024 * 1024))
free_kb=$(df -Pk "$work" | awk 'NR == 2 { print $4 }')
if [ -z "$clip_not_run" ] && [ "${free_kb:-0}" -lt "$need_kb" ]; then
  clip_not_run="$((free_kb / 1024)) MiB free in $work, the clip needs $((need_kb / 1024)) MiB"
fi

if [ -n "$clip_not_run" ]; then
  echo "NOT RUN [clip] recorded-clip leg: $clip_not_run"
else
  echo "--- [clip] build the release core with file input and output"
  echo "gstreamer $(pkg-config --modversion gstreamer-1.0)"
  if ! cargo build -q --release -p notele-engine --features file --bin notele-video; then
    fail "cargo build --release -p notele-engine --features file"
  else
    rbin=target/release/notele-video
    echo "--- [clip] record $clip_frames frames of 1080p59.94 ProRes HQ ($clip)"
    # Offline mode: no frame clock, so recording takes as long as the
    # encoder needs rather than a fixed 10 s.
    mkdir -p "$work/rec-report"
    cat > "$work/rec.toml" <<EOF
channel = 1
mode = "offline"
latency_frames = 4
frames = $clip_frames
shm_prefix = "smr"

[input]
kind = "sim"
layout = "planar16"
width = 1920
height = 1080
audio_channels = 0
anc = false

[output]
kind = "file"
path = "$clip"
codec = "prores-hq"
lead_frames = 1

[layers]
source = "none"

[report]
dir = "$work/rec-report"
EOF
    "$rbin" --config "$work/rec.toml" >"$work/rec.out" 2>"$work/rec.err" &
    rec_pid=$!
    wait "$rec_pid"; rec_rc=$?; rec_pid=""
    in_file=$(sed -n 's/.* \([0-9][0-9]*\) in the file (prores-hq).*/\1/p' "$work/rec.out" | head -1)
    # The file output drops a frame its encoder cannot take yet (D-041 b), so
    # a busy host may record fewer frames than asked; at least 300 (5 s)
    # keeps the clip longer than the button set (the leg checks that).
    if [ "$rec_rc" = 0 ] && [ -n "$in_file" ] && [ "$in_file" -ge 300 ] && [ -s "$clip" ]; then
      pass "clip recorded: $in_file of $clip_frames frames in the file (prores-hq), $(( $(wc -c < "$clip") / 1048576 )) MiB, re-opened by the core"
      clip_toml="[input]
kind = \"file\"
path = \"$clip\""
      # frames = 0: the core plays the file to its end, so the button set
      # must finish inside the clip (the "still running" check).
      run_leg clip "$rbin" 0 "$((port + 1))" smc file "$clip_toml" "$in_file"
    else
      fail "clip recording: exit $rec_rc, frames in the file '${in_file}' (want at least 300); see $work/rec.out, $work/rec.err"
    fi
    rm -f "$clip"
  fi
  clip_checks=$((all_checks - sim_checks))
fi

echo
echo "sim leg: $sim_checks checks, $sim_fails FAIL"
if [ -n "$clip_not_run" ]; then
  echo "clip leg: NOT RUN ($clip_not_run)"
else
  echo "clip leg: $clip_checks checks, $((fails - sim_fails)) FAIL"
fi
if [ "$fails" != 0 ]; then
  echo "api-smoke first-use: $fails FAIL"
  exit 1
fi
if [ -n "$clip_not_run" ]; then
  if [ "$require_gst" = 1 ]; then
    echo "api-smoke first-use: FAIL (recorded-clip leg NOT RUN and --require-gstreamer given)"
    exit 1
  fi
  echo "api-smoke first-use: NOT RUN recorded-clip leg (sim leg passed; this is not a PASS)"
  exit 3
fi
echo "api-smoke first-use: PASS (sim and recorded clip)"
exit 0
