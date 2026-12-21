#!/usr/bin/env bash
# scripts/build-gst-ndi.sh: build GStreamer's NDI plugin (gst-plugin-ndi from
# gst-plugins-rs, MPL-2.0) in user space, against the host's GStreamer, and
# install it where GStreamer finds it without any environment variable
# (D-056, docs/RUNBOOK.md "First-use host setup (Ubuntu 26.04)").
#
# Ubuntu ships no NDI plugin. This builds only the plugin: it loads the NDI
# runtime at run time (libndi.so.6, from $NDI_RUNTIME_DIR_V6 or the library
# path). The runtime is NDI's, installed by Caleb after accepting its licence;
# this script never downloads, copies or redistributes it (AGENTS.md rule 9).
#
# Usage: scripts/build-gst-ndi.sh [--check] [--src <dir>] [--dest <dir>]
#   --check  only report whether ndisrc/ndisink resolve and the runtime loads
#   --src    where gst-plugins-rs is cloned (default ~/.cache/notele-src/gst-plugins-rs)
#   --dest   install directory (default ~/.local/share/gstreamer-1.0/plugins,
#            GStreamer's per-user plugin directory, scanned by default)
#
# Needs: git, a C toolchain, pkg-config and the GStreamer development files
# (bootstrap tier 1 + tier 2), and rustup (the toolchain named below is
# installed in user space on first use). No root.
#
# Exit: 0 built (or --check: plugin and runtime OK); 1 build or verify
# failure; 2 usage; 3 --check: plugin present but no NDI runtime found.
set -euo pipefail

# Pinned source. gst-plugins-rs tags each GStreamer binary release; this is
# the one released with GStreamer 1.28.2, Ubuntu 26.04's GStreamer. The plugin
# needs GStreamer >= 1.18 only, so it also loads on newer 1.28.x.
GST_RS_URL=https://gitlab.freedesktop.org/gstreamer/gst-plugins-rs.git
GST_RS_TAG=gstreamer-1.28.2
GST_RS_COMMIT=08eeb63ff2f74405447089f20c48868478a6076d
# Toolchain for this build only (the repo's rust-toolchain.toml pins the
# workspace; gst-plugins-rs is built outside it).
RUST_TC=1.100.1

src="${HOME}/.cache/notele-src/gst-plugins-rs"
dest="${XDG_DATA_HOME:-$HOME/.local/share}/gstreamer-1.0/plugins"
check=0
while [ $# -gt 0 ]; do
  case "$1" in
    --check) check=1 ;;
    --src) src=${2:?--src needs a directory}; shift ;;
    --dest) dest=${2:?--dest needs a directory}; shift ;;
    -h|--help) sed -n '2,25p' "$0"; exit 0 ;;
    *) echo "build-gst-ndi: unknown argument: $1" >&2; exit 2 ;;
  esac
  shift
done

runtime_ok() {
  local d="${NDI_RUNTIME_DIR_V6:-}"
  if [ -n "$d" ] && [ -e "$d/libndi.so.6" ]; then
    echo "NDI runtime: $d/libndi.so.6"; return 0
  fi
  if ldconfig -p 2>/dev/null | grep -q 'libndi\.so\.6'; then
    echo "NDI runtime: libndi.so.6 on the library path"; return 0
  fi
  echo "NDI runtime: not found (set NDI_RUNTIME_DIR_V6 to the directory holding libndi.so.6; installing it is Caleb's step)"
  return 1
}

verify() {
  local rc=0
  # A fresh registry, so a stale cache can't hide a missing or broken plugin.
  local reg
  reg=$(mktemp "${TMPDIR:-/tmp}/gst-ndi-registry.XXXXXX")
  for el in ndisrc ndisink ndisrcdemux ndisinkcombiner; do
    if GST_REGISTRY_1_0="$reg" gst-inspect-1.0 --exists "$el"; then
      echo "element $el: OK"
    else
      echo "element $el: MISSING"; rc=1
    fi
  done
  rm -f "$reg"
  return $rc
}

if [ "$check" = 1 ]; then
  verify || exit 1
  runtime_ok || exit 3
  exit 0
fi

for t in git pkg-config gst-inspect-1.0 cc; do
  command -v "$t" >/dev/null || { echo "build-gst-ndi: $t not found (bootstrap tier 1 + 2)" >&2; exit 1; }
done
pkg-config --exists gstreamer-1.0 gstreamer-base-1.0 gstreamer-video-1.0 gstreamer-audio-1.0 \
  || { echo "build-gst-ndi: GStreamer development files missing (bootstrap --tier2)" >&2; exit 1; }
RUSTUP=$(command -v rustup || echo "$HOME/.cargo/bin/rustup")
[ -x "$RUSTUP" ] || { echo "build-gst-ndi: rustup not found (docs/RUNBOOK.md: rustup in user space)" >&2; exit 1; }

echo "GStreamer $(pkg-config --modversion gstreamer-1.0); gst-plugins-rs $GST_RS_TAG ($GST_RS_COMMIT)"
if [ ! -d "$src/.git" ]; then
  mkdir -p "$(dirname "$src")"
  git clone --quiet --depth 1 --branch "$GST_RS_TAG" "$GST_RS_URL" "$src"
else
  git -C "$src" fetch --quiet --depth 1 origin "refs/tags/$GST_RS_TAG:refs/tags/$GST_RS_TAG"
  git -C "$src" checkout --quiet "$GST_RS_TAG"
fi
got=$(git -C "$src" rev-parse 'HEAD^{commit}')
[ "$got" = "$GST_RS_COMMIT" ] || { echo "build-gst-ndi: $GST_RS_TAG is $got, expected $GST_RS_COMMIT (tag moved?)" >&2; exit 1; }

"$RUSTUP" toolchain list | grep -q "^$RUST_TC" || "$RUSTUP" toolchain install "$RUST_TC" --profile minimal
# Only this package, release, against the locked dependency set of the tag.
# The target directory is pinned to the checkout: the engine's build exports
# CARGO_TARGET_DIR (docs/RUNBOOK.md §2.6), and inheriting it would put the
# plugin in the engine's cache, where the line below does not look.
( cd "$src" && CARGO_TARGET_DIR="$src/target" "$RUSTUP" run "$RUST_TC" cargo build --locked --release -p gst-plugin-ndi )
so="$src/target/release/libgstndi.so"
[ -f "$so" ] || { echo "build-gst-ndi: $so not produced" >&2; exit 1; }
mkdir -p "$dest"
install -m 0644 "$so" "$dest/libgstndi.so"
echo "installed: $dest/libgstndi.so"
verify || exit 1
runtime_ok || echo "(the plugin is installed; it will report the missing runtime when a pipeline starts)"
exit 0
