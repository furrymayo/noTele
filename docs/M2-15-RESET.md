# M2-15 bounded reset: design and predeclared proof protocol

Declared 2026-12-19, before any reset render, tuning measurement or hold-out
access. Authorization: Rayleigh's December 18 bounded-reset instruction and
Caleb's December 19 priority on the admitted Codex Sol worker. This is a design
and protocol, **not an implementation or passing proof**. D-050's failed
rounds remain evidence; D-051, D-052 and D-053 remain binding on integration.

## Safety decision, before implementation

The rejected-patch point fit is not a feasibility decision. The ordinary test
`e0_four_clean_budget_boundary_patches_must_hold_or_stay_bounded` remains
unchanged: identity supports its four clean observations but the current
point-estimate algorithm applies a correction with a 28-code residual against
a six-code budget. No additional plausibility or rate heuristic repairs that.

Keep the existing per-patch medians, admission rules and budgets
`b[i,ch] = 6 + 1.4826 * MAD(frame - plate)`. Do not inflate a budget to make a
fit pass. A proposed six-scalar correction is provisional until checked
against **all** admitted four-patch subsets, including mixtures of its inliers
and outliers, not just the rejected set. For each subset require simultaneous
feasibility of its three channel constraints:

```
abs(frame[i,ch] - gain[ch] * plate[i,ch] - offset[ch]) <= b[i,ch]
0.5 <= gain[ch] <= 2
abs(offset[Cb]) <= 24; abs(offset[Cr]) <= 24
```

Use the full affine physical family for the feasibility check even when the
point proposal used a reduced model. This is conservative: narrowing the
alternative family because the majority's proposal chose a reduced model
could hide a clean explanation. No lower-priority point fit or truth mask is
allowed to label a patch clean.

For one channel, eliminate the shared offset: each patch defines an offset
interval at a gain. Requiring every lower interval endpoint to be <= every
upper endpoint gives linear gain inequalities, intersected with [0.5,2] and
chroma's offset bounds. An empty gain interval means infeasible. Otherwise
intersect the offset intervals at an interior feasible gain to obtain a
witness. Retain inclusive boundary feasibility; numerical uncertainty must
refuse/hold, never turn a possibly feasible alternative into an empty set.
All three channels must use the **same four patch identities**.

A material conflict exists if a feasible clean subset contains an observation
whose residual under the proposal exceeds that observation's existing budget.
Then return no correction / `ambiguous_majority`, with witness and support in
diagnostics. Recheck the **final** proposal, not merely the initial point fit.
Reject a final proposal with fewer than four own inliers. Bound subset work
explicitly (65536 examined subsets per frame); exhausting the bound returns no
correction with `feasibility_budget_exhausted`, never an unchecked success.
No raster-sized persistent state, learned colour history, enclosing-sphere
test or segment re-allocation is introduced (D-032).

The provable contract is an observation-residual contract, not uniqueness of
the six numerical parameters: if at least four **admitted** clean patches are
jointly explained by a correction in the physical family within their budgets,
then an applied proposal must explain every one of those clean observations
within its own budget. Otherwise a four-clean subset containing the violated
observation supplies a feasible conflict and the frame must hold. Three clean
patches, admission incorrectly removing the clean evidence, an incorrect noise
model and extrapolation beyond sensor colours remain limitations. Report them;
do not call this a logo-wide error guarantee or a physical-lighting oracle.
Different affine parameters that are observationally indistinguishable at the
sensor colours are not evidence that extrapolation over a white marking is
safe. For every feasible four-patch polytope, also bound its predictions at
the minimum and maximum of **all valid drawn plate colours**, per channel.
Enumerate the vertices of the bounded gain/offset constraint polygon; linear
predictions attain extrema there. Compare those extrema with the proposal's
predictions at the same colours. Let u[ch] be the largest absolute difference
over both colour endpoints and all feasible subsets. If
`sqrt(u[Y]^2 + (w_c*u[Cb])^2 + (w_c*u[Cr])^2) > d_lo`, refuse with
`unbounded_plate_prediction` and lighting confidence zero. A non-finite,
unbounded or numerically indeterminate polytope also refuses. This uses the
preset's existing full-paint difference threshold, not a new tunable error
allowance; no extra numerical budget is fitted on acceptance. Taking separate
channel/range maxima is conservative even when their worst colours do not
occur at the same pixel. The decision procedure therefore needs the selected
difference parameters and drawn plate ranges; add an explicit checked API,
not an implicit default or truth-only side path. Do not skip subset checks
merely because every observed patch is an inlier: a narrow sensor range can
still leave a materially different plate prediction feasible. This check is
necessary for release alongside the clean-observation contract. It is not a
claim that d_lo alone proves P/H under noise: the unchanged measured quality
and availability gates still have to pass. The cost may be refusal on a clean
but under-conditioned view; that cost is reported, never solved by widening
bounds or treating a suppressed logo as a matte pass.

## Hold: fail closed, with no asserted positive safe duration

There is no measured all-row safe hold interval. Set the **display-safe hold
bound to zero frames**. Every missing, ambiguous, invalid or work-budget-
exhausted fit raises an alarm on its first frame and has lighting confidence
zero. Preserve only the last verified six scalars plus a saturating age
counter for diagnostics/recovery. Never overwrite that correction with
identity and never call identity safe. At cold start the stored identity is
unverified and must not authorize a visible graphic. A later verified frame
may recover without a temporal-rate bypass.

The tools session must propagate this decision to actual output, not merely
increment an alarm counter. Expose lighting confidence with the keyed frame;
compositor output must be suppressed on unverified frames. Offline matte
evaluation must retain the raw key metrics and separately report suppressed
frames/footprint and effective graphic availability. Judge **both** raw P/H
and effective-output P/H against the unchanged limits, with the same complete
footprint denominator and without dropping any suppressed frame. Effective
output sets the graphic key to zero on unverified frames; its ordinary field
weight therefore counts as holes. Require ordinary non-reflection floor support
of at least 0.10 of the footprint in each proof row, so an all-logo-off result
cannot pass by having no measurable ordinary floor. Suppressed pixels cannot
be used to turn all-logo-off output into a P/H pass. For this reset the
conservative transition is immediate suppression (no positive unsafe fade
interval); keep the existing camera-confidence gate thresholds unchanged.
A future positive held/fade interval requires measured error bounds, not the
old unmeasured 30-frame constant.

## Fixed tuning and validation protocol

The machine-readable recipe declaration is
`data/keyer/m2-15-reset-protocol.json`. Its seed formula and recipe order are
fixed before generation. No input in its `holdout` split may be rendered,
opened, inspected or used to choose a preset before the candidate freeze.
Previously opened SYN-BB/medium32/round-1..3 outputs are regression data, not a
fresh hold-out. Preserve their failures and per-clip results.

- First-use geometry: D-053 `data/graphics/bb-first-use.toml`, graphic 1201
  for medium A and 1202 for medium B, including the 0.5 m footprint margin.
  Resolve the expressions through the sport loader; never substitute the old
  division-line boxes. These are synthetic analogous end-area shots, not the
  real camera's pose or a claim to reproduce its pixels.
- Use NCAA, NFHS and NBA presets. For each seed build calibration with the
  existing M2-03 calibration/annotation/solve path and add both locked end aims.
  Medium focal is 2800 px, aim at the sport's lane centre x with the sign for
  A/B, y=0; the mount/optics come from that seed's calibration. Played and empty
  truth geometry must match the calibration view, but the evaluator draws
  plates with the solved venue's fixed pose, never with truth substituted.
- Every recipe has 48 played frames. Capture from six explicit empty frames
  at the same seed/view/gloss, with lighting at its reference level. Flicker
  rows use the existing FAST model: amplitude 0.05, frequency 7.5 Hz. Static
  rows have no flicker. Do not call this spatial/rolling-shutter lamp proof.
- Recipe order per court/end: gloss .3 / 8 players / static; .6 / 32 / static;
  .8 / 16 / static; 1 / 32 / static; .6 / 16 / FAST; 1 / 32 / FAST. The same
  shapes occur in both splits, with disjoint new floor/player seeds.
- Qualify tuning support **before** opening tuning key metrics: graphic has
  in-view plate coverage and positive footprint; weighted player support is
  at least 0.005 of footprint and at least 1000 pixels; gloss >=.6 also has
  at least 1000 weighted reflection pixels. Below-support rows stay reported
  as ineligible; do not erase them. Do not automatically search replacements.
  Any replacement protocol is declared before generating its inputs.
- Hold-out coverage uses the same eligibility rules. An ineligible hold-out
  does not disappear from the denominator or become a success: report proof
  coverage incomplete, with no replacement, preset change or second look.
- Tuning search: keep the existing include/exclude colour entries unchanged;
  sweep Difference/Min, d_lo in [8,16,24,32,48,64], d_hi in
  [32,48,64,96,128] with d_hi>d_lo, chroma weight in [.5,1,2,4]. Choose one
  preset per court by minimum worst-row max(P/.005,H/.02); tie-break lower
  aggregate R, then stable tuple (mode,d_lo,d_hi,w_c). Do not change the
  search after inspecting hold-out or old acceptance. All rows and Pareto
  results remain in the report, including raw and effective availability.
- Freeze source SHA, all preset bytes/hashes, calibration/graphics hashes,
  renderer/evaluator identity, manifest hashes and this protocol before any
  hold-out input access. Run hold-out once. No candidate editing after that
  access. P<=.005 and H<=.02 are unchanged; R is measured/reported ungated.
  Report each court/end first-use group and every clip, alongside the native
  OCCL/GLOSS regression aggregates. Passing one aggregate is not proof of
  the other groups. Eligibility and suppressed-output accounting must also
  pass; lack of a meaningful visible graphic is not a matte success.

## Required causal checks and handoff

Keep the original boundary regression ordinary and unmodified. Add a dual-
feasible case that asserts no fit **and immediate alarm**, inclusive-boundary
and mixed-inlier-subset feasibility cases, physically infeasible controls,
permutation invariance, fail-closed work-budget exhaustion and final-refit
coverage. Add cold-start, first ambiguous frame, prolonged ambiguity beyond
30 frames, invalid input and verified recovery tests. Prove output suppression
through the real tools key/composite seam and prove the evaluator cannot
claim a pass by discarding suppressed frames. Each new behavior must be shown
RED before its implementation, then GREEN, preserving both receipts.

Keep prior P/H failures visible: medium32 gloss .6 P/H .68207%/2.04146%,
gloss 1 P/H 1.00385%/1.45240%; OCCL NBA H 4.2634%; GLOSS NCAA gloss .6
P 2.4546%. These are historical values, not new reset measurements.

Host builds follow AGENTS: shim environment, CARGO_TARGET_DIR unset, quiet-
window wait before every build/test/render/encode; disk guard 60/20 around
actual media writers. Integrate main without rewriting shared history,
preserve D-050/051/052/053, then run exact-head gates and independent review.
No PR while safety, hold/output, medium or coverage gates remain unresolved.

The real delivery is final, no reshoot. Real small-sample T-MATTE uses that
existing delivery, with absent medium-B empty coverage treated as an explicit
plate-design/coverage limitation. No invented real scores, contact sheet or
Caleb visual sign-off. Main stays untouched. Rollback: retain the pushed
pre-reset candidate and all failed evidence; reset work is feature-branch-only
and unpromoted until verified.
