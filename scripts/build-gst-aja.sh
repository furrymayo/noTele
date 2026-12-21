#!/usr/bin/env bash
# scripts/build-gst-aja.sh: build the AJA SDK (libajantv2, MIT) and
# GStreamer's aja plugin (gst-plugins-bad, LGPL-2.1+) in user space, against
# the host's GStreamer (D-057, docs/RUNBOOK.md "AJA Corvid 88 driver").
#
# Ubuntu does not package libgstaja.so. This builds:
#   1. libajantv2 at a pinned release tag, as a static library, plus AJA's
#      supportlog tool for the bench check (which cards the driver sees, the
#      driver and SDK versions, the firmware date and the card's state). The
#      SDK's demos are not built: one of them needs ALSA headers, which the
#      host set does not carry, and none is needed here;
#   2. the aja plugin alone from the gst-plugins-bad release that matches the
#      host's GStreamer, linked against that libajantv2;
# and installs the plugin to the user's GStreamer plugin directory (scanned
# by default). Nothing goes into the repo; no AJA file is ever committed
# (AGENTS.md rule 9). The kernel driver is separate: AJA's DKMS package,
# installed by Caleb (RUNBOOK).
#
# Usage: scripts/build-gst-aja.sh [--check] [--work <dir>] [--dest <dir>]
#   --check  only report whether the aja elements resolve and the driver is loaded
#   --work   build directory (default ~/.cache/notele-src/aja)
#   --dest   plugin install directory (default ~/.local/share/gstreamer-1.0/plugins)
#
# Needs: bootstrap --host (git, C/C++ toolchain, pkg-config, cmake, meson,
# ninja-build, GStreamer development files). No root.
#
# Exit: 0 built (or --check: elements present and driver loaded); 1 failure;
# 2 usage; 3 --check: elements present but the driver is not loaded.
set -euo pipefail

AJA_URL=https://github.com/aja-video/libajantv2.git
AJA_TAG=ntv2_18_0_0
AJA_COMMIT=4add45239a03960aa36de6fef326ee1b753e8ec9
# The gst-plugins-bad release must equal the host's GStreamer (the plugin
# is built against the installed core and base libraries). Ubuntu 26.04's
# GStreamer is held at 1.28.2 on the first-use workstation (D-056 (b)).
GST_VER=1.28.2
GST_SHA256=6467e3964828f4d7d08bfe1fbb4d76287a1c8fa76674e59e101a149c020fefd7
GST_URL=https://gstreamer.freedesktop.org/src/gst-plugins-bad/gst-plugins-bad-$GST_VER.tar.xz

work="${HOME}/.cache/notele-src/aja"
dest="${XDG_DATA_HOME:-$HOME/.local/share}/gstreamer-1.0/plugins"
check=0
while [ $# -gt 0 ]; do
  case "$1" in
    --check) check=1 ;;
    --work) work=${2:?--work needs a directory}; shift ;;
    --dest) dest=${2:?--dest needs a directory}; shift ;;
    -h|--help) sed -n '2,27p' "$0"; exit 0 ;;
    *) echo "build-gst-aja: unknown argument: $1" >&2; exit 2 ;;
  esac
  shift
done

verify() {
  local rc=0 reg
  reg=$(mktemp "${TMPDIR:-/tmp}/gst-aja-registry.XXXXXX")
  for el in ajasrc ajasink ajasrcdemux ajasinkcombiner; do
    if GST_REGISTRY_1_0="$reg" gst-inspect-1.0 --exists "$el"; then
      echo "element $el: OK"
    else
      echo "element $el: MISSING"; rc=1
    fi
  done
  rm -f "$reg"
  return $rc
}

driver_loaded() {
  if [ -d /sys/module/ajantv2 ]; then
    echo "driver: ajantv2 loaded; device nodes: $(echo /dev/ajantv2*)"
    return 0
  fi
  echo "driver: ajantv2 not loaded (installing AJA's DKMS package is Caleb's step, RUNBOOK)"
  return 1
}

if [ "$check" = 1 ]; then
  verify || exit 1
  driver_loaded || exit 3
  exit 0
fi

for t in git curl pkg-config cmake meson ninja c++ sha256sum; do
  command -v "$t" >/dev/null || { echo "build-gst-aja: $t not found (bootstrap --print ubuntu --host)" >&2; exit 1; }
done
have=$(pkg-config --modversion gstreamer-1.0 2>/dev/null || echo none)
[ "$have" = "$GST_VER" ] || {
  echo "build-gst-aja: host GStreamer is $have, this script pins gst-plugins-bad $GST_VER." >&2
  echo "  A GStreamer change is a planned maintenance step (D-056 (b)): update GST_VER and GST_SHA256 here." >&2
  exit 1
}

mkdir -p "$work"
aja_src="$work/libajantv2"
aja_build="$work/libajantv2-build"

echo "== libajantv2 $AJA_TAG ($AJA_COMMIT)"
if [ ! -d "$aja_src/.git" ]; then
  git clone --quiet --depth 1 --branch "$AJA_TAG" "$AJA_URL" "$aja_src"
fi
got=$(git -C "$aja_src" rev-parse 'HEAD^{commit}')
[ "$got" = "$AJA_COMMIT" ] || { echo "build-gst-aja: $aja_src is at $got, expected $AJA_COMMIT" >&2; exit 1; }
cmake -S "$aja_src" -B "$aja_build" -G Ninja -DCMAKE_BUILD_TYPE=Release \
  -DAJANTV2_DISABLE_DRIVER=ON -DAJANTV2_DISABLE_TESTS=ON -DAJANTV2_DISABLE_RDMA=ON \
  -DAJANTV2_DISABLE_DEMOS=ON -DAJA_DISABLE_NVIDIA=ON \
  -DAJANTV2_DISABLE_PLUGIN_LOAD=ON >"$work/libajantv2-cmake.log" 2>&1 \
  || { tail -30 "$work/libajantv2-cmake.log" >&2; exit 1; }
cmake --build "$aja_build" --target ajantv2 supportlog >"$work/libajantv2-build.log" 2>&1 \
  || { tail -40 "$work/libajantv2-build.log" >&2; exit 1; }
# No install step: GStreamer's meson looks for <include-dir>/libajantv2/
# ajantv2/includes/ntv2card.h, which is the source checkout's own layout
# (the checkout directory is named libajantv2 on purpose).
lib=$(find "$aja_build" -name 'libajantv2*.a' | head -1)
[ -n "$lib" ] || { echo "build-gst-aja: no libajantv2 static library under $aja_build" >&2; exit 1; }
[ -f "$aja_src/ajantv2/includes/ntv2card.h" ] \
  || { echo "build-gst-aja: libajantv2 headers not where GStreamer looks ($aja_src)" >&2; exit 1; }
echo "libajantv2: $lib"
b=$(find "$aja_build" -type f -name supportlog -perm -u+x | head -1)
[ -n "$b" ] && echo "tool: $b"

echo "== gst-plugins-bad $GST_VER (aja plugin only)"
tarball="$work/gst-plugins-bad-$GST_VER.tar.xz"
[ -f "$tarball" ] || curl -sSfL -o "$tarball" "$GST_URL"
echo "$GST_SHA256  $tarball" | sha256sum -c --quiet - || { echo "build-gst-aja: checksum mismatch on $tarball" >&2; exit 1; }
gsrc="$work/gst-plugins-bad-$GST_VER"
[ -d "$gsrc" ] || tar -C "$work" -xJf "$tarball"
gbuild="$work/gst-plugins-bad-$GST_VER-build"
if [ ! -f "$gbuild/build.ninja" ]; then
  meson setup "$gbuild" "$gsrc" --buildtype=release --wrap-mode=nofallback \
    -Dauto_features=disabled -Daja=enabled \
    -Daja-include-dir="$work" -Daja-lib-dir="$(dirname "$lib")" \
    -Dexamples=disabled -Dtests=disabled -Dintrospection=disabled -Ddoc=disabled -Dnls=disabled \
    >"$work/gst-aja-meson.log" 2>&1 || { tail -40 "$work/gst-aja-meson.log" >&2; exit 1; }
fi
ninja -C "$gbuild" sys/aja/libgstaja.so >"$work/gst-aja-build.log" 2>&1 \
  || { tail -40 "$work/gst-aja-build.log" >&2; exit 1; }
mkdir -p "$dest"
install -m 0644 "$gbuild/sys/aja/libgstaja.so" "$dest/libgstaja.so"
echo "installed: $dest/libgstaja.so"
verify || exit 1
driver_loaded || echo "(the plugin is installed; the elements find no card until the driver is loaded)"
exit 0
