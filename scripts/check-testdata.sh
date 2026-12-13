#!/usr/bin/env bash
# check-testdata.sh — the real-footage intake check (card M2-01, D-029;
# camera files and the `indoor` lighting value: card M2-13a, D-031 j).
#
# Real clips never enter git (AGENTS.md rule 9, D-004). Git tracks
# testdata/real/MANIFEST.md (one row per clip) and testdata/real/SHA256SUMS
# (one line per clip); the clips themselves live on the machine that uses
# them, in the footage directory:
#   --footage <dir>, else $NOTELE_REAL, else $NOTELE_DATA/real, else
#   testdata/real/ in this checkout (ignored by git).
#
# Always (CI included, where there is no footage):
#   - MANIFEST.md has the clip table with the documented header, and every
#     row is complete: file name, source, generic camera id, lens, format,
#     frame count, duration, lighting (day|night|shadow|mixed|indoor), shot
#     content, annotated frames, date added; no <placeholder> left.
#   - SHA256SUMS lines are "<64 hex>  <file>"; names unique; the set of
#     files equals the manifest's.
# With a footage directory that holds clips:
#   - every listed clip that is present matches its checksum;
#   - every clip present is listed (an unlisted clip fails: add its row);
#   - every clip is judged by the one classifier, `notele-tools ingest check`
#     (raster 1920x1080, exactly 60000/1001, progressive, codec, chroma, bit
#     depth, bit rate, range and colour; every refusal names the camera
#     setting to change); the binary comes from $NOTELE_TOOLS (a command,
#     e.g. a built notele-tools) or `cargo run -q --release -p notele-tools --`;
#   - with ffprobe: the container's frame count equals the manifest's;
#   - leftover *.recording (an interrupted record-ndi) and *.ingesting (an
#     interrupted ingest) files are reported.
#   A listed clip that is absent is reported; it fails only with
#   --require-footage (a machine may hold part of the set). --no-probe skips
#   the classifier and ffprobe (no cargo needed; CI without footage never
#   needs it either).
#
# Usage: scripts/check-testdata.sh [--footage <dir>] [--manifest-dir <dir>]
#                                  [--require-footage] [--no-probe]
#        scripts/check-testdata.sh --self-test [--no-probe]
#   --self-test runs the manifest fixtures and, with ffmpeg/ffprobe and the
#   classifier available, small ffmpeg-written camera files that must be
#   accepted or refused for the documented reasons (--no-probe skips those).
# Exit: 0 clean, 1 problems found, 2 usage error.
set -uo pipefail

cd "$(dirname "$0")/.." || exit 2

manifest_dir=testdata/real
footage=""
require_footage=0
probe=1
self_test=0
while [ $# -gt 0 ]; do
  case "$1" in
    --footage) footage=${2:?--footage needs a directory}; shift ;;
    --manifest-dir) manifest_dir=${2:?--manifest-dir needs a directory}; shift ;;
    --require-footage) require_footage=1 ;;
    --no-probe) probe=0 ;;
    --self-test) self_test=1 ;;
    -h|--help) sed -n '2,43p' "$0"; exit 0 ;;
    *) echo "check-testdata: unknown argument '$1' (see --help)" >&2; exit 2 ;;
  esac
  shift
done

sha256_of() {
  if command -v sha256sum >/dev/null 2>&1; then
    sha256sum "$1" | awk '{print $1}'
  else
    shasum -a 256 "$1" | awk '{print $1}'
  fi
}

# The classifier (card M2-13a, D1): $NOTELE_TOOLS as a command line (a built
# notele-tools, or e.g. "cargo run -q -p notele-tools --"), else cargo.
tools_cmd=()
resolve_tools() {
  if [ -n "${NOTELE_TOOLS:-}" ]; then
    read -r -a tools_cmd <<<"$NOTELE_TOOLS"
  elif command -v cargo >/dev/null 2>&1; then
    tools_cmd=(cargo run -q --release -p notele-tools --)
  else
    return 1
  fi
}

# ---------------------------------------------------------------------------
if [ "$self_test" -eq 1 ]; then
  # Fixtures: fake clips (random bytes; --no-probe) in a scratch directory,
  # with manifests that must pass or fail for a stated reason.
  base=$(mktemp -d "${TMPDIR:-/tmp}/check-testdata.XXXXXX") || exit 2
  trap 'rm -rf "$base"' EXIT
  fails=0
  header='| File | Source | Camera | Lens | Format | Frames | Duration | Lighting | Shot content | Annotated frames | Added |'
  sep='|---|---|---|---|---|---|---|---|---|---|---|'
  row() { # file source lighting frames
    echo "| $1 | $2 | cam1 | 24-70 mm zoom | 1920x1080p59.94 ProRes 422 HQ 10-bit | $4 | 10.0 s | $3 | wide, slow pan, midfield logo | - | 2026-12-01 |"
  }
  setup() { # name
    d="$base/$1"; mkdir -p "$d/m" "$d/f"
    head -c 4096 /dev/urandom > "$d/f/cam1-wide-001.mov"
    head -c 4096 /dev/urandom > "$d/f/cam1-tight-002.mov"
    { echo "# manifest"; echo; echo "## Clips"; echo; echo "$header"; echo "$sep"
      row cam1-wide-001.mov "NDI, 8-bit" day 599
      row cam1-tight-002.mov "camera recording" shadow 600
    } > "$d/m/MANIFEST.md"
    { echo "$(sha256_of "$d/f/cam1-wide-001.mov")  cam1-wide-001.mov"
      echo "$(sha256_of "$d/f/cam1-tight-002.mov")  cam1-tight-002.mov"
    } > "$d/m/SHA256SUMS"
  }
  expect() { # want-rc name needle extra-args...
    want=$1; name=$2; needle=$3; shift 3
    out=$(bash "$0" --manifest-dir "$base/$name/m" --footage "$base/$name/f" --no-probe "$@" 2>&1)
    rc=$?
    if [ "$rc" -ne "$want" ] || ! grep -qF -- "$needle" <<<"$out"; then
      echo "self-test FAIL: $name: rc $rc (want $want), wanted '$needle' in:" >&2
      sed 's/^/    /' <<<"$out" >&2
      fails=$((fails + 1))
    else
      echo "self-test ok: $name (rc $rc: $needle)"
    fi
  }
  # With the classifier and ffprobe (no --no-probe); every needle must appear.
  expect_probe() { # want-rc name needle...
    want=$1; name=$2; shift 2
    out=$(bash "$0" --manifest-dir "$base/$name/m" --footage "$base/$name/f" 2>&1)
    rc=$?
    missing=""
    for needle in "$@"; do grep -qF -- "$needle" <<<"$out" || missing="$missing '$needle'"; done
    if [ "$rc" -ne "$want" ] || [ -n "$missing" ]; then
      echo "self-test FAIL: $name: rc $rc (want $want), missing:$missing in:" >&2
      sed 's/^/    /' <<<"$out" >&2
      fails=$((fails + 1))
    else
      echo "self-test ok: $name (rc $rc: $# camera-file verdict(s) as expected)"
    fi
  }
  setup clean;        expect 0 clean "2 listed, 2 present, 2 checksums match"
  setup empty-set;    : > "$base/empty-set/m/SHA256SUMS"
                      sed -i.bak '/^| cam1-/d' "$base/empty-set/m/MANIFEST.md"; rm -f "$base/empty-set/f/"*
                      expect 0 empty-set "0 listed"
  setup corrupt;      printf 'x' >> "$base/corrupt/f/cam1-tight-002.mov"
                      expect 1 corrupt "cam1-tight-002.mov: checksum mismatch"
  setup unlisted;     head -c 100 /dev/urandom > "$base/unlisted/f/cam2-new-003.mov"
                      expect 1 unlisted "cam2-new-003.mov: in the footage directory but not in"
  setup missing;      rm "$base/missing/f/cam1-wide-001.mov"
                      expect 0 missing "cam1-wide-001.mov: listed but not in the footage directory"
  setup missing-req;  rm "$base/missing-req/f/cam1-wide-001.mov"
                      expect 1 missing-req "cam1-wide-001.mov: listed but not in" --require-footage
  setup no-sum;       sed -i.bak '/cam1-tight-002/d' "$base/no-sum/m/SHA256SUMS"
                      expect 1 no-sum "cam1-tight-002.mov: in MANIFEST.md but not in SHA256SUMS"
  setup no-row;       sed -i.bak '/^| cam1-tight-002/d' "$base/no-row/m/MANIFEST.md"
                      expect 1 no-row "cam1-tight-002.mov: in SHA256SUMS but not in MANIFEST.md"
  setup bad-light;    sed -i.bak 's/| shadow |/| dusk |/' "$base/bad-light/m/MANIFEST.md"
                      expect 1 bad-light "lighting 'dusk'"
  setup bad-source;   sed -i.bak 's/| camera recording |/| phone |/' "$base/bad-source/m/MANIFEST.md"
                      expect 1 bad-source "source 'phone'"
  setup placeholder;  sed -i.bak 's/| cam1 |/| <camera id> |/' "$base/placeholder/m/MANIFEST.md"
                      expect 1 placeholder "unfilled <placeholder>"
  setup bad-cam;      sed -i.bak 's/| cam1 |/| Main Stadium Cam |/' "$base/bad-cam/m/MANIFEST.md"
                      expect 1 bad-cam "camera 'Main Stadium Cam'"
  setup bad-sum;      sed -i.bak 's/^\([0-9a-f]\{60\}\)[0-9a-f]\{4\}/\1zz/' "$base/bad-sum/m/SHA256SUMS"
                      expect 1 bad-sum "SHA256SUMS:1: not '<64 hex>  <file>'"
  setup dup;          tail -n 1 "$base/dup/m/SHA256SUMS" >> "$base/dup/m/SHA256SUMS"
                      expect 1 dup "listed twice"
  setup header;       sed -i.bak 's/| Lighting |/| Light |/' "$base/header/m/MANIFEST.md"
                      expect 1 header "no clip table"
  setup leftover;     head -c 10 /dev/urandom > "$base/leftover/f/cam1-x.mov.recording"
                      expect 0 leftover "cam1-x.mov.recording: an interrupted record-ndi"
  setup leftover-ing; head -c 10 /dev/urandom > "$base/leftover-ing/f/cam1-y.mov.ingesting"
                      expect 0 leftover-ing "cam1-y.mov.ingesting: an interrupted ingest"
  setup indoor;       sed -i.bak 's/| shadow |/| indoor |/' "$base/indoor/m/MANIFEST.md"
                      expect 0 indoor "2 listed, 2 present, 2 checksums match"
  setup bad-name;     sed -i.bak 's/cam1-tight-002.mov/cam1 tight.mov/' "$base/bad-name/m/MANIFEST.md"
                      expect 1 bad-name "file name 'cam1 tight.mov'"

  # Camera files through the classifier (card M2-13a, D2/D4): ffmpeg writes
  # a few frames of testsrc2 in each format; the check must accept or refuse
  # each for the documented reason, phrased as the camera setting.
  if [ "$probe" -eq 0 ]; then
    echo "self-test note: --no-probe: the camera-file fixtures (classifier + ffprobe) were skipped"
  elif ! command -v ffmpeg >/dev/null 2>&1 || ! command -v ffprobe >/dev/null 2>&1; then
    echo "self-test note: ffmpeg/ffprobe not found: the camera-file fixtures were skipped (bootstrap tier 2)"
  elif ! resolve_tools; then
    echo "self-test note: no classifier (set NOTELE_TOOLS or install cargo): the camera-file fixtures were skipped"
  else
    have_x264=0
    ffmpeg -hide_banner -encoders 2>/dev/null | awk '{print $2}' | grep -qx libx264 && have_x264=1
    SRC="testsrc2=size=1920x1080:rate=60000/1001"
    PRORES=(-pix_fmt yuv422p10le -c:v prores_ks -profile:v 3 -vendor apl0)
    gen() { # dir name frames lavfi-source encoder-args...
      d=$1; name=$2; n=$3; src=$4; shift 4
      ffmpeg -v error -nostdin -y -f lavfi -i "$src" -frames:v "$n" "$@" "$d/f/$name" \
        || { echo "self-test FAIL: ffmpeg could not write the fixture $name" >&2; fails=$((fails + 1)); }
    }
    # A manifest for every file in the fixture's footage directory, with the
    # frame count from the file (one row may be overridden to test the count).
    manifest_for() { # dir
      d=$1
      { echo "# manifest"; echo; echo "## Clips"; echo; echo "$header"; echo "$sep"; } > "$d/m/MANIFEST.md"
      : > "$d/m/SHA256SUMS"
      for f in "$d"/f/*; do
        b=$(basename "$f")
        n=$(ffprobe -v error -select_streams v:0 -show_entries stream=nb_frames -of csv=p=0 "$f" | head -n 1)
        echo "| $b | camera recording | cam1 | 24-70 mm zoom | as recorded | ${n:-1} | 0.1 s | indoor | wide, locked, empty court | - | 2026-12-13 |" >> "$d/m/MANIFEST.md"
        echo "$(sha256_of "$f")  $b" >> "$d/m/SHA256SUMS"
      done
    }
    d="$base/probe-ok"; mkdir -p "$d/m" "$d/f"
    gen "$d" ok-prores-001.mov 4 "$SRC" "${PRORES[@]}"
    gen "$d" ok-prores-tagged-002.mov 4 "$SRC" -vf setparams=range=tv:color_primaries=bt709:color_trc=bt709:colorspace=bt709 "${PRORES[@]}" -color_primaries bt709 -color_trc bt709 -colorspace bt709 -color_range tv
    needles=("ok-prores-001.mov: ACCEPT: 1920x1080p59.94 ProRes 422 HQ 4:2:2 10-bit" "ok-prores-tagged-002.mov: ACCEPT")
    if [ "$have_x264" -eq 1 ]; then
      # qp 1: about 60 Mb/s on testsrc2, over the 50 Mb/s bar.
      gen "$d" ok-h264-003.mp4 4 "$SRC" -pix_fmt yuv420p -c:v libx264 -qp 1
      needles+=("ok-h264-003.mp4: ACCEPT: 1920x1080p59.94 H.264 4:2:0 8-bit")
    else
      echo "self-test note: ffmpeg has no libx264: the H.264 fixtures were skipped"
    fi
    manifest_for "$d"
    expect_probe 0 probe-ok "${needles[@]}" "checksums match"

    d="$base/probe-refused"; mkdir -p "$d/m" "$d/f"
    gen "$d" bad-1080i.mov 4 "$SRC" -vf setfield=tff "${PRORES[@]}" -flags +ildct
    gen "$d" bad-p50.mov 4 "testsrc2=size=1920x1080:rate=50" "${PRORES[@]}"
    gen "$d" bad-p60.mov 4 "testsrc2=size=1920x1080:rate=60" "${PRORES[@]}"
    gen "$d" bad-720p.mov 4 "testsrc2=size=1280x720:rate=60000/1001" "${PRORES[@]}"
    gen "$d" bad-lt.mov 4 "$SRC" -pix_fmt yuv422p10le -c:v prores_ks -profile:v 1
    gen "$d" bad-444.mov 4 "$SRC" -pix_fmt yuv444p10le -c:v prores_ks -profile:v 4
    gen "$d" bad-2020.mov 4 "$SRC" "${PRORES[@]}" -colorspace bt2020nc
    gen "$d" bad-count.mov 4 "$SRC" "${PRORES[@]}"
    needles=(
      "bad-1080i.mov: REFUSE: interlaced (field order"
      "set the camera to 1080p59.94 progressive, not 1080i"
      "bad-p50.mov: REFUSE: 50 fps (50/1): set the camera to 59.94 fps"
      "bad-p60.mov: REFUSE: 60 fps (60/1): set the camera to 59.94 fps"
      "bad-720p.mov: REFUSE: raster 1280x720: set the camera to 1920x1080"
      'bad-lt.mov: REFUSE: ProRes profile "LT": set the codec to ProRes 422 HQ'
      "bad-444.mov: REFUSE: 4:4:4 chroma"
      "bad-2020.mov: REFUSE: colour matrix bt2020nc (BT.2020): set the camera to Rec.709 SDR"
      "bad-count.mov: the file holds 4 frames, MANIFEST.md says 5"
    )
    if [ "$have_x264" -eq 1 ]; then
      gen "$d" bad-20M.mp4 4 "$SRC" -pix_fmt yuv420p -c:v libx264 -b:v 20M -maxrate 20M -bufsize 2M
      gen "$d" bad-pc.mp4 4 "$SRC" -pix_fmt yuvj420p -c:v libx264 -qp 1
      needles+=("bad-20M.mp4: REFUSE: H.264 at" "too compressed for keying and annotation: record at 50 Mb/s or more, or ProRes 422 HQ"
                "bad-pc.mp4: REFUSE: full range (yuvj420p): set the camera's recording range to legal/video (64 to 940), not full/data")
    fi
    manifest_for "$d"
    sed -i.bak 's/^| bad-count.mov \(.*\) | 4 | 0.1 s |/| bad-count.mov \1 | 5 | 0.1 s |/' "$d/m/MANIFEST.md"
    expect_probe 1 probe-refused "${needles[@]}"
  fi

  if [ "$fails" -ne 0 ]; then
    echo "check-testdata --self-test: $fails case(s) FAILED" >&2
    exit 1
  fi
  echo "check-testdata --self-test: PASS"
  exit 0
fi

# ---------------------------------------------------------------------------
manifest="$manifest_dir/MANIFEST.md"
sums="$manifest_dir/SHA256SUMS"
problems=0
bad() { echo "check-testdata: $*" >&2; problems=$((problems + 1)); }
note() { echo "check-testdata: $*"; }

if [ ! -f "$manifest" ]; then
  echo "check-testdata: $manifest not found" >&2
  exit 1
fi

want_header='| File | Source | Camera | Lens | Format | Frames | Duration | Lighting | Shot content | Annotated frames | Added |'
header_line=$(grep -nxF -- "$want_header" "$manifest" | head -n 1 | cut -d: -f1)
manifest_files=()
if [ -z "$header_line" ]; then
  bad "$manifest: no clip table (the header row must read: $want_header)"
else
  # Rows: every '|' line after the header and its separator, up to the
  # first line that is not a table row.
  lineno=$((header_line + 1))
  sep_line=$(sed -n "${lineno}p" "$manifest")
  case "$sep_line" in
    '|---'*) ;;
    *) bad "$manifest:$lineno: the header row must be followed by the |---| separator" ;;
  esac
  while IFS= read -r line; do
    lineno=$((lineno + 1))
    case "$line" in
      '|'*) ;;
      *) break ;;
    esac
    where="$manifest:$lineno"
    # Split the 11 cells (no '|' inside a cell).
    IFS='|' read -r -a raw <<<"$line"
    cells=()
    for ((i = 1; i < ${#raw[@]}; i++)); do
      c="${raw[$i]}"; c="${c#"${c%%[![:space:]]*}"}"; c="${c%"${c##*[![:space:]]}"}"
      cells+=("$c")
    done
    if [ "${#cells[@]}" -ne 11 ]; then
      bad "$where: ${#cells[@]} cells, the table has 11"
      continue
    fi
    file=${cells[0]} source=${cells[1]} camera=${cells[2]} lens=${cells[3]}
    format=${cells[4]} frames=${cells[5]} duration=${cells[6]} lighting=${cells[7]}
    content=${cells[8]} annotated=${cells[9]} added=${cells[10]}
    case "$line" in *'<'*'>'*) bad "$where: unfilled <placeholder> in the row" ;; esac
    if [[ ! "$file" =~ ^[A-Za-z0-9][A-Za-z0-9._-]*\.(mov|mxf|mp4)$ ]]; then
      bad "$where: file name '$file': letters, digits, '.', '_', '-' only, ending .mov, .mxf or .mp4"
    fi
    case "$source" in
      "camera recording"|"NDI, 8-bit"|"NDI, 10-bit") ;;
      *) bad "$where: source '$source': one of 'camera recording', 'NDI, 8-bit', 'NDI, 10-bit' (D-017)" ;;
    esac
    [[ "$camera" =~ ^[a-z0-9][a-z0-9-]*$ ]] \
      || bad "$where: camera '$camera': a generic id such as cam1 ([a-z0-9-]), never a place or a name"
    [[ "$frames" =~ ^[1-9][0-9]*$ ]] || bad "$where: frames '$frames': a positive whole number"
    case "$lighting" in
      day|night|shadow|mixed|indoor) ;;
      *) bad "$where: lighting '$lighting': one of day, night, shadow, mixed, indoor (keyer preset conditions, SPEC §10.2; indoor = artificial light, no daylight, D-031 j)" ;;
    esac
    [[ "$added" =~ ^[0-9]{4}-[0-9]{2}-[0-9]{2}$ ]] || bad "$where: added '$added': YYYY-MM-DD"
    for pair in "lens:$lens" "format:$format" "duration:$duration" "shot content:$content" "annotated frames:$annotated"; do
      [ -n "${pair#*:}" ] || bad "$where: ${pair%%:*} is empty (use '-' for none)"
    done
    manifest_files+=("$file")
  done < <(tail -n "+$((header_line + 2))" "$manifest")
fi

sum_files=()
sum_hashes=()
if [ -f "$sums" ]; then
  n=0
  while IFS= read -r line || [ -n "$line" ]; do
    n=$((n + 1))
    [ -z "$line" ] && continue
    if [[ "$line" =~ ^([0-9a-f]{64})\ \ ([A-Za-z0-9][A-Za-z0-9._-]*\.(mov|mxf|mp4))$ ]]; then
      sum_hashes+=("${BASH_REMATCH[1]}")
      sum_files+=("${BASH_REMATCH[2]}")
    else
      bad "$sums:$n: not '<64 hex>  <file>' (lower-case hex, two spaces, a clip name)"
    fi
  done < "$sums"
fi

dups() { printf '%s\n' "$@" | sort | uniq -d; }
for f in $(dups "${manifest_files[@]+"${manifest_files[@]}"}"); do bad "$f: listed twice in MANIFEST.md"; done
for f in $(dups "${sum_files[@]+"${sum_files[@]}"}"); do bad "$f: listed twice in SHA256SUMS"; done
in_list() { local x=$1; shift; for y in "$@"; do [ "$x" = "$y" ] && return 0; done; return 1; }
for f in "${manifest_files[@]+"${manifest_files[@]}"}"; do
  in_list "$f" "${sum_files[@]+"${sum_files[@]}"}" || bad "$f: in MANIFEST.md but not in SHA256SUMS"
done
for f in "${sum_files[@]+"${sum_files[@]}"}"; do
  in_list "$f" "${manifest_files[@]+"${manifest_files[@]}"}" || bad "$f: in SHA256SUMS but not in MANIFEST.md"
done
note "manifest: ${#manifest_files[@]} listed clip(s) in $manifest"

# --- footage side ----------------------------------------------------------
if [ -z "$footage" ]; then
  if [ -n "${NOTELE_REAL:-}" ]; then footage=$NOTELE_REAL
  elif [ -n "${NOTELE_DATA:-}" ] && [ -d "$NOTELE_DATA/real" ]; then footage=$NOTELE_DATA/real
  else footage=$manifest_dir
  fi
fi

present=()
if [ -d "$footage" ]; then
  while IFS= read -r p; do present+=("$(basename "$p")"); done < <(
    find "$footage" -maxdepth 1 -type f \( -iname '*.mov' -o -iname '*.mxf' -o -iname '*.mp4' \) | sort)
  while IFS= read -r p; do
    note "$(basename "$p"): an interrupted record-ndi left this partial file; delete it"
  done < <(find "$footage" -maxdepth 1 -type f -name '*.recording' | sort)
  while IFS= read -r p; do
    note "$(basename "$p"): an interrupted ingest left this partial file; delete it"
  done < <(find "$footage" -maxdepth 1 -type f -name '*.ingesting' | sort)
fi

if [ "${#present[@]}" -eq 0 ] && [ "$require_footage" -eq 0 ]; then
  note "no clips in the footage directory ($footage); checked the manifest only"
else
  if [ "$probe" -eq 1 ] && ! command -v ffprobe >/dev/null 2>&1; then
    note "ffprobe not found: raster, rate and frame count not checked (bootstrap tier 2)"
    probe=0
  fi
  if [ "$probe" -eq 1 ] && ! resolve_tools; then
    bad "no classifier: set NOTELE_TOOLS to a notele-tools command or install cargo (the clips must be judged by 'notele-tools ingest check'; --no-probe skips it on purpose)"
    probe=0
  fi
  matched=0
  probe_paths=()
  for i in "${!sum_files[@]}"; do
    f=${sum_files[$i]}
    if ! in_list "$f" "${present[@]+"${present[@]}"}"; then
      if [ "$require_footage" -eq 1 ]; then
        bad "$f: listed but not in the footage directory $footage"
      else
        note "$f: listed but not in the footage directory $footage"
      fi
      continue
    fi
    got=$(sha256_of "$footage/$f")
    if [ "$got" != "${sum_hashes[$i]}" ]; then
      bad "$f: checksum mismatch (file $got, SHA256SUMS ${sum_hashes[$i]})"
      continue
    fi
    matched=$((matched + 1))
    if [ "$probe" -eq 1 ]; then
      probe_paths+=("$footage/$f")
      # The manifest's frame count against the container's.
      want_frames=$(awk -F'|' -v f="$f" '{g=$2; gsub(/^ +| +$/, "", g); if (g == f) {n=$7; gsub(/ /, "", n); print n; exit}}' "$manifest")
      nb=$(ffprobe -v error -select_streams v:0 -show_entries stream=nb_frames -of csv=p=0 "$footage/$f" 2>/dev/null | head -n 1)
      if [ -n "$nb" ] && [ "$nb" != N/A ] && [ "$nb" != "$want_frames" ]; then
        bad "$f: the file holds $nb frames, MANIFEST.md says $want_frames"
      fi
    fi
  done
  # Format: the one classifier (card M2-13a, D1), once for every clip that
  # matched its checksum. Each REFUSE line is a problem and names the camera
  # setting to change; ACCEPT and note lines are passed through.
  if [ "$probe" -eq 1 ] && [ "${#probe_paths[@]}" -gt 0 ]; then
    verdicts=$("${tools_cmd[@]}" ingest check "${probe_paths[@]}" 2>&1)
    vrc=$?
    while IFS= read -r line; do
      case "$line" in
        *": REFUSE: "*) bad "$line" ;;
        '') ;;
        *) note "$line" ;;
      esac
    done <<<"$verdicts"
    case "$vrc" in
      0|1) ;;
      *) bad "the classifier (${tools_cmd[*]} ingest check) exited $vrc; the clips were not judged" ;;
    esac
  fi
  for f in "${present[@]+"${present[@]}"}"; do
    in_list "$f" "${sum_files[@]+"${sum_files[@]}"}" \
      || bad "$f: in the footage directory but not in $sums (add its MANIFEST.md row and SHA256SUMS line, or move it out)"
  done
  note "footage: ${#sum_files[@]} listed, ${#present[@]} present, $matched checksums match ($footage)"
fi

if [ "$problems" -ne 0 ]; then
  echo "check-testdata: FAIL ($problems problem(s))" >&2
  exit 1
fi
echo "check-testdata: PASS"
