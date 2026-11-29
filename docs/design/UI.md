# noTele operator app: UI/UX design (M5-00)

Rev 2 (final), 2026-11-29, Usopp (design). Status: **approved by Caleb, 2026-11-29** (all ten recommendations accepted; see "Decided" at the end). Rev 2 adds TAKE/OUT to button-panel page 2 (§8) from Rayleigh's review. This is the design M5 builds to (docs/PLAN.md M5-00).

Deliverables beside this file (repo copy, D-020: the text is the approved rev 2; only this list and the design-token pointer below were changed for the repo):

- `img/00-cover.png` … `img/13-task-flows.png`: the 14 mockup pages at 1920 × 1080 (operator monitor).
- Kept with the design work outside this repo: the 14-page PDF of the same pages, and the mockup HTML/JS source with its render script, which re-renders every PNG and the PDF with headless Chrome. Fake data only: generic "Venue A", no teams, no logos, no real places.

Inputs read (repo `main` at 924850a): `docs/SPEC.md` §3, §4, §7, §8, §9, §10, §11.4, §14, §15, §17; `docs/PLAN.md` M2-03, M2-04, M5; `docs/BRIEF.md` §3, §7; `crates/core/src/{scene,gate}.rs`; D-010 (egui/eframe on wgpu). Visual language: the org's locked "Console" design tokens (kept outside this repo), so Caleb's tools look and behave alike.

Clean room: designed from the SPEC and the brief, from first principles of the job. No vendor UI was looked at or copied for this card; no product names appear in the mockups.

Contents: 1 Users and jobs · 2 Principles · 3 Structure · 4 Live · 5 Setup wizards · 6 Shows · 7 Keyboard · 8 Button panel (32 keys) · 9 API needs for M5-01 · 10 Toolkit notes (egui) · 11 Wording · 12 Out of scope · Decided (Caleb, 2026-11-29)

---

## 1. Users and jobs

| Who | When | Job |
|---|---|---|
| **Line operator** (Caleb in Phase 1) | live, every play, eyes mostly on the program monitor and the field | after each play: set the ball spot and the down, check the preview, take the lines; fix a line by a foot; get lines off air instantly; help tracking when it is unsure |
| **Setup engineer** (Caleb, or an agent with him at the first venue) | days before, and pre-game | describe the venue, calibrate the camera mount and the lens, tune the keyer for the light, save it all as a show |
| **Engineer on the side** | live, rarely | see why a line is held, see alarms, switch keyer preset, restart tracking |

The live job is a loop of a few seconds between plays. Design targets: **4–5 presses per down**, the operator's eyes stay on the pictures, every press has visible feedback on screen and on the button panel, nothing reaches air without TAKE except the explicit on-air controls.

## 2. Principles

1. **Stage, then TAKE.** Every game-state entry fills a **NEXT** state. Preview shows NEXT; Program shows ON AIR. Program changes only on **TAKE, OUT, a nudge, a per-line IN/OUT, CLEAN**. A typo is seen on Preview and never airs (brief rule 1, at the operator level). (Q1)
2. **Three voices per graphic, one result.** For every graphic the Graphics panel shows: what the **rule** says (sport data: shown, hidden by goal to go, colour), what **you** asked (IN/OUT), what the **safety gate** allows (OK, Held + reason, Cut), and the **Program** result. A missing line is never a mystery.
3. **Colour means state, one meaning each** (Console tokens): red = on air / program, green = preview / staged / selected preset, amber ▲ = attention ("held", "not on air yet"), red ● with "!" = error, blue = focus, primary, mode on. Healthy is quiet: a neutral dot and a word. Every coloured state also has a word or a shape.
4. **Preview left, Program right**, fixed, as on a switcher. CLEAN is always top right on screen and on key 32.
5. **The picture is the reference.** Spots are entered as the camera sees the field: yard line + **◀ LEFT** or **RIGHT ▶** half, relative to the reference sideline chosen in setup. Nudge arrows move a line toward the left or right end. (Q7)
6. **Plain words first, engine terms in engineering details.** "Held · unsure which yard line", not `IdentityUncertain`; "expected error 1.3 in", with `e95_m` behind "Engineering details". Industry terms stay (line of scrimmage, line to gain, down and distance, red zone, goal to go).
7. **Setup never touches the program until Save**, and keyer edits are a preview-only trial until "Apply to program" if it fits the render budget, else live edits with a one-key revert (Q5). Setup screens show a small Program monitor so the operator always sees air.
8. **Keep every function.** Everything SPEC §14 exposes has a place; rarely used functions sit on button-panel page 2 or behind "Engineering details", never removed.

## 3. Structure

- **Modes (top tabs):** LIVE · SETUP · SHOWS. One window, 1920 × 1080, fixed layout in LIVE (muscle memory; no docking there). SETUP has sub-tabs Venue · Cameras · Lenses · Keyer presets.
- **Top bar (all modes, 56 px):** show name and save time; channel ("CAM 1 · Main wide (1 of 1)", becomes tabs when more than one channel exists, Q9); output mode and fixed delay ("Composited · 4 fr delay (67 ms)"); reference lock; control connection; alarm count; time of day; **EMERGENCY CLEAN (F12)**.
- **Layers of detail:** operator view (default) → "▸ Engineering details" (pose, identity epoch, per-graphic gate state and counters) → SETUP. The Live screen never shows JSON, ids, field metres or unix times.

## 4. Live

Pages 01–06 of the PDF.

### 4.1 Layout (page 01)

| Region | Position (px) | Content |
|---|---|---|
| Preview | 16, 64, 936 × 526 picture | live input (newest frame, 4 frames ahead of program) with the **NEXT** lines drawn as TAKE would air them. View chips: Lines: NEXT · Field model · Matte (app-local views, also on panel page 2). Footer: input format and signal. |
| Program | 968, 64, 936 × 526 picture | the output from the video core (what leaves the box). Footer: output ticking, dropped and late-layer counters, which graphics are on air or held. Header chips for "TAKE to update" and "held by the safety gate". |
| Game state | 16, 666, 640 × 400 | ON AIR and NEXT side by side (down & distance, ball, line to gain, offense direction, chips: 4th down, red zone, goal to go); Entry field; ◀ LEFT / RIGHT ▶; six action buttons; on-screen keypad with CLEAR and UNDO. |
| Graphics | 672, 666, 680 × 400 | table Graphic · Rule says · You · Safety gate · Program; Nudge on air (scrimmage and line to gain, 1 ft and 1 yd); TAKE and OUT. Header shows fade lengths. |
| Tracking + alarms | 1368, 666, 536 × 400 | tracking state word (Locked / Predicting / Searching / Lost), expected error meter with the gate marks (on ≤ 2 in, fade 3, cut 4, limit 6), which-yard-line confidence, paint check, keyer health, alarm list with "Seen". Seed and Reset buttons appear when tracking is not locked. |

### 4.2 Game-state entry

The entry buffer holds digits; it changes nothing until a side key or action key uses it. The buffer is owned by the control process (§9) so keyboard, mouse and button panel share it and the panel's CLEAR key can show it.

| Input | Effect on NEXT |
|---|---|
| digits `0`–`9` | fill the entry (1–50; more than two digits or > 50 is refused with a short amber "1–50" hint) |
| `←` / `→` (◀ LEFT / RIGHT ▶) | ball spot = entry on that half; entry clears. "50" works with either key. |
| `F1` 1ST & 10 | down 1; line to gain = ball + 10 toward the offense's goal, or the goal line (goal to go) |
| `F2` NEXT DOWN | down + 1; line to gain kept; distance recomputed from the new ball spot. After 4th down it stays at 4th and shows amber "after 4th down: 1ST & 10 or ⇄ POSS?" |
| `F3` REPLAY DOWN | down kept; line to gain kept (penalty, replay the down) |
| digits then `F4` DISTANCE | line to gain = ball + distance (official's call, e.g. 1st & 15); distance beyond the goal line becomes & GOAL |
| `G` & GOAL | line to gain = goal line (goal to go) |
| `P` ⇄ POSSESSION | offense direction flips, then 1ST & 10 at the ball spot (entry first if typed) |
| `Ctrl D` DIRECTION | direction flip only (correction) |
| `Ctrl E` SWAP ENDS | end of quarter: mirror ball and line to gain (Left 35 → Right 35), flip direction, keep down and distance |
| `Ctrl ↑ / ↓`, `Alt ↑ / ↓` | down ± 1, distance ± 1 yd (corrections) |
| `Ctrl Z` UNDO | NEXT goes back one step (history of 20); TAKE airs it |
| `Backspace` / `Esc` | delete one digit / clear the entry (Esc never takes lines out) |

When NEXT differs from ON AIR the NEXT column says "staged, not on air yet" with an amber chip; the Program header says "Program shows 2nd & 7 · TAKE to update"; TAKE's second line names the new state ("Space · update to 3rd & 2"). Page 02 shows this with the four presses called out.

**Data-model note for M5-02 (Franky):** SPEC §9.3's example derives the first-down spot from ball + distance. NEXT DOWN needs the line to gain to stay put while the ball moves, so the state should hold **`line_to_gain` as a variable and derive distance**, not the other way round. Same expressions, different state variable; it fits "sport as data" unchanged.

### 4.3 Rule graphics (all from sport data, SPEC §9.3)

| Graphic | Rule | Default look (show file, Q6) |
|---|---|---|
| Line of scrimmage | at the ball spot | blue, 12 in wide, 90 % |
| Line to gain | at the line to gain; **hidden when goal to go** ("Hidden · goal to go" in the Rule column, page 06) | yellow, 12 in, 90 % |
| Line to gain on 4th down | same stripe, **4th-down colour** on 4th down (page 04) | orange-red |
| Red-zone tint | area from the 20 to the goal line the offense attacks, when the ball is inside the 20 | red, 20 % |

A graphic is on air only when **rule × you × gate** all allow it. "You" defaults to IN for all; per-graphic IN/OUT keys exist (F5–F7, panel keys 24, 31, 30). The rule-driven 4th-down colour and red-zone tint can be set to "off" per show and from panel page 2 (auto / off).

### 4.4 TAKE, OUT, updates, nudges

- **TAKE** (`Space`): NEXT → ON AIR, and every IN graphic goes to air. Lines that were off fade in (default 10 fr). Lines already on air and moving do **out → move → in** (6 fr out, 10 fr in, about 0.27 s) so a line never slides across players mid-update (Q2). TAKE with nothing new does nothing and says so ("nothing new to take").
- **OUT** (`End`): all lines fade out (6 fr). NEXT is kept.
- **Nudge** (`,` `.` scrimmage, `[` `]` line to gain; Shift = 1 yd; panel STEP toggles 1 ft / 1 yd): moves the on-air line and NEXT together, glides over 6 frames, counted per down ("Nudges this down: 2 · +2 ft"). (Q4)
- The operator fade multiplies with the gate's own fade (SPEC §8.4); the gate always wins.
- **Lines during the play:** stay on unless the operator takes them out; the gate handles fast pans and occlusion. (Q8)

### 4.5 Safety gate and confidence (pages 03, 06)

- Per graphic, Graphics panel "Safety gate" column: `OK` · `Steady 9 of 15 frames` (coming back) · `Fading · error rising` · `Held · <reason>` · `Cut · emergency clean`. Full wording table in §11. "Held" is amber: you took it, the gate keeps it off air, it returns by itself (hysteresis + fade-in, SPEC §8.4).
- Tracking panel: state word; **expected error (95 %)** in inches on a 0–6 in meter with marks at 2, 3, 4 and the 6 in limit; **Which yard line**: "Sure · numerals + continuity" / "Not sure (62 %) · one more cue needed"; **Paint check** (verifier) as a percentage or "not enough paint in view"; **Keyer**: preset + turf fraction under the lines; source line in the header ("measured · 0 fr old · 59.9 fps" or "predicting · 12 fr").
- **Seed** (page 03): `S` (or panel SEED) arms seeding; the operator clicks a yard line in Preview; a popup offers the nearby yard lines (L20 … R35, or type `3 0 ←`); Enter sends `tracking/seed` (image point + marking id). Text says plainly that a seed is one cue and lines return only when tracking agrees. `Ctrl R` RESET TRACKING searches from scratch.
- Preview's "Field model" view draws the projected field model (yard lines, hashes, sidelines) in cyan with labels when identity is sure and "?" when not: the operator sees what tracking believes.

### 4.6 Alarms, banners, failure states (page 06; SPEC §15, §17.2)

Alarm list in the Tracking panel (time, words, "Seen"); errors also raise a banner over the top of the Live screen until resolved. Severity follows SPEC §15:

| Row | Banner / alarm words | Program behaviour stated in the banner |
|---|---|---|
| C1 control down | ● "Control not reachable." | "Output and the last lines are unaffected; commands fail until it is back." Live controls grey out with a dashed border, not hidden. |
| V2/V3 input lost / wrong format | ● "No input video on CAM 1." / "Input is 1080i59.94, expected 1080p59.94." | "Output sends black at the same timing; lines held." |
| T3 camera moved on mount | ● "Calibration invalid: camera moved on its mount." | "Lines stay off. Re-calibrate the mount (Setup → Cameras)." |
| T4 lens out of profile | ▲ "Lens outside its profile (extender?)." | "Lines held until the zoom is back in range." |
| M2 matte health | ▲ "Turf under the lines dropped 92 % → 71 %." | "Light changed? Try the Night preset." |
| V5 reference lost | ▲ "Reference lost." | "Output free-runs; slips are counted." |
| A1/A2/R1/S1 restarts (3 in 60 s) | ▲ "Tracking restarted 3 times in 60 s." | "Lines come back within 2 s each time; tell engineering." |
| U1 app restart | resume prompt (page 06) | "Resuming stages this state. Lines stay out until you TAKE." |

Empty states (page 06): no show loaded (Open show / New from template), show without a venue (Start venue setup), no camera input (Input settings).

### 4.7 Emergency clean (page 05)

`F12`, the top-bar button or key 32: one press, no confirmation (it is the safe direction), through the video core socket (SPEC §13.4), so it works with the render down. While on: top-bar button turns solid red "CLEAN IS ON", a red banner across the Program picture, gate column "Cut · emergency clean", TAKE disabled, key 32 flashes. **Back to normal** (`Shift+F12`, panel NORMAL with a 1 s hold) restores the mix but leaves every line out until TAKE: coming back is two deliberate actions.

## 5. Setup wizards (pages 07–10)

Common frame: left step list (done ✓ / current / to do), main work area, right inspector, small Program monitor top right, footer Back / Next (primary blue). Top strip: "Changes stay in this draft until Save. Program is not affected." Each wizard saves a new revision (venue r4 → r5) atomically; earlier revisions stay selectable in Shows → Versions.

### 5.1 Venue (page 07): 6 steps

1. Name and sport (football).
2. **Field orientation and rules**: rule-book preset College / Pro / High school (hash distances shown as facts from the preset: 60 ft / 70 ft 9 in / 53 ft 4 in from each sideline); top-down diagram with reference sideline, camera platform, field frame axes (+x toward the right end, +y away from the reference sideline, SPEC §4.1); reference sideline choice (main camera side / opposite); optional display names for the ends (keys still say ◀ / ▶).
3. Surface and crown: survey grid import, fit from footage (wraps M2-03), or flat only with stated evidence (SPEC §4.2 never assumes flat).
4. Survey corrections (optional): marking offsets.
5. Logos and painted regions (midfield logo, end-zone paint) for tracking cues and keyer.
6. Review and save (writes the venue file outside git).

### 5.2 Camera mount (page 08): 6 steps

1. Input and format (source and 1080p59.94 check; NDI first, SDI later per Caleb 2026-11-29, so the step lists both kinds). 2. Lens profile (pick). 3. Capture views: freeze 6–10 frames across wide/mid/tight at both ends. 4. **Mark known points**: the wizard asks for one named point at a time ("Click where the Left 35 meets the far sideline"), the operator can pick any other marking from a list if it is hidden; tools Place / Move / Zoom to cursor / Hide players / Delete / Undo; per-point residual; running fit (residual px RMS, points, verdict); "Suggest points (auto)" once M3 detection exists. 5. Solve and check: mount position, level (attitude), nodal offset, residual per view, held-out check against T-ACC-REAL. 6. Save to venue.

### 5.3 Lens profile (page 09): 5 steps

Lens and extender → zoom sweep (10–20 positions) → extender positions → **Fit and check** (k1 vs focal chart with samples, table focal / k1 / k2 / residual / check, "covers the whole picture: yes · 9 % margin" from `max_valid_radius`, zoom range incl. extender, optical centre vs picture centre, weak samples flagged with "Recapture this zoom") → save. A camera refers to a lens profile by name.

### 5.4 Keyer presets with live matte (page 10)

- Main view **Matte** (white = lines may paint, black = in front of the field, grey = unsure) with Camera and **Test stripe under matte** (a magenta stripe drawn under the trial matte, so the operator sees players stay in front) below.
- Preset row Day / Night / Shadow with version and edit state; colour list with + include / − exclude entries, each with a swatch and share of the sampled area; selected entry: size, softness, luma range; **drag a rectangle on any view, then I (include) or X (exclude)** = `keyer/sample`.
- Colour map (Cb × Cr) with the sampled points and each entry's inner and outer ellipse (SPEC §10.2).
- Matte health: turf and unsure fractions under the lines, trial vs on-air.
- **Trial on preview only** until "Apply to program" (saves Day v8); "Discard trial changes". (Q5: needs the render to compute a second matte for preview frames; Franky to cost it. Fallback if too expensive: edits apply live, with a one-key revert to the saved version and an amber "keyer edited live" chip.)
- Day / Night / Shadow are also on panel page 2 and `Ctrl 1/2/3`; a switch takes effect on the next frame.

## 6. Shows (page 11)

A show = venue revision + channel mapping (input, lens, mount) + keyer presets + **line looks** (colours, width, opacity, texture-through, edge softness, fade lengths: SPEC §9.1 Style) + game state. List (search, New from template, Import), details (Uses, Look of the lines with "Edit look…", game state, Versions with "Revert to this", Save / Save as / Save as template / Export). Game state autosaves on every TAKE and entry; every save is atomic and a damaged file opens its last good version (SPEC §15 S4, M6-01). Loading another show during a game asks first and takes all lines out. After a restart the app offers "Resume" (stages the saved state; lines out until TAKE).

## 7. Keyboard (Live)

Digits go to the entry whenever no text field has focus (focus shown with the blue outline).

| Key | Action | Key | Action |
|---|---|---|---|
| `0`–`9`, numpad | entry digits | `Space` | TAKE |
| `Backspace` / `Esc` | delete digit / clear entry, cancel seed | `End` | OUT (all lines) |
| `←` / `→` | ball spot on LEFT / RIGHT half | `F12` | EMERGENCY CLEAN |
| `F1` `F2` `F3` | 1ST & 10 · NEXT DOWN · REPLAY DOWN | `Shift+F12` | back to normal (lines stay out) |
| `F4` | DISTANCE (from entry) | `F5` `F6` `F7` | scrimmage · line to gain · red-zone tint IN/OUT |
| `G` · `P` | & GOAL · ⇄ POSSESSION | `,` `.` / `<` `>` | nudge scrimmage 1 ft / 1 yd |
| `Ctrl D` · `Ctrl E` | DIRECTION flip · SWAP ENDS | `[` `]` / `{` `}` | nudge line to gain 1 ft / 1 yd |
| `Ctrl ↑/↓` · `Alt ↑/↓` | down ± 1 · distance ± 1 | `S` · `Ctrl R` | seed · reset tracking |
| `Ctrl Z` | undo (NEXT) | `M` · `N` | preview view: matte · field model |
| `Ctrl 1/2/3` | keyer Day / Night / Shadow | `A` · `Ctrl S` | alarms seen · save show |

## 8. Button panel: 32 keys, two pages (page 12)

Target: Stream Deck XL (8 × 4) through Bitfocus Companion. Each key = one HTTP request to the control API (SPEC §14); feedback (colour + second line) from the event socket or polling (M5-08). Fixed anchors on both pages: **TAKE key 8, OUT key 16, CLEAN key 32**; digits in keypad layout on page 1, keys 1–3 / 9–11 / 17–19 / 26.

Endpoints are SPEC §14 paths under `/api/v1`; those marked † are proposals for M5-01 (§9).

### Page 1 · LIVE

| Key | Label | Request | Feedback |
|---|---|---|---|
| 1–3, 9–11, 17–19, 26 | 7 8 9 / 4 5 6 / 1 2 3 / 0 | `POST /game/entry/digit/{d}` † | — |
| 4 | ◀ LEFT | `POST /game/actions/set_ball {side:"left"}` (uses entry) | — |
| 5 | RIGHT ▶ | `POST /game/actions/set_ball {side:"right"}` | — |
| 6 | 1ST & 10 | `POST /game/actions/first_down` | — |
| 7 | NEXT DOWN | `POST /game/actions/next_down` | — |
| 8 | TAKE | `POST /take` † (commit NEXT + take IN graphics) | white; second line = NEXT summary or "nothing new" |
| 12 | DIST | `POST /game/actions/set_distance` (uses entry) | — |
| 13 | & GOAL | `POST /game/actions/goal_to_go` | blue when goal to go |
| 14 | REPLAY DOWN | `POST /game/actions/replay_down` | — |
| 15 | ⇄ POSS | `POST /game/actions/change_possession` | — |
| 16 | OUT | `POST /out` † (all graphics out) | — |
| 20, 21 | SCRIM ◀ / ▶ | `POST /game/actions/nudge {target:"scrimmage", yards:∓step}` | second line = step |
| 22, 23 | GAIN ◀ / ▶ | `POST /game/actions/nudge {target:"line_to_gain", yards:∓step}` | second line = step |
| 24 | SCRIM | `POST /graphics/scrimmage/toggle` † | red ON AIR / amber HELD / grey OUT |
| 25 | CLEAR | `POST /game/entry/clear` † | blue with the typed digits ("typed: 40") |
| 27 | status | none (display) | ON AIR down & distance + spot + tracking word |
| 28 | STEP | `PUT /ui/nudge_step` † (1 ft ↔ 1 yd) | shows current step |
| 29 | PAGE 2 | Companion page change (no API) | — |
| 30 | RED ZONE | `POST /graphics/red_zone/toggle` † | ON AIR / not needed / OUT |
| 31 | GAIN | `POST /graphics/line_to_gain/toggle` † | ON AIR / HELD / hidden (goal to go) |
| 32 | CLEAN | `POST /output/clean` | flashes red while clean is on |

### Page 2 · ENGINEERING

| Key | Label | Request | Feedback |
|---|---|---|---|
| 1 | ◀ PAGE 1 | Companion page change | — |
| 2 | ↔ DIRECTION | `POST /game/actions/flip_direction` | arrow of current direction |
| 3 | SWAP ENDS | `POST /game/actions/swap_ends` | — |
| 4, 5 | DOWN − / + | `POST /game/actions/down {delta:∓1}` | — |
| 6, 7 | DIST −1 / +1 | `POST /game/actions/distance {delta:∓1}` | — |
| 8 | TAKE | `POST /take` † (same as page 1) | as page 1 |
| 9–11 | DAY / NIGHT / SHADOW | `PUT /channels/1/keyer {preset}` | green = selected, with version |
| 12, 13 | MATTE / FIELD MODEL | `PUT /ui/preview_view` † | blue when on |
| 14 | 4TH COLOUR | `PUT /graphics/line_to_gain/style {fourth_down:"auto"|"off"}` | auto / off |
| 15 | RED-ZONE TINT | `PUT /graphics/red_zone {rule:"auto"|"off"}` | auto / off |
| 16 | OUT | `POST /out` † (same as page 1) | — |
| 17 | SEED | `PUT /ui/seed_armed` † (the click happens in the app) | blue while armed |
| 18 | RESET TRACK | `POST /channels/1/tracking/reset` | — |
| 19–22 | status: tracking, error, alarms, input | none (display, from `GET /channels/1`, `/health`) | words + colour |
| 23 | SAVE SHOW | `POST /shows/{current}/save` | — |
| 24 | SEEN | `POST /alarms/ack` † | count (moved from key 16 in rev 2) |
| 25 | UNDO | `POST /game/undo` † | — (moved from key 8 in rev 2) |
| 31 | NORMAL | `POST /output/normal` (1 s hold; M5-08 confirms how the button software does a hold, else double-press) | — |
| 32 | CLEAN | `POST /output/clean` | as page 1 |

Keys 26–30 on page 2 are free for later (Phase 2 telestration, more channels).

Rev 2 (Rayleigh's review): page 2 now carries TAKE (key 8) and OUT (key 16) in the same places as page 1, so the anchors hold on both pages. UNDO moved from key 8 to key 25 and SEEN from key 16 to key 24. SEEN sits in the TAKE/OUT/CLEAN column because acknowledging alarms is harmless if hit by mistake; UNDO is kept away from TAKE and only stages a state (TAKE still needed to air it).

## 9. API needs for M5-01 (proposals; Franky assesses)

SPEC §14 says the setup resources and the workflow come from this design. What the design needs beyond the §14 outline:

1. **Staged game state:** `GET /game` returns `{on_air, next, revision}`; actions and `PUT /game` edit `next`; `POST /take` copies `next` to `on_air` and takes every IN graphic in one revision; `POST /out` takes all out. Nudges edit both.
2. **Shared entry buffer:** `POST /game/entry/digit/{d}`, `POST /game/entry/clear`, buffer in `GET /game` and in `state` events. Lets a stateless HTTP button panel and the app share one entry.
3. **Undo:** `POST /game/undo` (history of `next`, 20 deep).
4. **Per-graphic toggle:** `POST /graphics/{id}/toggle` (button software keys are single requests; take/out stay idempotent for scripts).
5. **Rule overrides:** 4th-down colour and red-zone tint auto/off per show.
6. **Operator-UI hints** stored in control and pushed in events, so panel keys can drive app-local views: `PUT /ui/preview_view`, `/ui/seed_armed`, `/ui/nudge_step`. Alternative: the app exposes its own small socket; control-owned is simpler for Companion.
7. **Alarm acknowledge:** `POST /alarms/ack` (all or by id).
8. **Keyer trial:** `PUT /channels/{ch}/keyer/trial` (preview-only matte) and `POST /channels/{ch}/keyer/apply` (Q5).
9. **Setup resources** for the wizards: venue draft/revisions, capture view (freeze frame), point marks, solve result, lens samples and fit, each a draft until save.
10. **Event payload for key feedback:** per graphic `{rule, operator, gate_state, gate_reason, on_air}`; tracking word; `e95` in inches for display; NEXT ≠ ON AIR flag and NEXT summary text.

## 10. Toolkit notes (egui/eframe on wgpu, D-010)

- Everything drawn here is standard egui: panels, `egui_extras` tables, buttons, text fields, sliders, segmented buttons (selectable labels), progress-style meters (custom painter, a few lines), step list.
- Monitors: wgpu texture from shared memory shown as an `Image`; overlays (NEXT lines on preview, field model, seed crosshair, sample rectangle, calibration points) drawn with the egui `Painter` in the image's rect using the same projection as the engine (the app links `notele-core`). Popups (seed picker) are `egui::Area`s anchored at the click.
- Charts (lens k1, Cb × Cr map): custom painter, or `egui_plot` (MIT/Apache) if Franky prefers; pin and record it.
- Fixed layout in LIVE (no docking) for muscle memory; `egui_dock` is not needed in Phase 1.
- Fonts: the mockups use Inter for legibility; if bundled, Inter is SIL OFL 1.1 (not MIT/Apache/BSD): record it in THIRD_PARTY.md, or keep egui's default fonts. Tabular figures matter for the readouts.
- Touch: not a target in Phase 1. Big controls are ≥ 38 px high, so a touch monitor can work the main keys.
- Input: global key handling while no text field has focus; the app must not steal F-keys from the OS window manager in a way that matters (check on the target desktop).

## 11. Wording

| Engine (SPEC) | Operator sees |
|---|---|
| `GateState::On` | OK |
| `GateState::Off {good_frames}` | Steady 9 of 15 frames |
| `GateState::FadingOut` | Fading · error rising |
| `CutReason::ErrorTooLarge` | Held · position uncertain |
| `CutReason::IdentityUncertain` | Held · unsure which yard line |
| `CutReason::VerifierFailed` | Held · line doesn't match the paint |
| `CutReason::PredictionTooLong` | Held · tracking too slow |
| `CutReason::NoPose` | Held · no tracking |
| `CutReason::InputLost` | Held · no input video |
| `CutReason::Emergency` | Cut · emergency clean |
| `e95_m` | Expected error at the line (95 %), in inches |
| `identity_p` | Which yard line: Sure / Not sure (62 %) |
| verifier score | Paint check: matches the paint (96 %) / not enough paint in view |
| `PoseSource::Predicted {horizon}` | predicting · 12 fr |
| `MatteStats` paintable fraction | turf under the lines 92 % |
| first-down spot | line to gain |
| `taken` | You: IN / OUT |
| scene revision, `RunId`, `FrameId` | engineering details only |

Tracking state word: **Locked** (measured, identity sure) · **Predicting** (no fresh measurement, within 15 fr) · **Searching** (re-acquiring or identity unsure) · **Lost** (no pose).

## 12. Out of scope (this card)

Telestration, virtual ads and other Phase 2 graphics; more than one channel beyond the top-bar tabs (Q9); touch-first layouts; a phone surface (none exists); the installer and diagnostics bundle (M6); Companion module code (M5-08). No functions were removed.

---

## Decided (Caleb, 2026-11-29)

Caleb approved all ten rev-1 recommendations as written. The "(Q1)" … "(Q10)" marks in the sections above point to these numbers.

1. **Staged only.** Every entry is staged on Preview and airs on TAKE; there is no "live entry" mode.
2. **On-air line moves:** out → move → in on TAKE (6 fr out, 10 fr in, about 0.27 s), so a line never slides across players; **glide** for nudges (6 fr).
3. **Auto-take after an action: off by default**, with a per-show switch.
4. **Nudge steps: 1 ft fine, 1 yd coarse** (STEP key and Shift).
5. **Keyer tuning on air:** build the preview-only trial with "Apply to program" **if Franky's estimate fits the render budget** (second matte for preview frames; GPU cost known after M4-06); **otherwise live edits with a one-key revert** to the saved version and the amber "keyer edited live" chip.
6. **Default line looks as drawn:** scrimmage blue, line to gain yellow, 4th down orange-red, red-zone tint red 20 %, 12 in wide; all per-show settings.
7. **Spot entry by field half** (◀ LEFT / RIGHT ▶ as the main camera sees it), not own / opponent territory.
8. **Lines stay on through the play** unless the operator takes them out; the gate handles fast pans and occlusion. No "snap" key.
9. **More cameras: direction confirmed.** Game state and TAKE are shared; each channel gets its own Preview/Program and tracking panel via the channel tabs, keyer presets per camera. Detailed design when the second channel is planned.
10. **Rule-set names: "College / Pro / High school"**, with the rule book and edition in engineering details.

Rev 2 change (Rayleigh's review, within the approval): button panel page 2 carries TAKE (key 8) and OUT (key 16) as on page 1; SEEN → key 24, UNDO → key 25 (§8).
