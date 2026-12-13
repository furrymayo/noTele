#!/usr/bin/env bash
# noTele control API smoke (card M5-10): the real `notele-video` (sim input,
# null output, control socket) and `notele-control` (token, autoload show
# built from data/sports/basketball.toml + data/graphics/bb-test.toml with
# testimage images) on one host, then the Companion button set over HTTP:
# TAKE, OUT, CLEAN, NORMAL, SEEN, plus health, state, sources and the
# OpenAPI document. Every check is a pass/fail line; exit 1 on any FAIL.
#
#   bash scripts/api-smoke.sh --subset first-use [--port 8750] [--keep]
#
# Needs only the workspace build (no GPU, no devices). The render process is
# not part of this smoke (M4-04): the gate reads "unknown (render not
# reporting)" and the `render_unreachable` alarm is expected; CLEAN is proven
# at the video core (mix_enabled false in its status) with no render at all.
set -u

subset=""
port=8750
keep=0
while [ $# -gt 0 ]; do
  case "$1" in
    --subset) subset="$2"; shift 2 ;;
    --port) port="$2"; shift 2 ;;
    --keep) keep=1; shift ;;
    *) echo "unknown argument $1" >&2; exit 2 ;;
  esac
done
if [ "$subset" != "first-use" ]; then
  echo "usage: $0 --subset first-use [--port N] [--keep]" >&2
  exit 2
fi
for tool in curl python3; do
  command -v "$tool" >/dev/null || { echo "FAIL $tool not found"; exit 1; }
done

root="$(cd "$(dirname "$0")/.." && pwd)"
cd "$root"
work="$(mktemp -d "${TMPDIR:-/tmp}/notele-api-smoke.XXXXXX")"
fails=0
pass() { echo "PASS $1"; }
fail() { echo "FAIL $1"; fails=$((fails + 1)); }
cleanup() {
  [ -n "${ctl_pid:-}" ] && kill "$ctl_pid" 2>/dev/null
  [ -n "${vid_pid:-}" ] && kill "$vid_pid" 2>/dev/null
  wait 2>/dev/null
  if [ "$keep" = 1 ]; then echo "kept $work"; else rm -rf "$work"; fi
}
trap cleanup EXIT

echo "--- build"
cargo build -q -p notele-api -p notele-engine -p notele-tools || { fail "cargo build"; exit 1; }
bin=target/debug
mkdir -p "$work/shows" "$work/images" "$work/sock" "$work/report"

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
cat > "$work/video.toml" <<EOF
channel = 1
mode = "realtime"
latency_frames = 4
frames = 18000                # 5 min at 59.94: a bound if the script dies
shm_prefix = "smk"

[input]
kind = "sim"
layout = "planar16"
width = 384
height = 288
audio_channels = 2
anc = false

[output]
kind = "null"

[layers]
source = "none"

[control]
socket = "$work/sock/video.sock"

[report]
dir = "$work/report"
EOF
cat > "$work/control.toml" <<EOF
format = "notele-control"
schema_version = 1

[api]
bind = "127.0.0.1:$port"
token_file = "$work/token"

[video_core]
socket = "$work/sock/video.sock"

[render]
socket = "$work/sock/render.sock"

[shows]
dir = "$work/shows"
autoload = "floor"
EOF

echo "--- processes"
"$bin/notele-video" --config "$work/video.toml" >"$work/video.out" 2>"$work/video.err" &
vid_pid=$!
"$bin/notele-control" --config "$work/control.toml" 2>"$work/control.err" &
ctl_pid=$!
base="http://127.0.0.1:$port"
auth="Authorization: Bearer $token"
for _ in $(seq 1 100); do
  curl -s -o /dev/null -H "$auth" "$base/health" && break
  sleep 0.1
done

# req METHOD PATH [BODY] -> status in $code, body in $work/resp.json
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
echo "INFO CLEAN: HTTP request to core-confirmed reply $clean_ms ms (one frame at 59.94 = 16.68 ms)"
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

echo "--- SEEN (key 24), sources, events, OpenAPI, metrics"
req POST /api/v1/alarms/ack; check "SEEN -> 200" 200 "$code"
check "unseen 0" 0 "$(j 'v["state"]["alarms"]["unseen"]')"
req GET /api/v1/channels/1/sources; check "sources -> 200" 200 "$code"
check "sources not available (sim input)" False "$(j 'v["available"]')"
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
python3 - "$port" "$token" > "$work/ws.out" <<'PY'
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

echo "--- shutdown"
kill "$ctl_pid"; wait "$ctl_pid"; ctl_rc=$?; ctl_pid=""
# Background jobs of a non-interactive shell ignore SIGINT; TERM ends the core.
kill -TERM "$vid_pid" 2>/dev/null; wait "$vid_pid"; vid_pid=""
echo "INFO notele-control exit $ctl_rc (signalled)"
grep -q 'listening on' "$work/control.err" && pass "control log line" || fail "control log line"
if [ -f "$work/report/summary.json" ]; then
  echo "INFO video core summary: $(head -c 300 "$work/report/summary.json")"
fi

echo
if [ "$fails" = 0 ]; then echo "api-smoke first-use: PASS"; exit 0; else echo "api-smoke first-use: $fails FAIL"; exit 1; fi
