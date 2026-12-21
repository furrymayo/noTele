# M2-15 reset status: D-055 lighting family measured; availability still fails the output gates

2026-12-21. **NOT ACCEPTED.** This supplements the unchanged predeclared
`M2-15-RESET.md` and `data/keyer/m2-15-reset-protocol.json`. No threshold,
preset, residual budget, hold length, denominator, seed or hold-out rule
changed. The 36 tuning / 36 hold-out rows are still unspent and unopened.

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

At `a81d181`: full release workspace 995 pass / 0 fail / 68 ignored (matte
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

Fresh medium A/B quality and the declared tuning/hold-out run; real T-MATTE
on the M2-13b delivery (small sample; the delivery is final, no reshoot);
the family on real footage; medium-B plate coverage; real contact-sheet
acceptance and Caleb's visual sign-off. Under D-054 the delivered court clips
give the gate nothing to work with, so any real-floor claim for the keyer is
about matte quality only and is not live readiness. Nothing is merged,
deployed, tagged or released.
