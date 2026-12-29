#!/usr/bin/env bash
# scripts/install-units.sh: render the systemd unit templates of
# deploy/systemd/ (docs/SPEC.md §3.3, D-068 f, g) into concrete unit files
# with absolute paths, and make systemd see them.
#
# It checks everything the units will run before writing anything: the
# binaries in --bin-dir (notele-video, notele-supervisor), the configs in
# --config-dir (video-<channel>.toml for every channel, supervisor.toml,
# control.toml), the tracked scripts (gpu-keepalive.sh, gpu-preflight.sh)
# and, through `notele-supervisor --check`, the programs the supervisor
# config names. A missing or non-executable one stops it with exit 3 and
# its path. It never runs cargo: build first.
#
# Usage: scripts/install-units.sh --bin-dir <dir> --config-dir <dir>
#                                 [--ndi-dir <dir>] [--unit-dir <dir>]
#                                 [--channels 1[,2...]] [--link] [--no-reload]
#        scripts/install-units.sh --uninstall [--unit-dir <dir>] [--no-reload]
#   --bin-dir     where the release binaries are (for example target/release)
#   --config-dir  where video-<c>.toml, supervisor.toml and control.toml are
#   --ndi-dir     the NDI runtime's directory (libndi.so.6), written into the
#                 units as NDI_RUNTIME_DIR_V6; without it the line is left out
#   --unit-dir    where the units are written (default ~/.config/systemd/user,
#                 a directory the user manager reads). Any other directory is
#                 a scratch prefix: give --link so systemd sees the units
#                 (`systemctl --user link`, undone by --uninstall)
#   --channels    the channels, comma separated (default 1)
#   --link        `systemctl --user link` every rendered unit
#   --no-reload   do not run `systemctl --user daemon-reload` (tests)
#   --uninstall   disable and unlink the units rendered into --unit-dir,
#                 then remove them (only files this script wrote)
# Exit: 0 done; 2 usage; 3 a file the units need is missing or unusable, or
# a unit of that name already exists and was not written by this script; 4
# systemctl failed.
set -euo pipefail

here=$(cd "$(dirname "$0")" && pwd -P)
repo=$(cd "$here/.." && pwd -P)
templates="$repo/deploy/systemd"
marker="# Rendered by scripts/install-units.sh"

bin_dir="" config_dir="" ndi_dir="" unit_dir="" channels=1
link=0 reload=1 uninstall=0
while [ $# -gt 0 ]; do
  case "$1" in
    --bin-dir) bin_dir="$2"; shift 2 ;;
    --config-dir) config_dir="$2"; shift 2 ;;
    --ndi-dir) ndi_dir="$2"; shift 2 ;;
    --unit-dir) unit_dir="$2"; shift 2 ;;
    --channels) channels="$2"; shift 2 ;;
    --link) link=1; shift ;;
    --no-reload) reload=0; shift ;;
    --uninstall) uninstall=1; shift ;;
    -h|--help) sed -n '2,36p' "$0"; exit 0 ;;
    *) echo "install-units: unknown argument: $1" >&2; exit 2 ;;
  esac
done
default_unit_dir="${XDG_CONFIG_HOME:-$HOME/.config}/systemd/user"
unit_dir="${unit_dir:-$default_unit_dir}"
units="notele.target notele-video@.service notele-supervisor.service notele-gpu-keepalive.service notele-gpu-preflight.service"

reload_manager() {
  [ "$reload" -eq 1 ] || return 0
  systemctl --user daemon-reload || { echo "install-units: systemctl --user daemon-reload failed" >&2; exit 4; }
}

if [ "$uninstall" -eq 1 ]; then
  [ -d "$unit_dir" ] || { echo "install-units: no unit directory $unit_dir"; exit 0; }
  ours=""
  for u in $units; do
    f="$unit_dir/$u"
    if [ -f "$f" ] && grep -qF "$marker" "$f"; then ours="$ours $u"; fi
  done
  if [ -z "$ours" ]; then
    echo "install-units: nothing of ours in $unit_dir"
    exit 0
  fi
  if [ "$reload" -eq 1 ]; then
    # disable removes every link to the unit, `systemctl link`'s included.
    # shellcheck disable=SC2086  # a word list of unit names
    systemctl --user disable $ours > /dev/null 2>&1 || true
  fi
  for u in $ours; do rm -f "$unit_dir/$u"; done
  reload_manager
  echo "install-units: removed$ours from $unit_dir"
  exit 0
fi

[ -n "$bin_dir" ] || { echo "install-units: --bin-dir is required" >&2; exit 2; }
[ -n "$config_dir" ] || { echo "install-units: --config-dir is required" >&2; exit 2; }
if ! [[ "$channels" =~ ^[0-9]+(,[0-9]+)*$ ]]; then
  echo "install-units: --channels takes channel numbers, comma separated (got \`$channels\`)" >&2
  exit 2
fi

fail() { echo "install-units: $1" >&2; exit 3; }
# An absolute, physical path without characters systemd would read as
# specifiers, quotes or separators.
absolute() {
  local d
  [ -d "$1" ] || fail "$2 $1: not a directory"
  d=$(cd "$1" && pwd -P)
  [[ "$d" =~ ^/[A-Za-z0-9/._+-]*$ ]] || fail "$2 $d: only letters, digits and / . _ + - are allowed in a path written into a unit"
  echo "$d"
}
bin_dir=$(absolute "$bin_dir" --bin-dir)
config_dir=$(absolute "$config_dir" --config-dir)
[ -z "$ndi_dir" ] || ndi_dir=$(absolute "$ndi_dir" --ndi-dir)
mkdir -p "$unit_dir"
unit_dir=$(absolute "$unit_dir" --unit-dir)

need_exec() { [ -f "$1" ] && [ -x "$1" ] || fail "missing or not executable: $1"; }
need_file() { [ -f "$1" ] && [ -r "$1" ] || fail "missing or unreadable: $1"; }
need_exec /bin/bash
need_exec "$bin_dir/notele-video"
need_exec "$bin_dir/notele-supervisor"
need_file "$repo/scripts/hil/gpu-keepalive.sh"
need_file "$repo/scripts/hil/gpu-preflight.sh"
need_file "$config_dir/supervisor.toml"
need_file "$config_dir/control.toml"
video_units=""
for c in $(echo "$channels" | tr ',' ' '); do
  need_file "$config_dir/video-$c.toml"
  video_units="$video_units notele-video@$c.service"
done
video_units="${video_units# }"
if [ -n "$ndi_dir" ] && [ ! -e "$ndi_dir/libndi.so.6" ] && [ ! -e "$ndi_dir/libndi.dylib" ]; then
  fail "--ndi-dir $ndi_dir holds no libndi.so.6"
fi
check_out=$("$bin_dir/notele-supervisor" --config "$config_dir/supervisor.toml" --check 2>&1) \
  || fail "the supervisor config does not check: $(echo "$check_out" | tail -n 3)"
for u in $units; do
  [ -f "$templates/$u" ] || fail "missing template $templates/$u"
  f="$unit_dir/$u"
  if [ -e "$f" ] && ! grep -qF "$marker" "$f" 2> /dev/null; then
    fail "$f exists and was not written by this script; remove it or choose another --unit-dir"
  fi
done

# The placeholders, rendered; the NDI line is dropped without --ndi-dir.
for u in $units; do
  tmp="$unit_dir/.$u.tmp"
  {
    echo "$marker from deploy/systemd/$u; edit the template, not this file."
    if [ -n "$ndi_dir" ]; then
      cat "$templates/$u"
    else
      grep -v '@NDI_DIR@' "$templates/$u"
    fi
  } | sed -e "s|@BIN_DIR@|$bin_dir|g" -e "s|@CONFIG_DIR@|$config_dir|g" \
          -e "s|@REPO_DIR@|$repo|g" -e "s|@NDI_DIR@|$ndi_dir|g" \
          -e "s|@VIDEO_UNITS@|$video_units|g" > "$tmp"
  if grep -q '@[A-Z_]*@' "$tmp"; then
    left=$(grep -o '@[A-Z_]*@' "$tmp" | head -n 1)
    rm -f "$tmp"
    fail "unrendered placeholder left in $u: $left"
  fi
  mv "$tmp" "$unit_dir/$u"
done
echo "install-units: rendered $units into $unit_dir (channels $channels${ndi_dir:+, NDI runtime $ndi_dir})"

if [ "$link" -eq 1 ]; then
  [ "$reload" -eq 1 ] || fail "--link needs systemctl (it cannot be combined with --no-reload)"
  if [ "$unit_dir" != "$(cd "$default_unit_dir" 2> /dev/null && pwd -P || echo "$default_unit_dir")" ]; then
    for u in $units; do
      systemctl --user link "$unit_dir/$u" > /dev/null || { echo "install-units: systemctl --user link $unit_dir/$u failed" >&2; exit 4; }
    done
    echo "install-units: linked into the user manager (undo: $0 --uninstall --unit-dir $unit_dir)"
  fi
fi
reload_manager
