#!/usr/bin/env bash
# scripts/check-units-selftest.sh: proves scripts/check-units.sh (the static
# part of T-CRASH, D-068 f, g) and scripts/install-units.sh on any host:
#   - the shipped templates PASS, and so do units rendered from them;
#   - for every rule, a copy of the templates broken in that one way FAILs,
#     on that rule;
#   - install-units.sh refuses (exit 3, naming the path) a missing binary,
#     a non-executable one, a missing config and a foreign unit file, and
#     --uninstall removes only what it wrote.
# Nothing here talks to systemd (--no-reload). bash 3.2 and POSIX tools only.
# Exit 0 when every case behaves, 1 otherwise.
set -euo pipefail

here=$(cd "$(dirname "$0")" && pwd -P)
repo=$(cd "$here/.." && pwd -P)
lint="$here/check-units.sh"
install="$here/install-units.sh"
# Physical (install-units.sh writes physical paths; macOS's TMPDIR is a link).
work=$(cd "$(mktemp -d "${TMPDIR:-/tmp}/check-units-selftest.XXXXXX")" && pwd -P)
trap 'rm -rf "$work"' EXIT
bad=0 cases=0

pass() { cases=$((cases + 1)); echo "check-units-selftest: ok: $1"; }
fail() { cases=$((cases + 1)); bad=$((bad + 1)); echo "check-units-selftest: FAILED: $1" >&2; }

# 1. The shipped templates.
out=$(bash "$lint" 2>&1) && rc=0 || rc=$?
if [ "$rc" -eq 0 ] && echo "$out" | grep -q 'check-units: PASS'; then
  pass "shipped templates pass ($(echo "$out" | grep -c ': OK$') rules OK; $(echo "$out" | grep 'systemd-analyze' | head -n 1 | sed 's/^check-units: //'))"
else
  fail "shipped templates: exit $rc"
  echo "$out" >&2
fi

# 2. Rendered units: dummy binaries and configs, two channels, an NDI dir.
mkdir -p "$work/bin" "$work/config" "$work/ndi" "$work/units"
for b in notele-video notele-supervisor; do
  printf '#!/bin/sh\nexit 0\n' > "$work/bin/$b"
  chmod +x "$work/bin/$b"
done
for f in video-1.toml video-2.toml supervisor.toml control.toml; do : > "$work/config/$f"; done
: > "$work/ndi/libndi.so.6"
out=$(bash "$install" --bin-dir "$work/bin" --config-dir "$work/config" --ndi-dir "$work/ndi" \
  --unit-dir "$work/units" --channels 1,2 --no-reload 2>&1) && rc=0 || rc=$?
if [ "$rc" -ne 0 ]; then
  fail "install-units.sh rendering: exit $rc: $out"
else
  out=$(bash "$lint" --dir "$work/units" 2>&1) && rc=0 || rc=$?
  if [ "$rc" -eq 0 ] \
    && grep -q "^ExecStart=$work/bin/notele-video --config $work/config/video-%i.toml$" "$work/units/notele-video@.service" \
    && grep -q "^Wants=.*notele-video@1.service notele-video@2.service$" "$work/units/notele-supervisor.service" \
    && grep -q "^Environment=NDI_RUNTIME_DIR_V6=$work/ndi$" "$work/units/notele-video@.service" \
    && grep -q "^ExecStart=/bin/bash $repo/scripts/hil/gpu-keepalive.sh$" "$work/units/notele-gpu-keepalive.service"; then
    pass "rendered units (two channels, NDI dir) pass and carry absolute paths"
  else
    fail "rendered units: lint exit $rc"
    echo "$out" >&2
  fi
fi
# Without --ndi-dir the NDI line is left out.
mkdir -p "$work/units-nondi"
bash "$install" --bin-dir "$work/bin" --config-dir "$work/config" --unit-dir "$work/units-nondi" --no-reload > /dev/null
if grep -q NDI_RUNTIME "$work/units-nondi"/*.service; then
  fail "without --ndi-dir an NDI line was rendered"
else
  pass "without --ndi-dir no NDI line"
fi

# 3. One mutation per rule: <rule> <unit> <description> <awk program>.
# Each runs on a fresh copy of the templates and must FAIL on <rule>.
mutate() {
  local rule=$1 unit=$2 what=$3 prog=$4 d
  d="$work/m$cases"
  mkdir -p "$d"
  cp "$repo"/deploy/systemd/* "$d/"
  if [ "$prog" = DELETE ]; then
    rm -f "$d/$unit"
  else
    awk "$prog" "$repo/deploy/systemd/$unit" > "$d/$unit"
  fi
  out=$(bash "$lint" --dir "$d" --templates --no-verify 2>&1) && rc=0 || rc=$?
  if [ "$rc" -eq 1 ] && echo "$out" | grep -q "check-units: $rule: FAIL"; then
    pass "$rule fails: $what"
  else
    fail "$rule: $what: exit $rc, expected a FAIL on that rule"
    echo "$out" >&2
  fi
}
# The same on a mutated copy that must leave <rule> OK (and the whole lint
# passing): an equivalent spelling the rule must not refuse.
accept() {
  local rule=$1 unit=$2 what=$3 prog=$4 d
  d="$work/a$cases"
  mkdir -p "$d"
  cp "$repo"/deploy/systemd/* "$d/"
  awk "$prog" "$repo/deploy/systemd/$unit" > "$d/$unit"
  out=$(bash "$lint" --dir "$d" --templates --no-verify 2>&1) && rc=0 || rc=$?
  if [ "$rc" -eq 0 ] && echo "$out" | grep -q "check-units: $rule: OK"; then
    pass "$rule passes: $what"
  else
    fail "$rule: $what: exit $rc, expected the rule OK"
    echo "$out" >&2
  fi
}
add_unit() { printf '/^\\[Unit\\]/ { print; print "%s"; next } { print }' "$1"; }
add_service() { printf '/^\\[Service\\]/ { print; print "%s"; next } { print }' "$1"; }
drop() { printf '!/^%s/' "$1"; }
swap() { printf '{ sub(/%s/, "%s"); print }' "$1" "$2"; }

mutate units-present notele-gpu-preflight.service "the gate unit missing" DELETE
for k in PartOf BindsTo Requires Requisite After; do
  mutate video-no-supervisor-dep notele-video@.service "$k=notele-supervisor.service" "$(add_unit "$k=notele-supervisor.service")"
done
mutate supervisor-video-only-wants-after notele-supervisor.service "Requires= on the video units" "$(add_unit 'Requires=@VIDEO_UNITS@')"
mutate supervisor-video-only-wants-after notele-supervisor.service "BindsTo=notele-video@1.service" "$(add_unit 'BindsTo=notele-video@1.service')"
mutate supervisor-video-only-wants-after notele-supervisor.service "PartOf=notele-video@1.service" "$(add_unit 'PartOf=notele-video@1.service')"
mutate supervisor-video-only-wants-after notele-supervisor.service "no video units in After=" "$(swap '^After=.*' 'After=notele-gpu-keepalive.service')"
mutate supervisor-no-requires-gate notele-supervisor.service "Requires=notele-gpu-preflight.service" "$(add_unit 'Requires=notele-gpu-preflight.service')"
mutate supervisor-no-requires-gate notele-supervisor.service "BindsTo=notele-gpu-keepalive.service" "$(add_unit 'BindsTo=notele-gpu-keepalive.service')"
mutate supervisor-no-gate notele-supervisor.service "After=notele-gpu-preflight.service" "$(add_unit 'After=notele-gpu-preflight.service')"
mutate supervisor-no-gate notele-supervisor.service "Wants=notele-gpu-preflight.service" "$(add_unit 'Wants=notele-gpu-preflight.service')"
# Review r3 F7: stop paths through the shared target, and Conflicts=.
mutate no-stop-path-to-video notele-supervisor.service "PropagatesStopTo=notele.target (supervisor -> target -> video)" "$(add_unit 'PropagatesStopTo=notele.target')"
mutate unit-dependency-allowlist notele-supervisor.service "PropagatesStopTo=notele.target" "$(add_unit 'PropagatesStopTo=notele.target')"
mutate no-stop-path-to-video notele-gpu-keepalive.service "Conflicts=notele-video@1.service" "$(add_unit 'Conflicts=notele-video@1.service')"
mutate unit-dependency-allowlist notele-gpu-preflight.service "Conflicts=notele-gpu-keepalive.service" "$(add_unit 'Conflicts=notele-gpu-keepalive.service')"
mutate no-stop-path-to-video notele-video@.service "StopPropagatedFrom=notele-gpu-preflight.service" "$(add_unit 'StopPropagatedFrom=notele-gpu-preflight.service')"
mutate start-limit-0 notele-gpu-keepalive.service "no StartLimitIntervalSec=" "$(drop StartLimitIntervalSec)"
mutate start-limit-0 notele.target "StartLimitIntervalSec=10" "$(swap 'StartLimitIntervalSec=0' 'StartLimitIntervalSec=10')"
mutate restart-always notele-video@.service "Restart=on-failure on the video unit" "$(swap 'Restart=always' 'Restart=on-failure')"
mutate restart-always notele-supervisor.service "Restart=on-failure on the supervisor" "$(swap 'Restart=always' 'Restart=on-failure')"
mutate restart-always notele-video@.service "RestartSec=1 on the video unit" "$(swap 'RestartSec=0' 'RestartSec=1')"
mutate keepalive-stop-ok notele-gpu-keepalive.service "no SuccessExitStatus=" "$(drop SuccessExitStatus)"
mutate keepalive-stop-ok notele-gpu-keepalive.service "SuccessExitStatus=1" "$(swap 'SuccessExitStatus=255' 'SuccessExitStatus=1')"
# systemd semantics (review B3): assignments accumulate, an empty one resets
# the list, list items are split on any whitespace.
mutate keepalive-stop-ok notele-gpu-keepalive.service "=255, then = (reset), then =0 SIGTERM" "$(swap 'SuccessExitStatus=255' 'SuccessExitStatus=255\nSuccessExitStatus=\nSuccessExitStatus=0 SIGTERM')"
mutate keepalive-stop-ok notele-gpu-keepalive.service "=0 SIGTERM" "$(swap 'SuccessExitStatus=255' 'SuccessExitStatus=0 SIGTERM')"
mutate keepalive-stop-ok notele-gpu-keepalive.service "=255 then = (reset to empty)" "$(swap 'SuccessExitStatus=255' 'SuccessExitStatus=255\nSuccessExitStatus=')"
accept keepalive-stop-ok notele-gpu-keepalive.service "=0 then =255 (accumulated)" "$(swap 'SuccessExitStatus=255' 'SuccessExitStatus=0\nSuccessExitStatus=255')"
accept keepalive-stop-ok notele-gpu-keepalive.service "a tab-separated list =0<TAB>255 SIGTERM" "$(swap 'SuccessExitStatus=255' 'SuccessExitStatus=0\t255 SIGTERM')"
accept keepalive-stop-ok notele-gpu-keepalive.service "= (reset), then =255" "$(swap 'SuccessExitStatus=255' 'SuccessExitStatus=\nSuccessExitStatus=255')"
mutate no-private-ipc-dynamic notele-video@.service "PrivateDevices=yes" "$(add_service 'PrivateDevices=yes')"
mutate no-private-ipc-dynamic notele-supervisor.service "RemoveIPC=yes" "$(add_service 'RemoveIPC=yes')"
mutate no-private-ipc-dynamic notele-gpu-keepalive.service "DynamicUser=yes" "$(add_service 'DynamicUser=yes')"
mutate supervisor-killmode notele-supervisor.service "KillMode=process" "$(add_service 'KillMode=process')"
mutate supervisor-watchdog notele-supervisor.service "no WatchdogSec=" "$(drop WatchdogSec)"
mutate supervisor-watchdog notele-supervisor.service "Type=simple" "$(swap 'Type=notify' 'Type=simple')"
mutate exec-absolute-no-shell notele-video@.service "a relative ExecStart=" "$(swap '^ExecStart=@BIN_DIR@\/' 'ExecStart=')"
mutate exec-absolute-no-shell notele-gpu-keepalive.service "bash -l" "$(swap '^ExecStart=\/bin\/bash ' 'ExecStart=/bin/bash -l ')"
mutate exec-absolute-no-shell notele-gpu-keepalive.service "bash --login" "$(swap '^ExecStart=\/bin\/bash ' 'ExecStart=/bin/bash --login ')"
mutate exec-absolute-no-shell notele-gpu-preflight.service "sh -c" "$(swap '^ExecStart=\/bin\/bash ' 'ExecStart=/bin/sh -c ')"
mutate exec-absolute-no-shell notele-gpu-preflight.service "bash -lc" "$(swap '^ExecStart=\/bin\/bash ' 'ExecStart=/bin/bash -lc ')"
mutate exec-absolute-no-shell notele-video@.service "/usr/bin/env" "$(swap '^ExecStart=@BIN_DIR@\/' 'ExecStart=/usr/bin/env ')"
mutate path-set notele-gpu-preflight.service "no PATH" "$(drop 'Environment=PATH')"
# A rendered unit with a placeholder left.
d="$work/placeholder"
cp -R "$work/units" "$d"
sed 's|^ExecStart=.*|ExecStart=@BIN_DIR@/notele-video|' "$work/units/notele-video@.service" > "$d/notele-video@.service"
out=$(bash "$lint" --dir "$d" --no-verify 2>&1) && rc=0 || rc=$?
if [ "$rc" -eq 1 ] && echo "$out" | grep -q 'check-units: placeholders: FAIL'; then
  pass "placeholders fails: a rendered unit with @BIN_DIR@ left"
else
  fail "placeholders: exit $rc"
  echo "$out" >&2
fi

# 4. install-units.sh refusals.
refuse() { # description, expected word in the message, args...
  local what=$1 want=$2
  shift 2
  out=$(bash "$install" "$@" --no-reload 2>&1) && rc=0 || rc=$?
  if [ "$rc" -eq 3 ] && echo "$out" | grep -qF "$want"; then
    pass "install-units refuses: $what"
  else
    fail "install-units: $what: exit $rc: $out"
  fi
}
mkdir -p "$work/bin2" "$work/u2"
cp "$work/bin/notele-supervisor" "$work/bin2/"
refuse "a missing binary" "$work/bin2/notele-video" --bin-dir "$work/bin2" --config-dir "$work/config" --unit-dir "$work/u2"
printf '#!/bin/sh\n' > "$work/bin2/notele-video"
refuse "a binary that is not executable" "$work/bin2/notele-video" --bin-dir "$work/bin2" --config-dir "$work/config" --unit-dir "$work/u2"
refuse "a missing video config" "$work/config/video-3.toml" --bin-dir "$work/bin" --config-dir "$work/config" --unit-dir "$work/u2" --channels 3
printf '#!/bin/sh\necho "[control] argv[0] /nowhere: cannot be read" >&2\nexit 2\n' > "$work/bin2/notele-supervisor"
chmod +x "$work/bin2/notele-video"
refuse "a supervisor config naming a missing program" "/nowhere" --bin-dir "$work/bin2" --config-dir "$work/config" --unit-dir "$work/u2"
echo "[Unit]" > "$work/u2/notele.target"
refuse "a unit file it did not write" "$work/u2/notele.target" --bin-dir "$work/bin" --config-dir "$work/config" --unit-dir "$work/u2"
out=$(bash "$install" --uninstall --unit-dir "$work/u2" --no-reload 2>&1) || true
if [ -f "$work/u2/notele.target" ]; then
  pass "--uninstall leaves a unit file it did not write"
else
  fail "--uninstall removed a foreign file"
fi
out=$(bash "$install" --uninstall --unit-dir "$work/units" --no-reload 2>&1) && rc=0 || rc=$?
left=$(ls "$work/units" | wc -l | tr -d ' ')
if [ "$rc" -eq 0 ] && [ "$left" = 0 ]; then
  pass "--uninstall removes what it rendered"
else
  fail "--uninstall: exit $rc, $left files left: $out"
fi

if [ "$bad" -eq 0 ]; then
  echo "check-units-selftest: PASS ($cases cases)"
  exit 0
fi
echo "check-units-selftest: FAIL ($bad of $cases cases)" >&2
exit 1
