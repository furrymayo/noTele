# Companion button set for the first use (card M5-10)

The first-use panel: a Stream Deck through Bitfocus Companion, each key one
HTTP request to `notele-control` with Companion's built-in **Generic: HTTP
Requests** connection. No Companion module is written for this (docs/PLAN.md
M5-10: "over Companion's generic HTTP actions"). Key positions follow the
approved design, docs/design/UI.md §8: **TAKE key 8, OUT key 16, CLEAN key 32**
on both pages, NORMAL key 31 and SEEN key 24 on page 2; the approved D-075
operator design (D-079) adds the display keys **RT 7 and GPU 13 on page 2**
and makes TAKE and SEEN show state (§3.1 to §3.4).

Everything below is also reachable by `curl`; the panel adds nothing the API
lacks. The API is described by `GET /api/v1/openapi.json` on the running
process (OpenAPI 3.1, the authoritative list).

The panel is generated: `python3 scripts/companion-panel.py` writes
`docs/control/notele-basketball.companionconfig` (a Companion 5.1 export, no
token in it); `scripts/companion-panel-selftest.py` (in `scripts/ci-local.sh`)
fails when the committed file is stale, when key 8's order drifts from
control's `take()`, or when a token could be in it. It also evaluates the
committed export's key 8 / 7 / 13 / 24 expressions (a small Python evaluator
that fails on any expression form it does not know) against hand-written
`/health` cases, each with its expected key states and `take()` outcome: each
refusal bound to its own field, first-match precedence (RT and GPU at once),
mixed core / render RT, NO CONTROL, and a sweep of every TAKE-field
combination. Key 8 may never read ready, RT BACK or ON AIR while TAKE is
refused. It may show an RT or GPU refusal while TAKE would accept because
every graphic is already on air, which `/health` cannot show; each such case
is listed as allowed.

Status: **the Stream Deck test on Caleb's own Companion is pending Caleb.** The
scripted equivalent, `scripts/api-smoke.sh --subset first-use`, drives the
same five requests against the real video core, on its sim input and on a
recorded clip, and passes. The generated panel was run on Companion 5.1.3
against a live control, core and render on the first-use workstation (card
t_7df08679, docs/STATUS.md "t_7df08679"): every key-8 state, every key-7
state and every key-13 state was reached by injecting the condition, and
each key press was made through a Companion Satellite surface.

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

`/health` answers `{"status":"ok"|"alarm", "revision":N, "uptime_ms":…,
"output":"normal"|"clean", "show":name|null, "taken":N, "video_core_connected":…,
"render_connected":…, "alarms":N, "alarms_red":N, "alarms_unseen":N,
"render_missed_pct":…, "gpu_mem_clock_mhz":…, "gpu_slow":…, "gpu_take_block":…,
"rt_state":…, "rt_required":…, "rt_take_block":…, "rt_took_out_at":…,
"rt_core":…, "rt_core_required":…, "rt_render":…, "rt_render_required":…}`.
`rt_state` is the channel's real-time protection (D-075):
`unknown`, `off`, `starting`, `complete` or `incomplete`; `rt_take_block` is `null`, or
the 409 code TAKE gets (`rt_incomplete`, `rt_starting`) while a required process is not
`complete`. `rt_core` / `rt_render` are each process's own state (`null` before its
first report) and `rt_core_required` / `rt_render_required` whether that process
requires it (D-079 (c); `require` is per process, so `rt_required`, true when any
report requires it, cannot say which). Alarm `rt_incomplete`: red when the core's or
the render's required real-time protection is incomplete (TAKE refused, every graphic
taken out), amber when it is not required. `rt_took_out_at` (control's clock, ms, or
`null`) is set when that red state takes graphics out and stays set, with the amber
alarm `rt_took_out`, after the protection is back: nothing goes back on air by itself.
The next accepted TAKE, OUT, CLEAN, NORMAL or show load clears it (D-079 (a), (b)).
A show file for the floor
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

### 2.1 Import the generated panel (Companion 5.1)

1. Companion **Import / Export → Import** `docs/control/notele-basketball.companionconfig`
   (or regenerate it for your host first:
   `python3 scripts/companion-panel.py --base-url http://HOST:8750/api/v1`). It
   holds two pages (noTele LIVE, noTele ENGINEERING), one **Generic: HTTP
   Requests** connection `noTele`, one interval trigger (`GET /health` every
   1 s, Companion's shortest interval) and the variables below. Import into a
   fresh page set: a full import replaces the pages it carries.
2. **Connections → noTele**: set Base URL to `http://HOST:8750/api/v1` if you
   did not regenerate (`HOST` = the machine running `notele-control`).
3. **Variables → Custom Variables → `nt_token`**: set its *current value* to
   the contents of the control's `token_file` (leave it empty on a loopback
   bind with no `token_file`). It is persisted in Companion's own database, so
   **a configuration exported from Companion after this carries the token:
   keep those exports out of git.** The committed file is generated and its
   `nt_token` is empty (the selftest checks it).

Every request sends `{"Authorization": "Bearer ${$(custom:nt_token)}"}` as an
*expression* header: Companion 5.1.3's generic-http does not expand
`$(custom:…)` inside a plain header string (it sends the text). Companion
expressions add with `+` numerically only, so the panel builds every text
with template literals (`` `on air: ${…}` ``); keep that if you edit a key.

### 2.2 By hand (any Companion version)

**Connections → Add connection → search "HTTP" → Generic: HTTP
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
file as the server's. A hand-made panel has the static keys of §3 only; the
state of §3.1 to §3.4 needs the generated panel.

## 3. Keys

Page 1 (LIVE) and page 2 (ENGINEERING) carry TAKE, OUT and CLEAN in the same
places (design §8). Page 1 keys for game state, digits and the per-graphic
toggles come with M5-01/M5-02 and are not part of this set. Key 29 on page 1
goes to page 2, key 1 on page 2 back to page 1.

| Key | Label | Request | Button colour | Notes |
|---|---|---|---|---|
| 8 | TAKE | `POST /take` | by state, §3.1 | Takes every graphic of the show (the floor logo). Idempotent: a second press answers 200 with no change. Answers **409 `no_show`** with no show loaded, **409 `clean_on`** while emergency clean is on, **409 `rt_incomplete`** / **`rt_starting`** while a required process's real-time protection is incomplete / still starting (D-075), **409 `gpu_slow`** while the GPU watch measures the memory clock below the host's threshold (the message names the clock and says to start the GPU keep-alive, docs/RUNBOOK.md §2.8a), **409 `gpu_settling`** until the clock has held at or above it for `settle_ms` after the render (re)connected (the message gives the clock and how long to wait), and **409 `gpu_unread`** while the clock cannot be read; a graphic already on air stays on, except that control takes every graphic out itself on `rt_incomplete`. |
| 16 | OUT | `POST /out` | grey | Every graphic out, with its fade. Idempotent. |
| 32 | CLEAN | `POST /output/clean` | red | Emergency: `MIX_DISABLE` straight to the video core over its socket (works with the render down), every graphic out, mode `clean`. **Never refused**; the response's `video_core` field says `ok` or carries the error, and the `clean_on` alarm goes red. One press, no confirmation (design §4.7). |
| 31 (page 2) | NORMAL | `POST /output/normal` | amber | Back to normal mix. Refused **503 `video_core_unavailable`** until the core confirms; refused **409 `superseded_by_clean`** if CLEAN is pressed before the core confirmed it (the later press wins: output stays clean); graphics stay out until TAKE (two deliberate actions, design §4.7). Fires once the key has been held 1 s (a Companion "press and hold" step at 1000 ms, no action on the plain press). |
| 24 (page 2) | SEEN | `POST /alarms/ack` | by state, §3.4 | Acknowledges every alarm; the unseen count drops to 0. |
| 7 (page 2) | RT | none (display) | §3.2 | Real-time protection, per process. |
| 13 (page 2) | GPU | none (display) | §3.3 | The GPU watch. |

The state keys read one `GET /health` a second into the custom variable
`nt_health`; expression variables (`nt_k8`, `nt_k7`, `nt_k13`, `nt_k24` …)
pick each key's row, first match wins. **NO CONTROL** (dark, grey outline,
on every state key): no answer has moved `/health`'s `uptime_ms` for 3 s
(`nt_fresh`: control down, hung or unreachable, or the poll failing), so
nothing else on the key can be trusted. Words follow the
approved design (Caleb's Q1: "RT FAULT" on keys).

### 3.1 Key 8 TAKE: why TAKE would be refused, before it is pressed

The order is control's own `take()` order (the selftest checks it against
`crates/api/src/state.rs`):

| # | When | Key (bg / line 1 / line 2 / line 3) |
|---|---|---|
| 1 | no answer / stale | dark / TAKE / NO CONTROL (red) / keys do nothing |
| 2 | `show` null | dim / TAKE / NO SHOW (red) / load a show |
| 3 | `output` = clean | flashing red / CLEAN IS ON / TAKE refused / NORMAL p2 (hold) |
| 4 | `rt_take_block` = `rt_incomplete` | dim / TAKE / RT FAULT (red) / graphics out · eng. |
| 5 | `rt_take_block` = `rt_starting` | dim / TAKE / STARTING (amber) / wait a moment, or **on air: N** while `taken` > 0 (rayleigh's B2: a restored take can be on air during start-up) |
| 6 | `gpu_take_block` = `gpu_slow` | dim / TAKE / GPU SLOW (red) / on air stays on |
| 7 | `gpu_take_block` = `gpu_unread` | dim / TAKE / GPU UNREAD (red) / tell engineering |
| 8 | `gpu_take_block` = `gpu_settling` | dim / TAKE / GPU SETTLING (amber) / wait a moment |
| 9 | `rt_took_out_at` set | white / TAKE / RT BACK (amber) / press: graphics in |
| 10 | `taken` > 0 | white / TAKE / ON AIR (red) / on air: N |
| 11 | otherwise | white / TAKE / ready (green) / on air: 0 |

RT says "graphics out" (control took them out), GPU says "on air stays on"
(only a new TAKE is refused). Nothing goes back on air by itself after an RT
fault (Caleb's Q2): row 9 holds until the operator's next TAKE, OUT, CLEAN,
NORMAL or show load. When real-time protection is not required, TAKE is
unchanged (Q3): no row, the key reads ready, key 7 reads UNPROTECTED. A
refused press still goes to control; the 409 changes nothing.

### 3.2 Key 7 RT (page 2)

| When | Line 2 | Line 3 |
|---|---|---|
| `rt_take_block` = `rt_incomplete` | FAULT (red) | per process |
| `rt_take_block` = `rt_starting`, or `rt_state` = starting | STARTING (amber) | per process |
| `rt_state` = incomplete, `rt_take_block` null | UNPROTECTED (amber) | not required here |
| `rt_state` = off | OFF (grey) | not configured |
| `rt_state` = unknown | NO REPORT (grey) | per process |
| `rt_state` = complete | PROTECTED (green) | per process |

Per process: `core ✓ · render ✓`, from `rt_core` / `rt_render` (✓ complete,
… starting, ✕ incomplete, – off, ? no report yet). Red FAULT comes from
`rt_take_block`, never from `rt_required` (rayleigh's B1): `require` is per
process, and with the core not required and the render required, a refused
core is amber UNPROTECTED and TAKE goes through.

### 3.3 Key 13 GPU (page 2)

| When | Line 2 | Line 3 |
|---|---|---|
| `gpu_slow` true | the clock, e.g. `810 MHz` (red) | SLOW · tell eng. |
| `gpu_take_block` = `gpu_unread` | UNREAD (red) | tell engineering |
| `gpu_take_block` = `gpu_settling` | the clock (amber) | settling |
| no clock reading (`gpu_mem_clock_mhz` null; no `[gpu]` watch) | NO WATCH (grey) | |
| otherwise | the clock (green) | `frames ok`, or `missed N %` while `render_missed_pct` > 0 |

`gpu_slow: true` (alarm `gpu_slow`, red) means the render cannot keep up and
the logo will keep vanishing; `render_missed_pct` above 5 (alarm
`render_degraded`: that share of frames went out without graphics, whether
not taken, late or degraded) means it already is. What to do is in the
alarm's message and docs/RUNBOOK.md §2.8a. Both alarms also count in
`alarms_red` and turn `status` to `alarm`.

### 3.4 Key 24 SEEN (page 2)

Red while a red alarm is open (`alarms_red` > 0), amber while only amber ones
are (`alarms` > 0), grey with none (`0 alarms`); line 2 is the unseen count
(`N new`).
The press acknowledges every alarm (`POST /alarms/ack`); the colour stays
until the alarms themselves clear.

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
