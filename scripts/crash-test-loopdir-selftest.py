#!/usr/bin/env python3
"""scripts/crash-test-loopdir-selftest.py: the crash test's per-prefix lock
and owned loop directory (scripts/crash-test-loopdir.sh, sourced by
crash-test.sh; t_09bad2e3 review r1 B3) on a scratch root. Exit 0 PASS (or
NOT RUN where flock(1) is missing off Linux), 1 FAIL.

Each leg is a bash run of the real helper in crash-test.sh's order: the
lock, the stale check, the directory made with its owner marker, the
release, each failure NOT RUN (exit 3) as crash-test.sh does it.
- Two preparations of one prefix at once: the second is NOT RUN naming the
  first's pid, and the first's directory and files are untouched; once the
  first releases, its directory is gone and a new run goes ahead.
- A first run killed with SIGKILL: once its last child has ended (a child
  still running holds the lock, as an ffmpeg still writing would) the lock
  is free, and the next run removes the directory it left (owner marker,
  harness files only), saying so.
- A directory of that name the harness did not make is NOT RUN and left as
  it was: no owner marker, a marker of something else, a file that is not
  the harness's beside the marker, a subdirectory, a symlink in its place.
- A run that made no directory removes none on release.
- crash-test.sh sources the helper, takes the lock before the stale check,
  makes the directory only through it, releases it in its cleanup and
  starts its background children without fd 9.

flock(1) is util-linux, Linux only: without it this test prints NOT RUN and
exits 0 off Linux, and fails on Linux, where crash-test.sh needs it.
"""

import os
import platform
import shutil
import signal
import subprocess
import sys
import tempfile
import time

HERE = os.path.dirname(os.path.abspath(__file__))
HELPER = os.path.join(HERE, "crash-test-loopdir.sh")
FAILS = []

# crash-test.sh's sequence, with NOT RUN as its not_run gives it. $1 root,
# $2 prefix, $3 what to do once the directory exists: "hold" (write a remux,
# mark ready, wait for go), "kill" (write a remux, mark ready, wait to be
# killed) or "done" (release at once).
PREPARE = r'''
set -euo pipefail
not_run() { echo "NOT RUN: $1"; exit 3; }
. "$HELPER"
root=$1 prefix=$2 mode=$3
dir="$root/notele-crash-$prefix.loop"
loop_lock "$root" "$prefix" "selftest $mode" || not_run "$loop_error"
trap 'loop_release' EXIT
loop_clear_stale "$dir" || not_run "$loop_error"
[ -z "$loop_stale" ] || echo "STALE: $loop_stale"
loop_make "$dir" || not_run "$loop_error"
echo "made $dir"
case "$mode" in
  hold|kill)
    echo "remux of pid $$" > "$dir/remux.mov"
    : > "$root/ready-$mode"
    for _ in $(seq 1 200); do [ -e "$root/go" ] && break; sleep 0.1; done ;;
esac
'''


def check(what, ok, detail=""):
    print(f"crash-test-loopdir-selftest: {'ok' if ok else 'FAILED'}: {what}{'' if ok else ': ' + str(detail)}")
    if not ok:
        FAILS.append(what)


def bash(script, *args, **kw):
    env = {**os.environ, "HELPER": HELPER}
    return subprocess.run(["bash", "-c", script, "prepare", *args], capture_output=True, text=True, env=env, timeout=60, **kw)


def popen(*args):
    env = {**os.environ, "HELPER": HELPER}
    return subprocess.Popen(["bash", "-c", PREPARE, "prepare", *args], stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, env=env)


def wait_for(path, limit=10.0):
    t0 = time.monotonic()
    while not os.path.exists(path):
        if time.monotonic() - t0 > limit:
            return False
        time.sleep(0.05)
    return True


def snapshot(d):
    """{name: (inode, mtime_ns, bytes)} of every entry under <d>."""
    out = {}
    for base, dirs, files in os.walk(d):
        for n in dirs + files:
            p = os.path.join(base, n)
            st = os.lstat(p)
            out[os.path.relpath(p, d)] = (st.st_ino, st.st_mtime_ns, open(p, "rb").read() if os.path.isfile(p) and not os.path.islink(p) else None)
    return out


def static_checks():
    text = open(os.path.join(HERE, "crash-test.sh")).read()
    check("crash-test.sh sources crash-test-loopdir.sh", '. "$repo/scripts/crash-test-loopdir.sh"' in text)
    lock, stale = text.find('loop_lock "$loop_parent" "$prefix"'), text.find('loop_clear_stale "$loop_dir"')
    check("crash-test.sh takes the lock before the stale check", 0 < lock < stale, (lock, stale))
    check("crash-test.sh makes the loop directory only through loop_make", 'loop_make "$loop_dir"' in text and "mkdir -m 700" not in text
          and 'rm -rf "$loop_dir"' not in text)
    cleanup = text[text.find("cleanup() {"):text.find("trap cleanup EXIT")]
    check("crash-test.sh's cleanup releases the lock and its own directory", "loop_release" in cleanup)
    bg = [line for line in text.splitlines() if line.rstrip().endswith("&") and not line.lstrip().startswith("#")]
    check("crash-test.sh starts every background child without fd 9", bg and all("9>&-" in line for line in bg),
          [line.strip() for line in bg if "9>&-" not in line])


def main():
    static_checks()
    if not shutil.which("flock"):
        if platform.system() == "Linux":
            check("flock(1) is on PATH (util-linux; crash-test.sh needs it)", False)
        else:
            print(f"crash-test-loopdir-selftest: the lock legs NOT RUN: flock(1) is util-linux, not on this {platform.system()} host")
            return 1 if FAILS else 0
    root = tempfile.mkdtemp(prefix="crash-loopdir-selftest.")
    try:
        d = os.path.join(root, "notele-crash-p.loop")

        # Two preparations of one prefix at once.
        a = popen(root, "p", "hold")
        check("run A holds the lock and made its directory", wait_for(os.path.join(root, "ready-hold")), a.poll())
        before = snapshot(d)
        b = bash(PREPARE, root, "p", "done")
        check("run B, while A prepares: NOT RUN (exit 3) naming A's pid", b.returncode == 3 and "NOT RUN: another crash test of prefix p holds"
              in b.stdout and f"pid {a.pid} " in b.stdout, (b.returncode, b.stdout + b.stderr))
        check("run B left A's directory and files as they were (inode, time, bytes)", snapshot(d) == before, (before, snapshot(d)))
        open(os.path.join(root, "go"), "w").close()
        out, _ = a.communicate(timeout=30)
        os.unlink(os.path.join(root, "go"))
        check("run A ends 0 and removes its own directory", a.returncode == 0 and not os.path.exists(d), (a.returncode, out))
        b = bash(PREPARE, root, "p", "done")
        check("run B once A has released: goes ahead, and removes its directory", b.returncode == 0 and "made " in b.stdout
              and not os.path.exists(d), (b.returncode, b.stdout + b.stderr))

        # A run killed with SIGKILL: the lock is free, its directory is the
        # next run's to remove.
        k = popen(root, "p", "kill")
        check("run K holds the lock and made its directory", wait_for(os.path.join(root, "ready-kill")), k.poll())
        os.kill(k.pid, signal.SIGKILL)
        k.wait()
        check("run K killed: its directory is left behind", os.path.isfile(os.path.join(d, "remux.mov")))
        # K's foreground child (its sleep; in crash-test.sh an ffmpeg or
        # mov-cycle.py still writing there) holds fd 9 until it ends, so
        # the directory cannot be taken from under it: try for up to 5 s.
        for _ in range(50):
            b = bash(PREPARE, root, "p", "done")
            if "holds" not in b.stdout:
                break
            time.sleep(0.1)
        check("the next run takes the lock, removes K's directory and says so", b.returncode == 0 and f"STALE: removed {d}" in b.stdout
              and "crash-test.sh pid" in b.stdout and not os.path.exists(d), (b.returncode, b.stdout + b.stderr))

        # Directories the harness did not make: NOT RUN, nothing deleted.
        def foreign(what, make, word):
            make()
            before = snapshot(root)
            r = bash(PREPARE, root, "p", "done")
            check(f"a directory of that name {what}: NOT RUN naming it", r.returncode == 3 and "NOT RUN: " in r.stdout and word in r.stdout,
                  (r.returncode, r.stdout + r.stderr))
            after = snapshot(root)
            check(f"a directory of that name {what}: left as it was", {k: v for k, v in after.items() if not k.endswith(".lock")}
                  == {k: v for k, v in before.items() if not k.endswith(".lock")}, (before, after))
            if os.path.islink(d) or os.path.isfile(d):
                os.unlink(d)
            else:
                shutil.rmtree(d)

        def write(path, text):
            with open(path, "w") as f:
                f.write(text)

        foreign("without an owner marker", lambda: (os.mkdir(d), write(os.path.join(d, "precious"), "keep")), "no crash-test.sh owner marker")
        foreign("whose marker names something else", lambda: (os.mkdir(d), write(os.path.join(d, "owner"), "someone else\n")),
                "no crash-test.sh owner marker")
        foreign("with a file that is not the harness's beside the marker",
                lambda: (os.mkdir(d), write(os.path.join(d, "owner"), "crash-test.sh pid 1\n"), write(os.path.join(d, "notes.txt"), "keep")),
                "holds notes.txt")
        foreign("with a subdirectory named like a harness file",
                lambda: (os.mkdir(d), write(os.path.join(d, "owner"), "crash-test.sh pid 1\n"), os.mkdir(os.path.join(d, "loop.mov"))),
                "not a regular file")
        other = os.path.join(root, "elsewhere")
        os.mkdir(other)
        write(os.path.join(other, "owner"), "crash-test.sh pid 1\n")
        foreign("that is a symlink to a harness-looking directory", lambda: os.symlink(other, d), "not a directory")
        check("the symlink's target is untouched", os.path.isfile(os.path.join(other, "owner")))
        foreign("that is a plain file", lambda: write(d, "keep"), "not a directory")

        # A run that made no directory removes none on release.
        os.mkdir(d)
        write(os.path.join(d, "owner"), "crash-test.sh pid 1\n")
        r = bash('set -euo pipefail\n. "$HELPER"\nloop_lock "$1" p "no make" || exit 3\nloop_release\n', root)
        check("a run that made no directory removes none on release", r.returncode == 0 and os.path.isfile(os.path.join(d, "owner")),
              (r.returncode, r.stdout + r.stderr))
        r = bash('set -euo pipefail\n. "$HELPER"\nloop_lock "$1" p "after release" || { echo "$loop_error"; exit 3; }\n', root)
        check("and the lock is free after its release", r.returncode == 0, (r.returncode, r.stdout + r.stderr))
    except Exception as e:  # noqa: BLE001  (a leg that could not run is a failure, never a traceback)
        check("every leg could run", False, repr(e))
    finally:
        shutil.rmtree(root, ignore_errors=True)
    if FAILS:
        print(f"crash-test-loopdir-selftest: FAIL ({len(FAILS)} cases)")
        return 1
    print("crash-test-loopdir-selftest: PASS")
    return 0


if __name__ == "__main__":
    sys.exit(main())
