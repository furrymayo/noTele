#!/usr/bin/env bash
# check-testdata.sh — the real-footage intake check (card M2-01, D-029).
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
#     frame count, duration, lighting (day|night|shadow|mixed), shot content,
#     annotated frames, date added; no <placeholder> left.
#   - SHA256SUMS lines are "<64 hex>  <file>"; names unique; the set of
#     files equals the manifest's.
# With a footage directory that holds clips:
#   - every listed clip that is present matches its checksum;
#   - every clip present is listed (an unlisted clip fails: add its row);
#   - with ffprobe: 1920x1080, 60000/1001, progressive, and the container's
#     frame count equals the manifest's (pixel format and colour tags are
#     printed, not judged: camera recordings differ);
#   - leftover *.recording files (an interrupted record-ndi) are reported.
#   A listed clip that is absent is reported; it fails only with
#   --require-footage (a machine may hold part of the set).
#
# Usage: scripts/check-testdata.sh [--footage <dir>] [--manifest-dir <dir>]
#                                  [--require-footage] [--no-probe]
#        scripts/check-testdata.sh --self-test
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
    -h|--help) sed -n '2,33p' "$0"; exit 0 ;;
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
  setup bad-name;     sed -i.bak 's/cam1-tight-002.mov/cam1 tight.mov/' "$base/bad-name/m/MANIFEST.md"
                      expect 1 bad-name "file name 'cam1 tight.mov'"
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
      day|night|shadow|mixed) ;;
      *) bad "$where: lighting '$lighting': one of day, night, shadow, mixed (keyer preset conditions, SPEC §10.2)" ;;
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
fi

if [ "${#present[@]}" -eq 0 ] && [ "$require_footage" -eq 0 ]; then
  note "no clips in the footage directory ($footage); checked the manifest only"
else
  if [ "$probe" -eq 1 ] && ! command -v ffprobe >/dev/null 2>&1; then
    note "ffprobe not found: raster, rate and frame count not checked (bootstrap tier 2)"
    probe=0
  fi
  matched=0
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
      info=$(ffprobe -v error -select_streams v:0 \
        -show_entries stream=codec_name,profile,pix_fmt,width,height,r_frame_rate,field_order,color_range,color_space,color_transfer,color_primaries,nb_frames \
        -of default=nw=1 "$footage/$f" 2>&1)
      val() { sed -n "s/^$1=//p" <<<"$info" | head -n 1; }
      [ "$(val width)x$(val height)" = 1920x1080 ] || bad "$f: raster $(val width)x$(val height), expected 1920x1080"
      [ "$(val r_frame_rate)" = 60000/1001 ] || bad "$f: rate $(val r_frame_rate), expected 60000/1001"
      case "$(val field_order)" in progressive|unknown|'') ;; *) bad "$f: field order $(val field_order), expected progressive" ;; esac
      # The manifest's frame count against the container's.
      want_frames=$(awk -F'|' -v f="$f" '{g=$2; gsub(/^ +| +$/, "", g); if (g == f) {n=$7; gsub(/ /, "", n); print n; exit}}' "$manifest")
      nb=$(val nb_frames)
      if [ -n "$nb" ] && [ "$nb" != N/A ] && [ "$nb" != "$want_frames" ]; then
        bad "$f: the file holds $nb frames, MANIFEST.md says $want_frames"
      fi
      note "$f: ok ($(val codec_name) $(val profile), $(val pix_fmt), range $(val color_range), $(val color_space)/$(val color_transfer)/$(val color_primaries), $nb frames)"
    fi
  done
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
