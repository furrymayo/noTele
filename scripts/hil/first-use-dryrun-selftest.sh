#!/usr/bin/env bash
# scripts/hil/first-use-dryrun-selftest.sh: checks what first-use-dryrun.sh
# does before it starts anything (card t_6b752483): every missing tool, a
# missing cargo, binaries that can or cannot run without a build, a failed
# build and an NDI runtime the shell does not name each end with the script's
# own exit code and a line that says what to do, never with bash's bare
# "line N: command not found". It runs on any host: each case gets a PATH of
# its own (the real base tools it needs plus fakes of nvidia-smi, curl, jq,
# pgrep and, where the case says so, cargo), a fake target directory and a
# fake notele-video whose `--ndi-list` reports the runtime missing, so a case
# that gets past the toolchain checks stops there (exit 3) and nothing starts.
# Exit 0 when every case gives the expected exit code and words, 1 otherwise.
# SELFTEST_VERBOSE=1 prints every case's output, not only a failing one's.
set -euo pipefail

here=$(cd "$(dirname "$0")" && pwd)
repo=$(cd "$here/../.." && pwd -P)
dry="$here/first-use-dryrun.sh"
work=$(mktemp -d "${TMPDIR:-/tmp}/first-use-dryrun-selftest.XXXXXX")
trap 'rm -rf "$work"' EXIT
bash_bin=$(command -v bash)

# The real tools the dry run calls before its NDI check.
mkdir -p "$work/base"
for t in dirname date mkdir tee id head od tr find grep tail cat seq sleep rm awk sed git; do
  p=$(command -v "$t" || true)
  if [ -z "$p" ]; then
    echo "first-use-dryrun-selftest: this host has no $t" >&2
    exit 1
  fi
  ln -s "$p" "$work/base/$t"
done
# Fakes: present on PATH, never needed for real before the NDI check.
# sha256sum is a fake so a host without it (macOS) runs the cases too.
mkdir -p "$work/fake" "$work/fake-no-curl-jq"
fake() { printf '#!/bin/sh\n%s\n' "$2" > "$work/fake/$1"; chmod +x "$work/fake/$1"; }
fake nvidia-smi 'echo "P8, 405 MHz"'
fake curl 'exit 1'
fake jq 'exit 1'
fake sha256sum 'exit 1'
fake pgrep 'exit 1' # nothing else running
for t in nvidia-smi sha256sum pgrep; do cp "$work/fake/$t" "$work/fake-no-curl-jq/$t"; done

# The synthetic venue files the script looks for (--source other: no clip).
mkdir -p "$work/data/synvenue/venue"
: > "$work/data/synvenue/venue/venue.toml"
: > "$work/data/synvenue/keyer.toml"

# A fake target directory: the four binaries, notele-video's --ndi-list says
# the runtime is missing and names the NDI_RUNTIME_DIR_V6 it was given.
tgt="$work/tgt"
mkdir -p "$tgt/release"
make_bins() { # make_bins fresh|old|other
  local b
  for b in notele-control notele-render notele-video notele-tools; do
    printf '#!/bin/sh\necho "notele-video: NDI unavailable: selftest runtime missing (NDI_RUNTIME_DIR_V6=${NDI_RUNTIME_DIR_V6:-unset})" >&2\nexit 2\n' > "$tgt/release/$b"
    chmod +x "$tgt/release/$b"
    if [ "$1" = other ]; then
      echo "$tgt/release/$b: /elsewhere/noTele/crates/engine/src/lib.rs" > "$tgt/release/$b.d"
    else
      echo "$tgt/release/$b: $repo/crates/engine/src/lib.rs" > "$tgt/release/$b.d"
    fi
    [ "$1" = old ] && touch -t 200001010000 "$tgt/release/$b"
  done
  return 0
}

# A home per case: <name> [cargo-env ok|fail] [ndi]
make_home() {
  local h="$work/home-$1"
  rm -rf "$h"
  mkdir -p "$h"
  if [ -n "${2:-}" ]; then
    mkdir -p "$h/.cargo/bin"
    # shellcheck disable=SC2016  # written for the case's own shell
    printf 'case ":${PATH}:" in *":%s/.cargo/bin:"*) ;; *) export PATH="%s/.cargo/bin:$PATH" ;; esac\n' "$h" "$h" > "$h/.cargo/env"
    if [ "$2" = ok ]; then
      printf '#!/bin/sh\necho "$*" >> "%s/cargo.log"\nexit 0\n' "$h" > "$h/.cargo/bin/cargo"
    else
      printf '#!/bin/sh\necho "error: could not compile (selftest)" >&2\nexit 101\n' > "$h/.cargo/bin/cargo"
    fi
    chmod +x "$h/.cargo/bin/cargo"
  fi
  if [ "${3:-}" = ndi ]; then
    mkdir -p "$h/ndi"
    : > "$h/ndi/libndi.so.6"
  fi
  echo "$h"
}

fails=0
# case_ <name> <want exit> <home> <fakes dir> <want text>... -- <dry-run args>
case_() {
  local name="$1" want="$2" home="$3" fakes="$4"
  shift 4
  local texts=()
  while [ "$1" != -- ]; do texts+=("$1"); shift; done
  shift
  local out rc=0
  out=$(env -i HOME="$home" PATH="$fakes:$work/base" NOTELE_DATA="$work/data" \
    NOTELE_TOKEN_FILE="${token:-$work/token}" CARGO_TARGET_DIR="$tgt" XDG_RUNTIME_DIR="$work/run" \
    TMPDIR="$work" "$bash_bin" "$dry" --source 'SELFTEST (none)' "$@" 2>&1) || rc=$?
  local ok=1 t
  [ "$rc" -eq "$want" ] || ok=0
  for t in "${texts[@]}"; do [[ "$out" == *"$t"* ]] || ok=0; done
  # The point of the card: never bash's own error.
  case "$out" in *"command not found"*|*"No such file or directory"*) ok=0 ;; esac
  if [ "$ok" -eq 1 ]; then
    echo "ok   $name (exit $rc)"
    # shellcheck disable=SC2001  # indent every line
    [ -z "${SELFTEST_VERBOSE:-}" ] || echo "$out" | sed 's/^/     /'
  else
    echo "FAIL $name: exit $rc (want $want; want text: ${texts[*]}), output:"
    # shellcheck disable=SC2001  # indent every line
    echo "$out" | sed 's/^/     /'
    fails=$((fails + 1))
  fi
}

ndi_missing="NOT RUN: notele-video: NDI unavailable: selftest runtime missing"

rm -f "$tgt/release/"*
h=$(make_home nocargo)
case_ "no cargo, no rustup, no binaries: NOT RUN" 3 "$h" "$work/fake" \
  "NOT RUN: cargo is not on PATH" "rustup is not installed for this account" "docs/RUNBOOK.md §2.6" \
  "notele-control is missing" "--no-build" --
make_bins old
case_ "no cargo, binaries older than the tree: NOT RUN" 3 "$h" "$work/fake" \
  "NOT RUN: cargo is not on PATH" "is newer than notele-control" "--no-build" --
make_bins other
case_ "no cargo, binaries from another checkout: NOT RUN" 3 "$h" "$work/fake" \
  "NOT RUN: cargo is not on PATH" "notele-control was not built from this checkout" --
make_bins fresh
case_ "no cargo, binaries up to date: used as built" 3 "$h" "$work/fake" \
  "used as built" "$ndi_missing" --
make_bins old
case_ "--no-build: no toolchain check" 3 "$h" "$work/fake" "$ndi_missing" -- --no-build

h=$(make_home envok ok)
make_bins old
case_ "cargo only via ~/.cargo/env: read and built" 3 "$h" "$work/fake" \
  "cargo was not on this shell's PATH; using rustup's" "building the release binaries" "$ndi_missing" --
n=$( (wc -l < "$h/cargo.log") 2> /dev/null | tr -d ' ' || true)
if [ "$n" = 4 ] && grep -q -- "--features ndi --bin notele-video" "$h/cargo.log"; then
  echo "ok   cargo from ~/.cargo/env ran the four builds"
else
  echo "FAIL cargo from ~/.cargo/env: $n builds, want 4:"
  sed 's/^/     /' "$h/cargo.log" 2> /dev/null || true
  fails=$((fails + 1))
fi

h=$(make_home buildfail fail)
case_ "failed build: exit 2, names --no-build" 2 "$h" "$work/fake" \
  "the release build failed" "--no-build" --

h=$(make_home ndi "" ndi)
make_bins fresh
case_ "NDI_RUNTIME_DIR_V6 unset, ~/ndi has the runtime: set" 3 "$h" "$work/fake" \
  "NDI_RUNTIME_DIR_V6 was not set in this shell; using $h/ndi" "NDI_RUNTIME_DIR_V6=$h/ndi" --
h=$(make_home nondi)
case_ "no runtime anywhere: NOT RUN names §2.5" 3 "$h" "$work/fake" \
  "$ndi_missing (NDI_RUNTIME_DIR_V6=unset) (docs/RUNBOOK.md §2.5)" --

case_ "no curl and no jq: NOT RUN names both" 3 "$h" "$work/fake-no-curl-jq" \
  "NOT RUN: not on PATH: curl jq." "docs/RUNBOOK.md §2.3" --
# Something no check foresees (here the token's directory cannot be made)
# still ends with the script's own line naming the command.
token=/dev/null/token case_ "an unforeseen failure is named" 1 "$h" "$work/fake" \
  "first-use-dryrun: stopped: \"mkdir -p" "failed (exit 1) at line" --
rm -f "$work/fake/nvidia-smi"
case_ "no nvidia-smi: NOT RUN" 3 "$h" "$work/fake" "NOT RUN: no nvidia-smi" --

if [ "$fails" -ne 0 ]; then
  echo "first-use-dryrun-selftest: $fails case(s) failed"
  exit 1
fi
echo "first-use-dryrun-selftest: all cases pass"
