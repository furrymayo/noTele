#!/usr/bin/env bash
# scripts/crash-test.sh: T-CRASH on file I/O under the systemd units
# (docs/ACCEPTANCE.md T-CRASH, docs/SPEC.md §3.3, §15 rows R1, C1, S1;
# D-068 j), and with --only vcore the T-VCORE file probe of D-068 h.
#
# Linux with a user systemd manager only. It never builds: the release
# binaries must be in --bin-dir. It refuses to start while any notele-*
# process of this user runs or any notele unit is installed or active.
#
# What it does:
#   1. makes a scratch installation in --out: configs (video core in
#      RealTime on a file input, control with its own port, token, [state]
#      file and the first-use [gpu] watch, the synthetic venue's floor logo
#      as the autoload show, the supervisor with the render argv of the
#      first-use dry run), the units rendered by install-units.sh into
#      --out/units and linked into the user manager (unlinked on exit);
#   2. the input, as long as the longest case, deleted on exit. The
#      synthetic clips are 30 frames of v210 (5.5 MB a frame); --loop-codec
#      prores transcodes the clip once to ProRes 422 HQ first (1 MB a
#      frame), at the price of the core decoding it. --loop-layout cycle
#      (default, D-071): the clip remuxed once (`ffmpeg -i clip -an -c
#      copy`) into a directory on tmpfs ($XDG_RUNTIME_DIR, else /dev/shm;
#      any other file system is NOT RUN), and scripts/mov-cycle.py gives
#      that remux a new sample table that plays clip frame k mod 30 as
#      frame k: the clip's size plus about 0.4 MB, no input read from the
#      disk, no eviction sidecar. --loop-layout stream: the clip looped
#      with `ffmpeg -stream_loop K -i clip -c copy` into --out (about 75
#      GB for 2 rounds, 200 GB for 20); with --evict on (default) the loop
#      is dropped from the page cache once written and an eviction sidecar
#      (crash-test-sys.py evict) drops what the core has read, 2 s behind
#      its read offset, so the loop cannot fill the page cache and push the
#      engine's memory out; host evidence once a second in --out/sys
#      (sys.csv: memory and io pressure, reclaim, disk rates; vmstat.log;
#      evict.csv, stream only);
#   3. a baseline: 60 s with no event and the output a ProRes HQ file in
#      --out. With --output-kind auto (default): zero late or missed output
#      frames and the render's layer used on at least 80 % of the output
#      frames (D-073 a), and every case writes its output to a file
#      (deleted after the case); otherwise the output is `null` and
#      output-kind.txt and summary.txt say why. With --output-kind null or
#      file, that is every case's output whatever the baseline said; the
#      baseline's verdict is still recorded (D-071 h), and a forced file
#      output whose baseline used the layer on under 80 % gets one warning
#      line in summary.txt (D-073 c);
#   4. every case: `systemctl --user start notele.target` (the GPU
#      keep-alive and the go-live gate come up as units, never by hand),
#      wait until control would accept TAKE, TAKE the logo through the
#      API, wait until it is fully visible (render status counter 9
#      advancing), `notele-supervisor sample` for the whole case, then
#      --rounds events, each stamped with `notele-supervisor clock` just
#      before the signal, each after the previous one has recovered plus a
#      random 2 to 4 s, and (render and control cases) only once the child
#      has run 11 s, so each event meets the SPEC §3.3 back-off reset and
#      measures recovery, not the back-off; then the core runs to the end
#      of its frame budget and writes frames.csv, and the target is
#      stopped;
#   5. scripts/crash-test-report.py writes rounds.csv (one row per round,
#      failures included) and summary.txt, and gives the exit code.
#
# Cases (--only picks a group, or several comma separated; default: every
# group but vcore, clean and idle):
#   render      render-kill (SIGKILL), render-stop (SIGSTOP)
#   control     control-kill, control-stop
#   supervisor  supervisor-kill (SIGKILL of its main process),
#               supervisor-stop (SIGSTOP: the systemd watchdog kills it)
#   systemd     systemctl-restart (`systemctl --user restart
#               notele-supervisor`), systemctl-stop-start (stop, start 5 s
#               later), systemctl-kill-main (`systemctl --user kill -s KILL
#               --kill-whom=main notele-supervisor`)
#   vcore       vcore-kill (SIGKILL of the core's main process), vcore-stop
#               (SIGSTOP for 1 s, then SIGCONT): reported values (D-068 h)
#   idle        idle (not in the default set): no event at all, --idle-s
#               seconds (default 600) of the engine running with the logo
#               taken and the sampler on; reported: output frames, ring-miss
#               (black) frames, missed frames, host pressure seconds. One
#               window, whatever --rounds says. It shows what the rig does on
#               its own.
#   clean       clean-restore (not in the default set): CLEAN through the
#               API, the core's mix turned back on by hand over its control
#               socket (a core that lost the disable), SIGKILL of control;
#               the restarted control must restore CLEAN and send it to the
#               core again (mix disabled), then NORMAL must answer 200 and
#               enable the mix (D-068 i)
#
# Usage: scripts/crash-test.sh --rounds <n> --systemd [--only <group>]
#          [--input file|ndi] [--trace] [--bin-dir <dir>] [--clip <clip.mov>]
#          [--out <dir>] [--port <n>] [--prefix <p>] [--loop-codec copy|prores]
#          [--loop-layout cycle|stream] [--evict on|off] [--idle-s <s>]
#          [--output-kind auto|null|file] [--render-records]
#          [--rt none|rtkit|rtkit-optional] [--rt-fault <core|render>:<spec>]
#          [--rt-fault-at-s <s>] [--ndi-reconnect-at-s <s>]
#          [--ndi-reconnect-gap-s <s>]
#        scripts/crash-test.sh --reanalyse <run dir>
#   --reanalyse  only the report again on a finished run directory (any
#              host; starts nothing); a run made before manifest.json existed
#              gets its inventory rebuilt from crash-test.log, flagged
#   --bin-dir  release binaries (default target/release): notele-video
#              (built with --features file), notele-supervisor,
#              notele-control, notele-render (--features process)
#   --clip     the input clip (default $NOTELE_DATA/synvenue/med-a/clip.mov,
#              NOTELE_DATA default ~/notele-data); the venue, keyer and shot
#              are the synthetic venue's, as in first-use-dryrun.sh
#   --out      the run directory (default target/crash-test/<UTC time>)
#   --port     the control API port (default 8790)
#   --prefix   the shared-memory prefix (default crash)
#   --loop-codec  copy (default): the clip's own frames, no decode in the
#              core; prores: a ProRes HQ loop, a fifth of the size, but on
#              the first-use workstation its decode made the render late on
#              about 1 % of frames (2026-12-28 development runs)
#   --loop-layout  cycle (default) or stream (step 2, D-071). cycle needs
#              tmpfs room for twice the clip's remux plus 64 MB and no disk
#              for the loop; stream needs the loop's size free under --out
#              and is the layout before D-071, kept for a storage test run
#              on purpose. The manifest records loop_layout, loop_bytes,
#              loop_frames and loop_on_tmpfs; summary.txt says which
#   --evict    on (default) or off: the eviction sidecar of --loop-layout
#              stream (step 2); off is the rig as it was before M4-05 round
#              4. It does not apply to cycle (tmpfs pages are not dropped):
#              no sidecar, and the log says so
#   --idle-s   the idle case's window in seconds (default 600)
#   --output-kind  auto (default): every case's output as the baseline
#              decides (step 3); null or file: that output for every case,
#              the baseline still run and its verdict recorded. The kind
#              used and where it came from go to output-kind.txt (line 1 the
#              baseline's verdict as before, then "forced: <kind>"), the
#              manifest (output_kind, output_kind_source baseline or forced)
#              and summary.txt (D-071 h: the first-use workstation's proofs
#              use null, the output every earlier proof there used). auto
#              picks file only when the baseline kept time and used the
#              render's layer on at least 80 % of its output frames (D-073
#              a: beside a file encoder that starves the render, a file
#              output measures the host's CPU, not the crash); forced file
#              under that figure: one WARNING line in summary.txt (D-073 c)
#   --input    file (default): the looped clip above. ndi (D-069 f): every
#              case on live NDI from scripts/hil/ndi-test-sender.py on this
#              host, sending the same clip from memory (8-bit UYVY, looping),
#              started before the units and stopped on exit, its send log in
#              --out/ndi-send.csv; no loop file and no eviction sidecar
#              (--loop-codec, --loop-layout and --evict do not apply; the
#              manifest's loop_layout is null); the video unit gets
#              the NDI runtime directory (NDI_RUNTIME_DIR_V6, else ~/ndi)
#              through install-units.sh --ndi-dir, and notele-video must be
#              built with --features ndi. Its rounds are judged by the same
#              report rules as file rounds; the manifest and summary say
#              input_kind = ndi. NDI is called clean only from the
#              receiving side (D-069 f as amended): each case's
#              input-signal.txt (and .json) has frames.csv's non-valid
#              records by signal code, summary.json's repeated, dropped and
#              input_no_signal, and with --trace the sink gaps over 50 ms,
#              over the case's span (the trace must cover it: a missing,
#              empty or short one is "unavailable", never clean; without
#              --trace the sink gaps are not measured); summary.txt gets
#              one line "NDI receive evidence: clean", "NOT clean (...)" or
#              "unavailable (...)" (evidence, not a verdict). A case whose
#              target is the core (case_target, in the manifest's
#              case_targets) is judged outside each round's fault window
#              [t_event_ns, t_ref_ns + 500 ms], each round's fault gap
#              listed in input-signal.txt; the windows are checked against
#              the manifest's rounds, attempt and case_holds_ms (the hold
#              each case programs, vcore_stop_hold_ms), and a case whose
#              rounds-raw.csv fails is unavailable. The sender is checked too (alive, its send log
#              growing, its newest row at most 2 s old) at each case's
#              bring-up, before each round, every 30 s of the idle window,
#              at each case's end and before the report (ndi-source.csv);
#              any failed or unrecorded check is sticky, and a run without a
#              passed end-of-case check for every case is INCOMPLETE (exit 4
#              unless a round failed; summary.txt's last line says why).
#   --render-records  every render writes its per-frame records (SPEC
#              §17.1) to <case>/render-records.csv when it ends with its
#              core (`notele-render --records`). A render that is killed or
#              restarted writes none, and a later render of the same case
#              replaces the file, so it is meant for the idle case (D-075).
#              Measurement only: no round's rule or verdict reads it
#   --rt       the live path's scheduling (SPEC §3.4, D-075): none (the
#              default, as before), rtkit or rtkit-optional. rtkit is the
#              first-use shipped setting: the core's `[rt] policy =
#              "rtkit"` at priority 20 (rtkit's ceiling on Ubuntu) with
#              `require = true`, and the render's `--rt-priority 10
#              --rt-require` with the NVIDIA driver threads the frame loop
#              waits on, `--rt-thread "[vkps] Update"` and `--rt-thread
#              "[vkrt] Analysis"`, at 9, SCHED_RR without root; with
#              --input ndi also the NDI receiver's ndir:video, ndisrc:src
#              and ndir:conn at 19 (`[rt] input_threads`). rtkit-optional:
#              the same with `require = false` and no `--rt-require`. The
#              manifest (rt, rt_required) and summary.txt say which. A
#              required RT report refuses TAKE with 409 rt_starting for
#              up to about 10 s after a start: the TAKE is retried on that
#              answer for up to 20 s (logged); any other refusal fails as
#              before. rtkit answers only a process of a user with a local
#              session, so it takes effect with --systemd (the user's
#              units); from an ssh login a required report goes
#              incomplete and TAKE is refused (409 rt_incomplete).
#              With --rt other than none the idle window is sampled, no
#              root (scripts/hil/rt-sampler.py; measurement only, no
#              round's rule reads it): every 1 s `ps -L` of notele-video
#              and notele-render (<case>/rt-threads.csv: mono ns, process,
#              pid, tid, comm, cls, rtprio) and control's channel.rt
#              (GET /api/v1/state, <case>/rt-state.jsonl); every 100 ms
#              the GET /health round trip (<case>/control-latency.csv:
#              mono ns, ms, HTTP status); at the window's start and end
#              every thread's /proc/<pid>/task/<tid>/sched run time,
#              switches and exec_max (<case>/rt-sched.csv); before the
#              case, at the window's ends and after the case the
#              supervisor unit's NRestarts, WatchdogUSec and
#              WatchdogTimestampMonotonic (<case>/supervisor-watchdog.txt);
#              and the core's and supervisor's journal as JSON
#              (<case>/journal-rt.json: the `rt:` lines, systemd's
#              process exits, on CLOCK_MONOTONIC)
#   --rt-fault <core|render>:<spec>  (D-075 qualification; needs --rt
#              rtkit or rtkit-optional and --only idle; binaries built
#              with --features fault-inject): core:<cap|mix|out>:<mode>:<ms>
#              writes the core's `[fault] rt = "<cap|mix|out>:<mode>:<ms>"`,
#              render:<mode>:<ms> the render's `--fault-rt <mode>:<ms>`,
#              mode spin, sleep or duty (duty: <ms>:<for_ms>), each with
#              the trigger <case>/fault-trigger (`[fault] trigger`,
#              `--fault-trigger`). The baseline carries a neutral fault
#              setting for both binaries (core mix:sleep:1, render
#              sleep:1; its trigger is never made), so a binary built
#              without fault-inject refuses it at the first start: that
#              is NOT RUN (exit 3, "binaries lack fault-inject"), never a
#              pass; scripts/hil/fault-inject-probe.sh asks both binaries
#              before anything starts. Measurement only
#   --rt-fault-at-s <s>  (default 20) that many seconds into the idle
#              window the trigger file is made, and its CLOCK_MONOTONIC
#              ns (`notele-supervisor clock`, just before) goes to
#              <case>/fault.txt; scripts/hil/rt-fault-report.py reads it
#   --ndi-reconnect-at-s <s>, --ndi-reconnect-gap-s <s> (default 5; needs
#              --input ndi and --only idle): that many seconds into the
#              idle window the run's own NDI test sender is checked,
#              stopped, and started again (same name and settings, its
#              send log appended to) once the gap has passed since the
#              stop; <case>/ndi-reconnect.txt has the stop, gone, start
#              and sending times (CLOCK_MONOTONIC). The gap is planned:
#              no sender check is made inside it (a check due then runs
#              after the restart), the checks just before and after it
#              are ordinary ones, so a sender that does not come back is
#              a failed check as anywhere else; summary.txt notes the gap,
#              and the idle case's NDI receive evidence includes it.
#              Measurement only
#   --trace    the input trace (D-069 a): `[input] trace` in every case's
#              core config, <case>/input-trace.csv, and the trace read by
#              scripts/input-trace-report.py against the case's frames.csv
#              into <case>/input-trace-report.txt (and .json). A core that
#              restarts (the vcore cases, and systemd's restart of a core
#              that ended its frame budget) appends a run of its own; the
#              report keeps runs apart. Measurement only: the report's rules
#              and verdict are the same with or without it.
# The run directory must be empty for a new run. It holds manifest.json
# (the cases and rounds asked for, a unique attempt id, the commit, the
# binaries' SHA-256, the start time), written before the first case, and a
# `complete` marker in every case directory once the case is over; the
# markers and every rounds-raw.csv row carry the attempt id, and the report
# requires exactly that inventory of that attempt (review r5 R7).
# Exit: 0 every round passed; 1 a round failed a threshold or lacked
# evidence (rounds.csv says which), or the run does not hold the manifest's
# rounds (exit 4 from the report: INCOMPLETE);
# 2 usage (a non-empty --out included); 3 NOT RUN (not Linux, no user systemd, a binary, tool or data
# file missing, another notele process or unit present, another run of the
# prefix holding its lock, too little disk or tmpfs, --loop-layout cycle
# without tmpfs or with a loop directory the harness did not make, a loop
# mov-cycle.py refused, --rt-fault with binaries that lack fault-inject:
# "NOT RUN: binaries lack fault-inject");
# 4 infrastructure failure (the engine did not come up, TAKE was never
# ready, the report could not be made); 130/143 interrupted.
set -euo pipefail

rounds="" systemd=0 only="" input=file bin_dir="" clip="" out="" port=8790 prefix=crash loop_codec=copy loop_layout=cycle output_kind=auto reanalyse="" idle_s=600 evict=on trace=0 render_records=0 rt=none
rt_fault="" rt_fault_at_s=20 ndi_reconnect_at_s="" ndi_reconnect_gap_s=5
while [ $# -gt 0 ]; do
  case "$1" in
    --rounds) rounds="$2"; shift 2 ;;
    --systemd) systemd=1; shift ;;
    --only) only="$2"; shift 2 ;;
    --input) input="$2"; shift 2 ;;
    --bin-dir) bin_dir="$2"; shift 2 ;;
    --clip) clip="$2"; shift 2 ;;
    --out) out="$2"; shift 2 ;;
    --port) port="$2"; shift 2 ;;
    --prefix) prefix="$2"; shift 2 ;;
    --loop-codec) loop_codec="$2"; shift 2 ;;
    --loop-layout) loop_layout="$2"; shift 2 ;;
    --output-kind) output_kind="$2"; shift 2 ;;
    --reanalyse) reanalyse="$2"; shift 2 ;;
    --idle-s) idle_s="$2"; shift 2 ;;
    --evict) evict="$2"; shift 2 ;;
    --trace) trace=1; shift ;;
    --render-records) render_records=1; shift ;;
    --rt) rt="$2"; shift 2 ;;
    --rt-fault) rt_fault="$2"; shift 2 ;;
    --rt-fault-at-s) rt_fault_at_s="$2"; shift 2 ;;
    --ndi-reconnect-at-s) ndi_reconnect_at_s="$2"; shift 2 ;;
    --ndi-reconnect-gap-s) ndi_reconnect_gap_s="$2"; shift 2 ;;
    -h|--help) awk 'NR > 1 && /^set -euo/ { exit } NR > 1' "$0"; exit 0 ;;
    *) echo "crash-test: unknown argument: $1" >&2; exit 2 ;;
  esac
done
if [ -n "$reanalyse" ]; then
  [ -d "$reanalyse" ] || { echo "crash-test: --reanalyse: no directory $reanalyse" >&2; exit 2; }
  rc=0
  python3 "$(cd "$(dirname "$0")" && pwd -P)/crash-test-report.py" analyse "$reanalyse" || rc=$?
  # The run's RT options (D-075), measurement only, above the verdict line.
  python3 "$(cd "$(dirname "$0")" && pwd -P)/hil/rt-fault-report.py" --summary-note "$reanalyse" > /dev/null || true
  # An NDI run's source validity (review B2), applied again to the new summary.
  python3 "$(cd "$(dirname "$0")" && pwd -P)/crash-test-ndi.py" finalise "$reanalyse" \
    --runner-failed "$([ -e "$reanalyse/ndi-check-failed" ] && echo 1 || echo 0)" > /dev/null || { [ "$rc" -ne 0 ] || rc=4; }
  cat "$reanalyse/summary.txt" 2> /dev/null || true
  exit "$rc"
fi
if [ "$(uname -s)" != Linux ]; then
  echo "crash-test: NOT RUN: needs Linux with a user systemd manager (this host is $(uname -s)); nothing was started"
  exit 3
fi
[[ "$rounds" =~ ^[1-9][0-9]*$ ]] || { echo "crash-test: --rounds needs a whole number above 0" >&2; exit 2; }
[ "$systemd" -eq 1 ] || { echo "crash-test: --systemd is required: the test runs under the SPEC §3.3 units only (D-068 j)" >&2; exit 2; }
[[ "$port" =~ ^[0-9]+$ ]] || { echo "crash-test: --port needs a number" >&2; exit 2; }
[[ "$prefix" =~ ^[a-z0-9]{1,8}$ ]] || { echo "crash-test: --prefix: 1 to 8 of [a-z0-9]" >&2; exit 2; }
case "$loop_codec" in copy|prores) ;; *) echo "crash-test: --loop-codec: copy or prores" >&2; exit 2 ;; esac
case "$evict" in on|off) ;; *) echo "crash-test: --evict: on or off" >&2; exit 2 ;; esac
case "$loop_layout" in cycle|stream) ;; *) echo "crash-test: --loop-layout: cycle or stream" >&2; exit 2 ;; esac
case "$output_kind" in auto|null|file) ;; *) echo "crash-test: --output-kind: auto, null or file" >&2; exit 2 ;; esac
case "$input" in file|ndi) ;; *) echo "crash-test: --input: file or ndi" >&2; exit 2 ;; esac
case "$rt" in none|rtkit|rtkit-optional) ;; *) echo "crash-test: --rt: none, rtkit or rtkit-optional" >&2; exit 2 ;; esac
[[ "$idle_s" =~ ^[0-9]+$ ]] || { echo "crash-test: --idle-s needs a number" >&2; exit 2; }
# rtkit is the first-use shipped setting (required); rtkit-optional is not.
rt_require=false
[ "$rt" != rtkit ] || rt_require=true
# --rt-fault <core|render>:<spec> (D-075 qualification, the contract's
# fault grammar): target, thread, mode, ms, for_ms (duty only), and the
# spec as the binary takes it.
fault_target="" fault_thread="" fault_mode="" fault_ms="" fault_for_ms="" fault_spec=""
if [ -n "$rt_fault" ]; then
  [ "$rt" != none ] || { echo "crash-test: --rt-fault needs --rt rtkit or rtkit-optional" >&2; exit 2; }
  [ "$only" = idle ] || { echo "crash-test: --rt-fault needs --only idle" >&2; exit 2; }
  if [[ "$rt_fault" =~ ^core:(cap|mix|out):(spin|sleep|duty):([1-9][0-9]{0,5})(:([1-9][0-9]{0,6}))?$ ]]; then
    fault_target=core fault_thread=${BASH_REMATCH[1]} fault_mode=${BASH_REMATCH[2]} fault_ms=${BASH_REMATCH[3]} fault_for_ms=${BASH_REMATCH[5]}
  elif [[ "$rt_fault" =~ ^render:(spin|sleep|duty):([1-9][0-9]{0,5})(:([1-9][0-9]{0,6}))?$ ]]; then
    fault_target=render fault_thread=frame fault_mode=${BASH_REMATCH[1]} fault_ms=${BASH_REMATCH[2]} fault_for_ms=${BASH_REMATCH[4]}
  else
    echo "crash-test: --rt-fault: core:<cap|mix|out>:<spin|sleep|duty>:<ms>[:<for_ms>] or render:<spin|sleep|duty>:<ms>[:<for_ms>]" >&2; exit 2
  fi
  if [ "$fault_mode" = duty ]; then
    [ -n "$fault_for_ms" ] || { echo "crash-test: --rt-fault: duty needs <ms>:<for_ms>" >&2; exit 2; }
  else
    [ -z "$fault_for_ms" ] || { echo "crash-test: --rt-fault: <for_ms> is for duty only" >&2; exit 2; }
  fi
  fault_spec=${rt_fault#*:}
  [[ "$rt_fault_at_s" =~ ^[1-9][0-9]*$ ]] || { echo "crash-test: --rt-fault-at-s needs a whole number above 0" >&2; exit 2; }
  # The fault ends inside the window, with 5 s of the window after it.
  [ $(( rt_fault_at_s * 1000 + ${fault_for_ms:-$fault_ms} + 5000 )) -le $(( idle_s * 1000 )) ] \
    || { echo "crash-test: --rt-fault: the fault from --rt-fault-at-s $rt_fault_at_s does not end 5 s before the end of --idle-s $idle_s" >&2; exit 2; }
fi
if [ -n "$ndi_reconnect_at_s" ]; then
  [ "$input" = ndi ] || { echo "crash-test: --ndi-reconnect-at-s needs --input ndi" >&2; exit 2; }
  [ "$only" = idle ] || { echo "crash-test: --ndi-reconnect-at-s needs --only idle" >&2; exit 2; }
  [[ "$ndi_reconnect_at_s" =~ ^[1-9][0-9]*$ ]] || { echo "crash-test: --ndi-reconnect-at-s needs a whole number above 0" >&2; exit 2; }
  [[ "$ndi_reconnect_gap_s" =~ ^[1-9][0-9]*$ ]] || { echo "crash-test: --ndi-reconnect-gap-s needs a whole number above 0" >&2; exit 2; }
  # Room after the restart for the sender's decode and the new threads.
  [ $(( ndi_reconnect_at_s + ndi_reconnect_gap_s + 20 )) -le "$idle_s" ] \
    || { echo "crash-test: --ndi-reconnect-at-s $ndi_reconnect_at_s plus the gap and 20 s does not fit in --idle-s $idle_s" >&2; exit 2; }
fi
# D-075: the core's capture, mix and output threads above the render's.
RT_CORE_PRIORITY=20 RT_RENDER_PRIORITY=10
cases=""
for g in $(echo "${only:-default}" | tr ',' ' '); do
  case "$g" in
    default) c="render-kill render-stop control-kill control-stop supervisor-kill supervisor-stop systemctl-restart systemctl-stop-start systemctl-kill-main" ;;
    render) c="render-kill render-stop" ;;
    control) c="control-kill control-stop" ;;
    supervisor) c="supervisor-kill supervisor-stop" ;;
    systemd) c="systemctl-restart systemctl-stop-start systemctl-kill-main" ;;
    vcore) c="vcore-kill vcore-stop" ;;
    clean) c="clean-restore" ;;
    idle) c="idle" ;;
    *) echo "crash-test: --only: render, control, supervisor, systemd, vcore, clean or idle, or several comma separated" >&2; exit 2 ;;
  esac
  cases="${cases:+$cases }$c"
done
# case_target <case>: the process a case faults, by its definition above
# and in one_round: the one place the run's evidence learns it (the
# manifest's case_targets). A case whose target is the core stops or kills
# the NDI receiver with it, so its NDI evidence is judged outside each
# round's fault window (D-069, third amendment f; crash-test-ndi.py).
case_target() {
  case "$1" in
    vcore-*) echo core ;;
    render-*) echo render ;;
    control-*|clean-restore) echo control ;;
    supervisor-*|systemctl-*) echo supervisor ;;
    *) echo none ;;
  esac
}
# vcore-stop's hold: SIGSTOP, this long, SIGCONT (one_round). The one
# value both the round and the manifest's case_holds_ms use, so the
# evidence's fault windows are capped by what the round programs (D-069,
# fifth amendment f).
vcore_stop_hold_ms=1000
# case_hold_ms <case>: the fault a core-targeted case programs, in ms, for
# the manifest's case_holds_ms (vcore-kill: none, t_ref = t_event); empty for
# any other case. A core-targeted case without one has no fault windows in
# its NDI evidence (unavailable).
case_hold_ms() {
  case "$1" in
    vcore-kill) echo 0 ;;
    vcore-stop) echo "$vcore_stop_hold_ms" ;;
    *) echo "" ;;
  esac
}
# ms_to_s <ms>: seconds for sleep, three decimals.
ms_to_s() {
  printf '%d.%03d\n' $(( $1 / 1000 )) $(( $1 % 1000 ))
}

cd "$(dirname "$0")/.."
repo=$(pwd -P)
# The per-prefix lock and the owned loop directory (review r1 B3).
# It sets loop_error, loop_stale and loop_dir_owned; `shellcheck -x` follows it.
# shellcheck source=scripts/crash-test-loopdir.sh disable=SC1091
. "$repo/scripts/crash-test-loopdir.sh"
loop_error="" loop_stale=""
bin_dir=$(cd "${bin_dir:-target/release}" 2> /dev/null && pwd -P) || { echo "crash-test: NOT RUN: no binary directory ${bin_dir:-target/release} (build the release binaries first; this script never builds)"; exit 3; }
data="${NOTELE_DATA:-$HOME/notele-data}"
syn="$data/synvenue"
shot=med-a
venue="$syn/venue/venue.toml"
keyer="$syn/keyer.toml"
clip="${clip:-$syn/$shot/clip.mov}"
run_id=$(date -u +%Y%m%dT%H%M%SZ)
out="${out:-$repo/target/crash-test/$run_id}"
uid=$(id -u)
# Control's commit token (D-068 i): on tmpfs, off the run directory's file
# system, removed with every case's state file and on exit.
state_token="${XDG_RUNTIME_DIR:-/dev/shm}/notele-crash-$prefix.commit"
not_run() { echo "crash-test: NOT RUN: $1"; exit 3; }

# --- before anything starts ----------------------------------------------------
for t in systemctl ffmpeg ffprobe python3 curl awk pgrep ps df flock; do
  command -v "$t" > /dev/null 2>&1 || not_run "$t is not on PATH"
done
if [ "$input" = file ] && [ "$loop_layout" = cycle ]; then
  command -v findmnt > /dev/null 2>&1 || not_run "findmnt is not on PATH (--loop-layout cycle checks that its directory is on tmpfs)"
fi
systemctl --user show-environment > /dev/null 2>&1 || not_run "no user systemd manager for this account (systemctl --user does not answer)"
for b in notele-video notele-supervisor notele-control notele-render; do
  [ -x "$bin_dir/$b" ] || not_run "$bin_dir/$b missing (build: cargo build --release -p notele-engine --features file --bin notele-video --bin notele-supervisor; -p notele-render --features process --bin notele-render; -p notele-api --bin notele-control)"
done
# --rt-fault: a binary built without fault-inject refuses the fault
# settings; asked before anything starts (the baseline's start asks again).
if [ -n "$rt_fault" ]; then
  fp_rc=0
  fp_out=$(bash "$repo/scripts/hil/fault-inject-probe.sh" --bin-dir "$bin_dir" 2>&1) || fp_rc=$?
  [ "$fp_rc" -ne 3 ] || not_run "binaries lack fault-inject: $(tr '\n' ' ' <<< "$fp_out")"
  [ "$fp_rc" -eq 0 ] || not_run "scripts/hil/fault-inject-probe.sh exit $fp_rc: $(tr '\n' ' ' <<< "$fp_out")"
fi
for f in "$venue" "$keyer" "$clip" "$repo/data/sports/basketball.toml"; do
  [ -r "$f" ] || not_run "missing data file $f"
done
ndi_dir=""
if [ "$input" = ndi ]; then
  # The NDI runtime for the sender (this shell) and for the video unit
  # (install-units.sh --ndi-dir writes it into the unit, D-068 g).
  ndi_dir="${NDI_RUNTIME_DIR_V6:-$HOME/ndi}"
  [ -r "$ndi_dir/libndi.so.6" ] || not_run "--input ndi: no NDI runtime at $ndi_dir (libndi.so.6; set NDI_RUNTIME_DIR_V6, docs/RUNBOOK.md §2.5)"
  export NDI_RUNTIME_DIR_V6="$ndi_dir"
  python3 -c 'import gi; gi.require_version("Gst", "1.0"); from gi.repository import Gst' 2> /dev/null \
    || not_run "--input ndi: python3 cannot load GStreamer's Python bindings, which the test sender needs"
  ndi_rc=0
  ndi_out=$("$bin_dir/notele-video" --ndi-list --wait-ms 200 2>&1) || ndi_rc=$?
  [ "$ndi_rc" -eq 0 ] || not_run "--input ndi: notele-video --ndi-list exit $ndi_rc: $(tail -n 1 <<< "$ndi_out") (build it with --features ndi)"
fi
if pgrep -u "$uid" '^notele-' > /dev/null; then
  not_run "notele processes of this user are running: $(pgrep -u "$uid" -a '^notele-' | tr '\n' ';')"
fi
if [ -n "$(systemctl --user list-units 'notele*' --all --no-legend --plain --state=active,activating,deactivating,reloading 2> /dev/null)" ]; then
  not_run "notele units are active for this user: stop them first (systemctl --user list-units 'notele*')"
fi
if [ -n "$(systemctl --user list-unit-files 'notele*' --no-legend 2> /dev/null)" ]; then
  not_run "notele unit files are installed for this user; uninstall them first (scripts/install-units.sh --uninstall)"
fi
if curl -s -m 1 -o /dev/null "http://127.0.0.1:$port/health"; then
  not_run "something answers on port $port: choose another --port"
fi
clip_frames=$(ffprobe -v error -select_streams v:0 -count_packets -show_entries stream=nb_read_packets -of csv=p=0 "$clip" | head -n 1)
[[ "$clip_frames" =~ ^[0-9]+$ ]] && [ "$clip_frames" -gt 0 ] || not_run "ffprobe cannot count the frames of $clip"
nr_cases=$(echo "$cases" | wc -w)
per_round=25    # s: recovery, spacing and the 11 s minimum run, with room
budget_s() { echo $(( $1 + rounds * per_round + 30 )); }  # preroll
idle_budget_s() { echo $(( $1 + idle_s + 30 )); }  # preroll
longest=$(budget_s 150)
case " $cases " in *" idle "*) [ "$(idle_budget_s 150)" -le "$longest" ] || longest=$(idle_budget_s 150) ;; esac
loop_frames=$(( longest * 60000 / 1001 + 600 ))
if [ "$loop_codec" = copy ]; then
  frame_kb=$(( $(wc -c < "$clip") / clip_frames / 1024 + 1 ))
else
  frame_kb=1000   # ProRes HQ of the synthetic clips: about 1 MB a frame
fi
loop_gb=$(( loop_frames * frame_kb / 1048576 + 1 ))
[ "$input" = file ] || loop_gb=0   # NDI: no loop file
disk_loop_gb=$loop_gb
[ "$loop_layout" = stream ] || disk_loop_gb=0   # cycle: the loop is on tmpfs (D-071 c)
mkdir -p "$out"
out=$(cd "$out" && pwd -P)
# A new run starts in an empty directory (review r5 R7): old evidence there
# could pass for this attempt's. --reanalyse reads an old one.
if [ -n "$(ls -A "$out")" ]; then
  echo "crash-test: --out $out is not empty: a new run needs an empty directory (--reanalyse reports an old one again)" >&2
  exit 2
fi
attempt="$run_id-$(python3 -c 'import uuid; print(uuid.uuid4().hex[:12])')"
free_gb=$(df -Pk "$out" | awk 'NR == 2 { print int($4 / 1048576) }')
# The loop (--loop-layout stream only), one case's ProRes output file (about
# 60 MB/s while it runs) and room.
need_gb=$(( disk_loop_gb + longest * 60 / 1024 + 20 ))
if [ "$disk_loop_gb" -gt 0 ]; then
  [ "$free_gb" -ge "$need_gb" ] || not_run "$free_gb GB free under $out; this run needs about $need_gb GB (the looped input and one case's output file); --loop-codec prores needs about a fifth, --loop-layout cycle none for the loop"
else
  [ "$free_gb" -ge "$need_gb" ] || not_run "$free_gb GB free under $out; this run needs about $need_gb GB (one case's output file)"
fi
# One run of a prefix at a time (review r1 B3): the prefix's lock, in the
# same tmpfs root as the loop, held for the whole run by this shell (fd 9;
# background children are started with 9>&-) and released by the cleanup.
# Another run holding it: NOT RUN, nothing deleted.
loop_parent="${XDG_RUNTIME_DIR:-/dev/shm}"
loop_lock "$loop_parent" "$prefix" "run $run_id, out $out" || not_run "$loop_error"
# --loop-layout cycle (D-071 a, c): the loop's directory on tmpfs, never
# anywhere else; room there for the remux and the cycled file at once (both
# exist briefly) plus 64 MB, checked before anything is written. A
# directory of the same prefix is removed only if an earlier run of the
# harness made it (its owner marker and nothing but the harness's files);
# anything else there is NOT RUN, nothing deleted.
loop_file="$out/loop.mov" loop_dir="" stale_loop=""
if [ "$input" = file ] && [ "$loop_layout" = cycle ]; then
  loop_fs=$(findmnt -n -o FSTYPE -T "$loop_parent" 2> /dev/null || true)
  [ "$loop_fs" = tmpfs ] || not_run "--loop-layout cycle: $loop_parent is on ${loop_fs:-no file system findmnt knows}, not tmpfs (D-071 a; --loop-layout stream writes the loop under --out)"
  loop_dir="$loop_parent/notele-crash-$prefix.loop"
  loop_file="$loop_dir/loop.mov"
  loop_clear_stale "$loop_dir" || not_run "--loop-layout cycle: $loop_error"
  [ -z "$loop_stale" ] || stale_loop="input: $loop_stale"
  if [ "$loop_codec" = copy ]; then
    remux_mb=$(( $(stat -c %s "$clip") / 1048576 + 1 ))
  else
    remux_mb=$(( clip_frames * frame_kb / 1024 + 1 ))
  fi
  tmpfs_need_mb=$(( 2 * remux_mb + 64 ))
  tmpfs_free_mb=$(df -Pk "$loop_parent" | awk 'NR == 2 { print int($4 / 1024) }')
  [ "$tmpfs_free_mb" -ge "$tmpfs_need_mb" ] || not_run "$tmpfs_free_mb MB free on tmpfs at $loop_parent; --loop-layout cycle needs about $tmpfs_need_mb MB (twice the clip's remux plus 64 MB, D-071 c)"
fi

# --- the run directory -------------------------------------------------------------
mkdir -p "$out/config" "$out/units" "$out/sock" "$out/gfx" "$out/shows" "$out/cases"
log() { printf '%s %s\n' "$(date -u +%H:%M:%S)" "$*" | tee -a "$out/crash-test.log"; }
log "crash-test: run $run_id, attempt $attempt, $(git -C "$repo" rev-parse --short=12 HEAD 2> /dev/null || echo "revision unknown"), $rounds rounds of: $cases"
log "  out $out; binaries $bin_dir; clip $clip ($clip_frames frames); prefix $prefix; port $port"
[ "$output_kind" = auto ] || log "  output kind $output_kind for every case (forced, D-071 h; the baseline still runs)"
log "  input $input$([ "$input" = ndi ] && echo " (NDI runtime $ndi_dir)"); input trace $([ "$trace" -eq 1 ] && echo "on (<case>/input-trace.csv)" || echo off)"
[ "$rt" = none ] || log "  live-path scheduling: $rt (rtkit SCHED_RR, core $RT_CORE_PRIORITY, render $RT_RENDER_PRIORITY, $([ "$rt_require" = true ] && echo "required: core [rt] require = true, render --rt-require, the first-use shipped settings" || echo "not required: [rt] require = false, no --rt-require"); D-075)"
[ -z "$rt_fault" ] || log "  RT fault (measurement only): $rt_fault, triggered $rt_fault_at_s s into the idle window (<case>/fault-trigger); the baseline carries core mix:sleep:1 and render sleep:1, never triggered"
[ -z "$ndi_reconnect_at_s" ] || log "  planned NDI reconnect (measurement only): the test sender stopped $ndi_reconnect_at_s s into the idle window, started again $ndi_reconnect_gap_s s after the stop"
if [ "$input" = file ]; then
  if [ "$loop_layout" = cycle ]; then
    log "  loop layout cycle (D-071): $loop_file on tmpfs, $tmpfs_free_mb MB free there, about $tmpfs_need_mb MB needed"
  else
    log "  loop layout stream: $loop_file under --out, about $loop_gb GB, eviction sidecar $evict"
  fi
  [ -z "$stale_loop" ] || log "  $stale_loop"
fi
token="$out/control.token"
(umask 077; head -c 24 /dev/urandom | od -An -tx1 | tr -d ' \n' > "$token"; echo >> "$token")
base="http://127.0.0.1:$port"
# The token goes to curl as a config line on stdin, never on its command line.
api() { printf 'header = "Authorization: Bearer %s"\n' "$(head -n 1 "$token")" | curl -s -m 5 --config - "$@"; }
stamp() { "$bin_dir/notele-supervisor" clock; }
# ndi_check <label>: with --input ndi, the run's own sender still runs and
# still sends (review B2); a failure is logged and recorded in
# ndi-source.csv, the run goes on, and the run ends INCOMPLETE.
# Any non-zero exit of the helper (a failed check, or one it could not
# record) sets ndi_failed for the rest of the run (sticky, D-069 f as
# amended) and leaves a marker for --reanalyse; finalise then makes the run
# INCOMPLETE.
ndi_failed=0
ndi_check() {
  [ "$input" = ndi ] || return 0
  local line rc=0
  line=$(python3 "$repo/scripts/crash-test-ndi.py" check --pid "${snd_pid:-0}" --log "$out/ndi-send.csv" \
    --record "$out/ndi-source.csv" --label "$1" 2>&1) || rc=$?
  if [ "$rc" -ne 0 ]; then
    ndi_failed=1
    : > "$out/ndi-check-failed" 2> /dev/null || true
    line="$line [check exit $rc: the run ends INCOMPLETE]"
  fi
  log "  $line"
}

python3 "$repo/scripts/crash-test-report.py" png "$out/gfx/logo.png"
sha=$(python3 -c 'import hashlib, sys; print(hashlib.sha256(open(sys.argv[1], "rb").read()).hexdigest())' "$out/gfx/logo.png")
cat > "$out/gfx/crash-graphics.toml" <<EOF
# written by scripts/crash-test.sh: one image on the floor, inside the
# synthetic $shot shot's evidenced region (as first-use-dryrun.sh).
format = "notele-graphics"
schema_version = 1
sport = "basketball"

[[image]]
id = "logo"
path = "logo.png"
sha256 = "$sha"

[[graphic]]
id = 1301
name = "crash_logo"
plane = "under_foreground"
visible = true
take_fade_frames = 12
shape = "area"
vertices = [
  { x = "-court_half_length_inside + 8 ft", y = "-7 ft" },
  { x = "-court_half_length_inside + 14 ft", y = "-7 ft" },
  { x = "-court_half_length_inside + 14 ft", y = "-2 ft" },
  { x = "-court_half_length_inside + 8 ft", y = "-2 ft" },
]
image = { id = "logo", x_min = "-court_half_length_inside + 8 ft", x_max = "-court_half_length_inside + 14 ft", y_min = "-7 ft", y_max = "-2 ft" }
colour = [0, 0, 0]
opacity = 1
texture_through = 0.2
edge_px = 1.5
EOF
cat > "$out/shows/crash.toml" <<EOF
format = "notele-show"
schema_version = 1
name = "Crash test (synthetic venue)"
sport = "$repo/data/sports/basketball.toml"
preset = "ncaa"
graphics = ["$out/gfx/crash-graphics.toml"]
images = "$out/gfx"
EOF

# write_configs <case dir> <frames> <output kind>
write_configs() {
  local cdir=$1 frames=$2 kind=$3 output
  if [ "$kind" = file ]; then
    output="kind = \"file\"
path = \"$cdir/output.mov\"
codec = \"prores-hq\""
  else
    output='kind = "null"'
  fi
  local input_toml
  if [ "$input" = ndi ]; then
    input_toml="kind = \"ndi\"
source = \"$ndi_src\"
audio_channels = 2"
  else
    input_toml="kind = \"file\"
path = \"$loop_file\""
  fi
  [ "$trace" -eq 0 ] || input_toml="$input_toml
trace = \"$cdir/input-trace.csv\""
  local render_records_arg="" rt_toml="" render_rt_arg=""
  [ "$render_records" -eq 0 ] || render_records_arg=", \"--records\", \"$cdir/render-records.csv\""
  if [ "$rt" != none ]; then
    rt_toml="
[rt]
policy = \"rtkit\"
priority = $RT_CORE_PRIORITY
require = $rt_require"
    # The NDI receiver's own threads (D-075), one step below the core's.
    [ "$input" != ndi ] || rt_toml="$rt_toml
input_threads = [\"ndir:video\", \"ndisrc:src\", \"ndir:conn\"]"
    local req_arg=""
    [ "$rt_require" != true ] || req_arg=', "--rt-require"'
    render_rt_arg=", \"--rt-priority\", \"$RT_RENDER_PRIORITY\"$req_arg, \"--rt-thread\", \"[vkps] Update\", \"--rt-thread\", \"[vkrt] Analysis\""
  fi
  # --rt-fault (D-075 qualification): the idle case's fault on its target,
  # every other case (the baseline) a neutral one on both binaries, whose
  # trigger is never made: a build without fault-inject refuses it at its
  # first start.
  if [ -n "$rt_fault" ]; then
    local core_fault="" render_fault=""
    if [ "$(basename "$cdir")" = idle ]; then
      if [ "$fault_target" = core ]; then core_fault=$fault_spec; else render_fault=$fault_spec; fi
    else
      core_fault="mix:sleep:1" render_fault="sleep:1"
    fi
    [ -z "$core_fault" ] || rt_toml="$rt_toml

[fault]
rt = \"$core_fault\"
trigger = \"$cdir/fault-trigger\""
    [ -z "$render_fault" ] || render_rt_arg="$render_rt_arg, \"--fault-rt\", \"$render_fault\", \"--fault-trigger\", \"$cdir/fault-trigger\""
  fi
  cat > "$out/config/video-1.toml" <<EOF
channel = 1
mode = "realtime"
latency_frames = 4
frames = $frames
shm_prefix = "$prefix"

[input]
$input_toml

[output]
$output

[layers]
source = "ring"

[control]
socket = "$out/sock/video.sock"

[report]
dir = "$cdir/report"
$rt_toml
EOF
  cat > "$out/config/control.toml" <<EOF
format = "notele-control"
schema_version = 1

[api]
bind = "127.0.0.1:$port"
token_file = "$token"

[video_core]
socket = "$out/sock/video.sock"

[render]
socket = "$out/sock/render.sock"

[shows]
dir = "$out/shows"
autoload = "crash"

[status]
shm_prefix = "$prefix"

[state]
file = "$out/control-state.json"
token = "$state_token"

# D-058: the first-use workstation goes live only at the top memory-clock step.
[gpu]
sampler = "nvidia-smi"
min_mem_clock_mhz = 6000
refuse_take = true
settle_ms = 10000
EOF
  cat > "$out/config/supervisor.toml" <<EOF
format = "notele-supervisor"
schema_version = 1
shm_prefix = "$prefix"
channels = [1]
start_grace_ms = 20000
events_file = "$cdir/supervisor-events.jsonl"

[control]
argv = ["$bin_dir/notele-control", "--config", "$out/config/control.toml"]

[render]
argv = ["$bin_dir/notele-render", "--venue", "$venue", "--shot", "$shot", "--keyer", "$keyer", "--control", "$out/sock/render.sock", "--graphics", "$out/gfx/crash-graphics.toml", "--prefix", "{prefix}", "--channel", "{channel}"$render_records_arg$render_rt_arg]
EOF
}

# --- everything is undone on the way out --------------------------------------
sampler_pid=""
rt_sampler_pid=""
sys_pids=""
installed=0
snd_pid=""
cleanup() {
  local rc=$? gone
  # Best effort from here on (review r2, S4): errexit off, so no failed step
  # (a log that cannot be written included) stops the ones after it; the
  # run's exit status is kept. INT and TERM are caught by a no-op, not
  # ignored (review r3, B7): a caught signal goes back to its default in
  # every child, so a signal to the process group still ends a blocked
  # systemctl, tee or rm, and this shell goes on to the next step and the
  # loop directory's release.
  set +e
  trap - EXIT
  trap ':' INT TERM
  if [ "$installed" -eq 1 ]; then
    systemctl --user stop notele.target 'notele-*' > /dev/null 2>&1 || true
  fi
  # The NDI test sender: TERM, up to 3 s, then KILL (a sender whose NDI
  # start failed can block inside GStreamer and never act on TERM).
  if [ -n "$snd_pid" ]; then
    kill "$snd_pid" 2> /dev/null || true
    for _ in $(seq 1 15); do kill -0 "$snd_pid" 2> /dev/null || break; sleep 0.2; done
    kill -KILL "$snd_pid" 2> /dev/null || true
  fi
  [ -n "$sampler_pid" ] && kill "$sampler_pid" 2> /dev/null || true
  # ${...:-}: the loopdir selftest runs cleanup() with only the original
  # variables set (set -u), so the RT sampler's may be unset there.
  [ -n "${rt_sampler_pid:-}" ] && kill "$rt_sampler_pid" 2> /dev/null || true
  for p in $sys_pids; do kill "$p" 2> /dev/null || true; done
  # A process left frozen by a failed round.
  for p in $(pgrep -u "$uid" '^notele-' 2> /dev/null || true); do
    kill -CONT "$p" 2> /dev/null || true
    kill -KILL "$p" 2> /dev/null || true
  done
  if [ "$installed" -eq 1 ]; then
    bash "$repo/scripts/install-units.sh" --uninstall --unit-dir "$out/units" > /dev/null 2>&1 || true
    systemctl --user reset-failed 'notele*' > /dev/null 2>&1 || true
  fi
  rm -f "$out/loop.mov" "$out/clip-prores.mov" "$out"/cases/*/output.mov "$state_token"
  gone=$?
  # This run's loop directory only (if it is still the one it made), then
  # the prefix's lock; logged once both were attempted.
  loop_release
  log "crash-test: ended (exit $rc); units unlinked; input and output files $([ "$gone" -eq 0 ] && echo removed || echo "NOT all removed (rm exit $gone)")${loop_release_note:+; loop directory: $loop_release_note}"
  exit "$rc"
}
trap cleanup EXIT
trap 'exit 143' TERM
trap 'exit 130' INT

# --- per-second system evidence for the whole run (round 4) ---------------------
# Memory and io pressure, reclaim and disk throughput each second on
# CLOCK_MONOTONIC (sys.csv; the report marks any second with memory or io
# "some" pressure above 10 % beside the rounds it overlaps), and vmstat's own
# view (vmstat.log).
mkdir -p "$out/sys"
python3 "$repo/scripts/crash-test-sys.py" sample "$out/sys/sys.csv" --parent $$ 9>&- &
sys_pids="$sys_pids $!"
if command -v vmstat > /dev/null 2>&1; then
  vmstat -t -w 1 > "$out/sys/vmstat.log" 2>&1 9>&- &
  sys_pids="$sys_pids $!"
fi

# --- input -------------------------------------------------------------------------
ndi_src=""
if [ "$input" = ndi ]; then
  # The sender, before the units (D-069 f): the same clip, decoded into
  # memory, sent as a live NDI source until this script exits.
  snd_name="notele-crash-$prefix"
  python3 "$repo/scripts/hil/ndi-test-sender.py" "$clip" "$snd_name" 0 "$out/ndi-send.csv" > "$out/ndi-sender.txt" 2>&1 9>&- &
  snd_pid=$!
  log "input: NDI test sender \"$snd_name\" starting (pid $snd_pid; it decodes the clip first)"
  for _ in $(seq 1 90); do
    kill -0 "$snd_pid" 2> /dev/null || not_run "the NDI test sender stopped: $(tail -n 3 "$out/ndi-sender.txt" | tr '\n' ' ')"
    if grep -q "sending as" "$out/ndi-sender.txt" 2> /dev/null; then
      ndi_src=$("$bin_dir/notele-video" --ndi-list --wait-ms 2000 2> /dev/null | grep -F "($snd_name)" | head -n 1 | cut -f1 || true)
      [ -n "$ndi_src" ] && break
    fi
    sleep 1
  done
  [ -n "$ndi_src" ] || not_run "the NDI test sender never appeared in NDI discovery"
  log "input: NDI source \"$ndi_src\" (1080p59.94 8-bit UYVY, the clip looping); no loop file, no eviction sidecar"
elif [ "$loop_layout" = cycle ]; then
  # D-071: one remux of the clip (or of its ProRes transcode, made here
  # too) on tmpfs, then mov-cycle.py writes the loop next to it: the
  # remux's bytes, unchanged, and a new moov whose loop_frames samples are
  # clip frame k mod clip_frames. The remux and the transcode go as soon as
  # they have been used; the trap removes the directory on every exit.
  t_loop=$SECONDS
  loop_make "$loop_dir" || not_run "--loop-layout cycle: $loop_error"
  src="$clip"
  if [ "$loop_codec" = prores ]; then
    log "input: the clip transcoded to ProRes 422 HQ on tmpfs ($loop_dir)"
    ff_rc=0
    ff_out=$(ffmpeg -hide_banner -loglevel error -nostdin -y -i "$clip" -an -c:v prores_ks -profile:v 3 -pix_fmt yuv422p10le "$loop_dir/clip-prores.mov" 2>&1) || ff_rc=$?
    [ "$ff_rc" -eq 0 ] || not_run "--loop-layout cycle: the ProRes transcode failed (ffmpeg exit $ff_rc): $(tail -n 3 <<< "$ff_out" | tr '\n' ' ')"
    src="$loop_dir/clip-prores.mov"
  fi
  ff_rc=0
  ff_out=$(ffmpeg -hide_banner -loglevel error -nostdin -y -i "$src" -an -c copy "$loop_dir/remux.mov" 2>&1) || ff_rc=$?
  [ "$ff_rc" -eq 0 ] || not_run "--loop-layout cycle: the remux of $src failed (ffmpeg exit $ff_rc): $(tail -n 3 <<< "$ff_out" | tr '\n' ' ')"
  rm -f "$loop_dir/clip-prores.mov"
  mc_rc=0
  mc_out=$(python3 "$repo/scripts/mov-cycle.py" "$loop_dir/remux.mov" "$loop_file" --frames "$loop_frames" 2>&1) || mc_rc=$?
  [ "$mc_rc" -eq 0 ] || not_run "--loop-layout cycle: mov-cycle.py exit $mc_rc: $(tail -n 3 <<< "$mc_out" | tr '\n' ' ')"
  rm -f "$loop_dir/remux.mov"
  loop_bytes=$(stat -c %s "$loop_file")
  loop_made=$loop_frames
  log "input: loop layout cycle: $loop_file, $loop_bytes bytes ($(( loop_bytes / 1048576 )) MB), $loop_made frames over the clip's $clip_frames, made in $((SECONDS - t_loop)) s"
  log "input: $mc_out"
elif [ "$loop_codec" = copy ]; then
  log "input: the clip looped as it is (-c copy) to ${loop_frames} frames (about $loop_gb GB)"
  src="$clip"
else
  log "input: the clip transcoded to ProRes 422 HQ, then looped to ${loop_frames} frames (about $loop_gb GB)"
  ffmpeg -hide_banner -loglevel error -nostdin -y -i "$clip" -an -c:v prores_ks -profile:v 3 -pix_fmt yuv422p10le "$out/clip-prores.mov"
  src="$out/clip-prores.mov"
fi
t_loop=$SECONDS
if [ "$input" = file ] && [ "$loop_layout" = stream ]; then
  ffmpeg -hide_banner -loglevel error -nostdin -y -stream_loop $(( loop_frames / clip_frames + 1 )) -i "$src" -an -c copy "$out/loop.mov"
  # The size from stat, not `wc -c`: uutils' wc (Ubuntu 26.04) reads the
  # whole file, about 15 minutes for a 360 GB loop, filling the page cache
  # with it before the eviction below (t_863c40bd, measured).
  loop_bytes=$(stat -c %s "$out/loop.mov")
  # -stream_loop K plays the clip K + 1 times; counted, not read back (the
  # loop is far larger than memory).
  loop_made=$(( (loop_frames / clip_frames + 2) * clip_frames ))
  log "input: loop layout stream: $(( loop_bytes / 1048576 )) MB written in $((SECONDS - t_loop)) s ($loop_made frames)"
fi
# The streamed loop is far larger than memory and read once front to back.
# Left to the kernel, its pages fill the page cache and every other
# process's memory is reclaimed around them (M4-05 round 4). With --evict on
# (the default) the written loop leaves the cache, and a sidecar drops the
# pages the core has read, 2 s behind the slowest of its descriptors that
# read steadily, every 250 ms, and stops when this shell does (D-068 j,
# review r5 R9). The cycled loop is on tmpfs, whose pages cannot be dropped,
# and its reader seeks back every clip length, so the sidecar's read-offset
# rule has nothing to follow (D-071 d).
if [ "$input" = ndi ]; then
  :
elif [ "$loop_layout" = cycle ]; then
  log "input: --evict $evict does not apply to --loop-layout cycle (tmpfs pages are not dropped, and the reader seeks back every $clip_frames frames): no eviction sidecar"
elif [ "$evict" = on ]; then
  python3 "$repo/scripts/crash-test-sys.py" drop --file "$out/loop.mov"
  python3 "$repo/scripts/crash-test-sys.py" evict --file "$out/loop.mov" --unit notele-video@1.service \
    --out "$out/sys/evict.csv" --frame-bytes $(( frame_kb * 1024 )) --parent $$ 9>&- &
  sys_pids="$sys_pids $!"
  log "input: eviction sidecar on (pid $!): the core's read pages leave the cache 2 s behind its slowest steady reader"
else
  log "input: eviction sidecar off: the loop's pages stay in the page cache as the kernel likes"
fi

# --- units ---------------------------------------------------------------------------
write_configs "$out/cases/baseline" 1 null
installed=1
bash scripts/install-units.sh --bin-dir "$bin_dir" --config-dir "$out/config" --unit-dir "$out/units" ${ndi_dir:+--ndi-dir "$ndi_dir"} --link | tee -a "$out/crash-test.log"

# --- helpers over the sampler's CSV (mono_ns,role,pid,run,state,count,last_frame,at,c0..c15)
# The newest row of <role>: "pid run c9 c10 mono_ns" (empty when none).
last_row() { tail -n 2000 "$1" 2> /dev/null | awk -F, -v r="$2" '$2 == r && $3 != "" { l = $3 " " $4 " " $18 " " $19 " " $1 } END { print l }'; }
unit_pid() { systemctl --user show -p MainPID --value "$1"; }
unit_restarts() { systemctl --user show -p NRestarts --value "$1"; }
etimes() { ps -o etimes= -p "$1" 2> /dev/null | tr -d ' '; }
# The core's mix as its own control socket reports it: true or false.
core_mix() { "$bin_dir/notele-video" --control "$out/sock/video.sock" status 2> /dev/null | awk -F= '$1 == "mix_enabled" { print $2 }'; }
# POST to the API: echoes the HTTP status.
post() { api -o /dev/null -w '%{http_code}' -X POST -H 'Content-Type: application/json' -d '{}' "$base/api/v1$1" || true; }
# control's output mode (GET /api/v1/output).
output_mode() { api "$base/api/v1/output" 2> /dev/null | python3 -c 'import json, sys; print(json.load(sys.stdin).get("mode", ""))' 2> /dev/null || true; }

# up <case dir> [need_full]: start the target and wait until TAKE is
# accepted and (unless need_full is 0: the baseline) the logo is fully on
# air.
take_ready_s=""
# fault_refusal <epoch s>: the first line since then in which the core or a
# render (the supervisor's journal) refused --rt-fault's settings for want
# of fault-inject; empty when none did.
fault_refusal() {
  journalctl --user --since "@$1" -u notele-video@1.service -u notele-supervisor.service --no-pager -o cat 2> /dev/null \
    | grep -m 1 -F "needs a build with --features fault-inject" || true
}
up() {
  local cdir=$1 need_full=${2:-1} t0=$SECONDS e0 h blk code a b i ref t_take tries=0
  e0=$(( $(date +%s) - 1 ))
  systemctl --user start --no-block notele.target
  for i in $(seq 1 300); do
    h=$(api "$base/health" 2> /dev/null || true)
    if [ -n "$h" ]; then
      blk=$(python3 -c 'import json,sys; h=json.load(sys.stdin); print("ready" if h.get("gpu_take_block") is None and h.get("render_connected") else (h.get("gpu_take_block") or "render down"))' <<< "$h" 2> /dev/null || echo "?")
      [ "$blk" = ready ] && break
    fi
    # --rt-fault: a binary without fault-inject refuses its settings at
    # start (and systemd or the supervisor restarts it in a loop): NOT RUN.
    if [ -n "$rt_fault" ] && [ $(( i % 4 )) -eq 0 ]; then
      ref=$(fault_refusal "$e0")
      [ -z "$ref" ] || { : > "$out/fault-inject-refused"; log "  refused: $ref"; not_run "binaries lack fault-inject: $ref"; }
    fi
    sleep 0.5
  done
  if [ -n "$rt_fault" ] && [ "${blk:-}" != ready ]; then
    ref=$(fault_refusal "$e0")
    [ -z "$ref" ] || { : > "$out/fault-inject-refused"; log "  refused: $ref"; not_run "binaries lack fault-inject: $ref"; }
  fi
  [ "${blk:-}" = ready ] || { log "  engine not TAKE-ready after $((SECONDS - t0)) s (last: ${blk:-no answer})"; return 1; }
  take_ready_s=$((SECONDS - t0))
  "$bin_dir/notele-supervisor" sample --prefix "$prefix" --channel 1 --period-ms 10 --out "$cdir/sample.csv" 9>&- &
  sampler_pid=$!
  # A required RT report (--rt rtkit) refuses TAKE with 409 rt_starting
  # while it starts (about 10 s): retried, up to 20 s, and logged. Any other
  # answer is final, as before.
  t_take=$SECONDS
  while :; do
    code=$(api -o "$cdir/take.json" -w '%{http_code}' -X POST -H 'Content-Type: application/json' -d '{}' "$base/api/v1/take" || true)
    if [ "$code" = 409 ] && grep -q '"rt_starting"' "$cdir/take.json" 2> /dev/null && [ $(( SECONDS - t_take )) -lt 20 ]; then
      [ "$tries" -gt 0 ] || log "  TAKE answered 409 rt_starting (a required RT report is starting): retrying for up to 20 s"
      tries=$(( tries + 1 ))
      sleep 0.5
      continue
    fi
    break
  done
  [ "$tries" -eq 0 ] || log "  TAKE: $tries rt_starting refusals over $(( SECONDS - t_take )) s, then answered $code"
  [ "$code" = 200 ] || { log "  TAKE answered $code: $(head -c 300 "$cdir/take.json")"; return 1; }
  if [ "$need_full" -eq 0 ]; then
    log "  up: TAKE ready after $take_ready_s s and taken (the baseline does not wait for the logo)"
    return 0
  fi
  # Fully visible: counter 9 advancing over a second.
  for _ in $(seq 1 60); do
    sleep 0.5
    a=$(last_row "$cdir/sample.csv" ren | cut -d' ' -f3)
    sleep 1
    b=$(last_row "$cdir/sample.csv" ren | cut -d' ' -f3)
    if [ -n "$a" ] && [ -n "$b" ] && [ "$b" -gt "$a" ] && [ $((b - a)) -ge 45 ]; then
      log "  up: TAKE ready after $take_ready_s s, logo fully on air after $((SECONDS - t0)) s"
      return 0
    fi
  done
  log "  the logo never became fully visible (render counter 9 not advancing)"
  return 1
}

# recovered <case dir> <group> <old render pid> <old control pid> <timeout s>
# [<counter 9 at the event>]: the logo fully on air again from a new render
# (control cases: a new control beating; a frozen core, group vcore-stop:
# from any render, 30 fully shown frames past the event).
recovered() {
  local cdir=$1 group=$2 oldr=$3 oldc=$4 limit=$5 c9ev=${6:-0} t0=$SECONDS row pid c9
  while [ $((SECONDS - t0)) -lt "$limit" ]; do
    if [ "$group" = vcore-stop ]; then
      row=$(last_row "$cdir/sample.csv" ren)
      pid=${row%% *}
      c9=$(echo "$row" | cut -d' ' -f3)
      if [ -n "$pid" ] && [ "$pid" != "$oldr" ] && [ "${c9:-0}" -ge 30 ]; then
        return 0
      elif [ -n "$pid" ] && [ "$pid" = "$oldr" ] && [ "${c9:-0}" -ge $((c9ev + 30)) ]; then
        return 0
      fi
    elif [ "$group" = control ]; then
      row=$(last_row "$cdir/sample.csv" ctl)
      pid=${row%% *}
      if [ -n "$pid" ] && [ "$pid" != "$oldc" ] && [ -n "$(pgrep -u "$uid" -x notele-control)" ]; then
        sleep 0.5
        return 0
      fi
    else
      row=$(last_row "$cdir/sample.csv" ren)
      pid=${row%% *}
      c9=$(echo "$row" | cut -d' ' -f3)
      if [ -n "$pid" ] && [ "$pid" != "$oldr" ] && [ "${c9:-0}" -ge 30 ]; then
        return 0
      fi
    fi
    sleep 0.1
  done
  return 1
}

# one_round <case> <round> <case dir>
one_round() {
  local name=$1 k=$2 cdir=$3 group t_ev t_ref target="" oldr oldc vp0 vr0 vp1 vr1 ok note="" ck="" c m v np
  group=${name%%-*}
  [ "$group" = systemctl ] && group=systemd
  oldr=$(pgrep -u "$uid" -x notele-render | head -n 1 || true)
  oldc=$(pgrep -u "$uid" -x notele-control | head -n 1 || true)
  c9ev=$(last_row "$cdir/sample.csv" ren | cut -d' ' -f3)
  [ "$name" = vcore-stop ] && group=vcore-stop
  vp0=$(unit_pid notele-video@1.service)
  vr0=$(unit_restarts notele-video@1.service)
  case "$name" in
    render-kill) target=$oldr; t_ev=$(stamp); kill -KILL "$target" ;;
    render-stop) target=$oldr; t_ev=$(stamp); kill -STOP "$target" ;;
    control-kill) target=$oldc; t_ev=$(stamp); kill -KILL "$target" ;;
    control-stop) target=$oldc; t_ev=$(stamp); kill -STOP "$target" ;;
    supervisor-kill) target=$(unit_pid notele-supervisor.service); t_ev=$(stamp); kill -KILL "$target" ;;
    supervisor-stop) target=$(unit_pid notele-supervisor.service); t_ev=$(stamp); kill -STOP "$target" ;;
    systemctl-restart) t_ev=$(stamp); systemctl --user restart notele-supervisor.service ;;
    systemctl-stop-start)
      t_ev=$(stamp); systemctl --user stop notele-supervisor.service
      sleep 5
      t_ref=$(stamp); systemctl --user start notele-supervisor.service ;;
    systemctl-kill-main) target=$(unit_pid notele-supervisor.service); t_ev=$(stamp); systemctl --user kill -s KILL --kill-whom=main notele-supervisor.service ;;
    vcore-kill) target=$vp0; t_ev=$(stamp); systemctl --user kill -s KILL --kill-whom=main notele-video@1.service ;;
    vcore-stop)
      target=$vp0; t_ev=$(stamp); kill -STOP "$target"
      sleep "$(ms_to_s "$vcore_stop_hold_ms")"
      t_ref=$(stamp); kill -CONT "$target" ;;
    clean-restore)
      target=$oldc
      c=$(post /output/clean); [ "$c" = 200 ] || ck="$ck CLEAN answered $c;"
      [ "$(core_mix)" = false ] || ck="$ck the core's mix was not disabled by CLEAN;"
      "$bin_dir/notele-video" --control "$out/sock/video.sock" mix-on > /dev/null 2>&1 || ck="$ck the core refused mix-on;"
      [ "$(core_mix)" = true ] || ck="$ck the core's mix did not come back on by hand;"
      t_ev=$(stamp); kill -KILL "$target"
      # The new control answering, then a moment for its re-sent MIX_DISABLE.
      for _ in $(seq 1 100); do
        np=$(pgrep -u "$uid" -x notele-control | head -n 1 || true)
        if [ -n "$np" ] && [ "$np" != "$target" ] && [ -n "$(output_mode)" ]; then break; fi
        sleep 0.1
      done
      sleep 0.5
      m=$(output_mode); [ "$m" = clean ] || ck="$ck the restarted control's output is '$m', not clean;"
      v=$(core_mix); [ "$v" = false ] || ck="$ck the core's mix is '$v' after control's restart: the restored CLEAN was not sent again;"
      c=$(post /output/normal); [ "$c" = 200 ] || ck="$ck NORMAL answered $c;"
      v=$(core_mix); [ "$v" = true ] || ck="$ck the core's mix is '$v' after NORMAL;"
      m=$(output_mode); [ "$m" = normal ] || ck="$ck the output is '$m' after NORMAL;"
      group=control ;;
  esac
  t_ref=${t_ref:-$t_ev}
  ok=1
  if [ -n "$ck" ]; then
    ok=0
    note="${ck# }"
  fi
  if ! recovered "$cdir" "$group" "$oldr" "$oldc" 20 "${c9ev:-0}"; then
    ok=0
    note="${note:+$note; }not recovered within 20 s"
  fi
  # A frozen target the supervisor did not kill is released, so the next
  # round starts from a running engine (and the round fails on its numbers).
  if [ -n "$target" ] && [ "$(ps -o stat= -p "$target" 2> /dev/null | cut -c1)" = T ]; then
    kill -CONT "$target" 2> /dev/null || true
    note="${note:+$note; }pid $target still stopped after recovery wait"
  fi
  sleep 6   # the analysis window runs to 5 s after the event
  vp1=$(unit_pid notele-video@1.service)
  vr1=$(unit_restarts notele-video@1.service)
  echo "$name,$k,$t_ev,$t_ref,${target:-},${oldr:-},${oldc:-},$vp0,$vr0,$vp1,$vr1,$ok,$attempt,${note:-}" >> "$cdir/rounds-raw.csv"
  log "  $name round $k: recovered $([ "$ok" -eq 1 ] && echo yes || echo NO)${note:+ ($note)}; core pid $vp0 -> $vp1, restarts $vr0 -> $vr1"
}

# --- the idle window's timed steps (D-075 qualification; measurement only) ------
# wait_until <t0 ns> <offset ms>: sleep until CLOCK_MONOTONIC t0 + offset.
wait_until() {
  local now ms
  now=$(stamp)
  ms=$(( ($1 + $2 * 1000000 - now) / 1000000 ))
  [ "$ms" -le 0 ] || sleep "$(ms_to_s "$ms")"
}
# watchdog_show <case dir> <label>: the supervisor unit's restarts and
# watchdog, appended to <case>/supervisor-watchdog.txt.
watchdog_show() {
  [ "$rt" != none ] || return 0
  { echo "label=$2"; echo "mono_ns=$(stamp)"
    systemctl --user show notele-supervisor.service -p NRestarts -p WatchdogUSec -p WatchdogTimestampMonotonic 2>&1 || true
    echo; } >> "$1/supervisor-watchdog.txt"
}
# rt_watch_start / rt_watch_end <case dir>: the idle window's RT sampler
# (scripts/hil/rt-sampler.py: rt-threads.csv, rt-state.jsonl,
# control-latency.csv), the sched snapshots (rt-sched.csv) and the
# watchdog lines at the window's ends.
rt_watch_start() {
  [ "$rt" != none ] || return 0
  watchdog_show "$1" idle-start
  python3 "$repo/scripts/hil/rt-sampler.py" sched --out "$1/rt-sched.csv" --label start --uid "$uid" \
    || log "  rt-sampler.py sched failed (exit $?)"
  python3 "$repo/scripts/hil/rt-sampler.py" watch --dir "$1" --port "$port" --token-file "$token" --uid "$uid" \
    --parent $$ --max-s $(( idle_s + 120 )) > "$1/rt-sampler.txt" 2>&1 9>&- &
  rt_sampler_pid=$!
  log "  RT sampler on (pid $rt_sampler_pid): rt-threads.csv, rt-state.jsonl, control-latency.csv"
}
rt_watch_end() {
  [ "$rt" != none ] || return 0
  if [ -n "$rt_sampler_pid" ]; then
    kill "$rt_sampler_pid" 2> /dev/null || true
    wait "$rt_sampler_pid" 2> /dev/null || true
    rt_sampler_pid=""
  fi
  python3 "$repo/scripts/hil/rt-sampler.py" sched --out "$1/rt-sched.csv" --label end --uid "$uid" \
    || log "  rt-sampler.py sched failed (exit $?)"
  watchdog_show "$1" idle-end
}
# fire_fault <case dir> <t0 ns>: --rt-fault's trigger, its time first.
fire_fault() {
  local tn
  tn=$(stamp)
  : > "$1/fault-trigger"
  { echo "target=$fault_target"; echo "thread=$fault_thread"; echo "mode=$fault_mode"; echo "ms=$fault_ms"
    echo "for_ms=$fault_for_ms"; echo "spec=$rt_fault"; echo "at_s=$rt_fault_at_s"; echo "idle_start_ns=$2"
    echo "trigger_ns=$tn"; echo "trigger=$1/fault-trigger"; } > "$1/fault.txt"
  log "  case idle: RT fault $rt_fault triggered $(( (tn - $2) / 1000000 )) ms into the window (fault.txt)"
}
# sender_gone <pid>: the process has ended (a zombie counts as ended).
sender_gone() {
  local st
  st=$(ps -o stat= -p "$1" 2> /dev/null | cut -c1)
  [ -z "$st" ] || [ "$st" = Z ]
}
# ndi_reconnect <case dir> <t0 ns>: the planned sender gap. A check just
# before it and one once the restarted sender's log grows, both ordinary
# (a sender that does not come back fails the second, sticky); no check
# inside the gap.
ndi_reconnect() {
  local cdir=$1 f="$1/ndi-reconnect.txt" t_stop t_gone t_start t_send="" old=$snd_pid rows0 rows
  ndi_check "case idle: before the planned NDI reconnect"
  rows0=$(wc -l < "$out/ndi-send.csv" 2> /dev/null || echo 0)
  t_stop=$(stamp)
  kill "$old" 2> /dev/null || true
  for _ in $(seq 1 15); do sender_gone "$old" && break; sleep 0.2; done
  sender_gone "$old" || kill -KILL "$old" 2> /dev/null || true
  wait "$old" 2> /dev/null || true
  t_gone=$(stamp)
  snd_pid=""
  log "  case idle: planned NDI reconnect: sender pid $old stopped $(( (t_stop - $2) / 1000000 )) ms into the window, gone after $(( (t_gone - t_stop) / 1000000 )) ms"
  wait_until "$t_stop" $(( ndi_reconnect_gap_s * 1000 ))
  t_start=$(stamp)
  python3 "$repo/scripts/hil/ndi-test-sender.py" "$clip" "$snd_name" 0 "$out/ndi-send.csv" append > "$out/ndi-sender-reconnect.txt" 2>&1 9>&- &
  snd_pid=$!
  for _ in $(seq 1 900); do
    sender_gone "$snd_pid" && break
    if [ -z "$t_send" ] && grep -q "sending as" "$out/ndi-sender-reconnect.txt" 2> /dev/null; then t_send=$(stamp); fi
    rows=$(wc -l < "$out/ndi-send.csv" 2> /dev/null || echo 0)
    [ -z "$t_send" ] || [ "$rows" -le "$rows0" ] || break
    sleep 0.1
  done
  { echo "at_s=$ndi_reconnect_at_s"; echo "gap_s=$ndi_reconnect_gap_s"; echo "idle_start_ns=$2"; echo "old_pid=$old"
    echo "new_pid=$snd_pid"; echo "stop_ns=$t_stop"; echo "gone_ns=$t_gone"; echo "start_ns=$t_start"; echo "sending_ns=$t_send"
    echo "name=$snd_name"; } > "$f"
  log "  case idle: planned NDI reconnect: sender restarted (pid $snd_pid) $(( (t_start - t_stop) / 1000000 )) ms after the stop$([ -n "$t_send" ] && echo ", sending after $(( (t_send - t_start) / 1000000 )) ms" || echo ", NOT seen sending")"
  # Give the newest frame time to land (the check wants one under 2 s old
  # and a log grown since the check before the gap).
  sleep 1
  ndi_check "case idle: after the planned NDI reconnect"
}

# run_case <name> <frames> <output kind>: one bring-up, the rounds, the end.
run_case() {
  local name=$1 frames=$2 kind=$3 cdir="$out/cases/$1" t_start t_end k s gap group
  mkdir -p "$cdir/report"
  echo "case,round,t_event_ns,t_ref_ns,target_pid,render_pid,control_pid,core_pid_before,core_nrestarts_before,core_pid_after,core_nrestarts_after,recovered,attempt,note" > "$cdir/rounds-raw.csv"
  write_configs "$cdir" "$frames" "$kind"
  rm -f "$out/control-state.json" "$state_token"
  log "case $name: $frames frames ($(( frames * 1001 / 60000 )) s), output $kind"
  t_start=$SECONDS
  t_end=$(( SECONDS + frames * 1001 / 60000 ))
  echo "$name $frames $kind $(stamp)" > "$cdir/case.txt"
  [ "$name" != idle ] || watchdog_show "$cdir" before-start
  if ! up "$cdir" "$([ "$name" = baseline ] && echo 0 || echo 1)"; then
    echo "up_failed" >> "$cdir/case.txt"
    echo "up_failed $attempt" > "$cdir/complete"
    systemctl --user stop notele.target > /dev/null 2>&1 || true
    [ -n "$sampler_pid" ] && kill "$sampler_pid" 2> /dev/null || true
    sampler_pid=""
    return 1
  fi
  ndi_check "case $name: bring-up"
  group=${name%%-*}
  if [ "$name" = idle ]; then
    # No event: one window of idle_s seconds, recorded like a round.
    vp0=$(unit_pid notele-video@1.service)
    vr0=$(unit_restarts notele-video@1.service)
    t0i=$(stamp)
    rt_watch_start "$cdir"
    log "  case idle: ${idle_s} s with nothing happening$([ -n "$rt_fault$ndi_reconnect_at_s" ] && echo " but the measurement steps asked for")"
    # Timed steps from the window's start: every 30 s and at its end an NDI
    # run checks its sender (a file run only waits); --rt-fault's trigger
    # and --ndi-reconnect-at-s's planned gap at their seconds. In order,
    # each when its time has come: a step due during the reconnect runs
    # after it.
    steps=""
    for (( s = 30; s < idle_s; s += 30 )); do steps="$steps $s:check"; done
    [ -z "$rt_fault" ] || steps="$steps $rt_fault_at_s:fault"
    [ -z "$ndi_reconnect_at_s" ] || steps="$steps $ndi_reconnect_at_s:reconnect"
    steps="$steps $idle_s:check"
    for st in $(tr ' ' '\n' <<< "$steps" | sed '/^$/d' | sort -s -t: -k1,1n); do
      wait_until "$t0i" $(( ${st%%:*} * 1000 ))
      case "${st#*:}" in
        check) ndi_check "case idle: ${st%%:*} s into the window" ;;
        fault) fire_fault "$cdir" "$t0i" ;;
        reconnect) ndi_reconnect "$cdir" "$t0i" ;;
      esac
    done
    t1i=$(stamp)
    rt_watch_end "$cdir"
    if [ -n "$rt_fault" ]; then
      # The monitor removes the trigger when it arms the fault (one shot).
      echo "trigger_left_at_end=$([ -e "$cdir/fault-trigger" ] && echo 1 || echo 0)" >> "$cdir/fault.txt"
    fi
    vp1=$(unit_pid notele-video@1.service)
    vr1=$(unit_restarts notele-video@1.service)
    echo "idle,1,$t0i,$t1i,,$(pgrep -u "$uid" -x notele-render | head -n 1 || true),$(pgrep -u "$uid" -x notele-control | head -n 1 || true),$vp0,$vr0,$vp1,$vr1,1,$attempt," >> "$cdir/rounds-raw.csv"
  elif [ "$name" != baseline ]; then
    for k in $(seq 1 "$rounds"); do
      # Random 2 to 4 s after recovery; render and control only once the
      # child has run 11 s (SPEC §3.3: a run of 10 s resets the back-off).
      s=$(( 2000 + RANDOM % 2001 ))
      sleep "$(printf '%d.%03d' $((s / 1000)) $((s % 1000)))"
      if [ "$group" = render ] || [ "$group" = control ] || [ "$group" = clean ]; then
        p=$(pgrep -u "$uid" -x "notele-$([ "$group" = clean ] && echo control || echo "$group")" | head -n 1 || true)
        while [ -n "$p" ] && [ "$(etimes "$p")" -lt 11 ] 2> /dev/null; do sleep 0.2; done
      fi
      if [ $(( t_end - SECONDS )) -lt "$per_round" ]; then
        log "  case $name: the core's frame budget is nearly used up; rounds $k to $rounds NOT RUN"
        echo "rounds_not_run $k" >> "$cdir/case.txt"
        break
      fi
      ndi_check "case $name: before round $k"
      one_round "$name" "$k" "$cdir"
    done
  fi
  # The core runs to the end of its budget and writes frames.csv. A killed
  # core's records are lost with it, and the restarted one would run a
  # whole budget more: vcore-kill uses the sampler alone.
  if [ "$name" = vcore-kill ]; then
    log "  case $name: the killed cores wrote no frames.csv; the sampler has the output times"
  elif [ "$name" = idle ] && [ "$fault_target" = core ] && [ "${vr1:-}" != "${vr0:-}" ]; then
    log "  case $name: the core restarted in the window ($vr0 -> $vr1 restarts; the RT fault's kill): its frames.csv died with it and the new core would run a whole budget, so it is not waited for; the sampler has the output times"
  else
    log "  case $name: waiting for the core to end its run ($(( t_end - SECONDS )) s) and write frames.csv"
    while [ ! -s "$cdir/report/frames.csv" ] && [ $SECONDS -lt $(( t_end + 90 )) ]; do sleep 1; done
  fi
  ndi_check "case $name: end"
  sleep 2
  systemctl --user stop notele.target > /dev/null 2>&1 || true
  [ -n "$sampler_pid" ] && kill "$sampler_pid" 2> /dev/null || true
  wait "$sampler_pid" 2> /dev/null || true
  sampler_pid=""
  rm -f "$cdir/output.mov"
  journalctl --user --since "@$(( $(date +%s) - SECONDS + t_start ))" -u notele-supervisor.service -u notele-video@1.service \
    -u notele-gpu-preflight.service -u notele-gpu-keepalive.service --no-pager > "$cdir/journal.txt" 2>&1 || true
  # The same as JSON: its __MONOTONIC_TIMESTAMP is CLOCK_MONOTONIC, the
  # clock of every event here (the watchdog's kill time, review r3 F6).
  journalctl --user --since "@$(( $(date +%s) - SECONDS + t_start ))" -u notele-supervisor.service -o json \
    --no-pager > "$cdir/journal.json" 2> /dev/null || true
  # --rt: the core's and the supervisor's (with the renders' stderr)
  # journal as JSON, for the `rt:` lines and systemd's process exits on
  # CLOCK_MONOTONIC (scripts/hil/rt-fault-report.py).
  if [ "$rt" != none ]; then
    journalctl --user --since "@$(( $(date +%s) - SECONDS + t_start ))" -u notele-video@1.service -u notele-supervisor.service \
      -o json --no-pager > "$cdir/journal-rt.json" 2> /dev/null || true
    watchdog_show "$cdir" after-stop
  fi
  [ -s "$cdir/report/frames.csv" ] || log "  case $name: no frames.csv (the analysis falls back to the sampler)"
  # Every non-valid frame and the core's no-signal counter, not only ring
  # misses (review B2): <case>/input-signal.txt and the log.
  [ "$input" != ndi ] || log "  $(python3 "$repo/scripts/crash-test-ndi.py" signals "$cdir" 2>&1)"
  if [ "$trace" -eq 1 ]; then
    if [ -s "$cdir/input-trace.csv" ]; then
      local fargs=()
      [ ! -s "$cdir/report/frames.csv" ] || fargs=(--frames "$cdir/report/frames.csv")
      python3 "$repo/scripts/input-trace-report.py" "$cdir/input-trace.csv" "${fargs[@]}" \
        --out "$cdir/input-trace-report.txt" --json "$cdir/input-trace-report.json" \
        || log "  case $name: input-trace-report.py failed (exit $?)"
      log "  case $name: input trace: $(grep -m 1 '^events:' "$cdir/input-trace-report.txt" 2> /dev/null || echo 'no report')"
    else
      log "  case $name: no input trace written"
    fi
  fi
  echo "take_ready_s ${take_ready_s:-}" >> "$cdir/case.txt"
  echo "done $attempt" > "$cdir/complete"
  # Wait until nothing of ours runs before the next case.
  for _ in $(seq 1 50); do pgrep -u "$uid" '^notele-' > /dev/null || break; sleep 0.2; done
  return 0
}

# --- the run's inventory, before the first case (review r3 F8) ------------------------
case_targets=""
case_holds=""
for c in $cases; do
  case_targets="${case_targets:+$case_targets,}$c=$(case_target "$c")"
  h=$(case_hold_ms "$c")
  [ -n "$h" ] && case_holds="${case_holds:+$case_holds,}$c=$h"
done
# The loop as made (D-071 d): its layout, bytes, frames and whether its
# directory is on tmpfs (findmnt's answer; empty when it cannot say). NDI:
# none of them.
m_layout="" m_tmpfs=""
if [ "$input" = file ]; then
  m_layout=$loop_layout
  m_tmpfs=$(findmnt -n -o FSTYPE -T "$(dirname "$loop_file")" 2> /dev/null || true)
fi
python3 - "$out/manifest.json" "$rounds" "$(git -C "$repo" rev-parse HEAD 2> /dev/null || echo unknown)" "$bin_dir" "$attempt" "$input" "$trace" "$case_targets" "$case_holds" \
  "$m_layout" "${loop_bytes:-}" "${loop_made:-}" "$m_tmpfs" $cases <<'PYEOF'
import datetime, hashlib, json, os, sys
path, rounds, head, bins, attempt, input_kind, trace, targets, holds, cases = sys.argv[1], int(sys.argv[2]), sys.argv[3], sys.argv[4], sys.argv[5], sys.argv[6], sys.argv[7] == "1", sys.argv[8], sys.argv[9], sys.argv[14:]
layout, loop_bytes, loop_frames, loop_fs = sys.argv[10:14]
loop = {"loop_layout": layout or None, "loop_bytes": int(loop_bytes) if loop_bytes else None,
        "loop_frames": int(loop_frames) if loop_frames else None, "loop_on_tmpfs": (loop_fs == "tmpfs") if loop_fs else None}
case_targets = dict(t.split("=", 1) for t in targets.split(",") if "=" in t)
case_holds_ms = {k: int(v) for k, v in (t.split("=", 1) for t in holds.split(",") if "=" in t)}
sha = {}
for b in ("notele-video", "notele-supervisor", "notele-control", "notele-render"):
    with open(os.path.join(bins, b), "rb") as f:
        sha[b] = hashlib.sha256(f.read()).hexdigest()
with open(path, "w") as f:
    json.dump({"cases": cases, "rounds": rounds, "attempt": attempt, "case_rounds": {"idle": 1}, "head": head, "binaries": sha,
               "input_kind": input_kind, "input_trace": trace, "case_targets": case_targets, "case_holds_ms": case_holds_ms, **loop,
               "start": datetime.datetime.now(datetime.timezone.utc).isoformat()}, f, indent=1)
PYEOF
# The RT options (D-075), measurement only: which scheduling, whether
# required, the fault and the planned NDI gap (null when not asked for).
python3 - "$out/manifest.json" "$rt" "$rt_require" "$rt_fault" "$fault_target" "$rt_fault_at_s" "$ndi_reconnect_at_s" "$ndi_reconnect_gap_s" <<'PYEOF'
import json, os, sys
path, rt, req, fault, target, at_s, rc_at, rc_gap = sys.argv[1:9]
with open(path) as f:
    m = json.load(f)
m["rt"] = rt
m["rt_required"] = None if rt == "none" else req == "true"
m["rt_fault"] = {"spec": fault, "target": target, "at_s": int(at_s),
                 "baseline_probe": {"core": "mix:sleep:1", "render": "sleep:1"}} if fault else None
m["ndi_reconnect"] = {"at_s": int(rc_at), "gap_s": int(rc_gap)} if rc_at else None
with open(path + ".tmp", "w") as f:
    json.dump(m, f, indent=1)
os.replace(path + ".tmp", path)
PYEOF
log "manifest: $(python3 -c 'import json, sys; m = json.load(open(sys.argv[1])); print(len(m["cases"]), "cases x", m["rounds"], "rounds at", m["head"][:12])' "$out/manifest.json")"

# --- baseline: decides the output kind -------------------------------------------------
baseline_frames=$(( 90 * 60000 / 1001 ))
run_case baseline "$baseline_frames" file || { log "crash-test: the baseline did not come up; see $out/cases/baseline"; exit 4; }
kind=$(python3 "$repo/scripts/crash-test-report.py" baseline "$out/cases/baseline" || true)
# Line 1 starts "file" only when the baseline kept time and the render's
# layer was used on at least 80 % of its frames (D-073 a); "null" says why.
case "$kind" in
  file*) out_kind=file ;;
  *) out_kind=null ;;
esac
# --output-kind null or file (D-071 h): that kind for every case, the
# baseline's verdict kept as line 1 of output-kind.txt, as with auto.
if [ "$output_kind" = auto ]; then
  out_kind_source=baseline
  log "baseline: $kind -> every case's output is $out_kind"
  echo "$kind" > "$out/output-kind.txt"
else
  out_kind=$output_kind out_kind_source=forced
  log "baseline: $kind; --output-kind $output_kind -> every case's output is $out_kind (forced, D-071 h)"
  printf '%s\nforced: %s (--output-kind %s, D-071 h)\n' "$kind" "$out_kind" "$output_kind" > "$out/output-kind.txt"
fi
# The kind used and where it came from, into the manifest written before
# the baseline (D-071 h).
python3 - "$out/manifest.json" "$out_kind" "$out_kind_source" <<'PYEOF'
import json, os, sys
path, kind, source = sys.argv[1:4]
with open(path) as f:
    m = json.load(f)
m["output_kind"], m["output_kind_source"] = kind, source
with open(path + ".tmp", "w") as f:
    json.dump(m, f, indent=1)
os.replace(path + ".tmp", path)
PYEOF
preroll=$(( ${take_ready_s:-60} + 45 ))
[ "$preroll" -le 150 ] || preroll=150

infra=0
for c in $cases; do
  b=$(budget_s "$preroll")
  [ "$c" != idle ] || b=$(idle_budget_s "$preroll")
  run_case "$c" $(( b * 60000 / 1001 )) "$out_kind" || { log "  case $c did not come up"; infra=1; }
done

rc=0
ndi_check "before the report"
python3 "$repo/scripts/crash-test-report.py" analyse "$out" || rc=$?
# The run's RT options (D-075), measurement only, above the verdict line.
python3 "$repo/scripts/hil/rt-fault-report.py" --summary-note "$out" > /dev/null || log "  rt-fault-report.py --summary-note failed (exit $?)"
# An NDI sender that died or stalled at any check makes the run INCOMPLETE
# (review B2, D-069 f as amended): its verdict line goes last in summary.txt.
python3 "$repo/scripts/crash-test-ndi.py" finalise "$out" --runner-failed "$ndi_failed" > /dev/null || { [ "$rc" -ne 0 ] || rc=4; }
cat "$out/summary.txt" 2> /dev/null | tee -a "$out/crash-test.log" || true
if [ "$rc" -eq 0 ] && [ "$infra" -eq 1 ]; then rc=4; fi
exit "$rc"
