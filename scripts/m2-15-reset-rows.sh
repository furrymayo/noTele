#!/usr/bin/env bash
# M2-15 reset protocol rows (D-061): per-seed calibration, first-use row
# renders, plate capture, truth-only support probe, the eval matte
# cross-check at each court's bound preset, and the D-061 tuning sweep.
# Synthetic only. Resumable: every step skips work whose output exists.
#
# usage: scripts/m2-15-reset-rows.sh OUT tuning|holdout STAGE [ROW-FILTER]
#   STAGE: list | calibrate | rows | probe | eval | sweep | all
#   (list prints the row table and touches nothing)
#   ROW-FILTER: optional extended regex on row ids (e.g. '^ncaa-A-')
# The hold-out split refuses unless NOTELE_RESET_HOLDOUT_FROZEN=1 and
# OUT/../FREEZE.json exists (D-061 (k)); this script never sets either.
# NOTELE_QUIET_GUARD, when set, is called with `wait` before every heavy
# step. Wrap the whole series in disk-guard (AGENTS.md).
set -euo pipefail
OUT=${1:?usage: m2-15-reset-rows.sh OUT tuning|holdout STAGE [ROW-FILTER]}
SPLIT=${2:?split}
STAGE=${3:?stage}
FILTER=${4:-.}
ROOT=$(cd "$(dirname "$0")/.." && pwd)
BIN=${NOTELE_TOOLS:-$ROOT/target/release/notele-tools}
HELPER="$ROOT/scripts/plate-synth-proof.py"
PROTOCOL="$ROOT/data/keyer/m2-15-reset-protocol.json"
case "$SPLIT" in tuning) BASE=61001 ;; holdout) BASE=71001 ;; *) exit 64 ;; esac
case "$STAGE" in list|calibrate|rows|probe|eval|sweep|all) ;; *) exit 64 ;; esac
if [[ $SPLIT == holdout ]]; then
  [[ ${NOTELE_RESET_HOLDOUT_FROZEN:-0} == 1 && -f "$OUT/../FREEZE.json" ]] || {
    printf 'hold-out refused: freeze first (D-061 (k))\n' >&2
    exit 65
  }
fi
LOG="$OUT/rows.log"
say() { printf '%s %s\n' "$(date -u +%FT%TZ)" "$*" | tee -a "$LOG"; }
quiet() { if [[ -n ${NOTELE_QUIET_GUARD:-} ]]; then "$NOTELE_QUIET_GUARD" wait; fi; }
run() {
  quiet || return $?
  printf '%s reset rows:' "$(date -u +%FT%TZ)" >> "$LOG"
  printf ' %q' "$@" >> "$LOG"
  printf '\n' >> "$LOG"
  "$@" >> "$LOG" 2>&1
}
status() { # row key value: record one fact for the row (atomic JSON merge)
  python3 - "$OUT/status/$1.json" "$2" "$3" <<'PY'
import json, os, sys
path, key, value = sys.argv[1:]
data = json.load(open(path)) if os.path.exists(path) else {}
data[key] = value
tmp = path + ".tmp"
json.dump(data, open(tmp, "w"), indent=1, sort_keys=True)
os.replace(tmp, path)
PY
}
get() { # row key
  python3 - "$OUT/status/$1.json" "$2" <<'PY'
import json, os, sys
path, key = sys.argv[1:]
print(json.load(open(path)).get(key, "") if os.path.exists(path) else "")
PY
}

# Rows in protocol order: court, end, recipe. The table is a function, not a
# heredoc inside <(...): macOS /bin/bash 3.2 mis-parses a heredoc containing
# braces inside a process substitution ("bad substitution") and `bash -n`
# does not catch it. scripts/test_m2_15_reset_rows.py runs `list` under bash.
row_table() {
  python3 - "$PROTOCOL" "$BASE" <<'PY'
import json, sys
p = json.load(open(sys.argv[1])); base = int(sys.argv[2])
geo = {"ncaa": ("-11.43", "8.535"), "nfhs": ("-9.90", "7.01"), "nba": ("-11.43", "8.535")}
for ci, court in enumerate(p["court_order"]):
    for ei, end in enumerate(p["end_order"]):
        for ri, r in enumerate(p["recipes"]):
            seed = base + 1000 * ci + 100 * ei + ri
            lane, ft = geo[court]
            aim = lane if end == "A" else lane.lstrip("-")
            print(" ".join([f"{court}-{end}-r{ri}", court, end, str(seed), lane, ft, aim,
                            str(p["graphic_by_end"][end]), str(r["gloss"]), str(r["players"]),
                            r["lighting"]]))
PY
}
ROWS=()
while IFS= read -r line; do ROWS+=("$line"); done < <(row_table)
[[ ${#ROWS[@]} == 36 ]] || { printf 'expected 36 rows, got %s\n' "${#ROWS[@]}" >&2; exit 70; }
if [[ $STAGE == list ]]; then printf '%s\n' "${ROWS[@]}"; exit 0; fi
python3 "$HELPER" check-output "$OUT" "$ROOT"
mkdir -p "$OUT"/{calibration,venues,graphics,empty,played,plates,probe,eval,sweep,status}

calibrate_row() { # id court end seed lane ft ...
  local id=$1 court=$2 seed=$4 lane=$5 ft=$6 rc=0 cal
  cal="$OUT/calibration/bb-$court-s$seed"
  [[ -z $(get "$id" calibration_rc) ]] || { say "have calibration $id"; return 0; }
  say "calibrate $id seed $seed"
  quiet || return $?
  NOTELE_CALIB_CASE="bb-$court $seed $lane $ft" NOTELE_CALIB_FIRST_USE=1 \
    bash "$ROOT/scripts/calib-synth-proof.sh" "$OUT/calibration" all >> "$LOG" 2>&1 || rc=$?
  if [[ $rc == 0 && -f "$cal/venue/court.toml" ]] \
    && grep -q '^shot = "medium-a"' "$cal/venue/court.toml" \
    && grep -q '^shot = "medium-b"' "$cal/venue/court.toml"; then
    status "$id" calibration ok
  else
    status "$id" calibration "failed rc=$rc"
  fi
  # D-061 (b): keep clip.json, truth, annotations, venue and log; record the
  # movie, matte and reflection hashes, then delete them (disk guard).
  if [[ -d $cal ]]; then
    find "$cal" \( -name clip.mov -o -path '*/matte/*' -o -path '*/reflection/*' \) -type f \
      -print0 | sort -z | xargs -0 shasum -a 256 >> "$cal/deleted-media.sha256" 2>/dev/null || true
    find "$cal" \( -name clip.mov -o -path '*/matte/*' -o -path '*/reflection/*' \) -type f -delete
  fi
  status "$id" calibration_rc "$rc"
}

render_row() { # id court end seed lane ft aim graphic gloss players lighting
  local id=$1 court=$2 end=$3 seed=$4 aim=$7 graphic=$8 gloss=$9 players=${10} lighting=${11}
  local shot ref venue flicker=()
  [[ $(get "$id" calibration) == ok ]] || { say "skip render $id: calibration $(get "$id" calibration)"; return 0; }
  [[ -z $(get "$id" render) ]] || { say "have render $id"; return 0; }
  if [[ $end == A ]]; then shot=medium-a; else shot=medium-b; fi
  ref="$OUT/calibration/bb-$court-s$seed/$shot"
  venue="$OUT/venues/$id/court.toml"
  mkdir -p "$OUT/venues/$id"
  cp -R "$OUT/calibration/bb-$court-s$seed/venue/." "$OUT/venues/$id/"
  python3 "$HELPER" bind "$venue" "$ROOT/data/keyer/syn-bb-$court.toml"
  python3 "$HELPER" graphics "$ROOT/data/graphics/bb-first-use.toml" "$OUT/graphics/$id.toml" "$graphic"
  if [[ $lighting == FAST ]]; then flicker=(--light-flicker fast); fi
  rm -rf "$OUT/empty/$id" "$OUT/played/$id"
  # D-062: the players follow the first-use aim in both twins (the empty
  # twin keeps them for shutter scheduling only; they are never drawn).
  run "$BIN" synth --preset "bb-$court" --seed "$seed" --motion static --focal 2800 \
    --aim "$aim,0" --occluders-follow-aim --frames 6 --occluders "$players" --gloss "$gloss" --empty-floor \
    --out "$OUT/empty/$id" || { status "$id" render "failed empty"; return 0; }
  run "$BIN" synth --preset "bb-$court" --seed "$seed" --motion static --focal 2800 \
    --aim "$aim,0" --occluders-follow-aim --frames 48 --occluders "$players" --gloss "$gloss" ${flicker[@]+"${flicker[@]}"} \
    --out "$OUT/played/$id" || { status "$id" render "failed played"; return 0; }
  if python3 "$HELPER" views "$OUT/empty/$id" "$OUT/empty/$id" "$ref" >> "$LOG" 2>&1 \
    && python3 "$HELPER" views "$OUT/played/$id" "$OUT/played/$id" "$ref" >> "$LOG" 2>&1; then
    status "$id" views ok
  else
    status "$id" views failed
    status "$id" render ok
    return 0
  fi
  rm -rf "$OUT/plates/$id"
  if run "$BIN" plate capture --clip "$OUT/empty/$id" --graphics "$OUT/graphics/$id.toml" \
    --venue "$venue" --shot "$shot" --write-venue --out "$OUT/plates/$id"; then
    status "$id" capture ok
  else
    status "$id" capture failed
  fi
  status "$id" shot "$shot"
  status "$id" render ok
}

probe_row() { # id
  local id=$1
  [[ $(get "$id" capture) == ok && $(get "$id" views) == ok ]] || { say "skip probe $id"; return 0; }
  [[ -f "$OUT/probe/$id.json" ]] && { say "have probe $id"; return 0; }
  NOTELE_PROBE_CLIP="$OUT/played/$id" NOTELE_PROBE_GRAPHICS="$OUT/graphics/$id.toml" \
    NOTELE_PROBE_OUT="$OUT/probe/$id.json" \
    run cargo test --release -q -p notele-tools --manifest-path "$ROOT/Cargo.toml" \
      -- --ignored --exact matte::eval::reset_sweep_tests::reset_row_support_probe \
      --test-threads 1 || status "$id" probe failed
}

eval_row() { # id: the CLI cross-check at the court's bound (rev3) preset
  local id=$1 rc=0
  [[ $(get "$id" eligible) == yes ]] || { say "skip eval $id"; return 0; }
  [[ -f "$OUT/eval/$id.json" ]] && { say "have eval $id"; return 0; }
  run "$BIN" eval matte "$OUT/played/$id" --venue "$OUT/venues/$id/court.toml" \
    --shot "$(get "$id" shot)" --graphics "$OUT/graphics/$id.toml" \
    --out "$OUT/eval/$id.json" || rc=$?
  status "$id" eval_rc "$rc"
}

each() { # action
  local line
  for line in "${ROWS[@]}"; do
    read -r -a f <<< "$line"
    [[ ${f[0]} =~ $FILTER ]] || continue
    "$1" "${f[@]}"
  done
}
[[ -x $BIN ]] || { echo "missing $BIN: cargo build --release -p notele-tools" >&2; exit 2; }
say "start $SPLIT $STAGE filter $FILTER head $(git -C "$ROOT" rev-parse HEAD)"
case "$STAGE" in calibrate|all) each calibrate_row ;; esac
case "$STAGE" in rows|all) each render_row ;; esac
case "$STAGE" in probe|all)
  each probe_row
  python3 "$ROOT/scripts/m2-15-reset-select.py" eligibility "$OUT" "$PROTOCOL" ;;
esac
case "$STAGE" in eval|all) each eval_row ;; esac
case "$STAGE" in sweep|all)
  python3 "$ROOT/scripts/m2-15-reset-select.py" manifest "$OUT" "$PROTOCOL" > "$OUT/sweep-manifest.json"
  NOTELE_SWEEP_MANIFEST="$OUT/sweep-manifest.json" NOTELE_SWEEP_OUT_DIR="$OUT/sweep" \
    run cargo test --release -q -p notele-tools --manifest-path "$ROOT/Cargo.toml" \
      -- --ignored --exact matte::eval::reset_sweep_tests::reset_tuning_sweep \
      --test-threads 1 ;;
esac
say "done $SPLIT $STAGE"
