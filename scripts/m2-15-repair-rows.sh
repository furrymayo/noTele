#!/usr/bin/env bash
# M2-15 repair rows (D-066 (b)): the 30 regression-shaped tuning rows of
# `data/keyer/m2-15-repair-protocol.json`, drawn exactly as D-061 (j) draws the
# regression rows: `synth suite SYN-BB --set m2-15-repair-tuning`, `synth
# plates` for the empty twins, `plate capture --truth`, then the truth-only
# support probe, the `eval matte --plates` cross-check at each court's bound
# (rev3) preset and the D-061 sweep. No calibration and no fixed pose (D-066
# (b)). Synthetic only. Resumable: every step skips work whose output exists.
#
# usage: scripts/m2-15-repair-rows.sh OUT STAGE [ROW-FILTER]
#   STAGE: list | basis | suite | twins | capture | probe | eval | sweep | all
#   (list prints the row table and touches nothing; all = basis..sweep, never
#   selection: run `m2-15-reset-select.py select OUT RESET REPAIR` yourself)
#   ROW-FILTER: optional extended regex on row ids (e.g. '^ncaa-gloss-')
# basis copies the first-use rows' records (status, probe, eval, sweep) from
# NOTELE_REPAIR_BASIS (a D-061 tuning output, e.g. tuning-r25) into OUT, so one
# selection sees both; the source is only read (D-066 (a)) and the copies are
# hashed against it. OUT must be a new directory: never a D-061 output.
# NOTELE_QUIET_GUARD, when set, is called with `wait` before every heavy
# step. Wrap the whole series in disk-guard (AGENTS.md).
set -euo pipefail
OUT=${1:?usage: m2-15-repair-rows.sh OUT STAGE [ROW-FILTER]}
STAGE=${2:?stage}
FILTER=${3:-.}
ROOT=$(cd "$(dirname "$0")/.." && pwd)
BIN=${NOTELE_TOOLS:-$ROOT/target/release/notele-tools}
HELPER="$ROOT/scripts/plate-synth-proof.py"
SELECT="$ROOT/scripts/m2-15-reset-select.py"
RESET="$ROOT/data/keyer/m2-15-reset-protocol.json"
REPAIR="$ROOT/data/keyer/m2-15-repair-protocol.json"
GRAPHICS="$ROOT/data/graphics/bb-test.toml"
case "$STAGE" in list|basis|suite|twins|capture|probe|eval|sweep|all) ;; *) exit 64 ;; esac

# Rows in protocol order: id, clip (sub-suite/name), seed, gloss. A function,
# not a heredoc inside <(...): macOS /bin/bash 3.2 mis-parses that.
row_table() {
  python3 - "$REPAIR" <<'PY'
import json, sys
p = json.load(open(sys.argv[1]))
for r in p["rows"]:
    seed = r["clip"].rsplit("-s", 1)[1]
    assert r["id"].endswith("-" + seed), r
    print(r["id"], r["clip"], seed, r["gloss"])
PY
}
ROWS=()
while IFS= read -r line; do ROWS+=("$line"); done < <(row_table)
[[ ${#ROWS[@]} == 30 ]] || { printf 'expected 30 rows, got %s\n' "${#ROWS[@]}" >&2; exit 70; }
if [[ $STAGE == list ]]; then printf '%s\n' "${ROWS[@]}"; exit 0; fi

python3 "$HELPER" check-output "$OUT" "$ROOT"
mkdir -p "$OUT"/{played,empty,plates,probe,eval,sweep,status,reports}
LOG="$OUT/rows.log"
say() { printf '%s %s\n' "$(date -u +%FT%TZ)" "$*" | tee -a "$LOG"; }
quiet() { if [[ -n ${NOTELE_QUIET_GUARD:-} ]]; then "$NOTELE_QUIET_GUARD" wait; fi; }
run() {
  quiet || return $?
  printf '%s repair rows:' "$(date -u +%FT%TZ)" >> "$LOG"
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

basis() { # first-use records, read-only from NOTELE_REPAIR_BASIS
  # basis.sha256 hashes the copies of probe, eval, sweep and the source
  # eligibility; basis-status.sha256 the status copies as copied (the
  # eligibility stage rewrites their `eligible` key, so only the first copy is
  # checked against it).
  local src=${NOTELE_REPAIR_BASIS:?set NOTELE_REPAIR_BASIS to the D-061 tuning output}
  if [[ -f $OUT/basis.sha256 ]]; then
    (cd "$OUT" && shasum -a 256 -c --quiet basis.sha256) || { say "basis copies differ from basis.sha256"; return 1; }
    say "have basis"
    return 0
  fi
  [[ -f $src/eligibility.json && -d $src/status ]] || { say "basis $src is not a D-061 output"; return 1; }
  local f rel n=0
  : > "$OUT/basis.sha256.tmp"
  : > "$OUT/basis-status.sha256"
  for f in "$src"/status/*-[AB]-r[0-9].json "$src"/probe/*-[AB]-r[0-9].json \
           "$src"/eval/*-[AB]-r[0-9].json "$src"/sweep/*-[AB]-r[0-9].json; do
    [[ -f $f ]] || continue
    rel=${f#"$src"/}
    [[ ! -e $OUT/$rel ]] || { say "basis refuses to overwrite $rel"; return 1; }
    cp -p "$f" "$OUT/$rel"
    case "$rel" in
      status/*) (cd "$src" && shasum -a 256 "$rel") >> "$OUT/basis-status.sha256" ;;
      *) (cd "$src" && shasum -a 256 "$rel") >> "$OUT/basis.sha256.tmp" ;;
    esac
    n=$((n + 1))
  done
  cp -p "$src/eligibility.json" "$OUT/basis-eligibility.json"
  (cd "$src" && shasum -a 256 eligibility.json) | sed 's/eligibility.json$/basis-eligibility.json/' \
    >> "$OUT/basis.sha256.tmp"
  (cd "$OUT" && shasum -a 256 -c --quiet basis.sha256.tmp && shasum -a 256 -c --quiet basis-status.sha256)
  printf '%s\n' "$src" > "$OUT/basis.source"
  mv "$OUT/basis.sha256.tmp" "$OUT/basis.sha256"
  say "basis: $n first-use records from $src"
}

suite() {
  if [[ ! -f $OUT/suite.done ]]; then
    rm -rf "$OUT/suite"
    run "$BIN" synth suite SYN-BB --set m2-15-repair-tuning --out "$OUT/suite" || {
      say "synth suite failed"; return 1; }
    date -u +%FT%TZ > "$OUT/suite.done"
  else
    say "have suite"
  fi
  each suite_row
}

suite_row() { # id clip seed gloss: check the rendered row against the protocol
  local id=$1 clip=$2 seed=$3
  [[ -z $(get "$id" render) ]] || return 0
  if python3 "$ROOT/scripts/m2-15-repair-rows-check.py" clip "$OUT/suite/$clip" "$seed" >> "$LOG" 2>&1; then
    ln -sfn "../suite/$clip" "$OUT/played/$id"
    status "$id" clip "$clip"
    status "$id" render ok
  else
    status "$id" render failed
  fi
}

twins() {
  if [[ ! -f $OUT/twins.done ]]; then
    rm -rf "$OUT/twins"
    run "$BIN" synth plates "$OUT/suite" --out "$OUT/twins" || { say "synth plates failed"; return 1; }
    date -u +%FT%TZ > "$OUT/twins.done"
  else
    say "have twins"
  fi
  each twin_row
}

twin_row() { # id clip seed gloss
  local id=$1 clip=$2 seed=$3
  [[ -z $(get "$id" twin) ]] || return 0
  if python3 "$ROOT/scripts/m2-15-repair-rows-check.py" twin "$OUT/twins/$clip" "$seed" >> "$LOG" 2>&1; then
    ln -sfn "../twins/$clip" "$OUT/empty/$id"
    status "$id" twin ok
  else
    status "$id" twin failed
  fi
}

capture_row() { # id clip seed gloss
  local id=$1
  [[ $(get "$id" render) == ok && $(get "$id" twin) == ok ]] || { say "skip capture $id"; return 0; }
  [[ -z $(get "$id" capture) ]] || { say "have capture $id"; return 0; }
  rm -rf "$OUT/plates/$id"
  if run "$BIN" plate capture --truth --clip "$OUT/empty/$id" --graphics "$GRAPHICS" \
    --out "$OUT/plates/$id"; then
    status "$id" capture ok
  else
    status "$id" capture failed
  fi
}

probe_row() { # id
  local id=$1
  [[ $(get "$id" render) == ok && $(get "$id" capture) == ok ]] || { say "skip probe $id"; return 0; }
  [[ -f "$OUT/probe/$id.json" ]] && { say "have probe $id"; return 0; }
  NOTELE_PROBE_CLIP="$OUT/played/$id" NOTELE_PROBE_GRAPHICS="$GRAPHICS" \
    NOTELE_PROBE_OUT="$OUT/probe/$id.json" \
    run cargo test --release -q -p notele-tools --manifest-path "$ROOT/Cargo.toml" \
      -- --ignored --exact matte::eval::reset_sweep_tests::reset_row_support_probe \
      --test-threads 1 || status "$id" probe failed
}

eval_row() { # id: the CLI cross-check at the court's bound (rev3) preset
  local id=$1 rc=0
  [[ $(get "$id" eligible) == yes ]] || { say "skip eval $id"; return 0; }
  [[ -f "$OUT/eval/$id.json" ]] && { say "have eval $id"; return 0; }
  NOTELE_REPORTS="$OUT/reports" NOTELE_RUN="m2-15-repair-$id" \
    run "$BIN" eval matte "$OUT/played/$id" --plates "$OUT/plates" \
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
say "start $STAGE filter $FILTER head $(git -C "$ROOT" rev-parse HEAD)"
case "$STAGE" in basis|all) basis ;; esac
case "$STAGE" in suite|all) suite ;; esac
case "$STAGE" in twins|all) twins ;; esac
case "$STAGE" in capture|all) each capture_row ;; esac
case "$STAGE" in probe|all)
  each probe_row
  python3 "$SELECT" eligibility "$OUT" "$RESET" "$REPAIR" ;;
esac
case "$STAGE" in eval|all) each eval_row ;; esac
case "$STAGE" in sweep|all)
  python3 "$SELECT" manifest "$OUT" "$RESET" > "$OUT/sweep-manifest.json"
  NOTELE_SWEEP_MANIFEST="$OUT/sweep-manifest.json" NOTELE_SWEEP_OUT_DIR="$OUT/sweep" \
    run cargo test --release -q -p notele-tools --manifest-path "$ROOT/Cargo.toml" \
      -- --ignored --exact matte::eval::reset_sweep_tests::reset_tuning_sweep \
      --test-threads 1 ;;
esac
say "done $STAGE"
