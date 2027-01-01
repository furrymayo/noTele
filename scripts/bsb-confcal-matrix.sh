#!/usr/bin/env bash
# T-CONFCAL matrix of card MB-04 (docs/ACCEPTANCE.md §11.2a, §11.3; D-082):
# for every SYN-BSB-VENUES venue (v01..v08 and the stand-in), the chain
#   annotate simulate (every 4th frame inside the pre-game holds)
#   -> calibrate venue --recording --references auto
#   -> eval confcal --pose registered
# at marking bias 0.5 px and 1.26 px, over the injected model errors
#   none   beyond the rendered venue (its box offsets of 0 to 3 in are drawn)
#   k1     lens distortion: k1 = -0.1 on odd-numbered venues, +0.1 on even
#          (the stand-in counts as 9)
#   nodal  nodal offset 0.3 m
#   plate  the plate rotated about its back point, front corners moved 1 in;
#          its front plane (the zone's) turns with it: evaluation judges the
#          zone against the plate as set and reports the unturned plane beside
#          it as a diagnostic
#   all    k1, nodal and plate together
# The injections move the simulated clicks (annotate simulate --inject-*,
# diagnostic evidence switches like --marking-bias, D-054 e); the rendered
# images are not re-rendered. Then, per venue at 0.5 px with no injection,
# the pad independence of §11.2a: the same calibration without the pad's
# plane (and so without its observations) must give the zone's plate_front
# maps with the identical evidenced node set and e95 within 1e-9 relative.
#
# Developer evidence, synthetic, not CI (about 1 to 2 hours on the worker
# host). Everything is written under <out dir>, never in the repository or in
# $NOTELE_DATA. Reads $NOTELE_DATA/synth/SYN-BSB (MB-03a's suite).
#
# usage: scripts/bsb-confcal-matrix.sh <out dir> [venue ...]
#   venue: v01..v08, stand-in (default: all nine)
#   JOBS=<n> cells in parallel (default 2)
set -euo pipefail

ROOT=$(cd "$(dirname "$0")/.." && pwd)
BIN=${NOTELE_TOOLS:-$ROOT/target/release/notele-tools}
SUITE=${NOTELE_DATA:?set NOTELE_DATA}/synth/SYN-BSB

if [[ "${1:-}" == "--cell" ]]; then
  # One cell: --cell <out dir> <venue> <bias> <injection>
  OUT=$2 V=$3 B=$4 I=$5
  if [[ "$V" == "stand-in" ]]; then CLIP=$SUITE/stand-in/cf-pregame; N=9; else CLIP=$SUITE/SYN-BSB-VENUES/$V/cf-pregame; N=${V#v}; N=$((10#$N)); fi
  if (( N % 2 == 1 )); then K1=-0.1; else K1=0.1; fi
  # The venue's chalk width is a venue parameter (baseball.toml line_width:
  # "a venue sets its own with --param line_width"); the clip does not
  # record it, so it is read from the venue's truth and passed to both the
  # annotation and the calibration (D-082; with the book's 2.5 in on 2 or
  # 3 in chalk the centre lines are 0.25 in off, a model error of its own).
  CHALK=$(python3 -c "import json,sys;print(json.load(open(sys.argv[1]))['venue']['chalk_in'])" "$(dirname "$CLIP")/venue.json")
  PARAM=(--param "line_width=$CHALK in")
  DIR=$OUT/$V/b$B/$I
  rm -rf "$DIR"; mkdir -p "$DIR/ann"
  INJ=()
  case $I in
    none) ;;
    k1) INJ=(--inject-k1 "$K1") ;;
    nodal) INJ=(--inject-nodal 0.3m) ;;
    plate) INJ=(--inject-rotate home_plate=1in:plate_front) ;;
    all) INJ=(--inject-k1 "$K1" --inject-nodal 0.3m --inject-rotate home_plate=1in:plate_front) ;;
    nopad) ;;
    *) echo "unknown injection $I" >&2; exit 2 ;;
  esac
  {
    "$BIN" annotate simulate "$CLIP" --frames-in-holds 4 --split tuning --shot locked \
      --marking-bias "$B" --bias-seed "$N" "${PARAM[@]}" ${INJ[@]+"${INJ[@]}"} --out "$DIR/ann/ann.json" >"$DIR/simulate.log" 2>&1 || true
    [[ -f "$DIR/ann/ann.json" ]] || { echo "simulate wrote nothing"; exit 1; }
    CAL=()
    if [[ "$I" == "nopad" ]]; then
      python3 - "$ROOT/data/calibration/baseball.toml" "$DIR/nopad.toml" <<'PY'
import sys, re
text = open(sys.argv[1]).read()
blocks = re.split(r'(?m)^(?=\[\[plane\]\])', text)
out = [b for b in blocks if 'id = "backstop_pad"' not in b]
open(sys.argv[2], 'w').write(''.join(out))
PY
      CAL=(--calibration "$DIR/nopad.toml")
    fi
    "$BIN" calibrate venue --sport "$ROOT/data/sports/baseball.toml" --preset "$(python3 -c "import json,sys;print(json.load(open(sys.argv[1]))['preset'].split('-')[1])" "$(dirname "$CLIP")/venue.json")" "${PARAM[@]}" \
      --recording "$CLIP" --references auto --annotations "$DIR/ann" --out "$DIR/venue.toml" ${CAL[@]+"${CAL[@]}"} >"$DIR/calibrate.log" 2>&1
    "$BIN" eval confcal --pose registered --venue "$DIR/venue.toml" --annotations "$DIR/ann" \
      --graphics "$ROOT/data/graphics/bsb-test.toml" --recording "$CLIP" >"$DIR/confcal.log" 2>&1 || true
  } || echo "cell $V $B $I: FAILED (see $DIR)" >&2
  exit 0
fi

OUT=${1:?usage: scripts/bsb-confcal-matrix.sh <out dir> [venue ...]}
shift
mkdir -p "$OUT"
VENUES=("$@")
if (( ${#VENUES[@]} == 0 )); then VENUES=(v01 v02 v03 v04 v05 v06 v07 v08 stand-in); fi
JOBS=${JOBS:-2}
LOG="$OUT/matrix.log"
echo "$(date -u +%FT%TZ) start: ${VENUES[*]}, JOBS=$JOBS, binary $BIN" | tee -a "$LOG"
CELLS=()
for V in "${VENUES[@]}"; do
  for B in 0.5 1.26; do
    for I in none k1 nodal plate all; do CELLS+=("$V $B $I"); done
  done
  CELLS+=("$V 0.5 nopad")
done
printf '%s\n' "${CELLS[@]}" | xargs -P "$JOBS" -L 1 bash -c 'bash "$0" --cell "$1" $2 $3 $4 && echo "$(date -u +%H:%M:%S) done $2 $3 $4"' "$0" "$OUT" | tee -a "$LOG"

python3 - "$OUT" "${VENUES[@]}" <<'PY' | tee "$OUT/summary.txt"
import json, os, sys
out, venues = sys.argv[1], sys.argv[2:]
classes = ["ground", "zone height (plate_front)", "plane backstop_pad", "plane mound_back"]
short = {"ground": "ground", "zone height (plate_front)": "zone", "plane backstop_pad": "pad", "plane mound_back": "slope"}
print("T-CONFCAL matrix (synthetic; published = map x 1.5; PASS: >= 95 % covered and none above 2x published, per class)")
print("%-9s %-5s %-6s | %s | %s" % ("venue", "bias", "inject", " | ".join("%-15s" % short[c] for c in classes), "verdict"))
fails, cells = [], 0
for v in venues:
    for b in ["0.5", "1.26"]:
        for i in ["none", "k1", "nodal", "plate", "all"]:
            p = os.path.join(out, v, "b" + b, i, "venue.confcal.json")
            cells += 1
            if not os.path.exists(p):
                print("%-9s %-5s %-6s | %s" % (v, b, i, "NO RESULT (calibration refused or failed; see calibrate.log)"))
                fails.append((v, b, i, "no result"))
                continue
            r = json.load(open(p))
            cols = []
            for c in classes:
                t = r["classes"].get(c)
                if not t or t["nodes"] == 0:
                    cols.append("%-15s" % "-")
                else:
                    cols.append("%-15s" % ("%5.1f%% %4.2fx%s" % (t["coverage_pct"], t["worst_ratio_to_published"], "" if t["pass"] else "!")))
            verdict = "PASS" if r["pass"] else "FAIL"
            if not r["pass"]:
                fails.append((v, b, i, "fail"))
            print("%-9s %-5s %-6s | %s | %s" % (v, b, i, " | ".join(cols), verdict))
print("cells: %d, failed: %d %s" % (cells, len(fails), fails))
print()
print("Pad independence (ACCEPTANCE 11.2a; bias 0.5, no injection): plate_front maps with and without the pad's plane and observations")
def maps(path):
    r = json.load(open(path))
    return {x["id"]: {m["plane"]: m for m in x["plane_maps"]} for x in r["references"]}
bad = 0
for v in venues:
    a = os.path.join(out, v, "b0.5", "none", "venue.calibration.json")
    b = os.path.join(out, v, "b0.5", "nopad", "venue.calibration.json")
    if not (os.path.exists(a) and os.path.exists(b)):
        print("%-9s NO RESULT" % v); bad += 1; continue
    ma, mb = maps(a), maps(b)
    worst, same_set, n = 0.0, True, 0
    for ref in ma:
        za, zb = ma[ref].get("plate_front"), mb.get(ref, {}).get("plate_front")
        if za is None or zb is None or (za["nx"], za["ny"], za["x0_m"], za["y0_m"], za["step_m"]) != (zb["nx"], zb["ny"], zb["x0_m"], zb["y0_m"], zb["step_m"]):
            same_set = False; continue
        for x, y in zip(za["e95_m"], zb["e95_m"]):
            if (x is None) != (y is None):
                same_set = False
            elif x is not None:
                n += 1
                worst = max(worst, abs(x - y) / max(abs(x), 1e-300))
    ok = same_set and worst <= 1e-9 and set(ma) == set(mb)
    bad += 0 if ok else 1
    print("%-9s references %s; evidenced node set identical: %s; %d nodes, largest relative e95 change %.3g: %s" % (v, sorted(ma), same_set, n, worst, "PASS" if ok else "FAIL"))
print("pad independence: %s" % ("PASS on every venue" if bad == 0 else "%d venue(s) FAIL" % bad))
PY
echo "$(date -u +%FT%TZ) end" | tee -a "$LOG"
