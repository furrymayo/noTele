#!/usr/bin/env bash
# Synthetic proof of card M2-03 (venue, mount and lens calibration), D-042:
# renders court clips whose true mount and lens are known, annotates them
# with `annotate simulate` at the default click error, writes the
# calibration plan, then calibrates, compares with the truth and evaluates
# the held-out frames. Developer evidence, not CI (about 25 minutes of
# rendering on a laptop). Everything is written under <out dir>, never in
# the repository.
#
# usage: scripts/calib-synth-proof.sh <out dir> [render|annotate|calibrate|all]
# Optional NOTELE_CALIB_PRESET=bb-ncaa|bb-nfhs selects one case;
# NOTELE_CALIB_SHOT selects one render (render stage only), for bounded
# foreground proof commands. Unset preserves the original complete proof.
# NOTELE_CALIB_CASE="<preset> <seed> <lane x> <free-throw x>" replaces the
# two built-in cases with one (the M2-15 reset protocol's per-seed
# calibration, D-061 (b)). NOTELE_CALIB_FIRST_USE=1 renders the first-use
# locked pair medium-a (aim at the lane x) and medium-b (its mirror) instead
# of medium, skips the extender sweep and its optic, and skips the refusal
# checks (D-061 (b) deviations). The medium pair has 48 frames so it can be
# the truth-view reference of a 48-frame first-use row. Both unset: the
# original proof, unchanged.
#
# The operator's rough camera position in the plan is simulated as the true
# rotation centre plus a fixed (+1.5, -2.0, +1.0) m offset.
set -euo pipefail

OUT=${1:?usage: scripts/calib-synth-proof.sh <out dir> [render|annotate|calibrate|all]}
STAGE=${2:-all}
ROOT=$(cd "$(dirname "$0")/.." && pwd)
BIN=${NOTELE_TOOLS:-$ROOT/target/release/notele-tools}
mkdir -p "$OUT"
LOG="$OUT/proof.log"

case ${NOTELE_CALIB_PRESET:-all} in all|bb-ncaa|bb-nfhs|bb-nba) ;; *) exit 64 ;; esac
case ${NOTELE_CALIB_SHOT:-all} in all|sweep|sweep-x2|stop|wide|medium|medium-a|medium-b|tight|pan) ;; *) exit 64 ;; esac
case ${NOTELE_CALIB_FIRST_USE:-0} in 0|1) ;; *) exit 64 ;; esac
FIRST_USE=${NOTELE_CALIB_FIRST_USE:-0}
if [[ $FIRST_USE == 1 ]]; then
  SWEEPS=(sweep)
  LOCKED=(wide medium-a medium-b tight stop)
else
  SWEEPS=(sweep sweep-x2)
  LOCKED=(wide medium tight stop)
fi
if [[ ${NOTELE_CALIB_SHOT:-all} != all && $STAGE != render ]]; then
  printf 'NOTELE_CALIB_SHOT requires the render stage\n' >&2
  exit 64
fi
quiet() {
  if [[ -n ${NOTELE_QUIET_GUARD:-} ]]; then "$NOTELE_QUIET_GUARD" wait; fi
}

say() { printf '%s %s\n' "$(date +%H:%M:%S)" "$*" | tee -a "$LOG"; }

# preset seed lane-centre-x free-throw-centre-x (metres, field frame; the
# medium shot aims at the lane at -x, the tight one at the free-throw circle
# at +x).
CASES=(
  "bb-ncaa 7 -11.43 8.535"
  "bb-nfhs 11 -9.90 7.01"
)
if [[ -n ${NOTELE_CALIB_CASE:-} ]]; then
  CASES=("$NOTELE_CALIB_CASE")
fi

render_one() { # dir args...
  local dir=$1
  shift
  [[ ${NOTELE_CALIB_SHOT:-all} == all || ${dir##*/} == "$NOTELE_CALIB_SHOT" ]] || return 0
  if [[ -f "$dir/clip.json" ]]; then
    say "  have $(basename "$dir")"
    return
  fi
  say "  synth $(basename "$dir"): $*"
  quiet || return $?
  "$BIN" synth --out "$dir" "$@" >> "$LOG" 2>&1
}

render_case() { # preset seed lane ft
  local p=$1 s=$2 lane=$3 ft=$4 d="$OUT/$1-s$2"
  mkdir -p "$d" || return 1
  # Both sweeps zoom in on the near free-throw circle (dense paint at the
  # tight end; a sweep onto bare floor leaves too few features to fit), and
  # cover every focal the locked shots use (the profile refuses outside it).
  # Explicit returns matter: all calls this function in a conditional,
  # where Bash disables errexit inside the function.
  render_one "$d/sweep" --preset "$p" --seed "$s" --motion sweep --steps 5 \
    --focal-range 1800:6000 --aim "-$ft,0" --frames 102 --occluders 0 || return 1
  if [[ $FIRST_USE == 0 ]]; then
    render_one "$d/sweep-x2" --preset "$p" --seed "$s" --motion sweep --steps 5 \
      --focal-range 1800:4500 --aim "-$ft,0" --frames 102 --occluders 0 --extender 2 || return 1
  fi
  # A locked shot at the mechanical wide stop must calibrate (D-049),
  # even when fitted sweep and locked focals differ by estimation noise.
  render_one "$d/stop" --preset "$p" --seed "$s" --motion static --focal 1800 \
    --aim 0,0 --frames 30 --occluders 4 || return 1
  render_one "$d/wide" --preset "$p" --seed "$s" --motion static --focal 1900 \
    --aim 0,0 --frames 30 --occluders 4 || return 1
  if [[ $FIRST_USE == 1 ]]; then
    render_one "$d/medium-a" --preset "$p" --seed "$s" --motion static --focal 2800 \
      --aim "$lane,0" --frames 48 --occluders 4 || return 1
    render_one "$d/medium-b" --preset "$p" --seed "$s" --motion static --focal 2800 \
      --aim "${lane#-},0" --frames 48 --occluders 4 || return 1
  else
    render_one "$d/medium" --preset "$p" --seed "$s" --motion static --focal 2800 \
      --aim "$lane,0" --frames 30 --occluders 4 || return 1
  fi
  # The tight shot stays inside the sweep's USABLE range: at 3 px click error
  # the 6000 px step snaps too few features to be fitted, so the measured
  # profile ends at the 4443 px step (an operator must sweep past the
  # tightest shot and annotate tight steps densely; RUNBOOK).
  render_one "$d/tight" --preset "$p" --seed "$s" --motion static --focal 4200 \
    --aim "$ft,0" --frames 30 --occluders 4 || return 1
  render_one "$d/pan" --preset "$p" --seed "$s" --motion pan --focal 2500 \
    --frames 60 --occluders 0 || return 1
}

simulate() { # clip name split shot frames seed
  local clip=$1 name=$2 split=$3 shot=$4 frames=$5 seed=$6
  local ann
  ann="$(dirname "$clip")/ann/$name-$split.json"
  if [[ -f "$ann" ]]; then
    say "  have $(basename "$ann")"
    return
  fi
  say "  simulate $name $split frames $frames"
  quiet || return $?
  "$BIN" annotate simulate "$clip" --frames "$frames" --seed "$seed" \
    --split "$split" --shot "$shot" --out "$ann" >> "$LOG" 2>&1
}

holds() { # clip [offset]: the sweep's hold-centre frames, comma-separated
  jq -r --argjson o "${2:-0}" '[.sweep.hold_centres[] + $o | tostring] | join(",")' "$1/clip.json"
}

annotate_case() { # preset seed
  local d="$OUT/$1-s$2" frames
  mkdir -p "$d/ann" || return 1
  for sw in "${SWEEPS[@]}"; do
    frames=$(holds "$d/$sw") || return 1
    simulate "$d/$sw" "$sw" tuning moving "$frames" 1 || return 1
    frames=$(holds "$d/$sw" -2) || return 1
    simulate "$d/$sw" "$sw" held-out moving "$frames" 2 || return 1
  done
  for sh in "${LOCKED[@]}"; do
    simulate "$d/$sh" "$sh" tuning locked 0,10,20 1 || return 1
    simulate "$d/$sh" "$sh" held-out locked 5,15,25 2 || return 1
  done
  simulate "$d/pan" pan tuning moving 0,20,40,59 1 || return 1
  plan_case "$d"
}

plan_case() { # case dir: write ann/calibration.toml
  local d=$1 c
  c=$(jq -r '.mount.rotation_centre | "[\(.x_m + 1.5), \(.y_m - 2.0), \(.z_m + 1.0)]"' "$d/wide/clip.json") || return 1
  {
    echo 'format = "notele-calibration-plan"'
    echo 'schema_version = 1'
    echo 'camera = "cam1"'
    echo "approx_centre = $c"
    echo
    printf '[[optic]]\nid = "lens1"\nextender_factor = 1.0\n'
    if [[ $FIRST_USE == 0 ]]; then
      printf '\n[[optic]]\nid = "lens1-x2"\nextender_factor = 2.0\n'
    fi
    for split in tuning held-out; do
      printf '\n[[file]]\nannotations = "sweep-%s.json"\nrole = "sweep"\noptic = "lens1"\n' "$split"
      if [[ $FIRST_USE == 0 ]]; then
        printf '\n[[file]]\nannotations = "sweep-x2-%s.json"\nrole = "sweep"\noptic = "lens1-x2"\n' "$split"
      fi
      for sh in "${LOCKED[@]}"; do
        printf '\n[[file]]\nannotations = "%s-%s.json"\nrole = "locked"\noptic = "lens1"\nshot = "%s"\n' "$sh" "$split" "$sh"
      done
    done
    printf '\n[[file]]\nannotations = "pan-tuning.json"\nrole = "moving"\noptic = "lens1"\n'
  } > "$d/ann/calibration.toml" || return 1
  say "  plan $d/ann/calibration.toml"
}

calibration_step() { # label command...
  local label=$1 rc=0
  shift
  say "  $label"
  quiet || return $?
  "$@" >> "$LOG" 2>&1 || rc=$?
  say "  $label: exit $rc"
  return "$rc"
}

expect_refusal() { # label expected-reason output command...
  local label=$1 expected=$2 output=$3 rc=0 matched=0 line
  shift 3
  say "  refusal $label (expected exit 1 and reason: $expected)"
  quiet || return $?
  "$@" > "$output" 2>&1 || rc=$?
  while IFS= read -r line || [[ -n $line ]]; do
    printf '%s\n' "$line" >> "$LOG"
    [[ $line != *"$expected"* ]] || matched=1
  done < "$output"
  if [[ $rc != 1 || $matched != 1 ]]; then
    say "  refusal $label: FAIL (exit $rc; matched intended reason $matched)"
    return 1
  fi
  say "  refusal $label: PASS (exit 1, intended reason matched)"
}

calibrate_case() { # preset seed
  local p=$1 d="$OUT/$1-s$2" failed=0 file name dest mode expected
  local ann="$OUT/$1-s$2/calibration-ann"
  mkdir -p "$ann" "$d/venue" || return 1
  [[ -f "$d/ann/calibration.toml" ]] || {
    say "  missing annotations/plan; run annotate first (no render is started here)"
    return 1
  }
  cp "$d/ann/calibration.toml" "$ann/calibration.toml" || return 1
  # annotate records paths relative to its dataset root; calibrate's explicit
  # input contract is relative to DIR. Preserve originals and all coordinates,
  # hashes and splits; only relocate the paths in a separate working copy.
  for file in "$d/ann/"*.json; do
    name=${file##*/}
    jq '.clip.path |= if startswith("/") then . else "../" + . end' \
      "$file" > "$ann/$name" || return 1
  done
  if calibration_step "$p calibrate venue" "$BIN" calibrate venue \
    --sport "$ROOT/data/sports/basketball.toml" --preset "${p#bb-}" \
    --annotations "$ann" --out "$d/venue/court.toml"; then
    calibration_step "$p calibrate compare" "$BIN" calibrate compare \
      --venue "$d/venue/court.toml" --annotations "$ann" || failed=1
    calibration_step "$p eval acc-real --hand" "$BIN" eval acc-real --hand \
      --venue "$d/venue/court.toml" --annotations "$ann" || failed=1
  else
    failed=1
  fi
  local modes=(single-step short-zoom three-points two-sweep-clips)
  if [[ $FIRST_USE == 1 ]]; then modes=(); fi
  for mode in ${modes[@]+"${modes[@]}"}; do
    dest="$d/refusal-$mode"
    mkdir -p "$dest" || return 1
    cp "$ann/calibration.toml" "$dest/calibration.toml" || return 1
    if [[ $mode == two-sweep-clips ]]; then
      # The generated plan already lists pan as moving. Remove that table
      # before appending its sweep role: duplicate file names would refuse
      # at plan parsing, masking the intended cross-clip refusal.
      jq -Rrs 'split("\n\n[[file]]\n") | map(select(contains("annotations = \"pan-tuning.json\"") | not)) | join("\n\n[[file]]\n")' \
        "$ann/calibration.toml" > "$dest/calibration.toml" || return 1
      printf '\n[[file]]\nannotations = "pan-tuning.json"\nrole = "sweep"\noptic = "lens1"\n' \
        >> "$dest/calibration.toml" || return 1
    fi
    for file in "$ann/"*.json; do
      name=${file##*/}
      case "$mode:$name" in
        single-step:sweep*-tuning.json)
          jq '.frames |= .[0:1]' "$file" > "$dest/$name" ;;
        short-zoom:sweep*-tuning.json)
          # The pre-rendered five-step 4x recipe has adjacent holds sqrt(2)x,
          # NOT 1.2x. Keep the adjacent wide pair on both directions: four
          # frames, attempting the <1.5x range rule. Sparse evidence may be
          # refused first; the expected-reason assertion then fails explicitly.
          jq '.frames |= (.[0:2] + .[-2:])' "$file" > "$dest/$name" ;;
        three-points:*)
          jq '.frames |= map(. as $f | ($f.points[:3]) as $p | ([$f.lines[] as $l | $l.samples[] | {marking: $l.marking, at: .}][:(3-($p|length))]) as $s | $f | .points = $p | .lines = ($s | group_by(.marking) | map({marking: .[0].marking, samples: map(.at)})))' \
            "$file" > "$dest/$name" ;;
        *) cp "$file" "$dest/$name" ;;
      esac || return 1
    done
    if [[ $mode == short-zoom ]]; then
      say "  short-zoom: retains adjacent wide holds; the prescribed five-step 4x recipe spans sqrt(2)x, not requested 1.2x. No truth or annotation coordinates altered."
    fi
    case "$mode" in
      single-step) expected="1 usable sweep frames" ;;
      short-zoom) expected="spanning ratio" ;;
      three-points) expected="too few observations" ;;
      two-sweep-clips) expected="come from different clips" ;;
    esac
    expect_refusal "$p $mode" "$expected" "$dest/refusal.log" "$BIN" calibrate venue \
      --sport "$ROOT/data/sports/basketball.toml" --preset "${p#bb-}" \
      --annotations "$dest" --out "$d/venue/refused-$mode.toml" || failed=1
  done
  return "$failed"
}

[[ -x "$BIN" ]] || { echo "missing $BIN: cargo build --release -p notele-tools" >&2; exit 2; }
for c in "${CASES[@]}"; do
  read -r p s lane ft <<< "$c"
  [[ ${NOTELE_CALIB_PRESET:-all} == all || $p == "$NOTELE_CALIB_PRESET" ]] || continue
  say "case $p seed $s"
  case "$STAGE" in
    render) render_case "$p" "$s" "$lane" "$ft" ;;
    annotate) annotate_case "$p" "$s" ;;
    calibrate) calibrate_case "$p" "$s" || failed=1 ;;
    all)
      # Do not let set -e hide the second preset's evidence. A failed
      # prerequisite skips this case's dependent stages, not the next case.
      if ! render_case "$p" "$s" "$lane" "$ft"; then
        failed=1
        continue
      fi
      if ! annotate_case "$p" "$s"; then
        failed=1
        continue
      fi
      calibrate_case "$p" "$s" || failed=1
      ;;
    *) echo "unknown stage $STAGE" >&2; exit 2 ;;
  esac
done
say "done ($STAGE), failure flag ${failed:-0}"
exit "${failed:-0}"
