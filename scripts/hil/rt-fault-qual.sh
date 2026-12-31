#!/usr/bin/env bash
# scripts/hil/rt-fault-qual.sh: the D-075 real-time fault qualification
# matrix (review R5): a controlled, non-show run of the live path's RT
# CPU watchdog (RLIMIT_RTTIME soft SIGXCPU, hard SIGKILL) and its recovery,
# a genuinely sleeping wait against a CPU-bound one, normal-priority
# control's responsiveness beside a long RT duty cycle, and an NDI
# reconnect with RT input threads. Measurement only: no gate, threshold or
# round's verdict reads it; core deaths are T-VCORE (reported, no
# threshold), never T-CRASH.
#
# Linux with a user systemd manager and a local session (rtkit answers only
# those), release binaries built with --features fault-inject (notele-video
# also with ndi; notele-render with process), the NDI runtime and the
# synthetic venue, as scripts/crash-test.sh --input ndi needs them.
#
# Each case is one scripts/crash-test.sh --rounds 1 --systemd --input ndi
# --only idle --idle-s 60 --output-kind null --render-records --rt rtkit
# run into <out>/<case>, then scripts/hil/rt-fault-report.py on it
# (<out>/<case>/rt-fault-report.txt and .json):
#   render-spin    --rt-fault render:spin:300        SIGXCPU, then the kill;
#                                                    the supervisor restarts it
#   core-spin      --rt-fault core:mix:spin:300      SIGXCPU, then the kill;
#                                                    systemd restarts it (T-VCORE)
#   core-sleep     --rt-fault core:mix:sleep:500     a blocking wait: neither
#   render-sleep   --rt-fault render:sleep:150       a blocking wait: neither
#   core-duty      --rt-fault core:mix:duty:90:30000 90 ms bursts for 30 s:
#                                                    neither; control's latency
#   ndi-reconnect  --ndi-reconnect-at-s 20           no fault; the receiver's
#                                                    new threads granted again
# Before each case no notele process of the account may run (up to 30 s
# for one to end). <out>/qual-summary.txt and .json hold every case's
# crash-test exit, the report's expected/observed/matches and its numbers.
#
# Usage: scripts/hil/rt-fault-qual.sh --bin-dir <dir> --port <n> --prefix <p>
#          --out <dir> [--only <case,...>] [--clip <clip.mov>]
# Exit: 0 every case ran and matched its expectation; 1 a case ran and did
# not match (its report says why); 2 usage (a non-empty --out included);
# 3 NOT RUN (not Linux, binaries that lack fault-inject, a case
# crash-test.sh did not run): the matrix stops there; 4 a case's harness
# failed (crash-test exit 4 or another, no report) or a notele process did
# not go away before a case.
set -euo pipefail

here=$(cd "$(dirname "$0")" && pwd -P)
repo=$(cd "$here/../.." && pwd -P)
# The harness; RT_FAULT_QUAL_CRASH_TEST replaces it for the selftest only
# (scripts/hil/rt-fault-report-selftest.py).
crash_test=${RT_FAULT_QUAL_CRASH_TEST:-$repo/scripts/crash-test.sh}
all_cases="render-spin core-spin core-sleep render-sleep core-duty ndi-reconnect"
bin_dir="" port="" prefix="" out="" only="" clip=""
while [ $# -gt 0 ]; do
  case "$1" in
    --bin-dir) bin_dir="$2"; shift 2 ;;
    --port) port="$2"; shift 2 ;;
    --prefix) prefix="$2"; shift 2 ;;
    --out) out="$2"; shift 2 ;;
    --only) only="$2"; shift 2 ;;
    --clip) clip="$2"; shift 2 ;;
    -h|--help) awk 'NR > 1 && /^set -euo/ { exit } NR > 1' "$0"; exit 0 ;;
    *) echo "rt-fault-qual: unknown argument: $1" >&2; exit 2 ;;
  esac
done
[ -n "$bin_dir" ] && [ -n "$port" ] && [ -n "$prefix" ] && [ -n "$out" ] \
  || { echo "rt-fault-qual: --bin-dir, --port, --prefix and --out are required" >&2; exit 2; }
[[ "$port" =~ ^[0-9]+$ ]] || { echo "rt-fault-qual: --port needs a number" >&2; exit 2; }
[[ "$prefix" =~ ^[a-z0-9]{1,8}$ ]] || { echo "rt-fault-qual: --prefix: 1 to 8 of [a-z0-9]" >&2; exit 2; }
cases=""
for c in $(tr ',' ' ' <<< "${only:-$all_cases}"); do
  case " $all_cases " in
    *" $c "*) cases="${cases:+$cases }$c" ;;
    *) echo "rt-fault-qual: --only: one or more of $all_cases, comma separated" >&2; exit 2 ;;
  esac
done
# case_args <case>: crash-test.sh's arguments for the case.
case_args() {
  case "$1" in
    render-spin) echo "--rt-fault render:spin:300" ;;
    core-spin) echo "--rt-fault core:mix:spin:300" ;;
    core-sleep) echo "--rt-fault core:mix:sleep:500" ;;
    render-sleep) echo "--rt-fault render:sleep:150" ;;
    core-duty) echo "--rt-fault core:mix:duty:90:30000" ;;
    ndi-reconnect) echo "--ndi-reconnect-at-s 20" ;;
  esac
}
if [ -e "$out" ] && [ -n "$(ls -A "$out" 2> /dev/null)" ]; then
  echo "rt-fault-qual: --out $out is not empty: a new matrix needs an empty directory" >&2
  exit 2
fi
mkdir -p "$out"
out=$(cd "$out" && pwd -P)
log() { printf '%s %s\n' "$(date -u +%H:%M:%S)" "$*" | tee -a "$out/qual.log"; }
: > "$out/qual-cases.tsv"

# finish <exit> [<NOT RUN reason>]: qual-summary.txt and .json from every
# case's record and report, then exit.
finish() {
  python3 - "$out" "$1" "${2:-}" "$cases" "$(git -C "$repo" rev-parse HEAD 2> /dev/null || echo unknown)" <<'PYEOF' || true
import json, os, sys
out, code, not_run, asked, head = sys.argv[1], int(sys.argv[2]), sys.argv[3], sys.argv[4].split(), sys.argv[5]
rows = []
with open(os.path.join(out, "qual-cases.tsv")) as f:
    for line in f:
        p = line.rstrip("\n").split("\t")
        if len(p) == 5:
            rows.append(dict(zip(("case", "args", "crash_test_exit", "report_exit", "note"), p)))
cases = []
for r in rows:
    rep = None
    try:
        with open(os.path.join(out, r["case"], "rt-fault-report.json")) as f:
            rep = json.load(f)
    except (OSError, ValueError):
        pass
    c = {"case": r["case"], "args": r["args"], "crash_test_exit": int(r["crash_test_exit"]) if r["crash_test_exit"].lstrip("-").isdigit() else None,
         "report_exit": int(r["report_exit"]) if r["report_exit"].lstrip("-").isdigit() else None, "note": r["note"] or None,
         "matches": rep["matches"] if rep else None}
    if rep:
        c.update({k: rep.get(k) for k in ("expected", "observed", "why_not", "warning_to_kill_ms", "recovery", "control_latency", "supervisor", "ndi_reconnect")})
        c["sigxcpu_after_trigger_ms"] = [x["after_trigger_ms"] for x in rep.get("sigxcpu", [])]
        c["death"] = rep.get("death")
        c["rt_state_transitions"] = len(rep.get("rt_state", {}).get("transitions", []))
    cases.append(c)
done = {c["case"] for c in cases}
summary = {"head": head, "exit": code, "not_run": not_run or None, "cases_asked": asked,
           "cases_not_reached": [c for c in asked if c not in done], "cases": cases,
           "measurement_only": True, "core_deaths": "T-VCORE (reported, no threshold), never T-CRASH"}
with open(os.path.join(out, "qual-summary.json"), "w") as f:
    json.dump(summary, f, indent=1)


def ms(v):
    return "-" if v is None else f"{v:.1f}"


def lat(cl):
    if not cl:
        return "control latency unavailable"
    parts = []
    for k in ("before", "during", "after_5s", "window"):
        s = cl.get(k)
        if isinstance(s, dict) and s.get("n"):
            parts.append(f"{k} p99 {ms(s['p99'])} max {ms(s['max'])}")
    return "control /health ms: " + (", ".join(parts) or "no sample")


lines = [f"rt-fault-qual: D-075 RT fault qualification at {head[:12]} (measurement only: no gate or verdict reads it; "
         "core deaths are T-VCORE, reported with no threshold, never T-CRASH)"]
if not_run:
    lines.append(f"NOT RUN: {not_run}")
for c in cases:
    lines.append(f"{c['case']:14} {c['args']:36} crash-test exit {c['crash_test_exit']}, matches {('yes' if c['matches'] else 'no') if c['matches'] is not None else 'no report'}"
                 + (f" ({c['note']})" if c["note"] else ""))
    if c["matches"] is None:
        continue
    lines.append(f"{'':16}expected: {c['expected']['text']}")
    if c["why_not"]:
        lines.append(f"{'':16}why not: {'; '.join(c['why_not'])}")
    d = c.get("death")
    lines.append(f"{'':16}SIGXCPU {len(c['sigxcpu_after_trigger_ms'])}" + (f" (first {ms(c['sigxcpu_after_trigger_ms'][0])} ms after the trigger)" if c["sigxcpu_after_trigger_ms"] else "")
                 + (f", death {d['process']} signal {d['signal']} {ms(d['after_trigger_ms'])} ms after the trigger, killed by {d.get('killer')}" if d else ", no death")
                 + (f", SIGXCPU to kill {ms(c['warning_to_kill_ms'])} ms" if c["warning_to_kill_ms"] is not None else ""))
    r = c.get("recovery")
    if r and "spawn_ms" in r:
        lines.append(f"{'':16}render restart: respawn {ms(r['spawn_ms'])}, ready {ms(r['ready_ms'])}, RT complete {ms(r.get('rt_complete_ms'))}, graphics back {ms(r['graphics_back_ms'])} ms after the kill")
    elif r:
        lines.append(f"{'':16}T-VCORE (reported, no threshold): first heartbeat {ms(r['first_heartbeat_ms'])}, first frame {ms(r['first_frame_ms'])} ms after the kill")
    lines.append(f"{'':16}{lat(c.get('control_latency'))}")
    s = c.get("supervisor") or {}
    lines.append(f"{'':16}supervisor NRestarts delta {s.get('nrestarts_delta_window')}, watchdog lines {len(s.get('watchdog_lines') or [])}; channel.rt {c['rt_state_transitions']} states")
    n = c.get("ndi_reconnect")
    if n:
        for name, v in n["names"].items():
            lines.append(f"{'':16}{name}: tids {v['tids_before']} -> {v['tids_after']}, granted {ms(v['granted_after_restart_ms'])} ms after the restart")
        lines.append(f"{'':16}refused: {len(n['refused'])}")
for c in summary["cases_not_reached"]:
    lines.append(f"{c:14} not reached")
lines.append({0: "every case ran and matched its expectation", 1: "a case did not match its expectation (see why not)",
              3: "NOT RUN", 4: "a case's harness failed or the account was not idle"}.get(code, f"exit {code}") + f" (exit {code})")
with open(os.path.join(out, "qual-summary.txt"), "w") as f:
    f.write("\n".join(lines) + "\n")
print("\n".join(lines))
PYEOF
  exit "$1"
}

if [ "$(uname -s)" != Linux ]; then
  echo "rt-fault-qual: NOT RUN: needs Linux with a user systemd manager (this host is $(uname -s))" | tee -a "$out/qual.log"
  finish 3 "not Linux"
fi
log "rt-fault-qual: cases $cases; binaries $bin_dir; port $port; prefix $prefix; out $out"
# Binaries without fault-inject refuse the fault settings: NOT RUN before
# any case (a refusal is conclusive; each case's baseline asks again).
probe_rc=0
probe_out=$(bash "$repo/scripts/hil/fault-inject-probe.sh" --bin-dir "$bin_dir" 2>&1) || probe_rc=$?
printf '%s\n' "$probe_out" > "$out/fault-inject-probe.txt"
log "fault-inject probe (exit $probe_rc): $(tr '\n' ' ' <<< "$probe_out")"
case "$probe_rc" in
  0) ;;
  3) log "rt-fault-qual: NOT RUN: binaries lack fault-inject"; finish 3 "binaries lack fault-inject: $(tr '\n' ' ' <<< "$probe_out")" ;;
  *) log "rt-fault-qual: NOT RUN: the fault-inject probe could not run"; finish 3 "the fault-inject probe exit $probe_rc: $(tr '\n' ' ' <<< "$probe_out")" ;;
esac

uid=$(id -u)
worst=0
for c in $cases; do
  # The account idle: no notele process (a case's own stop can take a moment).
  for _ in $(seq 1 150); do pgrep -u "$uid" '^notele-' > /dev/null || break; sleep 0.2; done
  if pgrep -u "$uid" '^notele-' > /dev/null; then
    log "case $c: NOT RUN: notele processes of this account still run: $(pgrep -u "$uid" -a '^notele-' | tr '\n' ';')"
    printf '%s\t%s\t%s\t%s\t%s\n' "$c" "$(case_args "$c")" "" "" "not idle: notele processes still run" >> "$out/qual-cases.tsv"
    finish 4
  fi
  args=$(case_args "$c")
  log "case $c: crash-test.sh $args"
  ct_rc=0
  # shellcheck disable=SC2086  # $args is the case's own word list
  bash "$crash_test" --rounds 1 --systemd --input ndi --only idle --idle-s 60 --output-kind null --render-records \
    --rt rtkit --bin-dir "$bin_dir" --port "$port" --prefix "$prefix" --out "$out/$c" ${clip:+--clip "$clip"} $args \
    > "$out/$c.crash-test.txt" 2>&1 || ct_rc=$?
  log "case $c: crash-test exit $ct_rc: $(tail -n 1 "$out/$c.crash-test.txt")"
  note=""
  if [ "$ct_rc" -eq 3 ]; then
    reason=$(grep -m 1 "NOT RUN" "$out/$c.crash-test.txt" || echo "crash-test exit 3")
    printf '%s\t%s\t%s\t%s\t%s\n' "$c" "$args" "$ct_rc" "" "$reason" >> "$out/qual-cases.tsv"
    if grep -q "binaries lack fault-inject" "$out/$c.crash-test.txt"; then
      finish 3 "binaries lack fault-inject (case $c: $reason)"
    fi
    finish 3 "case $c: $reason"
  fi
  rep_rc=0
  python3 "$repo/scripts/hil/rt-fault-report.py" "$out/$c" --json "$out/$c/rt-fault-report.json" > "$out/$c/rt-fault-report.txt" 2>&1 || rep_rc=$?
  log "case $c: rt-fault-report exit $rep_rc: $(grep -m 1 '^matches:' "$out/$c/rt-fault-report.txt" 2> /dev/null || echo "no report")"
  case "$ct_rc" in
    0) ;;
    1) note="crash-test exit 1: a round failed or lacked evidence (a core-spin's idle row lacks the killed core's frames.csv)" ;;
    *) note="crash-test exit $ct_rc: the harness did not complete"; [ "$worst" -ge 4 ] || worst=4 ;;
  esac
  case "$rep_rc" in
    0) ;;
    1) [ "$worst" -ge 1 ] || worst=1 ;;
    *) note="${note:+$note; }rt-fault-report exit $rep_rc"; [ "$worst" -ge 4 ] || worst=4 ;;
  esac
  printf '%s\t%s\t%s\t%s\t%s\n' "$c" "$args" "$ct_rc" "$rep_rc" "$note" >> "$out/qual-cases.tsv"
done
finish "$worst"
