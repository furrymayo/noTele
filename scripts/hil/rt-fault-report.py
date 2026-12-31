#!/usr/bin/env python3
"""scripts/hil/rt-fault-report.py: what one D-075 RT fault-qualification
run (crash-test.sh --only idle --rt rtkit* [--rt-fault ...]
[--ndi-reconnect-at-s ...]) shows. Measurement only: no gate, threshold or
round's verdict reads it.

  rt-fault-report.py <run dir> [--json <out.json>]
  rt-fault-report.py --summary-note <run dir>

The first form reads the run's idle case (<run>/cases/idle) and prints a
short text summary (and writes the JSON with --json):
  - the fault (target, thread, mode, ms) and its trigger time (fault.txt);
  - the `rt: fault: armed` and `rt: fault: ran` lines, every `rt: SIGXCPU`
    line, each with its time after the trigger (journal-rt.json, the
    journal's own CLOCK_MONOTONIC stamp);
  - the target's death and who killed it: the core's from systemd's "Main
    process exited, code=killed, status=9/KILL" in the journal (the
    kernel's RLIMIT_RTTIME hard limit); a render's from any of the
    supervisor's events for its pid: `hung_kill` / `exit` reason `hung`
    (the supervisor's 250 ms heartbeat watchdog), or a signal 9 it did not
    send (`exit` reason `exited`, or `reaped`, without a `hung_kill`: the
    kernel's hard limit); a render spin over 200 ms matches with either
    killer; the gap from the first SIGXCPU to it;
  - recovery: a render's kill -> respawn (spawn, ready) -> its RT
    `complete` again (`notele-render: rt: state complete`) -> the first
    frame the core used the render's layer on again (frames.csv, graphics
    back), each in ms after the kill; the core's
    kill -> the new core's first heartbeat and first frame (sample.csv),
    labelled T-VCORE (reported, no threshold), never T-CRASH;
  - control's GET /health latency p50/p99/max before the fault, during it
    (the whole duty window for duty) and in the 5 s after it
    (control-latency.csv);
  - the supervisor unit's NRestarts over the window and any watchdog line
    of the journal (supervisor-watchdog.txt, journal-rt.json);
  - channel.rt's transitions with their times (rt-state.jsonl);
  - with a planned NDI reconnect (ndi-reconnect.txt): the receiver's
    eligible threads' tids before and after, the time from the sender's
    restart to a new thread of each name being SCHED_RR (rt-threads.csv)
    and granted (rt-state.jsonl), and any `refused`;
  - each thread's run time, switches and longest run over the window
    (rt-sched.csv);
  - `expected:` from the fault's spec and RLIMIT_RTTIME (soft 100 ms, hard
    200 ms of CPU without a blocking call): spin over 200 ms, SIGXCPU then
    a kill; spin over 100 up to 200 ms, SIGXCPU and no kill; sleep (it
    blocks), and spin or duty bursts of 100 ms or less, neither; no fault,
    neither. `matches: yes` only when what was seen is that and the
    evidence shows the fault happened (armed; and ran, when the process
    should survive it); missing evidence is `matches: no` with the reason,
    never yes.

Evidence (PR #59 re-reviews F2, F2a; D-075 (q)). Every case's evidence is
read before the verdict, and through one schema layer: each source has one
declared schema (SPECS below: its format and, for every record, the fields
the report reads, their types and allowed values, in the writers' own
shapes), and load() is the only reader of every one of them. A source is
usable only when every record is its declared shape; one bad record, or an
empty, cut short (no newline at its end), unreadable or unparseable file,
makes the whole source unavailable, with the reason. No line is skipped and
no source is used in part. A usable source must also hold what the verdict
needs: the journal entries of both units crash-test.sh exports, spanning
the idle window; the render's spawn and ready before the window in the
supervisor's events; exactly one idle row in rounds-raw.csv, its window
ending after it starts; a channel.rt observation (http 200 with a
channel.rt) in the window; a typed class sample (a ps class, not `-`) of
the core and of the render in the window; a /health sample in the window;
the watchdog snapshot at idle-start and idle-end; fault.txt and
ndi-reconnect.txt exactly when the manifest asked for a fault and a
reconnect, agreeing with it; for an expected kill its recovery (sample.csv
or frames.csv, and the new core's heartbeat and frame, round-3 re-review
F2b). A failed request is an observation, not a bad record (rt-state's
http not 200 with rt null; a /health row with status 0).

The supervisor's events have two copies, written line for line by the
supervisor: supervisor-events.jsonl and its stderr in journal-rt.json.
They are never merged. Both usable: they must be identical, event for
event and field for field, or the verdict is `matches: no`, the difference
named. The file unusable: the verdict uses the journal's copy alone, said
so in `evidence_notes`. Anything unavailable is `matches: no`, named in
`why_not`. rt-sched.csv is supplemental: no verdict reads it (unusable, it
is named in `sched_unavailable`).
Exit 0 matches yes, 1 matches no, 2 usage, 3 no idle case to read.

`--summary-note` puts the run's RT options (the manifest's rt,
rt_required, rt_fault, ndi_reconnect) into summary.txt just above its last
line (crash-test-report.py's verdict), replacing an earlier note; a
manifest off its declared schema (one without `rt`: a run before them) is
left alone. Exit 0.

Standard library only (and scripts/crash-test-report.py's LAYER_USED).
"""
import collections
import csv
import importlib.util
import json
import math
import os
import re
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
_spec = importlib.util.spec_from_file_location("crash_test_report", os.path.join(HERE, "..", "crash-test-report.py"))
ctr = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(ctr)

SOFT_MS, HARD_MS = 100, 200  # RLIMIT_RTTIME (the contract's constants)
# The supervisor's heartbeat watchdog for the render (SPEC §3.3, HUNG_FRAME_PROCESS_NS).
RENDER_HUNG_MS = 250
NDI_NAMES = ("ndir:video", "ndisrc:src", "ndir:conn")
PROC = {"core": "notele-video", "render": "notele-render"}
RT_CLASSES = ("RR", "FF")
AFTER_NS = 5_000_000_000
NOTE_PREFIXES = ("rt: ", "rt fault (", "planned NDI reconnect (")
SUPERVISOR_UNIT = "notele-supervisor.service"
JOURNAL_UNITS = ("notele-video@", SUPERVISOR_UNIT)  # crash-test.sh's journal-rt.json
SHOWN = 3  # unusable records named per source

RT_LINE = re.compile(r"(notele-video|notele-render): rt: (.*)")
RAN = re.compile(r"fault: ran (\w+) (\d+) ms on (.+?): start_ns (\d+) end_ns (\d+)")
STATE = re.compile(r"state (off|starting|complete|incomplete)\b")
THREAD = re.compile(r"thread (.+?) tid (\d+) (granted|refused|missing|lost|exited|pending|unverified)\b")
# The monitor repeats a persisting incomplete state every 60 s
# (`state incomplete - reminder, for 60 s: ...`): not a transition.
REMINDER = re.compile(r"state \w+ - reminder\b")
SYSTEMD_EXIT = re.compile(r"(notele-video@\d+)\.service: Main process exited, code=(\w+), status=(\d+)(?:/(\w+))?")


# --- The schema layer --------------------------------------------------
# PR #59 round-4 re-review F2a R4a-c: one declared schema per source, one
# strict loader. A Kind is a field's type and allowed values; a schema is
# {field: (kind, required)}; fields a schema does not declare are never
# read.


class Bad(Exception):
    """A record, or one of its fields, that is not its declared shape."""


class Kind:
    """`kind(value, path)` is the value the report reads, else Bad.
    `bad_json` / `bad_text`: a value of the wrong type, or not allowed, in
    a JSON / a text source (the selftest's generated table); None when the
    kind takes every value of that source's type. `sub`: the inner schema,
    item, kind or table, for walking the schema."""

    def __init__(self, name, check, bad_json=None, bad_text=None, **sub):
        self.name, self.check, self.bad_json, self.bad_text, self.sub = name, check, bad_json, bad_text, sub

    def __call__(self, v, path):
        return self.check(v, path)


def _isint(v):
    return isinstance(v, int) and not isinstance(v, bool)


def _int(v, p):
    if _isint(v) and v >= 0:
        return v
    raise Bad(f"{p} {v!r} is not a whole number")


def _num(v, p):
    if (_isint(v) or isinstance(v, float)) and math.isfinite(v) and v >= 0:
        return v
    raise Bad(f"{p} {v!r} is not a number")


def _bool(v, p):
    if isinstance(v, bool):
        return v
    raise Bad(f"{p} {v!r} is not true or false")


def _str(v, p):
    if isinstance(v, str):
        return v
    raise Bad(f"{p} {v!r} is not a string")


def _text(v, p):
    if isinstance(v, str) and v:
        return v
    raise Bad(f"{p} {v!r} is not a non-empty string")


def _dec(v, p):
    if isinstance(v, str) and re.fullmatch(r"[0-9]+", v):
        return int(v)
    raise Bad(f"{p} {v!r} is not a decimal number")


def _float(v, p):
    if isinstance(v, str) and re.fullmatch(r"[0-9]+(\.[0-9]+)?([eE][-+]?[0-9]+)?", v) and math.isfinite(float(v)):
        return float(v)
    raise Bad(f"{p} {v!r} is not a decimal number")


def _message(v, p):
    if isinstance(v, str):
        return v
    if isinstance(v, list) and v and all(_isint(b) and 0 <= b <= 255 for b in v):
        return bytes(v).decode("utf-8", "replace")  # journalctl's form of a binary message
    raise Bad(f"{p} {v!r} is not a journal message")


INT = Kind("whole number", _int, bad_json="7")
NUM = Kind("number", _num, bad_json="7.0")
BOOL = Kind("true or false", _bool, bad_json="true")
STR = Kind("string", _str, bad_json=7)
TEXT = Kind("non-empty string", _text, bad_json=7)
DEC = Kind("decimal number", _dec, bad_json=7, bad_text="x")
FLOAT = Kind("decimal number", _float, bad_text="x")
MESSAGE = Kind("journal message", _message, bad_json=7)


def _exit(v, p):
    # supervisor/run.rs describe_exit, or the hung / grace kill's why.
    if isinstance(v, str) and re.fullmatch(r"signal \d+|code -?\d+|unknown|heartbeat \d+ ms old|no heartbeat within \d+ ms|wait failed: .+", v):
        return v
    raise Bad(f"{p} {v!r} is not an exit the supervisor writes")


EXIT = Kind("exit", _exit, bad_json="?")


def one_of(*vals):
    def check(v, p):
        if isinstance(v, str) and v in vals:
            return v
        raise Bad(f"{p} {v!r} is not one of " + ", ".join(vals))
    return Kind("one of " + ", ".join(vals), check, bad_json="not-allowed", bad_text="not-allowed")


def nullable(k):
    return Kind(f"null or {k.name}", lambda v, p: None if v is None else k(v, p), bad_json=k.bad_json, inner=k)


def or_empty(k):
    return Kind(f"empty or {k.name}", lambda v, p: None if v == "" else k(v, p), bad_text=k.bad_text)


def or_dash(k):
    return Kind(f"- or {k.name}", lambda v, p: None if v == "-" else k(v, p), bad_text=k.bad_text)


def check_obj(v, schema, path=""):
    if not isinstance(v, dict):
        raise Bad(f"{path or 'the record'} is not an object")
    out = {}
    for name, (kind, need) in schema.items():
        p = f"{path}.{name}" if path else name
        if name not in v:
            if need:
                raise Bad(f"no {p}")
            continue
        out[name] = kind(v[name], p)
    return out


def obj(schema):
    return Kind("object", lambda v, p: check_obj(v, schema, p), bad_json="x", schema=schema)


def list_of(k):
    def check(v, p):
        if not isinstance(v, list):
            raise Bad(f"{p} {v!r} is not a list")
        return [k(x, f"{p}[{i}]") for i, x in enumerate(v)]
    return Kind("list", check, bad_json={}, item=k)


def tagged(tag, table):
    """An object whose schema is table[its `tag` field]."""
    def check(v, p):
        if not isinstance(v, dict):
            raise Bad("the record is not an object")
        name = v.get(tag)
        if not isinstance(name, str) or name not in table:
            raise Bad(f"{tag} {name!r} is not one the writer writes")
        return check_obj(v, table[name], p)
    return Kind(f"by {tag}", check, table=table, tag=tag)


def F(kind, need=True):
    return (kind, need)


class Spec:
    """One source: its name, its path in the run, its format (json: one
    object; jsonl: one object a line; csv: the writer's exact header, one
    record a row; kv: key=value lines, one record; blocks: blank-line
    separated key=value blocks, one record each), its record's fields (a
    schema, or a Kind for a tagged record), and `rule(record)`, any check
    across a record's fields (raises Bad)."""

    def __init__(self, name, path, fmt, fields, header=None, rule=None):
        self.name, self.path, self.fmt, self.header, self.rule = name, path, fmt, header, rule
        self.kind = fields if isinstance(fields, Kind) else obj(fields)
        if header is not None:
            assert list(self.kind.sub["schema"]) == header, name

    def record(self, v):
        r = self.kind(v, "")
        if self.rule:
            self.rule(r)
        return r


class Source:
    """A loaded source: `records` (the declared fields, typed) and `raw`
    (each record as written), or `why` it is unavailable (then no record:
    an unavailable source is never read in part)."""

    def __init__(self, name, records=(), raw=(), why=None):
        self.name, self.records, self.raw, self.why = name, list(records), list(raw), why

    @property
    def ok(self):
        return self.why is None

    @property
    def one(self):
        return self.records[0] if self.ok and self.records else None

    def fail(self, probs):
        """Unavailable for `probs` (a source that lacks what the verdict needs)."""
        if probs and self.ok:
            self.why, self.records, self.raw = "; ".join(probs), [], []
        return self.ok


def _pairs(pairs):
    d = {}
    for k, v in pairs:
        if k in d:
            raise Bad(f"{k} given twice")
        d[k] = v
    return d


def _no_constant(c):
    raise Bad(f"{c} is not a JSON number")


def parse_json(s):
    """A JSON value with no repeated key and no NaN or Infinity, else Bad."""
    try:
        return json.loads(s, object_pairs_hook=_pairs, parse_constant=_no_constant)
    except ValueError:
        raise Bad("not JSON") from None


def _unusable(bad, total, what="lines"):
    shown = "; ".join(bad[:SHOWN]) + ("; ..." if len(bad) > SHOWN else "")
    if total is None:
        return f"unusable ({shown})"
    return f"{len(bad)} of {total} {what} unusable ({shown})"


def load(base, spec):
    """The only reader of a source: `spec`'s file under `base`, every
    record checked against its schema; any bad record (or an empty, cut
    short, unreadable or unparseable file) makes the whole source
    unavailable, with the reason."""
    path = os.path.join(base, spec.path)
    name = spec.name
    if not os.path.isfile(path):
        return Source(name, why="missing")
    try:
        with open(path, encoding="utf-8", newline="") as f:
            data = f.read()
    except UnicodeDecodeError:
        return Source(name, why="unreadable (not UTF-8)")
    except OSError as e:
        return Source(name, why=f"unreadable ({type(e).__name__})")
    if not data.strip():
        return Source(name, why="empty")
    if spec.fmt == "json":
        try:
            v = parse_json(data)
        except Bad as e:
            return Source(name, why=str(e))
        try:
            return Source(name, [spec.record(v)], [v])
        except Bad as e:
            return Source(name, why=str(e))
    if not data.endswith("\n"):
        return Source(name, why="truncated (its last line has no newline)")
    lines = data[:-1].split("\n")
    recs, raws, bad = [], [], []
    if spec.fmt == "jsonl":
        for k, line in enumerate(lines, 1):
            try:
                v = parse_json(line)
            except Bad as e:
                bad.append(f"line {k} is {e}" if str(e) == "not JSON" else f"line {k} is not JSON ({e})")
                continue
            try:
                recs.append(spec.record(v))
                raws.append(v)
            except Bad as e:
                bad.append(f"line {k}: {e}")
        total = len(lines)
    elif spec.fmt == "csv":
        try:
            head = next(csv.reader([lines[0]], strict=True))
        except csv.Error:
            head = None
        if head != spec.header:
            return Source(name, why="its header is not the writer's (" + ",".join(spec.header) + ")")
        for k, line in enumerate(lines[1:], 2):
            try:
                row = next(csv.reader([line], strict=True), [])
            except csv.Error:
                bad.append(f"line {k} is not CSV")
                continue
            if len(row) != len(spec.header):
                bad.append(f"line {k}: {len(row)} fields, not {len(spec.header)}")
                continue
            try:
                recs.append(spec.record(dict(zip(spec.header, row))))
                raws.append(row)
            except Bad as e:
                bad.append(f"line {k}: {e}")
        total = len(lines) - 1
    elif spec.fmt in ("kv", "blocks"):
        keys = spec.kind.sub["schema"]
        blocks, cur = [], None
        for k, line in enumerate(lines, 1):
            if spec.fmt == "blocks" and line == "":
                cur = None
                continue
            key, sep, val = line.partition("=")
            if not sep:
                bad.append(f"line {k} is not key=value")
                continue
            if cur is None:
                cur = {}
                blocks.append((k, cur))
            if key not in keys:
                bad.append(f"line {k}: {key!r} is not a key the writer writes")
            elif key in cur:
                bad.append(f"line {k}: {key} given twice")
            elif spec.fmt == "blocks" and not cur and key != "label":
                bad.append(f"line {k}: a block starts with its label, not {key}")
            else:
                cur[key] = val
        for k, b in blocks:
            try:
                recs.append(spec.record(b))
                raws.append(b)
            except Bad as e:
                bad.append(f"{'the block at line ' + str(k) if spec.fmt == 'blocks' else 'the file'}: {e}")
        if spec.fmt == "blocks":
            seen = [r["label"] for r in recs]
            bad += [f"block {lab} given twice" for lab in sorted({x for x in seen if seen.count(x) > 1})]
        total = len(lines)
    else:
        raise ValueError(spec.fmt)
    if bad:
        return Source(name, why=_unusable(bad, None if spec.fmt in ("kv", "blocks") else total))
    return Source(name, recs, raws)


# --- The declared sources ------------------------------------------------

RT_STATES = ("unknown", "off", "starting", "complete", "incomplete")  # channel.rt.state (state.rs)
REPORT_STATES = ("off", "starting", "complete", "incomplete")  # rtmon.rs State
OUTCOMES = ("granted", "refused", "missing", "lost", "exited", "pending", "unverified")  # rtmon.rs Outcome
# `ps -o cls` scheduling classes; `-` (not reported) and `?` (unknown) are
# rows but no class sample.
PS_CLASSES = ("TS", "FF", "RR", "B", "ISO", "IDL", "DLN")
PS_UNTYPED = ("-", "?")


def _manifest_rule(m):
    if (m["rt"] == "none") != (m["rt_required"] is None):
        raise Bad(f"rt_required {m['rt_required']!r} does not go with rt {m['rt']!r}")


# crash-test.sh's manifest.json (the fields this report reads).
MANIFEST = Spec("manifest.json", "manifest.json", "json", {
    "rt": F(one_of("none", "rtkit", "rtkit-optional")),
    "rt_required": F(nullable(BOOL)),
    "rt_fault": F(nullable(obj({"spec": F(TEXT), "target": F(one_of("core", "render")), "at_s": F(INT)}))),
    "ndi_reconnect": F(nullable(obj({"at_s": F(INT), "gap_s": F(INT)}))),
}, rule=_manifest_rule)
IDLE = os.path.join("cases", "idle")
# crash-test.sh fire_fault (trigger_left_at_end appended at the window's end).
FAULT = Spec("fault.txt", os.path.join(IDLE, "fault.txt"), "kv", {
    "target": F(one_of("core", "render")), "thread": F(one_of("cap", "mix", "out", "frame")),
    "mode": F(one_of("spin", "sleep", "duty")), "ms": F(DEC), "for_ms": F(or_empty(DEC)), "spec": F(TEXT),
    "at_s": F(DEC), "idle_start_ns": F(DEC), "trigger_ns": F(DEC), "trigger": F(TEXT),
    "trigger_left_at_end": F(one_of("0", "1")),
})
ROUNDS_HEAD = ["case", "round", "t_event_ns", "t_ref_ns", "target_pid", "render_pid", "control_pid", "core_pid_before",
               "core_nrestarts_before", "core_pid_after", "core_nrestarts_after", "recovered", "attempt", "note"]
ROUNDS = Spec("rounds-raw.csv", os.path.join(IDLE, "rounds-raw.csv"), "csv", {
    "case": F(TEXT), "round": F(DEC), "t_event_ns": F(DEC), "t_ref_ns": F(DEC), "target_pid": F(or_empty(DEC)),
    "render_pid": F(or_empty(DEC)), "control_pid": F(or_empty(DEC)), "core_pid_before": F(or_empty(DEC)),
    "core_nrestarts_before": F(or_empty(DEC)), "core_pid_after": F(or_empty(DEC)), "core_nrestarts_after": F(or_empty(DEC)),
    "recovered": F(DEC), "attempt": F(TEXT), "note": F(STR),
}, header=ROUNDS_HEAD)
# `journalctl -o json` of the core's and the supervisor's units (the
# supervisor's carries the renders' stderr and its own event lines).
JOURNAL = Spec("journal-rt.json", os.path.join(IDLE, "journal-rt.json"), "jsonl", {
    "__MONOTONIC_TIMESTAMP": F(DEC), "MESSAGE": F(MESSAGE), "_SYSTEMD_USER_UNIT": F(TEXT),
})


def _ev(name, child=False, **fields):
    """One supervisor event's schema (supervisor/run.rs: `line()` adds the
    role and, for a channel's child, the channel)."""
    s = {"t_ns": F(INT), "event": F(one_of(name))}
    if child:
        s.update(role=F(one_of("control", "render")), channel=F(INT, False))
    s.update(fields)
    return s


# Every event supervisor/run.rs writes, with its fields.
EVENT_SCHEMAS = {
    "supervisor_start": _ev("supervisor_start", pid=F(INT), shm_prefix=F(STR), channels=F(INT), start_grace_ms=F(INT),
                            notify=F(one_of("systemd", "none"))),
    "supervisor_stop": _ev("supervisor_stop"),
    "status_block_failed": _ev("status_block_failed", reason=F(STR)),
    "events_file_failed": _ev("events_file_failed", reason=F(STR)),
    "notify_ready": _ev("notify_ready"),
    "notify_failed": _ev("notify_failed", reason=F(STR)),
    "alarm": _ev("alarm", alarm=F(one_of("vcore_stale", "vcore_restarted", "vcore_absent", "restart_storm")), channel=F(INT, False), pid=F(INT, False), run=F(INT, False), age_ms=F(NUM, False),
                 role=F(one_of("control", "render"), False), restarts_in_60_s=F(INT, False)),
    "core_live": _ev("core_live", channel=F(INT), pid=F(INT), run=F(INT)),
    "core_stale": _ev("core_stale", channel=F(INT), pid=F(INT), run=F(INT), age_ms=F(NUM)),
    "core_restarted": _ev("core_restarted", channel=F(INT), pid=F(INT), old_run=F(INT), run=F(INT)),
    "core_absent": _ev("core_absent", channel=F(INT)),
    "waiting_for_core": _ev("waiting_for_core", child=True),
    "spawn": _ev("spawn", child=True, pid=F(INT), core_run=F(INT, False)),
    "spawn_failed": _ev("spawn_failed", child=True, program=F(STR), reason=F(STR)),
    "backoff": _ev("backoff", child=True, delay_ms=F(NUM)),
    "ready": _ev("ready", child=True, pid=F(INT), start_ms=F(NUM), restart_ms=F(NUM, False)),
    "foreign_beat": _ev("foreign_beat", child=True, pid=F(INT), beat_pid=F(INT)),
    "hung_kill": _ev("hung_kill", child=True, pid=F(INT), age_ms=F(NUM)),
    "grace_kill": _ev("grace_kill", child=True, pid=F(INT), grace_ms=F(INT)),
    "exit": _ev("exit", child=True, pid=F(INT), reason=F(one_of("exited", "wait_failed", "hung", "no_first_beat")), exit=F(EXIT),
                 run_ms=F(NUM), next_start_ms=F(NUM), core=F(one_of("restarted"), False)),
    "reaped": _ev("reaped", child=True, pid=F(INT), exit=F(EXIT, False)),
}
EVENTS = Spec("supervisor-events.jsonl", os.path.join(IDLE, "supervisor-events.jsonl"), "jsonl", tagged("event", EVENT_SCHEMAS))
# rt-sampler.py watch: GET /api/v1/state's channel.rt (api state.rs rt_json, rt_report_json).
RT_REPORT = obj({"policy": F(one_of("none", "fifo", "rtkit")), "required": F(BOOL), "state": F(one_of(*REPORT_STATES)),
                 "threads": F(list_of(obj({"name": F(TEXT), "tid": F(INT), "want": F(INT), "outcome": F(one_of(*OUTCOMES)),
                                           "detail": F(STR)}))),
                 "xcpu": F(INT), "transitions": F(INT)})
CHANNEL_RT = obj({"state": F(one_of(*RT_STATES)), "required": F(BOOL),
                  "take_block": F(nullable(one_of("rt_incomplete", "rt_starting"))),
                  "core": F(nullable(RT_REPORT)), "render": F(nullable(RT_REPORT))})


def _state_rule(s):
    if s["http"] != 200 and s["rt"] is not None:
        raise Bad(f"rt given with http {s['http']} (the sampler records rt only from a 200)")


STATE_SPEC = Spec("rt-state.jsonl", os.path.join(IDLE, "rt-state.jsonl"), "jsonl", {
    "mono_ns": F(INT), "http": F(INT), "rt": F(nullable(CHANNEL_RT)),
}, rule=_state_rule)
THREADS_HEAD = ["mono_ns", "process", "pid", "tid", "comm", "cls", "rtprio"]  # rt-sampler.py
THREADS = Spec("rt-threads.csv", os.path.join(IDLE, "rt-threads.csv"), "csv", {
    "mono_ns": F(DEC), "process": F(one_of(*PROC.values())), "pid": F(DEC), "tid": F(DEC), "comm": F(TEXT),
    "cls": F(one_of(*PS_CLASSES, *PS_UNTYPED)), "rtprio": F(or_dash(DEC)),
}, header=THREADS_HEAD)
LATENCY_HEAD = ["mono_ns", "ms", "status"]  # rt-sampler.py
LATENCY = Spec("control-latency.csv", os.path.join(IDLE, "control-latency.csv"), "csv", {
    "mono_ns": F(DEC), "ms": F(FLOAT), "status": F(DEC),
}, header=LATENCY_HEAD)
SCHED_HEAD = ["mono_ns", "label", "process", "pid", "tid", "comm", "sum_exec_ms", "nr_voluntary_switches",
              "nr_involuntary_switches", "exec_max_ms"]  # rt-sampler.py sched
SCHED = Spec("rt-sched.csv", os.path.join(IDLE, "rt-sched.csv"), "csv", {
    "mono_ns": F(DEC), "label": F(one_of("start", "end")), "process": F(one_of(*PROC.values())), "pid": F(DEC), "tid": F(DEC),
    "comm": F(TEXT), "sum_exec_ms": F(or_empty(FLOAT)), "nr_voluntary_switches": F(or_empty(DEC)),
    "nr_involuntary_switches": F(or_empty(DEC)), "exec_max_ms": F(or_empty(FLOAT)),
}, header=SCHED_HEAD)
# crash-test.sh watchdog_show: label, mono_ns, then systemctl show's three.
WATCHDOG = Spec("supervisor-watchdog.txt", os.path.join(IDLE, "supervisor-watchdog.txt"), "blocks", {
    "label": F(one_of("before-start", "idle-start", "idle-end", "after-stop")), "mono_ns": F(DEC), "WatchdogUSec": F(TEXT),
    "WatchdogTimestampMonotonic": F(DEC), "NRestarts": F(DEC),
})
# crash-test.sh ndi_reconnect (sending_ns empty when the sender was not seen sending).
RECONNECT = Spec("ndi-reconnect.txt", os.path.join(IDLE, "ndi-reconnect.txt"), "kv", {
    "at_s": F(DEC), "gap_s": F(DEC), "idle_start_ns": F(DEC), "old_pid": F(DEC), "new_pid": F(DEC), "stop_ns": F(DEC),
    "gone_ns": F(DEC), "start_ns": F(DEC), "sending_ns": F(or_empty(DEC)), "name": F(TEXT),
})
SAMPLE_HEAD = ["mono_ns", "role", "pid", "run", "state", "count", "last_frame", "at"] + [f"c{k}" for k in range(16)]
BEAT_FIELDS = [k for k in SAMPLE_HEAD[2:] if k != "last_frame"]


def _sample_rule(r):
    """supervisor/sample.rs row(): a heartbeat's fields all there (a frame
    only once one was made), or, with no heartbeat, all empty."""
    if r["pid"] is None:
        given = [k for k in SAMPLE_HEAD[2:] if r[k] is not None]
        if given:
            raise Bad(f"no pid, but {given[0]} given")
    else:
        gone = [k for k in BEAT_FIELDS if r[k] is None]
        if gone:
            raise Bad(f"no {gone[0]} in a heartbeat row")


SAMPLE = Spec("sample.csv", os.path.join(IDLE, "sample.csv"), "csv", {
    "mono_ns": F(DEC), "role": F(one_of("vid", "ren", "ctl", "sup")), **{k: F(or_empty(DEC)) for k in SAMPLE_HEAD[2:]},
}, header=SAMPLE_HEAD, rule=_sample_rule)
FRAMES_HEAD = ["frame", "tick", "captured_at", "layer_deadline", "layer_result", "mix_start", "mix_end", "tick_ideal",
               "tick_actual", "present_end", "flags", "signal"]  # video/events.rs FrameRecord::CSV_HEADER
FRAMES = Spec("frames.csv", os.path.join(IDLE, "report", "frames.csv"), "csv", {k: F(DEC) for k in FRAMES_HEAD},
              header=FRAMES_HEAD)
SPECS = (MANIFEST, FAULT, ROUNDS, JOURNAL, EVENTS, STATE_SPEC, THREADS, LATENCY, SCHED, WATCHDOG, RECONNECT, SAMPLE, FRAMES)


# --- What each source must hold beyond its shape -------------------------


def journal_needs(recs, w0, w1):
    """Entries of both units crash-test.sh exports and the export spanning
    the idle window (an entry at or before its start, one at or after its
    end), so no SIGXCPU or death there is "not seen" for want of the
    record."""
    probs = []
    units = {r["_SYSTEMD_USER_UNIT"] for r in recs}
    for want in JOURNAL_UNITS:
        if not any(u.startswith(want) for u in units):
            probs.append(f"no entry of {want}{'N.service' if want.endswith('@') else ''}")
    ts = [r["__MONOTONIC_TIMESTAMP"] * 1000 for r in recs]
    if w0 is not None and min(ts) > w0:
        probs.append("its first entry is after the idle window's start")
    if w1 is not None and max(ts) < w1:
        probs.append("its last entry is before the idle window's end")
    return probs


def journal_events(jsrc):
    """The supervisor's events as its stderr in the journal: a source of
    its own, every line of the supervisor's unit that opens with `{` one
    event of its schema."""
    name = "journal-rt.json's copy of the supervisor's events"
    if not jsrc.ok:
        return Source(name, why="journal-rt.json is unusable")
    recs, raws, bad = [], [], []
    for r in jsrc.records:
        if r["_SYSTEMD_USER_UNIT"] != SUPERVISOR_UNIT or not r["MESSAGE"].startswith("{"):
            continue
        at = f"the entry at mono {r['__MONOTONIC_TIMESTAMP'] * 1000}"
        try:
            v = parse_json(r["MESSAGE"])
            recs.append(EVENTS.record(v))
            raws.append(v)
        except Bad as e:
            bad.append(f"{at}: {e}")
    if bad:
        return Source(name, why=_unusable(bad, len(recs) + len(bad), "event lines"))
    return Source(name, recs, raws)


def events_lifecycle(events, w0):
    """What a record of the supervisor's events lacks to show the render it
    ran into the idle window (a render spawn and ready before the window),
    so that a render death in the window would be in it."""
    if not events:
        return ["no supervisor event"]
    if w0 is None:
        return []
    return [f"no render {what} before the idle window" for what in ("spawn", "ready")
            if not any(e["event"] == what and e.get("role") == "render" and e["t_ns"] <= w0 for e in events)]


def _canon(e):
    return json.dumps(e, sort_keys=True)


def disagreement(a, b):
    """How two copies of the supervisor's events differ (any event, any
    field), or None when they are the same events."""
    ca, cb = collections.Counter(map(_canon, a.raw)), collections.Counter(map(_canon, b.raw))
    parts = []
    for only, where in ((ca - cb, "supervisor-events.jsonl"), (cb - ca, "journal-rt.json")):
        if only:
            e = min((json.loads(x) for x in only.elements()), key=lambda e: e["t_ns"])
            parts.append(f"{sum(only.values())} only in {where} (the first: {e['event']} at mono {e['t_ns']})")
    return ("supervisor-events.jsonl and journal-rt.json's copy disagree: " + ", ".join(parts)) if parts else None


def supervisor_events(ev_file, jcopy, w0):
    """(events, source, problem, note): one copy, never a merge of the two
    (round-4 re-review F2a R4a)."""
    if ev_file.ok and jcopy.ok:
        diff = disagreement(ev_file, jcopy)
        if diff:
            return [], None, "the supervisor's events: " + diff, None
        chosen, label, note = ev_file, "supervisor-events.jsonl", None
    elif ev_file.ok:
        return [], None, f"the supervisor's events: supervisor-events.jsonl not checked against journal-rt.json's copy, which is unusable: {jcopy.why}", None
    elif jcopy.ok:
        chosen, label = jcopy, "journal-rt.json's copy"
        note = f"supervisor-events.jsonl: {ev_file.why}: the verdict uses journal-rt.json's copy of the supervisor's events alone"
    else:
        return [], None, f"the supervisor's events: supervisor-events.jsonl: {ev_file.why}; journal-rt.json's copy: {jcopy.why}", None
    life = events_lifecycle(chosen.records, w0)
    if life:
        return [], None, f"the supervisor's events ({label}): " + "; ".join(life), note
    return sorted(chosen.records, key=lambda e: e["t_ns"]), label, None, note


def fault_agrees(ft, want, w0):
    """What in fault.txt disagrees with the manifest's fault, its own spec
    or the idle window."""
    probs = []
    if ft["spec"] != want["spec"]:
        probs.append(f"its spec {ft['spec']!r} is not the manifest's {want['spec']!r}")
    p = parse_fault({"spec": ft["spec"]}, {})
    if p and not p.get("error"):
        for k in ("target", "thread", "mode", "ms", "for_ms"):
            if ft[k] != p[k]:
                probs.append(f"its {k} {ft[k]!r} is not its spec's {p[k]!r}")
    if w0 is not None and ft["idle_start_ns"] != w0:
        probs.append("its idle_start_ns is not the idle window's start (rounds-raw.csv)")
    return probs


def reconnect_agrees(rc, want, w0):
    probs = [f"its {k} {rc[k]} is not the manifest's {want[k]}" for k in ("at_s", "gap_s") if rc[k] != want[k]]
    if w0 is not None and rc["idle_start_ns"] != w0:
        probs.append("its idle_start_ns is not the idle window's start (rounds-raw.csv)")
    if rc["start_ns"] < rc["stop_ns"]:
        probs.append("its sender restarts before it stops")
    return probs


def to_int(v):
    try:
        return int(v)
    except (TypeError, ValueError):
        return None


def pct(values, p):
    v = sorted(values)
    if not v:
        return None
    k = max(0, min(len(v) - 1, -(-p * len(v) // 100) - 1))
    return v[k]


def rel_ms(t, ref):
    return None if t is None or ref is None else round((t - ref) / 1e6, 3)


def fmt_ms(v):
    return "-" if v is None else f"{v:.1f}"


def parse_fault(fault, manifest):
    """The fault from fault.txt, else from the manifest's spec (no trigger
    time then); None when the run had none."""
    spec = (fault or {}).get("spec") or ((manifest.get("rt_fault") or {}).get("spec") if manifest else None)
    if not spec:
        return None
    m = re.fullmatch(r"(core):(cap|mix|out):(spin|sleep|duty):(\d+)(?::(\d+))?|(render):(spin|sleep|duty):(\d+)(?::(\d+))?", spec)
    if not m:
        return {"spec": spec, "error": "not a fault spec"}
    if m.group(1):
        target, thread, mode, ms, for_ms = m.group(1), m.group(2), m.group(3), int(m.group(4)), to_int(m.group(5))
    else:
        target, thread, mode, ms, for_ms = m.group(6), "frame", m.group(7), int(m.group(8)), to_int(m.group(9))
    return {"spec": spec, "target": target, "process": PROC[target], "thread": thread, "mode": mode, "ms": ms,
            "for_ms": for_ms, "trigger_ns": to_int((fault or {}).get("trigger_ns")),
            "idle_start_ns": to_int((fault or {}).get("idle_start_ns")),
            "trigger_left_at_end": (fault or {}).get("trigger_left_at_end")}


def expected(f):
    """{sigxcpu, kill, text} from the fault's mode and ms."""
    if f is None:
        return {"sigxcpu": False, "kill": False, "text": "no fault: neither SIGXCPU nor a kill"}
    mode, ms = f["mode"], f["ms"]
    if mode == "sleep":
        return {"sigxcpu": False, "kill": False,
                "text": f"sleep {ms} ms blocks, and RLIMIT_RTTIME counts CPU time without a blocking call: neither SIGXCPU nor a kill"}
    what = "spin" if mode == "spin" else f"duty bursts of {ms} ms (1 ms sleep between)"
    edge = " (at the limit: borderline)" if ms in (SOFT_MS, HARD_MS) else ""
    if ms > HARD_MS and f.get("process") == "notele-render":
        # The render has two watchdogs; whichever comes first kills it.
        return {"sigxcpu": True, "kill": True,
                "text": f"{what} over {HARD_MS} ms: SIGXCPU at the {SOFT_MS} ms soft limit, then a kill by whichever comes first: "
                        f"the supervisor's {RENDER_HUNG_MS} ms heartbeat watchdog or the kernel's {HARD_MS} ms hard limit"}
    if ms > HARD_MS:
        return {"sigxcpu": True, "kill": True, "text": f"{what} over {HARD_MS} ms: SIGXCPU at the {SOFT_MS} ms soft limit, then the kill at the {HARD_MS} ms hard limit"}
    if ms > SOFT_MS:
        return {"sigxcpu": True, "kill": False, "text": f"{what} over {SOFT_MS} ms, at most {HARD_MS} ms: SIGXCPU, no kill{edge}"}
    return {"sigxcpu": False, "kill": False, "text": f"{what} of at most {SOFT_MS} ms: neither SIGXCPU nor a kill{edge}"}


def rt_lines(journal, after=None):
    """The `rt:` lines of the journal: [{t_ns, process, text}]."""
    out = []
    for t, _unit, msg in journal or []:
        m = RT_LINE.search(msg)
        if m and (after is None or t >= after):
            out.append({"t_ns": t, "process": m.group(1), "text": m.group(2)})
    return out


KERNEL_KILL = "kernel RLIMIT_RTTIME hard limit (SIGKILL)"


def signal_of(e):
    m = re.match(r"signal (\d+)", str(e.get("exit", "")))
    return m.group(1) if m else None


def render_deaths(events, after, until, source):
    """One death per render pid from the supervisor's events in
    [after, until]: its `hung_kill` (the supervisor's heartbeat watchdog),
    `grace_kill`, an `exit` with reason `hung` or a signal, or a `reaped`
    with a signal. Who killed it: the watchdog when a hung_kill (or
    grace_kill) came first; else a signal 9 the supervisor did not send is
    the kernel's RLIMIT_RTTIME hard limit (run.rs logs it as an `exit` with
    reason `exited`, exit `signal 9`, reaped by its try_wait; a `reaped`
    signal 9 without a hung_kill is read the same)."""
    by = {}
    for e in events or []:
        if e.get("role") != "render" or not (after <= e.get("t_ns", 0) <= until):
            continue
        if e.get("event") in ("hung_kill", "grace_kill", "exit", "reaped"):
            by.setdefault(e.get("pid"), []).append(e)
    out = []
    for pid, evs in by.items():
        evs.sort(key=lambda e: e.get("t_ns", 0))
        hk = first(evs, lambda e: e["event"] == "hung_kill")
        gk = first(evs, lambda e: e["event"] == "grace_kill")
        sig_e = first(evs, lambda e: e["event"] in ("exit", "reaped") and signal_of(e))
        hung_exit = first(evs, lambda e: e["event"] == "exit" and e.get("reason") in ("hung", "no_first_beat"))
        sig = signal_of(sig_e) if sig_e else None
        if hk or (hung_exit and hung_exit.get("reason") == "hung"):
            at = hk or hung_exit
            age = (hk or {}).get("age_ms")
            if age is None:
                m = re.search(r"heartbeat (\d+) ms", str((hung_exit or {}).get("exit", "")))
                age = float(m.group(1)) if m else None
            killer = f"supervisor hung watchdog (heartbeat {age:.0f} ms)" if age is not None else "supervisor hung watchdog"
            sig = sig or "9"
        elif gk or hung_exit:
            at = gk or hung_exit
            killer = "supervisor start grace (no first heartbeat)"
            sig = sig or "9"
        elif sig:
            at = sig_e
            killer = KERNEL_KILL if sig == "9" else f"signal {sig}"
        else:
            continue
        out.append({"process": "notele-render", "signal": sig, "t_ns": at["t_ns"], "killer": killer,
                    "source": source, "text": json.dumps(at), "pid": pid})
    return out


def deaths(journal, events, after, until=None, events_source="supervisor-events.jsonl"):
    """Every death by a signal of a core (journal) or a render (supervisor
    events) from `after` to `until` (the window's end: the target's stop
    after it kills everything): [{process, signal, t_ns, killer, source,
    text}]."""
    out = []
    until = float("inf") if until is None else until
    for t, _unit, msg in journal or []:
        m = SYSTEMD_EXIT.search(msg)
        if m and after <= t <= until and m.group(2) in ("killed", "dumped"):
            sig = m.group(4) or m.group(3)
            out.append({"process": "notele-video", "signal": sig, "t_ns": t,
                        "killer": KERNEL_KILL if m.group(3) == "9" else f"signal {sig}",
                        "source": "journal (systemd)", "text": msg})
    out += render_deaths(events, after, until, events_source)
    out.sort(key=lambda d: d["t_ns"])
    return out


def first(seq, pred):
    for x in seq:
        if pred(x):
            return x
    return None


def render_recovery(frames, events, death, journal=None):
    """From the kill: the respawn (supervisor spawn, ready), the render's RT
    complete again (its journal `rt: state complete` after the spawn), and
    the first frame the core used the render's layer again; ms after the
    kill each. `frames` is frames.csv's Source."""
    t = death["t_ns"]
    ev = events or []
    spawn = first(ev, lambda e: e["event"] == "spawn" and e.get("role") == "render" and e["t_ns"] >= t)
    ready = first(ev, lambda e: e["event"] == "ready" and e.get("role") == "render" and e["t_ns"] >= (spawn or {}).get("t_ns", t))
    since = (spawn or {}).get("t_ns", t)
    rt_ok = first(rt_lines(journal, since), lambda ln: ln["process"] == "notele-render" and ln["text"].startswith("state complete"))
    rows = sorted(frames.records, key=lambda r: r["tick"])
    back = first(rows, lambda r: r["tick_ideal"] > t and r["layer_result"] == ctr.LAYER_USED)
    out = {"label": "render restart (the supervisor's, SPEC §3.3)", "exit_ns": t, "killer": death.get("killer"),
           "spawn_ms": rel_ms(spawn["t_ns"], t) if spawn else None,
           "ready_ms": rel_ms(ready["t_ns"], t) if ready else None,
           "rt_complete_ms": rel_ms(rt_ok["t_ns"], t) if rt_ok else None,
           "graphics_back_ms": rel_ms(back["tick_ideal"], t) if back else None, "unavailable": []}
    if not spawn:
        out["unavailable"].append("no render spawn after the kill in the supervisor's events")
    if not ready:
        out["unavailable"].append("no render ready after the spawn in the supervisor's events")
    if not rt_ok:
        out["unavailable"].append("no `notele-render: rt: state complete` after the respawn in journal-rt.json")
    if not frames.ok:
        out["unavailable"].append(f"frames.csv: {frames.why}: graphics back not measured")
    elif not back:
        out["unavailable"].append("frames.csv has no frame with the render's layer used after the exit")
    return out


def core_recovery(sample, death, old_pid):
    """The new core's first heartbeat and first frame after the kill
    (`sample` is sample.csv's Source)."""
    t = death["t_ns"]
    vid = [v for v in sample.records if v["role"] == "vid" and v["pid"] is not None]
    if old_pid is None:
        before = [v for v in vid if v["mono_ns"] < t]
        old_pid = before[-1]["pid"] if before else None
    new = [v for v in vid if v["mono_ns"] >= t and v["pid"] != old_pid]
    beat = first(new, lambda v: v["at"] is not None)
    frame = first(new, lambda v: v["last_frame"] is not None and v["at"] is not None)
    out = {"label": "T-VCORE (reported, no threshold; never T-CRASH): systemd's Restart=always", "kill_ns": t,
           "old_pid": old_pid, "new_pid": new[0]["pid"] if new else None,
           "first_heartbeat_ms": rel_ms(beat["at"], t) if beat else None,
           "first_frame_ms": rel_ms(frame["at"], t) if frame else None, "unavailable": []}
    if not sample.ok:
        out["unavailable"].append(f"sample.csv: {sample.why}")
    elif not vid:
        out["unavailable"].append("no sample.csv core rows")
    elif not new:
        out["unavailable"].append("no new core in sample.csv after the kill")
    else:
        # A new pid alone is no recovery (round-3 re-review F2b): T-VCORE
        # reports the new core's first heartbeat and first frame, so each
        # one not measured is named (no threshold either way).
        if not beat:
            out["unavailable"].append("no heartbeat of the new core after the kill in sample.csv (`at` empty on every new-core row)")
        if not frame:
            out["unavailable"].append("no frame of the new core after the kill in sample.csv (no new-core row with `last_frame` and `at`)")
    return out


def latency(rows, t0, t1):
    if rows is None or t0 is None or t1 is None:
        return None
    sel = [(r["ms"], r["status"]) for r in rows if t0 <= r["mono_ns"] < t1]
    v = [m for m, _ in sel]
    return {"n": len(v), "failed": sum(1 for _, s in sel if s != 200),
            "p50": pct(v, 50), "p99": pct(v, 99), "max": max(v) if v else None,
            "from_ns": t0, "to_ns": t1}


def fmt_lat(name, s):
    if s is None:
        return f"{name} unavailable"
    if not s["n"]:
        return f"{name} no sample"
    return f"{name} {fmt_ms(s['p50'])}/{fmt_ms(s['p99'])}/{fmt_ms(s['max'])} (n {s['n']}, failed {s['failed']})"


def rt_summary(state):
    """channel.rt's transitions: [{t_ns, state, take_block, core, render,
    http}] where any of them changed, and the refusals seen."""
    trans, refused, prev, xcpu = [], [], None, {"core": 0, "render": 0}
    for s in state or []:
        rt = s.get("rt") if isinstance(s.get("rt"), dict) else None
        key = {"http": s.get("http"), "state": (rt or {}).get("state", "absent"), "take_block": (rt or {}).get("take_block"),
               "core": ((rt or {}).get("core") or {}).get("state"), "render": ((rt or {}).get("render") or {}).get("state")}
        if key != prev:
            trans.append({"t_ns": s.get("mono_ns"), **key})
            prev = key
        for who in ("core", "render"):
            rep = (rt or {}).get(who) or {}
            if isinstance(rep.get("xcpu"), int):
                xcpu[who] = max(xcpu[who], rep["xcpu"])
            for th in rep.get("threads") or []:
                if th.get("outcome") == "refused":
                    refused.append({"t_ns": s.get("mono_ns"), "who": who, "name": th.get("name"), "tid": th.get("tid"),
                                    "detail": th.get("detail")})
    first_refused = {}
    for r in refused:
        first_refused.setdefault((r["who"], r["name"], r["tid"]), r)
    return trans, list(first_refused.values()), xcpu


def thread_samples(rows, process):
    """rt-threads.csv rows of one process -> [(mono, {name: {tid: cls}})]."""
    by = {}
    for r in rows or []:
        if r["process"] == process:
            by.setdefault(r["mono_ns"], {}).setdefault(r["comm"], {})[r["tid"]] = r["cls"]
    return sorted(by.items())


def ndi_reconnect(rc, threads, state, journal):
    stop, start = rc["stop_ns"], rc["start_ns"]
    out = {"at_s": rc["at_s"], "gap_s": rc["gap_s"], "stop_ns": stop, "start_ns": start,
           "sending_ms": rel_ms(rc["sending_ns"], start), "names": {}, "refused": [], "unavailable": []}
    if threads is None:
        out["unavailable"].append("rt-threads.csv is unusable")
    samples = thread_samples(threads, "notele-video")
    before = [m for t, m in samples if t < stop]
    before = before[-1] if before else {}
    last = samples[-1][1] if samples else {}
    st_before = [s for s in state or [] if s["mono_ns"] < stop]
    rep0 = ((st_before[-1]["rt"] or {}).get("core") or {}) if st_before else {}
    for name in NDI_NAMES:
        tb = sorted(before.get(name, {}))
        ta = sorted(last.get(name, {}))
        hit = first(samples, lambda x: x[0] >= start and any(tid not in tb and cls in RT_CLASSES for tid, cls in x[1].get(name, {}).items()))
        old_state = {th["tid"] for th in rep0.get("threads") or [] if th["name"] == name}
        g = None
        for s in state or []:
            if s["mono_ns"] < start or s["rt"] is None:
                continue
            ths = (s["rt"]["core"] or {}).get("threads") or []
            if any(th["name"] == name and th["outcome"] == "granted" and th["tid"] not in old_state | set(tb) for th in ths):
                g = s
                break
        kept = [t for t in tb if t in ta and last.get(name, {}).get(t) in RT_CLASSES]
        out["names"][name] = {"tids_before": tb, "tids_after": ta, "new_tids": [t for t in ta if t not in tb], "kept_rt": kept,
                              "rr_after_restart_ms": rel_ms(hit[0], start) if hit else None,
                              "granted_after_restart_ms": rel_ms(g["mono_ns"], start) if g else None}
    for s in state or []:
        for th in ((s["rt"] or {}).get("core") or {}).get("threads") or []:
            if th["outcome"] == "refused" and s["mono_ns"] >= stop:
                out["refused"].append({"t_ns": s["mono_ns"], "name": th["name"], "tid": th["tid"], "source": "rt-state.jsonl"})
    for line in rt_lines(journal, stop):
        m = THREAD.search(line["text"])
        if m and m.group(3) == "refused":
            out["refused"].append({"t_ns": line["t_ns"], "name": m.group(1), "tid": int(m.group(2)), "source": "journal"})
    return out


def sched_summary(rows):
    by = {}
    for r in rows or []:
        by.setdefault((r["process"], r["pid"], r["tid"]), {})[r["label"]] = r
    out = []
    for (proc, pid, tid), lab in by.items():
        a, b = lab.get("start"), lab.get("end")
        r = b or a

        def d(k):
            return None if a is None or b is None or a[k] is None or b[k] is None else round(b[k] - a[k], 3)

        out.append({"process": proc, "pid": pid, "tid": tid, "comm": r["comm"],
                    "in": "both" if a and b else ("start only" if a else "end only"),
                    "run_ms": d("sum_exec_ms"), "voluntary": d("nr_voluntary_switches"), "involuntary": d("nr_involuntary_switches"),
                    "exec_max_ms": r["exec_max_ms"]})
    out.sort(key=lambda x: -(x["exec_max_ms"] or 0))
    return out


def analyse(run):
    cdir = os.path.join(run, "cases", "idle")
    if not os.path.isdir(cdir):
        return None
    missing, notes = [], []

    def need(src):
        """A required source: named in `missing` when unavailable."""
        if not src.ok:
            missing.append(f"{src.name}: {src.why}")
        return src.ok

    # Every source is loaded through its schema (load(), SPECS) before the
    # verdict (PR #59 re-review F2; round-4 re-review F2a R4a-c).
    man = load(run, MANIFEST)
    need(man)
    manifest = man.one or {}
    rounds = load(run, ROUNDS)
    if rounds.ok:
        idles = [r for r in rounds.records if r["case"] == "idle"]
        if len(idles) != 1:
            rounds.fail([f"{len(idles)} idle rows, not one"])
        elif idles[0]["t_ref_ns"] <= idles[0]["t_event_ns"]:
            rounds.fail(["the idle window ends before it starts"])
    need(rounds)
    idle = first(rounds.records, lambda r: r["case"] == "idle") or {}
    w0, w1 = idle.get("t_event_ns"), idle.get("t_ref_ns")
    # The fault: fault.txt exactly when the manifest asked for one, agreeing
    # with it (never one source filled in from the other).
    want_fault = manifest.get("rt_fault")
    fsrc = Source(FAULT.name, why="not read")
    if want_fault or not man.ok and os.path.exists(os.path.join(run, FAULT.path)):
        fsrc = load(run, FAULT)
        if fsrc.ok and want_fault:
            fsrc.fail(fault_agrees(fsrc.one, want_fault, w0))
        need(fsrc)
    elif os.path.exists(os.path.join(run, FAULT.path)):
        missing.append("fault.txt: there, but the manifest asked for no fault")
    fault_kv = fsrc.one
    f = parse_fault(fault_kv, manifest)
    jsrc = load(run, JOURNAL)
    if jsrc.ok:
        jsrc.fail(journal_needs(jsrc.records, w0, w1))
    need(jsrc)
    journal = sorted((r["__MONOTONIC_TIMESTAMP"] * 1000, r["_SYSTEMD_USER_UNIT"], r["MESSAGE"]) for r in jsrc.records) if jsrc.ok else None
    # The supervisor's events: one copy, never a merge (R4a).
    events, events_source, ev_prob, ev_note = supervisor_events(load(run, EVENTS), journal_events(jsrc), w0)
    if ev_prob:
        missing.append(ev_prob)
    if ev_note:
        notes.append(ev_note)
    rep = {"run": run, "rt": manifest.get("rt"), "rt_required": manifest.get("rt_required"), "fault": f,
           "window": {"start_ns": w0, "end_ns": w1}, "unavailable": missing}
    if notes:
        rep["evidence_notes"] = notes
    trig = f.get("trigger_ns") if f else None
    if f and f.get("error"):
        missing.append(f"fault spec {f['spec']!r}: {f['error']}")
        f = None
        rep["fault"] = {"spec": rep["fault"]["spec"], "error": "not a fault spec"}
    ref = trig if trig is not None else w0
    rep["expected"] = expected(f)
    lines = rt_lines(journal, None)
    after = ref if ref is not None else 0
    fl = []
    for ln in lines:
        if "fault: armed" in ln["text"] or "fault: ran" in ln["text"]:
            m = RAN.search(ln["text"])
            fl.append({"t_ns": ln["t_ns"], "after_trigger_ms": rel_ms(ln["t_ns"], trig), "process": ln["process"],
                       "kind": "ran" if m else "armed", "text": ln["text"],
                       "start_ns": int(m.group(4)) if m else None, "end_ns": int(m.group(5)) if m else None})
    rep["fault_lines"] = fl
    xc = [{"t_ns": ln["t_ns"], "after_trigger_ms": rel_ms(ln["t_ns"], trig), "process": ln["process"], "text": ln["text"]}
          for ln in lines if ln["text"].startswith("SIGXCPU") and after <= ln["t_ns"] <= (w1 if w1 is not None else float("inf"))]
    rep["sigxcpu"] = xc
    ds = deaths(journal, events, after, w1, events_source)
    for d in ds:
        d["after_trigger_ms"] = rel_ms(d["t_ns"], trig)
    rep["deaths"] = ds
    target = f["process"] if f else None
    death = first(ds, lambda d: d["process"] == target) if target else None
    xc_t = [x for x in xc if x["process"] == target] if target else xc
    rep["death"] = death
    rep["warning_to_kill_ms"] = rel_ms(death["t_ns"], xc_t[0]["t_ns"]) if death and xc_t else None
    # Recovery, its own sources through the same loader.
    if death and target == "notele-render":
        rep["recovery"] = render_recovery(load(run, FRAMES), events, death, journal)
    elif death and target == "notele-video":
        rep["recovery"] = core_recovery(load(run, SAMPLE), death, idle.get("core_pid_before"))
    else:
        rep["recovery"] = None
    # What was seen; the verdict comes last, once every piece of evidence
    # has been read (PR #59 re-review F2).
    observed = {"sigxcpu": bool(xc_t), "kill": death is not None}
    rep["observed"] = observed
    # Control's responsiveness.
    lsrc = load(run, LATENCY)
    if lsrc.ok and w0 is not None and w1 is not None and not any(w0 <= r["mono_ns"] <= w1 for r in lsrc.records):
        lsrc.fail(["no /health sample in the idle window"])
    need(lsrc)
    lat = lsrc.records if lsrc.ok else None
    ran_t = first(fl, lambda x: x["kind"] == "ran" and x["process"] == target) if f else None
    if f and trig is not None:
        fs = ran_t["start_ns"] if ran_t else trig
        dur = (f["for_ms"] if f["mode"] == "duty" and f["for_ms"] else f["ms"]) * 1_000_000
        fe = ran_t["end_ns"] if ran_t else (death["t_ns"] if death else fs + dur)
        rep["control_latency"] = {"before": latency(lat, w0, trig), "during": latency(lat, fs, fe + 1),
                                  "after_5s": latency(lat, fe + 1, fe + 1 + AFTER_NS),
                                  "during_source": "the `ran` line's start/end" if ran_t else ("trigger to death" if death else "trigger plus the spec's length")}
    else:
        rep["control_latency"] = {"window": latency(lat, w0, w1)}
    # Supervisor and watchdog.
    wsrc = load(run, WATCHDOG)
    if wsrc.ok:
        labels = {r["label"] for r in wsrc.records}
        wsrc.fail([f"no {lab} block" for lab in ("idle-start", "idle-end") if lab not in labels])
    need(wsrc)
    wd = {r["label"]: r for r in wsrc.records}
    nr = {k: v["NRestarts"] for k, v in wd.items()}
    rep["supervisor"] = {
        "nrestarts": nr,
        "nrestarts_delta_window": (nr["idle-end"] - nr["idle-start"]) if wsrc.ok else None,
        "watchdog_usec": (wd.get("idle-start") or {}).get("WatchdogUSec"),
        "watchdog_lines": [{"t_ns": t, "after_trigger_ms": rel_ms(t, trig), "text": m} for t, _u, m in journal or [] if "atchdog" in m],
    }
    # channel.rt.
    ssrc = load(run, STATE_SPEC)
    if ssrc.ok and w0 is not None and w1 is not None and not any(
            w0 <= s["mono_ns"] <= w1 and s["http"] == 200 and s["rt"] is not None for s in ssrc.records):
        ssrc.fail(["no channel.rt observation (http 200 with channel.rt) in the idle window"])
    need(ssrc)
    state = ssrc.records if ssrc.ok else None
    trans, refused, xcpu = rt_summary(state)
    for t in trans:
        t["after_trigger_ms"] = rel_ms(t["t_ns"], ref)
    rep["rt_state"] = {"samples": len(state or []), "transitions": trans, "refused": refused, "xcpu_max": xcpu,
                       "log_states": [{"t_ns": ln["t_ns"], "process": ln["process"], "state": STATE.search(ln["text"]).group(1)}
                                      for ln in lines if STATE.search(ln["text"]) and ln["text"].startswith("state")
                                      and not REMINDER.match(ln["text"])]}
    tsrc = load(run, THREADS)
    if tsrc.ok and w0 is not None and w1 is not None:
        tsrc.fail([f"no typed thread class sample of {proc} in the idle window" for proc in PROC.values()
                   if not any(r["process"] == proc and r["cls"] in PS_CLASSES and w0 <= r["mono_ns"] <= w1 for r in tsrc.records)])
    need(tsrc)
    threads = tsrc.records if tsrc.ok else None
    # The planned reconnect: ndi-reconnect.txt exactly when the manifest
    # asked for one, agreeing with it.
    want_rc = manifest.get("ndi_reconnect")
    rcsrc = Source(RECONNECT.name, why="not read")
    if want_rc or not man.ok and os.path.exists(os.path.join(run, RECONNECT.path)):
        rcsrc = load(run, RECONNECT)
        if rcsrc.ok and want_rc:
            rcsrc.fail(reconnect_agrees(rcsrc.one, want_rc, w0))
        if not rcsrc.ok and rcsrc.why == "missing" and want_rc:
            rcsrc.why = "missing (the manifest asked for a reconnect)"
        need(rcsrc)
    elif os.path.exists(os.path.join(run, RECONNECT.path)):
        missing.append("ndi-reconnect.txt: there, but the manifest asked for no reconnect")
    rep["ndi_reconnect"] = ndi_reconnect(rcsrc.one, threads, state, journal) if rcsrc.ok else None
    sched = load(run, SCHED)
    rep["sched"] = sched_summary(sched.records)
    if not sched.ok:
        rep["sched_unavailable"] = sched.why
    # An expected kill needs its recovery measured.
    if rep["ndi_reconnect"]:
        missing.extend(f"ndi-reconnect: {x}" for x in rep["ndi_reconnect"]["unavailable"])
    if rep["expected"]["kill"] and rep["recovery"]:
        missing.extend(f"recovery: {x}" for x in rep["recovery"]["unavailable"])
    # The verdict: what was seen against what was expected, on evidence
    # only, and never with required evidence missing.
    why = list(missing)
    if f:
        mine = [x for x in fl if x["process"] == target]
        armed = [x for x in mine if x["kind"] == "armed"]
        ran = [x for x in mine if x["kind"] == "ran"]
        if fault_kv and fault_kv["trigger_left_at_end"] == "1":
            why.append("the trigger file was still there at the window's end: the fault was never armed")
        if not armed:
            why.append(f"no `rt: fault: armed` line of {target}")
        if not rep["expected"]["kill"] and not ran:
            why.append(f"no `rt: fault: ran` line of {target}: the fault is not shown to have run")
    for k in ("sigxcpu", "kill"):
        if observed[k] != rep["expected"][k]:
            why.append(f"{k}: expected {'yes' if rep['expected'][k] else 'no'}, seen {'yes' if observed[k] else 'no'}")
    if death and rep["expected"]["kill"]:
        ok = [KERNEL_KILL] + (["supervisor hung watchdog"] if target == "notele-render" else [])
        if not any(death["killer"].startswith(k) for k in ok):
            why.append(f"killed by {death['killer']}, not by " + (
                "the supervisor's hung watchdog or the kernel's hard limit" if target == "notele-render" else "the kernel's hard limit"))
    # Every death but the one the case is about is another death, a second
    # death of the target too (one expected kill is one death).
    others = [d for d in ds if d is not death]
    if others:
        why.append("other deaths in the window: " + ", ".join(f"{d['process']} signal {d['signal']}" for d in others))
    rep["matches"] = not why
    rep["why_not"] = why
    return rep


def text(rep):
    f = rep["fault"]
    trig = f.get("trigger_ns") if f else None
    out = [f"rt-fault-report: {rep['run']} (measurement only: no gate or verdict reads it)",
           f"rt: {rep['rt']}{'' if rep['rt_required'] is None else (', required' if rep['rt_required'] else ', not required')}"]
    if f and not f.get("error"):
        w0 = rep["window"]["start_ns"]
        at = f" at +{(trig - w0) / 1e9:.3f} s into the idle window" if trig is not None and w0 is not None else ""
        out.append(f"fault: {f['target']} {f['thread']} {f['mode']} {f['ms']} ms{'' if f['for_ms'] is None else ' for ' + str(f['for_ms']) + ' ms'} "
                   f"({f['spec']}); trigger {'mono ' + str(trig) if trig is not None else 'time unknown'}{at}")
    else:
        out.append("fault: none" + (f" ({f['spec']}: not a fault spec)" if f else ""))
    out.append(f"expected: {rep['expected']['text']}")
    xc, d = rep["sigxcpu"], rep["death"]
    out.append(f"observed: SIGXCPU {len(xc)}" + (f" (first {fmt_ms(xc[0]['after_trigger_ms'])} ms after the trigger, {xc[0]['process']})" if xc else "")
               + (f"; death {d['process']} signal {d['signal']} {fmt_ms(d['after_trigger_ms'])} ms after the trigger, killed by {d['killer']} ({d['source']})" if d else "; no death of the target"))
    out.append("matches: " + ("yes" if rep["matches"] else "no (" + "; ".join(rep["why_not"]) + ")"))
    for x in rep["fault_lines"]:
        out.append(f"  {x['process']} rt: {x['text']} ({fmt_ms(x['after_trigger_ms'])} ms after the trigger)")
    if rep["warning_to_kill_ms"] is not None:
        out.append(f"SIGXCPU to kill: {rep['warning_to_kill_ms']:.1f} ms")
    r = rep["recovery"]
    if r and "spawn_ms" in r:
        out.append(f"recovery, {r['label']}: kill ({r.get('killer')}) -> respawn {fmt_ms(r['spawn_ms'])} ms -> ready {fmt_ms(r['ready_ms'])} ms "
                   f"-> RT complete {fmt_ms(r.get('rt_complete_ms'))} ms -> graphics back {fmt_ms(r['graphics_back_ms'])} ms (all from the kill)")
    elif r:
        out.append(f"recovery, {r['label']}: kill -> first heartbeat {fmt_ms(r['first_heartbeat_ms'])} ms, first frame {fmt_ms(r['first_frame_ms'])} ms (core pid {r['old_pid']} -> {r['new_pid']})")
    if r and r["unavailable"]:
        out.append("  recovery unavailable: " + "; ".join(r["unavailable"]))
    cl = rep["control_latency"]
    out.append("control GET /health ms p50/p99/max: " + ", ".join(fmt_lat(k, v) for k, v in cl.items() if k != "during_source")
               + (f" (during: {cl['during_source']})" if "during_source" in cl else ""))
    s = rep["supervisor"]
    out.append(f"supervisor: NRestarts {s['nrestarts']} (window delta {s['nrestarts_delta_window']}), WatchdogUSec {s['watchdog_usec']}; "
               f"watchdog journal lines: {len(s['watchdog_lines'])}")
    for w in s["watchdog_lines"][:5]:
        out.append(f"  {fmt_ms(w['after_trigger_ms'])} ms: {w['text']}")
    st = rep["rt_state"]
    out.append(f"channel.rt: {st['samples']} samples, {len(st['transitions'])} states, xcpu max core {st['xcpu_max']['core']} render {st['xcpu_max']['render']}, {len(st['refused'])} refused threads")
    for t in st["transitions"][:20]:
        out.append(f"  {fmt_ms(t['after_trigger_ms'])} ms: {t['state']} take_block {t['take_block']} core {t['core']} render {t['render']} (http {t['http']})")
    for t in st["refused"][:10]:
        out.append(f"  refused: {t['who']} {t['name']} tid {t['tid']} {t['detail'] or ''}")
    n = rep["ndi_reconnect"]
    if n:
        out.append(f"ndi reconnect: stopped {n['at_s']} s into the window for {n['gap_s']} s; sending {fmt_ms(n['sending_ms'])} ms after the restart; {len(n['refused'])} refused")
        for name, v in n["names"].items():
            out.append(f"  {name}: tids {v['tids_before']} -> {v['tids_after']} (new {v['new_tids']}, kept RT {v['kept_rt']}); "
                       f"new RT thread {fmt_ms(v['rr_after_restart_ms'])} ms, granted {fmt_ms(v['granted_after_restart_ms'])} ms after the restart")
        for x in n["refused"][:10]:
            out.append(f"  refused: {x['name']} tid {x['tid']} ({x['source']})")
        if n["unavailable"]:
            out.append("  unavailable: " + "; ".join(n["unavailable"]))
    sch = [x for x in rep["sched"] if x["exec_max_ms"] is not None][:8]
    if sch:
        out.append("longest single runs (exec_max ms; run ms over the window): "
                   + ", ".join(f"{x['process']}/{x['comm']} {x['exec_max_ms']:.1f} ({fmt_ms(x['run_ms'])})" for x in sch))
    if rep["unavailable"]:
        out.append("unavailable: " + "; ".join(rep["unavailable"]))
    for x in rep.get("evidence_notes") or []:
        out.append("evidence note: " + x)
    return "\n".join(out)


def summary_note(run):
    # The note is not a verdict, but it reads the manifest through its
    # declared schema like every other reader (R4c): an unusable manifest
    # writes no note.
    src = load(run, MANIFEST)
    if not src.ok:
        return 0
    m = src.records[0]
    rt = m.get("rt")
    if rt == "none":
        note = ["rt: none (no real-time request, the default)"]
    elif m.get("rt_required"):
        note = [f"rt: {rt}, required (core [rt] require = true, render --rt-require: the first-use shipped settings, D-075)"]
    else:
        note = [f"rt: {rt}, not required (core [rt] require = false, no --rt-require)"]
    fa = m.get("rt_fault")
    if fa:
        note.append(f"rt fault (measurement only, no verdict reads it): {fa.get('spec')} triggered {fa.get('at_s')} s into the idle window; "
                    f"read it with python3 scripts/hil/rt-fault-report.py <run dir>")
    rc = m.get("ndi_reconnect")
    if rc:
        note.append(f"planned NDI reconnect (measurement only): the test sender stopped {rc.get('at_s')} s into the idle window for "
                    f"{rc.get('gap_s')} s (cases/idle/ndi-reconnect.txt); no sender check inside the gap, the checks just before and "
                    "after it are ordinary ones; the idle case's NDI receive evidence includes the gap")
    p = os.path.join(run, "summary.txt")
    try:
        with open(p) as f:
            lines = f.read().split("\n")
    except OSError:
        return 0
    if lines and lines[-1] == "":
        lines.pop()
    lines = [ln for ln in lines if not ln.startswith(NOTE_PREFIXES)]
    k = len(lines) - 1 if lines else 0
    lines[k:k] = note
    with open(p + ".tmp", "w") as f:
        f.write("\n".join(lines) + "\n")
    os.replace(p + ".tmp", p)
    print("\n".join(note))
    return 0


def main(argv):
    if len(argv) == 3 and argv[1] == "--summary-note":
        return summary_note(argv[2])
    if len(argv) in (2, 4) and not argv[1].startswith("--") and (len(argv) == 2 or argv[2] == "--json"):
        rep = analyse(argv[1])
        if rep is None:
            print(f"rt-fault-report: {argv[1]} has no cases/idle", file=sys.stderr)
            return 3
        if len(argv) == 4:
            with open(argv[3], "w") as f:
                json.dump(rep, f, indent=1)
        print(text(rep))
        return 0 if rep["matches"] else 1
    print(__doc__.split("\n\n")[1], file=sys.stderr)
    return 2


if __name__ == "__main__":
    sys.exit(main(sys.argv))
