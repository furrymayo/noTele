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
  the harness's beside the marker, a subdirectory, a symlink in its place
  (to a harness-looking directory, or to an empty one), a plain file. A
  real, empty directory there is an interrupted preparation's: the next
  run removes it with rmdir and says so (review r4, B9).
- An owner marker that is a FIFO, or a symlink to one, is refused at once
  without being read (a bounded wait), everything left as it was.
- A run that made no directory removes none on release.
- crash-test.sh's own cleanup() and log(), cut from it: after exits 0, 1,
  3, 4, 130 and 143, a SIGTERM and a log that cannot be written
  (crash-test.log a directory), the run's directory is gone, the lock free
  and the exit status the run's; with a teardown step that blocks (a
  stalled systemctl, a log tee blocked on a FIFO), TERM, INT and TERM to
  the process group end it within 10 s with the same result and no
  process left (review r3, B7); a TERM or INT inside loop_make, before its
  mkdir or after it, leaves no directory, exits 143 or 130, and the next
  run goes ahead (review r3, B8); a TERM or INT to the whole group as an
  external mkdir returns, after it made the directory, exits 143 or 130
  leaving at most an empty directory, which the next run clears (review
  r4, B9); when the directory was renamed and another made in its place, replaced by a symlink, or its marker rewritten, cleanup leaves
  what stands there (and the renamed original), says so, and frees the
  lock (review r2, B6, S4).
- crash-test.sh sources the helper, takes the lock before the stale check,
  makes the directory only through it, releases it in its cleanup (errexit
  off first, the release before the log) and starts its background
  children without fd 9.

Every wait has a monotonic deadline (30 s for a run to get ready, a 60 s
watchdog on a held run), and every child is reaped.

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
CHILDREN = []
READY_S, ORPHAN_S, BOUND_S = 30.0, 30.0, 10.0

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
    while [ ! -e "$root/go" ] && [ "$SECONDS" -lt 60 ]; do sleep 0.1; done ;;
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
    p = subprocess.Popen(["bash", "-c", PREPARE, "prepare", *args], stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, env=env,
                         start_new_session=True)
    CHILDREN.append(p)
    return p


def bounded(script, *args, limit=BOUND_S):
    """(exit status, output, seconds) of a bash run killed, with its whole
    process group, after <limit> s (status None)."""
    env = {**os.environ, "HELPER": HELPER}
    t0 = time.monotonic()
    p = subprocess.Popen(["bash", "-c", script, "prepare", *args], stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, env=env,
                         start_new_session=True)
    CHILDREN.append(p)
    try:
        out, _ = p.communicate(timeout=limit)
        return p.returncode, out, time.monotonic() - t0
    except subprocess.TimeoutExpired:
        os.killpg(p.pid, signal.SIGKILL)
        out, _ = p.communicate()
        return None, out, time.monotonic() - t0


def reap():
    for p in CHILDREN:
        if p.poll() is None:
            try:
                os.killpg(p.pid, signal.SIGKILL)
            except OSError:
                pass
            p.wait()


def wait_for(path, limit=READY_S):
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
    body = [line.strip() for line in cleanup.splitlines()[1:] if line.strip() and not line.strip().startswith("#")]
    check("crash-test.sh's cleanup turns errexit off before anything else it does",
          len(body) > 1 and body[0].startswith("local rc=$?") and body[1] == "set +e", body[:2])
    check("crash-test.sh's cleanup releases the loop directory and lock before its log line",
          0 < cleanup.find("  loop_release") < cleanup.find('log "crash-test: ended'), cleanup[-400:])
    bg = [line for line in text.splitlines() if line.rstrip().endswith("&") and not line.lstrip().startswith("#")]
    check("crash-test.sh starts every background child without fd 9", bg and all("9>&-" in line for line in bg),
          [line.strip() for line in bg if "9>&-" not in line])


# A run that ends through crash-test.sh's own cleanup(): its log() and
# cleanup() as they stand in crash-test.sh, the state they read stubbed, then
# the loop directory made and something done to it before the exit.
CLEANUP_RUN = r'''
set -euo pipefail
. "$HELPER"
root=$1 mode=$2
dir="$root/notele-crash-c.loop"
loop_lock "$root" c "cleanup $mode" || exit 3
out="$root/out-$mode"
mkdir -p "$out"
[ "$mode" != badlog ] || mkdir -p "$out/crash-test.log"
state_token="$root/commit-$mode" uid=0 installed=0 snd_pid="" sampler_pid="" sys_pids="" repo=/nonexistent
pgrep() { return 1; }
@LOG@
@CLEANUP@
case "$mode" in
  # A signal sent once, from inside the token's od (before the mkdir) or
  # from inside the stat that records the new directory's identity (inside
  # loop_make's window).
  od-*) od() { command od "$@"; [ -e "$root/signalled" ] || { : > "$root/signalled"; kill -s "${mode#od-}" $$; }; } ;;
  stat-*) stat() { command stat "$@"; [ -e "$root/signalled" ] || { : > "$root/signalled"; kill -s "${mode#stat-}" $$; }; } ;;
  # An external mkdir that makes the directory, then signals its whole
  # process group before it can report success (review r4, B9).
  mkdir-*) real=$(command -v mkdir); command mkdir -p "$root/shim"
    printf '#!/bin/sh\n"%s" "$@" || exit $?\n: > "%s/created"\nkill -s %s 0\nexit 91\n' "$real" "$root" "${mode#mkdir-}" > "$root/shim/mkdir"
    chmod +x "$root/shim/mkdir"; PATH="$root/shim:$PATH" ;;
esac
loop_make "$dir" || exit 3
printf remux > "$dir/remux.mov"
case "$mode" in
  exit-*) exit "${mode#exit-}" ;;
  # A teardown step that blocks: systemctl's stop stalls in a real sleep, or
  # the log's tee blocks opening a FIFO that nothing reads.
  hung-systemctl) installed=1
    systemctl() { [ -e "$root/entered" ] && return 0; : > "$root/entered"; sleep 120; } ;;
  fifo-log) mkfifo "$out/crash-test.log"; : > "$root/entered" ;;
  term) kill -TERM $$; sleep 5 ;;
  rename) mv "$dir" "$dir.saved"; mkdir "$dir"; echo foreign > "$dir/foreign.txt" ;;
  symlink) mv "$dir" "$dir.saved"; mkdir "$root/target"; echo keep > "$root/target/keep"; ln -s "$root/target" "$dir" ;;
  marker) printf 'crash-test.sh pid 1 since then token 0\n' > "$dir/owner" ;;
esac
exit 3
'''


def signalled(script, root, mode, limit=10.0):
    """Run <script> in <mode> in its own process group; once it says it has
    reached the blocking step, send TERM, INT and TERM to the group, 0.15 s
    apart. (exit status, seconds from the first signal to the end, whether
    any process of the group is left)."""
    env = {**os.environ, "HELPER": HELPER}
    entered = os.path.join(root, "entered")
    if os.path.exists(entered):
        os.unlink(entered)
    p = subprocess.Popen(["bash", "-c", script, "prepare", root, mode], stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, env=env,
                         start_new_session=True)
    CHILDREN.append(p)
    if not wait_for(entered):
        try:
            os.killpg(p.pid, signal.SIGKILL)
        except OSError:
            pass
        p.communicate()
        return None, None, True
    time.sleep(0.15)
    t0 = time.monotonic()
    for sig in (signal.SIGTERM, signal.SIGINT, signal.SIGTERM):
        try:
            os.killpg(p.pid, sig)
        except OSError:          # the group has ended (macOS: EPERM)
            pass
        time.sleep(0.15)
    try:
        p.communicate(timeout=limit)
    except subprocess.TimeoutExpired:
        # Still blocked: killed here so it holds no lock for the legs after.
        took = time.monotonic() - t0
        try:
            os.killpg(p.pid, signal.SIGKILL)
        except OSError:
            pass
        p.communicate()
        return None, took, True
    took = time.monotonic() - t0
    try:
        os.killpg(p.pid, 0)
        left = True
    except (ProcessLookupError, PermissionError):
        # ESRCH on Linux; macOS answers EPERM for a group with no process
        # left (one of ours still alive could be signalled).
        left = False
    return p.returncode, took, left


def cleanup_legs(root):
    text = open(os.path.join(HERE, "crash-test.sh")).read()
    log = next(line for line in text.splitlines() if line.startswith("log() {"))
    start, end = text.index("cleanup() {"), text.index("trap 'exit 130' INT\n") + len("trap 'exit 130' INT\n")
    script = CLEANUP_RUN.replace("@LOG@", log).replace("@CLEANUP@", text[start:end])
    d = os.path.join(root, "notele-crash-c.loop")

    def lock_free():
        return bash('. "$HELPER"\nloop_lock "$1" c "probe"', root).returncode == 0

    def fresh():
        """Each leg starts from a clean root: what a failed leg left (a
        directory its killed run could not remove) is not the next leg's."""
        for q in (d, d + ".saved", os.path.join(root, "target")):
            if os.path.islink(q) or os.path.isfile(q):
                os.unlink(q)
            elif os.path.isdir(q):
                shutil.rmtree(q)
        for q in ("entered", "signalled"):
            if os.path.exists(os.path.join(root, q)):
                os.unlink(os.path.join(root, q))

    for code in (0, 1, 3, 4, 130, 143):
        fresh()
        rc, out, _ = bounded(script, root, f"exit-{code}", limit=30)
        check(f"cleanup after exit {code}: the status kept, the run's directory gone, the lock free",
              rc == code and not os.path.lexists(d) and lock_free(), (rc, out, os.path.lexists(d)))
    # A blocked teardown step (review r3, B7): a signal to the process group
    # ends it, and cleanup goes on to release the directory and the lock.
    for mode, what in (("hung-systemctl", "systemctl stalled before the release"), ("fifo-log", "the final log blocked on a FIFO")):
        fresh()
        rc, took, left = signalled(script, root, mode)
        check(f"cleanup with {what}: after TERM, INT, TERM to the group it ends within 10 s ({took if took is None else round(took, 2)} s), "
              "status 3 kept, the run's directory gone, the lock free, no process left",
              rc == 3 and not os.path.lexists(d) and lock_free() and not left, (rc, took, left, os.path.lexists(d)))
    # A signal while loop_make runs (review r3, B8): before the mkdir, or
    # inside its window; either way no directory is left and the next run
    # goes ahead.
    for where in ("od", "stat"):
        for sig, code in (("TERM", 143), ("INT", 130)):
            if os.path.exists(os.path.join(root, "signalled")):
                os.unlink(os.path.join(root, "signalled"))
            fresh()
            rc, out, _ = bounded(script, root, f"{where}-{sig}", limit=30)
            nxt = bash(PREPARE, root, "c", "done")
            check(f"SIG{sig} {'in the token before the mkdir' if where == 'od' else 'inside loop_make, after the mkdir'}: exit {code}, "
                  "no loop directory left, the lock free, the next run goes ahead",
                  rc == code and os.path.exists(os.path.join(root, "signalled")) and not os.path.lexists(d) and lock_free()
                  and nxt.returncode == 0, (rc, out, os.path.lexists(d), nxt.returncode, nxt.stdout))
    # A group signal that ends an external mkdir after it made the
    # directory (review r4, B9): the run exits 143 or 130 leaving at most an
    # empty directory, which the next run of the prefix clears under the
    # lock and says so.
    for sig, code in (("TERM", 143), ("INT", 130)):
        fresh()
        if os.path.exists(os.path.join(root, "created")):
            os.unlink(os.path.join(root, "created"))
        rc, out, _ = bounded(script, root, f"mkdir-{sig}", limit=30)
        made = os.path.exists(os.path.join(root, "created"))
        left = sorted(os.listdir(d)) if os.path.isdir(d) else None
        nxt = bash(PREPARE, root, "c", "done")
        check(f"SIG{sig} to the group as an external mkdir returns: exit {code}, the directory it made left empty, the lock free",
              rc == code and made and left == [] and lock_free(), (rc, made, left, out))
        check(f"SIG{sig} to the group as an external mkdir returns: the next run goes ahead and clears the empty directory, saying so",
              nxt.returncode == 0 and f"STALE: removed the empty {d}" in nxt.stdout and not os.path.lexists(d),
              (nxt.returncode, nxt.stdout + nxt.stderr, left))
        shutil.rmtree(os.path.join(root, "shim"), ignore_errors=True)
    for mode, what, code in (("exit", "a NOT RUN", 3), ("term", "a SIGTERM", 143), ("badlog", "a log that cannot be written", 3)):
        fresh()
        rc, out, _ = bounded(script, root, mode, limit=30)
        check(f"cleanup after {what}: exit {code}, the run's directory gone, the lock free",
              rc == code and not os.path.lexists(d) and lock_free(), (rc, out, os.path.lexists(d)))
    log_text = open(os.path.join(root, "out-exit", "crash-test.log")).read()
    check("cleanup logs the removal once it was attempted", f"loop directory: removed {d}" in log_text, log_text)
    for mode, what, left in (("rename", "the directory renamed and another made in its place", "another directory now"),
                             ("symlink", "the directory replaced by a symlink", "no longer the directory this run made"),
                             ("marker", "the owner marker rewritten by someone else", "not this run's")):
        fresh()
        rc, out, _ = bounded(script, root, mode, limit=30)
        stays = {"rename": os.path.isfile(os.path.join(d, "foreign.txt")),
                 "symlink": os.path.islink(d) and os.path.isfile(os.path.join(root, "target", "keep")),
                 "marker": os.path.isfile(os.path.join(d, "remux.mov"))}[mode]
        saved = mode == "marker" or (os.path.isfile(os.path.join(d + ".saved", "owner")) and os.path.isfile(os.path.join(d + ".saved", "remux.mov")))
        check(f"cleanup with {what}: leaves what stands there and says so, the lock free",
              rc == 3 and stays and saved and left in out and "left as it is" in out and lock_free(), (rc, out, stays, saved))
        for p in (d, d + ".saved", os.path.join(root, "target")):
            if os.path.islink(p):
                os.unlink(p)
            elif os.path.isdir(p):
                shutil.rmtree(p)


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
        # the directory cannot be taken from under it: try until a deadline.
        deadline = time.monotonic() + ORPHAN_S
        while True:
            b = bash(PREPARE, root, "p", "done")
            if "holds" not in b.stdout or time.monotonic() > deadline:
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

        foreign("without an owner marker", lambda: (os.mkdir(d), write(os.path.join(d, "precious"), "keep")), "no regular owner marker")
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
        empty = os.path.join(root, "empty-elsewhere")
        os.mkdir(empty)
        foreign("that is a symlink to an empty directory", lambda: os.symlink(empty, d), "not a directory")
        check("the empty directory the symlink points at is untouched", os.path.isdir(empty) and not os.listdir(empty))
        # An empty directory at the loop path (review r4, B9): an interrupted
        # preparation's; the next run clears it with rmdir and says so.
        os.mkdir(d)
        r = bash(PREPARE, root, "p", "done")
        check("an empty directory at the loop path: the next run removes it (rmdir), says so, and goes ahead",
              r.returncode == 0 and f"STALE: removed the empty {d} (an interrupted earlier preparation)" in r.stdout and not os.path.lexists(d),
              (r.returncode, r.stdout + r.stderr))
        if os.path.isdir(d) and not os.path.islink(d) and not os.listdir(d):
            os.rmdir(d)             # a failed leg's leftover is not the next leg's

        # An owner marker that is a FIFO, or a symlink to one: refused
        # without reading it (review r2, S6), within a bounded wait.
        for what, make in (("a FIFO", lambda: os.mkfifo(os.path.join(d, "owner"))),
                           ("a symlink to a FIFO", lambda: (os.mkfifo(os.path.join(root, "fifo")), os.symlink(os.path.join(root, "fifo"),
                                                                                                        os.path.join(d, "owner"))))):
            os.mkdir(d)
            make()
            before = snapshot(root)
            rc, out, took = bounded(PREPARE, root, "p", "done")
            check(f"an owner marker that is {what}: NOT RUN within {BOUND_S:.0f} s ({took:.2f} s), without reading it",
                  rc == 3 and "no regular owner marker" in out, (rc, out, took))
            check(f"an owner marker that is {what}: everything left as it was",
                  {k: v for k, v in snapshot(root).items() if not k.endswith(".lock")} == {k: v for k, v in before.items() if not k.endswith(".lock")})
            shutil.rmtree(d)
            if os.path.lexists(os.path.join(root, "fifo")):
                os.unlink(os.path.join(root, "fifo"))

        # crash-test.sh's own cleanup (B6, S4).
        cleanup_legs(root)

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
        reap()
        shutil.rmtree(root, ignore_errors=True)
    if FAILS:
        print(f"crash-test-loopdir-selftest: FAIL ({len(FAILS)} cases)")
        return 1
    print("crash-test-loopdir-selftest: PASS")
    return 0


if __name__ == "__main__":
    sys.exit(main())
