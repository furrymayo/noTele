#!/usr/bin/env bash
# scripts/check-units.sh: the static part of T-CRASH (docs/ACCEPTANCE.md):
# the systemd units of docs/SPEC.md §3.3 checked against the rules that keep
# video on air through a supervisor crash, stop or restart, plus D-068 f, g.
# One line per rule, OK or FAIL with what was found; exit 1 on any FAIL.
#
# Rules:
#   units-present            the five units are there
#   video-no-supervisor-dep  the video unit names the supervisor nowhere (no
#                            PartOf=, BindsTo=, Requires=, Requisite= or any
#                            other dependency on it)
#   supervisor-video-only-wants-after
#                            the supervisor names video units only in Wants=
#                            and After=, and in both
#   supervisor-no-requires-gate
#                            no Requires=, BindsTo=, Requisite= or PartOf= from
#                            the supervisor to the keep-alive or the gate
#   supervisor-no-gate       the supervisor does not name the go-live gate at
#                            all (D-068 f: a supervisor restart never re-runs it)
#   unit-dependency-allowlist
#                            among Requires= Requisite= BindsTo= PartOf=
#                            Upholds= PropagatesStopTo= StopPropagatedFrom=
#                            PropagatesReloadTo= ReloadPropagatedFrom=
#                            Conflicts= OnFailure= OnSuccess= JoinsNamespaceOf=
#                            a unit has only PartOf=notele.target (the target
#                            none of them)
#   no-stop-path-to-video    no chain of stop-carrying edges (a unit stopped
#                            by what it Requires/BindsTo/Requisite/PartOf or
#                            StopPropagatedFrom, PropagatesStopTo, Conflicts,
#                            OnFailure/OnSuccess) leads from the supervisor,
#                            the keep-alive or the gate to a video unit, also
#                            through notele.target (review r3 F7)
#   start-limit-0            StartLimitIntervalSec=0 on every unit
#   restart-always           Restart=always on the video unit and the
#                            supervisor; RestartSec=0 on the video unit
#   keepalive-stop-ok        the keep-alive's final SuccessExitStatus= list
#                            (assignments accumulate, an empty one resets,
#                            items split on any whitespace) holds 255:
#                            ffmpeg exits 255 on SIGTERM, so without it every
#                            ordinary stop leaves the unit failed (D-069 h)
#   no-private-ipc-dynamic   no PrivateDevices=, RemoveIPC=yes or DynamicUser=
#   supervisor-killmode      the supervisor has no KillMode=process (or none)
#   supervisor-watchdog      the supervisor has Type=notify and WatchdogSec=
#   exec-absolute-no-shell   every Exec*= runs an absolute path, never a login
#                            shell (-l, --login), never `sh -c`/`bash -c`, never env
#   path-set                 every service sets PATH with Environment=
#   placeholders             (rendered units only) no @...@ left
#   systemd-analyze          `systemd-analyze verify` on a rendered copy, when
#                            the host has it (else: not available, skipped)
#
# Usage: scripts/check-units.sh [--dir <dir> [--templates]] [--no-verify]
#   (no --dir)    lint the templates in deploy/systemd/
#   --dir         lint the units in <dir>: rendered units (install-units.sh
#                 output), or templates with --templates
#   --no-verify   skip systemd-analyze (the selftest's mutated copies)
# Exit: 0 every rule OK; 1 a rule FAILed; 2 usage.
set -euo pipefail

here=$(cd "$(dirname "$0")" && pwd -P)
repo=$(cd "$here/.." && pwd -P)
dir="" templates=0 verify=1
while [ $# -gt 0 ]; do
  case "$1" in
    --dir) dir="$2"; shift 2 ;;
    --templates) templates=1; shift ;;
    --no-verify) verify=0; shift ;;
    -h|--help) awk 'NR > 1 && /^set -euo/ { exit } NR > 1' "$0"; exit 0 ;;
    *) echo "check-units: unknown argument: $1" >&2; exit 2 ;;
  esac
done
if [ -z "$dir" ]; then
  dir="$repo/deploy/systemd"
  templates=1
fi
[ -d "$dir" ] || { echo "check-units: no directory $dir" >&2; exit 2; }

T=notele.target
V=notele-video@.service
S=notele-supervisor.service
K=notele-gpu-keepalive.service
P=notele-gpu-preflight.service
ALL="$T $V $S $K $P"
SERVICES="$V $S $K $P"
VIDEO_RE='notele-video@|@VIDEO_UNITS@'

work=$(mktemp -d "${TMPDIR:-/tmp}/check-units.XXXXXX")
trap 'rm -rf "$work"' EXIT

# Each unit as `Section|Key|Value` lines (comments and blank lines dropped,
# continuation lines joined, whitespace around key and value trimmed).
parse() {
  awk '
    function trim(s) { sub(/^[ \t]+/, "", s); sub(/[ \t]+$/, "", s); return s }
    {
      line = $0
      if (held != "") { line = held line; held = "" }
      if (line ~ /\\$/) { held = substr(line, 1, length(line) - 1) " "; next }
      if (line ~ /^[ \t]*[#;]/ || line ~ /^[ \t]*$/) next
      if (line ~ /^[ \t]*\[/) { sec = line; gsub(/[][ \t]/, "", sec); next }
      i = index(line, "=")
      if (i == 0) next
      print sec "|" trim(substr(line, 1, i - 1)) "|" trim(substr(line, i + 1))
    }' "$1"
}
for u in $ALL; do
  if [ -f "$dir/$u" ]; then parse "$dir/$u" > "$work/$u.kv"; else : > "$work/$u.kv"; fi
done
# Values of `Section|Key` in unit $1, one per line.
values() { awk -F'|' -v s="$2" -v k="$3" '$1 == s && $2 == k { sub(/^[^|]*\|[^|]*\|/, ""); print }' "$work/$1.kv"; }

fails=0 rules=0
report() { # rule, problems (empty = OK)
  rules=$((rules + 1))
  if [ -z "$2" ]; then
    echo "check-units: $1: OK"
  else
    fails=$((fails + 1))
    echo "check-units: $1: FAIL:$2"
  fi
}

# --- units-present
p=""
for u in $ALL; do [ -f "$dir/$u" ] || p="$p $u missing;"; done
report units-present "$p"

# --- video-no-supervisor-dep
p=$(awk -F'|' '$3 ~ /notele-supervisor/ { printf " %s=%s;", $2, $3 }' "$work/$V.kv")
report video-no-supervisor-dep "$p"

# --- supervisor-video-only-wants-after
p=$(awk -F'|' -v re="$VIDEO_RE" '$3 ~ re && $2 != "Wants" && $2 != "After" { printf " %s=%s;", $2, $3 }' "$work/$S.kv")
for k in Wants After; do
  if ! values "$S" Unit "$k" | grep -qE "$VIDEO_RE"; then p="$p no video unit in $k=;"; fi
done
report supervisor-video-only-wants-after "$p"

# --- supervisor-no-requires-gate
p=$(awk -F'|' '($2 == "Requires" || $2 == "BindsTo" || $2 == "Requisite" || $2 == "PartOf") && $3 ~ /notele-gpu-(keepalive|preflight)/ { printf " %s=%s;", $2, $3 }' "$work/$S.kv")
report supervisor-no-requires-gate "$p"

# --- supervisor-no-gate
p=$(awk -F'|' '$3 ~ /notele-gpu-preflight/ { printf " %s=%s;", $2, $3 }' "$work/$S.kv")
report supervisor-no-gate "$p"

# --- unit-dependency-allowlist
DEP_RE='^(Requires|Requisite|BindsTo|PartOf|Upholds|PropagatesStopTo|StopPropagatedFrom|PropagatesReloadTo|ReloadPropagatedFrom|Conflicts|OnFailure|OnSuccess|JoinsNamespaceOf)$'
p=""
for u in $ALL; do
  [ -f "$dir/$u" ] || continue
  p="$p$(awk -F'|' -v u="$u" -v re="$DEP_RE" -v t="$T" '
    $1 == "Unit" && $2 ~ re {
      n = split($3, vs, /[ \t]+/)
      for (i = 1; i <= n; i++) {
        if (vs[i] == "") continue
        if ($2 == "PartOf" && vs[i] == "notele.target" && u != t) continue
        printf " %s %s=%s;", u, $2, vs[i]
      }
    }' "$work/$u.kv")"
done
report unit-dependency-allowlist "$p"

# --- no-stop-path-to-video: edges "stopping X stops Y", then a search from
# the supervisor, the keep-alive and the gate.
edges="$work/edges"
: > "$edges"
for u in $ALL; do
  [ -f "$dir/$u" ] || continue
  awk -F'|' -v u="$u" '
    function name(x) { if (x ~ /^notele-video@/ || x == "@VIDEO_UNITS@") return "VIDEO"; return x }
    $1 == "Unit" {
      n = split($3, vs, /[ \t]+/)
      for (i = 1; i <= n; i++) {
        if (vs[i] == "") continue
        v = name(vs[i]); me = name(u)
        if ($2 ~ /^(Requires|Requisite|BindsTo|PartOf|StopPropagatedFrom)$/) print v, me
        else if ($2 ~ /^(PropagatesStopTo|OnFailure|OnSuccess)$/) print me, v
        else if ($2 == "Conflicts") { print me, v; print v, me }
      }
    }' "$work/$u.kv" >> "$edges"
done
p=$(awk -v srcs="$S $K $P" '
  { adj[$1] = adj[$1] " " $2 }
  END {
    n = split(srcs, s, " ")
    for (i = 1; i <= n; i++) {
      delete seen; head = 1; tail = 1; q[1] = s[i]; via[s[i]] = s[i]; seen[s[i]] = 1
      while (head <= tail) {
        x = q[head++]
        m = split(adj[x], ys, " ")
        for (j = 1; j <= m; j++) {
          y = ys[j]
          if (y in seen) continue
          seen[y] = 1; via[y] = via[x] " -> " y; q[++tail] = y
          if (y == "VIDEO") { printf " stopping %s stops a video unit;", via[y]; break }
        }
      }
    }
  }' "$edges")
report no-stop-path-to-video "$p"

# --- start-limit-0
p=""
for u in $ALL; do
  [ -f "$dir/$u" ] || continue
  v=$(values "$u" Unit StartLimitIntervalSec | tail -n 1)
  case "$v" in
    0|0s) ;;
    "") p="$p $u has no StartLimitIntervalSec=;" ;;
    *) p="$p $u StartLimitIntervalSec=$v;" ;;
  esac
done
report start-limit-0 "$p"

# --- restart-always
p=""
for u in "$V" "$S"; do
  v=$(values "$u" Service Restart | tail -n 1)
  [ "$v" = always ] || p="$p $u Restart=${v:-(unset)};"
done
v=$(values "$V" Service RestartSec | tail -n 1)
case "$v" in 0|0s) ;; *) p="$p $V RestartSec=${v:-(unset)};" ;; esac
report restart-always "$p"

# --- keepalive-stop-ok
# systemd's list semantics: assignments accumulate in order, an empty one
# resets the list, items are separated by any whitespace. 255 must be in
# the final list.
p=""
if [ -f "$dir/$K" ]; then
  ses=""
  while IFS= read -r v; do
    v=$(printf '%s' "$v" | tr '\t' ' ')
    if [ -z "${v// /}" ]; then ses=""; else ses="$ses $v"; fi
  done < <(values "$K" Service SuccessExitStatus)
  found=0
  for t in $ses; do [ "$t" = 255 ] && found=1; done
  [ "$found" -eq 1 ] || p=" $K: SuccessExitStatus's final list (${ses# }) lacks 255 (ffmpeg's exit on SIGTERM);"
fi
report keepalive-stop-ok "$p"

# --- no-private-ipc-dynamic
p=""
for u in $SERVICES; do
  p="$p$(awk -F'|' -v u="$u" '
    $2 == "PrivateDevices" || $2 == "DynamicUser" { printf " %s %s=%s;", u, $2, $3 }
    $2 == "RemoveIPC" && tolower($3) ~ /^(yes|true|on|1)$/ { printf " %s %s=%s;", u, $2, $3 }' "$work/$u.kv")"
done
report no-private-ipc-dynamic "$p"

# --- supervisor-killmode
p=$(awk -F'|' '$2 == "KillMode" && ($3 == "process" || $3 == "none") { printf " KillMode=%s;", $3 }' "$work/$S.kv")
report supervisor-killmode "$p"

# --- supervisor-watchdog
p=""
v=$(values "$S" Service Type | tail -n 1)
[ "$v" = notify ] || p="$p Type=${v:-(unset)};"
v=$(values "$S" Service WatchdogSec | tail -n 1)
case "$v" in ""|0|0s|infinity) p="$p WatchdogSec=${v:-(unset)};" ;; esac
report supervisor-watchdog "$p"

# --- exec-absolute-no-shell
p=""
for u in $SERVICES; do
  while IFS='|' read -r sec key val; do
    case "$key" in Exec*) ;; *) continue ;; esac
    # Strip systemd's prefixes (-, @, :, +, !), not a template's @..._DIR@.
    if [[ "$val" =~ ^@[A-Z_]+@ ]]; then
      cmd=$val
    else
      cmd=$(echo "$val" | sed -E 's/^[-@:+!|]+//')
    fi
    prog=${cmd%% *}
    args=""
    [ "$prog" = "$cmd" ] || args=${cmd#* }
    case "$prog" in
      /*|@*_DIR@/*) ;;
      *) p="$p $u $key=$val: not an absolute path;"; continue ;;
    esac
    base=${prog##*/}
    case "$base" in
      env) p="$p $u $key: runs env (a PATH lookup);" ;;
      sh|bash|dash|zsh|ksh)
        for a in $args; do
          case "$a" in
            --login|-*l*) [[ "$a" =~ ^-[a-zA-Z]+$ || "$a" = --login ]] && p="$p $u $key: login shell ($base $a);" ;;
          esac
          case "$a" in
            -*c*) [[ "$a" =~ ^-[a-zA-Z]+$ ]] && p="$p $u $key: $base -c;" ;;
          esac
        done ;;
    esac
  done < "$work/$u.kv"
done
report exec-absolute-no-shell "$p"

# --- path-set
p=""
for u in $SERVICES; do
  [ -f "$dir/$u" ] || continue
  if ! values "$u" Service Environment | grep -qE '(^|[ "])PATH=/'; then p="$p $u sets no PATH;"; fi
done
report path-set "$p"

# --- placeholders
if [ "$templates" -eq 1 ]; then
  report placeholders ""
  echo "check-units:   (templates: placeholders are rendered by scripts/install-units.sh)"
else
  p=""
  for u in $ALL; do
    [ -f "$dir/$u" ] || continue
    left=$(grep -o '@[A-Z_]*@' "$dir/$u" | sort -u | tr '\n' ' ' || true)
    [ -z "$left" ] || p="$p $u: $left;"
  done
  report placeholders "$p"
fi

# --- systemd-analyze verify on a rendered copy
if [ "$verify" -eq 0 ]; then
  echo "check-units: systemd-analyze: not run (--no-verify)"
elif ! command -v systemd-analyze > /dev/null 2>&1; then
  echo "check-units: systemd-analyze: not available (skipped)"
else
  vd="$work/verify"
  mkdir -p "$vd/bin" "$vd/config" "$vd/units"
  if [ "$templates" -eq 1 ]; then
    # Dummy binaries and configs, so the rendered units name files that exist.
    for b in notele-video notele-supervisor; do
      printf '#!/bin/sh\nexit 0\n' > "$vd/bin/$b"
      chmod +x "$vd/bin/$b"
    done
    for f in video-1.toml supervisor.toml control.toml; do : > "$vd/config/$f"; done
    # The templates under check, not necessarily the repo's.
    mkdir -p "$vd/repo/deploy/systemd" "$vd/repo/scripts/hil"
    cp "$dir"/* "$vd/repo/deploy/systemd/" 2> /dev/null || true
    cp "$repo/scripts/install-units.sh" "$vd/repo/scripts/"
    : > "$vd/repo/scripts/hil/gpu-keepalive.sh"
    : > "$vd/repo/scripts/hil/gpu-preflight.sh"
    render_out=$(bash "$vd/repo/scripts/install-units.sh" --bin-dir "$vd/bin" --config-dir "$vd/config" \
      --unit-dir "$vd/units" --no-reload 2>&1) || {
      report systemd-analyze " the templates did not render: $render_out"
      vd=""
    }
    ud="$vd/units"
  else
    ud="$dir"
  fi
  if [ -n "$vd" ]; then
    # A template is verified through an instance of it: the template stays
    # in the directory (the search path, for every channel's instance) and
    # channel 1's is named on the command line.
    mkdir -p "$work/verify-units"
    args=""
    for u in $ALL; do
      [ -f "$ud/$u" ] || continue
      cp "$ud/$u" "$work/verify-units/$u"
      case "$u" in
        *@.service) args="$args ./${u%@.service}@1.service" ;;
        *) args="$args ./$u" ;;
      esac
    done
    # shellcheck disable=SC2086  # a word list of unit files
    out=$(cd "$work/verify-units" && systemd-analyze verify --man=no $args 2>&1) && rc=0 || rc=$?
    if [ "$rc" -eq 0 ]; then
      report systemd-analyze ""
      [ -z "$out" ] || echo "$out" | sed 's/^/check-units:   /'
    else
      report systemd-analyze " systemd-analyze verify exit $rc: $(echo "$out" | tr '\n' ' ')"
    fi
  fi
fi

if [ "$fails" -eq 0 ]; then
  echo "check-units: PASS ($rules rules, $dir)"
  exit 0
fi
echo "check-units: FAIL ($fails of $rules rules, $dir)"
exit 1
