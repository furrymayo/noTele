# M2-15 reset status: safe refusal is implemented, availability is not solved

2026-12-19. **NOT ACCEPTED; no PR.** This supplements the unchanged predeclared
`M2-15-RESET.md` and `data/keyer/m2-15-reset-protocol.json`; it does not revise
their feasible family, thresholds, seeds, search or hold-out rules.

## Implemented and exercised

The reset safety/output slice is commit `a0da077` on `m2/hardwood-keyer`:

- Joint four-patch affine feasibility includes mixed initial inliers/outliers,
  inclusive boundaries, final-refit support and a bounded subset-work refusal.
- Checked display authorization also bounds feasible predictions over the valid
  drawn plate colour range with the actual selected difference parameters.
- The display-safe hold is zero frames: missing/ambiguous/invalid fits alarm
  immediately, retain the last verified correction diagnostically and suppress
  compositing. Identity is not a verified fallback.
- Tools retain raw key metrics and separately judge effective-output P/H using
  the same complete denominator. Suppressed ordinary floor counts as holes.
  The proof table cannot promote a raw-key pass when output is unavailable.

The original four-clean boundary test is unchanged and passes. The immediate
alarm, white-marking extrapolation, GPU-key/composite suppression, evaluator
accounting and proof-table false-PASS checks have retained RED and GREEN
receipts. Positive bounded-prediction and verified/ambiguous/recovered GPU
controls also pass. No camera-confidence thresholds or patent rules changed.

## Actual native regression, not fresh reset validation

Input is the **already-opened** SYN-BB-OCCL/GLOSS set and existing rev3 plates.
The presets are unchanged. One diagnostic evaluation per sub-suite, new output
paths, source `a0da077`; no new render, capture, tuning or held-out input access.
All integrity counters are zero. Percentages below use the complete footprint.

| Sub-suite | Clips / frames | Raw P % | Raw H % | Raw R %, ungated | Output P % | Output H % | Availability |
|---|---:|---:|---:|---:|---:|---:|---:|
| OCCL | 4 / 285 | 0.094210780 | 1.732233944 | 40.878703287 | 0 | 77.767946821 | 0% |
| GLOSS | 6 / 300 | 0.502703361 | 0.912721696 | 81.151802935 | 0 | 79.956845143 | 0% |

Both diagnostic commands exit 1, correctly. Every one of the 585 frames is
suppressed. This is not a usable keyer and not a matte success. GLOSS also
misses the unchanged raw P limit (0.5%). The new raw key uses the retained
unverified identity diagnostically because no frame verified; it is not
bit-identical to the historical rev3 run that applied point estimates.

Per-clip failures remain visible: OCCL NBA raw H 4.249508299%, GLOSS NCAA g60
raw P 2.473323723%. Historical medium32 and earlier acceptance failures remain
in D-050/STATUS; no fresh first-use medium score is claimed. The diagnostic
GLOSS sheet's source and output-composite columns are byte-identical: the
absence of a graphic is the failure, not visual acceptance.

## Why refusal is not just a numerical solver defect

On frame 0 of the **existing empty g0 twin**, with zero occluder-mask pixels,
an independent witness construction finds gainY 0.5, offsetY 315.437714 and
identity chroma. It fits four admitted natural-wood patches inside each actual
channel budget. Their plate Y medians are about 620–644 codes; the valid plate
Y range is 63.366699–905.970398. The alternative differs from the point proposal
by up to 283.754714 codes at that range's endpoints, versus d_lo 32.

The witness construction does not call the production polygon routine. Both
this physical explanation and the near-identity proposal fit the selected
sensor evidence; they disagree materially elsewhere. Rejecting **every** such
affine four-subset can therefore suppress an unchanged empty floor. This is a
sensor-evidence/physical-model availability question, not permission to remove
feasibility checks, inflate budgets or tune on acceptance.

The first diagnostic mistakenly selected the played g0 clip, whose players
are outside the logo footprint; its full-frame-empty assertion failed. That
receipt is retained. The successful diagnosis explicitly requires the existing
empty twin and verifies its complete matte is zero.

## Verification and remaining decisions

- Full workspace default tests pass; matte 78 pass / 1 ignored, tools 347 pass /
  16 ignored at the safety slice. With the additional explicit witness diagnostic,
  tools release is 347 pass / 17 ignored; the witness is separately run and passes.
- Workspace all-target clippy with `-D warnings`, rustfmt, hygiene and release
  build pass; `lint-types` reports zero foreign geometry types. Mac developer
  evidence is not Linux CI equivalence, target timing or on-air acceptance.
- Native aggregate figures were recomputed from individual clips and reflection
  weights. Quiet waits precede heavy work; disk guard wraps output writers.

**Rayleigh disposition required before more experiments:** a justified and
validated lighting family or revised sensor-evidence contract that can provide
both safety and availability. No narrower feasible family, different clean
support assumption or new protocol is selected here. Do not spend the declared
36 tuning / 36 untouched hold-out rows merely to rediscover all-off output.

Main `d32c781` still needs integration. Read-only merge-tree auto-merges code,
but conflicts in DECISIONS/STATUS require third-profile reconciliation under
AGENTS. Preserve D-050 and main D-051/052/053; no merge or shared-history rewrite
has been attempted.

The existing real delivery is final, **no reshoot**. Small-sample real T-MATTE,
medium-B plate coverage, real contact-sheet acceptance and Caleb's visual
sign-off remain unmeasured/ungranted, not pending new footage. Fresh medium A/B
quality, fresh validation, complete passing CI/timing and independent review
are still unproven. Nothing is merged, deployed, tagged or released.
