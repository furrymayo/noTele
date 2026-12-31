#!/usr/bin/env bash
# scripts/hil/bsb-deploy-dryrun.sh: the baseball deployment day's dress
# rehearsal on a synthetic stand-in (card MB-06p; docs/RUNBOOK.md "Baseball
# deployment day"; D-080). It runs the checklist's commands, in its order, on
# clips that are passed through the intake as if they were camera files.
#
# Stage 1 (before the camera is deployed): the stand-in is MB-06a's
# operated-motion render (`synth motion --stand-in`: one clip inside every
# range, one made outside a stated range). It rehearses the checklist's steps
# 1 to 3:
#   1. the recording: each stand-in clip is written as a camera would write
#      it (the first as a camera card's H.264 4:2:0 8-bit MP4 at 30 Mb/s and a
#      90 kHz track timescale, with audio; the second as a recorder's ProRes
#      422 HQ MOV with audio and timecode; any bit rate is valid input,
#      D-051), the card folders are handed off into incoming/ (byte-identical
#      copies), `ingest check` and `ingest` bring them in under generic names,
#      the manifest rows are filled in, and `check-testdata.sh
#      --require-footage` checks a scratch footage directory;
#   2. `eval camera-motion` on each ingested clip, the checklist's command
#      (no calibration, so the ft rows are not measured), and, as developer
#      evidence that the camera path did not change what is measured, the same
#      report on the ingested clip beside the stand-in's truth (recovery);
#   3. the range check (scripts/hil/bsb-range-check.py): the inside clip
#      leaves no range; the outside clip leaves exactly the range it was made
#      outside, the DECISIONS-entry draft is written, and the zone stays off.
# Steps 4 to 6 (calibration, the zone offline, annotation) are stage 2: NOT
# YET BUILT (a later card, once MB-03a, MB-04 and MB-05 land). They are
# printed as such, never simulated.
#
# Every result is labelled "synthetic stand-in": nothing here is evidence
# about the real CF camera.
#
# Usage: scripts/hil/bsb-deploy-dryrun.sh --stage 1 --stand-in <dir>
#                                         [--work <dir>] [--keep-media]
#                                         [--no-truth-check] [--no-fileio]
#                                         [--no-build] [--threads <n>]
#        scripts/hil/bsb-deploy-dryrun.sh --stage 2 --stand-in <dir>
#   --stage 1        the first rehearsal (above); --stage 2 says it is not
#                    built yet and exits 3 (NOT RUN)
#   --stand-in       MB-06a's stand-in, normally "$NOTELE_DATA/synth/opcam-standin"
#   --work           where the rehearsal writes (default
#                    $NOTELE_DATA/rehearsal/bsb-deploy-stage1/<UTC time>; with
#                    NOTELE_DATA unset, the data root the stand-in is in when its
#                    path is <root>/synth/<name>)
#   --keep-media     keep the camera files and ingested clips (about 2.6 GB);
#                    else they are deleted after a PASS (kept after anything
#                    else, for inspection) and the reports and logs stay
#   --no-truth-check skip the recovery report beside the truth (saves about
#                    half the time)
#   --no-fileio      build without GStreamer: `ingest` then says that its
#                    GStreamer decode check did not run. Without this option
#                    a host without GStreamer's development files stops before
#                    anything runs (installing them is a root step)
#   --no-build       use target/release/notele-tools as it is, unchecked.
#                    Without it the script builds it with cargo; when cargo is
#                    not on PATH it reads rustup's ~/.cargo/env, and when there
#                    is still no cargo it uses the binary only if it was built
#                    from this checkout and is newer than every source file
#   --threads        threads for eval camera-motion (default: every core)
#
# Environment: NOTELE_DATA (the data root outside git), CARGO_TARGET_DIR,
# CARGO_HOME (rustup's, default ~/.cargo), BSB_DRYRUN_TOOL_DIRS (where to look
# for ffmpeg, ffprobe and pkg-config when they are not on PATH; default
# Homebrew's /opt/homebrew/bin and /usr/local/bin),
# BSB_DRYRUN_RUSTUP_DIRS (where Homebrew's rustup keeps cargo; default
# /opt/homebrew/opt/rustup/bin /usr/local/opt/rustup/bin).
#
# Before it writes anything big it checks what the host needs: the tools it
# calls (with FFmpeg's libx264 and prores_ks encoders), the stand-in, the
# free space, a usable build. A missing one stops it there with exit 3 and a
# line naming what is missing and how to fix it, never with bash's bare "line
# N: command not found". Nothing here needs root; if a fix does, the line
# says so and who does it.
#
# Takes about 70 minutes on the Mac Studio (eval camera-motion is about 15
# minutes per clip at full raster; four runs with the truth check), and needs
# about 5 GB free in the work directory.
#
# Exit: 0 PASS (every step did what the checklist says, including the
# out-of-range path); 1 FAIL (a step's result is not what the stand-in was
# made to show, or a check failed); 2 usage, build or step error; 3 NOT RUN
# (a tool, the stand-in, the free space or stage 2 is missing).
set -euo pipefail

stage=""
stand_in=""
work=""
keep_media=0
truth_check=1
fileio=1
build=1
threads=""
die_early() { echo "bsb-deploy-dryrun: $2" >&2; exit "$1"; }
while [ $# -gt 0 ]; do
  case "$1" in
    --stage) [ $# -ge 2 ] || die_early 2 "--stage needs 1 or 2"; stage="$2"; shift 2 ;;
    --stand-in) [ $# -ge 2 ] || die_early 2 "--stand-in needs a directory"; stand_in="$2"; shift 2 ;;
    --work) [ $# -ge 2 ] || die_early 2 "--work needs a directory"; work="$2"; shift 2 ;;
    --keep-media) keep_media=1; shift ;;
    --no-truth-check) truth_check=0; shift ;;
    --no-fileio) fileio=0; shift ;;
    --no-build) build=0; shift ;;
    --threads) [ $# -ge 2 ] || die_early 2 "--threads needs a number"; threads="$2"; shift 2 ;;
    -h|--help) awk 'NR > 1 && /^set -euo/ { exit } NR > 1' "$0"; exit 0 ;;
    *) die_early 2 "unknown argument: $1 (see --help)" ;;
  esac
done
case "$stage" in
  1) ;;
  2)
    echo "bsb-deploy-dryrun: stage 2 [synthetic stand-in]: NOT YET BUILT"
    echo "  Stage 2 rehearses the checklist's steps 4 to 6 on MB-03a's SYN-BSB-VENUES stand-in venue"
    echo "  (\$NOTELE_DATA/synth/SYN-BSB/stand-in). It is a later card, opened when these land:"
    echo "    step 4, calibrate the venue from the clips: MB-03a (the stand-in venue) and MB-04 (calibrate venue on planes)"
    echo "    step 5, registration and the zone offline: MB-04r (eval reg) and MB-05 (the zone)"
    echo "    step 6, annotation for REAL-ANN-BSB: MB-06 (annotation with the baseball preset)"
    echo "  Nothing was run. Stage 1 (--stage 1) rehearses steps 1 to 3."
    exit 3 ;;
  "") die_early 2 "--stage 1 or --stage 2 is required (see --help)" ;;
  *) die_early 2 "--stage takes 1 or 2, not '$stage'" ;;
esac
[ -n "$stand_in" ] || die_early 2 "--stand-in <dir> is required (MB-06a's stand-in, normally \"\$NOTELE_DATA/synth/opcam-standin\")"
if [ -n "$threads" ] && { ! [[ "$threads" =~ ^[0-9]+$ ]] || [ "$threads" -lt 1 ]; }; then
  die_early 2 "--threads takes a whole number above 0"
fi

start_dir=$PWD
cd "$(dirname "$0")/../.."
repo=$PWD
repo_phys=$(pwd -P)
lib="$repo/scripts/hil/bsb-deploy-dryrun-lib.py"
rangecheck="$repo/scripts/hil/bsb-range-check.py"
run_id="$(date -u +%Y%m%dT%H%M%SZ)"
t0=$SECONDS
notes=()

# A shell started with `env -i` has no HOME; bash still knows the account's
# home directory (tilde expansion reads it from the password database).
if [ -z "${HOME:-}" ]; then
  HOME=$(cd ~ && pwd)
  export HOME
  notes+=("HOME was not set in this shell; using $HOME")
fi
case "$stand_in" in /*) ;; *) stand_in="$start_dir/$stand_in" ;; esac
if [ ! -d "$stand_in" ]; then
  hint=""
  case "$stand_in" in /synth/*) hint=" (the path starts at /synth: is NOTELE_DATA set in this shell?)" ;; esac
  die_early 3 "NOT RUN: no stand-in directory at $stand_in$hint. MB-06a makes it: cargo run -p notele-tools --release -- synth motion --model cf-operated --stand-in --seed 1 --out \"\$NOTELE_DATA/synth/opcam-standin\" (docs/PLAN.md MB-06a)"
fi
if [ -z "$work" ]; then
  data="${NOTELE_DATA:-}"
  if [ -z "$data" ]; then
    case "$stand_in" in
      */synth/*) data="${stand_in%/synth/*}"
                 notes+=("NOTELE_DATA is not set; using the stand-in's data root $data") ;;
      *) die_early 2 "NOTELE_DATA is not set and the stand-in is not under <data root>/synth/: give --work <dir>" ;;
    esac
  fi
  work="$data/rehearsal/bsb-deploy-stage1/$run_id"
fi
case "$work" in /*) ;; *) work="$start_dir/$work" ;; esac
if [ -d "$work" ] && [ -n "$(ls -A "$work" 2> /dev/null)" ]; then
  die_early 2 "the work directory $work is not empty: give a new one (each rehearsal writes its own)"
fi
mkdir -p "$work/logs" || die_early 3 "NOT RUN: cannot make the work directory $work"
log="$work/rehearsal.log"
: > "$log"

say() { printf '%s\n' "$*" | tee -a "$log"; }
step() { say ""; say "=== $1   [$(date +%H:%M:%S), +$((SECONDS - t0)) s]"; }
die() { say "bsb-deploy-dryrun: $2"; say "bsb-deploy-dryrun: rehearsal log: $log"; exit "$1"; }
# run <name> <command...>: the command's output to the screen (indented), the
# rehearsal log and logs/<name>.log; returns the command's own exit code.
run() {
  local name=$1 f
  shift
  f="$work/logs/$name.log"
  say "  \$ $(printf '%q ' "$@")"
  set +e
  "$@" 2>&1 | tee "$f" | sed 's/^/    /' | tee -a "$log"
  local rc=${PIPESTATUS[0]}
  set -e
  return "$rc"
}

say "bsb-deploy-dryrun: stage 1 [synthetic stand-in], run $run_id, revision $(git rev-parse --short=12 HEAD 2> /dev/null || echo unknown)"
say "  every result below is synthetic (MB-06a's render through simulated camera files), never real-footage evidence"
say "  stand-in: $stand_in"
say "  work directory: $work"
for n in "${notes[@]+"${notes[@]}"}"; do say "  $n"; done

trap 'rc=$?; say "bsb-deploy-dryrun: stopped: \"$BASH_COMMAND\" failed (exit $rc) at line $LINENO of $0"; say "bsb-deploy-dryrun: rehearsal log: $log"' ERR

# --- before anything big is written: what this host needs ------------------
step "Before the rehearsal: tools, stand-in, space, build"
tool_dirs=${BSB_DRYRUN_TOOL_DIRS-/opt/homebrew/bin /usr/local/bin}
# find_tool <name>: on PATH, or in one of the tool directories (added to PATH,
# said so); else returns 1.
find_tool() {
  command -v "$1" > /dev/null 2>&1 && return 0
  local d
  for d in $tool_dirs; do
    if [ -x "$d/$1" ]; then
      PATH="$PATH:$d"
      export PATH
      say "  $1 was not on this shell's PATH; using $d/$1 (a login shell's profile normally adds $d)"
      return 0
    fi
  done
  return 1
}
missing=""
for t in git awk sed df cp ln tee; do
  command -v "$t" > /dev/null 2>&1 || missing="$missing $t"
done
[ -z "$missing" ] || die 3 "NOT RUN: not on PATH:$missing (base system tools; this shell's PATH is $PATH)"
command -v python3 > /dev/null 2>&1 \
  || die 3 "NOT RUN: python3 is not on PATH. macOS: xcode-select --install (no root); Ubuntu: the python3 package (Caleb, root)"
for t in ffmpeg ffprobe; do
  find_tool "$t" || die 3 "NOT RUN: $t is not on PATH or in $tool_dirs. macOS: brew install ffmpeg (no root); Ubuntu: the ffmpeg package (Caleb, root; scripts/bootstrap.sh tier 2)"
done
encoders=$(ffmpeg -hide_banner -encoders 2> /dev/null | awk '{print $2}' || true)
for e in libx264 prores_ks; do
  grep -qx "$e" <<< "$encoders" \
    || die 3 "NOT RUN: this FFmpeg has no $e encoder, which the rehearsal's simulated camera files need (Homebrew's and Ubuntu's ffmpeg have both)"
done
say "  tools: ffmpeg $(ffmpeg -hide_banner -version 2> /dev/null | awk 'NR == 1 {print $3}') (libx264, prores_ks), python3 $(python3 -c 'import sys; print("%d.%d" % sys.version_info[:2])')"

standin_rc=0
standin_out=$(python3 "$lib" standin "$stand_in" 2>&1) || standin_rc=$?
if [ "$standin_rc" -ne 0 ]; then
  hint=""
  case "$stand_in" in /synth/*) hint=" (the path starts at /synth: is NOTELE_DATA set in this shell?)" ;; esac
  die "$([ "$standin_rc" -eq 3 ] && echo 3 || echo 2)" "$standin_out$hint"
fi
clips=() intended=()
while IFS=$'\t' read -r p io _frames; do
  clips+=("$p")
  intended+=("$io")
done <<< "$standin_out"
say "  stand-in: ${#clips[@]} clips: $(for i in "${!clips[@]}"; do printf '%s (%s) ' "${clips[$i]}" "$([ "${intended[$i]}" = - ] && echo "inside every range" || echo "made outside ${intended[$i]}")"; done)"

need_kb=$((5 * 1024 * 1024))
avail_kb=$(df -Pk "$work" | awk 'NR == 2 {print $4}')
if ! [[ "$avail_kb" =~ ^[0-9]+$ ]] || [ "$avail_kb" -lt "$need_kb" ]; then
  die 3 "NOT RUN: the rehearsal needs about 5 GiB free in $work, there is $((${avail_kb:-0} / 1024 / 1024)) GiB: free space there or give --work on another disk"
fi
say "  free space in the work directory: $((avail_kb / 1024 / 1024)) GiB (needs about 5)"

target="${CARGO_TARGET_DIR:-$repo/target}"
bin="$target/release/notele-tools"
features=()
if [ "$fileio" -eq 1 ]; then
  features=(--features fileio)
fi
# binary_stale: nothing when the release notele-tools exists, was built from
# this checkout (cargo's dep-info file beside it names its sources) and is
# newer than every file a build reads; else the first reason not.
binary_stale() {
  if [ ! -x "$bin" ]; then echo "$bin is missing"; return 0; fi
  if ! grep -q -F "$repo_phys/crates/" "$bin.d" 2> /dev/null; then
    echo "notele-tools was not built from this checkout ($bin.d does not name it)"; return 0
  fi
  local n
  n=$(find Cargo.toml Cargo.lock rust-toolchain.toml crates data -newer "$bin" -type f -print 2> /dev/null | head -n 1 || true)
  if [ -n "$n" ]; then echo "$n is newer than notele-tools"; fi
}
if [ "$build" -eq 1 ]; then
  cargo_env="${CARGO_HOME:-$HOME/.cargo}/env"
  if ! command -v cargo > /dev/null 2>&1 && [ -r "$cargo_env" ]; then
    # shellcheck disable=SC1090  # rustup's env file, at a run-time path
    . "$cargo_env"
    if command -v cargo > /dev/null 2>&1; then
      say "  cargo was not on this shell's PATH; using rustup's (read $cargo_env; docs/RUNBOOK.md §2.6 puts it on every login's PATH)"
    fi
  fi
  if ! command -v cargo > /dev/null 2>&1; then
    # Homebrew's rustup (macOS) keeps cargo outside Homebrew's bin directory.
    for d in ${BSB_DRYRUN_RUSTUP_DIRS-/opt/homebrew/opt/rustup/bin /usr/local/opt/rustup/bin}; do
      if [ -x "$d/cargo" ]; then
        PATH="$d:$PATH"
        export PATH
        say "  cargo was not on this shell's PATH; using Homebrew's rustup ($d/cargo; a login shell's profile normally adds it)"
        break
      fi
    done
  fi
  if ! command -v cargo > /dev/null 2>&1; then
    why=$(binary_stale)
    if [ -n "$why" ]; then
      if [ -r "$cargo_env" ]; then
        fix="reading $cargo_env did not provide it; reinstall rustup (docs/RUNBOOK.md §2.6)"
      else
        fix="rustup is not installed for this account ($cargo_env missing). Install it, no root (docs/RUNBOOK.md §2.6): curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y --default-toolchain none"
      fi
      die 3 "NOT RUN: cargo is not on PATH: $fix. The release notele-tools cannot be used without a build: $why. (--no-build runs whatever is in $bin as it is, unchecked.)"
    fi
    build=0
    say "  cargo is not on PATH; the release notele-tools was built from this checkout and is newer than every source file, so it is used as built"
  fi
fi
if [ "$build" -eq 1 ] && [ "$fileio" -eq 1 ]; then
  find_tool pkg-config \
    || die 3 "NOT RUN: pkg-config is not on PATH or in $tool_dirs; the fileio build needs it to find GStreamer. macOS: brew install pkg-config gstreamer (no root); Ubuntu: scripts/bootstrap.sh tier 2 (Caleb, root). --no-fileio rehearses ingest without its GStreamer decode check"
  pkg-config --exists gstreamer-1.0 gstreamer-app-1.0 gstreamer-video-1.0 \
    || die 3 "NOT RUN: GStreamer's development files are not found (pkg-config gstreamer-1.0, gstreamer-app-1.0, gstreamer-video-1.0). macOS: brew install gstreamer (no root); Ubuntu: scripts/bootstrap.sh tier 2 (Caleb, root). --no-fileio rehearses ingest without its GStreamer decode check"
fi
if [ "$build" -eq 1 ]; then
  say "  building the release notele-tools${features[*]+ (${features[*]})} (seconds when up to date; several minutes the first time)"
  cargo build -q --release -p notele-tools "${features[@]+"${features[@]}"}" \
    || die 2 "the release build failed (cargo's message is above); --no-build runs the binary already in $bin as it is"
fi
[ -x "$bin" ] || die 2 "missing $bin (run without --no-build)"
if [ "$fileio" -eq 0 ]; then
  say "  --no-fileio: ingest's GStreamer decode check does not run (ingest says so); the FFmpeg checks still do"
fi
export NOTELE_TOOLS="$bin"

# --- the camera's files: the stand-in as a camera and a recorder write it ---
cam="$work/camera"
inc="$work/incoming"
real="$work/real"
man="$work/manifest"
mkdir -p "$cam" "$inc" "$real" "$man"
tags=(-color_range tv -colorspace bt709 -color_primaries bt709 -color_trc bt709)
camfiles=() names=()
cleanup_media() {
  rm -rf "$cam" "$inc"
  rm -f "$real"/*.mov "$work"/truth/*/clip.mov
}
passed=0
finish() {
  local rc=$?
  trap - EXIT INT TERM
  [ "$passed" -eq 1 ] || [ "$rc" -ne 0 ] || rc=1
  if [ "$keep_media" -eq 0 ] && [ "$passed" -eq 1 ]; then
    cleanup_media
    say "  media deleted (camera files, hand-off copies, ingested clips); reports and logs kept in $work"
  elif [ -d "$cam" ]; then
    say "  media kept for inspection in $work ($(du -sh "$work" 2> /dev/null | awk '{print $1}')); rm -rf \"$cam\" \"$inc\"; rm -f \"$real\"/*.mov \"$work\"/truth/*/clip.mov when done"
  fi
  exit "$rc"
}
trap finish EXIT
# A stop (Ctrl-C, kill) is never a PASS: the media is kept and the exit says so.
trap 'say "bsb-deploy-dryrun: stopped by a signal; rehearsal log: $log"; exit 130' INT
trap 'say "bsb-deploy-dryrun: stopped by a signal; rehearsal log: $log"; exit 143' TERM

step "Step 1 of 6: Record the first clips: the recording's hand-off, ingest, check-testdata"
say "  [synthetic stand-in] the camera is simulated: each stand-in clip is written as a camera file (any bit rate is valid input, D-051)"
for i in "${!clips[@]}"; do
  n=$((i + 1))
  src="$stand_in/${clips[$i]}/clip.mov"
  names+=("cam1-cfpitch-$(printf '%03d' "$n").mov")
  if [ $((i % 2)) -eq 0 ]; then
    d="$cam/card$n/PRIVATE/M4ROOT/CLIP"
    f="$d/C$(printf '%04d' "$n").MP4"
    what="a camera card's H.264 4:2:0 8-bit MP4, 30 Mb/s, 90 kHz track timescale, AAC audio"
    mkdir -p "$d"
    run "camera-$n" ffmpeg -nostdin -v error -i "$src" -f lavfi -i "anullsrc=r=48000:cl=stereo" \
      -map 0:v:0 -map 1:a:0 -shortest -c:v libx264 -pix_fmt yuv420p -profile:v high -preset medium \
      -b:v 30M -maxrate 30M -bufsize 30M -g 30 -bf 2 "${tags[@]}" -c:a aac -b:a 128k \
      -video_track_timescale 90000 -movflags +faststart "$f" \
      || die 2 "ffmpeg could not write the simulated camera file $f"
  else
    d="$cam/recorder$n"
    f="$d/Clip $(printf '%03d' "$n").mov"
    what="a recorder's ProRes 422 HQ MOV, PCM audio, timecode 13:10:00;00"
    mkdir -p "$d"
    run "camera-$n" ffmpeg -nostdin -v error -i "$src" -f lavfi -i "anullsrc=r=48000:cl=stereo" \
      -map 0:v:0 -map 1:a:0 -shortest -c:v prores_ks -profile:v 3 -vendor apl0 -pix_fmt yuv422p10le \
      "${tags[@]}" -c:a pcm_s24le -timecode "13:10:00;00" "$f" \
      || die 2 "ffmpeg could not write the simulated camera file $f"
  fi
  camfiles+=("$f")
  say "  ${clips[$i]} -> ${f#"$cam"/} ($what; $(du -h "$f" | awk '{print $1}'))"
done

say ""
say "  The hand-off: the camera folders are copied as they are into incoming/ (the originals stay with the operator)"
copied=0
for d in "$cam"/*; do
  if cp -cR "$d" "$inc/" 2> /dev/null; then copied=1; else cp -R "$d" "$inc/"; fi
done
[ "$copied" -eq 1 ] && say "  (APFS clones: cp -c, no extra space)"
run handoff python3 "$lib" handoff "$cam" "$inc" || die 1 "FAIL: the hand-off copies are not the camera's files"
incfiles=()
for f in "${camfiles[@]}"; do incfiles+=("$inc/${f#"$cam"/}"); done

say ""
rc=0
run ingest-check "$bin" ingest check "${incfiles[@]}" || rc=$?
[ "$rc" -eq 0 ] || die 1 "FAIL: ingest check refused a simulated camera file (exit $rc; its line above names the setting)"
accepted=$(grep -c ': ACCEPT: ' "$work/logs/ingest-check.log" || true)
[ "$accepted" -eq "${#incfiles[@]}" ] || die 1 "FAIL: ingest check accepted $accepted of ${#incfiles[@]} files"

for i in "${!incfiles[@]}"; do
  say ""
  rc=0
  run "ingest-$((i + 1))" "$bin" ingest "${incfiles[$i]}" --out "$real/${names[$i]}" || rc=$?
  [ "$rc" -eq 0 ] || die 1 "FAIL: ingest of ${incfiles[$i]} failed (exit $rc)"
  run "sidecar-$((i + 1))" python3 "$lib" sidecar "$real/${names[$i]}" "${camfiles[$i]}" \
    || die 1 "FAIL: the ingest's record does not name the camera file"
done
if grep -q "GStreamer decode was NOT checked" "$work"/logs/ingest-*.log; then
  gst_checked=false
else
  gst_checked=true
fi

say ""
margs=()
for i in "${!clips[@]}"; do
  io="${intended[$i]}"
  shot="SYNTHETIC STAND-IN, not real footage: MB-06a render ${clips[$i]} through a simulated camera file; CF pitch camera, operated, three batters, reframes, returns, corrections, shake and shimmer$([ "$io" = - ] && echo ", inside every range" || echo ", made outside the $io range")"
  margs+=("$work/logs/ingest-$((i + 1)).log" "$shot")
done
run manifest python3 "$lib" manifest "$man" "${margs[@]}" || die 2 "could not write the scratch manifest"
say ""
rc=0
run check-testdata bash "$repo/scripts/check-testdata.sh" --footage "$real" --manifest-dir "$man" --require-footage || rc=$?
if [ "$rc" -eq 0 ] && ! grep -q "check-testdata: PASS" "$work/logs/check-testdata.log"; then rc=1; fi
[ "$rc" -eq 0 ] || die 1 "FAIL: check-testdata.sh --require-footage on the scratch footage directory (exit $rc)"

step "Step 2 of 6: Measure how the CF camera moves: eval camera-motion"
tflag=()
[ -n "$threads" ] && tflag=(--threads "$threads")
for i in "${!names[@]}"; do
  stem="${names[$i]%.mov}"
  say ""
  say "  ${names[$i]} [synthetic stand-in], the checklist's command (on deployment day the label is real):"
  rc=0
  run "eval-$stem" "$bin" eval camera-motion "$real/${names[$i]}" --label synthetic --out "$work/motion/$stem" \
    "${tflag[@]+"${tflag[@]}"}" || rc=$?
  [ "$rc" -eq 0 ] || die 2 "eval camera-motion on ${names[$i]} failed (exit $rc)"
done
recovery="not run (--no-truth-check)"
truth_findings=0
if [ "$truth_check" -eq 1 ]; then
  say ""
  say "  Developer evidence, not a checklist step: the same report on each ingested clip beside the stand-in's"
  say "  truth (clip.json, truth.jsonl). It must give every range verdict the stand-in clip's own report gives,"
  say "  and recover every statistic the range check judges; per-frame accuracy is reported (D-080 g)"
  for i in "${!names[@]}"; do
    stem="${names[$i]%.mov}"
    td="$work/truth/$stem"
    mkdir -p "$td"
    ln -sf "$stand_in/${clips[$i]}/clip.json" "$td/clip.json"
    ln -sf "$stand_in/${clips[$i]}/truth.jsonl" "$td/truth.jsonl"
    ln -sf "$real/${names[$i]}" "$td/clip.mov"
    rc=0
    run "truth-$stem" "$bin" eval camera-motion "$td" "${tflag[@]+"${tflag[@]}"}" || rc=$?
    case "$rc" in
      0|1) ;;
      *) die 2 "eval camera-motion on $td failed (exit $rc)" ;;
    esac
    direct="$stand_in/${clips[$i]}/camera-motion.json"
    if [ ! -f "$direct" ]; then
      say "  the stand-in clip ${clips[$i]} has no report of its own; measuring it (once more the same time)"
      direct_dir="$work/direct/${clips[$i]}"
      mkdir -p "$direct_dir"
      ln -sf "$stand_in/${clips[$i]}/clip.json" "$direct_dir/clip.json"
      ln -sf "$stand_in/${clips[$i]}/truth.jsonl" "$direct_dir/truth.jsonl"
      ln -sf "$stand_in/${clips[$i]}/clip.mov" "$direct_dir/clip.mov"
      rc=0
      run "direct-${clips[$i]}" "$bin" eval camera-motion "$direct_dir" "${tflag[@]+"${tflag[@]}"}" || rc=$?
      [ "$rc" -le 1 ] || die 2 "eval camera-motion on $direct_dir failed (exit $rc)"
      direct="$direct_dir/camera-motion.json"
    fi
    run "truthcheck-$stem" python3 "$lib" truthcheck "$td/camera-motion.json" "$direct" "$td/truth-check.json" \
      || die 1 "FAIL: through the camera file and ingest, ${names[$i]} is not measured as the stand-in clip itself is (lines above)"
    if grep -q "truth check FINDING" "$work/logs/truthcheck-$stem.log"; then
      truth_findings=$((truth_findings + $(grep -c "truth check FINDING" "$work/logs/truthcheck-$stem.log")))
    fi
  done
  recovery="every range verdict and statistic as on the stand-in itself; $truth_findings per-frame finding(s)"
fi

step "Step 3 of 6: The range check, and the out-of-range path"
reports=()
emap=()
for i in "${!names[@]}"; do
  reports+=("$work/motion/${names[$i]%.mov}")
  emap+=("${names[$i]}=${intended[$i]}")
done
say ""
say "  Every clip together, as on deployment day:"
rc=0
run range-check python3 "$rangecheck" --stand-in --tools "$bin" --out "$work/decision" "${reports[@]}" || rc=$?
case "$rc" in 0|1) ;; *) die 2 "bsb-range-check.py failed (exit $rc)" ;; esac
range_rc=$rc
run expect python3 "$lib" expect "$work/decision/range-check.json" "${emap[@]}" \
  || die 1 "FAIL: the range check did not leave exactly the ranges the stand-in was made to leave"
any_out=0
for io in "${intended[@]}"; do [ "$io" = - ] || any_out=1; done
if [ "$any_out" -eq 1 ] && [ "$range_rc" -ne 1 ]; then
  die 1 "FAIL: a clip made outside a range, and the range check exited $range_rc (want 1)"
fi
for i in "${!names[@]}"; do
  [ "${intended[$i]}" = - ] || continue
  say ""
  say "  The inside clip alone (the path where no range is left):"
  rc=0
  run "range-check-${names[$i]%.mov}" python3 "$rangecheck" --stand-in --out "$work/decision-${names[$i]%.mov}" \
    "$work/motion/${names[$i]%.mov}" || rc=$?
  [ "$rc" -eq 0 ] || die 1 "FAIL: the inside clip alone left a range (exit $rc)"
  run "expect-${names[$i]%.mov}" python3 "$lib" expect "$work/decision-${names[$i]%.mov}/range-check.json" "${names[$i]}=-" \
    || die 1 "FAIL: the inside clip's range check"
done
if [ "$truth_check" -eq 1 ]; then
  say ""
  say "  With the ft rows measured (the truth's scale stands in for step 4's calibration; developer evidence):"
  treps=()
  tmap=()
  for i in "${!names[@]}"; do
    treps+=("$work/truth/${names[$i]%.mov}")
    tmap+=("${names[$i]%.mov}/clip.mov=${intended[$i]}")
  done
  rc=0
  run range-check-truth python3 "$rangecheck" --stand-in --out "$work/decision-truth" "${treps[@]}" || rc=$?
  case "$rc" in 0|1) ;; *) die 2 "bsb-range-check.py on the truth reports failed (exit $rc)" ;; esac
  run expect-truth python3 "$lib" expect "$work/decision-truth/range-check.json" "${tmap[@]}" \
    || die 1 "FAIL: with the ft rows measured, the range check left other ranges than the stand-in was made to leave"
fi
if [ -f "$work/decision/decisions-draft.md" ]; then
  say ""
  say "  The DECISIONS-entry draft ($work/decision/decisions-draft.md):"
  sed 's/^/    | /' "$work/decision/decisions-draft.md" | tee -a "$log"
fi
say ""
say "  zone: OFF ($work/decision/zone.json)"

step "Steps 4 to 6 of 6: NOT YET BUILT (stage 2, a later card)"
say "  4. Calibrate the venue from the same clips: NOT YET BUILT (MB-03a's SYN-BSB-VENUES stand-in, MB-04's calibrate venue on planes)"
say "  5. Registration and the zone, offline: NOT YET BUILT (MB-04r eval reg, MB-05 the zone)"
say "  6. Annotate for REAL-ANN-BSB: NOT YET BUILT (MB-06)"
say "  Nothing was run for these steps; stage 2 rehearses them (--stage 2 says so)."

step "Rehearsal summary [synthetic stand-in]"
left=$(python3 -c 'import json, sys; print(",".join(json.load(open(sys.argv[1]))["ranges_left"]) or "-")' "$work/decision/range-check.json")
python3 "$lib" summary "$work/summary.json" \
  "label=synthetic stand-in" "stage=1" "run=$run_id" \
  "revision=$(git rev-parse --short=12 HEAD 2> /dev/null || echo unknown)" \
  "stand_in=$stand_in" "work=$work" "clips=$(printf '%s\n' "${names[@]}" | python3 -c 'import json, sys; print(json.dumps(sys.stdin.read().split()))')" \
  "ingest_gstreamer_decode_checked=$gst_checked" "check_testdata=PASS" \
  "range_check_exit=$range_rc" "ranges_left=$left" "zone=off" \
  "draft=$([ -f "$work/decision/decisions-draft.md" ] && echo "$work/decision/decisions-draft.md" || echo -)" \
  "truth_check=$recovery" "truth_findings=$truth_findings" "steps_4_to_6=NOT YET BUILT (stage 2)" "seconds=$((SECONDS - t0))" "result=PASS"
say "  steps 1 to 3 rehearsed: hand-off, ingest check, ingest (GStreamer decode checked: $gst_checked), check-testdata PASS,"
say "  eval camera-motion on every clip; beside the truth: $recovery"
if [ "$truth_findings" -gt 0 ]; then
  say "  FINDING (not a FAIL, D-080 g): per-frame registration accuracy through the camera file:"
  grep -h "truth check FINDING" "$work"/logs/truthcheck-*.log | sed 's/^ *truth check FINDING: /    /' | tee -a "$log"
fi
say "  range check: ranges left: $left (as the stand-in was made); DECISIONS-entry draft: $([ -f "$work/decision/decisions-draft.md" ] && echo written || echo "not needed"); zone: OFF"
say "  steps 4 to 6: NOT YET BUILT (stage 2)"
passed=1
say "bsb-deploy-dryrun: stage 1 [synthetic stand-in]: PASS in $((SECONDS - t0)) s; rehearsal log: $log"
