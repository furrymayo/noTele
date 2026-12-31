#!/usr/bin/env bash
# scripts/ci-local.sh: the CI gate, runnable on any Linux host without GitHub
# Actions. .github/workflows/ci.yml calls this same script, so a pass here is
# the same gate as a green CI run (on Linux, with the software rasterizer).
#
# Steps, in order:
#   1. repository hygiene         (scripts/check-hygiene.sh; T-HYGIENE) and
#      the real-footage manifest  (scripts/check-testdata.sh, M2-01)
#   2. GPU: select Mesa lavapipe  (software Vulkan, CPU only), never a real GPU
#   3. cargo fmt --all --check
#   4. cargo clippy --workspace --all-targets --locked -- -D warnings
#   5. cargo test --workspace --locked, then the GPU tests
#      (cargo test -p notele-render --features process -- --include-ignored: the GPU
#      tests and the process feature's plain tests, which the workspace run
#      without notele-tools never builds) and, when the FFmpeg CLI
#      is installed, the synth end-to-end T-FILEIO test (NOT RUN otherwise;
#      CI installs it and passes --require-ffmpeg, D-025); with GStreamer,
#      clippy and the tests of the file backend (--features file, M2-06)
#      and of the NDI input and record-ndi (--features ndi, M2-01; no NDI
#      runtime on CI, so the "NDI unavailable" path is what runs there),
#      the NDI live input's real-time tests alone, serially (D-070)
#   6. workspace gates, each writing a JSON report (docs/SPEC.md §16, docs/ACCEPTANCE.md §1):
#      lint-crates (T-CRATES), lint-types (T-CONV static), lint-sport
#      (T-ONE-ENGINE static), lint-licences (T-LICENCE), conv (T-CONV maths),
#      render-check --arcs (T-CONV GPU part, T-CONV.gpu-arcs, T-SYNLINE.analytic), the reduced
#      SYN-P1 set (synth suite --set ci, synth verify, one clip regenerated)
#      and T-SYNLINE on it (eval synline), T-MATTE, T-PASS (composite), the reduced
#      SYN-BB court set (M2-14: synth suite SYN-BB --set ci, verify, T-SYNLINE court,
#      eval logo --suite), T-LOGO
#      (testimage + eval logo, M2-12), T-PLANE (eval plane --reduced,
#      MB-01), the notele-ipc stress
#      tests (T-IPC, M4-01), the T-HYGIENE report
#   7. report verify: every registered in-CI test wrote a valid, non-failing
#      report for this run (T-REPORT); on GitHub Actions also --strict, so a
#      `not-run` report fails too.
#
# Parts (D-048): by default (--part all) one run does every step above, in
# order. CI runs the same steps as three parallel jobs, one part each, so no
# job carries the whole gate against its timeout; together the parts run
# every step and every test of --part all, nothing more and nothing less:
#   --part unit         steps 3 and 4, step 5 without the notele-tools unit
#                       tests (cargo test --workspace --exclude notele-tools),
#                       and the rest of step 5 (GPU tests, synth end-to-end,
#                       file backend, NDI, video core features)
#   --part tools-tests  step 5's notele-tools unit tests (cargo test -p
#                       notele-tools), the longest single test binary
#   --part gates        steps 6 and 7 (every report is written and verified
#                       inside this part)
# Steps 1 and 2 (hygiene, lavapipe) run in every part. Excluding notele-tools
# from the workspace run builds the same artifacts, features included, and
# lists the same tests as the two runs together (checked for D-048).
#
# Usage: scripts/ci-local.sh [--part all|unit|tools-tests|gates]
#                            [--require-swrast] [--require-ffmpeg] [--require-gstreamer]
#   --require-swrast  fail if the lavapipe Vulkan driver is not installed
#                     (CI passes this; on a dev box it is a warning).
#   --require-ffmpeg  fail if ffprobe/ffmpeg are not installed, so T-FILEIO
#                     cannot fall back to NOT RUN (CI passes this, D-025; on
#                     a dev box a missing FFmpeg CLI prints NOT RUN).
#   --require-gstreamer  fail if GStreamer (development files, the file
#                     backend's plugins) is not installed, so the file
#                     backend and T-FILEIO cannot fall back to NOT RUN (CI
#                     passes this, D-026; on a dev box T-FILEIO is reported
#                     not-run).
#
# Build cache: the script leaves CARGO_TARGET_DIR alone (AGENTS.md, "Host
# builds"; D-023). Unset, cargo builds into ./target, and on the shared Mac the
# agents' cargo shim shares the dependency build per repo. Export it yourself
# only for deliberate isolation.
# Reports: NOTELE_REPORTS, else $NOTELE_DATA/reports, else
# ${CARGO_TARGET_DIR:-target}/notele-reports (git-ignored). One run id, NOTELE_RUN
# (default <UTC>-<commit>), covers every report of the run. Evidence class:
# NOTELE_EVIDENCE, else ci on GitHub Actions and developer elsewhere. The
# process checks need CI evidence, so a developer run reports them `not-run`
# with their values recorded, and still fails on any failing value.
# Needs: git, a rustup-managed cargo on PATH (rust-toolchain.toml pins the
# toolchain), and on Linux the packages from scripts/bootstrap.sh --list.
set -euo pipefail

require_swrast=0
require_ffmpeg=0
require_gstreamer=0
part=all
while [ "$#" -gt 0 ]; do
  case "$1" in
    --require-swrast) require_swrast=1 ;;
    --require-ffmpeg) require_ffmpeg=1 ;;
    --require-gstreamer) require_gstreamer=1 ;;
    --part) [ "$#" -ge 2 ] || { echo "ci-local: --part needs a value" >&2; exit 64; }
      part=$2; shift ;;
    --part=*) part=${1#--part=} ;;
    -h|--help) sed -n '2,73p' "$0"; exit 0 ;;
    *) echo "ci-local: unknown argument: $1" >&2; exit 64 ;;
  esac
  shift
done
case "$part" in
  all|unit|tools-tests|gates) ;;
  *) echo "ci-local: unknown part: $part (all, unit, tools-tests or gates)" >&2; exit 64 ;;
esac
# want <part>...: true when this run includes one of the named parts.
want() {
  [ "$part" = all ] && return 0
  local p
  for p in "$@"; do [ "$p" = "$part" ] && return 0; done
  return 1
}

# Wall time of the run, and on GitHub Actions a warning annotation when it
# passes NOTELE_CI_WARN_S (default 1200 s; the workflow sets each part's
# slowest measured duration, D-048), so creep shows before a job is
# cancelled.
ci_t0=$(date +%s)
ci_elapsed() {
  local s=$(( $(date +%s) - ci_t0 ))
  echo "ci-local: part $part: ${s} s wall"
  if [ "${GITHUB_ACTIONS:-}" = "true" ] && [ "$s" -gt "${NOTELE_CI_WARN_S:-1200}" ]; then
    echo "::warning title=CI headroom (D-048)::ci-local part $part took ${s} s, over its ${NOTELE_CI_WARN_S:-1200} s warning line (the slowest measured; the job timeout is about 1.5 times that)"
  fi
}
trap ci_elapsed EXIT

cd "$(dirname "$0")/.."
export CARGO_TERM_COLOR="${CARGO_TERM_COLOR:-always}"

if [ -z "${NOTELE_REPORTS:-}" ]; then
  if [ -n "${NOTELE_DATA:-}" ]; then
    NOTELE_REPORTS="$NOTELE_DATA/reports"
  else
    NOTELE_REPORTS="${CARGO_TARGET_DIR:-$PWD/target}/notele-reports"
  fi
fi
: "${NOTELE_RUN:=$(date -u +%Y%m%dT%H%M%SZ)-$(git rev-parse --short=12 HEAD)}"
export NOTELE_REPORTS NOTELE_RUN

step() { printf '\n==> %s\n' "$*"; }

step "host"
echo "os: $(uname -srm)"
echo "CARGO_TARGET_DIR=${CARGO_TARGET_DIR:-(unset: ./target)}"
echo "NOTELE_RUN=$NOTELE_RUN"
echo "part: $part"

step "1/7 repository hygiene"
hygiene_rc=0
bash scripts/check-hygiene.sh || hygiene_rc=$?
if [ "$hygiene_rc" -ne 0 ]; then
  # Stop here: nothing is worth building on a tree that breaks AGENTS.md rule 9.
  echo "ci-local: FAIL (hygiene, exit $hygiene_rc)" >&2
  exit 1
fi
# The real-footage manifest and checksum list (card M2-01, D-029): its format
# here, its own pass/fail fixtures, and the clips only where a footage
# directory holds some (never on CI).
echo "--- real-footage manifest (scripts/check-testdata.sh)"
# --no-probe here: the fixtures that need the built classifier
# (`notele-tools ingest check`, M2-13a) run in step 6, once the tools exist.
bash scripts/check-testdata.sh --self-test --no-probe >/dev/null || hygiene_rc=1
bash scripts/check-testdata.sh || hygiene_rc=1
if [ "$hygiene_rc" -ne 0 ]; then
  echo "ci-local: FAIL (scripts/check-testdata.sh)" >&2
  exit 1
fi

step "2/7 software rasterizer (Mesa lavapipe)"
if [ "$(uname -s)" = "Linux" ]; then
  icd=""
  for d in /usr/share/vulkan/icd.d /etc/vulkan/icd.d /usr/local/share/vulkan/icd.d; do
    for f in "$d"/lvp_icd*.json; do
      [ -e "$f" ] && { icd=$f; break 2; }
    done
  done
  if [ -n "$icd" ]; then
    # Only lavapipe is visible to Vulkan, so a host GPU cannot make CI pass.
    export VK_DRIVER_FILES="$icd" VK_ICD_FILENAMES="$icd"
    export LIBGL_ALWAYS_SOFTWARE=1
    echo "lavapipe ICD: $icd"
    if command -v vulkaninfo >/dev/null 2>&1; then
      vulkaninfo --summary 2>/dev/null | grep -E 'deviceName|driverName|driverInfo' || true
    fi
  elif [ "$require_swrast" -eq 1 ]; then
    echo "ci-local: lavapipe ICD not found; install the software rasterizer (scripts/bootstrap.sh --list)" >&2
    exit 1
  else
    echo "WARNING: lavapipe not installed; the GPU tests use the host GPU." >&2
    echo "WARNING: this run is NOT equivalent to CI." >&2
  fi
else
  echo "WARNING: $(uname -s) is not Linux; no software rasterizer. This run is NOT equivalent to CI." >&2
fi

step "toolchain (pinned by rust-toolchain.toml)"
rustc --version
cargo --version

# The file backend's tools (GStreamer and the FFmpeg CLI): step 5 runs its
# tests and step 6 T-FILEIO when they are installed.
fileio=0
if pkg-config --exists gstreamer-1.0 gstreamer-app-1.0 gstreamer-video-1.0 2>/dev/null \
  && command -v gst-inspect-1.0 >/dev/null 2>&1 \
  && command -v ffprobe >/dev/null 2>&1 && command -v ffmpeg >/dev/null 2>&1; then
  fileio=1
fi
# Step 5 enforces --require-ffmpeg and --require-gstreamer where it needs the
# tools; the gates part skips step 5 and needs the same tools in step 6
# (T-FILEIO inside `synth suite`, eval fileio), so it checks them here.
if [ "$part" = gates ]; then
  if [ "$require_ffmpeg" -eq 1 ] && ! { command -v ffprobe >/dev/null 2>&1 && command -v ffmpeg >/dev/null 2>&1; }; then
    echo "ci-local: ffprobe/ffmpeg not found; --require-ffmpeg needs the FFmpeg CLI (scripts/bootstrap.sh --print --ci, D-025)" >&2
    exit 1
  fi
  if [ "$require_gstreamer" -eq 1 ] && [ "$fileio" -eq 0 ]; then
    echo "ci-local: GStreamer or the FFmpeg CLI not found; --require-gstreamer needs both (scripts/bootstrap.sh --print --ci, D-026)" >&2
    exit 1
  fi
fi

if want unit; then # --- part unit: steps 3 and 4 ---
step "3/7 cargo fmt --all --check"
cargo fmt --all --check

step "4/7 cargo clippy --workspace --all-targets --locked -- -D warnings"
cargo clippy --workspace --all-targets --locked -- -D warnings
fi # --- end of part unit: steps 3 and 4 ---

if want unit tools-tests; then # --- parts unit and tools-tests: step 5 ---
case "$part" in
  all)
    step "5/7 cargo test --workspace --locked"
    cargo test --workspace --locked ;;
  unit)
    step "5/7 cargo test --workspace --exclude notele-tools --locked (notele-tools: part tools-tests)"
    cargo test --workspace --exclude notele-tools --locked ;;
  tools-tests)
    step "5/7 cargo test -p notele-tools --locked (the rest of step 5: part unit)"
    cargo test -p notele-tools --locked ;;
esac
fi # --- end of parts unit and tools-tests: step 5 ---

if want unit; then # --- part unit: the rest of step 5 ---
# The operator dry run's checks before it starts anything (card t_6b752483):
# no tool, cargo or NDI runtime missing ends in bash's bare "line N".
bash scripts/hil/first-use-dryrun-selftest.sh
# The static part of T-CRASH (card M4-05, D-068 f, g): the shipped systemd
# units against the SPEC §3.3 rules (systemd-analyze verify where the host
# has it), then the lint's and the installer's own selftest.
bash scripts/check-units.sh
bash scripts/check-units-selftest.sh
# The T-CRASH report's own selftest (review r3: missing evidence is never a
# pass, the run's manifest is required, the frozen supervisor's outage rule).
python3 scripts/crash-test-report-selftest.py
# The input trace's report on synthetic traces with known stalls (D-069 e).
python3 scripts/input-trace-report-selftest.py
# crash-test --input ndi's sender validity and signal counts (review B2).
python3 scripts/crash-test-ndi-selftest.py
# The crash rig's eviction sidecar against a mock /proc (review r5 R9; on
# Linux also the real /proc reader and the exit with its parent).
python3 scripts/crash-test-sys-selftest.py
# The Companion panel (D-079): the committed export is current, key 8 reads
# TAKE's refusals in take()'s own order, every key state has a style, no token.
python3 scripts/companion-panel-selftest.py
# The crash test's cycled loop (D-071 b) against FFmpeg's own -stream_loop;
# NOT RUN without the FFmpeg CLI, except under --require-ffmpeg (CI, D-025).
if [ "$require_ffmpeg" -eq 1 ]; then
  python3 scripts/mov-cycle-selftest.py --require-ffmpeg
else
  python3 scripts/mov-cycle-selftest.py
fi
# Its per-prefix lock and owned loop directory (review r1 B3): two runs of
# one prefix at once, a killed run, directories the harness did not make.
# Needs flock(1): its lock legs are NOT RUN off Linux, and fail on Linux
# without it.
python3 scripts/crash-test-loopdir-selftest.py
# D-075's RT fault report, sampler, probe and qualification runner on synthetic runs.
python3 scripts/hil/rt-fault-report-selftest.py
# The baseball deployment-day rehearsal (MB-06p, D-080): its range check and
# DECISIONS-entry draft on hand-made reports, its stand-in, hand-off and
# manifest helpers, and its checks before anything big is written, in clean
# shells.
python3 scripts/hil/bsb-deploy-dryrun-selftest.py
# GPU tests (notele-render) need an adapter: lavapipe on Linux/CI, the host
# GPU on a developer Mac. They are #[ignore]d in a plain `cargo test`.
# --include-ignored: the process feature's plain tests (degraded state,
# thresholds, records) run nowhere else, because part unit excludes
# notele-tools, the only crate that turns the feature on.
echo "--- GPU tests + process tests (notele-render --features process, --include-ignored)"
cargo test -p notele-render --features process --locked -- --include-ignored
# T-PLANE's negative controls (card MB-01, review S1): eval plane must FAIL
# on the toy's wall outline at opacity 0 and on a graphic whose reference is
# moved by 0.2 px, and pass the same run unshifted (GPU: lavapipe in CI).
echo "--- T-PLANE negative controls (notele-tools, --ignored plane::)"
cargo test -p notele-tools --locked -- --ignored plane::
# The synth end-to-end test runs the T-FILEIO checks through the FFmpeg CLI,
# a bootstrap tier-2 package that CI installs through `bootstrap.sh --ci`
# (D-025). It runs wherever ffprobe and ffmpeg are installed and is reported
# NOT RUN otherwise, except under --require-ffmpeg (CI), where that fails.
echo "--- synth end-to-end + T-FILEIO (notele-tools, --ignored; needs the FFmpeg CLI)"
if command -v ffprobe >/dev/null 2>&1 && command -v ffmpeg >/dev/null 2>&1; then
  echo "ffmpeg: $(ffmpeg -hide_banner -version 2>/dev/null | head -1)"
  echo "ffprobe: $(ffprobe -hide_banner -version 2>/dev/null | head -1)"
  echo "ffmpeg licence flags: $(ffmpeg -hide_banner -version 2>/dev/null | grep -oE 'enable-(gpl|nonfree|version3)' | sort -u | tr '\n' ' ') (run as a child process only, never linked; D-009, D-025)"
  cargo test -p notele-tools --locked -- --ignored --nocapture synth::
elif [ "$require_ffmpeg" -eq 1 ]; then
  echo "ci-local: ffprobe/ffmpeg not found; --require-ffmpeg needs the FFmpeg CLI (scripts/bootstrap.sh --print --ci, D-025)" >&2
  exit 1
else
  echo "NOT RUN: synth end-to-end T-FILEIO test: ffprobe/ffmpeg not installed (bootstrap tier 2; CI installs it, D-025)" >&2
fi

# The file backend (notele-io feature `file`, card M2-06) links GStreamer
# (bootstrap tier 2; CI installs it with the --ci set and passes
# --require-gstreamer, D-026). Its clippy and tests run wherever GStreamer
# and the FFmpeg CLI are installed (the D-012 regression test decodes an
# FFmpeg-written file); T-FILEIO in step 6 follows the same rule.
echo "--- file backend (notele-io --features file; needs GStreamer and the FFmpeg CLI)"
if [ "$fileio" -eq 1 ]; then
  echo "gstreamer: $(pkg-config --modversion gstreamer-1.0) (development files); runtime: $(gst-inspect-1.0 --version | sed -n 2p)"
  cargo clippy -p notele-io --features file --all-targets --locked -- -D warnings
  cargo clippy -p notele-tools --features fileio --all-targets --locked -- -D warnings
  NOTELE_REQUIRE_FFMPEG=1 cargo test -p notele-io --features file --locked -- --nocapture
  # Camera-file intake (card M2-13a): the remux and transcode path with
  # T-FILEIO's GStreamer decode on the written file.
  NOTELE_REQUIRE_FFMPEG=1 cargo test -p notele-tools --features fileio --locked ingest:: -- --nocapture
  # The video core's file input and output (card M4-02, D-035) build on the
  # same backend.
  cargo clippy -p notele-engine --features file --all-targets --locked -- -D warnings
  cargo test -p notele-engine --features file --locked video::
  # NDI input and record-ndi (card M2-01, D-029): build on what `file`
  # builds on. Without GStreamer's NDI plugin or the NDI runtime (CI) the
  # tests prove the "NDI unavailable" exit; the format check, widening and
  # recorder run on GStreamer test sources everywhere.
  cargo clippy -p notele-io --features ndi --all-targets --locked -- -D warnings
  cargo clippy -p notele-tools --features ndi --all-targets --locked -- -D warnings
  NOTELE_REQUIRE_FFMPEG=1 cargo test -p notele-io --features ndi --locked ndi:: -- --nocapture
  # The live input's real-time tests (D-070) are judged on how many host
  # ticks got a new frame, so they are #[ignore]d out of the parallel suite
  # above (which starves their test sender and ticker) and run here alone.
  # The jitter probe is a diagnostic, not a gate. All three must run: a
  # rename that filters one out fails this step instead of passing it.
  rt_rc=0
  rt_out=$(cargo test -p notele-io --features ndi --locked --lib ndi::live:: -- --ignored --test-threads=1 --nocapture --skip test_source_arrival_jitter 2>&1) || rt_rc=$?
  echo "$rt_out"
  case "$rt_rc:$rt_out" in
    0:*"test result: ok. 3 passed"*) ;;
    *) echo "ci-local: NDI real-time tests (serial): exit $rt_rc, or not the 3 tests run" >&2; exit 1 ;;
  esac
  NOTELE_REQUIRE_FFMPEG=1 cargo test -p notele-tools --features ndi --locked record_ndi -- --nocapture
  ndi_rc=0
  ndi_out=$(cargo run -q -p notele-tools --features ndi --locked -- record-ndi --list --wait 1 2>&1) || ndi_rc=$?
  echo "$ndi_out"
  case "$ndi_rc:$ndi_out" in
    0:*|2:*"NDI unavailable: "*) ;;
    *) echo "ci-local: record-ndi --list: exit $ndi_rc without the 'NDI unavailable' report" >&2; exit 1 ;;
  esac
  # The video core on the NDI backend (card M4-07): live input and NDI
  # output behind the engine's `ndi` feature. Without the runtime the core
  # runs on NoSignal and reports it; the loopback test feeds the live input
  # from a GStreamer test source. `--ndi-list` must name the missing runtime
  # (exit 2) or list senders (exit 0).
  cargo clippy -p notele-engine --features ndi --all-targets --locked -- -D warnings
  cargo test -p notele-engine --features ndi --locked --test video_ndi -- --test-threads=1 --nocapture
  # The RT-allocation guard for the NDI input and output threads (D-039 g)
  # sits behind the `ndi` feature, so the plain workspace run never sees it.
  cargo test -p notele-engine --features ndi --locked --test video_rt_alloc -- --test-threads=1 --nocapture
  bash scripts/hil/ndi-loop-selftest.sh
  # The GPU memory-clock gate's verdicts against a fake nvidia-smi (D-058).
  bash scripts/hil/gpu-preflight-selftest.sh
  vndi_rc=0
  vndi_out=$(cargo run -q -p notele-engine --features ndi --locked --bin notele-video -- --ndi-list --wait-ms 1000 2>&1) || vndi_rc=$?
  echo "$vndi_out"
  case "$vndi_rc:$vndi_out" in
    0:*|2:*"NDI unavailable: "*) ;;
    *) echo "ci-local: notele-video --ndi-list: exit $vndi_rc without the 'NDI unavailable' report" >&2; exit 1 ;;
  esac
elif [ "$require_gstreamer" -eq 1 ]; then
  echo "ci-local: GStreamer or the FFmpeg CLI not found; --require-gstreamer needs both (scripts/bootstrap.sh --print --ci, D-026)" >&2
  exit 1
else
  echo "NOT RUN: file backend tests and T-FILEIO: GStreamer development files, plugins or the FFmpeg CLI not installed (bootstrap tier 2; CI installs them, D-026)" >&2
fi
fi # --- end of part unit: the rest of step 5 ---

if want gates; then # --- part gates: steps 6 and 7 ---
step "6/7 workspace gates (reports under $NOTELE_REPORTS)"
cargo build -q -p notele-tools --locked
tools() { cargo run -q -p notele-tools --locked -- "$@"; }
# The court set (M2-14) renders with the release build: a debug build takes
# about 11 s per court frame on an M4 Max (hardwood, reflections, image
# logos), release under 1 s, and the CI set must stay under 5 min on
# ubuntu-latest. Generation and the byte-for-byte regeneration use the same
# binary.
tools_release() { cargo run -q -p notele-tools --release --locked -- "$@"; }
gates_rc=0
for g in lint-crates lint-types lint-sport lint-licences conv "render-check --arcs"; do
  echo "--- $g"
  # shellcheck disable=SC2086  # $g may carry a flag (render-check --arcs, M2-08)
  tools $g || gates_rc=1
done
# The real-footage intake's own fixtures with the classifier (card M2-13a):
# small ffmpeg-written files that `notele-tools ingest check` must accept or
# refuse for the documented reasons. The debug build the lints just used
# stands in for the script's default `cargo run --release`.
echo "--- scripts/check-testdata.sh --self-test (with the classifier)"
NOTELE_TOOLS="cargo run -q -p notele-tools --locked --" bash scripts/check-testdata.sh --self-test || gates_rc=1
# T-SYNLINE (card M1-05, D-024): the reduced SYN-P1 set, generated fresh on
# this host (checksums are host-scoped, D-022 e: never compared with another
# host's), verified against its own manifest, one clip re-rendered and
# compared byte for byte, then the GPU-drawn stripes against the generator's
# rendering. T-FILEIO inside `synth suite` runs on every clip where the
# FFmpeg CLI is installed (always on CI, D-025) and is NOT RUN without it.
echo "--- SYN-P1 reduced set + T-SYNLINE (synth suite --set ci, synth verify, eval synline)"
syn_dir="${NOTELE_DATA:-${CARGO_TARGET_DIR:-$PWD/target}}/synth/SYN-P1-ci-$NOTELE_RUN"
rm -rf "$syn_dir"
syn_t0=$(date +%s)
if tools synth suite SYN-P1 --set ci --out "$syn_dir" \
  && tools synth verify "$syn_dir/MANIFEST.json" \
  && tools synth verify "$syn_dir/MANIFEST.json" --regenerate --clip SYN-STATIC/ncaa-static-crown-s1101; then
  tools eval synline "$syn_dir" || gates_rc=1
  # T-MATTE (card M2-04, D-027): the GPU colour keyer with the committed
  # preset data/keyer/syn-p1.toml against the exact occluder mattes of the
  # reduced set's SYN-OCCL clip, inside the graphics footprint.
  echo "--- T-MATTE (eval matte on the reduced set's SYN-OCCL clip)"
  tools eval matte "$syn_dir" || gates_rc=1
  # T-PASS (card M2-05): the offline compositor on the reduced set's SYN-OCCL
  # clip, both frame layouts mixed every frame and checked against each other
  # and the CPU reference on every frame (--reference-every 1: the clip is
  # 3 frames, so the default 15 would check frame 0 only and the gate would
  # depend on which clip sorts first); the output file is discarded with the
  # set.
  echo "--- T-PASS (composite on the reduced set's SYN-OCCL clip)"
  occl_clip=$(find "$syn_dir/SYN-OCCL" -mindepth 1 -maxdepth 1 -type d | sort | head -n 1)
  if [ -n "$occl_clip" ]; then
    tools composite "$occl_clip" --out "$syn_dir/t-pass.mov" --markings --reference-every 1 || gates_rc=1
  else
    echo "T-PASS: no SYN-OCCL clip under $syn_dir" >&2
    gates_rc=1
  fi
else
  echo "SYN-P1 reduced set: generation or verification failed; T-SYNLINE, T-MATTE and T-PASS not run" >&2
  gates_rc=1
fi
echo "SYN-P1 reduced set + T-SYNLINE + T-MATTE + T-PASS: $(( $(date +%s) - syn_t0 )) s"
rm -rf "$syn_dir"
# SYN-BB (card M2-14, D-046): the reduced court set, generated fresh on this
# host, verified against its own manifest (checksums and every clip's
# preset.params), one clip re-rendered byte for byte; then T-SYNLINE on the
# court lines and arcs (ACCEPTANCE SYN-BB <= 0.1 px) and T-LOGO on the
# clips' image logos through the clips' own cameras. Reports are one file
# per test and run, so the court set's T-SYNLINE and T-LOGO are filed under
# the sub-run "$NOTELE_RUN.bb" (verified in step 7 with --only) instead of
# overwriting the turf set's. `eval matte` on the court set is run and
# reported (the reflection-as-occluder number, D-038 d) under
# "$NOTELE_RUN.bb-matte", which no step verifies: the colour keyer has no
# hardwood preset until M2-15, so its field_holes line fails by design here.
echo "--- SYN-BB reduced set + T-SYNLINE (court) + T-LOGO (suite) (synth suite SYN-BB --set ci, synth verify, eval synline, eval logo --suite; release build; sub-run $NOTELE_RUN.bb)"
bb_dir="${NOTELE_DATA:-${CARGO_TARGET_DIR:-$PWD/target}}/synth/SYN-BB-ci-$NOTELE_RUN"
rm -rf "$bb_dir"
bb_t0=$(date +%s)
cargo build -q -p notele-tools --release --locked
if tools_release synth suite SYN-BB --set ci --out "$bb_dir" \
  && tools_release synth verify "$bb_dir/MANIFEST.json" \
  && tools_release synth verify "$bb_dir/MANIFEST.json" --regenerate --clip SYN-BB-STATIC/bb-ncaa-static-s3101; then
  NOTELE_RUN="$NOTELE_RUN.bb" tools_release eval synline "$bb_dir" || gates_rc=1
  NOTELE_RUN="$NOTELE_RUN.bb" tools_release eval logo --suite "$bb_dir" || gates_rc=1
  echo "--- T-MATTE on SYN-BB (reported under $NOTELE_RUN.bb-matte, not a gate until M2-15)"
  if NOTELE_RUN="$NOTELE_RUN.bb-matte" tools_release eval matte "$bb_dir"; then
    echo "T-MATTE SYN-BB: passed"
  else
    echo "T-MATTE SYN-BB: failed as expected before M2-15 (no hardwood keyer preset); not a gate"
  fi
else
  echo "SYN-BB reduced set: generation or verification failed; T-SYNLINE (court) and T-LOGO (suite) not run" >&2
  gates_rc=1
fi
echo "SYN-BB reduced set + T-SYNLINE (court) + T-LOGO (suite): $(( $(date +%s) - bb_t0 )) s"
rm -rf "$bb_dir"
# T-LOGO (card M2-12): the image floor graphic. The committed test graphics
# file names images that are never committed (SPEC §9.5, D-036 c); regenerate
# them from their seeds with testimage (the file's hashes are those of exactly
# these outputs), then eval logo samples them on seeded court poses against
# the f64 reference.
logo_t0=$(date +%s)
logo_dir="${NOTELE_DATA:-${CARGO_TARGET_DIR:-$PWD/target}}/logo-ci-$NOTELE_RUN"
echo "--- T-LOGO (testimage + eval logo on data/graphics/bb-test.toml, preset ncaa)"
mkdir -p "$logo_dir"
tools testimage --seed 1 --out "$logo_dir/test-1.png" \
  && tools testimage --seed 2 --out "$logo_dir/test-2.png" --size 192x192 \
  && tools eval logo --sport data/sports/basketball.toml --preset ncaa \
       --graphics data/graphics/bb-test.toml --images "$logo_dir" \
       --contact-sheet "$logo_dir/t-logo.ppm" || gates_rc=1
echo "T-LOGO: $(( $(date +%s) - logo_t0 )) s"
rm -rf "$logo_dir"
# T-PLANE (card MB-01): graphics on surface planes. The reduced set (two
# poses per plane and pose family, the head-on fiducial poses, the back
# sides and the off-plane load refusal) on the toy sport's wall, 9 degree
# bank and raised dais, with the image areas of data/graphics/toy-planes.toml
# (generated test images matched by hash; nothing written). The full set is
# developer evidence: eval plane --sport data/sports/toy.toml.
plane_t0=$(date +%s)
echo "--- T-PLANE (eval plane --reduced on data/sports/toy.toml)"
tools eval plane --sport data/sports/toy.toml --reduced || gates_rc=1
echo "T-PLANE: $(( $(date +%s) - plane_t0 )) s"
# T-IPC (card M4-01, D-033): the notele-ipc stress tests, in release, one at
# a time so the timing phases do not share the CPU with each other. Each test
# writes its metrics (name=value lines); the report carries all of them, and
# the thresholds below are the T-IPC checks. Timing values are whatever this
# host gives; the thresholds only say that no producer waited a frame period.
echo "--- T-IPC (notele-ipc stress, release)"
ipc_dir="${NOTELE_DATA:-${CARGO_TARGET_DIR:-$PWD/target}}/ipc-metrics-$NOTELE_RUN"
rm -rf "$ipc_dir"
ipc_rc=0
NOTELE_IPC_METRICS="$ipc_dir" cargo test -p notele-ipc --release --locked -- --ignored --test-threads=1 --nocapture stress || ipc_rc=$?
ipc_args=()
for f in frame_ring_torn frame_ring_stalled_reader layer_ring_torn msg_stalled_peer render_killed_mid_slot version_mismatch; do
  if [ -f "$ipc_dir/$f.txt" ]; then
    while IFS= read -r line; do ipc_args+=(--metric "$line"); done < "$ipc_dir/$f.txt"
  else
    ipc_rc=1
    echo "T-IPC: no metrics from $f" >&2
  fi
done
if [ "$ipc_rc" -eq 0 ]; then
  tools report emit --test T-IPC --metric "stress_exit_status=0" --threshold "stress_exit_status==0" \
    "${ipc_args[@]}" \
    --threshold "frame_torn_accepted==0" --threshold "frame_torn_detected>0" \
    --threshold "layer_torn_accepted==0" --threshold "layer_torn_detected>0" \
    --threshold "stalled_reader_copy_discarded==1" \
    --threshold "writer_publish_max_ns_stalled_reader<16683333" \
    --threshold "msg_max_queued<=4" --threshold "msg_send_max_ns<16683333" \
    --threshold "killed_slot_output_clean==1" --threshold "next_render_layer_used==1" \
    --threshold "version_mismatch_refused==1" \
    --unit "writer_publish_p50_ns_alone=ns" --unit "writer_publish_p99_ns_alone=ns" \
    --unit "writer_publish_max_ns_alone=ns" --unit "writer_publish_p50_ns_stalled_reader=ns" \
    --unit "writer_publish_p99_ns_stalled_reader=ns" --unit "writer_publish_max_ns_stalled_reader=ns" \
    --unit "msg_send_p50_ns=ns" --unit "msg_send_p99_ns=ns" --unit "msg_send_max_ns=ns" \
    --unit "writer_ms_for_frames_during_stall=ms" \
    --note "timing values are from this host; the target machine's are not measured here (M4-02 onward)" || gates_rc=1
else
  tools report emit --test T-IPC --metric "stress_exit_status=1" --threshold "stress_exit_status==0" \
    --note "the notele-ipc stress tests failed or wrote no metrics; see the log above" || true
  gates_rc=1
fi
rm -rf "$ipc_dir"
# The video core's Prove run (card M4-02, D-035; T-PASS, T-AV, T-INPUT on
# the test signal): RealTime at the house raster with input faults and a
# late, then dead, test render; every presented frame is checked. A
# non-zero exit (a bad frame, a changed sample outside the layer, wrong
# audio or ancillary data, or a start error) fails the gates.
echo "--- video core Prove run (notele-video --config tests/rtfile.toml, release)"
video_t0=$(date +%s)
if cargo run -q -p notele-engine --release --locked --bin notele-video -- --config tests/rtfile.toml; then
  echo "notele-video rtfile: PASS ($(( $(date +%s) - video_t0 )) s)"
else
  echo "notele-video rtfile: FAIL (exit $?)" >&2
  gates_rc=1
fi
# T-FILEIO (card M2-06, D-026): the file backend's boundaries on fresh
# files, including the D-012 end-of-stream case. Without GStreamer (a dev
# box only; CI requires it) the report records that it did not run; its
# class makes it not-run, and on CI that cannot happen.
echo "--- T-FILEIO (eval fileio)"
if [ "$fileio" -eq 1 ]; then
  fileio_t0=$(date +%s)
  cargo run -q -p notele-tools --features fileio --locked -- eval fileio || gates_rc=1
  echo "T-FILEIO: $(( $(date +%s) - fileio_t0 )) s"
else
  tools report emit --test T-FILEIO --metric "gstreamer_installed=0" --unit gstreamer_installed=bool \
    --note "NOT RUN: GStreamer or the FFmpeg CLI not installed on this host (bootstrap tier 2)" || gates_rc=1
fi
echo "--- T-HYGIENE"
tools report emit --test T-HYGIENE \
  --metric "exit_status=$hygiene_rc" --threshold "exit_status==0" \
  --metric "tracked_files=$(git ls-files | wc -l | tr -d ' ')" --unit tracked_files=count \
  --dataset "tracked-files=git-tree:$(git rev-parse 'HEAD^{tree}')" || gates_rc=1

step "7/7 report verify (T-REPORT)"
verify_args=(--run "$NOTELE_RUN" --reports "$NOTELE_REPORTS")
if [ "${GITHUB_ACTIONS:-}" = "true" ]; then
  verify_args+=(--strict)
fi
tools report verify "${verify_args[@]}" || gates_rc=1
# The court set's sub-run (M2-14): exactly T-SYNLINE and T-LOGO, same strictness.
tools report verify "${verify_args[@]}" --run "$NOTELE_RUN.bb" --only T-SYNLINE,T-LOGO || gates_rc=1

if [ "$gates_rc" -ne 0 ]; then
  echo "ci-local: FAIL (workspace gates or reports; see above)" >&2
  exit 1
fi
fi # --- end of part gates: steps 6 and 7 ---
if [ "$part" = all ]; then
  printf '\nci-local: PASS\n'
else
  printf '\nci-local: PASS (part %s only; the other parts run as their own jobs, D-048)\n' "$part"
fi
