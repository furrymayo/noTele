# noTele strike-zone operator controls: Companion button set and flow (MB-05d)

Rev 2 (final), 2026-12-30, Usopp (design). Status: **approved by Caleb, 2026-12-30** (all four recommendations of §8 accepted; see "Decided" at the end; D-078). Rev 2 is the revision after Rayleigh's review round 1 (§10). This is the button set and flow MB-05 builds to (docs/PLAN.md MB-05d, MB-05; docs/SPEC.md §21.7).

Deliverables beside this file (repo copy, D-078: the text from §0 to §10 is the approved rev 2; only this header, the mockup pointer in §0 and the "Decided" section were changed or added for the repo):

- `img/mb05d-01-cover.png` … `img/mb05d-07-operator-flow.png`: the 7 mockup pages (Stream Deck XL pages 1 to 3, every zone key state, the operator flow), rendered from the approved PDF at 1584 × 1224.
- Kept with the design work outside this repo: the 7-page PDF of the same pages and its generator script. Fake data only: jersey labels and heights are invented, no names, no teams, no logos, no real places.

Inputs read (repo `main` at 93cd6b4): `docs/PLAN.md` MB-05d; `docs/SPEC.md` §14, §21.4, §21.7, §21.8; `docs/control/COMPANION.md`; `docs/design/UI.md` §8, §11; `crates/api/src/state.rs` (gate states and cut reasons).

Contents: 0 Recommendation · 1 Who uses it · 2 Page map · 3 Each key · 4 The zone key: every state · 5 How Companion gets the feedback · 6 What the layout needs from MB-05 (P1 to P11) · 7 Operator flow · 8 Questions for Caleb · 9 Out of scope · 10 Revision log · Decided (Caleb, 2026-12-30)

---

## 0. Recommendation (what Caleb approves)

One Stream Deck XL (8 × 4, Caleb's panel) through Companion's built-in
**Generic: HTTP Requests** connection, as basketball's M5-10 set: each key is one
HTTP request to `notele-control`, feedback polled from `GET` endpoints. No
Companion module. Three pages:

1. **ZONE** (live, per pitch): batting-order keys 1–9 in keypad layout, NEXT/PREV
   batter, top and bottom trims, reset, ZONE IN / ZONE OUT on the basketball
   TAKE/OUT anchors (keys 8 and 16), CLEAN on key 32, a batter display key and a
   zone status key that says in plain words why the box is not showing.
2. **ENGINEERING**: the same IN/OUT/CLEAN anchors, NORMAL (1 s hold), SEEN,
   ALL OUT, lineup reload, and read-only status keys (registration, error vs
   limit, verifier, input, GPU).
3. **BENCH**: pinch hitters (up to 12 per team), one press applies and returns to
   page 1.

Per pitch the operator presses **2 keys** (IN, OUT); per new batter **1 key**
(NEXT, or his order slot); between innings **1 key** (TOP/BOT). The zone key's
colour follows the existing tally words (grey OUT, red ON AIR, amber HELD,
flashing red CLEAN); the second line says *why* in operator words, and
**"CAMERA MOVING"** (not registered) is a different word from **"NOT SURE
HERE"** (not evidenced), **"PLATE CHECK"** (verifier) and **"MOUNT MOVED"**
(camera knocked: stays off, tell engineering). Every gate state control emits
has a row, in a fixed evaluation order, and anything new falls back to
control's own words (§4). Before IN is
pressed, the same key already shows **READY** or why it would be held, so the
operator knows what IN will do.

Everything in SPEC §21.7 is reachable; nothing is removed. Eleven API/data items
the layout relies on are listed as proposals in §6 for Franky to assess in
MB-05 (P2 is only a naming convention in the lineup file, P5 only a check). Four questions for
Caleb are in §8. Mockup: the 7 pages in `img/mb05d-*.png` (fake data; see the
deliverables list above).

## 1. Who uses it and what the job is

- **The graphics operator** (or the TD with a spare hand): one button per pitch
  to show the box, one to clear it; once per batter, say who is up. Eyes are on
  program and the CF camera, not on the panel, so keys must sit where basketball
  put them and the "why not" must be a word, not a number.
- **The CF camera operator** does nothing different (SPEC §21.4). When he
  reframes, the box drops out by itself and comes back when registration holds.
  The graphics operator must be able to tell "the camera is moving, wait" from
  "something is wrong, tell engineering".
- **The engineer** (Caleb, pre-game and when something looks off): page 2 for
  error vs limit, registration detail, alarms, reload.

Vocabulary: operators say **zone**, **batter**, **order slot / leadoff**,
**pinch hitter**, **top / bottom (of the inning)**. On keys "AWAY/HOME BATTING"
is written as **TOP · AWAY** / **BOT · HOME** so both readings work. Engine words
(`batter_height`, `registered`, `e95`, `revision`) stay on page 2 or out of
sight.

## 2. Page map (Stream Deck XL, keys 1–32, row by row)

Anchors shared with basketball (docs/design/UI.md §8): **IN key 8, OUT key 16,
CLEAN key 32 on every page; NORMAL 31 and SEEN 24 on page 2; page change 29 on
page 1 and 1 on page 2.** On the baseball show key 8/16 act on **the zone only**
(`/graphics/zone/…`), not on every graphic (`/take`, `/out`): the zone goes in
and out every pitch while later baseball logos (MB-08, MB-09) stay up, so the
global take must not sit under the operator's per-pitch finger. Global OUT is on
page 2 as ALL OUT. (Q1 for Caleb.)

### Page 1 · ZONE (live)

| | col 1 | col 2 | col 3 | col 4 | col 5 | col 6 | col 7 | col 8 |
|---|---|---|---|---|---|---|---|---|
| **row 1** | 1 · `1` slot | 2 · `2` slot | 3 · `3` slot | 4 · ◀ PREV | 5 · NEXT ▶ | 6 · *free* | 7 · BATTER (display) | **8 · ZONE IN** |
| **row 2** | 9 · `4` slot | 10 · `5` slot | 11 · `6` slot | 12 · TOP ▲ | 13 · BOTTOM ▲ | 14 · RESET TRIMS | 15 · ZONE STATUS (display) | **16 · ZONE OUT** |
| **row 3** | 17 · `7` slot | 18 · `8` slot | 19 · `9` slot | 20 · TOP ▼ | 21 · BOTTOM ▼ | 22 · *free* | 23 · *free* | 24 · SEEN |
| **row 4** | 25 · TOP/BOT ⇅ | 26 · BENCH ▸ | 27 · *free* | 28 · *free* | 29 · PAGE 2 ▸ | 30 · *reserved: backstop logo (MB-08)* | 31 · *reserved: mound logo (MB-09)* | **32 · CLEAN** |

Why this shape:
- Order slots 1–9 sit on basketball's digit keys (1–3, 9–11, 17–19), but
  numbered like a lineup card, 1-2-3 on top, not like a phone keypad: the
  operator reads them in batting order, not types digits. BENCH sits on key 26,
  where basketball's "0" is.
- Trims form a small box: left column = the box's **top** edge, right column =
  its **bottom** edge; ▲ above ▼. RESET beside them.
- The two display keys (7, 15) sit next to IN and OUT, so the operator's eye
  moves one key to read what IN will do.
- 30 and 31 are kept for the logo toggles, where basketball's per-graphic
  toggles sit.

### Page 2 · ENGINEERING

| | col 1 | col 2 | col 3 | col 4 | col 5 | col 6 | col 7 | col 8 |
|---|---|---|---|---|---|---|---|---|
| **row 1** | 1 · ◀ PAGE 1 | 2 · RELOAD LINEUP (1 s hold) | 3 · ALL OUT | 4 · *free* | 5 · *free* | 6 · *free* | 7 · *free* | **8 · ZONE IN** |
| **row 2** | 9 · REGISTRATION (display) | 10 · ERROR vs LIMIT (display) | 11 · PLATE CHECK (display) | 12 · INPUT (display) | 13 · GPU (display) | 14 · RENDER (display) | 15 · ZONE STATUS (display) | **16 · ZONE OUT** |
| **row 3** | 17 · *reserved: re-capture references (if MB-04r adopts it)* | 18 · *reserved: mound plate re-capture (MB-09)* | 19 · *free* | 20 · *free* | 21 · *free* | 22 · *free* | 23 · *free* | 24 · SEEN |
| **row 4** | 25 · *free* | 26 · *free* | 27 · *free* | 28 · *free* | 29 · *free* | 30 · *free* | 31 · NORMAL (1 s hold) | **32 · CLEAN** |

### Page 3 · BENCH (pinch hitters, for the team at bat)

| | col 1 | col 2 | col 3 | col 4 | col 5 | col 6 | col 7 | col 8 |
|---|---|---|---|---|---|---|---|---|
| **row 1** | 1 · ◀ BACK | 2 · B1 | 3 · B2 | 4 · B3 | 5 · B4 | 6 · *free* | 7 · BATTER (display) | **8 · ZONE IN** |
| **row 2** | 9 · *free* | 10 · B5 | 11 · B6 | 12 · B7 | 13 · B8 | 14 · *free* | 15 · ZONE STATUS (display) | **16 · ZONE OUT** |
| **row 3** | 17 · *free* | 18 · B9 | 19 · B10 | 20 · B11 | 21 · B12 | 22 · *free* | 23 · *free* | 24 · SEEN |
| **row 4** | 25 · TOP/BOT ⇅ | 26–31 · *free* | | | | | | **32 · CLEAN** |

A bench key applies that batter and jumps back to page 1 (Companion's "set page"
step after the HTTP action). Empty bench entries show a dark key with no label
and do nothing.

## 3. Each key: request and feedback

Base URL `http://HOST:8750/api/v1`, headers and token exactly as
docs/control/COMPANION.md §2. `{team}` below is the team at bat (`away` on TOP,
`home` on BOT) read from the polled game state (§5). Requests marked **†** need
a §6 proposal; everything else is SPEC §14 / §21.7 as written.

### Page 1

| Key | Label (line 1 / line 2) | Request | Feedback |
|---|---|---|---|
| 1–3, 9–11, 17–19 | `3` / `#23 · 6-2` (slot, jersey label, height ft-in) | `POST /game/presets/{team}-{n}/apply` † (name convention, P2) | **green** when this preset is the one applied (`game.preset == {team}-{n}`); dark grey otherwise; **dark, no text** when the lineup file has no such slot. If trims were changed since the apply, the green key shows a small `trim` on line 3. |
| 4 | ◀ PREV | `POST /game/actions/prev_batter` † (P3) | — |
| 5 | NEXT ▶ | `POST /game/actions/next_batter` † (P3) | line 2: who NEXT will select, e.g. `→ 4 · #7` |
| 7 | BATTER | none (display) | `TOP · AWAY` / `3 · #23` / `6-2 · T+½ B0`; **red text `NO BATTER`** when no preset has been applied this half |
| 8 | ZONE IN | `POST /graphics/zone/take` | the zone key states, §4 |
| 12 / 20 | TOP ▲ / TOP ▼ | `POST /game/actions/zone_trim` body `{"edge":"top","in":0.5}` / `{"edge":"top","in":-0.5}` † (action name P4) | line 2: current top trim, `+½ in`. Amber if at the trim limit (the action answers 409, nothing changes). |
| 13 / 21 | BOTTOM ▲ / BOTTOM ▼ | same with `"edge":"bottom"` | line 2: current bottom trim |
| 14 | RESET TRIMS | `POST /game/actions/zone_trim_reset` † (P4): back to the applied preset's trims (0 if it has none) | dim when both trims already equal the preset's |
| 15 | ZONE STATUS | none (display) | the long-form "why" (§4, right-hand column), three lines |
| 16 | ZONE OUT | `POST /graphics/zone/out` | static grey; idempotent |
| 24 | SEEN | `POST /alarms/ack` | line 2: alarm count; red background while any red alarm is open, amber for amber only |
| 25 | TOP/BOT ⇅ | `POST /game/actions/change_half` † (P3) | `TOP · AWAY` or `BOT · HOME` |
| 26 | BENCH ▸ | Companion page change (page 3) | — |
| 29 | PAGE 2 ▸ | Companion page change | — |
| 32 | CLEAN | `POST /output/clean` | as basketball: red; **flashes** while clean is on |

Trim step: 0.5 in per press (small enough to fine-tune a stance, big enough to
see on a 15–30 ft framing at 5–11 px per inch). The trim range is the sport file's
state declaration (MB-05 sets it; suggested ±6 in).

### Page 2

| Key | Label | Request | Feedback |
|---|---|---|---|
| 2 | RELOAD LINEUP | `POST /shows/{current}/load` (re-reads the show and its presets file) † (P5); 1 s hold | line 2: `18 + 9 bench` loaded, or red `LINEUP REFUSED` with the first problem from the 422 |
| 3 | ALL OUT | `POST /out` | — |
| 8 / 16 / 32 | as page 1 | | |
| 9 | REGISTRATION | display: `GET /channels/1` pose source † (P6) | `REGISTERED · ref L2` / `MOVING` / `OFF FRAMING` / `NO POSE`; line 3 inliers `41 / 64` |
| 10 | ERROR vs LIMIT | display: zone `gate.confidence.e95_m` and the limit | `0.6 in / 1.0 in` (shown vs the ⅓-of-limit threshold); green under, amber over |
| 11 | PLATE CHECK | display: zone `gate.confidence.verifier` | `matches 96 %` / `not enough plate in view` / red `does not match` |
| 12 | INPUT | display: `GET /channels/1` video core input | `CF · valid` / red `NO VIDEO` |
| 13 | GPU | display: `/health` `gpu_slow`, `gpu_mem_clock_mhz` | as COMPANION.md §3 "GPU SLOW key" |
| 14 | RENDER | display: `/health` `render_missed_pct` | `missed 0.4 %`; amber ≥ 5 % |
| 24 | SEEN | `POST /alarms/ack` | count |
| 31 | NORMAL | `POST /output/normal`, 1 s hold | as basketball |

### Page 3

| Key | Label | Request | Feedback |
|---|---|---|---|
| 2–5, 10–13, 18–21 | `B1` / `#31 · 5-11` | `POST /game/presets/{team}-b{n}/apply` † (P2), then Companion: set page 1 | green when applied |
| 1 | ◀ BACK | page 1 | — |
| others | as page 1 | | |

## 4. The zone key (key 8) and ZONE STATUS (key 15): every state

Source: `GET /graphics/zone` → `tally` (`out` | `on_air` | `held` | `clean`),
`gate.state` (`unknown` | `off` | `fading_in` | `on` | `fading_out` | `cut`),
`gate.detail` (`good_frames` for `off`, `reason` for `cut`) and `gate.word`, as
`crates/api/src/state.rs` on main emits them. `tally` is `clean` whenever the
output is clean; else `out` when not taken; else `on_air` when the gate is
`on`, `fading_in` **or `fading_out`**; else `held`. Cut reasons on main:
`error_too_large`, `identity_uncertain`, `verifier_failed`,
`prediction_too_long`, `no_pose`, `input_lost`, `emergency`, `camera_moved`;
SPEC §21.4 adds `not_registered`, and P1 proposes `not_evidenced`. The render
already steps the gate for every graphic whether taken or not (`notele-render`
pipeline: the gate runs before the taken fade is applied), so the readiness
line while OUT comes from the same field; MB-05 confirms it is reported to
control for an untaken graphic.

Colour = **what the box is doing on air** (basketball's words, unchanged).
Line 2 = **why**, in the operator's words. Words are distinct per reason so the
operator never has to decode a colour. On a grey (OUT) key line 2 is coloured
text: green READY, amber for a wait, red for "tell engineering". On an amber
(HELD) key line 2 is black and the word alone carries it.

### 4.1 Evaluation order (first match wins)

MB-05 evaluates the key top-down and stops at the first match, whether the key
is built from Companion expressions or from P9's flat key object:

1. **NO CONTROL**: the last GET failed or the response is stale (§5). Nothing
   else on the key can be trusted.
2. **CLEAN**: `tally == clean`. This also covers `gate.state unknown` with the
   word "Cut · emergency clean", which control emits only when clean.
3. **ON AIR**: `tally == on_air`. It sits above NO BATTER on purpose, a change
   from the order the review suggested: a box that is on air must always read
   red. If the batter is somehow cleared while on air, key 7 shows NO BATTER and
   key 8 stays red.
4. **NO BATTER**: `tally` is `out` or `held` and no preset or height is set this
   half (P7).
5. **The gate rows of §4.2**, by `tally` (`out` / `held`) and `gate.state` /
   `gate.detail.reason`.
6. **Catch-all** (row 27): anything not matched above.

### 4.2 Rows

`held` never pairs with `on`, `fading_in` or `fading_out` (those are
`on_air`), so with the catch-all the table is total over every pair control
can emit.

| # | tally | gate | Key 8 (bg / line 1 / line 2) | Key 15 (three lines) | SEEN | Operator does |
|---|---|---|---|---|---|---|
| 1 | any | GET failed / stale (§5) | dark, dashed outline / ZONE IN / `NO CONTROL` | `Control not reachable` / `output unaffected` / `buttons do nothing` | — (control raises the alarms) | tell engineering |
| 2 | clean | any | **flashing red** / CLEAN IS ON / `IN refused` | `Clean is on` / `NORMAL on page 2 (hold)` / `then IN` | as today | — |
| 3 | **on_air** | on / fading_in / fading_out | **red** / ZONE / **ON AIR** | `On air` / `#23 · 6-2` / `trims T+½ B0` | — | press OUT after the pitch |
| 4 | out or held, no batter | any | grey, dim / ZONE IN / red `NO BATTER` | `No batter selected` / `press his order slot` / — | — | press a slot (IN is refused 409 `no_batter`, P7) |
| 5 | out | on / fading_in | grey / ZONE IN / **green `READY`** | `Ready` / `shows when you press IN` / `#23 · 6-2` | — | press IN when the pitcher sets |
| 6 | out | off, `good_frames` ≥ 1 | grey / ZONE IN / amber `SETTLING` | `Camera settling` / `ready in a moment` / `9 of 15 frames` | — | press IN anyway; it shows when steady |
| 7 | out | off, `good_frames` = 0; or fading_out | grey / ZONE IN / amber `WAITING` | `Not steady enough yet` / `shows when it is` / `gate.word` | — | press IN anyway, or wait |
| 8 | out | cut `not_registered` | grey / ZONE IN / amber `CAMERA MOVING` | `Camera moving` / `or off the pitch shot` / `IN will wait for it` | — | press IN anyway, or wait |
| 9 | out | cut `not_evidenced` (P1) | grey / ZONE IN / amber `NOT SURE HERE` | `Not sure at this shot` / `outside calibrated area` / `framing too wide?` | — | if it persists at the normal pitch shot: tell engineering |
| 10 | out | cut `error_too_large` | grey / ZONE IN / amber `NOT SURE HERE` | `Not sure at this shot` / `error over the limit` / `framing too wide?` | — | as row 9 |
| 11 | out | cut `verifier_failed` | grey / ZONE IN / amber `PLATE CHECK` | `Box doesn't match the plate` / `held until it does` / `tell engineering if it stays` | amber after ~3 s (P8) | tell engineering if it stays > a pitch |
| 12 | out | cut `camera_moved` | grey / ZONE IN / red `MOUNT MOVED` | `Camera mount moved` / `stays off until recal` / `tell engineering now` | **amber at once** (P11) | tell engineering; IN will not bring it back |
| 13 | out | cut `input_lost` | grey / ZONE IN / red `NO VIDEO` | `No CF video` / `check the camera feed` / — | as today (video core) | tell engineering |
| 14 | out | cut `no_pose` | grey / ZONE IN / red `NO POSE` | `No camera pose` / `registration not running` / `tell engineering` | — | tell engineering |
| 15 | out | unknown (render not reporting) | grey / ZONE IN / red `NO RENDER` | `Graphics engine not reporting` / `tell engineering` / — | as today (render link) | tell engineering |
| 16 | held | off, `good_frames` ≥ 1 | **amber** / ZONE HELD / `RETURNING` | `Coming back` / `camera steady again` / `9 of 15 frames` | — (P10) | nothing |
| 17 | held | off, `good_frames` = 0 | **amber** / ZONE HELD / `WAITING` | `Held · not steady enough` / `returns by itself` / `gate.word` | — (P10) | nothing |
| 18 | held | cut `not_registered` | **amber** / ZONE HELD / `CAMERA MOVING` | `Held · camera moving` / `or off the pitch shot` / `returns by itself` | — for 10 s, then amber (P10) | nothing (expected on every reframe). If the CF shot is steady on the pitch framing and it stays: tell engineering |
| 19 | held | cut `not_evidenced` or `error_too_large` | **amber** / ZONE HELD / `NOT SURE HERE` | `Held · not sure at this shot` / `outside calibrated area` or `error over the limit` / `returns by itself` | — for 10 s (P10) | if it persists at the normal pitch shot: tell engineering |
| 20 | held | cut `verifier_failed` | **amber** / ZONE HELD / `PLATE CHECK` | `Held · box doesn't match the plate` / `returns when it does` / `tell engineering if it stays` | amber after ~3 s (P8) | tell engineering if it stays |
| 21 | held | cut `camera_moved` | **amber** / ZONE HELD / `MOUNT MOVED` | `Held · camera mount moved` / `stays off until recal` / `tell engineering now` | **amber at once** (P11) | tell engineering; press OUT |
| 22 | held | cut `input_lost` | **amber** / ZONE HELD / `NO VIDEO` | `Held · no CF video` / `check the camera feed` / — | as today | tell engineering |
| 23 | held | cut `no_pose` | **amber** / ZONE HELD / `NO POSE` | `Held · no camera pose` / `registration not running` / `tell engineering` | amber (`graphic_held`, as today) | tell engineering |
| 24 | held | unknown (render not reporting) | **amber** / ZONE HELD / `NO RENDER` | `Held · graphics engine not reporting` / `tell engineering` / — | as today | tell engineering |
| 25 | out or held | cut `emergency` while tally is not `clean` (just after NORMAL, if the render still reports it) | as rows 5 / 16 bg / `AFTER CLEAN` | `Clean just ended` / `shows when steady` / `gate.word` | — | nothing; press IN if wanted |
| 26 | out or held | cut `identity_uncertain` or `prediction_too_long` | as rows 5 / 16 bg / amber `gate.word` (e.g. `cut: identity uncertain`) | `Unexpected for this camera` / `gate.word` / `tell engineering` | amber if held (`graphic_held`) | tell engineering |
| 27 | out or held | **anything else** (a reason or state added later) | as rows 5 / 16 bg / amber **`gate.word`** from control | `gate.word` / `tell engineering` / — | as control raises | tell engineering |

Notes on the rows:

- **Rows 7 and 17** (`off` with no steady frames, or `fading_out` while OUT).
  The pose is accepted but its error is above the show threshold (⅓ of the
  limit), or a fixed pose has had no verifier result. It is the gap between a
  cut ending and the 15-frame count starting, or a borderline framing. Calm
  word, no action; key 15's last line shows control's own `gate.word` for
  engineering.
- **`camera_moved` (rows 12, 21) is not CAMERA MOVING.** SPEC §15 T3: the mount
  was knocked, graphics cut and **stay off**, alarm "calibration invalid",
  re-calibrate. CAMERA MOVING tells the operator to wait; MOUNT MOVED tells him
  waiting will not help. It gets a different word, red text while OUT, and it
  raises SEEN at once (P11). On main this code comes from the fixed-pose
  stillness check (SPEC §7.6). For a registered pose SPEC §21.4 says the
  stillness thresholds do not apply, so the code reaches this key only if
  (a) the CF channel runs on a fixed pose (a locked shot, or a build before
  MB-04r), or (b) MB-04r maps a mount shift it detects to this code (P1 c).
  Otherwise a knocked mount on a registered pose shows as CAMERA MOVING that
  does not end, or as PLATE CHECK; P10's 10-second escalation catches that.
- **`no_pose` (rows 14, 23).** The pose source delivers nothing at all
  (registration not running, no reference loaded, analysis down). It differs
  from `not_registered`, where registration runs and refuses this frame.
- **`identity_uncertain`, `prediction_too_long` (row 26).** Not expected on a
  registered pose: there is no tracker identity, and SPEC §21.4 allows no
  coasting on prediction. If either appears it is an engine fault, so the key
  shows control's own words and sends the operator to engineering instead of
  inventing an operator word for it.
- **Row 27 is the guarantee** that a future reason never leaves a blank or
  stale key: line 2 falls back to `gate.word`, which control always fills.

Three reasons are what Franky's MB-00r note asks to keep apart, and they read
apart on the key:

- **CAMERA MOVING** = `not_registered` (SPEC §21.4): expected on every
  reframe, the box returns by itself. Calm wording, no action.
- **NOT SURE HERE** = not evidenced at this framing: `not_evidenced` (a node's
  ground footprint outside the evidenced hull, P1) or `error_too_large` (e95
  over the cut threshold). Usually the framing is too wide; possibly the 1.5 in
  limit (revised Q22). One operator word because the operator's action is the
  same; key 15's middle line says which, for engineering. Persistent at the
  normal pitch shot = engineering.
- **PLATE CHECK** = the verifier contradicts the box: the one that can mean a
  calibration problem. Same amber (the box is off air and safe), but the word
  sends the operator to engineering if it stays. P8 proposes an alarm so SEEN
  turns amber too.

Fades: `fading_in` and `fading_out` keep the state's colour (red while on air,
including the fade), as the existing `on_air` field defines.

## 5. How Companion gets the feedback

As basketball (COMPANION.md §3, "Optional display keys"), no module:

- A Companion **trigger on a time interval** runs three **Generic HTTP → GET**
  actions, storing the JSON response in custom variables:
  `GET /graphics/zone` → `$(custom:zone)`, `GET /game` → `$(custom:game)`,
  `GET /game/presets` → `$(custom:presets)` (the last only every 10 s; it changes
  only on reload). Page 2's displays add `GET /channels/1` and `/health` at 1 s.
- Key colours and text are Companion **expressions** over those variables
  (Companion 3.x/4.x `jsonpath()` on the stored JSON). The slot keys' URLs use
  the team from `$(custom:game)`. Franky checks both on Caleb's Companion
  version in MB-05's scripted button test; if expressions in the URL field or
  `jsonpath()` are missing, the fallback is a per-team copy of page 1 (TOP page,
  BOT page; TOP/BOT then switches page as well) and P9's flat key object.
- **Interval and lag.** Poll the zone every 0.5 s if Companion's interval
  trigger allows it, else 1 s. The box itself is always right (the gate is in
  the render, not on the panel); only the panel's word lags by up to one poll.
  The event socket (M5-08) removes the lag later; this design does not depend on
  it.
- **Stale feedback.** If a GET fails, Companion keeps the last value, which
  could leave a red ON AIR key showing while control is down. Row 1 of §4 needs
  a staleness test; MB-05 picks one on Caleb's Companion version:
  (a) the Generic HTTP action's own failure state, if Companion exposes it to
  expressions (cleanest, no clock); (b) a per-response counter `seq` from
  control (P9): the trigger copies the last `seq` aside before each GET, and
  NO CONTROL shows when it has not changed for 3 polls; (c) control's clock
  `now_ms` (P9) compared with Companion's, NO CONTROL when more than 3 s
  apart. (c) works only if both hosts keep NTP time (trivially, if Companion
  runs on the control host); with two hosts and no NTP it would read NO
  CONTROL all game or never, so it is the last choice.

## 6. What the layout needs from MB-05 (proposals; Franky assesses)

None changes the gate, the registration, or the §21.8 rules: the box is still
sized only from operator presets and operator trims.

| # | Proposal | Why the panel needs it | Size |
|---|---|---|---|
| P1 | Reason codes. (a) `not_registered` in `gate.detail.reason` and `cut_word` (SPEC already names `CutReason::NotRegistered`). (b) **"Not evidenced at this framing" gets its own code, `not_evidenced`** (`CutReason::NotEvidenced`, word "not evidenced at this framing"), used when a zone node's ground footprint is outside the evidenced hull (SPEC §21.4). Recommended over reusing `error_too_large`: SPEC §21.7 lists it as a separate reason, and engineering acts differently (framing/footprint vs error/limit). Both are new `CutReason` wire values, so they land with a `PROTOCOL_VERSION` bump, as STATUS records for `CameraMoved`. If Franky prefers to reuse `error_too_large`, he adds `gate.detail.evidence: "footprint"` so key 15 can still say which. (c) MB-04r states which code a mount shift detected by registration produces; this design wants `camera_moved` (MOUNT MOVED) when registration can tell, else the case falls to P10. UI.md §11 gains the zone words of §4 | CAMERA MOVING, NOT SURE HERE, MOUNT MOVED | wording + 2 enum values |
| P2 | Lineup file convention: preset names `away-1`…`away-9`, `home-1`…`home-9`, bench `away-b1`…`away-b12`, `home-b1`…`home-b12`; each preset has `label` (jersey, e.g. `#23`), `height` and optional `trim_top`, `trim_bottom`. `GET /game/presets` returns name, label, height and trims; `GET /game` returns the last applied preset name | fixed Companion config every game; only the show-side file changes. Labels stay opaque (no names) | file convention |
| P3 | Sport state `batting` (`away`/`home`) and sport actions `change_half`, `next_batter`, `prev_batter` (next/prev walk 1→9→1 within the team at bat and remember each team's place, so the leadoff of the next half is one NEXT press). A bench apply does not move the order place | NEXT/PREV and TOP/BOT as single requests; truth in control, not in Companion | sport data + actions |
| P4 | Sport actions `zone_trim {edge, in}` and `zone_trim_reset`; trim range in the sport's state declaration; out-of-range answers 409 and changes nothing | the four trim keys and RESET | sport data |
| P5 | Confirm a show reload re-reads the presets file and keeps the zone's take state (or answers which it does) | RELOAD LINEUP between innings without a surprise | check |
| P6 | `GET /channels/{ch}` reports the registered pose's state (`registered` + reference id + inliers, `moving`, `off_framing`, `none`) | page 2 REGISTRATION key; engineering only | field |
| P7 | Zone TAKE answers 409 `no_batter` when no preset or height is set this half (or the sport file's default height, if MB-05 prefers: then NO BATTER becomes a warning only) | no box at a made-up height | small |
| P8 | Applying a different preset while the zone is on air does out → resize → in (UI.md §4.4's rule for lines), not a jump; trims stay a direct change. An amber alarm `zone_plate_check` when the verifier holds the zone longer than ~3 s on registered frames | no visible jump on air; PLATE CHECK reaches SEEN | small |
| P9 | `seq` (per-response counter) and `now_ms` in `GET /graphics/{id}` (stale detection, §5), and optionally a flat `key` object per graphic (`{"colour","line1","line2","status"}`) built in control from the §4 table **in the §4.1 order**, with row 27's `gate.word` fallback | one place for the words and the order; simpler Companion expressions; also the fallback if `jsonpath()` is missing | optional |
| P10 | `graphic_held` (amber; raised on main for any taken graphic whose gate is not `on`/`fading_in`) is **not raised for the zone** while it is held by `not_registered`, `off` counting, or not evidenced, **until that has lasted 10 s**; then it is raised with "zone held 10 s: camera moving" (or the reason). Other held reasons alarm at once, as today | on main every reframe would turn SEEN amber, which trains the operator to ignore SEEN; the 10 s escalation catches a knocked mount that registration reports only as "not registered" | small |
| P11 | An amber alarm `camera_moved` ("calibration invalid: CF camera mount moved, re-calibrate", SPEC §15 T3) whenever a graphic on the channel is cut `camera_moved`, taken or not | MOUNT MOVED reaches SEEN even when the zone is OUT | small |

## 7. Operator flow

### Pre-game (engineer, ~2 min)

1. Load the baseball show; **RELOAD LINEUP** (page 2) after the lineup file is
   filled in (RUNBOOK "loading a lineup", MB-05). Key 2 confirms `18 + n bench`.
2. CF camera on the pitch shot: page 1 key 8 reads **READY**; page 2 shows
   REGISTERED and error under the limit.
3. Press **TOP/BOT** until it reads `TOP · AWAY`; press slot **1**. Key 7 reads
   `1 · #<label>`.
4. Test: IN, check the box on program, a trim press each way, RESET, OUT.

### Per at-bat

| Step | Key | Presses |
|---|---|---|
| New batter walks up | NEXT ▶ (key 5) — or his slot if the order was broken; pinch hitter: BENCH ▸ then his key (returns to page 1) | 1 (2 for a pinch hitter) |
| Pitcher sets | ZONE IN (8). Key reads READY → box fades in. Reads CAMERA MOVING → key goes amber HELD, box arrives by itself when the shot settles | 1 |
| Pitch over (ball in the glove / ball in play) | ZONE OUT (16) | 1 |
| Next pitch | IN, OUT again | 2 per pitch |
| Box looks off for this batter's stance | TOP ▲/▼ or BOTTOM ▲/▼ while on air, ½ in a press; RESET to go back | as needed |

A 5-pitch at-bat = **11 presses** (1 + 2 × 5). An operator who prefers to leave
the box up through the at-bat simply skips OUT: the gate takes it off for every
reframe and whip pan and brings it back (rule 1), so nothing is wrong on air;
it is a show-style choice (Q3).

### Between innings (half change)

| Step | Key | Presses |
|---|---|---|
| Zone out (if not already) | ZONE OUT | 0–1 |
| Change half | TOP/BOT ⇅ (25): key reads `BOT · HOME`; slot keys now show the home lineup | 1 |
| Leadoff | NEXT ▶: control remembers where this team left off (P3) | 1 |
| A substitute stays in the lineup | edit the lineup file, then RELOAD LINEUP (page 2, hold 1 s) | 3 (page, hold, page) + the file edit |
| If MB-04r adopts reference re-capture or MB-09 a mound plate re-capture | the reserved page 2 keys 17/18 | later |

### When something is off

- Key 8 amber **CAMERA MOVING** → nothing to do; it is the CF operator
  reframing.
- Amber **NOT SURE HERE** at the normal pitch shot, pitch after pitch → page 2
  ERROR vs LIMIT; engineering decides (framing, or the limit, revised Q22).
- Amber **PLATE CHECK** that stays → engineering; SEEN turns amber (P8).
- **CAMERA MOVING** that does not end although the CF shot is steady on the
  pitch framing → engineering (a knocked head, an extender); SEEN turns amber
  after 10 s (P10).
- **MOUNT MOVED** → engineering now: the box stays off until the mount is
  re-calibrated, and waiting does not help. Press OUT.
- **NO POSE / NO VIDEO / NO RENDER**, or a key showing engine words
  (`cut: …`) → engineering.
- **CLEAN** (32) is always one press; NORMAL is page 2 key 31 held 1 s, then IN.

### Click counts vs. today

There is no zone control today; with only the API, a batter change is a `curl`
with the preset name typed, and each trim a `curl` with a JSON body. With this
set: batter 1 press, pitch 2 presses, trim 1 press, half change 1–2 presses,
and nothing typed during the game.

## 8. Questions for Caleb

1. **Key 8/16 on the baseball deck act on the zone only** (logos later on their
   own keys 30/31; ALL OUT on page 2). Recommended. The alternative keeps key 8
   as the global TAKE and puts the zone elsewhere.
2. **Lineup by order slot (P2/P3)**: the operator presses NEXT, or slot 1–9;
   the file maps slots to jersey labels and heights. Recommended over one key
   per jersey number (needs re-labelling every game).
3. **Per pitch IN/OUT, or up for the whole at-bat?** The design supports both;
   the plan says per pitch. Which is the show's default?
4. **Keep a batter's trims for his next at-bat?** SPEC §21.7 as written resets
   them to the file values on apply (there is no presets API on main yet). Recommended: yes, control remembers trims per preset for
   the session (not written to the file) — that is a small P4 addition for
   Franky to size. If no, the operator re-trims each at-bat.

Not proposed: manual height entry on the deck (PUT `/game` stays reachable from
curl and the app; a keypad page would be twelve keys for a rare case), a RossTalk
or Carbonite tie (the box lives on the CF feed; cutting away needs no action),
any automatic sizing (§21.8 rule 1).

## 9. Out of scope

The Companion module and event-socket feedback (M5-08); the operator app's
baseball screens; the logo keys' behaviour (MB-08, MB-09: only their places
are reserved); the lighting re-capture decision (MB-04r); pitch-location dot
(MB-10).

## 10. Revision log

- **rev 2 (2026-12-30, review round 1).** §4 rebuilt to cover every gate
  state and cut reason `state.rs` emits on main 93cd6b4, plus `not_registered`
  and the proposed `not_evidenced`: 27 rows, an evaluation order (§4.1:
  NO CONTROL > CLEAN > ON AIR > NO BATTER > gate rows > catch-all; ON AIR
  sits above NO BATTER so an on-air box always reads red), a catch-all that
  shows control's `gate.word`, and MOUNT MOVED (`camera_moved`) as its own
  "stays off, tell engineering" word. P1 names `not_evidenced`; P9 adds
  `seq`; new P10 (quieter `graphic_held` for expected holds, 10 s escalation)
  and P11 (`camera_moved` alarm). §5 stale detection no longer depends on two
  clocks agreeing. Q4 wording corrected. Mockup state panel is now two pages
  (7 pages total).

## Decided (Caleb, 2026-12-30)

Caleb approved the layout ("approved") with every recommendation of §8 as written (D-078). The "(Q1)" … "(Q4)" marks in the sections above point to these numbers.

1. **Keys 8 and 16 act on the zone only** (`/graphics/zone/take`, `/graphics/zone/out`); the logos get their own keys 30 and 31 later; the global OUT is **ALL OUT on page 2** (key 3).
2. **Batters by order slot 1 to 9 plus NEXT/PREV** (and the bench page for pinch hitters); the show-side lineup file maps slots to opaque labels and heights (P2, P3). No key per jersey number.
3. **The show's default is per pitch: IN, then OUT.** Leaving the box up for the whole at-bat stays supported (the operator skips OUT; the gate takes it off on every reframe).
4. **Control remembers each preset's trims for the session** and does not write them to the lineup file. This is the P4 addition; MB-05 sizes and builds it (SPEC §21.7).

Recorded with the approval: Caleb's answer to revised Q22 (2026-12-30, "3 in", D-078) sets the zone's wrong-graphic limit to **3 in**, the logos' and the court's, reviewed on the deployment clips' numbers. Where §4 and §7 above say "possibly the 1.5 in limit (revised Q22)", the limit is now 3 in; availability is still reported at both 1.5 in and 3 in until that review.

The eleven proposals of §6 (P1 to P11) are inputs to MB-05, which accepts each or answers it with a recorded reason (docs/PLAN.md MB-05, "Inputs").

## Amendment: RT and GPU rows (approved, Caleb 2026-12-31; D-079 (e))

ZONE IN is a per-graphic take, and control refuses it for real-time protection
(D-075) and the GPU watch (D-058) as it refuses the global TAKE; rev 2 above
has no rows for those, so key 8 would read READY while IN is refused. Caleb
approved usopp's D-075 operator design ("approved", relayed by rayleigh on card
t_b21d4f21), which amends this layout as follows. **Recorded for MB-05 to
build; nothing of it is built yet** (the basketball keys of the same design are,
card t_7df08679).

**Evaluation order (replaces §4.1's list):** NO CONTROL › CLEAN › ON AIR ›
**RT FAULT › STARTING › GPU SLOW › GPU UNREAD › GPU SETTLING** › NO BATTER ›
the gate rows of §4.2 › catch-all. **RT BACK** replaces line 2 only where the
gate row would read READY. ON AIR stays above the new rows: under STARTING or
a GPU refusal what is on air stays on and must read red; under RT FAULT nothing
is on air (control has taken it out).

| Row | When (`/health`) | Key 8 (bg / line 1 / line 2 / line 3) | Key 15 ZONE STATUS |
|---|---|---|---|
| R1 | `rt_take_block` = `rt_incomplete` | dim / ZONE IN / RT FAULT (red) / zone out · eng. | RT fault / zone taken out / tell engineering |
| R2 | `rt_take_block` = `rt_starting` | dim / ZONE IN / STARTING (amber) / wait a moment | Starting up / IN in a moment |
| R3 | `gpu_take_block` = `gpu_slow` | dim / ZONE IN / GPU SLOW (red) | GPU too slow / IN refused / on air stays on |
| R4 | `gpu_take_block` = `gpu_unread` | dim / ZONE IN / GPU UNREAD (red) | GPU not read / IN refused / tell engineering |
| R5 | `gpu_take_block` = `gpu_settling` | dim / ZONE IN / GPU SETTLING (amber) / about N s | GPU settling / IN in about N s |
| R6 | `rt_took_out_at` set (the latch) | grey / ZONE IN / RT BACK (amber) / IN shows it | RT back / zone was taken out / press IN |

Page 2 key 7 (free on this layout) is the same RT display key as basketball's
(docs/control/COMPANION.md §3.2: PROTECTED, STARTING, FAULT, UNPROTECTED, OFF,
NO REPORT, with core and render per process); the SEEN key takes the same
colours (red while a red alarm is open, amber for amber only). Key 13 GPU is
already on this layout. Red FAULT comes from `rt_take_block`, never from
`rt_required` (rayleigh's B1: `require` is per process).
