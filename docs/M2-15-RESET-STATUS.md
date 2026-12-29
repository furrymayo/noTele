# M2-15 reset status: R27 D-066 repair selection picks a candidate; the D-061 (j) regression re-run passes OCCL and FAILS GLOSS (0.532 % against 0.5 %); rayleigh's stop rule fires (to Caleb)

2026-12-29. **NOT ACCEPTED.** The revision 6 candidates are not committed and
nothing is frozen. The presets stay at rev3, and the hold-out is sealed and
unspent. No threshold, residual budget, hold length, denominator, seed,
support rule, gate or hold-out rule changed in R26/R27.

## R26/R27: D-066 repair rows, selection, D-061 (j)

**Protocol.** D-066, declared before any repair row existed and approved by
rayleigh (card comment 7493): 30 rows shaped like the 10 regression OCCL/GLOSS
clips, three seeds each (640000+), drawn with the truth camera as (j) draws
regression rows, no calibration or fixed pose. They form their own D-061
groups (NCAA/NFHS occl and gloss, NBA occl). The objective counts rows with
no on-air footprint first. These rows make no fixed-pose or production-camera
claim.

**Row support** (`reset-r27/rows-report.txt`): first-use basis unchanged from
R25 (21 calibrated, 15 failed). Repair rows 30/30 rendered, twinned and
captured; 26 support-eligible. Not eligible: `ncaa-occl-642005`, `-642006`
(no player in view) and `ncaa-gloss-646003` (gloss 0.6), `-647001` (gloss
1.0) (reflection weight 0). Per group: NBA occl 3/3, NCAA occl 4/6, NCAA
gloss 13/15, NFHS occl 3/3, NFHS gloss 3/3.

**Selection (D-061 as amended by D-066), on 21 first-use + 26 repair rows:**

| Court | Selected | Eligible | Groups A / B / gloss / occl on-air P % | H % | Avail % |
|---|---|---|---|---|---|
| NCAA | Difference 48/64/1.0 | 26/192 | 0.018 / 0.022 / 0.074 / 0.088 | 1.24 / 0.29 / 1.30 / 1.51 | 100 / 100 / 96.8 / 99.4 |
| NFHS | Difference 64/96/1.0 | 28/192 | 0.038 / 0.034 / 0.063 / 0.185 | 0.10 / 0.28 / 0.28 / 0.78 | 97.5 / 96.7 / 97.1 / 100 |

NBA is reported only and stays at rev3. nfhs-A-r0 is still the one row with no
on-air footprint (R25's grazing-view hold); the count-first objective kept it
from deciding the tie. rev3's own tuples are eligible on this basis too.

**D-061 (j), report only.** Revision 6 candidates (only `[difference]` and
`revision` changed) in a detached worktree at `c7cc6ca`, never committed. A
rev3 control at the same head ran first as the attribution baseline.

| Sub-suite | Run | On-air P % | On-air H % | Avail NCAA / NFHS % | Rule (a) |
|---|---|---:|---:|---|---|
| OCCL played | R27 rev3 at head | 0.096 | 1.469 | 100 / 98.92 | PASS |
| OCCL played | R27 (j) rev6 | 0.101 | 1.301 | 100 / 98.92 | PASS |
| GLOSS played | R27 rev3 at head | 0.503 | 0.912 | 100 / 100 | FAIL |
| GLOSS played | R27 (j) rev6 | **0.532** | 0.764 | 100 / 100 | **FAIL** |
| OCCL empty twins | R27 (j) rev6 | 0 | 0.555 | 100 / 100 | PASS |
| GLOSS empty twins | R27 (j) rev6 | 0 | 0.320 | 100 / 100 | PASS |

The rev3 control at head equals R24 exactly, so nothing between `2e2902d` and
`c7cc6ca` (PR #50's snap merge, D-066 tooling) moved a regression number.

Per clip, GLOSS on-air P %, rev3 at head → rev6: ncaa-pan-g100 0.007 → 0.006,
ncaa-static-g0 0 → 0, ncaa-static-g100 0.259 → 0.229, ncaa-static-g30 0.110 →
0.093, **ncaa-static-g60 2.477 → 2.675**, nfhs-static-g80 0.011 → 0.037.

**Where the GLOSS failure sits** (read from the (j) eval JSON; no new run):
- `bb-ncaa-static-g60-s2403` is 85.5 % of the sub-suite's painted occluder
  pixels at rev6 (83.6 % at rev3). Without it GLOSS on-air P is 0.093 %
  (rev3 0.099 %), the footprint-weighted mean of the other five clips.
- In that clip 99.9 % of the painted occluder is the `skin-dark` colour, and
  29 % of the occluder pixels in the logo regions are painted (rev3 27 %).
  Reflections keyed as occluder are 4 429 px, 0.07 % of its footprint.
  So this is not a reflection failure: it is the dark-skin-over-gloss case
  STATUS has named since R18.
- The two eligible repair rows of the same shape (646001, 646002, seed only
  changed) paint 0.11 / 0.14 % at the selected tuple (`reset-r27/gloss-rows.txt`).
  Across every preset measured on s2403 (R20, R23 rev4, R25, rev3, rev6) it
  stays at 2.46–3.29 %.
- Not measured: the colour distance between that player and the plate under
  it, or why this seed and not the repair seeds. That is a regression-clip
  diagnostic and has not been run.

**Rayleigh's R23 stop rule applies:** GLOSS P fails rule (a), so this stops
and goes to Caleb. The hold-out stays sealed and nothing is frozen.

## R25 (2026-12-26, kept)

R25 was **NOT ACCEPTED**. The R25 candidates are not committed and nothing
is frozen. The presets stay at rev3, and the hold-out is sealed and unspent
(D-061 (j): a regression failure means it is not spent). The R24 header
below still describes the state of the rules: no threshold, residual budget,
hold length, denominator, seed or hold-out rule changed.

## R25: recalibrated basis (t_6f054248), D-061 selection, D-061 (j)

**Basis: 21 of 36 tuning rows.** These are the 14 R21-ok rows (calibrations
kept, eval and sweep re-run at D-065 code) plus 7 rows that t_6f054248's
approved snap fix (PR #50 head `199d972`, merged into this branch at
`a33c784`) now calibrates: nfhs-A-r0 and nba-A-r0/r1/r4, nba-B-r0/r3/r5.
They were recalibrated here with the head binary. Control: all 7 venue files
equal t_6f054248's r3 run except for the sport-file path. 15 rows still fail
calibration. Among them are the NCAA gloss 0.6/0.8 rows
(61003/61005/61103/61105), so no NCAA row in the basis has gloss 0.6 or 0.8.

**Selection (D-061, unchanged script):**

| Court | Selected | Eligible | Group A / B on-air P % | H % | Avail % |
|---|---|---|---|---|---|
| NCAA | Difference 64/128/1.0 | 72/192 | 0.025 / 0.040 | 0.385 / 0.079 | 100 / 100 |
| NFHS | Difference 64/128/0.5 | 46/192 | 0.083 / 0.104 | 0.057 / 0.159 | 97.5 / 96.7 |

NBA is reported only and stays at rev3.

**New row nfhs-A-r0 (seed 62001) holds on every frame.** Empty twin 6/6 and
played 48/48 frames hold, all `fewer_than_four_usable_patches`. The ignored
test `r25_twin_patch_tests` (`reset-r25/twin.json`) shows the cause:
- Every ring-1 patch draws 9–11 px, under the 16 px minimum.
- Ring-2 patches draw 0–22 px, and two of them are usable.
- The control row nfhs-A-r2 draws 96–216 px per patch.

This seed's calibrated rig is behind end B (rotation centre x +18.3 m,
3.2 m high), about 29 m from the graphic at a grazing view. That is the
fixed 0.1 m patch at long range. The fit fails closed, so it is not a D-065
defect.

**Consequence for the NFHS objective (a selection-rule finding, reported, not
acted on).** D-061's objective gives a row with no on-air footprint a
worst-row value of infinity. That makes the NFHS worst row infinite for every
tuple, so the tie-break (lowest aggregate R) picked w_c 0.5. A diagnostic
ranking without that row picks 64/128/1.0 (`reset-r25/nfhs-worst-diag.txt`).
This is not a selection: (j) forbids re-selecting after a failure, and
NCAA fails GLOSS on its own (below).

**D-061 (j), report only.** Setup:
- Candidates written as revision 5, because rev4 was used and reverted.
  Only `[difference]` and `revision` change.
- Detached worktree at `a33c784`, head binary, rev5 regression plates;
  played clips and empty twins.
- **Not committed**, so a failure needs no revert.

Results (`reset-r25/SUMMARY-R25J.txt`, `perclip-j.txt`):

| Sub-suite | Run | On-air P % | On-air H % | Avail NCAA / NFHS % | Rule (a) |
|---|---|---:|---:|---|---|
| OCCL played | R24 rev3 | 0.096 | 1.469 | 100 / 98.92 | PASS |
| OCCL played | R25 (j) | **0.580** | 0.614 | 100 / 98.92 | **FAIL** |
| GLOSS played | R24 rev3 | 0.503 | 0.912 | 100 / 100 | FAIL |
| GLOSS played | R23 (j) rev4 | 0.772 | 0.350 | 100 / 100 | FAIL |
| GLOSS played | R25 (j) | **0.904** | 0.344 | 100 / 100 | **FAIL** |
| OCCL empty twins | R25 (j) | 0 | 0.140 | 100 / 100 | PASS |
| GLOSS empty twins | R25 (j) | 0 | 0.043 | 100 / 100 | PASS |

Per clip, on-air P % going from R24 rev3 to R25 (j):

| Clip | R24 rev3 | R25 (j) |
|---|---:|---:|
| ncaa-static-g60 | 2.48 | 3.29 |
| ncaa-static-g100 | 0.26 | 0.69 |
| nfhs-static-g80 | 0.011 | 0.823 |
| nfhs-mixed (OCCL) | 0.066 | 1.000 |
| ncaa-static (OCCL) | 0.22 | 0.50 |

Every empty twin applies at the R20 level or better.

**What it means.** Each candidate the tuning rows choose lowers H and raises
P on the regression set, mostly on glossy floors. The tuning rows don't
predict that trade:
- NFHS tuning group P is ≤ 0.104 %, while the regression NFHS clips reach
  0.82–1.00 %.
- NCAA has no gloss 0.6/0.8 tuning row at all.
- rev3 is the best preset measured (GLOSS on-air P 0.503 % against the
  0.5 % limit, driven by ncaa-static-g60 at 2.5 %).

**Rayleigh's R23 stop rule applies:** GLOSS P still fails after item 4, so
this stops and goes to Caleb. The hold-out stays sealed and nothing is frozen.

## State after R24 (2026-12-24, kept)

No candidate is selected or frozen: the R23
candidate (rev4) was reverted (`8e0997c`, rayleigh R23 ruling 1) and D-061
selection is not re-run on the 14-row basis (rayleigh R23 item 4). This
supplements the unchanged predeclared
`M2-15-RESET.md` and `data/keyer/m2-15-reset-protocol.json`. No threshold,
residual budget, hold length, denominator, seed or hold-out rule changed.
The 36 tuning rows are spent as declared (D-061, D-062, D-063); the 36
hold-out rows are unopened and sealed (D-062 amendment; rayleigh R22: until
t_6f054248 lands; D-061 (j): a regression failure means it is not spent).
The NCAA/NFHS/NBA presets are revision 3, not frozen.

## R24: ring-2 attribution, D-065 (ring 1 first), controls

**Measured first** (ignored test `r24_attribution_tests`, head binary, rev3
presets, rev5 plates; the regression empty twins are a control here, never
selection input). It reproduces R23 exactly. **R23's "plate about 40 % in
view" inference is wrong for s2404:** all 32 patches are in view and
admitted on every frame. The refusals come from four-patch subsets made only
of ring-2 stations on one paint near the court centre (s2404: stations 2, 3
of graphic 1001 and 13, 14 of 1002, plate colour about 169/598/487). One
colour cannot fix the gain, so the whole family interval stays feasible and
the explanation reaches 52.7–53.9 codes over the plate's colour support
against `d_lo` 32. Every subset with fewer than four ring-2 members stays at
or below 25.9. s2302 (19–29 patches in view as the camera moves) is the same
mechanism, up to 128 codes against `d_lo` 64. Ring 1 alone applies on every
frame of all four twins measured. Evidence: `reset-r24/ATTR-R24.txt`,
`CLAIMS-R24.txt`.

**D-065, declared before code (`dcc275f`), code `ff28859`:** the fit runs
on ring 1 first and runs again on both rings only when ring 1 ends with
fewer than four usable, consensus or final-inlier patches; every other ring-1
outcome is final. Fail-closed below four, the 16 cap, the subset bound, the
hold, the gates, the presets and every plate byte are unchanged. RED on
`5956846` (2 of the 8 D-065-era ring tests fail on assertions), GREEN at
head (9/9). The fixture deviates from the requested "40 % visible on gloss
1.0" because R24 refuted that premise; D-065 (f) says so.

**Controls (rev3 presets, rev5 plates, head binary; report only):**

| Set | R20 | R23 (D-063) | R24 (D-065) |
|---|---|---|---|
| Regression OCCL empty twins, NCAA / NFHS avail % | 100 / 100 | 100 / 44.33 | **100 / 100** |
| Regression GLOSS empty twins, NCAA / NFHS avail % | 100 / 100 | 67.53 / 100 | **100 / 100** |
| Regression OCCL played, NCAA / NFHS avail % | 100 / 97.88 | 100 / 44.33 | 100 / 98.92 |
| Regression GLOSS played, NCAA / NFHS avail % | 97.11 / 100 | 89.24 / 98.33 | 100 / 100 |
| Regression GLOSS played, on-air P % | 0.507 | 0.495 | **0.503 (limit 0.5, FAIL)** |

Every NCAA/NFHS empty twin, regression and tuning, applies at the R20 level
or better (tuning twins: 12/12 rows, every frame, 8 patches from ring 1).
Played lighting holds on the tuning rows, R23 → R24 (48 frames each):
ncaa-B-r1 3 → 0, ncaa-B-r3 4 → 0, nfhs-B-r1 5 → 5, all others 0 → 0. The
crowd frames that need ring 2 still get it (`ring2_evidence` 26 frames on
ncaa-B-r1, 31 on nfhs-B-r1). OCCL played passes rule (a) at rev3 again;
**GLOSS on-air P still fails at rev3**: that is the preset question the
recalibrated selection has to answer (rayleigh's stop rule applies after
it). Evidence: `reset-r24/SUMMARY-R24.txt`, `lightstats-{played,empty}-r24.txt`.

**Next (not done):** wait for t_6f054248, recalibrate the 22 failed rows,
run D-061 selection on the larger basis, then (j). The hold-out stays sealed.

## R23: D-063 two-ring sensor stations, D-061 selection, D-061 (j) regression re-run

**Basis: 14 of 36 tuning rows**, 12 of them support-eligible, as in R22 (22
calibration failures, D-061 (b); the M2-03 diagnosis is t_6f054248). NCAA
group A rests on one row (ncaa-A-r1). **No NCAA tuning row has gloss 0.6 or
0.8** (r2/r4 failed calibration), and the clip that fails GLOSS P on the
regression set is `bb-ncaa-static-g60`; so the selection below cannot by
itself claim the GLOSS P fix. D-061 (j) decides it, and it does not.

**D-063 on the tuning rows did what it was declared to do.** rev5 plates:
14/14 region bytes identical to R22, each with 8 + 8 patches. Every
NCAA/NFHS empty twin applies on every frame with 16 patches (NBA twins hold
6/6, fail-closed, reported only). Lighting holds on the played rows at the
rev3 presets, R22 → R23 (48 frames each): ncaa-B-r1 29 → 3, nfhs-B-r1
23 → 5, nfhs-B-r3 14 → 0, ncaa-A-r1 1 → 0, nfhs-A-r5 2 → 0, nfhs-B-r4
1 → 0; **ncaa-B-r3 1 → 4** (`fewer_than_four_consensus_patches`).

**D-061 selection: candidates selected for both gated courts**, the same
tuple: **Difference, `d_lo` 64, `d_hi` 128, `w_c` 1.0** (58 of 192 NCAA
and 46 of 192 NFHS tuples eligible; Min ties Difference and loses on tuple
order). The `eval matte` CLI cross-check matches on all 12 rows.

| Court | Group | On-air P % | On-air H % | Availability % |
|---|---|---:|---:|---:|
| NCAA | A | 0.026 | 0.383 | 100.0 |
| NCAA | B | 0.040 | 0.077 | 93.0 |
| NFHS | A | 0.051 | 0.078 | 100.0 |
| NFHS | B | 0.053 | 0.208 | 96.7 |

Caveats: the tuple is the top corner of the grid in `d_lo` and `d_hi` for
both courts; NCAA group-B availability clears 90 % by 3 points (row
ncaa-B-r3 91.7 %); nfhs-B-r1 is at 89.6 % as a row (the gate is per group).

**D-061 (j) regression re-run: FAIL, reported, not re-selected.** rev4
presets (`syn-bb-ncaa` `[difference]` 32/64/0.5 → 64/128/1.0; `syn-bb-nfhs`
`w_c` 2.0 → 1.0; NBA unchanged at rev3) on the already-opened OCCL/GLOSS
set, played and empty twins, moving framings included, with rev5 plates
(re-captured by the R20 command; 20/20 region bytes identical to rev4).

| Sub-suite | Run | On-air P % | On-air H % | Availability NCAA / NFHS % | Rule (a) |
|---|---|---:|---:|---:|---|
| OCCL | R20 (rev3 preset, rev4 plates) | 0.097 | 1.477 | 100.00 / 97.88 | PASS |
| OCCL | R23 (j) (rev4 preset, rev5 plates) | 0.231 | 0.700 | 100.00 / **47.59** | FAIL (availability) |
| OCCL | attribution (rev3 preset, rev5 plates) | 0.104 | 1.484 | 100.00 / **44.33** | FAIL (availability) |
| GLOSS | R20 | 0.507 | 0.894 | 97.11 / 100.00 | FAIL (on-air P) |
| GLOSS | R23 (j) | **0.772** | 0.350 | 100.00 / 100.00 | FAIL (on-air P) |
| GLOSS | attribution | 0.495 | 0.873 | **89.24** / 98.33 | FAIL (availability) |

Empty-twin control at R23 (j): OCCL NFHS 45.33 % (R20 100 %), GLOSS NCAA
67.53 % (R20 100 %). The attribution run (head binary, rev3 presets from a
detached worktree at `5956846`; report only, not selection) gives nearly the
same empty-twin availability (OCCL NFHS 44.33 %, GLOSS NCAA 67.53 %).

Two separate failures:

1. **D-063 breaks two regression framings, with no players at all.** The
   empty twins of `bb-nfhs-mixed-s2302` (moving) and
   `bb-ncaa-static-g100-s2404` (gloss 1.0) refuse on
   `unbounded_plate_prediction` (49/90 and 45/45 frames at rev4; 50/90 and
   45/45 at rev3), where both applied every frame with the rev4 plates.
   The plate-range distance on the g100 twin rose from 21.8–23.6 codes to
   52.7–53.9 at rev3, above `d_lo` 32, and to 64.8–66.1 at rev4, just above
   `d_lo` 64. The preset is not the cause. Both clips have one plate that
   is only about 40 % in view (region_valid 0.38 and 0.40). My inference,
   not measured: ring-2 stations at 2.5 m on those plates predict out of
   range. This is the failure mode R23's single outer ring showed on the
   tuning rows from 1.5 m out (`reset-r23/FINDINGS-R23.md`). The tuning rows
   did not show it for the two-ring layout, and the regression set was not
   run before D-063 was built, because D-061 keeps it out of design and
   selection.
2. **The rev4 tuple makes GLOSS on-air P worse.** With the plates held at
   rev5, rev3 → rev4 moves GLOSS on-air P from 0.495 % to 0.772 %:
   `bb-ncaa-static-g60` 2.44 → 3.29 %, `-g100` 0.26 → 0.69 %, and
   `bb-nfhs-static-g80` 0.011 → 0.083 %. On-air H falls from 0.873 to
   0.350 %. A higher `d_lo`/`d_hi` keys less of the difference as occluder:
   the trade the tuning rows (no NCAA gloss 0.6/0.8 row) could not see.

**Per D-061 (j): reported, not re-selected; the hold-out is not spent.**
Nothing is frozen.

**Changed in R23.** D-063 (declared `7d5ea15`, code `5956846`; RED on
`e7c2dc0`, GREEN at head) and the rev4 presets (`1876aa6`, D-061 (j)).
Disclosed: D-063's code also changes one line in `robust.rs` (the fit reads
patch labels without the `valid` filter, so ring-2 pixels count) and adds a
ring-2 counter in `diagnostic_run.rs`. Neither is in D-063's "what it
changes" list. In the ring-2-only crowd fixture the plate-range distance
is 22.8 codes against `d_lo` 24, a thin margin.

**Not changed.** Seeds, recipes, calibrations, support thresholds, grid,
eligibility, objective, tie-break and stop rules, budgets, family, hold,
guard tests, the NBA preset.

**Open (needs a decision, not taken here).** Whether D-063 stays and is
fixed for partly visible plates and the gloss-1.0 framing, which would be a
new layout rule declared before code. The alternatives are reverting D-063
and stating the crowd-at-the-logo limit, or another layout. Separately:
whether the rev4 presets stay on the branch as the D-061 (j) record or are
reverted to rev3, given (j) failed (`git revert 1876aa6`).

## R21/R22: D-061 selection on the tuning rows (D-062 re-render)

**Basis: 14 of 36 tuning rows.** 22 rows failed per-seed calibration in the
unchanged M2-03 shots (R21; classified in R22: 12 snapped clicks off truth,
6 pan-coverage refusals, 3 short click yields, 1 distortion check). They are
ineligible under D-061 (b) and were not replaced. The 14 calibrations were
reused as solved in R22.

**D-062 did what it was declared to do.** Players now sit in the first-use
framing. All 14 empty-twin plates (28 files) are byte-identical to R21, so
the flag moved only the players (rayleigh's condition 1). Player fraction
over the footprint, R21 → R22:

| Row | R21 | R22 | R22 support |
|---|---:|---:|---|
| ncaa-A-r0 | 0.00020 | 0.00000 | ineligible (player fraction, player weight) |
| ncaa-A-r1 | 0.00399 | 0.20430 | eligible |
| ncaa-A-r5 | 0.00000 | 0.05108 | ineligible (ordinary floor 0.0996 < 0.10) |
| ncaa-B-r1 | 0.01981 | 0.10248 | eligible |
| ncaa-B-r3 | 0.00000 | 0.02683 | eligible |
| nfhs-A-r2 | 0.00000 | 0.00769 | eligible |
| nfhs-A-r4 | 0.00000 | 0.05326 | eligible |
| nfhs-A-r5 | 0.00000 | 0.05407 | eligible |
| nfhs-B-r1 | 0.00000 | 0.07449 | eligible |
| nfhs-B-r3 | 0.05264 | 0.14263 | eligible |
| nfhs-B-r4 | 0.00000 | 0.03918 | eligible |
| nba-A-r3 | 0.00000 | 0.07361 | eligible (reported only) |
| nba-A-r5 | 0.00000 | 0.10495 | eligible (reported only) |
| nba-B-r1 | 0.00000 | 0.06503 | eligible (reported only) |

12 support-eligible rows (R21: 2); every gated group has at least one. The
`eval matte` CLI cross-check at the rev3 presets matches the sweep on all 12.

**Selection stopped under D-061 (i): no eligible tuple for NCAA or NFHS.**
Nothing was frozen, the presets are unchanged and the hold-out is unspent.
Quality is not what blocks it: 106 of 192 NCAA tuples and 98 of 192 NFHS
tuples meet every raw and on-air P/H limit and integrity counter in both
groups. Every tuple fails footprint availability in **group B**:

| Court | Group A max availability | Group B max availability | Group B at d_lo 64 (top of grid) |
|---|---:|---:|---:|
| NCAA | 97.9 % | 79.2 % | 78.5–79.2 % |
| NFHS | 98.3 % | 77.4 % | 15.7–77.4 % |

D-061 (i) diagnostic (smallest rule-(a) violation, reported only):

| Court | Tuple (mode, d_lo, d_hi, w_c) | Violation | Fails | On-air P / H % group A | On-air P / H % group B |
|---|---|---:|---|---:|---:|
| NCAA | Difference, 32, 48, 0.5 | 1.137 | B availability 79.16 % | 0.018 / 1.872 | 0.016 / 0.342 |
| NFHS | Difference, 48, 64, 0.5 | 1.162 | B availability 77.43 % | 0.032 / 0.200 | 0.029 / 0.632 |

**Mechanism.** At the rev3 presets the availability loss is three rows, each
a lighting hold on "fewer than four consensus patches" (patches are usable,
but no four agree):

| Row (recipe) | Hold frames / 48 | Consensus < 4 | Patches used mean | Empty twin |
|---|---:|---:|---:|---|
| ncaa-B-r1 (32 players, gloss 0.6) | 29 | 29 | 3.62 | 0 / 6 held, 16 patches every frame |
| nfhs-B-r1 (32 players, gloss 0.6) | 23 | 23 | 3.71 | 0 / 6 held, 16 patches every frame |
| nfhs-B-r3 (32 players, gloss 1.0) | 14 | 14 | 5.50 | 0 / 6 held, 16 patches every frame |

Every NCAA/NFHS empty twin applies on every frame with all 16 patches, so
this is not missing evidence (unlike R17's moving framings). The twins
differ only in the players and their reflections. The inferred cause is
players (or their reflections) crowding the logo and covering the sensor
patches on the plate's perimeter next to it, so the fit finds no four
agreeing patches; the counters cannot separate players from reflections,
and patch-level occlusion was not measured. The other 32-player
rows pass (ncaa-A-r1 97.9 %, ncaa-B-r3 97.9 %, nfhs-A-r5 95.8 %), and every
16-player row is at 100 % (no 8-player row is support-eligible). Raising
`d_lo` within the grid does not reach 90 %: group B saturates by `d_lo` 48.

NBA: support-eligible rows held on every frame (played and empty), as in
every earlier round; reported only (D-061 (h)).

**Not changed in R22.** No seed, recipe, player count, calibration, support
threshold, grid, eligibility/objective/stop rule, preset, budget, family,
hold or guard test. The regression re-run (D-061 (j)) and the hold-out (k)
did not run: nothing was selected.

**Open (needs a decision, not taken here).** Whether the lighting evidence
must survive a crowd over the logo (a design change, for example sensor
stations further from the logo), or whether crowding at the logo end is
scoped or held differently. Each changes a declared rule, and the hold-out
stays sealed either way.

## R20: flat sensor patches (D-060), Caleb's "all" ruling

**Why.** Under Caleb's "all" ruling the ≥ 90 % availability gate covers the
moving framings too. R19's diagnostic (re-renders with blur and gloss off)
ruled out blur and gloss and found wood texture inside the fixed sensor
patches: the plate is point-sampled at each pixel-centre ray, the camera
integrates its footprint, and on grain and joints the two disagree by a
different amount every frame of a moving shot. On the identity-lit
`ncaa-pan` twin, patches with plate texture MAD < 6 codes err 0.85–1.0
codes on average; MAD ≥ 10 err 6.5–9.4 (max 18).

**What changed** (`19885e1`, declared first in `e9d9399`). Sensor patches are
chosen at capture from 64 stations on the same ring (the old 16 are every
4th), admitted only where the plate's own texture is ≤ 6 codes MAD in each
channel, at most 16 non-overlapping, nearest to 16 evenly spaced targets.
Load re-derives the choice from the hashed texels and refuses a stale list,
so the rev3 plates were re-captured as rev4 with the same command: **all 20
texel files are byte-identical to rev3**, only the patch lists differ. The
capture report now prints admitted / textured / invalid stations. Nothing
changes per frame.

Tests: four new (`station_tests.rs`), all RED on `e9d9399` (a textured
station chosen, MAD 18.9; τ 6.01 admitted; station 0 not relocated; stale
list loads) and GREEN at head. One existing assertion changed:
`patches_are_ordered_deterministic_and_invalid_candidates_drop` no longer
asserts the count drops after a station is invalidated (D-060 (c) replaces
it with the nearest flat station); it asserts no kept square touches an
invalid texel. Four-clean, dual-feasible, zero-hold, immaterial-dual and
soundness tests unchanged and green.

**Re-measured** once (same already-opened OCCL/GLOSS set, rev3 presets, rev4
plates, binary at `19885e1`, integrity 0). Percentages:

| Sub-suite | Raw P / H | On-air P / H (rule a) | Availability NCAA / NFHS / NBA | Complete-footprint output P / H | Rule (a), D-059 | Old rule |
|---|---:|---:|---:|---:|---|---|
| OCCL R17 | 0.0943 / 1.7323 | 0.1103 / 1.4441 | 77.86 / 86.74 / 0.00 | 0.0817 / 21.2363 | FAIL (availability) | FAIL |
| OCCL R20 | 0.0947 / 1.7321 | 0.0970 / 1.4767 | **100.00 / 97.88** / 0.00 | 0.0872 / 8.3957 | **PASS** | FAIL |
| GLOSS R17 | 0.4998 / 0.9108 | 0.5033 / 0.9024 | 98.56 / 100.00 / — | 0.4973 / 1.7031 | FAIL (on-air P) | PASS |
| GLOSS R20 | 0.5007 / 0.9122 | **0.5069** / 0.8936 | 97.11 / 100.00 / — | 0.4948 / 2.4339 | **FAIL** (on-air P) | FAIL (output H) |

Identity-lit empty twins (`eval matte`): OCCL NCAA 100 %, NFHS 100 % (R17:
77.35 / 82.79), NBA 0 %; GLOSS 100 % on every clip. The per-frame twin
control applies 100 % on every NCAA/NFHS twin, incl. `ncaa-pan` (R17 41/60)
and `nfhs-mixed` (73/90); its support distances are 20.0–23.5 (d_lo 32) and
55.0–61.9 (d_lo 64).

| Clip (played) | Avail. R20 (R17) | On-air P / H | Refused: material amb. / plate-range | Immaterial amb. | Support distance min–mean–max |
|---|---:|---:|---:|---:|---:|
| OCCL nba-static-s2304 (data) | 0.00 (0.00) | — | 14 / 31 | 0 | 54.7–57.6–60.2 |
| OCCL ncaa-pan-s2303 | **100.00** (61.34) | 0.0423 / 1.532 | 0 / 0 | 21 | 20.0–21.8–23.5 |
| OCCL ncaa-static-s2301 | 100.00 (100.00) | 0.2246 / 1.210 | 0 / 0 | 20 | 20.6–22.1–23.9 |
| OCCL nfhs-mixed-s2302 | **97.88** (86.74) | 0.0659 / 1.587 | 1 / 1 | 28 | 55.0–58.2–64.1 |
| GLOSS ncaa-pan-g100-s2410 | 100.00 (100.00) | 0.0070 / 0.098 | 0 / 0 | 1 | 19.5–22.3–26.6 |
| GLOSS ncaa-static-g0-s2401 | 100.00 (100.00) | 0.0000 / 1.164 | 0 / 0 | 0 | 23.1–25.0–28.1 |
| GLOSS ncaa-static-g100-s2404 | 91.11 (95.56) | 0.2593 / 1.414 | 0 / 0 (4 suppressed) | 3 | 20.9–22.1–25.2 |
| GLOSS ncaa-static-g30-s2402 | 100.00 (100.00) | 0.1099 / 1.869 | 0 / 0 | 6 | 21.0–23.1–24.7 |
| GLOSS ncaa-static-g60-s2403 | 100.00 (100.00) | **2.4619** / 0.850 | 0 / 0 | 20 | 20.5–22.7–27.7 |
| GLOSS nfhs-static-g80-s2406 | 100.00 (100.00) | 0.0114 / 0.216 | 0 / 0 | 18 | 54.4–56.7–61.0 |

**Mechanism of what is left.**
- GLOSS on-air P is the same single clip as R17: `ncaa-static-g60` paints
  2.46 % over occluders (dark skin over gloss), identical in raw and output.
  It is the raw keyer, not the lighting guard; Rayleigh's R18 decision 2
  puts its fix on the 36 tuning rows. Not attempted here.
- `ncaa-static-g100` suppresses 4 frames (R17: 2), each a lighting alarm
  with no plate-range, ambiguity or family refusal and 0 patches usable at
  the minimum, i.e. fewer than four usable patches with players over them
  (inferred from the counters). The plate behind this clip is 35 % / 71 %
  valid, so few flat stations exist; it still clears 90 %. The extra
  suppressed footprint is what moves the old rule's output H to 2.43 %.
- `nfhs-mixed` refuses 2 played frames (1 material ambiguity, 1 plate
  range) that its empty twin applies: players, not evidence.
- No retuning; τ = 6 was fixed in D-060 before this run, and no played clip
  had been run under any τ.

**Timing (flagged, not optimised here).** Checked fit per frame (M4 Max,
release, one thread): ncaa-static-g0 50.3 ms mean / 61.2 ms max (R17 44.3 /
52.3 on the same hull pair, texels identical); largest max 67.4 ms
(ncaa-static-g60); ncaa-pan 18.3 / 57.9; nfhs-mixed 12.4 / 22.4. Not isolated
whether the g0 increase is the new patch choice (more usable patches, more
four-subsets) or host load. Still several frame periods: the keyer as
written cannot run live.

## R17/R18: Rayleigh's R16 decisions, Caleb's gate rule (a)

**What changed.** R17 (`c49130d`, `5dd0c4a`, `8a6b73c`) implements Rayleigh's
two R16 decisions, recorded as D-055 (i): the plate-range check runs over the
plate's actual colour support (exact convex hull of valid texel colours,
built at capture, recomputed at load; refusals `plate_support_missing` /
`plate_support_stale`), and in-family ambiguity refuses only when some
feasible in-family explanation is more than `d_lo` (`w_c` weighted) from the
proposal over that support; otherwise the frame applies and is counted
(`immaterial_ambiguity_frames`). R18 makes Caleb's rule (a) the court gate in
`eval matte` (D-059): P/H on on-air frames plus availability ≥ 90 % per
league (NCAA, NFHS; NBA reported), the complete-footprint rule still reported.

Tests (R17): soundness of the support bound against every actual colour and a
dense-`g` brute force (10 seeded cases, a half-vertex mutant goes RED);
immaterial dual applies and is counted, material dual refuses and alarms,
`d_lo` ∓ 0.01 around the largest in-family distance flips refuse/apply; RED on
`8589c4a` for the immaterial dual (`ambiguous_majority`) and the box-corner
fixture (`unbounded_plate_prediction`, 40.38 vs `d_lo` 37.75; support 35.11).
The four-clean boundary, dual-feasible and zero-hold tests are unchanged and
pass. Tests (R18): suppress-to-clean fails on availability, always-on dirty
fails on quality, availability per league at the 0.90 edge, NBA reported
only, unknown league gated.

**Re-measured** once (same already-opened OCCL/GLOSS set, rev3 presets and
plates, binary at `8a6b73c`, integrity 0). Percentages; "on air" = rule (a):

| Sub-suite | Raw P | Raw H | Raw R (ungated) | Output P / H, complete footprint | Output P / H, on air | Availability NCAA / NFHS / NBA |
|---|---:|---:|---:|---:|---:|---:|
| OCCL R16 | 0.094078 | 1.732399 | 40.897 | 0.030724 / 63.849430 | — | 33.85 / 0.00 / 0.00 |
| OCCL R17 | 0.094253 | 1.732339 | 40.868 | 0.081710 / 21.236275 | 0.110252 / 1.444129 | **77.86 / 86.74** / 0.00 |
| GLOSS R16 | 0.499609 | 0.910961 | 81.146 | 0.302195 / 28.239123 | — | 79.14 / 0.00 / — |
| GLOSS R17 | 0.499822 | 0.910806 | 81.111 | 0.497333 / 1.703061 | **0.503299** / 0.902429 | 98.56 / 100.00 / — |

| Sub-suite | Current rule (complete footprint) | Rule (a), D-059 |
|---|---|---|
| OCCL | FAIL (output H 21.24 %) | **FAIL**: on-air P/H pass; availability NCAA 77.86 %, NFHS 86.74 % < 90 % |
| GLOSS | PASS (output P 0.4973 %, H 1.70 %) | **FAIL**: on-air P 0.5033 % > 0.5 %; availability passes |

The 36/36 rows were **not** spent: rule (a) does not pass.

**Mechanism.**
- OCCL availability: two clips. `ncaa-pan-s2303` is 61.34 % available
  (refused: 13 material ambiguity, 5 plate-range); `nfhs-mixed-s2302` is
  86.74 % (10 / 3). The identity-lit empty twins of the same two clips, with
  no occluder at all, refuse almost as much: 60.43 % (7 / 12) and 82.79 %
  (3 / 14). So the loss is evidence-limited, not player-caused: on those
  frames the sensor patches in view (pan: at least 11 used, mean 17.9) leave
  in-family explanations more than `d_lo` apart over the plate's colours
  (pan distances up to 40.4 against `d_lo` 32). The two static OCCL clips are
  100 %; NBA (data-only) stays 0 %.
- GLOSS on-air P: one clip. `ncaa-static-g60-s2403` paints 2.45 % of its
  footprint over occluders (27 % of its occluder pixels), identical in raw and
  output; dark skin over glossy floor is 83 % of the sub-suite's P. This is
  the raw keyer's colour/difference contrast, the per-clip failure reported
  since R11, not the lighting guard. Under the complete-footprint rule the two
  suppressed `g100` frames add P-free footprint to the denominator, which is
  what keeps that rule at 0.4973 %; rule (a) removes them and P lands at
  0.5033 %.
- Neither is a threshold or guard question that R17/R18 may change. No
  retuning was done to reach the gate.

| Clip | Avail. | On-air P / H | Raw P / H | Refused: material amb. / plate-range | Immaterial amb. | Support distance min–mean–max |
|---|---:|---:|---:|---:|---:|---:|
| OCCL nba-static-s2304 (data) | 0.00 | — | 0.0764 / 4.2495 | 14 / 31 | 0 | 57.2–60.8–65.7 |
| OCCL ncaa-pan-s2303 | 61.34 | 0.0489 / 1.513 | 0.0422 / 1.5311 | 13 / 5 | 14 | 20.7–28.6–40.4 |
| OCCL ncaa-static-s2301 | 100.00 | 0.2228 / 1.208 | 0.2228 / 1.2075 | 0 / 0 | 27 | 23.1–26.0–28.8 |
| OCCL nfhs-mixed-s2302 | 86.74 | 0.0700 / 1.561 | 0.0654 / 1.5820 | 10 / 3 | 31 | 53.9–60.3–71.7 |
| GLOSS ncaa-pan-g100-s2410 | 100.00 | 0.0070 / 0.098 | 0.0070 / 0.0983 | 0 / 0 | 1 | 19.5–22.3–26.6 |
| GLOSS ncaa-static-g0-s2401 | 100.00 | 0.0000 / 1.164 | 0.0000 / 1.1642 | 0 / 0 | 0 | 23.9–25.6–28.1 |
| GLOSS ncaa-static-g100-s2404 | 95.56 | 0.2618 / 1.425 | 0.2595 / 1.4330 | 0 / 0 (2 suppressed) | 5 | 19.6–20.8–22.2 |
| GLOSS ncaa-static-g30-s2402 | 100.00 | 0.1100 / 1.869 | 0.1100 / 1.8694 | 0 / 0 | 9 | 22.1–23.9–26.4 |
| GLOSS ncaa-static-g60-s2403 | 100.00 | **2.4547** / 0.848 | 2.4547 / 0.8484 | 0 / 0 | 24 | 21.2–23.4–28.8 |
| GLOSS nfhs-static-g80-s2406 | 100.00 | 0.0114 / 0.216 | 0.0114 / 0.2159 | 0 / 0 | 26 | 55.0–58.1–62.6 |

Identity-lit empty twins (control): OCCL availability NCAA 77.35 %, NFHS
82.79 %, NBA 0 %; GLOSS 100 % on every clip (was 0 % on NFHS g80 in R16).

**Timing (flagged, not optimised here).** The checked fit costs 44.3 ms mean /
52.3 ms max per frame at the largest NCAA hull pair (M4 Max, release, one
thread; the R16 box check was 41.3 / 61.9 ms on the same clip). That is
several frame periods at 59.94 Hz: the keyer as written cannot run live. The
figure goes to the target-timing work; it is not proven and not fixed here.

## R16: Rayleigh's R15 review (F1, F2)

**F1: the plate-range check now searches the D-055 family, not a superset**
(`1019976`). R15 bounded each channel over its own gain and combined the
per-channel maxima, so Y's worst case at one gain could be added to Cb/Cr's
worst case at another. The check now takes, for each admitted four-patch
subset, one shared gain `g` (the joint interval's ends plus every envelope
breakpoint inside it), the shifts that subset admits at that `g`, and the
weighted distance at the plate box's worst joint corner; the maximum over
those explanations is compared with `d_lo`. Between breakpoints every
difference is linear in `g`, so the weighted sum of squares is convex and the
candidates are exact. The per-channel split stays a diagnostic only.
- RED on `5e88c3b` (detached worktree, new tests appended):
  `per_channel_extremes_at_different_gains_are_not_one_explanation` computes
  54.61 against `d_lo` 52.5 where one explanation reaches about 50.4; the
  brute-force test also fails there (case 1: bound 87.02, densest sample
  85.98).
- GREEN at head: the same fixture gives 50.4; the seeded brute-force test
  (12 cases, dense `g`/shift/plate sampling over every four-subset) never
  exceeds the bound and comes within 0.014 codes of it.

**Re-measured** (same already-opened OCCL/GLOSS set, rev3 presets and plates,
binary at `1019976`, integrity 0, both exit 1). F1 lowers the distances by
0.1–0.7 codes and changes almost nothing:

| Sub-suite | Run | Raw P % | Raw H % | Output P % | Output H % | Availability |
|---|---|---:|---:|---:|---:|---:|
| OCCL | R15 | 0.094077190 | 1.732420467 | 0.030696969 | 64.052867747 | 17.186468% |
| OCCL | R16 | 0.094077530 | 1.732399478 | 0.030724472 | 63.849430294 | 17.431084% |
| GLOSS | R15 | 0.499609122 | 0.910960555 | 0.302195453 | 28.537395864 | 64.709281% |
| GLOSS | R16 | 0.499609122 | 0.910960715 | 0.302195453 | 28.239122612 | 65.011060% |

NCAA and NFHS do not clear the output gate, so the 36/36 rows were not spent.

**F2: identity-lit empty control** (`d6046ba`, `d28dcaa`). The existing
empty twins (`empty_floor`, zero occluder pixels, `light_gain` exactly 1 on
every frame, asserted) go through the same checked fit, frame by frame
(ignored tools test `reset_empty_twin_control_reports_the_plate_range_mechanism`).
They still refuse. Per frame the refusal is split three ways (diagnostics,
never read by a decision): the decision's distance over the plate box; the
same check over the admitted sensor colours only (what the residual budgets
alone allow, with no extrapolation); and lower/upper bounds over the drawn
plate's **actual colours** (Rayleigh's F1 alternative; the upper bound is
sound, the lower bound is the exact joint distance at the 64 worst colours).

| Empty twin (`d_lo` / `w_c`) | Applied | Box distance | Sensor colours only | Actual colours lo–hi | Actual colours ≤ `d_lo` |
|---|---:|---:|---:|---:|---:|
| ncaa-static-s2301 (32 / 0.5) | 48/90 | 28.2–35.5 | 14.5–19.2 | 22.9–29.7 | 90/90 |
| ncaa-static-g0-s2401 (32 / 0.5) | 40/45 | 28.6–32.6 | 14.5–17.0 | 23.5–27.5 | 45/45 |
| nfhs-mixed-s2302 (64 / 2) | 0/90 | 69.1–98.5 | 24.8–30.7 | 55.0–76.4 | 73/87 (10 over) |
| nfhs-static-g80-s2406 (64 / 2) | 0/60 | 70.8–77.8 | 25.8–27.7 | 55.9–62.0 | 60/60 |
| nba-static-s2304 (16 / 2), data-only | 0/45 | 75.7–84.2 | 25.6–27.4 | 59.9–66.9 | 0/44 |

Mechanism: for NCAA and NFHS the **residual budget is not the cause**; the
budgets alone stay well inside `d_lo`. The refusals come from extrapolating
the in-family uncertainty over the plate's per-channel colour box (Cb/Cr
about 120–900): its joint corners (strong Cb and strong Cr together) are not
colours the plate contains. Over the actual colours, the NCAA and NFHS empty
floors are within `d_lo` on 268 of 282 checked frames. For NBA (`d_lo` 16)
the budgets alone already exceed the bound.

**What binds on the played clips.** The same split on the played NCAA/NFHS
clips (540 frames; `reset-r16/played-mechanism/`): 256 applied (47.4%),
160 refused as `ambiguous_majority` (29.6%), 122 on the plate range, 2 other.
Actual colours would clear 114 of the 122 plate-range frames. That still
leaves the 160 ambiguous frames. On every one of them the competing
explanation's witness lies within `d_lo` of the proposal over the plate box,
and on 135 of them **every** in-family explanation stays within `d_lo` over
the actual colours. Frame-weighted ceilings (diagnostic estimates, not
measured output): 68.5% with actual colours and the guard unchanged, 93.5%
if ambiguity whose every explanation stays within `d_lo` were admitted. The
output gate needs about 98%. Neither lever is applied here. Actual colours
fit F1's wording, but the live check would need the plate's colour support
precomputed at capture (its convex hull, since the distance is convex in the
plate colour) and a timing check, and on its own it cannot clear the gate.
Admitting immaterial ambiguity changes the guard, which this round keeps
exactly as it is. Both are reported for disposition.

## R15: the declared family (D-055)

D-055 was written, hash-archived and pushed (`1376736`) before any code or
measurement under it. Lighting correction is now a family about identity:
one gain `g` in [0.90, 1.10] shared by Y, Cb and Cr; Y about black (64) with
a shift of at most 8 codes; Cb/Cr about neutral (512) with a shift of at most
24 codes. The capture protocol justifies it: plate and live frame share the
locked shot, exposure, white balance and session, so only floor illuminance
can change, and one illuminance change scales every encoded channel by one
factor. A fit outside it is refused as `outside_lighting_family` and reported
with the refused values; nothing is clamped. Code: `0c0f845`; spread
reporting `a81d181`.

The guard keeps its logic, budgets, `d_lo` plate-range bound, subset bound
and zero-frame hold; only its search domain changed from D-050's box to the
family. The unchanged four-clean boundary regression and dual-feasible test
pass, and in-family twins of both were added. The R14 empty-twin witness
(`gainY 0.5 / offsetY 315`) is now asserted to be outside the family.

Tests whose fixtures had out-of-family truth were changed (D-055 (e)):
- `fit_fixture` truth: per-channel gains 1.25/0.75/1.5 → shared 17/16.
- `robust_b`, `robust_c`, `robust_i` grids: 0.90/1.10 → 0.92/1.08. A truth
  of exactly 0.90 or 1.10 quantises to 0.8988/1.1012 in 10-bit codes and is
  refused; tracking is asserted strictly inside the bound.
- `e0_genuine_large_steps…`: 1.25/0.80 steps now assert the reported
  `outside_lighting_family` refusal (new test); tracking is asserted at
  1.08/0.92.
- Lookalike majorities (`e0_lighting_like_tan…`, `e0_thirteen…`, the live
  GPU ambiguity test) mimic an in-family step (Y 427, g 1.08) instead of
  Y 434 (g 1.101, now outside), so the guard, not the family, is tested.
- `e0_three_identical_occluders…`: four tan jerseys (Y gain 1.48) are no
  longer a lighting explanation and track; four patches showing the
  unchanged plate colour are the in-family dissent and stay ambiguous.
- Chroma assertions judge the corrected plate colour, not gain-1 offsets.

## R15 native regression, not fresh validation

Same already-opened SYN-BB-OCCL/GLOSS set, rev3 presets and plates as R14
(preset hashes checked before and after), source `a81d181`, one evaluation
per sub-suite, new output paths. All integrity counters are zero. Percentages
use the complete footprint; suppressed floor counts as holes.

| Sub-suite | Run | Raw P % | Raw H % | Raw R %, ungated | Output P % | Output H % | Availability |
|---|---|---:|---:|---:|---:|---:|---:|
| OCCL | R14 (D-050 box) | 0.094210780 | 1.732233944 | 40.878703287 | 0 | 77.767946821 | 0% |
| OCCL | R15 (D-055) | 0.094077190 | 1.732420467 | 40.897779820 | 0.030696969 | 64.052867747 | 17.186468% |
| GLOSS | R14 (D-050 box) | 0.502703361 | 0.912721696 | 81.151802935 | 0 | 79.956845143 | 0% |
| GLOSS | R15 (D-055) | 0.499609122 | 0.910960555 | 81.145654334 | 0.302195453 | 28.537395864 | 64.709281% |

Both commands exit 1, correctly: output H misses 2% by a wide margin. Raw P/H
barely move (the raw key now uses verified corrections where they exist).

| Clip (preset `d_lo` / `w_c`) | Available | Refused: ambiguous / plate-range | Plate-range distance min–mean–max |
|---|---:|---:|---:|
| OCCL nba-static (16 / 2) | 0% | 14 / 31 | 73.1–77.1–83.5 |
| OCCL nfhs-mixed (64 / 2) | 0% | 41 / 49 | 67.6–74.6–81.8 |
| OCCL ncaa-pan (32 / 0.5) | 22.6% | 27 / 14 | 25.8–31.7–41.9 |
| OCCL ncaa-static (32 / 0.5) | 47.8% | 27 / 20 | 28.5–31.6–34.4 |
| GLOSS nfhs-static-g80 (64 / 2) | 0% | 26 / 34 | 69.5–72.8–76.8 |
| GLOSS ncaa-static-g0 | 84.4% | 0 / 7 | 29.5–31.1–33.6 |
| GLOSS ncaa-static-g30 | 80.0% | 9 / 0 | 27.4–29.0–31.5 |
| GLOSS ncaa-static-g60 | 46.7% | 24 / 0 | 26.4–28.3–30.5 |
| GLOSS ncaa-static-g100 | 84.4% | 5 / 0 | 23.4–24.8–25.7 |
| GLOSS ncaa-pan-g100 | 98.3% | 1 / 0 | 23.9–26.5–30.6 |

No frame was refused as `outside_lighting_family` or `implausible_chroma`:
the synthetic lighting is inside the family (applied gains 0.996–1.003,
shifts under 1 code). Per-clip raw failures remain: OCCL NBA raw H 4.25%,
GLOSS NCAA g60 raw P 2.45%.

## Mechanism

1. **The family removed the non-physical ties, not the plate-range refusals.**
   The plate-range check compares `d_lo` with the weighted spread
   `sqrt(uY^2 + (w_c uCb)^2 + (w_c uCr)^2)` of in-family explanations over
   the drawn plate's colour range. Each channel's spread is of the order of
   that frame's residual budget (`6 + 1.4826 MAD`, at least 6 codes; the
   explanations of four patches can sit anywhere inside their budgets), and
   gain extrapolation from wood to paint and logo colours adds to it.
   Measured mean spreads are 19–28 codes per channel. With `w_c` 2, a
   6-code spread in every channel already weighs `sqrt(36 + 144 + 144) = 18`,
   above NBA's `d_lo` 16; NBA and NFHS measure 67–84 against 16 and 64.
   NCAA (`w_c` 0.5, `d_lo` 32)
   measures 23–42 and passes about half the time. On frame 0 of the existing
   empty g0 twin (zero occluder pixels) the checked fit still refuses
   (`unbounded_plate_prediction`, distance above 32); the played g0 clip
   refuses 7 of 45 frames on the plate range with none ambiguous.
2. **Ambiguity inside the family is real and fails closed.** Players over
   sensor patches can look like an in-family lighting change; 0–41 frames
   per clip refuse as `ambiguous_majority`. This is the guard working.
3. **The output gate needs about 98% frame availability.** A refused frame
   suppresses the graphic, and the evaluator counts that ordinary floor as
   holes, so output H ≤ 2% needs nearly every frame verified. Only one clip
   (98.3%) reaches that.

So `d_lo` and `w_c` are doing two jobs: the matte threshold they were tuned
for (rev3, point-estimate era) and, since R14, the tolerance on lighting
certainty. Under D-055 the second job's irreducible spread exceeds the rev3
values on two of three courts. That is a design finding, not a tuning
target here: presets and thresholds are unchanged, and the declared
36 / 36 rows were not spent chasing it.

## Operator requirements (end-B first-use plate, D-053)

For the correction to stay inside the family, an operator-captured plate
must come from the same locked head, framing and zoom as the shot keyed
live; the same session; iris, shutter, gain and white balance unchanged
between plate and show; and the lights at event level and warmed up. A
house-to-show lighting change, a blackout or colour wash, or any exposure
change makes the plate a different lighting state: the keyer refuses
(`outside_lighting_family`) and the graphic is suppressed rather than
corrected. The family is a stated assumption until checked on the M2-13b
end-A medium (small-sample, not yet run).

## Verification

R18: see the R18 entry in `docs/STATUS.md` for the final-head gates (the
eval change is gate logic only; the numbers above were re-produced at the
final head).

R16 at `d28dcaa` (code head; the docs commit after it changes no code):
release workspace 998 pass / 0 fail / 69 ignored (matte 85 / 1 ignored,
tools 363 / 18 ignored); clippy `-D warnings`, rustfmt, hygiene (360 files)
and `lint-types` (0 foreign types) pass; the empty-twin control and the
played-clip split ran on all listed clips (exit 0). Native regression binary
at `1019976`. Logs and per-frame JSON are in the card's private `reset-r16/`.

R15, at `a81d181`: full release workspace 995 pass / 0 fail / 68 ignored (matte
82 / 1 ignored, tools 363 / 17 ignored); the explicit empty-twin witness
passes; clippy `-D warnings`, rustfmt, hygiene (360 files), `lint-types`
(0 foreign types) and release build pass. One `notele-engine` realtime test
(`video_rt`, untouched here, from main) failed once under host load 27–37 and
passed alone at load 9 and in the final full run. Mac developer evidence
only: not Linux CI, target timing or on-air acceptance.

## R14 history (D-050 box), kept

R14 (`a0da077`, handoff `4dff12a`) implemented the feasibility guard, the
zero-frame hold, output suppression and complete-denominator accounting, and
measured 0% availability (table above). On frame 0 of the existing empty g0
twin an independent witness fitted four admitted wood patches with
`gainY 0.5 / offsetY 315.437714` inside their budgets, differing from the
proposal by up to 283.754714 codes over the plate Y range 63.37–905.97,
versus `d_lo` 32. That alternative is what D-055 now refuses as
non-physical. The first R14 diagnostic mistakenly used the played g0 clip;
its failed receipt is retained.

## Not proven

Live timing of the lighting check (44.3 ms mean / 52.3 ms max per frame on an
M4 Max, several frame periods; goes to the target-timing work).
Fresh medium A/B quality and the declared tuning/hold-out run; real T-MATTE
on the M2-13b delivery (small sample; the delivery is final, no reshoot);
the family on real footage; medium-B plate coverage; real contact-sheet
acceptance and Caleb's visual sign-off. Under D-054 the delivered court clips
give the gate nothing to work with, so any real-floor claim for the keyer is
about matte quality only and is not live readiness. Nothing is merged,
deployed, tagged or released.
