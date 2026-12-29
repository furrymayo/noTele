#!/usr/bin/env python3
"""scripts/crash-test-sys-selftest.py: the crash test's eviction sidecar
(scripts/crash-test-sys.py evict, review r5 R9) against a mock /proc: it
never drops pages the core has not read. Exit 0 PASS, 1 FAIL.

The invariant checked after every step of every scenario: no range advised
reaches past the lowest offset of a descriptor still reading the pinned
input, less the look-behind. The scenarios: one steady reader; a second
descriptor parked at the tail or reading faster; a forward seek, alone and
followed by a seek back; a backward seek; the path replaced by another
file; a new core (MainPID, and PID reuse with a new start time); the
parent gone. On Linux also the real /proc reader (descriptors found by
inode, not path) and a sidecar whose parent shell is killed.
"""

import importlib.util
import os
import subprocess
import sys
import tempfile
import time

HERE = os.path.dirname(os.path.abspath(__file__))
spec = importlib.util.spec_from_file_location("crash_test_sys", os.path.join(HERE, "crash-test-sys.py"))
cts = importlib.util.module_from_spec(spec)
spec.loader.exec_module(cts)

FAILS = []
RATE = 100_000          # bytes a second the mock core reads
BEHIND = 2 * RATE
INPUT = (1, 1000)       # (st_dev, st_ino) of the pinned input
OTHER = (1, 2000)


def check(what, ok, detail=""):
    print(f"crash-test-sys-selftest: {'ok' if ok else 'FAILED'}: {what}{'' if ok else ': ' + str(detail)}")
    if not ok:
        FAILS.append(what)


class MockProc:
    """A core (pid, start time) with descriptors {fd: (inode, position)}."""

    def __init__(self):
        self.pid, self.start = 100, 5
        self.fd = {3: (INPUT, 0)}
        self.parent = True

    def main_pid(self, unit):
        return self.pid

    def start_time(self, pid):
        return self.start if pid == self.pid else None

    def fds(self, pid, ident):
        if pid != self.pid:
            return None
        return {fd: p for fd, (i, p) in self.fd.items() if i == ident}

    def parent_alive(self, parent):
        return self.parent


class Run:
    """Steps an Evictor every 250 ms over a mock core, recording advice."""

    def __init__(self):
        self.proc = MockProc()
        self.advised, self.logged = [], []
        self.at = []
        self.e = cts.Evictor(INPUT, "u", BEHIND, RATE, self.proc,
                             lambda a, b: (self.advised.append((a, b)), self.at.append(self.t)),
                             lambda *row: self.logged.append(row))
        self.t = 0.0
        self.bad = []

    def until(self, t_end, move):
        """Steps to `t_end`; `move(t)` sets the descriptors before each."""
        while self.t <= t_end + 1e-9:
            move(self.t)
            before = len(self.advised)
            self.e.step(self.t)
            readers = [p for i, p in self.proc.fd.values() if i == INPUT]
            limit = min(readers) - BEHIND if readers else 0
            for a, b in self.advised[before:]:
                if b > limit:
                    self.bad.append((round(self.t, 2), a, b, limit))
            self.t += 0.25

    def evicted_to(self):
        return max((b for _, b in self.advised), default=0)


def steady(r, fd=3, base=0, t0=0.0):
    return lambda t: r.proc.fd.__setitem__(fd, (INPUT, base + int(RATE * (t - t0))))


def main():
    # One steady reader: eviction follows 2 s behind it, ranges contiguous,
    # each one logged.
    r = Run()
    r.until(10, steady(r))
    check("steady reader: evicts behind it", r.evicted_to() > 6 * RATE and not r.bad, (r.evicted_to(), r.bad))
    check("steady reader: nothing in the first second of a new core", r.at and r.at[0] >= 1.0, r.at[:2])
    contiguous = all(a == pb for (a, _), (_, pb) in zip(r.advised[1:], r.advised))
    check("steady reader: ranges are contiguous from 0", r.advised and r.advised[0][0] == 0 and contiguous, r.advised[:4])
    ev_rows = [row for row in r.logged if row[0] == "evict"]
    check("every advised range is logged", [(row[3], row[4]) for row in ev_rows] == r.advised, (len(ev_rows), len(r.advised)))

    # The reviewer's case: a second descriptor parked at the tail must not
    # pull the frontier forward; one reading faster neither.
    r = Run()
    r.proc.fd[4] = (INPUT, 19_000_000)
    r.until(10, steady(r))
    check("a descriptor parked at the tail: never evicts past the slow reader", not r.bad and r.evicted_to() <= 10 * RATE - BEHIND,
          (r.evicted_to(), r.bad))
    r = Run()
    r.proc.fd[4] = (INPUT, 0)

    def two(t):
        r.proc.fd[3] = (INPUT, int(RATE * t))
        r.proc.fd[4] = (INPUT, int(3 * RATE * t))
    r.until(10, two)
    check("a faster second reader: the frontier is the slower one", not r.bad and 0 < r.evicted_to() <= 10 * RATE - BEHIND, (r.evicted_to(), r.bad))

    # A forward seek suspends eviction; a seek back right after it must not
    # find its data evicted.
    r = Run()
    r.until(4, steady(r))
    before = r.evicted_to()

    def seek_and_back(t):
        if t < 4.4:
            r.proc.fd[3] = (INPUT, 50_000_000 + int(RATE * (t - 4.25)))
        else:
            r.proc.fd[3] = (INPUT, int(RATE * (t - 0.5)))
    r.until(5.5, seek_and_back)
    quiet = [t for t in r.at if 4.25 <= t < 5.4]
    check("a forward seek then back: nothing advised while suspended, never past the reader", not r.bad and not quiet, (before, quiet, r.bad))
    check("a forward seek is logged as a suspension", any(row[0] == "suspend" and "jumped" in row[5] for row in r.logged), r.logged[-6:])
    r = Run()
    r.until(4, steady(r))
    r.until(9, steady(r, base=50_000_000, t0=4.25))
    check("a forward seek alone: eviction resumes behind the new position after a second", not r.bad and r.evicted_to() > 50_000_000 - BEHIND - 2 * RATE,
          (r.evicted_to(), r.bad))

    # A backward seek: suspended, nothing re-evicted, never past the reader.
    r = Run()
    r.until(6, steady(r))
    high = r.evicted_to()
    r.until(9, steady(r, base=RATE, t0=6.25))
    check("a backward seek: never past the reader, and logged", not r.bad and any("went back" in row[5] for row in r.logged if row[0] == "suspend"),
          (high, r.evicted_to(), r.bad))
    check("a backward seek: no new range until the reader passes the old end again", all(b <= high for _, b in r.advised), (high, r.advised[-3:]))

    # The path replaced: the core's descriptor now names another inode; it
    # is not the input, whatever its offset.
    r = Run()
    r.until(4, steady(r))
    before = r.evicted_to()
    r.until(8, lambda t: r.proc.fd.__setitem__(3, (OTHER, 900_000_000 + int(RATE * t))))
    check("the path replaced by another file: nothing more evicted", r.evicted_to() == before, (before, r.evicted_to()))

    # A new core: a new MainPID, then PID reuse with a new start time;
    # each resets (reads from the start again) and suspends a second.
    for what, change in (("a new MainPID", lambda p: setattr(p, "pid", 200)), ("PID reuse (new start time)", lambda p: setattr(p, "start", 99))):
        r = Run()
        r.until(6, steady(r))
        change(r.proc)
        r.proc.fd = {3: (INPUT, 0)}
        start, n = r.t, len(r.advised)
        r.until(12, steady(r, t0=start))
        later = r.advised[n:]
        quiet = all(t >= start + 1.0 for t in r.at[n:])
        check(f"{what}: a reset, nothing past the new core's reader", not r.bad and any(row[0] == "core" for row in r.logged[1:]),
              (r.bad, [row for row in r.logged if row[0] == "core"]))
        check(f"{what}: eviction starts again from 0 for the new core, after a second", later and later[0][0] == 0 and quiet, (later[:3], r.at[n:n + 2]))

    # N6 (review r6): a slower reader that pauses stays a bound; when it
    # resumes, eviction follows it again.
    r = Run()
    r.proc.fd[4] = (INPUT, 0)

    def pause_then_resume(t):
        r.proc.fd[3] = (INPUT, int(RATE * t))
        slow = min(t, 3.0) if t < 6.0 else 3.0 + (t - 6.0)
        r.proc.fd[4] = (INPUT, int(RATE * slow))
    r.until(5.5, pause_then_resume)
    check("a paused slower reader stays a bound: nothing past it", not r.bad and r.evicted_to() <= 3 * RATE - BEHIND + 4096,
          (r.evicted_to(), r.bad[:3]))
    stuck = r.evicted_to()
    r.until(10, pause_then_resume)
    check("when it resumes, eviction follows it again", not r.bad and r.evicted_to() > stuck, (stuck, r.evicted_to(), r.bad[:3]))

    # N6: a core whose start time cannot be read is not positively the same
    # process: nothing is evicted, and the log says why.
    r = Run()
    r.proc.start = None
    r.until(6, steady(r))
    check("an unreadable start time: nothing evicted", not r.advised, r.advised[:2])
    check("... and logged as a suspension", any(row[0] == "suspend" and "start time" in row[5] for row in r.logged), r.logged[:3])
    r.proc.start = 5
    r.until(10, steady(r, t0=0))
    check("... until it reads again", r.advised and not r.bad, (r.advised[-1:], r.bad[:2]))

    # N7 (review r6) and N11 (r7): the MainPID query really hangs (sh
    # ignores the unit appended to its argv and sleeps 30 s) while the
    # parent dies: the real loop returns within a second, and the query
    # was killed by the timeout (SIGKILL) and reaped.
    HANG = ["sh", "-c", "sleep 30", "sh"]

    class HungProc(cts.Proc):
        def __init__(self, timeout_s=None):
            super().__init__(query=HANG)
            if timeout_s is not None:
                self.QUERY_TIMEOUT_S = timeout_s
            self.died_at = None

        def main_pid(self, unit):
            self.died_at = time.monotonic()     # the parent dies as the query starts
            return super().main_pid(unit)

        def parent_alive(self, parent):
            return self.died_at is None

    def hung_run(timeout_s=None):
        hp = HungProc(timeout_s)
        logged, started = [], []
        real_popen = cts.subprocess.Popen

        def popen(*a, **k):
            child = real_popen(*a, **k)
            started.append(child)
            return child
        e = cts.Evictor(INPUT, "u", BEHIND, RATE, hp, lambda a, b: None, lambda *row: logged.append(row))
        cts.subprocess.Popen = popen
        try:
            rc = cts.run(e, hp, 999, 0.25, lambda *row: logged.append(row))
        finally:
            cts.subprocess.Popen = real_popen
        return rc, time.monotonic() - hp.died_at, logged, started

    # The helper itself: alive past the timeout with the unit appended.
    probe = subprocess.Popen(HANG + ["u"])
    time.sleep(cts.Proc.QUERY_TIMEOUT_S + 0.3)
    alive = probe.poll() is None
    probe.kill()
    probe.wait()
    check("the hanging helper outlives the query timeout with the unit appended", alive, probe.returncode)
    rc, took, logged, started = hung_run()
    check("a hung MainPID query: the sidecar exits within 1 s of its parent", rc == 0 and took <= 1.0, round(took, 3))
    check("... says why", any(row[0] == "exit" for row in logged), logged[-2:])
    check("... and the query was killed by the timeout (SIGKILL) and reaped",
          len(started) == 1 and started[0].returncode == -9, [(c.pid, c.returncode) for c in started])
    # Negative control: with the timeout lengthened to 1.5 s the same run
    # overruns the 1 s bound, so the check above can fail.
    rc, took, _, started = hung_run(1.5)
    check("negative control: a 1.5 s query timeout overruns the 1 s bound", took > 1.0 and started and started[0].returncode == -9,
          (round(took, 3), [(c.pid, c.returncode) for c in started]))

    # N10 (review r7): the real Proc.fds, its procfs I/O mocked. A slow
    # reader paused at 300 KB stays open on the input while a faster one
    # reads on; its fdinfo (or its stat) fails for a while: that snapshot
    # is ambiguous, never a closure, so nothing is evicted past the slow
    # reader, and eviction comes back once the reads do. ENOENT on the
    # stat is a closure: the descriptor leaves the bound.
    import builtins
    import io
    from types import SimpleNamespace
    from unittest.mock import patch

    class FaultyProcfs(MockProc):
        def __init__(self, fault):
            super().__init__()
            self.fault, self.t = fault, 0.0

        def fds(self, pid, ident):
            positions = {fd: p for fd, (i, p) in self.fd.items()}
            failing = self.fault and 3.5 <= self.t < 6.0
            real_open = builtins.open

            def listdir(path):
                return [str(fd) for fd in sorted(positions)] + (["4"] if self.fault == "enoent" and failing and 4 not in positions else [])

            def stat(path):
                fd = int(str(path).rsplit("/", 1)[1])
                if fd == 4 and failing and self.fault == "stat":
                    raise OSError(5, "injected stat EIO")
                if fd == 4 and failing and self.fault == "enoent":
                    raise FileNotFoundError(2, "closed")
                return SimpleNamespace(st_dev=INPUT[0], st_ino=INPUT[1])

            def opener(path, *a, **k):
                if not str(path).startswith("/proc/"):
                    return real_open(path, *a, **k)
                fd = int(str(path).rsplit("/", 1)[1])
                if fd == 4 and failing and self.fault == "fdinfo":
                    raise OSError(5, "injected fdinfo EIO")
                return io.StringIO(f"pos:\t{positions[fd]}\n")
            with patch.object(cts.os, "listdir", listdir), patch.object(cts.os, "stat", stat), patch.object(builtins, "open", opener):
                return cts.Proc.fds(self, pid, ident)

    for fault in ("fdinfo", "stat"):
        r = Run()
        r.proc = r.e.proc = FaultyProcfs(fault)

        def paused_slow(t, r=r):
            r.proc.t = t
            r.proc.fd = {3: (INPUT, int(RATE * t)), 4: (INPUT, int(RATE * min(t, 3.0)))}
        r.until(5.75, paused_slow)
        check(f"a {fault} read error on an open slow reader: nothing evicted past it", not r.bad and r.evicted_to() <= 3 * RATE - BEHIND + 4096,
              (r.evicted_to(), r.bad[:2]))
        check(f"... logged as an ambiguous snapshot, not a closure",
              any(row[0] == "suspend" and "not readable" in row[5] for row in r.logged) and not any("closed [4]" in str(row[5]) for row in r.logged),
              [row[5] for row in r.logged if row[0] == "suspend"][-2:])
        r.until(10, paused_slow)
        # Built after the recovery ran (re-review 5 N13): the fault from 3.5
        # to 6 s and the whole second of steady progress after it.
        quiet = [t for t in r.at if 3.5 <= t < 7.0]
        check(f"... no eviction while it is unreadable or in the second after", not quiet, quiet)
        check(f"... and still bounded by the slow reader once it reads again", not r.bad and r.evicted_to() <= 3 * RATE - BEHIND + 4096,
              (r.evicted_to(), r.bad[:2]))
        held = r.evicted_to()

        def resumed(t, r=r):
            r.proc.t = t
            r.proc.fd = {3: (INPUT, int(RATE * t)), 4: (INPUT, int(RATE * (3.0 + (t - 10.0))))}
        r.until(14, resumed)
        check(f"... and when the slow reader advances, eviction resumes behind it", not r.bad and r.evicted_to() > held,
              (held, r.evicted_to(), r.bad[:2]))

        # The same fault on a slow reader that keeps reading: only the hold
        # after recovery keeps eviction off between 6 and 7 s, so this is
        # where the quiet interval is tested (a paused reader's bound alone
        # would forbid advice there anyway).
        r = Run()
        r.proc = r.e.proc = FaultyProcfs(fault)

        def slow_reading(t, r=r):
            r.proc.t = t
            r.proc.fd = {3: (INPUT, int(RATE * t)), 4: (INPUT, int(RATE * t * 0.8))}
        r.until(10, slow_reading)
        quiet = [t for t in r.at if 3.5 <= t < 7.0]
        check(f"a {fault} fault on a reading slow reader: no eviction during it or the second after", not quiet and not r.bad, (quiet, r.bad[:2]))
        check(f"... and eviction resumes after that second", any(t >= 7.0 for t in r.at), r.at[-3:])
    # Positive control: ENOENT on its stat is a verified closure; the
    # slow reader has closed, so eviction goes on behind the other one.
    r = Run()
    r.proc = r.e.proc = FaultyProcfs("enoent")

    def closes(t, r=r):
        r.proc.t = t
        r.proc.fd = {3: (INPUT, int(RATE * t))}
        if t < 3.5:
            r.proc.fd[4] = (INPUT, int(RATE * min(t, 3.0)))
    r.until(10, closes)
    check("ENOENT on a descriptor's stat is a closure: it leaves the bound", not r.bad and r.evicted_to() > 6 * RATE,
          (r.evicted_to(), r.bad[:2]))

    # No reader at all, or the core gone: nothing.
    r = Run()
    r.proc.fd = {}
    r.until(5, lambda t: None)
    check("no descriptor on the input: nothing evicted", not r.advised, r.advised)

    # The real /proc reader (Linux): descriptors found by inode, not path.
    if sys.platform.startswith("linux"):
        with tempfile.TemporaryDirectory() as d:
            p = os.path.join(d, "in.bin")
            with open(p, "wb") as f:
                f.write(b"x" * 100_000)
            st = os.stat(p)
            ident = (st.st_dev, st.st_ino)
            fd = os.open(p, os.O_RDONLY)    # unbuffered: the offset is what was read
            os.read(fd, 12_345)
            got = cts.Proc().fds(os.getpid(), ident)
            check("Linux /proc: the open descriptor and its offset", got.get(fd) == 12_345, got)
            q = os.path.join(d, "new.bin")
            with open(q, "wb") as g:
                g.write(b"y" * 10)
            os.replace(q, p)
            g = os.open(p, os.O_RDONLY)
            got = cts.Proc().fds(os.getpid(), ident)
            check("Linux /proc: after the path is replaced, only the pinned inode's descriptor", set(got) == {fd}, got)
            os.close(fd)
            os.close(g)
            # A sidecar whose parent shell is killed exits within a second.
            log = os.path.join(d, "evict.csv")
            sh = subprocess.Popen(["sh", "-c", f"python3 {os.path.join(HERE, 'crash-test-sys.py')} evict --file {p} "
                                   f"--unit notele-selftest-none.service --out {log} --parent $$ & echo $!; sleep 30"],
                                  stdout=subprocess.PIPE, text=True)
            child = int(sh.stdout.readline())
            time.sleep(0.5)
            sh.kill()
            sh.wait()
            gone = False
            for _ in range(10):
                try:
                    os.kill(child, 0)
                except ProcessLookupError:
                    gone = True
                    break
                time.sleep(0.1)
            if not gone:
                os.kill(child, 9)
            check("Linux: the sidecar exits within 1 s of its parent", gone, child)
            text = open(log).read() if os.path.exists(log) else ""
            check("Linux: and says why", "exit" in text and "parent" in text, text[-200:])
    if FAILS:
        print(f"crash-test-sys-selftest: FAIL ({len(FAILS)} cases)")
        return 1
    print("crash-test-sys-selftest: PASS")
    return 0


if __name__ == "__main__":
    sys.exit(main())
