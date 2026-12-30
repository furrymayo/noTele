# Companion button set for the first use (card M5-10)

The first-use panel: a Stream Deck through Bitfocus Companion, each key one
HTTP request to `notele-control` with Companion's built-in **Generic: HTTP
Requests** connection. No Companion module is written for this (docs/PLAN.md
M5-10: "over Companion's generic HTTP actions"). Key positions follow the
approved design, docs/design/UI.md §8: **TAKE key 8, OUT key 16, CLEAN key 32**
on both pages, NORMAL key 31 and SEEN key 24 on page 2.

Everything below is also reachable by `curl`; the panel adds nothing the API
lacks. The API is described by `GET /api/v1/openapi.json` on the running
process (OpenAPI 3.1, the authoritative list).

Status: **the Companion/Stream Deck test is pending Caleb** (the card hands him
the steps; the scripted equivalent, `scripts/api-smoke.sh --subset first-use`,
drives the same five requests against the real video core, on its sim input
and on a recorded clip, and passes).

## 1. Run `notele-control`

The control process needs the video core's control socket (for CLEAN and
status) and a shows directory. The bearer token lives in a file the config
points to, never in the config or in git. A loopback bind needs no token; a
bind Companion can reach from another machine needs one. Web pages in a
browser are refused unless their origin is listed in `cors_origins`
(Companion, curl and `websocat` send no `Origin` header and are not affected;
a page open in a browser on the control host would otherwise be able to drive
the API on the token-less loopback bind).

```toml
# control.toml
format = "notele-control"
schema_version = 1

[api]
bind = "0.0.0.0:8750"                 # Companion on another host; "127.0.0.1:8750" when local
token_file = "/path/to/control.token" # one line, the bearer token; chmod 600
cors_origins = []                     # browser pages allowed to call the API, e.g. ["http://localhost:8000"]; none by default

[video_core]
socket = "/run/notele/video-1.sock"   # = the video core's [control] socket

[render]
socket = "/run/notele/control-1.sock" # the render connects here (absent until M4-04 ships)

[shows]
dir = "/var/lib/notele/shows"
autoload = "floor"                    # loads <dir>/floor.toml at start

# The live take state (docs/DECISIONS.md D-068 i): what is taken and the
# output mode, written atomically after every TAKE, OUT, CLEAN, NORMAL and show
# load (before the reply), and restored at start onto the same show. Without
# it a restarted control starts with every graphic out.
[state]
file = "/var/lib/notele/control-state.json"
# token = "/run/user/1000/notele-control-state.commit"   # the commit token, on tmpfs; default: $XDG_RUNTIME_DIR, else /dev/shm

# The GPU clock watch (docs/DECISIONS.md D-058). On the first-use workstation
# (Quadro RTX 4000) the render misses its deadline on about half of all
# frames when the GPU memory clock sits at 810 MHz and on 0-2 % at 6500 MHz
# (docs/STATUS.md, "GPU memory clock: the latch"); its only steps are
# 405/810/5001/6501 MHz, so 6000 means "at the top step". Another GPU needs
# its own number, measured the same way.
[gpu]
sampler = "nvidia-smi"
min_mem_clock_mhz = 6000
refuse_take = true                    # TAKE answers 409 gpu_slow while it is slow, gpu_settling until it has held
# The driver runs the memory clock at P0 for the first 2.6-3.3 s of any new GPU
# work (up to about 5 s as control sees it), then drops it on this load, so a
# fast reading right after the render starts proves nothing: TAKE waits until
# the clock has held at or above the threshold this long with the render
# connected. 10 s is twice the longest start-up P0 seen; it is also the
# gpu-preflight.sh window.
settle_ms = 10000
```

```sh
notele-control --config control.toml --check   # loads config, token and the autoload show, reads the GPU clock once; exits 0 or 2
notele-control --config control.toml           # serves until SIGINT/SIGTERM
curl -s -H "Authorization: Bearer $(cat /path/to/control.token)" http://HOST:8750/health
```

`/health` answers `{"status":"ok"|"alarm", "output":"normal"|"clean", "taken":N,
"video_core_connected":…, "render_connected":…, "render_missed_pct":…,
"gpu_mem_clock_mhz":…, "gpu_slow":…, "gpu_take_block":…, "rt_state":…, "rt_required":…,
"rt_take_block":…}`. `rt_state` is the channel's real-time protection (D-075):
`unknown`, `off`, `starting`, `complete` or `incomplete`; `rt_take_block` is `null`, or
the 409 code TAKE gets (`rt_incomplete`, `rt_starting`) while a required process is not
`complete`. Alarm `rt_incomplete`: red when the core's or the render's required
real-time protection is incomplete (TAKE refused, every graphic taken out), amber when
it is not required. A show file for the floor
logo:

```toml
# shows/floor.toml
format = "notele-show"
schema_version = 1
name = "Floor logo"
sport = "data/sports/basketball.toml"   # relative to the repo, or absolute
preset = "ncaa"
graphics = ["data/graphics/bb-test.toml"]
images = "/path/to/images"              # PNGs the graphics file names, outside git
```

A show with a missing image, or a graphics file for another sport, is refused
with a located error (`file:line:col`, in the `--check` output and in the
`POST /shows/{name}/load` response), and the previous show stays loaded.

With `[state] file`, a control process restarted by the supervisor (after a
crash or a hang) restores what was taken and the output mode, so the logo
stays on air; a restored take is not a new TAKE and is not held by
`gpu_settling`, and a restored CLEAN is sent to the video core again. The
state is restored only when the autoload show has the same name and contents
(its digest) as when it was saved; otherwise control starts with every
graphic out, writes an empty state (no show, nothing taken, the output mode)
over the old one and raises the amber alarm `state_not_restored` until the
next TAKE, OUT, CLEAN, NORMAL or show load. With no show loaded the file holds
that empty state, CLEAN and NORMAL included; restoring it restores only the
output mode.

A restart restores only what it has positive proof of. Beside the file,
control keeps a **commit token** on tmpfs (`[state] token`; default under
`$XDG_RUNTIME_DIR`, else `/dev/shm`, named after the state file): the state
file's path and the SHA-256 of what it holds. The token is removed before
any TAKE, OUT, CLEAN, NORMAL or show load reaches the render or the core,
and written again only once that change is saved. So a control that stopped
anywhere between a change and its save restores nothing
(`state_not_restored`, every graphic out), and **after a machine restart
nothing is restored**: tmpfs is empty, and the video core restarted too, so
nothing was on air. A failed write raises the amber alarm `state_not_saved`
(retried every second; the request itself still succeeds) until the newest
state is saved and its token written. If the token cannot be removed before
a change, the change still happens and the red alarm
`state_token_not_cleared` says a restart could restore an older state until
the next save clears it. A token on the state file's own file system, or not
on tmpfs, is not trusted: restoring is off for that run (amber
`state_restore_disabled`, naming why); saving goes on.

## 2. Companion connection

Companion 3.x. **Connections → Add connection → search "HTTP" → Generic: HTTP
Requests** (`generic-http`). Settings:

| Field | Value |
|---|---|
| Base URL | `http://HOST:8750/api/v1` (`HOST` = the machine running `notele-control`) |
| Reject unauthorized certificates | leave default (plain HTTP) |

Every action below is **Generic HTTP → POST** with:

| Field | Value |
|---|---|
| URI | the path from the table, e.g. `/take` (appended to the base URL) |
| Body | `{}` |
| Content type | `application/json` |
| Headers | `{"Authorization": "Bearer <token>"}` (omit on a loopback bind with no `token_file`) |

Companion accepts headers as a JSON object; the token is read from the same
file as the server's. Keep the Companion config export out of git (it carries
the token).

## 3. Keys

Page 1 (LIVE) and page 2 (ENGINEERING) carry TAKE, OUT and CLEAN in the same
places (design §8). Page 1 keys for game state, digits and the per-graphic
toggles come with M5-01/M5-02 and are not part of this set.

| Key | Label | Request | Button colour (static) | Notes |
|---|---|---|---|---|
| 8 | TAKE | `POST /take` | white text on dark | Takes every graphic of the show (the floor logo). Idempotent: a second press answers 200 with no change. Answers **409 `clean_on`** while emergency clean is on, and **409 `gpu_slow`** while the GPU watch measures the memory clock below the host's threshold (the message names the clock and says to start the GPU keep-alive, docs/RUNBOOK.md §2.8a), **409 `gpu_settling`** until the clock has held at or above it for `settle_ms` after the render (re)connected (the message gives the clock and how long to wait), and **409 `gpu_unread`** while the clock cannot be read; a graphic already on air stays on. |
| 16 | OUT | `POST /out` | grey | Every graphic out, with its fade. Idempotent. |
| 32 | CLEAN | `POST /output/clean` | red | Emergency: `MIX_DISABLE` straight to the video core over its socket (works with the render down), every graphic out, mode `clean`. **Never refused**; the response's `video_core` field says `ok` or carries the error, and the `clean_on` alarm goes red. One press, no confirmation (design §4.7). |
| 31 (page 2) | NORMAL | `POST /output/normal` | amber | Back to normal mix. Refused **503 `video_core_unavailable`** until the core confirms; refused **409 `superseded_by_clean`** if CLEAN is pressed before the core confirmed it (the later press wins: output stays clean); graphics stay out until TAKE (two deliberate actions, design §4.7). Set the key's **Press duration** so a 1 s hold fires it (Companion: button → "Press and hold" with a 1000 ms step), or leave it a plain press on the bench. |
| 24 (page 2) | SEEN | `POST /alarms/ack` | blue | Acknowledges every alarm; the alarm count on the panel drops to 0. |

Optional display keys (no request): Companion's **Generic HTTP → GET** action
with "store result in a custom variable" against `/health` every 1–2 s, then a
button text of `$(custom:health)`. Live feedback colours (red ON AIR, flashing
CLEAN) are M5-08's job; this card documents polling only, as the plan says.

**GPU SLOW key (recommended on the first-use workstation).** Poll `/health`
as above into a variable and show `gpu_slow`, `gpu_mem_clock_mhz`,
`gpu_take_block` and `render_missed_pct` on one display key. `gpu_slow: true`
(alarm `gpu_slow`, red) means the render cannot keep up and the logo will keep
vanishing; `render_missed_pct` above 5 (alarm `render_degraded`: that share of
frames went out without graphics, whether not taken, late or degraded) means
it already is. `gpu_take_block` is `null` when the GPU watch allows TAKE,
otherwise the 409 code TAKE would get (`gpu_settling` for the first
`settle_ms` after the render starts).
What to do is in the alarm's message and docs/RUNBOOK.md §2.8a. Both alarms
also count in `alarms_red` and turn `status` to `alarm`.

## 4. Try it (bench, no camera)

On the machine with the repo built (`cargo build -p notele-api -p notele-tools
-p notele-engine`):

```sh
bash scripts/api-smoke.sh --subset first-use --keep
```

`--keep` leaves the work directory (token file, show, logs; the recorded clip
is always deleted) in place and prints its path; the video core and
`notele-control` are stopped at the end of the script, so for a hands-on
session start them yourself with the sim leg's config files
(`notele-video --config <work>/sim/video.toml`, then
`notele-control --config <work>/sim/control.toml`) and point Companion at
`127.0.0.1:8750` with the token from `<work>/token`. `GET /api/v1/graphics`
shows `taken` flipping, `GET /api/v1/output` shows `clean`/`normal`.

The script runs the button set twice: against the core's sim input, then
against a ProRes HQ clip the release core records into the work directory and
plays back (needs GStreamer; without it that leg prints `NOT RUN` and the
script exits 3).

Watch the state change live:

```sh
# event socket (WebSocket, same bearer token): one JSON message per change
websocat -H "Authorization: Bearer $TOKEN" ws://HOST:8750/api/v1/events
```

Message types: `state` (whole state with `revision`), `alarms`, `gate` (per
graphic, from the render), `event` (the log), `metrics` (health every second).

## 5. What a key gets back

Every mutation answers the whole state with its `revision`. Scripts that must
not race a human may send `{"if_revision": N}` in the body and get **409
`revision_mismatch`** if the state moved; the Companion keys send `{}` and
never do. Errors are `{"error": {"code", "message"}}`: `unauthorized` (401),
`not_found` (404, no such route), `no_such_graphic` (404), `bad_request`
(400), `clean_on` (409), `gpu_slow` (409), `gpu_settling` (409), `gpu_unread` (409), `rt_incomplete` (409), `rt_starting` (409), `no_show` (409), `revision_mismatch` (409),
`show_refused` (422, with `problems` and `where`), `video_core_unavailable`
(503), `not_available` (503, NDI listing before M4-07), `busy` (503, more than
the connection limit).
