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
#   - every clip is judged by the one classifier in its footage mode,
#     `notele-tools ingest check --footage`: a clip in the footage directory
#     must already be in the internal format the engine opens (ProRes 422 HQ
#     or v210, yuv422p10le, 1920x1080, exactly 60000/1001, progressive,
#     tagged BT.709 limited range); a camera file (H.264, HEVC, HQX, untagged
#     or wrongly tagged) fails with "run `notele-tools ingest` on it". The
#     binary comes from $NOTELE_TOOLS (a command, e.g. a built notele-tools)
#     or `cargo run -q --release -p notele-tools --`;
#   - with ffprobe ($NOTELE_FFPROBE, default ffprobe): the clip's frame count
#     equals the manifest's (the container's count, or a decode count when
#     the container has none);
#   - the footage directory is flat: a video file in a subfolder fails;
#     a top-level video file (.mov .mxf .mp4 .mkv .avi .mts .m2ts, any case)
#     that is not .mov/.mxf/.mp4 fails with "ingest it" (a camera .MTS
#     copied straight in is never passed over);
#     names must be generic and safe ([A-Za-z0-9._-], lowercase .mov/.mxf/
#     .mp4), else the message says to ingest or rename (renaming does not
#     change the SHA-256: it hashes bytes, not names);
#   - leftover *.recording (an interrupted record-ndi) and *.ingesting (an
#     interrupted ingest) files are reported.
#   A listed clip that is absent is reported; it fails only with
#   --require-footage (a machine may hold part of the set). --require-footage
#   also fails when the manifest lists no clips and when ffprobe or the
#   classifier is missing (without it those are notes). --no-probe skips the
#   classifier and ffprobe (no cargo needed; CI without footage never needs
#   it either).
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
    -h|--help) sed -n '2,54p' "$0"; exit 0 ;;
    *) echo "check-testdata: unknown argument '$1' (see --help)" >&2; exit 2 ;;
  esac
  shift
done

ffprobe_bin=${NOTELE_FFPROBE:-ffprobe}
have_ffprobe() { command -v "$ffprobe_bin" >/dev/null 2>&1; }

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
  # A9: --require-footage means a real, complete set.
  setup empty-req;    : > "$base/empty-req/m/SHA256SUMS"
                      sed -i.bak '/^| cam1-/d' "$base/empty-req/m/MANIFEST.md"; rm -f "$base/empty-req/f/"*
                      expect 1 empty-req "the manifest lists no clips" --require-footage
  setup subfolder;    mkdir -p "$base/subfolder/f/day2"; head -c 100 /dev/urandom > "$base/subfolder/f/day2/cam1-wide-003.mov"
                      expect 1 subfolder "day2/cam1-wide-003.mov: subfolder files are not checked; the footage dir is flat"
  setup upper-ext;    head -c 100 /dev/urandom > "$base/upper-ext/f/C0001.MOV"
                      expect 1 upper-ext "C0001.MOV: not a safe generic name"
  setup spaces;       head -c 100 /dev/urandom > "$base/spaces/f/cam 1 wide.mov"
                      expect 1 spaces "renaming does not change the SHA-256"
  setup bad-name;     sed -i.bak 's/cam1-tight-002.mov/cam1 tight.mov/' "$base/bad-name/m/MANIFEST.md"
                      expect 1 bad-name "file name 'cam1 tight.mov'"
  # Review r1 F2: a camera file copied straight into the footage directory
  # under its own extension fails, whatever the extension's case.
  for ext in MTS m2ts mkv AVI; do
    setup "top-$ext"; head -c 100 /dev/urandom > "$base/top-$ext/f/C0001.$ext"
                      expect 1 "top-$ext" "C0001.$ext: a camera file the footage directory does not hold (.$ext): ingest it" --require-footage
  done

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
        n=$(ffprobe -v error -count_frames -select_streams v:0 -show_entries stream=nb_read_frames -of csv=p=0 "$f" | head -n 1)
        echo "| $b | camera recording | cam1 | 24-70 mm zoom | as recorded | ${n:-1} | 0.1 s | indoor | wide, locked, empty court | - | 2026-12-13 |" >> "$d/m/MANIFEST.md"
        echo "$(sha256_of "$f")  $b" >> "$d/m/SHA256SUMS"
      done
    }
    TAGS=(-color_primaries bt709 -color_trc bt709 -colorspace bt709 -color_range tv)
    SETP=(-vf setparams=range=tv:color_primaries=bt709:color_trc=bt709:colorspace=bt709)
    # In the footage directory only the internal format passes: tagged
    # ProRes 422 HQ (what ingest and record-ndi write), here one .mov and one
    # .mxf (no nb_frames in the container: the count comes from a decode).
    # The .mov comes through `notele-tools ingest`, as a clip reaches the
    # footage directory: FFmpeg's mov muxer writes a range-less colour atom
    # (nclc), and FFmpeg 8 and earlier (CI) read such a .mov as range unknown.
    d="$base/probe-ok"; mkdir -p "$d/m" "$d/f" "$d/ing"
    gen "$d" cam-prores.mov 4 "$SRC" "${PRORES[@]}"
    "${tools_cmd[@]}" ingest "$d/f/cam-prores.mov" --out "$d/ing/ok-prores-001.mov" >/dev/null 2>&1 \
      && mv "$d/ing/ok-prores-001.mov" "$d/f/" \
      || { echo "self-test FAIL: notele-tools ingest could not write the fixture ok-prores-001.mov" >&2; fails=$((fails + 1)); }
    rm -f "$d/f/cam-prores.mov"
    gen "$d" ok-prores-002.mxf 4 "$SRC" "${SETP[@]}" "${PRORES[@]}" "${TAGS[@]}"
    manifest_for "$d"
    expect_probe 0 probe-ok "ok-prores-001.mov: ACCEPT: 1920x1080p59.94 ProRes 422 HQ 4:2:2 10-bit" \
      "ok-prores-002.mxf: ACCEPT" "ok-prores-002.mxf: frames counted by decoding" "checksums match"

    # A7: a camera file placed in the footage directory as recorded fails,
    # even when `ingest check` would accept it for ingest; the message says
    # to run the ingest. Untagged ProRes and v210 fail the same way (A8: the
    # footage set carries no assumptions).
    d="$base/probe-raw-camera"; mkdir -p "$d/m" "$d/f"
    gen "$d" raw-prores-untagged-001.mov 4 "$SRC" "${PRORES[@]}"
    gen "$d" raw-v210-untagged-002.mov 4 "$SRC" -pix_fmt yuv422p10le -c:v v210
    needles=(
      "raw-prores-untagged-001.mov: REFUSE: colour tags "
      "raw-v210-untagged-002.mov: REFUSE: colour tags range untagged"
    )
    if [ "$have_x264" -eq 1 ]; then
      # qp 1: about 60 Mb/s on testsrc2: accepted for ingest, refused as
      # footage.
      gen "$d" raw-h264-003.mp4 4 "$SRC" -pix_fmt yuv420p -c:v libx264 -qp 1 "${TAGS[@]}"
      # About 4 Mb/s: no bit-rate floor (D-051), so accepted for ingest with
      # the low-rate note; refused as footage like any camera file.
      gen "$d" raw-h264-low-004.mp4 30 "$SRC" -pix_fmt yuv420p -c:v libx264 -b:v 4M -maxrate 4M -bufsize 1M "${TAGS[@]}"
      needles+=("raw-h264-003.mp4: REFUSE: codec h264: not the internal format; run \`notele-tools ingest\` on it"
                "raw-h264-003.mp4: REFUSE: pixel format yuv420p (internal is yuv422p10le)"
                "raw-h264-low-004.mp4: REFUSE: codec h264: not the internal format; run \`notele-tools ingest\` on it")
      ingest_ok=$("${tools_cmd[@]}" ingest check "$d/f/raw-h264-003.mp4" 2>&1 | grep -c "raw-h264-003.mp4: ACCEPT: 1920x1080p59.94 H.264 4:2:0 8-bit")
      if [ "$ingest_ok" -ne 1 ]; then
        echo "self-test FAIL: raw-h264-003.mp4 should be accepted by 'ingest check' (for ingest) while refused as footage" >&2; fails=$((fails + 1))
      else
        echo "self-test ok: raw-h264-003.mp4 accepted by 'ingest check' for ingest, refused in the footage directory"
      fi
      low_out=$("${tools_cmd[@]}" ingest check "$d/f/raw-h264-low-004.mp4" 2>&1); low_rc=$?
      if [ "$low_rc" -eq 0 ] && grep -qE "raw-h264-low-004\.mp4: ACCEPT: 1920x1080p59\.94 H\.264 4:2:0 8-bit [0-9.]+ Mb/s" <<<"$low_out" \
         && grep -qF "raw-h264-low-004.mp4: note: H.264 at" <<<"$low_out" && grep -qF "a low bit rate (under 20 Mb/s): accepted" <<<"$low_out"; then
        echo "self-test ok: raw-h264-low-004.mp4 (about 4 Mb/s) accepted by 'ingest check' with the low-rate note (D-051)"
      else
        echo "self-test FAIL: raw-h264-low-004.mp4 should be accepted by 'ingest check' with the low-rate note: rc $low_rc:" >&2
        sed 's/^/    /' <<<"$low_out" >&2; fails=$((fails + 1))
      fi
    else
      echo "self-test note: ffmpeg has no libx264: the H.264 fixtures were skipped"
    fi
    manifest_for "$d"
    expect_probe 1 probe-raw-camera "${needles[@]}"
    # The untagged ProRes line in full. FFmpeg 9 reads an untagged ProRes
    # file's range as tv; FFmpeg 8 and earlier (CI) as untagged, so the
    # range item is optional. Either way it is not the internal format.
    if ! grep -qE 'raw-prores-untagged-001\.mov: REFUSE: colour tags (range untagged, )?primaries untagged, transfer untagged, matrix untagged \(internal files are tagged tv, bt709, bt709, bt709\): not the internal format; run `notele-tools ingest` on it' <<<"$out"; then
      echo "self-test FAIL: probe-raw-camera: the untagged ProRes refusal is not the expected line" >&2; fails=$((fails + 1))
    fi

    # Review r1 F1: a regular 59.94 file at a track timescale that cannot
    # hold 1001/60000 s (90 kHz, 30 kHz) has an average rate a tick off.
    # 'ingest check' accepts it for ingest (timestamp rounding, not variable
    # frame rate); the footage directory refuses it until ingested.
    d="$base/probe-timescale"; mkdir -p "$d/m" "$d/f"
    gen "$d" ts90k-prores.mov 15 "$SRC" "${PRORES[@]}" "${TAGS[@]}" -video_track_timescale 90000
    ts_files=("$d/f/ts90k-prores.mov")
    if [ "$have_x264" -eq 1 ]; then
      gen "$d" ts30k-h264.mp4 15 "$SRC" -pix_fmt yuv420p -c:v libx264 -qp 1 "${TAGS[@]}" -video_track_timescale 30000
      ts_files+=("$d/f/ts30k-h264.mp4")
    fi
    for f in "${ts_files[@]}"; do
      b=$(basename "$f")
      chk=$("${tools_cmd[@]}" ingest check "$f" 2>&1)
      foot=$("${tools_cmd[@]}" ingest check --footage "$f" 2>&1)
      if grep -qF "$b: ACCEPT: 1920x1080p59.94" <<<"$chk" \
        && grep -qF "timestamp rounding, judged on the frame intervals" <<<"$chk" \
        && ! grep -qF "variable frame rate" <<<"$chk" \
        && grep -qF "$b: REFUSE: frame timing r_frame_rate 60000/1001" <<<"$foot"; then
        echo "self-test ok: $b accepted by 'ingest check' (average a tick off, not variable frame rate), refused in the footage directory"
      else
        echo "self-test FAIL: $b at a non-60000 timescale:" >&2
        sed 's/^/    /' <<<"$chk"$'\n'"$foot" >&2
        fails=$((fails + 1))
      fi
    done

    # Camera settings refused outright (the audit's Appendix A matrix in
    # file form; the v210 cases carry only container colour tags, patched in
    # place into the 'colr' atom ffmpeg wrote, because ProRes ignores them).
    d="$base/probe-refused"; mkdir -p "$d/m" "$d/f"
    gen "$d" bad-1080i.mov 4 "$SRC" -vf tinterlace=interleave_top,setfield=tff "${PRORES[@]}" -flags +ildct+ilme "${TAGS[@]}"
    gen "$d" bad-p2997.mov 4 "$SRC" -vf fps=30000/1001 "${PRORES[@]}" "${TAGS[@]}"
    gen "$d" bad-p50.mov 4 "testsrc2=size=1920x1080:rate=50" "${PRORES[@]}" "${TAGS[@]}"
    gen "$d" bad-p60.mov 4 "testsrc2=size=1920x1080:rate=60" "${PRORES[@]}" "${TAGS[@]}"
    gen "$d" bad-720p.mov 4 "testsrc2=size=1280x720:rate=60000/1001" "${PRORES[@]}" "${TAGS[@]}"
    gen "$d" bad-lt.mov 4 "$SRC" -pix_fmt yuv422p10le -c:v prores_ks -profile:v 1 "${TAGS[@]}"
    gen "$d" bad-444.mov 4 "$SRC" -pix_fmt yuv444p10le -c:v prores_ks -profile:v 4 "${TAGS[@]}"
    gen "$d" bad-sar.mov 4 "$SRC" -vf setsar=4/3 "${PRORES[@]}" "${TAGS[@]}"
    gen "$d" bad-count.mov 4 "$SRC" "${SETP[@]}" "${PRORES[@]}" "${TAGS[@]}"
    # v210 with a 'colr' atom: ffmpeg writes nclc (primaries, transfer,
    # matrix, 2 bytes each, no range) with +write_colr; patch its values.
    gen "$d" bad-pq-v210.mov 4 "$SRC" -pix_fmt yuv422p10le -c:v v210 -movflags +write_colr "${TAGS[@]}"
    gen "$d" bad-hdr-tags-v210.mov 4 "$SRC" -pix_fmt yuv422p10le -c:v v210 -movflags +write_colr "${TAGS[@]}"
    patch_nclc() { # file prim trc matrix (hex, 2 bytes each)
      off=$(grep -obUa 'colrnclc' "$1" | head -n 1 | cut -d: -f1)
      if [ -z "$off" ]; then echo "self-test FAIL: $1 has no colr nclc atom to patch" >&2; fails=$((fails + 1)); return; fi
      printf "$2$3$4" | dd of="$1" bs=1 seek=$((off + 8)) conv=notrunc 2>/dev/null
    }
    patch_nclc "$d/f/bad-pq-v210.mov" '\x00\x09' '\x00\x10' '\x00\x09'
    patch_nclc "$d/f/bad-hdr-tags-v210.mov" '\x00\x01' '\x00\x01' '\x00\x09'
    needles=(
      "bad-1080i.mov: REFUSE: interlaced (field order"
      "set the camera to 1080p59.94 progressive, not 1080i"
      "bad-p2997.mov: REFUSE: 29.97 fps (30000/1001): set the camera to 59.94 fps"
      "bad-p50.mov: REFUSE: 50 fps (50/1): set the camera to 59.94 fps"
      "bad-p60.mov: REFUSE: 60 fps (60/1): set the camera to 59.94 fps"
      "bad-720p.mov: REFUSE: raster 1280x720: set the camera to 1920x1080"
      'bad-lt.mov: REFUSE: ProRes profile "LT": set the codec to ProRes 422 HQ'
      "bad-444.mov: REFUSE: 4:4:4 chroma"
      "bad-sar.mov: REFUSE: non-square pixels (sample aspect ratio 4:3)"
      "bad-pq-v210.mov: REFUSE: colour primaries bt2020 (BT.2020): set the camera to Rec.709 SDR"
      "bad-pq-v210.mov: REFUSE: transfer smpte2084 (PQ (HDR10))"
      "bad-hdr-tags-v210.mov: REFUSE: colour matrix bt2020nc (BT.2020): set the camera to Rec.709 SDR, not BT.2020"
      "bad-count.mov: the file holds 4 frames, MANIFEST.md says 5"
    )
    if [ "$have_x264" -eq 1 ]; then
      gen "$d" bad-pc.mp4 4 "$SRC" -pix_fmt yuvj420p -c:v libx264 -qp 1
      needles+=("bad-pc.mp4: REFUSE: full range (yuvj420p): set the camera's recording range to legal/video (64 to 940), not full/data")
    fi
    manifest_for "$d"
    sed -i.bak 's/^| bad-count.mov \(.*\) | 4 | 0.1 s |/| bad-count.mov \1 | 5 | 0.1 s |/' "$d/m/MANIFEST.md"
    expect_probe 1 probe-refused "${needles[@]}"

    # A9 b: with --require-footage a missing ffprobe or classifier fails.
    d="$base/probe-tools"; mkdir -p "$d/m" "$d/f"
    gen "$d" ok-prores-001.mov 4 "$SRC" "${SETP[@]}" "${PRORES[@]}" "${TAGS[@]}"
    manifest_for "$d"
    out=$(NOTELE_FFPROBE=/nonexistent/ffprobe bash "$0" --manifest-dir "$d/m" --footage "$d/f" --require-footage 2>&1); rc=$?
    if [ "$rc" -eq 1 ] && grep -qF "ffprobe not found" <<<"$out"; then echo "self-test ok: probe-tools-noffprobe (rc 1: ffprobe not found)"; else echo "self-test FAIL: probe-tools-noffprobe: rc $rc:" >&2; sed 's/^/    /' <<<"$out" >&2; fails=$((fails + 1)); fi
    out=$(NOTELE_TOOLS=/nonexistent/notele-tools bash "$0" --manifest-dir "$d/m" --footage "$d/f" --require-footage 2>&1); rc=$?
    if [ "$rc" -eq 1 ] && grep -qF "the classifier" <<<"$out"; then echo "self-test ok: probe-tools-noclassifier (rc 1: classifier failed)"; else echo "self-test FAIL: probe-tools-noclassifier: rc $rc:" >&2; sed 's/^/    /' <<<"$out" >&2; fails=$((fails + 1)); fi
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
if [ "$require_footage" -eq 1 ] && [ "${#sum_files[@]}" -eq 0 ]; then
  bad "the manifest lists no clips: --require-footage needs a real, complete footage set (a manifest-only PASS is not having the clips)"
fi

present=()
if [ -d "$footage" ]; then
  # Every video extension a camera or recorder writes: the same list at the
  # top level and in subfolders, so no camera file is passed over silently.
  video_ext=( \( -iname '*.mov' -o -iname '*.mxf' -o -iname '*.mp4' -o -iname '*.mkv' -o -iname '*.avi' -o -iname '*.mts' -o -iname '*.m2ts' \) )
  while IFS= read -r p; do present+=("$(basename "$p")"); done < <(
    find "$footage" -maxdepth 1 -type f "${video_ext[@]}" | sort)
  while IFS= read -r p; do
    note "$(basename "$p"): an interrupted record-ndi left this partial file; delete it"
  done < <(find "$footage" -maxdepth 1 -type f -name '*.recording' | sort)
  while IFS= read -r p; do
    note "$(basename "$p"): an interrupted ingest left this partial file; delete it"
  done < <(find "$footage" -maxdepth 1 -type f -name '*.ingesting' | sort)
  # The footage directory is flat (ann/ holds annotations, D-028; never
  # video): a video file deeper down would escape every check above.
  while IFS= read -r p; do
    bad "${p#"$footage"/}: subfolder files are not checked; the footage dir is flat (move the clip up, or out)"
  done < <(find "$footage" -mindepth 2 -type f "${video_ext[@]}" | sort)
  for f in "${present[@]+"${present[@]}"}"; do
    if [[ ! "$f" =~ \.([Mm][Oo][Vv]|[Mm][Xx][Ff]|[Mm][Pp]4)$ ]]; then
      bad "$f: a camera file the footage directory does not hold (.${f##*.}): ingest it (notele-tools ingest <file> --out <camera>-<shot>-<NNN>.mov) and keep the original outside the footage directory; renaming it does not make it usable"
    elif [[ ! "$f" =~ ^[A-Za-z0-9][A-Za-z0-9._-]*\.(mov|mxf|mp4)$ ]]; then
      bad "$f: not a safe generic name: ingest it (notele-tools ingest <file> --out <camera>-<shot>-<NNN>.mov) or rename it to letters, digits, '.', '_', '-' with a lowercase .mov/.mxf/.mp4 extension; renaming does not change the SHA-256 (it hashes bytes, not names), never a venue or person in the name"
    fi
  done
fi

if [ "${#present[@]}" -eq 0 ] && [ "$require_footage" -eq 0 ]; then
  note "no clips in the footage directory ($footage); checked the manifest only"
else
  if [ "$probe" -eq 1 ] && ! have_ffprobe; then
    if [ "$require_footage" -eq 1 ]; then
      bad "ffprobe not found ($ffprobe_bin): the clips were not judged; --require-footage needs ffprobe (bootstrap tier 2)"
    else
      note "ffprobe not found ($ffprobe_bin): format and frame count not checked (bootstrap tier 2)"
    fi
    probe=0
  fi
  if [ "$probe" -eq 1 ] && ! resolve_tools; then
    bad "no classifier: set NOTELE_TOOLS to a notele-tools command or install cargo (the clips must be judged by 'notele-tools ingest check --footage'; --no-probe skips it on purpose)"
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
      nb=$("$ffprobe_bin" -v error -select_streams v:0 -show_entries stream=nb_frames -of csv=p=0 "$footage/$f" 2>/dev/null | head -n 1)
      if [ -z "$nb" ] || [ "$nb" = N/A ]; then
        # MXF and some MP4 writers record no count: decode and count.
        nb=$("$ffprobe_bin" -v error -count_frames -select_streams v:0 -show_entries stream=nb_read_frames -of csv=p=0 "$footage/$f" 2>/dev/null | head -n 1)
        note "$f: frames counted by decoding (the container records no count): $nb"
      fi
      if [ -z "$nb" ] || [ "$nb" = N/A ]; then
        bad "$f: the frame count could not be read (container count absent, decode count failed)"
      elif [ "$nb" != "$want_frames" ]; then
        bad "$f: the file holds $nb frames, MANIFEST.md says $want_frames"
      fi
    fi
  done
  # Format: the one classifier (card M2-13a, D1) in its footage mode, once
  # for every clip that matched its checksum: a clip here must already be in
  # the internal format; a camera file is refused with "run notele-tools
  # ingest on it". Each REFUSE line is a problem; ACCEPT and note lines are
  # passed through.
  if [ "$probe" -eq 1 ] && [ "${#probe_paths[@]}" -gt 0 ]; then
    verdicts=$("${tools_cmd[@]}" ingest check --footage "${probe_paths[@]}" 2>&1)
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
