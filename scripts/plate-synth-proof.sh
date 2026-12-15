#!/usr/bin/env bash
# M2-15 calibrated fixed-view proof, synthetic ONLY (D-050).
# usage: bash scripts/plate-synth-proof.sh DIR [all|calibration|bind|render|capture|eval|contact|table|self-test] [all|wide|medium] [all|0.6|1.0]
# Use stages (and NOTELE_CALIB_STAGE/NOTELE_CALIB_SHOT for the reused
# calibration builder) to keep foreground worker commands under 350 s.
# NOTELE_QUIET_GUARD, when set, names the host guard called before each
# heavy invocation. No override/exemption is provided.
set -euo pipefail
OUT=${1:?usage: plate-synth-proof.sh DIR [stage] [shot] [gloss]}
STAGE=${2:-all}
SELECT_SHOT=${3:-all}
SELECT_GLOSS=${4:-all}
ROOT=$(cd "$(dirname "$0")/.." && pwd)
BIN=${NOTELE_TOOLS:-$ROOT/target/release/notele-tools}
HELPER="$ROOT/scripts/plate-synth-proof.py"
CAL="$OUT/calibration"
SOURCE="$CAL/bb-ncaa-s7"
case "$STAGE" in all|calibration|bind|render|capture|eval|contact|table|self-test) ;; *) exit 64 ;; esac
case "$SELECT_SHOT" in all|wide|medium) ;; *) exit 64 ;; esac
case "$SELECT_GLOSS" in all|0.6|1.0) ;; *) exit 64 ;; esac
python3 "$HELPER" check-output "$OUT" "$ROOT"
mkdir -p "$OUT"

quiet() {
  if [[ -n ${NOTELE_QUIET_GUARD:-} ]]; then "$NOTELE_QUIET_GUARD" wait; fi
}
run() {
  # eval_case calls run in an OR-list, where bash disables errexit.
  # Guard failure must return explicitly, never fall through to the tool.
  quiet || return $?
  if [[ $1 == synth ]]; then
    df -h ~
    python3 "$HELPER" check-space "$OUT"
  fi
  printf 'plate proof:'
  printf ' %q' "$BIN" "$@"
  printf '\n'
  "$BIN" "$@"
}
# One case has its own venue: references for gloss 1.0 must not silently
# replace gloss 0.6's capture before the latter is evaluated.
each_case() {
  local action=$1 shot gloss tag focal aim graphic case_id venue
  for shot in wide medium; do
    [[ $SELECT_SHOT == all || $SELECT_SHOT == "$shot" ]] || continue
    if [[ $shot == wide ]]; then focal=1900; aim=0,0; graphic=all
    else focal=2800; aim=-11.43,0; graphic=1002; fi
    for gloss in 0.6 1.0; do
      [[ $SELECT_GLOSS == all || $SELECT_GLOSS == "$gloss" ]] || continue
      if [[ $gloss == 0.6 ]]; then tag=60; else tag=100; fi
      case_id="$shot-g$tag"
      venue="$OUT/venues/$case_id/court.toml"
      "$action" "$shot" "$gloss" "$focal" "$aim" "$graphic" "$case_id" "$venue"
    done
  done
}
calibration() {
  quiet || return $?
  # Do not reproduce M2-03's venue plan/annotation/solve here.
  NOTELE_CALIB_PRESET=bb-ncaa bash "$ROOT/scripts/calib-synth-proof.sh" \
    "$CAL" "${NOTELE_CALIB_STAGE:-all}"
}
bind_case() {
  local shot=$1 graphic=$5 id=$6 venue=$7
  [[ -f "$SOURCE/venue/court.toml" ]] || { printf 'run calibration stages first\n' >&2; return 2; }
  mkdir -p "$OUT/venues/$id"
  # Lens references are relative paths into nested directories. Preserve
  # the whole calibrated bundle, not only the top-level venue header.
  cp -R "$SOURCE/venue/." "$OUT/venues/$id/"
  python3 "$HELPER" bind "$venue" "$ROOT/data/keyer/syn-bb-ncaa.toml"
  # The medium shot shows the -x logo, not the opposite end of court.
  # Keep original expressions and image bindings; do not invent geometry.
  python3 "$HELPER" graphics "$ROOT/data/graphics/bb-test.toml" "$OUT/graphics-$shot.toml" "$graphic"
}
render_case() {
  local shot=$1 gloss=$2 focal=$3 aim=$4 id=$6
  run synth --preset bb-ncaa --seed 7 --motion static --focal "$focal" --aim "$aim" \
    --frames 12 --occluders 8 --gloss "$gloss" --empty-floor --out "$OUT/empty/$id"
  run synth --preset bb-ncaa --seed 7 --motion static --focal "$focal" --aim "$aim" \
    --frames 12 --occluders 8 --gloss "$gloss" --out "$OUT/played/$id"
  python3 "$HELPER" views "$OUT/empty/$id" "$OUT/played/$id" "$SOURCE/$shot"
}
capture_case() {
  local shot=$1 id=$6 venue=$7
  run plate capture --clip "$OUT/empty/$id" --graphics "$OUT/graphics-$shot.toml" \
    --venue "$venue" --shot "$shot" --write-venue --out "$OUT/plates/$id"
}
eval_case() {
  local shot=$1 id=$6 venue=$7 rc=0
  mkdir -p "$OUT/results"
  run eval matte "$OUT/played/$id" --venue "$venue" --shot "$shot" \
    --graphics "$OUT/graphics-$shot.toml" --out "$OUT/results/$id.json" || rc=$?
  # A measured gate failure remains a failure in the final table, but must
  # not hide the other shot/gloss evidence or skip the contact-sheet path.
  if [[ $rc -gt 1 ]]; then return "$rc"; fi
}
contact_case() {
  local shot=$1 id=$6 venue=$7
  mkdir -p "$OUT/contact"
  run contact-sheet matte --clips "$OUT/played/$id" --venue "$venue" --shot "$shot" \
    --frames 3 --out "$OUT/contact/$id.ppm"
}
TABLE_FILES=()
add_table_case() { TABLE_FILES+=("$OUT/results/$6.json"); }
table() {
  TABLE_FILES=()
  each_case add_table_case
  python3 "$HELPER" table "${TABLE_FILES[@]}"
}
if [[ $STAGE != table && $STAGE != self-test && $STAGE != bind && ! -x "$BIN" ]]; then
  printf 'build notele-tools --release first\n' >&2
  exit 2
fi
case "$STAGE" in
  calibration) calibration ;;
  bind) each_case bind_case ;;
  render) each_case render_case ;;
  capture) each_case capture_case ;;
  eval) each_case eval_case; table ;;
  contact) each_case contact_case ;;
  table) table ;;
  self-test) quiet && python3 -B -m unittest discover -s "$ROOT/scripts" -p test_plate_synth_proof.py ;;
  all)
    calibration
    each_case bind_case
    each_case render_case
    each_case capture_case
    each_case eval_case
    each_case contact_case
    table
    ;;
esac
